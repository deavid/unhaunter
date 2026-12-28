use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use uninvestigation_core::ghost::GhostType;
use unspatial_core::position::Position;

use crate::components::playergear::HeldObject;
use crate::types::gear::equipment::Hand;
use crate::types::gear::kind::GearKind;

/// Action on a quick-access tool belt slot (`0..4`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BeltAction {
    /// Select the slot into the active hand; if already selected, toggle it.
    DrawOrToggle,
    /// Channeled deploy/drop onto the floor at `position` facing `direction`.
    Drop {
        position: [f32; 3],
        direction: [f32; 3],
    },
}

/// Reliable ordered client intent targeting a belt slot (`[1]`–`[4]`).
#[derive(Debug, Clone, Serialize, Deserialize, Message)]
pub struct RequestBeltAction {
    pub slot: u8,
    pub action: BeltAction,
}

/// Reliable ordered client intent to drop the unclipped Overflow Hand item onto the floor.
#[derive(Debug, Clone, Serialize, Deserialize, Message)]
pub struct RequestDropOverflow {
    pub position: [f32; 3],
    pub direction: [f32; 3],
}

/// Target for a backpack rummage transfer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BackpackSwapTarget {
    /// Swap `backpack[backpack_slot]` with `belt[slot]` (either may be empty).
    BeltSlot(u8),
    /// Tuck the unclipped Overflow Hand item into empty `backpack[backpack_slot]`.
    Overflow,
}

/// Reliable ordered client intent to complete a 2–3s backpack rummage swap/tuck.
#[derive(Debug, Clone, Serialize, Deserialize, Message)]
pub struct RequestBackpackSwap {
    pub backpack_slot: u8,
    pub target: BackpackSwapTarget,
}

/// Reliable ordered client intent notifying the server of rummage/channel audio start/stop
/// so nearby teammates hear zipper/rustling cues.
#[derive(Debug, Clone, Serialize, Deserialize, Message)]
pub struct RequestRummageAudio {
    pub active: bool,
}

/// Legacy export message retained only for type compatibility during transition.
#[derive(Debug, Clone, Serialize, Deserialize, Message, Reflect, Default)]
#[reflect(Default)]
pub struct ExportPlayerGearMessage {
    pub left_hand: Option<Entity>,
    pub right_hand: Option<Entity>,
    pub inventory: Vec<Entity>,
    pub held_item: Option<HeldObject>,
}

impl bevy::ecs::entity::MapEntities for ExportPlayerGearMessage {
    fn map_entities<M: bevy::ecs::entity::EntityMapper>(&mut self, mapper: &mut M) {
        if let Some(left_hand) = self.left_hand.as_mut() {
            *left_hand = mapper.get_mapped(*left_hand);
        }
        if let Some(right_hand) = self.right_hand.as_mut() {
            *right_hand = mapper.get_mapped(*right_hand);
        }
        for gear_entity in &mut self.inventory {
            *gear_entity = mapper.get_mapped(*gear_entity);
        }
        if let Some(held_item) = self.held_item.as_mut() {
            held_item.entity = mapper.get_mapped(held_item.entity);
        }
    }
}

/// One loadout action a client can request from the server while in the Van (instant packing).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TruckLoadoutAction {
    /// Equip a gear item from the van inventory into the first free belt slot, else backpack.
    AddGear(GearKind),
    /// Pack a gear item directly into belt slot `0..4`.
    AddToBelt { slot: u8, kind: GearKind },
    /// Clear and return the gear item from belt slot `0..4`.
    ClearBeltSlot(u8),
    /// Pack a gear item directly into backpack slot `0..8`.
    AddToBackpack { slot: u8, kind: GearKind },
    /// Clear and return the gear item from backpack slot `0..8`.
    ClearBackpackSlot(u8),
    /// Craft or refill repellent for the requested ghost type.
    CraftRepellent(GhostType),
    /// Unequip the item currently held in the given hand (legacy helper).
    ClearHand(Hand),
    /// Unequip the backpack item at the given index (legacy alias for `ClearBackpackSlot`).
    ClearInventorySlot(usize),
}

/// Sent by a client to request a Van loadout packing change.
/// Transmitted on `Channel::Ordered` for reliability.
#[derive(Debug, Clone, Serialize, Deserialize, Message)]
pub struct TruckLoadoutMessage {
    pub action: TruckLoadoutAction,
}

/// Authoritative pickup/drop/rummage audio decision emitted by the gear domain.
#[derive(Debug, Clone, Serialize, Deserialize, Message, Reflect)]
pub struct PlayerGearAudioMessage {
    pub sound_file: String,
    pub volume: f32,
    pub position: Position,
}

/// Remote camera command issued from the Mission Truck `Camera Feed` tab.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum RemoteCamAction {
    /// Toggles the deployed `Videocam`'s IR night-vision light (`Toggleable.is_on`).
    ToggleNightVision,
    /// Rotates `DeployedGear.direction` horizontally by `delta_radians` (clamped to `±π/2`).
    PanDelta(f32),
}

/// Reliable ordered client→server RPC to control a deployed `Videocam` remotely.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Message)]
pub struct RequestRemoteCamControl {
    pub entity: Entity,
    pub action: RemoteCamAction,
}

impl bevy::ecs::entity::MapEntities for RequestRemoteCamControl {
    fn map_entities<M: bevy::ecs::entity::EntityMapper>(&mut self, mapper: &mut M) {
        self.entity = mapper.get_mapped(self.entity);
    }
}
