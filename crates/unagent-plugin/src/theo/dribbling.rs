//! Stage 4 hunt-evasion soccer "dribbling" math for Theo v3.
//!
//! Pure deterministic Rust helpers — zero Bevy queries, systems, or resources.
//! Scores candidate nearby tiles across escape distance, local exit mobility,
//! obstacle cover ("soccer dribble"), close-range angular feints, and
//! directional smoothness, plus defensive sage and sprint triggers.

use bevy::prelude::Vec2;
use unspatial_core::boardposition::BoardPosition;

const CANDIDATE_RADIUS: i64 = 3;
const DIRECT_ADJACENT_DIST: f32 = 1.2;
const CLOSE_THREAT_DIST: f32 = 3.5;
const DANGER_PROXIMITY_DIST: f32 = 1.5;
const SAGE_TRIGGER_DIST: f32 = 3.0;
const MIN_SPRINT_STAMINA_PCT: f32 = 5.0;

const DIST_GAIN_WEIGHT: f32 = 0.9;
const DANGER_PROXIMITY_PENALTY: f32 = -8.0;
const DEAD_END_PENALTY: f32 = -4.5;
const THREE_EXIT_BONUS: f32 = 1.2;
const FOUR_EXIT_BONUS: f32 = 2.0;
const OBSTACLE_COVER_BONUS: f32 = 2.8;
const PERPENDICULAR_CUT_BONUS: f32 = 2.4;
const SMOOTHNESS_WEIGHT: f32 = 1.0;

/// Output of a single deterministic Stage 4 dribbling step evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct DribbleDecision {
    pub move_dir: Vec2,
    pub target_tile: BoardPosition,
    pub should_sprint: bool,
    pub pop_sage: bool,
    pub reason: String,
}

/// Pure read-only inputs for evaluating one Stage 4 dribbling step.
pub struct DribbleInput<'a> {
    pub player_pos: Vec2,
    pub floor_z: i32,
    pub threat_pos: Vec2,
    pub prev_move_dir: Vec2,
    pub stamina_pct: f32,
    pub taking_damage: bool,
    pub has_sage_ready: bool,
    pub sage_already_burning: bool,
    pub walkable_fn: &'a dyn Fn(BoardPosition) -> bool,
    pub map_size: (usize, usize, usize),
}

