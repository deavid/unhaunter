use bevy::prelude::*;
use serde::{Deserialize, Serialize};

pub const BELT_SLOT_COUNT: usize = 4;
pub const DEFAULT_BACKPACK_CAPACITY: usize = 8;

/// Represents an object that is currently being held by the player.
#[derive(Component, Debug, Clone, Serialize, Deserialize, Reflect)]
#[reflect(Component, Default)]
#[component(map_entities)]
pub struct HeldObject {
    pub entity: Entity,
}

impl Default for HeldObject {
    fn default() -> Self {
        Self {
            entity: Entity::PLACEHOLDER,
        }
    }
}

/// Remaps the stored entity reference from one world's ID space to another.
impl bevy::ecs::entity::MapEntities for HeldObject {
    fn map_entities<M: bevy::ecs::entity::EntityMapper>(&mut self, mapper: &mut M) {
        self.entity = mapper.get_mapped(self.entity);
    }
}

/// Points to the entity currently selected in the player's single active hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Reflect)]
pub enum ActiveHandSlot {
    /// Clipped to tool belt slot `0..4`.
    Belt(u8),
    /// Held temporarily unclipped in the hand because the 4-slot belt was full on grab.
    Overflow(Entity),
}

impl bevy::ecs::entity::MapEntities for ActiveHandSlot {
    fn map_entities<M: bevy::ecs::entity::EntityMapper>(&mut self, mapper: &mut M) {
        if let ActiveHandSlot::Overflow(entity) = self {
            *entity = mapper.get_mapped(*entity);
        }
    }
}

/// Player's carried equipment across 4 layers:
/// - `belt`: 4 flexible quick-access slots (`[1]`–`[4]`); clipped items stay active if left on
///   (governed by the 1-active-light-on-body rule for light emitters).
/// - `active_slot`: single active selection, supporting either a belt slot index or a temporary
///   unclipped `Overflow(Entity)`.
/// - `backpack`: uniform grid (default len 8); items zipped inside are forced OFF / inactive.
/// - `held_item`: pickable map prop.
///
/// NOTE: `left_hand`, `right_hand`, and `inventory` are derived read-only mirror fields kept
/// in sync by `sync_legacy_mirrors()` (`left_hand = None`, `right_hand = resolved_active_hand()`,
/// `inventory` = all remaining belt + backpack entities) so sibling crates continue reading
/// carried state cleanly.
#[derive(Clone, Debug, Component, Serialize, Deserialize, Reflect)]
#[reflect(Component, Default)]
#[component(map_entities)]
pub struct PlayerGear {
    pub belt: [Option<Entity>; BELT_SLOT_COUNT],
    pub active_slot: Option<ActiveHandSlot>,
    pub backpack: Vec<Option<Entity>>,
    pub held_item: Option<HeldObject>,

    /// Derived read-only mirror (always `None` under single-selection). Do not mutate directly.
    pub left_hand: Option<Entity>,
    /// Derived read-only mirror of `resolved_active_hand()`. Do not mutate directly.
    pub right_hand: Option<Entity>,
    /// Derived read-only mirror of non-active belt items + backpack items. Do not mutate directly.
    pub inventory: Vec<Entity>,
}

impl Default for PlayerGear {
    fn default() -> Self {
        Self {
            belt: [None; BELT_SLOT_COUNT],
            active_slot: None,
            backpack: vec![None; DEFAULT_BACKPACK_CAPACITY],
            held_item: None,
            left_hand: None,
            right_hand: None,
            inventory: Vec::new(),
        }
    }
}

impl bevy::ecs::entity::MapEntities for PlayerGear {
    fn map_entities<M: bevy::ecs::entity::EntityMapper>(&mut self, mapper: &mut M) {
        for e in self.belt.iter_mut().flatten() {
            *e = mapper.get_mapped(*e);
        }
        if let Some(ref mut active) = self.active_slot {
            active.map_entities(mapper);
        }
        for e in self.backpack.iter_mut().flatten() {
            *e = mapper.get_mapped(*e);
        }
        if let Some(ref mut h) = self.held_item {
            h.map_entities(mapper);
        }
        self.sync_legacy_mirrors();
    }
}

