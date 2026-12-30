use bevy::prelude::*;
use unboard_core::resources::board_topology::BoardTopology;
use uncareer_core::economy::{ReserveEconomyInput, settle_reserve_mission_economy};
use uncareer_core::events::{CareerDeathRecordedEvent, CareerRewardCalculatedEvent};
use uncareer_core::grade::Grade;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use unmission_core::summary::{ActiveMissionEvaluator, SummaryData};
use unplayer_core::components::PlayerSprite;
use unprofile_core::events::DepositStakedEvent;
use unprofile_core::store::PlayerProfileStore;
use unreplicon_core::messages::MissionExposedGearReport;
use unreplicon_core::resources::LocalPlayer;
use unvitals_core::events::PlayerDiedEvent;

/// Local-only marker resource inserted when the local player dies during a mission.
/// Consumed by `calculate_and_emit_rewards` to force a failed payout,
/// preventing win-condition math from overwriting the death penalty.
/// Removed after consumption so it does not carry over to the next mission.
#[derive(Resource, Default, Debug)]
pub(crate) struct LocalPlayerDiedThisMission;

/// Caches the most recently received `MissionExposedGearReport` so it survives the 2.5s
/// `Concluding` cinematic between `OnEnter(SimulationState::TearingDown)` and
/// `OnEnter(UIContextState::Summary)`.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub(crate) struct ExposedGearValueCache {
    pub received: bool,
    pub exposed_personal_gear_value: i64,
}

pub(crate) fn reset_exposed_gear_cache(
    mut cache: ResMut<ExposedGearValueCache>,
    mut sd: Option<ResMut<SummaryData>>,
) {
    cache.received = false;
    cache.exposed_personal_gear_value = 0;
    if let Some(ref mut summary) = sd {
        summary.exposed_personal_gear_value = 0;
    }
}

pub(crate) fn receive_mission_exposed_gear_report(
    mut reader: MessageReader<MissionExposedGearReport>,
    mut cache: ResMut<ExposedGearValueCache>,
    mut sd: Option<ResMut<SummaryData>>,
) {
    for report in reader.read() {
        let val = report.exposed_personal_gear_value.max(0);
        cache.received = true;
        cache.exposed_personal_gear_value = val;
        if let Some(ref mut summary) = sd {
            summary.exposed_personal_gear_value = val;
        }
        debug!(
            "Career: Cached MissionExposedGearReport for mission {} (exposed=${})",
            report.mission_id, val
        );
    }
}

/// Removes `LocalPlayerDiedThisMission` so a death in a previous mission that was quit
/// via `Esc -> Q` (bypassing `Summary`) never carries over and zeroes the next mission's payout.
pub(crate) fn reset_local_player_died(mut commands: Commands) {
    commands.remove_resource::<LocalPlayerDiedThisMission>();
}

/// A T2 runtime resource that caches the deposit/coverage amount for the current mission.
/// This bridges the T3b persistence state into T2 career logic.
#[derive(Resource, Default, Debug)]
pub(crate) struct CurrentMissionDeposit {
    pub amount: i64,
}

