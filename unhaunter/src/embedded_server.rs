use bevy::prelude::*;
use unreplicon_transport::resources::{
    MemorySocketClient, MemorySocketServer, PendingMemoryClientSocket, PendingMemoryServerSocket,
    SoloEmbeddedMode, TransportConfig, has_client_transport_or_pending, new_memory_sockets,
};

use crate::app::{EmbeddedServerKind, app_build_inner};
use crate::app_args::{AppArgs, CliNetMode};

/// In-process headless authoritative `ServerApp` stepped in lockstep by the solo `ClientApp`.
///
/// Stored as a `NonSend` resource so it runs identically on native desktop and
/// single-threaded `wasm32-unknown-unknown` without OS sockets, `tokio`, or Web Workers.
pub struct EmbeddedServer(pub App);

/// Configuration retained on `ClientApp` so an `EmbeddedServer` can be rebuilt
/// cleanly after disconnecting from a remote Hub / `--join` session.
#[derive(Resource, Debug, Clone)]
pub struct EmbeddedServerConfig {
    pub include_draft_maps: bool,
    pub free_agency_gear: bool,
}

/// Guard owning a native `--peer-host` background server thread.
///
/// Dropping this resource signals the background `ServerApp` to exit and joins
/// the thread cleanly so sockets are released immediately.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource)]
pub struct PeerHostServerGuard {
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for PeerHostServerGuard {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Plugin installed on non-dedicated `ClientApp`s to manage and step the solo
/// `EmbeddedServer` across Solo ↔ Hub/`--join` transitions.
pub struct EmbeddedServerPlugin;

impl Plugin for EmbeddedServerPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(First, step_embedded_server_system);
        app.add_systems(Update, manage_embedded_server_lifecycle_system);
    }
}

/// Creates a connected `(MemorySocketServer, MemorySocketClient)` pair suitable
/// for `RenetClient::new(config, /*has_reliable_socket=*/ false)`.
pub fn create_memory_socket_pair() -> (MemorySocketServer, MemorySocketClient) {
    let (server_sock, mut client_socks) =
        new_memory_sockets(vec![1], /*encrypted=*/ true, /*reliable=*/ false);
    let client_sock = client_socks
        .pop()
        .expect("new_memory_sockets(vec![1], ..) must return 1 client socket");
    (server_sock, client_sock)
}

/// Builds an in-process solo `ServerApp` (`dedicated = true`, `embedded = true`,
/// lockstep with no `ScheduleRunnerPlugin`, no `LogPlugin`, no `TaskPoolPlugin`,
/// and no `UnhaunterMetricsPlugin`).
pub fn build_embedded_solo_server(
    include_draft_maps: bool,
    free_agency_gear: bool,
    server_socket: MemorySocketServer,
) -> App {
    let mut server_app = app_build_inner(
        AppArgs {
            verbose: 0,
            mute: true,
            low_graphics: false,
            max_fps: None,
            include_draft_maps,
            experimental_gear: false,
            free_agency_gear,
            net_mode: CliNetMode::Solo,
            installation_id_file: None,
            dedicated: true,
            embedded: true,
            procman_channel: None,
            hub_url: None,
            agent_port: None,
            agent_audio_capture: false,
            headless_client: false,
            map_path: None,
            render_preview: None,
        },
        Some(EmbeddedServerKind::SoloLockstep),
        Some(PendingMemoryServerSocket::new(server_socket)),
        None,
    );
    server_app.insert_resource(SoloEmbeddedMode);
    server_app.finish();
    server_app.cleanup();
    info!("EmbeddedServer (SoloMemory) built and ready");
    server_app
}

