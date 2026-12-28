use bevy::prelude::*;
use std::collections::HashMap;
use uuid::Uuid;

/// Inserted if this process runs authoritative server logic
/// (Dedicated Server or the server-half of PeerHost).
#[derive(Resource, Debug, Default)]
pub struct AuthorityRole;

/// Inserted if this process has a human watching a screen
/// (pure Client or the client-half of PeerHost).
#[derive(Resource, Debug, Default)]
pub struct LocalPlayerRole;

/// Tracks which UI flow originated the current session so mission exit,
/// summary, and quit return to the right screen without abusing network roles.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionOrigin {
    #[default]
    Campaign,
    CustomMission,
    MultiplayerLobby,
}

/// Marker resource inserted on an in-process solo `EmbeddedServer` world so it
/// skips the 5-second multiplayer teardown grace period between missions.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct SoloEmbeddedMode;

/// Tracks what kind of server the local `ClientApp` is currently connected to,
/// so `MainMenu` can show the right entry points without importing transport crates.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClientConnectionMode {
    #[default]
    Solo,
    PeerHost,
    RemoteJoin,
}

/// Sent by the UI when the local player wants to disconnect from the current
/// multiplayer session and return to single-player offline authority.
///
/// Consumed exclusively by `unreplicon-plugin/src/systems/connection.rs`.
/// The UI must not directly manipulate transport resources; it only writes this message.
#[derive(bevy::prelude::Message, Debug, Clone)]
pub struct DisconnectRequest;

/// Server-side mapping from an active OwnerId to the
/// player's stable installation UUID (extracted from the JWT ticket at
/// connection time).
#[derive(Resource, Debug, Default)]
pub struct ClientUuidMap(pub HashMap<crate::ownership::OwnerId, Uuid>);

/// Identifies which player is the local (owning) player on this game instance.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalPlayer {
    pub uuid: Uuid,
}

impl LocalPlayer {
    pub fn new(uuid: Uuid) -> Self {
        Self { uuid }
    }
}

/// Set to `true` when the host has disconnected from the game.
///
/// Clients use this to detect a lost connection and display the appropriate UI.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostGone(pub bool);

/// The random seed used to generate the current mission's level.
///
/// All clients (and the server) share the same seed so the map is identical everywhere.
#[derive(Resource, Default, Debug, Clone)]
pub struct CurrentMapSeed(pub u64);

/// Client-side flag indicating whether mission auto-join is currently armed.
///
/// When `true`, lobby UI can show deployment progress text and hide the manual
/// Join button. When `false`, clients should use the normal manual Join flow.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissionAutoJoinArmed(pub bool);

/// Countdown timer (seconds remaining) between detecting a ready server and
/// actually triggering the auto-join. `None` = not yet started.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct MissionAutoJoinDelay(pub Option<f32>);

/// Credentials returned by the hub server that identify this client's room.
///
/// `code` is a human-readable join code; `secret` is used for hub server auth.
#[derive(Resource, Default, Debug, Clone)]
pub struct RoomIdentification {
    pub code: Option<String>,
    pub secret: Option<String>,
}

/// A single floor gear item currently present in the game world.
///
/// Stored in [`FloorGearCache`] on the server. Used to replay all existing floor
/// items to clients that join mid-mission.
#[derive(Debug, Clone)]
pub struct FloorGearEntry {
    pub kind: ungear_core::types::gear::kind::GearKind,
    /// World-space position `[x, y, z]`.
    pub pos: [f32; 3],
    /// Direction the gear is facing `[dx, dy, dz]`.
    pub direction: [f32; 3],
}

/// Server-only resource tracking all gear items currently on the floor.
///
/// Maintained by `broadcast_floor_gear_drop` (push) and `broadcast_floor_gear_pickup`
/// (pop nearest). Reset to empty on `OnEnter/OnExit(AppState::InGame)` so stale
/// items never carry over between missions.
///
/// When a new client connects mid-mission, `send_floor_gear_to_new_client` iterates
/// this cache and sends `FloorGearSpawnBroadcast` directly to the new client.
#[derive(Resource, Debug, Default)]
pub struct FloorGearCache {
    pub entries: Vec<FloorGearEntry>,
}
