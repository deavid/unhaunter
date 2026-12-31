use crate::autopilot::AutopilotState;
use bevy::prelude::*;
use std::collections::HashSet;
use unagent_core::AutopilotGoal;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;
use unplayer_core::components::MainPlayer;
use unreplicon_core::resources::LocalPlayer;
use unspatial_core::position::Position;
use unsquadradio_core::{
    ClientRadioMessage, RadioCallout, ServerRadioBroadcast, sanitize_radio_text,
};

const NORMAL_COOLDOWN_SECS: f64 = 7.0;
const URGENT_COOLDOWN_SECS: f64 = 2.0;
const STUCK_COOLDOWN_SECS: f64 = 20.0;

const LIGHTS_OFF_SUPPRESSION_SECS: f64 = 60.0;
const HUNT_WARNING_SECS: f64 = 10.0;
const HELP_HINT_TTL_SECS: f64 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RadioPriority {
    Normal,
    Urgent,
    Stuck,
}

#[derive(Resource, Debug, Clone)]
pub(crate) struct AutopilotRadioState {
    pub(crate) last_sent_secs: f64,
    pub(crate) last_stuck_sent_secs: f64,
    pub(crate) last_sent_text: Option<String>,
    pub(crate) prev_phase: String,
    pub(crate) prev_prepared_gear: bool,
    pub(crate) prev_sighted_breach_room: Option<String>,
    pub(crate) prev_self_confirmed: HashSet<Evidence>,
    pub(crate) prev_deduced_ghost: Option<GhostType>,
    pub(crate) prev_repellent_crafted: bool,
    pub(crate) prev_ghost_expelled: bool,
    pub(crate) prev_reflex_active: Option<String>,
    pub(crate) prev_stuck_note: bool,
}

impl Default for AutopilotRadioState {
    fn default() -> Self {
        Self {
            last_sent_secs: -100.0,
            last_stuck_sent_secs: -100.0,
            last_sent_text: None,
            prev_phase: "idle".to_string(),
            prev_prepared_gear: false,
            prev_sighted_breach_room: None,
            prev_self_confirmed: HashSet::new(),
            prev_deduced_ghost: None,
            prev_repellent_crafted: false,
            prev_ghost_expelled: false,
            prev_reflex_active: None,
            prev_stuck_note: false,
        }
    }
}

impl AutopilotRadioState {
    /// Sync edge-detection snapshot fields to `autopilot` without emitting chatter.
    pub(crate) fn sync_snapshot(&mut self, autopilot: &AutopilotState) {
        self.prev_phase = autopilot.phase.clone();
        self.prev_prepared_gear = autopilot.prepared_gear;
        self.prev_sighted_breach_room = autopilot.memory.sighted_breach_room.clone();
        self.prev_self_confirmed = autopilot.memory.self_confirmed_evidences.clone();
        self.prev_deduced_ghost = autopilot.memory.deduced_ghost;
        self.prev_repellent_crafted = autopilot.memory.repellent_crafted;
        self.prev_ghost_expelled = autopilot.memory.ghost_expelled;
        self.prev_reflex_active = autopilot.reflex_active.clone();
        self.prev_stuck_note = is_stuck_note(&autopilot.last_note);
    }

    /// Reset rate limiters and sync snapshot when idle or between missions.
    pub(crate) fn reset_for_idle(&mut self, autopilot: &AutopilotState) {
        self.last_sent_secs = -100.0;
        self.last_stuck_sent_secs = -100.0;
        self.last_sent_text = None;
        self.sync_snapshot(autopilot);
    }
}

fn is_stuck_note(note: &str) -> bool {
    note.to_ascii_lowercase().contains("stuck")
}

