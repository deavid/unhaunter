use crate::systems::reward::{CurrentMissionDeposit, LocalPlayerDiedThisMission};
use bevy::prelude::*;
use uncareer_core::events::{CareerDeathRecordedEvent, CareerRewardCalculatedEvent};
use unmission_core::summary::SummaryData;
use unprofile_core::store::PlayerProfileStore;

/// Reacts to `CareerRewardCalculatedEvent` and persists the outcome to `PlayerProfileData`.
/// Uses `Option<ResMut<...>>` so the system is safe on dedicated servers where no local
/// profile exists.
pub(crate) fn apply_career_reward_to_profile(
    mut ev_reward: MessageReader<CareerRewardCalculatedEvent>,
    player_profile: Option<ResMut<PlayerProfileStore>>,
    mut sd: Option<ResMut<SummaryData>>,
) {
    let Some(mut player_profile) = player_profile else {
        return;
    };
    for ev in ev_reward.read() {
        // 1. Spec 25: apply Reserve withholding (on wins/positive net) or Reserve claim
        //    (on defeat/overflow deductions), keeping both bank and insurance_reserve >= $0.
        if ev.reserve_claimed > 0 {
            player_profile
                .progression
                .apply_reserve_claim(ev.reserve_claimed);
        }
        if ev.xp_awarded > 0 || ev.take_home_bank > 0 || ev.reserve_withheld > 0 {
            player_profile
                .progression
                .apply_win_withholding(ev.take_home_bank + ev.reserve_withheld, ev.xp_awarded);
        }
        // Clear any legacy upfront deposit / debt / risk tier fields.
        player_profile.progression.insurance_deposit = 0;
        player_profile.progression.insurer_debt = 0;
        player_profile.progression.insurer_risk_tier = 0;

        if ev.mission_successful {
            player_profile.statistics.total_missions_completed += 1;

            let map_stats = player_profile
                .map_statistics
                .entry(ev.map_path.clone())
                .or_default()
                .entry(ev.difficulty)
                .or_default();

            map_stats.total_missions_completed += 1;
            map_stats.total_mission_completed_time_seconds += ev.time_taken_secs as f64;
        }

        let map_stats = player_profile
            .map_statistics
            .entry(ev.map_path.clone())
            .or_default()
            .entry(ev.difficulty)
            .or_default();

        map_stats.total_play_time_seconds += ev.time_taken_secs as f64;
        map_stats.best_score = map_stats.best_score.max(ev.xp_awarded);
        map_stats.best_grade = map_stats.best_grade.max(ev.grade);

        player_profile.statistics.total_play_time_seconds += ev.time_taken_secs as f64;

        if let Some(ref mut sd) = sd {
            sd.final_bank_total = player_profile.progression.bank;
            sd.player_level_after = player_profile.progression.player_level;
            sd.player_level_progress_after = player_profile.progression.get_level_progress();
            sd.insurer_debt_remaining = 0;
            sd.insurer_risk_tier = 0;
            sd.new_insurance_reserve = player_profile.progression.insurance_reserve;
            sd.max_insurance_reserve = player_profile.progression.max_insurance_reserve();
        }

        if let Err(e) = player_profile.persist() {
            warn!(
                "Failed to persist PlayerProfileData after career reward: {:?}",
                e
            );
        }
        info!("Profile: Applied career rewards for map {}", ev.map_path);
    }
}

