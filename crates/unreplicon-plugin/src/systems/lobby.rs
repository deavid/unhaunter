use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_replicon::prelude::{
    AppRuleExt, Channel, ClientId, ClientMessageAppExt, ConnectedClient, FromClient, Replicated,
    SendMode, ServerMessageAppExt, ServerState, ToClients,
};
use std::str::FromStr;
use unboard_core::components::spawning::VanEntryPoint;
use uncommon_states_core::{BootState, UIContextState};
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty::Difficulty;
use ungear_core::catalog::{
    DevFreeAgencyGear, agency_loaners, gear_max_per_van, required_evidence_tools,
};
use ungear_core::types::gear::kind::GearKind;
use unmapload_core::events::loadlevel::LoadLevelEvent;
use unmission_core::resources::MissionEndRequested;
use unmission_core::types::MissionEvent;
use unmission_core::types::SimulationState;
use unreplicon_core::components::{
    LobbyInfo, LobbyPlayerInfo, LobbyVanManifest, LockedVanManifest, ReplicatedWeatherAndPower,
    SelectedMission, ServerGamePhase, VanGearPledge, VanManifestEntry,
};
use unreplicon_core::events::{PlayerNetworkDisconnected, PlayerNetworkReconnected};
use unreplicon_core::messages::{
    AckGearEscrow, MissionEndReason, MissionExposedGearReport, MissionGearSettlement,
    MissionStartRejected, ReplicatedSoundEvent, ReportInsuranceReserve, ReportLockerSnapshot,
    RequestAutoPackRequired, RequestClearMyStakedGear, RequestEndMission, RequestJoinMission,
    RequestSelectDifficulty, RequestSelectMap, RequestStakeGear, RequestStartMission,
    RequestUnstashGear, WeatherSignalBroadcast, WeatherThunderBroadcast,
};
use unreplicon_core::ownership::{Owner, OwnerId};
use unreplicon_core::resources::{AuthorityRole, DisconnectRequest, LocalPlayerRole};
use unreplicon_core::resources::{ClientUuidMap, CurrentMapSeed, HostGone, LocalPlayer};
use unspatial_core::position::Position;
use untmxmap_core::resources::maps::Maps;
use uuid::Uuid;

/// Authority-only cache of each connected player's reported persistent Locker counts.
#[derive(Resource, Debug, Default)]
pub struct LobbyLockerSnapshots(pub HashMap<Uuid, HashMap<GearKind, u32>>);

/// Authority-only cache of each connected player's reported Spec 25 `insurance_reserve`.
#[derive(Resource, Debug, Default)]
pub struct LobbyInsuranceReserves(pub HashMap<Uuid, i64>);

/// Returns `true` when the lobby manifest is locked (either `ServerGamePhase != Lobby`
/// or a `SelectedMission` / `LockedVanManifest` is already active during `MissionLoading`).
fn is_lobby_manifest_locked(
    phase: &ServerGamePhase,
    q_selected: &Query<(), With<SelectedMission>>,
    q_locked: &Query<(), With<LockedVanManifest>>,
) -> bool {
    *phase != ServerGamePhase::Lobby || !q_selected.is_empty() || !q_locked.is_empty()
}

pub(super) fn app_setup(app: &mut App) {
    // Register client → server messages
    app.add_client_message::<RequestSelectMap>(Channel::Ordered);
    app.add_client_message::<RequestSelectDifficulty>(Channel::Ordered);
    app.add_client_message::<RequestStartMission>(Channel::Ordered);
    app.add_client_message::<RequestJoinMission>(Channel::Ordered);
    app.add_client_message::<RequestEndMission>(Channel::Ordered);
    app.add_client_message::<ReportLockerSnapshot>(Channel::Ordered);
    app.add_client_message::<ReportInsuranceReserve>(Channel::Ordered);
    app.add_client_message::<RequestStakeGear>(Channel::Ordered);
    app.add_client_message::<RequestUnstashGear>(Channel::Ordered);
    app.add_client_message::<RequestClearMyStakedGear>(Channel::Ordered);
    app.add_client_message::<RequestAutoPackRequired>(Channel::Ordered);
    app.add_client_message::<AckGearEscrow>(Channel::Ordered);

    // Register server → client messages (Spec 19 & Spec 21)
    app.add_server_message::<MissionStartRejected>(Channel::Ordered);
    app.add_server_message::<MissionGearSettlement>(Channel::Ordered);
    app.add_server_message::<MissionExposedGearReport>(Channel::Ordered);
    app.add_server_message::<WeatherSignalBroadcast>(Channel::Ordered);
    app.add_server_message::<WeatherThunderBroadcast>(Channel::Ordered);

    // Register replicated components
    app.replicate::<LobbyInfo>();
    app.replicate::<ServerGamePhase>();
    app.replicate::<SelectedMission>();
    app.replicate::<LobbyVanManifest>();
    app.replicate::<LockedVanManifest>();
    app.replicate::<ReplicatedWeatherAndPower>();

    // Register local UI messages
    app.add_message::<DisconnectRequest>();
    app.add_message::<PlayerNetworkDisconnected>();
    app.add_message::<PlayerNetworkReconnected>();

    // Initialize resources that are referenced by lobby UI systems.
    app.init_resource::<ClientUuidMap>();
    app.init_resource::<CurrentMapSeed>();
    app.init_resource::<unreplicon_core::resources::MissionAutoJoinArmed>();
    app.init_resource::<unreplicon_core::resources::MissionAutoJoinDelay>();
    app.init_resource::<HostGone>();
    app.init_resource::<unreplicon_core::resources::RoomIdentification>();
    app.init_resource::<LobbyLockerSnapshots>();
    app.init_resource::<LobbyInsuranceReserves>();

    // Observer: fires whenever a client entity loses ConnectedClient on disconnect.
    app.add_observer(on_client_disconnected);

    app.add_systems(
        Update,
        process_newly_connected_clients.run_if(resource_exists::<AuthorityRole>),
    );
    app.add_systems(
        Update,
        reconcile_reconnected_player_ownership
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(SimulationState::Ready)),
    );

    // Dedicated server: when maps finish loading (BootState::Ready), transition
    // EngineBoot -> MainMenu so auto_start_headless_lobby can fire.
    // Non-dedicated clients get this transition from UnhaunterMapLoadPlugin's
    // bevy_asset_loader LoadingState, which is not added for dedicated servers.
    app.add_systems(OnEnter(BootState::Ready), dedicated_boot_transition);

    // Two hooks so the transition to Lobby is caught regardless of which state
    // settles last.  On a dedicated server, ServerState::Running fires at startup
    // (before maps load) and BootState::Ready fires once maps are ready — both
    // can be the "later" one depending on timing.
    app.add_systems(
        Update,
        auto_start_headless_lobby.run_if(
            (in_state(ServerState::Running).or(resource_exists::<AuthorityRole>))
                .and(in_state(BootState::Ready))
                .and(in_state(UIContextState::MainMenu)),
        ),
    );

    // Server-side lobby lifecycle.
    // Spawn the authoritative LobbyInfo on every server (Dedicated, PeerHost thread, or solo EmbeddedServer).
    app.add_systems(
        Update,
        spawn_lobby_entity_if_missing.run_if(resource_exists::<AuthorityRole>),
    );
    app.add_systems(
        OnEnter(UIContextState::Lobby),
        reset_lobby_entity_on_reenter.run_if(resource_exists::<AuthorityRole>),
    );

    // Server-side: broadcast the in-progress server phase when mission simulation is ready.
    app.add_systems(
        OnEnter(SimulationState::Ready),
        set_server_state_ingame.run_if(resource_exists::<AuthorityRole>),
    );

    // Server-side message handlers (chained so select_map/select_difficulty
    // always apply before pledges and start_mission when sent in the same Ordered frame)
    app.add_systems(
        Update,
        (
            handle_request_select_map,
            handle_request_select_difficulty,
            handle_report_locker_snapshot,
            handle_report_insurance_reserve,
            handle_request_stake_gear,
            handle_request_unstash_gear,
            handle_request_clear_my_staked_gear,
            handle_request_auto_pack_required,
            handle_request_start_mission,
            handle_ack_gear_escrow,
            handle_request_end_mission,
        )
            .chain()
            .run_if(resource_exists::<AuthorityRole>),
    );

    app.add_systems(
        Update,
        process_auto_join
            .run_if(resource_exists::<LocalPlayerRole>)
            .run_if(in_state(UIContextState::Lobby).or(in_state(UIContextState::MissionLoading))),
    );
}

