#[cfg(not(target_arch = "wasm32"))]
use std::net::UdpSocket;
use std::net::{SocketAddr, ToSocketAddrs};

use crate::resources::{PendingMemoryClientSocket, PendingMemoryServerSocket, TransportConfig};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use bevy::prelude::*;
#[cfg(not(target_arch = "wasm32"))]
use bevy_renet2::netcode::NativeSocket;
use bevy_renet2::netcode::{ClientAuthentication, NetcodeClientTransport};
use bevy_renet2::netcode::{NetcodeServerTransport, ServerAuthentication, ServerSetupConfig};
use bevy_renet2::prelude::{RenetClient, RenetServer};
use bevy_replicon::prelude::{ClientTriggerExt, ProtocolHash, RepliconChannels};
use bevy_replicon_renet2::RenetChannelsExt;
use bevy_replicon_renet2::renet2::ConnectionConfig;

use uncommon_states_core::UIContextState;
use unhub_client::tickets::{ConnectionTicket, encode_ticket};
use unprofile_core::profile::RuntimeInstallationId;
use unreplicon_core::messages::ConnectionTicketMessage;
use unreplicon_core::resources::{
    AuthorityRole, ClientConnectionMode, DisconnectRequest, HostGone, RoomIdentification,
    SessionOrigin,
};

/// Current wall-clock time since Unix epoch (WASM-safe via `web-time`).
pub(crate) fn current_unix_time() -> std::time::Duration {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// Unique identifier for this game's protocol version.
/// Clients and servers with different values cannot connect to each other.
const PROTOCOL_ID: u64 = 0x556e_6861_756e_7465;

/// Maximum simultaneous connections a server will accept.
#[cfg(not(target_arch = "wasm32"))]
const MAX_CLIENTS: usize = 32;

pub(super) fn app_setup(app: &mut App) {
    let condition = (resource_exists::<RuntimeInstallationId>.or(resource_exists::<AuthorityRole>))
        .and(not(resource_exists::<NetcodeClientTransport>))
        .and(not(resource_exists::<NetcodeServerTransport>));

    app.add_message::<unreplicon_core::messages::HubConnectionFailed>();
    app.add_systems(Update, startup_transport_system.run_if(condition));
    app.add_systems(Update, monitor_renet_client_status);
    app.add_systems(Update, monitor_renet_server_clients);
    app.add_systems(Update, handle_disconnect_request);
    app.add_systems(Update, handle_hub_connection_request);
    app.add_systems(Update, send_ticket_on_connection);
}

fn handle_disconnect_request(
    mut ev: MessageReader<DisconnectRequest>,
    mut commands: Commands,
    q_replicated: Query<Entity, With<bevy_replicon::prelude::Replicated>>,
    netcode_transport: Option<ResMut<NetcodeClientTransport>>,
    mut room_ident: Option<ResMut<RoomIdentification>>,
    mut host_gone: Option<ResMut<HostGone>>,
) {
    if ev.is_empty() {
        return;
    }
    ev.clear();

    warn!(
        "DisconnectRequest received — tearing down client transport and returning to solo EmbeddedServer"
    );

    if let Some(mut transport) = netcode_transport {
        transport.disconnect();
    }

    commands.remove_resource::<RenetClient>();
    commands.remove_resource::<NetcodeClientTransport>();
    commands.remove_resource::<PendingMemoryClientSocket>();
    commands.insert_resource(TransportConfig::SoloMemory);
    commands.insert_resource(SessionOrigin::Campaign);
    commands.insert_resource(ClientConnectionMode::Solo);

    for entity in q_replicated.iter() {
        commands.entity(entity).despawn();
    }

    if let Some(ref mut ident) = room_ident {
        ident.code = None;
        ident.secret = None;
    }
    if let Some(ref mut hg) = host_gone {
        hg.0 = false;
    }
}

/// Validates and decodes a 64-character ASCII hex SHA-256 certificate hash.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn parse_cert_hash(hash: &str) -> Result<[u8; 32], &'static str> {
    if !hash.is_ascii() || hash.len() != 64 {
        return Err("cert_hash must be 64 ASCII hex characters");
    }
    if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("cert_hash contains invalid hex characters");
    }
    let mut out = [0u8; 32];
    let (chunks, _) = hash.as_bytes().as_chunks::<2>();
    for (idx, pair) in chunks.iter().enumerate() {
        let hex = std::str::from_utf8(pair).map_err(|_| "cert_hash is not valid UTF-8")?;
        out[idx] = u8::from_str_radix(hex, 16).map_err(|_| "cert_hash contains invalid hex")?;
    }
    Ok(out)
}

