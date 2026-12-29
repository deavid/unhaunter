use bevy::prelude::Vec2;
use unspatial_core::position::Position;

pub(crate) const WARM_AMBIENT_DWELL_SECS: f32 = 1.5;
pub(crate) const COOL_ROOM_DWELL_SECS: f32 = 3.2;
pub(crate) const COLD_CORE_DWELL_SECS: f32 = 4.5;
pub(crate) const COLD_DROP_THRESHOLD_C: f32 = 1.5;
pub(crate) const STRONG_COLD_DROP_C: f32 = 3.0;
pub(crate) const MAX_THERMAL_SAMPLES: usize = 64;

#[derive(Debug, Clone)]
pub(crate) struct ThermalSample {
    pub(crate) pos: Position,
    pub(crate) temp_c: f32,
    pub(crate) elapsed_secs: f32,
    #[allow(dead_code)]
    pub(crate) room: Option<String>,
}

/// Estimates house ambient temperature as the 75th percentile across `samples`,
/// remaining robust against starting near a cold room or transient dips.
pub(crate) fn estimate_ambient_temp(samples: &[ThermalSample]) -> Option<f32> {
    let mut temps: Vec<f32> = samples
        .iter()
        .map(|s| s.temp_c)
        .filter(|t| t.is_finite())
        .collect();
    if temps.is_empty() {
        return None;
    }
    temps.sort_by(f32::total_cmp);
    let pos = (temps.len() - 1) as f32 * 0.75;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f32;
    Some(temps[lo] * (1.0 - frac) + temps[hi] * frac)
}

/// Computes recent temperature trend (negative = getting colder, positive = getting warmer).
pub(crate) fn compute_temp_trend(samples: &[ThermalSample]) -> f32 {
    if samples.len() < 2 {
        return 0.0;
    }
    let n = (samples.len() / 2).min(3);
    let recent_start = samples.len() - n;
    let prev_start = recent_start - n;
    let recent_avg = samples[recent_start..]
        .iter()
        .map(|s| s.temp_c)
        .sum::<f32>()
        / n as f32;
    let prev_avg = samples[prev_start..recent_start]
        .iter()
        .map(|s| s.temp_c)
        .sum::<f32>()
        / n as f32;
    recent_avg - prev_avg
}

/// Computes a unit 2D vector pointing toward colder temperatures on the player's current floor.
pub(crate) fn compute_cold_gradient_vector(
    player_pos: Position,
    samples: &[ThermalSample],
) -> Option<Vec2> {
    let ambient = estimate_ambient_temp(samples)?;
    let same_floor: Vec<&ThermalSample> = samples
        .iter()
        .filter(|s| s.temp_c.is_finite() && (s.pos.z.round() - player_pos.z.round()).abs() < 0.5)
        .collect();
    if same_floor.len() < 2 {
        return None;
    }

    let mut acc = Vec2::ZERO;
    let mut total_weight = 0.0_f32;

    for s in &same_floor {
        let w = (ambient - s.temp_c).max(0.0);
        if w <= 0.0 {
            continue;
        }
        let delta = Vec2::new(s.pos.x - player_pos.x, s.pos.y - player_pos.y);
        let dist = delta.length();
        if dist > 0.1 {
            acc += (delta / dist) * w;
            total_weight += w;
        }
    }

    let recent_start = same_floor.len().saturating_sub(16);
    let recent = &same_floor[recent_start..];
    for (i, a) in recent.iter().enumerate() {
        for b in &recent[i + 1..] {
            let (warmer, colder) = if b.temp_c < a.temp_c {
                (*a, *b)
            } else if a.temp_c < b.temp_c {
                (*b, *a)
            } else {
                continue;
            };
            let d_temp = warmer.temp_c - colder.temp_c;
            if d_temp < 0.25 {
                continue;
            }
            let delta = Vec2::new(colder.pos.x - warmer.pos.x, colder.pos.y - warmer.pos.y);
            let dist = delta.length();
            if dist > 0.1 {
                let w = d_temp * 0.5;
                acc += (delta / dist) * w;
                total_weight += w;
            }
        }
    }

    if total_weight <= 0.0 {
        return None;
    }
    let avg = acc / total_weight;
    if avg.length() > 0.05 {
        Some(avg.normalize())
    } else {
        None
    }
}

