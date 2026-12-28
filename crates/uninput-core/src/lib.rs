pub mod components;
pub mod resources;
pub mod states;

use bevy::prelude::*;

/// System set for all input collection systems.
/// All systems that populate PlayerInput should run in this set.
/// Other systems should order themselves `.after(PlayerInputSet)` to ensure input is available.
#[derive(SystemSet, Debug, Hash, PartialEq, Eq, Clone)]
pub struct PlayerInputSet;

/// Sub-set of [`PlayerInputSet`] for hardware keyboard/mouse collection systems.
/// Automation plugins can run `.in_set(PlayerInputSet).after(PlayerInputCollectSet)`
/// so injected input deterministically runs after hardware readers and before consumers.
#[derive(SystemSet, Debug, Hash, PartialEq, Eq, Clone)]
pub struct PlayerInputCollectSet;