/// Computes `(native_udp, webtransport_udp)` ports with `u16` overflow checks.
pub(crate) fn compute_stride2_ports(base_port: u16) -> Option<(u16, u16)> {
    let wt_port = base_port.checked_add(1)?;
    Some((base_port, wt_port))
}

fn build_join_client_transport(
    address: &str,
    ticket: Option<&String>,
    cert_hash: Option<&str>,
    installation_uuid: uuid::Uuid,
    current_time: std::time::Duration,
) -> Result<(NetcodeClientTransport, bool), String> {
    let server_addr: SocketAddr = match address.to_socket_addrs() {
        Ok(mut addrs) => match addrs.find(|a| a.is_ipv4()) {
            Some(a) => a,
            None => {
                return Err(format!(
                    "DNS resolution returned no IPv4 addresses for '{address}'"
                ));
            }
        },
        Err(e) => return Err(format!("Invalid server address '{address}': {e}")),
    };

    let client_id = installation_uuid.as_u128() as u64;

    let user_data = if let Some(t_str) = ticket {
        let mut data = [0u8; bevy_renet2::netcode::NETCODE_USER_DATA_BYTES];
        if let Ok(decoded) = B64.decode(t_str.as_bytes()) {
            if decoded.len() == data.len() {
                data.copy_from_slice(&decoded);
                Some(data)
            } else {
                error!("Received ticket of invalid length");
                None
            }
        } else {
            error!("Failed to parse Base64 ticket");
            None
        }
    } else {
        warn!("Hub seems to have sent no ticket and we are creating a default one");
        let ticket = ConnectionTicket {
            room_code: ":DIRECT".to_string(),
            installation_id: installation_uuid,
            player_uuid: installation_uuid,
            exp: u64::MAX,
        };
        Some(encode_ticket(&ticket, "").unwrap_or([0u8; 256]))
    };

    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = cert_hash;
        let authentication = ClientAuthentication::Unsecure {
            protocol_id: PROTOCOL_ID,
            client_id,
            server_addr,
            user_data,
            socket_id: 0,
        };

        let socket = UdpSocket::bind("0.0.0.0:0")
            .map_err(|e| format!("Failed to bind UDP socket for client: {e}"))?;
        let native_socket = NativeSocket::new(socket)
            .map_err(|e| format!("Failed to wrap client UDP socket: {e}"))?;
        let transport = NetcodeClientTransport::new(current_time, authentication, native_socket)
            .map_err(|e| format!("Failed to create netcode client transport: {e}"))?;
        Ok((transport, false))
    }

    #[cfg(target_arch = "wasm32")]
    {
        use bevy_renet2::netcode::{
            WebTransportClient, WebTransportClientConfig,
            webtransport_is_available_with_cert_hashes,
        };
        let ip_addr = server_addr.ip();
        let Some((_, wt_port)) = compute_stride2_ports(server_addr.port()) else {
            return Err(format!(
                "Server base port {} overflows u16 for WebTransport offset",
                server_addr.port()
            ));
        };

        if !webtransport_is_available_with_cert_hashes() {
            return Err(
                "WebTransport (UDP) is required to play in the browser, but your browser does not support WebTransport with certificate hashes. Please use a Chromium-based or WebTransport-capable browser."
                    .to_string(),
            );
        }

        let wt_addr = SocketAddr::new(ip_addr, wt_port);
        let authentication = ClientAuthentication::Unsecure {
            protocol_id: PROTOCOL_ID,
            client_id,
            server_addr: wt_addr,
            user_data,
            socket_id: 1,
        };

        let Some(hash) = cert_hash else {
            return Err(
                "Missing server cert_hash; refusing to open WebTransport without certificate pinning"
                    .to_string(),
            );
        };
        let hash_arr = parse_cert_hash(hash)
            .map_err(|e| format!("Invalid server cert_hash for WebTransport: {e}"))?;
        let server_cert_hashes = vec![bevy_renet2::netcode::ServerCertHash { hash: hash_arr }];

        let config = WebTransportClientConfig {
            server_dest: wt_addr.into(),
            congestion_control: Default::default(),
            server_cert_hashes,
        };
        let socket = WebTransportClient::new(config);
        let transport = NetcodeClientTransport::new(current_time, authentication, socket)
            .map_err(|e| format!("Failed to create WebTransport client transport: {e}"))?;
        Ok((transport, false))
    }
}

