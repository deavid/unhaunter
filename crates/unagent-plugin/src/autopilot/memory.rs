use crate::autopilot::{AutopilotState, thermal};
use crate::perception::classify_behavior_kind;
use bevy::prelude::*;
use std::collections::{HashMap, HashSet};
use unagent_core::{InvestigatorMemorySummary, RoomMemorySummary};
use unbehavior_core::behavior::{Behavior, Interactive};
use unbehavior_core::components::{Door, Light, Stairs};
use unbehavior_core::state::TileState;
use unboard_core::resources::{
    board_topology::{BoardCollisionField, BoardTopology},
    roomdb::RoomTopology,
    visibility_data::VisibilityData,
};
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::components::{
    core::{Electronic, StatusText},
    playergear::PlayerGear,
};
use ungear_core::types::gear::kind::GearKind;
use unghost_core::components::logic::ghost_breach::GhostBreach;
use unghost_core::difficulty_ext::DifficultyGhostExt;
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;
use uninvestigation_core::resources::current_evidence_readings::{
    CurrentEvidenceReadings, HIGH_CLARITY_THRESHOLD,
};
use unlight_core::resources::light_grid::LightGrid;
use unmission_core::types::SimulationState;
use unplayer_core::components::{MainPlayer, PlayerSprite};
use unspatial_core::orientation::Orientation;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;

const MAX_DANGER_EVENTS: usize = 20;
pub(crate) const FLAT_FLOOR_Z_EPSILON: f32 = 0.15;

/// Returns an integer-snapped floor position if `pos` is on a flat floor
/// (not mid-staircase), or `None` when `pos.z` is fractional.
pub(crate) fn flat_floor_anchor(pos: Position) -> Option<Position> {
    let floor_z = pos.z.round();
    if (pos.z - floor_z).abs() <= FLAT_FLOOR_Z_EPSILON {
        Some(Position {
            x: pos.x,
            y: pos.y,
            z: floor_z,
            visual_priority: pos.visual_priority,
        })
    } else {
        None
    }
}

/// Return `true` when `pos` lies on or within 1 tile of any known stair footprint.
pub(crate) fn is_pos_near_stair(pos: Position, known_stairs: &HashMap<u64, KnownObject>) -> bool {
    let bpos = pos.to_board_position();
    known_stairs.values().any(|s| {
        let sbp = s.pos.to_board_position();
        crate::autopilot::steering::is_near_stair_footprint(
            bpos.x,
            bpos.y,
            bpos.z,
            sbp.x,
            sbp.y,
            sbp.z,
            s.stair_offset.unwrap_or(0),
            s.orientation,
        )
    })
}

/// Returns an integer-snapped floor anchor only when `pos` is cleanly flat (`|z - round| <= 0.05`)
/// and NOT on or adjacent to any known stair footprint.
pub(crate) fn clean_flat_floor_anchor(
    pos: Position,
    known_stairs: &HashMap<u64, KnownObject>,
) -> Option<Position> {
    let snapped = flat_floor_anchor(pos)?;
    if (pos.z - snapped.z).abs() > 0.05 || is_pos_near_stair(pos, known_stairs) {
        return None;
    }
    Some(snapped)
}

#[derive(Clone, Debug)]
pub(crate) struct RoomMemory {
    pub(crate) name: String,
    pub(crate) visits: u32,
    pub(crate) dwell_secs: f32,
    pub(crate) min_temp_c: Option<f32>,
    pub(crate) max_temp_c: Option<f32>,
    pub(crate) max_emf: Option<f32>,
    pub(crate) glitch_seen: bool,
    pub(crate) non_orb_evidence_seen: bool,
    pub(crate) anchor_pos: Position,
}

#[derive(Clone, Debug)]
pub(crate) struct KnownObject {
    pub(crate) entity_bits: u64,
    pub(crate) entity: Entity,
    pub(crate) pos: Position,
    #[allow(dead_code)]
    pub(crate) kind: String,
    pub(crate) is_open: Option<bool>,
    pub(crate) is_on: Option<bool>,
    pub(crate) stair_offset: Option<i32>,
    pub(crate) orientation: Option<Orientation>,
}

#[derive(Default)]
pub(crate) struct InvestigatorMemory {
    pub(crate) visited_rooms: HashMap<String, RoomMemory>,
    pub(crate) known_doors: HashMap<u64, KnownObject>,
    pub(crate) known_switches: HashMap<u64, KnownObject>,
    pub(crate) known_breakers: HashMap<u64, KnownObject>,
    pub(crate) known_hiding_spots: HashMap<u64, KnownObject>,
    pub(crate) known_van_entry: Option<(Entity, Position)>,
    pub(crate) known_stairs: HashMap<u64, KnownObject>,
    pub(crate) explored_tiles: HashSet<[i32; 3]>,
    pub(crate) blacklisted_targets: HashMap<u64, f64>,
    pub(crate) pending_switch_checks: HashMap<u64, f64>,
    pub(crate) pending_switch_baseline_lux: HashMap<u64, f32>,
    pub(crate) switches_turned_off_externally: HashSet<u64>,
    pub(crate) breaker_likely_off: bool,
    pub(crate) safe_room: Option<String>,
    pub(crate) bookmarked_escape_spot: Option<(u64, Position)>,
    pub(crate) confirmed_evidence: Vec<String>,
    pub(crate) confirmed_evidences: HashSet<Evidence>,
    pub(crate) self_confirmed_evidences: HashSet<Evidence>,
    pub(crate) written_out_evidences: HashSet<Evidence>,
    pub(crate) last_shared_found: HashSet<Evidence>,
    pub(crate) ruled_out_evidences: HashSet<Evidence>,
    pub(crate) discarded_ghosts: HashSet<GhostType>,
    pub(crate) deduced_ghost: Option<GhostType>,
    pub(crate) possible_ghosts_count: usize,
    pub(crate) repellent_crafted: bool,
    pub(crate) ghost_expelled: bool,
    pub(crate) breach_room: Option<String>,
    pub(crate) sighted_breach_pos: Option<Position>,
    pub(crate) sighted_breach_room: Option<String>,
    pub(crate) breach_sight_hold_secs: f32,
    pub(crate) mission_phase: String,
    pub(crate) recent_danger_events: Vec<String>,
    pub(crate) thermal_samples: Vec<thermal::ThermalSample>,
}

impl InvestigatorMemory {
    pub(crate) fn reset(&mut self) {
        self.visited_rooms.clear();
        self.known_doors.clear();
        self.known_switches.clear();
        self.known_breakers.clear();
        self.known_hiding_spots.clear();
        self.known_van_entry = None;
        self.known_stairs.clear();
        self.explored_tiles.clear();
        self.blacklisted_targets.clear();
        self.pending_switch_checks.clear();
        self.pending_switch_baseline_lux.clear();
        self.switches_turned_off_externally.clear();
        self.breaker_likely_off = false;
        self.safe_room = None;
        self.bookmarked_escape_spot = None;
        self.confirmed_evidence.clear();
        self.confirmed_evidences.clear();
        self.self_confirmed_evidences.clear();
        self.written_out_evidences.clear();
        self.last_shared_found.clear();
        self.ruled_out_evidences.clear();
        self.discarded_ghosts.clear();
        self.deduced_ghost = None;
        self.possible_ghosts_count = 0;
        self.repellent_crafted = false;
        self.ghost_expelled = false;
        self.breach_room = None;
        self.sighted_breach_pos = None;
        self.sighted_breach_room = None;
        self.breach_sight_hold_secs = 0.0;
        self.mission_phase.clear();
        self.recent_danger_events.clear();
        self.thermal_samples.clear();
    }

    /// Record a `GhostBreach` directly spotted in line of sight, preserving an
    /// already-known room name if the same tile is re-observed without one.
    pub(crate) fn record_sighted_breach(&mut self, pos: Position, room: Option<String>) {
        let same_tile = self
            .sighted_breach_pos
            .is_some_and(|prev| prev.to_board_position() == pos.to_board_position());
        self.sighted_breach_pos = Some(pos);
        if room.is_some() || !same_tile {
            self.sighted_breach_room = room;
        }
    }

    pub(crate) fn sync_deduction(&mut self, difficulty_ghosts: &[GhostType]) {
        if difficulty_ghosts.is_empty() {
            return;
        }
        let possible = deduce_possible_ghosts_with_journal(
            difficulty_ghosts,
            &self.confirmed_evidences,
            &self.ruled_out_evidences,
            &self.discarded_ghosts,
        );
        self.possible_ghosts_count = possible.len();
        if possible.len() == 1 {
            self.deduced_ghost = Some(possible[0]);
        } else {
            self.deduced_ghost = None;
        }
    }