/// Computes how long to dwell in a room based on temperature drop, trend, and EMF/glitch cues.
pub(crate) fn required_room_dwell_secs(
    room_min_temp_c: Option<f32>,
    ambient_temp_c: Option<f32>,
    temp_trend: f32,
    has_emf_or_glitch: bool,
) -> f32 {
    if has_emf_or_glitch {
        return COLD_CORE_DWELL_SECS;
    }
    if let (Some(min_t), Some(amb)) = (room_min_temp_c, ambient_temp_c) {
        let drop = amb - min_t;
        if drop >= STRONG_COLD_DROP_C || min_t < 5.0 {
            COLD_CORE_DWELL_SECS
        } else if drop >= COLD_DROP_THRESHOLD_C || temp_trend <= -0.4 {
            COOL_ROOM_DWELL_SECS
        } else {
            WARM_AMBIENT_DWELL_SECS
        }
    } else {
        2.5
    }
}

pub(crate) struct DoorGradientContext<'a> {
    pub(crate) player_pos: Position,
    pub(crate) ambient_temp_c: Option<f32>,
    pub(crate) coldest_room_pos: Option<Position>,
    pub(crate) coldest_room_temp_c: Option<f32>,
    pub(crate) cold_gradient_dir: Option<Vec2>,
    pub(crate) samples: &'a [ThermalSample],
}

