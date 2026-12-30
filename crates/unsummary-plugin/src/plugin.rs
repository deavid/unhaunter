use bevy::prelude::*;
use bevy_asset_loader::prelude::*;
use uncommon_states_core::UIContextState;
use unghost_core::events::GhostInteractionEvent;
use unmission_core::summary::SummaryData;
use unmission_core::types::{MissionExitSet, SimulationState, SummaryEnterSet};
use unreplicon_core::resources::LocalPlayerRole;

use crate::assets::SummaryAssets;
use crate::forensic::{
    SummaryBlueprintTextures, SummaryFloorState, capture_forensic_snapshot,
    clear_forensic_textures, track_ghost_throw_impacts, track_mission_economy_telemetry,
};
use crate::summary::{
    LastRenderedGearReceipt, SummaryRevealState, afk_timeout, cleanup, handle_continue_button,
    handle_floor_pill_clicks, handle_replay_button, insert_afk_timer, insert_reveal_state,
    keyboard, pulse_forensic_pins, record_death_to_summary, remove_afk_timer, remove_reveal_state,
    reset_last_gear_receipt, reset_summary_for_mission, setup, setup_ui, skip_reveal_on_click,
    store_mission_id, sweep_lingering_world_visuals, sync_floorplan_view, sync_gear_receipt_card,
    sync_replay_button_state, track_dead_ghosts, track_repellent_use, track_spawned_ghosts,
    update_score, update_summary_reveal, update_time, update_ui,
};

pub struct UnhaunterSummaryCorePlugin;

impl Plugin for UnhaunterSummaryCorePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SummaryData>()
            .init_resource::<SummaryBlueprintTextures>()
            .init_resource::<SummaryFloorState>()
            .add_message::<ungearitems_core::events::RepellentUsedEvent>()
            .add_message::<GhostInteractionEvent>()
            .configure_sets(
                OnExit(UIContextState::InGame),
                MissionExitSet::Snapshot.before(MissionExitSet::Teardown),
            )
            .add_systems(
                OnEnter(UIContextState::InGame),
                (reset_summary_for_mission, clear_forensic_textures)
                    .run_if(resource_exists::<LocalPlayerRole>),
            )
            .add_systems(
                OnEnter(SimulationState::TearingDown),
                capture_forensic_snapshot.run_if(resource_exists::<LocalPlayerRole>),
            )
            .add_systems(
                OnExit(UIContextState::InGame),
                capture_forensic_snapshot
                    .in_set(MissionExitSet::Snapshot)
                    .run_if(resource_exists::<LocalPlayerRole>),
            )
            .add_systems(
                FixedUpdate,
                update_time
                    .run_if(in_state(UIContextState::InGame))
                    .run_if(resource_exists::<LocalPlayerRole>),
            )
            .add_systems(
                Update,
                (
                    track_spawned_ghosts,
                    track_dead_ghosts,
                    track_repellent_use,
                    track_ghost_throw_impacts,
                    track_mission_economy_telemetry,
                )
                    .run_if(in_state(UIContextState::InGame))
                    .run_if(resource_exists::<LocalPlayerRole>),
            );
    }
}

pub struct UnhaunterSummaryPlugin;

impl Plugin for UnhaunterSummaryPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SummaryRevealState>()
            .init_resource::<LastRenderedGearReceipt>()
            .add_loading_state(
                LoadingState::new(UIContextState::EngineBoot).load_collection::<SummaryAssets>(),
            )
            .configure_sets(
                OnEnter(UIContextState::Summary),
                SummaryEnterSet::CalculateRewards.before(SummaryEnterSet::BuildUi),
            )
            .add_systems(
                OnEnter(UIContextState::Summary),
                (
                    sweep_lingering_world_visuals,
                    reset_last_gear_receipt,
                    setup,
                    store_mission_id,
                    setup_ui,
                    insert_afk_timer,
                    insert_reveal_state,
                )
                    .chain()
                    .in_set(SummaryEnterSet::BuildUi),
            )
            .add_systems(
                OnExit(UIContextState::Summary),
                (
                    cleanup,
                    remove_afk_timer,
                    remove_reveal_state,
                    reset_last_gear_receipt,
                    clear_forensic_textures,
                ),
            )
            .add_systems(
                Update,
                (
                    keyboard,
                    afk_timeout,
                    handle_continue_button,
                    skip_reveal_on_click,
                    sync_replay_button_state,
                    handle_replay_button,
                    handle_floor_pill_clicks,
                    sync_floorplan_view,
                    update_summary_reveal,
                    pulse_forensic_pins,
                    update_ui,
                    sync_gear_receipt_card,
                    update_score,
                    record_death_to_summary,
                )
                    .chain()
                    .run_if(in_state(UIContextState::Summary)),
            );
    }
}
