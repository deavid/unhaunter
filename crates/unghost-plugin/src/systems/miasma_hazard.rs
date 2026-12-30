use std::collections::HashMap;

use bevy::prelude::*;
use bevy_replicon::prelude::{Replicated, SendMode, ToClients};
use rand::RngExt;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::random_seed;
use uncommon_states_core::UIContextState;
use unghost_core::components::logic::ghost_death::GhostDeathSignal;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::components::logic::miasma_hazard_orb::MiasmaHazardOrb;
use unmission_core::types::SimulationState;
use unplayer_core::components::{
    Hiding, PlayerDisconnected, PlayerInactive, PlayerLeftMission, PlayerSpectating, PlayerSprite,
};
use unreplicon_core::messages::HazardOrbHitMessage;
use unreplicon_core::resources::AuthorityRole;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unvitals_core::components::PlayerVitals;

use crate::systems::dynamic_behavior_update::force_high_agitation_env;

pub(crate) const MAX_ACTIVE_ORBS_PRE_HUNT: usize = 2;
pub(crate) const MAX_ACTIVE_ORBS_HUNT: usize = 3;
pub(crate) const PRE_HUNT_COOLDOWN_RANGE: (f32, f32) = (12.0, 18.0);
pub(crate) const HUNT_COOLDOWN_RANGE: (f32, f32) = (5.5, 8.5);
pub(crate) const FORCE_AGITATION_COOLDOWN_RANGE: (f32, f32) = (2.0, 3.0);
pub(crate) const ORB_MAX_LIFETIME_SECS: f32 = 14.0;
pub(crate) const ORB_GRACE_SECS: f32 = 0.8;
pub(crate) const ORB_MAX_SPEED: f32 = 0.85;
pub(crate) const ORB_HOMING_ACCEL: f32 = 0.85;
pub(crate) const ORB_SWAY_AMP: f32 = 0.18;
// Pending David's confirmation after dinner whether hitbox should also shrink with the halved visual scale.
pub(crate) const ORB_HIT_RADIUS: f32 = 0.48;
pub(crate) const ORB_HIT_DAMAGE: f32 = 18.0;
pub(crate) const PLAYER_HIT_COOLDOWN_SECS: f32 = 1.5;

#[derive(Resource, Default, Debug)]
pub(crate) struct MiasmaHazardState {
    pub spawn_cooldown: f32,
    pub player_hit_cooldowns: HashMap<Entity, f32>,
}

pub(crate) fn max_orbs_for_state(is_hunt: bool) -> usize {
    if is_hunt {
        MAX_ACTIVE_ORBS_HUNT
    } else {
        MAX_ACTIVE_ORBS_PRE_HUNT
    }
}

pub(crate) fn select_nearest_orb_target(
    orb_pos: Position,
    candidates: &[(Entity, Position)],
) -> Option<(Entity, Position)> {
    let orb_floor = orb_pos.z.round();
    candidates
        .iter()
        .copied()
        .filter(|(_, p)| (p.z.round() - orb_floor).abs() < 0.5)
        .min_by(|(_, a), (_, b)| {
            let da = (a.x - orb_pos.x).powi(2) + (a.y - orb_pos.y).powi(2);
            let db = (b.x - orb_pos.x).powi(2) + (b.y - orb_pos.y).powi(2);
            da.total_cmp(&db)
        })
}

pub(crate) fn step_orb_velocity(
    vel: Vec2,
    orb_xy: Vec2,
    target_xy: Option<Vec2>,
    time_alive: f32,
    phase_offset: f32,
    dt: f32,
) -> Vec2 {
    if dt <= 0.0 {
        return vel.clamp_length_max(ORB_MAX_SPEED);
    }

    let next = if let Some(target) = target_xy {
        let dir = (target - orb_xy).normalize_or_zero();
        let perp = Vec2::new(-dir.y, dir.x);
        let sway = (time_alive * 1.9 + phase_offset).sin() * ORB_SWAY_AMP;
        let accel = dir * ORB_HOMING_ACCEL + perp * sway;
        vel + accel * dt
    } else {
        vel * (-1.5 * dt).exp()
    };

    next.clamp_length_max(ORB_MAX_SPEED)
}

