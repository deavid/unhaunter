use bevy::prelude::*;
use bevy_replicon::prelude::{SendMode, ToClients};
use std::collections::HashMap;
use unbehavior_core::behavior::{Behavior, Interactive};
use unbehavior_core::components::RoomStateDelta;
use unbehavior_core::state::TileState;
use unboard_core::resources::board_topology::BoardCollisionField;
use unfog_core::components::MiasmaSource;
use uninteraction_core::events::{InteractionExecutionType, RoomStateSyncEvent};
use unmission_core::types::SimulationState;
use unreplicon_core::messages::{GhostSoundFieldBroadcast, ReplicatedSoundEvent};
use unreplicon_core::ownership::OwnerId;
use unreplicon_core::resources::AuthorityRole;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::orientation::Orientation;
use unspatial_core::position::Position;

use crate::systems::interactivestuff::InteractiveStuff;

/// Aligned doorway flow speed (tiles/s-equivalent gust metric) required to slam an open door shut.
/// Tuned so calm ambient drift (`agitation <= 0.35`, `repel <= 0.5`, `dir <= 0.5`) stays below
/// even the creak band, while high agitation (`>= 0.85`) or active hunts reliably slam aligned doors.
pub(crate) const SLAM_THRESHOLD: f32 = 1.4;
pub(crate) const CREAK_THRESHOLD: f32 = 0.5 * SLAM_THRESHOLD;
pub(crate) const SLAM_COOLDOWN_SECS: f64 = 8.0;
pub(crate) const CREAK_COOLDOWN_SECS: f64 = 12.0;

const DOOR_SLAM_SFX: &str = "sounds/door-close.ogg";
const DOOR_CREAK_SFX: &str = "sounds/door_creak_slow.ogg";
const CALM_AGITATION_FLOOR: f32 = 0.35;
const AGITATION_GUST_SCALE: f32 = 4.0;
const CHECK_INTERVAL_SECS: f32 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DoorGustAction {
    None,
    Creak,
    Slam,
}

#[derive(Resource, Debug, Default)]
pub(crate) struct DoorSlamState {
    last_slam: HashMap<Entity, f64>,
    last_creak: HashMap<Entity, f64>,
    check_accum: f32,
}

impl DoorSlamState {
    pub(crate) fn can_slam(&self, entity: Entity, now: f64) -> bool {
        self.last_slam
            .get(&entity)
            .is_none_or(|&t| now - t >= SLAM_COOLDOWN_SECS)
    }

    pub(crate) fn can_creak(&self, entity: Entity, now: f64) -> bool {
        let slam_ok = self.can_slam(entity, now);
        let creak_ok = self
            .last_creak
            .get(&entity)
            .is_none_or(|&t| now - t >= CREAK_COOLDOWN_SECS);
        slam_ok && creak_ok
    }

    pub(crate) fn record_slam(&mut self, entity: Entity, now: f64) {
        self.last_slam.insert(entity, now);
    }

    pub(crate) fn record_creak(&mut self, entity: Entity, now: f64) {
        self.last_creak.insert(entity, now);
    }

    fn reset(&mut self) {
        self.last_slam.clear();
        self.last_creak.clear();
        self.check_accum = 0.0;
    }
}

/// Computes the aggregate doorway gust vector at `door_pos` from same-floor `MiasmaSource` entities.
/// Law 6 clean: reads only generic `MiasmaSource` properties, never ghost-specific state.
pub(crate) fn compute_doorway_flow(
    door_pos: &Position,
    sources: &[(&Position, &MiasmaSource)],
) -> Vec2 {
    let door_z = door_pos.to_board_position().z;
    let door_xy = Vec2::new(door_pos.x, door_pos.y);
    let mut flow = Vec2::ZERO;

    for (src_pos, src) in sources {
        if src_pos.to_board_position().z != door_z {
            continue;
        }
        let delta = door_xy - Vec2::new(src_pos.x, src_pos.y);
        let dist = delta.length();
        let radial_dir = if dist > 1e-4 {
            delta / dist
        } else {
            Vec2::ZERO
        };

        if src.directional_radius > 0.0 && dist <= src.directional_radius {
            let w = 1.0 - dist / src.directional_radius;
            flow += src.directional_push * w;
        }
        if src.repel_radius > 0.0 && dist <= src.repel_radius {
            let w = 1.0 - dist / src.repel_radius;
            flow += radial_dir * src.repel_strength * w;
        }
        if src.agitation_radius > 0.0
            && src.agitation > CALM_AGITATION_FLOOR
            && dist <= src.agitation_radius
        {
            let w = 1.0 - dist / src.agitation_radius;
            let ag_norm = ((src.agitation - CALM_AGITATION_FLOOR) / (1.0 - CALM_AGITATION_FLOOR))
                .clamp(0.0, 1.0);
            flow += radial_dir * (ag_norm * AGITATION_GUST_SCALE) * w;
        }
    }

    flow
}