/// Enforce priority-based radio cooldowns and consecutive duplicate suppression.
pub(crate) fn can_emit_radio_line(
    priority: RadioPriority,
    text: &str,
    now_secs: f64,
    last_sent_secs: f64,
    last_stuck_sent_secs: f64,
    last_sent_text: Option<&str>,
) -> bool {
    if text.is_empty() || last_sent_text == Some(text) {
        return false;
    }
    match priority {
        RadioPriority::Normal => now_secs - last_sent_secs >= NORMAL_COOLDOWN_SECS,
        RadioPriority::Urgent => now_secs - last_sent_secs >= URGENT_COOLDOWN_SECS,
        RadioPriority::Stuck => {
            now_secs - last_stuck_sent_secs >= STUCK_COOLDOWN_SECS
                && now_secs - last_sent_secs >= NORMAL_COOLDOWN_SECS
        }
    }
}

/// Apply a teammate radio callout as a soft, time-bounded hint without hijacking `autopilot.goal`.
pub(crate) fn apply_teammate_callout(
    msg: &ServerRadioBroadcast,
    local_player: Option<&LocalPlayer>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) -> bool {
    if local_player.is_some_and(|lp| msg.sender_uuid == lp.uuid) {
        return false;
    }
    let Some(callout) = msg.callout else {
        return false;
    };
    let room = msg.room.as_deref().map(str::trim).filter(|s| !s.is_empty());

    match callout {
        RadioCallout::BreachHere => {
            let Some(room) = room else {
                return false;
            };
            if !autopilot.failed_breach_rooms.contains(room) {
                autopilot.radio_reported_breach_room = Some(room.to_string());
                return true;
            }
            false
        }
        RadioCallout::LightsOffHere => {
            let Some(room) = room else {
                return false;
            };
            autopilot
                .radio_lights_off_rooms
                .insert(room.to_string(), now_secs + LIGHTS_OFF_SUPPRESSION_SECS);
            true
        }
        RadioCallout::HuntTakeCover => {
            autopilot.radio_hunt_warning_until_secs = now_secs + HUNT_WARNING_SECS;
            autopilot.last_danger_secs = autopilot.last_danger_secs.max(now_secs);
            true
        }
        RadioCallout::RegroupAtVan => {
            autopilot.post_hunt_recovery_pending = true;
            true
        }
        RadioCallout::NeedHelpHere => {
            let Some(room) = room else {
                return false;
            };
            autopilot.radio_help_hint = Some((room.to_string(), now_secs + HELP_HINT_TTL_SECS));
            true
        }
        RadioCallout::ReadyToExpel => {
            autopilot.last_note = format!("radio: {} says ready to expel", msg.sender_name);
            true
        }
    }
}

/// Remove expired soft hints from `autopilot`.
pub(crate) fn expire_radio_hints(autopilot: &mut AutopilotState, now_secs: f64) {
    autopilot
        .radio_lights_off_rooms
        .retain(|_, &mut until| now_secs < until);
    if autopilot
        .radio_help_hint
        .as_ref()
        .is_some_and(|(_, until)| now_secs >= *until)
    {
        autopilot.radio_help_hint = None;
    }
}