    /// Record that this bot has already written out `ev` to the shared journal.
    pub(crate) fn mark_evidence_written_out(&mut self, ev: Evidence) {
        self.written_out_evidences.insert(ev);
    }

    /// Import teammate-confirmed evidences, ruled-out evidences, and discarded ghosts
    /// from the replicated `GhostGuess` journal, returning how many new evidences were imported.
    pub(crate) fn sync_from_shared_journal(
        &mut self,
        found: &HashSet<Evidence>,
        missing: &HashSet<Evidence>,
        discarded: &HashSet<GhostType>,
        difficulty_ghosts: &[GhostType],
    ) -> usize {
        // Respect teammate ruled-out marks and explicit unchecks so the bot never fights the team.
        for &ev in missing {
            self.confirmed_evidences.remove(&ev);
            self.confirmed_evidence.retain(|label| label != ev.name());
            self.written_out_evidences.insert(ev);
        }
        for &ev in &self.last_shared_found {
            if !found.contains(&ev) {
                self.confirmed_evidences.remove(&ev);
                self.confirmed_evidence.retain(|label| label != ev.name());
                self.written_out_evidences.insert(ev);
            }
        }

        // Import teammate confirmations without adding to `self_confirmed_evidences`.
        let mut imported = 0;
        for &ev in found {
            if missing.contains(&ev) {
                continue;
            }
            if self.confirmed_evidences.insert(ev) {
                imported += 1;
            }
            let name = ev.name().to_string();
            if !self.confirmed_evidence.contains(&name) {
                self.confirmed_evidence.push(name);
            }
        }
        if imported > 0 {
            self.confirmed_evidence.sort();
        }
        self.ruled_out_evidences = missing.clone();
        self.discarded_ghosts = discarded.clone();
        self.last_shared_found = found.clone();
        self.sync_deduction(difficulty_ghosts);
        imported
    }

    /// Return locally confirmed evidences that are not yet reflected in `shared_found`,
    /// sorted deterministically.
    pub(crate) fn pending_journal_writeouts(
        &self,
        shared_found: &HashSet<Evidence>,
    ) -> Vec<Evidence> {
        let mut pending: Vec<Evidence> = self
            .self_confirmed_evidences
            .iter()
            .copied()
            .filter(|ev| {
                !shared_found.contains(ev)
                    && !self.ruled_out_evidences.contains(ev)
                    && !self.written_out_evidences.contains(ev)
            })
            .collect();
        pending.sort_by_key(|ev| ev.name());
        pending
    }

    pub(crate) fn confirm_evidence(
        &mut self,
        ev: Evidence,
        difficulty_ghosts: &[GhostType],
    ) -> bool {
        if self.ruled_out_evidences.contains(&ev) || self.written_out_evidences.contains(&ev) {
            self.self_confirmed_evidences.insert(ev);
            self.sync_deduction(difficulty_ghosts);
            return false;
        }
        if self.confirmed_evidences.contains(&ev) {
            self.self_confirmed_evidences.insert(ev);
            self.sync_deduction(difficulty_ghosts);
            return false;
        }
        if !difficulty_ghosts.is_empty() {
            let mut trial = self.confirmed_evidences.clone();
            trial.insert(ev);
            if deduce_possible_ghosts(difficulty_ghosts, &trial).is_empty() {
                warn!(
                    "Ignoring conflicting evidence {:?} against confirmed {:?} (would leave 0 ghosts)",
                    ev, self.confirmed_evidences
                );
                return false;
            }
        }
        self.self_confirmed_evidences.insert(ev);
        self.confirmed_evidences.insert(ev);
        let name = ev.name().to_string();
        if !self.confirmed_evidence.contains(&name) {
            self.confirmed_evidence.push(name);
            self.confirmed_evidence.sort();
        }
        self.sync_deduction(difficulty_ghosts);
        true
    }

    pub(crate) fn is_blacklisted(&self, entity_bits: u64, now_secs: f64) -> bool {
        self.blacklisted_targets
            .get(&entity_bits)
            .is_some_and(|&until| now_secs < until)
    }

    pub(crate) fn blacklist(&mut self, entity_bits: u64, until_secs: f64) {
        self.blacklisted_targets.insert(entity_bits, until_secs);
    }

    pub(crate) fn push_danger_event(&mut self, reason: &str) {
        if self.recent_danger_events.last().map(|s| s.as_str()) == Some(reason) {
            return;
        }
        self.recent_danger_events.push(reason.to_string());
        while self.recent_danger_events.len() > MAX_DANGER_EVENTS {
            self.recent_danger_events.remove(0);
        }
    }

    /// Update `breaker_likely_off` from observed breakers and pending switch verification deadlines.
    pub(crate) fn update_breaker_status(&mut self, now_secs: f64, light_grid: Option<&LightGrid>) {
        if self.known_breakers.values().any(|b| b.is_on == Some(true)) {
            self.breaker_likely_off = false;
        } else if self.known_breakers.values().any(|b| b.is_on == Some(false)) {
            self.breaker_likely_off = true;
        }

        let expired: Vec<u64> = self
            .pending_switch_checks
            .iter()
            .filter_map(|(&bits, &deadline)| (now_secs >= deadline).then_some(bits))
            .collect();
        for bits in expired {
            self.pending_switch_checks.remove(&bits);
            let baseline = self.pending_switch_baseline_lux.remove(&bits);
            let Some(sw) = self.known_switches.get(&bits) else {
                continue;
            };
            if sw.is_on == Some(false) {
                self.breaker_likely_off = true;
                continue;
            }
            if sw.is_on == Some(true) {
                let cur_lux = light_grid.and_then(|lg| sample_local_lux(lg, sw.pos));
                match (cur_lux, baseline) {
                    (Some(cur), Some(base)) => {
                        if cur > base + 0.05 {
                            self.breaker_likely_off = false;
                        } else if cur <= 0.1 {
                            self.breaker_likely_off = true;
                        }
                    }
                    (Some(cur), None) => {
                        self.breaker_likely_off = cur <= 0.1;
                    }
                    (None, _) => {
                        self.breaker_likely_off = false;
                    }
                }
            }
        }
    }

    /// Count distinct rooms with at least one light switch currently observed ON.
    pub(crate) fn count_lit_rooms(&self, room_topology: Option<&RoomTopology>) -> usize {
        let Some(rt) = room_topology else {
            return 0;
        };
        let mut lit_rooms = HashSet::new();
        for sw in self.known_switches.values() {
            if sw.is_on == Some(true)
                && let Some(room) = rt.room_tiles.get(&sw.pos.to_board_position())
            {
                lit_rooms.insert(room.as_str());
            }
        }
        lit_rooms.len()
    }

    /// Refresh `bookmarked_escape_spot` and `safe_room` from current room/hiding-spot knowledge.
    pub(crate) fn update_escape_bookmarks(
        &mut self,
        player_pos: Position,
        room_topology: Option<&RoomTopology>,
        now_secs: f64,
    ) {
        let cur_z = player_pos.z.round() as i32;
        let breach_name = self.breach_room.as_deref();
        let breach_anchor = breach_name
            .and_then(|br| self.visited_rooms.get(br))
            .map(|r| r.anchor_pos);

        self.bookmarked_escape_spot = self
            .known_hiding_spots
            .values()
            .filter(|s| {
                !self.is_blacklisted(s.entity_bits, now_secs)
                    && s.pos.z.round() as i32 == cur_z
                    && {
                        let spot_room = room_topology
                            .and_then(|rt| rt.room_tiles.get(&s.pos.to_board_position()))
                            .map(String::as_str);
                        spot_room.is_none() || spot_room != breach_name
                    }
            })
            .min_by(|a, b| {
                let key = |s: &KnownObject| {
                    let too_close_to_breach =
                        breach_anchor.is_some_and(|ba| s.pos.distance(&ba) < 3.0);
                    (too_close_to_breach, player_pos.distance(&s.pos))
                };
                let ka = key(a);
                let kb = key(b);
                ka.0.cmp(&kb.0).then_with(|| ka.1.total_cmp(&kb.1))
            })
            .map(|s| (s.entity_bits, s.pos));

        let mut rooms_with_hiding: HashSet<&str> = HashSet::new();
        let mut lit_rooms: HashSet<&str> = HashSet::new();
        if let Some(rt) = room_topology {
            for s in self.known_hiding_spots.values() {
                if !self.is_blacklisted(s.entity_bits, now_secs)
                    && let Some(r) = rt.room_tiles.get(&s.pos.to_board_position())
                {
                    rooms_with_hiding.insert(r.as_str());
                }
            }
            for sw in self.known_switches.values() {
                if sw.is_on == Some(true)
                    && let Some(r) = rt.room_tiles.get(&sw.pos.to_board_position())
                {
                    lit_rooms.insert(r.as_str());
                }
            }
        }

        self.safe_room = self
            .visited_rooms
            .values()
            .filter(|r| Some(r.name.as_str()) != breach_name)
            .filter_map(|r| {
                let has_hiding = rooms_with_hiding.contains(r.name.as_str());
                let is_lit = lit_rooms.contains(r.name.as_str());
                let is_hub =
                    crate::autopilot::survival::is_preferred_hub_room(&r.name, None) || is_lit;
                let within_14 =
                    breach_anchor.is_none_or(|ba| r.anchor_pos.distance_zf(&ba, 6.0) <= 14.0);
                if !has_hiding && !(is_hub && within_14) {
                    return None;
                }
                let mut score = 0.0_f32;
                if has_hiding {
                    score += 100.0;
                }
                if is_lit {
                    score += 30.0;
                }
                if crate::autopilot::survival::is_preferred_hub_room(&r.name, None) {
                    score += 20.0;
                }
                if r.anchor_pos.z.round() as i32 == cur_z {
                    score += 15.0;
                }
                let ref_pos = breach_anchor.unwrap_or(player_pos);
                score += (20.0 - r.anchor_pos.distance_zf(&ref_pos, 6.0)).max(0.0);
                Some((score, r.name.clone()))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, name)| name);
    }

