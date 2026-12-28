use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Server-authoritative hazard orb spawned by an agitated or hunting ghost.
///
/// Uses `f32` elapsed/lifetime fields rather than `Timer` (Rule D).
#[derive(Component, Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, Reflect)]
#[reflect(Component, Default)]
pub struct MiasmaHazardOrb {
    pub velocity: Vec2,
    pub time_alive: f32,
    pub max_lifetime: f32,
    pub phase_offset: f32,
}