impl PlayerGear {
    pub fn ensure_backpack_capacity(&mut self) {
        if self.backpack.len() < DEFAULT_BACKPACK_CAPACITY {
            self.backpack.resize(DEFAULT_BACKPACK_CAPACITY, None);
        }
    }

    pub fn resolve_active_slot(&self, active: Option<ActiveHandSlot>) -> Option<Entity> {
        match active {
            Some(ActiveHandSlot::Belt(idx)) => self.belt.get(idx as usize).copied().flatten(),
            Some(ActiveHandSlot::Overflow(entity)) => Some(entity),
            None => None,
        }
    }

    pub fn resolved_active_hand(&self) -> Option<Entity> {
        self.resolve_active_slot(self.active_slot)
    }

    pub fn active_belt_index(&self) -> Option<usize> {
        match self.active_slot {
            Some(ActiveHandSlot::Belt(i)) if (i as usize) < BELT_SLOT_COUNT => {
                self.belt[i as usize].map(|_| i as usize)
            }
            _ => None,
        }
    }

    pub fn overflow_entity(&self) -> Option<Entity> {
        match self.active_slot {
            Some(ActiveHandSlot::Overflow(e)) => Some(e),
            _ => None,
        }
    }

    /// Recomputes the read-only mirror fields (`left_hand`, `right_hand`, `inventory`).
    pub fn sync_legacy_mirrors(&mut self) {
        let active = self.resolved_active_hand();
        self.left_hand = None;
        self.right_hand = active;

        let mut inv = Vec::new();
        for e in self.belt.iter().copied().flatten() {
            if Some(e) != active {
                inv.push(e);
            }
        }
        for e in self.backpack.iter().copied().flatten() {
            if Some(e) != active && !inv.contains(&e) {
                inv.push(e);
            }
        }
        self.inventory = inv;
    }

    pub fn belt_slot_of(&self, entity: Entity) -> Option<usize> {
        self.belt.iter().position(|s| *s == Some(entity))
    }

    pub fn backpack_slot_of(&self, entity: Entity) -> Option<usize> {
        self.backpack.iter().position(|s| *s == Some(entity))
    }

    pub fn is_in_backpack(&self, entity: Entity) -> bool {
        self.backpack_slot_of(entity).is_some()
    }

    pub fn contains_entity(&self, entity: Entity) -> bool {
        self.belt_slot_of(entity).is_some()
            || self.overflow_entity() == Some(entity)
            || self.is_in_backpack(entity)
            || self.held_item.as_ref().is_some_and(|h| h.entity == entity)
    }

    /// All gear entities carried across belt, overflow hand, and backpack (excludes `held_item`).
    pub fn all_gear_entities(&self) -> Vec<Entity> {
        let mut out = Vec::with_capacity(BELT_SLOT_COUNT + self.backpack.len() + 1);
        for e in self.belt.iter().copied().flatten() {
            if !out.contains(&e) {
                out.push(e);
            }
        }
        if let Some(e) = self.overflow_entity()
            && !out.contains(&e)
        {
            out.push(e);
        }
        for e in self.backpack.iter().copied().flatten() {
            if !out.contains(&e) {
                out.push(e);
            }
        }
        out
    }

    pub fn first_free_belt_slot(&self) -> Option<usize> {
        self.belt.iter().position(Option::is_none)
    }

    pub fn first_free_backpack_slot(&self) -> Option<usize> {
        self.backpack.iter().position(Option::is_none)
    }

    pub fn is_belt_full(&self) -> bool {
        self.first_free_belt_slot().is_none()
    }

    pub fn is_backpack_full(&self) -> bool {
        self.first_free_backpack_slot().is_none()
    }

