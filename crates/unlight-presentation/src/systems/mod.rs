pub(crate) mod power_visuals;
pub(crate) mod sprites;
pub(crate) mod tiles;

use bevy::prelude::*;
use uncommon_states_core::UIContextState;
use unlight_core::sets::LightUpdateSet;
use unmission_core::types::SimulationState;

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<power_visuals::LastPowerVisualState>()
        .init_resource::<tiles::TileWriteBudgetState>()
        .add_systems(
            OnExit(UIContextState::InGame),
            (
                power_visuals::reset_last_power_visual_state,
                tiles::reset_tile_write_budget_state,
            ),
        )
        .add_systems(
            OnEnter(SimulationState::TearingDown),
            (
                power_visuals::reset_last_power_visual_state,
                tiles::reset_tile_write_budget_state,
            ),
        )
        .add_systems(
            PostUpdate,
            (
                power_visuals::update_power_visuals,
                tiles::apply_lighting_to_tiles_system,
                sprites::apply_lighting_to_sprites_system,
                sprites::highlight_placement_tiles_system,
            )
                .chain()
                .in_set(LightUpdateSet::Apply),
        );
}
