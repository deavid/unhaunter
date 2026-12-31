use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender};
pub use renet2_netcode::{MemorySocketClient, MemorySocketServer, new_memory_sockets};
use std::sync::{Arc, Mutex};
use unhub_client::protocol::{DedicatedToProcMan, ProcManToDedicated};
pub use unreplicon_core::resources::{ClientConnectionMode, SessionOrigin, SoloEmbeddedMode};

#[derive(Resource, Debug, Clone)]
pub enum TransportConfig {
    /// Solo client connected over `MemorySocketClient` (socket_id 0) to in-process `EmbeddedServer`.
    SoloMemory,
    /// Client connected over `MemorySocketClient` (e.g. socket_id 2) to a native `--peer-host` server thread.
    MemoryClient { socket_id: u8 },
    /// In-process solo `EmbeddedServer` listening solely on `MemorySocketServer` (socket_id 0).
    MemoryServer,
    /// Authoritative server listening on UDP + WebTransport (and optional `MemorySocketServer` at socket_id 2).
    PeerHost {
        port: u16,
        bind_addresses: Vec<String>,
    },
    /// Remote client connecting over UDP (native) or WebTransport (WASM).
    Join {
        address: String,
        ticket: Option<String>,
        cert_hash: Option<String>,
    },
}

/// Hands a newly created `MemorySocketServer` into a server `App`'s `startup_transport_system`.
#[derive(Resource, Clone)]
pub struct PendingMemoryServerSocket(pub Arc<Mutex<Option<renet2_netcode::MemorySocketServer>>>);

impl PendingMemoryServerSocket {
    pub fn new(socket: renet2_netcode::MemorySocketServer) -> Self {
        Self(Arc::new(Mutex::new(Some(socket))))
    }

    pub fn take(&self) -> Option<renet2_netcode::MemorySocketServer> {
        self.0.lock().ok().and_then(|mut g| g.take())
    }
}

/// Hands a newly created `MemorySocketClient` into a client `App`'s `startup_transport_system`.
#[derive(Resource, Clone)]
pub struct PendingMemoryClientSocket(pub Arc<Mutex<Option<renet2_netcode::MemorySocketClient>>>);

impl PendingMemoryClientSocket {
    pub fn new(socket: renet2_netcode::MemorySocketClient) -> Self {
        Self(Arc::new(Mutex::new(Some(socket))))
    }

    pub fn take(&self) -> Option<renet2_netcode::MemorySocketClient> {
        self.0.lock().ok().and_then(|mut g| g.take())
    }
}

/// Returns `true` when the client either has an active `RenetClient` /
/// `NetcodeClientTransport` or a `PendingMemoryClientSocket` waiting to be consumed.
pub fn has_client_transport_or_pending(world: &World) -> bool {
    world.contains_resource::<bevy_renet2::prelude::RenetClient>()
        || world.contains_resource::<bevy_renet2::netcode::NetcodeClientTransport>()
        || world.contains_resource::<PendingMemoryClientSocket>()
}

#[derive(Resource, Debug, Clone)]
pub struct ServerCertHashString(pub String);

#[derive(Resource, Debug, Clone, Default)]
pub struct ProcManConfig {
    pub procman_channel: Option<String>,
    pub port: u16,
}

/// Bidirectional channel to the process manager over stdin/stdout.
#[derive(Resource)]
pub struct ProcManChannel {
    /// Sender for outgoing messages to procman (player events, state sync).
    /// Used in Phase 2+ systems that report game state back to procman.
    pub tx: Sender<DedicatedToProcMan>,
    pub rx: Receiver<ProcManToDedicated>,
}

/// Authentication state received from the process manager via `AssignRoom`.
///
/// Populated once procman assigns a room to this dedicated server. Before
/// that point (when both fields are `None`) all incoming Renet connections are
/// rejected.
#[derive(Resource, Default)]
pub struct RoomAuth {
    /// The room code this server is currently hosting, or `None` if idle.
    pub room_code: Option<String>,
    /// HMAC-SHA256 key (hex-encoded 32 bytes) for validating JWT tickets.
    pub ticket_hmac_secret: Option<String>,
}
