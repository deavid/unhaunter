//! Stage 3 haunted-object herding (`LocateAndMoveHauntedObjects`) for Theo v3.
//!
//! Fair-play only: Theo only discovers haunted object polarity via line-of-sight
//! `SpectralInfluence` glow when illuminated by `UVTorch` (`uv_attractive`) or
//! `RedTorch` (`red_repulsive`) via `crate::perception::compute_spectral_glow`.
//! Never reads hidden server-only ghost or influence internals.

use crate::theo::belief::{HauntedObjectBelief, HauntedPolarity, WorldBelief};
use crate::theo::blueprint::ArchitecturalBlueprint;
use bevy::prelude::Vec2;
use std::collections::{HashMap, HashSet};
use unspatial_core::boardposition::BoardPosition;

/// Maximum number of `Attractive` haunted objects relocated across herding passes.
pub const MAX_RELOCATED_ATTRACTIVE: usize = 6;

/// Maximum duration (seconds) spent herding per pass on normal-sized maps.
pub const MAX_HERDING_DURATION_SECS: f32 = 90.0;

/// Maximum duration (seconds) spent herding per pass on huge maps (`>= 25` rooms).
pub const MAX_HERDING_DURATION_LARGE_MAP_SECS: f32 = 180.0;

/// Room-count threshold above which herding gets the extended duration budget.
pub const LARGE_MAP_ROOM_THRESHOLD: usize = 25;

/// Minimum seconds observed near the breach before evaluating ghost presence for reopen.
pub const BREACH_OBSERVE_REOPEN_SECS: f32 = 120.0;

/// Minimum ghost presence fraction near the breach; below this reopens herding on large maps.
pub const BREACH_MIN_PRESENCE_RATIO: f32 = 0.10;

/// Minimum distance (tiles) from the breach for a sighting/roar to count as a directional clue.
pub const DIRECTIONAL_CLUE_MIN_BREACH_DIST: f32 = 12.0;

/// Returns the herding pass duration cap scaled to map size.
pub fn max_herding_duration_secs(room_count: usize) -> f32 {
    if room_count >= LARGE_MAP_ROOM_THRESHOLD {
        MAX_HERDING_DURATION_LARGE_MAP_SECS
    } else {
        MAX_HERDING_DURATION_SECS
    }
}

/// Minimum distance (tiles) from the breach center when placing a hauled object.
pub const HERD_DROP_MIN_BREACH_DIST: f32 = 3.0;

/// Maximum distance (tiles) from the breach center when placing a hauled object.
pub const HERD_DROP_MAX_BREACH_DIST: f32 = 8.0;

/// Minimum spacing (tiles) between any two placed haunted objects.
pub const HERD_DROP_MIN_SPACING: f32 = 3.0;

/// Maximum spacing (tiles) between placed haunted objects in the containment cluster.
pub const HERD_DROP_MAX_SPACING: f32 = 8.0;

/// Minimum stamina percentage required to sprint on long transit hauls.
pub const HERD_SPRINT_MIN_STAMINA_PCT: f32 = 50.0;

/// Transit distance threshold (tiles) above which controlled sprinting is allowed.
pub const HERD_LONG_TRANSIT_TILES: f32 = 6.0;

/// Distance (tiles) within which Theo can grab a believed `Attractive` haunted object.
/// Strictly below `queue_pickup_request`'s `min_dist = 1.0` so grabs reliably land.
pub const HERD_GRAB_RANGE_TILES: f32 = 0.85;

/// Maximum consecutive grab attempts on a single believed `Attractive` object before
/// treating its memorized position as stale/unreachable and skipping it.
pub const MAX_FETCH_ATTEMPTS_PER_ENTITY: u32 = 4;

/// Distance (tiles) a previously skipped `Attractive` object must have moved when
/// re-sighted with `UVTorch` before clearing its skip so Theo can re-attempt hauling it.
pub const RESIGHT_MOVE_THRESHOLD_TILES: f32 = 1.5;

/// Maximum number of times a skipped object may be re-targeted after moving.
pub const MAX_RESIGHT_RETRIES_PER_ENTITY: u32 = 2;

/// Distance (tiles) within which Theo drops a hauled object at the chosen placement tile.
pub const HERD_DROP_RANGE_TILES: f32 = 1.5;

/// Dwell duration (seconds) per room while sweeping with `UVTorch` ON.
pub const HERD_ROOM_DWELL_SECS: f32 = 2.5;

/// Runtime cursor state for `LocateAndMoveHauntedObjects`.
#[derive(Debug, Clone, Default)]
pub struct HerdingState {
    pub elapsed_secs: f32,
    pub max_duration_secs: f32,
    pub sweep_rooms: Vec<String>,
    pub sweep_cursor: usize,
    pub room_dwell_secs: f32,
    pub carrying_entity: Option<u64>,
    pub drop_target: Option<BoardPosition>,
    /// Entity awaiting confirmed `PlayerGear.held_item: Some -> None` transition after `drop = true`.
    pub pending_drop_entity: Option<u64>,
    /// Validated drop tile corresponding to `pending_drop_entity`.
    pub pending_drop_tile: Option<BoardPosition>,
    /// Time spent requesting `drop = true` while `held_item` stayed `Some(...)`.
    pub drop_denied_secs: f32,
    pub relocated_count: usize,
    pub skipped_entities: HashSet<u64>,
    pub skipped_failed_positions: HashMap<u64, Vec2>,
    pub resight_retries: HashMap<u64, u32>,
    pub fetch_attempts: HashMap<u64, u32>,
    pub all_rooms_swept: bool,
    pub clue_positions: Vec<bevy::prelude::Vec3>,
    pub breach_observe_secs: f32,
    pub breach_ghost_seen_secs: f32,
}

