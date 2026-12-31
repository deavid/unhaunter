use bevy::prelude::*;
use uncareer_core::events::{CareerDeathRecordedEvent, CareerRewardCalculatedEvent};
use uncommon_states_core::UIContextState;
use unmission_core::types::SummaryEnterSet;
use unprofile_core::events::DepositStakedEvent;
use unreplicon_core::resources::LocalPlayerRole;

mod profile_update;
mod reward;

pub(crate) fn app_setup(app: &mut App) {
    // 1. Initialize resources
    app.init_resource::<reward::CurrentMissionDeposit>();
    app.init_resource::<reward::ExposedGearValueCache>();

    // 2. Register events
    app.add_message::<CareerRewardCalculatedEvent>();
    app.add_message::<CareerDeathRecordedEvent>();
    app.add_message::<DepositStakedEvent>();

    // 3. Configure deterministic Summary entry ordering
    app.configure_sets(
        OnEnter(UIContextState::Summary),
        SummaryEnterSet::CalculateRewards.before(SummaryEnterSet::BuildUi),
    );

    // 4. Register systems
    app.add_systems(
        OnEnter(UIContextState::InGame),
        (
            reward::reset_local_player_died,
            reward::reset_exposed_gear_cache,
        ),
    );
    app.add_systems(
        Update,
        (
            profile_update::refund_deposit_on_quit,
            reward::reset_local_player_died,
        )
            .chain()
            .run_if(on_message::<unmission_core::events::QuitMissionEvent>),
    );
    app.add_systems(
        Update,
        (reward::store_deposit_stake, reward::record_career_death)
            .run_if(in_state(UIContextState::InGame).and(resource_exists::<LocalPlayerRole>)),
    );
    // Receive MissionExposedGearReport continuously so it is never dropped during the 2.5s
    // Concluding cinematic before OnEnter(Summary) executes.
    app.add_systems(
        Update,
        reward::receive_mission_exposed_gear_report.run_if(resource_exists::<LocalPlayerRole>),
    );

    // Persist career outcomes to PlayerProfileData (no-op on server: profile is None)
    app.add_systems(
        Update,
        (
            profile_update::apply_career_reward_to_profile,
            profile_update::apply_career_death_to_profile,
        )
            .run_if(resource_exists::<LocalPlayerRole>),
    );

    // Summary is local-only and is built on player-bearing nodes when the
    // summary screen is entered.
    app.add_systems(
        OnEnter(UIContextState::Summary),
        reward::calculate_and_emit_rewards
            .in_set(SummaryEnterSet::CalculateRewards)
            .run_if(resource_exists::<LocalPlayerRole>),
    );
}
