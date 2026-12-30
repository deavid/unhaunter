use bevy::prelude::*;
use bevy_persistent::Persistent;
use unboard_core::resources::board_topology::BoardTopology;
use uncareer_core::economy::{EconomyInput, settle_mission_economy};
use uncareer_core::events::{CareerDeathRecordedEvent, CareerRewardCalculatedEvent};
use uncareer_core::grade::Grade;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use unmission_core::summary::{ActiveMissionEvaluator, SummaryData};
use unplayer_core::components::PlayerSprite;
use unprofile_core::events::DepositStakedEvent;
use unprofile_core::profile::PlayerProfileData;
use unreplicon_core::resources::LocalPlayer;
use unvitals_core::events::PlayerDiedEvent;

/// Local-only marker resource inserted when the local player dies during a mission.
/// Consumed by `calculate_and_emit_rewards` to force a failed payout,
/// preventing win-condition math from overwriting the death penalty.
/// Removed after consumption so it does not carry over to the next mission.
#[derive(Resource, Default, Debug)]
pub(crate) struct LocalPlayerDiedThisMission;

/// Removes `LocalPlayerDiedThisMission` so a death in a previous mission that was quit
/// via `Esc -> Q` (bypassing `Summary`) never carries over and zeroes the next mission's payout.
pub(crate) fn reset_local_player_died(mut commands: Commands) {
    commands.remove_resource::<LocalPlayerDiedThisMission>();
}

/// A T2 runtime resource that caches the deposit amount for the current mission.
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
        debug!("Career: Stored deposit stake of ${}", ev.amount);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn calculate_and_emit_rewards(
    evaluator: Option<Res<ActiveMissionEvaluator>>,
    deposit: Res<CurrentMissionDeposit>,
    player_profile: Option<Res<Persistent<PlayerProfileData>>>,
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

    let (existing_debt, existing_risk_tier, existing_bank, existing_level, existing_progress) =
        if let Some(profile) = player_profile.as_deref() {
            (
                profile.progression.insurer_debt,
                profile.progression.insurer_risk_tier,
                profile.progression.bank,
                profile.progression.player_level,
                profile.progression.get_level_progress(),
            )
        } else {
            (0, 0, sd.final_bank_total, 1, 0.0)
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

    // 2. Itemized Money Settlement — time is excluded from Money.
    let settlement = settle_mission_economy(&EconomyInput {
        mission_reward_base: sd.mission_reward_base,
        required_deposit: sd.required_deposit,
        deposit_originally_held: deposit.amount,
        total_ghosts: sd.ghost_types.len() as u32,
        ghosts_unhaunted: sd.ghosts_unhaunted,
        player_count: sd.player_count,
        alive_count: sd.alive_count,
        local_player_died,
        average_sanity: sd.average_sanity,
        abandoned_gear_count: sd.abandoned_gear_count,
        extra_repellent_refills: sd.extra_repellent_refills,
        repellent_miss_excess: sd.repellent_miss_excess,
        ghost_throw_impacts: sd.ghost_throw_impacts,
        existing_insurer_debt: existing_debt,
        existing_insurer_risk_tier: existing_risk_tier,
    });

    sd.mission_successful = settlement.mission_successful;
    sd.grade_achieved = grade;
    sd.xp_awarded = xp_awarded;
    sd.money_earned = settlement.money_earned;
    sd.deposit_originally_held = settlement.deposit_originally_held;
    sd.costs_deducted_from_deposit = settlement.costs_deducted_from_deposit;
    sd.deposit_returned_to_bank = settlement.deposit_returned_to_bank;
    sd.ledger_items = settlement.ledger_items;
    sd.insurer_recoup_garnish = settlement.insurer_recoup_garnish;
    sd.insurer_debt_added = settlement.insurer_debt_added;
    sd.insurer_debt_remaining = settlement.insurer_debt_remaining;
    sd.insurer_risk_tier = settlement.insurer_risk_tier;
    // Preview projected bank/level immediately for the same frame's Summary UI build.
    sd.final_bank_total =
        existing_bank + settlement.money_earned + settlement.deposit_returned_to_bank;
    sd.player_level_after = existing_level;
    sd.player_level_progress_after = existing_progress;

    ev_reward.write(CareerRewardCalculatedEvent {
        money_earned: settlement.money_earned,
        xp_awarded,
        deposit_refunded: settlement.deposit_returned_to_bank,
        grade,
        map_path: sd.map_path.clone(),
        difficulty: sd.difficulty.0,
        mission_successful: settlement.mission_successful,
        time_taken_secs: sd.time_taken_secs,
        insurer_recoup_garnish: settlement.insurer_recoup_garnish,
        insurer_debt_added: settlement.insurer_debt_added,
        insurer_debt_remaining: settlement.insurer_debt_remaining,
        insurer_risk_tier: settlement.insurer_risk_tier,
    });
    info!(
        "Career: Settled mission (success={}, dead={}, grade={}, money=${}, deposit_returned=${}, garnish=${}, debt=${})",
        settlement.mission_successful,
        local_player_died,
        grade,
        settlement.money_earned,
        settlement.deposit_returned_to_bank,
        settlement.insurer_recoup_garnish,
        settlement.insurer_debt_remaining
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
            // Local player died! Mark for failed payout at summary time.
            commands.insert_resource(LocalPlayerDiedThisMission);
            if let Some(ref mut summary) = sd {
                summary.local_player_died = true;
            }

            // Emit career death event for persistence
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
            // Time-sensitive score, just like ClassicEvaluator.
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

    fn run_settlement_app(sd: SummaryData, deposit: i64, died: bool) -> SummaryData {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_message::<CareerRewardCalculatedEvent>();
        app.insert_resource(ActiveMissionEvaluator(Box::new(DummyEvaluator)));
        app.insert_resource(CurrentMissionDeposit { amount: deposit });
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
        fast.mission_reward_base = 384;
        fast.required_deposit = 737;
        fast.time_taken_secs = 30.0;

        let mut slow = fast.clone();
        slow.time_taken_secs = 1800.0;

        let out_fast = run_settlement_app(fast, 737, false);
        let out_slow = run_settlement_app(slow, 737, false);

        assert!(out_fast.full_score > out_slow.full_score);
        assert_eq!(out_fast.money_earned, out_slow.money_earned);
        assert_eq!(out_fast.money_earned, 384);
        assert_eq!(out_fast.deposit_returned_to_bank, 737);
    }

    #[test]
    fn local_death_emits_five_emergency_lines_and_consumes_marker() {
        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.ghosts_unhaunted = 0;
        sd.player_count = 1;
        sd.alive_count = 0;
        sd.mission_reward_base = 384;
        sd.required_deposit = 737;
        sd.average_sanity = 15.0;

        let out = run_settlement_app(sd, 737, true);
        assert!(!out.mission_successful);
        assert!(out.local_player_died);
        assert_eq!(out.grade_achieved, Grade::NA);
        assert_eq!(out.money_earned, 0);
        assert_eq!(out.deposit_returned_to_bank, 0);
        assert_eq!(out.costs_deducted_from_deposit, 737);
        assert_eq!(out.ledger_items.len(), 5);
        assert!(
            out.ledger_items
                .iter()
                .all(|i| i.category == LineItemCategory::EmergencyBill)
        );
        assert!(out.insurer_debt_added > 0);
        assert_eq!(out.insurer_risk_tier, 1);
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
}