/// Scores a candidate door by combining distance penalty with thermal gradient bonuses.
pub(crate) fn score_candidate_door(
    door_pos: Position,
    adjacent_room_min_temp_c: Option<f32>,
    ctx: &DoorGradientContext<'_>,
) -> f32 {
    let mut score = -door_pos.distance(&ctx.player_pos) * 1.2;

    if let (Some(adj_t), Some(amb)) = (adjacent_room_min_temp_c, ctx.ambient_temp_c)
        && amb - adj_t >= COLD_DROP_THRESHOLD_C
    {
        score += (amb - adj_t) * 14.0;
    }

    if let (Some(cold_pos), Some(cold_t), Some(amb)) = (
        ctx.coldest_room_pos,
        ctx.coldest_room_temp_c,
        ctx.ambient_temp_c,
    ) && amb - cold_t >= COLD_DROP_THRESHOLD_C
        && (door_pos.z.round() - cold_pos.z.round()).abs() < 0.5
    {
        score += (12.0 - door_pos.distance(&cold_pos)).max(0.0) * 4.5;
    }

    if let Some(grad_dir) = ctx.cold_gradient_dir {
        let to_door = Vec2::new(door_pos.x - ctx.player_pos.x, door_pos.y - ctx.player_pos.y)
            .normalize_or_zero();
        score += to_door.dot(grad_dir) * 18.0;
    }

    if let Some(amb) = ctx.ambient_temp_c
        && let Some(near_t) = ctx
            .samples
            .iter()
            .filter(|s| {
                s.temp_c.is_finite()
                    && (s.pos.z.round() - door_pos.z.round()).abs() < 0.5
                    && s.pos.distance(&door_pos) <= 3.5
            })
            .map(|s| s.temp_c)
            .min_by(f32::total_cmp)
        && amb - near_t >= 1.0
    {
        score += (amb - near_t) * 8.0;
    }

    score
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    fn sample(x: f32, y: f32, temp_c: f32, elapsed_secs: f32, room: Option<&str>) -> ThermalSample {
        ThermalSample {
            pos: Position {
                x,
                y,
                z: 0.0,
                visual_priority: 0.0,
            },
            temp_c,
            elapsed_secs,
            room: room.map(str::to_string),
        }
    }

    #[test]
    fn gradient_door_scoring_prefers_cold_room_door_over_closer_warm_room() {
        let player_pos = Position::new_i64(0, 0, 0);
        let warm_door = Position::new_i64(2, 0, 0);
        let cold_door = Position::new_i64(10, 0, 0);
        let samples = vec![
            sample(0.0, 0.0, 15.0, 1.0, Some("Entry")),
            sample(1.0, 0.0, 15.0, 2.0, Some("Entry")),
            sample(2.0, 0.0, 15.0, 3.0, Some("WarmRoom")),
        ];
        let ctx = DoorGradientContext {
            player_pos,
            ambient_temp_c: Some(15.0),
            coldest_room_pos: None,
            coldest_room_temp_c: None,
            cold_gradient_dir: None,
            samples: &samples,
        };

        let warm_score = score_candidate_door(warm_door, Some(15.0), &ctx);
        let cold_score = score_candidate_door(cold_door, Some(8.5), &ctx);

        assert!(
            cold_score > warm_score,
            "expected cold door ({cold_score:.2}) to strictly outscore closer warm door ({warm_score:.2})"
        );
    }

    #[test]
    fn adaptive_dwell_short_in_warm_ambient_and_longer_on_cold_drop() {
        assert_eq!(
            required_room_dwell_secs(Some(15.0), Some(15.0), 0.0, false),
            WARM_AMBIENT_DWELL_SECS
        );
        assert_eq!(
            required_room_dwell_secs(Some(13.0), Some(15.0), 0.0, false),
            COOL_ROOM_DWELL_SECS
        );
        assert_eq!(
            required_room_dwell_secs(Some(11.0), Some(15.0), 0.0, false),
            COLD_CORE_DWELL_SECS
        );
    }

    #[test]
    fn multi_step_cold_gradient_converges_on_coldest_room_faster_than_blind_bfs() {
        // 6-room graph:
        // Entry (0,0) 15C -> WarmWing1 (3,0) 15C -> WarmWing2 (6,0) 15C -> WarmWing3 (9,0) 15C
        // Entry (0,0) 15C -> ColdHall (0,6) 12C -> ColdCore (0,10) 4C
        // WarmWing doors are physically closer to Entry (dist 1.5) than ColdHall door (dist 4.0).
        #[derive(Clone, Copy)]
        struct DoorEdge {
            id: usize,
            pos: Position,
            a: &'static str,
            b: &'static str,
        }

        let room_pos: HashMap<&'static str, Position> = HashMap::from([
            ("Entry", Position::new_i64(0, 0, 0)),
            ("WarmWing1", Position::new_i64(3, 0, 0)),
            ("WarmWing2", Position::new_i64(6, 0, 0)),
            ("WarmWing3", Position::new_i64(9, 0, 0)),
            ("ColdHall", Position::new_i64(0, 6, 0)),
            ("ColdCore", Position::new_i64(0, 10, 0)),
        ]);
        let room_temp: HashMap<&'static str, f32> = HashMap::from([
            ("Entry", 15.0),
            ("WarmWing1", 15.0),
            ("WarmWing2", 15.0),
            ("WarmWing3", 15.0),
            ("ColdHall", 12.0),
            ("ColdCore", 4.0),
        ]);
        let doors = [
            DoorEdge {
                id: 0,
                pos: Position {
                    x: 1.5,
                    y: 0.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
                a: "Entry",
                b: "WarmWing1",
            },
            DoorEdge {
                id: 1,
                pos: Position {
                    x: 4.5,
                    y: 0.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
                a: "WarmWing1",
                b: "WarmWing2",
            },
            DoorEdge {
                id: 2,
                pos: Position {
                    x: 7.5,
                    y: 0.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
                a: "WarmWing2",
                b: "WarmWing3",
            },
            DoorEdge {
                id: 3,
                pos: Position {
                    x: 0.0,
                    y: 4.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
                a: "Entry",
                b: "ColdHall",
            },
            DoorEdge {
                id: 4,
                pos: Position {
                    x: 0.0,
                    y: 8.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
                a: "ColdHall",
                b: "ColdCore",
            },
        ];

        let run_search = |use_gradient: bool| -> usize {
            let mut cur_room = "Entry";
            let mut player_pos = room_pos[cur_room];
            let mut visited_rooms: HashMap<&'static str, f32> =
                HashMap::from([("Entry", room_temp["Entry"])]);
            let mut visited_doors: HashSet<usize> = HashSet::new();
            let mut samples = vec![
                sample(0.0, 0.0, 15.0, 0.5, Some("Entry")),
                sample(1.0, 0.0, 15.0, 1.0, Some("Entry")),
                // Subtle cool bleed near the ColdHall corridor doorway from Entry.
                sample(0.0, 1.8, 13.8, 1.5, Some("Entry")),
            ];

            let mut steps = 0usize;
            while cur_room != "ColdCore" && steps < 10 {
                // Candidate doors reachable from currently visited rooms.
                let candidates: Vec<&DoorEdge> = doors
                    .iter()
                    .filter(|d| {
                        !visited_doors.contains(&d.id)
                            && (visited_rooms.contains_key(d.a) || visited_rooms.contains_key(d.b))
                    })
                    .collect();

                let chosen = if use_gradient {
                    let ambient = estimate_ambient_temp(&samples);
                    let grad_dir = compute_cold_gradient_vector(player_pos, &samples);
                    let coldest = visited_rooms
                        .iter()
                        .min_by(|a, b| a.1.total_cmp(b.1))
                        .map(|(&name, &t)| (room_pos[name], t));
                    let ctx = DoorGradientContext {
                        player_pos,
                        ambient_temp_c: ambient,
                        coldest_room_pos: coldest.map(|(p, _)| p),
                        coldest_room_temp_c: coldest.map(|(_, t)| t),
                        cold_gradient_dir: grad_dir,
                        samples: &samples,
                    };
                    *candidates
                        .iter()
                        .max_by(|a, b| {
                            let adj_min = |d: &DoorEdge| -> Option<f32> {
                                [
                                    visited_rooms.get(d.a).copied(),
                                    visited_rooms.get(d.b).copied(),
                                ]
                                .into_iter()
                                .flatten()
                                .min_by(f32::total_cmp)
                            };
                            let sa = score_candidate_door(a.pos, adj_min(a), &ctx);
                            let sb = score_candidate_door(b.pos, adj_min(b), &ctx);
                            sa.total_cmp(&sb)
                        })
                        .expect("candidate door exists")
                } else {
                    *candidates
                        .iter()
                        .min_by(|a, b| {
                            player_pos
                                .distance(&a.pos)
                                .total_cmp(&player_pos.distance(&b.pos))
                        })
                        .expect("candidate door exists")
                };

                visited_doors.insert(chosen.id);
                cur_room = if visited_rooms.contains_key(chosen.a)
                    && !visited_rooms.contains_key(chosen.b)
                {
                    chosen.b
                } else {
                    chosen.a
                };
                player_pos = room_pos[cur_room];
                let t = room_temp[cur_room];
                visited_rooms.insert(cur_room, t);
                steps += 1;
                samples.push(ThermalSample {
                    pos: player_pos,
                    temp_c: t,
                    elapsed_secs: 2.0 + steps as f32,
                    room: Some(cur_room.to_string()),
                });
            }
            steps
        };

        let gradient_steps = run_search(true);
        let bfs_steps = run_search(false);

        assert_eq!(
            gradient_steps, 2,
            "gradient search should take ColdHall -> ColdCore directly"
        );
        assert_eq!(
            bfs_steps, 5,
            "blind distance BFS detours through WarmWing1..3 first"
        );
        assert!(gradient_steps < bfs_steps);
    }
}