fn pick_spawn_position(
    ghost_pos: Position,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    room_topology: &RoomTopology,
    rng: &mut impl RngExt,
) -> Option<Position> {
    let spawn_z = ghost_pos.z.round();
    for _ in 0..24 {
        let angle = rng.random_range(0.0..std::f32::consts::TAU);
        let dist = rng.random_range(1.5..4.5);
        let x = ghost_pos.x + angle.cos() * dist;
        let y = ghost_pos.y + angle.sin() * dist;
        let candidate = Position {
            x,
            y,
            z: spawn_z,
            visual_priority: 0.0,
        };
        let bpos = candidate.to_board_position();
        let Some(idx) = bpos.ndidx_checked(board_topology.map_size) else {
            continue;
        };
        if !board_collision.0[idx].player_free {
            continue;
        }
        // Restrict spawns to indoor rooms (excludes outside and the truck).
        if !room_topology.room_tiles.contains_key(&bpos) {
            continue;
        }
        return Some(candidate);
    }
    None
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn update_miasma_hazard_orbs(
    mut commands: Commands,
    time: Res<Time>,
    mut state: ResMut<MiasmaHazardState>,
    board_topology: Res<BoardTopology>,
    board_collision: Res<BoardCollisionField>,
    room_topology: Res<RoomTopology>,
    q_ghosts: Query<(&GhostSprite, &Position), Without<GhostDeathSignal>>,
    mut q_orbs: Query<
        (Entity, &mut MiasmaHazardOrb, &mut Position),
        (Without<GhostSprite>, Without<PlayerSprite>),
    >,
    q_players: Query<
        (Entity, &Position, &PlayerVitals),
        (
            With<PlayerSprite>,
            Without<Hiding>,
            Without<InTruck>,
            Without<PlayerSpectating>,
            Without<PlayerDisconnected>,
            Without<PlayerInactive>,
            Without<PlayerLeftMission>,
        ),
    >,
    mut ev_hit_net: MessageWriter<ToClients<HazardOrbHitMessage>>,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }

    for cd in state.player_hit_cooldowns.values_mut() {
        *cd -= dt;
    }
    state.player_hit_cooldowns.retain(|_, cd| *cd > 0.0);
    state.spawn_cooldown = (state.spawn_cooldown - dt).max(0.0);

    let candidates: Vec<(Entity, Position)> = q_players
        .iter()
        .filter(|(_, _, vitals)| vitals.health > 0.0)
        .map(|(e, pos, _)| (e, *pos))
        .collect();

    let mut rng = random_seed::rng();

    // --- Spawning ---
    let mut active_count = q_orbs.iter().count();
    let any_hunt = q_ghosts.iter().any(|(ghost, _)| ghost.hunt_target);
    let max_orbs = max_orbs_for_state(any_hunt);

    if active_count < max_orbs && state.spawn_cooldown <= 0.0 {
        for (ghost, ghost_pos) in q_ghosts.iter() {
            let is_hunt = ghost.hunt_target;
            let rage_tension = 10.0 / (ghost.rage_limit - ghost.rage).clamp(10.0, 10_000.0);
            let spawn_allowed = is_hunt
                || ghost.hunt_warning_active
                || rage_tension >= 0.60
                || force_high_agitation_env();

            if !spawn_allowed {
                continue;
            }

            if let Some(spawn_pos) = pick_spawn_position(
                *ghost_pos,
                &board_topology,
                &board_collision,
                &room_topology,
                &mut rng,
            ) {
                commands.spawn((
                    Replicated,
                    MiasmaHazardOrb {
                        velocity: Vec2::ZERO,
                        time_alive: 0.0,
                        max_lifetime: ORB_MAX_LIFETIME_SECS,
                        phase_offset: rng.random_range(0.0..std::f32::consts::TAU),
                    },
                    spawn_pos,
                ));
                active_count += 1;
                info!(
                    "Spawned MiasmaHazardOrb at ({:.1}, {:.1}, {:.0}) active={}/{}",
                    spawn_pos.x, spawn_pos.y, spawn_pos.z, active_count, max_orbs
                );

                let (cd_min, cd_max) = if force_high_agitation_env() {
                    FORCE_AGITATION_COOLDOWN_RANGE
                } else if any_hunt {
                    HUNT_COOLDOWN_RANGE
                } else {
                    PRE_HUNT_COOLDOWN_RANGE
                };
                state.spawn_cooldown = rng.random_range(cd_min..cd_max);
                break;
            }
        }
    }

    // --- Movement, Wall Slide/Bounce & Hit Detection ---
    for (orb_entity, mut orb, mut orb_pos) in q_orbs.iter_mut() {
        orb.time_alive += dt;
        if orb.time_alive >= orb.max_lifetime {
            commands.entity(orb_entity).despawn();
            continue;
        }

        let target = select_nearest_orb_target(*orb_pos, &candidates);
        let target_xy = target.map(|(_, p)| Vec2::new(p.x, p.y));
        let orb_xy = Vec2::new(orb_pos.x, orb_pos.y);

        let mut new_vel = step_orb_velocity(
            orb.velocity,
            orb_xy,
            target_xy,
            orb.time_alive,
            orb.phase_offset,
            dt,
        );

        let next_x = orb_pos.x + new_vel.x * dt;
        let bpos_x = Position {
            x: next_x,
            y: orb_pos.y,
            z: orb_pos.z,
            visual_priority: orb_pos.visual_priority,
        }
        .to_board_position();
        let x_free = bpos_x
            .ndidx_checked(board_topology.map_size)
            .is_some_and(|idx| board_collision.0[idx].player_free);
        if x_free {
            orb_pos.x = next_x;
        } else {
            new_vel.x *= -0.4;
        }

        let next_y = orb_pos.y + new_vel.y * dt;
        let bpos_y = Position {
            x: orb_pos.x,
            y: next_y,
            z: orb_pos.z,
            visual_priority: orb_pos.visual_priority,
        }
        .to_board_position();
        let y_free = bpos_y
            .ndidx_checked(board_topology.map_size)
            .is_some_and(|idx| board_collision.0[idx].player_free);
        if y_free {
            orb_pos.y = next_y;
        } else {
            new_vel.y *= -0.4;
        }

        orb.velocity = new_vel;

        if orb.time_alive >= ORB_GRACE_SECS {
            let orb_floor = orb_pos.z.round();
            let hit_player = candidates.iter().find_map(|&(player_entity, player_pos)| {
                if (player_pos.z.round() - orb_floor).abs() >= 0.5 {
                    return None;
                }
                if state.player_hit_cooldowns.contains_key(&player_entity) {
                    return None;
                }
                let dx = player_pos.x - orb_pos.x;
                let dy = player_pos.y - orb_pos.y;
                if dx * dx + dy * dy < ORB_HIT_RADIUS * ORB_HIT_RADIUS {
                    Some(player_entity)
                } else {
                    None
                }
            });

            if let Some(player_entity) = hit_player {
                state
                    .player_hit_cooldowns
                    .insert(player_entity, PLAYER_HIT_COOLDOWN_SECS);
                orb.time_alive = orb.max_lifetime;
                commands.entity(orb_entity).despawn();
                info!(
                    "MiasmaHazardOrb hit player {:?} for {:.1} dmg",
                    player_entity, ORB_HIT_DAMAGE
                );

                ev_hit_net.write(ToClients {
                    mode: SendMode::Broadcast,
                    message: HazardOrbHitMessage {
                        target: player_entity,
                        damage: ORB_HIT_DAMAGE,
                    },
                });
            }
        }
    }
}