impl HerdingState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Reopens herding for another pass while preserving `sweep_rooms`, `sweep_cursor`,
    /// `skipped_entities`, `relocated_count`, and `clue_positions` so huge maps finish
    /// sweeping unvisited wings instead of repeating the first slice.
    pub fn prepare_for_reopen(&mut self) {
        self.elapsed_secs = 0.0;
        self.room_dwell_secs = 0.0;
        self.carrying_entity = None;
        self.drop_target = None;
        self.pending_drop_entity = None;
        self.pending_drop_tile = None;
        self.drop_denied_secs = 0.0;
        self.fetch_attempts.clear();
        self.breach_observe_secs = 0.0;
        self.breach_ghost_seen_secs = 0.0;
    }
}

/// Records one grab attempt against `entity_bits` during `FetchAttractive`.
///
/// Returns `true` when attempts reach `MAX_FETCH_ATTEMPTS_PER_ENTITY` and the entity
/// has been added to `skipped_entities` (preventing infinite air-grabbing when an object
/// moved away or is blocked behind furniture).
pub fn record_fetch_attempt_or_skip(state: &mut HerdingState, entity_bits: u64) -> bool {
    record_fetch_attempt_or_skip_at(state, entity_bits, None)
}

/// Same as [`record_fetch_attempt_or_skip`], recording `failed_xy` so a fair `UVTorch`
/// re-sighting at least `RESIGHT_MOVE_THRESHOLD_TILES` away can boundedly retry the item.
pub fn record_fetch_attempt_or_skip_at(
    state: &mut HerdingState,
    entity_bits: u64,
    failed_xy: Option<Vec2>,
) -> bool {
    let attempts = state.fetch_attempts.entry(entity_bits).or_insert(0);
    *attempts += 1;
    if *attempts >= MAX_FETCH_ATTEMPTS_PER_ENTITY {
        state.skipped_entities.insert(entity_bits);
        if let Some(xy) = failed_xy {
            state.skipped_failed_positions.insert(entity_bits, xy);
        }
        state.fetch_attempts.remove(&entity_bits);
        true
    } else {
        false
    }
}

/// Clears a skip entry when a previously failed `uv_attractive` entity is fairly
/// re-sighted with `UVTorch` at least `RESIGHT_MOVE_THRESHOLD_TILES` away from where
/// grabs failed, bounded by `MAX_RESIGHT_RETRIES_PER_ENTITY`.
pub fn maybe_unskip_resighted_entity(
    state: &mut HerdingState,
    entity_bits: u64,
    seen_xy: Vec2,
    spectral_glow: &str,
) -> bool {
    if spectral_glow != "uv_attractive" || !state.skipped_entities.contains(&entity_bits) {
        return false;
    }
    let Some(&failed_xy) = state.skipped_failed_positions.get(&entity_bits) else {
        return false;
    };
    if failed_xy.distance(seen_xy) < RESIGHT_MOVE_THRESHOLD_TILES {
        return false;
    }
    let retries = state.resight_retries.entry(entity_bits).or_insert(0);
    if *retries >= MAX_RESIGHT_RETRIES_PER_ENTITY {
        return false;
    }
    *retries += 1;
    state.skipped_entities.remove(&entity_bits);
    state.skipped_failed_positions.remove(&entity_bits);
    state.fetch_attempts.remove(&entity_bits);
    true
}

/// Returns `true` when ghost presence near the breach is too low (`< 10%` over `>= 120s`)
/// on a large map and unvisited rooms remain to sweep for distracting `Attractive` objects.
pub fn should_reopen_herding(
    observe_secs: f32,
    ghost_seen_secs: f32,
    already_done: bool,
    all_swept: bool,
    is_large_map: bool,
) -> bool {
    is_large_map
        && already_done
        && !all_swept
        && observe_secs >= BREACH_OBSERVE_REOPEN_SECS
        && (ghost_seen_secs / observe_secs) < BREACH_MIN_PRESENCE_RATIO
}

/// Records a fair directional clue (LoS ghost sighting or loud roar heard far from breach).
pub fn record_directional_clue(
    state: &mut HerdingState,
    clue_pos: bevy::prelude::Vec3,
    breach_pos: &BoardPosition,
) {
    let breach_xy = Vec2::new(breach_pos.x as f32, breach_pos.y as f32);
    let clue_xy = Vec2::new(clue_pos.x, clue_pos.y);
    if clue_xy.distance(breach_xy) <= DIRECTIONAL_CLUE_MIN_BREACH_DIST {
        return;
    }
    let already_near = state.clue_positions.iter().any(|p| {
        (p.z.round() as i32) == (clue_pos.z.round() as i32)
            && Vec2::new(p.x, p.y).distance(clue_xy) < 3.0
    });
    if !already_near {
        state.clue_positions.push(clue_pos);
        if state.clue_positions.len() > 16 {
            state.clue_positions.remove(0);
        }
    }
}

/// Synchronizes herding carry/drop state against the real `PlayerGear.held_item`.
///
/// Marks a pending drop as `relocated = true`, records its placement position, and
/// increments `relocated_count` ONLY after `held_item` actually transitions `Some -> None`.
pub fn confirm_herding_drop(
    state: &mut HerdingState,
    belief: &mut WorldBelief,
    held_entity_bits: Option<u64>,
) -> bool {
    if let Some(bits) = held_entity_bits {
        state.carrying_entity = Some(bits);
        state.fetch_attempts.remove(&bits);
        return false;
    }

    if let Some(dropped_bits) = state.pending_drop_entity.take() {
        let drop_tile = state.pending_drop_tile.take();
        if let Some(ref dt) = drop_tile {
            let target_xy = Vec2::new(dt.x as f32, dt.y as f32);
            if let Some(obj) = belief
                .haunted_objects
                .iter_mut()
                .find(|o| o.entity_bits == dropped_bits)
            {
                obj.relocated = true;
                obj.pos = dt.clone();
                obj.exact_xy = Some(target_xy);
            }
            belief.placed_haunted_objects.push(target_xy);
        }
        state.relocated_count += 1;
        state.carrying_entity = None;
        state.drop_target = None;
        state.drop_denied_secs = 0.0;
        return true;
    }

    state.carrying_entity = None;
    state.drop_target = None;
    state.drop_denied_secs = 0.0;
    false
}