    /// Accumulate a room telemetry sample and record freezing/EMF5 evidence if confirmed.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_room_sample(
        &mut self,
        room_name: &str,
        pos: Position,
        dt: f32,
        temp_c: Option<f32>,
        emf: Option<f32>,
        glitching: bool,
        entered_new: bool,
    ) {
        self.record_room_sample_checked(
            room_name,
            pos,
            dt,
            temp_c,
            emf,
            glitching,
            entered_new,
            true,
            true,
            false,
        );
    }

    /// Accumulate a room telemetry sample while guarding `anchor_pos` against non-walkable tiles
    /// and tracking per-room confirmed non-orb evidence.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_room_sample_checked(
        &mut self,
        room_name: &str,
        pos: Position,
        dt: f32,
        temp_c: Option<f32>,
        emf: Option<f32>,
        glitching: bool,
        entered_new: bool,
        pos_walkable: bool,
        existing_anchor_walkable: bool,
        non_orb_evidence_in_tick: bool,
    ) {
        let snapped_anchor =
            clean_flat_floor_anchor(pos, &self.known_stairs).filter(|_| pos_walkable);
        let existing_needs_clean_anchor =
            self.visited_rooms.get(room_name).is_some_and(|existing| {
                !existing_anchor_walkable
                    || clean_flat_floor_anchor(existing.anchor_pos, &self.known_stairs).is_none()
            });
        let entry = match self.visited_rooms.get_mut(room_name) {
            Some(existing) => {
                if let Some(snapped) = snapped_anchor
                    && existing_needs_clean_anchor
                {
                    existing.anchor_pos = snapped;
                }
                if entered_new {
                    existing.visits += 1;
                    if existing.min_temp_c.is_none()
                        && existing.max_emf.is_none()
                        && let Some(snapped) = snapped_anchor
                    {
                        existing.anchor_pos = snapped;
                    }
                }
                existing
            }
            None => {
                let Some(snapped) = snapped_anchor else {
                    return;
                };
                self.visited_rooms
                    .entry(room_name.to_string())
                    .or_insert_with(|| RoomMemory {
                        name: room_name.to_string(),
                        visits: 1,
                        dwell_secs: 0.0,
                        min_temp_c: None,
                        max_temp_c: None,
                        max_emf: None,
                        glitch_seen: false,
                        non_orb_evidence_seen: false,
                        anchor_pos: snapped,
                    })
            }
        };
        entry.dwell_secs += dt.max(0.0);
        entry.non_orb_evidence_seen |= non_orb_evidence_in_tick;

        if let Some(t) = temp_c.filter(|t| t.is_finite()) {
            let is_colder = entry.min_temp_c.is_none_or(|cur| t < cur);
            if is_colder && let Some(snapped) = snapped_anchor {
                entry.anchor_pos = snapped;
            }
            entry.min_temp_c = Some(entry.min_temp_c.map_or(t, |cur| cur.min(t)));
            entry.max_temp_c = Some(entry.max_temp_c.map_or(t, |cur| cur.max(t)));
            if t < 0.0
                && !self.ruled_out_evidences.contains(&Evidence::FreezingTemp)
                && !self.written_out_evidences.contains(&Evidence::FreezingTemp)
            {
                entry.non_orb_evidence_seen = true;
                if !self
                    .confirmed_evidence
                    .iter()
                    .any(|e| e == "Freezing Temps")
                {
                    self.confirmed_evidence.push("Freezing Temps".to_string());
                }
            }
        }

        if let Some(e) = emf.filter(|e| e.is_finite()) {
            let is_stronger = entry.max_emf.is_none_or(|cur| e > cur);
            if is_stronger
                && e >= 2.0
                && let Some(snapped) = snapped_anchor
            {
                entry.anchor_pos = snapped;
            }
            entry.max_emf = Some(entry.max_emf.map_or(e, |cur| cur.max(e)));
            if e >= 5.0
                && !self.ruled_out_evidences.contains(&Evidence::EMFLevel5)
                && !self.written_out_evidences.contains(&Evidence::EMFLevel5)
            {
                entry.non_orb_evidence_seen = true;
                if !self.confirmed_evidence.iter().any(|ev| ev == "EMF Level 5") {
                    self.confirmed_evidence.push("EMF Level 5".to_string());
                }
            }
        }

        entry.glitch_seen |= glitching;
    }

    /// Record a bounded, deduplicated thermal sample on flat floors or indoors.
    pub(crate) fn record_thermal_sample(
        &mut self,
        pos: Position,
        temp_c: f32,
        elapsed_secs: f32,
        room: Option<String>,
    ) {
        if !temp_c.is_finite() {
            return;
        }
        let sample_pos = match flat_floor_anchor(pos) {
            Some(snapped) => snapped,
            None if room.is_some() => pos,
            None => return,
        };
        if let Some(last) = self.thermal_samples.last() {
            let near_pos = last.pos.distance(&sample_pos) <= 0.5;
            let near_time = (elapsed_secs - last.elapsed_secs).abs() <= 0.75;
            let small_temp_delta = (temp_c - last.temp_c).abs() < 0.4;
            if near_pos && near_time && small_temp_delta {
                return;
            }
        }
        self.thermal_samples.push(thermal::ThermalSample {
            pos: sample_pos,
            temp_c,
            elapsed_secs,
            room,
        });
        if self.thermal_samples.len() > thermal::MAX_THERMAL_SAMPLES {
            let excess = self.thermal_samples.len() - thermal::MAX_THERMAL_SAMPLES;
            self.thermal_samples.drain(..excess);
        }
    }

    /// Return the unfailed room with the lowest recorded minimum temperature.
    pub(crate) fn coldest_unfailed_room(&self, failed: &HashSet<String>) -> Option<&RoomMemory> {
        self.visited_rooms
            .values()
            .filter(|r| !failed.contains(&r.name))
            .filter_map(|r| r.min_temp_c.map(|t| (t, r)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, r)| r)
    }

    pub(crate) fn to_summary(&self) -> InvestigatorMemorySummary {
        let mut visited_rooms: Vec<RoomMemorySummary> = self
            .visited_rooms
            .values()
            .map(|r| RoomMemorySummary {
                name: r.name.clone(),
                visits: r.visits,
                dwell_secs: r.dwell_secs,
                min_temp_c: r.min_temp_c,
                max_temp_c: r.max_temp_c,
                max_emf: r.max_emf,
                glitch_seen: r.glitch_seen,
                anchor_pos: [r.anchor_pos.x, r.anchor_pos.y, r.anchor_pos.z],
            })
            .collect();
        visited_rooms.sort_by(|a, b| a.name.cmp(&b.name));

        InvestigatorMemorySummary {
            visited_rooms,
            known_doors_count: self.known_doors.len(),
            known_switches_count: self.known_switches.len(),
            known_hiding_spots_count: self.known_hiding_spots.len(),
            known_van_entry: self.known_van_entry.map(|(_, p)| [p.x, p.y, p.z]),
            explored_tiles_count: self.explored_tiles.len(),
            confirmed_evidence: self.confirmed_evidence.clone(),
            recent_danger_events: self.recent_danger_events.clone(),
            deduced_ghost: self.deduced_ghost.map(|g| g.name().to_string()),
            confirmed_evidences: {
                let mut v: Vec<String> = self
                    .confirmed_evidences
                    .iter()
                    .map(|e| e.name().to_string())
                    .collect();
                v.sort();
                v
            },
            repellent_crafted: self.repellent_crafted,
            ghost_expelled: self.ghost_expelled,
            possible_ghosts_count: self.possible_ghosts_count,
        }
    }
}