/// Reacts to `CareerDeathRecordedEvent` and persists the outcome to `PlayerProfileData`.
/// Uses `Option<ResMut<...>>` so the system is safe on dedicated servers where no local
/// profile exists.
pub(crate) fn apply_career_death_to_profile(
    mut ev_death: MessageReader<CareerDeathRecordedEvent>,
    player_profile: Option<ResMut<PlayerProfileStore>>,
    mut sd: Option<ResMut<SummaryData>>,
) {
    let Some(mut player_profile) = player_profile else {
        return;
    };
    for ev in ev_death.read() {
        player_profile.progression.insurance_deposit = 0;
        player_profile.statistics.total_deaths += 1;

        let map_specific_stats = player_profile
            .map_statistics
            .entry(ev.map_path.clone())
            .or_default()
            .entry(ev.difficulty)
            .or_default();
        map_specific_stats.total_deaths += 1;

        if let Some(ref mut sd) = sd {
            sd.final_bank_total = player_profile.progression.bank;
        }

        if let Err(e) = player_profile.persist() {
            error!(
                "Failed to persist PlayerProfileData after career death: {:?}",
                e
            );
        }
        info!("Profile: Recorded death for map {}", ev.map_path);
    }
}

/// Refunds `insurance_deposit` back to `bank` when the local player quits a mission
/// alive via `Esc -> Q` (`QuitMissionEvent`).
///
/// Must run *before* `reset_local_player_died` so `LocalPlayerDiedThisMission` can be
/// checked before it is cleared. Deposits are only lost on death; quitting alive returns
/// the staked deposit immediately and zeroes `insurance_deposit` to prevent double-refunds.
pub(crate) fn refund_deposit_on_quit(
    player_profile: Option<ResMut<PlayerProfileStore>>,
    died: Option<Res<LocalPlayerDiedThisMission>>,
    local_deposit: Option<ResMut<CurrentMissionDeposit>>,
    sd: Option<Res<SummaryData>>,
) {
    let required_coverage = local_deposit
        .as_deref()
        .map_or(0, |d| d.amount)
        .max(sd.as_deref().map_or(0, |s| s.required_deposit));
    if let Some(mut deposit) = local_deposit {
        deposit.amount = 0;
    }

    let Some(mut player_profile) = player_profile else {
        return;
    };

    if died.is_some() {
        // Spec 25 anti-cheese: post-death Esc -> Q on a paid contract deducts the 35%
        // base medevac claim from insurance_reserve (floored at $0) and persists.
        let claim = uncareer_core::economy::post_death_quit_medevac_claim(required_coverage);
        if claim > 0 {
            let deducted = player_profile.progression.apply_reserve_claim(claim);
            if let Err(e) = player_profile.persist() {
                warn!(
                    "Failed to persist PlayerProfileData after post-death quit medevac claim: {:?}",
                    e
                );
            }
            info!(
                "Profile: Post-death quit medevac claim deducted ${} from insurance_reserve (remaining=${})",
                deducted, player_profile.progression.insurance_reserve
            );
        } else {
            info!(
                "Profile: Local player died this mission on $0-coverage contract; no reserve claim on quit"
            );
        }
        return;
    }

    let refund = player_profile.progression.insurance_deposit;
    if refund > 0 {
        player_profile.progression.bank += refund;
        player_profile.progression.insurance_deposit = 0;
        if let Err(e) = player_profile.persist() {
            warn!(
                "Failed to persist PlayerProfileData after quit deposit refund: {:?}",
                e
            );
        }
        info!(
            "Profile: Refunded ${} legacy insurance deposit on quit",
            refund
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::state::app::StatesPlugin;
    use uncommon_states_core::UIContextState;
    use unmission_core::events::QuitMissionEvent;
    use unvitals_core::events::PlayerDiedEvent;

    fn build_quit_test_app(bank: i64, deposit: i64, died: bool) -> App {
        let mut initial_profile = unprofile_core::profile::PlayerProfileData::default();
        initial_profile.progression.bank = bank;
        initial_profile.progression.insurance_deposit = deposit;

        let profile_store = PlayerProfileStore::in_memory(initial_profile);

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.init_state::<UIContextState>();
        app.add_message::<QuitMissionEvent>();
        app.add_message::<PlayerDiedEvent>();
        app.insert_resource(profile_store);
        crate::systems::app_setup(&mut app);
        app.insert_resource(CurrentMissionDeposit { amount: deposit });
        if died {
            app.insert_resource(LocalPlayerDiedThisMission);
        }
        app
    }

    #[test]
    fn quit_mission_alive_refunds_deposit_and_prevents_double_refund() {
        let mut app = build_quit_test_app(500, 250, false);

        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        let profile = app.world().resource::<PlayerProfileStore>();
        assert_eq!(profile.progression.bank, 750);
        assert_eq!(profile.progression.insurance_deposit, 0);
        assert_eq!(app.world().resource::<CurrentMissionDeposit>().amount, 0);

        // Sending QuitMissionEvent again must not double-refund.
        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        let profile = app.world().resource::<PlayerProfileStore>();
        assert_eq!(profile.progression.bank, 750);
        assert_eq!(profile.progression.insurance_deposit, 0);
    }

    #[test]
    fn quit_mission_dead_does_not_refund_and_clears_death_marker_after_check() {
        let mut app = build_quit_test_app(500, 250, true);

        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        // Ordering check: refund_deposit_on_quit saw LocalPlayerDiedThisMission so bank
        // was NOT refunded, and reset_local_player_died subsequently cleared the marker.
        let profile = app.world().resource::<PlayerProfileStore>();
        assert_eq!(profile.progression.bank, 500);
        assert_eq!(app.world().resource::<CurrentMissionDeposit>().amount, 0);
        assert!(
            app.world()
                .get_resource::<LocalPlayerDiedThisMission>()
                .is_none()
        );

        // Subsequent alive quit in a new mission (after LocalPlayerDiedThisMission was cleared)
        // refunds normally.
        {
            let mut profile = app.world_mut().resource_mut::<PlayerProfileStore>();
            profile.progression.insurance_deposit = 100;
        }
        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        let profile = app.world().resource::<PlayerProfileStore>();
        assert_eq!(profile.progression.bank, 600);
        assert_eq!(profile.progression.insurance_deposit, 0);
    }

    #[test]
    fn quit_mission_dead_deducts_35_pct_medevac_claim_on_paid_contract_and_zero_on_free() {
        // Paid contract ($500 Required Coverage) with $400 reserve -> 35% = $175 deducted -> $225 left.
        let mut paid_profile = unprofile_core::profile::PlayerProfileData::default();
        paid_profile.progression.insurance_reserve = 400;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.init_state::<UIContextState>();
        app.add_message::<QuitMissionEvent>();
        app.add_message::<PlayerDiedEvent>();
        app.insert_resource(PlayerProfileStore::in_memory(paid_profile));
        crate::systems::app_setup(&mut app);
        app.insert_resource(CurrentMissionDeposit { amount: 500 });
        app.insert_resource(LocalPlayerDiedThisMission);

        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        assert_eq!(
            app.world()
                .resource::<PlayerProfileStore>()
                .progression
                .insurance_reserve,
            225
        );

        // Free contract ($0 Required Coverage) with $400 reserve -> $0 deducted.
        let mut free_profile = unprofile_core::profile::PlayerProfileData::default();
        free_profile.progression.insurance_reserve = 400;
        let mut free_app = App::new();
        free_app.add_plugins((MinimalPlugins, StatesPlugin));
        free_app.init_state::<UIContextState>();
        free_app.add_message::<QuitMissionEvent>();
        free_app.add_message::<PlayerDiedEvent>();
        free_app.insert_resource(PlayerProfileStore::in_memory(free_profile));
        crate::systems::app_setup(&mut free_app);
        free_app.insert_resource(CurrentMissionDeposit { amount: 0 });
        free_app.insert_resource(LocalPlayerDiedThisMission);

        free_app.world_mut().write_message(QuitMissionEvent);
        free_app.update();

        assert_eq!(
            free_app
                .world()
                .resource::<PlayerProfileStore>()
                .progression
                .insurance_reserve,
            400
        );
    }
}