/// Reorders only the remaining unswept slice `state.sweep_rooms[state.sweep_cursor..]`
/// so rooms closest to fairly observed/heard ghost clues are swept first.
pub fn reorder_remaining_sweep(
    state: &mut HerdingState,
    blueprint: &ArchitecturalBlueprint,
    breach_floor_z: i32,
) {
    if state.sweep_cursor >= state.sweep_rooms.len() || state.clue_positions.is_empty() {
        return;
    }
    let clues = &state.clue_positions;
    state.sweep_rooms[state.sweep_cursor..].sort_by(|a, b| {
        let score = |name: &str| {
            let Some(node) = blueprint.rooms.get(name) else {
                return (true, f32::INFINITY, true, std::cmp::Reverse(0usize));
            };
            let best_clue_dist = clues
                .iter()
                .map(|c| {
                    let same_z = (c.z.round() as i32) == node.floor_z;
                    let d = node.centroid.distance(Vec2::new(c.x, c.y));
                    if same_z { d } else { d + 40.0 }
                })
                .fold(f32::INFINITY, f32::min);
            let near_any_clue = best_clue_dist < 25.0;
            (
                !near_any_clue,
                best_clue_dist,
                node.floor_z != breach_floor_z,
                std::cmp::Reverse(node.area),
            )
        };
        let sa = score(a);
        let sb = score(b);
        sa.0.cmp(&sb.0)
            .then_with(|| sa.1.total_cmp(&sb.1))
            .then_with(|| sa.2.cmp(&sb.2))
            .then_with(|| sa.3.cmp(&sb.3))
            .then_with(|| a.cmp(b))
    });
}

/// Pure decision returned by [`plan_herding_step`].
#[derive(Debug, Clone, PartialEq)]
pub enum HerdingAction {
    /// Relocate/drop the currently carried `Attractive` object at `drop_tile`.
    CarryToDrop {
        drop_tile: BoardPosition,
        should_sprint: bool,
    },
    /// Move to and grab the believed `Attractive` object at `target_tile`.
    FetchAttractive {
        entity_bits: u64,
        target_tile: BoardPosition,
        should_sprint: bool,
    },
    /// Sweep `room` with `UVTorch` ON to reveal `Attractive` objects fairly.
    SweepRoom { room: String, should_sprint: bool },
    /// Termination cap or sweep exhaustion reached; caller sets `haunted_herding_done = true`.
    Finish,
}

/// Records or updates a fairly perceived haunted object in `WorldBelief`.
///
/// Maps `compute_spectral_glow` output to `HauntedPolarity` without touching any
/// unilluminated or out-of-LoS entity.
pub fn record_perceived_haunted_object(
    belief: &mut WorldBelief,
    entity_bits: u64,
    pos: BoardPosition,
    spectral_glow: &str,
) {
    record_perceived_haunted_object_with_xy(belief, entity_bits, pos, None, spectral_glow);
}

/// Same as [`record_perceived_haunted_object`], preserving exact floating-point world XY
/// so Theo walks inside `queue_pickup_request`'s `< 1.0` tile pickup radius.
pub fn record_perceived_haunted_object_with_xy(
    belief: &mut WorldBelief,
    entity_bits: u64,
    pos: BoardPosition,
    exact_xy: Option<Vec2>,
    spectral_glow: &str,
) {
    let polarity = match spectral_glow {
        "uv_attractive" => HauntedPolarity::Attractive,
        "red_repulsive" => HauntedPolarity::Repulsive,
        _ => return,
    };

    if let Some(existing) = belief
        .haunted_objects
        .iter_mut()
        .find(|o| o.entity_bits == entity_bits)
    {
        existing.pos = pos;
        if exact_xy.is_some() {
            existing.exact_xy = exact_xy;
        }
        existing.polarity = polarity;
    } else {
        belief.haunted_objects.push(HauntedObjectBelief {
            entity_bits,
            pos,
            exact_xy,
            polarity,
            relocated: false,
        });
    }
}

/// Builds the ordered list of rooms to sweep outside `breach_room`:
/// 1. Rooms on the **same floor** (`floor_z == breach_floor_z`) first — far same-floor
///    Attractive objects pull the ghost away from the breach strongest and take seconds to haul.
/// 2. **Larger rooms** (`area` descending) first within each tier.
/// 3. Deterministic alphabetical tie-break on room name.
pub fn build_sweep_order(
    blueprint: &ArchitecturalBlueprint,
    breach_room: &str,
    breach_floor_z: i32,
) -> Vec<String> {
    let mut rooms: Vec<(&String, bool, usize)> = blueprint
        .rooms
        .iter()
        .filter(|(name, _)| name.as_str() != breach_room)
        .map(|(name, node)| (name, node.floor_z == breach_floor_z, node.area))
        .collect();

    rooms.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(b.0))
    });

    rooms.into_iter().map(|(name, _, _)| name.clone()).collect()
}

/// Returns the next unrelocated, non-skipped `Attractive` haunted object belief,
/// preferring far same-floor objects first (and skipping objects already within the
/// breach containment radius on the breach floor). Explicitly ignores `Repulsive` and `Unknown`.
pub fn next_attractive_target(
    haunted_objects: &[HauntedObjectBelief],
    skipped: &HashSet<u64>,
    breach_pos: &BoardPosition,
) -> Option<(u64, BoardPosition)> {
    let breach_xy = Vec2::new(breach_pos.x as f32, breach_pos.y as f32);
    haunted_objects
        .iter()
        .filter(|obj| {
            if obj.polarity != HauntedPolarity::Attractive
                || obj.relocated
                || skipped.contains(&obj.entity_bits)
            {
                return false;
            }
            // Skip Attractive items already parked inside the breach containment zone on the breach floor.
            let same_floor = obj.pos.z == breach_pos.z;
            let xy = Vec2::new(obj.pos.x as f32, obj.pos.y as f32);
            !(same_floor && xy.distance(breach_xy) <= HERD_DROP_MAX_BREACH_DIST)
        })
        .min_by(|a, b| {
            let a_same = a.pos.z == breach_pos.z;
            let b_same = b.pos.z == breach_pos.z;
            let da = Vec2::new(a.pos.x as f32, a.pos.y as f32).distance(breach_xy);
            let db = Vec2::new(b.pos.x as f32, b.pos.y as f32).distance(breach_xy);
            // Same-floor far distractors first (furthest first), then other floors.
            b_same
                .cmp(&a_same)
                .then_with(|| db.total_cmp(&da))
                .then_with(|| a.entity_bits.cmp(&b.entity_bits))
        })
        .map(|obj| (obj.entity_bits, obj.pos.clone()))
}

