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
