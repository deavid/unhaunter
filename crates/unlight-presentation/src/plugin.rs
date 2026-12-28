use bevy::prelude::*;
use unboard_core::BoardUpdateSet;
use uncommon_states_core::UIContextState;
use unlight_core::resources::exhale_light::ExhaleLightPulses;
use unlight_core::sets::LightUpdateSet;
use unmission_core::types::SimulationState;

use crate::{metrics, systems};

/// Marker resource inserted during `--render-preview` to force full-map tile
/// and sprite lighting updates without distance culling or outside-wall hiding.
#[derive(Resource, Debug, Clone, Copy, Default)]
pub struct PreviewFullMapRender;

pub struct UnlightPresentationPlugin;

impl Plugin for UnlightPresentationPlugin {
    fn build(&self, app: &mut App) {
        metrics::register_all(app);
        app.init_resource::<ExhaleLightPulses>();
        app.configure_sets(
            PostUpdate,
            LightUpdateSet::Apply
                .after(BoardUpdateSet::Lighting)
                .after(LightUpdateSet::Gather)
                .run_if(in_state(UIContextState::InGame).and(in_state(SimulationState::Ready))),
        );
        systems::app_setup(app);
    }
}
