pub(crate) mod memory;
pub(crate) mod pacing;
// Retained shared helper modules & unit tests (no longer wired as legacy v2 systems).
#[allow(dead_code)]
pub(crate) mod radio;
pub(crate) mod survival;
#[allow(dead_code)]
pub(crate) mod thermal;
#[allow(dead_code)]
pub(crate) mod walkie;

use bevy::prelude::*;
use std::collections::{HashMap, HashSet};
use unagent_core::{AutopilotGoal, AutopilotStatus};

/// Return `true` when the player is spectating or has non-positive health.
pub(crate) fn is_player_incapacitated(spectating: bool, health: Option<f32>) -> bool {
    spectating || health.is_some_and(|h| h <= 0.0)
}

/// Bevy resource exposing live autonomous investigator status for `/autopilot`,
/// timeline telemetry, and time-control triggers.
#[derive(Resource)]
pub(crate) struct AutopilotState {
    pub(crate) goal: AutopilotGoal,
    pub(crate) phase: String,
    pub(crate) reflex_active: Option<String>,
    pub(crate) elapsed_secs: f32,
    pub(crate) completed: bool,
    pub(crate) last_note: String,
    pub(crate) memory: memory::InvestigatorMemory,
    pub(crate) last_room: Option<String>,
    pub(crate) prepared_gear: bool,
    #[allow(dead_code)]
    pub(crate) last_danger_secs: f64,
    #[allow(dead_code)]
    pub(crate) failed_breach_rooms: HashSet<String>,
    #[allow(dead_code)]
    pub(crate) post_hunt_recovery_pending: bool,
    #[allow(dead_code)]
    pub(crate) radio_lights_off_rooms: HashMap<String, f64>,
    #[allow(dead_code)]
    pub(crate) radio_help_hint: Option<(String, f64)>,
    #[allow(dead_code)]
    pub(crate) radio_hunt_warning_until_secs: f64,
    #[allow(dead_code)]
    pub(crate) radio_reported_breach_room: Option<String>,
}

impl Default for AutopilotState {
    fn default() -> Self {
        Self {
            goal: AutopilotGoal::Idle,
            phase: "idle".to_string(),
            reflex_active: None,
            elapsed_secs: 0.0,
            completed: false,
            last_note: "idle".to_string(),
            memory: memory::InvestigatorMemory::default(),
            last_room: None,
            prepared_gear: false,
            last_danger_secs: -100.0,
            failed_breach_rooms: HashSet::new(),
            post_hunt_recovery_pending: false,
            radio_lights_off_rooms: HashMap::new(),
            radio_help_hint: None,
            radio_hunt_warning_until_secs: -100.0,
            radio_reported_breach_room: None,
        }
    }
}

impl AutopilotState {
    /// Transition to a new high-level goal while preserving mission memory.
    pub(crate) fn set_goal(&mut self, goal: AutopilotGoal) {
        let initial_phase = match &goal {
            AutopilotGoal::Idle => "idle",
            AutopilotGoal::ExploreHouse { .. } => "prepare_gear",
            AutopilotGoal::ReturnToTruck => "return_to_truck",
            AutopilotGoal::InvestigateRoom { .. } => "investigate_room",
            AutopilotGoal::FollowTeammate => "follow_teammate",
            AutopilotGoal::WinMission { .. } => "pack_full_kit",
        };

        self.goal = goal;
        self.phase = initial_phase.to_string();
        self.memory.mission_phase = initial_phase.to_string();
        self.reflex_active = None;
        self.elapsed_secs = 0.0;
        self.completed = false;
        self.last_note = format!("goal set: {}", initial_phase);
        self.prepared_gear = false;
        self.last_danger_secs = -100.0;
        self.failed_breach_rooms.clear();
        self.post_hunt_recovery_pending = false;
        self.radio_lights_off_rooms.clear();
        self.radio_help_hint = None;
        self.radio_hunt_warning_until_secs = -100.0;
        self.radio_reported_breach_room = None;
    }

    /// Transition autopilot cleanly to the terminal `dead` state on player incapacitation.
    pub(crate) fn mark_dead(&mut self) {
        self.radio_lights_off_rooms.clear();
        self.radio_help_hint = None;
        self.radio_hunt_warning_until_secs = -100.0;
        self.radio_reported_breach_room = None;
        self.reflex_active = None;
        self.phase = "dead".to_string();
        self.memory.mission_phase = "dead".to_string();
        self.completed = true;
        self.last_note = "player incapacitated / spectating".to_string();
    }

    /// Build a serializable status snapshot for `GET/POST /autopilot`.
    pub(crate) fn to_status(&self) -> AutopilotStatus {
        AutopilotStatus {
            goal: self.goal.clone(),
            phase: self.phase.clone(),
            reflex_active: self.reflex_active.clone(),
            elapsed_secs: self.elapsed_secs,
            completed: self.completed,
            last_note: self.last_note.clone(),
            memory: self.memory.to_summary(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_player_incapacitated_detects_spectating_and_zero_health() {
        assert!(is_player_incapacitated(true, Some(100.0)));
        assert!(is_player_incapacitated(true, None));
        assert!(is_player_incapacitated(false, Some(0.0)));
        assert!(is_player_incapacitated(false, Some(-5.0)));
        assert!(!is_player_incapacitated(false, Some(0.1)));
        assert!(!is_player_incapacitated(false, Some(85.0)));
        assert!(!is_player_incapacitated(false, None));
    }

    #[test]
    fn mark_dead_clears_radio_hints_and_sets_terminal_state() {
        let mut state = AutopilotState::default();
        state.set_goal(AutopilotGoal::WinMission {
            max_duration_secs: 300.0,
        });
        state.radio_reported_breach_room = Some("Kitchen".to_string());
        state.radio_help_hint = Some(("Hallway".to_string(), 25.0));
        state.reflex_active = Some("electronic_glitch".to_string());

        state.mark_dead();

        assert_eq!(state.phase, "dead");
        assert_eq!(state.memory.mission_phase, "dead");
        assert!(state.completed);
        assert_eq!(state.last_note, "player incapacitated / spectating");
        assert!(state.radio_reported_breach_room.is_none());
        assert!(state.radio_help_hint.is_none());
        assert!(state.reflex_active.is_none());
    }
}
