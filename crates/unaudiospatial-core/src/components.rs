use bevy::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCategory {
    Effects,
    VoiceChat,
    Master,
}

#[derive(Component, Debug, Clone)]
pub struct FlatAudio {
    pub sound_file: String,
    pub volume_multiplier: f32,
    pub category: AudioCategory,
}

impl FlatAudio {
    /// Spawns a one-shot non-spatial UI/effects sound that auto-despawns after 1.0s.
    pub fn play_ui(commands: &mut Commands, sound_file: impl Into<String>, volume_multiplier: f32) {
        commands.spawn((
            Self {
                sound_file: sound_file.into(),
                volume_multiplier,
                category: AudioCategory::Effects,
            },
            SpatialAudioDelayedDespawn::new(1.0),
        ));
    }
}

/// Optional playback speed/pitch multiplier applied to a dry `FlatAudio` sample.
#[derive(Component, Debug, Clone, Copy)]
pub struct AudioPlaybackSpeed(pub f64);

#[derive(Component, Debug, Clone)]
pub struct SpatialAudioInstance {
    pub sound_file: String,
    pub is_reverb: bool,
    pub initial_volume: f32,
    pub spawn_time: f32,
    pub spawn_frame: u32,
    pub position: Option<unspatial_core::position::Position>,
    pub muffle_cutoff_cap_hz: Option<f32>,
}

#[derive(Component, Debug, Clone)]
pub struct SpatialAudioDelayedDespawn {
    pub timer: Timer,
}

impl SpatialAudioDelayedDespawn {
    pub fn new(duration_secs: f32) -> Self {
        Self {
            timer: Timer::from_seconds(duration_secs, TimerMode::Once),
        }
    }
}