fn handle_hub_connection_request(
    mut ev: MessageReader<unreplicon_core::messages::HubConnectionRequested>,
    mut ev_failed: MessageWriter<unreplicon_core::messages::HubConnectionFailed>,
    mut commands: Commands,
    channels: Res<RepliconChannels>,
    installation_id: Option<Res<RuntimeInstallationId>>,
    netcode_transport: Option<ResMut<NetcodeClientTransport>>,
    q_replicated: Query<Entity, With<bevy_replicon::prelude::Replicated>>,
) {
    let Some(req) = ev.read().last() else {
        return;
    };

    info!(
        "handle_hub_connection_request: attempting to connect to Hub room at {}",
        req.address
    );

    let Some(installation_id) = installation_id else {
        let err = "RuntimeInstallationId must exist for clients joining via Hub".to_string();
        error!("{err}");
        ev_failed.write(unreplicon_core::messages::HubConnectionFailed { reason: err });
        return;
    };

    let current_time = current_unix_time();
    let connection_config =
        ConnectionConfig::from_channels(channels.server_configs(), channels.client_configs());

    // Validate address, ticket, cert_hash, and socket creation BEFORE tearing down
    // the existing solo transport or replicated entities.
    let (transport, has_reliable_socket) = match build_join_client_transport(
        &req.address,
        req.ticket.as_ref(),
        req.cert_hash.as_deref(),
        installation_id.0,
        current_time,
    ) {
        Ok(res) => res,
        Err(err) => {
            error!("handle_hub_connection_request: {err}");
            ev_failed.write(unreplicon_core::messages::HubConnectionFailed { reason: err });
            return;
        }
    };

    // Watchpoint #5: tear down existing solo transport & despawn all stale
    // replicated entities (especially local LobbyInfo) BEFORE connecting to the
    // remote server so await_lobby_then_transition cannot fire early.
    if let Some(mut old_transport) = netcode_transport {
        old_transport.disconnect();
    }
    commands.remove_resource::<RenetClient>();
    commands.remove_resource::<NetcodeClientTransport>();
    commands.remove_resource::<PendingMemoryClientSocket>();
    for entity in q_replicated.iter() {
        commands.entity(entity).despawn();
    }

    commands.insert_resource(RenetClient::new(connection_config, has_reliable_socket));
    commands.insert_resource(transport);
    commands.insert_resource(TransportConfig::Join {
        address: req.address.clone(),
        ticket: req.ticket.clone(),
        cert_hash: req.cert_hash.clone(),
    });
    commands.insert_resource(SessionOrigin::MultiplayerLobby);
    commands.insert_resource(ClientConnectionMode::RemoteJoin);
    info!("handle_hub_connection_request: switched transport to remote Hub Join");
}

