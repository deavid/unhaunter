use bevy::prelude::*;

/// Accumulator flag: set to `true` once all players are back in the truck.
///
/// Gated by the mission-end logic; the truck UI reads it to enable the "End Mission" button.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissionEndRequested(pub bool);

/// Tracks whether the haunting on the current mission has been cleared (ghost dying/expelled),
/// along with synchronized exhale timing and origin coordinates.
#[derive(Resource, Default, Debug, Clone, Reflect)]
#[reflect(Resource, Default)]
pub struct HauntingClearedState {
    pub cleared: bool,
    pub exhale_elapsed_secs: f32,
    pub exhale_origins: Vec<[f32; 3]>,
}

/// Inserted by the client when ServerGamePhase::Concluding is observed.
/// Tracks the local fade-to-black timer before transitioning to Summary.
#[derive(Resource)]
pub struct MissionConcludingCinematic {
    /// Countdown timer. When finished, the client transitions to AppState::Summary.
    ///
    /// SummaryData is local-only and is not a replication gate for this transition.
    pub timer: Timer,
    /// Whether player inputs have been disabled for the duration of this cinematic.
    pub inputs_blocked: bool,
}
