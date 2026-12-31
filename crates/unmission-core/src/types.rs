use bevy::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissionEvent {
    End,
}

#[derive(Debug, Default, States, Copy, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum SimulationState {
    #[default]
    Unloaded, // No map loaded, all simulation systems should be idle
    Loading,  // Map geometry loaded, fields are being allocated
    Spawning, // All fields allocated, level content ready
    Ready,    // InGame + simulation is safe to run
    /// Mission has ended. Simulation ticks have stopped. Board entities are
    /// being despawned and arrays are being zeroed before returning to Unloaded.
    TearingDown,
}

/// Ordering sets for `OnExit(UIContextState::InGame)` so post-mission forensic & economy
/// snapshots are captured *before* map topology resources and world entities are torn down.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MissionExitSet {
    /// Capture `ForensicMissionSnapshot` and abandoned gear counts while board/room state is intact.
    Snapshot,
    /// Despawn/hide world entities and reset map topology resources.
    Teardown,
}

/// Ordering sets for `OnEnter(UIContextState::Summary)` so career settlement runs before Summary UI builds.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SummaryEnterSet {
    /// Compute score, grade, and itemized monetary settlement into `SummaryData`.
    CalculateRewards,
    /// Spawn isolated summary camera, sweep lingering world visuals, and build Summary UI.
    BuildUi,
}

/// Ordering sets for `OnEnter(SimulationState::TearingDown)` so mission gear settlement
/// reads active players and `GearMarker` entities *before* teardown despawns them.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SimulationTeardownSet {
    /// Read player & gear state and emit settlement messages while entities are still alive.
    Settle,
    /// Despawn player, gear, and world entities for teardown.
    Despawn,
}
