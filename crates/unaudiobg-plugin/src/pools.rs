use bevy::ecs::system::Commands;
use bevy::prelude::SpawnRelated;
use bevy_seedling::prelude::PoolLabel;
use bevy_seedling::prelude::PoolSize;
use bevy_seedling::prelude::SamplerPool;
use bevy_seedling::prelude::VolumeNode;
use bevy_seedling::prelude::sample_effects;

use crate::systems::insane_filter::InsaneLowpassNode;

#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct BGAudioPool;

/// Dedicated pool for `SoundType::Insane` whose effect shape matches
/// `[InsaneLowpassNode, VolumeNode]` so `bevy_seedling` never strips the 100 Hz LPF.
#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct InsaneAudioPool;

pub(crate) fn create_pools(mut commands: Commands) {
    commands.spawn((
        SamplerPool(BGAudioPool),
        sample_effects![VolumeNode {
            volume: bevy_seedling::prelude::Volume::Decibels(-120.0),
            ..Default::default()
        }],
    ));

    commands.spawn((
        SamplerPool(InsaneAudioPool),
        PoolSize(1..=4),
        sample_effects![
            InsaneLowpassNode::default(),
            VolumeNode {
                volume: bevy_seedling::prelude::Volume::Decibels(-120.0),
                ..Default::default()
            }
        ],
    ));
}