/// Choose a deterministic Stage 4 hunt-evasion dribble step around obstacles.
pub fn choose_dribble_step(input: &DribbleInput<'_>) -> DribbleDecision {
    let player_pos = sanitize_vec2(input.player_pos);
    let threat_pos = sanitize_vec2(input.threat_pos);
    let prev_unit = sanitize_vec2(input.prev_move_dir).normalize_or_zero();
    let z = i64::from(input.floor_z);

    let player_bpos = BoardPosition {
        x: player_pos.x.round() as i64,
        y: player_pos.y.round() as i64,
        z,
    };

    let dist_to_threat = player_pos.distance(threat_pos);
    let to_threat = (threat_pos - player_pos).normalize_or_zero();
    let pop_sage = input.has_sage_ready
        && !input.sage_already_burning
        && (input.taking_damage || dist_to_threat <= SAGE_TRIGGER_DIST);
    let should_sprint = input.stamina_pct.is_finite() && input.stamina_pct > MIN_SPRINT_STAMINA_PCT;

    if z < 0 || (z as usize) >= input.map_size.2 {
        return fallback_decision(
            player_pos,
            threat_pos,
            player_bpos,
            should_sprint,
            pop_sage,
            "fallback: floor_z out of bounds",
        );
    }

    let mut best: Option<(i64, BoardPosition, Vec2, f32, String)> = None;

    for dy in -CANDIDATE_RADIUS..=CANDIDATE_RADIUS {
        for dx in -CANDIDATE_RADIUS..=CANDIDATE_RADIUS {
            if dx == 0 && dy == 0 {
                continue;
            }
            let cand = BoardPosition {
                x: player_bpos.x.saturating_add(dx),
                y: player_bpos.y.saturating_add(dy),
                z,
            };
            if !is_walkable_in_bounds(&cand, input.map_size, input.walkable_fn) {
                continue;
            }

            let cand_pos = Vec2::new(cand.x as f32, cand.y as f32);
            let step_vec = cand_pos - player_pos;
            let step_dist = step_vec.length();
            if step_dist > DIRECT_ADJACENT_DIST
                && !segment_is_clear(
                    player_pos,
                    cand_pos,
                    &player_bpos,
                    &cand,
                    z,
                    input.map_size,
                    input.walkable_fn,
                )
            {
                continue;
            }

            let move_unit = step_vec.normalize_or_zero();
            let cand_threat_dist = cand_pos.distance(threat_pos);

            // 1. Escape distance and danger proximity penalty.
            let dist_gain = cand_threat_dist - dist_to_threat;
            let mut score = DIST_GAIN_WEIGHT * dist_gain;
            if cand_threat_dist < DANGER_PROXIMITY_DIST {
                score += DANGER_PROXIMITY_PENALTY;
            }

            // 2. Anti-cornering / local cardinal mobility.
            let exits = count_walkable_cardinal_exits(&cand, input.map_size, input.walkable_fn);
            score += match exits {
                0 | 1 => DEAD_END_PENALTY,
                2 => 0.0,
                3 => THREE_EXIT_BONUS,
                _ => FOUR_EXIT_BONUS,
            };

            // 3. Obstacle cover ("soccer dribble").
            let has_cover = has_obstacle_between(
                &cand,
                cand_pos,
                threat_pos,
                z,
                input.map_size,
                input.walkable_fn,
            );
            if has_cover {
                score += OBSTACLE_COVER_BONUS;
            }

            // 4. Close-range angular feint / perpendicular cut.
            let cut_bonus = if dist_to_threat <= CLOSE_THREAT_DIST {
                angular_cut_bonus(move_unit, to_threat)
            } else {
                0.0
            };
            score += cut_bonus;

            // 5. Directional smoothness.
            let smooth_bonus = SMOOTHNESS_WEIGHT * prev_unit.dot(move_unit);
            score += smooth_bonus;

            // Quantize to 1e-5 so symmetric float noise never overrides deterministic tie-breaking.
            let score_key = (f64::from(score) * 100_000.0).round() as i64;
            let is_better = match &best {
                None => true,
                Some((best_key, best_cand, _, _, _)) => {
                    score_key > *best_key
                        || (score_key == *best_key && (cand.x, cand.y) < (best_cand.x, best_cand.y))
                }
            };
            if is_better {
                let reason = format!(
                    "dribble ({},{}) score={:.2} dist={:.2}->{:.2} exits={} cover={} cut={:.2} smooth={:.2}",
                    cand.x,
                    cand.y,
                    score,
                    dist_to_threat,
                    cand_threat_dist,
                    exits,
                    has_cover,
                    cut_bonus,
                    smooth_bonus,
                );
                best = Some((score_key, cand, move_unit, score, reason));
            }
        }
    }

    match best {
        Some((_, target_tile, move_dir, _, reason)) => DribbleDecision {
            move_dir,
            target_tile,
            should_sprint,
            pop_sage,
            reason,
        },
        None => fallback_decision(
            player_pos,
            threat_pos,
            player_bpos,
            should_sprint,
            pop_sage,
            "fallback: no reachable walkable candidates",
        ),
    }
}

fn sanitize_vec2(v: Vec2) -> Vec2 {
    if v.is_finite() { v } else { Vec2::ZERO }
}

fn fallback_decision(
    player_pos: Vec2,
    threat_pos: Vec2,
    player_bpos: BoardPosition,
    should_sprint: bool,
    pop_sage: bool,
    reason: &str,
) -> DribbleDecision {
    DribbleDecision {
        move_dir: (player_pos - threat_pos).normalize_or_zero(),
        target_tile: player_bpos,
        should_sprint,
        pop_sage,
        reason: reason.to_string(),
    }
}