pub(crate) fn store_deposit_stake(
    mut ev: MessageReader<DepositStakedEvent>,
    mut local_deposit: ResMut<CurrentMissionDeposit>,
) {
    for ev in ev.read() {
        local_deposit.amount = ev.amount;
        debug!("Career: Stored coverage stake of ${}", ev.amount);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn calculate_and_emit_rewards(
    evaluator: Option<Res<ActiveMissionEvaluator>>,
    player_profile: Option<Res<PlayerProfileStore>>,
    exposed_cache: Option<Res<ExposedGearValueCache>>,
    mut ev_exposed: Option<MessageReader<MissionExposedGearReport>>,
    mut ev_reward: MessageWriter<CareerRewardCalculatedEvent>,
    mut sd: ResMut<SummaryData>,
    died: Option<Res<LocalPlayerDiedThisMission>>,
    mut commands: Commands,
) {
    let local_player_died = died.is_some() || sd.local_player_died;
    if died.is_some() {
        commands.remove_resource::<LocalPlayerDiedThisMission>();
    }
    sd.local_player_died = local_player_died;

    if let Some(ref mut reader) = ev_exposed
        && let Some(report) = reader.read().last()
    {
        sd.exposed_personal_gear_value = report.exposed_personal_gear_value.max(0);
    } else if let Some(cache) = exposed_cache.as_deref()
        && cache.received
    {
        sd.exposed_personal_gear_value = cache.exposed_personal_gear_value.max(0);
    }

    let (existing_reserve, existing_bank, existing_level, existing_progress) =
        if let Some(profile) = player_profile.as_deref() {
            (
                profile.progression.insurance_reserve.max(0),
                profile.progression.bank.max(0),
                profile.progression.player_level.max(1),
                profile.progression.get_level_progress(),
            )
        } else {
            (
                sd.new_insurance_reserve.max(0),
                sd.final_bank_total.max(0),
                1,
                0.0,
            )
        };

    // 1. Score & Grade (XP) — retains speed/survival/sanity philosophy.
    let (grade, xp_awarded) = if local_player_died || (sd.player_count > 0 && sd.alive_count == 0) {
        sd.base_score = 0;
        sd.full_score = 0;
        sd.animated_final_score = 0;
        sd.grade_multiplier = 0.0;
        (Grade::NA, 0)
    } else if let Some(evaluator) = &evaluator {
        let score = sd.calculate_score(evaluator.0.as_ref());
        let grade = evaluator.0.evaluate_grade(score);
        sd.grade_multiplier = grade.multiplier();
        (grade, score)
    } else {
        warn!("Career: No ActiveMissionEvaluator found during reward calculation");
        sd.grade_multiplier = 0.0;
        (Grade::NA, 0)
    };

    // Compute updated level AFTER XP first so the $500 * level reserve ceiling expands immediately.
    let player_level_after_xp = player_profile
        .as_deref()
        .map_or(existing_level, |p| p.progression.level_after_xp(xp_awarded));

    // 2. Spec 25 Pre-Funded Insurance Reserve Settlement.
    let settlement = settle_reserve_mission_economy(&ReserveEconomyInput {
        difficulty: sd.difficulty.0,
        mission_reward_base: sd.mission_reward_base,
        required_coverage: sd.required_deposit,
        total_ghosts: sd.ghost_types.len() as u32,
        ghosts_unhaunted: sd.ghosts_unhaunted,
        player_count: sd.player_count,
        alive_count: sd.alive_count,
        local_player_died,
        average_sanity: sd.average_sanity,
        exposed_personal_gear_value: sd.exposed_personal_gear_value,
        repellents_crafted_count: sd.repellents_crafted_count,
        extra_repellent_refills: sd.extra_repellent_refills,
        repellent_miss_excess: sd.repellent_miss_excess,
        ghost_throw_impacts: sd.ghost_throw_impacts,
        existing_insurance_reserve: existing_reserve,
        player_level_after_xp,
    });

    sd.mission_successful = settlement.mission_successful;
    sd.grade_achieved = grade;
    sd.xp_awarded = xp_awarded;
    sd.money_earned = settlement.take_home_bank;
    sd.deposit_originally_held = 0;
    sd.costs_deducted_from_deposit = settlement.reserve_claimed;
    sd.deposit_returned_to_bank = 0;
    sd.ledger_items = settlement.ledger_items;
    sd.insurer_recoup_garnish = 0;
    sd.insurer_debt_added = 0;
    sd.insurer_debt_remaining = 0;
    sd.insurer_risk_tier = 0;

    sd.insurance_reserve_withheld = settlement.reserve_withheld;
    sd.take_home_bank_payout = settlement.take_home_bank;
    sd.claimed_from_reserve = settlement.reserve_claimed;
    sd.new_insurance_reserve = settlement.insurance_reserve_after;
    sd.max_insurance_reserve = settlement.max_insurance_reserve;
    sd.insurer_absorbed_overage = settlement.insurer_absorbed_overage;

    // Preview projected bank/level immediately for the same frame's Summary UI build.
    sd.final_bank_total = existing_bank + settlement.take_home_bank;
    sd.player_level_after = player_level_after_xp;
    sd.player_level_progress_after = existing_progress;

    ev_reward.write(CareerRewardCalculatedEvent {
        money_earned: settlement.take_home_bank,
        xp_awarded,
        deposit_refunded: 0,
        grade,
        map_path: sd.map_path.clone(),
        difficulty: sd.difficulty.0,
        mission_successful: settlement.mission_successful,
        time_taken_secs: sd.time_taken_secs,
        insurer_recoup_garnish: 0,
        insurer_debt_added: 0,
        insurer_debt_remaining: 0,
        insurer_risk_tier: 0,
        reserve_withheld: settlement.reserve_withheld,
        take_home_bank: settlement.take_home_bank,
        reserve_claimed: settlement.reserve_claimed,
        new_insurance_reserve: settlement.insurance_reserve_after,
        max_insurance_reserve: settlement.max_insurance_reserve,
    });
    info!(
        "Career: Settled Spec 25 mission (success={}, dead={}, grade={}, take_home=${}, withheld=${}, claimed=${}, reserve=${}/${})",
        settlement.mission_successful,
        local_player_died,
        grade,
        settlement.take_home_bank,
        settlement.reserve_withheld,
        settlement.reserve_claimed,
        settlement.insurance_reserve_after,
        settlement.max_insurance_reserve,
    );
}

pub(crate) fn record_career_death(
    mut ev_death: MessageReader<PlayerDiedEvent>,
    local_player: Res<LocalPlayer>,
    q_players: Query<&PlayerSprite>,
    board_topology: Res<BoardTopology>,
    difficulty: Res<CurrentDifficulty>,
    mut sd: Option<ResMut<SummaryData>>,
    mut ev_death_career: MessageWriter<CareerDeathRecordedEvent>,
    mut commands: Commands,
) {
    for ev in ev_death.read() {
        let player_uuid = q_players
            .iter()
            .find(|p| p.network_id == ev.id)
            .map(|p| p.id);

        if player_uuid == Some(local_player.uuid) {
            commands.insert_resource(LocalPlayerDiedThisMission);
            if let Some(ref mut summary) = sd {
                summary.local_player_died = true;
            }
            ev_death_career.write(CareerDeathRecordedEvent {
                map_path: board_topology.map_path.clone(),
                difficulty: difficulty.0,
            });
            info!("Career: Local player death recorded for economy");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uncareer_core::economy::LineItemCategory;
    use uninvestigation_core::ghost::GhostType;
    use unmission_core::summary::MissionEvaluator;

    struct DummyEvaluator;
    impl MissionEvaluator for DummyEvaluator {
        fn calculate_base_score(&self, data: &SummaryData) -> i64 {
            if data.ghosts_unhaunted == 0 {
                return 0;
            }
            (1000.0 / (1.0 + data.time_taken_secs as f64 / 60.0)).round() as i64
        }
        fn evaluate_grade(&self, score: i64) -> Grade {
            if score <= 0 {
                Grade::NA
            } else {
                Grade::from_score(score, 800, 600, 400, 200)
            }
        }
    }

    fn run_settlement_app(sd: SummaryData, reserve: i64, died: bool) -> SummaryData {
        let mut profile = unprofile_core::profile::PlayerProfileData::default();
        profile.progression.insurance_reserve = reserve;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_message::<CareerRewardCalculatedEvent>();
        app.insert_resource(ActiveMissionEvaluator(Box::new(DummyEvaluator)));
        app.insert_resource(PlayerProfileStore::in_memory(profile));
        app.insert_resource(sd);
        if died {
            app.insert_resource(LocalPlayerDiedThisMission);
        }
        app.add_systems(Update, calculate_and_emit_rewards);
        app.update();
        app.world().resource::<SummaryData>().clone()
    }

    #[test]
    fn score_depends_on_time_while_money_does_not() {
        let mut fast = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        fast.ghosts_unhaunted = 1;
        fast.player_count = 1;
        fast.alive_count = 1;
        fast.mission_reward_base = 400;
        fast.required_deposit = 150;
        fast.time_taken_secs = 30.0;

        let mut slow = fast.clone();
        slow.time_taken_secs = 1800.0;

        let out_fast = run_settlement_app(fast, 150, false);
        let out_slow = run_settlement_app(slow, 150, false);

        assert!(out_fast.full_score > out_slow.full_score);
        assert_eq!(
            out_fast.take_home_bank_payout,
            out_slow.take_home_bank_payout
        );
        assert_eq!(out_fast.insurance_reserve_withheld, 80); // 20% of $400
        assert_eq!(out_fast.take_home_bank_payout, 320);
        assert_eq!(out_fast.money_earned, 320);
        assert_eq!(out_fast.new_insurance_reserve, 230);
    }

    #[test]
    fn local_death_claims_progressive_medevac_and_repair_from_reserve() {
        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.ghosts_unhaunted = 0;
        sd.player_count = 1;
        sd.alive_count = 0;
        sd.mission_reward_base = 450;
        sd.required_deposit = 500;
        sd.average_sanity = 15.0;
        sd.exposed_personal_gear_value = 300;

        let out = run_settlement_app(sd, 551, true);
        assert!(!out.mission_successful);
        assert!(out.local_player_died);
        assert_eq!(out.grade_achieved, Grade::NA);
        assert_eq!(out.take_home_bank_payout, 0);
        assert!(out.claimed_from_reserve > 0 && out.claimed_from_reserve < 551);
        assert!(
            out.new_insurance_reserve > 0,
            "progressive step-down must leave reserve > 0"
        );
        assert_eq!(out.insurer_debt_remaining, 0);
        assert_eq!(out.ledger_items.len(), 6);
        assert!(
            out.ledger_items
                .iter()
                .all(|i| i.category == LineItemCategory::EmergencyBill)
        );
    }

    #[test]
    fn reset_local_player_died_removes_marker() {
        let mut app = App::new();
        app.insert_resource(LocalPlayerDiedThisMission);
        app.add_systems(Update, reset_local_player_died);

        app.update();

        assert!(
            app.world()
                .get_resource::<LocalPlayerDiedThisMission>()
                .is_none()
        );
    }

    #[test]
    fn exposed_gear_report_survives_concluding_frames_into_summary_and_resets_next_mission() {
        let mut profile = unprofile_core::profile::PlayerProfileData::default();
        profile.progression.insurance_reserve = 551;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_state(uncommon_states_core::UIContextState::InGame);
        app.add_message::<MissionExposedGearReport>();
        app.add_message::<CareerRewardCalculatedEvent>();
        app.insert_resource(unreplicon_core::resources::LocalPlayerRole);
        app.insert_resource(ActiveMissionEvaluator(Box::new(DummyEvaluator)));
        app.insert_resource(PlayerProfileStore::in_memory(profile));
        app.init_resource::<ExposedGearValueCache>();

        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.ghosts_unhaunted = 0;
        sd.player_count = 1;
        sd.alive_count = 0;
        sd.mission_reward_base = 450;
        sd.required_deposit = 500;
        app.insert_resource(sd);
        app.insert_resource(LocalPlayerDiedThisMission);

        app.add_systems(Update, receive_mission_exposed_gear_report);
        app.add_systems(
            OnEnter(uncommon_states_core::UIContextState::Summary),
            calculate_and_emit_rewards,
        );
        app.add_systems(
            OnEnter(uncommon_states_core::UIContextState::InGame),
            reset_exposed_gear_cache,
        );

        app.world_mut().write_message(MissionExposedGearReport {
            mission_id: Default::default(),
            exposed_personal_gear_value: 300,
        });
        // Simulate 5 frames of Concluding cinematic (> 2-frame Bevy Messages ring buffer).
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(
            app.world()
                .resource::<ExposedGearValueCache>()
                .exposed_personal_gear_value,
            300
        );

        // Transition to Summary -> calculate_and_emit_rewards must see exposed = $300.
        app.world_mut()
            .resource_mut::<NextState<uncommon_states_core::UIContextState>>()
            .set(uncommon_states_core::UIContextState::Summary);
        app.update();

        let out = app.world().resource::<SummaryData>();
        assert_eq!(out.exposed_personal_gear_value, 300);
        assert!(out.claimed_from_reserve > 0);
        assert_eq!(out.ledger_items.len(), 6);

        // Entering a new mission resets the cached value to $0.
        app.world_mut()
            .resource_mut::<NextState<uncommon_states_core::UIContextState>>()
            .set(uncommon_states_core::UIContextState::InGame);
        app.update();
        assert_eq!(
            app.world()
                .resource::<ExposedGearValueCache>()
                .exposed_personal_gear_value,
            0
        );
        assert_eq!(
            app.world()
                .resource::<SummaryData>()
                .exposed_personal_gear_value,
            0
        );
    }
}
