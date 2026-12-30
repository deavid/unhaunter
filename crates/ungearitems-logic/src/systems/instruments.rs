//! Authority-side simulation for Spec 12 instruments (`MotionSensor` IR tripwire & `Compass`
//! analog magnetic pointer). Running these on `AuthorityRole` and replicating their compact
//! state keeps `ungearitems-plugin` 100% free of `GhostSprite` / `GhostBreach` imports (Law 6).

use bevy::prelude::*;
use bevy_replicon::prelude::{SendMode, ToClients};
use std::collections::HashSet;
use unbehavior_core::behavior::Behavior;
use unbehavior_core::state::TileState;
use unboard_core::resources::board_topology::BoardCollisionField;
use ungear_core::components::core::{Battery, DockedInVan, Electronic};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::types::gear::equipment::EquipmentPosition;
use ungearitems_core::components::compass::Compass;
use ungearitems_core::components::motionsensor::MotionSensor;
use unghost_core::components::logic::ghost_breach::GhostBreach;
use unghost_core::components::logic::ghost_influence::GhostInfluence;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::tags::GhostTag;
use uninteraction_core::interaction::Toggleable;
use unplayer_core::components::{
    PlayerDisconnected, PlayerLeftMission, PlayerSpectating, PlayerSprite,
};
use unreplicon_core::messages::ReplicatedSoundEvent;
use unreplicon_core::ownership::Owner;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;

pub(crate) const MOTION_SENSOR_MAX_RANGE_TILES: f32 = 4.5;
pub(crate) const MOTION_SENSOR_STEP_TILES: f32 = 0.25;
pub(crate) const MOTION_SENSOR_ARMING_GRACE_SECS: f32 = 1.5;
pub(crate) const MOTION_SENSOR_DEBOUNCE_SECS: f64 = 2.5;
pub(crate) const MOTION_SENSOR_GHOST_TRIP_RADIUS: f32 = 0.45;
pub(crate) const MOTION_SENSOR_PLAYER_TRIP_RADIUS: f32 = 0.40;

pub(crate) const COMPASS_MAX_RANGE_TILES: f32 = 6.5;
pub(crate) const COMPASS_SPIN_RANGE_TILES: f32 = 2.2;
pub(crate) const COMPASS_SPRING_TAU_SECS: f32 = 0.25;

/// Normalizes a horizontal `[dx, dy]` vector, defaulting to `[1.0, 0.0]` when degenerate.
pub(crate) fn normalize_beam_dir(dx: f32, dy: f32) -> [f32; 2] {
    let len_sq = dx * dx + dy * dy;
    if len_sq.is_finite() && len_sq > 1e-6 {
        let inv = len_sq.sqrt().recip();
        [dx * inv, dy * inv]
    } else {
        [1.0, 0.0]
    }
}

/// Ray-marches `MOTION_SENSOR_STEP_TILES` (`0.25`) steps up to `MOTION_SENSOR_MAX_RANGE_TILES`
/// (`4.5` tiles) on the sensor's Z-floor, stopping at the first `!see_through` wall tile or
/// closed door tile.
pub(crate) fn compute_clipped_beam_length(
    origin: &Position,
    dir: [f32; 2],
    board_collision: Option<&BoardCollisionField>,
    closed_doors: &HashSet<(i64, i64, i64)>,
) -> f32 {
    let origin_bpos = origin.to_board_position();
    let z_i64 = origin_bpos.z;
    let mut prev_dist = 0.0_f32;
    let steps = (MOTION_SENSOR_MAX_RANGE_TILES / MOTION_SENSOR_STEP_TILES).round() as usize;

    for i in 1..=steps {
        let dist = (i as f32 * MOTION_SENSOR_STEP_TILES).min(MOTION_SENSOR_MAX_RANGE_TILES);
        let sx = origin.x + dir[0] * dist;
        let sy = origin.y + dir[1] * dist;
        let bpos = BoardPosition {
            x: sx.round() as i64,
            y: sy.round() as i64,
            z: z_i64,
        };
        if (bpos.x, bpos.y, bpos.z) != (origin_bpos.x, origin_bpos.y, origin_bpos.z) {
            if closed_doors.contains(&(bpos.x, bpos.y, bpos.z)) {
                return prev_dist;
            }
            if let Some(bcf) = board_collision {
                if bpos.x < 0 || bpos.y < 0 || bpos.z < 0 {
                    return prev_dist;
                }
                match bcf.0.get(bpos.ndidx()) {
                    Some(cell) if cell.see_through => {}
                    _ => return prev_dist,
                }
            }
        }
        prev_dist = dist;
    }

    MOTION_SENSOR_MAX_RANGE_TILES
}

