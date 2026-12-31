use crate::metrics;
use crate::systems::*;
use bevy::prelude::*;
use uncommon_states_core::UIContextState;
use unmission_core::types::SimulationState;

pub struct UnhaunterThermalPlugin;

impl Plugin for UnhaunterThermalPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MundaneThermalFixtures>()
            .add_systems(
                Update,
                temperature_update.run_if(in_state(SimulationState::Ready)),
            )
            .add_systems(
                Update,
                (
                    init_thermal_grid_allocation,
                    init_thermal_grid_content.after(init_thermal_grid_allocation),
                ),
            )
            .add_systems(OnExit(UIContextState::InGame), reset_thermal_grid);

        metrics::register_all(app);
    }
}