fn is_in_bounds(pos: &BoardPosition, map_size: (usize, usize, usize)) -> bool {
    pos.x >= 0
        && pos.y >= 0
        && pos.z >= 0
        && (pos.x as usize) < map_size.0
        && (pos.y as usize) < map_size.1
        && (pos.z as usize) < map_size.2
}

fn is_walkable_in_bounds(
    pos: &BoardPosition,
    map_size: (usize, usize, usize),
    walkable_fn: &dyn Fn(BoardPosition) -> bool,
) -> bool {
    is_in_bounds(pos, map_size) && walkable_fn(pos.clone())
}

fn count_walkable_cardinal_exits(
    pos: &BoardPosition,
    map_size: (usize, usize, usize),
    walkable_fn: &dyn Fn(BoardPosition) -> bool,
) -> u8 {
    let mut exits = 0_u8;
    for (dx, dy) in [(1_i64, 0_i64), (-1, 0), (0, 1), (0, -1)] {
        let nb = BoardPosition {
            x: pos.x.saturating_add(dx),
            y: pos.y.saturating_add(dy),
            z: pos.z,
        };
        if is_walkable_in_bounds(&nb, map_size, walkable_fn) {
            exits += 1;
        }
    }
    exits
}

/// Evenly spaced midpoint samples (even `steps`) avoid exact `0.5` tile boundaries,
/// preserving exact reflection symmetry across X and Y.
fn symmetric_sample_steps(segment_len: f32) -> usize {
    if !segment_len.is_finite() {
        return 6;
    }
    let mut steps = (segment_len.clamp(0.0, 16.0) * 4.0).ceil() as usize;
    if steps < 6 {
        steps = 6;
    }
    if steps % 2 == 1 {
        steps += 1;
    }
    steps
}

fn segment_is_clear(
    from: Vec2,
    to: Vec2,
    from_bpos: &BoardPosition,
    to_bpos: &BoardPosition,
    z: i64,
    map_size: (usize, usize, usize),
    walkable_fn: &dyn Fn(BoardPosition) -> bool,
) -> bool {
    let steps = symmetric_sample_steps(from.distance(to));
    let mut prev_bp = from_bpos.clone();

    for i in 0..steps {
        let t = (i as f32 + 0.5) / (steps as f32);
        let p = from.lerp(to, t);
        let bp = BoardPosition {
            x: p.x.round() as i64,
            y: p.y.round() as i64,
            z,
        };

        if &bp != from_bpos && &bp != to_bpos && !is_walkable_in_bounds(&bp, map_size, walkable_fn)
        {
            return false;
        }

        // Reject diagonal corner-cutting when both orthogonal shoulders are blocked.
        if bp.x != prev_bp.x && bp.y != prev_bp.y {
            let shoulder_a = BoardPosition {
                x: bp.x,
                y: prev_bp.y,
                z,
            };
            let shoulder_b = BoardPosition {
                x: prev_bp.x,
                y: bp.y,
                z,
            };
            if !is_walkable_in_bounds(&shoulder_a, map_size, walkable_fn)
                && !is_walkable_in_bounds(&shoulder_b, map_size, walkable_fn)
            {
                return false;
            }
        }
        prev_bp = bp;
    }
    true
}