fn process_auto_join(
    q_selected_mission: Query<&SelectedMission>,
    q_server_phase: Query<&ServerGamePhase>,
    mut ev_load: MessageWriter<LoadLevelEvent>,
    mut ev_join: MessageWriter<RequestJoinMission>,
    ui_state: Res<State<UIContextState>>,
    mut next_ui_state: ResMut<NextState<UIContextState>>,
    sim_state: Res<State<SimulationState>>,
    auto_join_armed: Option<ResMut<unreplicon_core::resources::MissionAutoJoinArmed>>,
    mut auto_join_delay: ResMut<unreplicon_core::resources::MissionAutoJoinDelay>,
    mut current_map_seed: ResMut<CurrentMapSeed>,
    mut current_difficulty: ResMut<CurrentDifficulty>,
    time: Res<Time>,
) {
    let Ok(mission) = q_selected_mission.single() else {
        if let Some(mut armed) = auto_join_armed {
            armed.0 = false;
        }
        auto_join_delay.0 = None;
        return;
    };

    let Some(mut armed) = auto_join_armed else {
        return;
    };

    let is_ready = *sim_state.get() == SimulationState::Ready
        || q_server_phase
            .iter()
            .any(|phase| *phase == ServerGamePhase::InProgress);

    let in_mission_loading = *ui_state.get() == UIContextState::MissionLoading;

    if !armed.0 {
        if !is_ready {
            armed.0 = true;
            auto_join_delay.0 = None;
            info!(
                "process_auto_join: Armed for auto-join (map={})",
                mission.map_path
            );
        }
        return;
    }

    if is_ready {
        // In Lobby, tick the 1-second synchronized countdown before joining.
        // In Solo MissionLoading, join immediately with zero extra delay.
        if !in_mission_loading {
            let remaining = auto_join_delay.0.get_or_insert(1.0);
            *remaining -= time.delta_secs();
            if *remaining > 0.0 {
                return;
            }
        }
        // Timer elapsed — fire the join.
        armed.0 = false;
        auto_join_delay.0 = None;
        current_map_seed.0 = mission.map_seed;
        if let Some(diff) = parse_difficulty_id("process_auto_join", &mission.difficulty_id) {
            *current_difficulty = CurrentDifficulty::new(diff);
        }
        info!(
            "process_auto_join: Triggering synchronized auto-join intent (map={})",
            mission.map_path
        );

        ev_join.write(RequestJoinMission);
        ev_load.write(LoadLevelEvent {
            map_filepath: mission.map_path.clone(),
        });
        if !in_mission_loading {
            next_ui_state.set(UIContextState::MissionLoading);
        }
    }
}

fn parse_difficulty_id(context: &str, difficulty_id: &str) -> Option<Difficulty> {
    let Ok(parsed_difficulty) = Difficulty::from_str(difficulty_id) else {
        warn!(
            "{}: difficulty '{}' could not be parsed",
            context, difficulty_id
        );
        return None;
    };

    Some(parsed_difficulty)
}

fn resolve_mission_difficulty(
    map_filepath: &str,
    lobby_selected_difficulty: &str,
    maps: &Maps,
) -> Option<Difficulty> {
    // In multiplayer, the lobby difficulty selector always wins.
    // Per-map difficulty (is_campaign_mission) only applies to single-player campaign mode,
    // which is handled separately in uncampaign-plugin/unified_mission_selection.rs.
    if !maps.maps.iter().any(|map| map.path == map_filepath) {
        warn!(
            "resolve_mission_difficulty: selected map '{}' was not found in Maps resource; proceeding with lobby-selected difficulty",
            map_filepath
        );
    }

    parse_difficulty_id(
        "resolve_mission_difficulty/lobby_selected",
        lobby_selected_difficulty,
    )
}

/// Helper to get UUID for a Replicon ClientId
fn client_uuid(client_id: ClientId, uuid_map: &Res<ClientUuidMap>) -> Option<Uuid> {
    let owner_id = to_owner_id(client_id);
    uuid_map.0.get(&owner_id).copied()
}

/// Helper: convert Replicon ClientId to OwnerId.
fn to_owner_id(client_id: ClientId) -> OwnerId {
    match client_id {
        ClientId::Client(e) => OwnerId::Client(e),
        ClientId::Server => unreachable!("Two-World topology has no ClientId::Server players"),
    }
}

/// Server: In hub-less dedicated mode, transition to Lobby immediately.
fn dedicated_boot_transition(
    local_player: Option<Res<LocalPlayerRole>>,
    ui_state: Res<State<UIContextState>>,
    mut next_ui_state: ResMut<NextState<UIContextState>>,
) {
    if local_player.is_some() {
        return; // Only for dedicated servers (no local player)
    }
    if *ui_state.get() != UIContextState::EngineBoot {
        return;
    }
    info!("Dedicated server: BootState::Ready reached, auto-transitioning EngineBoot -> MainMenu");
    next_ui_state.set(UIContextState::MainMenu);
}

fn auto_start_headless_lobby(
    procman: Option<Res<unreplicon_transport::resources::ProcManChannel>>,
    mut next_state: ResMut<NextState<UIContextState>>,
    authority: Option<Res<AuthorityRole>>,
    local_player: Option<Res<LocalPlayerRole>>,
) {
    let is_dedicated = local_player.is_none();
    let is_authority = authority.is_some();
    let is_local_player = local_player.is_some();
    let has_procman = procman.is_some();

    // Dedicated server (authority, NO local player) or hub-less direct-connect authority.
    if is_dedicated || (is_authority && !is_local_player && !has_procman) {
        info!(
            "Dedicated mode detected (dedicated={is_dedicated}, auth={is_authority}, local={is_local_player}, procman={has_procman}). Auto-transitioning to AppState::Lobby"
        );
        // We set both states for better compatibility, although dedicated servers
        // usually only care about AppState.
        next_state.set(UIContextState::Lobby);
    }
}

/// Spawn the authoritative lobby-state entity if it's missing.
fn spawn_lobby_entity_if_missing(
    q_lobby: Query<&LobbyInfo>,
    mut commands: Commands,
    current_difficulty: Res<CurrentDifficulty>,
) {
    if !q_lobby.is_empty() {
        return;
    }

    let selected_difficulty = "standard-challenge".to_string();

    if let Some(lobby_difficulty) = parse_difficulty_id(
        "AUTHORITY_LOBBY_BOOTSTRAP_DIFFICULTY_STATE",
        &selected_difficulty,
    ) {
        info!(
            "AUTHORITY_LOBBY_BOOTSTRAP_DIFFICULTY_STATE: selected_difficulty={:?} authoritative_current_difficulty={:?} leader=None",
            lobby_difficulty, current_difficulty.0
        );
    }

    let loaners = parse_difficulty_id(
        "AUTHORITY_LOBBY_BOOTSTRAP_DIFFICULTY_STATE",
        &selected_difficulty,
    )
    .map(agency_loaners)
    .unwrap_or_default();

    commands.spawn((
        Replicated,
        LobbyInfo {
            players: Vec::new(),
            selected_map: None,
            selected_difficulty: selected_difficulty.clone(),
            leader_uuid: None,
        },
        LobbyVanManifest {
            difficulty_id: selected_difficulty,
            loaners,
            pledges: Vec::new(),
        },
        ServerGamePhase::Lobby,
    ));
    info!("Lobby entity spawned (awaiting first client connect)");
}

