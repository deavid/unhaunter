use bevy::platform::collections::HashMap as BevyHashMap;
use bevy::prelude::Vec2;
use std::collections::{HashMap, HashSet};
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::orientation::Orientation;
use unspatial_core::position::Position;

pub(crate) const NAV_TILE_COOLDOWN_SECS: f64 = 30.0;
pub(crate) const NAV_TILE_FAILURE_THRESHOLD: u8 = 3;

pub(crate) const INTERMEDIATE_ADVANCE_RADIUS: f32 = 0.42;
pub(crate) const FINAL_SETTLE_RADIUS: f32 = 0.35;
pub(crate) const SETTLE_HYSTERESIS_RADIUS: f32 = 0.60;
pub(crate) const BRAKE_START_RADIUS: f32 = 1.15;

pub(crate) const AIM_BEAM_MAGNITUDE: f32 = 240.0;
pub(crate) const AIM_TURN_RATE_RAD_PER_SEC: f32 = 6.5;

pub(crate) const BREACH_SIGHT_MIN_VIS: f32 = 0.25;
pub(crate) const BREACH_SIGHT_MAX_DIST: f32 = 10.0;
pub(crate) const BREACH_SIGHT_HOLD_SECS: f32 = 0.4;
pub(crate) const SWITCH_TOGGLE_COOLDOWN_SECS: f64 = 15.0;

/// Require sustained clear same-floor line-of-sight before locking onto a `GhostBreach`.
pub(crate) fn update_breach_sight_hold(
    vis: f32,
    same_floor: bool,
    xy_dist: f32,
    dt: f32,
    hold_secs: &mut f32,
) -> bool {
    if same_floor && vis >= BREACH_SIGHT_MIN_VIS && xy_dist <= BREACH_SIGHT_MAX_DIST {
        *hold_secs += dt;
        *hold_secs >= BREACH_SIGHT_HOLD_SECS
    } else {
        *hold_secs = 0.0;
        false
    }
}

/// Return `true` when enough time has elapsed since the last toggle on `entity_bits`.
pub(crate) fn can_toggle_switch(
    entity_bits: u64,
    now_secs: f64,
    cooldowns: &HashMap<u64, f64>,
) -> bool {
    cooldowns
        .get(&entity_bits)
        .is_none_or(|&until| now_secs >= until)
}

/// Breakers may only be flipped ON (`is_on != Some(true)`) and obey the same
/// per-entity `15.0s` toggle cooldown as light switches so Theo never flips a
/// fuse box repeatedly or toggles power back OFF.
pub(crate) fn can_toggle_breaker(
    entity_bits: u64,
    is_on: Option<bool>,
    now_secs: f64,
    cooldowns: &HashMap<u64, f64>,
) -> bool {
    is_on != Some(true) && can_toggle_switch(entity_bits, now_secs, cooldowns)
}