/// Extract Celsius temperature from thermometer status text, ignoring ambient flashlight lines.
pub(crate) fn parse_temperature_c(status_text: &str) -> Option<f32> {
    let lower = status_text.to_ascii_lowercase();
    if !lower.contains("temperature") && !lower.contains("thermometer") {
        return None;
    }

    let search_slice = if let Some(idx) = lower.find("temperature:") {
        &status_text[idx + "temperature:".len()..]
    } else {
        status_text
    };

    for marker in ["ºC", "°C", "ºc", "°c"] {
        if let Some(pos) = search_slice.find(marker) {
            let before = search_slice[..pos].trim_end_matches([' ', '\t', ']', '>', '<']);
            if let Some(val) = extract_trailing_float(before) {
                return Some(val);
            }
        }
    }

    // Fallback for unit-less strings like "Temperature: -2.3"
    if let Some(idx) = lower.find("temperature:") {
        let after = status_text[idx + "temperature:".len()..].trim();
        let token = after
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+');
        if token.chars().any(|c| c.is_ascii_digit())
            && let Ok(val) = token.parse::<f32>()
            && val.is_finite()
        {
            return Some(val);
        }
    }

    None
}

/// Extract EMF level or milligauss reading from EMF meter status text.
pub(crate) fn parse_emf_level(status_text: &str) -> Option<f32> {
    let lower = status_text.to_ascii_lowercase();
    if !lower.contains("emf") && !(lower.contains("reading:") && lower.contains("mg")) {
        return None;
    }

    // Check explicit EMF level tags like "EMF: 5", "EMF Level 3", ">[EMF5]<"
    let mut scan_from = 0;
    while let Some(rel) = lower[scan_from..].find("emf") {
        let after_idx = scan_from + rel + 3;
        let rest = lower[after_idx..].trim_start_matches([':', ' ', '\t']);
        let rest = rest
            .strip_prefix("level")
            .map(|s| s.trim_start())
            .unwrap_or(rest);
        let digits: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        if digits.chars().any(|c| c.is_ascii_digit())
            && let Ok(val) = digits.parse::<f32>()
            && val.is_finite()
        {
            return Some(val);
        }
        scan_from = after_idx;
    }

    // Fallback: parse numeric reading before "mg" (e.g. "Reading: 4.2 mG")
    if let Some(mg_pos) = lower.find("mg") {
        let before = status_text[..mg_pos].trim_end();
        if let Some(val) = extract_trailing_float(before) {
            return Some(val);
        }
    }

    None
}

/// Extract Geiger counter CPM reading from status text, ignoring EMI/ERR0R states.
pub(crate) fn parse_geiger_cpm(status_text: &str) -> Option<f32> {
    let lower = status_text.to_ascii_lowercase();
    if !lower.contains("geiger") {
        return None;
    }
    if lower.contains("err0r")
        || lower.contains("error")
        || lower.contains("fault")
        || lower.contains("interference")
        || lower.contains("calibrating")
        || lower.contains("signal lost")
        || lower.contains("reacquiring")
    {
        return None;
    }

    let cpm_pos = lower.find("cpm")?;
    let before = status_text[..cpm_pos].trim_end_matches([' ', '\t', ']', '>', '<']);
    let val = extract_trailing_float(before)?;
    if val >= 0.0 { Some(val) } else { None }
}

/// Detect Spirit Box EVP confirmation while not glitching.
pub(crate) fn detect_spirit_box_evp(status_text: &str) -> bool {
    let lower = status_text.to_ascii_lowercase();
    if status_text.contains('?')
        || lower.contains("--lost--")
        || lower.contains("chaotic")
        || lower.contains("impossi")
        || lower.contains("static")
        || lower.contains("err0r")
        || lower.contains("error")
        || lower.contains("fault")
    {
        return false;
    }
    lower.contains("response detected") || lower.contains("evp detected")
}

/// Sample fair local room lux from `LightGrid.light_field` around `pos` (3x3 on the same floor).
pub(crate) fn sample_local_lux(light_grid: &LightGrid, pos: Position) -> Option<f32> {
    let bp = pos.to_board_position();
    let dim = light_grid.light_field.dim();
    if dim.0 == 0 || dim.1 == 0 || dim.2 == 0 {
        return None;
    }
    let mut max_lux: Option<f32> = None;
    for dy in -1..=1_i64 {
        for dx in -1..=1_i64 {
            let x = bp.x + dx;
            let y = bp.y + dy;
            if x < 0 || y < 0 || bp.z < 0 {
                continue;
            }
            let idx = (x as usize, y as usize, bp.z as usize);
            if let Some(cell) = light_grid.light_field.get(idx) {
                max_lux = Some(max_lux.map_or(cell.lux, |cur| cur.max(cell.lux)));
            }
        }
    }
    max_lux
}

/// Detect EVP Recorder capture while not glitching.
/// Never matches bare `"EVP"` so glitched `"--EVP D??E*T?D--"` cannot false-match.
pub(crate) fn detect_recorder_evp(status_text: &str) -> bool {
    let lower = status_text.to_ascii_lowercase();
    if status_text.contains('?')
        || lower.contains("error")
        || lower.contains("interference")
        || lower.contains("malfunction")
        || lower.contains("d??e")
    {
        return false;
    }
    status_text.contains("[CAPTURED x") || status_text.contains("- EVP RECORDED")
}

/// Deduce matching ghost candidates from the difficulty's ghost set using only `GhostType::evidences()`.
pub(crate) fn deduce_possible_ghosts(
    difficulty_ghosts: &[GhostType],
    confirmed: &HashSet<Evidence>,
) -> Vec<GhostType> {
    deduce_possible_ghosts_with_journal(
        difficulty_ghosts,
        confirmed,
        &HashSet::new(),
        &HashSet::new(),
    )
}

/// Deduce matching ghost candidates accounting for confirmed, ruled-out evidences, and discarded ghosts.
pub(crate) fn deduce_possible_ghosts_with_journal(
    difficulty_ghosts: &[GhostType],
    confirmed: &HashSet<Evidence>,
    ruled_out: &HashSet<Evidence>,
    discarded_ghosts: &HashSet<GhostType>,
) -> Vec<GhostType> {
    difficulty_ghosts
        .iter()
        .copied()
        .filter(|ghost| {
            if discarded_ghosts.contains(ghost) {
                return false;
            }
            let ev = ghost.evidences();
            confirmed.iter().all(|c| ev.contains(c)) && ruled_out.iter().all(|r| !ev.contains(r))
        })
        .collect()
}

fn extract_trailing_float(s: &str) -> Option<f32> {
    let start = s
        .rfind(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+')
        .map(|idx| idx + 1)
        .unwrap_or(0);
    let token = &s[start..];
    if token.chars().any(|c| c.is_ascii_digit())
        && let Ok(val) = token.parse::<f32>()
        && val.is_finite()
    {
        return Some(val);
    }
    None
}

type WorldObjectQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Position,
        &'static Behavior,
        Option<&'static Interactive>,
        Option<&'static Toggleable>,
        Option<&'static Stairs>,
    ),
    (
        Or<(With<Interactive>, With<Door>, With<Light>, With<Stairs>)>,
        Without<PlayerSprite>,
    ),