/// Reset the authoritative lobby-state entity when the server re-enters Lobby.
fn reset_lobby_entity_on_reenter(
    mut q_existing: Query<(
        &mut LobbyInfo,
        &mut ServerGamePhase,
        Option<&mut LobbyVanManifest>,
    )>,
    q_selected_mission: Query<Entity, With<SelectedMission>>,
    q_locked_manifest: Query<Entity, With<LockedVanManifest>>,
    mut commands: Commands,
    current_difficulty: Res<CurrentDifficulty>,
    local_player: Option<Res<LocalPlayerRole>>,
    local_player_res: Option<Res<LocalPlayer>>,
) {
    let local_player_uuid = local_player.and(local_player_res).map(|lp| lp.uuid);
    if let Ok((mut lobby, mut game_phase, maybe_manifest)) = q_existing.single_mut() {
        // Re-entering Lobby after a mission: reset selection, purge disconnected ghosts, signal state change.
        *game_phase = ServerGamePhase::Lobby;
        lobby.selected_map = None;
        lobby.players.retain(|p| {
            p.connected && (p.current_socket.is_some() || local_player_uuid == Some(p.player_uuid))
        });
        if !lobby
            .leader_uuid
            .is_some_and(|leader| lobby.players.iter().any(|p| p.player_uuid == leader))
        {
            lobby.leader_uuid = lobby.players.first().map(|p| p.player_uuid);
        }
        lobby.set_changed();
        let parsed_diff = parse_difficulty_id(
            "AUTHORITY_LOBBY_REENTER_DIFFICULTY_STATE",
            &lobby.selected_difficulty,
        );
        if let Some(mut manifest) = maybe_manifest {
            manifest.difficulty_id = lobby.selected_difficulty.clone();
            manifest.loaners = parsed_diff.map(agency_loaners).unwrap_or_default();
            manifest.pledges.clear();
        }
        if let Some(lobby_difficulty) = parsed_diff {
            info!(
                "AUTHORITY_LOBBY_REENTER_DIFFICULTY_STATE: selected_difficulty={:?} authoritative_current_difficulty={:?}",
                lobby_difficulty, current_difficulty.0
            );
        }
        info!("Lobby entity reset for new session (phase set to Lobby)");
    } else {
        warn!("reset_lobby_entity_on_reenter: Lobby entity not found!");
    }

    for entity in q_selected_mission.iter() {
        commands.entity(entity).despawn();
        info!("SelectedMission entity despawned");
    }
    for entity in q_locked_manifest.iter() {
        commands.entity(entity).despawn();
        info!("LockedVanManifest entity despawned");
    }
}

/// Server: write `ServerGamePhase::InProgress` on the lobby entity when mission
/// simulation becomes ready.
fn set_server_state_ingame(mut q: Query<(&mut ServerGamePhase, &mut LobbyInfo)>) {
    for (mut phase, mut lobby) in q.iter_mut() {
        *phase = ServerGamePhase::InProgress;
        lobby.set_changed();
    }
    info!("ServerGamePhase set to InProgress");
}

/// System: triggered every frame on the server to handle clients that have connected
/// but haven't been added to the lobby yet (e.g. waiting for authentication).
fn process_newly_connected_clients(
    q_clients: Query<Entity, With<ConnectedClient>>,
    mut q_lobby: Query<&mut LobbyInfo>,
    uuid_map: Res<ClientUuidMap>,
    mut log_throttler: Local<u32>,
) {
    *log_throttler += 1;
    if *log_throttler > 300 {
        *log_throttler = 0;
    }
    let client_count = q_clients.iter().count();
    if q_lobby.is_empty() {
        // Log only when clients are present so we notice if the lobby entity never spawns.
        if client_count > 0 {
            warn!(
                "process_newly_connected_clients: {} client(s) waiting but lobby entity not yet spawned!",
                client_count
            );
        }
        return;
    }

    for entity in q_clients.iter() {
        let client_id = ClientId::Client(entity);
        let Some(uuid) = client_uuid(client_id, &uuid_map) else {
            if *log_throttler == 0 {
                debug!(
                    "Still waiting for authentication/mapping: (socket={:?})",
                    client_id
                );
            }

            continue;
        };

        for mut lobby in q_lobby.iter_mut() {
            let owner_id = to_owner_id(client_id);
            // Check if player is already in the list
            if let Some(player) = lobby.players.iter_mut().find(|p| p.player_uuid == uuid) {
                if player.current_socket != Some(owner_id) || !player.connected {
                    player.current_socket = Some(owner_id);
                    player.connected = true;
                    // Trigger replication by re-setting the field (even if same value,
                    // though if we reached here something changed).
                    lobby.set_changed();
                    info!("Player {} reconnected (socket={:?})", uuid, client_id);
                }
            } else {
                // New player
                // Find the lowest colour slot (0..=8) not currently used by any player.
                let mut used = [false; 9];
                for p in lobby.players.iter() {
                    let idx = p.tint_color_index as usize;
                    if idx < 9 {
                        used[idx] = true;
                    }
                }
                let color_index = used.iter().position(|&u| !u).unwrap_or(9) as u8;

                lobby.players.push(LobbyPlayerInfo {
                    player_uuid: uuid,
                    current_socket: Some(owner_id),
                    tint_color_index: color_index,
                    connected: true,
                    nickname: Some(unreplicon_core::identity::generate_deterministic_name(uuid)),
                });
                info!(
                    "Player {} joined lobby (socket={:?}, tint={})",
                    uuid, client_id, color_index
                );
            }

            // If lobby has no leader, assign the first player (new or reconnected).
            if lobby.leader_uuid.is_none() {
                lobby.leader_uuid = Some(uuid);
                info!("Player {} assigned as lobby leader", uuid);
            }
        }
    }
}

/// Server: while a mission is running, reconcile ownership of already-spawned player
/// entities after a reconnect.
///
/// Reconnects can change the underlying socket owner from `Client(...v0)` to `Client(...v1)`.
/// If avatar entities keep the old `Owner`, state exports from the reconnected client are
/// rejected as sender mismatches. Gear ownership is reconciled in ungear-plugin.
fn reconcile_reconnected_player_ownership(
    q_lobby: Query<&LobbyInfo>,
    q_players: Query<(
        Entity,
        &unplayer_core::components::PlayerSprite,
        &Owner,
        Has<unplayer_core::components::PlayerDisconnected>,
    )>,
    mut commands: Commands,
    mut ev_reconnected: MessageWriter<PlayerNetworkReconnected>,
) {
    let Ok(lobby) = q_lobby.single() else {
        return;
    };

    for lobby_player in &lobby.players {
        if !lobby_player.connected {
            continue;
        }

        let Some(expected_owner) = lobby_player.current_socket else {
            continue;
        };

        let Some((player_entity, _sprite, owner, is_disconnected)) = q_players
            .iter()
            .find(|(_entity, sprite, _owner, _disconnected)| sprite.id == lobby_player.player_uuid)
        else {
            continue;
        };

        let mut changed = false;

        if owner.0 != expected_owner {
            commands.entity(player_entity).insert(Owner(expected_owner));
            changed = true;
        }

        if is_disconnected || owner.0 != expected_owner {
            ev_reconnected.write(PlayerNetworkReconnected {
                player_uuid: lobby_player.player_uuid,
                new_owner_id: expected_owner,
            });
            changed = true;
        }

        if changed {
            info!(
                "Reconciled ownership after reconnect for player {} (owner={:?})",
                lobby_player.player_uuid, expected_owner
            );
        }
    }
}