/// Returns `true` when `candidate` is **`3.0..=8.0` tiles** from `breach_pos`
/// and **`3.0..=8.0` tiles** from every previously placed haunted object.
pub fn is_valid_herd_spacing(candidate: Vec2, breach: Vec2, existing_placed: &[Vec2]) -> bool {
    let breach_dist = candidate.distance(breach);
    if !(HERD_DROP_MIN_BREACH_DIST..=HERD_DROP_MAX_BREACH_DIST).contains(&breach_dist) {
        return false;
    }
    existing_placed.iter().all(|prev| {
        let d = candidate.distance(*prev);
        (HERD_DROP_MIN_SPACING..=HERD_DROP_MAX_SPACING).contains(&d)
    })
}

/// Selects the matching confirmation torch while handling/hauling a haunted object:
/// - `Attractive`: `UVTorch` (fallback: `Videocam`)
/// - `Repulsive`: `RedTorch` (fallback: `Videocam`)
/// - `Unknown`: `UVTorch` -> `RedTorch` -> `Videocam`
pub fn select_herding_torch(
    polarity: HauntedPolarity,
    has_uv_torch: bool,
    has_red_torch: bool,
    has_videocam: bool,
) -> Option<ungear_core::types::gear::kind::GearKind> {
    use ungear_core::types::gear::kind::GearKind;
    let pick = |preferred: GearKind, pref_avail: bool| {
        if pref_avail {
            Some(preferred)
        } else if has_videocam {
            Some(GearKind::Videocam)
        } else {
            None
        }
    };
    match polarity {
        HauntedPolarity::Attractive => pick(GearKind::UVTorch, has_uv_torch),
        HauntedPolarity::Repulsive => pick(GearKind::RedTorch, has_red_torch),
        HauntedPolarity::Unknown => {
            if has_uv_torch {
                Some(GearKind::UVTorch)
            } else if has_red_torch {
                Some(GearKind::RedTorch)
            } else if has_videocam {
                Some(GearKind::Videocam)
            } else {
                None
            }
        }
    }
}

/// Selects a walkable same-floor placement tile around `breach_pos` meeting the strict
/// `3.0..=8.0` tile spacing from both the breach and all previously placed haunted objects.
///
/// Prefers candidates with Line of Sight to `breach_pos`, biased toward `8.0` tiles away
/// (and larger min spacing from already-placed objects). Falls back cleanly to non-LoS
/// `3.0..=8.0` candidates only when no LoS spot exists.
pub fn pick_herd_drop_spot(
    breach_pos: BoardPosition,
    existing_placed: &[Vec2],
    walkable_fn: impl Fn(BoardPosition) -> bool,
    has_los_fn: impl Fn(&BoardPosition, &BoardPosition) -> bool,
) -> Option<BoardPosition> {
    let breach_xy = Vec2::new(breach_pos.x as f32, breach_pos.y as f32);
    let radius = HERD_DROP_MAX_BREACH_DIST.ceil() as i64;
    let mut best_los: Option<(f32, f32, BoardPosition)> = None;
    let mut best_fallback: Option<(f32, f32, BoardPosition)> = None;

    let update_best = |slot: &mut Option<(f32, f32, BoardPosition)>,
                       breach_dist: f32,
                       min_spacing: f32,
                       cand: BoardPosition| {
        let better = match slot {
            None => true,
            Some((best_bd, best_ms, best_p)) => {
                // Bias toward 8.0 tiles away, then larger spacing from prior objects.
                breach_dist > *best_bd + 1e-4
                    || ((breach_dist - *best_bd).abs() <= 1e-4
                        && (min_spacing > *best_ms + 1e-4
                            || ((min_spacing - *best_ms).abs() <= 1e-4
                                && (cand.x, cand.y) < (best_p.x, best_p.y))))
            }
        };
        if better {
            *slot = Some((breach_dist, min_spacing, cand));
        }
    };

    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let cand = BoardPosition {
                x: breach_pos.x + dx,
                y: breach_pos.y + dy,
                z: breach_pos.z,
            };
            let cand_xy = Vec2::new(cand.x as f32, cand.y as f32);
            if !is_valid_herd_spacing(cand_xy, breach_xy, existing_placed) {
                continue;
            }
            if !walkable_fn(cand.clone()) {
                continue;
            }
            let breach_dist = cand_xy.distance(breach_xy);
            let min_spacing = existing_placed
                .iter()
                .map(|p| cand_xy.distance(*p))
                .fold(f32::INFINITY, f32::min);
            if has_los_fn(&cand, &breach_pos) {
                update_best(&mut best_los, breach_dist, min_spacing, cand);
            } else {
                update_best(&mut best_fallback, breach_dist, min_spacing, cand);
            }
        }
    }

    best_los.or(best_fallback).map(|(_, _, p)| p)
}