/// Shortest Euclidean distance from point `(px, py)` to line segment `[(ax, ay), (bx, by)]`.
pub(crate) fn point_to_segment_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let len_sq = vx * vx + vy * vy;
    if len_sq <= 1e-8 {
        return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
    }
    let t = (((px - ax) * vx + (py - ay) * vy) / len_sq).clamp(0.0, 1.0);
    let proj_x = ax + t * vx;
    let proj_y = ay + t * vy;
    ((px - proj_x).powi(2) + (py - proj_y).powi(2)).sqrt()
}

/// Authority system simulating `MotionSensor` directional IR beam occlusion, arming grace,
/// trip detection (`GhostSprite` + non-carrying living `PlayerSprite`), debounce, and chirp audio.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn update_motionsensor_authority(
    time: Res<Time>,
    board_collision: Option<Res<BoardCollisionField>>,
    mut q_sensors: Query<
        (
            &mut MotionSensor,
            &Position,
            &Toggleable,
            Option<&Battery>,
            Option<&Electronic>,
            Option<&DeployedGear>,
            Option<&Owner>,
            Option<&EquipmentPosition>,
        ),
        Without<DockedInVan>,
    >,
    q_doors: Query<(&Position, &Behavior)>,
    q_ghosts: Query<&Position, (With<GhostSprite>, With<GhostTag>)>,
    q_players: Query<
        (&Position, Option<&Direction>, Option<&Owner>),
        (
            With<PlayerSprite>,
            Without<PlayerSpectating>,
            Without<PlayerDisconnected>,
            Without<PlayerLeftMission>,
        ),
    >,
    mut ev_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
) {
    let dt = time.delta_secs();

    let mut closed_doors: HashSet<(i64, i64, i64)> = HashSet::new();
    for (pos, behavior) in q_doors.iter() {
        if behavior.p.is_door && behavior.state() == TileState::Closed {
            let bp = pos.to_board_position();
            closed_doors.insert((bp.x, bp.y, bp.z));
        }
    }

    for (mut sensor, pos, toggle, battery, electronic, deployed, owner, ep) in q_sensors.iter_mut()
    {
        let is_deployed = deployed.is_some();
        if is_deployed && !sensor.was_deployed {
            sensor.arming_grace_secs = MOTION_SENSOR_ARMING_GRACE_SECS;
        } else if !is_deployed {
            sensor.arming_grace_secs = 0.0;
        }
        sensor.was_deployed = is_deployed;

        if sensor.arming_grace_secs > 0.0 {
            sensor.arming_grace_secs = (sensor.arming_grace_secs - dt).max(0.0);
        }
        if let Some(secs) = &mut sensor.secs_since_trip {
            *secs += dt;
        }

        // Determine beam direction: deployed uses DeployedGear.direction; held/belt uses carrier's Direction.
        let raw_dir = if let Some(dg) = deployed {
            [dg.direction.dx, dg.direction.dy]
        } else if let Some(sensor_owner) = owner {
            q_players
                .iter()
                .find(|(_, _, po)| po.map(|o| o.0) == Some(sensor_owner.0))
                .and_then(|(_, pdir, _)| pdir.map(|d| [d.dx, d.dy]))
                .unwrap_or(sensor.beam_dir)
        } else {
            sensor.beam_dir
        };
        let beam_dir = normalize_beam_dir(raw_dir[0], raw_dir[1]);
        sensor.beam_dir = beam_dir;

        // Backpacked or off or dead battery -> no active beam trip.
        if matches!(
            ep,
            Some(EquipmentPosition::Backpacked | EquipmentPosition::InVan)
        ) || !toggle.is_on
            || battery.is_some_and(|b| b.level <= 0.0)
        {
            continue;
        }

        let effective_len =
            compute_clipped_beam_length(pos, beam_dir, board_collision.as_deref(), &closed_doors);
        sensor.effective_beam_len = effective_len;

        // Suppress false trip increments during EMI scrambles or arming grace or debounce.
        if electronic.is_some_and(|e| e.glitch_timer > 0.0)
            || sensor.arming_grace_secs > 0.0
            || effective_len <= 0.01
        {
            continue;
        }
        if let Some(secs) = sensor.secs_since_trip
            && (secs as f64) < MOTION_SENSOR_DEBOUNCE_SECS
        {
            continue;
        }

        let bx = pos.x + beam_dir[0] * effective_len;
        let by = pos.y + beam_dir[1] * effective_len;
        let mut tripped = false;

        // 1. Check any GhostSprite (roaming or hunting, regardless of opacity) on the same floor.
        for gpos in q_ghosts.iter() {
            if (gpos.z - pos.z).abs() >= 0.5 {
                continue;
            }
            if point_to_segment_dist(gpos.x, gpos.y, pos.x, pos.y, bx, by)
                <= MOTION_SENSOR_GHOST_TRIP_RADIUS
            {
                tripped = true;
                break;
            }
        }

        // 2. Check any living, non-spectating PlayerSprite on the same floor (excluding carrier while held).
        if !tripped {
            for (ppos, _, powner) in q_players.iter() {
                if !is_deployed
                    && let (Some(so), Some(po)) = (owner, powner)
                    && so.0 == po.0
                {
                    continue;
                }
                if (ppos.z - pos.z).abs() >= 0.5 {
                    continue;
                }
                if point_to_segment_dist(ppos.x, ppos.y, pos.x, pos.y, bx, by)
                    <= MOTION_SENSOR_PLAYER_TRIP_RADIUS
                {
                    tripped = true;
                    break;
                }
            }
        }

        if tripped {
            sensor.secs_since_trip = Some(0.0);
            sensor.trip_count = sensor.trip_count.saturating_add(1);
            ev_sound.write(ToClients {
                mode: SendMode::Broadcast,
                message: ReplicatedSoundEvent {
                    sound_file: "sounds/effects-chirp-short-b.ogg".to_string(),
                    volume: 0.45,
                    position: Some([pos.x, pos.y, pos.z]),
                    triggerer: owner.map(|o| o.0).unwrap_or(
                        unreplicon_core::ownership::OwnerId::Client(Entity::PLACEHOLDER),
                    ),
                    zone: None,
                },
            });
        }
    }
}

