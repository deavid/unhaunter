#![allow(dead_code)]
//! Layer 1 Blueprint-aware Navigator for Theo v3.
//!
//! Pure, deterministic, Bevy-testable navigation engine combining:
//! - Multi-floor room routing via [`ArchitecturalBlueprint::shortest_room_path`]
//! - Same-floor bounded 4-directional A* over `walkable_fn` (allowing blueprint door/stair tiles)
//! - Strict stair-axis steering so Theo never drifts sideways into stair railings
//! - Fair-play door interaction using `door_is_open_fn` (`None` when unseen)
//! - Smooth arrival braking taper and anti-stuck tile blacklisting

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

use bevy::prelude::*;
use unnavigation_core::pathfinding::{
    has_cleared_line_of_sight_with_fn, has_line_of_sight_with_fn,
};
use unspatial_core::boardposition::BoardPosition;

use super::blueprint::{ArchitecturalBlueprint, DoorEdge, RoomPathStep, StairEdge};

const CARDINAL_OFFSETS: [(i64, i64); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// Result of a single [`TheoNavigator::step`] navigation tick.
#[derive(Debug, Clone, PartialEq)]
pub enum NavStatus {
    Moving {
        move_dir: Vec2,
        aim_dir: Vec2,
        should_sprint: bool,
        interact_door: Option<u64>,
    },
    Arrived,
    Blocked {
        reason: String,
    },
}

/// High-level destination for [`TheoNavigator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavTarget {
    Room {
        name: String,
        tile: Option<BoardPosition>,
    },
    ExteriorVan,
    Tile(BoardPosition),
}

/// Per-tick perception and world-query inputs for [`TheoNavigator::step`].
pub struct NavStepInput<'a> {
    pub player_pos: Vec3,
    pub current_room: Option<&'a str>,
    pub stamina_pct: f32,
    pub is_tense: bool,
    pub is_emergency: bool,
    pub dt_secs: f32,
    pub now_secs: f64,
    /// Checks `BoardCollisionField.player_free`, allowing blueprint doors/stairs.
    pub walkable_fn: &'a dyn Fn(BoardPosition) -> bool,
    /// Strictly fair-play door state query: returns `None` if never seen yet.
    pub door_is_open_fn: &'a dyn Fn(u64) -> Option<bool>,
}

/// Blueprint-aware multi-floor navigator with bounded same-floor A* and stair-axis steering.
#[derive(Default, Clone, Debug)]
pub struct TheoNavigator {
    target: Option<NavTarget>,
    room_steps: Vec<RoomPathStep>,
    step_idx: usize,
    tile_path: Vec<BoardPosition>,
    path_idx: usize,
    last_steer_idx: usize,
    stuck_timer: f32,
    last_progress_pos: Option<Vec3>,
    retry_count: u8,
    tile_blacklist: HashMap<BoardPosition, f64>,
    door_interact_cooldowns: HashMap<u64, f64>,
    /// Committed travel direction while player sits on a stair shaft or is stepping off onto flat floor.
    active_stair_dir: Option<Vec2>,
    /// Destination integer floor for the active stair traversal.
    active_stair_target_z: Option<i32>,
    /// Landing tile past the stair ramp that must be cleared before `active_stair_dir` resets.
    active_stair_exit: Option<BoardPosition>,
    /// Anti-stuck progress tracking while committed inside a stair shaft (`2b`).
    stair_stuck_timer: f32,
    last_stair_progress_pos: Option<Vec3>,
    stair_escape_flip: bool,
}

impl TheoNavigator {
    pub const ARRIVE_RADIUS: f32 = 0.45;
    pub const WAYPOINT_ADVANCE_RADIUS: f32 = 0.18;
    pub const BRAKE_RADIUS: f32 = 1.0;
    pub const DOOR_INTERACT_RADIUS: f32 = 1.5;
    pub const DOOR_INTERACT_COOLDOWN_SECS: f64 = 1.2;
    pub const UNKNOWN_DOOR_INTERACT_COOLDOWN_SECS: f64 = 2.2;
    pub const STUCK_PROGRESS_EPS: f32 = 0.25;
    pub const STUCK_TIMEOUT_SECS: f32 = 2.0;
    pub const MAX_RETRIES: u8 = 3;
    pub const BLACKLIST_TTL_SECS: f64 = 8.0;
    pub const MAX_ASTAR_EXPANSIONS: usize = 4096;

    /// Creates an idle [`TheoNavigator`] with empty cached paths and cooldowns.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets active target, paths, stuck timer, and retry counter while preserving blacklists/cooldowns.
    pub fn clear(&mut self) {
        self.target = None;
        self.reset_leg_state();
    }

    /// Returns the currently tracked [`NavTarget`], if any.
    pub fn active_target(&self) -> Option<&NavTarget> {
        self.target.as_ref()
    }

    /// Lightweight read-only snapshot for the 12 Hz navigation-anomaly ring buffer.
    pub fn telemetry_snapshot(&self) -> (String, usize, Option<BoardPosition>, u8, usize) {
        let target = self
            .target
            .as_ref()
            .map_or_else(|| "None".to_string(), |t| format!("{t:?}"));
        let next_tile = self.tile_path.get(self.path_idx).cloned();
        (
            target,
            self.path_idx,
            next_tile,
            self.retry_count,
            self.tile_blacklist.len(),
        )
    }

    /// Determines whether Theo should sprint based on urgency, tension, stamina, and distance.
    pub fn should_sprint(
        is_emergency: bool,
        is_tense: bool,
        stamina_pct: f32,
        remaining_dist: f32,
    ) -> bool {
        is_emergency || (!is_tense && stamina_pct > 60.0 && remaining_dist > 6.0)
    }

    /// Advances navigation by one tick toward `target` using static `blueprint` knowledge
    /// and fair-play dynamic queries in `input`.
    pub fn step(
        &mut self,
        blueprint: &ArchitecturalBlueprint,
        target: NavTarget,
        input: NavStepInput<'_>,
    ) -> NavStatus {
        let on_stair_dbg = (input.player_pos.z - input.player_pos.z.round()).abs() > 0.05
            || self.active_stair_dir.is_some();
        let pos_dbg = input.player_pos;
        let room_dbg = input.current_room.map(str::to_string);
        let now_dbg = input.now_secs;
        let res = self.step_inner(blueprint, target.clone(), input);
        if on_stair_dbg && std::env::var_os("THEO_NAV_DEBUG").is_some() {
            // Log ~4 Hz to avoid flooding while capturing every stair reversal cleanly.
            let slot = (now_dbg * 4.0) as u64;
            thread_local! {
                static LAST_SLOT: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
            }
            if LAST_SLOT.with(|c| c.replace(slot)) != slot {
                bevy::log::warn!(
                    "THEO_NAV_DEBUG t={:.2} pos=({:.2},{:.2},{:.2}) room={:?} target={:?} step={}/{} active_dir={:?} target_z={:?} exit={:?} stuck={:.2} res={:?}",
                    now_dbg,
                    pos_dbg.x,
                    pos_dbg.y,
                    pos_dbg.z,
                    room_dbg,
                    target,
                    self.step_idx,
                    self.room_steps.len(),
                    self.active_stair_dir,
                    self.active_stair_target_z,
                    self.active_stair_exit,
                    self.stair_stuck_timer,
                    res,
                );
            }
        }
        res
    }