/// Picks a fallback placement tile inside an adjacent room if the breach room is full/blocked.
pub fn pick_adjacent_herd_drop_spot(
    blueprint: &ArchitecturalBlueprint,
    breach_room: &str,
    breach_pos: BoardPosition,
    existing_placed: &[Vec2],
    walkable_fn: impl Fn(BoardPosition) -> bool,
) -> Option<BoardPosition> {
    let breach_xy = Vec2::new(breach_pos.x as f32, breach_pos.y as f32);
    let adjacent_rooms: HashSet<String> = blueprint
        .doors
        .iter()
        .filter_map(|d| match (d.room_a.as_deref(), d.room_b.as_deref()) {
            (Some(a), Some(b)) if a == breach_room => Some(b.to_string()),
            (Some(a), Some(b)) if b == breach_room => Some(a.to_string()),
            _ => None,
        })
        .collect();

    for adj_name in adjacent_rooms {
        let Some(node) = blueprint.rooms.get(&adj_name) else {
            continue;
        };
        if i64::from(node.floor_z) != breach_pos.z {
            continue;
        }
        let tile = node
            .interior_tiles
            .iter()
            .chain(node.tiles.iter())
            .find(|t| {
                let xy = Vec2::new(t.x as f32, t.y as f32);
                is_valid_herd_spacing(xy, breach_xy, existing_placed) && walkable_fn((*t).clone())
            });
        if let Some(t) = tile {
            return Some(t.clone());
        }
    }

    None
}

/// Controlled sprint policy for long transit hauls while preserving stamina above 50%.
pub fn should_sprint_during_transit(dist_to_goal: f32, stamina_pct: f32) -> bool {
    dist_to_goal >= HERD_LONG_TRANSIT_TILES && stamina_pct >= HERD_SPRINT_MIN_STAMINA_PCT
}

/// Grace duration (seconds) past `MAX_HERDING_DURATION_SECS` to finish dropping an already-carried item.
pub const HERD_CARRY_FINISH_GRACE_SECS: f32 = 30.0;

/// Returns `true` when herding should terminate (count cap, time cap, or exhausted sweep).
pub fn should_finish_herding(state: &HerdingState, sweep_exhausted_no_target: bool) -> bool {
    let base_cap = if state.max_duration_secs > 0.0 {
        state.max_duration_secs
    } else {
        MAX_HERDING_DURATION_SECS
    };
    let time_cap = if state.carrying_entity.is_some() {
        base_cap + HERD_CARRY_FINISH_GRACE_SECS
    } else {
        base_cap
    };
    state.relocated_count >= MAX_RELOCATED_ATTRACTIVE
        || state.elapsed_secs >= time_cap
        || sweep_exhausted_no_target
}