fn on_client_disconnected(
    trigger: On<Remove, ConnectedClient>,
    mut q_lobby: Query<(
        &mut LobbyInfo,
        &ServerGamePhase,
        Option<&mut LobbyVanManifest>,
    )>,
    q_selected: Query<(), With<SelectedMission>>,
    q_locked: Query<(), With<LockedVanManifest>>,
    uuid_map: Res<ClientUuidMap>,
    mut snapshots: ResMut<LobbyLockerSnapshots>,
    mut reserves: Option<ResMut<LobbyInsuranceReserves>>,
    mut ev_disconnected: MessageWriter<PlayerNetworkDisconnected>,
) {
    let client_id = ClientId::Client(trigger.entity);
    let owner_id = OwnerId::Client(trigger.entity);
    let mapped_uuid = client_uuid(client_id, &uuid_map);
    let manifest_locked = !q_selected.is_empty() || !q_locked.is_empty();

    for (mut lobby, phase, maybe_manifest) in q_lobby.iter_mut() {
        let Some(uuid) = mapped_uuid.or_else(|| {
            lobby
                .players
                .iter()
                .find(|p| p.current_socket == Some(owner_id))
                .map(|p| p.player_uuid)
        }) else {
            warn!(
                "on_client_disconnected: missing UUID mapping for disconnected client {:?}",
                client_id
            );
            continue;
        };
        let connected_before = lobby.players.iter().filter(|p| p.connected).count();
        if *phase == ServerGamePhase::Lobby && !manifest_locked {
            // Hard remove
            lobby.players.retain(|p| p.player_uuid != uuid);
            if let Some(mut manifest) = maybe_manifest {
                let before = manifest.pledges.len();
                manifest.pledges.retain(|p| p.owner_uuid != uuid);
                let removed = before.saturating_sub(manifest.pledges.len());
                if removed > 0 {
                    info!(
                        "Player {} disconnected in Lobby; removed {} pledged gear item(s)",
                        uuid, removed
                    );
                }
            }
            snapshots.0.remove(&uuid);
            if let Some(ref mut res_map) = reserves {
                res_map.0.remove(&uuid);
            }
            info!(
                "Player {} hard-removed from lobby (ServerGamePhase::Lobby)",
                uuid
            );
        } else {
            // Soft remove
            if let Some(player) = lobby.players.iter_mut().find(|p| p.player_uuid == uuid) {
                player.connected = false;
                player.current_socket = None;
                info!(
                    "Player {} soft-disconnected (phase={:?}, manifest_locked={})",
                    uuid, phase, manifest_locked
                );
            }
            ev_disconnected.write(PlayerNetworkDisconnected { player_uuid: uuid });
        }

        // If the leader left, assign leadership to the next connected player.
        if lobby.leader_uuid == Some(uuid) {
            lobby.leader_uuid = lobby
                .players
                .iter()
                .find(|p| p.connected && p.current_socket.is_some())
                .map(|p| p.player_uuid);
            info!(
                "Leader disconnected; new leader_uuid={:?}",
                lobby.leader_uuid
            );
        }

        let connected_after = lobby.players.iter().filter(|p| p.connected).count();
        debug!(
            "LOBBY_DISCONNECT_STATE: phase={:?} disconnected_uuid={} connected_before={} connected_after={} leader_uuid={:?}",
            phase, uuid, connected_before, connected_after, lobby.leader_uuid
        );
        if *phase != ServerGamePhase::Lobby && connected_after == 0 {
            warn!(
                "LOBBY_DISCONNECT_LAST_PLAYER: last connected player left during phase {:?}; mission-end fallback logic should take over",
                phase
            );
        }
    }
}

fn handle_request_select_map(
    mut reader: MessageReader<FromClient<RequestSelectMap>>,
    mut q_lobby: Query<&mut LobbyInfo>,
    uuid_map: Res<ClientUuidMap>,
) {
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        for mut lobby in q_lobby.iter_mut() {
            if Some(sender_uuid) != lobby.leader_uuid {
                warn!(
                    "RequestSelectMap from non-leader {:?}; ignored",
                    sender_uuid
                );
                continue;
            }
            info!("Map selected: {}", msg.message.map_filepath);
            lobby.selected_map = Some(msg.message.map_filepath.clone());
        }
    }
}

fn count_in_manifest(manifest: &LobbyVanManifest, kind: GearKind) -> u32 {
    let loaners = manifest.loaners.iter().filter(|&&k| k == kind).count() as u32;
    let pledges = manifest.pledges.iter().filter(|p| p.kind == kind).count() as u32;
    loaners + pledges
}

fn count_player_pledged(manifest: &LobbyVanManifest, uuid: Uuid, kind: GearKind) -> u32 {
    manifest
        .pledges
        .iter()
        .filter(|p| p.owner_uuid == uuid && p.kind == kind)
        .count() as u32
}

/// LIFO-trims excess pledges whenever `loaners + pledges > gear_max_per_van(kind)`.
fn lifo_trim_manifest_pledges(manifest: &mut LobbyVanManifest) -> usize {
    let mut trimmed = 0usize;
    let mut counts: HashMap<GearKind, u32> = HashMap::new();
    for &kind in &manifest.loaners {
        *counts.entry(kind).or_insert(0) += 1;
    }
    for pledge in &manifest.pledges {
        *counts.entry(pledge.kind).or_insert(0) += 1;
    }

    // Iterate backwards so the most recently pledged items are removed first (LIFO).
    let mut i = manifest.pledges.len();
    while i > 0 {
        i -= 1;
        let kind = manifest.pledges[i].kind;
        let cap = gear_max_per_van(kind);
        let cur = counts.get(&kind).copied().unwrap_or(0);
        if cur > cap {
            manifest.pledges.remove(i);
            counts.insert(kind, cur - 1);
            trimmed += 1;
        }
    }
    trimmed
}

fn missing_required_evidence_tools(
    difficulty: Difficulty,
    manifest: &LobbyVanManifest,
) -> Vec<GearKind> {
    required_evidence_tools(difficulty)
        .into_iter()
        .filter(|&kind| count_in_manifest(manifest, kind) == 0)
        .collect()
}

fn player_pledged_value(manifest: &LobbyVanManifest, uuid: Uuid) -> i64 {
    manifest
        .pledges
        .iter()
        .filter(|p| p.owner_uuid == uuid)
        .filter_map(|p| ungear_core::catalog::gear_price(p.kind))
        .sum()
}

fn can_stake_one(
    manifest: &LobbyVanManifest,
    snapshots: &LobbyLockerSnapshots,
    reserves: Option<&LobbyInsuranceReserves>,
    uuid: Uuid,
    kind: GearKind,
) -> bool {
    let cap = gear_max_per_van(kind);
    if cap == 0 || count_in_manifest(manifest, kind) >= cap {
        return false;
    }
    let owned = snapshots
        .0
        .get(&uuid)
        .and_then(|m| m.get(&kind))
        .copied()
        .unwrap_or(0);
    let already_pledged = count_player_pledged(manifest, uuid, kind);
    if already_pledged >= owned {
        return false;
    }
    // Spec 25: enforce covered_loadout_cap(insurance_reserve); loaners count as $0.
    let reserve = reserves
        .and_then(|r| r.0.get(&uuid).copied())
        .unwrap_or(0)
        .max(0);
    let load_cap = uncareer_core::economy::covered_loadout_cap(reserve);
    let item_price = ungear_core::catalog::gear_price(kind).unwrap_or(0);
    player_pledged_value(manifest, uuid).saturating_add(item_price) <= load_cap
}

