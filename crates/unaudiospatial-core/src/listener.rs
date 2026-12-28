use bevy::prelude::*;

/// Marks the entity whose position is used as the reference point for spatial audio
/// (distance-based volume and panning).
///
/// Exactly one entity should carry this component at any time. It is managed
/// exclusively by `unaudiospatial-plugin`, which inserts it whenever `MainPlayer`
/// is added to an entity and removes it when `MainPlayer` is removed.
#[derive(Component, Debug, Default, Reflect)]
#[reflect(Component, Default)]
pub struct SpatialListener;

/// Generic acoustic-enclosure tag (e.g. inside a vehicle or sealed booth).
///
/// Spatial audio emitters tagged with `zone: Some(z)` are muffled (0.2x gain,
/// 400 Hz low-pass cap) for listeners whose `AcousticZone` does not match `z`.
#[derive(Component, Debug, Default, Clone, Copy, PartialEq, Eq, Reflect)]
#[reflect(Component, Default)]
pub struct AcousticZone(pub u8);