fn startup_transport_system(
    transport_config: Res<TransportConfig>,
    channels: Res<RepliconChannels>,
    installation_id: Option<Res<RuntimeInstallationId>>,
    pending_mem_server: Option<Res<PendingMemoryServerSocket>>,
    pending_mem_client: Option<Res<PendingMemoryClientSocket>>,
    mut commands: Commands,
) {
    let current_time = current_unix_time();

    let connection_config =
        ConnectionConfig::from_channels(channels.server_configs(), channels.client_configs());

    match &*transport_config {
        TransportConfig::MemoryServer => {
            let Some(pending) = pending_mem_server else {
                return;
            };
            let Some(mem_socket) = pending.take() else {
                return;
            };
            let server_config = ServerSetupConfig {
                current_time,
                max_clients: 2,
                protocol_id: PROTOCOL_ID,
                socket_addresses: vec![vec![renet2_netcode::in_memory_server_addr()]],
                authentication: ServerAuthentication::Unsecure,
            };
            let transport = match NetcodeServerTransport::new(server_config, mem_socket) {
                Ok(t) => t,
                Err(e) => {
                    error!("Failed to create in-memory netcode server transport: {e}");
                    return;
                }
            };
            commands.insert_resource(RenetServer::new(connection_config));
            commands.insert_resource(transport);
            commands.remove_resource::<PendingMemoryServerSocket>();
            info!("Replicon transport: embedded MemorySocketServer started (socket_id=0)");
        }
        TransportConfig::SoloMemory | TransportConfig::MemoryClient { .. } => {
            let socket_id = match &*transport_config {
                TransportConfig::SoloMemory => 0,
                TransportConfig::MemoryClient { socket_id } => *socket_id,
                _ => unreachable!(),
            };
            let Some(pending) = pending_mem_client else {
                return;
            };
            let Some(installation_id) = installation_id else {
                return;
            };
            let Some(mem_socket) = pending.take() else {
                return;
            };
            let client_id = installation_id.0.as_u128() as u64;
            let ticket = ConnectionTicket {
                room_code: ":DIRECT".to_string(),
                installation_id: installation_id.0,
                player_uuid: installation_id.0,
                exp: u64::MAX,
            };
            let user_data = Some(encode_ticket(&ticket, "").unwrap_or([0u8; 256]));
            let authentication = ClientAuthentication::Unsecure {
                protocol_id: PROTOCOL_ID,
                client_id,
                server_addr: renet2_netcode::in_memory_server_addr(),
                user_data,
                socket_id,
            };
            let transport =
                match NetcodeClientTransport::new(current_time, authentication, mem_socket) {
                    Ok(t) => t,
                    Err(e) => {
                        error!("Failed to create in-memory netcode client transport: {e}");
                        return;
                    }
                };
            // Watchpoint #2: new_memory_sockets(vec![1], encrypted=true, reliable=false)
            // MUST be paired with has_reliable_socket=false.
            commands.insert_resource(RenetClient::new(connection_config, false));
            commands.insert_resource(transport);
            commands.remove_resource::<PendingMemoryClientSocket>();
            info!(
                "Replicon transport: MemorySocketClient connecting (socket_id={socket_id}, client_id={client_id})"
            );
        }
        TransportConfig::PeerHost {
            port,
            bind_addresses,
        } => {
            #[cfg(target_arch = "wasm32")]
            {
                let _ = (port, bind_addresses);
                panic!("PeerHost is not supported on WASM");
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let Some((port, wt_port)) = compute_stride2_ports(*port) else {
                    error!(
                        "PeerHost base port {} overflows u16 when assigning WebTransport port",
                        *port
                    );
                    return;
                };

                let mut native_public_addrs = vec![
                    SocketAddr::from(([0, 0, 0, 0], port)),
                    SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 0], port)),
                ];
                let mut wt_public_addrs = vec![SocketAddr::from(([0, 0, 0, 0], wt_port))];

                for addr_str in bind_addresses {
                    match addr_str.parse::<SocketAddr>() {
                        Ok(addr) => {
                            let Some((base_p, wt_p)) = compute_stride2_ports(addr.port()) else {
                                warn!(
                                    "Bind address '{}' port {} overflows u16 for stride-2 ports; skipping",
                                    addr_str,
                                    addr.port()
                                );
                                continue;
                            };
                            native_public_addrs.push(SocketAddr::new(addr.ip(), base_p));
                            wt_public_addrs.push(SocketAddr::new(addr.ip(), wt_p));
                        }
                        Err(_) => {
                            if let Ok(ip) = addr_str.parse::<std::net::IpAddr>() {
                                native_public_addrs.push(SocketAddr::new(ip, port));
                                wt_public_addrs.push(SocketAddr::new(ip, wt_port));
                            } else {
                                warn!("Invalid bind address: {}", addr_str);
                            }
                        }
                    }
                }

                let mut socket_addresses = vec![native_public_addrs, wt_public_addrs];
                let maybe_mem_socket = pending_mem_server.as_ref().and_then(|p| p.take());
                if maybe_mem_socket.is_some() {
                    socket_addresses.push(vec![renet2_netcode::in_memory_server_addr()]);
                }

                let server_config = ServerSetupConfig {
                    current_time,
                    max_clients: MAX_CLIENTS,
                    protocol_id: PROTOCOL_ID,
                    socket_addresses,
                    authentication: ServerAuthentication::Unsecure,
                };

                let native_addr = SocketAddr::from(([0, 0, 0, 0], port));
                let native_socket = match UdpSocket::bind(native_addr) {
                    Ok(s) => s,
                    Err(e) => {
                        error!("Failed to bind UDP socket on {native_addr}: {e}");
                        return;
                    }
                };
                let native_socket = match bevy_renet2::netcode::NativeSocket::new(native_socket) {
                    Ok(s) => s,
                    Err(e) => {
                        error!("Failed to wrap server UDP socket on {native_addr}: {e}");
                        return;
                    }
                };

                static SERVER_RUNTIME: std::sync::LazyLock<tokio::runtime::Runtime> =
                    std::sync::LazyLock::new(|| {
                        tokio::runtime::Builder::new_multi_thread()
                            .worker_threads(2)
                            .enable_all()
                            .build()
                            .expect("Failed to create Transport Tokio Runtime")
                    });
                let tokio_handle = SERVER_RUNTIME.handle().clone();

                let wt_addr = SocketAddr::from(([0, 0, 0, 0], wt_port));
                let (wt_config, cert_hash) =
                    match renet2_netcode::WebTransportServerConfig::new_selfsigned(
                        wt_addr,
                        MAX_CLIENTS,
                    ) {
                        Ok(res) => res,
                        Err(e) => {
                            error!(
                                "Failed to generate self-signed WebTransport config on {wt_addr}: {e}"
                            );
                            return;
                        }
                    };
                let wt_socket = match renet2_netcode::WebTransportServer::new(
                    wt_config,
                    tokio_handle.clone(),
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        error!("Failed to bind WebTransportServer on {wt_addr}: {e}");
                        return;
                    }
                };

                let mut sockets = vec![
                    bevy_renet2::netcode::BoxedSocket::new(native_socket),
                    bevy_renet2::netcode::BoxedSocket::new(wt_socket),
                ];
                if let Some(mem_socket) = maybe_mem_socket {
                    sockets.push(bevy_renet2::netcode::BoxedSocket::new(mem_socket));
                    commands.remove_resource::<PendingMemoryServerSocket>();
                    info!("Replicon transport: attached MemorySocketServer at socket_id=2");
                }

                let transport =
                    match NetcodeServerTransport::new_with_sockets(server_config, sockets) {
                        Ok(t) => t,
                        Err(e) => {
                            error!("Failed to create netcode server transport: {e}");
                            return;
                        }
                    };

                // Store the generated hash so ProcMan can read it
                let hash_hex = cert_hash
                    .hash
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                commands.insert_resource(crate::resources::ServerCertHashString(hash_hex));
                commands.insert_resource(RenetServer::new(connection_config));
                commands.insert_resource(transport);
                info!("Replicon transport: listening on UDP port {port}");
            }
        }
        TransportConfig::Join {
            address,
            ticket,
            cert_hash,
        } => {
            let Some(installation_id) = installation_id else {
                error!("RuntimeInstallationId must exist for non-dedicated clients");
                return;
            };
            let client_id = installation_id.0.as_u128() as u64;
            let (transport, has_reliable_socket) = match build_join_client_transport(
                address,
                ticket.as_ref(),
                cert_hash.as_deref(),
                installation_id.0,
                current_time,
            ) {
                Ok(res) => res,
                Err(err) => {
                    error!("startup_transport_system(Join): {err}");
                    return;
                }
            };
            commands.insert_resource(RenetClient::new(connection_config, has_reliable_socket));
            commands.insert_resource(transport);
            info!("Replicon transport: connecting to {address} as client_id {client_id}");
        }
    }
}

