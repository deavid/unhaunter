use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Server-side lobby state replicated to all clients.
///
/// Spawned on a single "lobby state entity" when the server enters `AppState::Lobby`.
/// Clients query this component directly in UI systems (`Query<&LobbyInfo>`) to read
/// the current lobby roster, selected map, difficulty, and leader identity.
#[derive(Component, Debug, Default, Clone, Serialize, Deserialize)]
pub struct LobbyInfo {
    /// All players currently tracked in the lobby, in join order.
    pub players: Vec<LobbyPlayerInfo>,
    /// Path to the selected map TMX file, or `None` if not yet chosen.
    pub selected_map: Option<String>,
    /// String key of the selected difficulty (see `Difficulty::to_string`).
    pub selected_difficulty: String,
    /// UUID of the player currently holding lobby leader permissions.
    /// None = no leader (server boot, dedicated server before first player joins).
    pub leader_uuid: Option<Uuid>,
}

/// Marker stamped on an entity by domain plugins to signal that they have finished
/// attaching all initial components. The network layer watches for this to safely
/// transfer ownership to the client without causing component-trickling bugs.
#[derive(Component, Debug, Default, Clone, Serialize, Deserialize, Reflect)]
#[reflect(Component, Default)]
pub struct NetworkEntityReady;

/// Replicated server-side permission allowing the owning client to simulate the entity.
///
/// The client combines this with its own local readiness state before inserting
/// `LocallyOwned`, keeping local echo-suppression separate from authority approval.
#[derive(Component, Debug, Default, Clone, Serialize, Deserialize, Reflect)]
#[reflect(Component, Default)]
pub struct SimulationAuthorized;

/// Local marker used by the server to track that an ownership grant message
/// has already been emitted for this entity.
#[derive(Component, Debug, Default, Clone)]
pub struct OwnershipSentMarker;

/// Per-player data stored inside `LobbyInfo`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LobbyPlayerInfo {
    /// Stable persistent identity (from the player's profile installation_id).
    pub player_uuid: Uuid,
    /// The current active transport socket, or None if disconnected.
    #[serde(skip)]
    pub current_socket: Option<crate::ownership::OwnerId>,
    /// Index into the player-tint colour palette.
    pub tint_color_index: u8,
    /// `true` while the player's transport is still connected.
    pub connected: bool,
    /// Optional display name.
    pub nickname: Option<String>,
}

/// The authoritative game phase as determined by the server.
///
/// Replicated to all clients. Clients react to transitions in a context-aware,
/// guarded way (see `bridge.rs`) rather than blindly copying this into their
/// own `NextState<AppState>`.
///
/// This is **not** an `AppState`. It describes what the server's game session
/// is doing, not how any client's UI is laid out.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerGamePhase {
    /// Server is up and accepting players. No mission is running.
    Lobby,
    /// A mission is in progress.
    InProgress,
    /// Mission over; server is computing/publishing results. All ticking has stopped.
    Concluding,
    /// Authority teardown is complete and clients should already have entered
    /// their own local summary flow.
    Ended,
}

/// Spawned (with `Replicated`) by the server when a mission is about to start.
///
/// Clients observe `On<Add, SelectedMission>` to fire `LoadLevelEvent` and transition
/// their own state to `AppState::MissionLoading`.
#[derive(Component, Debug, Clone, Serialize, Deserialize)]
pub struct SelectedMission {
    /// Path to the TMX map file.
    pub map_path: String,
    /// Seed used for procedural generation in this mission run.
    pub map_seed: u64,
    /// String key of the difficulty chosen for this mission.
    pub difficulty_id: String,
}

/// Marker resource: inserted by `unreplicon-plugin` when replicon-based player
/// spawning is active (i.e. the server entered `AppState::InGame`).
///
/// When this resource is present, classic-mode player-spawning systems such as
/// `spawn_joined_player` should be skipped to avoid creating duplicate entities.
#[derive(Resource, Debug, Default)]
pub struct RepliconPlayerSpawningActive;

/// Marker resource: inserted by `unreplicon-plugin` when replicon-based ghost
/// spawning is active (i.e. the server entered `AppState::InGame`).
///
/// When this resource is present, `classic_mode_orchestrator` in
/// `unclassic-mode-plugin` skips the ghost-spawn block so that the ghost entity
/// is only created on the server and then replicated to Join clients.
#[derive(Resource, Debug, Default)]
pub struct RepliconGhostSpawningActive;

/// Marker component placed on the singleton "mission goal" entity.
///
/// This entity carries replicated mission-wide journal state such as `GhostGuess`.
/// Local per-player summary state must not be attached here.
#[derive(Component, Debug, Default, Clone, Serialize, Deserialize)]
pub struct MissionGoalEntity;

/// Replicated singleton carrying authoritative Spec 21 weather & Van shore/UPS state
/// so all MP clients and late-joiners remain strictly synchronized with the Authority.
#[derive(Component, Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplicatedWeatherAndPower {
    pub weather_seed: u64,
    pub elapsed_secs: f32,
    pub surface_wetness: f32,
    pub grid_voltage_factor: f32,
    pub grid_outage_active: bool,
    pub lightning_flash_lux: f32,
    pub lightning_strike_dir: [f32; 2],
    pub sferic_pulse: f32,
    pub thunder_bed_duck: f32,
    pub van_mode: u8,
    pub van_tier: u8,
    pub van_ups_charge: f32,
    pub van_signal_sag_intensity: f32,
    pub van_digital_monitor_active: bool,
    pub van_active_charging_items: u32,
    pub seq: u64,
}

/// A single player's pre-mission gear pledge inside `LobbyVanManifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VanGearPledge {
    pub owner_uuid: Uuid,
    pub kind: ungear_core::types::gear::kind::GearKind,
}

/// Replicated pre-mission Van manifest attached to the Lobby entity (Spec 19).
/// Stores the current difficulty's agency loaners and all players' non-escrowed pledges.
#[derive(Component, Debug, Default, Clone, Serialize, Deserialize)]
pub struct LobbyVanManifest {
    pub difficulty_id: String,
    pub loaners: Vec<ungear_core::types::gear::kind::GearKind>,
    pub pledges: Vec<VanGearPledge>,
}

/// A single locked item entry inside `LockedVanManifest` (`None` = Agency loaner).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VanManifestEntry {
    pub owner_uuid: Option<Uuid>,
    pub kind: ungear_core::types::gear::kind::GearKind,
}

/// Replicated immutable manifest spawned alongside `SelectedMission` when the leader
/// starts a mission. Authoritative Van spawning reads strictly from this list.
#[derive(Component, Debug, Default, Clone, Serialize, Deserialize)]
pub struct LockedVanManifest {
    pub mission_id: Uuid,
    pub entries: Vec<VanManifestEntry>,
}