/// Select a live Squad Radio voice line for key mission transitions and emergencies.
pub(crate) fn select_radio_voice_line(
    radio_state: &AutopilotRadioState,
    autopilot: &AutopilotState,
    player_pos: Option<Position>,
) -> Option<(RadioPriority, Option<RadioCallout>, Option<String>, String)> {
    // 1. Ghost expelled
    if !radio_state.prev_ghost_expelled && autopilot.memory.ghost_expelled {
        return Some((
            RadioPriority::Urgent,
            None,
            None,
            "Ghost expelled! Heading back to Van.".to_string(),
        ));
    }

    // 2. Hunt / hiding / Sage / high asphyxia
    let new_reflex = autopilot.reflex_active.is_some()
        && autopilot.reflex_active != radio_state.prev_reflex_active;
    let entered_survival_phase = !matches!(
        radio_state.prev_phase.as_str(),
        "survival_hide" | "survival_flee" | "survival_evade_sage"
    ) && matches!(
        autopilot.phase.as_str(),
        "survival_hide" | "survival_flee" | "survival_evade_sage"
    );
    if new_reflex || entered_survival_phase {
        let reflex_lower = autopilot
            .reflex_active
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        let phase_lower = autopilot.phase.to_ascii_lowercase();
        if reflex_lower.contains("sage") || phase_lower.contains("sage") {
            return Some((
                RadioPriority::Urgent,
                None,
                None,
                "Popped Sage — pulling back to Van!".to_string(),
            ));
        }
        if reflex_lower == "high_asphyxia" || reflex_lower.contains("asphyxia") {
            return Some((
                RadioPriority::Urgent,
                None,
                None,
                "Thick miasma, stepping out for air.".to_string(),
            ));
        }
        if matches!(
            reflex_lower.as_str(),
            "ghost_roar_hunt" | "walkie_hunt_warning" | "electronic_glitch" | "hunt_damage_evasion"
        ) {
            return Some((
                RadioPriority::Urgent,
                Some(RadioCallout::HuntTakeCover),
                None,
                "Hunt! Taking cover.".to_string(),
            ));
        }
        if matches!(
            reflex_lower.as_str(),
            "low_sanity_recovery"
                | "low_sanity"
                | "critical_health"
                | "low_health"
                | "post_hunt_recovery"
                | "walkie_wellbeing_retreat"
        ) {
            return Some((
                RadioPriority::Normal,
                None,
                None,
                "Pulling back to the Van to recover.".to_string(),
            ));
        }
    }

    // 3. Repellent crafted / ready
    if (radio_state.prev_phase == "craft_repellent" && autopilot.phase == "expel_ghost")
        || (!radio_state.prev_repellent_crafted && autopilot.memory.repellent_crafted)
    {
        return Some((
            RadioPriority::Urgent,
            Some(RadioCallout::ReadyToExpel),
            None,
            "Repellent crafted — tracking the ghost.".to_string(),
        ));
    }

    // 4. Ghost deduced (None -> Some(g))
    if radio_state.prev_deduced_ghost.is_none()
        && let Some(g) = autopilot.memory.deduced_ghost
    {
        return Some((
            RadioPriority::Urgent,
            Some(RadioCallout::ReadyToExpel),
            None,
            format!("Only {g:?} left — heading to Van to craft repellent."),
        ));
    }

    // 5. Breach sighted in LoS
    if let Some(ref room) = autopilot.memory.sighted_breach_room
        && radio_state.prev_sighted_breach_room.as_ref() != Some(room)
    {
        return Some((
            RadioPriority::Urgent,
            Some(RadioCallout::BreachHere),
            Some(room.clone()),
            format!("Spotted the breach in {room}!"),
        ));
    }

    // 6. Self-confirmed evidence
    let mut new_self_ev: Vec<Evidence> = autopilot
        .memory
        .self_confirmed_evidences
        .iter()
        .copied()
        .filter(|ev| !radio_state.prev_self_confirmed.contains(ev))
        .collect();
    if !new_self_ev.is_empty() {
        new_self_ev.sort_by_key(|ev| ev.name());
        let ev = new_self_ev[0];
        let room_opt = autopilot
            .last_room
            .clone()
            .or_else(|| autopilot.memory.breach_room.clone());
        let room_label = room_opt.as_deref().unwrap_or("here");
        let text = format!("Got {ev:?} in {room_label} — marked it.");
        return Some((RadioPriority::Urgent, None, room_opt, text));
    }

    // 7. Locking cold breach room
    if radio_state.prev_phase == "find_breach"
        && autopilot.phase == "gather_evidence"
        && let Some(ref room) = autopilot.memory.breach_room
    {
        let min_temp = autopilot
            .memory
            .visited_rooms
            .get(room)
            .and_then(|r| r.min_temp_c);
        let text = match min_temp {
            Some(t) => format!("Found cold spot in {room} ({t:.1}C), testing evidence."),
            None => format!("Testing evidence in {room}."),
        };
        return Some((RadioPriority::Normal, None, Some(room.clone()), text));
    }

    // 8. Packing done / heading inside
    if (radio_state.prev_phase == "pack_full_kit" && autopilot.phase == "find_breach")
        || (!radio_state.prev_prepared_gear && autopilot.prepared_gear)
    {
        return Some((
            RadioPriority::Normal,
            None,
            None,
            "Packed up, heading inside.".to_string(),
        ));
    }

    // 9. Stuck / blocked rising edge
    let cur_stuck = is_stuck_note(&autopilot.last_note);
    if !radio_state.prev_stuck_note && cur_stuck {
        let room_or_pos = autopilot.last_room.clone().unwrap_or_else(|| {
            player_pos
                .map(|p| format!("({:.0},{:.0})", p.x, p.y))
                .unwrap_or_else(|| "here".to_string())
        });
        return Some((
            RadioPriority::Stuck,
            None,
            autopilot.last_room.clone(),
            format!("Stuck near {room_or_pos}, trying another route."),
        ));
    }

    None
}