    /// Select the item at `belt[slot]` into `active_slot`.
    /// Returns `(equipped_entity, displaced_overflow_to_drop)`.
    pub fn draw_belt_slot(&mut self, slot: usize) -> (Option<Entity>, Option<Entity>) {
        if slot >= BELT_SLOT_COUNT {
            return (None, None);
        }
        let Some(entity) = self.belt[slot] else {
            return (None, None);
        };
        let displaced_overflow = self.overflow_entity();
        self.active_slot = Some(ActiveHandSlot::Belt(slot as u8));
        self.sync_legacy_mirrors();
        (Some(entity), displaced_overflow)
    }

    /// Place a newly grabbed floor gear item into the first free belt slot (selecting it if
    /// empty-handed), else into `ActiveHandSlot::Overflow(entity)`.
    /// Returns any displaced overflow entity that must be dropped back onto the floor.
    pub fn place_grabbed_gear(&mut self, entity: Entity) -> Option<Entity> {
        if let Some(slot) = self.first_free_belt_slot() {
            self.belt[slot] = Some(entity);
            if self.resolved_active_hand().is_none() {
                self.active_slot = Some(ActiveHandSlot::Belt(slot as u8));
            }
            self.sync_legacy_mirrors();
            None
        } else {
            let displaced = self.overflow_entity();
            self.active_slot = Some(ActiveHandSlot::Overflow(entity));
            self.sync_legacy_mirrors();
            displaced
        }
    }

    /// Pack a gear item (e.g. from the Van loadout) into a specific belt slot, replacing any existing item.
    pub fn set_belt_slot(&mut self, slot: usize, entity: Option<Entity>) -> Option<Entity> {
        if slot >= BELT_SLOT_COUNT {
            return None;
        }
        let prev = self.belt[slot];
        self.belt[slot] = entity;

        // Clear active pointer if it pointed to this belt slot.
        if self.active_slot == Some(ActiveHandSlot::Belt(slot as u8)) {
            self.active_slot = None;
        }
        if entity.is_some() && self.resolved_active_hand().is_none() {
            self.active_slot = Some(ActiveHandSlot::Belt(slot as u8));
        }
        self.sync_legacy_mirrors();
        prev
    }

    /// Pack a gear item into a specific backpack slot, returning any displaced item.
    pub fn set_backpack_slot(&mut self, slot: usize, entity: Option<Entity>) -> Option<Entity> {
        self.ensure_backpack_capacity();
        if slot >= self.backpack.len() {
            return None;
        }
        let prev = self.backpack[slot];
        self.backpack[slot] = entity;
        self.sync_legacy_mirrors();
        prev
    }

    /// Van auto-pack helper: places item into first free belt slot, else first free backpack slot.
    pub fn add_gear_auto(&mut self, entity: Entity) -> bool {
        self.ensure_backpack_capacity();
        if let Some(slot) = self.first_free_belt_slot() {
            self.set_belt_slot(slot, Some(entity));
            true
        } else if let Some(slot) = self.first_free_backpack_slot() {
            self.set_backpack_slot(slot, Some(entity));
            true
        } else {
            false
        }
    }

    /// Swap a backpack slot with a belt slot (either can be empty).
    /// Returns `(moved_into_backpack, moved_into_belt)` on success.
    pub fn swap_backpack_and_belt(
        &mut self,
        bag_slot: usize,
        belt_slot: usize,
    ) -> Option<(Option<Entity>, Option<Entity>)> {
        self.ensure_backpack_capacity();
        if bag_slot >= self.backpack.len() || belt_slot >= BELT_SLOT_COUNT {
            return None;
        }
        let bag_entity = self.backpack[bag_slot];
        let belt_entity = self.belt[belt_slot];
        if bag_entity.is_none() && belt_entity.is_none() {
            return None;
        }

        // If the swapped-out belt item was selected, clear the pointer before potentially re-selecting.
        if self.active_slot == Some(ActiveHandSlot::Belt(belt_slot as u8)) {
            self.active_slot = None;
        }

        self.backpack[bag_slot] = belt_entity;
        self.belt[belt_slot] = bag_entity;

        // If empty-handed (either already or because the active slot was just swapped), select the incoming item.
        if bag_entity.is_some() && self.resolved_active_hand().is_none() {
            self.active_slot = Some(ActiveHandSlot::Belt(belt_slot as u8));
        }

        self.sync_legacy_mirrors();
        Some((belt_entity, bag_entity))
    }

