use bevy::prelude::*;
use bevy_seedling::prelude::{PoolLabel, SamplerPool, Volume, VolumeNode, sample_effects};

#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WorldAudioPool;

fn create_world_audio_pool(mut commands: Commands) {
    commands.spawn((
        SamplerPool(WorldAudioPool),
        sample_effects![VolumeNode {
            volume: Volume::Linear(1.0),
            ..Default::default()
        }],
    ));
}

pub struct UnhaunterWorldAudioPlugin;

impl Plugin for UnhaunterWorldAudioPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, create_world_audio_pool);
        super::mundane_house::app_setup(app);
        super::weather_bus::app_setup(app);
        super::debug_mixer_hud::app_setup(app);
    }
}