fn reset_miasma_hazard_state(mut state: ResMut<MiasmaHazardState>) {
    *state = MiasmaHazardState::default();
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<MiasmaHazardState>();
    app.add_systems(
        Update,
        update_miasma_hazard_orbs
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(SimulationState::Ready)),
    );
    app.add_systems(
        OnEnter(SimulationState::TearingDown),
        reset_miasma_hazard_state,
    );
    app.add_systems(OnExit(UIContextState::InGame), reset_miasma_hazard_state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_orbs_for_state_returns_expected_caps() {
        assert_eq!(max_orbs_for_state(false), 2);
        assert_eq!(max_orbs_for_state(true), 3);
    }

    #[test]
    fn select_nearest_orb_target_ignores_different_floors() {
        let orb_pos = Position {
            x: 5.0,
            y: 5.0,
            z: 0.0,
            visual_priority: 0.0,
        };
        let up_floor = Entity::from_bits(1);
        let same_floor_far = Entity::from_bits(2);
        let same_floor_near = Entity::from_bits(3);

        let candidates = vec![
            (
                up_floor,
                Position {
                    x: 5.0,
                    y: 5.0,
                    z: 1.0,
                    visual_priority: 0.0,
                },
            ),
            (
                same_floor_far,
                Position {
                    x: 10.0,
                    y: 10.0,
                    z: 0.1,
                    visual_priority: 0.0,
                },
            ),
            (
                same_floor_near,
                Position {
                    x: 6.0,
                    y: 5.5,
                    z: -0.2,
                    visual_priority: 0.0,
                },
            ),
        ];

        let selected = select_nearest_orb_target(orb_pos, &candidates);
        assert_eq!(selected.map(|(e, _)| e), Some(same_floor_near));

        let only_other_floor = vec![(
            up_floor,
            Position {
                x: 5.0,
                y: 5.0,
                z: 1.0,
                visual_priority: 0.0,
            },
        )];
        assert!(select_nearest_orb_target(orb_pos, &only_other_floor).is_none());
    }

    #[test]
    fn step_orb_velocity_clamps_speed_to_max() {
        let mut vel = Vec2::new(0.8, 0.2);
        for i in 0..60 {
            vel = step_orb_velocity(
                vel,
                Vec2::ZERO,
                Some(Vec2::new(10.0, 4.0)),
                i as f32 * 0.1,
                0.5,
                0.1,
            );
            assert!(
                vel.length() <= ORB_MAX_SPEED + 1e-5,
                "speed {} exceeded {}",
                vel.length(),
                ORB_MAX_SPEED
            );
        }

        let damped = step_orb_velocity(vel, Vec2::ZERO, None, 1.0, 0.0, 0.5);
        assert!(damped.length() < vel.length());
    }
}