    /// Tuck the unclipped Overflow item into an empty backpack slot.
    pub fn tuck_overflow_into_backpack(&mut self, bag_slot: usize) -> Option<Entity> {
        self.ensure_backpack_capacity();
        if bag_slot >= self.backpack.len() || self.backpack[bag_slot].is_some() {
            return None;
        }
        let entity = self.overflow_entity()?;
        self.backpack[bag_slot] = Some(entity);
        self.active_slot = None;
        self.sync_legacy_mirrors();
        Some(entity)
    }

    /// Clip the unclipped Overflow item directly into an empty belt slot and select that slot.
    pub fn clip_overflow_to_belt(&mut self, slot: usize) -> Option<Entity> {
        if slot >= BELT_SLOT_COUNT || self.belt[slot].is_some() {
            return None;
        }
        let entity = self.overflow_entity()?;
        self.belt[slot] = Some(entity);
        self.active_slot = Some(ActiveHandSlot::Belt(slot as u8));
        self.sync_legacy_mirrors();
        Some(entity)
    }

    /// Removes `entity` from whichever layer contains it (belt, overflow hand, backpack, or held prop).
    pub fn remove_entity(&mut self, entity: Entity) -> bool {
        let mut removed = false;
        if let Some(slot) = self.belt_slot_of(entity) {
            self.belt[slot] = None;
            if self.active_slot == Some(ActiveHandSlot::Belt(slot as u8)) {
                self.active_slot = None;
            }
            removed = true;
        }
        if self.overflow_entity() == Some(entity) {
            self.active_slot = None;
            removed = true;
        }
        if let Some(bag_slot) = self.backpack_slot_of(entity) {
            self.backpack[bag_slot] = None;
            removed = true;
        }
        if self.held_item.as_ref().is_some_and(|h| h.entity == entity) {
            self.held_item = None;
            removed = true;
        }
        if removed {
            self.sync_legacy_mirrors();
        }
        removed
    }

    /// Clears a belt slot and returns its removed entity.
    pub fn clear_belt_slot(&mut self, slot: usize) -> Option<Entity> {
        if slot >= BELT_SLOT_COUNT {
            return None;
        }
        let e = self.belt[slot].take()?;
        if self.active_slot == Some(ActiveHandSlot::Belt(slot as u8)) {
            self.active_slot = None;
        }
        self.sync_legacy_mirrors();
        Some(e)
    }

    /// Clears a backpack slot and returns its removed entity.
    pub fn clear_backpack_slot(&mut self, slot: usize) -> Option<Entity> {
        if slot >= self.backpack.len() {
            return None;
        }
        let e = self.backpack[slot].take()?;
        self.sync_legacy_mirrors();
        Some(e)
    }

