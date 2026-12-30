use crate::systems::reward::{CurrentMissionDeposit, LocalPlayerDiedThisMission};
use bevy::prelude::*;
use bevy_persistent::Persistent;
use uncareer_core::events::{CareerDeathRecordedEvent, CareerRewardCalculatedEvent};
use unmission_core::summary::SummaryData;
use unprofile_core::profile::PlayerProfileData;

/// Reacts to `CareerRewardCalculatedEvent` and persists the outcome to `PlayerProfileData`.
/// Uses `Option<ResMut<...>>` so the system is safe on dedicated servers where no local
/// profile exists.
pub(crate) fn apply_career_reward_to_profile(
    mut ev_reward: MessageReader<CareerRewardCalculatedEvent>,
    player_profile: Option<ResMut<Persistent<PlayerProfileData>>>,
    mut sd: Option<ResMut<SummaryData>>,
) {
    let Some(mut player_profile) = player_profile else {
        return;
    };
    for ev in ev_reward.read() {
        // 1. Update bank, deposit, and insurer debt/risk tier
        player_profile.progression.bank =
            (player_profile.progression.bank + ev.money_earned + ev.deposit_refunded).max(0);
        player_profile.progression.insurance_deposit = 0;
        player_profile.progression.insurer_debt = ev.insurer_debt_remaining.max(0);
        player_profile.progression.insurer_risk_tier = ev.insurer_risk_tier;

        // 2. Update XP and level
        player_profile.progression.player_xp += ev.xp_awarded;
        player_profile.progression.update_level();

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
            sd.insurer_debt_remaining = player_profile.progression.insurer_debt;
            sd.insurer_risk_tier = player_profile.progression.insurer_risk_tier;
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
    player_profile: Option<ResMut<Persistent<PlayerProfileData>>>,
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
    player_profile: Option<ResMut<Persistent<PlayerProfileData>>>,
    died: Option<Res<LocalPlayerDiedThisMission>>,
    local_deposit: Option<ResMut<CurrentMissionDeposit>>,
) {
    if let Some(mut deposit) = local_deposit {
        deposit.amount = 0;
    }

    if died.is_some() {
        info!("Profile: Local player died this mission; insurance deposit forfeited on quit");
        return;
    }

    let Some(mut player_profile) = player_profile else {
        return;
    };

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
        info!("Profile: Refunded ${} insurance deposit on quit", refund);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::state::app::StatesPlugin;
    use bevy_persistent::StorageFormat;
    use uncommon_states_core::UIContextState;
    use unmission_core::events::QuitMissionEvent;
    use unvitals_core::events::PlayerDiedEvent;

    struct TempProfilePath(std::path::PathBuf);
    impl TempProfilePath {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "uncareer_test_profile_{}_{}.ron",
                name,
                std::process::id()
            ));
            let _ = std::fs::remove_file(&path);
            Self(path)
        }
    }
    impl Drop for TempProfilePath {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn build_quit_test_app(
        profile_path: &std::path::Path,
        bank: i64,
        deposit: i64,
        died: bool,
    ) -> App {
        let mut initial_profile = PlayerProfileData::default();
        initial_profile.progression.bank = bank;
        initial_profile.progression.insurance_deposit = deposit;

        let persistent_profile = Persistent::<PlayerProfileData>::builder()
            .name("test_profile")
            .format(StorageFormat::RonPrettyWithStructNames)
            .path(profile_path)
            .default(initial_profile)
            .build()
            .expect("build persistent profile");

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.init_state::<UIContextState>();
        app.add_message::<QuitMissionEvent>();
        app.add_message::<PlayerDiedEvent>();
        app.insert_resource(persistent_profile);
        crate::systems::app_setup(&mut app);
        app.insert_resource(CurrentMissionDeposit { amount: deposit });
        if died {
            app.insert_resource(LocalPlayerDiedThisMission);
        }
        app
    }

    #[test]
    fn quit_mission_alive_refunds_deposit_and_prevents_double_refund() {
        let tmp = TempProfilePath::new("quit_alive");
        let mut app = build_quit_test_app(&tmp.0, 500, 250, false);

        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        let profile = app.world().resource::<Persistent<PlayerProfileData>>();
        assert_eq!(profile.progression.bank, 750);
        assert_eq!(profile.progression.insurance_deposit, 0);
        assert_eq!(app.world().resource::<CurrentMissionDeposit>().amount, 0);

        // Sending QuitMissionEvent again must not double-refund.
        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        let profile = app.world().resource::<Persistent<PlayerProfileData>>();
        assert_eq!(profile.progression.bank, 750);
        assert_eq!(profile.progression.insurance_deposit, 0);
    }

    #[test]
    fn quit_mission_dead_does_not_refund_and_clears_death_marker_after_check() {
        let tmp = TempProfilePath::new("quit_dead");
        let mut app = build_quit_test_app(&tmp.0, 500, 250, true);

        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        // Ordering check: refund_deposit_on_quit saw LocalPlayerDiedThisMission so bank
        // was NOT refunded, and reset_local_player_died subsequently cleared the marker.
        let profile = app.world().resource::<Persistent<PlayerProfileData>>();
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
            let mut profile = app
                .world_mut()
                .resource_mut::<Persistent<PlayerProfileData>>();
            profile.progression.insurance_deposit = 100;
        }
        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        let profile = app.world().resource::<Persistent<PlayerProfileData>>();
        assert_eq!(profile.progression.bank, 600);
        assert_eq!(profile.progression.insurance_deposit, 0);
    }
}