    fn step_inner(
        &mut self,
        blueprint: &ArchitecturalBlueprint,
        target: NavTarget,
        input: NavStepInput<'_>,
    ) -> NavStatus {
        // 1. Prune expired blacklists and door interaction cooldowns.
        self.tile_blacklist
            .retain(|_, &mut expiry| expiry > input.now_secs);
        self.door_interact_cooldowns
            .retain(|_, &mut expiry| expiry > input.now_secs);

        // 2. Reset leg state if the target changed (preserve active stair commit until flat floor + exit step-off).
        let on_fractional_stair = (input.player_pos.z - input.player_pos.z.round()).abs() > 0.05;
        if let Some(dir) = self.active_stair_dir {
            let commit_done = match (self.active_stair_target_z, self.active_stair_exit.as_ref()) {
                (Some(target_z), Some(exit)) => {
                    let at_target_z = (input.player_pos.z - target_z as f32).abs() <= 0.05
                        && !on_fractional_stair;
                    let p_xy = input.player_pos.truncate();
                    let exit_xy = tile_xy(exit);
                    let along = (p_xy - exit_xy).dot(dir);
                    let dist = p_xy.distance(exit_xy);
                    let cleared_exit = dist <= 0.15 || along >= -0.05 || dist > 6.0;
                    let ahead = BoardPosition {
                        x: (p_xy.x + dir.x).round() as i64,
                        y: (p_xy.y + dir.y).round() as i64,
                        z: i64::from(target_z),
                    };
                    let wall_ahead =
                        at_target_z && dist <= 0.85 && along >= -0.6 && !(input.walkable_fn)(ahead);
                    at_target_z && (cleared_exit || wall_ahead)
                }
                _ => !on_fractional_stair,
            };
            if commit_done {
                self.active_stair_dir = None;
                self.active_stair_target_z = None;
                self.active_stair_exit = None;
                self.stair_stuck_timer = 0.0;
                self.last_stair_progress_pos = None;
                self.stair_escape_flip = false;
            }
        }
        if self.target.as_ref() != Some(&target) {
            let keep = (
                self.active_stair_dir,
                self.active_stair_target_z,
                self.active_stair_exit.clone(),
                self.stair_stuck_timer,
                self.last_stair_progress_pos,
                self.stair_escape_flip,
            );
            self.reset_leg_state();
            self.active_stair_dir = keep.0;
            self.active_stair_target_z = keep.1;
            self.active_stair_exit = keep.2;
            self.stair_stuck_timer = keep.3;
            self.last_stair_progress_pos = keep.4;
            self.stair_escape_flip = keep.5;
            self.target = Some(target.clone());
        }

        // 2b. Commit strictly along the active stair axis while at fractional elevation `z`
        // or finishing step-off past the landing tile so emergency/tour target changes never
        // reverse direction mid-stair or ping-pong on stacked stairs.
        if on_fractional_stair || self.active_stair_dir.is_some() {
            if self.active_stair_dir.is_none() {
                // Prefer the planned TakeStair step so stacked UP/DOWN stairs never tie-break backwards.
                let planned_stair =
                    self.room_steps
                        .get(self.step_idx)
                        .and_then(|step| match step {
                            RoomPathStep::TakeStair {
                                stair, dest_floor, ..
                            } => {
                                let (start_pos, dest_pos, start_z, dest_z) =
                                    resolve_stair_endpoints(stair, *dest_floor, input.player_pos.z);
                                let dir = compute_stair_dir(
                                    stair, &start_pos, &dest_pos, start_z, dest_z,
                                );
                                (dir != Vec2::ZERO).then_some((dir, dest_z, dest_pos))
                            }
                            _ => None,
                        });
                if let Some((dir, target_z, exit)) = planned_stair {
                    self.active_stair_dir = Some(dir);
                    self.active_stair_target_z = Some(target_z);
                    self.active_stair_exit = Some(exit);
                } else {
                    let p_xy = input.player_pos.truncate();
                    let goal_xy = self
                        .resolve_goal_tile(blueprint, &target, input.player_pos)
                        .ok()
                        .map(|g| tile_xy(&g));
                    let fallback = blueprint
                        .stairs
                        .iter()
                        .min_by(|a, b| {
                            let da = p_xy
                                .distance(tile_xy(&a.entry_pos))
                                .min(p_xy.distance(tile_xy(&a.landing_pos)));
                            let db = p_xy
                                .distance(tile_xy(&b.entry_pos))
                                .min(p_xy.distance(tile_xy(&b.landing_pos)));
                            da.total_cmp(&db)
                        })
                        .and_then(|s| pick_fallback_stair_dir(s, &target, p_xy, goal_xy));
                    self.active_stair_dir = fallback;
                }
            }
            if let Some(mut dir) = self.active_stair_dir {
                // Track anti-stuck progress inside the stair shaft so a rail/lip clip never freezes forever.
                match self.last_stair_progress_pos {
                    None => {
                        self.last_stair_progress_pos = Some(input.player_pos);
                        self.stair_stuck_timer = 0.0;
                    }
                    Some(prev) => {
                        if input.player_pos.distance(prev) >= 0.08 {
                            self.last_stair_progress_pos = Some(input.player_pos);
                            self.stair_stuck_timer = 0.0;
                        } else {
                            self.stair_stuck_timer += input.dt_secs.max(0.0);
                        }
                    }
                }

                // Back off the jammed stair after 2.2s so we return to flat floor and re-plan cleanly.
                if self.stair_stuck_timer >= 2.2 {
                    dir = -dir;
                    self.active_stair_dir = Some(dir);
                    self.active_stair_target_z = None;
                    self.active_stair_exit = None;
                    self.stair_stuck_timer = 0.0;
                    self.last_stair_progress_pos = Some(input.player_pos);
                    self.stair_escape_flip = !self.stair_escape_flip;
                    return NavStatus::Moving {
                        move_dir: dir,
                        aim_dir: dir,
                        should_sprint: false,
                        interact_door: None,
                    };
                }

                // Keep strict stair-axis steering while moving freely; if stalled on a rail/lip
                // (e.g. 05C at y=28.29 where open lane is y=28.77), probe alternating perpendicular
                // lanes with a light forward bias instead of shoving blindly into the blocked edge.
                let perp = Vec2::new(-dir.y, dir.x);
                let mut move_dir = dir;
                if self.stair_stuck_timer >= 0.6 {
                    let phase_flip = self.stair_stuck_timer >= 1.4;
                    let side_sign = if self.stair_escape_flip ^ phase_flip {
                        -1.0
                    } else {
                        1.0
                    };
                    move_dir = (dir * 0.35 + perp * side_sign * 0.94).normalize_or_zero();
                }
                let should_sprint = self.stair_stuck_timer < 0.6
                    && (input.is_emergency || input.stamina_pct > 20.0);
                return NavStatus::Moving {
                    move_dir,
                    aim_dir: dir,
                    should_sprint,
                    interact_door: None,
                };
            }
        }

        // 3. Resolve final goal tile.
        let goal_tile = match self.resolve_goal_tile(blueprint, &target, input.player_pos) {
            Ok(tile) => tile,
            Err(reason) => return NavStatus::Blocked { reason },
        };

        // 4. Check arrival at final goal tile.
        let player_xy = input.player_pos.truncate();
        let goal_xy = tile_xy(&goal_tile);
        let on_goal_floor = (input.player_pos.z - goal_tile.z as f32).abs() < 0.35;
        let dist_to_goal = player_xy.distance(goal_xy);
        if on_goal_floor && dist_to_goal <= Self::ARRIVE_RADIUS {
            self.clear();
            return NavStatus::Arrived;
        }

        // 5. Anti-stuck progress tracking and blacklist recovery.
        if let Some(blocked) = self.update_anti_stuck(&input) {
            return blocked;
        }

        // 6. Plan multi-room / multi-floor blueprint route if needed.
        if self.room_steps.is_empty()
            && let Some(blocked) = self.plan_blueprint_route(blueprint, &target, &goal_tile, &input)
        {
            return blocked;
        }

        // 7. Advance completed intermediate room steps and handle active stair traversal.
        let mut replanned_once = false;
        loop {
            if self.step_idx < self.room_steps.len() {
                match self.room_steps[self.step_idx].clone() {
                    RoomPathStep::WalkThroughDoor {
                        door, dest_room, ..
                    } => {
                        let door_xy = tile_xy(&door.pos);
                        let on_door_floor = (input.player_pos.z - door.floor_z as f32).abs() < 0.35;
                        let door_not_known_closed = (input.door_is_open_fn)(door.id) != Some(false);
                        let entered_dest = match dest_room.as_deref() {
                            Some(dest) => input.current_room == Some(dest),
                            None => {
                                on_door_floor
                                    && input.current_room.is_none()
                                    && door_not_known_closed
                            }
                        };
                        let crossed_door = on_door_floor
                            && player_xy.distance(door_xy) <= Self::WAYPOINT_ADVANCE_RADIUS
                            && door_not_known_closed;

                        if entered_dest || crossed_door {
                            self.step_idx += 1;
                            self.tile_path.clear();
                            self.path_idx = 0;
                            continue;
                        }

                        return self
                            .step_same_floor_leg(blueprint, &door.pos, &goal_tile, false, &input);
                    }
                    RoomPathStep::WalkOpenPassage {
                        pos,
                        dest_room,
                        dest_floor,
                    } => {
                        let pass_xy = tile_xy(&pos);
                        let on_floor = (input.player_pos.z - dest_floor as f32).abs() < 0.35;
                        let entered_dest = input.current_room == Some(dest_room.as_str());
                        let crossed = on_floor
                            && player_xy.distance(pass_xy) <= Self::WAYPOINT_ADVANCE_RADIUS;

                        if entered_dest || crossed {
                            self.step_idx += 1;
                            self.tile_path.clear();
                            self.path_idx = 0;
                            continue;
                        }

                        return self
                            .step_same_floor_leg(blueprint, &pos, &goal_tile, false, &input);
                    }
                    RoomPathStep::WalkExteriorPassage {
                        pos,
                        dest_room,
                        dest_floor,
                    } => {
                        let pass_xy = tile_xy(&pos);
                        let on_floor = (input.player_pos.z - dest_floor as f32).abs() < 0.35;
                        let entered_dest = on_floor && input.current_room == dest_room.as_deref();
                        let crossed = on_floor
                            && player_xy.distance(pass_xy) <= Self::WAYPOINT_ADVANCE_RADIUS;

                        if entered_dest || crossed {
                            self.step_idx += 1;
                            self.tile_path.clear();
                            self.path_idx = 0;
                            continue;
                        }

                        return self
                            .step_same_floor_leg(blueprint, &pos, &goal_tile, false, &input);
                    }
                    RoomPathStep::TakeStair {
                        stair,
                        dest_room,
                        dest_floor,
                    } => {
                        let (start_pos, dest_pos, start_z, dest_z) =
                            resolve_stair_endpoints(&stair, dest_floor, input.player_pos.z);
                        let stair_dir =
                            compute_stair_dir(&stair, &start_pos, &dest_pos, start_z, dest_z);

                        let on_dest_floor = (input.player_pos.z - dest_z as f32).abs() <= 0.10
                            && !on_fractional_stair;
                        let start_xy = tile_xy(&start_pos);
                        let dest_xy = tile_xy(&dest_pos);
                        let same_xy_stair = start_xy.distance_squared(dest_xy) < 1e-4;
                        let near_dest = if same_xy_stair {
                            player_xy.distance(dest_xy) <= 2.5
                                || input.current_room == dest_room.as_deref()
                        } else {
                            let along = (player_xy - dest_xy).dot(stair_dir);
                            let perp = (player_xy - dest_xy - stair_dir * along).length();
                            player_xy.distance(dest_xy) <= 0.55
                                || ((-0.15..=2.0).contains(&along) && perp <= 0.85)
                        };

                        if on_dest_floor && near_dest {
                            self.step_idx += 1;
                            self.tile_path.clear();
                            self.path_idx = 0;
                            continue;
                        }

                        let on_stair_shaft =
                            (input.player_pos.z - start_z as f32).abs() > 0.05 && !on_dest_floor;
                        let offset_from_start = player_xy - start_xy;
                        let along_start = offset_from_start.dot(stair_dir);
                        let perp_from_axis = (offset_from_start - stair_dir * along_start).length();
                        let stair_span = if same_xy_stair {
                            2.5
                        } else {
                            start_xy.distance(dest_xy) + 0.6
                        };
                        let on_stair_ramp_xy =
                            (-0.6..=stair_span).contains(&along_start) && perp_from_axis <= 0.25;
                        let aligned_at_entry = (input.player_pos.z - start_z as f32).abs() < 0.35
                            && on_stair_ramp_xy
                            && (along_start >= -0.05 || player_xy.distance(start_xy) <= 0.6);

                        if on_stair_shaft || aligned_at_entry {
                            self.tile_path.clear();
                            self.path_idx = 0;
                            self.active_stair_dir = Some(stair_dir);
                            self.active_stair_target_z = Some(dest_z);
                            self.active_stair_exit = Some(dest_pos.clone());
                            let remaining_dist = self.estimate_remaining_dist(
                                input.player_pos,
                                &goal_tile,
                                Some(&dest_pos),
                            );
                            let should_sprint = Self::should_sprint(
                                input.is_emergency,
                                input.is_tense,
                                input.stamina_pct,
                                remaining_dist,
                            );
                            return NavStatus::Moving {
                                move_dir: stair_dir,
                                aim_dir: stair_dir,
                                should_sprint,
                                interact_door: None,
                            };
                        }

                        return self
                            .step_same_floor_leg(blueprint, &start_pos, &goal_tile, false, &input);
                    }
                }
            }

            // All room steps finished: ensure we are on goal_tile's floor before final A*.
            if !on_goal_floor && !replanned_once {
                replanned_once = true;
                self.room_steps.clear();
                self.step_idx = 0;
                self.tile_path.clear();
                self.path_idx = 0;
                if let Some(blocked) =
                    self.plan_blueprint_route(blueprint, &target, &goal_tile, &input)
                {
                    return blocked;
                }
                if !self.room_steps.is_empty() {
                    continue;
                }
                return NavStatus::Blocked {
                    reason: format!(
                        "cannot reach floor {} from z={:.2}",
                        goal_tile.z, input.player_pos.z
                    ),
                };
            }

            break;
        }

        // 8–10. Final same-floor leg to goal_tile with smooth braking.
        self.step_same_floor_leg(blueprint, &goal_tile, &goal_tile, true, &input)
    }

    fn reset_leg_state(&mut self) {
        self.room_steps.clear();
        self.step_idx = 0;
        self.tile_path.clear();
        self.path_idx = 0;
        self.last_steer_idx = 0;
        self.stuck_timer = 0.0;
        self.last_progress_pos = None;
        self.retry_count = 0;
        self.active_stair_dir = None;
        self.active_stair_target_z = None;
        self.active_stair_exit = None;
        self.stair_stuck_timer = 0.0;
        self.last_stair_progress_pos = None;
        self.stair_escape_flip = false;
    }

    fn resolve_goal_tile(
        &self,
        blueprint: &ArchitecturalBlueprint,
        target: &NavTarget,
        player_pos: Vec3,
    ) -> Result<BoardPosition, String> {
        match target {
            NavTarget::Room { name, tile } => {
                if let Some(pos) = tile {
                    return Ok(pos.clone());
                }
                // Keep previously chosen safe (non-stair) interior tile stable while executing the final leg.
                if self.step_idx >= self.room_steps.len()
                    && let Some(last) = self.tile_path.last()
                    && blueprint
                        .rooms
                        .get(name)
                        .is_some_and(|room| room.tiles.contains(last))
                    && !is_stair_shaft_tile(blueprint, last)
                    && !is_stair_portal_tile(blueprint, last)
                {
                    return Ok(last.clone());
                }
                nearest_safe_room_tile(blueprint, name, player_pos.truncate())
                    .ok_or_else(|| format!("target room '{name}' not found in blueprint"))
            }
            NavTarget::ExteriorVan => blueprint
                .van_pos
                .clone()
                .ok_or_else(|| "blueprint has no van_pos".to_string()),
            NavTarget::Tile(pos) => Ok(pos.clone()),
        }
    }

