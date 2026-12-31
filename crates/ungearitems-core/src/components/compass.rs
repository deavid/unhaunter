use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Replicated analog magnetic compass state (Spec 12 §3.1).
/// Pure analog: no Battery and no Electronic EMI sensitivity.
#[derive(Component, Debug, Clone, PartialEq, Serialize, Deserialize, Reflect, Default)]
#[reflect(Component)]
pub struct Compass {
    /// Current damped needle angle in radians (`0.0` = Map North `+Y`, clockwise positive).
    pub needle_angle_rad: f32,
    /// Angular velocity in rad/s for mechanical inertia spring.
    pub angular_vel: f32,
    /// True when within `<= 2.2` tiles of a hunting or manifesting ghost.
    pub spinning: bool,
    /// Local magnetic anomaly dipole magnitude (used for Steady vs Deflecting tag).
    pub anomaly_strength: f32,
}