fn monitor_renet_client_status(
    client: Option<Res<RenetClient>>,
    mut last_state: Local<u8>,
    mut host_gone: Option<ResMut<HostGone>>,
    ui_context: Option<Res<State<UIContextState>>>,
) {
    let state: u8 = match client {
        None => 0,
        Some(ref client) => {
            if client.is_connected() {
                2
            } else if client.is_disconnected() {
                3
            } else {
                1
            }
        }
    };
    if state != *last_state {
        match state {
            0 => debug!("RenetClient: resource absent (was state {})", *last_state),
            1 => info!("RenetClient: connecting to server..."),
            2 => info!("RenetClient: CONNECTED to server"),
            3 => {
                let reason = client
                    .as_ref()
                    .and_then(|client| client.disconnect_reason());
                warn!(
                    "RenetClient: DISCONNECTED from server (reason: {:?})",
                    reason
                );
                let in_active_session = ui_context.as_ref().is_none_or(|ctx| {
                    matches!(
                        ctx.get(),
                        UIContextState::Lobby
                            | UIContextState::MissionLoading
                            | UIContextState::InGame
                    )
                });
                if *last_state == 2
                    && in_active_session
                    && let Some(ref mut hg) = host_gone
                {
                    warn!("RenetClient: active session lost connection — setting HostGone(true)");
                    hg.0 = true;
                }
            }
            _ => {}
        }
        *last_state = state;
    }
}

