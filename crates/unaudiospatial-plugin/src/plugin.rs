use crate::health::{
    AudioHealthMonitorState, AudioHealthNode, report_audio_health,
    reset_audio_health_on_stream_restart, spawn_audio_health_monitor, wire_audio_health_monitor,
};
use crate::metrics;
use crate::systems::*;
use bevy::prelude::*;
use bevy_asset_loader::prelude::*;
use bevy_seedling::SeedlingSystems;
use bevy_seedling::nodes::itd::ItdNode;
use bevy_seedling::prelude::*;
use unaudiospatial_core::acoustics::{ActiveAudioMonitor, RoomAcousticTracker};
use unaudiospatial_core::assets::MissionAssets;
use unaudiospatial_core::events::{LocalSoundEvent, SoundEvent};
use unaudiospatial_core::listener::{AcousticZone, SpatialListener};
use uncommon_states_core::UIContextState;

pub struct UnhaunterSpatialAudioPlugin {
    pub enable: bool,
}

#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnSpatialPool;

fn setup_unspatial_pool(mut commands: Commands) {
    commands
        .spawn((
            SamplerPool(UnSpatialPool),
            Name::new("UnHaunter Spatial Pool"),
            sample_effects![
                VolumeNode::default(),
                SpatialBasicNode::default(),
                ItdNode::default()
            ],
            PoolSize(16..=64),
        ))
        .connect(SoundEffectsBus);
}

impl Plugin for UnhaunterSpatialAudioPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<SpatialListener>();
        app.register_type::<AcousticZone>();
        app.init_resource::<RoomAcousticTracker>();
        app.init_resource::<ActiveAudioMonitor>();
        app.add_message::<SoundEvent>();
        app.add_message::<LocalSoundEvent>();
        app.add_systems(OnExit(UIContextState::InGame), clear_room_acoustics);
        app.add_systems(Update, tick_room_acoustics);

        if self.enable {
            app.insert_resource(AudioHealthMonitorState::new());
            app.add_observer(reset_audio_health_on_stream_restart);
            app.register_simple_node::<AudioHealthNode>();
            app.add_loading_state(
                LoadingState::new(UIContextState::EngineBoot).load_collection::<MissionAssets>(),
            );
            app.add_systems(Startup, (setup_unspatial_pool, spawn_audio_health_monitor));
            app.add_systems(
                Last,
                wire_audio_health_monitor
                    .after(SeedlingSystems::Connect)
                    .before(SeedlingSystems::Flush),
            );
            app.add_systems(Update, (attach_flat_audio, report_audio_health));
            app.add_systems(
                Update,
                (
                    local_spatial_audio_playback,
                    spatial_audio_playback,
                    replicated_spatial_audio_playback,
                    update_spatial_audio,
                    monitor_audio_pileup,
                    process_audio_delayed_despawns,
                )
                    .run_if(in_state(UIContextState::InGame)),
            );
        }

        metrics::register_all(app);
    }
}
