use crate::types::gear::equipment::VisualKey;
use crate::types::gear::kind::GearKind;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uninvestigation_core::evidence::Evidence;

/// The display name of an item.
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct ItemName(pub String);

impl ItemName {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }
}

/// A brief description of the item's functionality.
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct ItemDescription(pub String);

impl ItemDescription {
    pub fn new(desc: impl Into<String>) -> Self {
        Self(desc.into())
    }
}

/// The sprite index for the gear.
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct GearSprite(pub VisualKey);

/// Marker for items that are electronic and susceptible to EMI.
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct Electronic {
    /// 0.0 = immune, 1.0 = highly sensitive
    pub sensitivity: f32,
    /// Time remaining for glitch effect
    pub glitch_timer: f32,
    /// Current intensity (0.0 - 1.0)
    pub glitch_intensity: f32,
}

/// Battery functionality for powered items.
#[derive(Component, Debug, Clone, PartialEq, Serialize, Deserialize, Reflect, Default)]
#[reflect(Component)]
pub struct Battery {
    /// 0.0 to 1.0
    pub level: f32,
    /// Drain rate per second when active
    pub drain_rate: f32,
}

/// Replicated marker attached to gear entities currently docked on the Van equipment rack.
/// While docked, items are forced OFF and electronic items automatically recharge on the Van wall.
#[derive(
    Component, Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Reflect,
)]
#[reflect(Component, Default)]
pub struct DockedInVan;

/// Authority snapshot of the finite per-mission Van gear manifest spawned at mission start.
/// Maps each `GearKind` to its initial mission stock count (including starting player gear
/// drawn from the pool) for post-mission abandoned-gear accounting.
#[derive(Resource, Debug, Clone, Default, Reflect)]
#[reflect(Resource, Default)]
pub struct InitialVanManifest {
    pub counts: HashMap<GearKind, u32>,
    pub hydrated: bool,
}

/// Evidence sensor functionality (EMF, Thermometer, etc.)
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct EvidenceSensor {
    pub evidence: Evidence,
}

/// Tracks what evidence a piece of gear is currently "showing" to the player.
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct PerceivedClarity {
    /// 1.0 if status text is showing evidence, 0.0 otherwise.
    pub from_status_text: f32,
    /// 1.0 if the icon/sprite is showing evidence, 0.0 otherwise.
    pub from_icon: f32,
    /// 1.0 if audio is indicating evidence, 0.0 otherwise.
    pub from_sound: f32,
}

/// Marker for items that can be held in hands.
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct Handheld;

/// Current status text of the gear (e.g. "Reading: 5.0 mG")
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct StatusText(pub String);

/// Optional UI accent color for status readouts when a threshold or state is active.
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
pub struct StatusAccentColor(pub Option<Color>);

impl StatusText {
    pub fn update(
        &mut self,
        entity: Entity,
        commands: &mut Commands,
        is_refresh: bool,
        new_text: String,
    ) {
        if is_refresh {
            self.0 = new_text;
            // The entity may be despawned in the same frame (e.g., gear grabbed into inventory).
            // Queue as a closure so the command is silently skipped if the entity no longer exists.
            commands.queue(move |world: &mut World| {
                if let Ok(mut entity_mut) = world.get_entity_mut(entity) {
                    entity_mut.insert(StatusTextRefreshTimer(Timer::from_seconds(
                        1.0 / 15.0,
                        TimerMode::Once,
                    )));
                }
                // Entity was despawned (e.g. gear moved to inventory) — this is expected, skip silently.
            });
        }
    }
}

/// Tracks when to refresh the status text.
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct StatusTextRefreshTimer(pub Timer);