fn handle_request_select_difficulty(
    mut reader: MessageReader<FromClient<RequestSelectDifficulty>>,
    mut q_lobby: Query<(
        &mut LobbyInfo,
        &ServerGamePhase,
        Option<&mut LobbyVanManifest>,
    )>,
    q_selected: Query<(), With<SelectedMission>>,
    q_locked: Query<(), With<LockedVanManifest>>,
    uuid_map: Res<ClientUuidMap>,
    current_difficulty: Res<CurrentDifficulty>,
) {
    for msg in reader.read() {
        trace!(
            "Server received difficulty request from ClientId: {:?}",
            msg.client_id
        );

        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            warn!("Could not find UUID for ClientId: {:?}", msg.client_id);
            continue;
        };
        for (mut lobby, phase, maybe_manifest) in q_lobby.iter_mut() {
            if is_lobby_manifest_locked(phase, &q_selected, &q_locked) {
                warn!(
                    "RequestSelectDifficulty rejected because lobby manifest is locked (phase={:?})",
                    phase
                );
                continue;
            }
            if Some(sender_uuid) != lobby.leader_uuid {
                warn!(
                    "RequestSelectDifficulty from non-leader {:?}; ignored",
                    sender_uuid
                );
                continue;
            }
            info!("Difficulty selected: {}", msg.message.difficulty_id);
            let Some(requested_difficulty) = parse_difficulty_id(
                "AUTHORITY_LOBBY_DIFFICULTY_SELECTION_APPLIED",
                &msg.message.difficulty_id,
            ) else {
                warn!(
                    "RequestSelectDifficulty received unknown difficulty '{}' from leader {:?}; ignoring request",
                    msg.message.difficulty_id, sender_uuid
                );
                continue;
            };
            info!(
                "AUTHORITY_LOBBY_DIFFICULTY_SELECTION_APPLIED: lobby_selected_difficulty={:?} authoritative_current_difficulty={:?}",
                requested_difficulty, current_difficulty.0
            );
            lobby.selected_difficulty = msg.message.difficulty_id.clone();
            if let Some(mut manifest) = maybe_manifest {
                manifest.difficulty_id = msg.message.difficulty_id.clone();
                manifest.loaners = agency_loaners(requested_difficulty);
                let trimmed = lifo_trim_manifest_pledges(&mut manifest);
                if trimmed > 0 {
                    info!(
                        "Lobby difficulty changed to {:?}; LIFO-trimmed {} excess pledged item(s)",
                        requested_difficulty, trimmed
                    );
                }
            }
        }
    }
}

fn handle_report_locker_snapshot(
    mut reader: MessageReader<FromClient<ReportLockerSnapshot>>,
    uuid_map: Res<ClientUuidMap>,
    mut snapshots: ResMut<LobbyLockerSnapshots>,
) {
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        let mut map = HashMap::new();
        for &(kind, qty) in &msg.message.locker_counts {
            if kind != GearKind::None && qty > 0 && gear_max_per_van(kind) > 0 {
                let entry = map.entry(kind).or_insert(0u32);
                let next = entry.saturating_add(qty);
                if next > 1_000 || entry.checked_add(qty).is_none() {
                    warn!(
                        "ReportLockerSnapshot from player {} reported suspiciously large {:?} count ({} + {} -> {})",
                        sender_uuid, kind, *entry, qty, next
                    );
                }
                *entry = next;
            }
        }
        snapshots.0.insert(sender_uuid, map);
    }
}

fn handle_report_insurance_reserve(
    mut reader: MessageReader<FromClient<ReportInsuranceReserve>>,
    uuid_map: Res<ClientUuidMap>,
    mut reserves: ResMut<LobbyInsuranceReserves>,
) {
    const MAX_REASONABLE_RESERVE: i64 = 100_000;
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        let raw = msg.message.insurance_reserve;
        if !(0..=MAX_REASONABLE_RESERVE).contains(&raw) {
            warn!(
                "ReportInsuranceReserve from player {} reported out-of-range reserve ${}; clamping to [0, {}]",
                sender_uuid, raw, MAX_REASONABLE_RESERVE
            );
        }
        reserves
            .0
            .insert(sender_uuid, raw.clamp(0, MAX_REASONABLE_RESERVE));
    }
}

fn handle_request_stake_gear(
    mut reader: MessageReader<FromClient<RequestStakeGear>>,
    mut q_lobby: Query<(&ServerGamePhase, &mut LobbyVanManifest)>,
    q_selected: Query<(), With<SelectedMission>>,
    q_locked: Query<(), With<LockedVanManifest>>,
    uuid_map: Res<ClientUuidMap>,
    snapshots: Res<LobbyLockerSnapshots>,
    reserves: Option<Res<LobbyInsuranceReserves>>,
    free_agency_gear: Option<Res<DevFreeAgencyGear>>,
) {
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        if free_agency_gear.is_some() {
            debug!(
                "RequestStakeGear({:?}) ignored for player {} because DevFreeAgencyGear is active",
                msg.message.kind, sender_uuid
            );
            continue;
        }
        let kind = msg.message.kind;
        for (phase, mut manifest) in q_lobby.iter_mut() {
            if is_lobby_manifest_locked(phase, &q_selected, &q_locked) {
                continue;
            }
            if can_stake_one(
                &manifest,
                &snapshots,
                reserves.as_deref(),
                sender_uuid,
                kind,
            ) {
                manifest.pledges.push(VanGearPledge {
                    owner_uuid: sender_uuid,
                    kind,
                });
            } else {
                warn!(
                    "RequestStakeGear({:?}) rejected for player {} (cap, reserve coverage, or locker count exceeded)",
                    kind, sender_uuid
                );
            }
        }
    }
}

fn handle_request_unstash_gear(
    mut reader: MessageReader<FromClient<RequestUnstashGear>>,
    mut q_lobby: Query<(&ServerGamePhase, &mut LobbyVanManifest)>,
    q_selected: Query<(), With<SelectedMission>>,
    q_locked: Query<(), With<LockedVanManifest>>,
    uuid_map: Res<ClientUuidMap>,
) {
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        let kind = msg.message.kind;
        for (phase, mut manifest) in q_lobby.iter_mut() {
            if is_lobby_manifest_locked(phase, &q_selected, &q_locked) {
                continue;
            }
            if let Some(idx) = manifest
                .pledges
                .iter()
                .rposition(|p| p.owner_uuid == sender_uuid && p.kind == kind)
            {
                manifest.pledges.remove(idx);
            }
        }
    }
}