/// Resolves the 2D unit normal perpendicular to the closed door plane.
pub(crate) fn compute_door_normal(
    orientation: Orientation,
    door_bpos: &BoardPosition,
    collision: Option<&BoardCollisionField>,
    flow: Vec2,
) -> Vec2 {
    match orientation {
        Orientation::XAxis => Vec2::Y,
        Orientation::YAxis => Vec2::X,
        Orientation::Both | Orientation::None => {
            if let Some(bcf) = collision {
                let (dx, dy, dz) = bcf.0.dim();
                let is_blocked = |x: i64, y: i64| -> bool {
                    x >= 0
                        && y >= 0
                        && door_bpos.z >= 0
                        && (x as usize) < dx
                        && (y as usize) < dy
                        && (door_bpos.z as usize) < dz
                        && !bcf.0[[x as usize, y as usize, door_bpos.z as usize]].player_free
                };
                let wall_x = is_blocked(door_bpos.x - 1, door_bpos.y)
                    && is_blocked(door_bpos.x + 1, door_bpos.y);
                let wall_y = is_blocked(door_bpos.x, door_bpos.y - 1)
                    && is_blocked(door_bpos.x, door_bpos.y + 1);
                if wall_x && !wall_y {
                    return Vec2::Y;
                }
                if wall_y && !wall_x {
                    return Vec2::X;
                }
            }
            flow.normalize_or_zero()
        }
    }
}

pub(crate) fn aligned_door_gust_speed(flow: Vec2, door_normal: Vec2) -> f32 {
    flow.length() * flow.normalize_or_zero().dot(door_normal).abs()
}

pub(crate) fn classify_door_gust(aligned_speed: f32) -> DoorGustAction {
    if aligned_speed >= SLAM_THRESHOLD {
        DoorGustAction::Slam
    } else if aligned_speed >= CREAK_THRESHOLD {
        DoorGustAction::Creak
    } else {
        DoorGustAction::None
    }
}

fn reset_door_slam_state(mut state: ResMut<DoorSlamState>) {
    state.reset();
}