    fn update_anti_stuck(&mut self, input: &NavStepInput<'_>) -> Option<NavStatus> {
        match self.last_progress_pos {
            None => {
                self.last_progress_pos = Some(input.player_pos);
                self.stuck_timer = 0.0;
            }
            Some(prev) => {
                if input.player_pos.distance(prev) >= Self::STUCK_PROGRESS_EPS {
                    self.last_progress_pos = Some(input.player_pos);
                    self.stuck_timer = 0.0;
                    self.retry_count = 0;
                } else {
                    self.stuck_timer += input.dt_secs.max(0.0);
                    if self.stuck_timer >= Self::STUCK_TIMEOUT_SECS {
                        self.retry_count = self.retry_count.saturating_add(1);
                        if self.retry_count > Self::MAX_RETRIES {
                            return Some(NavStatus::Blocked {
                                reason: format!(
                                    "navigation stuck after {} retries",
                                    Self::MAX_RETRIES
                                ),
                            });
                        }
                        let blacklist_idx = self.last_steer_idx.max(self.path_idx);
                        if let Some(stalled) = self.tile_path.get(blacklist_idx).cloned() {
                            self.tile_blacklist
                                .insert(stalled, input.now_secs + Self::BLACKLIST_TTL_SECS);
                        }
                        self.tile_path.clear();
                        self.path_idx = 0;
                        self.last_steer_idx = 0;
                        self.room_steps.clear();
                        self.step_idx = 0;
                        self.stuck_timer = 0.0;
                        self.last_progress_pos = Some(input.player_pos);
                    }
                }
            }
        }
        None
    }

