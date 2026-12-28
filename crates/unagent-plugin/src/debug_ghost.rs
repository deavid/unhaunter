use crate::http_bridge::AgentCommandQueues;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::OnceLock;
use unbehavior_core::behavior::Behavior;
use unboard_core::resources::roomdb::RoomTopology;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use unfog_core::components::MiasmaSource;
use ungear_core::components::{
    core::StatusText, deployedgear::DeployedGear, playergear::PlayerGear,
};
use ungear_core::types::gear::kind::GearKind;
use unghost_core::components::logic::{
    ghost_breach::GhostBreach, ghost_influence::GhostInfluence, ghost_sprite::GhostSprite,
};
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use unplayer_core::components::{Hiding, PlayerSpectating, PlayerSprite};
use unreplicon_core::{identity::generate_deterministic_name, resources::AuthorityRole};
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unvitals_core::components::{PlayerVitals, Stamina};

/// Authoritative server-only debug telemetry snapshot for ghosts, haunted objects, deployed gear, and players.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub(crate) struct DebugGhostSnapshot {
    pub(crate) available: bool,
    pub(crate) timestamp_secs: f64,
    pub(crate) difficulty: Option<String>,
    pub(crate) ghosts: Vec<DebugGhostEntry>,
    pub(crate) haunted_objects: Vec<DebugHauntedObject>,
    pub(crate) players: Vec<DebugPlayerEntry>,
    #[serde(default)]
    pub(crate) deployed_gear: Vec<DebugDeployedGear>,
    #[serde(default)]
    pub(crate) evidences_found: Vec<String>,
    #[serde(default)]
    pub(crate) evidences_missing: Vec<String>,
    #[serde(default)]
    pub(crate) ghost_guess: Option<String>,
}

/// Authoritative deployed gear telemetry entry (floor-placed sensors/tools).
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub(crate) struct DebugDeployedGear {
    pub(crate) kind: String,
    pub(crate) is_on: Option<bool>,
    pub(crate) position: [f32; 3],
    pub(crate) board_pos: [i64; 3],
    pub(crate) room: Option<String>,
    pub(crate) status_text: Option<String>,
}

/// Authoritative ghost telemetry entry for debugging and playtest verification.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub(crate) struct DebugGhostEntry {
    pub(crate) class: String,
    pub(crate) position: [f32; 3],
    pub(crate) board_pos: [i64; 3],
    pub(crate) room: Option<String>,
    pub(crate) breach_pos: [f32; 3],
    pub(crate) target_point: Option<[f32; 3]>,
    pub(crate) rage: f32,
    pub(crate) rage_limit: f32,
    pub(crate) rage_limit_multiplier: f32,
    pub(crate) agitation: f32,
    pub(crate) hunting: f32,
    pub(crate) hunt_target: bool,
    pub(crate) hunt_warning_active: bool,
    pub(crate) pre_warning_timer: f32,
    pub(crate) hunt_count: u32,
    pub(crate) calm_time_secs: f32,
}

/// Authoritative haunted-object telemetry entry (`GhostInfluence` + position/room).
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub(crate) struct DebugHauntedObject {
    pub(crate) entity_bits: u64,
    pub(crate) name: Option<String>,
    pub(crate) position: [f32; 3],
    pub(crate) board_pos: [i64; 3],
    pub(crate) room: Option<String>,
    pub(crate) influence_type: String,
    pub(crate) charge: f32,
}

/// Authoritative player telemetry entry with vitals, stamina, gear, status flags, and distance to nearest ghost.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub(crate) struct DebugPlayerEntry {
    pub(crate) name: String,
    pub(crate) position: [f32; 3],
    pub(crate) board_pos: [i64; 3],
    pub(crate) room: Option<String>,
    pub(crate) in_truck: bool,
    pub(crate) hiding: bool,
    pub(crate) spectating: bool,
    pub(crate) health: f32,
    pub(crate) sanity: f32,
    pub(crate) dist_to_ghost: Option<f32>,
    #[serde(default)]
    pub(crate) running: bool,
    #[serde(default)]
    pub(crate) stamina: f32,
    #[serde(default)]
    pub(crate) active_gear: Option<String>,
    #[serde(default)]
    pub(crate) active_gear_on: Option<bool>,
    #[serde(default)]
    pub(crate) belt_gear: Vec<String>,
}

