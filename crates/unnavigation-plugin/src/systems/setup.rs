use bevy::prelude::*;
use uncommon_states_core::UIContextState;

use crate::systems::keyboard;
use crate::systems::waypoint;

pub(crate) fn app_setup_core(app: &mut App) {
    super::spawn::app_setup(app);

    app.add_systems(
        Update,
        // Stairs system runs last.
        keyboard::adjust_elevation_on_stairs
            .after(unplayer_core::authoritative::PlayerAuthoritativeLogicSet)
            .run_if(in_state(UIContextState::InGame)),
    );
}

pub(crate) fn app_setup_client(app: &mut App) {
    // Set up waypoint and navigation systems with proper ordering
    app.add_systems(
        Update,
        (
            // Waypoint systems handle all click-to-move and click-to-interact
            waypoint::create_waypoints_from_click,
            waypoint::resolve_movement_from_waypoints,
            waypoint::prune_stale_waypoints,
        )
            .chain()
            .in_set(uninput_core::PlayerInputSet)
            .in_set(uninput_core::PlayerInputCollectSet)
            .run_if(in_state(UIContextState::InGame)),
    );
}
