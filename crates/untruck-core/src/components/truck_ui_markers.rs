use bevy::prelude::*;
use ungear_core::types::gear::kind::GearKind;

/// Marker component for the root entity of the Truck UI panel.
#[derive(Component, Debug)]
pub struct TruckUI;

/// Marker component for the text node that displays the current ghost guess.
#[derive(Component, Debug)]
pub struct TruckUIGhostGuess;

/// Marker component attached to Van Inventory loadout buttons in the Truck UI.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct VanLoadoutButton(pub GearKind);