/// Spawns a background 60 Hz authoritative `ServerApp` for native `--peer-host`
/// mode listening on UDP + WebTransport + `MemorySocketServer` (`socket_id=2`).
#[cfg(not(target_arch = "wasm32"))]
pub fn spawn_peer_host_server(
    include_draft_maps: bool,
    free_agency_gear: bool,
    port: u16,
    bind_addresses: Vec<String>,
    procman_channel: Option<String>,
    server_socket: MemorySocketServer,
) -> PeerHostServerGuard {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_clone = shutdown.clone();
    let pending_server = PendingMemoryServerSocket::new(server_socket);

    let handle = std::thread::Builder::new()
        .name(format!("unhaunter-peerhost-server-{port}"))
        .spawn(move || {
            #[derive(Resource)]
            struct ShutdownFlag(Arc<AtomicBool>);

            fn check_shutdown(flag: Res<ShutdownFlag>, mut exit: MessageWriter<AppExit>) {
                if flag.0.load(Ordering::Relaxed) {
                    exit.write(AppExit::Success);
                }
            }

            let mut server_app = app_build_inner(
                AppArgs {
                    verbose: 0,
                    mute: true,
                    low_graphics: false,
                    max_fps: None,
                    include_draft_maps,
                    experimental_gear: false,
                    free_agency_gear,
                    net_mode: CliNetMode::PeerHost {
                        port,
                        bind_addresses,
                    },
                    installation_id_file: None,
                    dedicated: true,
                    embedded: true,
                    procman_channel,
                    hub_url: None,
                    agent_port: None,
                    agent_audio_capture: false,
                    headless_client: false,
                    map_path: None,
                    render_preview: None,
                },
                Some(EmbeddedServerKind::PeerHostThread),
                Some(pending_server),
                None,
            );
            server_app.insert_resource(ShutdownFlag(shutdown_clone));
            server_app.add_systems(First, check_shutdown);
            info!("PeerHost background ServerApp started on UDP port {port} (+ MemorySocket id=2)");
            server_app.run();
            info!("PeerHost background ServerApp stopped");
        })
        .expect("Failed to spawn PeerHost background server thread");

    PeerHostServerGuard {
        shutdown,
        handle: Some(handle),
    }
}

/// Steps the in-process solo `EmbeddedServer` once per client frame in `First`
/// (before `PreUpdate` / `RenetReceive`).
///
/// **Watchpoint #1:** Always calls `embedded.0.update()` even while paused so
/// `Time<Real>` keeps `Renet2`/`Netcode` keepalive packets flowing, while
/// mirroring `Time<Virtual>` pause state and relative speed from `ClientApp`.
fn step_embedded_server_system(
    transport_config: Res<TransportConfig>,
    client_vtime: Res<Time<Virtual>>,
    embedded: Option<NonSendMut<EmbeddedServer>>,
) {
    if !matches!(*transport_config, TransportConfig::SoloMemory) {
        return;
    }
    let Some(mut embedded) = embedded else {
        return;
    };

    let client_paused = client_vtime.is_paused();
    let client_speed = client_vtime.relative_speed();
    {
        let mut server_vtime = embedded.0.world_mut().resource_mut::<Time<Virtual>>();
        if client_paused && !server_vtime.is_paused() {
            server_vtime.pause();
        } else if !client_paused && server_vtime.is_paused() {
            server_vtime.unpause();
        }
        if (server_vtime.relative_speed() - client_speed).abs() > f32::EPSILON {
            server_vtime.set_relative_speed(client_speed);
        }
    }

    embedded.0.update();
}

/// Keeps `EmbeddedServer` alive iff `TransportConfig` is `SoloMemory`.
///
/// - When transitioning to remote Hub/`--join`, drops `EmbeddedServer` cleanly.
/// - When returning to `SoloMemory` (e.g. `DisconnectRequest`), spins up a fresh
///   `EmbeddedServer` + `MemorySocket` pair for `startup_transport_system`.
fn manage_embedded_server_lifecycle_system(world: &mut World) {
    let is_solo = world
        .get_resource::<TransportConfig>()
        .is_some_and(|c| matches!(c, TransportConfig::SoloMemory));
    let has_server = world.contains_non_send::<EmbeddedServer>();
    let has_client_link = has_client_transport_or_pending(world);

    if is_solo && (!has_server || !has_client_link) {
        if has_server {
            info!("Rebuilding solo EmbeddedServer after client transport teardown");
            world.remove_non_send_resource::<EmbeddedServer>();
        }
        let (include_draft_maps, free_agency_gear) = world
            .get_resource::<EmbeddedServerConfig>()
            .map_or((false, false), |c| {
                (c.include_draft_maps, c.free_agency_gear)
            });
        let (server_sock, client_sock) = create_memory_socket_pair();
        let server_app =
            build_embedded_solo_server(include_draft_maps, free_agency_gear, server_sock);
        world.insert_non_send_resource(EmbeddedServer(server_app));
        world.insert_resource(PendingMemoryClientSocket::new(client_sock));
    } else if !is_solo && has_server {
        info!("Dropping solo EmbeddedServer (switched away from SoloMemory transport)");
        world.remove_non_send_resource::<EmbeddedServer>();
    }
}