#[derive(SystemParam)]
pub(crate) struct DebugGhostParams<'w, 's> {
    real_time: Res<'w, Time<Real>>,
    authority_role: Option<Res<'w, AuthorityRole>>,
    difficulty: Option<Res<'w, CurrentDifficulty>>,
    room_topology: Option<Res<'w, RoomTopology>>,
    q_ghosts: Query<
        'w,
        's,
        (
            &'static Position,
            &'static GhostSprite,
            Option<&'static MiasmaSource>,
        ),
    >,
    q_breach_positions: Query<'w, 's, &'static Position, With<GhostBreach>>,
    q_haunted_objects: Query<
        'w,
        's,
        (
            Entity,
            &'static Position,
            &'static GhostInfluence,
            Option<&'static Behavior>,
            Option<&'static Name>,
        ),
    >,
    q_players: Query<
        'w,
        's,
        (
            &'static Position,
            &'static PlayerSprite,
            Option<&'static PlayerVitals>,
            Option<&'static Stamina>,
            Option<&'static PlayerGear>,
            Option<&'static InTruck>,
            Option<&'static Hiding>,
            Option<&'static PlayerSpectating>,
        ),
    >,
    q_gear: Query<
        'w,
        's,
        (
            Option<&'static GearKind>,
            Option<&'static Toggleable>,
            Option<&'static StatusText>,
        ),
    >,
    q_deployed_gear: Query<
        'w,
        's,
        (
            &'static Position,
            Option<&'static GearKind>,
            Option<&'static Toggleable>,
            Option<&'static StatusText>,
        ),
        With<DeployedGear>,
    >,
    q_ghost_guess: Query<'w, 's, &'static GhostGuess>,
}

fn match_telemetry_file_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        std::env::var("MATCH_TELEMETRY_FILE")
            .ok()
            .filter(|s| !s.is_empty())
    })
    .as_deref()
}

const MATCH_TELEMETRY_MAX_BYTES: u64 = 128 * 1024 * 1024;
const MATCH_TELEMETRY_QUEUE_CAP: usize = 64;

struct TelemetryWriter {
    tx: Option<crossbeam_channel::Sender<String>>,
    disabled: bool,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TelemetryWriter {
    fn spawn(path: String, max_bytes: u64) -> Self {
        let (tx, rx) = crossbeam_channel::bounded::<String>(MATCH_TELEMETRY_QUEUE_CAP);
        let thread_path = path.clone();
        match std::thread::Builder::new()
            .name("match-telemetry-writer".to_string())
            .spawn(move || {
                if let Some(parent) = std::path::Path::new(&thread_path).parent()
                    && !parent.as_os_str().is_empty()
                    && let Err(e) = std::fs::create_dir_all(parent)
                {
                    warn!(
                        "MATCH_TELEMETRY_FILE create_dir_all failed ({thread_path}): {e}; disabling telemetry writer"
                    );
                    return;
                }
                let mut file = match OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&thread_path)
                {
                    Ok(f) => f,
                    Err(e) => {
                        warn!(
                            "MATCH_TELEMETRY_FILE open failed ({thread_path}): {e}; disabling telemetry writer"
                        );
                        return;
                    }
                };
                let mut bytes_written = file.metadata().map(|m| m.len()).unwrap_or(0);

                while let Ok(line) = rx.recv() {
                    let needed = line.len() as u64 + 1;
                    if bytes_written.saturating_add(needed) > max_bytes {
                        warn!(
                            "MATCH_TELEMETRY_FILE reached size cap ({max_bytes} bytes); stopping telemetry writes"
                        );
                        break;
                    }
                    if let Err(e) = writeln!(file, "{line}") {
                        warn!(
                            "MATCH_TELEMETRY_FILE write failed ({thread_path}): {e}; disabling telemetry writer"
                        );
                        break;
                    }
                    bytes_written = bytes_written.saturating_add(needed);
                    if rx.is_empty() {
                        let _ = file.flush();
                    }
                }
                let _ = file.flush();
            }) {
            Ok(handle) => Self {
                tx: Some(tx),
                disabled: false,
                handle: Some(handle),
            },
            Err(e) => {
                warn!("MATCH_TELEMETRY_FILE writer thread spawn failed ({path}): {e}; disabling telemetry writer");
                Self {
                    tx: None,
                    disabled: true,
                    handle: None,
                }
            }
        }
    }

