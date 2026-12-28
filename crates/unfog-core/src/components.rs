use bevy::prelude::*;
use unspatial_core::position::Position;

#[derive(Component, Debug, Clone)]
pub struct MiasmaSprite {
    /// Original position.
    pub base_position: Position,
    /// Radius of the circular motion.
    pub radius: f32,
    /// Speed of the circular motion.
    pub angular_speed: f32,
    /// Initial phase offset for circular motion.
    pub phase: f32,
    /// X offset for Perlin noise sampling
    pub noise_offset_x: f32,
    /// Y offset for Perlin noise sampling
    pub noise_offset_y: f32,
    /// How visible is this sprite of Miasma
    pub visibility: f32,
    /// How long has been visible
    pub time_alive: f32,
    /// Trigger for despawning
    pub despawn: bool,
    /// Despawning metric, when reaches zero despawns.
    pub life: f32,
    /// Velocity response to flow.
    pub vel_speed: f32,
    /// Speed of movement of the particle so it denoises the miasma velocity field.
    pub direction: Vec2,
    /// Initial spawn scale around which agitation pulsing oscillates.
    pub base_scale: f32,
    /// Smoothed local agitation level in `[0.0, 1.0]` for dt-independent IIR filtering.
    pub agitation: f32,
}

/// Generic component representing an entity that emits miasma pressure and exerts
/// radial, directional, or attractive velocity forces on the surrounding miasma grid.
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
pub struct MiasmaSource {
    /// Pressure added per second at the source's board cell.
    pub emission_rate: f32,
    /// Radial outward push strength within `repel_radius` tiles.
    pub repel_strength: f32,
    pub repel_radius: f32,
    /// Precomputed directional velocity push vector applied within `directional_radius` tiles.
    pub directional_push: Vec2,
    pub directional_radius: f32,
    /// Inward pull strength applied beyond `attract_min_radius` tiles.
    pub attract_strength: f32,
    pub attract_min_radius: f32,
    /// Localized danger agitation intensity in `[0.0, 1.0]` broadcast to nearby miasma sprites.
    pub agitation: f32,
    /// Radius (in tiles) over which `agitation` falls off smoothly.
    pub agitation_radius: f32,
}

/// Generic marker component for miasma hazards that are fairly visible to players.
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
pub struct VisibleMiasmaHazard;
