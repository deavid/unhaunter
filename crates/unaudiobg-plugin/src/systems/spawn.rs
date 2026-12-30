use bevy::prelude::*;
use bevy_seedling::prelude::*;
use unaudiobg_core::components::{GameSound, SoundType};

use crate::pools::{BGAudioPool, InsaneAudioPool};
use crate::systems::insane_filter::InsaneLowpassNode;

/// Spawns the managed background audio track entities at startup, initially silent.
/// `sounds/ambient-clean.ogg` (exterior air bed) is unified into `ExteriorWeatherBus`
/// in `unworldaudio-plugin`, so only interior house, heartbeat, and sanity tracks live here.
/// These entities are never despawned; their volumes are controlled by the audio system.
pub(crate) fn spawn_background_tracks(mut commands: Commands, asset_server: Res<AssetServer>) {
    let initial_volume = Volume::Decibels(-96.0);
    debug!("spawn_background_tracks");
    // BackgroundHouse
    commands.spawn((
        SamplePlayer::new(asset_server.load("sounds/background-noise-house-1.ogg")).looping(),
        sample_effects![VolumeNode {
            volume: initial_volume,
            ..default()
        }],
        GameSound {
            class: SoundType::BackgroundHouse,
        },
        BGAudioPool,
    ));

    // HeartBeat
    commands.spawn((
        SamplePlayer::new(asset_server.load("sounds/heartbeat-1.ogg")).looping(),
        sample_effects![VolumeNode {
            volume: initial_volume,
            ..default()
        }],
        GameSound {
            class: SoundType::HeartBeat,
        },
        BGAudioPool,
    ));

    // Insane (1-pole 100 Hz low-pass lead-in -> full-band fade-in)
    commands.spawn((
        SamplePlayer::new(asset_server.load("sounds/insane-1.ogg")).looping(),
        sample_effects![
            InsaneLowpassNode::default(),
            VolumeNode {
                volume: initial_volume,
                ..default()
            }
        ],
        GameSound {
            class: SoundType::Insane,
        },
        InsaneAudioPool,
    ));
}

/// Silences all background audio tracks when exiting InGame state.
/// Sets volumes to zero without despawning entities.
pub(crate) fn silence_background_tracks(
    game_sound_query: Query<&SampleEffects, With<GameSound>>,
    mut q_volume: Query<&mut VolumeNode>,
) {
    for effects in &game_sound_query {
        if let Ok(mut volume_node) = q_volume.get_effect_mut(effects) {
            debug!("silence_background_tracks");
            volume_node.volume = Volume::Linear(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_background_tracks_excludes_ambient_clean_street_track() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_asset::<AudioSample>();
        app.add_systems(Startup, spawn_background_tracks);

        app.update();

        let classes: Vec<&SoundType> = app
            .world_mut()
            .query::<&GameSound>()
            .iter(app.world())
            .map(|gs| &gs.class)
            .collect();

        assert!(classes.contains(&&SoundType::BackgroundHouse));
        assert!(classes.contains(&&SoundType::HeartBeat));
        assert!(classes.contains(&&SoundType::Insane));
        assert!(
            !classes.contains(&&SoundType::BackgroundStreet),
            "BackgroundStreet (ambient-clean.ogg) must be unified into ExteriorWeatherBus, not double-spawned in unaudiobg-plugin"
        );
    }

    #[test]
    fn insane_track_uses_dedicated_insane_audio_pool_with_matching_effect_shape() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_asset::<AudioSample>();
        app.add_systems(
            Startup,
            (crate::pools::create_pools, spawn_background_tracks),
        );

        app.update();

        // Verify InsaneAudioPool is spawned with [InsaneLowpassNode, VolumeNode]
        let mut pool_query = app
            .world_mut()
            .query::<(&SamplerPool<InsaneAudioPool>, &SampleEffects)>();
        let (_, pool_effects) = pool_query
            .single(app.world())
            .expect("InsaneAudioPool must be registered");
        assert_eq!(pool_effects.len(), 2);
        assert!(
            app.world()
                .get::<InsaneLowpassNode>(pool_effects[0])
                .is_some(),
            "InsaneAudioPool slot 0 must be InsaneLowpassNode"
        );
        assert!(
            app.world().get::<VolumeNode>(pool_effects[1]).is_some(),
            "InsaneAudioPool slot 1 must be VolumeNode"
        );

        // Verify SoundType::Insane spawns into InsaneAudioPool (never BGAudioPool)
        let mut insane_query = app.world_mut().query::<(
            &GameSound,
            &SampleEffects,
            Has<InsaneAudioPool>,
            Has<BGAudioPool>,
        )>();
        let insane_entry = insane_query
            .iter(app.world())
            .find(|(gs, _, _, _)| gs.class == SoundType::Insane)
            .expect("SoundType::Insane entity must exist");
        assert!(insane_entry.2, "SoundType::Insane must use InsaneAudioPool");
        assert!(
            !insane_entry.3,
            "SoundType::Insane must NOT use BGAudioPool"
        );
        assert_eq!(insane_entry.1.len(), 2);
        assert!(
            app.world()
                .get::<InsaneLowpassNode>(insane_entry.1[0])
                .is_some(),
            "SoundType::Insane must retain InsaneLowpassNode at slot 0"
        );
        assert!(
            app.world().get::<VolumeNode>(insane_entry.1[1]).is_some(),
            "SoundType::Insane must retain VolumeNode at slot 1"
        );

        // Verify BackgroundHouse & HeartBeat remain in BGAudioPool
        for (gs, effects, in_insane_pool, in_bg_pool) in insane_query.iter(app.world()) {
            if gs.class != SoundType::Insane {
                assert!(in_bg_pool);
                assert!(!in_insane_pool);
                assert_eq!(effects.len(), 1);
            }
        }
    }
}