/// Returns true if a known breaker on the same floor is strictly closer to the
/// player than `target_dist` (within interact range `1.6`), meaning pressing `E`
/// (`player_input.interact`) would accidentally toggle the fuse box instead of
/// the intended door or light switch.
pub(crate) fn breaker_would_intercept_interact(
    player_pos: &Position,
    target_dist: f32,
    breakers: impl IntoIterator<Item = (Position, Option<bool>)>,
) -> bool {
    let cur_z = player_pos.z.round() as i32;
    breakers.into_iter().any(|(bpos, _is_on)| {
        bpos.z.round() as i32 == cur_z && {
            let bdist = player_pos.distance_zf(&bpos, 6.0);
            bdist <= 1.6 && bdist + 0.05 < target_dist
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WaypointSteeringDecision {
    pub pop_count: usize,
    pub movement: Vec2,
    pub allow_run: bool,
    pub settled_at: Option<Vec2>,
}

/// Pure waypoint steering & arrival-settling decision for a player at `player_xy`.
pub(crate) fn compute_waypoint_steering(
    player_xy: Vec2,
    waypoints: &[(Vec2, bool)],
    want_run: bool,
    settled_goal: Option<Vec2>,
) -> WaypointSteeringDecision {
    if waypoints.is_empty() {
        return WaypointSteeringDecision {
            pop_count: 0,
            movement: Vec2::ZERO,
            allow_run: false,
            settled_at: settled_goal,
        };
    }

    let mut pop_count = 0;
    while pop_count + 1 < waypoints.len() {
        let (wp_xy, is_move_only) = waypoints[pop_count];
        if is_move_only && (wp_xy - player_xy).length() <= INTERMEDIATE_ADVANCE_RADIUS {
            pop_count += 1;
        } else {
            break;
        }
    }

    let (target_xy, is_move_only) = waypoints[pop_count];
    let to_target = target_xy - player_xy;
    let dist = to_target.length();

    if pop_count == waypoints.len() - 1 && is_move_only {
        let within_settle = dist <= FINAL_SETTLE_RADIUS;
        let within_hysteresis = settled_goal.is_some_and(|sg| {
            (sg - target_xy).length() <= 0.25 && dist <= SETTLE_HYSTERESIS_RADIUS
        });
        if within_settle || within_hysteresis {
            return WaypointSteeringDecision {
                pop_count: pop_count + 1,
                movement: Vec2::ZERO,
                allow_run: false,
                settled_at: Some(target_xy),
            };
        }

        let allow_run = want_run && dist > BRAKE_START_RADIUS;
        let mag = if dist < BRAKE_START_RADIUS {
            ((dist - FINAL_SETTLE_RADIUS) / (BRAKE_START_RADIUS - FINAL_SETTLE_RADIUS))
                .clamp(0.35, 1.0)
        } else {
            1.0
        };
        return WaypointSteeringDecision {
            pop_count,
            movement: to_target.normalize_or_zero() * mag,
            allow_run,
            settled_at: None,
        };
    }

    let allow_run = if is_move_only {
        want_run
    } else {
        want_run && dist > 1.8
    };
    WaypointSteeringDecision {
        pop_count,
        movement: to_target.normalize_or_zero(),
        allow_run,
        settled_at: None,
    }
}

pub(crate) struct PurposefulAimInput<'a> {
    pub player_xy: Vec2,
    pub movement: Vec2,
    pub active_target_xy: Option<Vec2>,
    pub room_center_xy: Option<Vec2>,
    pub scan_pois: &'a [Vec2],
    pub holding_directional_tool: bool,
    pub elapsed_secs: f32,
    pub prev_aim_unit: Vec2,
    pub dt: f32,
}

/// Computes smoothed `(unit_aim, scaled_aim_dir)` with full `AIM_BEAM_MAGNITUDE`.
pub(crate) fn compute_purposeful_aim(input: PurposefulAimInput<'_>) -> (Vec2, Vec2) {
    let desired_unit = if input.movement.length_squared() > 0.01 {
        let base = input.movement.normalize();
        if let Some(target_xy) = input.active_target_xy {
            let to_target = target_xy - input.player_xy;
            let dist = to_target.length();
            if dist <= 2.2 && dist > 0.15 {
                let target_dir = to_target / dist;
                let blend_weight = ((2.2 - dist) / 2.2).clamp(0.25, 0.75);
                let blended = base.lerp(target_dir, blend_weight).normalize_or_zero();
                if blended != Vec2::ZERO {
                    blended
                } else {
                    target_dir
                }
            } else {
                base
            }
        } else {
            base
        }
    } else if input.holding_directional_tool
        || input.room_center_xy.is_some()
        || !input.scan_pois.is_empty()
    {
        let valid_pois: Vec<Vec2> = input
            .scan_pois
            .iter()
            .copied()
            .filter(|poi| (*poi - input.player_xy).length() > 0.35)
            .collect();
        if !valid_pois.is_empty() {
            let idx = ((input.elapsed_secs.max(0.0) / 2.5) as usize) % valid_pois.len();
            let base_dir = (valid_pois[idx] - input.player_xy).normalize();
            let sweep_rad = (input.elapsed_secs * 1.1).sin() * 0.49;
            Vec2::from_angle(sweep_rad).rotate(base_dir).normalize()
        } else if let Some(center_xy) = input
            .room_center_xy
            .filter(|c| (*c - input.player_xy).length() > 0.35)
        {
            let base_dir = (center_xy - input.player_xy).normalize();
            let sweep_rad = (input.elapsed_secs * 0.75).sin() * 1.13;
            Vec2::from_angle(sweep_rad).rotate(base_dir).normalize()
        } else {
            Vec2::from_angle(input.elapsed_secs * 0.85)
        }
    } else if let Some(target_xy) = input
        .active_target_xy
        .filter(|t| (*t - input.player_xy).length() > 0.15)
    {
        (target_xy - input.player_xy).normalize()
    } else if input.prev_aim_unit.length_squared() >= 0.01 {
        input.prev_aim_unit.normalize()
    } else {
        Vec2::X
    };

    let smoothed_unit = if input.prev_aim_unit.length_squared() < 0.01 {
        desired_unit
    } else {
        let prev = input.prev_aim_unit.normalize();
        let angle = prev.perp_dot(desired_unit).atan2(prev.dot(desired_unit));
        let max_step = AIM_TURN_RATE_RAD_PER_SEC * input.dt.max(0.0);
        let step = angle.clamp(-max_step, max_step);
        Vec2::from_angle(step)
            .rotate(prev)
            .normalize_or(desired_unit)
    };

    (smoothed_unit, smoothed_unit * AIM_BEAM_MAGNITUDE)
}

pub(crate) const DOOR_OSCILLATION_WINDOW_SECS: f64 = 12.0;
pub(crate) const DOOR_OSCILLATION_MAX_CROSSINGS: usize = 3;

/// Return `true` when the bot can transition from approach-and-enter into room/stair
/// sweeping — either inside a named room, or inside an unnamed lobby after crossing an
/// exterior door when a stair exists on the current floor or 4s have elapsed.
pub(crate) fn should_enter_sweep_from_unnamed_lobby(
    current_room_is_some: bool,
    visited_doors_count: usize,
    has_stair_on_cur_floor: bool,
    elapsed_in_approach_secs: f32,
) -> bool {
    current_room_is_some
        || (visited_doors_count > 0 && (has_stair_on_cur_floor || elapsed_in_approach_secs >= 4.0))
}

/// Record a crossing attempt for `door_bits` at `now_secs`, pruning entries older
/// than `DOOR_OSCILLATION_WINDOW_SECS`, and return `true` if the bot is oscillating
/// across the same door (>= 3 crossings within 12s).
pub(crate) fn record_door_crossing_and_check_oscillation(
    history: &mut Vec<(u64, f64)>,
    door_bits: u64,
    now_secs: f64,
) -> bool {
    history.retain(|&(_, ts)| now_secs - ts <= DOOR_OSCILLATION_WINDOW_SECS);
    history.push((door_bits, now_secs));
    let count = history.iter().filter(|&&(id, _)| id == door_bits).count();
    count >= DOOR_OSCILLATION_MAX_CROSSINGS
}

pub(crate) fn should_escape_breach_room(
    secs_since_last_evidence: f32,
    possible_ghosts_count: usize,
    has_unexplored_target: bool,
) -> bool {
    has_unexplored_target && possible_ghosts_count > 1 && secs_since_last_evidence >= 25.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NeedDarkFlashlightLoc {
    NotFoundOrInBackpack,
    LeftHand,
    Belt(u8),
    Overflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NeedDarkDouseAction {
    None,
    CloseBackpack,
    UseLeftHand,
    BeltTap(u8),
}

/// Choose the next mission phase once a ghost has been deduced.
pub(crate) fn deduced_ghost_next_phase(has_usable_flask: bool) -> &'static str {
    if has_usable_flask {
        "expel_ghost"
    } else {
        "craft_repellent"
    }
}

/// Decide whether `run_sweep_rooms` should initiate a cross-floor revisit to a room.
pub(crate) fn should_revisit_cross_floor_room(
    is_find_breach: bool,
    room_swept: bool,
    room_failed: bool,
    stair_cooldown_secs: f32,
    revisit_cooldown_until: Option<f64>,
    now_secs: f64,
) -> bool {
    if stair_cooldown_secs > 0.0 {
        return false;
    }
    if revisit_cooldown_until.is_some_and(|u| now_secs < u) {
        return false;
    }
    if is_find_breach && (room_swept || room_failed) {
        return false;
    }
    true
}

/// Decide whether a 3-mode `Flashlight` (`Off -> Low -> Mid -> High -> Off`) needs another toggle.
pub(crate) fn flashlight_toggle_step_needed(
    want_on: bool,
    is_on: bool,
    remaining_steps: u8,
) -> bool {
    if want_on {
        !is_on
    } else {
        is_on && remaining_steps > 0
    }
}

/// Choose how to switch off an ON `Flashlight` before dark-evidence testing without
/// ever firing `belt_tap` while `backpack_ui` is open or softlocking past `4.0s`.
pub(crate) fn douse_action_for_need_dark(
    flashlight_loc: NeedDarkFlashlightLoc,
    flashlight_is_on: bool,
    active_hand_is_other_light: bool,
    backpack_open: bool,
    douse_attempt_secs: f32,
) -> NeedDarkDouseAction {
    let remaining_steps = if douse_attempt_secs >= 4.0 { 0 } else { 3 };
    if !flashlight_toggle_step_needed(false, flashlight_is_on, remaining_steps) {
        return NeedDarkDouseAction::None;
    }
    match flashlight_loc {
        NeedDarkFlashlightLoc::NotFoundOrInBackpack => NeedDarkDouseAction::None,
        NeedDarkFlashlightLoc::LeftHand => NeedDarkDouseAction::UseLeftHand,
        NeedDarkFlashlightLoc::Overflow => {
            if active_hand_is_other_light {
                NeedDarkDouseAction::None
            } else {
                NeedDarkDouseAction::UseLeftHand
            }
        }
        NeedDarkFlashlightLoc::Belt(slot) => {
            if !active_hand_is_other_light {
                NeedDarkDouseAction::UseLeftHand
            } else if backpack_open {
                NeedDarkDouseAction::CloseBackpack
            } else {
                NeedDarkDouseAction::BeltTap(slot)
            }
        }
    }
}

/// Decide whether `run_sweep_rooms` should traverse a stair with `stair_offset` (`!= 0`).
/// Never descends back to an already-visited empty floor (0 unvisited doors, 0 unswept
/// rooms, 0 unvisited stairs) or leaves a floor that still has unvisited doors or rooms.
/// Once `cur_visited_rooms_count >= 2` (or `cur_z` has no unvisited doors/rooms) and
/// `dest_has_unfailed_rooms` is true, allows re-descending to `z=0` even if `dest_swept`
/// or `dest_has_visited_stairs` is true.
#[allow(clippy::too_many_arguments)]
pub(crate) fn should_take_sweep_stair(
    stair_offset: i32,
    dest_swept: bool,
    dest_has_unvisited_doors: bool,
    dest_has_unswept_rooms: bool,
    dest_has_unvisited_stairs: bool,
    dest_has_visited_stairs: bool,
    dest_has_unfailed_rooms: bool,
    cur_has_unvisited_doors_or_rooms: bool,
    visited_rooms_empty: bool,
    cur_visited_rooms_count: usize,
) -> bool {
    if stair_offset == 0 || cur_has_unvisited_doors_or_rooms {
        return false;
    }
    if stair_offset < 0 && visited_rooms_empty {
        return false;
    }
    if dest_has_unvisited_doors || dest_has_unswept_rooms || dest_has_unvisited_stairs {
        return true;
    }
    if dest_has_unfailed_rooms && cur_visited_rooms_count >= 2 {
        return true;
    }
    if dest_swept || dest_has_visited_stairs {
        return false;
    }
    true
}

/// Record a pathfinding failure for `tile` at `now_secs`. Once a tile reaches
/// `NAV_TILE_FAILURE_THRESHOLD` failures, blacklists it for `cooldown_secs` and returns `true`.
pub(crate) fn record_nav_tile_failure(
    map: &mut HashMap<BoardPosition, (u8, f64)>,
    tile: BoardPosition,
    now_secs: f64,
    cooldown_secs: f64,
) -> bool {
    let entry = map.entry(tile).or_insert((0, 0.0));
    if entry.0 >= NAV_TILE_FAILURE_THRESHOLD && now_secs >= entry.1 {
        entry.0 = 0;
        entry.1 = 0.0;
    }
    entry.0 = entry.0.saturating_add(1);
    if entry.0 >= NAV_TILE_FAILURE_THRESHOLD {
        entry.1 = now_secs + cooldown_secs;
        true
    } else {
        entry.1 = now_secs;
        false
    }
}

/// Return `true` when `tile` is currently under an active nav-failure cooldown.
pub(crate) fn is_nav_tile_blacklisted(
    map: &HashMap<BoardPosition, (u8, f64)>,
    tile: &BoardPosition,
    now_secs: f64,
) -> bool {
    map.get(tile)
        .is_some_and(|&(count, until)| count >= NAV_TILE_FAILURE_THRESHOLD && now_secs < until)
}

/// Snap a goal tile `(gx, gy, gz)` to itself if `is_ok`, or to the closest valid tile to
/// `goal` found along the segment from `goal` toward `start` or within radius `1..=6`.
pub(crate) fn snap_goal_to_walkable_visible(
    start: (i64, i64, i64),
    goal: (i64, i64, i64),
    is_ok: impl Fn(i64, i64, i64) -> bool,
) -> Option<(i64, i64, i64)> {
    if is_ok(goal.0, goal.1, goal.2) {
        return Some(goal);
    }

    let z = goal.2;
    let mut best: Option<((i64, i64), (i64, i64, i64))> = None;
    let consider = |cand: (i64, i64, i64), best: &mut Option<((i64, i64), (i64, i64, i64))>| {
        if !is_ok(cand.0, cand.1, cand.2) {
            return;
        }
        let d_goal = (cand.0 - goal.0).pow(2) + (cand.1 - goal.1).pow(2);
        let d_start = (cand.0 - start.0).pow(2) + (cand.1 - start.1).pow(2);
        let key = (d_goal, d_start);
        if best.is_none_or(|(bkey, _)| key < bkey) {
            *best = Some((key, cand));
        }
    };

    // March from goal toward start so long-distance invisible goals still snap cleanly.
    let dx = start.0 - goal.0;
    let dy = start.1 - goal.1;
    let steps = dx.abs().max(dy.abs()).clamp(1, 24);
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        let lx = (goal.0 as f32 + dx as f32 * t).round() as i64;
        let ly = (goal.1 as f32 + dy as f32 * t).round() as i64;
        consider((lx, ly, z), &mut best);
    }

    // Search expanding radius 1..=6 around goal.
    for r in 1..=6_i64 {
        for oy in -r..=r {
            for ox in -r..=r {
                if ox.abs().max(oy.abs()) != r {
                    continue;
                }
                consider((goal.0 + ox, goal.1 + oy, z), &mut best);
            }
        }
    }

    best.map(|(_, pos)| pos)
}

/// Return `true` when a carried `RepellentFlask` actually holds usable liquid (`qty > 0`).
/// Falls back to checking `status_text` for `"flask empty"` when component data is absent.
pub(crate) fn is_repellent_flask_usable(
    qty: Option<i32>,
    has_liquid: Option<bool>,
    status_text: Option<&str>,
) -> bool {
    if let (Some(q), Some(liq)) = (qty, has_liquid) {
        return q > 0 && liq;
    }
    if let Some(q) = qty {
        return q > 0;
    }
    if let Some(false) = has_liquid {
        return false;
    }
    !status_text.is_some_and(|s| s.to_ascii_lowercase().contains("flask empty"))
}

/// Hold repellent fire until fair ghost presence is observed (never blindly dump on timer).
pub(crate) fn should_activate_repellent(
    ghost_presence_detected: bool,
    _expel_room_wait_secs: f32,
) -> bool {
    ghost_presence_detected
}

/// Choose a directly sighted `GhostBreach` room if it has not already failed evidence gathering.
pub(crate) fn pick_sighted_breach_room(
    sighted_room: Option<&str>,
    failed_rooms: &HashSet<String>,
) -> Option<String> {
    sighted_room
        .filter(|room| !failed_rooms.contains(*room))
        .map(str::to_string)
}

/// Decide whether tactical movement should sprint, keeping indoor scanning calm so
/// directional/thermal tools do not overshoot targets.
pub(crate) fn should_sprint_tactical(
    is_tense: bool,
    stamina_pct: f32,
    dist_to_goal: f32,
    indoor_scanning: bool,
) -> bool {
    if is_tense || indoor_scanning {
        false
    } else {
        crate::autopilot::survival::should_sprint_for_normal_movement(
            is_tense,
            stamina_pct,
            dist_to_goal,
        )
    }
}

/// Co-op light-switch etiquette: never turn a switch ON if it is the breach room, a teammate
/// is inside, a teammate nearby is using a dark-dependent tool, or it was turned OFF externally.
pub(crate) fn should_flip_switch_coop(
    is_breach_room: bool,
    teammate_in_room: bool,
    teammate_near_with_dark_tool: bool,
    turned_off_externally: bool,
    already_flipped: bool,
) -> bool {
    !(is_breach_room
        || teammate_in_room
        || teammate_near_with_dark_tool
        || turned_off_externally
        || already_flipped)
}

/// Track back-and-forth bouncing between two rooms without new confirmed evidence.
/// Resets whenever `confirmed_evidence_count` changes or a 3rd room breaks the pair.
/// Returns `true` once the same room pair has bounced `>= 6` times.
pub(crate) fn update_room_pair_oscillation(
    current_room: Option<&str>,
    confirmed_evidence_count: usize,
    last_room: &mut Option<String>,
    recent_pair: &mut Option<(String, String)>,
    oscillation_count: &mut u32,
    last_evidence_count: &mut usize,
) -> bool {
    if confirmed_evidence_count != *last_evidence_count {
        *last_evidence_count = confirmed_evidence_count;
        *oscillation_count = 0;
        *recent_pair = None;
    }
    let Some(cur) = current_room else {
        return false;
    };
    let Some(prev) = last_room.as_deref() else {
        *last_room = Some(cur.to_string());
        return false;
    };
    if prev == cur {
        return false;
    }
    let pair = if prev <= cur {
        (prev.to_string(), cur.to_string())
    } else {
        (cur.to_string(), prev.to_string())
    };
    if recent_pair.as_ref() == Some(&pair) {
        *oscillation_count += 1;
    } else {
        *recent_pair = Some(pair);
        *oscillation_count = 1;
    }
    *last_room = Some(cur.to_string());
    *oscillation_count >= 6
}

/// Return `true` when tile `(tile_x, tile_y, tile_z)` lies inside or within a 1-tile
/// safety margin of a stair's elevation hitbox (`adjust_elevation_on_stairs`) on either
/// its origin floor or its landing floor (`stair_z + stair_offset`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn is_near_stair_footprint(
    tile_x: i64,
    tile_y: i64,
    tile_z: i64,
    stair_x: i64,
    stair_y: i64,
    stair_z: i64,
    stair_offset: i32,
    orientation: Option<Orientation>,
) -> bool {
    let on_stair_floor =
        tile_z == stair_z || (stair_offset != 0 && tile_z == stair_z + i64::from(stair_offset));
    if !on_stair_floor {
        return false;
    }
    match orientation {
        Some(Orientation::XAxis) => {
            tile_x >= stair_x - 1 && tile_x <= stair_x + 2 && (tile_y - stair_y).abs() <= 2
        }
        Some(Orientation::YAxis) => {
            (tile_x - stair_x).abs() <= 2 && tile_y >= stair_y - 2 && tile_y <= stair_y + 1
        }
        _ => (tile_x - stair_x).abs() <= 2 && (tile_y - stair_y).abs() <= 2,
    }
}

/// Return `true` when `tile` and all 4 cardinal neighbors on the same floor belong to `room_name`.
pub(crate) fn is_interior_room_tile(
    room_tiles: &BevyHashMap<BoardPosition, String>,
    tile: &BoardPosition,
    room_name: &str,
) -> bool {
    let is_same = |dx: i64, dy: i64| {
        room_tiles
            .get(&BoardPosition {
                x: tile.x + dx,
                y: tile.y + dy,
                z: tile.z,
            })
            .map(String::as_str)
            == Some(room_name)
    };
    is_same(0, 0) && is_same(1, 0) && is_same(-1, 0) && is_same(0, 1) && is_same(0, -1)
}

/// Return `true` if any known, unvisited, non-blacklisted stair leads to a different floor.
/// Each item is `(entity_bits, stair_offset, has_orientation, is_blacklisted)`.
pub(crate) fn has_unvisited_stair_for_sweep(
    stairs: impl IntoIterator<Item = (u64, Option<i32>, bool, bool)>,
    visited_stairs: &HashSet<u64>,
) -> bool {
    stairs
        .into_iter()
        .any(|(bits, offset, has_ori, blacklisted)| {
            !visited_stairs.contains(&bits)
                && !blacklisted
                && has_ori
                && offset.is_some_and(|o| o != 0)
        })
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BreachLockInput {
    pub strong_room_found: bool,
    pub cold_room_has_unvisited_neighbor_door: bool,
    pub sweep_limit_reached: bool,
    pub has_unvisited_door: bool,
    pub has_unvisited_stair: bool,
    pub after_escape: bool,
    pub has_new_discovery_since_escape: bool,
    pub find_breach_secs: f32,
    pub empty_queue_secs: f32,
}

/// Decide whether `run_win_find_breach` may lock a candidate breach room now.
/// After escaping a failed breach room, refuses to re-lock stale already-visited rooms
/// while unvisited stairs or doors remain until new post-escape discovery or timeout.
pub(crate) fn should_lock_breach_candidate(input: BreachLockInput) -> bool {
    if input.after_escape && !input.has_new_discovery_since_escape {
        let all_explored = !input.has_unvisited_stair && !input.has_unvisited_door;
        let stalled_fallback = input.find_breach_secs >= 10.0
            && (!input.has_unvisited_stair || input.empty_queue_secs >= 5.0);
        if !all_explored && !stalled_fallback {
            return false;
        }
    }
    if input.has_unvisited_stair && input.empty_queue_secs < 5.0 && input.find_breach_secs < 45.0 {
        return input.strong_room_found && !input.cold_room_has_unvisited_neighbor_door;
    }
    (input.strong_room_found && !input.cold_room_has_unvisited_neighbor_door)
        || input.sweep_limit_reached
}

pub(crate) fn has_localized_breach_signal(
    min_temp_c: Option<f32>,
    ambient_temp_c: Option<f32>,
    max_emf: Option<f32>,
    glitch_seen: bool,
    has_non_orb_confirmed: bool,
) -> bool {
    let strong_cold = min_temp_c.is_some_and(|t| t < 5.0)
        || ambient_temp_c
            .zip(min_temp_c)
            .is_some_and(|(amb, t)| amb - t >= 3.0);
    let emf5_peak = max_emf.is_some_and(|e| e >= 4.5);
    let glitch_with_cool_temp = glitch_seen
        && (min_temp_c.is_some_and(|t| t < 9.0)
            || ambient_temp_c
                .zip(min_temp_c)
                .is_some_and(|(amb, t)| amb - t >= 1.5));
    strong_cold || has_non_orb_confirmed || emf5_peak || glitch_with_cool_temp
}

fn raw_stair_step_off_xy(
    stair_pos: (f32, f32, f32),
    cur_z: f32,
    stair_offset: i32,
    orientation: Option<Orientation>,
) -> Option<(f32, f32)> {
    if stair_offset == 0 {
        return None;
    }
    let cur_floor = cur_z.round();
    let origin_floor = stair_pos.2.round();
    let landing_floor = (stair_pos.2 + stair_offset as f32).round();
    let on_origin = cur_floor == origin_floor;
    let on_landing = cur_floor == landing_floor;
    if !on_origin && !on_landing {
        return None;
    }
    let (sx, sy, _) = stair_pos;
    match (orientation?, on_origin, stair_offset > 0) {
        (Orientation::XAxis, true, true) => Some((sx, sy - 2.0)),
        (Orientation::XAxis, true, false) => Some((sx, sy + 1.0)),
        (Orientation::XAxis, false, true) => Some((sx, sy + 2.0)),
        (Orientation::XAxis, false, false) => Some((sx, sy - 3.0)),
        (Orientation::YAxis, true, true) => Some((sx + 2.0, sy)),
        (Orientation::YAxis, true, false) => Some((sx - 1.0, sy)),
        (Orientation::YAxis, false, true) => Some((sx - 2.0, sy)),
        (Orientation::YAxis, false, false) => Some((sx + 3.0, sy)),
        _ => None,
    }
}

/// Compute a step-off target along the stair's open entry/exit lane to clear the foot or
/// landing without pushing sideways into a railing. Returns `None` once within `0.45` tiles.
pub(crate) fn stair_open_axis_step_off(
    player_xy: (f32, f32),
    stair_pos: (f32, f32, f32),
    cur_z: f32,
    stair_offset: i32,
    orientation: Option<Orientation>,
) -> Option<(f32, f32)> {
    let (tx, ty) = raw_stair_step_off_xy(stair_pos, cur_z, stair_offset, orientation)?;
    let dist = Vec2::new(tx - player_xy.0, ty - player_xy.1).length();
    if dist <= 0.45 { None } else { Some((tx, ty)) }
}

/// Ensure missing room data on a stair footprint (or without a path to the van) is never
/// treated as "already outdoors" for straight-line Van movement.
pub(crate) fn should_treat_missing_room_as_outdoors(
    current_room_is_some: bool,
    on_or_near_stair: bool,
    path_to_van_found: bool,
) -> bool {
    !current_room_is_some && !on_or_near_stair && path_to_van_found
}

/// Return a unit vector strictly along the stair's open axis toward `stair_open_axis_step_off`
/// (or away from the stair center along that axis once past/near the step-off point).
pub(crate) fn choose_stair_escape_nudge(
    player_xy: (f32, f32),
    stair_pos: (f32, f32, f32),
    cur_z: f32,
    stair_offset: i32,
    orientation: Option<Orientation>,
) -> Option<Vec2> {
    let (tx, ty) = raw_stair_step_off_xy(stair_pos, cur_z, stair_offset, orientation)?;
    let away_x = tx - stair_pos.0;
    let away_y = ty - stair_pos.1;
    let step_off = stair_open_axis_step_off(player_xy, stair_pos, cur_z, stair_offset, orientation);
    match orientation? {
        Orientation::XAxis => {
            let past_step_off = (player_xy.1 - stair_pos.1) * away_y > 0.0
                && (player_xy.1 - stair_pos.1).abs() >= away_y.abs();
            let dir_y = match step_off {
                Some((_, sy)) if !past_step_off && (sy - player_xy.1).abs() > 1e-4 => {
                    (sy - player_xy.1).signum()
                }
                _ => away_y.signum(),
            };
            Some(Vec2::new(0.0, dir_y))
        }
        Orientation::YAxis => {
            let past_step_off = (player_xy.0 - stair_pos.0) * away_x > 0.0
                && (player_xy.0 - stair_pos.0).abs() >= away_x.abs();
            let dir_x = match step_off {
                Some((sx, _)) if !past_step_off && (sx - player_xy.0).abs() > 1e-4 => {
                    (sx - player_xy.0).signum()
                }
                _ => away_x.signum(),
            };
            Some(Vec2::new(dir_x, 0.0))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waypoint_steering_advances_corners_and_settles_without_oscillation() {
        for hz in [60.0_f32, 30.0_f32] {
            let dt = 1.0 / hz;
            let walk_speed = 4.5_f32;
            let mut pos = Vec2::new(0.0, 0.0);
            let corner = Vec2::new(4.0, 0.0);
            let goal = Vec2::new(4.0, 4.0);
            let mut wps = vec![(corner, true), (Vec2::new(4.0, 2.0), true), (goal, true)];
            let mut settled_goal = None;

            let mut arrived_frame = None;
            let mut settled_streak = 0;
            let mut prev_dist_to_goal = f32::MAX;
            let mut min_brake_mag = f32::MAX;
            let mut saw_corner_transition_moving = false;

            for frame in 0..400 {
                let decision = compute_waypoint_steering(pos, &wps, true, settled_goal);
                let prev_len = wps.len();
                for _ in 0..decision.pop_count {
                    wps.remove(0);
                }
                if prev_len == 3 && wps.len() < 3 {
                    assert!(
                        decision.movement.length() > 0.0,
                        "dead-stop hitch at corner at {hz}Hz"
                    );
                    saw_corner_transition_moving = true;
                }
                settled_goal = decision.settled_at;

                if wps.is_empty() {
                    assert_eq!(decision.movement, Vec2::ZERO);
                    assert!(!decision.allow_run);
                    if arrived_frame.is_none() {
                        arrived_frame = Some(frame);
                    }
                    settled_streak += 1;
                    if settled_streak >= 60 {
                        break;
                    }
                    continue;
                }

                let dist_goal = (goal - pos).length();
                if dist_goal <= BRAKE_START_RADIUS {
                    assert!(
                        !decision.allow_run,
                        "sprint should be disabled inside brake radius at {hz}Hz"
                    );
                    min_brake_mag = min_brake_mag.min(decision.movement.length());
                }
                if wps.len() == 1 {
                    assert!(
                        dist_goal <= prev_dist_to_goal + 1e-4,
                        "overshoot/reversal near goal at {hz}Hz: {dist_goal} > {prev_dist_to_goal}"
                    );
                    prev_dist_to_goal = dist_goal;
                }

                let speed = if decision.allow_run {
                    walk_speed * 2.3
                } else {
                    walk_speed
                };
                pos += decision.movement * speed * dt;
            }

            assert!(
                saw_corner_transition_moving,
                "never crossed corner at {hz}Hz"
            );
            assert!(arrived_frame.is_some(), "failed to arrive at {hz}Hz");
            assert!(
                (goal - pos).length() <= FINAL_SETTLE_RADIUS,
                "did not settle inside FINAL_SETTLE_RADIUS at {hz}Hz"
            );
            assert!(
                (0.35 - 1e-4..0.99).contains(&min_brake_mag),
                "expected smooth deceleration taper at {hz}Hz, got min_brake_mag={min_brake_mag}"
            );
            assert_eq!(
                settled_streak, 60,
                "expected 60 consecutive settled frames at {hz}Hz"
            );

            // Hysteresis holds steady under minor <0.55 perturbation if target re-issued.
            let perturbed = goal + Vec2::new(0.50, 0.0);
            let hyst = compute_waypoint_steering(perturbed, &[(goal, true)], true, settled_goal);
            assert_eq!(hyst.pop_count, 1);
            assert_eq!(hyst.movement, Vec2::ZERO);
            assert_eq!(hyst.settled_at, Some(goal));
        }
    }

    #[test]
    fn purposeful_aim_tracks_travel_vector_at_full_beam_magnitude() {
        let mut prev_unit = Vec2::X;
        let movement = Vec2::new(0.0, 1.0);
        let mut last_scaled = Vec2::ZERO;

        for i in 0..30 {
            let (unit, scaled) = compute_purposeful_aim(PurposefulAimInput {
                player_xy: Vec2::new(5.0, 5.0),
                movement,
                active_target_xy: None,
                room_center_xy: None,
                scan_pois: &[],
                holding_directional_tool: true,
                elapsed_secs: i as f32 / 60.0,
                prev_aim_unit: prev_unit,
                dt: 1.0 / 60.0,
            });
            assert!(
                (scaled.length() - AIM_BEAM_MAGNITUDE).abs() < 1e-3,
                "expected magnitude ~{}, got {}",
                AIM_BEAM_MAGNITUDE,
                scaled.length()
            );
            prev_unit = unit;
            last_scaled = scaled;
        }

        assert!(
            prev_unit.dot(movement.normalize()) > 0.98,
            "aim failed to converge to travel vector: {prev_unit:?}"
        );
        assert!((last_scaled.length() - AIM_BEAM_MAGNITUDE).abs() < 1e-3);
    }

    #[test]
    fn purposeful_aim_sweeps_room_interior_and_pois_when_scanning() {
        let pois = [
            Vec2::new(10.0, 5.0),
            Vec2::new(5.0, 10.0),
            Vec2::new(1.0, 5.0),
        ];
        let mut prev_unit = Vec2::ZERO;
        let mut angles = Vec::new();

        for step in 0..200 {
            let elapsed = step as f32 * 0.05;
            let (unit, scaled) = compute_purposeful_aim(PurposefulAimInput {
                player_xy: Vec2::new(5.0, 5.0),
                movement: Vec2::ZERO,
                active_target_xy: None,
                room_center_xy: Some(Vec2::new(8.0, 8.0)),
                scan_pois: &pois,
                holding_directional_tool: true,
                elapsed_secs: elapsed,
                prev_aim_unit: prev_unit,
                dt: 0.05,
            });
            assert!((scaled.length() - AIM_BEAM_MAGNITUDE).abs() < 1e-3);
            angles.push(unit.y.atan2(unit.x));
            prev_unit = unit;
        }

        // Verify wide angular coverage (>= 90 deg / PI/2 rad span across room POIs).
        let mut max_pairwise_dot_diff = 0.0_f32;
        for &a in &angles {
            for &b in &angles {
                let d = (a - b)
                    .sin()
                    .abs()
                    .max(if (a - b).cos() < 0.0 { 1.0 } else { 0.0 });
                max_pairwise_dot_diff = max_pairwise_dot_diff.max(d);
            }
        }
        assert!(
            max_pairwise_dot_diff >= 0.99,
            "expected >= 90 deg sweep span across POIs"
        );
    }

    #[test]
    fn unnamed_lobby_with_stairs_transitions_to_sweep_for_01b() {
        // Outside before opening/visiting any door: stay in approach_and_enter.
        assert!(!should_enter_sweep_from_unnamed_lobby(false, 0, true, 0.0));
        assert!(!should_enter_sweep_from_unnamed_lobby(false, 0, true, 10.0));
        // Inside a named room: always transition.
        assert!(should_enter_sweep_from_unnamed_lobby(true, 0, false, 0.0));
        // Inside unnamed z=0 lobby after visiting exterior door with stairs on cur floor: transition immediately.
        assert!(should_enter_sweep_from_unnamed_lobby(false, 1, true, 0.0));
        // Without visible stairs yet, wait up to 4s before entering sweep.
        assert!(!should_enter_sweep_from_unnamed_lobby(false, 1, false, 3.9));
        assert!(should_enter_sweep_from_unnamed_lobby(false, 1, false, 4.0));
    }

    #[test]
    fn transient_emf_in_warm_room_does_not_hijack_find_breach() {
        // Transient EMF 3.0-4.0 or glitch in a warm 15.0°C ambient room must NOT lock breach.
        assert!(!has_localized_breach_signal(
            Some(15.0),
            Some(15.0),
            Some(4.0),
            false,
            false,
        ));
        assert!(!has_localized_breach_signal(
            Some(15.0),
            Some(15.0),
            Some(1.0),
            true,
            false,
        ));
        // Strong cold drop (>= 3.0°C below ambient or < 5.0°C) triggers localized breach.
        assert!(has_localized_breach_signal(
            Some(11.0),
            Some(15.0),
            Some(1.0),
            false,
            false,
        ));
        assert!(has_localized_breach_signal(
            Some(4.5),
            None,
            None,
            false,
            false,
        ));
        // EMF5 peak (>= 4.5) triggers localized breach.
        assert!(has_localized_breach_signal(
            Some(15.0),
            Some(15.0),
            Some(5.0),
            false,
            false,
        ));
        // Glitch + cool temp triggers localized breach.
        assert!(has_localized_breach_signal(
            Some(13.0),
            Some(15.0),
            None,
            true,
            false,
        ));
        // Confirmed non-orb evidence triggers localized breach.
        assert!(has_localized_breach_signal(None, None, None, false, true));
    }

    #[test]
    fn door_oscillation_detector_blacklists_after_three_rapid_crossings() {
        let mut history = Vec::new();
        assert!(!record_door_crossing_and_check_oscillation(
            &mut history,
            42,
            10.0
        ));
        assert!(!record_door_crossing_and_check_oscillation(
            &mut history,
            42,
            11.0
        ));
        assert!(record_door_crossing_and_check_oscillation(
            &mut history,
            42,
            12.0
        ));

        // Old crossings (> 12s ago) prune cleanly so a much later crossing does not false-trigger.
        let mut aged = Vec::new();
        assert!(!record_door_crossing_and_check_oscillation(
            &mut aged, 99, 1.0
        ));
        assert!(!record_door_crossing_and_check_oscillation(
            &mut aged, 99, 2.0
        ));
        assert!(!record_door_crossing_and_check_oscillation(
            &mut aged, 99, 15.0
        ));
        assert_eq!(aged.len(), 1);
    }

    #[test]
    fn breach_escape_triggers_after_25s_idle_even_with_one_confirmed_evidence() {
        // After confirming 1st evidence (e.g. EMF Level 5) in Hallway with 3 ghost candidates left:
        assert!(!should_escape_breach_room(24.9, 3, true));
        assert!(should_escape_breach_room(25.0, 3, true));
        // Do not escape if ghost is already uniquely deduced or no unexplored target remains:
        assert!(!should_escape_breach_room(30.0, 1, true));
        assert!(!should_escape_breach_room(30.0, 3, false));
    }

    #[test]
    fn need_dark_douse_closes_backpack_before_belt_tap_and_bounds_timeout() {
        // When active hand is non-light and Flashlight is on belt, toggle cleanly with UseLeftHand.
        assert_eq!(
            douse_action_for_need_dark(NeedDarkFlashlightLoc::Belt(0), true, false, true, 0.0),
            NeedDarkDouseAction::UseLeftHand
        );
        // When active hand is another light emitter and backpack is open, close backpack first.
        assert_eq!(
            douse_action_for_need_dark(NeedDarkFlashlightLoc::Belt(1), true, true, true, 0.5),
            NeedDarkDouseAction::CloseBackpack
        );
        // Once backpack is closed, belt_tap is allowed.
        assert_eq!(
            douse_action_for_need_dark(NeedDarkFlashlightLoc::Belt(1), true, true, false, 0.5),
            NeedDarkDouseAction::BeltTap(1)
        );
        // Flashlight in backpack or already timed out (>= 4.0s) skips dousing instead of softlocking.
        assert_eq!(
            douse_action_for_need_dark(
                NeedDarkFlashlightLoc::NotFoundOrInBackpack,
                true,
                true,
                false,
                0.0
            ),
            NeedDarkDouseAction::None
        );
        assert_eq!(
            douse_action_for_need_dark(NeedDarkFlashlightLoc::Belt(1), true, true, false, 2.0),
            NeedDarkDouseAction::BeltTap(1)
        );
        assert_eq!(
            douse_action_for_need_dark(NeedDarkFlashlightLoc::Belt(1), true, true, false, 4.0),
            NeedDarkDouseAction::None
        );
    }

    #[test]
    fn sweep_stair_commits_to_upper_floor_on_01b_instead_of_descending_to_empty_z0() {
        // At z=0 unnamed lobby (dest_z=1 unexplored): climb up.
        assert!(should_take_sweep_stair(
            1, false, false, false, false, false, false, false, true, 0
        ));
        // At z=1 right after climbing from empty z=0 (z=0 has 0 doors, 0 unswept rooms, stair on z=0 visited):
        // must NOT descend back to empty z=0!
        assert!(!should_take_sweep_stair(
            -1, false, false, false, false, true, false, false, true, 0
        ));
        // Also must not leave z=1 while z=1 still has unvisited doors or unswept rooms.
        assert!(!should_take_sweep_stair(
            -1, false, true, false, false, true, false, true, false, 1
        ));
        // If z=0 still has unvisited doors or unswept rooms and z=1 is done, descending IS allowed.
        assert!(should_take_sweep_stair(
            -1, false, true, false, false, true, true, false, false, 1
        ));
    }

    #[test]
    fn stair_footprint_rejects_lip_and_adjacent_margin_and_accepts_interior_tiles() {
        // XAxis stair at (10, 20, 0) -> z=1 (+1 offset): hitbox x in [10,11], y in [19,21]; +1 margin x in [9,12], y in [18,22].
        assert!(is_near_stair_footprint(
            10,
            20,
            0,
            10,
            20,
            0,
            1,
            Some(Orientation::XAxis)
        ));
        assert!(is_near_stair_footprint(
            12,
            22,
            1,
            10,
            20,
            0,
            1,
            Some(Orientation::XAxis)
        ));
        assert!(!is_near_stair_footprint(
            13,
            20,
            1,
            10,
            20,
            0,
            1,
            Some(Orientation::XAxis)
        ));
        assert!(!is_near_stair_footprint(
            10,
            20,
            -1,
            10,
            20,
            0,
            1,
            Some(Orientation::XAxis)
        ));

        // YAxis stair at (15, 25, 1) -> z=0 (-1 offset): hitbox x in [14,16], y in [24,25]; +1 margin x in [13,17], y in [23,26].
        assert!(is_near_stair_footprint(
            15,
            25,
            1,
            15,
            25,
            1,
            -1,
            Some(Orientation::YAxis)
        ));
        assert!(is_near_stair_footprint(
            13,
            23,
            0,
            15,
            25,
            1,
            -1,
            Some(Orientation::YAxis)
        ));
        assert!(!is_near_stair_footprint(
            15,
            27,
            1,
            15,
            25,
            1,
            -1,
            Some(Orientation::YAxis)
        ));
    }

    #[test]
    fn interior_room_tile_requires_all_four_cardinal_neighbors_in_same_room() {
        let mut tiles = BevyHashMap::new();
        for x in 4..=6 {
            for y in 4..=6 {
                tiles.insert(BoardPosition { x, y, z: 0 }, "Living Room".to_string());
            }
        }
        assert!(is_interior_room_tile(
            &tiles,
            &BoardPosition { x: 5, y: 5, z: 0 },
            "Living Room"
        ));
        assert!(!is_interior_room_tile(
            &tiles,
            &BoardPosition { x: 4, y: 5, z: 0 },
            "Living Room"
        ));
    }

    #[test]
    fn breach_escape_and_multifloor_commitment_for_02a_02c_03b() {
        // 02A: Attic locked with 0 evidence for 25s, all doors visited, but alternate unfailed room exists:
        assert!(should_escape_breach_room(25.0, 6, true));

        // 02C / 03B: Right after escaping z=0 room, unvisited stair to z=1/-1 exists -> refuse stale re-lock!
        let stairs = [(101, Some(1), true, false)];
        let visited_stairs = HashSet::new();
        assert!(has_unvisited_stair_for_sweep(stairs, &visited_stairs));

        assert!(!should_lock_breach_candidate(BreachLockInput {
            strong_room_found: true,
            cold_room_has_unvisited_neighbor_door: false,
            sweep_limit_reached: true,
            has_unvisited_door: false,
            has_unvisited_stair: true,
            after_escape: true,
            has_new_discovery_since_escape: false,
            find_breach_secs: 0.02,
            empty_queue_secs: 0.0,
        }));

        // Even at 12s while still climbing/sweeping via stair, do not re-lock stale z=0 room.
        assert!(!should_lock_breach_candidate(BreachLockInput {
            strong_room_found: false,
            cold_room_has_unvisited_neighbor_door: false,
            sweep_limit_reached: true,
            has_unvisited_door: false,
            has_unvisited_stair: true,
            after_escape: true,
            has_new_discovery_since_escape: false,
            find_breach_secs: 12.0,
            empty_queue_secs: 0.0,
        }));

        // Once upper/basement floor room is swept/discovered with strong signal, locking succeeds.
        assert!(should_lock_breach_candidate(BreachLockInput {
            strong_room_found: true,
            cold_room_has_unvisited_neighbor_door: false,
            sweep_limit_reached: true,
            has_unvisited_door: false,
            has_unvisited_stair: false,
            after_escape: true,
            has_new_discovery_since_escape: true,
            find_breach_secs: 14.0,
            empty_queue_secs: 0.0,
        }));
    }

    #[test]
    fn snap_goal_picks_nearest_walkable_visible_tile_along_line_or_radius() {
        // Goal itself invalid, tile at radius 1 (19, 10, 0) valid -> picks (19, 10, 0).
        let snapped = snap_goal_to_walkable_visible((10, 10, 0), (20, 10, 0), |x, y, z| {
            z == 0 && (x, y) != (20, 10) && x <= 19
        });
        assert_eq!(snapped, Some((19, 10, 0)));

        // Goal invalid and radius 1..=6 around goal invalid, but tile along line at (12, 10, 0) valid.
        let line_snapped = snap_goal_to_walkable_visible((10, 10, 0), (20, 10, 0), |x, y, z| {
            z == 0 && x <= 12 && y == 10
        });
        assert_eq!(line_snapped, Some((12, 10, 0)));

        // Radius 2 diagonal tile closer to goal than any line tile when line is blocked.
        let radius_snapped = snap_goal_to_walkable_visible((10, 10, 0), (20, 10, 0), |x, y, z| {
            z == 0 && (x, y) == (20, 12)
        });
        assert_eq!(radius_snapped, Some((20, 12, 0)));

        // No valid tile anywhere -> None.
        assert_eq!(
            snap_goal_to_walkable_visible((10, 10, 0), (20, 10, 0), |_, _, _| false),
            None
        );
    }

    #[test]
    fn failed_nav_tile_cooldown_suppresses_repeat_calls_until_expiry() {
        let mut map = HashMap::new();
        let tile = BoardPosition { x: 17, y: 24, z: 0 };

        assert!(!record_nav_tile_failure(&mut map, tile.clone(), 10.0, 30.0));
        assert!(!is_nav_tile_blacklisted(&map, &tile, 10.0));
        assert!(!record_nav_tile_failure(&mut map, tile.clone(), 10.5, 30.0));
        assert!(!is_nav_tile_blacklisted(&map, &tile, 10.5));

        // 3rd failure blacklists for 30.0s.
        assert!(record_nav_tile_failure(&mut map, tile.clone(), 11.0, 30.0));
        assert!(is_nav_tile_blacklisted(&map, &tile, 11.0));
        assert!(is_nav_tile_blacklisted(&map, &tile, 40.9));

        // After expiry (>= 41.0), tile is unblacklisted and requires 3 fresh failures.
        assert!(!is_nav_tile_blacklisted(&map, &tile, 41.0));
        assert!(!record_nav_tile_failure(&mut map, tile.clone(), 41.0, 30.0));
        assert!(!is_nav_tile_blacklisted(&map, &tile, 41.0));
    }

    #[test]
    fn has_usable_repellent_flask_rejects_empty_flask() {
        // RepellentFlask keeps liquid_content = Some(ghost) even when qty == 0.
        assert!(!is_repellent_flask_usable(
            Some(0),
            Some(true),
            Some("Flask Empty")
        ));
        assert!(!is_repellent_flask_usable(Some(0), Some(true), None));
        assert!(!is_repellent_flask_usable(Some(400), Some(false), None));
        assert!(is_repellent_flask_usable(
            Some(400),
            Some(true),
            Some("Full")
        ));
        assert!(is_repellent_flask_usable(Some(1), Some(true), None));

        // StatusText fallback when component values are absent.
        assert!(!is_repellent_flask_usable(
            None,
            None,
            Some("Repellent: Flask Empty")
        ));
        assert!(is_repellent_flask_usable(
            None,
            None,
            Some("Repellent: Ready")
        ));
    }

    #[test]
    fn should_activate_repellent_requires_ghost_presence_or_timeout() {
        assert!(!should_activate_repellent(false, 0.0));
        assert!(!should_activate_repellent(false, 12.0));
        assert!(!should_activate_repellent(false, 24.9));
        assert!(!should_activate_repellent(false, 25.0));
        assert!(!should_activate_repellent(false, 120.0));
        assert!(should_activate_repellent(true, 0.0));
        assert!(should_activate_repellent(true, 25.0));
    }

    #[test]
    fn visible_ghost_breach_in_los_locks_breach_room_immediately() {
        let mut failed = HashSet::new();
        assert_eq!(
            pick_sighted_breach_room(Some("Basement"), &failed),
            Some("Basement".to_string())
        );
        assert_eq!(pick_sighted_breach_room(None, &failed), None);

        failed.insert("Basement".to_string());
        assert_eq!(pick_sighted_breach_room(Some("Basement"), &failed), None);
        assert_eq!(
            pick_sighted_breach_room(Some("Kitchen"), &failed),
            Some("Kitchen".to_string())
        );
    }

    #[test]
    fn calm_indoor_scanning_disables_sprint_while_outdoor_transit_allows_sprint() {
        assert!(!should_sprint_tactical(false, 95.0, 10.0, true));
        assert!(should_sprint_tactical(false, 95.0, 10.0, false));
        assert!(!should_sprint_tactical(true, 95.0, 10.0, false));
        assert!(!should_sprint_tactical(false, 60.0, 10.0, false));
        assert!(!should_sprint_tactical(false, 95.0, 2.5, false));
    }

    #[test]
    fn coop_light_switch_etiquette_respects_breach_teammate_and_external_off() {
        assert!(should_flip_switch_coop(false, false, false, false, false));
        assert!(!should_flip_switch_coop(true, false, false, false, false));
        assert!(!should_flip_switch_coop(false, true, false, false, false));
        assert!(!should_flip_switch_coop(false, false, true, false, false));
        assert!(!should_flip_switch_coop(false, false, false, true, false));
        assert!(!should_flip_switch_coop(false, false, false, false, true));
    }

    #[test]
    fn breach_sight_hold_requires_sustained_close_clear_visibility() {
        let mut hold = 0.0;
        // Too dim (0.05 < 0.25), too far (14.0 > 10.0), or wrong floor must reset and reject.
        assert!(!update_breach_sight_hold(0.05, true, 4.0, 0.5, &mut hold));
        assert_eq!(hold, 0.0);
        assert!(!update_breach_sight_hold(0.8, true, 14.0, 0.5, &mut hold));
        assert_eq!(hold, 0.0);
        assert!(!update_breach_sight_hold(0.8, false, 4.0, 0.5, &mut hold));
        assert_eq!(hold, 0.0);

        // Brief 0.1s glimpse is not enough; holding >= 0.4s confirms.
        assert!(!update_breach_sight_hold(0.25, true, 10.0, 0.1, &mut hold));
        assert!(!update_breach_sight_hold(0.5, true, 6.0, 0.2, &mut hold));
        assert!(update_breach_sight_hold(0.5, true, 6.0, 0.15, &mut hold));

        // Any break resets the accumulator.
        assert!(!update_breach_sight_hold(0.1, true, 6.0, 0.1, &mut hold));
        assert_eq!(hold, 0.0);
    }

    #[test]
    fn switch_toggle_cooldown_prevents_disco_ball() {
        let mut cooldowns = HashMap::new();
        assert!(can_toggle_switch(42, 10.0, &cooldowns));

        cooldowns.insert(42, 10.0 + SWITCH_TOGGLE_COOLDOWN_SECS);
        assert!(!can_toggle_switch(42, 10.5, &cooldowns));
        assert!(!can_toggle_switch(42, 24.99, &cooldowns));
        assert!(can_toggle_switch(42, 25.0, &cooldowns));
        assert!(can_toggle_switch(99, 10.5, &cooldowns));
    }

    #[test]
    fn can_toggle_breaker_skips_on_and_enforces_cooldown() {
        let mut cooldowns = HashMap::new();
        assert!(!can_toggle_breaker(7, Some(true), 10.0, &cooldowns));
        assert!(can_toggle_breaker(7, Some(false), 10.0, &cooldowns));

        cooldowns.insert(7, 10.0 + SWITCH_TOGGLE_COOLDOWN_SECS);
        assert!(!can_toggle_breaker(7, Some(false), 10.5, &cooldowns));
        assert!(!can_toggle_breaker(7, Some(false), 24.99, &cooldowns));
        assert!(can_toggle_breaker(7, Some(false), 25.0, &cooldowns));

        assert!(can_toggle_breaker(8, None, 10.0, &cooldowns));
        cooldowns.insert(8, 10.0 + SWITCH_TOGGLE_COOLDOWN_SECS);
        assert!(!can_toggle_breaker(8, None, 15.0, &cooldowns));
        assert!(can_toggle_breaker(8, None, 25.0, &cooldowns));
    }

    #[test]
    fn breaker_would_intercept_interact_checks_distance_and_floor() {
        let pos = |x, y, z| Position {
            x,
            y,
            z,
            visual_priority: 0.0,
        };
        let player = pos(0.0, 0.0, 0.0);

        // Breaker at 0.8 tiles on same floor intercepts door at 1.35 tiles.
        assert!(breaker_would_intercept_interact(
            &player,
            1.35,
            [(pos(0.8, 0.0, 0.0), Some(true))],
        ));

        // Breaker at 1.4 tiles does NOT intercept closer door at 1.1 tiles.
        assert!(!breaker_would_intercept_interact(
            &player,
            1.1,
            [(pos(1.4, 0.0, 0.0), Some(false))],
        ));

        // Breaker on different floor (z = 1.0 vs z = 0.0) does NOT intercept.
        assert!(!breaker_would_intercept_interact(
            &player,
            1.35,
            [(pos(0.5, 0.0, 1.0), Some(true))],
        ));

        // Breaker out of interact range (2.0 tiles) does NOT intercept.
        assert!(!breaker_would_intercept_interact(
            &player,
            2.5,
            [(pos(2.0, 0.0, 0.0), Some(true))],
        ));
    }

    #[test]
    fn sweep_stair_allows_re_descending_to_z0_once_two_rooms_visited_or_dest_unfailed() {
        // 03A: At z=1 after visiting Master Bedroom & Bathroom (2 rooms on z=1, no unvisited doors/rooms on z=1),
        // z=0 was already visited/swept earlier with visited stairs, yet z=0 still has unfailed rooms -> descend!
        assert!(should_take_sweep_stair(
            -1, true, false, false, false, true, true, false, false, 2
        ));
        // If z=1 only visited 1 room and z=0 is already swept with visited stairs, wait before descending.
        assert!(!should_take_sweep_stair(
            -1, true, false, false, false, true, true, false, false, 1
        ));
        // 01B exterior-stair lobby (visited_rooms_empty == true): never descend to empty z=0.
        assert!(!should_take_sweep_stair(
            -1, false, false, false, false, true, false, false, true, 0
        ));
    }

    #[test]
    fn room_pair_oscillation_triggers_escape_at_six_bounces_without_new_evidence() {
        let mut last_room = None;
        let mut recent_pair = None;
        let mut osc = 0;
        let mut ev_count = 0;

        // A -> B (1), B -> A (2), A -> B (3), B -> A (4), A -> B (5), B -> A (6 -> trigger!)
        assert!(!update_room_pair_oscillation(
            Some("Master Bedroom"),
            0,
            &mut last_room,
            &mut recent_pair,
            &mut osc,
            &mut ev_count
        ));
        for (idx, room) in [
            "Bathroom",
            "Master Bedroom",
            "Bathroom",
            "Master Bedroom",
            "Bathroom",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                !update_room_pair_oscillation(
                    Some(room),
                    0,
                    &mut last_room,
                    &mut recent_pair,
                    &mut osc,
                    &mut ev_count
                ),
                "should not trigger before 6 bounces (step {idx})"
            );
        }
        assert!(update_room_pair_oscillation(
            Some("Master Bedroom"),
            0,
            &mut last_room,
            &mut recent_pair,
            &mut osc,
            &mut ev_count
        ));

        // Entering a 3rd room resets the pair streak.
        assert!(!update_room_pair_oscillation(
            Some("Hallway"),
            0,
            &mut last_room,
            &mut recent_pair,
            &mut osc,
            &mut ev_count
        ));
        assert_eq!(osc, 1);

        // Confirming new evidence resets count even while bouncing.
        assert!(!update_room_pair_oscillation(
            Some("Master Bedroom"),
            0,
            &mut last_room,
            &mut recent_pair,
            &mut osc,
            &mut ev_count
        ));
        assert!(!update_room_pair_oscillation(
            Some("Hallway"),
            0,
            &mut last_room,
            &mut recent_pair,
            &mut osc,
            &mut ev_count
        ));
        assert!(!update_room_pair_oscillation(
            Some("Master Bedroom"),
            1,
            &mut last_room,
            &mut recent_pair,
            &mut osc,
            &mut ev_count
        ));
        assert_eq!(osc, 1);
        assert_eq!(ev_count, 1);
    }

    #[test]
    fn flee_to_van_stair_footprint_never_treated_as_outdoors() {
        assert!(!should_treat_missing_room_as_outdoors(false, true, false));
        assert!(should_treat_missing_room_as_outdoors(false, false, true));
        assert!(!should_treat_missing_room_as_outdoors(true, false, false));
        assert!(!should_treat_missing_room_as_outdoors(false, true, true));
        assert!(!should_treat_missing_room_as_outdoors(false, false, false));
    }

    #[test]
    fn stair_open_axis_step_off_clears_foot_without_moving_sideways() {
        // XAxis ascending (stair_offset = 1): bottom floor -> (x, y - 2.0), upper landing -> (x, y + 2.0).
        assert_eq!(
            stair_open_axis_step_off(
                (25.3, 32.5),
                (25.0, 34.0, 0.0),
                0.0,
                1,
                Some(Orientation::XAxis)
            ),
            Some((25.0, 32.0))
        );
        assert_eq!(
            stair_open_axis_step_off(
                (25.0, 35.0),
                (25.0, 34.0, 0.0),
                1.0,
                1,
                Some(Orientation::XAxis)
            ),
            Some((25.0, 36.0))
        );

        // YAxis ascending (stair_offset = 1): origin -> (x + 2.0, y), landing -> (x - 2.0, y).
        assert_eq!(
            stair_open_axis_step_off(
                (10.5, 20.0),
                (10.0, 20.0, 0.0),
                0.0,
                1,
                Some(Orientation::YAxis)
            ),
            Some((12.0, 20.0))
        );
        assert_eq!(
            stair_open_axis_step_off(
                (9.0, 20.0),
                (10.0, 20.0, 0.0),
                1.0,
                1,
                Some(Orientation::YAxis)
            ),
            Some((8.0, 20.0))
        );

        // YAxis descending (stair_offset = -1): origin -> (x - 1.0, y), lower foot -> (x + 3.0, y).
        assert_eq!(
            stair_open_axis_step_off(
                (10.0, 20.0),
                (10.0, 20.0, 1.0),
                1.0,
                -1,
                Some(Orientation::YAxis)
            ),
            Some((9.0, 20.0))
        );
        assert_eq!(
            stair_open_axis_step_off(
                (11.0, 20.0),
                (10.0, 20.0, 1.0),
                0.0,
                -1,
                Some(Orientation::YAxis)
            ),
            Some((13.0, 20.0))
        );

        // Already within 0.45 tiles of step-off point -> None.
        assert_eq!(
            stair_open_axis_step_off(
                (25.2, 32.1),
                (25.0, 34.0, 0.0),
                0.0,
                1,
                Some(Orientation::XAxis)
            ),
            None
        );

        // Zero offset, missing orientation, or unrelated floor -> None.
        assert_eq!(
            stair_open_axis_step_off(
                (25.3, 32.5),
                (25.0, 34.0, 0.0),
                0.0,
                0,
                Some(Orientation::XAxis)
            ),
            None
        );
        assert_eq!(
            stair_open_axis_step_off((25.3, 32.5), (25.0, 34.0, 0.0), 0.0, 1, None),
            None
        );
        assert_eq!(
            stair_open_axis_step_off(
                (25.3, 32.5),
                (25.0, 34.0, 0.0),
                -1.0,
                1,
                Some(Orientation::XAxis)
            ),
            None
        );
    }

    #[test]
    fn choose_stair_escape_nudge_pushes_along_open_stair_axis_not_railing() {
        // XAxis stair: Y is open axis, X is railing -> |x| == 0.0, |y| == 1.0.
        let x_nudge = choose_stair_escape_nudge(
            (25.3, 32.5),
            (25.0, 34.0, 0.0),
            0.0,
            1,
            Some(Orientation::XAxis),
        )
        .expect("expected XAxis escape nudge");
        assert_eq!(x_nudge.x.abs(), 0.0);
        assert_eq!(x_nudge.y.abs(), 1.0);
        assert_eq!(x_nudge, Vec2::new(0.0, -1.0));

        // Even when already at step-off point, continues purely along open Y axis away from stair center.
        let x_nudge_at_foot = choose_stair_escape_nudge(
            (25.0, 32.0),
            (25.0, 34.0, 0.0),
            0.0,
            1,
            Some(Orientation::XAxis),
        )
        .expect("expected XAxis escape nudge at foot");
        assert_eq!(x_nudge_at_foot.x.abs(), 0.0);
        assert_eq!(x_nudge_at_foot.y.abs(), 1.0);
        assert_eq!(x_nudge_at_foot, Vec2::new(0.0, -1.0));

        // YAxis stair: X is open axis, Y is railing -> |x| == 1.0, |y| == 0.0.
        let y_nudge = choose_stair_escape_nudge(
            (10.5, 20.3),
            (10.0, 20.0, 0.0),
            0.0,
            1,
            Some(Orientation::YAxis),
        )
        .expect("expected YAxis escape nudge");
        assert_eq!(y_nudge.x.abs(), 1.0);
        assert_eq!(y_nudge.y.abs(), 0.0);
        assert_eq!(y_nudge, Vec2::new(1.0, 0.0));
    }

    #[test]
    fn deduced_ghost_transitions_immediately_to_craft_or_expel() {
        assert_eq!(deduced_ghost_next_phase(false), "craft_repellent");
        assert_eq!(deduced_ghost_next_phase(true), "expel_ghost");
    }

    #[test]
    fn cross_floor_revisit_cooldown_prevents_stair_cardio() {
        // Active stair cooldown blocks cross-floor revisit.
        assert!(!should_revisit_cross_floor_room(
            true, false, false, 1.5, None, 10.0
        ));
        // Active per-room revisit cooldown blocks cross-floor revisit.
        assert!(!should_revisit_cross_floor_room(
            true,
            false,
            false,
            0.0,
            Some(40.0),
            25.0
        ));
        // In find_breach, swept or failed rooms are never revisited cross-floor.
        assert!(!should_revisit_cross_floor_room(
            true,
            true,
            false,
            0.0,
            Some(10.0),
            25.0
        ));
        assert!(!should_revisit_cross_floor_room(
            true,
            false,
            true,
            0.0,
            Some(10.0),
            25.0
        ));
        // Unswept, unfailed room after cooldowns expire is allowed.
        assert!(should_revisit_cross_floor_room(
            true,
            false,
            false,
            0.0,
            Some(10.0),
            25.0
        ));
        // Outside find_breach (e.g. ExploreHouse), swept rooms can be revisited once cooldown expires.
        assert!(should_revisit_cross_floor_room(
            false, true, false, 0.0, None, 25.0
        ));
    }

    #[test]
    fn flashlight_toggle_stops_cleanly_without_mode_cycling_loop() {
        // Turning ON: toggles only when Off, stops immediately once Low/Mid/High is ON.
        assert!(flashlight_toggle_step_needed(true, false, 1));
        assert!(!flashlight_toggle_step_needed(true, true, 1));
        assert!(!flashlight_toggle_step_needed(true, true, 3));

        // Turning OFF: cycles up to 3 steps while ON, stops immediately at Off or when steps exhausted.
        assert!(flashlight_toggle_step_needed(false, true, 3));
        assert!(flashlight_toggle_step_needed(false, true, 1));
        assert!(!flashlight_toggle_step_needed(false, false, 3));
        assert!(!flashlight_toggle_step_needed(false, true, 0));
    }
}