/// Magnetic dipole input for pure-function `Compass` field calculation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MagneticDipole {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub weight_num: f32,
    pub denom_offset: f32,
}

/// Computes the resultant local magnetic field vector (`Earth North + local dipoles within <= 6.5 tiles
/// on the same floor`) and the anomaly magnitude. Strictly returns pure North `(0.0, 1.0)` with
/// `anomaly_strength = 0.0` when all dipoles are beyond `6.5` tiles or on another floor.
pub(crate) fn compute_compass_field_vector(
    origin: &Position,
    dipoles: &[MagneticDipole],
) -> (Vec2, f32) {
    let earth_north = Vec2::new(0.0, 1.0);
    let mut anomaly = Vec2::ZERO;
    let max_range_sq = COMPASS_MAX_RANGE_TILES * COMPASS_MAX_RANGE_TILES;

    for dipole in dipoles {
        if (dipole.z - origin.z).abs() >= 0.5 {
            continue;
        }
        let dx = dipole.x - origin.x;
        let dy = dipole.y - origin.y;
        let d2 = dx * dx + dy * dy;
        if d2 > max_range_sq || d2 < 1e-6 {
            continue;
        }
        let dist = d2.sqrt();
        let weight = dipole.weight_num / (d2 + dipole.denom_offset);
        anomaly += Vec2::new(dx / dist, dy / dist) * weight;
    }

    (earth_north + anomaly, anomaly.length())
}

/// Shortest signed angular difference `target - current` wrapped to `[-PI, PI]`.
fn shortest_angle_diff(current: f32, target: f32) -> f32 {
    let mut diff = (target - current) % std::f32::consts::TAU;
    if diff > std::f32::consts::PI {
        diff -= std::f32::consts::TAU;
    } else if diff < -std::f32::consts::PI {
        diff += std::f32::consts::TAU;
    }
    diff
}