#[allow(clippy::too_many_arguments)]
fn miasma_velocity_door_slams(
    time: Res<Time>,
    mut state: ResMut<DoorSlamState>,
    mut interactive_stuff: InteractiveStuff,
    collision: Option<Res<BoardCollisionField>>,
    q_sources: Query<(&Position, &MiasmaSource)>,
    q_doors: Query<(
        Entity,
        &Behavior,
        &Position,
        Option<&Interactive>,
        Option<&RoomStateDelta>,
    )>,
    mut ev_room_sync: MessageWriter<RoomStateSyncEvent>,
    mut ev_replicated_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
    mut ev_sound_field: MessageWriter<ToClients<GhostSoundFieldBroadcast>>,
) {
    state.check_accum += time.delta_secs();
    if state.check_accum < CHECK_INTERVAL_SECS {
        return;
    }
    state.check_accum = 0.0;

    let sources: Vec<(&Position, &MiasmaSource)> = q_sources.iter().collect();
    if sources.is_empty() {
        return;
    }

    let now = time.elapsed_secs_f64();
    let mut slammed_any = false;

    for (entity, behavior, pos, interactive, room_state) in q_doors.iter() {
        if !behavior.p.is_door || interactive.is_none() || behavior.state() != TileState::Open {
            continue;
        }

        let flow = compute_doorway_flow(pos, &sources);
        if flow.length_squared() < 1e-4 {
            continue;
        }
        let door_bpos = pos.to_board_position();
        let door_normal = compute_door_normal(
            behavior.cfg().orientation,
            &door_bpos,
            collision.as_deref(),
            flow,
        );
        let aligned = aligned_door_gust_speed(flow, door_normal);
        match classify_door_gust(aligned) {
            DoorGustAction::Slam if state.can_slam(entity, now) => {
                let outcome = interactive_stuff.execute_interaction(
                    entity,
                    pos,
                    behavior,
                    interactive,
                    room_state,
                    InteractionExecutionType::ChangeState,
                    None,
                );
                if outcome.changed {
                    state.record_slam(entity, now);
                    slammed_any = true;
                    info!(
                        "MIASMA_DOOR_SLAM: entity={:?} bpos={:?} aligned_speed={:.2} flow={:?}",
                        entity, door_bpos, aligned, flow
                    );
                    ev_replicated_sound.write(ToClients {
                        mode: SendMode::Broadcast,
                        message: ReplicatedSoundEvent {
                            sound_file: DOOR_SLAM_SFX.to_string(),
                            volume: 1.0,
                            position: Some([pos.x, pos.y, pos.z]),
                            triggerer: OwnerId::Client(Entity::PLACEHOLDER),
                            zone: None,
                        },
                    });
                    ev_sound_field.write(ToClients {
                        mode: SendMode::Broadcast,
                        message: GhostSoundFieldBroadcast {
                            position: [pos.x, pos.y, pos.z],
                        },
                    });
                }
            }
            DoorGustAction::Creak if state.can_creak(entity, now) => {
                state.record_creak(entity, now);
                info!(
                    "MIASMA_DOOR_CREAK: entity={:?} bpos={:?} aligned_speed={:.2} flow={:?}",
                    entity, door_bpos, aligned, flow
                );
                ev_replicated_sound.write(ToClients {
                    mode: SendMode::Broadcast,
                    message: ReplicatedSoundEvent {
                        sound_file: DOOR_CREAK_SFX.to_string(),
                        volume: 0.55,
                        position: Some([pos.x, pos.y, pos.z]),
                        triggerer: OwnerId::Client(Entity::PLACEHOLDER),
                        zone: None,
                    },
                });
            }
            _ => {}
        }
    }

    if slammed_any {
        ev_room_sync.write(RoomStateSyncEvent);
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<DoorSlamState>()
        .add_systems(OnEnter(SimulationState::TearingDown), reset_door_slam_state)
        .add_systems(
            Update,
            miasma_velocity_door_slams
                .run_if(resource_exists::<AuthorityRole>)
                .run_if(in_state(SimulationState::Ready)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calm_ambient_drift_never_slams_or_creaks() {
        let door_pos = Position::new_i64(10, 10, 0);
        let src_pos = Position::new_i64(10, 8, 0);
        let calm = MiasmaSource {
            emission_rate: 200.0,
            repel_strength: 0.5,
            repel_radius: 5.0,
            directional_push: Vec2::new(0.0, 0.5),
            directional_radius: 8.0,
            attract_strength: 0.01,
            attract_min_radius: 15.0,
            agitation: 0.15,
            agitation_radius: 14.0,
        };
        let flow = compute_doorway_flow(&door_pos, &[(&src_pos, &calm)]);
        let normal = compute_door_normal(
            Orientation::XAxis,
            &door_pos.to_board_position(),
            None,
            flow,
        );
        let aligned = aligned_door_gust_speed(flow, normal);
        assert_eq!(
            classify_door_gust(aligned),
            DoorGustAction::None,
            "calm drift should not trigger creak or slam (aligned={aligned})"
        );
    }

    #[test]
    fn high_agitation_gust_slams_aligned_door_and_ignores_perpendicular() {
        let door_pos = Position::new_i64(10, 14, 0);
        let src_pos = Position::new_i64(10, 10, 0);
        let agitated = MiasmaSource {
            emission_rate: 200.0,
            repel_strength: 0.5,
            repel_radius: 5.0,
            directional_push: Vec2::new(0.0, 0.5),
            directional_radius: 8.0,
            attract_strength: 0.01,
            attract_min_radius: 15.0,
            agitation: 0.85,
            agitation_radius: 14.0,
        };
        let flow = compute_doorway_flow(&door_pos, &[(&src_pos, &agitated)]);
        let aligned_n = Vec2::Y;
        let perp_n = Vec2::X;
        assert_eq!(
            classify_door_gust(aligned_door_gust_speed(flow, aligned_n)),
            DoorGustAction::Slam
        );
        assert_eq!(
            classify_door_gust(aligned_door_gust_speed(flow, perp_n)),
            DoorGustAction::None
        );
    }

    #[test]
    fn creak_band_and_cooldowns_behave_correctly() {
        assert_eq!(
            classify_door_gust(CREAK_THRESHOLD + 0.05),
            DoorGustAction::Creak
        );
        assert_eq!(
            classify_door_gust(SLAM_THRESHOLD + 0.05),
            DoorGustAction::Slam
        );

        let mut state = DoorSlamState::default();
        let door = Entity::from_bits(42);
        assert!(state.can_slam(door, 10.0));
        assert!(state.can_creak(door, 10.0));

        state.record_slam(door, 10.0);
        assert!(!state.can_slam(door, 14.0));
        assert!(!state.can_creak(door, 14.0));
        assert!(state.can_slam(door, 18.0));

        state.record_creak(door, 20.0);
        assert!(!state.can_creak(door, 25.0));
        assert!(state.can_creak(door, 32.0));
        // Creak does not block a real slam.
        assert!(state.can_slam(door, 21.0));
    }
}
