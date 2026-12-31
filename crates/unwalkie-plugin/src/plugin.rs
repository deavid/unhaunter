use crate::dsp::WalkieRadioDspNode;
use crate::metrics;
use bevy::prelude::*;
use bevy_seedling::prelude::{
    PoolLabel, PoolSize, RegisterNode, SamplerPool, VolumeNode, sample_effects,
};
use uninvestigation_core::resources::potential_id_timer::PotentialIDTimer;
use unwalkie_core::events::hint::OnScreenHintEvent;
use unwalkie_core::events::walkie_types::WalkieTalkingEvent;

/// Dedicated audio pool for walkie-talkie voice playback so `bevy_seedling`
/// always routes `WalkieSoundState::Talking` through [`WalkieRadioDspNode`].
#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WalkiePool;

fn create_walkie_pool(mut commands: Commands) {
    commands.spawn((
        SamplerPool(WalkiePool),
        PoolSize(1..=4),
        sample_effects![WalkieRadioDspNode::default(), VolumeNode::default()],
    ));
}

/// Client-only plugin that handles audio playback, hints, and metrics.
pub struct UnhaunterWalkieCorePlugin;

impl Plugin for UnhaunterWalkieCorePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OnScreenHintEvent>();
        app.add_message::<WalkieTalkingEvent>();
        // WalkiePlay is initialized by unwalkie-logic's Plugin
        app.init_resource::<PotentialIDTimer>();
        metrics::register_all(app);
        crate::triggers::setup::app_setup(app);
    }
}

pub struct UnhaunterWalkiePlugin;

impl Plugin for UnhaunterWalkiePlugin {
    fn build(&self, app: &mut App) {
        app.register_node::<WalkieRadioDspNode>();
        app.add_systems(Startup, create_walkie_pool);
        crate::focus_ring_system::app_setup(app);
        crate::walkie_play::app_setup(app);
        crate::walkie_stats::app_setup(app);
        crate::walkie_level_stats::setup_walkie_level_systems(app);
    }
}