    fn plan_blueprint_route(
        &mut self,
        blueprint: &ArchitecturalBlueprint,
        target: &NavTarget,
        goal_tile: &BoardPosition,
        input: &NavStepInput<'_>,
    ) -> Option<NavStatus> {
        let start_room = resolve_current_room(blueprint, input.current_room, input.player_pos);
        let player_z = input.player_pos.z.round() as i64;

        match target {
            NavTarget::Room { name, .. } => {
                if start_room.as_deref() != Some(name.as_str()) || player_z != goal_tile.z {
                    match blueprint.shortest_room_path_from_floor(
                        start_room.as_deref(),
                        player_z as i32,
                        name,
                    ) {
                        Some(steps) => {
                            self.room_steps = steps;
                            self.step_idx = 0;
                        }
                        None => {
                            return Some(NavStatus::Blocked {
                                reason: format!(
                                    "no blueprint route from {:?} (z={player_z}) to room '{name}'",
                                    start_room
                                ),
                            });
                        }
                    }
                }
            }
            NavTarget::ExteriorVan => {
                if start_room.is_some() || player_z != goal_tile.z {
                    let route = blueprint
                        .shortest_path_to_exterior_floor(
                            start_room.as_deref(),
                            player_z as i32,
                            goal_tile.z as i32,
                        )
                        .or_else(|| {
                            start_room
                                .as_deref()
                                .and_then(|cur_room| reverse_van_path(blueprint, cur_room))
                        });
                    match route {
                        Some(steps) => {
                            self.room_steps = steps;
                            self.step_idx = 0;
                        }
                        None => {
                            return Some(NavStatus::Blocked {
                                reason: format!(
                                    "no exterior exit route from {:?} (z={player_z}) to floor {}",
                                    start_room, goal_tile.z
                                ),
                            });
                        }
                    }
                }
            }
            NavTarget::Tile(pos) => {
                let dest_room = find_room_for_tile(blueprint, pos);
                if player_z != pos.z || start_room.as_deref() != dest_room.as_deref() {
                    if let Some(dest) = dest_room.as_deref() {
                        match blueprint.shortest_room_path_from_floor(
                            start_room.as_deref(),
                            player_z as i32,
                            dest,
                        ) {
                            Some(steps) => {
                                self.room_steps = steps;
                                self.step_idx = 0;
                            }
                            None => {
                                return Some(NavStatus::Blocked {
                                    reason: format!(
                                        "no blueprint route from {:?} (z={player_z}) to room '{dest}'",
                                        start_room
                                    ),
                                });
                            }
                        }
                    } else if start_room.is_some() || player_z != pos.z {
                        let route = blueprint
                            .shortest_path_to_exterior_floor(
                                start_room.as_deref(),
                                player_z as i32,
                                pos.z as i32,
                            )
                            .or_else(|| {
                                start_room
                                    .as_deref()
                                    .and_then(|cur_room| reverse_van_path(blueprint, cur_room))
                            });
                        match route {
                            Some(steps) => {
                                self.room_steps = steps;
                                self.step_idx = 0;
                            }
                            None => {
                                return Some(NavStatus::Blocked {
                                    reason: format!(
                                        "no blueprint route from {:?} (z={player_z}) to exterior tile {:?}",
                                        start_room, pos
                                    ),
                                });
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn step_same_floor_leg(
        &mut self,
        blueprint: &ArchitecturalBlueprint,
        leg_goal: &BoardPosition,
        final_goal: &BoardPosition,
        is_final_leg: bool,
        input: &NavStepInput<'_>,
    ) -> NavStatus {
        if (input.player_pos.z - leg_goal.z as f32).abs() >= 0.45 {
            return NavStatus::Blocked {
                reason: format!(
                    "floor mismatch: player z={:.2} vs leg z={}",
                    input.player_pos.z, leg_goal.z
                ),
            };
        }
        let start_tile = BoardPosition {
            x: input.player_pos.x.round() as i64,
            y: input.player_pos.y.round() as i64,
            z: leg_goal.z,
        };

        let path_stale = self.tile_path.is_empty()
            || self.path_idx >= self.tile_path.len()
            || self.tile_path.last() != Some(leg_goal)
            || self.tile_path[self.path_idx].z != leg_goal.z;

        if path_stale {
            let computed = self.find_tile_path_astar(
                blueprint,
                &start_tile,
                leg_goal,
                input.walkable_fn,
                true,
            );
            if let Some(path) = computed {
                self.tile_path = path;
                self.path_idx = 0;
            } else if !self.tile_blacklist.is_empty() {
                // Retry once without temporary blacklists to distinguish dynamic blockage from walls.
                self.tile_blacklist.clear();
                self.retry_count = self.retry_count.saturating_add(1);
                if self.retry_count > Self::MAX_RETRIES {
                    return NavStatus::Blocked {
                        reason: format!(
                            "no walkable path from {:?} to {:?} after {} retries",
                            start_tile,
                            leg_goal,
                            Self::MAX_RETRIES
                        ),
                    };
                }
                if let Some(path) = self.find_tile_path_astar(
                    blueprint,
                    &start_tile,
                    leg_goal,
                    input.walkable_fn,
                    false,
                ) {
                    self.tile_path = path;
                    self.path_idx = 0;
                } else {
                    return NavStatus::Blocked {
                        reason: format!("no walkable path from {:?} to {:?}", start_tile, leg_goal),
                    };
                }
            } else {
                return NavStatus::Blocked {
                    reason: format!("no walkable path from {:?} to {:?}", start_tile, leg_goal),
                };
            }
        }

        let player_xy = input.player_pos.truncate();

        // If a prior straight-run lookahead already carried Theo onto a later tile of `tile_path`,
        // advance `path_idx` to match Theo's actual tile so `path_idx` never lags 6–8 tiles behind
        // (which caused `update_anti_stuck` to blacklist behind Theo and ping-pong forever).
        if self.path_idx + 1 < self.tile_path.len()
            && let Some(on_path_idx) = self.tile_path[self.path_idx..]
                .iter()
                .position(|p| p == &start_tile)
                .map(|off| self.path_idx + off)
            && on_path_idx > self.path_idx
        {
            self.path_idx = on_path_idx;
        }

        // Match mouse waypoint tracking (`waypoint.rs`): walk cleanly through each tile center
        // instead of cutting turns 0.45–1.0 tiles early into doorframes or furniture corners.
        // Only skip `tile_path[0]` immediately when already close to its center.
        while self.path_idx + 1 < self.tile_path.len() {
            let wp_xy = tile_xy(&self.tile_path[self.path_idx]);
            if player_xy.distance(wp_xy) <= Self::WAYPOINT_ADVANCE_RADIUS {
                self.path_idx += 1;
            } else {
                break;
            }
        }

        // Avoid grinding at minimum brake speed into a wall/furniture lip when already within
        // `ARRIVE_RADIUS` of the final single-tile goal, OR adjacent (`<= 1.05`) to an unwalkable
        // non-door final goal (e.g. a desk/bookshelf chosen as a room's centroid).
        if is_final_leg {
            let dist_to_final = player_xy.distance(tile_xy(final_goal));
            let on_final_tile = self.path_idx + 1 >= self.tile_path.len();
            let near_final_step = self.path_idx + 2 >= self.tile_path.len();
            let final_unwalkable = !is_openable_blueprint_door(blueprint, final_goal)
                && !(input.walkable_fn)(final_goal.clone());
            if (on_final_tile && dist_to_final <= Self::ARRIVE_RADIUS)
                || (near_final_step && final_unwalkable && dist_to_final <= 1.05)
            {
                return NavStatus::Arrived;
            }
        }

        // Clearance-aware open-space diagonal string-pulling first (smooth 360° vector across
        // big open rooms like Spare room while keeping a 1-tile halo away from walls, furniture,
        // stairs, and closed doors). Falls back to dead-center straight-run lookahead in narrow
        // corridors and doorways.
        let los_passable = |pos: BoardPosition| {
            if pos == start_tile || pos == *leg_goal {
                return true;
            }
            (input.walkable_fn)(pos.clone()) && !is_stair_shaft_tile(blueprint, &pos)
        };
        let open_space_passable = |pos: BoardPosition| {
            los_passable(pos.clone()) && !is_openable_blueprint_door(blueprint, &pos)
        };
        let mut look_idx = self.path_idx;
        if look_idx + 1 < self.tile_path.len() {
            // Only skip ahead to a waypoint when it is genuinely diagonal/forward across open space.
            let mut best_open_idx = look_idx;
            for (cand_idx, cand) in self.tile_path.iter().enumerate().skip(look_idx + 1) {
                if has_cleared_line_of_sight_with_fn(&start_tile, cand, &open_space_passable) {
                    best_open_idx = cand_idx;
                }
            }
            if best_open_idx > look_idx {
                look_idx = best_open_idx;
            } else {
                let base = &self.tile_path[look_idx];
                let next = &self.tile_path[look_idx + 1];
                let same_x = base.x == next.x && (player_xy.x - base.x as f32).abs() <= 0.12;
                let same_y = base.y == next.y && (player_xy.y - base.y as f32).abs() <= 0.12;
                if same_x || same_y {
                    while look_idx + 1 < self.tile_path.len() {
                        let cand = &self.tile_path[look_idx + 1];
                        if ((same_x && cand.x == base.x) || (same_y && cand.y == base.y))
                            && has_line_of_sight_with_fn(&start_tile, cand, &los_passable)
                        {
                            look_idx += 1;
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        self.last_steer_idx = look_idx;
        let steer_wp = &self.tile_path[look_idx];
        let steer_xy = tile_xy(steer_wp);
        let raw_dir = (steer_xy - player_xy).normalize_or_zero();
        let aim_dir = if raw_dir.length_squared() > 1e-6 {
            raw_dir
        } else {
            (tile_xy(leg_goal) - player_xy).normalize_or_zero()
        };

        let move_dir = if is_final_leg {
            let dist_to_goal = player_xy.distance(tile_xy(final_goal));
            let mag = (dist_to_goal / Self::BRAKE_RADIUS).clamp(0.35, 1.0);
            aim_dir * mag
        } else {
            aim_dir
        };

        let interact_door = self.check_upcoming_doors(blueprint, aim_dir, input);
        let remaining_dist = self.estimate_remaining_dist(input.player_pos, final_goal, None);
        let should_sprint = Self::should_sprint(
            input.is_emergency,
            input.is_tense,
            input.stamina_pct,
            remaining_dist,
        );

        NavStatus::Moving {
            move_dir,
            aim_dir,
            should_sprint,
            interact_door,
        }
    }

    fn check_upcoming_doors(
        &mut self,
        blueprint: &ArchitecturalBlueprint,
        move_unit_dir: Vec2,
        input: &NavStepInput<'_>,
    ) -> Option<u64> {
        let player_xy = input.player_pos.truncate();
        let cur_z = input.player_pos.z.round() as i32;
        let path_window = &self.tile_path[self.path_idx.saturating_sub(1)..];

        let active_step_door = self
            .room_steps
            .get(self.step_idx)
            .and_then(|step| match step {
                RoomPathStep::WalkThroughDoor { door, .. } => Some(door),
                RoomPathStep::WalkOpenPassage { .. }
                | RoomPathStep::WalkExteriorPassage { .. }
                | RoomPathStep::TakeStair { .. } => None,
            });

        let mut best: Option<(f32, u64)> = None;
        let mut consider_door = |door: &DoorEdge| {
            if door.floor_z != cur_z
                || (input.player_pos.z - door.floor_z as f32).abs() >= 0.35
                || self.door_interact_cooldowns.contains_key(&door.id)
            {
                return;
            }
            let door_xy = tile_xy(&door.pos);
            let dist = player_xy.distance(door_xy);
            let trigger = match (input.door_is_open_fn)(door.id) {
                Some(false) => dist <= Self::DOOR_INTERACT_RADIUS,
                Some(true) => false,
                None => {
                    if dist <= Self::DOOR_INTERACT_RADIUS {
                        let to_door = (door_xy - player_xy).normalize_or_zero();
                        dist < 0.15 || to_door.dot(move_unit_dir) >= 0.35
                    } else {
                        false
                    }
                }
            };
            if trigger {
                let replace = match best {
                    None => true,
                    Some((best_dist, best_id)) => {
                        dist < best_dist - 1e-4
                            || ((dist - best_dist).abs() <= 1e-4 && door.id < best_id)
                    }
                };
                if replace {
                    best = Some((dist, door.id));
                }
            }
        };

        if let Some(step_door) = active_step_door {
            consider_door(step_door);
        }
        for door in &blueprint.doors {
            if door.floor_z == cur_z && path_window.contains(&door.pos) {
                consider_door(door);
            }
        }

        if let Some((_, door_id)) = best {
            let cooldown = match (input.door_is_open_fn)(door_id) {
                Some(false) => Self::DOOR_INTERACT_COOLDOWN_SECS,
                _ => Self::UNKNOWN_DOOR_INTERACT_COOLDOWN_SECS,
            };
            self.door_interact_cooldowns
                .insert(door_id, input.now_secs + cooldown);
            Some(door_id)
        } else {
            None
        }
    }

    fn find_tile_path_astar(
        &self,
        blueprint: &ArchitecturalBlueprint,
        start: &BoardPosition,
        goal: &BoardPosition,
        walkable_fn: &dyn Fn(BoardPosition) -> bool,
        respect_blacklist: bool,
    ) -> Option<Vec<BoardPosition>> {
        if start.z != goal.z {
            return None;
        }
        if start == goal {
            return Some(vec![start.clone()]);
        }

        let start_key = pos_key(start);
        let goal_key = pos_key(goal);
        let check_bounds = blueprint.map_size != (0, 0, 0);

        let mut g_score: BTreeMap<(i64, i64, i64), usize> = BTreeMap::new();
        let mut came_from: BTreeMap<(i64, i64, i64), (i64, i64, i64)> = BTreeMap::new();
        let mut open: BinaryHeap<Reverse<(usize, usize, (i64, i64, i64))>> = BinaryHeap::new();

        let h0 = manhattan_xy(start, goal);
        g_score.insert(start_key, 0);
        open.push(Reverse((h0, h0, start_key)));

        let mut expansions = 0usize;
        while let Some(Reverse((_f, _h, cur_key))) = open.pop() {
            if cur_key == goal_key {
                // Keep 4-directional tile-centered waypoints so Theo's physical collider always
                // aligns with the center of 1-tile doorways; straight-run lookahead uses
                // `unnavigation_core::pathfinding::has_line_of_sight_with_fn` safely along axes.
                return Some(reconstruct_path(&came_from, goal_key));
            }
            expansions += 1;
            if expansions > Self::MAX_ASTAR_EXPANSIONS {
                return None;
            }

            let cur_g = *g_score.get(&cur_key).unwrap_or(&usize::MAX);
            for (dx, dy) in CARDINAL_OFFSETS {
                let next = BoardPosition {
                    x: cur_key.2 + dx,
                    y: cur_key.1 + dy,
                    z: cur_key.0,
                };
                if check_bounds && !next.is_valid(blueprint.map_size) {
                    continue;
                }
                let next_key = pos_key(&next);
                if respect_blacklist
                    && next_key != start_key
                    && next_key != goal_key
                    && self.tile_blacklist.contains_key(&next)
                {
                    continue;
                }

                // Strictly enforce `walkable_fn` on non-door tiles so walls/railings/furniture are
                // never bypassed; allow openable blueprint doors (which Theo opens on arrival) and
                // the explicit `goal` tile. Smoothing & LOS remain strictly `walkable_fn`-only.
                let passable = next_key == goal_key
                    || is_openable_blueprint_door(blueprint, &next)
                    || walkable_fn(next.clone());
                if !passable {
                    continue;
                }

                // Strongly penalize crossing interior stair-shaft tiles during same-floor A*
                // so Theo walks around stacked stairwells (e.g. 04C (24,25,2)) instead of
                // accidentally dropping back down a floor.
                let step_cost = if next_key != start_key
                    && next_key != goal_key
                    && is_stair_shaft_tile(blueprint, &next)
                {
                    100usize
                } else {
                    1usize
                };
                let tentative_g = cur_g.saturating_add(step_cost);
                if tentative_g < *g_score.get(&next_key).unwrap_or(&usize::MAX) {
                    came_from.insert(next_key, cur_key);
                    g_score.insert(next_key, tentative_g);
                    let h = manhattan_xy(&next, goal);
                    open.push(Reverse((tentative_g + h, h, next_key)));
                }
            }
        }

        None
    }

    fn estimate_remaining_dist(
        &self,
        player_pos: Vec3,
        final_goal: &BoardPosition,
        active_stair_dest: Option<&BoardPosition>,
    ) -> f32 {
        let mut total = 0.0f32;
        let player_xy = player_pos.truncate();

        let mut cursor: BoardPosition = if let Some(dest) = active_stair_dest {
            total += player_xy.distance(tile_xy(dest)).max(2.0);
            dest.clone()
        } else if self.path_idx < self.tile_path.len() {
            total += player_xy.distance(tile_xy(&self.tile_path[self.path_idx]));
            for pair in self.tile_path[self.path_idx..].windows(2) {
                total += tile_xy(&pair[0]).distance(tile_xy(&pair[1]));
            }
            self.tile_path
                .last()
                .cloned()
                .unwrap_or_else(|| BoardPosition {
                    x: player_pos.x.round() as i64,
                    y: player_pos.y.round() as i64,
                    z: player_pos.z.round() as i64,
                })
        } else {
            BoardPosition {
                x: player_pos.x.round() as i64,
                y: player_pos.y.round() as i64,
                z: player_pos.z.round() as i64,
            }
        };

        if self.step_idx < self.room_steps.len() {
            for step in self.room_steps.get(self.step_idx + 1..).unwrap_or(&[]) {
                match step {
                    RoomPathStep::WalkThroughDoor { door, .. } => {
                        total += cursor.distance(&door.pos).max(1.0);
                        cursor = door.pos.clone();
                    }
                    RoomPathStep::WalkOpenPassage { pos, .. }
                    | RoomPathStep::WalkExteriorPassage { pos, .. } => {
                        total += cursor.distance(pos).max(0.5);
                        cursor = pos.clone();
                    }
                    RoomPathStep::TakeStair {
                        stair, dest_floor, ..
                    } => {
                        let (s_pos, d_pos, _, _) =
                            resolve_stair_endpoints(stair, *dest_floor, cursor.z as f32);
                        total += cursor.distance(&s_pos) + s_pos.distance(&d_pos).max(2.0);
                        cursor = d_pos;
                    }
                }
            }
            total += cursor.distance(final_goal);
        }

        total
    }
}

/// Picks the travel sign along a stair's `axis_dir` when recovering on a fractional
/// stair tile without an active `TakeStair` plan step.
///
/// Always prefers going downhill when retreating to the van; otherwise picks the sign
/// that points toward `goal_xy` when the goal is meaningfully offset along `axis_dir`,
/// preventing infinite ping-pong with same-floor steering at low framerates.
fn pick_fallback_stair_dir(
    stair: &StairEdge,
    target: &NavTarget,
    player_xy: Vec2,
    goal_xy: Option<Vec2>,
) -> Option<Vec2> {
    let axis = stair.axis_dir.normalize_or_zero();
    if axis == Vec2::ZERO {
        return None;
    }
    if matches!(target, NavTarget::ExteriorVan) {
        return Some(if stair.to_z > stair.from_z {
            -axis
        } else {
            axis
        });
    }
    if let Some(gxy) = goal_xy {
        let dot = (gxy - player_xy).dot(axis);
        if dot.abs() > 0.05 {
            return Some(if dot >= 0.0 { axis } else { -axis });
        }
    }
    Some(axis)
}

fn tile_xy(pos: &BoardPosition) -> Vec2 {
    Vec2::new(pos.x as f32, pos.y as f32)
}

fn pos_key(pos: &BoardPosition) -> (i64, i64, i64) {
    (pos.z, pos.y, pos.x)
}

fn manhattan_xy(a: &BoardPosition, b: &BoardPosition) -> usize {
    ((a.x - b.x).abs() + (a.y - b.y).abs()) as usize
}

fn reconstruct_path(
    came_from: &BTreeMap<(i64, i64, i64), (i64, i64, i64)>,
    goal_key: (i64, i64, i64),
) -> Vec<BoardPosition> {
    let mut rev = Vec::new();
    let mut cur = goal_key;
    loop {
        rev.push(BoardPosition {
            x: cur.2,
            y: cur.1,
            z: cur.0,
        });
        match came_from.get(&cur) {
            Some(&prev) => cur = prev,
            None => break,
        }
    }
    rev.reverse();
    rev
}

fn is_openable_blueprint_door(blueprint: &ArchitecturalBlueprint, pos: &BoardPosition) -> bool {
    blueprint.doors.iter().any(|d| &d.pos == pos)
}

fn is_blueprint_portal(blueprint: &ArchitecturalBlueprint, pos: &BoardPosition) -> bool {
    is_openable_blueprint_door(blueprint, pos)
        || blueprint
            .stairs
            .iter()
            .any(|s| &s.entry_pos == pos || &s.landing_pos == pos)
}

fn is_stair_portal_tile(blueprint: &ArchitecturalBlueprint, pos: &BoardPosition) -> bool {
    blueprint
        .stairs
        .iter()
        .any(|s| &s.entry_pos == pos || &s.landing_pos == pos)
}

/// Picks the closest tile in `room_name` that avoids stair shafts and stair portals (and doors
/// when non-door tiles exist), so arriving at the top of a staircase never turns around and walks
/// straight back down (04C `(24,25,2)`, 05C `(6,28,2)`).
fn nearest_safe_room_tile(
    blueprint: &ArchitecturalBlueprint,
    room_name: &str,
    from_xy: Vec2,
) -> Option<BoardPosition> {
    let room = blueprint.rooms.get(room_name)?;
    let best_matching = |pred: &dyn Fn(&BoardPosition) -> bool| -> Option<BoardPosition> {
        room.tiles
            .iter()
            .filter(|t| pred(t))
            .min_by(|a, b| {
                let da = tile_xy(a).distance_squared(from_xy);
                let db = tile_xy(b).distance_squared(from_xy);
                da.total_cmp(&db)
                    .then_with(|| (a.z, a.y, a.x).cmp(&(b.z, b.y, b.x)))
            })
            .cloned()
    };
    best_matching(&|t| {
        !is_stair_shaft_tile(blueprint, t)
            && !is_stair_portal_tile(blueprint, t)
            && !blueprint.doors.iter().any(|d| &d.pos == t)
    })
    .or_else(|| {
        best_matching(&|t| {
            !is_stair_shaft_tile(blueprint, t) && !is_stair_portal_tile(blueprint, t)
        })
    })
    .or_else(|| blueprint.nearest_interior_tile(room_name, from_xy))
}

/// Returns `true` when `pos` sits on the interior ramp/shaft of a stair originating on `pos.z`
/// (excluding the flat `entry_pos` and `landing_pos` tiles themselves).
fn is_stair_shaft_tile(blueprint: &ArchitecturalBlueprint, pos: &BoardPosition) -> bool {
    blueprint.stairs.iter().any(|s| {
        if pos.z != i64::from(s.from_z) && pos.z != i64::from(s.to_z) {
            return false;
        }
        if pos == &s.entry_pos || pos == &s.landing_pos {
            return false;
        }
        let min_x = s.entry_pos.x.min(s.landing_pos.x);
        let max_x = s.entry_pos.x.max(s.landing_pos.x);
        let min_y = s.entry_pos.y.min(s.landing_pos.y);
        let max_y = s.entry_pos.y.max(s.landing_pos.y);
        (min_x..=max_x).contains(&pos.x) && (min_y..=max_y).contains(&pos.y)
    })
}

fn find_room_for_tile(blueprint: &ArchitecturalBlueprint, pos: &BoardPosition) -> Option<String> {
    if let Some((name, _)) = blueprint
        .rooms
        .iter()
        .find(|(_, node)| node.tiles.contains(pos))
    {
        return Some(name.clone());
    }
    // Check door/stair edges if pos sits directly on a portal.
    if let Some(door) = blueprint.doors.iter().find(|d| &d.pos == pos) {
        return door.room_a.clone().or_else(|| door.room_b.clone());
    }
    if let Some(stair) = blueprint
        .stairs
        .iter()
        .find(|s| &s.entry_pos == pos || &s.landing_pos == pos)
    {
        if &stair.entry_pos == pos {
            return stair.room_a.clone().or_else(|| stair.room_b.clone());
        }
        return stair.room_b.clone().or_else(|| stair.room_a.clone());
    }
    None
}

fn resolve_current_room(
    blueprint: &ArchitecturalBlueprint,
    current_room: Option<&str>,
    player_pos: Vec3,
) -> Option<String> {
    if let Some(room) = current_room
        && blueprint.rooms.contains_key(room)
    {
        return Some(room.to_string());
    }
    let rounded = BoardPosition {
        x: player_pos.x.round() as i64,
        y: player_pos.y.round() as i64,
        z: player_pos.z.round() as i64,
    };
    find_room_for_tile(blueprint, &rounded)
}

fn reverse_van_path(
    blueprint: &ArchitecturalBlueprint,
    cur_room: &str,
) -> Option<Vec<RoomPathStep>> {
    let forward = blueprint.shortest_room_path(None, cur_room)?;
    if forward.is_empty() {
        return Some(Vec::new());
    }

    // Forward nodes: r_0 = None, r_1 = dest(s_0), ..., r_k = Some(cur_room)
    let mut rooms_seq: Vec<Option<String>> = Vec::with_capacity(forward.len() + 1);
    rooms_seq.push(None);
    for step in &forward {
        let dest = match step {
            RoomPathStep::WalkThroughDoor { dest_room, .. }
            | RoomPathStep::WalkExteriorPassage { dest_room, .. }
            | RoomPathStep::TakeStair { dest_room, .. } => dest_room.clone(),
            RoomPathStep::WalkOpenPassage { dest_room, .. } => Some(dest_room.clone()),
        };
        rooms_seq.push(dest);
    }

    let mut reversed = Vec::with_capacity(forward.len());
    for (idx, step) in forward.iter().enumerate().rev() {
        let prev_room = rooms_seq[idx].clone();
        let rev_step = match step {
            RoomPathStep::WalkThroughDoor { door, .. } => {
                let dest_floor = prev_room
                    .as_deref()
                    .and_then(|r| blueprint.rooms.get(r))
                    .map(|r| r.floor_z)
                    .unwrap_or(door.floor_z);
                RoomPathStep::WalkThroughDoor {
                    door: door.clone(),
                    dest_room: prev_room,
                    dest_floor,
                }
            }
            RoomPathStep::WalkOpenPassage {
                pos, dest_floor, ..
            } => {
                let prev_name = prev_room.unwrap_or_default();
                let rev_floor = blueprint
                    .rooms
                    .get(&prev_name)
                    .map(|r| r.floor_z)
                    .unwrap_or(*dest_floor);
                RoomPathStep::WalkOpenPassage {
                    pos: pos.clone(),
                    dest_room: prev_name,
                    dest_floor: rev_floor,
                }
            }
            RoomPathStep::WalkExteriorPassage {
                pos, dest_floor, ..
            } => {
                let rev_floor = prev_room
                    .as_deref()
                    .and_then(|r| blueprint.rooms.get(r))
                    .map(|r| r.floor_z)
                    .unwrap_or(*dest_floor);
                RoomPathStep::WalkExteriorPassage {
                    pos: pos.clone(),
                    dest_room: prev_room,
                    dest_floor: rev_floor,
                }
            }
            RoomPathStep::TakeStair {
                stair, dest_floor, ..
            } => {
                let rev_floor = if *dest_floor == stair.to_z {
                    stair.from_z
                } else {
                    stair.to_z
                };
                RoomPathStep::TakeStair {
                    stair: stair.clone(),
                    dest_room: prev_room,
                    dest_floor: rev_floor,
                }
            }
        };
        reversed.push(rev_step);
    }
    Some(reversed)
}

fn resolve_stair_endpoints(
    stair: &StairEdge,
    dest_floor: i32,
    player_z: f32,
) -> (BoardPosition, BoardPosition, i32, i32) {
    if dest_floor == stair.to_z && stair.from_z != stair.to_z {
        (
            stair.entry_pos.clone(),
            stair.landing_pos.clone(),
            stair.from_z,
            stair.to_z,
        )
    } else if dest_floor == stair.from_z && stair.from_z != stair.to_z {
        (
            stair.landing_pos.clone(),
            stair.entry_pos.clone(),
            stair.to_z,
            stair.from_z,
        )
    } else if (player_z - stair.entry_pos.z as f32).abs()
        <= (player_z - stair.landing_pos.z as f32).abs()
    {
        (
            stair.entry_pos.clone(),
            stair.landing_pos.clone(),
            stair.from_z,
            stair.to_z,
        )
    } else {
        (
            stair.landing_pos.clone(),
            stair.entry_pos.clone(),
            stair.to_z,
            stair.from_z,
        )
    }
}

fn compute_stair_dir(
    stair: &StairEdge,
    start_pos: &BoardPosition,
    dest_pos: &BoardPosition,
    start_z: i32,
    dest_z: i32,
) -> Vec2 {
    let delta_xy = tile_xy(dest_pos) - tile_xy(start_pos);
    let axis = stair.axis_dir.normalize_or_zero();
    if delta_xy.length_squared() > 1e-4 {
        let raw = delta_xy.normalize();
        if axis.length_squared() > 1e-4 {
            if raw.dot(axis) >= 0.0 { axis } else { -axis }
        } else {
            raw
        }
    } else if axis.length_squared() > 1e-4 {
        if dest_z >= start_z { axis } else { -axis }
    } else {
        Vec2::X
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use unboard_core::resources::roomdb::RoomTopology;

    use super::super::blueprint::{StaticDoorSpec, StaticStairSpec};

    fn paint_room(
        topo: &mut RoomTopology,
        name: &str,
        x_range: std::ops::RangeInclusive<i64>,
        y_range: std::ops::RangeInclusive<i64>,
        z: i64,
    ) {
        for x in x_range {
            for y in y_range.clone() {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z }, name.to_string());
            }
        }
    }

    fn build_two_floor_house() -> (ArchitecturalBlueprint, RoomTopology) {
        let mut topo = RoomTopology::default();
        paint_room(&mut topo, "Foyer", 2..=5, 2..=5, 0);
        paint_room(&mut topo, "Hallway", 7..=12, 2..=5, 0);
        paint_room(&mut topo, "Kitchen", 7..=10, 7..=10, 0);
        paint_room(&mut topo, "Living", 14..=17, 2..=5, 0);

        paint_room(&mut topo, "Upper Hallway", 7..=12, 2..=5, 1);
        paint_room(&mut topo, "Bedroom", 14..=17, 2..=5, 1);
        paint_room(&mut topo, "Bathroom", 7..=10, 7..=10, 1);

        let doors = vec![
            StaticDoorSpec {
                id: 1,
                pos: BoardPosition { x: 1, y: 3, z: 0 },
            },
            StaticDoorSpec {
                id: 2,
                pos: BoardPosition { x: 6, y: 3, z: 0 },
            },
            StaticDoorSpec {
                id: 3,
                pos: BoardPosition { x: 8, y: 6, z: 0 },
            },
            StaticDoorSpec {
                id: 4,
                pos: BoardPosition { x: 13, y: 3, z: 0 },
            },
            StaticDoorSpec {
                id: 5,
                pos: BoardPosition { x: 13, y: 3, z: 1 },
            },
            StaticDoorSpec {
                id: 6,
                pos: BoardPosition { x: 8, y: 6, z: 1 },
            },
        ];

        let stairs = vec![StaticStairSpec {
            id: 100,
            entry_pos: BoardPosition { x: 10, y: 4, z: 0 },
            landing_pos: BoardPosition { x: 10, y: 4, z: 1 },
            axis_dir: Vec2::new(1.0, 0.0),
        }];

        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (24, 16, 2),
            Some(BoardPosition { x: 0, y: 3, z: 0 }),
            &topo,
            None,
            &doors,
            &stairs,
        );
        (bp, topo)
    }

    fn is_tile_walkable(
        bp: &ArchitecturalBlueprint,
        topo: &RoomTopology,
        doors_open: &HashMap<u64, bool>,
        pos: &BoardPosition,
    ) -> bool {
        if topo.room_tiles.contains_key(pos) {
            return true;
        }
        if bp.van_pos.as_ref() == Some(pos) {
            return true;
        }
        if let Some(door) = bp.doors.iter().find(|d| &d.pos == pos) {
            return doors_open.get(&door.id).copied().unwrap_or(false);
        }
        false
    }

    #[test]
    fn multi_floor_trip_opens_doors_crosses_stair_and_arrives() {
        let (bp, topo) = build_two_floor_house();
        let mut nav = TheoNavigator::new();

        let mut doors_open: HashMap<u64, bool> = bp.doors.iter().map(|d| (d.id, false)).collect();
        let mut opened_doors: Vec<u64> = Vec::new();
        let mut player_pos = Vec3::new(0.0, 3.0, 0.0);
        let target = NavTarget::Room {
            name: "Bedroom".to_string(),
            tile: None,
        };

        let dt = 0.05f32;
        let base_speed = 4.5f32;
        let mut arrived = false;
        let mut saw_stair_climb = false;

        for tick in 0..400 {
            let now_secs = tick as f64 * dt as f64;
            let rounded = BoardPosition {
                x: player_pos.x.round() as i64,
                y: player_pos.y.round() as i64,
                z: player_pos.z.round() as i64,
            };
            let current_room = if (player_pos.z - rounded.z as f32).abs() < 0.35 {
                topo.room_tiles.get(&rounded).map(String::as_str)
            } else {
                None
            };

            let status = nav.step(
                &bp,
                target.clone(),
                NavStepInput {
                    player_pos,
                    current_room,
                    stamina_pct: 100.0,
                    is_tense: false,
                    is_emergency: false,
                    dt_secs: dt,
                    now_secs,
                    walkable_fn: &|p| is_tile_walkable(&bp, &topo, &doors_open, &p),
                    door_is_open_fn: &|id| doors_open.get(&id).copied(),
                },
            );

            match status {
                NavStatus::Arrived => {
                    arrived = true;
                    break;
                }
                NavStatus::Blocked { reason } => {
                    panic!("unexpected Blocked at tick {tick}, pos={player_pos:?}: {reason}");
                }
                NavStatus::Moving {
                    move_dir,
                    aim_dir,
                    should_sprint,
                    interact_door,
                } => {
                    assert!(aim_dir.length() > 0.99);
                    if let Some(door_id) = interact_door {
                        doors_open.insert(door_id, true);
                        opened_doors.push(door_id);
                    }

                    // Check stair axis alignment once near/on stair (10, 4, 0) while ascending.
                    let near_stair = (player_pos.truncate() - Vec2::new(10.0, 4.0)).length() < 0.55
                        && player_pos.z < 0.65
                        && current_room == Some("Hallway");
                    let on_stair_ramp = player_pos.z > 0.05 && player_pos.z <= 0.65;
                    if (near_stair && (player_pos.y - 4.0).abs() <= 0.25) || on_stair_ramp {
                        saw_stair_climb = true;
                        assert!(
                            move_dir.y.abs() < 1e-4 && move_dir.x > 0.0,
                            "stair move_dir must align strictly with axis_dir (1,0), got {move_dir:?} at {player_pos:?}"
                        );
                        player_pos.z = (player_pos.z + 2.5 * dt).min(1.0);
                        if player_pos.z > 0.65 {
                            player_pos.z = 1.0;
                        }
                    }

                    let speed = if should_sprint {
                        base_speed * 1.4
                    } else {
                        base_speed
                    };
                    player_pos.x += move_dir.x * speed * dt;
                    player_pos.y += move_dir.y * speed * dt;
                }
            }
        }

        assert!(
            arrived,
            "did not arrive at Bedroom within bounded ticks (pos={player_pos:?}, step_idx={}, steps={}, tile_path={:?}, opened={opened_doors:?})",
            nav.step_idx,
            nav.room_steps.len(),
            nav.tile_path
        );
        assert!(saw_stair_climb, "never observed stair climb alignment");
        assert_eq!(opened_doors, vec![1, 2, 5]);
        assert!((player_pos.z - 1.0).abs() < 0.05);
        assert_eq!(
            topo.room_tiles
                .get(&BoardPosition {
                    x: player_pos.x.round() as i64,
                    y: player_pos.y.round() as i64,
                    z: player_pos.z.round() as i64,
                })
                .map(String::as_str),
            Some("Bedroom")
        );
    }

    #[test]
    fn calm_vs_sprint_policy() {
        assert!(!TheoNavigator::should_sprint(false, false, 100.0, 3.0));
        assert!(!TheoNavigator::should_sprint(false, false, 100.0, 6.0));
        assert!(TheoNavigator::should_sprint(false, false, 80.0, 10.0));
        assert!(!TheoNavigator::should_sprint(false, true, 100.0, 15.0));
        assert!(!TheoNavigator::should_sprint(false, false, 60.0, 15.0));
        assert!(!TheoNavigator::should_sprint(false, false, 50.0, 15.0));
        assert!(TheoNavigator::should_sprint(true, true, 5.0, 1.0));
    }

    #[test]
    fn settles_cleanly_without_oscillation() {
        let (bp, topo) = build_two_floor_house();
        let mut nav = TheoNavigator::new();
        let doors_open = HashMap::new();

        let goal = BoardPosition { x: 5, y: 3, z: 0 };
        let target = NavTarget::Tile(goal.clone());
        let mut player_pos = Vec3::new(2.0, 3.0, 0.0);

        let dt = 0.05f32;
        let speed = 4.0f32;
        let mut saw_full_speed = false;
        let mut saw_brake_taper = false;
        let mut arrived = false;

        for tick in 0..100 {
            let status = nav.step(
                &bp,
                target.clone(),
                NavStepInput {
                    player_pos,
                    current_room: Some("Foyer"),
                    stamina_pct: 50.0,
                    is_tense: false,
                    is_emergency: false,
                    dt_secs: dt,
                    now_secs: tick as f64 * dt as f64,
                    walkable_fn: &|p| is_tile_walkable(&bp, &topo, &doors_open, &p),
                    door_is_open_fn: &|_| None,
                },
            );

            match status {
                NavStatus::Arrived => {
                    arrived = true;
                    break;
                }
                NavStatus::Blocked { reason } => panic!("unexpected Blocked: {reason}"),
                NavStatus::Moving { move_dir, .. } => {
                    let dist = (Vec2::new(5.0, 3.0) - player_pos.truncate()).length();
                    let mag = move_dir.length();
                    assert!(
                        move_dir.x > 0.0 && move_dir.y.abs() < 1e-4,
                        "should never reverse/oscillate past goal: move_dir={move_dir:?}, pos={player_pos:?}"
                    );
                    if dist > TheoNavigator::BRAKE_RADIUS + 0.05 {
                        assert!((mag - 1.0).abs() < 1e-3);
                        saw_full_speed = true;
                    } else if dist > TheoNavigator::ARRIVE_RADIUS {
                        assert!(
                            (0.35 - 1e-4..1.0).contains(&mag),
                            "expected tapered magnitude inside BRAKE_RADIUS, got {mag} at dist={dist}"
                        );
                        saw_brake_taper = true;
                    }
                    player_pos.x += move_dir.x * speed * dt;
                    player_pos.y += move_dir.y * speed * dt;
                    assert!(
                        player_pos.x <= 5.0 + TheoNavigator::ARRIVE_RADIUS,
                        "overshot target at x={}",
                        player_pos.x
                    );
                }
            }
        }

        assert!(arrived);
        assert!(saw_full_speed);
        assert!(saw_brake_taper);
        assert!(nav.active_target().is_none());
    }

    #[test]
    fn walled_off_target_returns_blocked() {
        let (bp, topo) = build_two_floor_house();
        let mut nav = TheoNavigator::new();

        // Completely enclose (10, 8, 0) in Kitchen with unwalkable tiles.
        let blocked_goal = BoardPosition { x: 10, y: 8, z: 0 };
        let ring: HashSet<BoardPosition> = [
            BoardPosition { x: 9, y: 7, z: 0 },
            BoardPosition { x: 10, y: 7, z: 0 },
            BoardPosition { x: 11, y: 7, z: 0 },
            BoardPosition { x: 9, y: 8, z: 0 },
            BoardPosition { x: 11, y: 8, z: 0 },
            BoardPosition { x: 9, y: 9, z: 0 },
            BoardPosition { x: 10, y: 9, z: 0 },
            BoardPosition { x: 11, y: 9, z: 0 },
        ]
        .into_iter()
        .collect();

        let doors_open = HashMap::new();
        let status = nav.step(
            &bp,
            NavTarget::Tile(blocked_goal),
            NavStepInput {
                player_pos: Vec3::new(8.0, 8.0, 0.0),
                current_room: Some("Kitchen"),
                stamina_pct: 100.0,
                is_tense: false,
                is_emergency: false,
                dt_secs: 0.05,
                now_secs: 0.0,
                walkable_fn: &|p| {
                    !ring.contains(&p) && is_tile_walkable(&bp, &topo, &doors_open, &p)
                },
                door_is_open_fn: &|_| None,
            },
        );

        assert!(
            matches!(status, NavStatus::Blocked { .. }),
            "expected Blocked for walled-off target, got {status:?}"
        );
    }

    #[test]
    fn exterior_van_routes_down_stairs_and_out_doors() {
        let (bp, topo) = build_two_floor_house();
        let mut nav = TheoNavigator::new();
        let mut doors_open: HashMap<u64, bool> = bp.doors.iter().map(|d| (d.id, false)).collect();
        let mut player_pos = Vec3::new(15.0, 3.0, 1.0);
        let dt = 0.05f32;
        let speed = 5.0f32;
        let mut arrived = false;

        for tick in 0..400 {
            let rounded = BoardPosition {
                x: player_pos.x.round() as i64,
                y: player_pos.y.round() as i64,
                z: player_pos.z.round() as i64,
            };
            let current_room = if (player_pos.z - rounded.z as f32).abs() < 0.35 {
                topo.room_tiles.get(&rounded).map(String::as_str)
            } else {
                None
            };

            match nav.step(
                &bp,
                NavTarget::ExteriorVan,
                NavStepInput {
                    player_pos,
                    current_room,
                    stamina_pct: 100.0,
                    is_tense: false,
                    is_emergency: true,
                    dt_secs: dt,
                    now_secs: tick as f64 * dt as f64,
                    walkable_fn: &|p| is_tile_walkable(&bp, &topo, &doors_open, &p),
                    door_is_open_fn: &|id| doors_open.get(&id).copied(),
                },
            ) {
                NavStatus::Arrived => {
                    arrived = true;
                    break;
                }
                NavStatus::Blocked { reason } => {
                    panic!("unexpected Blocked at tick {tick}, pos={player_pos:?}: {reason}");
                }
                NavStatus::Moving {
                    move_dir,
                    interact_door,
                    ..
                } => {
                    if let Some(door_id) = interact_door {
                        doors_open.insert(door_id, true);
                    }
                    let near_stair = (player_pos.truncate() - Vec2::new(10.0, 4.0)).length() < 0.55
                        && player_pos.z > 0.35
                        && current_room == Some("Upper Hallway");
                    let on_stair_ramp = player_pos.z >= 0.35 && player_pos.z < 0.95;
                    if (near_stair && (player_pos.y - 4.0).abs() <= 0.25) || on_stair_ramp {
                        assert!(
                            move_dir.y.abs() < 1e-4 && move_dir.x < 0.0,
                            "descending stair move_dir must align strictly with -axis_dir (-1,0), got {move_dir:?} at {player_pos:?}"
                        );
                        player_pos.z = (player_pos.z - 2.5 * dt).max(0.0);
                        if player_pos.z < 0.35 {
                            player_pos.z = 0.0;
                        }
                    }
                    player_pos.x += move_dir.x * speed * dt;
                    player_pos.y += move_dir.y * speed * dt;
                }
            }
        }

        assert!(arrived, "did not reach ExteriorVan from Bedroom");
        assert!(
            player_pos.truncate().distance(Vec2::new(0.0, 3.0)) <= TheoNavigator::ARRIVE_RADIUS
        );
    }

    #[test]
    fn anti_stuck_blacklists_and_blocks_after_max_retries() {
        let (bp, topo) = build_two_floor_house();
        let mut nav = TheoNavigator::new();
        let doors_open = HashMap::new();
        let target = NavTarget::Tile(BoardPosition { x: 5, y: 3, z: 0 });
        let frozen_pos = Vec3::new(2.0, 3.0, 0.0);

        let mut blocked = false;
        for tick in 0..250 {
            let status = nav.step(
                &bp,
                target.clone(),
                NavStepInput {
                    player_pos: frozen_pos,
                    current_room: Some("Foyer"),
                    stamina_pct: 100.0,
                    is_tense: false,
                    is_emergency: false,
                    dt_secs: 0.1,
                    now_secs: tick as f64 * 0.1,
                    walkable_fn: &|p| is_tile_walkable(&bp, &topo, &doors_open, &p),
                    door_is_open_fn: &|_| None,
                },
            );
            if matches!(status, NavStatus::Blocked { .. }) {
                blocked = true;
                break;
            }
        }
        assert!(blocked, "expected Blocked after MAX_RETRIES while frozen");
    }

    #[test]
    fn exterior_van_routes_through_open_archway_and_none_none_door() {
        use super::super::blueprint::{StaticDoorSpec, StaticStairSpec};
        use unboard_core::resources::roomdb::RoomTopology;

        // Open archway house: Exterior -> Door(1) -> Foyer <-> Living Room
        let mut topo = RoomTopology::default();
        for x in 1..=3 {
            for y in 1..=3 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 0 }, "Foyer".to_string());
            }
        }
        for x in 4..=6 {
            for y in 1..=3 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 0 }, "Living Room".to_string());
            }
        }
        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (10, 8, 2),
            Some(BoardPosition { x: 2, y: 0, z: 0 }),
            &topo,
            None,
            &[StaticDoorSpec {
                id: 1,
                pos: BoardPosition { x: 2, y: 0, z: 0 },
            }],
            &[],
        );
        let rev = reverse_van_path(&bp, "Living Room").expect("reverse path via archway");
        assert!(rev.iter().any(|s| matches!(
            s,
            RoomPathStep::WalkOpenPassage { dest_room, .. } if dest_room == "Foyer"
        )));
        assert!(rev.iter().any(|s| matches!(
            s,
            RoomPathStep::WalkThroughDoor {
                dest_room: None,
                ..
            }
        )));

        // Stage1b-style (None, None) portal door is recognized by is_blueprint_portal.
        let bp_1b = ArchitecturalBlueprint::build_from_static_geometry(
            (10, 8, 2),
            Some(BoardPosition { x: 4, y: 0, z: 0 }),
            &RoomTopology::default(),
            None,
            &[StaticDoorSpec {
                id: 77,
                pos: BoardPosition { x: 4, y: 1, z: 0 },
            }],
            &[StaticStairSpec {
                id: 78,
                entry_pos: BoardPosition { x: 4, y: 2, z: 0 },
                landing_pos: BoardPosition { x: 4, y: 4, z: 1 },
                axis_dir: Vec2::Y,
            }],
        );
        assert!(is_blueprint_portal(
            &bp_1b,
            &BoardPosition { x: 4, y: 1, z: 0 }
        ));
    }

    #[test]
    fn mid_stair_fractional_z_commits_along_stair_axis_without_reversing() {
        let (bp, topo) = build_two_floor_house();
        let mut nav = TheoNavigator::new();
        let doors_open = HashMap::new();

        // Establish downward stair commit direction.
        let down_stair = bp.stairs.iter().find(|s| s.to_z > s.from_z).unwrap();
        let mid_pos = Vec3::new(
            down_stair.entry_pos.x as f32,
            (down_stair.entry_pos.y + down_stair.landing_pos.y) as f32 * 0.5,
            0.36,
        );
        nav.active_stair_dir = Some(-down_stair.axis_dir.normalize());

        // Switching target mid-stair (e.g. FleeToVan vs Room) must preserve committed direction.
        let status = nav.step(
            &bp,
            NavTarget::ExteriorVan,
            NavStepInput {
                player_pos: mid_pos,
                current_room: Some("Foyer"),
                stamina_pct: 80.0,
                is_tense: true,
                is_emergency: true,
                dt_secs: 0.05,
                now_secs: 1.0,
                walkable_fn: &|p| is_tile_walkable(&bp, &topo, &doors_open, &p),
                door_is_open_fn: &|_| None,
            },
        );
        match status {
            NavStatus::Moving {
                move_dir,
                should_sprint,
                ..
            } => {
                assert_eq!(move_dir, -down_stair.axis_dir.normalize());
                assert!(should_sprint);
            }
            other => panic!("expected committed stair Moving, got {other:?}"),
        }

        // Once back on flat integer floor (z = 0.0), active_stair_dir clears cleanly.
        let _ = nav.step(
            &bp,
            NavTarget::ExteriorVan,
            NavStepInput {
                player_pos: Vec3::new(mid_pos.x, mid_pos.y, 0.0),
                current_room: Some("Foyer"),
                stamina_pct: 80.0,
                is_tense: false,
                is_emergency: false,
                dt_secs: 0.05,
                now_secs: 1.1,
                walkable_fn: &|p| is_tile_walkable(&bp, &topo, &doors_open, &p),
                door_is_open_fn: &|_| None,
            },
        );
        assert_eq!(nav.active_stair_dir, None);
    }

    #[test]
    fn stacked_three_floor_stair_commits_to_target_z_and_steps_off_without_reversing() {
        let mut topo = RoomTopology::default();
        for x in 22..=26 {
            for y in 18..=22 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 1 }, "Room B4".to_string());
            }
            for y in 26..=30 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 2 }, "Room C3".to_string());
            }
        }
        let stairs = vec![
            StaticStairSpec {
                id: 1,
                entry_pos: BoardPosition { x: 24, y: 22, z: 1 },
                landing_pos: BoardPosition { x: 24, y: 26, z: 2 },
                axis_dir: Vec2::Y,
            },
            StaticStairSpec {
                id: 2,
                entry_pos: BoardPosition { x: 24, y: 26, z: 2 },
                landing_pos: BoardPosition { x: 24, y: 22, z: 1 },
                axis_dir: Vec2::NEG_Y,
            },
        ];
        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (48, 48, 3),
            Some(BoardPosition { x: 24, y: 12, z: 0 }),
            &topo,
            None,
            &[],
            &stairs,
        );
        let mut nav = TheoNavigator::new();
        nav.active_stair_dir = Some(Vec2::Y);
        nav.active_stair_target_z = Some(2);
        nav.active_stair_exit = Some(BoardPosition { x: 24, y: 26, z: 2 });

        // Throughout climb (z=1.50, 1.85, 1.97) AND while still before landing y=26.0 at z=2.0,
        // even if target flips to a floor-1 room, Theo MUST keep marching +Y off the stair!
        for (y, z) in [(24.5, 1.50), (25.4, 1.85), (25.8, 1.97), (25.6, 2.0)] {
            let status = nav.step(
                &bp,
                NavTarget::Room {
                    name: "Room B4".to_string(),
                    tile: None,
                },
                NavStepInput {
                    player_pos: Vec3::new(24.0, y, z),
                    current_room: Some("Room C3"),
                    stamina_pct: 80.0,
                    is_tense: false,
                    is_emergency: false,
                    dt_secs: 0.05,
                    now_secs: 1.0,
                    walkable_fn: &|_| true,
                    door_is_open_fn: &|_| None,
                },
            );
            match status {
                NavStatus::Moving { move_dir, .. } => {
                    assert_eq!(move_dir, Vec2::Y, "must keep +Y at (y={y}, z={z})");
                }
                other => panic!("expected committed +Y Moving at (y={y}, z={z}), got {other:?}"),
            }
        }

        // Once cleanly on flat floor z=2.0 at landing y=26.0, commit clears (stays None for same-floor goal).
        let _ = nav.step(
            &bp,
            NavTarget::Room {
                name: "Room C3".to_string(),
                tile: Some(BoardPosition { x: 24, y: 28, z: 2 }),
            },
            NavStepInput {
                player_pos: Vec3::new(24.0, 26.0, 2.0),
                current_room: Some("Room C3"),
                stamina_pct: 80.0,
                is_tense: false,
                is_emergency: false,
                dt_secs: 0.05,
                now_secs: 1.2,
                walkable_fn: &|_| true,
                door_is_open_fn: &|_| None,
            },
        );
        assert_eq!(nav.active_stair_dir, None);
        assert_eq!(nav.active_stair_target_z, None);
        assert_eq!(nav.active_stair_exit, None);
    }

    #[test]
    fn mid_stair_rail_wedge_recenters_stops_sprint_and_backs_off() {
        let mut topo = RoomTopology::default();
        topo.room_tiles
            .insert(BoardPosition { x: 8, y: 28, z: 1 }, "Workshop".to_string());
        topo.room_tiles
            .insert(BoardPosition { x: 4, y: 28, z: 2 }, "Attic".to_string());
        let stairs = vec![StaticStairSpec {
            id: 1,
            entry_pos: BoardPosition { x: 8, y: 28, z: 1 },
            landing_pos: BoardPosition { x: 4, y: 28, z: 2 },
            axis_dir: Vec2::NEG_X,
        }];
        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (42, 42, 3),
            Some(BoardPosition { x: 30, y: 10, z: 1 }),
            &topo,
            None,
            &[],
            &stairs,
        );
        let mut nav = TheoNavigator::new();
        nav.active_stair_dir = Some(Vec2::NEG_X);
        nav.active_stair_target_z = Some(2);
        nav.active_stair_exit = Some(BoardPosition { x: 4, y: 28, z: 2 });

        let step_at = |nav: &mut TheoNavigator, dt: f32, now: f64| {
            nav.step(
                &bp,
                NavTarget::Room {
                    name: "Attic".to_string(),
                    tile: None,
                },
                NavStepInput {
                    player_pos: Vec3::new(6.30, 28.28, 1.68),
                    current_room: Some("Attic"),
                    stamina_pct: 90.0,
                    is_tense: false,
                    is_emergency: false,
                    dt_secs: dt,
                    now_secs: now,
                    walkable_fn: &|_| true,
                    door_is_open_fn: &|_| None,
                },
            )
        };

        // Tick 0: moving freely keeps strict stair-axis steering (-X).
        match step_at(&mut nav, 0.0, 0.0) {
            NavStatus::Moving {
                move_dir,
                should_sprint,
                ..
            } => {
                assert_eq!(
                    move_dir,
                    Vec2::NEG_X,
                    "must stay strictly on -X axis initially"
                );
                assert!(should_sprint, "initial tick can sprint");
            }
            other => panic!("expected Moving, got {other:?}"),
        }

        // After 0.7s stuck: stops sprinting and probes perpendicular lane (+perp = -Y for NEG_X).
        match step_at(&mut nav, 0.7, 0.7) {
            NavStatus::Moving {
                move_dir,
                should_sprint,
                ..
            } => {
                assert!(
                    move_dir.y.abs() > 0.8,
                    "must probe perpendicular lane, got {move_dir:?}"
                );
                assert!(!should_sprint, "must stop sprinting when wedged on stair");
            }
            other => panic!("expected Moving, got {other:?}"),
        }

        // After 1.5s stuck: flips perpendicular escape side to the opposite lane (+Y for NEG_X).
        match step_at(&mut nav, 0.8, 1.5) {
            NavStatus::Moving { move_dir, .. } => {
                assert!(
                    move_dir.y > 0.8,
                    "expected flipped perpendicular escape steer (+Y), got {move_dir:?}"
                );
            }
            other => panic!("expected Moving, got {other:?}"),
        }

        // After 2.3s stuck: backs off the jammed ramp (-dir = +X) and clears target_z.
        match step_at(&mut nav, 0.8, 2.3) {
            NavStatus::Moving {
                move_dir,
                should_sprint,
                ..
            } => {
                assert_eq!(move_dir, Vec2::X, "must reverse off jammed stair");
                assert!(!should_sprint, "back-off must not sprint");
            }
            other => panic!("expected Moving, got {other:?}"),
        }
        assert_eq!(nav.active_stair_target_z, None);
    }

    #[test]
    fn same_floor_astar_avoids_off_route_stair_shaft() {
        let mut topo = RoomTopology::default();
        for x in 22..=26 {
            for y in 23..=27 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 2 }, "Room C3".to_string());
            }
        }
        let stairs = vec![StaticStairSpec {
            id: 2,
            entry_pos: BoardPosition { x: 24, y: 26, z: 2 },
            landing_pos: BoardPosition { x: 24, y: 22, z: 1 },
            axis_dir: Vec2::NEG_Y,
        }];
        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (48, 48, 3),
            Some(BoardPosition { x: 24, y: 12, z: 0 }),
            &topo,
            None,
            &[],
            &stairs,
        );
        let nav = TheoNavigator::new();
        let path = nav
            .find_tile_path_astar(
                &bp,
                &BoardPosition { x: 24, y: 26, z: 2 },
                &BoardPosition { x: 24, y: 23, z: 2 },
                &|_| true,
                false,
            )
            .expect("route around stair shaft must exist");
        assert!(
            !path.contains(&BoardPosition { x: 24, y: 25, z: 2 }),
            "same-floor A* must detour around stair shaft (24,25,2), got {path:?}"
        );
    }

    #[test]
    fn room_goal_tile_never_picks_stair_shaft_or_portal() {
        let mut topo = RoomTopology::default();
        // 04C-like Room C3: includes stair shaft (24,25,2), landing/entry (24,26,2), and safe floor (24,27,2).
        for y in 25..=27 {
            topo.room_tiles
                .insert(BoardPosition { x: 24, y, z: 2 }, "Room C3".to_string());
        }
        let stairs = vec![
            StaticStairSpec {
                id: 1,
                entry_pos: BoardPosition { x: 24, y: 22, z: 1 },
                landing_pos: BoardPosition { x: 24, y: 26, z: 2 },
                axis_dir: Vec2::Y,
            },
            StaticStairSpec {
                id: 2,
                entry_pos: BoardPosition { x: 24, y: 26, z: 2 },
                landing_pos: BoardPosition { x: 24, y: 22, z: 1 },
                axis_dir: Vec2::NEG_Y,
            },
        ];
        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (48, 48, 3),
            Some(BoardPosition { x: 24, y: 12, z: 0 }),
            &topo,
            None,
            &[],
            &stairs,
        );
        let nav = TheoNavigator::new();
        let goal = nav
            .resolve_goal_tile(
                &bp,
                &NavTarget::Room {
                    name: "Room C3".to_string(),
                    tile: None,
                },
                Vec3::new(24.0, 26.06, 1.98),
            )
            .expect("must resolve a safe tile for Room C3");
        assert_eq!(
            goal,
            BoardPosition { x: 24, y: 27, z: 2 },
            "must pick safe floor (24,27,2), never stair shaft (24,25,2) or portal (24,26,2)"
        );
    }

    #[test]
    fn wall_corner_lookahead_never_cuts_unwalkable_tile() {
        // L-shaped corridor around a solid wall corner at (2, 1, 0):
        //   (0,0) (1,0) (2,0) (3,0)
        //   (0,1)  #W    #W   (3,1)
        //   (0,2) (1,2) (2,2) (3,2)
        // Path from (0,0) to (3,2) goes right across row 0 then down col 3;
        // LOS smoothing & lookahead must NOT cut diagonally through wall (2,1).
        let bp = ArchitecturalBlueprint::default();
        let wall = |p: &BoardPosition| p.y == 1 && (p.x == 1 || p.x == 2);
        let walkable = |p: BoardPosition| {
            p.z == 0 && (0..=3).contains(&p.x) && (0..=2).contains(&p.y) && !wall(&p)
        };
        let mut nav = TheoNavigator::new();
        let start = Vec3::new(0.0, 0.0, 0.0);
        let goal = BoardPosition { x: 3, y: 2, z: 0 };

        let status = nav.step(
            &bp,
            NavTarget::Tile(goal.clone()),
            NavStepInput {
                player_pos: start,
                current_room: None,
                stamina_pct: 100.0,
                is_tense: false,
                is_emergency: false,
                dt_secs: 0.05,
                now_secs: 0.0,
                walkable_fn: &walkable,
                door_is_open_fn: &|_| None,
            },
        );
        match status {
            NavStatus::Moving { move_dir, .. } => {
                // First step must go along the clear corridor, NOT straight toward (3,2) through the wall.
                assert!(
                    !(move_dir.x > 0.3 && move_dir.y > 0.3),
                    "navigator cut diagonally into the wall corner: move_dir={move_dir:?}"
                );
            }
            other => panic!("expected Moving around wall corner, got {other:?}"),
        }
        // Verify unnavigation_core LOS rejects the chord through the wall.
        assert!(!has_line_of_sight_with_fn(
            &BoardPosition { x: 0, y: 0, z: 0 },
            &goal,
            &walkable
        ));
    }

    #[test]
    fn astar_routes_through_closed_blueprint_door_but_blocks_walls_and_los_cuts() {
        let mut topo = RoomTopology::default();
        topo.room_tiles
            .insert(BoardPosition { x: 0, y: 0, z: 0 }, "A".to_string());
        topo.room_tiles
            .insert(BoardPosition { x: 1, y: 0, z: 0 }, "A".to_string());
        topo.room_tiles
            .insert(BoardPosition { x: 2, y: 0, z: 0 }, "B".to_string());
        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (4, 3, 1),
            None,
            &topo,
            None,
            &[StaticDoorSpec {
                id: 42,
                pos: BoardPosition { x: 1, y: 0, z: 0 },
            }],
            &[],
        );
        let nav = TheoNavigator::new();
        let walkable = |p: BoardPosition| {
            // Closed door at (1,0,0) AND solid non-door wall at (1,1,0)
            !(p.x == 1 && (p.y == 0 || p.y == 1))
        };

        // 1. Closed blueprint door IS routable in A* so Theo plans through it and opens it.
        let path_through_door = nav.find_tile_path_astar(
            &bp,
            &BoardPosition { x: 0, y: 0, z: 0 },
            &BoardPosition { x: 2, y: 0, z: 0 },
            &walkable,
            true,
        );
        assert_eq!(
            path_through_door,
            Some(vec![
                BoardPosition { x: 0, y: 0, z: 0 },
                BoardPosition { x: 1, y: 0, z: 0 },
                BoardPosition { x: 2, y: 0, z: 0 },
            ]),
            "A* must route through closed blueprint door while preserving it as a waypoint"
        );

        // 2. Non-door unwalkable wall tile (1,1,0) is NOT directly stepped into by A*.
        let path_around_wall = nav.find_tile_path_astar(
            &bp,
            &BoardPosition { x: 0, y: 1, z: 0 },
            &BoardPosition { x: 2, y: 1, z: 0 },
            &|p| !(p.x == 1 && p.y == 1) && !(p.x == 1 && p.y == 2),
            true,
        );
        let wall_tile = BoardPosition { x: 1, y: 1, z: 0 };
        assert!(
            path_around_wall
                .as_ref()
                .is_none_or(|path| !path.contains(&wall_tile)),
            "A* must never route through non-door wall tile: {path_around_wall:?}"
        );

        // 3. LOS & smoothing stay STRICT against player_free (never cut across closed door or wall).
        assert!(!has_line_of_sight_with_fn(
            &BoardPosition { x: 0, y: 0, z: 0 },
            &BoardPosition { x: 2, y: 0, z: 0 },
            &walkable,
        ));
        assert!(!has_line_of_sight_with_fn(
            &BoardPosition { x: 0, y: 0, z: 0 },
            &BoardPosition { x: 2, y: 2, z: 0 },
            &walkable,
        ));
    }

    #[test]
    fn check_upcoming_doors_never_toggles_open_door_and_throttles_unknown() {
        let mut topo = RoomTopology::default();
        topo.room_tiles
            .insert(BoardPosition { x: 0, y: 0, z: 0 }, "A".to_string());
        topo.room_tiles
            .insert(BoardPosition { x: 1, y: 0, z: 0 }, "B".to_string());
        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (4, 2, 1),
            None,
            &topo,
            None,
            &[StaticDoorSpec {
                id: 99,
                pos: BoardPosition { x: 1, y: 0, z: 0 },
            }],
            &[],
        );
        let mut nav = TheoNavigator::new();
        nav.tile_path = vec![
            BoardPosition { x: 0, y: 0, z: 0 },
            BoardPosition { x: 1, y: 0, z: 0 },
        ];
        let input_open = NavStepInput {
            player_pos: Vec3::new(0.2, 0.0, 0.0),
            current_room: Some("A"),
            stamina_pct: 100.0,
            is_tense: false,
            is_emergency: false,
            dt_secs: 0.05,
            now_secs: 1.0,
            walkable_fn: &|_| true,
            door_is_open_fn: &|_| Some(true),
        };
        assert_eq!(nav.check_upcoming_doors(&bp, Vec2::X, &input_open), None);

        let input_unknown = NavStepInput {
            now_secs: 1.0,
            door_is_open_fn: &|_| None,
            ..input_open
        };
        assert_eq!(
            nav.check_upcoming_doors(&bp, Vec2::X, &input_unknown),
            Some(99)
        );
        // Must NOT re-toggle unknown door after only 2s (prevents closed->open->closed loops).
        let input_unknown_early = NavStepInput {
            now_secs: 3.0,
            door_is_open_fn: &|_| None,
            ..input_open
        };
        assert_eq!(
            nav.check_upcoming_doors(&bp, Vec2::X, &input_unknown_early),
            None
        );
    }

    #[test]
    fn corridor_lookahead_advances_path_idx_and_blacklists_stalled_tile() {
        let bp = ArchitecturalBlueprint::default();
        let walkable = |p: BoardPosition| p.z == 0 && p.y == 29 && (28..=36).contains(&p.x);
        let mut nav = TheoNavigator::new();
        let goal = BoardPosition { x: 36, y: 29, z: 0 };

        // Start at (28, 29) -> straight-run lookahead aims down corridor toward (36, 29).
        let _ = nav.step(
            &bp,
            NavTarget::Tile(goal.clone()),
            NavStepInput {
                player_pos: Vec3::new(28.0, 29.0, 0.0),
                current_room: None,
                stamina_pct: 100.0,
                is_tense: false,
                is_emergency: false,
                dt_secs: 0.05,
                now_secs: 0.0,
                walkable_fn: &walkable,
                door_is_open_fn: &|_| None,
            },
        );
        // Simulate Theo arriving at (34.0, 29.0) after sprinting past intermediate tiles.
        let _ = nav.step(
            &bp,
            NavTarget::Tile(goal),
            NavStepInput {
                player_pos: Vec3::new(34.0, 29.0, 0.0),
                current_room: None,
                stamina_pct: 100.0,
                is_tense: false,
                is_emergency: false,
                dt_secs: 0.05,
                now_secs: 1.0,
                walkable_fn: &walkable,
                door_is_open_fn: &|_| None,
            },
        );
        let (_, path_idx, next_tile, _, _) = nav.telemetry_snapshot();
        assert!(
            path_idx >= 7 && next_tile == Some(BoardPosition { x: 35, y: 29, z: 0 }),
            "expected path_idx advanced past (34,29) to (35,29), got idx={path_idx} next={next_tile:?}"
        );
    }

    #[test]
    fn unwalkable_final_goal_arrives_adjacent_instead_of_grinding() {
        let bp = ArchitecturalBlueprint::default();
        let desk = BoardPosition { x: 17, y: 31, z: 0 };
        let walkable =
            |p: BoardPosition| p.z == 0 && p.y == 31 && (17..=20).contains(&p.x) && p != desk;
        let mut nav = TheoNavigator::new();

        // Theo stops at collider boundary (17.71, 31.00) flush against unwalkable desk (17, 31).
        let status = nav.step(
            &bp,
            NavTarget::Tile(desk.clone()),
            NavStepInput {
                player_pos: Vec3::new(17.71, 31.0, 0.0),
                current_room: None,
                stamina_pct: 100.0,
                is_tense: false,
                is_emergency: false,
                dt_secs: 0.05,
                now_secs: 0.0,
                walkable_fn: &walkable,
                door_is_open_fn: &|_| None,
            },
        );
        assert!(
            matches!(status, NavStatus::Arrived),
            "expected Arrived adjacent to unwalkable final goal, got {status:?}"
        );
    }

    #[test]
    fn fallback_stair_dir_aligns_with_goal_instead_of_ping_ponging() {
        let stair = StairEdge {
            id: 0,
            entry_pos: BoardPosition { x: 25, y: 20, z: 0 },
            landing_pos: BoardPosition { x: 26, y: 20, z: 1 },
            from_z: 0,
            to_z: 1,
            room_a: Some("Foyer".into()),
            room_b: Some("Hallway".into()),
            axis_dir: Vec2::new(-1.0, 0.0),
        };
        let p_xy = Vec2::new(25.58, 20.0);
        // Goal is to the right (+x): must exit +x even though stair.axis_dir is (-1, 0).
        let dir_right = pick_fallback_stair_dir(
            &stair,
            &NavTarget::Tile(BoardPosition { x: 27, y: 20, z: 1 }),
            p_xy,
            Some(Vec2::new(27.0, 20.0)),
        );
        assert_eq!(dir_right, Some(Vec2::new(1.0, 0.0)));

        // Goal is to the left (-x): must exit -x.
        let dir_left = pick_fallback_stair_dir(
            &stair,
            &NavTarget::Tile(BoardPosition { x: 22, y: 20, z: 1 }),
            p_xy,
            Some(Vec2::new(22.0, 20.0)),
        );
        assert_eq!(dir_left, Some(Vec2::new(-1.0, 0.0)));

        // Retreating to Van: still prefers downhill (-axis when to_z > from_z).
        let dir_van = pick_fallback_stair_dir(
            &stair,
            &NavTarget::ExteriorVan,
            p_xy,
            Some(Vec2::new(35.0, 20.0)),
        );
        assert_eq!(dir_van, Some(Vec2::new(1.0, 0.0)));
    }
}