    fn try_send(&mut self, line: String) -> bool {
        if self.disabled {
            return false;
        }
        let Some(ref tx) = self.tx else {
            self.disabled = true;
            return false;
        };
        match tx.try_send(line) {
            Ok(()) => true,
            Err(crossbeam_channel::TrySendError::Full(_)) => false,
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                self.disabled = true;
                self.tx = None;
                false
            }
        }
    }

    #[cfg(test)]
    fn finish(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for TelemetryWriter {
    fn drop(&mut self) {
        self.tx.take();
        let _ = self.handle.take();
    }
}

#[derive(Default)]
pub(crate) struct MatchTelemetryRecorder {
    last_sample_secs: Option<f64>,
    writer: Option<TelemetryWriter>,
    disabled: bool,
}

/// Opt-in 4 Hz authoritative match telemetry recorder (`MATCH_TELEMETRY_FILE`).
/// Captures all human and bot players, ghost/breach state, deployed gear, and journal progress
/// to JSONL for post-match playstyle analysis on a dedicated bounded writer thread.
pub(crate) fn record_match_telemetry(
    mut recorder: Local<MatchTelemetryRecorder>,
    p: DebugGhostParams,
) {
    const SAMPLE_INTERVAL_SECS: f64 = 0.25;
    if recorder.disabled {
        return;
    }
    let Some(path) = match_telemetry_file_path() else {
        return;
    };
    if p.authority_role.is_none() || p.q_players.is_empty() {
        return;
    }
    let now = p.real_time.elapsed_secs_f64();
    if recorder
        .last_sample_secs
        .is_some_and(|prev| now - prev < SAMPLE_INTERVAL_SECS)
    {
        return;
    }
    recorder.last_sample_secs = Some(now);

    let writer = recorder
        .writer
        .get_or_insert_with(|| TelemetryWriter::spawn(path.to_string(), MATCH_TELEMETRY_MAX_BYTES));
    if writer.disabled {
        recorder.disabled = true;
        return;
    }

    let snapshot = build_debug_ghost_snapshot(&p);
    if let Ok(line) = serde_json::to_string(&snapshot) {
        writer.try_send(line);
        if writer.disabled {
            recorder.disabled = true;
        }
    }
}

pub(crate) fn handle_debug_ghost_requests(
    mut queues: ResMut<AgentCommandQueues>,
    p: DebugGhostParams,
) {
    while let Some(reply) = queues.debug_ghost.pop_front() {
        let snapshot = build_debug_ghost_snapshot(&p);
        let _ = reply.send(snapshot);
    }
}

fn build_debug_ghost_snapshot(p: &DebugGhostParams) -> DebugGhostSnapshot {
    let timestamp_secs = p.real_time.elapsed_secs_f64();
    if p.authority_role.is_none() {
        return DebugGhostSnapshot {
            available: false,
            timestamp_secs,
            ..Default::default()
        };
    }

    let difficulty = p.difficulty.as_ref().map(|d| d.0.to_string());
    let room_of = |pos: &Position| -> ([i64; 3], Option<String>) {
        let bpos = pos.to_board_position();
        let room = p
            .room_topology
            .as_ref()
            .and_then(|rt| rt.room_tiles.get(&bpos).cloned());
        ([bpos.x, bpos.y, bpos.z], room)
    };

    let mut ghost_positions = Vec::new();
    let mut ghosts = Vec::new();
    for (pos, ghost, miasma) in p.q_ghosts.iter() {
        ghost_positions.push(*pos);
        let (board_pos, room) = room_of(pos);
        let breach_pos = ghost
            .breach_id
            .and_then(|eid| p.q_breach_positions.get(eid).ok())
            .map(|bp| [bp.x, bp.y, bp.z])
            .unwrap_or_else(|| {
                let sp = ghost.spawn_point.to_position();
                [sp.x, sp.y, sp.z]
            });

        let agitation = miasma
            .map(|m| m.agitation)
            .unwrap_or_else(|| compute_agitation_fallback(ghost));

        ghosts.push(DebugGhostEntry {
            class: ghost.class.name().to_string(),
            position: [pos.x, pos.y, pos.z],
            board_pos,
            room,
            breach_pos,
            target_point: ghost.target_point.map(|tp| [tp.x, tp.y, tp.z]),
            rage: ghost.rage,
            rage_limit: ghost.rage_limit,
            rage_limit_multiplier: ghost.rage_limit_multiplier,
            agitation,
            hunting: ghost.hunting,
            hunt_target: ghost.hunt_target,
            hunt_warning_active: ghost.hunt_warning_active,
            pre_warning_timer: ghost.pre_warning_timer,
            hunt_count: ghost.hunt_count,
            calm_time_secs: ghost.calm_time_secs,
        });
    }

    let mut haunted_objects = Vec::new();
    for (entity, pos, influence, behavior, name_comp) in p.q_haunted_objects.iter() {
        let (board_pos, room) = room_of(pos);
        let name = behavior
            .and_then(|b| {
                if !b.p.object.name.is_empty() {
                    Some(b.p.object.name.clone())
                } else {
                    None
                }
            })
            .or_else(|| name_comp.map(|n| n.as_str().to_string()));

        haunted_objects.push(DebugHauntedObject {
            entity_bits: entity.to_bits(),
            name,
            position: [pos.x, pos.y, pos.z],
            board_pos,
            room,
            influence_type: format!("{:?}", influence.influence_type),
            charge: influence.charge_value,
        });
    }

    let mut players = Vec::new();
    for (pos, player, vitals, stamina, gear, in_truck, hiding, spectating) in p.q_players.iter() {
        let (board_pos, room) = room_of(pos);
        let name = if player.id.is_nil() {
            format!("player_{}", player.network_id.0)
        } else {
            generate_deterministic_name(player.id)
        };
        let dist_to_ghost = ghost_positions
            .iter()
            .map(|gp| pos.distance(gp))
            .min_by(f32::total_cmp);

        let (active_gear, active_gear_on) = gear
            .and_then(|g| g.resolved_active_hand())
            .and_then(|e| p.q_gear.get(e).ok())
            .map(|(gk, toggle, _)| {
                (
                    gk.map(|k| format!("{:?}", k)),
                    toggle.map(|t| t.is_on),
                )
            })
            .unwrap_or((None, None));

        let belt_gear = gear
            .map(|g| {
                g.belt
                    .iter()
                    .flatten()
                    .filter_map(|&e| {
                        p.q_gear
                            .get(e)
                            .ok()
                            .and_then(|(gk, _, _)| gk.map(|k| format!("{:?}", k)))
                    })
                    .collect()
            })
            .unwrap_or_default();

        players.push(DebugPlayerEntry {
            name,
            position: [pos.x, pos.y, pos.z],
            board_pos,
            room,
            in_truck: in_truck.is_some(),
            hiding: hiding.is_some(),
            spectating: spectating.is_some(),
            health: vitals.map_or(0.0, |v| v.health),
            sanity: vitals.map_or(0.0, |v| v.sanity),
            dist_to_ghost,
            running: stamina.is_some_and(|s| s.running),
            stamina: stamina.map_or(100.0, |s| s.current),
            active_gear,
            active_gear_on,
            belt_gear,
        });
    }

    let mut deployed_gear = Vec::new();
    for (pos, gk, toggle, st) in p.q_deployed_gear.iter() {
        let (board_pos, room) = room_of(pos);
        deployed_gear.push(DebugDeployedGear {
            kind: gk.map(|k| format!("{:?}", k)).unwrap_or_else(|| "Unknown".to_string()),
            is_on: toggle.map(|t| t.is_on),
            position: [pos.x, pos.y, pos.z],
            board_pos,
            room,
            status_text: st.and_then(|s| (!s.0.is_empty()).then(|| s.0.clone())),
        });
    }

    let (evidences_found, evidences_missing, ghost_guess) = p
        .q_ghost_guess
        .iter()
        .next()
        .map(|guess| {
            let mut found: Vec<String> = guess
                .evidences_found
                .iter()
                .map(|e| e.name().to_string())
                .collect();
            found.sort();
            let mut missing: Vec<String> = guess
                .evidences_missing
                .iter()
                .map(|e| e.name().to_string())
                .collect();
            missing.sort();
            let g = guess.ghost_type.map(|gt| gt.name().to_string());
            (found, missing, g)
        })
        .unwrap_or_default();

    DebugGhostSnapshot {
        available: true,
        timestamp_secs,
        difficulty,
        ghosts,
        haunted_objects,
        players,
        deployed_gear,
        evidences_found,
        evidences_missing,
        ghost_guess,
    }
}

fn compute_agitation_fallback(ghost: &GhostSprite) -> f32 {
    let rage_tension = 10.0 / (ghost.rage_limit - ghost.rage).clamp(10.0, 10_000.0);
    if ghost.hunt_target {
        1.0
    } else if ghost.hunt_warning_active {
        ghost.hunt_warning_intensity.max(rage_tension).clamp(0.5, 1.0)
    } else if ghost.pre_warning_timer > 0.0 {
        rage_tension.max(0.75)
    } else {
        rage_tension.clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[test]
    fn debug_ghost_snapshot_roundtrip_serialization() {
        let snapshot = DebugGhostSnapshot {
            available: true,
            timestamp_secs: 42.5,
            difficulty: Some("standard-challenge".to_string()),
            ghosts: vec![DebugGhostEntry {
                class: "Bean Sidhe".to_string(),
                position: [10.0, 12.0, 0.0],
                board_pos: [10, 12, 0],
                room: Some("Kitchen".to_string()),
                breach_pos: [11.0, 12.0, 0.0],
                target_point: Some([14.0, 13.0, 0.0]),
                rage: 55.0,
                rage_limit: 100.0,
                rage_limit_multiplier: 1.2,
                agitation: 0.22,
                hunting: 0.0,
                hunt_target: false,
                hunt_warning_active: true,
                pre_warning_timer: 0.0,
                hunt_count: 1,
                calm_time_secs: 0.0,
            }],
            haunted_objects: vec![DebugHauntedObject {
                entity_bits: 999,
                name: Some("Kettle".to_string()),
                position: [9.0, 11.0, 0.0],
                board_pos: [9, 11, 0],
                room: Some("Kitchen".to_string()),
                influence_type: "Attractive".to_string(),
                charge: 0.85,
            }],
            players: vec![DebugPlayerEntry {
                name: "B.D.Smith-Jones".to_string(),
                position: [5.0, 6.0, 0.0],
                board_pos: [5, 6, 0],
                room: Some("Hallway".to_string()),
                in_truck: false,
                hiding: false,
                spectating: false,
                health: 95.0,
                sanity: 72.5,
                dist_to_ghost: Some(7.81),
                running: true,
                stamina: 64.0,
                active_gear: Some("Thermometer".to_string()),
                active_gear_on: Some(true),
                belt_gear: vec!["Flashlight".to_string(), "Thermometer".to_string()],
            }],
            deployed_gear: vec![DebugDeployedGear {
                kind: "GeigerCounter".to_string(),
                is_on: Some(true),
                position: [11.0, 12.0, 0.0],
                board_pos: [11, 12, 0],
                room: Some("Kitchen".to_string()),
                status_text: Some("520 cpm".to_string()),
            }],
            evidences_found: vec!["500+ cpm".to_string()],
            evidences_missing: vec![],
            ghost_guess: Some("Bean Sidhe".to_string()),
        };

        let value = serde_json::to_value(&snapshot).expect("serialize DebugGhostSnapshot");
        assert_eq!(value["available"], true);
        assert_eq!(value["difficulty"], "standard-challenge");
        assert_eq!(value["ghosts"][0]["class"], "Bean Sidhe");
        assert_eq!(value["haunted_objects"][0]["influence_type"], "Attractive");
        assert_eq!(value["players"][0]["health"], 95.0);

        let decoded: DebugGhostSnapshot =
            serde_json::from_value(value).expect("deserialize DebugGhostSnapshot");
        assert_eq!(decoded, snapshot);
    }

    #[test]
    fn non_authority_returns_unavailable_snapshot_without_panicking() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<AgentCommandQueues>()
            .add_systems(Update, handle_debug_ghost_requests);

        let (tx, mut rx) = oneshot::channel();
        app.world_mut()
            .resource_mut::<AgentCommandQueues>()
            .debug_ghost
            .push_back(tx);

        app.update();

        let snapshot = rx
            .try_recv()
            .expect("expected unavailable snapshot reply from system");
        assert!(!snapshot.available);
        assert!(snapshot.difficulty.is_none());
        assert!(snapshot.ghosts.is_empty());
        assert!(snapshot.haunted_objects.is_empty());
        assert!(snapshot.players.is_empty());
    }

    #[test]
    fn authority_returns_populated_snapshot_with_optional_resources_missing_or_present() {
        use undifficulty_core::difficulty::Difficulty;
        use unghost_core::components::logic::ghost_influence::InfluenceType;
        use uninvestigation_core::ghost::GhostType;
        use unreplicon_core::network_id::NetworkId;
        use unspatial_core::boardposition::BoardPosition;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(AuthorityRole)
            .insert_resource(CurrentDifficulty::new(Difficulty::StandardChallenge))
            .init_resource::<AgentCommandQueues>()
            .add_systems(Update, handle_debug_ghost_requests);

        let mut room_topology = RoomTopology::default();
        room_topology.room_tiles.insert(
            BoardPosition { x: 10, y: 20, z: 0 },
            "Kitchen".to_string(),
        );
        app.insert_resource(room_topology);

        let breach_entity = app
            .world_mut()
            .spawn((GhostBreach, Position::new_i64(11, 20, 0)))
            .id();

        let mut ghost = GhostSprite::new(
            BoardPosition { x: 11, y: 20, z: 0 },
            &[GhostType::BeanSidhe],
        )
        .with_breachid(breach_entity);
        ghost.rage = 40.0;
        ghost.rage_limit = 100.0;
        ghost.hunt_warning_active = true;
        ghost.hunt_warning_intensity = 0.65;
        ghost.target_point = Some(Position::new_i64(12, 20, 0));

        app.world_mut().spawn((
            ghost,
            Position::new_i64(10, 20, 0),
            MiasmaSource {
                agitation: 0.72,
                ..Default::default()
            },
        ));

        let obj_entity = app
            .world_mut()
            .spawn((
                Position::new_i64(8, 20, 0),
                GhostInfluence {
                    influence_type: InfluenceType::Repulsive,
                    charge_value: 0.4,
                },
                Name::new("Crucifix"),
            ))
            .id();

        app.world_mut().spawn((
            PlayerSprite {
                network_id: NetworkId(7),
                ..Default::default()
            },
            Position::new_i64(10, 23, 0),
            PlayerVitals {
                health: 88.0,
                sanity: 61.0,
                ..Default::default()
            },
            Hiding::default(),
        ));

        let (tx, mut rx) = oneshot::channel();
        app.world_mut()
            .resource_mut::<AgentCommandQueues>()
            .debug_ghost
            .push_back(tx);

        app.update();

        let snapshot = rx
            .try_recv()
            .expect("expected authority snapshot reply from system");
        assert!(snapshot.available);
        assert_eq!(snapshot.difficulty.as_deref(), Some("standard-challenge"));
        assert_eq!(snapshot.ghosts.len(), 1);
        let g = &snapshot.ghosts[0];
        assert_eq!(g.class, "Bean Sidhe");
        assert_eq!(g.room.as_deref(), Some("Kitchen"));
        assert_eq!(g.breach_pos, [11.0, 20.0, 0.0]);
        assert_eq!(g.target_point, Some([12.0, 20.0, 0.0]));
        assert_eq!(g.agitation, 0.72);
        assert!(g.hunt_warning_active);

        assert_eq!(snapshot.haunted_objects.len(), 1);
        let obj = &snapshot.haunted_objects[0];
        assert_eq!(obj.entity_bits, obj_entity.to_bits());
        assert_eq!(obj.name.as_deref(), Some("Crucifix"));
        assert_eq!(obj.influence_type, "Repulsive");
        assert_eq!(obj.charge, 0.4);

        assert_eq!(snapshot.players.len(), 1);
        let pl = &snapshot.players[0];
        assert_eq!(pl.name, "player_7");
        assert!(pl.hiding);
        assert!(!pl.in_truck);
        assert!(!pl.spectating);
        assert_eq!(pl.health, 88.0);
        assert_eq!(pl.sanity, 61.0);
        assert!((pl.dist_to_ghost.unwrap() - 3.0).abs() < 1e-4);
    }

    #[test]
    fn telemetry_writer_caps_size_and_latches_disabled_on_failure() {
        struct TempFileGuard(std::path::PathBuf);
        impl Drop for TempFileGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }

        let unique = format!(
            "unagent_telemetry_test_{}_{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let path = std::env::temp_dir().join(unique);
        let _guard = TempFileGuard(path.clone());

        // 1. Size cap stops appending cleanly once exceeded.
        let mut writer = TelemetryWriter::spawn(path.to_string_lossy().into_owned(), 10);
        assert!(writer.try_send("12345".to_string())); // 6 bytes incl '\n'
        assert!(writer.try_send("67890".to_string())); // would be 12 bytes -> dropped & thread exits
        writer.finish();
        let contents = std::fs::read_to_string(&path).expect("telemetry file exists");
        assert_eq!(contents, "12345\n");

        // 2. Open failure (parent path is a regular file) exits thread and latches disabled.
        let bad_path = path.join("cannot_create.jsonl");
        let mut bad_writer = TelemetryWriter::spawn(bad_path.to_string_lossy().into_owned(), 1024);
        bad_writer.finish();
        assert!(!bad_writer.try_send("line".to_string()));
        assert!(bad_writer.disabled);
        // Subsequent sends stay latched disabled without panicking.
        assert!(!bad_writer.try_send("line2".to_string()));
    }
}
