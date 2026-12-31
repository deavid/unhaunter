use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Replicated state of a directional infrared tripwire `MotionSensor` (Spec 12 §2).
#[derive(Component, Debug, Clone, PartialEq, Serialize, Deserialize, Reflect)]
#[reflect(Component)]
pub struct MotionSensor {
    /// Ray-clipped effective infrared beam length in tiles (`0.0..=4.5`).
    pub effective_beam_len: f32,
    /// Normalized horizontal beam direction `[dx, dy]`.
    pub beam_dir: [f32; 2],
    /// Seconds elapsed since the beam was last tripped (authority-ticked, clock-skew-free),
    /// or `None` if never tripped.
    pub secs_since_trip: Option<f32>,
    /// Cumulative number of trips recorded.
    pub trip_count: u32,
    /// Remaining arming grace delay in seconds (`1.5s` right after floor deployment).
    pub arming_grace_secs: f32,
    /// Internal edge tracker for floor deployment arming grace.
    pub was_deployed: bool,
}

impl Default for MotionSensor {
    fn default() -> Self {
        Self {
            effective_beam_len: 4.5,
            beam_dir: [1.0, 0.0],
            secs_since_trip: None,
            trip_count: 0,
            arming_grace_secs: 0.0,
            was_deployed: false,
        }
    }
}