>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_investigator_memory(
    time: Res<Time<Virtual>>,
    real_time: Option<Res<Time<Real>>>,
    ui_context: Res<State<UIContextState>>,
    sim_state: Res<State<SimulationState>>,
    mut autopilot: ResMut<AutopilotState>,
    mut prev_ui_ctx: Local<Option<UIContextState>>,
    room_topology: Option<Res<RoomTopology>>,
    board_topology: Option<Res<BoardTopology>>,
    board_collision: Option<Res<BoardCollisionField>>,
    difficulty: Option<Res<CurrentDifficulty>>,
    evidence_readings: Option<Res<CurrentEvidenceReadings>>,
    light_grid: Option<Res<LightGrid>>,
    q_player: Query<
        (
            &Position,
            Option<&PlayerGear>,
            Option<&VisibilityData>,
            Option<&InTruck>,
        ),
        (With<PlayerSprite>, With<MainPlayer>),
    >,
    q_gear: Query<(
        Option<&StatusText>,
        Option<&Electronic>,
        Option<&GearKind>,
        Option<&Toggleable>,
    )>,
    q_world_objects: WorldObjectQuery,
    q_breach: Query<&Position, With<GhostBreach>>,
) {
    let cur_ctx = *ui_context.get();
    let entered_ingame_from_summary =
        *prev_ui_ctx == Some(UIContextState::Summary) && cur_ctx == UIContextState::InGame;
    *prev_ui_ctx = Some(cur_ctx);

    if !matches!(cur_ctx, UIContextState::InGame | UIContextState::Summary)
        || entered_ingame_from_summary
    {
        if !autopilot.memory.visited_rooms.is_empty()
            || !autopilot.memory.known_doors.is_empty()
            || !autopilot.memory.known_stairs.is_empty()
            || !autopilot.memory.explored_tiles.is_empty()
            || !autopilot.memory.confirmed_evidences.is_empty()
            || autopilot.memory.deduced_ghost.is_some()
            || autopilot.memory.sighted_breach_pos.is_some()
            || !autopilot.memory.switches_turned_off_externally.is_empty()
            || !autopilot.radio_lights_off_rooms.is_empty()
            || autopilot.radio_help_hint.is_some()
            || autopilot.radio_hunt_warning_until_secs > -100.0
            || autopilot.radio_reported_breach_room.is_some()
            || !autopilot.switch_toggle_cooldowns.is_empty()
        {
            autopilot.memory.reset();
            autopilot.flipped_switches.clear();
            autopilot.visited_doors.clear();
            autopilot.visited_stairs.clear();
            autopilot.traversing_stair = None;
            autopilot.last_room = None;
            autopilot.failed_nav_tiles.clear();
            autopilot.expel_room_wait_secs = 0.0;
            autopilot.expel_visited_stairs.clear();
            autopilot.last_expel_floor_z = None;
            autopilot.repellent_exhaust_after_secs = -100.0;
            autopilot.recent_room_pair = None;
            autopilot.room_pair_oscillations = 0;
            autopilot.last_room_for_osc = None;
            autopilot.room_pair_evidence_count = 0;
            autopilot.stair_sweep_cooldown_secs = 0.0;
            autopilot.cross_floor_revisit_cooldowns.clear();
            autopilot.radio_lights_off_rooms.clear();
            autopilot.radio_help_hint = None;
            autopilot.radio_hunt_warning_until_secs = -100.0;
            autopilot.radio_reported_breach_room = None;
            autopilot.asphyxia_recovery_pending = false;
            autopilot.switch_toggle_cooldowns.clear();
        }
        if cur_ctx != UIContextState::InGame {
            return;
        }
    }

    if cur_ctx == UIContextState::Summary {
        return;
    }

    if *sim_state.get() != SimulationState::Ready {
        return;
    }

    let difficulty_ghosts: Vec<GhostType> = difficulty
        .as_ref()
        .map(|d| d.0.ghost_set().as_vec())
        .unwrap_or_default();
    autopilot.memory.sync_deduction(&difficulty_ghosts);

    let Some((player_pos, gear, vis_data, in_truck)) = q_player.iter().next() else {
        return;
    };

    if let Some(gear) = gear
        && gear
            .all_gear_entities()
            .into_iter()
            .chain(gear.left_hand)
            .chain(gear.right_hand)
            .chain(gear.inventory.iter().copied())
            .any(|ent| {
                q_gear.get(ent).ok().and_then(|(_, _, gk, _)| gk.copied())
                    == Some(GearKind::RepellentFlask)
            })
    {
        autopilot.memory.repellent_crafted = true;
    }

    let bpos = player_pos.to_board_position();
    if in_truck.is_none() {
        autopilot
            .memory
            .explored_tiles
            .insert([bpos.x as i32, bpos.y as i32, bpos.z as i32]);
    }

    // Determine current room before sampling gear telemetry so per-room evidence is attributed accurately.
    let current_room = if in_truck.is_some() {
        None
    } else {
        room_topology
            .as_ref()
            .and_then(|rt| rt.room_tiles.get(&bpos).cloned())
    };

    // Sample gear telemetry from held hands
    let mut temp_c: Option<f32> = None;
    let mut emf: Option<f32> = None;
    let mut glitching = false;
    let mut non_orb_confirmed_in_tick = false;

    if let Some(gear) = gear {
        let active = gear.resolved_active_hand();
        for slot in active.into_iter().chain(
            gear.belt
                .iter()
                .copied()
                .flatten()
                .filter(|&e| Some(e) != active),
        ) {
            if let Ok((status_text, electronic, gear_kind, toggle)) = q_gear.get(slot) {
                let is_on = toggle.is_none_or(|t| t.is_on);
                let item_glitching =
                    electronic.is_some_and(|e| e.glitch_timer > 0.0 || e.glitch_intensity > 0.1);
                if item_glitching {
                    glitching = true;
                }

                if is_on && !item_glitching {
                    if let Some(st) = status_text {
                        if temp_c.is_none() {
                            temp_c = parse_temperature_c(&st.0);
                        }
                        if emf.is_none() {
                            emf = parse_emf_level(&st.0);
                        }

                        match gear_kind {
                            Some(GearKind::Thermometer)
                                if parse_temperature_c(&st.0).is_some_and(|t| t < 0.0) =>
                            {
                                if autopilot
                                    .memory
                                    .confirm_evidence(Evidence::FreezingTemp, &difficulty_ghosts)
                                {
                                    non_orb_confirmed_in_tick = true;
                                }
                            }
                            Some(GearKind::EMFMeter)
                                if parse_emf_level(&st.0).is_some_and(|e| e >= 5.0) =>
                            {
                                if autopilot
                                    .memory
                                    .confirm_evidence(Evidence::EMFLevel5, &difficulty_ghosts)
                                {
                                    non_orb_confirmed_in_tick = true;
                                }
                            }
                            Some(GearKind::GeigerCounter)
                                if parse_geiger_cpm(&st.0).is_some_and(|c| c >= 500.0) =>
                            {
                                if autopilot
                                    .memory
                                    .confirm_evidence(Evidence::CPM500, &difficulty_ghosts)
                                {
                                    non_orb_confirmed_in_tick = true;
                                }
                            }
                            Some(GearKind::SpiritBox) if detect_spirit_box_evp(&st.0) => {
                                if autopilot
                                    .memory
                                    .confirm_evidence(Evidence::SpiritBox, &difficulty_ghosts)
                                {
                                    non_orb_confirmed_in_tick = true;
                                }
                            }
                            Some(GearKind::Recorder) if detect_recorder_evp(&st.0) => {
                                if autopilot
                                    .memory
                                    .confirm_evidence(Evidence::EVPRecording, &difficulty_ghosts)
                                {
                                    non_orb_confirmed_in_tick = true;
                                }
                            }
                            _ => {}
                        }
                    }

                    // Sample CurrentEvidenceReadings ONLY for active, non-glitching held tools
                    // so visual-only evidences (FloatingOrbs, UVEctoplasm, RLPresence) confirm fairly.
                    if let Some(kind) = gear_kind
                        && let Ok(ev) = Evidence::try_from(kind)
                        && evidence_readings
                            .as_ref()
                            .is_some_and(|r| r.is_clearly_visible(ev, HIGH_CLARITY_THRESHOLD))
                        && autopilot.memory.confirm_evidence(ev, &difficulty_ghosts)
                        && ev != Evidence::FloatingOrbs
                    {
                        non_orb_confirmed_in_tick = true;
                    }
                }
            }
        }
    }

    let dt = time.delta_secs();
    if in_truck.is_none()
        && let Some(t) = temp_c.filter(|t| t.is_finite())
    {
        let elapsed_secs = autopilot.elapsed_secs;
        autopilot
            .memory
            .record_thermal_sample(*player_pos, t, elapsed_secs, current_room.clone());
    }
    if let Some(ref room_name) = current_room {
        let entered_new = autopilot.last_room.as_deref() != Some(room_name.as_str());
        let is_pos_walkable = |pos: Position| -> bool {
            board_topology
                .as_ref()
                .zip(board_collision.as_ref())
                .is_none_or(|(bt, bc)| {
                    pos.to_board_position()
                        .ndidx_checked(bt.map_size)
                        .and_then(|idx| bc.0.get(idx))
                        .is_none_or(|c| c.player_free)
                })
        };
        let pos_walkable = is_pos_walkable(*player_pos);
        let existing_anchor_walkable = autopilot
            .memory
            .visited_rooms
            .get(room_name)
            .is_some_and(|r| is_pos_walkable(r.anchor_pos));
        autopilot.memory.record_room_sample_checked(
            room_name,
            *player_pos,
            dt,
            temp_c,
            emf,
            glitching,
            entered_new,
            pos_walkable,
            existing_anchor_walkable,
            non_orb_confirmed_in_tick,
        );
    }
    autopilot.last_room = current_room;

    let now_secs = real_time
        .as_ref()
        .map(|rt| rt.elapsed_secs_f64())
        .unwrap_or_else(|| time.elapsed_secs_f64());

    // Record visible doors, switches, breakers, hiding spots, van entry, and stairs
    let (Some(vis_data), Some(board)) = (vis_data, board_topology.as_ref()) else {
        autopilot
            .memory
            .update_breaker_status(now_secs, light_grid.as_deref());
        return;
    };

    for (entity, obj_pos, behavior, interactive, toggleable, stairs) in q_world_objects.iter() {
        let obj_bpos = obj_pos.to_board_position();
        let vis = obj_bpos
            .ndidx_checked(board.map_size)
            .and_then(|idx| vis_data.visibility_field.get(idx).copied())
            .unwrap_or(0.0);
        if vis <= 0.0 {
            continue;
        }

        let cp_delta = interactive
            .map(|i| i.control_point_delta(behavior))
            .unwrap_or(Vec3::ZERO);
        let interact_pos = Position {
            x: obj_pos.x + cp_delta.x,
            y: obj_pos.y + cp_delta.y,
            z: obj_pos.z + cp_delta.z,
            visual_priority: obj_pos.visual_priority,
        };

        let is_stairs = stairs.is_some() || behavior.p.movement.stair_offset != 0;
        let kind = if is_stairs {
            "stairs".to_string()
        } else {
            classify_behavior_kind(behavior)
        };
        let stair_offset = if is_stairs {
            Some(
                stairs
                    .map(|s| s.z)
                    .unwrap_or(behavior.p.movement.stair_offset),
            )
        } else {
            None
        };
        let orientation = if is_stairs {
            Some(behavior.orientation())
        } else {
            None
        };

        let is_on = toggleable
            .map(|t| t.is_on)
            .or_else(|| match behavior.state() {
                TileState::On => Some(true),
                TileState::Off => Some(false),
                _ => None,
            });
        let is_open = if behavior.p.is_door {
            Some(matches!(behavior.state(), TileState::Open))
        } else {
            None
        };

        let bits = entity.to_bits();
        let known = KnownObject {
            entity_bits: bits,
            entity,
            pos: interact_pos,
            kind: kind.clone(),
            is_open,
            is_on,
            stair_offset,
            orientation,
        };

        match kind.as_str() {
            "door" => {
                autopilot.memory.known_doors.insert(bits, known);
            }
            "switch" => {
                let prev_on = autopilot
                    .memory
                    .known_switches
                    .get(&bits)
                    .and_then(|prev| prev.is_on);
                let turned_on = known.is_on == Some(true) && prev_on == Some(false);
                if turned_on
                    && !autopilot.memory.pending_switch_checks.contains_key(&bits)
                    && light_grid
                        .as_deref()
                        .and_then(|lg| sample_local_lux(lg, known.pos))
                        .is_some_and(|lux| lux > 0.1)
                {
                    autopilot.memory.breaker_likely_off = false;
                }
                if known.is_on == Some(false)
                    && (prev_on == Some(true)
                        || (autopilot.flipped_switches.contains(&bits)
                            && !autopilot.memory.pending_switch_checks.contains_key(&bits)))
                {
                    autopilot.memory.switches_turned_off_externally.insert(bits);
                }
                autopilot.memory.known_switches.insert(bits, known);
            }
            "breaker" => {
                autopilot.memory.known_breakers.insert(bits, known);
            }
            "hiding_spot" => {
                autopilot.memory.known_hiding_spots.insert(bits, known);
            }
            "van_entry" => {
                autopilot.memory.known_van_entry = Some((entity, interact_pos));
            }
            "stairs" => {
                autopilot.memory.known_stairs.insert(bits, known);
            }
            _ => {}
        }
    }

    let player_floor_z = player_pos.z.round() as i32;
    let best_breach = q_breach
        .iter()
        .filter_map(|breach_pos| {
            let breach_bpos = breach_pos.to_board_position();
            let same_floor = (breach_pos.z.round() as i32) == player_floor_z;
            let xy_dist =
                Vec2::new(breach_pos.x - player_pos.x, breach_pos.y - player_pos.y).length();
            let vis = breach_bpos
                .ndidx_checked(board.map_size)
                .and_then(|idx| vis_data.visibility_field.get(idx).copied())
                .unwrap_or(0.0);
            if same_floor
                && vis >= crate::autopilot::steering::BREACH_SIGHT_MIN_VIS
                && xy_dist <= crate::autopilot::steering::BREACH_SIGHT_MAX_DIST
            {
                Some((*breach_pos, breach_bpos, vis, xy_dist))
            } else {
                None
            }
        })
        .min_by(|a, b| a.3.total_cmp(&b.3));

    if let Some((breach_pos, breach_bpos, vis, xy_dist)) = best_breach {
        if crate::autopilot::steering::update_breach_sight_hold(
            vis,
            true,
            xy_dist,
            dt,
            &mut autopilot.memory.breach_sight_hold_secs,
        ) {
            let room = room_topology
                .as_ref()
                .and_then(|rt| rt.room_tiles.get(&breach_bpos).cloned());
            autopilot.memory.record_sighted_breach(breach_pos, room);
        }
    } else {
        let mut hold = autopilot.memory.breach_sight_hold_secs;
        crate::autopilot::steering::update_breach_sight_hold(0.0, false, f32::MAX, dt, &mut hold);
        autopilot.memory.breach_sight_hold_secs = hold;
    }

    autopilot
        .memory
        .update_breaker_status(now_secs, light_grid.as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_temperature_positive_and_negative() {
        assert_eq!(
            parse_temperature_c("Thermometer: ON\nTemperature:  11.9ºC"),
            Some(11.9)
        );
        assert_eq!(parse_temperature_c("Temperature: -2.3°C"), Some(-2.3));
        assert_eq!(
            parse_temperature_c("Thermometer: ON\nTemperature: >[-4.5ºC]<"),
            Some(-4.5)
        );
        assert_eq!(
            parse_temperature_c("Flashlight: ON\nBattery: 100%  15.0ºC"),
            None
        );
        assert_eq!(parse_temperature_c("Temperature: ---.--°C"), None);
    }

    #[test]
    fn parse_emf_readings() {
        assert_eq!(parse_emf_level("EMF: 5"), Some(5.0));
        assert_eq!(parse_emf_level("EMF Meter: ON\nReading: 4.2 mG"), Some(4.2));
        assert_eq!(parse_emf_level("EMF Level 3"), Some(3.0));
        assert_eq!(
            parse_emf_level("EMF Meter:  ON\nReading:   24.5mG >[EMF5]<\nEnergy:     0.123T"),
            Some(5.0)
        );
        assert_eq!(
            parse_emf_level("EMF Meter:  ON\nReading:    0.4mG     \nEnergy:     0.000T"),
            Some(0.4)
        );
        assert_eq!(
            parse_emf_level("EMF Meter:  ON\nReading:    2.1mG   EMF2  \nEnergy:     0.001T"),
            Some(2.0)
        );
        assert_eq!(parse_emf_level("EMF Meter:  OFF\n"), None);
        assert_eq!(parse_temperature_c("Thermometer: OFF\n"), None);
        assert_eq!(parse_emf_level("Flashlight: ON"), None);
    }

    #[test]
    fn record_room_sample_tracks_extremes_and_evidence() {
        let mut mem = InvestigatorMemory::default();
        let p1 = Position::new_i64(10, 12, 0);
        let p2 = Position::new_i64(11, 13, 0);

        mem.record_room_sample("Kitchen", p1, 1.5, Some(12.4), Some(2.0), false, true);
        mem.record_room_sample("Kitchen", p2, 2.0, Some(-1.8), Some(5.0), true, false);

        let room = mem.visited_rooms.get("Kitchen").expect("kitchen recorded");
        assert_eq!(room.visits, 1);
        assert!((room.dwell_secs - 3.5).abs() < 1e-4);
        assert_eq!(room.min_temp_c, Some(-1.8));
        assert_eq!(room.max_temp_c, Some(12.4));
        assert_eq!(room.max_emf, Some(5.0));
        assert!(room.glitch_seen);
        assert!(
            mem.confirmed_evidence
                .contains(&"Freezing Temps".to_string())
        );
        assert!(mem.confirmed_evidence.contains(&"EMF Level 5".to_string()));
    }

    #[test]
    fn parse_geiger_cpm_handles_normal_and_glitch() {
        assert_eq!(
            parse_geiger_cpm("Geiger Counter: ON\nReading: 512.3cpm"),
            Some(512.3)
        );
        assert_eq!(
            parse_geiger_cpm("Geiger Counter: ON\nReading: >[604.0]<cpm"),
            Some(604.0)
        );
        assert_eq!(
            parse_geiger_cpm("Geiger Counter: ON\nReading:   128.4  cpm"),
            Some(128.4)
        );
        assert_eq!(
            parse_geiger_cpm("Geiger Counter:  ON\nReading: ERR0R\nEnergy: ###.###"),
            None
        );
        assert_eq!(
            parse_geiger_cpm("Geiger Counter:  ON\nINTERFERENCE DET---\nCALIBRATING..."),
            None
        );
        assert_eq!(parse_geiger_cpm("Geiger Counter: OFF\n"), None);
        assert_eq!(parse_geiger_cpm("Flashlight: ON"), None);
    }

    #[test]
    fn detect_spirit_box_evp_rejects_glitches() {
        assert!(detect_spirit_box_evp(
            "Spirit Box: ON\n> EVP Detected! < [DARK: READY]"
        ));
        assert!(detect_spirit_box_evp(
            "Spirit Box: ON\n  EVP Detected!   [DARK: READY]"
        ));
        assert!(detect_spirit_box_evp(
            "Spirit Box: ON\n> Response Detected! < [DARK: READY]"
        ));
        assert!(detect_spirit_box_evp("Spirit Box: ON\nResponse Detected!"));
        assert!(!detect_spirit_box_evp(
            "Spirit Box: ON\nScanning.. [DARK: READY]"
        ));
        assert!(!detect_spirit_box_evp("Spirit Box: ON\nSignal: --LOST--"));
        assert!(!detect_spirit_box_evp("Spirit Box: ON\n....?--?---"));
        assert!(!detect_spirit_box_evp("Spirit Box: ON\nMESSAG? IMPOSSI-"));
    }

    #[test]
    fn breaker_likely_off_triggers_when_switch_flip_does_not_raise_lux() {
        let mut mem = InvestigatorMemory::default();
        let sw_pos = Position::new_i64(0, 0, 0);
        let sw_bits = 12345_u64;
        mem.known_switches.insert(
            sw_bits,
            KnownObject {
                entity_bits: sw_bits,
                entity: Entity::from_bits(sw_bits),
                pos: sw_pos,
                kind: "switch".to_string(),
                is_open: None,
                is_on: Some(true),
                stair_offset: None,
                orientation: None,
            },
        );

        let mut light_grid = LightGrid::default();
        light_grid.light_field[(0, 0, 0)].lux = 0.02;

        // Flip switch while breaker is OFF: switch becomes is_on=Some(true) before deadline,
        // but local lux stays dark (0.02). Before deadline, breaker_likely_off stays false;
        // once deadline passes without lux rising, breaker_likely_off becomes true!
        mem.pending_switch_checks.insert(sw_bits, 11.2);
        mem.pending_switch_baseline_lux.insert(sw_bits, 0.02);
        mem.update_breaker_status(10.5, Some(&light_grid));
        assert!(!mem.breaker_likely_off);

        mem.update_breaker_status(11.3, Some(&light_grid));
        assert!(mem.breaker_likely_off);

        // Once breaker is ON and flipping a switch actually raises lux > baseline + 0.05,
        // breaker_likely_off clears back to false.
        let sw2_bits = 67890_u64;
        mem.known_switches.insert(
            sw2_bits,
            KnownObject {
                entity_bits: sw2_bits,
                entity: Entity::from_bits(sw2_bits),
                pos: sw_pos,
                kind: "switch".to_string(),
                is_open: None,
                is_on: Some(true),
                stair_offset: None,
                orientation: None,
            },
        );
        mem.pending_switch_checks.insert(sw2_bits, 15.2);
        mem.pending_switch_baseline_lux.insert(sw2_bits, 0.02);
        light_grid.light_field[(0, 0, 0)].lux = 0.85;
        mem.update_breaker_status(15.3, Some(&light_grid));
        assert!(!mem.breaker_likely_off);
    }

    #[test]
    fn detect_recorder_evp_never_false_matches_glitched_evp() {
        assert!(detect_recorder_evp(
            "Recorder: ON\n- EVP RECORDED !!! - [CAPTURED x1]"
        ));
        assert!(detect_recorder_evp(
            "Recorder: ON\n- EVP RECORDED - [CAPTURED x2]"
        ));
        assert!(detect_recorder_evp(
            "Recorder: ON\nVolume:  -42dB [CAPTURED x1]"
        ));
        assert!(!detect_recorder_evp(
            "Recorder: ON\nVolume:  -60dB [ARMED - REC]"
        ));
        assert!(!detect_recorder_evp("Recorder: ON\n--EVP D??E*T?D--"));
        assert!(!detect_recorder_evp("Recorder: ON\nVol: ****ERROR****"));
        assert!(!detect_recorder_evp("Recorder: ON\nINTERFERENCE DETE---"));
    }

    #[test]
    fn deduce_possible_ghosts_narrows_to_unique_candidate() {
        let all_ghosts: Vec<GhostType> = GhostType::all().collect();
        let mut confirmed = HashSet::new();
        assert_eq!(deduce_possible_ghosts(&all_ghosts, &confirmed).len(), 44);

        for ev in GhostType::BeanSidhe.evidences() {
            confirmed.insert(ev);
        }
        let narrowed = deduce_possible_ghosts(&all_ghosts, &confirmed);
        assert_eq!(narrowed, vec![GhostType::BeanSidhe]);
    }

    #[test]
    fn shared_journal_sync_imports_filters_and_lists_pending_writeouts() {
        let all_ghosts: Vec<GhostType> = GhostType::all().collect();
        let mut mem = InvestigatorMemory::default();

        // Local bot confirmed FreezingTemp + EMFLevel5
        assert!(mem.confirm_evidence(Evidence::FreezingTemp, &all_ghosts));
        assert!(mem.confirm_evidence(Evidence::EMFLevel5, &all_ghosts));

        // Shared journal only has FreezingTemp so far, plus teammate's ruled_out & discarded
        let mut shared_found = HashSet::new();
        shared_found.insert(Evidence::FreezingTemp);

        let pending = mem.pending_journal_writeouts(&shared_found);
        assert_eq!(pending, vec![Evidence::EMFLevel5]);

        // Teammate adds SpiritBox to shared_found, rules out FloatingOrbs, and discards a candidate
        shared_found.insert(Evidence::SpiritBox);
        let mut shared_missing = HashSet::new();
        shared_missing.insert(Evidence::FloatingOrbs);

        let baseline = deduce_possible_ghosts_with_journal(
            &all_ghosts,
            &HashSet::from([
                Evidence::FreezingTemp,
                Evidence::EMFLevel5,
                Evidence::SpiritBox,
            ]),
            &shared_missing,
            &HashSet::new(),
        );
        assert!(!baseline.is_empty());

        let mut shared_discarded = HashSet::new();
        if baseline.len() > 1 {
            shared_discarded.insert(baseline[0]);
        }

        let imported = mem.sync_from_shared_journal(
            &shared_found,
            &shared_missing,
            &shared_discarded,
            &all_ghosts,
        );
        assert_eq!(imported, 1);
        assert!(mem.confirmed_evidences.contains(&Evidence::SpiritBox));
        assert!(mem.confirmed_evidence.contains(&"Spirit Box".to_string()));
        assert!(mem.ruled_out_evidences.contains(&Evidence::FloatingOrbs));
        assert_eq!(mem.discarded_ghosts, shared_discarded);

        let expected_after = deduce_possible_ghosts_with_journal(
            &all_ghosts,
            &mem.confirmed_evidences,
            &mem.ruled_out_evidences,
            &mem.discarded_ghosts,
        );
        assert_eq!(mem.possible_ghosts_count, expected_after.len());
        if expected_after.len() == 1 {
            assert_eq!(mem.deduced_ghost, Some(expected_after[0]));
        }

        // Only local-only EMFLevel5 remains pending writeout
        assert_eq!(
            mem.pending_journal_writeouts(&shared_found),
            vec![Evidence::EMFLevel5]
        );
    }

    #[test]
    fn shared_journal_sync_respects_teammate_unmark_and_never_tugs_of_war() {
        let all_ghosts: Vec<GhostType> = GhostType::all().collect();
        let mut mem = InvestigatorMemory::default();

        // 1. Teammate marks EVPRecording -> bot imports it, not self_confirmed, pending stays empty.
        let mut shared_found = HashSet::from([Evidence::EVPRecording]);
        let shared_missing = HashSet::new();
        let shared_discarded = HashSet::new();
        let imported = mem.sync_from_shared_journal(
            &shared_found,
            &shared_missing,
            &shared_discarded,
            &all_ghosts,
        );
        assert_eq!(imported, 1);
        assert!(mem.confirmed_evidences.contains(&Evidence::EVPRecording));
        assert!(
            !mem.self_confirmed_evidences
                .contains(&Evidence::EVPRecording)
        );
        assert!(mem.pending_journal_writeouts(&shared_found).is_empty());

        // 2. Teammate later unmarks EVPRecording -> removed from confirmed_evidences, pending stays empty.
        shared_found.clear();
        mem.sync_from_shared_journal(
            &shared_found,
            &shared_missing,
            &shared_discarded,
            &all_ghosts,
        );
        assert!(!mem.confirmed_evidences.contains(&Evidence::EVPRecording));
        assert!(
            !mem.confirmed_evidence
                .contains(&"EVP Recording".to_string())
        );
        assert!(mem.pending_journal_writeouts(&shared_found).is_empty());

        // 3. Bot self-confirms EMFLevel5 -> pending writeout -> written out -> teammate unmarks/rules out.
        assert!(mem.confirm_evidence(Evidence::EMFLevel5, &all_ghosts));
        assert_eq!(
            mem.pending_journal_writeouts(&shared_found),
            vec![Evidence::EMFLevel5]
        );
        mem.mark_evidence_written_out(Evidence::EMFLevel5);
        assert!(mem.pending_journal_writeouts(&shared_found).is_empty());

        // Simulate teammate first seeing it in shared journal, then unmarking and ruling it out.
        shared_found.insert(Evidence::EMFLevel5);
        mem.sync_from_shared_journal(
            &shared_found,
            &shared_missing,
            &shared_discarded,
            &all_ghosts,
        );
        shared_found.remove(&Evidence::EMFLevel5);
        let shared_missing_emf = HashSet::from([Evidence::EMFLevel5]);
        mem.sync_from_shared_journal(
            &shared_found,
            &shared_missing_emf,
            &shared_discarded,
            &all_ghosts,
        );
        assert!(!mem.confirmed_evidences.contains(&Evidence::EMFLevel5));
        assert!(!mem.confirmed_evidence.contains(&"EMF Level 5".to_string()));
        assert!(mem.pending_journal_writeouts(&shared_found).is_empty());

        // Repeated sensor confirmation must not snap it back into confirmed_evidences or pending.
        assert!(!mem.confirm_evidence(Evidence::EMFLevel5, &all_ghosts));
        assert!(!mem.confirmed_evidences.contains(&Evidence::EMFLevel5));
        assert!(mem.pending_journal_writeouts(&shared_found).is_empty());
    }

    #[test]
    fn record_room_sample_rejects_mid_stair_anchor_and_snaps_flat_floor() {
        let mut mem = InvestigatorMemory::default();

        // Mid-stair sample must not create a poisoned anchor_pos.
        let mid_stair = Position {
            x: 10.0,
            y: 12.0,
            z: 0.50339025,
            visual_priority: 0.0,
        };
        mem.record_room_sample("Hallway", mid_stair, 0.5, Some(10.0), None, false, true);
        assert!(!mem.visited_rooms.contains_key("Hallway"));

        // Flat-floor sample (z = 1.04) snaps anchor_pos.z cleanly to 1.0.
        let flat_ish = Position {
            x: 11.0,
            y: 13.0,
            z: 1.04,
            visual_priority: 0.0,
        };
        mem.record_room_sample("Hallway", flat_ish, 1.0, Some(10.0), None, false, true);
        let room = mem.visited_rooms.get("Hallway").expect("hallway recorded");
        assert_eq!(room.anchor_pos.z, 1.0);
        assert_eq!(room.anchor_pos.x, 11.0);

        // Subsequent mid-stair colder sample must not overwrite anchor_pos.
        let mid_colder = Position {
            x: 15.0,
            y: 15.0,
            z: 0.52,
            visual_priority: 0.0,
        };
        mem.record_room_sample("Hallway", mid_colder, 1.0, Some(2.0), None, false, false);
        let room = mem
            .visited_rooms
            .get("Hallway")
            .expect("hallway still present");
        assert_eq!(room.min_temp_c, Some(2.0));
        assert_eq!(room.anchor_pos.z, 1.0);
        assert_eq!(room.anchor_pos.x, 11.0);
    }

    #[test]
    fn record_room_sample_rejects_stair_footprint_anchor_even_at_lip_or_flat_z() {
        let mut mem = InvestigatorMemory::default();
        mem.known_stairs.insert(
            77,
            KnownObject {
                entity_bits: 77,
                entity: Entity::from_bits(77),
                pos: Position {
                    x: 10.0,
                    y: 20.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
                kind: "stairs".to_string(),
                is_open: None,
                is_on: None,
                stair_offset: Some(1),
                orientation: Some(Orientation::XAxis),
            },
        );

        // Stair lip at z=0.90 must NOT plant anchor_pos.
        let stair_lip = Position {
            x: 10.0,
            y: 20.0,
            z: 0.90,
            visual_priority: 0.0,
        };
        mem.record_room_sample("Living Room", stair_lip, 0.5, Some(9.0), None, false, true);
        assert!(!mem.visited_rooms.contains_key("Living Room"));

        // Flat z=1.00 inside stair footprint + 1-tile margin must also be rejected.
        let flat_near_stair = Position {
            x: 11.0,
            y: 21.0,
            z: 1.00,
            visual_priority: 0.0,
        };
        mem.record_room_sample(
            "Living Room",
            flat_near_stair,
            0.5,
            Some(9.0),
            None,
            false,
            true,
        );
        assert!(!mem.visited_rooms.contains_key("Living Room"));

        // Interior flat tile well clear of the stair footprint succeeds.
        let interior = Position {
            x: 14.0,
            y: 20.0,
            z: 1.00,
            visual_priority: 0.0,
        };
        mem.record_room_sample("Living Room", interior, 1.0, Some(8.0), None, false, true);
        let room = mem.visited_rooms.get("Living Room").expect("room recorded");
        assert_eq!(room.anchor_pos.x, 14.0);
        assert_eq!(room.anchor_pos.z, 1.0);

        // Colder sample on the stair lip updates min_temp_c without moving anchor_pos onto stair.
        mem.record_room_sample("Living Room", stair_lip, 1.0, Some(1.5), None, false, false);
        let room = mem
            .visited_rooms
            .get("Living Room")
            .expect("room still present");
        assert_eq!(room.min_temp_c, Some(1.5));
        assert_eq!(room.anchor_pos.x, 14.0);
        assert_eq!(room.anchor_pos.z, 1.0);
    }

    #[test]
    fn record_room_sample_checked_preserves_walkable_anchor() {
        let mut mem = InvestigatorMemory::default();
        let good_pos = Position::new_i64(16, 24, 0);
        let bad_pos = Position::new_i64(17, 24, 0);

        // Non-walkable initial sample does not plant a poisoned anchor.
        mem.record_room_sample_checked(
            "Hallway",
            bad_pos,
            0.5,
            Some(10.0),
            None,
            false,
            true,
            false,
            false,
            false,
        );
        assert!(!mem.visited_rooms.contains_key("Hallway"));

        // Walkable sample plants a clean anchor.
        mem.record_room_sample_checked(
            "Hallway",
            good_pos,
            1.0,
            Some(9.0),
            None,
            false,
            true,
            true,
            true,
            false,
        );
        let room = mem.visited_rooms.get("Hallway").expect("room recorded");
        assert_eq!(room.anchor_pos.x, 16.0);

        // Subsequent colder non-walkable sample updates min_temp_c without overwriting anchor_pos.
        mem.record_room_sample_checked(
            "Hallway",
            bad_pos,
            1.0,
            Some(2.0),
            None,
            false,
            false,
            false,
            true,
            false,
        );
        let room = mem
            .visited_rooms
            .get("Hallway")
            .expect("room still present");
        assert_eq!(room.min_temp_c, Some(2.0));
        assert_eq!(room.anchor_pos.x, 16.0);
    }

    #[test]
    fn record_sighted_breach_stores_pos_and_room() {
        let mut mem = InvestigatorMemory::default();
        let pos1 = Position::new_i64(8, 14, 0);
        let pos2 = Position::new_i64(19, 22, 1);

        mem.record_sighted_breach(pos1, Some("Kitchen".to_string()));
        assert_eq!(
            mem.sighted_breach_pos.map(|p| p.to_board_position()),
            Some(pos1.to_board_position())
        );
        assert_eq!(mem.sighted_breach_room.as_deref(), Some("Kitchen"));

        // Re-observing the same tile without a room name keeps the known room name.
        mem.record_sighted_breach(pos1, None);
        assert_eq!(mem.sighted_breach_room.as_deref(), Some("Kitchen"));

        // Observing a different tile without a room name replaces the previous room.
        mem.record_sighted_breach(pos2, None);
        assert_eq!(
            mem.sighted_breach_pos.map(|p| p.to_board_position()),
            Some(pos2.to_board_position())
        );
        assert_eq!(mem.sighted_breach_room, None);

        mem.reset();
        assert!(mem.sighted_breach_pos.is_none());
        assert!(mem.sighted_breach_room.is_none());
    }
}