/// Bevy system syncing incoming teammate radio callouts and emitting Theo's live Squad Radio voice.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tick_autopilot_radio(
    time: Res<Time>,
    real_time: Option<Res<Time<Real>>>,
    local_player: Option<Res<LocalPlayer>>,
    mut radio_state: ResMut<AutopilotRadioState>,
    mut autopilot: ResMut<AutopilotState>,
    mut reader: MessageReader<ServerRadioBroadcast>,
    mut writer: MessageWriter<ClientRadioMessage>,
    q_player: Query<&Position, With<MainPlayer>>,
) {
    let now_secs = real_time
        .as_ref()
        .map(|rt| rt.elapsed_secs_f64())
        .unwrap_or_else(|| time.elapsed_secs_f64());

    if autopilot.goal == AutopilotGoal::Idle || autopilot.phase == "idle" {
        for _ in reader.read() {}
        radio_state.reset_for_idle(&autopilot);
        return;
    }

    if autopilot.phase == "dead" || autopilot.completed {
        for _ in reader.read() {}
        radio_state.sync_snapshot(&autopilot);
        return;
    }

    expire_radio_hints(&mut autopilot, now_secs);

    let my_player = local_player.as_deref();
    for msg in reader.read() {
        apply_teammate_callout(msg, my_player, &mut autopilot, now_secs);
    }

    let player_pos = q_player.iter().next().copied();
    if let Some((priority, callout, room, text)) =
        select_radio_voice_line(&radio_state, &autopilot, player_pos)
    {
        let sanitized = sanitize_radio_text(&text);
        if can_emit_radio_line(
            priority,
            &sanitized,
            now_secs,
            radio_state.last_sent_secs,
            radio_state.last_stuck_sent_secs,
            radio_state.last_sent_text.as_deref(),
        ) {
            writer.write(ClientRadioMessage {
                callout,
                room,
                text: sanitized.clone(),
            });
            radio_state.last_sent_secs = now_secs;
            if priority == RadioPriority::Stuck {
                radio_state.last_stuck_sent_secs = now_secs;
            }
            radio_state.last_sent_text = Some(sanitized);
        }
    }

    radio_state.sync_snapshot(&autopilot);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autopilot::memory::RoomMemory;

    fn make_broadcast(
        sender_uuid_str: &str,
        callout: Option<RadioCallout>,
        room: Option<&str>,
    ) -> ServerRadioBroadcast {
        let text = callout
            .map(|c| c.format_message(room))
            .unwrap_or_else(|| "hello".to_string());
        serde_json::from_value(serde_json::json!({
            "sender_uuid": sender_uuid_str,
            "sender_name": "Partner",
            "sender_tint": 1,
            "callout": callout,
            "room": room,
            "text": text,
        }))
        .expect("valid ServerRadioBroadcast json")
    }

    #[test]
    fn radio_rate_limiter_enforces_normal_urgent_stuck_and_dedup() {
        // Normal requires >= 7.0s
        assert!(can_emit_radio_line(
            RadioPriority::Normal,
            "Packed up, heading inside.",
            10.0,
            2.9,
            -100.0,
            None
        ));
        assert!(!can_emit_radio_line(
            RadioPriority::Normal,
            "Packed up, heading inside.",
            10.0,
            3.5,
            -100.0,
            None
        ));

        // Urgent requires >= 2.0s
        assert!(can_emit_radio_line(
            RadioPriority::Urgent,
            "Hunt! Taking cover.",
            10.0,
            8.0,
            -100.0,
            None
        ));
        assert!(!can_emit_radio_line(
            RadioPriority::Urgent,
            "Hunt! Taking cover.",
            10.0,
            8.1,
            -100.0,
            None
        ));

        // Stuck requires >= 20.0s since last stuck AND >= 7.0s since any sent
        assert!(can_emit_radio_line(
            RadioPriority::Stuck,
            "Stuck near Kitchen, trying another route.",
            30.0,
            23.0,
            10.0,
            None
        ));
        assert!(!can_emit_radio_line(
            RadioPriority::Stuck,
            "Stuck near Kitchen, trying another route.",
            30.0,
            23.0,
            15.0,
            None
        ));
        assert!(!can_emit_radio_line(
            RadioPriority::Stuck,
            "Stuck near Kitchen, trying another route.",
            30.0,
            25.0,
            10.0,
            None
        ));

        // Exact back-to-back duplicate text is always rejected regardless of elapsed time
        assert!(!can_emit_radio_line(
            RadioPriority::Urgent,
            "Hunt! Taking cover.",
            100.0,
            0.0,
            0.0,
            Some("Hunt! Taking cover.")
        ));
    }

    #[test]
    fn radio_ignores_self_broadcasts() {
        let my_uuid_str = "00000000-0000-0000-0000-00000000abcd";
        let mut ap = AutopilotState::default();
        ap.set_goal(AutopilotGoal::WinMission {
            max_duration_secs: 300.0,
        });
        let prev_note = ap.last_note.clone();

        let msg = make_broadcast(
            my_uuid_str,
            Some(RadioCallout::BreachHere),
            Some("Basement"),
        );
        let my_player = LocalPlayer::new(msg.sender_uuid);
        assert!(!apply_teammate_callout(
            &msg,
            Some(&my_player),
            &mut ap,
            50.0
        ));
        assert!(ap.radio_reported_breach_room.is_none());
        assert_eq!(ap.last_note, prev_note);

        let hunt_msg = make_broadcast(my_uuid_str, Some(RadioCallout::HuntTakeCover), None);
        assert!(!apply_teammate_callout(
            &hunt_msg,
            Some(&my_player),
            &mut ap,
            50.0
        ));
        assert_eq!(ap.radio_hunt_warning_until_secs, -100.0);
        assert_eq!(ap.last_danger_secs, -100.0);
    }

    #[test]
    fn radio_teammate_callouts_are_soft_hints_and_never_hijack_goal() {
        let my_id = LocalPlayer::new(
            make_broadcast("00000000-0000-0000-0000-000000000001", None, None).sender_uuid,
        );
        let partner_id = "00000000-0000-0000-0000-000000000002";
        let expected_goal = AutopilotGoal::WinMission {
            max_duration_secs: 300.0,
        };
        let mut ap = AutopilotState::default();
        ap.set_goal(expected_goal.clone());
        ap.failed_breach_rooms.insert("Garage".to_string());

        // 1. BreachHere respects failed_breach_rooms and otherwise sets radio_reported_breach_room
        let failed_breach =
            make_broadcast(partner_id, Some(RadioCallout::BreachHere), Some("Garage"));
        assert!(!apply_teammate_callout(
            &failed_breach,
            Some(&my_id),
            &mut ap,
            10.0
        ));
        assert!(ap.radio_reported_breach_room.is_none());

        let breach_msg =
            make_broadcast(partner_id, Some(RadioCallout::BreachHere), Some("Kitchen"));
        assert!(apply_teammate_callout(
            &breach_msg,
            Some(&my_id),
            &mut ap,
            10.0
        ));
        assert_eq!(ap.radio_reported_breach_room.as_deref(), Some("Kitchen"));
        assert_eq!(ap.goal, expected_goal);

        // 2. LightsOffHere suppresses room switches for 60s and expires cleanly
        let lights_msg =
            make_broadcast(partner_id, Some(RadioCallout::LightsOffHere), Some("Study"));
        assert!(apply_teammate_callout(
            &lights_msg,
            Some(&my_id),
            &mut ap,
            10.0
        ));
        assert_eq!(ap.radio_lights_off_rooms.get("Study"), Some(&70.0));
        expire_radio_hints(&mut ap, 69.9);
        assert!(ap.radio_lights_off_rooms.contains_key("Study"));
        expire_radio_hints(&mut ap, 70.0);
        assert!(!ap.radio_lights_off_rooms.contains_key("Study"));
        assert_eq!(ap.goal, expected_goal);

        // 3. HuntTakeCover sets 10s hunt warning + last_danger_secs
        let hunt_msg = make_broadcast(partner_id, Some(RadioCallout::HuntTakeCover), None);
        assert!(apply_teammate_callout(
            &hunt_msg,
            Some(&my_id),
            &mut ap,
            20.0
        ));
        assert_eq!(ap.radio_hunt_warning_until_secs, 30.0);
        assert_eq!(ap.last_danger_secs, 20.0);
        assert_eq!(ap.goal, expected_goal);

        // 4. RegroupAtVan sets post_hunt_recovery_pending
        let regroup_msg = make_broadcast(partner_id, Some(RadioCallout::RegroupAtVan), None);
        assert!(apply_teammate_callout(
            &regroup_msg,
            Some(&my_id),
            &mut ap,
            25.0
        ));
        assert!(ap.post_hunt_recovery_pending);
        assert_eq!(ap.goal, expected_goal);

        // 5. NeedHelpHere sets 20s help hint and expires cleanly
        let help_msg = make_broadcast(
            partner_id,
            Some(RadioCallout::NeedHelpHere),
            Some("Basement"),
        );
        assert!(apply_teammate_callout(
            &help_msg,
            Some(&my_id),
            &mut ap,
            30.0
        ));
        assert_eq!(ap.radio_help_hint, Some(("Basement".to_string(), 50.0)));
        expire_radio_hints(&mut ap, 49.9);
        assert!(ap.radio_help_hint.is_some());
        expire_radio_hints(&mut ap, 50.0);
        assert!(ap.radio_help_hint.is_none());
        assert_eq!(ap.goal, expected_goal);

        // 6. ReadyToExpel records note only without hijacking phase or goal
        let phase_before = ap.phase.clone();
        let expel_msg = make_broadcast(partner_id, Some(RadioCallout::ReadyToExpel), None);
        assert!(apply_teammate_callout(
            &expel_msg,
            Some(&my_id),
            &mut ap,
            55.0
        ));
        assert_eq!(ap.last_note, "radio: Partner says ready to expel");
        assert_eq!(ap.phase, phase_before);
        assert_eq!(ap.goal, expected_goal);
    }

    #[test]
    fn radio_voice_emits_expected_lines_for_key_moments() {
        let mut ap = AutopilotState::default();
        ap.set_goal(AutopilotGoal::WinMission {
            max_duration_secs: 300.0,
        });
        let mut rs = AutopilotRadioState::default();
        rs.sync_snapshot(&ap);

        // 1. Packing done -> heading inside
        ap.phase = "find_breach".to_string();
        let line = select_radio_voice_line(&rs, &ap, None).expect("pack done line");
        assert_eq!(line.0, RadioPriority::Normal);
        assert_eq!(line.1, None);
        assert_eq!(line.3, "Packed up, heading inside.");
        rs.sync_snapshot(&ap);

        // 2. LoS breach sighted
        ap.memory.sighted_breach_room = Some("Basement".to_string());
        let line = select_radio_voice_line(&rs, &ap, None).expect("los breach line");
        assert_eq!(line.0, RadioPriority::Urgent);
        assert_eq!(line.1, Some(RadioCallout::BreachHere));
        assert_eq!(line.2.as_deref(), Some("Basement"));
        assert_eq!(line.3, "Spotted the breach in Basement!");
        rs.sync_snapshot(&ap);

        // 3. Locking cold breach room
        ap.memory.breach_room = Some("Basement".to_string());
        ap.memory.visited_rooms.insert(
            "Basement".to_string(),
            RoomMemory {
                name: "Basement".to_string(),
                visits: 1,
                dwell_secs: 2.0,
                min_temp_c: Some(3.4),
                max_temp_c: Some(12.0),
                max_emf: None,
                glitch_seen: false,
                non_orb_evidence_seen: false,
                anchor_pos: Position::new_i64(5, 5, 0),
            },
        );
        ap.phase = "gather_evidence".to_string();
        let line = select_radio_voice_line(&rs, &ap, None).expect("cold lock line");
        assert_eq!(line.0, RadioPriority::Normal);
        assert_eq!(
            line.3,
            "Found cold spot in Basement (3.4C), testing evidence."
        );
        rs.sync_snapshot(&ap);

        // 4. Self-confirmed evidence
        ap.last_room = Some("Basement".to_string());
        ap.memory
            .self_confirmed_evidences
            .insert(Evidence::EMFLevel5);
        let line = select_radio_voice_line(&rs, &ap, None).expect("self evidence line");
        assert_eq!(line.0, RadioPriority::Urgent);
        assert_eq!(line.3, "Got EMFLevel5 in Basement — marked it.");
        rs.sync_snapshot(&ap);

        // 5a. Hunt / hiding
        ap.reflex_active = Some("ghost_roar_hunt".to_string());
        ap.phase = "survival_hide".to_string();
        let line = select_radio_voice_line(&rs, &ap, None).expect("hunt hide line");
        assert_eq!(line.0, RadioPriority::Urgent);
        assert_eq!(line.1, Some(RadioCallout::HuntTakeCover));
        assert_eq!(line.3, "Hunt! Taking cover.");
        rs.sync_snapshot(&ap);

        // 5b. Sage evasion
        ap.reflex_active = Some("hunt_damage_evasion".to_string());
        ap.phase = "survival_evade_sage".to_string();
        let line = select_radio_voice_line(&rs, &ap, None).expect("sage line");
        assert_eq!(line.0, RadioPriority::Urgent);
        assert_eq!(line.3, "Popped Sage — pulling back to Van!");
        rs.sync_snapshot(&ap);

        // 5c. High asphyxia
        ap.reflex_active = Some("high_asphyxia".to_string());
        ap.phase = "survival_flee".to_string();
        let line = select_radio_voice_line(&rs, &ap, None).expect("asphyxia line");
        assert_eq!(line.0, RadioPriority::Urgent);
        assert_eq!(line.3, "Thick miasma, stepping out for air.");
        rs.sync_snapshot(&ap);

        // Clear reflex/survival back to gather_evidence
        ap.reflex_active = None;
        ap.phase = "gather_evidence".to_string();
        rs.sync_snapshot(&ap);

        // 6. Ghost deduced
        ap.memory.deduced_ghost = Some(GhostType::BeanSidhe);
        let line = select_radio_voice_line(&rs, &ap, None).expect("deduced ghost line");
        assert_eq!(line.0, RadioPriority::Urgent);
        assert_eq!(line.1, Some(RadioCallout::ReadyToExpel));
        assert_eq!(
            line.3,
            "Only BeanSidhe left — heading to Van to craft repellent."
        );
        rs.sync_snapshot(&ap);

        // 7. Repellent crafted
        ap.phase = "craft_repellent".to_string();
        rs.sync_snapshot(&ap);
        ap.phase = "expel_ghost".to_string();
        ap.memory.repellent_crafted = true;
        let line = select_radio_voice_line(&rs, &ap, None).expect("repellent line");
        assert_eq!(line.0, RadioPriority::Urgent);
        assert_eq!(line.1, Some(RadioCallout::ReadyToExpel));
        assert_eq!(line.3, "Repellent crafted — tracking the ghost.");
        rs.sync_snapshot(&ap);

        // 8. Ghost expelled
        ap.memory.ghost_expelled = true;
        let line = select_radio_voice_line(&rs, &ap, None).expect("expelled line");
        assert_eq!(line.0, RadioPriority::Urgent);
        assert_eq!(line.3, "Ghost expelled! Heading back to Van.");
        rs.sync_snapshot(&ap);

        // 9. Stuck rising edge
        ap.last_room = Some("Hallway".to_string());
        ap.last_note = "stuck detected; blacklisting target and nudging".to_string();
        let line = select_radio_voice_line(&rs, &ap, None).expect("stuck line");
        assert_eq!(line.0, RadioPriority::Stuck);
        assert_eq!(line.3, "Stuck near Hallway, trying another route.");
        rs.sync_snapshot(&ap);
        assert!(select_radio_voice_line(&rs, &ap, None).is_none());
    }

    #[test]
    fn radio_voice_never_emits_hunt_take_cover_for_dim_roar_or_wellbeing_retreats() {
        // Mild dim rage roar (`ghost_early_warning`) even when hiding must never cry hunt.
        let mut ap = AutopilotState::default();
        let mut rs = AutopilotRadioState::default();
        ap.reflex_active = Some("ghost_early_warning".to_string());
        ap.phase = "survival_hide".to_string();
        assert!(select_radio_voice_line(&rs, &ap, None).is_none());
        rs.sync_snapshot(&ap);

        // High asphyxia emits miasma line, never hunt.
        ap.reflex_active = Some("high_asphyxia".to_string());
        ap.phase = "survival_flee".to_string();
        let line = select_radio_voice_line(&rs, &ap, None).expect("asphyxia line");
        assert_eq!(line.0, RadioPriority::Urgent);
        assert_eq!(line.1, None);
        assert_eq!(line.3, "Thick miasma, stepping out for air.");
        rs.sync_snapshot(&ap);

        // Non-hunt retreats emit normal Van recovery line, never hunt.
        for reason in [
            "low_sanity_recovery",
            "low_sanity",
            "critical_health",
            "low_health",
            "post_hunt_recovery",
            "walkie_wellbeing_retreat",
        ] {
            ap.reflex_active = None;
            ap.phase = "gather_evidence".to_string();
            rs.sync_snapshot(&ap);

            ap.reflex_active = Some(reason.to_string());
            ap.phase = "survival_flee".to_string();
            let line = select_radio_voice_line(&rs, &ap, None)
                .unwrap_or_else(|| panic!("expected recovery line for {reason}"));
            assert_eq!(line.0, RadioPriority::Normal, "priority for {reason}");
            assert_eq!(line.1, None, "callout for {reason}");
            assert_eq!(line.3, "Pulling back to the Van to recover.");
        }

        // Actual hunt cues DO emit HuntTakeCover.
        for hunt_reason in [
            "ghost_roar_hunt",
            "walkie_hunt_warning",
            "electronic_glitch",
            "hunt_damage_evasion",
        ] {
            ap.reflex_active = None;
            ap.phase = "gather_evidence".to_string();
            rs.sync_snapshot(&ap);

            ap.reflex_active = Some(hunt_reason.to_string());
            ap.phase = "survival_hide".to_string();
            let line = select_radio_voice_line(&rs, &ap, None)
                .unwrap_or_else(|| panic!("expected hunt line for {hunt_reason}"));
            assert_eq!(line.0, RadioPriority::Urgent);
            assert_eq!(line.1, Some(RadioCallout::HuntTakeCover));
            assert_eq!(line.3, "Hunt! Taking cover.");
        }
    }
}