fn has_obstacle_between(
    cand: &BoardPosition,
    cand_pos: Vec2,
    threat_pos: Vec2,
    z: i64,
    map_size: (usize, usize, usize),
    walkable_fn: &dyn Fn(BoardPosition) -> bool,
) -> bool {
    let threat_bpos = BoardPosition {
        x: threat_pos.x.round() as i64,
        y: threat_pos.y.round() as i64,
        z,
    };
    let dist = cand_pos.distance(threat_pos);
    if dist <= 1.0 {
        return false;
    }

    let steps = symmetric_sample_steps(dist);
    for i in 0..steps {
        let t = (i as f32 + 0.5) / (steps as f32);
        let p = cand_pos.lerp(threat_pos, t);
        let bp = BoardPosition {
            x: p.x.round() as i64,
            y: p.y.round() as i64,
            z,
        };
        if &bp == cand || bp == threat_bpos {
            continue;
        }
        if is_in_bounds(&bp, map_size) && !walkable_fn(bp) {
            return true;
        }
    }
    false
}

fn angular_cut_bonus(move_unit: Vec2, to_threat: Vec2) -> f32 {
    if move_unit.length_squared() < 1e-6 || to_threat.length_squared() < 1e-6 {
        return 0.0;
    }
    let cos_theta = move_unit.dot(to_threat).clamp(-1.0, 1.0);
    let angle_deg = cos_theta.acos().to_degrees();
    if (60.0..=110.0).contains(&angle_deg) {
        PERPENDICULAR_CUT_BONUS
    } else if (45.0..60.0).contains(&angle_deg) {
        PERPENDICULAR_CUT_BONUS * ((angle_deg - 45.0) / 15.0)
    } else if (110.0..=130.0).contains(&angle_deg) {
        PERPENDICULAR_CUT_BONUS * ((130.0 - angle_deg) / 20.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn grid_walkable(
        blocked: &HashSet<(i64, i64)>,
        map_size: (usize, usize, usize),
        pos: BoardPosition,
    ) -> bool {
        pos.x >= 0
            && pos.y >= 0
            && pos.z >= 0
            && (pos.x as usize) < map_size.0
            && (pos.y as usize) < map_size.1
            && (pos.z as usize) < map_size.2
            && !blocked.contains(&(pos.x, pos.y))
    }

    #[test]
    fn open_hallway_avoids_dead_end_corner() {
        let map_size = (12, 12, 1);
        let mut blocked = HashSet::new();
        // Build walls everywhere first, then carve an open hallway to +X and a dead-end alcove at -Y.
        for x in 0..12_i64 {
            for y in 0..12_i64 {
                blocked.insert((x, y));
            }
        }
        // Carve player spot (5, 5), threat corridor north (5, 6..=9), and multi-exit loop east.
        for &(x, y) in &[
            (5, 5),
            (5, 6),
            (5, 7),
            (5, 8),
            // Dead-end alcove going south (farther from ghost at (5, 7.5), but 1-exit trap at (5, 3)).
            (5, 4),
            (5, 3),
            // Open hallway / loop going east with 3-4 exits.
            (6, 5),
            (7, 5),
            (8, 5),
            (7, 4),
            (7, 6),
            (8, 4),
            (8, 6),
        ] {
            blocked.remove(&(x, y));
        }

        let walkable = |p: BoardPosition| grid_walkable(&blocked, map_size, p);
        let decision = choose_dribble_step(&DribbleInput {
            player_pos: Vec2::new(5.0, 5.0),
            floor_z: 0,
            threat_pos: Vec2::new(5.0, 7.5),
            prev_move_dir: Vec2::ZERO,
            stamina_pct: 80.0,
            taking_damage: false,
            has_sage_ready: false,
            sage_already_burning: false,
            walkable_fn: &walkable,
            map_size,
        });

        assert_ne!(decision.target_tile, BoardPosition { x: 5, y: 3, z: 0 });
        assert_ne!(decision.target_tile, BoardPosition { x: 5, y: 4, z: 0 });
        assert!(
            decision.target_tile.x >= 6,
            "expected multi-exit eastern hallway, got {:?}",
            decision
        );
        let exits = count_walkable_cardinal_exits(&decision.target_tile, map_size, &walkable);
        assert!(
            exits >= 3,
            "expected >= 3 exits, got {exits} ({decision:?})"
        );
    }

    #[test]
    fn table_pillar_loop_keeps_obstacle_between_player_and_threat() {
        let map_size = (11, 11, 1);
        let mut blocked = HashSet::new();
        // Border walls so room interior is 1..=9 x 1..=9, plus a 1x1 pillar at (5, 5).
        for i in 0..11_i64 {
            blocked.insert((i, 0));
            blocked.insert((i, 10));
            blocked.insert((0, i));
            blocked.insert((10, i));
        }
        blocked.insert((5, 5));

        let walkable = |p: BoardPosition| grid_walkable(&blocked, map_size, p);
        let threat_pos = Vec2::new(4.0, 6.0);
        let decision = choose_dribble_step(&DribbleInput {
            player_pos: Vec2::new(5.0, 4.0),
            floor_z: 0,
            threat_pos,
            prev_move_dir: Vec2::X,
            stamina_pct: 50.0,
            taking_damage: false,
            has_sage_ready: false,
            sage_already_burning: false,
            walkable_fn: &walkable,
            map_size,
        });

        let cand_pos = Vec2::new(decision.target_tile.x as f32, decision.target_tile.y as f32);
        assert!(
            decision.target_tile.x > 5,
            "expected dribble cut around the right side of the pillar, got {:?}",
            decision
        );
        assert!(
            decision.move_dir.x > 0.0,
            "expected rightward cut vector, got {:?}",
            decision.move_dir
        );
        assert!(
            has_obstacle_between(
                &decision.target_tile,
                cand_pos,
                threat_pos,
                0,
                map_size,
                &walkable,
            ),
            "expected pillar to remain as cover between target {:?} and threat {:?}",
            decision.target_tile,
            threat_pos
        );
    }

    #[test]
    fn defensive_sage_triggers_only_when_ready_unlit_and_threat_close_or_damaging() {
        let map_size = (9, 9, 1);
        let blocked = HashSet::new();
        let walkable = |p: BoardPosition| grid_walkable(&blocked, map_size, p);

        let base = DribbleInput {
            player_pos: Vec2::new(4.0, 4.0),
            floor_z: 0,
            threat_pos: Vec2::new(4.0, 7.0), // exactly 3.0 tiles away
            prev_move_dir: Vec2::ZERO,
            stamina_pct: 5.1,
            taking_damage: false,
            has_sage_ready: true,
            sage_already_burning: false,
            walkable_fn: &walkable,
            map_size,
        };
        let close = choose_dribble_step(&base);
        assert!(close.pop_sage);
        assert!(close.should_sprint);

        let far_but_damaged = choose_dribble_step(&DribbleInput {
            threat_pos: Vec2::new(4.0, 7.5),
            taking_damage: true,
            stamina_pct: 5.0,
            ..base
        });
        assert!(far_but_damaged.pop_sage);
        assert!(!far_but_damaged.should_sprint);

        let far_unharmed = choose_dribble_step(&DribbleInput {
            threat_pos: Vec2::new(4.0, 7.5),
            taking_damage: false,
            stamina_pct: 0.0,
            ..base
        });
        assert!(!far_unharmed.pop_sage);
        assert!(!far_unharmed.should_sprint);

        let already_burning = choose_dribble_step(&DribbleInput {
            taking_damage: true,
            sage_already_burning: true,
            ..base
        });
        assert!(!already_burning.pop_sage);

        let not_ready = choose_dribble_step(&DribbleInput {
            taking_damage: true,
            has_sage_ready: false,
            ..base
        });
        assert!(!not_ready.pop_sage);
    }

    #[test]
    fn smoothness_commits_around_obstacle_without_symmetric_oscillation() {
        let map_size = (11, 11, 1);
        let mut blocked = HashSet::new();
        blocked.insert((6, 5));
        let walkable = |p: BoardPosition| grid_walkable(&blocked, map_size, p);

        let up = choose_dribble_step(&DribbleInput {
            player_pos: Vec2::new(5.0, 5.0),
            floor_z: 0,
            threat_pos: Vec2::new(8.0, 5.0),
            prev_move_dir: Vec2::Y,
            stamina_pct: 75.0,
            taking_damage: false,
            has_sage_ready: false,
            sage_already_burning: false,
            walkable_fn: &walkable,
            map_size,
        });

        let down = choose_dribble_step(&DribbleInput {
            player_pos: Vec2::new(5.0, 5.0),
            floor_z: 0,
            threat_pos: Vec2::new(8.0, 5.0),
            prev_move_dir: Vec2::NEG_Y,
            stamina_pct: 75.0,
            taking_damage: false,
            has_sage_ready: false,
            sage_already_burning: false,
            walkable_fn: &walkable,
            map_size,
        });

        assert!(up.move_dir.y > 0.0, "expected +Y commit, got {:?}", up);
        assert!(up.target_tile.y > 5, "expected y > 5, got {:?}", up);
        assert!(down.move_dir.y < 0.0, "expected -Y commit, got {:?}", down);
        assert!(down.target_tile.y < 5, "expected y < 5, got {:?}", down);
        assert_eq!(up.target_tile.x, down.target_tile.x);
        assert_eq!(up.target_tile.y - 5, 5 - down.target_tile.y);
        assert!((up.move_dir.x - down.move_dir.x).abs() < 1e-5);
        assert!((up.move_dir.y + down.move_dir.y).abs() < 1e-5);
    }

    #[test]
    fn fallback_handles_no_walkable_candidates_and_out_of_bounds_safely() {
        let map_size = (8, 8, 1);
        let none_walkable = |_: BoardPosition| false;

        let trapped = choose_dribble_step(&DribbleInput {
            player_pos: Vec2::new(3.0, 3.0),
            floor_z: 0,
            threat_pos: Vec2::new(6.0, 3.0),
            prev_move_dir: Vec2::Y,
            stamina_pct: 20.0,
            taking_damage: false,
            has_sage_ready: true,
            sage_already_burning: false,
            walkable_fn: &none_walkable,
            map_size,
        });
        assert_eq!(trapped.target_tile, BoardPosition { x: 3, y: 3, z: 0 });
        assert!(trapped.move_dir.is_finite());
        assert!((trapped.move_dir - Vec2::NEG_X).length() < 1e-5);
        assert!(trapped.pop_sage);
        assert!(trapped.should_sprint);

        let same_spot = choose_dribble_step(&DribbleInput {
            player_pos: Vec2::new(3.0, 3.0),
            floor_z: 0,
            threat_pos: Vec2::new(3.0, 3.0),
            prev_move_dir: Vec2::ZERO,
            stamina_pct: 1.0,
            taking_damage: false,
            has_sage_ready: false,
            sage_already_burning: false,
            walkable_fn: &none_walkable,
            map_size,
        });
        assert_eq!(same_spot.move_dir, Vec2::ZERO);
        assert!(!same_spot.should_sprint);

        for (player_pos, floor_z, msize) in [
            (Vec2::new(-50.0, 200.0), 0, map_size),
            (Vec2::new(3.0, 3.0), -1, map_size),
            (Vec2::new(3.0, 3.0), 4, map_size),
            (Vec2::new(3.0, 3.0), 0, (0, 0, 0)),
            (Vec2::new(f32::NAN, f32::INFINITY), 0, map_size),
            (Vec2::new(1e30, -1e30), 0, map_size),
        ] {
            let oob = choose_dribble_step(&DribbleInput {
                player_pos,
                floor_z,
                threat_pos: Vec2::new(1.0, 1.0),
                prev_move_dir: Vec2::X,
                stamina_pct: 10.0,
                taking_damage: false,
                has_sage_ready: false,
                sage_already_burning: false,
                walkable_fn: &|p| is_in_bounds(&p, msize),
                map_size: msize,
            });
            assert!(oob.move_dir.is_finite());
            assert!(oob.move_dir.length() <= 1.0001);
        }
    }
}