    /// Clears the currently selected entity (removing it from belt or overflow) and returns it.
    pub fn clear_active_hand(&mut self) -> Option<Entity> {
        let e = self.resolved_active_hand()?;
        self.remove_entity(e);
        Some(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ent(id: u32) -> Entity {
        Entity::from_bits(id as u64)
    }

    #[test]
    fn single_selection_defaults_to_belt_zero_and_syncs_legacy_mirrors() {
        let mut g = PlayerGear::default();
        let flashlight = ent(1);
        let uv = ent(2);
        let thermo = ent(3);
        let emf = ent(4);

        assert!(g.add_gear_auto(flashlight));
        assert!(g.add_gear_auto(uv));
        assert!(g.add_gear_auto(thermo));
        assert!(g.add_gear_auto(emf));

        // Mission-start default: belt[0] is selected.
        assert_eq!(g.active_slot, Some(ActiveHandSlot::Belt(0)));
        assert_eq!(g.active_belt_index(), Some(0));
        assert_eq!(g.resolved_active_hand(), Some(flashlight));
        assert_eq!(g.left_hand, None);
        assert_eq!(g.right_hand, Some(flashlight));
        assert_eq!(g.inventory, vec![uv, thermo, emf]);

        // Selecting belt[2] updates single active selection without moving items.
        let (equipped, dropped) = g.draw_belt_slot(2);
        assert_eq!(equipped, Some(thermo));
        assert_eq!(dropped, None);
        assert_eq!(g.active_slot, Some(ActiveHandSlot::Belt(2)));
        assert_eq!(g.active_belt_index(), Some(2));
        assert_eq!(g.resolved_active_hand(), Some(thermo));
        assert_eq!(g.left_hand, None);
        assert_eq!(g.right_hand, Some(thermo));
        assert_eq!(g.inventory, vec![flashlight, uv, emf]);
    }

    #[test]
    fn overflow_hand_and_drop_on_draw() {
        let mut g = PlayerGear::default();
        for i in 0..4 {
            assert!(g.place_grabbed_gear(ent(i + 1)).is_none());
        }
        assert!(g.is_belt_full());
        assert_eq!(g.active_belt_index(), Some(0));

        // 5th item enters Overflow and becomes the active selection (belt remains untouched).
        let extra_tool = ent(5);
        assert_eq!(g.place_grabbed_gear(extra_tool), None);
        assert_eq!(g.overflow_entity(), Some(extra_tool));
        assert_eq!(g.active_belt_index(), None);
        assert_eq!(g.resolved_active_hand(), Some(extra_tool));

        // Drawing belt slot 1 displaces the unclipped overflow item back to floor.
        let (eq, dropped) = g.draw_belt_slot(1);
        assert_eq!(eq, Some(ent(2)));
        assert_eq!(dropped, Some(extra_tool));
        assert_eq!(g.overflow_entity(), None);
        assert_eq!(g.active_belt_index(), Some(1));
        assert_eq!(g.resolved_active_hand(), Some(ent(2)));
    }

    #[test]
    fn backpack_swap_and_tuck_overflow() {
        let mut g = PlayerGear::default();
        let light = ent(10);
        let tool1 = ent(11);
        let tool2 = ent(12);
        let overflow = ent(13);

        g.set_belt_slot(0, Some(light));
        g.set_belt_slot(1, Some(tool1));
        g.set_backpack_slot(0, Some(tool2));
        g.draw_belt_slot(1);

        // Swap belt[1] (tool1, active) <-> backpack[0] (tool2).
        let res = g.swap_backpack_and_belt(0, 1);
        assert_eq!(res, Some((Some(tool1), Some(tool2))));
        assert_eq!(g.belt[1], Some(tool2));
        assert_eq!(g.backpack[0], Some(tool1));
        assert_eq!(g.resolved_active_hand(), Some(tool2));

        // Move belt[1] into empty backpack[1] to intentionally free belt slot.
        let res2 = g.swap_backpack_and_belt(1, 1);
        assert_eq!(res2, Some((Some(tool2), None)));
        assert_eq!(g.belt[1], None);
        assert_eq!(g.backpack[1], Some(tool2));
        assert_eq!(g.resolved_active_hand(), None);

        // Tuck overflow directly into empty backpack[2].
        g.active_slot = Some(ActiveHandSlot::Overflow(overflow));
        g.sync_legacy_mirrors();
        assert_eq!(g.tuck_overflow_into_backpack(2), Some(overflow));
        assert_eq!(g.backpack[2], Some(overflow));
        assert_eq!(g.overflow_entity(), None);
        assert_eq!(g.resolved_active_hand(), None);
    }

    #[test]
    fn van_auto_pack_fills_belt_then_backpack() {
        let mut g = PlayerGear::default();
        for i in 0..12 {
            assert!(g.add_gear_auto(ent(100 + i)));
        }
        assert!(g.is_belt_full());
        assert!(g.is_backpack_full());
        assert!(!g.add_gear_auto(ent(999)));
        assert_eq!(g.all_gear_entities().len(), 12);
        assert_eq!(g.active_slot, Some(ActiveHandSlot::Belt(0)));
    }
}