fn handle_request_clear_my_staked_gear(
    mut reader: MessageReader<FromClient<RequestClearMyStakedGear>>,
    mut q_lobby: Query<(&ServerGamePhase, &mut LobbyVanManifest)>,
    q_selected: Query<(), With<SelectedMission>>,
    q_locked: Query<(), With<LockedVanManifest>>,
    uuid_map: Res<ClientUuidMap>,
) {
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        for (phase, mut manifest) in q_lobby.iter_mut() {
            if is_lobby_manifest_locked(phase, &q_selected, &q_locked) {
                continue;
            }
            manifest.pledges.retain(|p| p.owner_uuid != sender_uuid);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_request_auto_pack_required(
    mut reader: MessageReader<FromClient<RequestAutoPackRequired>>,
    mut q_lobby: Query<(&LobbyInfo, &ServerGamePhase, &mut LobbyVanManifest)>,
    q_selected: Query<(), With<SelectedMission>>,
    q_locked: Query<(), With<LockedVanManifest>>,
    uuid_map: Res<ClientUuidMap>,
    snapshots: Res<LobbyLockerSnapshots>,
    reserves: Option<Res<LobbyInsuranceReserves>>,
    free_agency_gear: Option<Res<DevFreeAgencyGear>>,
) {
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        if free_agency_gear.is_some() {
            debug!(
                "RequestAutoPackRequired ignored for player {} because DevFreeAgencyGear is active",
                sender_uuid
            );
            continue;
        }
        for (lobby, phase, mut manifest) in q_lobby.iter_mut() {
            if is_lobby_manifest_locked(phase, &q_selected, &q_locked) {
                continue;
            }
            let Some(difficulty) =
                parse_difficulty_id("AUTO_PACK_REQUIRED", &lobby.selected_difficulty)
            else {
                continue;
            };
            for kind in missing_required_evidence_tools(difficulty, &manifest) {
                if can_stake_one(
                    &manifest,
                    &snapshots,
                    reserves.as_deref(),
                    sender_uuid,
                    kind,
                ) {
                    manifest.pledges.push(VanGearPledge {
                        owner_uuid: sender_uuid,
                        kind,
                    });
                }
            }
        }
    }
}

fn handle_ack_gear_escrow(
    mut reader: MessageReader<FromClient<AckGearEscrow>>,
    uuid_map: Res<ClientUuidMap>,
) {
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        debug!(
            "AckGearEscrow received from player {} for mission {}",
            sender_uuid, msg.message.mission_id
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_request_start_mission(
    mut reader: MessageReader<FromClient<RequestStartMission>>,
    q_lobby: Query<(&LobbyInfo, &ServerGamePhase, Option<&LobbyVanManifest>)>,
    q_old_selected: Query<Entity, With<SelectedMission>>,
    q_old_locked: Query<Entity, With<LockedVanManifest>>,
    uuid_map: Res<ClientUuidMap>,
    mut ev_load: MessageWriter<LoadLevelEvent>,
    mut ev_rejected: MessageWriter<ToClients<MissionStartRejected>>,
    mut commands: Commands,
    mut next_app_state: ResMut<NextState<UIContextState>>,
    sim_state: Res<State<SimulationState>>,
    mut next_sim_state: ResMut<NextState<SimulationState>>,
    mut current_difficulty: ResMut<CurrentDifficulty>,
    mut current_map_seed: ResMut<CurrentMapSeed>,
    reserves: Option<Res<LobbyInsuranceReserves>>,
    free_agency_gear: Option<Res<DevFreeAgencyGear>>,
    maps: Res<Maps>,
) {
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        for (lobby, phase, maybe_manifest) in q_lobby.iter() {
            if Some(sender_uuid) != lobby.leader_uuid {
                warn!(
                    "RequestStartMission from non-leader {:?}; ignored",
                    sender_uuid
                );
                continue;
            }
            if *phase != ServerGamePhase::Lobby {
                warn!(
                    "RequestStartMission rejected because ServerGamePhase is {:?} (expected Lobby)",
                    phase
                );
                ev_rejected.write(ToClients {
                    mode: SendMode::Direct(msg.client_id),
                    message: MissionStartRejected {
                        reason: format!(
                            "Server is still finishing the previous mission ({phase:?}); try again in a moment."
                        ),
                    },
                });
                continue;
            }
            if !q_old_selected.is_empty() || !q_old_locked.is_empty() {
                warn!("RequestStartMission rejected because mission launch is already in progress");
                ev_rejected.write(ToClients {
                    mode: SendMode::Direct(msg.client_id),
                    message: MissionStartRejected {
                        reason: "Mission launch is already in progress.".to_string(),
                    },
                });
                continue;
            }
            let Some(map_filepath) = &lobby.selected_map else {
                warn!("RequestStartMission but no map selected; ignored");
                continue;
            };
            if !maps.maps.iter().any(|map| map.path == *map_filepath) {
                warn!(
                    "RequestStartMission ignored because selected map '{}' does not exist in Maps",
                    map_filepath
                );
                continue;
            }
            let previous_current_difficulty = current_difficulty.0;
            let Some(selected_difficulty) =
                resolve_mission_difficulty(map_filepath, &lobby.selected_difficulty, &maps)
            else {
                warn!(
                    "MULTIPLAYER_MISSION_START_UNKNOWN_DIFFICULTY: unable to resolve mission difficulty for map '{}' with lobby-selected difficulty '{}'",
                    map_filepath, lobby.selected_difficulty
                );
                continue;
            };

            let manifest = maybe_manifest.cloned().unwrap_or_else(|| LobbyVanManifest {
                difficulty_id: selected_difficulty.to_string(),
                loaners: agency_loaners(selected_difficulty),
                pledges: Vec::new(),
            });

            if free_agency_gear.is_none() {
                if let Some(map_entry) = maps.maps.iter().find(|map| map.path == *map_filepath) {
                    let md = &map_entry.mission_data;
                    let (_, required_coverage) = uncareer_core::economy::resolve_contract_terms(
                        md.mission_reward_base,
                        md.required_deposit,
                        md.is_campaign_mission,
                        selected_difficulty,
                    );
                    if required_coverage > 0 {
                        let leader_reserve = reserves
                            .as_deref()
                            .and_then(|r| r.0.get(&sender_uuid).copied())
                            .unwrap_or(0)
                            .max(0);
                        if leader_reserve < required_coverage {
                            let reason = format!(
                                "Insufficient Insurance Reserve: need ${required_coverage} Required Coverage (have ${leader_reserve})."
                            );
                            warn!("RequestStartMission rejected: {}", reason);
                            ev_rejected.write(ToClients {
                                mode: SendMode::Direct(msg.client_id),
                                message: MissionStartRejected { reason },
                            });
                            continue;
                        }
                    }
                }

                let missing = missing_required_evidence_tools(selected_difficulty, &manifest);
                if !missing.is_empty() {
                    let names: Vec<&'static str> = missing.iter().map(|k| k.human_name()).collect();
                    let reason = format!("Missing required evidence tool(s): {}", names.join(", "));
                    warn!("RequestStartMission rejected: {}", reason);
                    ev_rejected.write(ToClients {
                        mode: SendMode::Direct(msg.client_id),
                        message: MissionStartRejected { reason },
                    });
                    continue;
                }
            }

            // Watchpoint #6: if a previous mission is still in TearingDown,
            // force-finalize teardown so fast mission restarts never collide.
            if *sim_state.get() == SimulationState::TearingDown {
                warn!(
                    "RequestStartMission arrived during TearingDown — forcing transition to Unloaded"
                );
                next_sim_state.set(SimulationState::Unloaded);
            }
            for old_sel in q_old_selected.iter() {
                commands.entity(old_sel).despawn();
            }
            for old_locked in q_old_locked.iter() {
                commands.entity(old_locked).despawn();
            }
            if selected_difficulty != current_difficulty.0 {
                info!(
                    "MULTIPLAYER_MISSION_START_DIFFICULTY_SYNC: syncing authoritative CurrentDifficulty from {:?} to resolved mission difficulty {:?}",
                    current_difficulty.0, selected_difficulty
                );
                current_difficulty.0 = selected_difficulty;
            }
            info!(
                "MULTIPLAYER_MISSION_START_SERVER: map='{}' seed={} lobby_selected_difficulty='{}' resolved_mission_difficulty={:?} authoritative_current_difficulty_before={:?} authoritative_current_difficulty_after={:?}",
                map_filepath,
                msg.message.map_seed,
                lobby.selected_difficulty,
                selected_difficulty,
                previous_current_difficulty,
                current_difficulty.0
            );
            if selected_difficulty != current_difficulty.0 {
                warn!(
                    "MULTIPLAYER_MISSION_START_DIFFICULTY_MISMATCH: mission is starting with lobby difficulty {:?}, but authoritative CurrentDifficulty is {:?} even after sync. Ghost selection and other mission systems will read the resource value.",
                    selected_difficulty, current_difficulty.0
                );
            }

            let mission_id = Uuid::new_v4();
            let include_pledges = free_agency_gear.is_none();
            let mut entries = Vec::with_capacity(
                manifest.loaners.len()
                    + if include_pledges {
                        manifest.pledges.len()
                    } else {
                        0
                    },
            );
            for &kind in &manifest.loaners {
                entries.push(VanManifestEntry {
                    owner_uuid: None,
                    kind,
                });
            }
            if include_pledges {
                for pledge in &manifest.pledges {
                    entries.push(VanManifestEntry {
                        owner_uuid: Some(pledge.owner_uuid),
                        kind: pledge.kind,
                    });
                }
            }

            info!(
                "Starting mission: {} (mission_id={}, locked_entries={})",
                map_filepath,
                mission_id,
                entries.len()
            );
            current_map_seed.0 = msg.message.map_seed;
            ev_load.write(LoadLevelEvent {
                map_filepath: map_filepath.clone(),
            });
            next_app_state.set(UIContextState::MissionLoading);
            // Replicate mission info and locked gear manifest to connected clients.
            commands.spawn((
                Replicated,
                SelectedMission {
                    map_path: map_filepath.clone(),
                    map_seed: msg.message.map_seed,
                    difficulty_id: selected_difficulty.to_string(),
                },
                LockedVanManifest {
                    mission_id,
                    entries,
                },
            ));
        }
    }
}

fn handle_request_end_mission(
    mut commands: Commands,
    mut reader: MessageReader<FromClient<RequestEndMission>>,
    q_lobby: Query<&LobbyInfo>,
    q_van_entry: Query<&Position, With<VanEntryPoint>>,
    uuid_map: Res<ClientUuidMap>,
    mission_end_requested: Res<MissionEndRequested>,
    mut ev_mission: MessageWriter<MissionEvent>,
    mut ev_replicated_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
) {
    for msg in reader.read() {
        let Some(sender_uuid) = client_uuid(msg.client_id, &uuid_map) else {
            continue;
        };
        for lobby in q_lobby.iter() {
            let allowed = match msg.message.reason {
                MissionEndReason::LeaderAborted => Some(sender_uuid) == lobby.leader_uuid,
                MissionEndReason::TruckExitInitiated => mission_end_requested.0,
            };

            if !allowed {
                warn!(
                    "RequestEndMission {:?} rejected for sender {:?}",
                    msg.message.reason, sender_uuid
                );
                continue;
            }

            info!(
                "RequestEndMission {:?} accepted from sender {:?}",
                msg.message.reason, sender_uuid
            );
            match msg.message.reason {
                MissionEndReason::LeaderAborted => {
                    commands.insert_resource(crate::systems::ghost::MissionAbortedByLeader);
                }
                MissionEndReason::TruckExitInitiated => {
                    commands.remove_resource::<crate::systems::ghost::MissionAbortedByLeader>();
                }
            }
            let position = q_van_entry.iter().next().map(|p| [p.x, p.y, p.z]);
            ev_replicated_sound.write(ToClients {
                mode: SendMode::Broadcast,
                message: ReplicatedSoundEvent {
                    sound_file: "sounds/effects-dingdingding.ogg".to_string(),
                    volume: 1.0,
                    position,
                    triggerer: to_owner_id(msg.client_id),
                    zone: Some(1), // Matches untruck_core::components::in_truck::TRUCK_ACOUSTIC_ZONE
                },
            });
            ev_mission.write(MissionEvent::End);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifo_trim_removes_newest_pledges_above_cap() {
        let p1 = Uuid::new_v4();
        let p2 = Uuid::new_v4();
        let mut manifest = LobbyVanManifest {
            difficulty_id: Difficulty::TutorialChapter1.to_string(),
            loaners: agency_loaners(Difficulty::TutorialChapter1), // includes 1 Thermometer (cap 2)
            pledges: vec![
                VanGearPledge {
                    owner_uuid: p1,
                    kind: GearKind::Thermometer,
                },
                VanGearPledge {
                    owner_uuid: p2,
                    kind: GearKind::Thermometer,
                },
            ],
        };

        let trimmed = lifo_trim_manifest_pledges(&mut manifest);
        assert_eq!(trimmed, 1);
        assert_eq!(manifest.pledges.len(), 1);
        assert_eq!(manifest.pledges[0].owner_uuid, p1);
    }

    #[test]
    fn stake_and_auto_pack_respect_snapshot_and_caps() {
        let p1 = Uuid::new_v4();
        let mut snapshots = LobbyLockerSnapshots::default();
        let mut locker = HashMap::new();
        locker.insert(GearKind::Thermometer, 1);
        locker.insert(GearKind::EMFMeter, 1);
        snapshots.0.insert(p1, locker);

        let mut manifest = LobbyVanManifest {
            difficulty_id: Difficulty::StandardChallenge.to_string(),
            loaners: agency_loaners(Difficulty::StandardChallenge),
            pledges: Vec::new(),
        };

        // Not owned -> rejected
        assert!(!can_stake_one(
            &manifest,
            &snapshots,
            None,
            p1,
            GearKind::UVTorch
        ));
        // Owned -> allowed once
        assert!(can_stake_one(
            &manifest,
            &snapshots,
            None,
            p1,
            GearKind::Thermometer
        ));
        manifest.pledges.push(VanGearPledge {
            owner_uuid: p1,
            kind: GearKind::Thermometer,
        });
        assert!(!can_stake_one(
            &manifest,
            &snapshots,
            None,
            p1,
            GearKind::Thermometer
        ));

        // Spec 25: covered_loadout_cap(0) = $1,000 blocks stacking beyond $1,000 until reserve grows.
        snapshots
            .0
            .entry(p1)
            .or_default()
            .insert(GearKind::QuartzStone, 4);
        manifest.pledges.push(VanGearPledge {
            owner_uuid: p1,
            kind: GearKind::QuartzStone, // $480 (total $525)
        });
        assert!(!can_stake_one(
            &manifest,
            &snapshots,
            None,
            p1,
            GearKind::QuartzStone // +$480 = $1,005 > $1,000 -> rejected!
        ));
        let mut reserves = LobbyInsuranceReserves::default();
        reserves.0.insert(p1, 100); // cap = $1,200
        assert!(can_stake_one(
            &manifest,
            &snapshots,
            Some(&reserves),
            p1,
            GearKind::QuartzStone // $1,005 <= $1,200 -> allowed!
        ));

        let missing = missing_required_evidence_tools(Difficulty::TutorialChapter1, &manifest);
        assert_eq!(missing, vec![GearKind::EMFMeter]);
    }

    fn setup_lobby_rpc_test_app(
        map_path: &str,
        difficulty: Difficulty,
        phase: ServerGamePhase,
    ) -> (App, Entity, Uuid, Entity) {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.insert_state(UIContextState::Lobby);
        app.insert_state(SimulationState::Unloaded);
        app.insert_resource(CurrentDifficulty(difficulty));
        app.init_resource::<CurrentMapSeed>();
        app.init_resource::<LobbyLockerSnapshots>();
        app.init_resource::<LobbyInsuranceReserves>();

        let mut maps = Maps::default();
        maps.maps.push(untmxmap_core::types::root::map::Map {
            name: "Test Map".to_string(),
            path: map_path.to_string(),
            handle: Handle::default(),
            mission_data: untmxmap_core::types::mission_data::TmxMissionData {
                id: map_path.to_string(),
                map_filepath: map_path.to_string(),
                display_name: "Test Map".to_string(),
                flavor_text: String::new(),
                order: String::new(),
                difficulty,
                is_campaign_mission: false,
                preview_image_path: String::new(),
                location_name: String::new(),
                location_address: String::new(),
                mission_reward_base: 0,
                required_deposit: 0,
                grade_a_score_threshold: 1000,
                grade_b_score_threshold: 500,
                grade_c_score_threshold: 250,
                grade_d_score_threshold: 125,
                min_player_level: 0,
                usable_area_m2: None,
            },
        });
        app.insert_resource(maps);

        let client_ent = app
            .world_mut()
            .spawn(ConnectedClient { max_size: 1024 })
            .id();
        let player_uuid = Uuid::new_v4();
        let mut uuid_map = ClientUuidMap::default();
        uuid_map.0.insert(OwnerId::Client(client_ent), player_uuid);
        app.insert_resource(uuid_map);

        let lobby_ent = app
            .world_mut()
            .spawn((
                LobbyInfo {
                    players: vec![LobbyPlayerInfo {
                        player_uuid,
                        current_socket: Some(OwnerId::Client(client_ent)),
                        tint_color_index: 0,
                        connected: true,
                        nickname: None,
                    }],
                    selected_map: Some(map_path.to_string()),
                    selected_difficulty: difficulty.to_string(),
                    leader_uuid: Some(player_uuid),
                },
                phase,
                LobbyVanManifest {
                    difficulty_id: difficulty.to_string(),
                    loaners: agency_loaners(difficulty),
                    pledges: Vec::new(),
                },
            ))
            .id();

        app.add_message::<FromClient<RequestSelectDifficulty>>();
        app.add_message::<FromClient<ReportLockerSnapshot>>();
        app.add_message::<FromClient<ReportInsuranceReserve>>();
        app.add_message::<FromClient<RequestStakeGear>>();
        app.add_message::<FromClient<RequestUnstashGear>>();
        app.add_message::<FromClient<RequestClearMyStakedGear>>();
        app.add_message::<FromClient<RequestAutoPackRequired>>();
        app.add_message::<FromClient<RequestStartMission>>();
        app.add_message::<LoadLevelEvent>();
        app.add_message::<ToClients<MissionStartRejected>>();
        app.add_message::<PlayerNetworkDisconnected>();
        app.add_observer(on_client_disconnected);
        app.add_systems(
            Update,
            (
                handle_request_select_difficulty,
                handle_report_locker_snapshot,
                handle_report_insurance_reserve,
                handle_request_stake_gear,
                handle_request_unstash_gear,
                handle_request_clear_my_staked_gear,
                handle_request_auto_pack_required,
                handle_request_start_mission,
            )
                .chain(),
        );

        (app, client_ent, player_uuid, lobby_ent)
    }

    #[test]
    fn report_locker_snapshot_saturates_without_overflow_panic() {
        let (mut app, client_ent, player_uuid, _lobby_ent) = setup_lobby_rpc_test_app(
            "maps/test.tmx",
            Difficulty::StandardChallenge,
            ServerGamePhase::Lobby,
        );

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: ReportLockerSnapshot {
                locker_counts: vec![
                    (GearKind::Thermometer, u32::MAX - 5),
                    (GearKind::Thermometer, 100),
                ],
            },
        });
        app.update();

        let snaps = app.world().resource::<LobbyLockerSnapshots>();
        assert_eq!(
            snaps
                .0
                .get(&player_uuid)
                .and_then(|m| m.get(&GearKind::Thermometer))
                .copied(),
            Some(u32::MAX)
        );
    }

    #[test]
    fn dev_free_agency_gear_refuses_staking_and_omits_pledges_from_locked_manifest() {
        let (mut app, client_ent, player_uuid, lobby_ent) = setup_lobby_rpc_test_app(
            "maps/test.tmx",
            Difficulty::StandardChallenge,
            ServerGamePhase::Lobby,
        );
        app.insert_resource(DevFreeAgencyGear);

        // Seed a pre-existing pledge and locker snapshot to prove neither staking nor pre-existing
        // pledges leak personal items into LockedVanManifest when DevFreeAgencyGear is active.
        app.world_mut()
            .get_mut::<LobbyVanManifest>(lobby_ent)
            .unwrap()
            .pledges
            .push(VanGearPledge {
                owner_uuid: player_uuid,
                kind: GearKind::QuartzStone,
            });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: ReportLockerSnapshot {
                locker_counts: vec![(GearKind::Thermometer, 2)],
            },
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: RequestStakeGear {
                kind: GearKind::Thermometer,
            },
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: RequestStartMission { map_seed: 7 },
        });
        app.update();

        let lobby_manifest = app.world().get::<LobbyVanManifest>(lobby_ent).unwrap();
        assert!(
            !lobby_manifest
                .pledges
                .iter()
                .any(|p| p.kind == GearKind::Thermometer),
            "RequestStakeGear must be refused under DevFreeAgencyGear"
        );

        let locked = app
            .world_mut()
            .query::<&LockedVanManifest>()
            .single(app.world())
            .expect("LockedVanManifest should spawn");
        assert!(
            locked.entries.iter().all(|e| e.owner_uuid.is_none()),
            "LockedVanManifest must contain zero personal owner_uuid pledges under DevFreeAgencyGear"
        );
    }

    #[test]
    fn request_start_mission_rejects_non_lobby_phase_and_formats_human_gear_names() {
        // Case A: Non-Lobby phase (teardown grace) sends MissionStartRejected instead of silent ignore.
        let (mut app, client_ent, _player_uuid, _lobby_ent) = setup_lobby_rpc_test_app(
            "maps/test.tmx",
            Difficulty::StandardChallenge,
            ServerGamePhase::Concluding,
        );
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: RequestStartMission { map_seed: 1 },
        });
        app.update();

        let msgs = app
            .world()
            .resource::<Messages<ToClients<MissionStartRejected>>>();
        let mut cursor = msgs.get_cursor();
        let rejected: Vec<_> = cursor.read(msgs).collect();
        assert_eq!(rejected.len(), 1);
        assert!(rejected[0].message.reason.contains("Concluding"));

        // Case B: Missing required evidence tools use human-readable names (not raw enum Debug names).
        let (mut app2, client_ent2, _player_uuid2, _lobby_ent2) = setup_lobby_rpc_test_app(
            "maps/test.tmx",
            Difficulty::StandardChallenge,
            ServerGamePhase::Lobby,
        );
        app2.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent2),
            message: RequestStartMission { map_seed: 2 },
        });
        app2.update();

        let msgs2 = app2
            .world()
            .resource::<Messages<ToClients<MissionStartRejected>>>();
        let mut cursor2 = msgs2.get_cursor();
        let rejected2: Vec<_> = cursor2.read(msgs2).collect();
        assert_eq!(rejected2.len(), 1);
        assert!(rejected2[0].message.reason.contains("EMF Meter"));
        assert!(rejected2[0].message.reason.contains("UV Torch"));
        assert!(!rejected2[0].message.reason.contains("EMFMeter"));
        assert!(!rejected2[0].message.reason.contains("UVTorch"));
    }

    #[test]
    fn locked_manifest_blocks_rpc_mutations_and_disconnect_stripping_during_mission_loading() {
        let (mut app, client_ent, player_uuid, lobby_ent) = setup_lobby_rpc_test_app(
            "maps/test.tmx",
            Difficulty::StandardChallenge,
            ServerGamePhase::Lobby,
        );
        app.world_mut()
            .get_mut::<LobbyVanManifest>(lobby_ent)
            .unwrap()
            .pledges
            .push(VanGearPledge {
                owner_uuid: player_uuid,
                kind: GearKind::Thermometer,
            });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: ReportLockerSnapshot {
                locker_counts: vec![
                    (GearKind::Thermometer, 1),
                    (GearKind::EMFMeter, 1),
                    (GearKind::UVTorch, 1),
                ],
            },
        });
        app.update();

        // Simulate MissionLoading after launch started: SelectedMission + LockedVanManifest exist
        // while ServerGamePhase is still Lobby.
        app.world_mut().spawn((
            SelectedMission {
                map_path: "maps/test.tmx".to_string(),
                map_seed: 9,
                difficulty_id: Difficulty::StandardChallenge.to_string(),
            },
            LockedVanManifest {
                mission_id: Uuid::new_v4(),
                entries: vec![VanManifestEntry {
                    owner_uuid: Some(player_uuid),
                    kind: GearKind::Thermometer,
                }],
            },
        ));

        // Attempt all mutating RPCs during MissionLoading.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: RequestStakeGear {
                kind: GearKind::EMFMeter,
            },
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: RequestUnstashGear {
                kind: GearKind::Thermometer,
            },
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: RequestClearMyStakedGear,
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: RequestAutoPackRequired,
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: RequestSelectDifficulty {
                difficulty_id: Difficulty::MasterChallenge.to_string(),
            },
        });
        app.update();

        let manifest = app.world().get::<LobbyVanManifest>(lobby_ent).unwrap();
        assert_eq!(manifest.pledges.len(), 1);
        assert_eq!(manifest.pledges[0].kind, GearKind::Thermometer);
        assert_eq!(
            manifest.difficulty_id,
            Difficulty::StandardChallenge.to_string()
        );

        // Disconnecting during MissionLoading must soft-disconnect rather than stripping pledges/player.
        app.world_mut()
            .entity_mut(client_ent)
            .remove::<ConnectedClient>();
        app.update();

        let lobby = app.world().get::<LobbyInfo>(lobby_ent).unwrap();
        assert_eq!(lobby.players.len(), 1);
        assert!(!lobby.players[0].connected);
        let manifest_after = app.world().get::<LobbyVanManifest>(lobby_ent).unwrap();
        assert_eq!(manifest_after.pledges.len(), 1);
        assert_eq!(manifest_after.pledges[0].kind, GearKind::Thermometer);
    }
}
