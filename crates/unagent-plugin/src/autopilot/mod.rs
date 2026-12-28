pub(crate) mod memory;
pub(crate) mod pacing;
pub(crate) mod radio;
pub(crate) mod steering;
pub(crate) mod survival;
pub(crate) mod tactics;
pub(crate) mod thermal;
pub(crate) mod walkie;

use bevy::prelude::*;
use std::collections::{HashMap, HashSet};
use unagent_core::{AutopilotGoal, AutopilotStatus};
use uninvestigation_core::evidence::Evidence;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;

/// Return `true` when the player is spectating or has non-positive health.
pub(crate) fn is_player_incapacitated(spectating: bool, health: Option<f32>) -> bool {
    spectating || health.is_some_and(|h| h <= 0.0)
}

/// Bevy resource holding the state of the 60Hz local autonomous investigator.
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
    pub(crate) last_progress_pos: Option<Position>,
    pub(crate) last_progress_secs: f32,
    pub(crate) active_target_entity: Option<u64>,
    pub(crate) active_target_pos: Option<Position>,
    pub(crate) last_cycle_secs: f32,
    pub(crate) flipped_switches: HashSet<u64>,
    pub(crate) visited_doors: HashSet<u64>,
    pub(crate) visited_stairs: HashSet<u64>,
    pub(crate) traversing_stair: Option<u64>,
    pub(crate) traversing_stair_idle_secs: f32,
    pub(crate) prepared_gear: bool,
    pub(crate) pending_escape_exit: bool,
    pub(crate) last_walkie_seen: Option<String>,
    pub(crate) nudge_dir: Option<(Vec2, f32)>,
    pub(crate) prep_gear_stage: u8,
    pub(crate) prep_in_truck_secs: f32,
    pub(crate) prep_click_cooldown_secs: f32,
    pub(crate) prep_toggle_secs: f32,
    pub(crate) prep_equip_done: bool,
    pub(crate) cycled_in_room: Option<String>,
    pub(crate) interact_cooldown_secs: f32,
    pub(crate) truck_exit_cooldown_secs: f32,
    pub(crate) last_danger_secs: f64,
    pub(crate) return_phase: Option<String>,
    pub(crate) room_dwell_secs: f32,
    pub(crate) win_max_duration_secs: f32,
    pub(crate) pack_in_truck_secs: f32,
    pub(crate) pack_click_cooldown_secs: f32,
    pub(crate) pack_done: bool,
    pub(crate) tested_evidences_in_breach: HashSet<Evidence>,
    pub(crate) current_tool_dwell_secs: f32,
    pub(crate) active_left_evidence: Option<Evidence>,
    pub(crate) active_right_evidence: Option<Evidence>,
    pub(crate) backpack_swap_target: Option<(u8, u8)>,
    pub(crate) backpack_swap_cooldown_secs: f32,
    pub(crate) douse_attempt_secs: f32,
    pub(crate) after_escape: bool,
    pub(crate) escape_confirmed_count: usize,
    pub(crate) escape_swept_snapshot: HashSet<String>,
    pub(crate) lights_cut_rooms: HashSet<String>,
    pub(crate) craft_step: u8,
    pub(crate) craft_hold_wait_secs: f32,
    pub(crate) craft_flask_wait_secs: f32,
    pub(crate) craft_tracker_before_click: Option<u32>,
    pub(crate) expel_sprayed: bool,
    pub(crate) expel_spray_secs: f32,
    pub(crate) expel_post_spray_secs: f32,
    pub(crate) expel_roar1_secs: Option<f32>,
    pub(crate) end_mission_hold_wait_secs: f32,
    pub(crate) breach_gather_idle_secs: f32,
    pub(crate) find_breach_secs: f32,
    pub(crate) find_breach_empty_queue_secs: f32,
    pub(crate) entered_exterior_door_secs: Option<f32>,
    pub(crate) recent_door_crossings: Vec<(u64, f64)>,
    pub(crate) last_nav_door: Option<(u64, f64)>,
    pub(crate) failed_breach_rooms: HashSet<String>,
    pub(crate) douse_cooldown_secs: f32,
    pub(crate) settled_target: Option<Position>,
    pub(crate) patrol_hold_secs: f32,
    pub(crate) current_aim_unit: Vec2,
    pub(crate) last_seen_confirmed_count: usize,
    pub(crate) journal_writeout_cooldowns: HashMap<Evidence, f64>,
    pub(crate) walkie_reaction_cooldown_secs: f32,
    pub(crate) walkie_retreat_until_secs: f64,
    pub(crate) walkie_cut_lights_hint: bool,
    pub(crate) escape_scout_secs: f32,
    pub(crate) escape_scout_done: bool,
    pub(crate) prev_health: Option<f32>,
    pub(crate) last_damage_secs: f64,
    pub(crate) last_glitch_secs: f64,
    pub(crate) hide_elapsed_secs: f32,
    pub(crate) last_hunt_cue_secs: f64,
    pub(crate) was_hiding: bool,
    pub(crate) post_hunt_recovery_pending: bool,
    pub(crate) asphyxia_recovery_pending: bool,
    pub(crate) in_truck_recovery_secs: f32,
    pub(crate) switch_toggle_cooldowns: HashMap<u64, f64>,
    pub(crate) pace_limiter: pacing::HumanPaceLimiter,
    pub(crate) failed_nav_tiles: HashMap<BoardPosition, (u8, f64)>,
    pub(crate) expel_room_wait_secs: f32,
    pub(crate) expel_visited_stairs: HashSet<u64>,
    pub(crate) last_expel_floor_z: Option<i32>,
    pub(crate) repellent_exhaust_after_secs: f64,
    pub(crate) recent_room_pair: Option<(String, String)>,
    pub(crate) room_pair_oscillations: u32,
    pub(crate) last_room_for_osc: Option<String>,
    pub(crate) room_pair_evidence_count: usize,
    pub(crate) stair_sweep_cooldown_secs: f32,
    pub(crate) cross_floor_revisit_cooldowns: HashMap<String, f64>,
    pub(crate) radio_lights_off_rooms: HashMap<String, f64>,
    pub(crate) radio_help_hint: Option<(String, f64)>,
    pub(crate) radio_hunt_warning_until_secs: f64,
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
            last_progress_pos: None,
            last_progress_secs: 0.0,
            active_target_entity: None,
            active_target_pos: None,
            last_cycle_secs: 0.0,
            flipped_switches: HashSet::new(),
            visited_doors: HashSet::new(),
            visited_stairs: HashSet::new(),
            traversing_stair: None,
            traversing_stair_idle_secs: 0.0,
            prepared_gear: false,
            pending_escape_exit: false,
            last_walkie_seen: None,
            nudge_dir: None,
            prep_gear_stage: 0,
            prep_in_truck_secs: 0.0,
            prep_click_cooldown_secs: 0.0,
            prep_toggle_secs: 0.0,
            prep_equip_done: false,
            cycled_in_room: None,
            interact_cooldown_secs: 0.0,
            truck_exit_cooldown_secs: 0.0,
            last_danger_secs: -100.0,
            return_phase: None,
            room_dwell_secs: 0.0,
            win_max_duration_secs: 300.0,
            pack_in_truck_secs: 0.0,
            pack_click_cooldown_secs: 0.0,
            pack_done: false,
            tested_evidences_in_breach: HashSet::new(),
            current_tool_dwell_secs: 0.0,
            active_left_evidence: None,
            active_right_evidence: None,
            backpack_swap_target: None,
            backpack_swap_cooldown_secs: 0.0,
            douse_attempt_secs: 0.0,
            after_escape: false,
            escape_confirmed_count: 0,
            escape_swept_snapshot: HashSet::new(),
            lights_cut_rooms: HashSet::new(),
            craft_step: 0,
            craft_hold_wait_secs: 0.0,
            craft_flask_wait_secs: 0.0,
            craft_tracker_before_click: None,
            expel_sprayed: false,
            expel_spray_secs: 0.0,
            expel_post_spray_secs: 0.0,
            expel_roar1_secs: None,
            end_mission_hold_wait_secs: 0.0,
            breach_gather_idle_secs: 0.0,
            find_breach_secs: 0.0,
            find_breach_empty_queue_secs: 0.0,
            entered_exterior_door_secs: None,
            recent_door_crossings: Vec::new(),
            last_nav_door: None,
            failed_breach_rooms: HashSet::new(),
            douse_cooldown_secs: 0.0,
            settled_target: None,
            patrol_hold_secs: 0.0,
            current_aim_unit: Vec2::ZERO,
            last_seen_confirmed_count: 0,
            journal_writeout_cooldowns: HashMap::new(),
            walkie_reaction_cooldown_secs: 0.0,
            walkie_retreat_until_secs: -100.0,
            walkie_cut_lights_hint: false,
            escape_scout_secs: 0.0,
            escape_scout_done: false,
            prev_health: None,
            last_damage_secs: -100.0,
            last_glitch_secs: -100.0,
            hide_elapsed_secs: 0.0,
            last_hunt_cue_secs: -100.0,
            was_hiding: false,
            post_hunt_recovery_pending: false,
            asphyxia_recovery_pending: false,
            in_truck_recovery_secs: 0.0,
            switch_toggle_cooldowns: HashMap::new(),
            pace_limiter: pacing::HumanPaceLimiter::default(),
            failed_nav_tiles: HashMap::new(),
            expel_room_wait_secs: 0.0,
            expel_visited_stairs: HashSet::new(),
            last_expel_floor_z: None,
            repellent_exhaust_after_secs: -100.0,
            recent_room_pair: None,
            room_pair_oscillations: 0,
            last_room_for_osc: None,
            room_pair_evidence_count: 0,
            stair_sweep_cooldown_secs: 0.0,
            cross_floor_revisit_cooldowns: HashMap::new(),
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
        let win_max = match &goal {
            AutopilotGoal::WinMission { max_duration_secs } => *max_duration_secs,
            _ => 300.0,
        };

        self.goal = goal;
        self.phase = initial_phase.to_string();
        self.memory.mission_phase = initial_phase.to_string();
        self.reflex_active = None;
        self.elapsed_secs = 0.0;
        self.completed = false;
        self.last_note = format!("goal set: {}", initial_phase);
        self.last_progress_pos = None;
        self.last_progress_secs = 0.0;
        self.active_target_entity = None;
        self.active_target_pos = None;
        self.traversing_stair = None;
        self.traversing_stair_idle_secs = 0.0;
        self.backpack_swap_target = None;
        self.backpack_swap_cooldown_secs = 0.0;
        self.douse_attempt_secs = 0.0;
        self.after_escape = false;
        self.escape_swept_snapshot.clear();
        self.last_cycle_secs = 0.0;
        self.prepared_gear = false;
        self.pending_escape_exit = false;
        self.nudge_dir = None;
        self.prep_gear_stage = 0;
        self.prep_in_truck_secs = 0.0;
        self.prep_click_cooldown_secs = 0.0;
        self.prep_toggle_secs = 0.0;
        self.prep_equip_done = false;
        self.cycled_in_room = None;
        self.interact_cooldown_secs = 0.0;
        self.truck_exit_cooldown_secs = 0.0;
        self.last_danger_secs = -100.0;
        self.return_phase = None;
        self.room_dwell_secs = 0.0;
        self.win_max_duration_secs = win_max;
        self.pack_in_truck_secs = 0.0;
        self.pack_click_cooldown_secs = 0.0;
        self.pack_done = false;
        self.tested_evidences_in_breach.clear();
        self.current_tool_dwell_secs = 0.0;
        self.active_left_evidence = None;
        self.active_right_evidence = None;
        self.backpack_swap_target = None;
        self.backpack_swap_cooldown_secs = 0.0;
        self.douse_attempt_secs = 0.0;
        self.after_escape = false;
        self.escape_confirmed_count = 0;
        self.escape_swept_snapshot.clear();
        self.lights_cut_rooms.clear();
        self.craft_step = 0;
        self.craft_hold_wait_secs = 0.0;
        self.craft_flask_wait_secs = 0.0;
        self.craft_tracker_before_click = None;
        self.expel_sprayed = false;
        self.expel_spray_secs = 0.0;
        self.expel_post_spray_secs = 0.0;
        self.expel_roar1_secs = None;
        self.end_mission_hold_wait_secs = 0.0;
        self.breach_gather_idle_secs = 0.0;
        self.find_breach_secs = 0.0;
        self.find_breach_empty_queue_secs = 0.0;
        self.entered_exterior_door_secs = None;
        self.recent_door_crossings.clear();
        self.last_nav_door = None;
        self.failed_breach_rooms.clear();
        self.douse_cooldown_secs = 0.0;
        self.settled_target = None;
        self.patrol_hold_secs = 0.0;
        self.current_aim_unit = Vec2::ZERO;
        self.last_seen_confirmed_count = 0;
        self.journal_writeout_cooldowns.clear();
        self.walkie_reaction_cooldown_secs = 0.0;
        self.walkie_retreat_until_secs = -100.0;
        self.walkie_cut_lights_hint = false;
        self.escape_scout_secs = 0.0;
        self.escape_scout_done = false;
        self.prev_health = None;
        self.last_damage_secs = -100.0;
        self.last_glitch_secs = -100.0;
        self.hide_elapsed_secs = 0.0;
        self.last_hunt_cue_secs = -100.0;
        self.was_hiding = false;
        self.post_hunt_recovery_pending = false;
        self.asphyxia_recovery_pending = false;
        self.in_truck_recovery_secs = 0.0;
        self.switch_toggle_cooldowns.clear();
        self.pace_limiter.reset();
        self.failed_nav_tiles.clear();
        self.expel_room_wait_secs = 0.0;
        self.expel_visited_stairs.clear();
        self.last_expel_floor_z = None;
        self.repellent_exhaust_after_secs = -100.0;
        self.recent_room_pair = None;
        self.room_pair_oscillations = 0;
        self.last_room_for_osc = None;
        self.room_pair_evidence_count = 0;
        self.stair_sweep_cooldown_secs = 0.0;
        self.cross_floor_revisit_cooldowns.clear();
        self.radio_lights_off_rooms.clear();
        self.radio_help_hint = None;
        self.radio_hunt_warning_until_secs = -100.0;
        self.radio_reported_breach_room = None;
    }

    /// Transition autopilot cleanly to the terminal `dead` state on player incapacitation.
    pub(crate) fn mark_dead(&mut self) {
        self.active_target_entity = None;
        self.active_target_pos = None;
        self.nudge_dir = None;
        self.traversing_stair = None;
        self.traversing_stair_idle_secs = 0.0;
        self.backpack_swap_target = None;
        self.backpack_swap_cooldown_secs = 0.0;
        self.douse_attempt_secs = 0.0;
        self.after_escape = false;
        self.escape_swept_snapshot.clear();
        self.craft_tracker_before_click = None;
        self.settled_target = None;
        self.failed_nav_tiles.clear();
        self.expel_room_wait_secs = 0.0;
        self.expel_visited_stairs.clear();
        self.last_expel_floor_z = None;
        self.recent_room_pair = None;
        self.room_pair_oscillations = 0;
        self.last_room_for_osc = None;
        self.room_pair_evidence_count = 0;
        self.stair_sweep_cooldown_secs = 0.0;
        self.cross_floor_revisit_cooldowns.clear();
        self.radio_lights_off_rooms.clear();
        self.radio_help_hint = None;
        self.radio_hunt_warning_until_secs = -100.0;
        self.radio_reported_breach_room = None;
        self.asphyxia_recovery_pending = false;
        self.switch_toggle_cooldowns.clear();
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
    fn mark_dead_clears_active_targets_and_sets_terminal_state() {
        let mut state = AutopilotState::default();
        state.set_goal(AutopilotGoal::WinMission {
            max_duration_secs: 300.0,
        });
        state.active_target_entity = Some(42);
        state.active_target_pos = Some(Position::new_i64(4, 5, 0));
        state.nudge_dir = Some((Vec2::X, 0.5));
        state.traversing_stair = Some(99);
        state.settled_target = Some(Position::new_i64(1, 2, 0));
        state.reflex_active = Some("electronic_glitch".to_string());

        state.mark_dead();

        assert_eq!(state.phase, "dead");
        assert_eq!(state.memory.mission_phase, "dead");
        assert!(state.completed);
        assert_eq!(state.last_note, "player incapacitated / spectating");
        assert!(state.active_target_entity.is_none());
        assert!(state.active_target_pos.is_none());
        assert!(state.nudge_dir.is_none());
        assert!(state.traversing_stair.is_none());
        assert!(state.settled_target.is_none());
        assert!(state.reflex_active.is_none());
    }
}