/// High-level pure decision step for `LocateAndMoveHauntedObjects`.
#[allow(clippy::too_many_arguments)]
pub fn plan_herding_step(
    state: &HerdingState,
    belief: &WorldBelief,
    player_xy: Vec2,
    stamina_pct: f32,
    breach_pos: BoardPosition,
    target_drop_tile: Option<BoardPosition>,
    room_centroid: impl Fn(&str) -> Option<Vec2>,
) -> HerdingAction {
    if should_finish_herding(state, false) {
        return HerdingAction::Finish;
    }

    if state.carrying_entity.is_some() {
        let Some(drop_tile) = target_drop_tile else {
            // Never fabricate an unchecked `(breach_x + 4, breach_y)` wall tile when no
            // validated walkable drop spot exists; terminate cleanly so caller can drop safely.
            return HerdingAction::Finish;
        };
        let dist = player_xy.distance(Vec2::new(drop_tile.x as f32, drop_tile.y as f32));
        return HerdingAction::CarryToDrop {
            drop_tile,
            should_sprint: should_sprint_during_transit(dist, stamina_pct),
        };
    }

    if let Some((entity_bits, target_tile)) = next_attractive_target(
        &belief.haunted_objects,
        &state.skipped_entities,
        &breach_pos,
    ) {
        let dist = player_xy.distance(Vec2::new(target_tile.x as f32, target_tile.y as f32));
        return HerdingAction::FetchAttractive {
            entity_bits,
            target_tile,
            should_sprint: should_sprint_during_transit(dist, stamina_pct),
        };
    }

    if let Some(room) = state.sweep_rooms.get(state.sweep_cursor) {
        let dist = room_centroid(room)
            .map(|c| player_xy.distance(c))
            .unwrap_or(0.0);
        return HerdingAction::SweepRoom {
            room: room.clone(),
            should_sprint: should_sprint_during_transit(dist, stamina_pct),
        };
    }

    HerdingAction::Finish
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theo::blueprint::RoomNode;

    fn bp(x: i64, y: i64, z: i64) -> BoardPosition {
        BoardPosition { x, y, z }
    }

    fn make_room(name: &str, floor_z: i32, area: usize) -> RoomNode {
        RoomNode {
            name: name.to_string(),
            floor_z,
            tiles: vec![bp(0, 0, i64::from(floor_z))],
            interior_tiles: vec![bp(0, 0, i64::from(floor_z))],
            centroid: Vec2::ZERO,
            area,
            has_exterior_access: false,
        }
    }

    #[test]
    fn placement_enforces_3_to_8_tile_spacing_from_breach_and_prior_objects() {
        let breach = bp(10, 10, 0);
        let breach_xy = Vec2::new(10.0, 10.0);
        let mut placed: Vec<Vec2> = Vec::new();

        for i in 0..3 {
            let spot = pick_herd_drop_spot(breach.clone(), &placed, |_| true, |_, _| true)
                .expect("should find valid 3-8 tile placement spot");
            let spot_xy = Vec2::new(spot.x as f32, spot.y as f32);
            let bd = spot_xy.distance(breach_xy);
            assert!(
                (HERD_DROP_MIN_BREACH_DIST..=HERD_DROP_MAX_BREACH_DIST).contains(&bd),
                "drop {i} breach distance {bd} out of 3..=8 range"
            );
            for (j, prev) in placed.iter().enumerate() {
                let sd = spot_xy.distance(*prev);
                assert!(
                    (HERD_DROP_MIN_SPACING..=HERD_DROP_MAX_SPACING).contains(&sd),
                    "drop {i} spacing from {j} is {sd} (expected 3..=8)"
                );
            }
            assert_eq!(spot.z, breach.z);
            placed.push(spot_xy);
        }
    }

    #[test]
    fn skips_repulsive_and_unknown_objects_and_tracks_fair_glow_only() {
        let mut belief = WorldBelief::default();
        let breach = bp(0, 0, 0);
        // Unknown / unilluminated glow ignored.
        record_perceived_haunted_object(&mut belief, 1, bp(20, 2, 0), "ir_unknown");
        assert!(belief.haunted_objects.is_empty());

        // RedTorch repulsive recorded as Repulsive and skipped by next_attractive_target.
        record_perceived_haunted_object(&mut belief, 2, bp(20, 3, 0), "red_repulsive");
        assert_eq!(
            next_attractive_target(&belief.haunted_objects, &HashSet::new(), &breach),
            None
        );

        // Already-contained same-floor attractive item (dist <= 8) is skipped.
        record_perceived_haunted_object(&mut belief, 9, bp(4, 0, 0), "uv_attractive");
        assert_eq!(
            next_attractive_target(&belief.haunted_objects, &HashSet::new(), &breach),
            None
        );

        // Distant other-floor attractive vs distant same-floor attractive: prefers same-floor first.
        record_perceived_haunted_object(&mut belief, 4, bp(30, 0, 1), "uv_attractive");
        record_perceived_haunted_object(&mut belief, 3, bp(20, 4, 0), "uv_attractive");
        assert_eq!(
            next_attractive_target(&belief.haunted_objects, &HashSet::new(), &breach),
            Some((3, bp(20, 4, 0)))
        );

        // Once same-floor item is skipped, falls back to other-floor attractive item.
        let mut skipped = HashSet::new();
        skipped.insert(3);
        assert_eq!(
            next_attractive_target(&belief.haunted_objects, &skipped, &breach),
            Some((4, bp(30, 0, 1)))
        );
    }

    #[test]
    fn sweep_order_prioritizes_same_floor_then_other_floors_largest_first_excluding_breach() {
        let mut blueprint = ArchitecturalBlueprint::default();
        blueprint
            .rooms
            .insert("BreachRoom".into(), make_room("BreachRoom", 0, 100));
        blueprint
            .rooms
            .insert("SmallGround".into(), make_room("SmallGround", 0, 20));
        blueprint
            .rooms
            .insert("LargeGround".into(), make_room("LargeGround", 0, 80));
        blueprint
            .rooms
            .insert("SmallUpper".into(), make_room("SmallUpper", 1, 15));
        blueprint
            .rooms
            .insert("LargeUpper".into(), make_room("LargeUpper", 1, 60));

        let order = build_sweep_order(&blueprint, "BreachRoom", 0);
        assert_eq!(
            order,
            vec!["LargeGround", "SmallGround", "LargeUpper", "SmallUpper"]
        );
    }

    #[test]
    fn termination_caps_and_stamina_preserving_sprint() {
        let belief = WorldBelief::default();
        let mut state = HerdingState {
            sweep_rooms: vec!["Hallway".into()],
            ..Default::default()
        };

        // Long haul with >= 50% stamina sprints; < 50% preserves stamina.
        assert!(should_sprint_during_transit(10.0, 60.0));
        assert!(!should_sprint_during_transit(10.0, 49.0));
        assert!(!should_sprint_during_transit(3.0, 90.0));

        // Count cap terminates cleanly.
        state.relocated_count = MAX_RELOCATED_ATTRACTIVE;
        assert!(should_finish_herding(&state, false));
        assert_eq!(
            plan_herding_step(
                &state,
                &belief,
                Vec2::ZERO,
                100.0,
                bp(0, 0, 0),
                None,
                |_| None
            ),
            HerdingAction::Finish
        );

        // Duration cap terminates cleanly.
        state.relocated_count = 0;
        state.elapsed_secs = MAX_HERDING_DURATION_SECS;
        assert!(should_finish_herding(&state, false));
        assert_eq!(
            plan_herding_step(
                &state,
                &belief,
                Vec2::ZERO,
                100.0,
                bp(0, 0, 0),
                None,
                |_| None
            ),
            HerdingAction::Finish
        );

        // Exhausted sweep with no targets terminates cleanly.
        state.elapsed_secs = 5.0;
        state.sweep_cursor = 1;
        assert_eq!(
            plan_herding_step(
                &state,
                &belief,
                Vec2::ZERO,
                100.0,
                bp(0, 0, 0),
                None,
                |_| None
            ),
            HerdingAction::Finish
        );
    }

    #[test]
    fn grab_range_stays_under_game_pickup_radius_and_stores_exact_xy() {
        const { assert!(HERD_GRAB_RANGE_TILES < 1.0) };
        let mut belief = WorldBelief::default();
        record_perceived_haunted_object_with_xy(
            &mut belief,
            77,
            bp(116, 109, 0),
            Some(Vec2::new(116.3, 109.1)),
            "uv_attractive",
        );
        assert_eq!(belief.haunted_objects.len(), 1);
        assert_eq!(
            belief.haunted_objects[0].exact_xy,
            Some(Vec2::new(116.3, 109.1))
        );

        // Re-perceiving updates exact_xy when the object shifts slightly.
        record_perceived_haunted_object_with_xy(
            &mut belief,
            77,
            bp(115, 109, 0),
            Some(Vec2::new(115.2, 109.4)),
            "uv_attractive",
        );
        assert_eq!(
            belief.haunted_objects[0].exact_xy,
            Some(Vec2::new(115.2, 109.4))
        );
    }

    #[test]
    fn skipped_entity_unskips_only_on_moved_uv_resight_and_respects_retry_cap() {
        let mut state = HerdingState::default();
        let id = 4294966528_u64;
        let failed_xy = Vec2::new(101.0, 36.0);

        // Exhaust grab attempts -> skipped with failed XY recorded.
        for _ in 0..MAX_FETCH_ATTEMPTS_PER_ENTITY {
            let _ = record_fetch_attempt_or_skip_at(&mut state, id, Some(failed_xy));
        }
        assert!(state.skipped_entities.contains(&id));

        // Same spot (< 1.5 tiles away) or wrong glow does NOT un-skip.
        assert!(!maybe_unskip_resighted_entity(
            &mut state,
            id,
            Vec2::new(100.4, 35.5),
            "uv_attractive"
        ));
        assert!(!maybe_unskip_resighted_entity(
            &mut state,
            id,
            Vec2::new(98.0, 34.0),
            "red_repulsive"
        ));
        assert!(state.skipped_entities.contains(&id));

        // Fair UV re-sight >= 1.5 tiles away un-skips up to MAX_RESIGHT_RETRIES_PER_ENTITY.
        for retry in 1..=MAX_RESIGHT_RETRIES_PER_ENTITY {
            let new_xy = Vec2::new(101.0 - 2.0 * retry as f32, 36.0);
            assert!(maybe_unskip_resighted_entity(
                &mut state,
                id,
                new_xy,
                "uv_attractive"
            ));
            assert!(!state.skipped_entities.contains(&id));
            for _ in 0..MAX_FETCH_ATTEMPTS_PER_ENTITY {
                let _ = record_fetch_attempt_or_skip_at(&mut state, id, Some(new_xy));
            }
            assert!(state.skipped_entities.contains(&id));
        }

        // Retry cap reached: stays permanently skipped even if moved again.
        assert!(!maybe_unskip_resighted_entity(
            &mut state,
            id,
            Vec2::new(80.0, 20.0),
            "uv_attractive"
        ));
        assert!(state.skipped_entities.contains(&id));

        // Reopen preserves retry exhaustion.
        state.prepare_for_reopen();
        assert!(state.skipped_entities.contains(&id));
        assert!(!maybe_unskip_resighted_entity(
            &mut state,
            id,
            Vec2::new(75.0, 20.0),
            "uv_attractive"
        ));
    }

    #[test]
    fn failed_fetch_attempts_skip_stale_entity_and_persist_across_reopen() {
        let mut state = HerdingState::default();
        let stale_id = 4294940520_u64;

        for attempt in 1..MAX_FETCH_ATTEMPTS_PER_ENTITY {
            assert!(
                !record_fetch_attempt_or_skip(&mut state, stale_id),
                "attempt {attempt} should still retry before skipping"
            );
            assert!(!state.skipped_entities.contains(&stale_id));
        }

        // Reaching MAX_FETCH_ATTEMPTS_PER_ENTITY skips the stale entity and clears its counter.
        assert!(record_fetch_attempt_or_skip(&mut state, stale_id));
        assert!(state.skipped_entities.contains(&stale_id));
        assert!(!state.fetch_attempts.contains_key(&stale_id));

        // Skipped entity must stay skipped across reopened herding passes.
        state.prepare_for_reopen();
        assert!(state.skipped_entities.contains(&stale_id));
        assert!(state.fetch_attempts.is_empty());

        // Plan must no longer target the skipped entity.
        let mut belief = WorldBelief::default();
        record_perceived_haunted_object(&mut belief, stale_id, bp(15, 63, 0), "uv_attractive");
        assert_eq!(
            plan_herding_step(
                &state,
                &belief,
                Vec2::new(15.4, 63.0),
                100.0,
                bp(111, 107, 0),
                None,
                |_| None
            ),
            HerdingAction::Finish
        );
    }

    #[test]
    fn placement_biases_toward_8_tiles_with_los_and_falls_back_without_los() {
        let breach = bp(10, 10, 0);
        let breach_xy = Vec2::new(10.0, 10.0);

        // With LoS everywhere, pick_herd_drop_spot biases toward 8.0 tiles (not ~3.0).
        let spot = pick_herd_drop_spot(breach.clone(), &[], |_| true, |_, _| true)
            .expect("should find LoS spot near 8.0");
        let dist = Vec2::new(spot.x as f32, spot.y as f32).distance(breach_xy);
        assert!(
            (7.5..=HERD_DROP_MAX_BREACH_DIST).contains(&dist),
            "expected drop biased toward 8.0 tiles, got {dist}"
        );

        // If only a 4-tile spot has LoS, prefer it over a closer-to-8 non-LoS spot.
        let los_only = bp(14, 10, 0);
        let picked_los =
            pick_herd_drop_spot(breach.clone(), &[], |_| true, |cand, _| *cand == los_only)
                .expect("should pick LoS spot");
        assert_eq!(picked_los, los_only);

        // With zero LoS spots available, fall back cleanly to non-LoS biased toward 8.0.
        let fallback = pick_herd_drop_spot(breach.clone(), &[], |_| true, |_, _| false)
            .expect("should fall back to non-LoS spot");
        let fb_dist = Vec2::new(fallback.x as f32, fallback.y as f32).distance(breach_xy);
        assert!((7.5..=HERD_DROP_MAX_BREACH_DIST).contains(&fb_dist));
    }

    #[test]
    fn matching_torch_selects_uv_for_attractive_red_for_repulsive_with_videocam_fallback() {
        use ungear_core::types::gear::kind::GearKind;
        assert_eq!(
            select_herding_torch(HauntedPolarity::Attractive, true, true, true),
            Some(GearKind::UVTorch)
        );
        assert_eq!(
            select_herding_torch(HauntedPolarity::Attractive, false, true, true),
            Some(GearKind::Videocam)
        );
        assert_eq!(
            select_herding_torch(HauntedPolarity::Repulsive, true, true, true),
            Some(GearKind::RedTorch)
        );
        assert_eq!(
            select_herding_torch(HauntedPolarity::Repulsive, true, false, true),
            Some(GearKind::Videocam)
        );
        assert_eq!(
            select_herding_torch(HauntedPolarity::Attractive, false, false, false),
            None
        );
    }

    #[test]
    fn reopen_herding_triggers_on_low_breach_presence_and_preserves_cursor() {
        // < 10% presence over >= 120s on large map with unswept rooms -> reopen.
        assert!(should_reopen_herding(120.0, 10.0, true, false, true));
        // >= 10% presence stays put.
        assert!(!should_reopen_herding(120.0, 12.0, true, false, true));
        // Too early (< 120s) stays put.
        assert!(!should_reopen_herding(119.0, 0.0, true, false, true));
        // All rooms already swept -> do not reopen forever.
        assert!(!should_reopen_herding(200.0, 0.0, true, true, true));

        // Reopen preserves sweep_cursor, skipped_entities, and relocated_count.
        let mut state = HerdingState {
            elapsed_secs: 95.0,
            max_duration_secs: max_herding_duration_secs(30),
            sweep_rooms: vec!["A".into(), "B".into(), "C".into()],
            sweep_cursor: 2,
            relocated_count: 1,
            breach_observe_secs: 130.0,
            breach_ghost_seen_secs: 4.0,
            ..Default::default()
        };
        state.skipped_entities.insert(42);
        assert_eq!(state.max_duration_secs, MAX_HERDING_DURATION_LARGE_MAP_SECS);
        assert_eq!(max_herding_duration_secs(12), MAX_HERDING_DURATION_SECS);

        state.prepare_for_reopen();
        assert_eq!(state.sweep_cursor, 2);
        assert_eq!(state.relocated_count, 1);
        assert!(state.skipped_entities.contains(&42));
        assert_eq!(state.elapsed_secs, 0.0);
        assert_eq!(state.breach_observe_secs, 0.0);
    }

    #[test]
    fn directional_clue_biases_remaining_sweep_without_touching_visited_prefix() {
        let mut bp_map = ArchitecturalBlueprint::default();
        for (name, cx, cy, fz, area) in [
            ("Visited", 0.0, 0.0, 0, 50),
            ("FarWest", -30.0, 0.0, 0, 50),
            ("EastWing", 35.0, 0.0, 0, 40),
        ] {
            bp_map.rooms.insert(
                name.into(),
                RoomNode {
                    name: name.into(),
                    floor_z: fz,
                    tiles: vec![bp(cx as i64, cy as i64, i64::from(fz))],
                    interior_tiles: vec![bp(cx as i64, cy as i64, i64::from(fz))],
                    centroid: Vec2::new(cx, cy),
                    area,
                    has_exterior_access: false,
                },
            );
        }
        let mut state = HerdingState {
            sweep_rooms: vec!["Visited".into(), "FarWest".into(), "EastWing".into()],
            sweep_cursor: 1,
            ..Default::default()
        };
        // Clue near EastWing (> 12 tiles from breach at origin).
        record_directional_clue(
            &mut state,
            bevy::prelude::Vec3::new(34.0, 1.0, 0.0),
            &bp(0, 0, 0),
        );
        reorder_remaining_sweep(&mut state, &bp_map, 0);
        // Visited prefix untouched; EastWing moved ahead of FarWest!
        assert_eq!(state.sweep_rooms, vec!["Visited", "EastWing", "FarWest"]);
    }

    #[test]
    fn reorder_remaining_sweep_breaks_distance_ties_largest_area_first() {
        let mut bp_map = ArchitecturalBlueprint::default();
        for (name, area) in [("SmallRoom", 12), ("LargeHall", 120)] {
            bp_map.rooms.insert(
                name.into(),
                RoomNode {
                    name: name.into(),
                    floor_z: 0,
                    tiles: vec![bp(20, 0, 0)],
                    interior_tiles: vec![bp(20, 0, 0)],
                    centroid: Vec2::new(20.0, 0.0),
                    area,
                    has_exterior_access: false,
                },
            );
        }
        let mut state = HerdingState {
            sweep_rooms: vec!["SmallRoom".into(), "LargeHall".into()],
            sweep_cursor: 0,
            ..Default::default()
        };
        record_directional_clue(
            &mut state,
            bevy::prelude::Vec3::new(20.0, 0.0, 0.0),
            &bp(0, 0, 0),
        );
        reorder_remaining_sweep(&mut state, &bp_map, 0);
        assert_eq!(state.sweep_rooms, vec!["LargeHall", "SmallRoom"]);
    }

    #[test]
    fn herding_drop_confirms_only_after_held_item_clears_and_refuses_wall_fallback() {
        let mut state = HerdingState {
            carrying_entity: Some(77),
            drop_target: Some(bp(5, 2, 0)),
            pending_drop_entity: Some(77),
            pending_drop_tile: Some(bp(5, 2, 0)),
            ..Default::default()
        };
        let mut belief = WorldBelief::default();
        belief.haunted_objects.push(HauntedObjectBelief {
            entity_bits: 77,
            pos: bp(1, 1, 0),
            exact_xy: Some(Vec2::new(1.0, 1.0)),
            polarity: HauntedPolarity::Attractive,
            relocated: false,
        });

        // While held_item is still Some(77), do NOT mark relocated or increment count.
        assert!(!confirm_herding_drop(&mut state, &mut belief, Some(77)));
        assert_eq!(state.relocated_count, 0);
        assert!(!belief.haunted_objects[0].relocated);
        assert!(belief.placed_haunted_objects.is_empty());

        // Missing validated drop tile must NOT fabricate (breach_x + 4, breach_y).
        assert_eq!(
            plan_herding_step(
                &state,
                &belief,
                Vec2::ZERO,
                100.0,
                bp(10, 10, 0),
                None,
                |_| None
            ),
            HerdingAction::Finish
        );

        // Once held_item transitions to None, commit relocation exactly once.
        assert!(confirm_herding_drop(&mut state, &mut belief, None));
        assert_eq!(state.relocated_count, 1);
        assert!(belief.haunted_objects[0].relocated);
        assert_eq!(belief.haunted_objects[0].pos, bp(5, 2, 0));
        assert_eq!(belief.placed_haunted_objects, vec![Vec2::new(5.0, 2.0)]);
        assert!(!confirm_herding_drop(&mut state, &mut belief, None));
        assert_eq!(state.relocated_count, 1);
    }
}