/// Authority system simulating the analog `Compass` magnetic needle physics (Spec 12 §3.1).
/// Pure analog: zero battery drain, zero EMI blackout.
#[allow(clippy::type_complexity)]
pub(crate) fn update_compass_authority(
    time: Res<Time>,
    mut q_compass: Query<
        (&mut Compass, &Position, Option<&EquipmentPosition>),
        Without<DockedInVan>,
    >,
    q_breakers: Query<(&Position, &Behavior)>,
    q_influences: Query<(&Position, &GhostInfluence)>,
    q_breaches: Query<&Position, With<GhostBreach>>,
    q_ghosts: Query<(&Position, &GhostSprite), With<GhostTag>>,
) {
    let dt = time.delta_secs().clamp(0.0, 0.1);
    if dt <= 0.0 {
        return;
    }

    let mut dipoles: Vec<MagneticDipole> = Vec::new();
    for (pos, behavior) in q_breakers.iter() {
        if behavior.p.is_breaker && behavior.state() == TileState::On {
            dipoles.push(MagneticDipole {
                x: pos.x,
                y: pos.y,
                z: pos.z,
                weight_num: 2.2,
                denom_offset: 0.8,
            });
        }
    }
    for (pos, influence) in q_influences.iter() {
        if influence.charge_value > 0.01 {
            dipoles.push(MagneticDipole {
                x: pos.x,
                y: pos.y,
                z: pos.z,
                weight_num: 2.5 * influence.charge_value,
                denom_offset: 1.0,
            });
        }
    }
    for pos in q_breaches.iter() {
        dipoles.push(MagneticDipole {
            x: pos.x,
            y: pos.y,
            z: pos.z,
            weight_num: 3.0,
            denom_offset: 1.0,
        });
    }
    for (pos, ghost) in q_ghosts.iter() {
        let hunting_factor = ghost.hunting.clamp(0.0, 1.0);
        dipoles.push(MagneticDipole {
            x: pos.x,
            y: pos.y,
            z: pos.z,
            weight_num: 4.5 + 6.0 * hunting_factor,
            denom_offset: 0.6,
        });
    }

    for (mut compass, pos, ep) in q_compass.iter_mut() {
        if matches!(
            ep,
            Some(EquipmentPosition::Backpacked | EquipmentPosition::InVan)
        ) {
            continue;
        }

        // Check if within <= 2.2 tiles of a hunting or manifesting ghost on the same floor.
        let mut spinning = false;
        for (gpos, ghost) in q_ghosts.iter() {
            if (gpos.z - pos.z).abs() >= 0.5 {
                continue;
            }
            let d = ((gpos.x - pos.x).powi(2) + (gpos.y - pos.y).powi(2)).sqrt();
            if d <= COMPASS_SPIN_RANGE_TILES && (ghost.hunting > 0.1 || ghost.warp > 0.2) {
                spinning = true;
                break;
            }
        }
        compass.spinning = spinning;

        let (field_vec, anomaly_strength) = compute_compass_field_vector(pos, &dipoles);
        compass.anomaly_strength = anomaly_strength;

        if spinning {
            // Continuous mechanical spin during close-range magnetic surge.
            compass.angular_vel = 9.5;
            compass.needle_angle_rad = (compass.needle_angle_rad + compass.angular_vel * dt)
                .rem_euclid(std::f32::consts::TAU);
        } else {
            // Target bearing clockwise from North (+Y): atan2(x, y).
            let target_angle = field_vec
                .x
                .atan2(field_vec.y)
                .rem_euclid(std::f32::consts::TAU);
            let error = shortest_angle_diff(compass.needle_angle_rad, target_angle);
            // Critically damped spring with time constant tau ~ 0.25s.
            let omega = 1.0 / COMPASS_SPRING_TAU_SECS;
            let accel = omega * omega * error - 2.0 * omega * compass.angular_vel;
            compass.angular_vel += accel * dt;
            compass.needle_angle_rad = (compass.needle_angle_rad + compass.angular_vel * dt)
                .rem_euclid(std::f32::consts::TAU);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array3;
    use unboard_core::types::fielddata::CollisionFieldData;

    fn make_open_board() -> BoardCollisionField {
        let cell = CollisionFieldData {
            see_through: true,
            player_free: true,
            ..Default::default()
        };
        BoardCollisionField(Array3::from_elem((16, 16, 2), cell))
    }

    #[test]
    fn motion_sensor_ray_clips_at_walls_and_closed_doors() {
        let mut bcf = make_open_board();
        let origin = Position::new_i64(2, 5, 0);
        let empty_doors = HashSet::new();

        // Clear hallway -> full 4.5-tile beam.
        let clear_len = compute_clipped_beam_length(&origin, [1.0, 0.0], Some(&bcf), &empty_doors);
        assert!((clear_len - 4.5).abs() < 1e-4);

        // Place an opaque wall at (5, 5, 0) -> beam stops before tile x=5 (x >= 4.5 rounds to 5).
        bcf.0[[5, 5, 0]].see_through = false;
        let wall_len = compute_clipped_beam_length(&origin, [1.0, 0.0], Some(&bcf), &empty_doors);
        assert!(
            (2.0..2.6).contains(&wall_len),
            "expected wall at x=5 to clip beam around 2.25 tiles, got {wall_len}"
        );

        // Place a closed door closer at (4, 5, 0) -> clips even shorter (~1.25 tiles).
        let mut closed_doors = HashSet::new();
        closed_doors.insert((4, 5, 0));
        let door_len = compute_clipped_beam_length(&origin, [1.0, 0.0], Some(&bcf), &closed_doors);
        assert!(
            door_len < wall_len && door_len >= 1.0,
            "expected closed door at x=4 to clip beam shorter than wall, got {door_len}"
        );
    }

    #[test]
    fn motion_sensor_enforces_arming_grace_and_debounce_and_trips_on_ghost() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default());
        app.insert_resource(make_open_board());
        app.add_message::<ToClients<ReplicatedSoundEvent>>();
        app.add_systems(Update, update_motionsensor_authority);

        let sensor = app
            .world_mut()
            .spawn((
                MotionSensor::default(),
                Position::new_i64(2, 5, 0),
                Toggleable { is_on: true },
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
                Electronic::default(),
                DeployedGear {
                    direction: Direction {
                        dx: 1.0,
                        dy: 0.0,
                        dz: 0.0,
                    },
                },
                EquipmentPosition::Deployed,
            ))
            .id();

        // Spawn a ghost directly in the beam at (4, 5, 0).
        app.world_mut()
            .spawn((GhostSprite::default(), GhostTag, Position::new_i64(4, 5, 0)));

        // First tick deploys -> enters 1.5s arming grace, must NOT trip immediately!
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(0.5));
        app.update();
        assert_eq!(
            app.world().get::<MotionSensor>(sensor).unwrap().trip_count,
            0
        );

        // Advance past 1.5s arming grace -> trips once and emits chirp sound!
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(1.2));
        app.update();
        assert_eq!(
            app.world().get::<MotionSensor>(sensor).unwrap().trip_count,
            1
        );

        // Advance 1.0s (within 2.5s debounce) -> must NOT re-trip.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(1.0));
        app.update();
        assert_eq!(
            app.world().get::<MotionSensor>(sensor).unwrap().trip_count,
            1
        );

        // Advance another 2.0s (past 2.5s debounce) -> trips a second time!
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(2.0));
        app.update();
        assert_eq!(
            app.world().get::<MotionSensor>(sensor).unwrap().trip_count,
            2
        );
    }

    #[test]
    fn compass_enforces_strict_6_5_tile_zero_wallhack_cutoff() {
        let origin = Position::new_i64(5, 5, 0);

        // Ghost dipole at 7.0 tiles away (> 6.5) -> zero pull, pure Earth North (0, 1).
        let far_dipole = [MagneticDipole {
            x: 12.0,
            y: 5.0,
            z: 0.0,
            weight_num: 10.5,
            denom_offset: 0.6,
        }];
        let (vec_far, strength_far) = compute_compass_field_vector(&origin, &far_dipole);
        assert_eq!(strength_far, 0.0);
        assert!((vec_far.x).abs() < 1e-6);
        assert!((vec_far.y - 1.0).abs() < 1e-6);

        // Ghost dipole on another floor (z=1) at 1.0 tile XY -> zero pull!
        let other_floor = [MagneticDipole {
            x: 6.0,
            y: 5.0,
            z: 1.0,
            weight_num: 10.5,
            denom_offset: 0.6,
        }];
        let (_, strength_floor) = compute_compass_field_vector(&origin, &other_floor);
        assert_eq!(strength_floor, 0.0);

        // Dipole within 3.0 tiles East on same floor -> pulls needle East (+X).
        let near_east = [MagneticDipole {
            x: 8.0,
            y: 5.0,
            z: 0.0,
            weight_num: 4.5,
            denom_offset: 0.6,
        }];
        let (vec_near, strength_near) = compute_compass_field_vector(&origin, &near_east);
        assert!(strength_near > 0.3);
        assert!(vec_near.x > 0.3);
    }
}