fn monitor_renet_server_clients(server: Option<Res<RenetServer>>, mut last_count: Local<usize>) {
    let Some(server) = server else {
        return;
    };
    let count = server.clients_id().len();
    if count != *last_count {
        if count > *last_count {
            info!(
                "RenetServer: transport-level client count {} → {} (client joined at transport layer)",
                *last_count, count
            );
        } else {
            info!(
                "RenetServer: transport-level client count {} → {} (client left at transport layer)",
                *last_count, count
            );
        }
        *last_count = count;
    }
}

fn send_ticket_on_connection(
    transport_config: Res<TransportConfig>,
    installation_id: Option<Res<RuntimeInstallationId>>,
    protocol_hash: Option<Res<ProtocolHash>>,
    client: Option<Res<RenetClient>>,
    mut ticket_sent: Local<bool>,
    mut commands: Commands,
) {
    let Some(client) = client else {
        *ticket_sent = false;
        return;
    };

    if !client.is_connected() {
        *ticket_sent = false;
        return;
    }

    if *ticket_sent {
        return;
    }

    let Some(protocol_hash) = protocol_hash else {
        return;
    };

    let ticket = match &*transport_config {
        TransportConfig::Join { ticket, .. } => ticket.clone(),
        _ => None,
    };

    let ticket_str = if let Some(t) = ticket {
        t
    } else {
        if matches!(*transport_config, TransportConfig::Join { .. }) {
            warn!(
                "Trying to Join but no ticket was found - one generic will be created but this is technically not correct"
            );
        }
        let id = installation_id.as_ref().map(|i| i.0).unwrap_or_default();
        let ticket = ConnectionTicket {
            room_code: ":DIRECT".to_string(),
            installation_id: id,
            player_uuid: id,
            exp: u64::MAX,
        };
        let bytes = encode_ticket(&ticket, "").unwrap_or([0u8; 256]);
        B64.encode(bytes)
    };

    // ProtocolHash has a private field, serialize to get the value
    let Ok(hash_val) = serde_json::to_string(&*protocol_hash) else {
        error!("Failed to serialize server protocol hash");
        return;
    };
    commands.client_trigger(ConnectionTicketMessage {
        ticket: ticket_str,
        protocol_hash: hash_val,
    });

    *ticket_sent = true;
    info!("Sent ConnectionTicketMessage");
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_80min_server_uptime_rejoin() {
        let server_udp = UdpSocket::bind("127.0.0.1:0").expect("bind server UDP");
        let server_addr = server_udp.local_addr().expect("server local_addr");
        let client_udp = UdpSocket::bind("127.0.0.1:0").expect("bind client UDP");

        let uptime = Duration::from_secs(4800);
        let now = current_unix_time();
        let server_start = now.saturating_sub(uptime);

        let mut renet_server = RenetServer::new(ConnectionConfig::test());
        let mut server_transport = NetcodeServerTransport::new(
            ServerSetupConfig {
                current_time: server_start,
                max_clients: MAX_CLIENTS,
                protocol_id: PROTOCOL_ID,
                socket_addresses: vec![vec![server_addr]],
                authentication: ServerAuthentication::Unsecure,
            },
            NativeSocket::new(server_udp).expect("server NativeSocket"),
        )
        .expect("NetcodeServerTransport::new");

        // Advance server by 80 minutes of uptime before the client connects.
        let _ = server_transport.update(uptime, &mut renet_server);

        let mut renet_client = RenetClient::new(ConnectionConfig::test(), false);
        let mut client_transport = NetcodeClientTransport::new(
            current_unix_time(),
            ClientAuthentication::Unsecure {
                protocol_id: PROTOCOL_ID,
                client_id: 12345,
                server_addr,
                user_data: None,
                socket_id: 0,
            },
            NativeSocket::new(client_udp).expect("client NativeSocket"),
        )
        .expect("NetcodeClientTransport::new");

        let dt = Duration::from_millis(50);
        for _ in 0..40 {
            let _ = client_transport.update(dt, &mut renet_client);
            let _ = client_transport.send_packets(&mut renet_client);
            std::thread::sleep(Duration::from_millis(1));
            let _ = server_transport.update(dt, &mut renet_server);
            server_transport.send_packets(&mut renet_server);
            std::thread::sleep(Duration::from_millis(1));
            if client_transport.is_connected() {
                break;
            }
        }

        assert!(
            client_transport.is_connected(),
            "client should connect cleanly after 80m server uptime; disconnect_reason={:?}",
            client_transport.disconnect_reason()
        );
        assert_eq!(server_transport.connected_clients(), 1);
    }

    #[test]
    fn parse_cert_hash_validates_ascii_length_and_hex() {
        let valid_lower = "0123456789abcdef".repeat(4);
        let parsed = parse_cert_hash(&valid_lower).expect("valid 64-hex must parse");
        assert_eq!(parsed[0], 0x01);
        assert_eq!(parsed[1], 0x23);
        assert_eq!(parsed[7], 0xef);

        let valid_upper = "ABCDEF0123456789".repeat(4);
        let parsed_upper = parse_cert_hash(&valid_upper).expect("uppercase 64-hex must parse");
        assert_eq!(parsed_upper[0], 0xab);
        assert_eq!(parsed_upper[1], 0xcd);

        // Non-ASCII that happens to be 64 UTF-8 bytes (32 x 2-byte 'é') must fail without panicking.
        let non_ascii_64_bytes = "é".repeat(32);
        assert_eq!(non_ascii_64_bytes.len(), 64);
        assert!(parse_cert_hash(&non_ascii_64_bytes).is_err());

        // Wrong lengths
        assert!(parse_cert_hash("").is_err());
        assert!(parse_cert_hash(&"00".repeat(31)).is_err());
        assert!(parse_cert_hash(&"00".repeat(33)).is_err());

        // Invalid hex (including '+' which u8::from_str_radix would accept without is_ascii_hexdigit)
        assert!(parse_cert_hash(&format!("+a{}", "00".repeat(31))).is_err());
        assert!(parse_cert_hash(&format!("zz{}", "00".repeat(31))).is_err());
    }

    #[test]
    fn compute_stride2_ports_checks_overflow() {
        assert_eq!(compute_stride2_ports(12000), Some((12000, 12001)));
        assert_eq!(compute_stride2_ports(65534), Some((65534, 65535)));
        assert_eq!(compute_stride2_ports(65535), None);
    }

    #[test]
    fn hub_connection_request_with_invalid_address_preserves_solo_transport() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(RepliconChannels::default());
        app.insert_resource(RuntimeInstallationId(uuid::Uuid::new_v4()));
        app.insert_resource(TransportConfig::SoloMemory);
        app.insert_resource(RenetClient::new(ConnectionConfig::test(), false));
        app.add_message::<unreplicon_core::messages::HubConnectionRequested>();
        app.add_message::<unreplicon_core::messages::HubConnectionFailed>();
        app.add_systems(Update, handle_hub_connection_request);

        app.world_mut()
            .write_message(unreplicon_core::messages::HubConnectionRequested {
                address: "not-a-valid-socket-addr".to_string(),
                server_hostname: None,
                ticket: None,
                cert_hash: None,
            });
        app.update();

        assert!(
            app.world().contains_resource::<RenetClient>(),
            "invalid Hub address must not tear down existing Solo RenetClient"
        );
        assert!(matches!(
            *app.world().resource::<TransportConfig>(),
            TransportConfig::SoloMemory
        ));
        let failed = app
            .world()
            .resource::<Messages<unreplicon_core::messages::HubConnectionFailed>>();
        let mut cursor = failed.get_cursor();
        let msgs: Vec<_> = cursor.read(failed).collect();
        assert_eq!(
            msgs.len(),
            1,
            "transport failure must emit HubConnectionFailed for Hub UI"
        );
        assert!(msgs[0].reason.contains("Invalid server address"));
    }
}
