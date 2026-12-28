use crate::actions::{AgentActionState, clear_waypoints, spawn_waypoint};
use crate::autopilot::memory::{
    KnownObject, deduce_possible_ghosts_with_journal, is_pos_near_stair,
};
use crate::autopilot::pacing::{ActionCategory, ActionUrgency, HUMAN_INTERACTION_COOLDOWN_SECS};
use crate::autopilot::steering;
use crate::autopilot::survival::{
    self, HIDE_MAX_DURATION_SECS, HIDE_QUIET_CLEAR_SECS, SurvivalContext, SurvivalDirective,
    evaluate_survival, needs_escape_scout_before_deep_dwell, should_flip_switch_on,
    should_stay_hidden,
};
use crate::autopilot::thermal;
use crate::autopilot::walkie::{WalkieReaction, classify_walkie_event};
use crate::autopilot::{AutopilotState, is_player_incapacitated};
use crate::http_bridge::AgentCommandQueues;
use crate::perception::RecentAudioLog;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::collections::{HashMap, HashSet};
use unagent_core::AutopilotGoal;
use unboard_core::resources::{roomdb::RoomTopology, visibility_data::VisibilityData};
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::components::{
    core::{Electronic, ItemName, StatusText},
    playergear::{BELT_SLOT_COUNT, PlayerGear},
};
use ungear_core::messages::{BackpackSwapTarget, RequestRummageAudio};
use ungear_core::resources::backpack::{BackpackUiState, InventoryChannel, RUMMAGE_CHANNEL_SECS};
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::{
    flashlight::{Flashlight, FlashlightStatus},
    repellentflask::RepellentFlask,
};
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::difficulty_ext::DifficultyGhostExt;
use uninput_core::{components::PlayerInput, states::InGameUiState};
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;
use uninvestigation_core::messages::RequestJournalEvidenceToggle;
use uninvestigation_core::resources::current_evidence_readings::{
    CurrentEvidenceReadings, HIGH_CLARITY_THRESHOLD,
};
use unlight_core::resources::light_grid::LightGrid;
use unmission_core::resources::MissionEndRequested;
use unmission_core::types::SimulationState;
use unnavigation_core::{
    components::waypoint::{Waypoint, WaypointOwner, WaypointQueue, WaypointType},
    pathfinding::Pathfinder,
};
use unplayer_core::components::{Hiding, MainPlayer, PlayerSpectating, PlayerSprite};
use unreplicon_core::components::MissionGoalEntity;
use unreplicon_core::repellent_tracker::RepellentCraftTracker;
use unspatial_core::{
    boardposition::BoardPosition, direction::Direction, orientation::Orientation,
    position::Position,
};
use untruck_core::components::{
    in_truck::InTruck, truck_tab::TruckTab, truck_ui_button::TruckUIButton,
    truck_ui_markers::VanLoadoutButton,
};
use untruck_core::types::{
    tab::{TabContents, TabState},
    truck_button::{TruckButtonState, TruckButtonType},
};
use unvitals_core::components::{PlayerVitals, Stamina};
use unwalkie_core::events::walkie_types::{WalkieEvent, WalkieTalkingEvent};

const MIN_ROOM_SWEEP_DWELL_SECS: f32 = 4.0;
const PREPARE_GEAR_OUTSIDE_TIMEOUT_SECS: f32 = 10.0;
const PREPARE_GEAR_TRUCK_TIMEOUT_SECS: f32 = 8.0;

const WIN_MISSION_KIT: &[GearKind] = &[
    GearKind::Flashlight,
    GearKind::Thermometer,
    GearKind::EMFMeter,
    GearKind::SageBundle,
    GearKind::UVTorch,
    GearKind::GeigerCounter,
    GearKind::SpiritBox,
    GearKind::Recorder,
    GearKind::Videocam,
    GearKind::RedTorch,
    // Omit QuartzStone: cracking triggers an upstream Walkie QuartzCrackedFeedback
    // -> attach_flat_audio despawned-entity panic during hunts.
];

#[derive(SystemParam)]
pub(crate) struct AutopilotContextParams<'w, 's> {
    time: Res<'w, Time<Virtual>>,
    real_time: Res<'w, Time<Real>>,
    ui_context: Res<'w, State<UIContextState>>,
    sim_state: Res<'w, State<SimulationState>>,
    in_game_ui: Option<Res<'w, State<InGameUiState>>>,
    room_topology: Option<Res<'w, RoomTopology>>,
    audio_log: Res<'w, RecentAudioLog>,
    difficulty: Option<Res<'w, CurrentDifficulty>>,
    evidence_readings: Option<Res<'w, CurrentEvidenceReadings>>,
    light_grid: Option<Res<'w, LightGrid>>,
    mission_end_req: Option<Res<'w, MissionEndRequested>>,
    backpack_ui: Option<ResMut<'w, BackpackUiState>>,
    writer_rummage_audio: MessageWriter<'w, RequestRummageAudio>,
    writer_journal_evidence: MessageWriter<'w, RequestJournalEvidenceToggle>,
    ev_walkie: MessageReader<'w, 's, WalkieTalkingEvent>,
    q_ghost_guess: Query<'w, 's, &'static GhostGuess, With<MissionGoalEntity>>,
    q_craft_tracker: Query<'w, 's, &'static RepellentCraftTracker, With<MissionGoalEntity>>,
    q_ui_texts: Query<'w, 's, &'static Text>,
}

#[derive(SystemParam)]
pub(crate) struct TruckLoadoutUiParams<'w, 's> {
    q_tabs: Query<'w, 's, (Entity, &'static TruckTab)>,
    q_van_buttons: Query<'w, 's, (Entity, &'static VanLoadoutButton)>,
    q_ui_buttons: Query<'w, 's, (Entity, &'static TruckUIButton)>,
}

type LocalAutopilotPlayer<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Position,
        &'static mut Direction,
        &'static mut PlayerInput,
        &'static mut WaypointQueue,
        Option<&'static VisibilityData>,
        Option<&'static PlayerGear>,
        Option<&'static PlayerVitals>,
        Option<&'static Stamina>,
        Option<&'static InTruck>,
        Option<&'static Hiding>,
        Option<&'static PlayerSpectating>,
    ),
    (With<PlayerSprite>, With<MainPlayer>),
>;

type GearItemQuery<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static Toggleable>,
        Option<&'static Electronic>,
        Option<&'static GearKind>,
        Option<&'static ItemName>,
        Option<&'static StatusText>,
        Option<&'static RepellentFlask>,
        Option<&'static Flashlight>,
    ),
>;

type RemotePlayerQuery<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Position, Option<&'static PlayerGear>),
    (
        With<PlayerSprite>,
        Without<MainPlayer>,
        Without<InTruck>,
        Without<PlayerSpectating>,
    ),
>;

fn breaker_blocks_interact(
    player_pos: Position,
    target_dist: f32,
    autopilot: &AutopilotState,
) -> bool {
    steering::breaker_would_intercept_interact(
        &player_pos,
        target_dist,
        autopilot
            .memory
            .known_breakers
            .values()
            .map(|b| (b.pos, b.is_on)),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn tick_autopilot(
    mut commands: Commands,
    mut ctx: AutopilotContextParams,
    mut queues: ResMut<AgentCommandQueues>,
    mut autopilot: ResMut<AutopilotState>,
    mut action_state: ResMut<AgentActionState>,
    mut q_player: LocalAutopilotPlayer,
    q_gear: GearItemQuery,
    truck_ui: TruckLoadoutUiParams,
    q_existing_waypoints: Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    q_waypoint_data: Query<(&Position, &Waypoint), With<WaypointOwner>>,
    q_remote_players: RemotePlayerQuery,
    q_ghosts: Query<&'static Position, With<GhostSprite>>,
    pathfinder: Option<Pathfinder>,
) {
    // 1. Service queued SetAutopilot / GetAutopilot requests first.
    while let Some((new_goal, reply)) = queues.autopilot_set.pop_front() {
        autopilot.set_goal(new_goal.clone());
        if let Some((_, _, _, mut player_input, mut waypoint_queue, _, _, _, _, _, _, _)) =
            q_player.iter_mut().next()
        {
            stop_and_clear_waypoints(
                &mut commands,
                &q_existing_waypoints,
                &mut waypoint_queue,
                &mut player_input,
                &mut autopilot,
            );
        }
        let _ = reply.send(autopilot.to_status());
    }

    while let Some(reply) = queues.autopilot_get.pop_front() {
        let _ = reply.send(autopilot.to_status());
    }

    if autopilot.goal == AutopilotGoal::Idle || autopilot.completed {
        return;
    }

    let is_win_mission = matches!(autopilot.goal, AutopilotGoal::WinMission { .. });
    if is_win_mission && *ctx.ui_context.get() == UIContextState::Summary {
        autopilot.completed = true;
        autopilot.phase = "completed".to_string();
        autopilot.memory.mission_phase = "completed".to_string();
        autopilot.last_note = "mission ended; summary reached".to_string();
        return;
    }

    if *ctx.ui_context.get() != UIContextState::InGame
        || *ctx.sim_state.get() != SimulationState::Ready
    {
        return;
    }

    let Some((
        player_entity,
        player_pos,
        mut dir,
        mut player_input,
        mut waypoint_queue,
        vis_data,
        gear,
        vitals,
        stamina,
        in_truck,
        hiding,
        spectating,
    )) = q_player.iter_mut().next()
    else {
        return;
    };

    if is_player_incapacitated(spectating.is_some(), vitals.map(|v| v.health)) {
        stop_and_clear_waypoints(
            &mut commands,
            &q_existing_waypoints,
            &mut waypoint_queue,
            &mut player_input,
            &mut autopilot,
        );
        player_input.aim_direction = Vec2::ZERO;
        autopilot.mark_dead();
        return;
    }

    let dt = ctx.time.delta_secs();
    let now_secs = ctx.real_time.elapsed_secs_f64();
    autopilot.elapsed_secs += dt;
    autopilot.pace_limiter.tick(dt);
    let pre_button_presses_len = action_state.pending_button_presses.len();
    autopilot.interact_cooldown_secs = (autopilot.interact_cooldown_secs - dt).max(0.0);
    autopilot.douse_cooldown_secs = (autopilot.douse_cooldown_secs - dt).max(0.0);
    autopilot.truck_exit_cooldown_secs = (autopilot.truck_exit_cooldown_secs - dt).max(0.0);
    autopilot.walkie_reaction_cooldown_secs =
        (autopilot.walkie_reaction_cooldown_secs - dt).max(0.0);
    autopilot.backpack_swap_cooldown_secs =
        (autopilot.backpack_swap_cooldown_secs - dt).max(0.0);
    autopilot.stair_sweep_cooldown_secs =
        (autopilot.stair_sweep_cooldown_secs - dt).max(0.0);
    if ctx.backpack_ui.as_ref().is_some_and(|b| {
        matches!(b.active_channel, Some(InventoryChannel::RummageSwap { .. }))
    }) {
        autopilot.backpack_swap_cooldown_secs = 0.6;
    } else if autopilot.backpack_swap_cooldown_secs <= 0.0 {
        autopilot.backpack_swap_target = None;
    }
    autopilot.memory.mission_phase = autopilot.phase.clone();
    if autopilot.traversing_stair.is_some() && waypoint_queue.is_empty() {
        autopilot.traversing_stair_idle_secs += dt;
        if (player_pos.z - player_pos.z.round()).abs() <= 0.05
            || autopilot.traversing_stair_idle_secs >= 1.5
        {
            autopilot.traversing_stair = None;
            autopilot.traversing_stair_idle_secs = 0.0;
            autopilot.stair_sweep_cooldown_secs = 2.0;
        }
    } else {
        autopilot.traversing_stair_idle_secs = 0.0;
    }

    // 1b. Two-way co-op shared journal sync (read teammate progress, write local discoveries).
    if let Ok(gg) = ctx.q_ghost_guess.single() {
        let difficulty_ghosts: Vec<GhostType> = ctx
            .difficulty
            .as_ref()
            .map(|d| d.0.ghost_set().as_vec())
            .unwrap_or_default();
        let shared_found: HashSet<Evidence> = gg.evidences_found.iter().copied().collect();
        let shared_missing: HashSet<Evidence> = gg.evidences_missing.iter().copied().collect();
        let shared_discarded: HashSet<GhostType> = gg.ghosts_discarded.iter().copied().collect();
        let imported = autopilot.memory.sync_from_shared_journal(
            &shared_found,
            &shared_missing,
            &shared_discarded,
            &difficulty_ghosts,
        );
        if imported > 0 {
            autopilot.last_note = format!(
                "synced {} teammate evidence(s) from shared journal (candidates={})",
                imported, autopilot.memory.possible_ghosts_count
            );
        }
        for ev in autopilot.memory.pending_journal_writeouts(&shared_found) {
            if !autopilot
                .journal_writeout_cooldowns
                .get(&ev)
                .is_some_and(|&until| now_secs < until)
            {
                ctx.writer_journal_evidence
                    .write(RequestJournalEvidenceToggle {
                        evidence: ev,
                        discard: false,
                        mark_as_found: true,
                    });
                autopilot.memory.mark_evidence_written_out(ev);
                autopilot
                    .journal_writeout_cooldowns
                    .insert(ev, now_secs + 2.5);
            }
        }
    }

    let in_truck_now = in_truck.is_some()
        || ctx
            .in_game_ui
            .as_ref()
            .is_some_and(|s| ***s == InGameUiState::Truck);
    let (left_on, left_elec_on, right_on, right_elec_on, any_glitching) =
        inspect_hands(gear, &q_gear);
    let active_is_light = active_hand_is_light(gear, &q_gear);

    if let Some(v) = vitals {
        if let Some(prev_hp) = autopilot.prev_health
            && v.health < prev_hp - 0.5
        {
            autopilot.last_damage_secs = now_secs;
        }
        autopilot.prev_health = Some(v.health);
    }
    if any_glitching {
        autopilot.last_glitch_secs = now_secs;
    }

    let is_hiding_now = hiding.is_some();
    if is_hiding_now != autopilot.was_hiding {
        autopilot.hide_elapsed_secs = 0.0;
        autopilot.was_hiding = is_hiding_now;
    }
    if is_hiding_now {
        autopilot.hide_elapsed_secs += dt;
    }

    let stamina_pct = stamina
        .filter(|s| s.max > 0.0)
        .map(|s| (s.current / s.max) * 100.0)
        .unwrap_or(100.0);

    autopilot.memory.update_escape_bookmarks(
        *player_pos,
        ctx.room_topology.as_deref(),
        now_secs,
    );

    // 1c. Drain Walkie-Talkie Lady events and apply bounded fair-play reactions.
    let mut walkie_hunt_warning = ctx.audio_log.entries.iter().any(|e| {
        e.source == "walkie"
            && now_secs - e.timestamp_secs <= 12.0
            && e.detail.to_ascii_lowercase().contains("hunt")
    });
    let walkie_events: Vec<WalkieEvent> = ctx.ev_walkie.read().map(|m| m.event.clone()).collect();
    for ev in walkie_events {
        autopilot.last_walkie_seen = Some(format!("{:?}", ev));
        match classify_walkie_event(&ev) {
            WalkieReaction::None => {}
            WalkieReaction::EvadeHunt => {
                walkie_hunt_warning = true;
            }
            WalkieReaction::RetreatToVanForRecovery => {
                autopilot.walkie_retreat_until_secs = now_secs + 12.0;
            }
            WalkieReaction::TurnOnLight => {
                if hiding.is_none()
                    && !in_truck_now
                    && autopilot.walkie_reaction_cooldown_secs <= 0.0
                    && left_on == Some(false)
                    && autopilot.interact_cooldown_secs <= 0.0
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
                {
                    player_input.use_left_hand = true;
                    autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                    autopilot.walkie_reaction_cooldown_secs = 2.0;
                }
            }
            WalkieReaction::ActivateHeldGear => {
                if hiding.is_none()
                    && !in_truck_now
                    && right_on == Some(false)
                    && autopilot.walkie_reaction_cooldown_secs <= 0.0
                    && autopilot.interact_cooldown_secs <= 0.0
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
                {
                    player_input.use_right_hand = true;
                    autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                    autopilot.walkie_reaction_cooldown_secs = 2.0;
                }
            }
            WalkieReaction::CutRoomLights => {
                autopilot.walkie_cut_lights_hint = true;
            }
            WalkieReaction::CycleToolEarly => {
                autopilot.current_tool_dwell_secs = autopilot.current_tool_dwell_secs.max(20.0);
            }
            WalkieReaction::UnhideIfSafe => {
                let quiet_secs = (now_secs - autopilot.last_hunt_cue_secs).max(0.0) as f32;
                if hiding.is_some()
                    && !any_glitching
                    && !walkie_hunt_warning
                    && now_secs - autopilot.last_danger_secs > 1.5
                    && !should_stay_hidden(quiet_secs, autopilot.hide_elapsed_secs)
                {
                    player_input.unhide_requested = true;
                }
            }
            WalkieReaction::ProceedToCraftIfDeduced => {
                if is_win_mission
                    && matches!(autopilot.phase.as_str(), "find_breach" | "gather_evidence")
                    && autopilot.memory.deduced_ghost.is_some()
                {
                    let ambient =
                        thermal::estimate_ambient_temp(&autopilot.memory.thermal_samples);
                    transition_on_deduced_ghost(
                        &mut commands,
                        &q_existing_waypoints,
                        &mut waypoint_queue,
                        &mut player_input,
                        ctx.backpack_ui.as_deref(),
                        gear,
                        &q_gear,
                        ambient,
                        &mut autopilot,
                        "walkie confirmed ghost ID; advancing to craft/expel".to_string(),
                    );
                }
            }
            WalkieReaction::ProceedToEndMission => {
                if matches!(
                    ev,
                    WalkieEvent::GhostExpelledPlayerLingers
                        | WalkieEvent::GhostExpelledPlayerMissed
                ) {
                    autopilot.memory.ghost_expelled = true;
                }
                if is_win_mission
                    && matches!(autopilot.phase.as_str(), "expel_ghost" | "gather_evidence")
                {
                    stop_and_clear_waypoints(
                        &mut commands,
                        &q_existing_waypoints,
                        &mut waypoint_queue,
                        &mut player_input,
                        &mut autopilot,
                    );
                    autopilot.active_target_entity = None;
                    autopilot.active_target_pos = None;
                    autopilot.phase = "end_mission".to_string();
                    autopilot.last_note =
                        "walkie confirmed mission complete; heading to end mission".to_string();
                }
            }
            WalkieReaction::MoveCloserForRepellent => {
                if autopilot.phase == "expel_ghost" {
                    autopilot.expel_sprayed = false;
                    autopilot.expel_spray_secs = 0.0;
                    autopilot.expel_post_spray_secs = 0.0;
                    autopilot.last_note =
                        "walkie: repellent too far; moving closer to retry".to_string();
                }
            }
            WalkieReaction::ReevaluateAfterWrongRepellent => {
                if autopilot.phase == "expel_ghost" {
                    stop_and_clear_waypoints(
                        &mut commands,
                        &q_existing_waypoints,
                        &mut waypoint_queue,
                        &mut player_input,
                        &mut autopilot,
                    );
                    autopilot.active_target_entity = None;
                    autopilot.active_target_pos = None;
                    autopilot.memory.deduced_ghost = None;
                    autopilot.expel_sprayed = false;
                    autopilot.expel_spray_secs = 0.0;
                    autopilot.expel_post_spray_secs = 0.0;
                    autopilot.expel_roar1_secs = None;
                    autopilot.breach_gather_idle_secs = 0.0;
                    autopilot.phase = "gather_evidence".to_string();
                    autopilot.last_note =
                        "walkie: incorrect repellent hint; returning to gather_evidence"
                            .to_string();
                }
            }
        }
    }

    let full_roar_recent = !autopilot.expel_sprayed
        && ctx
            .audio_log
            .entries
            .iter()
            .any(|e| now_secs - e.timestamp_secs <= 8.0 && e.detail.contains("ghost-roar-"));
    let radio_hunt_warning = now_secs < autopilot.radio_hunt_warning_until_secs;
    let dim_roar_recent = radio_hunt_warning
        || ctx
            .audio_log
            .entries
            .iter()
            .any(|e| now_secs - e.timestamp_secs <= 5.0 && e.detail.contains("ghost-effect-"));
    let taking_hunt_damage = now_secs - autopilot.last_damage_secs <= 4.0;

    let full_roar_25s = !autopilot.expel_sprayed
        && ctx
            .audio_log
            .entries
            .iter()
            .any(|e| now_secs - e.timestamp_secs <= 25.0 && e.detail.contains("ghost-roar-"));
    let dim_roar_25s = ctx
        .audio_log
        .entries
        .iter()
        .any(|e| now_secs - e.timestamp_secs <= 25.0 && e.detail.contains("ghost-effect-"));
    let recent_glitch_20s = any_glitching || now_secs - autopilot.last_glitch_secs <= 20.0;
    let recent_walkie_20s = walkie_hunt_warning
        || now_secs < autopilot.walkie_retreat_until_secs
        || ctx.audio_log.entries.iter().any(|e| {
            e.source == "walkie"
                && now_secs - e.timestamp_secs <= 20.0
                && {
                    let d = e.detail.to_ascii_lowercase();
                    d.contains("hunt") || d.contains("sanity") || d.contains("lowhealth")
                }
        });
    let near_breach = autopilot.memory.breach_room.as_deref().is_some_and(|br| {
        autopilot.last_room.as_deref() == Some(br)
            || autopilot.memory.visited_rooms.get(br).is_some_and(|rm| {
                rm.anchor_pos.z.round() == player_pos.z.round()
                    && player_pos.distance(&rm.anchor_pos) <= 6.0
            })
    });
    let is_tense = dim_roar_25s
        || full_roar_25s
        || recent_glitch_20s
        || recent_walkie_20s
        || radio_hunt_warning
        || near_breach;

    if !in_truck_now {
        autopilot.in_truck_recovery_secs = 0.0;
    }

    // 2. Check Truck state handling.
    let keep_truck_open = matches!(
        autopilot.phase.as_str(),
        "prepare_gear" | "pack_full_kit" | "craft_repellent" | "end_mission"
    );
    if matches!(autopilot.goal, AutopilotGoal::ReturnToTruck)
        || autopilot.phase == "return_to_truck"
        || (!is_win_mission && autopilot.phase == "survival_flee")
    {
        if in_truck_now {
            stop_and_clear_waypoints(
                &mut commands,
                &q_existing_waypoints,
                &mut waypoint_queue,
                &mut player_input,
                &mut autopilot,
            );
            autopilot.completed = true;
            autopilot.phase = "completed".to_string();
            autopilot.memory.mission_phase = "completed".to_string();
            autopilot.reflex_active = None;
            autopilot.asphyxia_recovery_pending = false;
            autopilot.last_note = "returned to truck".to_string();
            let urgency = autopilot_urgency(&autopilot);
            enforce_human_pace(
                &mut autopilot,
                &mut player_input,
                &mut action_state,
                pre_button_presses_len,
                urgency,
            );
            return;
        }
    } else if is_win_mission && autopilot.phase == "survival_flee" && in_truck_now {
        stop_and_clear_waypoints(
            &mut commands,
            &q_existing_waypoints,
            &mut waypoint_queue,
            &mut player_input,
            &mut autopilot,
        );
        douse_electronic_gear(
            left_elec_on,
            right_elec_on,
            active_is_light,
            &mut player_input,
            &mut autopilot,
        );
        if any_glitching || walkie_hunt_warning || full_roar_recent {
            autopilot.last_danger_secs = now_secs;
            autopilot.in_truck_recovery_secs = 0.0;
            autopilot.last_note = "waiting in truck for danger to clear".to_string();
        } else {
            autopilot.in_truck_recovery_secs += dt;
            let recovering_from_asphyxia = autopilot.asphyxia_recovery_pending
                || autopilot.reflex_active.as_deref() == Some("high_asphyxia");
            let (asphyxia_immediate, asphyxia_acute, sanity) = vitals
                .map(|v| (v.asphyxia_immediate, v.asphyxia_acute, v.sanity))
                .unwrap_or((0.0, 0.0, 100.0));
            let calm_recovered = survival::is_van_recovery_complete(
                recovering_from_asphyxia,
                asphyxia_immediate,
                asphyxia_acute,
                now_secs - autopilot.last_danger_secs,
                sanity,
                autopilot.in_truck_recovery_secs,
            );
            if calm_recovered {
                autopilot.post_hunt_recovery_pending = false;
                autopilot.asphyxia_recovery_pending = false;
                autopilot.in_truck_recovery_secs = 0.0;
                autopilot.reflex_active = None;
                let resume = if autopilot.memory.ghost_expelled {
                    "end_mission".to_string()
                } else {
                    autopilot
                        .return_phase
                        .take()
                        .unwrap_or_else(|| "gather_evidence".to_string())
                };
                autopilot.phase = resume;
                // Reset dwell for slow-ramping visual tools whose clarity decays to 0 in the truck;
                // retain half dwell for fast digital sensors.
                if autopilot.active_left_evidence.is_some() {
                    autopilot.current_tool_dwell_secs = 0.0;
                } else {
                    autopilot.current_tool_dwell_secs *= 0.5;
                }
                autopilot.last_progress_pos = None;
                autopilot.last_note =
                    format!("danger cleared in truck; resuming {}", autopilot.phase);
            } else if recovering_from_asphyxia {
                autopilot.last_note = format!(
                    "recovering from asphyxia in truck (imm={:.1}, acute={:.1}, {:.1}/30.0s)",
                    asphyxia_immediate,
                    asphyxia_acute,
                    autopilot.in_truck_recovery_secs
                );
            } else {
                autopilot.last_note = format!(
                    "recovering in truck ({:.1}/18.0s)",
                    autopilot.in_truck_recovery_secs
                );
            }
        }
        let urgency = autopilot_urgency(&autopilot);
        enforce_human_pace(
            &mut autopilot,
            &mut player_input,
            &mut action_state,
            pre_button_presses_len,
            urgency,
        );
        return;
    } else if in_truck_now && !keep_truck_open {
        if autopilot.truck_exit_cooldown_secs <= 0.0 {
            action_state.pending_key_presses.push(KeyCode::Escape);
            autopilot.pending_escape_exit = true;
            autopilot.truck_exit_cooldown_secs = 1.0;
            autopilot.last_note = "exiting truck".to_string();
        }
        let urgency = autopilot_urgency(&autopilot);
        enforce_human_pace(
            &mut autopilot,
            &mut player_input,
            &mut action_state,
            pre_button_presses_len,
            urgency,
        );
        return;
    } else if !in_truck_now && autopilot.pending_escape_exit {
        autopilot.pending_escape_exit = false;
    }

    // 3. Survival Reflex (overrides tactical phases outside the truck).
    let suppress_survival = in_truck_now && keep_truck_open;
    let walkie_retreat_hint = !in_truck_now && now_secs < autopilot.walkie_retreat_until_secs;
    let glitch_for_survival = if is_win_mission && autopilot.phase == "expel_ghost" {
        // In expel_ghost we intentionally approach the ghost/breach; only trigger glitch survival
        // if electronic gear is actually turned ON.
        any_glitching && (left_elec_on || right_elec_on)
    } else {
        any_glitching
    };

    if glitch_for_survival
        || walkie_hunt_warning
        || full_roar_recent
        || dim_roar_recent
        || taking_hunt_damage
    {
        autopilot.last_hunt_cue_secs = now_secs;
    }

    let quiet_secs = (now_secs - autopilot.last_hunt_cue_secs).max(0.0) as f32;

    if !suppress_survival
        && is_hiding_now
        && autopilot.reflex_active.is_some()
        && should_stay_hidden(quiet_secs, autopilot.hide_elapsed_secs)
    {
        autopilot.phase = "survival_hide".to_string();
        douse_electronic_gear(
            left_elec_on,
            right_elec_on,
            active_is_light,
            &mut player_input,
            &mut autopilot,
        );
        stop_and_clear_waypoints(
            &mut commands,
            &q_existing_waypoints,
            &mut waypoint_queue,
            &mut player_input,
            &mut autopilot,
        );
        autopilot.last_note = format!(
            "staying hidden ({:.1}/{:.1}s quiet, {:.1}/{:.1}s total)",
            quiet_secs,
            HIDE_QUIET_CLEAR_SECS,
            autopilot.hide_elapsed_secs,
            HIDE_MAX_DURATION_SECS
        );
        apply_purposeful_aim(
            *player_pos,
            dt,
            gear,
            &q_gear,
            ctx.room_topology.as_deref(),
            &mut autopilot,
            &mut player_input,
            &mut dir,
        );
        let urgency = autopilot_urgency(&autopilot);
        enforce_human_pace(
            &mut autopilot,
            &mut player_input,
            &mut action_state,
            pre_button_presses_len,
            urgency,
        );
        return;
    }

    let hiding_spot_rooms: HashMap<u64, String> = ctx
        .room_topology
        .as_ref()
        .map(|rt| {
            autopilot
                .memory
                .known_hiding_spots
                .iter()
                .filter_map(|(&bits, spot)| {
                    rt.room_tiles
                        .get(&spot.pos.to_board_position())
                        .map(|r| (bits, r.clone()))
                })
                .collect()
        })
        .unwrap_or_default();
    let breach_pos = autopilot
        .memory
        .breach_room
        .as_deref()
        .and_then(|br| autopilot.memory.visited_rooms.get(br))
        .map(|r| r.anchor_pos);
    let has_ready_or_burning_sage =
        find_ready_sage(gear, &q_gear).is_some() || has_burning_sage(gear, &q_gear);

    let last_room_owned = autopilot.last_room.clone();
    let breach_room_owned = autopilot.memory.breach_room.clone();
    let surv_ctx = SurvivalContext {
        vitals,
        glitching: glitch_for_survival,
        walkie_hunt_warning,
        full_roar_recent,
        dim_roar_recent,
        taking_hunt_damage,
        walkie_retreat_hint,
        post_hunt_recovery: autopilot.post_hunt_recovery_pending && !is_hiding_now && !in_truck_now,
        hiding: is_hiding_now,
        has_ready_or_burning_sage,
        player_pos: *player_pos,
        current_room: last_room_owned.as_deref(),
        breach_pos,
        breach_room: breach_room_owned.as_deref(),
        hiding_spot_rooms: &hiding_spot_rooms,
        now_secs,
    };

    if !suppress_survival
        && let Some((reason, directive)) = evaluate_survival(&surv_ctx, &mut autopilot.memory)
    {
        if autopilot.reflex_active.is_none()
            && !autopilot.phase.starts_with("survival_")
        {
            autopilot.return_phase = Some(autopilot.phase.clone());
        }
        autopilot.reflex_active = Some(reason.clone());
        autopilot.last_danger_secs = now_secs;
        if ctx.backpack_ui.as_ref().is_some_and(|b| b.is_open) {
            player_input.cancel_backpack = true;
        }

        match directive {
            SurvivalDirective::StayHidden => {
                autopilot.post_hunt_recovery_pending = true;
                autopilot.phase = "survival_hide".to_string();
                douse_electronic_gear(
                    left_elec_on,
                    right_elec_on,
                    active_is_light,
                    &mut player_input,
                    &mut autopilot,
                );
                stop_and_clear_waypoints(
                    &mut commands,
                    &q_existing_waypoints,
                    &mut waypoint_queue,
                    &mut player_input,
                    &mut autopilot,
                );
                if !should_stay_hidden(quiet_secs, autopilot.hide_elapsed_secs) {
                    player_input.unhide_requested = true;
                    autopilot.reflex_active = None;
                    autopilot.phase = autopilot.return_phase.take().unwrap_or_else(|| {
                        if is_win_mission {
                            "gather_evidence".to_string()
                        } else {
                            "sweep_rooms".to_string()
                        }
                    });
                    autopilot.last_note =
                        format!("hide cap reached ({:.1}s); exiting hiding", autopilot.hide_elapsed_secs);
                } else {
                    autopilot.last_note = format!("staying hidden ({})", reason);
                }
            }
            SurvivalDirective::HideAt(spot_ent, spot_pos) => {
                autopilot.post_hunt_recovery_pending = true;
                if autopilot.phase != "survival_hide" {
                    clear_waypoints(&mut commands, &q_existing_waypoints, &mut waypoint_queue);
                    autopilot.active_target_entity = None;
                    autopilot.active_target_pos = None;
                }
                autopilot.phase = "survival_hide".to_string();
                autopilot.last_note = format!("seeking hiding spot ({})", reason);
                douse_electronic_gear(
                    left_elec_on,
                    right_elec_on,
                    active_is_light,
                    &mut player_input,
                    &mut autopilot,
                );
                player_input.run = true;
                if player_pos.distance_zf(&spot_pos, 6.0) <= 1.4 {
                    clear_waypoints(&mut commands, &q_existing_waypoints, &mut waypoint_queue);
                    autopilot.traversing_stair = None;
                    if !(left_elec_on || right_elec_on) || autopilot.douse_cooldown_secs > 0.0 {
                        player_input.hide_requested = true;
                    }
                } else if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
                    // Let active stair traversal complete before re-planning.
                } else if player_pos.z.round() as i32 != spot_pos.z.round() as i32 {
                    if waypoint_queue.is_empty() || autopilot.active_target_pos != Some(spot_pos) {
                        let routed = route_toward_pos_or_floor(
                            &mut commands,
                            &q_existing_waypoints,
                            player_entity,
                            *player_pos,
                            spot_pos,
                            &mut player_input,
                            &mut waypoint_queue,
                            vis_data,
                            pathfinder.as_ref(),
                            &mut autopilot,
                            now_secs,
                        );
                        if !routed {
                            autopilot.last_note =
                                format!("no stair path to hiding spot ({})", reason);
                        }
                    }
                } else if waypoint_queue.is_empty()
                    || autopilot.active_target_entity != Some(spot_ent.to_bits())
                {
                    navigate_to_interact(
                        &mut commands,
                        &q_existing_waypoints,
                        player_entity,
                        *player_pos,
                        spot_ent,
                        spot_pos,
                        &mut waypoint_queue,
                        vis_data,
                        pathfinder.as_ref(),
                    );
                    autopilot.active_target_entity = Some(spot_ent.to_bits());
                    autopilot.active_target_pos = Some(spot_pos);
                }
            }
            SurvivalDirective::EvadeWithSage(escape_pos) => {
                autopilot.post_hunt_recovery_pending = true;
                if autopilot.phase != "survival_evade_sage" {
                    clear_waypoints(&mut commands, &q_existing_waypoints, &mut waypoint_queue);
                    autopilot.active_target_entity = None;
                    autopilot.active_target_pos = None;
                }
                autopilot.phase = "survival_evade_sage".to_string();
                autopilot.last_note = format!("igniting sage & evading ({})", reason);
                douse_electronic_gear(
                    left_elec_on,
                    right_elec_on,
                    active_is_light,
                    &mut player_input,
                    &mut autopilot,
                );
                if hiding.is_some() {
                    player_input.unhide_requested = true;
                }
                if !has_burning_sage(gear, &q_gear)
                    && autopilot.interact_cooldown_secs <= 0.0
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::GearAction, ActionUrgency::Emergency)
                    && let Some(sage_loc) = find_ready_sage(gear, &q_gear)
                {
                    match sage_loc {
                        GearLocation::RightHand => {
                            player_input.use_right_hand = true;
                            autopilot.interact_cooldown_secs = 0.2;
                        }
                        GearLocation::Belt(slot) => {
                            let _ = try_belt_tap(
                                slot as usize,
                                ctx.backpack_ui.as_deref(),
                                true,
                                &mut player_input,
                                &mut autopilot,
                                0.15,
                            );
                        }
                        _ => {}
                    }
                }
                player_input.run = true;
                navigate_evade_step(
                    &mut commands,
                    &q_existing_waypoints,
                    player_entity,
                    *player_pos,
                    escape_pos,
                    breach_pos,
                    &mut player_input,
                    &mut waypoint_queue,
                    vis_data,
                    pathfinder.as_ref(),
                    &mut autopilot,
                    now_secs,
                );
            }
            SurvivalDirective::EvadeWithoutHiding(escape_pos) => {
                autopilot.post_hunt_recovery_pending = true;
                if autopilot.phase != "survival_evade" {
                    clear_waypoints(&mut commands, &q_existing_waypoints, &mut waypoint_queue);
                    autopilot.active_target_entity = None;
                    autopilot.active_target_pos = None;
                }
                autopilot.phase = "survival_evade".to_string();
                autopilot.last_note = format!("breaking LoS & evading ({})", reason);
                douse_electronic_gear(
                    left_elec_on,
                    right_elec_on,
                    active_is_light,
                    &mut player_input,
                    &mut autopilot,
                );
                if hiding.is_some() {
                    player_input.unhide_requested = true;
                }
                player_input.run = true;
                navigate_evade_step(
                    &mut commands,
                    &q_existing_waypoints,
                    player_entity,
                    *player_pos,
                    escape_pos,
                    breach_pos,
                    &mut player_input,
                    &mut waypoint_queue,
                    vis_data,
                    pathfinder.as_ref(),
                    &mut autopilot,
                    now_secs,
                );
            }
            SurvivalDirective::FleeToVan(van_ent, van_pos) => {
                if reason == "high_asphyxia" {
                    autopilot.asphyxia_recovery_pending = true;
                }
                if autopilot.phase != "survival_flee" {
                    clear_waypoints(&mut commands, &q_existing_waypoints, &mut waypoint_queue);
                    autopilot.active_target_entity = None;
                    autopilot.active_target_pos = None;
                }
                autopilot.phase = "survival_flee".to_string();
                autopilot.last_note = format!("fleeing to van ({})", reason);
                douse_electronic_gear(
                    left_elec_on,
                    right_elec_on,
                    active_is_light,
                    &mut player_input,
                    &mut autopilot,
                );
                if hiding.is_some() {
                    player_input.unhide_requested = true;
                }
                player_input.run = true;
                if !step_active_nudge(
                    &mut commands,
                    &q_existing_waypoints,
                    &mut player_input,
                    &mut waypoint_queue,
                    &mut autopilot,
                    dt,
                ) {
                    run_return_to_truck_step(
                        &mut commands,
                        &q_existing_waypoints,
                        player_entity,
                        *player_pos,
                        van_ent,
                        van_pos,
                        &mut player_input,
                        &mut waypoint_queue,
                        vis_data,
                        pathfinder.as_ref(),
                        &mut autopilot,
                        now_secs,
                    );
                    update_stuck_detector(
                        &mut commands,
                        &q_existing_waypoints,
                        *player_pos,
                        &mut player_input,
                        &mut waypoint_queue,
                        &mut autopilot,
                        now_secs,
                    );
                }
            }
            SurvivalDirective::DouseGear => {
                autopilot.phase = "survival_hide".to_string();
                autopilot.last_note = format!("dousing gear ({})", reason);
                douse_electronic_gear(
                    left_elec_on,
                    right_elec_on,
                    active_is_light,
                    &mut player_input,
                    &mut autopilot,
                );
            }
        }
        if hiding.is_none() && !in_truck_now && !waypoint_queue.is_empty() {
            refine_autopilot_steering(
                &mut commands,
                &q_waypoint_data,
                *player_pos,
                &mut player_input,
                &mut waypoint_queue,
                &mut autopilot,
            );
        }
        apply_purposeful_aim(
            *player_pos,
            dt,
            gear,
            &q_gear,
            ctx.room_topology.as_deref(),
            &mut autopilot,
            &mut player_input,
            &mut dir,
        );
        let urgency = autopilot_urgency(&autopilot);
        enforce_human_pace(
            &mut autopilot,
            &mut player_input,
            &mut action_state,
            pre_button_presses_len,
            urgency,
        );
        return;
    } else if autopilot.reflex_active.is_some() {
        let clear_delay = if autopilot.phase == "survival_flee" {
            10.0
        } else {
            3.0
        };
        if now_secs - autopilot.last_danger_secs > clear_delay {
            autopilot.reflex_active = None;
            autopilot.asphyxia_recovery_pending = false;
            if hiding.is_some() {
                player_input.unhide_requested = true;
            }
            autopilot.phase = autopilot.return_phase.take().unwrap_or_else(|| {
                if is_win_mission {
                    "gather_evidence".to_string()
                } else {
                    "sweep_rooms".to_string()
                }
            });
            autopilot.last_note = format!("danger cleared, resuming {}", autopilot.phase);
            stop_and_clear_waypoints(
                &mut commands,
                &q_existing_waypoints,
                &mut waypoint_queue,
                &mut player_input,
                &mut autopilot,
            );
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = None;
        } else {
            if autopilot.phase == "survival_flee"
                && !in_truck_now
                && let Some((van_ent, van_pos)) = autopilot.memory.known_van_entry
            {
                player_input.run = true;
                if !step_active_nudge(
                    &mut commands,
                    &q_existing_waypoints,
                    &mut player_input,
                    &mut waypoint_queue,
                    &mut autopilot,
                    dt,
                ) {
                    run_return_to_truck_step(
                        &mut commands,
                        &q_existing_waypoints,
                        player_entity,
                        *player_pos,
                        van_ent,
                        van_pos,
                        &mut player_input,
                        &mut waypoint_queue,
                        vis_data,
                        pathfinder.as_ref(),
                        &mut autopilot,
                        now_secs,
                    );
                }
                if hiding.is_none() && !in_truck_now && !waypoint_queue.is_empty() {
                    refine_autopilot_steering(
                        &mut commands,
                        &q_waypoint_data,
                        *player_pos,
                        &mut player_input,
                        &mut waypoint_queue,
                        &mut autopilot,
                    );
                }
            } else if hiding.is_some() || autopilot.phase.starts_with("survival_") {
                player_input.movement = Vec2::ZERO;
                player_input.run = false;
            }
            apply_purposeful_aim(
                *player_pos,
                dt,
                gear,
                &q_gear,
                ctx.room_topology.as_deref(),
                &mut autopilot,
                &mut player_input,
                &mut dir,
            );
            let urgency = autopilot_urgency(&autopilot);
            enforce_human_pace(
                &mut autopilot,
                &mut player_input,
                &mut action_state,
                pre_button_presses_len,
                urgency,
            );
            return;
        }
    }

    // 4. Handle active stuck-recovery nudge before tactical navigation.
    if step_active_nudge(
        &mut commands,
        &q_existing_waypoints,
        &mut player_input,
        &mut waypoint_queue,
        &mut autopilot,
        dt,
    ) {
        apply_purposeful_aim(
            *player_pos,
            dt,
            gear,
            &q_gear,
            ctx.room_topology.as_deref(),
            &mut autopilot,
            &mut player_input,
            &mut dir,
        );
        let urgency = autopilot_urgency(&autopilot);
        enforce_human_pace(
            &mut autopilot,
            &mut player_input,
            &mut action_state,
            pre_button_presses_len,
            urgency,
        );
        return;
    }

    let current_room = autopilot.last_room.clone();
    let goal = autopilot.goal.clone();
    let (has_thermo, has_emf) = has_sensor_gear(gear, &q_gear);
    let has_both_sensors = has_thermo && has_emf;

    match goal {
        AutopilotGoal::Idle => {}
        AutopilotGoal::ExploreHouse {
            target_rooms,
            max_duration_secs,
            return_to_truck,
        } => {
            if autopilot.phase == "prepare_gear" {
                run_prepare_gear(
                    &mut commands,
                    &q_existing_waypoints,
                    player_entity,
                    *player_pos,
                    dt,
                    in_truck_now,
                    has_thermo,
                    has_emf,
                    left_on,
                    right_on,
                    &mut player_input,
                    &mut waypoint_queue,
                    vis_data,
                    pathfinder.as_ref(),
                    &truck_ui,
                    &mut action_state,
                    &mut autopilot,
                    now_secs,
                );
            } else if autopilot.phase == "approach_and_enter" {
                let cur_z = player_pos.z.round() as i32;
                let elapsed_in_approach = autopilot
                    .entered_exterior_door_secs
                    .map_or(0.0, |t| (autopilot.elapsed_secs - t).max(0.0));
                if steering::should_enter_sweep_from_unnamed_lobby(
                    current_room.is_some(),
                    autopilot.visited_doors.len(),
                    has_stair_on_floor(&autopilot, cur_z, now_secs),
                    elapsed_in_approach,
                ) {
                    autopilot.phase = "sweep_rooms".to_string();
                } else {
                    run_approach_and_enter(
                        &mut commands,
                        &q_existing_waypoints,
                        player_entity,
                        *player_pos,
                        &current_room,
                        &mut player_input,
                        &mut waypoint_queue,
                        vis_data,
                        pathfinder.as_ref(),
                        &mut autopilot,
                        now_secs,
                    );
                    update_stuck_detector(
                        &mut commands,
                        &q_existing_waypoints,
                        *player_pos,
                        &mut player_input,
                        &mut waypoint_queue,
                        &mut autopilot,
                        now_secs,
                    );
                }
            }
            if autopilot.phase == "sweep_rooms" {
                let room_goal = target_rooms.unwrap_or(2);
                let max_dur = max_duration_secs.unwrap_or(105.0);
                let swept_rooms_count = autopilot
                    .memory
                    .visited_rooms
                    .values()
                    .filter(|r| r.dwell_secs >= MIN_ROOM_SWEEP_DWELL_SECS)
                    .count();
                if swept_rooms_count >= room_goal || autopilot.elapsed_secs >= max_dur {
                    stop_and_clear_waypoints(
                        &mut commands,
                        &q_existing_waypoints,
                        &mut waypoint_queue,
                        &mut player_input,
                        &mut autopilot,
                    );
                    autopilot.active_target_entity = None;
                    autopilot.active_target_pos = None;
                    if return_to_truck {
                        autopilot.phase = "return_to_truck".to_string();
                        autopilot.last_note = format!(
                            "swept {}/{} rooms, returning to truck",
                            swept_rooms_count, room_goal
                        );
                    } else {
                        autopilot.completed = true;
                        autopilot.phase = "completed".to_string();
                        autopilot.last_note = format!(
                            "swept {}/{} rooms; completed",
                            swept_rooms_count, room_goal
                        );
                    }
                    apply_purposeful_aim(
                        *player_pos,
                        dt,
                        gear,
                        &q_gear,
                        ctx.room_topology.as_deref(),
                        &mut autopilot,
                        &mut player_input,
                        &mut dir,
                    );
                    let urgency = autopilot_urgency(&autopilot);
                    enforce_human_pace(
                        &mut autopilot,
                        &mut player_input,
                        &mut action_state,
                        pre_button_presses_len,
                        urgency,
                    );
                    return;
                }

                let dwelling_in_room = run_sweep_rooms(
                    &mut commands,
                    &q_existing_waypoints,
                    player_entity,
                    *player_pos,
                    &current_room,
                    swept_rooms_count,
                    room_goal,
                    has_both_sensors,
                    right_on,
                    &q_gear,
                    &q_remote_players,
                    &mut player_input,
                    &mut waypoint_queue,
                    vis_data,
                    pathfinder.as_ref(),
                    ctx.room_topology.as_deref(),
                    ctx.light_grid.as_deref(),
                    &mut autopilot,
                    now_secs,
                );
                if dwelling_in_room {
                    autopilot.last_progress_pos = Some(*player_pos);
                    autopilot.last_progress_secs = autopilot.elapsed_secs;
                } else {
                    update_stuck_detector(
                        &mut commands,
                        &q_existing_waypoints,
                        *player_pos,
                        &mut player_input,
                        &mut waypoint_queue,
                        &mut autopilot,
                        now_secs,
                    );
                }
            } else if autopilot.phase == "return_to_truck" {
                handle_return_to_truck(
                    &mut commands,
                    &q_existing_waypoints,
                    player_entity,
                    *player_pos,
                    &mut player_input,
                    &mut waypoint_queue,
                    vis_data,
                    pathfinder.as_ref(),
                    &mut autopilot,
                    now_secs,
                );
            }
        }
        AutopilotGoal::ReturnToTruck => {
            handle_return_to_truck(
                &mut commands,
                &q_existing_waypoints,
                player_entity,
                *player_pos,
                &mut player_input,
                &mut waypoint_queue,
                vis_data,
                pathfinder.as_ref(),
                &mut autopilot,
                now_secs,
            );
        }
        AutopilotGoal::InvestigateRoom {
            room_name,
            dwell_secs,
        } => {
            if current_room.as_deref() == Some(room_name.as_str()) {
                stop_and_clear_waypoints(
                    &mut commands,
                    &q_existing_waypoints,
                    &mut waypoint_queue,
                    &mut player_input,
                    &mut autopilot,
                );
                autopilot.traversing_stair = None;
                autopilot.room_dwell_secs += dt;
                if autopilot.elapsed_secs - autopilot.last_cycle_secs >= 6.0
                    && autopilot.interact_cooldown_secs <= 0.0
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
                {
                    player_input.inventory_cycle = true;
                    autopilot.last_cycle_secs = autopilot.elapsed_secs;
                    autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                } else if right_on == Some(false)
                    && autopilot.interact_cooldown_secs <= 0.0
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
                {
                    player_input.use_right_hand = true;
                    autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                }
                autopilot.last_note = format!(
                    "dwelling in '{}' ({:.1}/{:.1}s)",
                    room_name, autopilot.room_dwell_secs, dwell_secs
                );
                if autopilot.room_dwell_secs >= dwell_secs {
                    autopilot.completed = true;
                    autopilot.phase = "completed".to_string();
                    autopilot.last_note = format!("investigated '{}'", room_name);
                }
            } else if let Some(anchor_pos) = autopilot
                .memory
                .visited_rooms
                .get(&room_name)
                .map(|rm| rm.anchor_pos)
            {
                if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
                    // Let active stair traversal finish before continuing to anchor_pos.
                } else if player_pos.z.round() as i32 != anchor_pos.z.round() as i32 {
                    if waypoint_queue.is_empty() {
                        let routed = route_toward_pos_or_floor(
                            &mut commands,
                            &q_existing_waypoints,
                            player_entity,
                            *player_pos,
                            anchor_pos,
                            &mut player_input,
                            &mut waypoint_queue,
                            vis_data,
                            pathfinder.as_ref(),
                            &mut autopilot,
                            now_secs,
                        );
                        if !routed {
                            explore_current_floor_for_stairs(
                                &mut commands,
                                &q_existing_waypoints,
                                player_entity,
                                *player_pos,
                                &mut player_input,
                                &mut waypoint_queue,
                                vis_data,
                                pathfinder.as_ref(),
                                &mut autopilot,
                                now_secs,
                            );
                        }
                    }
                } else if waypoint_queue.is_empty() {
                    navigate_to_pos(
                        &mut commands,
                        &q_existing_waypoints,
                        player_entity,
                        *player_pos,
                        anchor_pos,
                        &mut waypoint_queue,
                        vis_data,
                        pathfinder.as_ref(),
                        &mut autopilot,
                        now_secs,
                    );
                    autopilot.active_target_pos = Some(anchor_pos);
                }
                autopilot.last_note = format!("heading to '{}'", room_name);
                update_stuck_detector(
                    &mut commands,
                    &q_existing_waypoints,
                    *player_pos,
                    &mut player_input,
                    &mut waypoint_queue,
                    &mut autopilot,
                    now_secs,
                );
            } else {
                let swept_rooms_count = autopilot
                    .memory
                    .visited_rooms
                    .values()
                    .filter(|r| r.dwell_secs >= MIN_ROOM_SWEEP_DWELL_SECS)
                    .count();
                let dwelling_in_room = run_sweep_rooms(
                    &mut commands,
                    &q_existing_waypoints,
                    player_entity,
                    *player_pos,
                    &current_room,
                    swept_rooms_count,
                    1,
                    has_both_sensors,
                    right_on,
                    &q_gear,
                    &q_remote_players,
                    &mut player_input,
                    &mut waypoint_queue,
                    vis_data,
                    pathfinder.as_ref(),
                    ctx.room_topology.as_deref(),
                    ctx.light_grid.as_deref(),
                    &mut autopilot,
                    now_secs,
                );
                if dwelling_in_room {
                    autopilot.last_progress_pos = Some(*player_pos);
                    autopilot.last_progress_secs = autopilot.elapsed_secs;
                } else {
                    update_stuck_detector(
                        &mut commands,
                        &q_existing_waypoints,
                        *player_pos,
                        &mut player_input,
                        &mut waypoint_queue,
                        &mut autopilot,
                        now_secs,
                    );
                }
            }
        }
        AutopilotGoal::FollowTeammate => {
            let nearest = find_nearest_visible_teammate(
                *player_pos,
                vis_data,
                pathfinder.as_ref(),
                &q_remote_players,
            );
            if let Some((mate_ent, mate_pos)) = nearest {
                let dist = player_pos.distance_zf(&mate_pos, 6.0);
                if dist > 2.5 {
                    if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
                        // Let stair traversal complete.
                    } else if player_pos.z.round() as i32 != mate_pos.z.round() as i32 {
                        if waypoint_queue.is_empty() {
                            route_toward_pos_or_floor(
                                &mut commands,
                                &q_existing_waypoints,
                                player_entity,
                                *player_pos,
                                mate_pos,
                                &mut player_input,
                                &mut waypoint_queue,
                                vis_data,
                                pathfinder.as_ref(),
                                &mut autopilot,
                                now_secs,
                            );
                        }
                    } else if waypoint_queue.is_empty()
                        || autopilot.active_target_entity != Some(mate_ent.to_bits())
                    {
                        navigate_to_pos(
                            &mut commands,
                            &q_existing_waypoints,
                            player_entity,
                            *player_pos,
                            mate_pos,
                            &mut waypoint_queue,
                            vis_data,
                            pathfinder.as_ref(),
                            &mut autopilot,
                            now_secs,
                        );
                        autopilot.active_target_entity = Some(mate_ent.to_bits());
                        autopilot.active_target_pos = Some(mate_pos);
                    }
                    autopilot.last_note = format!("following teammate (dist={:.1})", dist);
                } else {
                    stop_and_clear_waypoints(
                        &mut commands,
                        &q_existing_waypoints,
                        &mut waypoint_queue,
                        &mut player_input,
                        &mut autopilot,
                    );
                    autopilot.active_target_entity = None;
                    autopilot.active_target_pos = Some(mate_pos);
                    autopilot.last_note = format!("holding near teammate (dist={:.1})", dist);
                }
            } else {
                autopilot.last_note = "no visible teammate".to_string();
            }
        }
        AutopilotGoal::WinMission { .. } => {
            run_win_mission(
                &mut commands,
                &q_existing_waypoints,
                player_entity,
                *player_pos,
                dt,
                in_truck_now,
                &current_room,
                left_on,
                right_on,
                gear,
                &q_gear,
                &q_remote_players,
                &q_ghosts,
                &mut player_input,
                &mut waypoint_queue,
                vis_data,
                pathfinder.as_ref(),
                &mut ctx,
                &truck_ui,
                &mut action_state,
                &mut autopilot,
                now_secs,
            );
        }
    }

    if hiding.is_none() && !in_truck_now {
        let dist_to_goal = autopilot
            .active_target_pos
            .map(|tp| player_pos.distance_zf(&tp, 6.0))
            .unwrap_or_else(|| {
                waypoint_queue
                    .0
                    .last()
                    .and_then(|&e| q_waypoint_data.get(e).ok())
                    .map(|(p, _)| player_pos.distance_zf(p, 6.0))
                    .unwrap_or(0.0)
            });
        let indoor_scanning = current_room.is_some()
            && matches!(
                autopilot.phase.as_str(),
                "find_breach" | "gather_evidence" | "sweep_rooms" | "investigate_room"
            );
        player_input.run = steering::should_sprint_tactical(
            is_tense,
            stamina_pct,
            dist_to_goal,
            indoor_scanning,
        );
        if !waypoint_queue.is_empty() {
            refine_autopilot_steering(
                &mut commands,
                &q_waypoint_data,
                *player_pos,
                &mut player_input,
                &mut waypoint_queue,
                &mut autopilot,
            );
        }
    }
    apply_purposeful_aim(
        *player_pos,
        dt,
        gear,
        &q_gear,
        ctx.room_topology.as_deref(),
        &mut autopilot,
        &mut player_input,
        &mut dir,
    );
    let urgency = autopilot_urgency(&autopilot);
    enforce_human_pace(
        &mut autopilot,
        &mut player_input,
        &mut action_state,
        pre_button_presses_len,
        urgency,
    );
}

fn autopilot_urgency(autopilot: &AutopilotState) -> ActionUrgency {
    if autopilot.reflex_active.is_some() || autopilot.phase.starts_with("survival_") {
        ActionUrgency::Emergency
    } else {
        ActionUrgency::Normal
    }
}

fn enforce_human_pace(
    autopilot: &mut AutopilotState,
    player_input: &mut PlayerInput,
    action_state: &mut AgentActionState,
    pre_button_presses_len: usize,
    urgency: ActionUrgency,
) {
    autopilot
        .pace_limiter
        .enforce_discrete_inputs(player_input, urgency);
    autopilot.pace_limiter.enforce_ui_presses(
        &mut action_state.pending_button_presses,
        pre_button_presses_len,
        urgency,
    );
}

fn is_gear_item_on(
    toggle: Option<&Toggleable>,
    flashlight: Option<&Flashlight>,
) -> Option<bool> {
    if let Some(fl) = flashlight {
        Some(fl.status != FlashlightStatus::Off)
    } else {
        toggle.map(|t| t.is_on)
    }
}

fn inspect_hands(
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
) -> (Option<bool>, bool, Option<bool>, bool, bool) {
    let inspect_slot = |slot: Option<Entity>| -> (Option<bool>, bool, bool) {
        let Some(ent) = slot else {
            return (None, false, false);
        };
        let Ok((toggle, elec, _, _, _, _, fl)) = q_gear.get(ent) else {
            return (None, false, false);
        };
        let is_on = is_gear_item_on(toggle, fl);
        let elec_on = elec.is_some() && is_on == Some(true);
        let glitch = elec.is_some_and(|e| e.glitch_intensity > 0.1 || e.glitch_timer > 0.0);
        (is_on, elec_on, glitch)
    };

    let carried_light = gear.and_then(|g| {
        let carried = g
            .belt
            .iter()
            .copied()
            .flatten()
            .chain(g.overflow_entity());
        let mut first_fl = None;
        let mut first_light = None;
        for e in carried {
            let Ok((tog, _, gk, _, _, _, fl)) = q_gear.get(e) else {
                continue;
            };
            if !gk.is_some_and(GearKind::is_light_emitter) {
                continue;
            }
            if is_gear_item_on(tog, fl) == Some(true) {
                return Some(e);
            }
            if gk == Some(&GearKind::Flashlight) && first_fl.is_none() {
                first_fl = Some(e);
            }
            if first_light.is_none() {
                first_light = Some(e);
            }
        }
        first_fl.or(first_light)
    });
    let (l_on, l_elec_on, l_glitch) = inspect_slot(carried_light);
    let (r_on, r_elec_on, r_glitch) = inspect_slot(gear.and_then(|g| g.resolved_active_hand()));
    (l_on, l_elec_on, r_on, r_elec_on, l_glitch || r_glitch)
}

fn has_sensor_gear(gear: Option<&PlayerGear>, q_gear: &GearItemQuery) -> (bool, bool) {
    let Some(gear) = gear else {
        return (false, false);
    };
    let mut has_thermo = false;
    let mut has_emf = false;
    for ent in gear.all_gear_entities() {
        if let Ok((_, _, gk, name, _, _, _)) = q_gear.get(ent) {
            let lower_name = name.map(|n| n.0.to_ascii_lowercase());
            if gk == Some(&GearKind::Thermometer)
                || lower_name
                    .as_deref()
                    .is_some_and(|n| n.contains("thermometer"))
            {
                has_thermo = true;
            }
            if gk == Some(&GearKind::EMFMeter)
                || lower_name.as_deref().is_some_and(|n| n.contains("emf"))
            {
                has_emf = true;
            }
        }
    }
    (has_thermo, has_emf)
}

fn active_hand_is_light(gear: Option<&PlayerGear>, q_gear: &GearItemQuery) -> bool {
    gear.and_then(|g| g.resolved_active_hand())
        .and_then(|e| q_gear.get(e).ok())
        .and_then(|(_, _, gk, _, _, _, _)| gk)
        .is_some_and(GearKind::is_light_emitter)
}

fn douse_electronic_gear(
    left_elec_on: bool,
    right_elec_on: bool,
    active_is_light: bool,
    player_input: &mut PlayerInput,
    autopilot: &mut AutopilotState,
) {
    if (!left_elec_on && !right_elec_on) || autopilot.douse_cooldown_secs > 0.0 {
        return;
    }
    if right_elec_on {
        player_input.use_right_hand = true;
    }
    // Under single-selection, if the active hand IS a light emitter, use_right_hand already
    // toggled it OFF; firing use_left_hand in the same frame would double-toggle it back ON.
    if left_elec_on && !(right_elec_on && active_is_light) {
        player_input.use_left_hand = true;
    }
    autopilot.douse_cooldown_secs = 0.10;
}

#[allow(clippy::too_many_arguments)]
fn run_prepare_gear(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    dt: f32,
    in_truck_now: bool,
    has_thermo: bool,
    has_emf: bool,
    left_on: Option<bool>,
    right_on: Option<bool>,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    truck_ui: &TruckLoadoutUiParams,
    action_state: &mut AgentActionState,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    let has_both = has_thermo && has_emf;

    if in_truck_now {
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        player_input.movement = Vec2::ZERO;
        player_input.run = false;
        autopilot.prep_in_truck_secs += dt;
        autopilot.prep_click_cooldown_secs = (autopilot.prep_click_cooldown_secs - dt).max(0.0);

        if has_both
            || autopilot.prep_equip_done
            || autopilot.prep_in_truck_secs >= PREPARE_GEAR_TRUCK_TIMEOUT_SECS
        {
            autopilot.prep_equip_done = true;
            if autopilot.truck_exit_cooldown_secs <= 0.0 {
                if let Some((exit_ent, _)) = truck_ui.q_ui_buttons.iter().find(|(_, btn)| {
                    matches!(btn.class, TruckButtonType::ExitTruck) && !btn.disabled
                }) {
                    action_state.pending_button_presses.push((exit_ent, None, false));
                } else {
                    action_state.pending_key_presses.push(KeyCode::Escape);
                }
                autopilot.pending_escape_exit = true;
                autopilot.truck_exit_cooldown_secs = 1.0;
                autopilot.last_note = if has_both {
                    "equipped Thermometer & EMFMeter; exiting truck".to_string()
                } else {
                    "truck loadout equip timeout/restricted; exiting truck".to_string()
                };
            }
            return;
        }

        if autopilot.prep_click_cooldown_secs > 0.0 {
            return;
        }

        if let Some((loadout_tab_ent, loadout_tab)) = truck_ui
            .q_tabs
            .iter()
            .find(|(_, tab)| tab.contents == TabContents::Loadout)
        {
            if matches!(loadout_tab.state, TabState::Disabled) {
                autopilot.prep_equip_done = true;
                autopilot.last_note = "loadout tab disabled; exiting truck".to_string();
                return;
            }
            if !matches!(loadout_tab.state, TabState::Selected) {
                if autopilot
                    .pace_limiter
                    .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
                {
                    action_state
                        .pending_button_presses
                        .push((loadout_tab_ent, None, true));
                    autopilot.prep_click_cooldown_secs = 0.5;
                    autopilot.last_note = "selecting Loadout tab".to_string();
                }
                return;
            }
        }

        let target_kind = if !has_thermo {
            GearKind::Thermometer
        } else {
            GearKind::EMFMeter
        };
        if let Some((btn_ent, _)) = truck_ui
            .q_van_buttons
            .iter()
            .find(|(_, vb)| vb.0 == target_kind)
        {
            if autopilot
                .pace_limiter
                .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
            {
                action_state
                    .pending_button_presses
                    .push((btn_ent, None, false));
                autopilot.prep_click_cooldown_secs = 0.5;
                autopilot.last_note = format!("equipping {:?} from van", target_kind);
            }
        } else if !truck_ui.q_van_buttons.is_empty() {
            autopilot.prep_equip_done = true;
            autopilot.last_note = format!("{:?} unavailable in van loadout", target_kind);
        }
        return;
    }

    if !has_both && !autopilot.prep_equip_done {
        if autopilot.elapsed_secs >= PREPARE_GEAR_OUTSIDE_TIMEOUT_SECS {
            autopilot.prep_equip_done = true;
        } else if let Some((_van_ent, van_pos)) = autopilot.memory.known_van_entry {
            let dist = player_pos.distance_zf(&van_pos, 6.0);
            if dist <= 1.6 {
                clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
                if dist > 1.45 {
                    navigate_to_pos(
                        commands,
                        q_existing_waypoints,
                        player_entity,
                        player_pos,
                        van_pos,
                        waypoint_queue,
                        vis_data,
                        pathfinder,
                        autopilot,
                        now_secs,
                    );
                }
                if autopilot.interact_cooldown_secs <= 0.0
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
                {
                    player_input.interact = true;
                    autopilot.interact_cooldown_secs = 0.6;
                    autopilot.last_note =
                        format!("interacting with van entry for gear (dist={:.2})", dist);
                }
                return;
            }

            if waypoint_queue.is_empty() {
                navigate_next_to_pos(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    van_pos,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                    autopilot,
                    now_secs,
                );
                autopilot.active_target_entity = None;
                autopilot.active_target_pos = Some(van_pos);
                autopilot.last_note = format!("walking to van for gear (dist={:.1})", dist);
            }
            update_stuck_detector(
                commands,
                q_existing_waypoints,
                player_pos,
                player_input,
                waypoint_queue,
                autopilot,
                now_secs,
            );
            return;
        } else if autopilot.elapsed_secs < 1.0 {
            autopilot.last_note = "locating van entry".to_string();
            return;
        } else {
            autopilot.prep_equip_done = true;
        }
    }

    autopilot.prep_toggle_secs += dt;

    if autopilot.prep_gear_stage == 0 {
        if left_on == Some(false) {
            if autopilot.interact_cooldown_secs <= 0.0
                && autopilot
                    .pace_limiter
                    .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
            {
                autopilot.prep_gear_stage = 1;
                player_input.use_left_hand = true;
                autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                autopilot.last_note = "turning on left-hand gear".to_string();
            }
            return;
        }
        autopilot.prep_gear_stage = 1;
    }

    if autopilot.prep_gear_stage == 1 && autopilot.interact_cooldown_secs <= 0.0 {
        if right_on == Some(false) {
            if autopilot
                .pace_limiter
                .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
            {
                autopilot.prep_gear_stage = 2;
                player_input.use_right_hand = true;
                autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                autopilot.last_note = "turning on right-hand gear".to_string();
            }
            return;
        }
        autopilot.prep_gear_stage = 2;
    }

    let both_ready = left_on != Some(false) && right_on != Some(false);
    if autopilot.prep_gear_stage >= 2 && (both_ready || autopilot.prep_toggle_secs >= 1.5) {
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = None;
        autopilot.prepared_gear = true;
        autopilot.phase = "approach_and_enter".to_string();
        autopilot.last_note = format!(
            "gear ready (thermo={}, emf={}); approaching house",
            has_thermo, has_emf
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn run_approach_and_enter(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    current_room: &Option<String>,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if let Some(room) = current_room {
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = None;
        autopilot.phase = "sweep_rooms".to_string();
        autopilot.last_note = format!("entered room '{}'", room);
        return;
    }

    if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
        return;
    }

    let cur_z = player_pos.z.round() as i32;
    if !autopilot.visited_doors.is_empty()
        && let Some(stair) = autopilot
            .memory
            .known_stairs
            .values()
            .filter(|s| {
                s.pos.z.round() as i32 == cur_z
                    && !autopilot.visited_stairs.contains(&s.entity_bits)
                    && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                    && s.orientation.is_some()
                    && s.stair_offset.is_some_and(|o| o != 0)
            })
            .min_by(|a, b| {
                player_pos
                    .distance(&a.pos)
                    .total_cmp(&player_pos.distance(&b.pos))
            })
            .cloned()
    {
        let stair_bits = stair.entity_bits;
        if route_via_stair(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            &stair,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        ) {
            if autopilot.traversing_stair == Some(stair_bits) {
                autopilot.visited_stairs.insert(stair_bits);
            }
            return;
        }
    }

    // Prefer path-reachable unvisited doors (open or closed, at any distance) over
    // unreachable window-glimpsed interior doors; fall back to any unvisited or closed door.
    let is_door_reachable = |d: &KnownObject| -> bool {
        player_pos.distance_zf(&d.pos, 6.0) <= 1.4
            || pathfinder.zip(vis_data).is_some_and(|(pf, vis)| {
                safe_find_path_to_interactive(pf, vis, player_pos, d.pos).len() > 1
            })
    };
    let pick_filtered_door = |only_closed: bool,
                              exclude_visited: Option<&HashSet<u64>>,
                              require_reachable: bool|
     -> Option<KnownObject> {
        autopilot
            .memory
            .known_doors
            .values()
            .filter(|d| d.pos.z.round() as i32 == cur_z)
            .filter(|d| !autopilot.memory.is_blacklisted(d.entity_bits, now_secs))
            .filter(|d| exclude_visited.is_none_or(|visited| !visited.contains(&d.entity_bits)))
            .filter(|d| !only_closed || d.is_open == Some(false))
            .filter(|d| !require_reachable || is_door_reachable(d))
            .min_by(|a, b| {
                player_pos
                    .distance(&a.pos)
                    .total_cmp(&player_pos.distance(&b.pos))
            })
            .cloned()
    };

    let any_door = pick_filtered_door(false, Some(&autopilot.visited_doors), true)
        .or_else(|| pick_filtered_door(true, None, true))
        .or_else(|| pick_filtered_door(false, Some(&autopilot.visited_doors), false))
        .or_else(|| pick_filtered_door(true, None, false));

    if let Some(door) = any_door {
        let dist = player_pos.distance_zf(&door.pos, 6.0);
        if door.is_open == Some(false) {
            if dist <= 1.4 {
                if autopilot.interact_cooldown_secs <= 0.0
                    && !breaker_blocks_interact(player_pos, dist, autopilot)
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
                {
                    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
                    player_input.interact = true;
                    autopilot.interact_cooldown_secs = 0.6;
                    autopilot.last_note = "opening entrance door".to_string();
                }
            } else if waypoint_queue.is_empty()
                || autopilot.active_target_entity != Some(door.entity_bits)
            {
                navigate_to_interact(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    door.entity,
                    door.pos,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                );
                autopilot.active_target_entity = Some(door.entity_bits);
                autopilot.active_target_pos = Some(door.pos);
                autopilot.last_note = format!("approaching closed door (dist={:.1})", dist);
            }
        } else {
            // Door is open: step 1.5..2.5 tiles past it into the house.
            autopilot.visited_doors.insert(door.entity_bits);
            if autopilot.entered_exterior_door_secs.is_none() {
                autopilot.entered_exterior_door_secs = Some(autopilot.elapsed_secs);
            }
            if waypoint_queue.is_empty()
                || autopilot.active_target_entity != Some(door.entity_bits)
            {
                let through = step_past_door(player_pos, door.pos, vis_data, pathfinder);
                navigate_to_pos(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    through,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                    autopilot,
                    now_secs,
                );
                autopilot.active_target_entity = Some(door.entity_bits);
                autopilot.active_target_pos = Some(through);
                autopilot.last_note = "stepping through open door".to_string();
            }
        }
        return;
    }

    // No door seen yet: move toward map center so the house entrance enters visibility.
    if waypoint_queue.is_empty() {
        run_approach_and_enter_fallback(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn run_approach_and_enter_fallback(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    let target = if let Some(pf) = pathfinder {
        let cx = pf.board_topology.map_size.0 as f32 * 0.5;
        let cy = pf.board_topology.map_size.1 as f32 * 0.5;
        let delta = Vec2::new(cx - player_pos.x, cy - player_pos.y).normalize_or_zero();
        Position {
            x: player_pos.x + delta.x * 4.0,
            y: player_pos.y + delta.y * 4.0,
            z: player_pos.z,
            visual_priority: 0.0,
        }
    } else {
        Position {
            x: player_pos.x + 3.0,
            y: player_pos.y,
            z: player_pos.z,
            visual_priority: 0.0,
        }
    };
    navigate_to_pos(
        commands,
        q_existing_waypoints,
        player_entity,
        player_pos,
        target,
        waypoint_queue,
        vis_data,
        pathfinder,
        autopilot,
        now_secs,
    );
    autopilot.active_target_entity = None;
    autopilot.active_target_pos = Some(target);
    autopilot.last_note = "scanning toward house".to_string();
}

/// Return `true` when a teammate holds a dark-requiring tool in hand or turned ON on belt/overflow.
fn teammate_has_dark_tool(gear: Option<&PlayerGear>, q_gear: &GearItemQuery) -> bool {
    let Some(gear) = gear else {
        return false;
    };
    let is_dark_kind = |kind: GearKind| {
        matches!(
            kind,
            GearKind::SpiritBox | GearKind::Videocam | GearKind::UVTorch | GearKind::RedTorch
        ) || (kind.is_light_emitter() && kind != GearKind::Flashlight)
    };
    if let Some(active) = gear.resolved_active_hand()
        && let Ok((_, _, Some(kind), _, _, _, _)) = q_gear.get(active)
        && is_dark_kind(*kind)
    {
        return true;
    }
    gear.belt
        .iter()
        .copied()
        .flatten()
        .chain(gear.overflow_entity())
        .any(|ent| {
            q_gear
                .get(ent)
                .ok()
                .is_some_and(|(toggle, _, kind, _, _, _, fl)| {
                    is_gear_item_on(toggle, fl) == Some(true)
                        && kind.copied().is_some_and(is_dark_kind)
                })
        })
}

/// Dwell inside rooms before advancing; returns `true` when holding/pacing in an unswept room.
#[allow(clippy::too_many_arguments)]
fn run_sweep_rooms(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    current_room: &Option<String>,
    swept_rooms_count: usize,
    room_goal: usize,
    has_both_sensors: bool,
    right_on: Option<bool>,
    q_gear: &GearItemQuery,
    q_remote_players: &RemotePlayerQuery,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    room_topology: Option<&RoomTopology>,
    light_grid: Option<&LightGrid>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) -> bool {
    let is_find_breach = autopilot.phase == "find_breach";
    let ambient = thermal::estimate_ambient_temp(&autopilot.memory.thermal_samples);
    let temp_trend = thermal::compute_temp_trend(&autopilot.memory.thermal_samples);
    let room_req_dwell = |r: &crate::autopilot::memory::RoomMemory| -> f32 {
        if !is_find_breach {
            return MIN_ROOM_SWEEP_DWELL_SECS;
        }
        let has_emf_or_glitch = r.glitch_seen || r.max_emf.is_some_and(|e| e >= 2.0);
        thermal::required_room_dwell_secs(r.min_temp_c, ambient, temp_trend, has_emf_or_glitch)
    };
    let current_room_mem = current_room
        .as_ref()
        .and_then(|name| autopilot.memory.visited_rooms.get(name));
    let current_room_dwell = current_room_mem.map(|r| r.dwell_secs).unwrap_or(0.0);
    let required_dwell = if !is_find_breach {
        MIN_ROOM_SWEEP_DWELL_SECS
    } else {
        current_room_mem.map(room_req_dwell).unwrap_or_else(|| {
            thermal::required_room_dwell_secs(None, ambient, temp_trend, false)
        })
    };

    // Ensure held right-hand sensor stays turned ON.
    if right_on == Some(false)
        && autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
    {
        player_input.use_right_hand = true;
        autopilot.interact_cooldown_secs = 0.4;
    }

    // If currently traversing stairs, wait until the stair exit waypoint finishes.
    if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
        return false;
    }

    let cur_z = player_pos.z.round() as i32;

    // While inside an unswept room, dwell until required_dwell is reached.
    if let Some(room_name) = current_room
        && current_room_dwell < required_dwell
    {
        if has_both_sensors
            && current_room_dwell >= 2.0
            && autopilot.cycled_in_room.as_deref() != Some(room_name.as_str())
            && autopilot.interact_cooldown_secs <= 0.0
            && autopilot
                .pace_limiter
                .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
        {
            player_input.inventory_cycle = true;
            autopilot.cycled_in_room = Some(room_name.clone());
            autopilot.last_cycle_secs = autopilot.elapsed_secs;
            autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
        }

        // Pause cross-room navigation; only pace gently inside the same room.
        let target_in_same_room = autopilot.active_target_pos.is_some_and(|tp| {
            let bpos = tp.to_board_position();
            room_topology.is_some_and(|rt| {
                rt.room_tiles.get(&bpos).map(String::as_str) == Some(room_name.as_str())
            })
        });
        if !target_in_same_room || autopilot.active_target_entity.is_some() {
            clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = None;
        }

        if waypoint_queue.is_empty() {
            if let Some(in_room_pos) = pick_unexplored_pos_in_room(
                player_pos,
                vis_data,
                pathfinder,
                room_topology,
                &autopilot.memory.explored_tiles,
                &autopilot.memory.known_stairs,
                &autopilot.failed_nav_tiles,
                now_secs,
                room_name,
            ) {
                navigate_to_pos(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    in_room_pos,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                    autopilot,
                    now_secs,
                );
                autopilot.active_target_entity = None;
                autopilot.active_target_pos = Some(in_room_pos);
            } else {
                player_input.movement = Vec2::ZERO;
            }
        }

        autopilot.last_note = format!(
            "swept {}/{} rooms | dwelling in '{}' ({:.1}/{:.1}s)",
            swept_rooms_count, room_goal, room_name, current_room_dwell, required_dwell
        );
        return true;
    }

    // Once the current room is swept, drop any leftover intra-room pacing target inside it
    // so we immediately advance to the next door, room, or stair.
    if let Some(room_name) = current_room
        && current_room_dwell >= required_dwell
        && autopilot.active_target_entity.is_none()
        && let Some(tp) = autopilot.active_target_pos
        && room_topology.is_some_and(|rt| {
            rt.room_tiles.get(&tp.to_board_position()).map(String::as_str)
                == Some(room_name.as_str())
        })
    {
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        autopilot.active_target_pos = None;
    }

    if !is_find_breach
        && autopilot.elapsed_secs - autopilot.last_cycle_secs >= 8.0
        && autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
    {
        player_input.inventory_cycle = true;
        autopilot.last_cycle_secs = autopilot.elapsed_secs;
        autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
    }

    let progress_prefix = format!(
        "swept {}/{} rooms (cur={:?} {:.1}s)",
        swept_rooms_count, room_goal, current_room, current_room_dwell
    );

    // Flip a nearby OFF main breaker ON once (never interact when already ON).
    if autopilot.interact_cooldown_secs <= 0.0
        && let Some(breaker) = autopilot
            .memory
            .known_breakers
            .values()
            .filter(|b| {
                b.pos.z.round() as i32 == cur_z
                    && b.is_on == Some(false)
                    && player_pos.distance_zf(&b.pos, 6.0) <= 1.4
                    && steering::can_toggle_breaker(
                        b.entity_bits,
                        b.is_on,
                        now_secs,
                        &autopilot.switch_toggle_cooldowns,
                    )
                    && !autopilot.memory.is_blacklisted(b.entity_bits, now_secs)
            })
            .min_by(|a, b| {
                player_pos
                    .distance(&a.pos)
                    .total_cmp(&player_pos.distance(&b.pos))
            })
            .cloned()
    {
        if autopilot
            .pace_limiter
            .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
        {
            player_input.interact = true;
            autopilot.interact_cooldown_secs = 0.6;
            autopilot.switch_toggle_cooldowns.insert(
                breaker.entity_bits,
                now_secs + steering::SWITCH_TOGGLE_COOLDOWN_SECS,
            );
            autopilot.last_note = "turning main breaker ON".to_string();
        }
        return false;
    }

    // Flip nearby reachable unflipped light switch (within 3.5 tiles) selectively for fuse & sanity.
    let lit_room_count = autopilot.memory.count_lit_rooms(room_topology);
    if autopilot.interact_cooldown_secs <= 0.0
        && let Some(sw) = autopilot
            .memory
            .known_switches
            .values()
            .filter(|sw| {
                let dist = player_pos.distance_zf(&sw.pos, 6.0);
                let exact_sw_room = room_topology
                    .and_then(|rt| rt.room_tiles.get(&sw.pos.to_board_position()))
                    .map(String::as_str);
                let sw_room = exact_sw_room.or(current_room.as_deref());
                let is_breach_room = exact_sw_room.is_some()
                    && (exact_sw_room == autopilot.memory.breach_room.as_deref()
                        || exact_sw_room == autopilot.memory.sighted_breach_room.as_deref());
                let teammate_in_room = exact_sw_room.is_some()
                    && room_topology.is_some_and(|rt| {
                        q_remote_players.iter().any(|(_, rpos, _)| {
                            rt.room_tiles
                                .get(&rpos.to_board_position())
                                .map(String::as_str)
                                == exact_sw_room
                        })
                    });
                let sw_z = sw.pos.z.round() as i32;
                let teammate_near_with_dark_tool =
                    q_remote_players.iter().any(|(_, rpos, rgear)| {
                        rpos.z.round() as i32 == sw_z
                            && rpos.distance_zf(&sw.pos, 6.0) <= 6.0
                            && teammate_has_dark_tool(rgear, q_gear)
                    });
                let turned_off_externally = autopilot
                    .memory
                    .switches_turned_off_externally
                    .contains(&sw.entity_bits);
                let lights_off_by_radio = sw_room.is_some_and(|r| {
                    autopilot
                        .radio_lights_off_rooms
                        .get(r)
                        .is_some_and(|&until| now_secs < until)
                });
                let already_flipped = autopilot.flipped_switches.contains(&sw.entity_bits);
                sw.kind != "breaker"
                    && sw.pos.z.round() as i32 == cur_z
                    && sw.is_on == Some(false)
                    && steering::should_flip_switch_coop(
                        is_breach_room,
                        teammate_in_room || lights_off_by_radio,
                        teammate_near_with_dark_tool,
                        turned_off_externally,
                        already_flipped,
                    )
                    && steering::can_toggle_switch(
                        sw.entity_bits,
                        now_secs,
                        &autopilot.switch_toggle_cooldowns,
                    )
                    && !autopilot.memory.is_blacklisted(sw.entity_bits, now_secs)
                    && should_flip_switch_on(
                        sw_room,
                        lit_room_count,
                        autopilot.memory.breaker_likely_off,
                        autopilot.memory.breach_room.as_deref(),
                        autopilot.memory.safe_room.as_deref(),
                    )
                    && dist <= 3.5
                    && (dist > 1.4 || !breaker_blocks_interact(player_pos, dist, autopilot))
                    && (dist <= 1.4
                        || pathfinder.zip(vis_data).is_some_and(|(pf, vis)| {
                            safe_find_path_to_interactive(pf, vis, player_pos, sw.pos).len() > 1
                        }))
            })
            .min_by(|a, b| {
                player_pos
                    .distance(&a.pos)
                    .total_cmp(&player_pos.distance(&b.pos))
            })
            .cloned()
    {
        let dist = player_pos.distance_zf(&sw.pos, 6.0);
        if dist <= 1.4 {
            if !breaker_blocks_interact(player_pos, dist, autopilot)
                && autopilot
                    .pace_limiter
                    .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
            {
                player_input.interact = true;
                autopilot.interact_cooldown_secs = 0.6;
                autopilot.switch_toggle_cooldowns.insert(
                    sw.entity_bits,
                    now_secs + steering::SWITCH_TOGGLE_COOLDOWN_SECS,
                );
                autopilot.flipped_switches.insert(sw.entity_bits);
                autopilot
                    .memory
                    .pending_switch_checks
                    .insert(sw.entity_bits, now_secs + 1.2);
                if let Some(lux) =
                    light_grid.and_then(|lg| crate::autopilot::memory::sample_local_lux(lg, sw.pos))
                {
                    autopilot
                        .memory
                        .pending_switch_baseline_lux
                        .insert(sw.entity_bits, lux);
                }
                autopilot.last_note = format!("{}; flipped light switch", progress_prefix);
            }
            return false;
        } else if waypoint_queue.is_empty() {
            navigate_to_interact(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                sw.entity,
                sw.pos,
                waypoint_queue,
                vis_data,
                pathfinder,
            );
            autopilot.flipped_switches.insert(sw.entity_bits);
            autopilot
                .memory
                .pending_switch_checks
                .insert(sw.entity_bits, now_secs + 2.2);
            if let Some(lux) =
                light_grid.and_then(|lg| crate::autopilot::memory::sample_local_lux(lg, sw.pos))
            {
                autopilot
                    .memory
                    .pending_switch_baseline_lux
                    .insert(sw.entity_bits, lux);
            }
            autopilot.active_target_entity = Some(sw.entity_bits);
            autopilot.active_target_pos = Some(sw.pos);
            autopilot.last_note = format!("{}; walking to light switch", progress_prefix);
            return false;
        }
    }

    // If current target is a closed door and we are now adjacent, open it immediately.
    if let Some(target_bits) = autopilot.active_target_entity
        && let Some(door) = autopilot.memory.known_doors.get(&target_bits).cloned()
        && door.pos.z.round() as i32 == cur_z
        && door.is_open == Some(false)
        && {
            let dist = player_pos.distance_zf(&door.pos, 6.0);
            dist <= 1.4 && !breaker_blocks_interact(player_pos, dist, autopilot)
        }
        && autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
    {
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        player_input.interact = true;
        autopilot.interact_cooldown_secs = 0.6;
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = None;
        autopilot.last_note = format!("{}; opened interior door", progress_prefix);
        return false;
    }

    if !waypoint_queue.is_empty() && autopilot.active_target_pos.is_some() {
        return false;
    }

    let coldest_room = autopilot
        .memory
        .coldest_unfailed_room(&autopilot.failed_breach_rooms);
    let cold_gradient_dir = is_find_breach
        .then(|| {
            thermal::compute_cold_gradient_vector(player_pos, &autopilot.memory.thermal_samples)
        })
        .flatten();
    let grad_ctx = is_find_breach.then(|| thermal::DoorGradientContext {
        player_pos,
        ambient_temp_c: ambient,
        coldest_room_pos: coldest_room.map(|r| r.anchor_pos),
        coldest_room_temp_c: coldest_room.and_then(|r| r.min_temp_c),
        cold_gradient_dir,
        samples: &autopilot.memory.thermal_samples,
    });

    // 1. Unvisited closed door on current floor (prefer path-reachable doors, biased by thermal gradient)
    if let Some(door) = pick_sweep_door(
        player_pos,
        cur_z,
        &autopilot.memory.known_doors,
        &autopilot.visited_doors,
        &autopilot.memory.blacklisted_targets,
        now_secs,
        true,
        vis_data,
        pathfinder,
        grad_ctx.as_ref(),
        room_topology,
        &autopilot.memory.visited_rooms,
    ) {
        let dist = player_pos.distance_zf(&door.pos, 6.0);
        if dist <= 1.4 {
            if autopilot.interact_cooldown_secs <= 0.0
                && !breaker_blocks_interact(player_pos, dist, autopilot)
                && autopilot
                    .pace_limiter
                    .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
            {
                player_input.interact = true;
                autopilot.interact_cooldown_secs = 0.6;
                autopilot.last_note = format!("{}; opening unvisited door", progress_prefix);
            }
        } else {
            navigate_to_interact(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                door.entity,
                door.pos,
                waypoint_queue,
                vis_data,
                pathfinder,
            );
            autopilot.active_target_entity = Some(door.entity_bits);
            autopilot.active_target_pos = Some(door.pos);
            autopilot.last_note = format!("{}; moving to closed door", progress_prefix);
        }
        return false;
    }

    // 2. Unvisited open door on current floor -> walk 2.5 tiles past it (prefer path-reachable, biased by thermal gradient)
    if let Some(door) = pick_sweep_door(
        player_pos,
        cur_z,
        &autopilot.memory.known_doors,
        &autopilot.visited_doors,
        &autopilot.memory.blacklisted_targets,
        now_secs,
        false,
        vis_data,
        pathfinder,
        grad_ctx.as_ref(),
        room_topology,
        &autopilot.memory.visited_rooms,
    ) {
        autopilot.visited_doors.insert(door.entity_bits);
        let through = step_past_door(player_pos, door.pos, vis_data, pathfinder);
        navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            through,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        autopilot.active_target_entity = Some(door.entity_bits);
        autopilot.active_target_pos = Some(through);
        autopilot.last_note = format!("{}; crossing open doorway", progress_prefix);
        return false;
    }

    // 3. Unexplored walkable indoor position in an unswept room on current floor
    if let Some(unexplored) = pick_unexplored_pos(
        player_pos,
        vis_data,
        pathfinder,
        room_topology,
        &autopilot.memory.visited_rooms,
        &autopilot.memory.explored_tiles,
        true,
        is_find_breach.then_some((ambient, temp_trend)),
    ) {
        navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            unexplored,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = Some(unexplored);
        autopilot.last_note = format!(
            "{}; exploring ({:.1}, {:.1})",
            progress_prefix, unexplored.x, unexplored.y
        );
        return false;
    }

    // 4. Cross-floor transition via known stairs to an unswept floor (or one with unvisited doors).
    let cur_has_unvisited_doors_or_rooms = autopilot.memory.known_doors.values().any(|d| {
        d.pos.z.round() as i32 == cur_z
            && !autopilot.visited_doors.contains(&d.entity_bits)
            && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
    }) || autopilot.memory.visited_rooms.values().any(|r| {
        r.anchor_pos.z.round() as i32 == cur_z && r.dwell_secs < room_req_dwell(r)
    });
    let cur_visited_rooms_count = autopilot
        .memory
        .visited_rooms
        .values()
        .filter(|r| r.anchor_pos.z.round() as i32 == cur_z)
        .count();
    let visited_rooms_empty = autopilot.memory.visited_rooms.is_empty();
    if (swept_rooms_count < room_goal || is_find_breach)
        && autopilot.stair_sweep_cooldown_secs <= 0.0
        && let Some(stair) = autopilot
            .memory
            .known_stairs
            .values()
            .filter(|s| {
                if s.pos.z.round() as i32 != cur_z
                    || autopilot.visited_stairs.contains(&s.entity_bits)
                    || autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                    || s.orientation.is_none()
                {
                    return false;
                }
                let Some(off) = s.stair_offset.filter(|&o| o != 0) else {
                    return false;
                };
                // Wait briefly after opening a door so post-open visibility updates before descending.
                if off < 0 && autopilot.interact_cooldown_secs > 0.0 {
                    return false;
                }
                let dest_z = cur_z + off;
                let dest_swept = autopilot.memory.visited_rooms.values().any(|r| {
                    r.anchor_pos.z.round() as i32 == dest_z
                        && r.dwell_secs >= room_req_dwell(r)
                });
                let dest_has_unswept_rooms = autopilot.memory.visited_rooms.values().any(|r| {
                    r.anchor_pos.z.round() as i32 == dest_z
                        && r.dwell_secs < room_req_dwell(r)
                });
                let dest_has_unvisited_doors = autopilot.memory.known_doors.values().any(|d| {
                    d.pos.z.round() as i32 == dest_z
                        && !autopilot.visited_doors.contains(&d.entity_bits)
                        && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
                });
                let dest_has_unvisited_stairs = autopilot.memory.known_stairs.values().any(|ds| {
                    ds.pos.z.round() as i32 == dest_z
                        && !autopilot.visited_stairs.contains(&ds.entity_bits)
                        && !autopilot.memory.is_blacklisted(ds.entity_bits, now_secs)
                        && ds.orientation.is_some()
                        && ds.stair_offset.is_some_and(|o| o != 0)
                });
                let dest_has_visited_stairs = autopilot.memory.known_stairs.values().any(|ds| {
                    ds.pos.z.round() as i32 == dest_z
                        && autopilot.visited_stairs.contains(&ds.entity_bits)
                });
                let dest_has_unfailed_rooms = autopilot.memory.visited_rooms.values().any(|r| {
                    r.anchor_pos.z.round() as i32 == dest_z
                        && !autopilot.failed_breach_rooms.contains(&r.name)
                });
                steering::should_take_sweep_stair(
                    off,
                    dest_swept,
                    dest_has_unvisited_doors,
                    dest_has_unswept_rooms,
                    dest_has_unvisited_stairs,
                    dest_has_visited_stairs,
                    dest_has_unfailed_rooms,
                    cur_has_unvisited_doors_or_rooms,
                    visited_rooms_empty,
                    cur_visited_rooms_count,
                )
            })
            .min_by(|a, b| {
                player_pos
                    .distance(&a.pos)
                    .total_cmp(&player_pos.distance(&b.pos))
            })
            .cloned()
    {
        let stair_bits = stair.entity_bits;
        if route_via_stair(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            &stair,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        ) {
            if autopilot.traversing_stair == Some(stair_bits) {
                autopilot.visited_stairs.insert(stair_bits);
                autopilot.last_note = format!(
                    "{}; taking stairs z={} -> z={}",
                    progress_prefix,
                    cur_z,
                    cur_z + stair.stair_offset.unwrap_or(0)
                );
            }
            return false;
        }
    }

    // 5. If standing outside (e.g. exterior stairwell porch), route back inside through an
    // entrance door on this floor (preferring open doors not right behind us, or visited rooms)
    // instead of blindly ramming exterior walls toward interior rooms.
    if current_room.is_none()
        && let Some(entry_target) = autopilot
            .memory
            .known_doors
            .values()
            .filter(|d| {
                d.pos.z.round() as i32 == cur_z
                    && d.is_open == Some(true)
                    && player_pos.distance(&d.pos) > 2.5
                    && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
                    && (!autopilot.visited_doors.contains(&d.entity_bits)
                        || !autopilot.memory.visited_rooms.is_empty())
            })
            .map(|d| step_past_door(player_pos, d.pos, vis_data, pathfinder))
            .min_by(|a, b| player_pos.distance(a).total_cmp(&player_pos.distance(b)))
            .or_else(|| {
                autopilot
                    .memory
                    .visited_rooms
                    .values()
                    .filter(|r| r.anchor_pos.z.round() as i32 == cur_z)
                    .min_by(|a, b| {
                        player_pos
                            .distance(&a.anchor_pos)
                            .total_cmp(&player_pos.distance(&b.anchor_pos))
                    })
                    .map(|r| r.anchor_pos)
            })
    {
        if let Some((pf, vis)) = pathfinder.zip(vis_data)
            && pf.find_path(player_pos, entry_target, vis).len() > 1
        {
            navigate_to_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                entry_target,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = Some(entry_target);
            autopilot.last_note = format!(
                "{}; re-entering house toward ({:.1}, {:.1})",
                progress_prefix, entry_target.x, entry_target.y
            );
            return false;
        }
        if let Some(step_pos) =
            pick_approach_tile_toward(player_pos, entry_target, vis_data, pathfinder)
        {
            navigate_to_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                step_pos,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = Some(step_pos);
            autopilot.last_note = format!(
                "{}; rounding exterior toward ({:.1}, {:.1})",
                progress_prefix, entry_target.x, entry_target.y
            );
            return false;
        }
    }

    // 6. Fallback: any remaining unvisited door on current floor (even if not currently in LoS).
    if let Some(door) = autopilot
        .memory
        .known_doors
        .values()
        .filter(|d| {
            d.pos.z.round() as i32 == cur_z
                && !autopilot.visited_doors.contains(&d.entity_bits)
                && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
        })
        .min_by(|a, b| {
            let a_closed = a.is_open != Some(false);
            let b_closed = b.is_open != Some(false);
            a_closed
                .cmp(&b_closed)
                .then_with(|| player_pos.distance(&a.pos).total_cmp(&player_pos.distance(&b.pos)))
        })
        .cloned()
    {
        if door.is_open == Some(false) {
            let dist = player_pos.distance_zf(&door.pos, 6.0);
            if dist <= 1.4 {
                if autopilot.interact_cooldown_secs <= 0.0
                    && !breaker_blocks_interact(player_pos, dist, autopilot)
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
                {
                    player_input.interact = true;
                    autopilot.interact_cooldown_secs = 0.6;
                }
            } else {
                navigate_to_interact(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    door.entity,
                    door.pos,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                );
                autopilot.active_target_entity = Some(door.entity_bits);
                autopilot.active_target_pos = Some(door.pos);
            }
            autopilot.last_note = format!("{}; heading to remaining closed door", progress_prefix);
        } else {
            autopilot.visited_doors.insert(door.entity_bits);
            let through = step_past_door(player_pos, door.pos, vis_data, pathfinder);
            navigate_to_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                through,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            autopilot.active_target_entity = Some(door.entity_bits);
            autopilot.active_target_pos = Some(through);
            autopilot.last_note = format!("{}; heading to remaining open door", progress_prefix);
        }
        return false;
    }

    // 7. Fallback: revisit known room — prefer unswept rooms on
    // the current floor first, then unswept rooms on other floors, then lowest-dwell same floor.
    if let Some(room) = autopilot
        .memory
        .visited_rooms
        .values()
        .filter(|r| r.anchor_pos.z.round() as i32 == cur_z && r.dwell_secs < room_req_dwell(r))
        .min_by(|a, b| a.dwell_secs.total_cmp(&b.dwell_secs))
        .cloned()
    {
        navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            room.anchor_pos,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = Some(room.anchor_pos);
        autopilot.last_note = format!("{}; revisiting unswept '{}'", progress_prefix, room.name);
        return false;
    }

    if let Some(room) = autopilot
        .memory
        .visited_rooms
        .values()
        .filter(|r| {
            r.anchor_pos.z.round() as i32 != cur_z
                && r.dwell_secs < room_req_dwell(r)
                && steering::should_revisit_cross_floor_room(
                    is_find_breach,
                    false,
                    autopilot.failed_breach_rooms.contains(&r.name),
                    autopilot.stair_sweep_cooldown_secs,
                    autopilot.cross_floor_revisit_cooldowns.get(&r.name).copied(),
                    now_secs,
                )
        })
        .min_by(|a, b| a.dwell_secs.total_cmp(&b.dwell_secs))
        .cloned()
        && route_cross_floor_revisit(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            &room.name,
            room.anchor_pos,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        )
    {
        autopilot.last_note = format!(
            "{}; revisiting unswept '{}' (cross-floor)",
            progress_prefix, room.name
        );
        return false;
    }

    let all_cur_z_swept_or_failed = autopilot
        .memory
        .visited_rooms
        .values()
        .filter(|r| r.anchor_pos.z.round() as i32 == cur_z)
        .all(|r| r.dwell_secs >= room_req_dwell(r) || autopilot.failed_breach_rooms.contains(&r.name));
    if !(is_find_breach && all_cur_z_swept_or_failed && autopilot.find_breach_secs >= 10.0)
        && let Some(room) = autopilot
            .memory
            .visited_rooms
            .values()
            .filter(|r| r.anchor_pos.z.round() as i32 == cur_z)
            .min_by(|a, b| a.dwell_secs.total_cmp(&b.dwell_secs))
            .cloned()
    {
        navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            room.anchor_pos,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = Some(room.anchor_pos);
        autopilot.last_note = format!("{}; revisiting '{}'", progress_prefix, room.name);
        return false;
    }

    // Try revisiting an unfailed (or lowest-dwell) room on another floor via unvisited stairs.
    if let Some(room) = autopilot
        .memory
        .visited_rooms
        .values()
        .filter(|r| {
            r.anchor_pos.z.round() as i32 != cur_z
                && steering::should_revisit_cross_floor_room(
                    is_find_breach,
                    r.dwell_secs >= room_req_dwell(r),
                    autopilot.failed_breach_rooms.contains(&r.name),
                    autopilot.stair_sweep_cooldown_secs,
                    autopilot.cross_floor_revisit_cooldowns.get(&r.name).copied(),
                    now_secs,
                )
        })
        .min_by(|a, b| {
            let a_failed = autopilot.failed_breach_rooms.contains(&a.name);
            let b_failed = autopilot.failed_breach_rooms.contains(&b.name);
            a_failed
                .cmp(&b_failed)
                .then_with(|| a.dwell_secs.total_cmp(&b.dwell_secs))
        })
        .cloned()
        && route_cross_floor_revisit(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            &room.name,
            room.anchor_pos,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        )
    {
        autopilot.last_note =
            format!("{}; revisiting '{}' (cross-floor)", progress_prefix, room.name);
        return false;
    }

    // Avoid deadlocking on visited_stairs when 0 rooms have been discovered and cur_z is exhausted.
    if autopilot.memory.visited_rooms.is_empty()
        && waypoint_queue.is_empty()
        && !cur_has_unvisited_doors_or_rooms
    {
        let cur_stairs: Vec<u64> = autopilot
            .memory
            .known_stairs
            .values()
            .filter(|s| {
                s.pos.z.round() as i32 == cur_z
                    && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                    && s.orientation.is_some()
                    && s.stair_offset.is_some_and(|o| o != 0)
            })
            .map(|s| s.entity_bits)
            .collect();
        if !cur_stairs.is_empty()
            && cur_stairs
                .iter()
                .all(|b| autopilot.visited_stairs.contains(b))
        {
            for b in cur_stairs {
                autopilot.visited_stairs.remove(&b);
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn handle_return_to_truck(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    player_input.run = true;
    if let Some((van_ent, van_pos)) = autopilot.memory.known_van_entry {
        run_return_to_truck_step(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            van_ent,
            van_pos,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
    } else if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
        // Wait for active stair traversal to finish.
    } else if player_pos.z.round() as i32 != 0 {
        if waypoint_queue.is_empty() {
            let ground_target = Position {
                x: player_pos.x,
                y: player_pos.y,
                z: 0.0,
                visual_priority: 0.0,
            };
            if !route_toward_pos_or_floor(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                ground_target,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            ) {
                explore_current_floor_for_stairs(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    player_input,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                    autopilot,
                    now_secs,
                );
            }
        }
    } else {
        run_approach_and_enter_fallback(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
    }
    update_stuck_detector(
        commands,
        q_existing_waypoints,
        player_pos,
        player_input,
        waypoint_queue,
        autopilot,
        now_secs,
    );
}

#[allow(clippy::too_many_arguments)]
fn run_return_to_truck_step(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    van_ent: Entity,
    van_pos: Position,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
        return;
    }

    let cur_z = player_pos.z.round() as i32;
    let van_z = van_pos.z.round() as i32;

    let van_dist = player_pos.distance_zf(&van_pos, 6.0);
    if van_dist <= 1.45 {
        if autopilot.interact_cooldown_secs <= 0.0
            && autopilot
                .pace_limiter
                .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
        {
            clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
            player_input.interact = true;
            autopilot.interact_cooldown_secs = 0.6;
            autopilot.last_note = "interacting with van entry".to_string();
        }
        return;
    }

    // Open any closed same-floor door right next to us if returning through a closed exit.
    if autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
        && player_pos.z.fract().abs() <= 0.01
        && let Some(near_door) = autopilot
            .memory
            .known_doors
            .values()
            .find(|d| {
                let dist = player_pos.distance_zf(&d.pos, 6.0);
                d.pos.z.round() as i32 == cur_z
                    && d.is_open == Some(false)
                    && dist <= 1.4
                    && !breaker_blocks_interact(player_pos, dist, autopilot)
            })
    {
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        player_input.interact = true;
        autopilot.interact_cooldown_secs = 0.6;
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = None;
        autopilot.last_note = format!("opening door {:?} on way to van", near_door.entity_bits);
        return;
    }

    if !waypoint_queue.is_empty() && autopilot.active_target_pos.is_some() {
        return;
    }

    // If on a different floor than the van, descend/ascend via known stairs first.
    if cur_z != van_z {
        if !route_toward_pos_or_floor(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            van_pos,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        ) {
            explore_current_floor_for_stairs(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
        }
        return;
    }

    // Try direct pathfinding inside visibility field to van_entry.
    let path = pathfinder
        .zip(vis_data)
        .map(|(pf, vis)| safe_find_path_to_interactive(pf, vis, player_pos, van_pos))
        .unwrap_or_default();

    if path.len() > 1 {
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        let len = path.len();
        for (i, bp) in path.iter().skip(1).enumerate() {
            if i == len - 2 {
                spawn_waypoint(
                    commands,
                    player_entity,
                    van_pos,
                    WaypointType::Interact(van_ent),
                    i as u32,
                    waypoint_queue,
                );
            } else {
                spawn_waypoint(
                    commands,
                    player_entity,
                    bp.to_position(),
                    WaypointType::MoveTo,
                    i as u32,
                    waypoint_queue,
                );
            }
        }
        autopilot.active_target_entity = Some(van_ent.to_bits());
        autopilot.active_target_pos = Some(van_pos);
        autopilot.last_note = format!("pathing to van (dist={:.1})", van_dist);
        return;
    }

    let on_or_near_stair = is_pos_near_stair(player_pos, &autopilot.memory.known_stairs)
        || pathfinder.is_some_and(|pf| {
            player_pos
                .to_board_position()
                .ndidx_checked(pf.board_topology.map_size)
                .is_some_and(|idx| {
                    pf.board_collision
                        .0
                        .get(idx)
                        .is_some_and(|c| c.stair_offset != 0)
                })
        });

    // If pathfinding failed while standing on/near a stair, first step along the stair's
    // open entry/exit axis to clear the foot instead of pushing sideways into a railing.
    if on_or_near_stair
        && let Some((sx, sy)) = nearest_matching_stair(
            player_pos,
            &autopilot.memory.known_stairs,
            |s| {
                steering::stair_open_axis_step_off(
                    (player_pos.x, player_pos.y),
                    (s.pos.x, s.pos.y, s.pos.z),
                    player_pos.z,
                    s.stair_offset.unwrap_or(0),
                    s.orientation,
                )
            },
        )
    {
        let step_off_pos = Position {
            x: sx,
            y: sy,
            z: cur_z as f32,
            visual_priority: 0.0,
        };
        if !navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            step_off_pos,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        ) {
            spawn_waypoint(
                commands,
                player_entity,
                step_off_pos,
                WaypointType::MoveTo,
                0,
                waypoint_queue,
            );
        }
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = Some(step_off_pos);
        autopilot.last_note = "stepping off stair foot toward exit".to_string();
        return;
    }

    // If van is outside visibility cone, steer via nearest same-floor known door closer to the van.
    // When on/near a stair and no door is closer to the van, fall back to the nearest unblacklisted
    // same-floor door so we route to a real doorway rather than straight into a stair railing.
    let exit_door = autopilot
        .memory
        .known_doors
        .values()
        .filter(|d| {
            d.pos.z.round() as i32 == cur_z
                && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
                && d.pos.distance(&van_pos) + 0.5 < van_dist
        })
        .min_by(|a, b| a.pos.distance(&van_pos).total_cmp(&b.pos.distance(&van_pos)))
        .cloned()
        .or_else(|| {
            if !on_or_near_stair {
                return None;
            }
            autopilot
                .memory
                .known_doors
                .values()
                .filter(|d| {
                    d.pos.z.round() as i32 == cur_z
                        && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
                })
                .min_by(|a, b| {
                    player_pos
                        .distance(&a.pos)
                        .total_cmp(&player_pos.distance(&b.pos))
                })
                .cloned()
        });

    if let Some(exit_door) = exit_door {
        if exit_door.is_open == Some(false) {
            navigate_to_interact(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                exit_door.entity,
                exit_door.pos,
                waypoint_queue,
                vis_data,
                pathfinder,
            );
            autopilot.active_target_entity = Some(exit_door.entity_bits);
            autopilot.active_target_pos = Some(exit_door.pos);
            autopilot.last_note = "heading to exit door toward van".to_string();
        } else {
            let target = step_past_door(player_pos, exit_door.pos, vis_data, pathfinder);
            if !navigate_to_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                target,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            ) {
                spawn_waypoint(
                    commands,
                    player_entity,
                    target,
                    WaypointType::MoveTo,
                    0,
                    waypoint_queue,
                );
            }
            autopilot.active_target_entity = Some(van_ent.to_bits());
            autopilot.active_target_pos = Some(target);
            autopilot.last_note = "exiting doorway toward van".to_string();
        }
        return;
    }

    if !steering::should_treat_missing_room_as_outdoors(false, on_or_near_stair, false) {
        if let Some(approach) = pick_approach_tile_toward(player_pos, van_pos, vis_data, pathfinder)
            && navigate_to_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                approach,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            )
        {
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = Some(approach);
            autopilot.last_note =
                format!("approaching visible tile toward van (dist={:.1})", van_dist);
            return;
        }
        if on_or_near_stair {
            explore_current_floor_for_stairs(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            return;
        }
    }

    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
    spawn_waypoint(
        commands,
        player_entity,
        van_pos,
        WaypointType::Interact(van_ent),
        0,
        waypoint_queue,
    );
    autopilot.active_target_entity = Some(van_ent.to_bits());
    autopilot.active_target_pos = Some(van_pos);
    autopilot.last_note = format!("direct move toward van (dist={:.1})", van_dist);
}

fn step_active_nudge(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    autopilot: &mut AutopilotState,
    dt: f32,
) -> bool {
    let Some((ndir, mut rem)) = autopilot.nudge_dir else {
        return false;
    };
    rem -= dt;
    if rem > 0.0 {
        autopilot.nudge_dir = Some((ndir, rem));
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        player_input.movement = ndir;
        true
    } else {
        autopilot.nudge_dir = None;
        player_input.movement = Vec2::ZERO;
        false
    }
}

fn nearest_matching_stair<T>(
    player_pos: Position,
    known_stairs: &HashMap<u64, KnownObject>,
    mut map_fn: impl FnMut(&KnownObject) -> Option<T>,
) -> Option<T> {
    let bpos = player_pos.to_board_position();
    known_stairs
        .values()
        .filter(|s| {
            let sbp = s.pos.to_board_position();
            steering::is_near_stair_footprint(
                bpos.x,
                bpos.y,
                bpos.z,
                sbp.x,
                sbp.y,
                sbp.z,
                s.stair_offset.unwrap_or(0),
                s.orientation,
            ) || player_pos.distance_zf(&s.pos, 6.0) <= 4.5
        })
        .filter_map(|s| map_fn(s).map(|val| (player_pos.distance(&s.pos), val)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, val)| val)
}

fn update_stuck_detector(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_pos: Position,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    // Do not interrupt active mid-ramp stair elevation adjustments.
    if autopilot.traversing_stair.is_some()
        && (player_pos.z - player_pos.z.round()).abs() > 0.1
        && autopilot.traversing_stair_idle_secs < 1.5
    {
        autopilot.last_progress_pos = Some(player_pos);
        autopilot.last_progress_secs = autopilot.elapsed_secs;
        return;
    }

    let Some(prev_pos) = autopilot.last_progress_pos else {
        autopilot.last_progress_pos = Some(player_pos);
        autopilot.last_progress_secs = autopilot.elapsed_secs;
        return;
    };

    if autopilot.elapsed_secs - autopilot.last_progress_secs < 3.0 {
        return;
    }

    let moved = player_pos.distance(&prev_pos);
    autopilot.last_progress_pos = Some(player_pos);
    autopilot.last_progress_secs = autopilot.elapsed_secs;

    if moved >= 0.4 {
        return;
    }

    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
    autopilot.traversing_stair = None;
    if let Some(bits) = autopilot.active_target_entity.take()
        && (autopilot.phase != "survival_flee" || autopilot.memory.known_doors.contains_key(&bits))
    {
        autopilot.memory.blacklist(bits, now_secs + 15.0);
    }
    let to_target = autopilot
        .active_target_pos
        .take()
        .map(|tp| Vec2::new(tp.x - player_pos.x, tp.y - player_pos.y))
        .unwrap_or(player_input.movement);

    let stair_nudge = if is_pos_near_stair(player_pos, &autopilot.memory.known_stairs) {
        nearest_matching_stair(player_pos, &autopilot.memory.known_stairs, |s| {
            steering::choose_stair_escape_nudge(
                (player_pos.x, player_pos.y),
                (s.pos.x, s.pos.y, s.pos.z),
                player_pos.z,
                s.stair_offset.unwrap_or(0),
                s.orientation,
            )
        })
    } else {
        None
    };

    let nudge = if let Some(dir) = stair_nudge {
        dir
    } else {
        let base = to_target.normalize_or_zero();
        if base == Vec2::ZERO {
            Vec2::new(1.0, 0.0)
        } else if (autopilot.elapsed_secs as i32) % 2 == 0 {
            Vec2::new(-base.y, base.x)
        } else {
            Vec2::new(base.y, -base.x)
        }
    };
    autopilot.nudge_dir = Some((nudge, 1.0));
    autopilot.last_note = if stair_nudge.is_some() {
        "stuck on stair; nudging along open axis".to_string()
    } else {
        "stuck detected; blacklisting target and nudging".to_string()
    };
}

#[allow(clippy::too_many_arguments)]
fn navigate_to_pos(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    start: Position,
    mut goal: Position,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) -> bool {
    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
    let start_floor = start.z.round();
    let goal_floor = goal.z.round();
    if start_floor != goal_floor {
        return false;
    }
    goal.z = goal_floor;
    let xy_dist = Vec2::new(goal.x - start.x, goal.y - start.y).length();
    if xy_dist <= steering::FINAL_SETTLE_RADIUS {
        return false;
    }

    let goal_bp = goal.to_board_position();
    if steering::is_nav_tile_blacklisted(&autopilot.failed_nav_tiles, &goal_bp, now_secs) {
        return false;
    }

    let Some((pf, vis)) = pathfinder.zip(vis_data) else {
        spawn_waypoint(
            commands,
            player_entity,
            goal,
            WaypointType::MoveTo,
            0,
            waypoint_queue,
        );
        return true;
    };

    let start_bp = start.to_board_position();
    let start_ok = start_bp
        .ndidx_checked(pf.board_topology.map_size)
        .is_some_and(|idx| {
            pf.board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free)
                && vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0
        });

    if start_ok {
        let is_tile_ok = |x: i64, y: i64, z: i64| -> bool {
            let bp = BoardPosition { x, y, z };
            if steering::is_nav_tile_blacklisted(&autopilot.failed_nav_tiles, &bp, now_secs) {
                return false;
            }
            let Some(idx) = bp.ndidx_checked(pf.board_topology.map_size) else {
                return false;
            };
            let walkable = pf
                .board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free);
            let visible = vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0;
            walkable && visible
        };

        if let Some((sx, sy, sz)) = steering::snap_goal_to_walkable_visible(
            (start_bp.x, start_bp.y, start_bp.z),
            (goal_bp.x, goal_bp.y, goal_bp.z),
            is_tile_ok,
        ) {
            let snapped_goal = if (sx, sy, sz) == (goal_bp.x, goal_bp.y, goal_bp.z) {
                goal
            } else {
                BoardPosition {
                    x: sx,
                    y: sy,
                    z: sz,
                }
                .to_position()
            };
            if Vec2::new(snapped_goal.x - start.x, snapped_goal.y - start.y).length()
                > steering::FINAL_SETTLE_RADIUS
            {
                let path = pf.find_path(start, snapped_goal, vis);
                if path.len() > 1 {
                    for (i, bp) in path.iter().skip(1).enumerate() {
                        spawn_waypoint(
                            commands,
                            player_entity,
                            bp.to_position(),
                            WaypointType::MoveTo,
                            i as u32,
                            waypoint_queue,
                        );
                    }
                    return true;
                }
            }
        }
    }

    steering::record_nav_tile_failure(
        &mut autopilot.failed_nav_tiles,
        goal_bp,
        now_secs,
        steering::NAV_TILE_COOLDOWN_SECS,
    );

    if start_ok
        && let Some(step_pos) =
            pick_approach_tile_toward(start, goal, Some(vis), Some(pf))
    {
        let path = pf.find_path(start, step_pos, vis);
        if path.len() > 1 {
            for (i, bp) in path.iter().skip(1).enumerate() {
                spawn_waypoint(
                    commands,
                    player_entity,
                    bp.to_position(),
                    WaypointType::MoveTo,
                    i as u32,
                    waypoint_queue,
                );
            }
            return true;
        }
    }

    if xy_dist <= 1.8 {
        spawn_waypoint(
            commands,
            player_entity,
            goal,
            WaypointType::MoveTo,
            0,
            waypoint_queue,
        );
        return true;
    }

    false
}

fn safe_find_path_to_interactive(
    pf: &Pathfinder,
    vis: &VisibilityData,
    start: Position,
    goal: Position,
) -> Vec<BoardPosition> {
    let start_bp = start.to_board_position();
    let goal_bp = goal.to_board_position();
    let start_ok = start_bp
        .ndidx_checked(pf.board_topology.map_size)
        .is_some_and(|idx| {
            pf.board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free)
                && vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0
        });
    let goal_vis = goal_bp
        .ndidx_checked(pf.board_topology.map_size)
        .is_some_and(|idx| vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0);
    if !start_ok || !goal_vis {
        return Vec::new();
    }
    pf.find_path_to_interactive(start, goal, vis)
}

#[allow(clippy::too_many_arguments)]
fn navigate_to_interact(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    start: Position,
    target_entity: Entity,
    target_pos: Position,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
) {
    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
    if start.z.round() != target_pos.z.round() {
        return;
    }
    let path = pathfinder
        .zip(vis_data)
        .map(|(pf, vis)| safe_find_path_to_interactive(pf, vis, start, target_pos))
        .unwrap_or_default();

    if path.len() > 1 {
        let len = path.len();
        for (i, bp) in path.iter().skip(1).enumerate() {
            if i == len - 2 {
                spawn_waypoint(
                    commands,
                    player_entity,
                    target_pos,
                    WaypointType::Interact(target_entity),
                    i as u32,
                    waypoint_queue,
                );
            } else {
                spawn_waypoint(
                    commands,
                    player_entity,
                    bp.to_position(),
                    WaypointType::MoveTo,
                    i as u32,
                    waypoint_queue,
                );
            }
        }
    } else {
        spawn_waypoint(
            commands,
            player_entity,
            target_pos,
            WaypointType::Interact(target_entity),
            0,
            waypoint_queue,
        );
    }
}

fn adjacent_room_min_temp(
    door_pos: Position,
    room_topology: Option<&RoomTopology>,
    visited_rooms: &HashMap<String, crate::autopilot::memory::RoomMemory>,
) -> Option<f32> {
    let rt = room_topology?;
    let bp = door_pos.to_board_position();
    let mut min_t: Option<f32> = None;
    for dy in -1..=1 {
        for dx in -1..=1 {
            let probe = BoardPosition {
                x: bp.x + dx,
                y: bp.y + dy,
                z: bp.z,
            };
            if let Some(room_name) = rt.room_tiles.get(&probe)
                && let Some(t) = visited_rooms.get(room_name).and_then(|r| r.min_temp_c)
            {
                min_t = Some(min_t.map_or(t, |cur| cur.min(t)));
            }
        }
    }
    min_t
}

#[allow(clippy::too_many_arguments)]
fn pick_sweep_door(
    player_pos: Position,
    cur_z: i32,
    doors: &std::collections::HashMap<u64, KnownObject>,
    visited_doors: &std::collections::HashSet<u64>,
    blacklist: &std::collections::HashMap<u64, f64>,
    now_secs: f64,
    want_closed: bool,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    gradient_ctx: Option<&thermal::DoorGradientContext<'_>>,
    room_topology: Option<&RoomTopology>,
    visited_rooms: &HashMap<String, crate::autopilot::memory::RoomMemory>,
) -> Option<KnownObject> {
    let candidates: Vec<&KnownObject> = doors
        .values()
        .filter(|d| {
            d.pos.z.round() as i32 == cur_z
                && d.is_open == Some(!want_closed)
                && !visited_doors.contains(&d.entity_bits)
                && !blacklist.get(&d.entity_bits).is_some_and(|&u| now_secs < u)
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    if let Some((pf, vis)) = pathfinder.zip(vis_data) {
        let reachable = candidates.iter().copied().filter(|d| {
            player_pos.distance_zf(&d.pos, 6.0) <= 1.4
                || safe_find_path_to_interactive(pf, vis, player_pos, d.pos).len() > 1
        });
        let chosen = if let Some(ctx) = gradient_ctx {
            reachable.max_by(|a, b| {
                let sa = thermal::score_candidate_door(
                    a.pos,
                    adjacent_room_min_temp(a.pos, room_topology, visited_rooms),
                    ctx,
                );
                let sb = thermal::score_candidate_door(
                    b.pos,
                    adjacent_room_min_temp(b.pos, room_topology, visited_rooms),
                    ctx,
                );
                sa.total_cmp(&sb).then_with(|| {
                    player_pos
                        .distance(&b.pos)
                        .total_cmp(&player_pos.distance(&a.pos))
                })
            })
        } else {
            reachable.min_by(|a, b| {
                player_pos
                    .distance(&a.pos)
                    .total_cmp(&player_pos.distance(&b.pos))
            })
        };
        if let Some(door) = chosen {
            return Some(door.clone());
        }
    }
    None
}

fn has_stair_on_floor(autopilot: &AutopilotState, cur_z: i32, now_secs: f64) -> bool {
    autopilot.memory.known_stairs.values().any(|s| {
        s.pos.z.round() as i32 == cur_z
            && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
            && s.orientation.is_some()
            && s.stair_offset.is_some_and(|o| o != 0)
    })
}

fn pick_nearest_door(
    player_pos: Position,
    doors: &std::collections::HashMap<u64, KnownObject>,
    blacklist: &std::collections::HashMap<u64, f64>,
    now_secs: f64,
    only_closed: bool,
    exclude_visited: Option<&std::collections::HashSet<u64>>,
) -> Option<KnownObject> {
    let cur_z = player_pos.z.round() as i32;
    doors
        .values()
        .filter(|d| d.pos.z.round() as i32 == cur_z)
        .filter(|d| !blacklist.get(&d.entity_bits).is_some_and(|&u| now_secs < u))
        .filter(|d| exclude_visited.is_none_or(|visited| !visited.contains(&d.entity_bits)))
        .filter(|d| !only_closed || d.is_open == Some(false))
        .min_by(|a, b| {
            player_pos
                .distance(&a.pos)
                .total_cmp(&player_pos.distance(&b.pos))
        })
        .cloned()
}

fn step_past_door(
    player_pos: Position,
    door_pos: Position,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
) -> Position {
    let delta = Vec2::new(door_pos.x - player_pos.x, door_pos.y - player_pos.y);
    let dir = if delta.length() >= 0.25 {
        delta.normalize()
    } else {
        Vec2::Y
    };
    let perp = Vec2::new(-dir.y, dir.x);
    let clamp_pos = |raw_x: f32, raw_y: f32| -> Position {
        let (x, y) = if let Some(pf) = pathfinder {
            let max_x = (pf.board_topology.map_size.0.saturating_sub(1)) as f32;
            let max_y = (pf.board_topology.map_size.1.saturating_sub(1)) as f32;
            (raw_x.clamp(0.0, max_x), raw_y.clamp(0.0, max_y))
        } else {
            (raw_x, raw_y)
        };
        Position {
            x,
            y,
            z: door_pos.z,
            visual_priority: 0.0,
        }
    };

    if let Some(pf) = pathfinder {
        let is_walkable = |pos: Position, require_visible: bool| -> bool {
            let bp = pos.to_board_position();
            let Some(idx) = bp.ndidx_checked(pf.board_topology.map_size) else {
                return false;
            };
            let walkable = pf
                .board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free);
            if !walkable {
                return false;
            }
            if !require_visible {
                return true;
            }
            vis_data.is_some_and(|vis| {
                vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0
            })
        };

        let step_offsets = [
            (2.5_f32, 0.0_f32),
            (2.0, 0.0),
            (1.5, 0.0),
            (2.0, 1.0),
            (2.0, -1.0),
            (1.5, 1.0),
            (1.5, -1.0),
            (2.5, 1.0),
            (2.5, -1.0),
        ];
        if vis_data.is_some() {
            for &(fwd, lat) in &step_offsets {
                let cand = clamp_pos(
                    door_pos.x + dir.x * fwd + perp.x * lat,
                    door_pos.y + dir.y * fwd + perp.y * lat,
                );
                if is_walkable(cand, true) {
                    return cand;
                }
            }
        }
        for &(fwd, lat) in &step_offsets {
            let cand = clamp_pos(
                door_pos.x + dir.x * fwd + perp.x * lat,
                door_pos.y + dir.y * fwd + perp.y * lat,
            );
            if is_walkable(cand, false) {
                return cand;
            }
        }
    }

    clamp_pos(door_pos.x + dir.x * 2.5, door_pos.y + dir.y * 2.5)
}

#[allow(clippy::too_many_arguments)]
fn navigate_next_to_pos(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    start: Position,
    target: Position,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if let (Some(vis), Some(pf)) = (vis_data, pathfinder) {
        let start_bp = start.to_board_position();
        let start_ok = start_bp
            .ndidx_checked(pf.board_topology.map_size)
            .is_some_and(|idx| {
                pf.board_collision
                    .0
                    .get(idx)
                    .is_some_and(|c| c.player_free)
                    && vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0
            });
        let target_bp = target.to_board_position();
        let mut candidates = Vec::new();
        for (dx, dy) in [
            (1, 0),
            (-1, 0),
            (0, 1),
            (0, -1),
            (1, 1),
            (-1, 1),
            (1, -1),
            (-1, -1),
        ] {
            let cand = BoardPosition {
                x: target_bp.x + dx,
                y: target_bp.y + dy,
                z: target_bp.z,
            };
            let Some(idx) = cand.ndidx_checked(pf.board_topology.map_size) else {
                continue;
            };
            let visible = vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0;
            let walkable = pf
                .board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free);
            if visible && walkable {
                let pos = cand.to_position();
                candidates.push((start.distance(&pos), pos));
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        if start_ok {
            for (_, cand_pos) in candidates {
                if pf.find_path(start, cand_pos, vis).len() > 1 {
                    navigate_to_pos(
                        commands,
                        q_existing_waypoints,
                        player_entity,
                        start,
                        cand_pos,
                        waypoint_queue,
                        Some(vis),
                        Some(pf),
                        autopilot,
                        now_secs,
                    );
                    return;
                }
            }
        }
    }

    let fallback = Position {
        x: target.x + 1.0,
        y: target.y,
        z: target.z,
        visual_priority: 0.0,
    };
    navigate_to_pos(
        commands,
        q_existing_waypoints,
        player_entity,
        start,
        fallback,
        waypoint_queue,
        vis_data,
        pathfinder,
        autopilot,
        now_secs,
    );
}

#[allow(clippy::too_many_arguments)]
fn pick_unexplored_pos_in_room(
    player_pos: Position,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    room_topology: Option<&RoomTopology>,
    explored_tiles: &std::collections::HashSet<[i32; 3]>,
    known_stairs: &HashMap<u64, KnownObject>,
    failed_nav_tiles: &HashMap<BoardPosition, (u8, f64)>,
    now_secs: f64,
    room_name: &str,
) -> Option<Position> {
    let (vis, pf, rt) = (vis_data?, pathfinder?, room_topology?);
    let bpos = player_pos.to_board_position();
    if !bpos
        .ndidx_checked(pf.board_topology.map_size)
        .is_some_and(|idx| {
            pf.board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free)
                && vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0
        })
    {
        return None;
    }
    let mut candidates = Vec::new();
    for dy in -12..=12 {
        for dx in -12..=12 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let cand = BoardPosition {
                x: bpos.x + dx,
                y: bpos.y + dy,
                z: bpos.z,
            };
            if explored_tiles.contains(&[cand.x as i32, cand.y as i32, cand.z as i32]) {
                continue;
            }
            if steering::is_nav_tile_blacklisted(failed_nav_tiles, &cand, now_secs) {
                continue;
            }
            if rt.room_tiles.get(&cand).map(String::as_str) != Some(room_name) {
                continue;
            }
            let cand_pos = cand.to_position();
            if is_pos_near_stair(cand_pos, known_stairs) {
                continue;
            }
            let Some(idx) = cand.ndidx_checked(pf.board_topology.map_size) else {
                continue;
            };
            let visible = vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0;
            let walkable = pf
                .board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free);
            if visible && walkable {
                let d2 = dx * dx + dy * dy;
                let interior_rank = if steering::is_interior_room_tile(&rt.room_tiles, &cand, room_name) {
                    0
                } else {
                    1
                };
                let priority = if d2 >= 4 { 0 } else { 1 };
                candidates.push(((interior_rank, priority, d2), cand_pos));
            }
        }
    }
    candidates.sort_by_key(|c| c.0);
    candidates
        .into_iter()
        .take(12)
        .map(|(_, cand_pos)| cand_pos)
        .find(|&cand_pos| pf.find_path(player_pos, cand_pos, vis).len() > 1)
}

fn pick_patrol_pos_in_room(
    player_pos: Position,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    room_topology: Option<&RoomTopology>,
    known_stairs: &HashMap<u64, KnownObject>,
    room_name: &str,
    elapsed_secs: f32,
) -> Option<Position> {
    let (vis, pf, rt) = (vis_data?, pathfinder?, room_topology?);
    let bpos = player_pos.to_board_position();
    let mut interior = Vec::new();
    let mut fallback = Vec::new();
    for dy in -8..=8 {
        for dx in -8..=8 {
            if dx * dx + dy * dy < 4 {
                continue;
            }
            let cand = BoardPosition {
                x: bpos.x + dx,
                y: bpos.y + dy,
                z: bpos.z,
            };
            if rt.room_tiles.get(&cand).map(String::as_str) != Some(room_name) {
                continue;
            }
            let cand_pos = cand.to_position();
            if is_pos_near_stair(cand_pos, known_stairs) {
                continue;
            }
            let Some(idx) = cand.ndidx_checked(pf.board_topology.map_size) else {
                continue;
            };
            let visible = vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0;
            let walkable = pf
                .board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free);
            if visible && walkable && pf.find_path(player_pos, cand_pos, vis).len() > 1 {
                if steering::is_interior_room_tile(&rt.room_tiles, &cand, room_name) {
                    interior.push(cand_pos);
                } else {
                    fallback.push(cand_pos);
                }
            }
        }
    }
    let candidates = if !interior.is_empty() {
        interior
    } else {
        fallback
    };
    if candidates.is_empty() {
        return None;
    }
    let idx = ((elapsed_secs / 5.0) as usize) % candidates.len();
    Some(candidates[idx])
}

/// Pick a flat, non-stair interior tile inside `room_name` near `ref_pos` (falling back to
/// any walkable non-stair room tile on the same floor if the room is 1 tile wide).
fn pick_breach_interior_pos(
    ref_pos: Position,
    pathfinder: Option<&Pathfinder>,
    room_topology: Option<&RoomTopology>,
    known_stairs: &HashMap<u64, KnownObject>,
    room_name: &str,
) -> Option<Position> {
    let rt = room_topology?;
    let target_z = ref_pos.z.round() as i64;
    let mut best_interior: Option<(f32, Position)> = None;
    let mut best_fallback: Option<(f32, Position)> = None;
    for (cand, r) in &rt.room_tiles {
        if r.as_str() != room_name || cand.z != target_z {
            continue;
        }
        let cand_pos = cand.to_position();
        if is_pos_near_stair(cand_pos, known_stairs) {
            continue;
        }
        if let Some(pf) = pathfinder {
            let Some(idx) = cand.ndidx_checked(pf.board_topology.map_size) else {
                continue;
            };
            if !pf
                .board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free)
            {
                continue;
            }
        }
        let dist = ref_pos.distance(&cand_pos);
        if steering::is_interior_room_tile(&rt.room_tiles, cand, room_name) {
            if best_interior.as_ref().is_none_or(|(d, _)| dist < *d) {
                best_interior = Some((dist, cand_pos));
            }
        } else if best_fallback.as_ref().is_none_or(|(d, _)| dist < *d) {
            best_fallback = Some((dist, cand_pos));
        }
    }
    best_interior.or(best_fallback).map(|(_, p)| p)
}

fn try_belt_tap(
    slot: usize,
    backpack_ui: Option<&BackpackUiState>,
    emergency: bool,
    player_input: &mut PlayerInput,
    autopilot: &mut AutopilotState,
    cooldown: f32,
) -> bool {
    if let Some(bp) = backpack_ui
        && bp.is_open
    {
        if emergency || bp.active_channel.is_none() {
            player_input.cancel_backpack = true;
        }
        return false;
    }
    player_input.belt_tap[slot] = true;
    player_input.belt_hold[slot] = false;
    autopilot.interact_cooldown_secs = cooldown;
    true
}

fn pick_approach_tile_toward(
    player_pos: Position,
    target: Position,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
) -> Option<Position> {
    let (vis, pf) = (vis_data?, pathfinder?);
    let bpos = player_pos.to_board_position();
    if !bpos
        .ndidx_checked(pf.board_topology.map_size)
        .is_some_and(|idx| {
            pf.board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free)
                && vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0
        })
    {
        return None;
    }
    let cur_dist = player_pos.distance(&target);
    let mut candidates = Vec::new();
    for dy in -10..=10 {
        for dx in -10..=10 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let cand = BoardPosition {
                x: bpos.x + dx,
                y: bpos.y + dy,
                z: bpos.z,
            };
            let Some(idx) = cand.ndidx_checked(pf.board_topology.map_size) else {
                continue;
            };
            let visible = vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0;
            let walkable = pf
                .board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free);
            if visible && walkable {
                let cand_pos = cand.to_position();
                let new_dist = cand_pos.distance(&target);
                if new_dist + 1.0 < cur_dist {
                    candidates.push((new_dist, cand_pos));
                }
            }
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    candidates
        .into_iter()
        .take(10)
        .map(|(_, cand_pos)| cand_pos)
        .find(|&cand_pos| pf.find_path(player_pos, cand_pos, vis).len() > 1)
}

#[allow(clippy::too_many_arguments)]
fn pick_unexplored_pos(
    player_pos: Position,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    room_topology: Option<&RoomTopology>,
    visited_rooms: &std::collections::HashMap<String, crate::autopilot::memory::RoomMemory>,
    explored_tiles: &std::collections::HashSet<[i32; 3]>,
    indoor_only: bool,
    adaptive_dwell: Option<(Option<f32>, f32)>,
) -> Option<Position> {
    let (vis, pf) = (vis_data?, pathfinder?);
    let bpos = player_pos.to_board_position();
    if !bpos
        .ndidx_checked(pf.board_topology.map_size)
        .is_some_and(|idx| {
            pf.board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free)
                && vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0
        })
    {
        return None;
    }
    let mut candidates = Vec::new();
    for dy in -12..=12 {
        for dx in -12..=12 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let cand = BoardPosition {
                x: bpos.x + dx,
                y: bpos.y + dy,
                z: bpos.z,
            };
            if explored_tiles.contains(&[cand.x as i32, cand.y as i32, cand.z as i32]) {
                continue;
            }
            if indoor_only && let Some(rt) = room_topology {
                let Some(tile_room) = rt.room_tiles.get(&cand) else {
                    continue;
                };
                if visited_rooms.get(tile_room).is_some_and(|rm| {
                    let req = match adaptive_dwell {
                        Some((ambient, trend)) => {
                            let has_emf_or_glitch =
                                rm.glitch_seen || rm.max_emf.is_some_and(|e| e >= 2.0);
                            thermal::required_room_dwell_secs(
                                rm.min_temp_c,
                                ambient,
                                trend,
                                has_emf_or_glitch,
                            )
                        }
                        None => MIN_ROOM_SWEEP_DWELL_SECS,
                    };
                    rm.dwell_secs >= req
                }) {
                    continue;
                }
            }
            let Some(idx) = cand.ndidx_checked(pf.board_topology.map_size) else {
                continue;
            };
            let visible = vis.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.0;
            let walkable = pf
                .board_collision
                .0
                .get(idx)
                .is_some_and(|c| c.player_free);
            if visible && walkable {
                let d2 = dx * dx + dy * dy;
                // Prefer tiles at least 2 steps away when available to avoid micro-stepping.
                let priority = if d2 >= 4 { 0 } else { 1 };
                candidates.push(((priority, d2), cand.to_position()));
            }
        }
    }
    candidates.sort_by_key(|c| c.0);
    candidates
        .into_iter()
        .take(12)
        .map(|(_, cand_pos)| cand_pos)
        .find(|&cand_pos| pf.find_path(player_pos, cand_pos, vis).len() > 1)
}

/// Compute local `(entry, exit)` waypoints for traversing a stair purely from its
/// position, `stair_offset`, and `orientation`, matching `adjust_elevation_on_stairs`.
fn stair_entry_exit(
    stair_pos: Position,
    stair_offset: i32,
    orientation: Orientation,
) -> Option<(Position, Position)> {
    if stair_offset == 0 {
        return None;
    }
    let target_z = stair_pos.z + stair_offset as f32;
    match orientation {
        Orientation::XAxis => {
            // In keyboard.rs: +Y increases elevation, -Y decreases elevation.
            // Descending stairs sit 1 tile offset from ascending stairs, so exit +/-3.0 clears both hitboxes.
            let (entry_y, exit_y) = if stair_offset > 0 {
                (stair_pos.y - 2.0, stair_pos.y + 2.0)
            } else {
                (stair_pos.y + 1.0, stair_pos.y - 3.0)
            };
            Some((
                Position {
                    x: stair_pos.x,
                    y: entry_y,
                    z: stair_pos.z,
                    visual_priority: 0.0,
                },
                Position {
                    x: stair_pos.x,
                    y: exit_y,
                    z: target_z,
                    visual_priority: 0.0,
                },
            ))
        }
        Orientation::YAxis => {
            // In keyboard.rs: -X increases elevation, +X decreases elevation.
            let (entry_x, exit_x) = if stair_offset > 0 {
                (stair_pos.x + 2.0, stair_pos.x - 2.0)
            } else {
                (stair_pos.x - 1.0, stair_pos.x + 3.0)
            };
            Some((
                Position {
                    x: entry_x,
                    y: stair_pos.y,
                    z: stair_pos.z,
                    visual_priority: 0.0,
                },
                Position {
                    x: exit_x,
                    y: stair_pos.y,
                    z: target_z,
                    visual_priority: 0.0,
                },
            ))
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn route_via_stair(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    stair: &KnownObject,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) -> bool {
    let (Some(stair_offset), Some(orientation)) = (stair.stair_offset, stair.orientation) else {
        return false;
    };
    let Some((entry, exit)) = stair_entry_exit(stair.pos, stair_offset, orientation) else {
        return false;
    };

    let cur_z = player_pos.z.round() as i32;
    let path = pathfinder
        .zip(vis_data)
        .map(|(pf, vis)| pf.find_path(player_pos, entry, vis))
        .unwrap_or_default();

    if path.len() > 1 || player_pos.distance(&entry) <= 2.0 {
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        let mut order: u32 = 0;
        if path.len() > 2 {
            for bp in path.iter().skip(1).take(path.len() - 2) {
                spawn_waypoint(
                    commands,
                    player_entity,
                    bp.to_position(),
                    WaypointType::MoveTo,
                    order,
                    waypoint_queue,
                );
                order += 1;
            }
        }
        spawn_waypoint(
            commands,
            player_entity,
            entry,
            WaypointType::MoveTo,
            order,
            waypoint_queue,
        );
        spawn_waypoint(
            commands,
            player_entity,
            exit,
            WaypointType::MoveTo,
            order + 1,
            waypoint_queue,
        );
        autopilot.active_target_entity = Some(stair.entity_bits);
        autopilot.active_target_pos = Some(exit);
        autopilot.traversing_stair = Some(stair.entity_bits);
        autopilot.last_note = format!(
            "traversing stair z={} -> z={}",
            cur_z,
            cur_z + stair_offset
        );
        return true;
    }

    // Fall back to steering via a same-floor door closer to `entry` if pathfinding failed
    // (e.g., `entry` is behind a closed door or outside the current visibility cone).
    let dist_to_entry = player_pos.distance(&entry);
    if let Some(door) = autopilot
        .memory
        .known_doors
        .values()
        .filter(|d| {
            d.pos.z.round() as i32 == cur_z
                && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
                && d.pos.distance(&entry) + 0.5 < dist_to_entry
        })
        .min_by(|a, b| a.pos.distance(&entry).total_cmp(&b.pos.distance(&entry)))
        .cloned()
    {
        if door.is_open == Some(false) {
            let dist = player_pos.distance_zf(&door.pos, 6.0);
            if dist <= 1.4 {
                if autopilot.interact_cooldown_secs <= 0.0
                    && !breaker_blocks_interact(player_pos, dist, autopilot)
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
                {
                    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
                    player_input.interact = true;
                    autopilot.interact_cooldown_secs = 0.6;
                    autopilot.last_note = "opening door toward stairs".to_string();
                }
            } else {
                navigate_to_interact(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    door.entity,
                    door.pos,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                );
                autopilot.active_target_entity = Some(door.entity_bits);
                autopilot.active_target_pos = Some(door.pos);
                autopilot.last_note = "heading to door toward stairs".to_string();
            }
        } else {
            let dir = Vec2::new(entry.x - door.pos.x, entry.y - door.pos.y).normalize_or_zero();
            let step = if dir != Vec2::ZERO {
                Position {
                    x: door.pos.x + dir.x * 2.5,
                    y: door.pos.y + dir.y * 2.5,
                    z: door.pos.z,
                    visual_priority: 0.0,
                }
            } else {
                step_past_door(player_pos, door.pos, vis_data, pathfinder)
            };
            navigate_to_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                step,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            autopilot.active_target_entity = Some(door.entity_bits);
            autopilot.active_target_pos = Some(step);
            autopilot.last_note = "passing open door toward stairs".to_string();
        }
        return true;
    }

    // If stair entry is occluded behind a dark corner, approach toward it via visible tiles.
    if path.is_empty()
        && let Some(step_pos) = pick_approach_tile_toward(player_pos, entry, vis_data, pathfinder)
    {
        navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            step_pos,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        autopilot.active_target_entity = Some(stair.entity_bits);
        autopilot.active_target_pos = Some(step_pos);
        autopilot.last_note = format!(
            "approaching stair entry ({:.1}, {:.1}) toward z={}",
            entry.x,
            entry.y,
            cur_z + stair_offset
        );
        return true;
    }

    // Direct stair entry+exit fallback only if already close to `entry` or no pathfinder exists.
    if pathfinder.is_some() && dist_to_entry > 3.0 {
        return false;
    }

    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
    spawn_waypoint(
        commands,
        player_entity,
        entry,
        WaypointType::MoveTo,
        0,
        waypoint_queue,
    );
    spawn_waypoint(
        commands,
        player_entity,
        exit,
        WaypointType::MoveTo,
        1,
        waypoint_queue,
    );
    autopilot.active_target_entity = Some(stair.entity_bits);
    autopilot.active_target_pos = Some(exit);
    autopilot.traversing_stair = Some(stair.entity_bits);
    autopilot.last_note = format!(
        "direct move to stair z={} -> z={}",
        cur_z,
        cur_z + stair_offset
    );
    true
}

/// Fair cross-floor router: picks the nearest non-blacklisted visible stair on the player's
/// current floor whose `stair_offset` moves toward `target_pos.z` and queues traversal.
#[allow(clippy::too_many_arguments)]
fn route_toward_pos_or_floor(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    target_pos: Position,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) -> bool {
    let cur_z = player_pos.z.round() as i32;
    let target_z = target_pos.z.round() as i32;
    if cur_z == target_z {
        return false;
    }
    let want_sign = (target_z - cur_z).signum();
    let Some(stair) = autopilot
        .memory
        .known_stairs
        .values()
        .filter(|s| {
            s.pos.z.round() as i32 == cur_z
                && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                && s.stair_offset
                    .is_some_and(|off| off != 0 && off.signum() == want_sign)
                && s.orientation.is_some()
        })
        .min_by(|a, b| {
            player_pos
                .distance(&a.pos)
                .total_cmp(&player_pos.distance(&b.pos))
        })
        .cloned()
    else {
        return false;
    };

    route_via_stair(
        commands,
        q_existing_waypoints,
        player_entity,
        player_pos,
        &stair,
        player_input,
        waypoint_queue,
        vis_data,
        pathfinder,
        autopilot,
        now_secs,
    )
}

#[allow(clippy::too_many_arguments)]
fn route_cross_floor_revisit(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    room_name: &str,
    target_pos: Position,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) -> bool {
    let cur_z = player_pos.z.round() as i32;
    let target_z = target_pos.z.round() as i32;
    if cur_z == target_z {
        return false;
    }
    let want_sign = (target_z - cur_z).signum();
    let Some(stair) = autopilot
        .memory
        .known_stairs
        .values()
        .filter(|s| {
            s.pos.z.round() as i32 == cur_z
                && !autopilot.visited_stairs.contains(&s.entity_bits)
                && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                && s.stair_offset
                    .is_some_and(|off| off != 0 && off.signum() == want_sign)
                && s.orientation.is_some()
        })
        .min_by(|a, b| {
            player_pos
                .distance(&a.pos)
                .total_cmp(&player_pos.distance(&b.pos))
        })
        .cloned()
    else {
        return false;
    };

    let stair_bits = stair.entity_bits;
    let routed = route_via_stair(
        commands,
        q_existing_waypoints,
        player_entity,
        player_pos,
        &stair,
        player_input,
        waypoint_queue,
        vis_data,
        pathfinder,
        autopilot,
        now_secs,
    );
    if routed && autopilot.traversing_stair == Some(stair_bits) {
        autopilot.visited_stairs.insert(stair_bits);
        autopilot
            .cross_floor_revisit_cooldowns
            .insert(room_name.to_string(), now_secs + 30.0);
    }
    routed
}

/// Explore the current floor (unvisited doors or unexplored tiles) when trying to reach
/// another floor but no matching stair has been discovered yet.
#[allow(clippy::too_many_arguments)]
fn explore_current_floor_for_stairs(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if let Some(door) = pick_nearest_door(
        player_pos,
        &autopilot.memory.known_doors,
        &autopilot.memory.blacklisted_targets,
        now_secs,
        false,
        Some(&autopilot.visited_doors),
    ) {
        if door.is_open == Some(false) {
            let dist = player_pos.distance_zf(&door.pos, 6.0);
            if dist <= 1.4 {
                if autopilot.interact_cooldown_secs <= 0.0
                    && !breaker_blocks_interact(player_pos, dist, autopilot)
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
                {
                    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
                    player_input.interact = true;
                    autopilot.interact_cooldown_secs = 0.6;
                    autopilot.visited_doors.insert(door.entity_bits);
                }
            } else {
                navigate_to_interact(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    door.entity,
                    door.pos,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                );
                autopilot.active_target_entity = Some(door.entity_bits);
                autopilot.active_target_pos = Some(door.pos);
            }
        } else {
            autopilot.visited_doors.insert(door.entity_bits);
            let through = step_past_door(player_pos, door.pos, vis_data, pathfinder);
            navigate_to_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                through,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            autopilot.active_target_entity = Some(door.entity_bits);
            autopilot.active_target_pos = Some(through);
        }
        autopilot.last_note = "searching current floor for stairs".to_string();
        return;
    }

    if let Some(unexplored) = pick_unexplored_pos(
        player_pos,
        vis_data,
        pathfinder,
        None,
        &autopilot.memory.visited_rooms,
        &autopilot.memory.explored_tiles,
        false,
        None,
    ) {
        navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            unexplored,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = Some(unexplored);
        autopilot.last_note = "exploring current floor for stairs".to_string();
    }
}

fn find_nearest_visible_teammate(
    player_pos: Position,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    q_remote_players: &RemotePlayerQuery,
) -> Option<(Entity, Position)> {
    let (vis, pf) = (vis_data?, pathfinder?);
    q_remote_players
        .iter()
        .filter(|(_, rpos, _)| {
            let bpos = rpos.to_board_position();
            bpos.ndidx_checked(pf.board_topology.map_size)
                .and_then(|idx| vis.visibility_field.get(idx).copied())
                .unwrap_or(0.0)
                > 0.0
        })
        .map(|(e, p, _)| (e, *p))
        .min_by(|a, b| player_pos.distance(&a.1).total_cmp(&player_pos.distance(&b.1)))
}

fn stop_and_clear_waypoints(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    waypoint_queue: &mut WaypointQueue,
    player_input: &mut PlayerInput,
    autopilot: &mut AutopilotState,
) {
    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
    player_input.movement = Vec2::ZERO;
    player_input.run = false;
    autopilot.settled_target = None;
}

fn refine_autopilot_steering(
    commands: &mut Commands,
    q_waypoint_data: &Query<(&Position, &Waypoint), With<WaypointOwner>>,
    player_pos: Position,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    autopilot: &mut AutopilotState,
) {
    if waypoint_queue.is_empty() {
        return;
    }
    let mut wps = Vec::with_capacity(waypoint_queue.0.len());
    for &ent in &waypoint_queue.0 {
        let Ok((pos, wp)) = q_waypoint_data.get(ent) else {
            // Waypoints spawned this frame via Commands are not queryable until ApplyDeferred.
            return;
        };
        wps.push((
            Vec2::new(pos.x, pos.y),
            matches!(wp.waypoint_type, WaypointType::MoveTo),
        ));
    }

    let player_xy = Vec2::new(player_pos.x, player_pos.y);
    let settled_goal = autopilot
        .settled_target
        .filter(|st| st.z.round() == player_pos.z.round())
        .map(|st| Vec2::new(st.x, st.y));
    let decision = steering::compute_waypoint_steering(
        player_xy,
        &wps,
        player_input.run,
        settled_goal,
    );

    for _ in 0..decision.pop_count {
        if let Some(ent) = waypoint_queue.advance() {
            commands.entity(ent).despawn();
        }
    }
    player_input.movement = decision.movement;
    player_input.run = decision.allow_run;
    autopilot.settled_target = decision.settled_at.map(|xy| Position {
        x: xy.x,
        y: xy.y,
        z: player_pos.z,
        visual_priority: 0.0,
    });
    if waypoint_queue.is_empty() && decision.settled_at.is_some() {
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = None;
        autopilot.patrol_hold_secs = 4.5;
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_purposeful_aim(
    player_pos: Position,
    dt: f32,
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    room_topology: Option<&RoomTopology>,
    autopilot: &mut AutopilotState,
    player_input: &mut PlayerInput,
    dir: &mut Direction,
) {
    let player_xy = Vec2::new(player_pos.x, player_pos.y);
    let cur_z = player_pos.z.round() as i32;

    let active_is_dir = gear
        .and_then(|g| g.resolved_active_hand())
        .and_then(|e| q_gear.get(e).ok())
        .and_then(|(_, _, gk, _, _, _, _)| gk)
        .is_some_and(GearKind::is_light_emitter);
    let carried_lit_dir = gear.is_some_and(|g| {
        g.belt
            .iter()
            .copied()
            .flatten()
            .chain(g.overflow_entity())
            .any(|e| {
                q_gear
                    .get(e)
                    .ok()
                    .is_some_and(|(tog, _, gk, _, _, _, fl)| {
                        is_gear_item_on(tog, fl) == Some(true)
                            && gk.is_some_and(GearKind::is_light_emitter)
                    })
            })
    });
    let holding_directional_tool = active_is_dir || carried_lit_dir;

    let room_center_xy = autopilot.last_room.as_deref().and_then(|cur_room| {
        let mem_anchor = autopilot
            .memory
            .visited_rooms
            .get(cur_room)
            .filter(|r| r.anchor_pos.z.round() as i32 == cur_z)
            .map(|r| Vec2::new(r.anchor_pos.x, r.anchor_pos.y))
            .filter(|xy| (*xy - player_xy).length() > 0.35);

        let topo_center = room_topology.and_then(|rt| {
            let mut sum = Vec2::ZERO;
            let mut count = 0usize;
            for (bp, rname) in &rt.room_tiles {
                if rname == cur_room && bp.z as i32 == cur_z {
                    let p = bp.to_position();
                    sum += Vec2::new(p.x, p.y);
                    count += 1;
                }
            }
            if count > 0 {
                Some(sum / count as f32)
            } else {
                None
            }
        });

        mem_anchor.or(topo_center)
    });

    let mut scan_pois_with_angle: Vec<(f32, Vec2)> = Vec::new();
    let push_poi = |pos: Position, out: &mut Vec<(f32, Vec2)>| {
        if pos.z.round() as i32 != cur_z {
            return;
        }
        let xy = Vec2::new(pos.x, pos.y);
        let delta = xy - player_xy;
        let d = delta.length();
        if d > 0.35 && d <= 7.5 {
            out.push((delta.y.atan2(delta.x), xy));
        }
    };
    for obj in autopilot.memory.known_doors.values() {
        push_poi(obj.pos, &mut scan_pois_with_angle);
    }
    for obj in autopilot.memory.known_switches.values() {
        push_poi(obj.pos, &mut scan_pois_with_angle);
    }
    for obj in autopilot.memory.known_hiding_spots.values() {
        push_poi(obj.pos, &mut scan_pois_with_angle);
    }
    for rm in autopilot.memory.visited_rooms.values() {
        push_poi(rm.anchor_pos, &mut scan_pois_with_angle);
    }
    scan_pois_with_angle.sort_by(|a, b| a.0.total_cmp(&b.0));
    let scan_pois: Vec<Vec2> = scan_pois_with_angle.into_iter().map(|(_, xy)| xy).collect();

    let active_target_xy = autopilot
        .active_target_pos
        .filter(|tp| tp.z.round() as i32 == cur_z)
        .map(|tp| Vec2::new(tp.x, tp.y));

    let (new_unit, scaled) = steering::compute_purposeful_aim(steering::PurposefulAimInput {
        player_xy,
        movement: player_input.movement,
        active_target_xy,
        room_center_xy,
        scan_pois: &scan_pois,
        holding_directional_tool,
        elapsed_secs: autopilot.elapsed_secs,
        prev_aim_unit: autopilot.current_aim_unit,
        dt,
    });

    autopilot.current_aim_unit = new_unit;
    dir.dx = scaled.x;
    dir.dy = scaled.y;
    dir.dz = 0.0;
    player_input.aim_direction = scaled;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GearLocation {
    LeftHand,
    RightHand,
    Belt(u8),
    Backpack(u8),
    Overflow,
    LegacyInventory,
}

fn carried_gear_kinds(gear: Option<&PlayerGear>, q_gear: &GearItemQuery) -> HashSet<GearKind> {
    let mut kinds = HashSet::new();
    let Some(gear) = gear else {
        return kinds;
    };
    for ent in gear
        .all_gear_entities()
        .into_iter()
        .chain(gear.left_hand)
        .chain(gear.right_hand)
        .chain(gear.inventory.iter().copied())
    {
        if let Ok((_, _, Some(kind), _, _, _, _)) = q_gear.get(ent) {
            kinds.insert(*kind);
        }
    }
    kinds
}

fn is_usable_flask_entity(ent: Entity, q_gear: &GearItemQuery) -> bool {
    q_gear
        .get(ent)
        .ok()
        .is_some_and(|(_, _, gk, _, st, flask, _)| {
            gk.copied() == Some(GearKind::RepellentFlask)
                && steering::is_repellent_flask_usable(
                    flask.map(|f| f.qty),
                    flask.map(|f| f.liquid_content.is_some()),
                    st.map(|s| s.0.as_str()),
                )
        })
}

fn has_usable_repellent_flask(gear: Option<&PlayerGear>, q_gear: &GearItemQuery) -> bool {
    let Some(gear) = gear else {
        return false;
    };
    gear.all_gear_entities()
        .into_iter()
        .chain(gear.left_hand)
        .chain(gear.right_hand)
        .chain(gear.inventory.iter().copied())
        .any(|ent| is_usable_flask_entity(ent, q_gear))
}

fn find_ready_sage(gear: Option<&PlayerGear>, q_gear: &GearItemQuery) -> Option<GearLocation> {
    let gear = gear?;
    let is_ready_sage = |ent: Entity| -> bool {
        q_gear
            .get(ent)
            .ok()
            .is_some_and(|(_, _, gk, _, st, _, _)| {
                gk.copied() == Some(GearKind::SageBundle)
                    && !st.is_some_and(|s| s.0.contains("Consumed") || s.0.contains("Burning"))
            })
    };
    if gear.resolved_active_hand().is_some_and(is_ready_sage) {
        return Some(GearLocation::RightHand);
    }
    for (idx, slot) in gear.belt.iter().enumerate() {
        if slot.is_some_and(is_ready_sage) {
            return Some(GearLocation::Belt(idx as u8));
        }
    }
    for (idx, slot) in gear.backpack.iter().enumerate() {
        if slot.is_some_and(is_ready_sage) {
            return Some(GearLocation::Backpack(idx as u8));
        }
    }
    if gear.overflow_entity().is_some_and(is_ready_sage) {
        return Some(GearLocation::Overflow);
    }
    None
}

fn has_burning_sage(gear: Option<&PlayerGear>, q_gear: &GearItemQuery) -> bool {
    let Some(gear) = gear else {
        return false;
    };
    gear.all_gear_entities().into_iter().any(|ent| {
        q_gear.get(ent).ok().is_some_and(|(_, _, gk, _, st, _, _)| {
            gk.copied() == Some(GearKind::SageBundle)
                && st.is_some_and(|s| s.0.contains("Burning"))
        })
    })
}

#[allow(clippy::too_many_arguments)]
fn navigate_evade_step(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    escape_pos: Option<Position>,
    breach_pos: Option<Position>,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
        return;
    }

    if let Some(target_pos) = escape_pos {
        navigate_to_room_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            target_pos,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        if waypoint_queue.is_empty() {
            let delta = Vec2::new(target_pos.x - player_pos.x, target_pos.y - player_pos.y);
            if delta.length_squared() > 0.01 {
                player_input.movement = delta.normalize();
            }
        }
        return;
    }

    if let Some(bpos) = breach_pos {
        let away = Vec2::new(player_pos.x - bpos.x, player_pos.y - bpos.y).normalize_or_zero();
        if away != Vec2::ZERO {
            player_input.movement = away;
        }
    }
}

fn find_gear_location(
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    target: GearKind,
) -> Option<GearLocation> {
    let gear = gear?;
    let is_target = |ent: Entity| -> bool {
        q_gear
            .get(ent)
            .ok()
            .and_then(|(_, _, gk, _, _, _, _)| gk.copied())
            == Some(target)
    };
    if gear
        .resolved_active_hand()
        .is_some_and(is_target)
    {
        return Some(if target.is_light_emitter() {
            GearLocation::LeftHand
        } else {
            GearLocation::RightHand
        });
    }
    for (idx, slot) in gear.belt.iter().enumerate() {
        if slot.is_some_and(is_target) {
            return Some(GearLocation::Belt(idx as u8));
        }
    }
    for (idx, slot) in gear.backpack.iter().enumerate() {
        if slot.is_some_and(is_target) {
            return Some(GearLocation::Backpack(idx as u8));
        }
    }
    if gear.overflow_entity().is_some_and(is_target) {
        return Some(GearLocation::Overflow);
    }
    if gear.left_hand.is_some_and(is_target) {
        return Some(GearLocation::LeftHand);
    }
    if gear.right_hand.is_some_and(is_target) {
        return Some(GearLocation::RightHand);
    }
    if gear.inventory.iter().copied().any(is_target) {
        return Some(GearLocation::LegacyInventory);
    }
    None
}

fn evidence_to_gear_kind(ev: Evidence) -> GearKind {
    match ev {
        Evidence::FreezingTemp => GearKind::Thermometer,
        Evidence::FloatingOrbs => GearKind::Videocam,
        Evidence::UVEctoplasm => GearKind::UVTorch,
        Evidence::EMFLevel5 => GearKind::EMFMeter,
        Evidence::EVPRecording => GearKind::Recorder,
        Evidence::SpiritBox => GearKind::SpiritBox,
        Evidence::RLPresence => GearKind::RedTorch,
        Evidence::CPM500 => GearKind::GeigerCounter,
    }
}

fn is_evidence_discriminating(ev: Evidence, possible: &[GhostType]) -> bool {
    if possible.len() <= 1 {
        return false;
    }
    let has_yes = possible.iter().any(|g| g.evidences().contains(&ev));
    let has_no = possible.iter().any(|g| !g.evidences().contains(&ev));
    has_yes && has_no
}

fn evidence_priority(ev: Evidence) -> u8 {
    match ev {
        Evidence::FreezingTemp => 0,
        Evidence::EMFLevel5 => 1,
        Evidence::CPM500 => 2,
        Evidence::EVPRecording => 3,
        Evidence::SpiritBox => 4,
        Evidence::FloatingOrbs => 5,
        Evidence::UVEctoplasm => 6,
        Evidence::RLPresence => 7,
    }
}

fn score_breach_room(
    r: &crate::autopilot::memory::RoomMemory,
    ambient_temp_c: Option<f32>,
    sighted_breach_room: Option<&str>,
    radio_reported_breach_room: Option<&str>,
) -> f32 {
    let mut score = 0.0_f32;
    if sighted_breach_room == Some(r.name.as_str()) {
        score += 1000.0;
    }
    if radio_reported_breach_room == Some(r.name.as_str()) {
        score += 500.0;
    }
    if r.glitch_seen {
        score += 50.0;
    }
    if let Some(emf) = r.max_emf {
        if emf >= 5.0 {
            score += 45.0;
        } else if emf >= 3.0 {
            score += 25.0;
        } else if emf >= 2.0 {
            score += 10.0;
        }
    }
    if let Some(t) = r.min_temp_c {
        if t < 0.0 {
            score += 40.0;
        } else if t < 6.0 {
            score += 20.0;
        }
        score += (20.0 - t).clamp(-10.0, 30.0) * 1.5;
        if let Some(amb) = ambient_temp_c {
            let drop = (amb - t).max(0.0);
            if drop >= thermal::STRONG_COLD_DROP_C {
                score += 35.0;
            } else if drop >= thermal::COLD_DROP_THRESHOLD_C {
                score += 15.0;
            }
            score += drop.clamp(0.0, 25.0) * 3.0;
        }
    }
    score += r.dwell_secs.min(8.0) * 0.25;
    score
}

fn click_exit_truck_ui(
    truck_ui: &TruckLoadoutUiParams,
    action_state: &mut AgentActionState,
    autopilot: &mut AutopilotState,
) {
    if autopilot.truck_exit_cooldown_secs > 0.0 {
        return;
    }
    if let Some((exit_ent, _)) = truck_ui
        .q_ui_buttons
        .iter()
        .find(|(_, btn)| matches!(btn.class, TruckButtonType::ExitTruck) && !btn.disabled)
    {
        if !autopilot
            .pace_limiter
            .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
        {
            return;
        }
        action_state
            .pending_button_presses
            .push((exit_ent, None, false));
    } else {
        action_state.pending_key_presses.push(KeyCode::Escape);
    }
    autopilot.pending_escape_exit = true;
    autopilot.truck_exit_cooldown_secs = 1.0;
}

fn pick_victim_belt_slot(
    gear: &PlayerGear,
    q_gear: &GearItemQuery,
    protected_kinds: &[GearKind],
) -> u8 {
    for (idx, slot) in gear.belt.iter().enumerate() {
        if slot.is_none() {
            return idx as u8;
        }
    }
    for (idx, slot) in gear.belt.iter().enumerate() {
        if let Some(ent) = slot
            && let Ok((_, _, Some(kind), _, _, _, _)) = q_gear.get(*ent)
            && *kind != GearKind::Flashlight
            && (*kind != GearKind::RepellentFlask || !is_usable_flask_entity(*ent, q_gear))
            && !protected_kinds.contains(kind)
        {
            return idx as u8;
        }
    }
    for (idx, slot) in gear.belt.iter().enumerate() {
        if let Some(ent) = slot
            && let Ok((_, _, Some(kind), _, _, _, _)) = q_gear.get(*ent)
            && !protected_kinds.contains(kind)
        {
            return idx as u8;
        }
    }
    1
}

#[allow(clippy::too_many_arguments)]
fn equip_kind_into_hand(
    kind: GearKind,
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    protected_kinds: &[GearKind],
    ctx: &mut AutopilotContextParams,
    player_input: &mut PlayerInput,
    autopilot: &mut AutopilotState,
) -> bool {
    let Some(gear) = gear else {
        return false;
    };
    let matches_kind = |ent: Entity| -> bool {
        if kind == GearKind::RepellentFlask {
            is_usable_flask_entity(ent, q_gear)
        } else {
            q_gear
                .get(ent)
                .ok()
                .and_then(|(_, _, gk, _, _, _, _)| gk.copied())
                == Some(kind)
        }
    };
    let active_hand_ent = gear.resolved_active_hand();
    if active_hand_ent.is_some_and(matches_kind) {
        autopilot.backpack_swap_target = None;
        if ctx.backpack_ui.as_ref().is_some_and(|b| b.is_open)
            && ctx
                .backpack_ui
                .as_ref()
                .is_some_and(|b| b.active_channel.is_none())
        {
            player_input.cancel_backpack = true;
        }
        return true;
    }

    // Wait if a rummage swap is already in progress.
    if ctx
        .backpack_ui
        .as_ref()
        .is_some_and(|b| b.active_channel.is_some())
    {
        autopilot.backpack_swap_cooldown_secs = 0.6;
        return false;
    }

    if let Some((slot, _)) = gear.belt.iter().enumerate().find(|(_, s)| s.is_some_and(matches_kind)) {
        autopilot.backpack_swap_target = None;
        if ctx.backpack_ui.as_ref().is_some_and(|b| b.is_open) {
            player_input.cancel_backpack = true;
            return false;
        }
        if autopilot.interact_cooldown_secs <= 0.0
            && autopilot
                .pace_limiter
                .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
        {
            let _ = try_belt_tap(
                slot,
                ctx.backpack_ui.as_deref(),
                false,
                player_input,
                autopilot,
                0.4,
            );
        }
        return false;
    }

    // Turn off the currently active tool before swapping from backpack so
    // stowed electronic gear never stays powered ON as hunt bait.
    if let Some(cur_ent) = active_hand_ent
        && let Ok((cur_toggle, _, _, _, _, _, cur_fl)) = q_gear.get(cur_ent)
        && is_gear_item_on(cur_toggle, cur_fl) == Some(true)
    {
        if ctx.backpack_ui.as_ref().is_some_and(|b| b.is_open) {
            player_input.cancel_backpack = true;
            return false;
        }
        if autopilot.interact_cooldown_secs <= 0.0
            && autopilot
                .pace_limiter
                .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
        {
            player_input.use_right_hand = true;
            autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
        }
        return false;
    }

    if let Some((bag_slot, _)) = gear
        .backpack
        .iter()
        .enumerate()
        .find(|(_, s)| s.is_some_and(matches_kind))
    {
        // Guard against re-issuing RummageSwap during 1-2 frames of replication lag.
        if autopilot.backpack_swap_target.is_some() && autopilot.backpack_swap_cooldown_secs > 0.0 {
            return false;
        }
        let Some(bp) = ctx.backpack_ui.as_deref_mut() else {
            return false;
        };
        if !bp.is_open {
            if autopilot.interact_cooldown_secs <= 0.0
                && autopilot
                    .pace_limiter
                    .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
            {
                player_input.toggle_backpack = true;
                autopilot.interact_cooldown_secs = 0.35;
            }
            return false;
        }
        let belt_slot = pick_victim_belt_slot(gear, q_gear, protected_kinds);
        if belt_slot as usize >= BELT_SLOT_COUNT {
            return false;
        }
        bp.active_channel = Some(InventoryChannel::RummageSwap {
            bag_slot: bag_slot as u8,
            target: BackpackSwapTarget::BeltSlot(belt_slot),
            elapsed: 0.0,
            duration: RUMMAGE_CHANNEL_SECS,
        });
        ctx.writer_rummage_audio
            .write(RequestRummageAudio { active: true });
        autopilot.backpack_swap_target = Some((bag_slot as u8, belt_slot));
        autopilot.backpack_swap_cooldown_secs = 0.6;
        autopilot.last_note = format!("swapping {:?} from bag[{}] -> belt[{}]", kind, bag_slot, belt_slot);
    }

    false
}

#[allow(clippy::too_many_arguments)]
fn navigate_to_room_pos(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    mut target_pos: Position,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    target_pos.z = target_pos.z.round();
    let cur_z = player_pos.z.round() as i32;
    if autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
        && let Some(door) = autopilot.memory.known_doors.values().find(|d| {
            let dist = player_pos.distance_zf(&d.pos, 6.0);
            d.pos.z.round() as i32 == cur_z
                && d.is_open == Some(false)
                && dist <= 1.4
                && !breaker_blocks_interact(player_pos, dist, autopilot)
        })
    {
        clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
        player_input.interact = true;
        autopilot.interact_cooldown_secs = 0.6;
        autopilot.visited_doors.insert(door.entity_bits);
        return;
    }

    if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
        return;
    }

    if cur_z != target_pos.z.round() as i32 {
        if waypoint_queue.is_empty()
            && !route_toward_pos_or_floor(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                target_pos,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            )
        {
            explore_current_floor_for_stairs(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
        }
        return;
    }

    if waypoint_queue.is_empty() {
        let reachable = pathfinder
            .zip(vis_data)
            .is_some_and(|(pf, vis)| pf.find_path(player_pos, target_pos, vis).len() > 1);
        if reachable {
            navigate_to_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                target_pos,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = Some(target_pos);
        } else {
            let candidates: Vec<_> = autopilot
                .memory
                .known_doors
                .values()
                .filter(|d| {
                    d.pos.z.round() as i32 == cur_z
                        && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
                        && pathfinder.zip(vis_data).is_none_or(|(pf, vis)| {
                            !safe_find_path_to_interactive(pf, vis, player_pos, d.pos)
                                .is_empty()
                        })
                })
                .cloned()
                .collect();
            let pick_best_door = |pool: &[KnownObject]| -> Option<KnownObject> {
                pool.iter()
                    .min_by(|a, b| {
                        let score_a = a.pos.distance(&target_pos)
                            + if a.is_open == Some(false) { 0.0 } else { 2.0 };
                        let score_b = b.pos.distance(&target_pos)
                            + if b.is_open == Some(false) { 0.0 } else { 2.0 };
                        score_a.total_cmp(&score_b)
                    })
                    .cloned()
            };
            let non_recent: Vec<_> = candidates
                .iter()
                .filter(|d| {
                    !autopilot
                        .last_nav_door
                        .is_some_and(|(id, ts)| id == d.entity_bits && now_secs - ts <= 5.0)
                })
                .cloned()
                .collect();
            let mut chosen_door = if !non_recent.is_empty() {
                pick_best_door(&non_recent)
            } else {
                pick_best_door(&candidates)
            };
            if let Some(door) = chosen_door.as_ref()
                && (door.is_open != Some(false) || player_pos.distance_zf(&door.pos, 6.0) > 1.4)
                && steering::record_door_crossing_and_check_oscillation(
                    &mut autopilot.recent_door_crossings,
                    door.entity_bits,
                    now_secs,
                )
            {
                let oscillating_id = door.entity_bits;
                autopilot.memory.blacklist(oscillating_id, now_secs + 30.0);
                let remaining: Vec<_> = candidates
                    .iter()
                    .filter(|d| {
                        d.entity_bits != oscillating_id
                            && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
                    })
                    .cloned()
                    .collect();
                let remaining_non_recent: Vec<_> = remaining
                    .iter()
                    .filter(|d| {
                        !autopilot
                            .last_nav_door
                            .is_some_and(|(id, ts)| id == d.entity_bits && now_secs - ts <= 5.0)
                    })
                    .cloned()
                    .collect();
                chosen_door = if !remaining_non_recent.is_empty() {
                    pick_best_door(&remaining_non_recent)
                } else {
                    pick_best_door(&remaining)
                };
            }
            if let Some(door) = chosen_door {
                if door.is_open != Some(false) || player_pos.distance_zf(&door.pos, 6.0) > 1.4 {
                    autopilot.last_nav_door = Some((door.entity_bits, now_secs));
                }
                if door.is_open == Some(false) {
                    navigate_to_interact(
                        commands,
                        q_existing_waypoints,
                        player_entity,
                        player_pos,
                        door.entity,
                        door.pos,
                        waypoint_queue,
                        vis_data,
                        pathfinder,
                    );
                    autopilot.active_target_entity = Some(door.entity_bits);
                    autopilot.active_target_pos = Some(door.pos);
                } else {
                    let through = step_past_door(player_pos, door.pos, vis_data, pathfinder);
                    navigate_to_pos(
                        commands,
                        q_existing_waypoints,
                        player_entity,
                        player_pos,
                        through,
                        waypoint_queue,
                        vis_data,
                        pathfinder,
                        autopilot,
                        now_secs,
                    );
                    autopilot.active_target_entity = Some(door.entity_bits);
                    autopilot.active_target_pos = Some(through);
                }
            } else {
                navigate_to_pos(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    target_pos,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                    autopilot,
                    now_secs,
                );
                autopilot.active_target_entity = None;
                autopilot.active_target_pos = Some(target_pos);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_win_mission(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    dt: f32,
    in_truck_now: bool,
    current_room: &Option<String>,
    left_on: Option<bool>,
    right_on: Option<bool>,
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    q_remote_players: &RemotePlayerQuery,
    q_ghosts: &Query<&'static Position, With<GhostSprite>>,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    ctx: &mut AutopilotContextParams,
    truck_ui: &TruckLoadoutUiParams,
    action_state: &mut AgentActionState,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if autopilot.memory.ghost_expelled
        && !matches!(autopilot.phase.as_str(), "end_mission" | "completed")
    {
        autopilot.phase = "end_mission".to_string();
    }

    match autopilot.phase.as_str() {
        "pack_full_kit" => run_win_pack_full_kit(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            dt,
            in_truck_now,
            gear,
            q_gear,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            truck_ui,
            action_state,
            autopilot,
            now_secs,
        ),
        "find_breach" => run_win_find_breach(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            dt,
            in_truck_now,
            current_room,
            left_on,
            right_on,
            gear,
            q_gear,
            q_remote_players,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            ctx,
            autopilot,
            now_secs,
        ),
        "gather_evidence" => run_win_gather_evidence(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            dt,
            current_room,
            left_on,
            right_on,
            gear,
            q_gear,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            ctx,
            autopilot,
            now_secs,
        ),
        "craft_repellent" => run_win_craft_repellent(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            dt,
            in_truck_now,
            gear,
            q_gear,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            ctx,
            truck_ui,
            action_state,
            autopilot,
            now_secs,
        ),
        "expel_ghost" => run_win_expel_ghost(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            dt,
            in_truck_now,
            current_room,
            left_on,
            gear,
            q_gear,
            q_ghosts,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            ctx,
            truck_ui,
            action_state,
            autopilot,
            now_secs,
        ),
        "end_mission" => run_win_end_mission(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            dt,
            in_truck_now,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            ctx,
            truck_ui,
            action_state,
            autopilot,
            now_secs,
        ),
        _ => {
            autopilot.phase = "pack_full_kit".to_string();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_win_pack_full_kit(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    dt: f32,
    in_truck_now: bool,
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    truck_ui: &TruckLoadoutUiParams,
    action_state: &mut AgentActionState,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if !in_truck_now {
        if autopilot.pack_done {
            clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = None;
            autopilot.phase = "find_breach".to_string();
            autopilot.last_note = "full kit packed; entering house to locate breach".to_string();
            return;
        }
        handle_return_to_truck(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        return;
    }

    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
    player_input.movement = Vec2::ZERO;
    player_input.run = false;
    autopilot.pack_in_truck_secs += dt;
    autopilot.pack_click_cooldown_secs = (autopilot.pack_click_cooldown_secs - dt).max(0.0);

    let carried = carried_gear_kinds(gear, q_gear);
    let has_free_slot = gear.is_some_and(|g| !g.is_belt_full() || !g.is_backpack_full());
    let next_kind = WIN_MISSION_KIT.iter().copied().find(|k| {
        !carried.contains(k)
            && truck_ui
                .q_van_buttons
                .iter()
                .any(|(_, vb)| vb.0 == *k)
    });

    if autopilot.pack_done
        || next_kind.is_none()
        || !has_free_slot
        || autopilot.pack_in_truck_secs >= 14.0
    {
        autopilot.pack_done = true;
        if autopilot.pack_click_cooldown_secs <= 0.0 {
            click_exit_truck_ui(truck_ui, action_state, autopilot);
            autopilot.last_note = format!("packed {} gear items; exiting truck", carried.len());
        }
        return;
    }

    if autopilot.pack_click_cooldown_secs > 0.0 {
        return;
    }

    if let Some((loadout_tab_ent, loadout_tab)) = truck_ui
        .q_tabs
        .iter()
        .find(|(_, tab)| tab.contents == TabContents::Loadout)
    {
        if matches!(loadout_tab.state, TabState::Disabled) {
            autopilot.pack_done = true;
            return;
        }
        if !matches!(loadout_tab.state, TabState::Selected) {
            if autopilot
                .pace_limiter
                .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
            {
                action_state
                    .pending_button_presses
                    .push((loadout_tab_ent, None, true));
                autopilot.pack_click_cooldown_secs = 0.45;
                autopilot.last_note = "selecting Loadout tab".to_string();
            }
            return;
        }
    }

    if let Some(kind) = next_kind
        && let Some((btn_ent, _)) = truck_ui
            .q_van_buttons
            .iter()
            .find(|(_, vb)| vb.0 == kind)
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
    {
        action_state
            .pending_button_presses
            .push((btn_ent, None, false));
        autopilot.pack_click_cooldown_secs = 0.35;
        autopilot.last_note = format!("packing {:?} ({} carried)", kind, carried.len());
    }
}

fn enter_gather_evidence_with_candidate(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    waypoint_queue: &mut WaypointQueue,
    player_input: &mut PlayerInput,
    autopilot: &mut AutopilotState,
    best_room: String,
    note: String,
) {
    stop_and_clear_waypoints(
        commands,
        q_existing_waypoints,
        waypoint_queue,
        player_input,
        autopilot,
    );
    autopilot.active_target_entity = None;
    autopilot.active_target_pos = None;
    autopilot.memory.breach_room = Some(best_room);
    autopilot.escape_scout_secs = 0.0;
    autopilot.escape_scout_done = false;
    autopilot.phase = "gather_evidence".to_string();
    autopilot.tested_evidences_in_breach.clear();
    autopilot.current_tool_dwell_secs = 0.0;
    autopilot.breach_gather_idle_secs = 0.0;
    autopilot.patrol_hold_secs = 0.0;
    autopilot.find_breach_empty_queue_secs = 0.0;
    autopilot.douse_attempt_secs = 0.0;
    autopilot.after_escape = false;
    autopilot.escape_swept_snapshot.clear();
    autopilot.last_seen_confirmed_count = autopilot.memory.confirmed_evidences.len();
    autopilot.room_pair_oscillations = 0;
    autopilot.recent_room_pair = None;
    autopilot.last_note = note;
}

/// Break 2-room ping-pong loops (`A <-> B` >= 6 bounces with no new evidence) by clearing
/// current-floor `visited_stairs` and routing toward another floor or an unvisited door.
#[allow(clippy::too_many_arguments)]
fn try_escape_room_pair_oscillation(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    current_room: &Option<String>,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) -> bool {
    if !steering::update_room_pair_oscillation(
        current_room.as_deref(),
        autopilot.memory.confirmed_evidences.len(),
        &mut autopilot.last_room_for_osc,
        &mut autopilot.recent_room_pair,
        &mut autopilot.room_pair_oscillations,
        &mut autopilot.room_pair_evidence_count,
    ) {
        return false;
    }

    autopilot.room_pair_oscillations = 0;
    autopilot.recent_room_pair = None;
    autopilot.stair_sweep_cooldown_secs = 0.0;

    let cur_z = player_pos.z.round() as i32;
    let cur_floor_stairs: Vec<u64> = autopilot
        .memory
        .known_stairs
        .values()
        .filter(|s| s.pos.z.round() as i32 == cur_z)
        .map(|s| s.entity_bits)
        .collect();
    for sb in cur_floor_stairs {
        autopilot.visited_stairs.remove(&sb);
    }

    let visited_rooms_empty = autopilot.memory.visited_rooms.is_empty();
    if let Some(stair) = autopilot
        .memory
        .known_stairs
        .values()
        .filter(|s| {
            s.pos.z.round() as i32 == cur_z
                && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                && s.orientation.is_some()
                && s.stair_offset.is_some_and(|off| {
                    off != 0 && !(off < 0 && visited_rooms_empty)
                })
        })
        .min_by(|a, b| {
            player_pos
                .distance(&a.pos)
                .total_cmp(&player_pos.distance(&b.pos))
        })
        .cloned()
    {
        let stair_bits = stair.entity_bits;
        if route_via_stair(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            &stair,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        ) {
            if autopilot.traversing_stair == Some(stair_bits) {
                autopilot.visited_stairs.insert(stair_bits);
            }
            autopilot.last_note = format!(
                "breaking room-pair oscillation via stairs z={} -> z={}",
                cur_z,
                cur_z + stair.stair_offset.unwrap_or(0)
            );
            return true;
        }
    }

    if let Some(door) = autopilot
        .memory
        .known_doors
        .values()
        .filter(|d| {
            d.pos.z.round() as i32 == cur_z
                && !autopilot.visited_doors.contains(&d.entity_bits)
                && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
        })
        .min_by(|a, b| {
            player_pos
                .distance(&a.pos)
                .total_cmp(&player_pos.distance(&b.pos))
        })
        .cloned()
    {
        if door.is_open == Some(false) {
            navigate_to_interact(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                door.entity,
                door.pos,
                waypoint_queue,
                vis_data,
                pathfinder,
            );
            autopilot.active_target_entity = Some(door.entity_bits);
            autopilot.active_target_pos = Some(door.pos);
        } else {
            autopilot.visited_doors.insert(door.entity_bits);
            let through = step_past_door(player_pos, door.pos, vis_data, pathfinder);
            navigate_to_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                through,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            autopilot.active_target_entity = Some(door.entity_bits);
            autopilot.active_target_pos = Some(through);
        }
        autopilot.last_note = "breaking room-pair oscillation via unvisited door".to_string();
    }

    true
}

#[allow(clippy::too_many_arguments)]
fn transition_on_deduced_ghost(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    waypoint_queue: &mut WaypointQueue,
    player_input: &mut PlayerInput,
    backpack_ui: Option<&BackpackUiState>,
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    ambient: Option<f32>,
    autopilot: &mut AutopilotState,
    note: String,
) {
    if backpack_ui.is_some_and(|b| b.is_open && b.active_channel.is_none()) {
        player_input.cancel_backpack = true;
    }
    stop_and_clear_waypoints(
        commands,
        q_existing_waypoints,
        waypoint_queue,
        player_input,
        autopilot,
    );
    autopilot.active_target_entity = None;
    autopilot.active_target_pos = None;
    if autopilot.memory.breach_room.is_none() {
        let fallback_breach = autopilot
            .memory
            .sighted_breach_room
            .clone()
            .or_else(|| {
                autopilot
                    .memory
                    .visited_rooms
                    .values()
                    .max_by(|a, b| {
                        score_breach_room(
                            a,
                            ambient,
                            autopilot.memory.sighted_breach_room.as_deref(),
                            autopilot.radio_reported_breach_room.as_deref(),
                        )
                        .total_cmp(&score_breach_room(
                            b,
                            ambient,
                            autopilot.memory.sighted_breach_room.as_deref(),
                            autopilot.radio_reported_breach_room.as_deref(),
                        ))
                    })
                    .map(|r| r.name.clone())
            });
        autopilot.memory.breach_room = fallback_breach;
    }
    let has_usable_flask = has_usable_repellent_flask(gear, q_gear);
    if has_usable_flask {
        autopilot.memory.repellent_crafted = true;
    }
    autopilot.phase = steering::deduced_ghost_next_phase(has_usable_flask).to_string();
    autopilot.craft_step = 0;
    autopilot.craft_hold_wait_secs = 0.0;
    autopilot.craft_flask_wait_secs = 0.0;
    autopilot.craft_tracker_before_click = None;
    autopilot.expel_sprayed = false;
    autopilot.expel_spray_secs = 0.0;
    autopilot.expel_post_spray_secs = 0.0;
    autopilot.expel_roar1_secs = None;
    autopilot.expel_room_wait_secs = 0.0;
    autopilot.expel_visited_stairs.clear();
    autopilot.last_expel_floor_z = None;
    autopilot.douse_attempt_secs = 0.0;
    autopilot.last_note = note;
}

#[allow(clippy::too_many_arguments)]
fn run_win_find_breach(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    dt: f32,
    _in_truck_now: bool,
    current_room: &Option<String>,
    left_on: Option<bool>,
    right_on: Option<bool>,
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    q_remote_players: &RemotePlayerQuery,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    ctx: &mut AutopilotContextParams,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if ctx
        .backpack_ui
        .as_ref()
        .is_some_and(|b| b.is_open && b.active_channel.is_none())
    {
        player_input.cancel_backpack = true;
    }
    if let Some(ghost) = autopilot.memory.deduced_ghost {
        let ambient = thermal::estimate_ambient_temp(&autopilot.memory.thermal_samples);
        let note = format!(
            "deduced ghost '{}' during breach search; advancing immediately",
            ghost.name()
        );
        transition_on_deduced_ghost(
            commands,
            q_existing_waypoints,
            waypoint_queue,
            player_input,
            ctx.backpack_ui.as_deref(),
            gear,
            q_gear,
            ambient,
            autopilot,
            note,
        );
        return;
    }
    // Keep Flashlight ON on the belt during initial room sweep (use_left_hand toggles carried Flashlight).
    let flashlight_is_on = gear
        .and_then(|g| {
            g.belt
                .iter()
                .copied()
                .flatten()
                .chain(g.overflow_entity())
                .chain(g.resolved_active_hand())
                .find(|&e| {
                    q_gear
                        .get(e)
                        .ok()
                        .and_then(|(_, _, gk, _, _, _, _)| gk.copied())
                        == Some(GearKind::Flashlight)
                })
        })
        .and_then(|e| q_gear.get(e).ok())
        .and_then(|(t, _, _, _, _, _, fl)| is_gear_item_on(t, fl));
    let fl_loc = find_gear_location(gear, q_gear, GearKind::Flashlight);
    if matches!(
        fl_loc,
        Some(GearLocation::LeftHand | GearLocation::Belt(_) | GearLocation::Overflow)
    ) && steering::flashlight_toggle_step_needed(
        true,
        flashlight_is_on.unwrap_or_else(|| left_on == Some(true)),
        1,
    ) && autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
    {
        let active_kind = gear
            .and_then(|g| g.resolved_active_hand())
            .and_then(|e| q_gear.get(e).ok())
            .and_then(|(_, _, gk, _, _, _, _)| gk.copied());
        if active_kind.is_some_and(|k| k.is_light_emitter() && k != GearKind::Flashlight) {
            if let Some(GearLocation::Belt(fl_slot)) = fl_loc {
                let _ = try_belt_tap(
                    fl_slot as usize,
                    ctx.backpack_ui.as_deref(),
                    false,
                    player_input,
                    autopilot,
                    0.35,
                );
            }
        } else {
            player_input.use_left_hand = true;
            autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
        }
    }

    // Immediately lock onto a GhostBreach spotted directly in LoS (bypassing dwell/door/stair gates).
    if let Some(room) = steering::pick_sighted_breach_room(
        autopilot.memory.sighted_breach_room.as_deref(),
        &autopilot.failed_breach_rooms,
    ) {
        let note = format!("spotted GhostBreach in LoS inside '{}'", room);
        enter_gather_evidence_with_candidate(
            commands,
            q_existing_waypoints,
            waypoint_queue,
            player_input,
            autopilot,
            room,
            note,
        );
        return;
    }

    // Soft-prioritize a teammate radio-reported breach room if already known and not failed.
    if let Some(room) = autopilot
        .radio_reported_breach_room
        .as_deref()
        .filter(|room| !autopilot.failed_breach_rooms.contains(*room))
        .filter(|room| autopilot.memory.visited_rooms.contains_key(*room))
        .map(str::to_string)
    {
        let note = format!("investigating radio-reported breach in '{}'", room);
        enter_gather_evidence_with_candidate(
            commands,
            q_existing_waypoints,
            waypoint_queue,
            player_input,
            autopilot,
            room,
            note,
        );
        return;
    }

    let cur_z = player_pos.z.round() as i32;
    let elapsed_in_approach = autopilot
        .entered_exterior_door_secs
        .map_or(0.0, |t| (autopilot.elapsed_secs - t).max(0.0));
    if !steering::should_enter_sweep_from_unnamed_lobby(
        current_room.is_some(),
        autopilot.visited_doors.len(),
        has_stair_on_floor(autopilot, cur_z, now_secs),
        elapsed_in_approach,
    ) {
        run_approach_and_enter(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            current_room,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        // Keep WinMission phase as find_breach even if run_approach_and_enter touched phase.
        autopilot.phase = "find_breach".to_string();
        update_stuck_detector(
            commands,
            q_existing_waypoints,
            player_pos,
            player_input,
            waypoint_queue,
            autopilot,
            now_secs,
        );
        return;
    }

    let ambient = thermal::estimate_ambient_temp(&autopilot.memory.thermal_samples);
    let temp_trend = thermal::compute_temp_trend(&autopilot.memory.thermal_samples);

    // Prioritize keeping Thermometer equipped and ON; only briefly switch to EMFMeter when
    // dwelling in a genuinely cold candidate room after sampling temperature >= 2.0s.
    let right_kind = gear
        .and_then(|g| g.resolved_active_hand())
        .and_then(|e| q_gear.get(e).ok())
        .and_then(|(_, _, gk, _, _, _, _)| gk.copied());
    let cur_room_mem = current_room
        .as_ref()
        .and_then(|name| autopilot.memory.visited_rooms.get(name));
    let is_cold_candidate = cur_room_mem.is_some_and(|r| {
        r.min_temp_c
            .is_some_and(|t| t < 8.0 || ambient.is_some_and(|amb| t <= amb - 2.0))
    });
    let sampled_temp_2s =
        cur_room_mem.is_some_and(|r| r.dwell_secs >= 2.0 && r.min_temp_c.is_some());
    let need_emf_check = is_cold_candidate
        && sampled_temp_2s
        && cur_room_mem.is_some_and(|r| {
            r.max_emf.is_none()
                || (right_kind == Some(GearKind::EMFMeter)
                    && autopilot.elapsed_secs - autopilot.last_cycle_secs < 1.5)
        })
        && find_gear_location(gear, q_gear, GearKind::EMFMeter).is_some();

    let desired_sensor = if need_emf_check {
        GearKind::EMFMeter
    } else if find_gear_location(gear, q_gear, GearKind::Thermometer).is_some() {
        GearKind::Thermometer
    } else {
        GearKind::EMFMeter
    };

    if right_kind != Some(desired_sensor)
        && autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
    {
        if let Some(GearLocation::Belt(slot)) = find_gear_location(gear, q_gear, desired_sensor) {
            if right_on == Some(true)
                && !right_kind.as_ref().is_some_and(GearKind::is_light_emitter)
            {
                player_input.use_right_hand = true;
                autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
            } else {
                let _ = try_belt_tap(
                    slot as usize,
                    ctx.backpack_ui.as_deref(),
                    false,
                    player_input,
                    autopilot,
                    0.35,
                );
                autopilot.last_cycle_secs = autopilot.elapsed_secs;
            }
        }
    } else if right_on == Some(false)
        && matches!(right_kind, Some(GearKind::Thermometer | GearKind::EMFMeter))
        && autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
    {
        player_input.use_right_hand = true;
        autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
    }

    if autopilot.traversing_stair.is_none()
        && try_escape_room_pair_oscillation(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            current_room,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        )
    {
        update_stuck_detector(
            commands,
            q_existing_waypoints,
            player_pos,
            player_input,
            waypoint_queue,
            autopilot,
            now_secs,
        );
        return;
    }

    autopilot.find_breach_secs += dt;

    let room_req_dwell = |r: &crate::autopilot::memory::RoomMemory| -> f32 {
        let has_emf_or_glitch = r.glitch_seen || r.max_emf.is_some_and(|e| e >= 2.0);
        thermal::required_room_dwell_secs(r.min_temp_c, ambient, temp_trend, has_emf_or_glitch)
    };

    let unfailed_swept_count = autopilot
        .memory
        .visited_rooms
        .values()
        .filter(|r| {
            !autopilot.failed_breach_rooms.contains(&r.name)
                && r.dwell_secs >= room_req_dwell(r)
        })
        .count();
    let swept_rooms_count = autopilot
        .memory
        .visited_rooms
        .values()
        .filter(|r| r.dwell_secs >= room_req_dwell(r))
        .count();

    let strong_room_found = autopilot.memory.visited_rooms.values().any(|r| {
        !autopilot.failed_breach_rooms.contains(&r.name)
            && r.dwell_secs >= room_req_dwell(r)
            && steering::has_localized_breach_signal(
                r.min_temp_c,
                ambient,
                r.max_emf,
                r.glitch_seen,
                r.non_orb_evidence_seen,
            )
    });

    // Confirm cold core before prematurely locking: if the coldest room still has an
    // unvisited reachable neighbor door within 6.5 tiles, probe it first to check for a colder core.
    let cold_room_has_unvisited_neighbor_door = if unfailed_swept_count < 4
        && autopilot.find_breach_secs < 35.0
    {
        autopilot
            .memory
            .coldest_unfailed_room(&autopilot.failed_breach_rooms)
            .filter(|r| {
                r.min_temp_c.is_some_and(|t| {
                    t < 5.0 || ambient.is_some_and(|amb| t <= amb - thermal::STRONG_COLD_DROP_C)
                })
            })
            .is_some_and(|cold_r| {
                let cold_z = cold_r.anchor_pos.z.round() as i32;
                autopilot.memory.known_doors.values().any(|d| {
                    d.pos.z.round() as i32 == cold_z
                        && !autopilot.visited_doors.contains(&d.entity_bits)
                        && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
                        && d.pos.distance(&cold_r.anchor_pos) <= 6.5
                        && (player_pos.distance_zf(&d.pos, 6.0) <= 1.4
                            || pathfinder.zip(vis_data).is_some_and(|(pf, vis)| {
                                safe_find_path_to_interactive(pf, vis, player_pos, d.pos).len() > 1
                            }))
                })
            })
    } else {
        false
    };

    let has_unvisited_door = autopilot.memory.known_doors.values().any(|d| {
        !autopilot.visited_doors.contains(&d.entity_bits)
            && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
    });
    let has_unvisited_stair = steering::has_unvisited_stair_for_sweep(
        autopilot
            .memory
            .known_stairs
            .values()
            .filter(|s| s.pos.z.round() as i32 == cur_z)
            .map(|s| {
                (
                    s.entity_bits,
                    s.stair_offset,
                    s.orientation.is_some(),
                    autopilot.memory.is_blacklisted(s.entity_bits, now_secs),
                )
            }),
        &autopilot.visited_stairs,
    );
    let has_new_discovery_since_escape = autopilot.after_escape
        && (autopilot.memory.confirmed_evidences.len() > autopilot.escape_confirmed_count
            || autopilot.memory.visited_rooms.values().any(|r| {
                !autopilot.failed_breach_rooms.contains(&r.name)
                    && r.dwell_secs >= room_req_dwell(r)
                    && !autopilot.escape_swept_snapshot.contains(&r.name)
            }));
    let sweep_limit_reached = (!has_unvisited_stair && unfailed_swept_count >= 4)
        || (unfailed_swept_count >= 1
            && ((!has_unvisited_door
                && !has_unvisited_stair
                && autopilot.find_breach_secs >= 18.0)
                || autopilot.find_breach_secs >= 45.0));

    let allow_failed_fallback = unfailed_swept_count == 0
        && ((!has_unvisited_door && !has_unvisited_stair)
            || autopilot.find_breach_empty_queue_secs >= 5.0);
    let best_candidate = autopilot
        .memory
        .visited_rooms
        .values()
        .filter(|r| !autopilot.failed_breach_rooms.contains(&r.name))
        .max_by(|a, b| {
            score_breach_room(
                a,
                ambient,
                autopilot.memory.sighted_breach_room.as_deref(),
                autopilot.radio_reported_breach_room.as_deref(),
            )
            .total_cmp(&score_breach_room(
                b,
                ambient,
                autopilot.memory.sighted_breach_room.as_deref(),
                autopilot.radio_reported_breach_room.as_deref(),
            ))
        })
        .or_else(|| {
            if allow_failed_fallback {
                autopilot.memory.visited_rooms.values().max_by(|a, b| {
                    score_breach_room(
                        a,
                        ambient,
                        autopilot.memory.sighted_breach_room.as_deref(),
                        autopilot.radio_reported_breach_room.as_deref(),
                    )
                    .total_cmp(&score_breach_room(
                        b,
                        ambient,
                        autopilot.memory.sighted_breach_room.as_deref(),
                        autopilot.radio_reported_breach_room.as_deref(),
                    ))
                })
            } else {
                None
            }
        })
        .map(|r| r.name.clone());

    if steering::should_lock_breach_candidate(steering::BreachLockInput {
        strong_room_found,
        cold_room_has_unvisited_neighbor_door,
        sweep_limit_reached,
        has_unvisited_door,
        has_unvisited_stair,
        after_escape: autopilot.after_escape,
        has_new_discovery_since_escape,
        find_breach_secs: autopilot.find_breach_secs,
        empty_queue_secs: autopilot.find_breach_empty_queue_secs,
    }) && let Some(best_room) = best_candidate.clone()
    {
        let note = format!("breach room candidate '{}' selected", best_room);
        enter_gather_evidence_with_candidate(
            commands,
            q_existing_waypoints,
            waypoint_queue,
            player_input,
            autopilot,
            best_room,
            note,
        );
        return;
    }

    if autopilot.memory.sighted_breach_room.is_none()
        && let Some(bpos) = autopilot.memory.sighted_breach_pos
        && !steering::is_nav_tile_blacklisted(
            &autopilot.failed_nav_tiles,
            &bpos.to_board_position(),
            now_secs,
        )
        && player_pos.distance_zf(&bpos, 6.0) > 1.5
    {
        if waypoint_queue.is_empty() {
            navigate_to_room_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                bpos,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
        }
        if !waypoint_queue.is_empty() || autopilot.traversing_stair.is_some() {
            autopilot.last_note = "moving toward sighted GhostBreach in LoS".to_string();
            update_stuck_detector(
                commands,
                q_existing_waypoints,
                player_pos,
                player_input,
                waypoint_queue,
                autopilot,
                now_secs,
            );
            return;
        }
    }

    if let Some((help_room, until)) = autopilot.radio_help_hint.clone()
        && now_secs < until
        && !autopilot.failed_breach_rooms.contains(&help_room)
        && current_room.as_deref() != Some(help_room.as_str())
        && let Some(anchor) = autopilot
            .memory
            .visited_rooms
            .get(&help_room)
            .map(|r| r.anchor_pos)
        && !steering::is_nav_tile_blacklisted(
            &autopilot.failed_nav_tiles,
            &anchor.to_board_position(),
            now_secs,
        )
        && player_pos.distance_zf(&anchor, 6.0) > 2.0
    {
        if waypoint_queue.is_empty() {
            navigate_to_room_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                anchor,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
        }
        if !waypoint_queue.is_empty() || autopilot.traversing_stair.is_some() {
            autopilot.last_note = format!("moving toward teammate help callout in '{}'", help_room);
            update_stuck_detector(
                commands,
                q_existing_waypoints,
                player_pos,
                player_input,
                waypoint_queue,
                autopilot,
                now_secs,
            );
            return;
        }
    }

    let dwelling_in_room = run_sweep_rooms(
        commands,
        q_existing_waypoints,
        player_entity,
        player_pos,
        current_room,
        swept_rooms_count,
        4,
        false,
        right_on,
        q_gear,
        q_remote_players,
        player_input,
        waypoint_queue,
        vis_data,
        pathfinder,
        ctx.room_topology.as_deref(),
        ctx.light_grid.as_deref(),
        autopilot,
        now_secs,
    );
    // If run_sweep_rooms didn't find a new door/tile, first keep exploring unexplored tiles in the
    // current room (e.g. large yard/garden leading to an interior shed door) before locking!
    if !dwelling_in_room
        && waypoint_queue.is_empty()
        && let Some(room_name) = current_room
        && let Some(in_room_pos) = pick_unexplored_pos_in_room(
            player_pos,
            vis_data,
            pathfinder,
            ctx.room_topology.as_deref(),
            &autopilot.memory.explored_tiles,
            &autopilot.memory.known_stairs,
            &autopilot.failed_nav_tiles,
            now_secs,
            room_name,
        )
        && navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            in_room_pos,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        )
    {
        autopilot.find_breach_empty_queue_secs = 0.0;
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = Some(in_room_pos);
        autopilot.last_note = format!("exploring rest of '{}' for doors/breach", room_name);
        update_stuck_detector(
            commands,
            q_existing_waypoints,
            player_pos,
            player_input,
            waypoint_queue,
            autopilot,
            now_secs,
        );
        return;
    }

    if !dwelling_in_room
        && waypoint_queue.is_empty()
        && autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
    {
        autopilot.find_breach_empty_queue_secs += dt;
    } else {
        autopilot.find_breach_empty_queue_secs = 0.0;
    }

    // If run_sweep_rooms exhausted all reachable doors/tiles/stairs with >= 1 swept room, lock best room now!
    if !dwelling_in_room
        && swept_rooms_count >= 1
        && waypoint_queue.is_empty()
        && autopilot.find_breach_empty_queue_secs >= 2.0
        && (!has_unvisited_stair || autopilot.find_breach_empty_queue_secs >= 5.0)
        && (!autopilot.after_escape
            || has_new_discovery_since_escape
            || (!has_unvisited_stair && !has_unvisited_door)
            || autopilot.find_breach_empty_queue_secs >= 5.0)
        && let Some(best_room) = best_candidate
        && ((!has_unvisited_door && !has_unvisited_stair)
            || !autopilot.failed_breach_rooms.contains(&best_room)
            || autopilot.find_breach_empty_queue_secs >= 5.0)
    {
        let note = format!("house swept; breach candidate '{}'", best_room);
        enter_gather_evidence_with_candidate(
            commands,
            q_existing_waypoints,
            waypoint_queue,
            player_input,
            autopilot,
            best_room,
            note,
        );
        return;
    }

    if dwelling_in_room {
        autopilot.last_progress_pos = Some(player_pos);
        autopilot.last_progress_secs = autopilot.elapsed_secs;
    } else {
        update_stuck_detector(
            commands,
            q_existing_waypoints,
            player_pos,
            player_input,
            waypoint_queue,
            autopilot,
            now_secs,
        );
    }
}

fn escape_breach_room_to_find_breach(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    waypoint_queue: &mut WaypointQueue,
    player_input: &mut PlayerInput,
    backpack_ui: Option<&BackpackUiState>,
    autopilot: &mut AutopilotState,
    breach_room: String,
    note: &str,
) {
    if backpack_ui.is_some_and(|b| b.is_open && b.active_channel.is_none()) {
        player_input.cancel_backpack = true;
    }
    stop_and_clear_waypoints(
        commands,
        q_existing_waypoints,
        waypoint_queue,
        player_input,
        autopilot,
    );
    autopilot.active_target_entity = None;
    autopilot.active_target_pos = None;
    autopilot.visited_stairs.clear();
    autopilot.stair_sweep_cooldown_secs = 0.0;
    autopilot.room_pair_oscillations = 0;
    autopilot.recent_room_pair = None;
    if autopilot.radio_reported_breach_room.as_deref() == Some(breach_room.as_str()) {
        autopilot.radio_reported_breach_room = None;
    }
    autopilot.failed_breach_rooms.insert(breach_room);
    autopilot.memory.breach_room = None;
    autopilot.escape_scout_secs = 0.0;
    autopilot.escape_scout_done = false;
    autopilot.find_breach_secs = 0.0;
    autopilot.find_breach_empty_queue_secs = 0.0;
    autopilot.breach_gather_idle_secs = 0.0;
    autopilot.patrol_hold_secs = 0.0;
    autopilot.douse_attempt_secs = 0.0;
    autopilot.after_escape = true;
    autopilot.escape_confirmed_count = autopilot.memory.confirmed_evidences.len();
    let ambient = thermal::estimate_ambient_temp(&autopilot.memory.thermal_samples);
    let temp_trend = thermal::compute_temp_trend(&autopilot.memory.thermal_samples);
    autopilot.escape_swept_snapshot = autopilot
        .memory
        .visited_rooms
        .values()
        .filter(|r| {
            let has_emf_or_glitch = r.glitch_seen || r.max_emf.is_some_and(|e| e >= 2.0);
            r.dwell_secs
                >= thermal::required_room_dwell_secs(
                    r.min_temp_c,
                    ambient,
                    temp_trend,
                    has_emf_or_glitch,
                )
        })
        .map(|r| r.name.clone())
        .collect();
    autopilot.phase = "find_breach".to_string();
    autopilot.last_note = note.to_string();
}

#[allow(clippy::too_many_arguments)]
fn run_win_gather_evidence(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    dt: f32,
    current_room: &Option<String>,
    left_on: Option<bool>,
    right_on: Option<bool>,
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    ctx: &mut AutopilotContextParams,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    let difficulty_ghosts: Vec<GhostType> = ctx
        .difficulty
        .as_ref()
        .map(|d| d.0.ghost_set().as_vec())
        .unwrap_or_default();
    let possible = deduce_possible_ghosts_with_journal(
        &difficulty_ghosts,
        &autopilot.memory.confirmed_evidences,
        &autopilot.memory.ruled_out_evidences,
        &autopilot.memory.discarded_ghosts,
    );

    if let Some(ghost) = autopilot
        .memory
        .deduced_ghost
        .or_else(|| (possible.len() == 1).then(|| possible[0]))
    {
        autopilot.memory.deduced_ghost = Some(ghost);
        let ambient = thermal::estimate_ambient_temp(&autopilot.memory.thermal_samples);
        let note = format!(
            "deduced ghost '{}' from {:?}; advancing to craft/expel",
            ghost.name(),
            autopilot.memory.confirmed_evidence
        );
        transition_on_deduced_ghost(
            commands,
            q_existing_waypoints,
            waypoint_queue,
            player_input,
            ctx.backpack_ui.as_deref(),
            gear,
            q_gear,
            ambient,
            autopilot,
            note,
        );
        return;
    }

    let Some(breach_room) = autopilot.memory.breach_room.clone() else {
        autopilot.phase = "find_breach".to_string();
        return;
    };

    let breach_anchor = autopilot
        .memory
        .visited_rooms
        .get(&breach_room)
        .map(|r| r.anchor_pos)
        .or_else(|| {
            autopilot
                .memory
                .sighted_breach_pos
                .filter(|_| autopilot.memory.sighted_breach_room.as_deref() == Some(breach_room.as_str()))
        });
    let dist_to_van = autopilot
        .memory
        .known_van_entry
        .and_then(|(_, vp)| breach_anchor.map(|ba| ba.distance_zf(&vp, 6.0)))
        .or_else(|| {
            autopilot
                .memory
                .known_van_entry
                .map(|(_, vp)| player_pos.distance_zf(&vp, 6.0))
        })
        .unwrap_or(0.0);
    let has_nearby_non_breach_hiding = autopilot.memory.bookmarked_escape_spot.is_some();
    let has_safe_room = autopilot.memory.safe_room.is_some();
    if autopilot.escape_scout_secs > 0.0 && (has_nearby_non_breach_hiding || has_safe_room) {
        autopilot.escape_scout_done = true;
    }

    if needs_escape_scout_before_deep_dwell(
        dist_to_van,
        has_nearby_non_breach_hiding,
        has_safe_room,
        autopilot.escape_scout_done,
    ) {
        if ctx.backpack_ui.as_ref().is_some_and(|b| b.is_open) {
            player_input.cancel_backpack = true;
        }
        autopilot.escape_scout_secs += dt;
        if autopilot.escape_scout_secs >= 10.0 {
            autopilot.escape_scout_done = true;
            clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = None;
            autopilot.last_note =
                "escape route scout finished; returning to gather evidence".to_string();
        } else {
            let cur_z = player_pos.z.round() as i32;
            if let Some(door) = pick_sweep_door(
                player_pos,
                cur_z,
                &autopilot.memory.known_doors,
                &autopilot.visited_doors,
                &autopilot.memory.blacklisted_targets,
                now_secs,
                true,
                vis_data,
                pathfinder,
                None,
                ctx.room_topology.as_deref(),
                &autopilot.memory.visited_rooms,
            )
            .or_else(|| {
                pick_sweep_door(
                    player_pos,
                    cur_z,
                    &autopilot.memory.known_doors,
                    &autopilot.visited_doors,
                    &autopilot.memory.blacklisted_targets,
                    now_secs,
                    false,
                    vis_data,
                    pathfinder,
                    None,
                    ctx.room_topology.as_deref(),
                    &autopilot.memory.visited_rooms,
                )
            }) {
                if door.is_open == Some(false) {
                    let dist = player_pos.distance_zf(&door.pos, 6.0);
                    if dist <= 1.4 {
                        if autopilot.interact_cooldown_secs <= 0.0
                            && !breaker_blocks_interact(player_pos, dist, autopilot)
                            && autopilot
                                .pace_limiter
                                .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
                        {
                            player_input.interact = true;
                            autopilot.interact_cooldown_secs = 0.6;
                            autopilot.visited_doors.insert(door.entity_bits);
                        }
                    } else if waypoint_queue.is_empty()
                        || autopilot.active_target_entity != Some(door.entity_bits)
                    {
                        navigate_to_interact(
                            commands,
                            q_existing_waypoints,
                            player_entity,
                            player_pos,
                            door.entity,
                            door.pos,
                            waypoint_queue,
                            vis_data,
                            pathfinder,
                        );
                        autopilot.active_target_entity = Some(door.entity_bits);
                        autopilot.active_target_pos = Some(door.pos);
                    }
                } else {
                    autopilot.visited_doors.insert(door.entity_bits);
                    if waypoint_queue.is_empty()
                        || autopilot.active_target_entity != Some(door.entity_bits)
                    {
                        let through = step_past_door(player_pos, door.pos, vis_data, pathfinder);
                        navigate_to_pos(
                            commands,
                            q_existing_waypoints,
                            player_entity,
                            player_pos,
                            through,
                            waypoint_queue,
                            vis_data,
                            pathfinder,
                            autopilot,
                            now_secs,
                        );
                        autopilot.active_target_entity = Some(door.entity_bits);
                        autopilot.active_target_pos = Some(through);
                    }
                }
            } else if waypoint_queue.is_empty()
                && let Some(unexplored) = pick_unexplored_pos(
                    player_pos,
                    vis_data,
                    pathfinder,
                    ctx.room_topology.as_deref(),
                    &autopilot.memory.visited_rooms,
                    &autopilot.memory.explored_tiles,
                    true,
                    None,
                )
            {
                navigate_to_pos(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    unexplored,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                    autopilot,
                    now_secs,
                );
                autopilot.active_target_entity = None;
                autopilot.active_target_pos = Some(unexplored);
            }
            autopilot.last_note = format!(
                "scouting escape spot / safe room ({:.1}/10.0s)",
                autopilot.escape_scout_secs
            );
            update_stuck_detector(
                commands,
                q_existing_waypoints,
                player_pos,
                player_input,
                waypoint_queue,
                autopilot,
                now_secs,
            );
            return;
        }
    }

    if autopilot.traversing_stair.is_none()
        && steering::update_room_pair_oscillation(
            current_room.as_deref(),
            autopilot.memory.confirmed_evidences.len(),
            &mut autopilot.last_room_for_osc,
            &mut autopilot.recent_room_pair,
            &mut autopilot.room_pair_oscillations,
            &mut autopilot.room_pair_evidence_count,
        )
    {
        escape_breach_room_to_find_breach(
            commands,
            q_existing_waypoints,
            waypoint_queue,
            player_input,
            ctx.backpack_ui.as_deref(),
            autopilot,
            breach_room,
            "room-pair oscillation without new evidence; resuming cross-floor sweep",
        );
        let cur_z = player_pos.z.round() as i32;
        if let Some(stair) = autopilot
            .memory
            .known_stairs
            .values()
            .filter(|s| {
                s.pos.z.round() as i32 == cur_z
                    && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                    && s.orientation.is_some()
                    && s.stair_offset.is_some_and(|o| o != 0)
            })
            .min_by(|a, b| {
                player_pos
                    .distance(&a.pos)
                    .total_cmp(&player_pos.distance(&b.pos))
            })
            .cloned()
        {
            let stair_bits = stair.entity_bits;
            if route_via_stair(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                &stair,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            ) && autopilot.traversing_stair == Some(stair_bits)
            {
                autopilot.visited_stairs.insert(stair_bits);
            }
        }
        return;
    }

    if current_room.as_deref() != Some(breach_room.as_str()) {
        if ctx.backpack_ui.as_ref().is_some_and(|b| b.is_open) {
            player_input.cancel_backpack = true;
        }
        if let Some(anchor) = breach_anchor {
            let target_pos = if is_pos_near_stair(anchor, &autopilot.memory.known_stairs) {
                pick_breach_interior_pos(
                    anchor,
                    pathfinder,
                    ctx.room_topology.as_deref(),
                    &autopilot.memory.known_stairs,
                    &breach_room,
                )
                .unwrap_or(anchor)
            } else {
                anchor
            };
            navigate_to_room_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                target_pos,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            autopilot.last_note = format!("returning to breach room '{}'", breach_room);
            update_stuck_detector(
                commands,
                q_existing_waypoints,
                player_pos,
                player_input,
                waypoint_queue,
                autopilot,
                now_secs,
            );
        } else {
            autopilot.phase = "find_breach".to_string();
        }
        return;
    }

    autopilot.breach_gather_idle_secs += dt;
    if autopilot.memory.confirmed_evidences.len() > autopilot.last_seen_confirmed_count {
        autopilot.last_seen_confirmed_count = autopilot.memory.confirmed_evidences.len();
        autopilot.breach_gather_idle_secs = 0.0;
    } else if autopilot.memory.confirmed_evidences.len() < autopilot.last_seen_confirmed_count {
        autopilot.last_seen_confirmed_count = autopilot.memory.confirmed_evidences.len();
    }

    // If we've dwelt >= 25s since the last confirmed evidence and still have > 1 ghost
    // candidates with unvisited doors/stairs or unfailed alternate rooms remaining, resume find_breach!
    let has_unvisited_door = autopilot.memory.known_doors.values().any(|d| {
        !autopilot.visited_doors.contains(&d.entity_bits)
            && !autopilot.memory.is_blacklisted(d.entity_bits, now_secs)
    });
    let has_unvisited_stair = steering::has_unvisited_stair_for_sweep(
        autopilot.memory.known_stairs.values().map(|s| {
            (
                s.entity_bits,
                s.stair_offset,
                s.orientation.is_some(),
                autopilot.memory.is_blacklisted(s.entity_bits, now_secs),
            )
        }),
        &autopilot.visited_stairs,
    );
    let has_unfailed_alternate_room = autopilot
        .memory
        .visited_rooms
        .keys()
        .any(|n| n != &breach_room && !autopilot.failed_breach_rooms.contains(n));
    let has_unexplored_target =
        has_unvisited_door || has_unvisited_stair || has_unfailed_alternate_room;
    if steering::should_escape_breach_room(
        autopilot.breach_gather_idle_secs,
        possible.len(),
        has_unexplored_target,
    ) {
        escape_breach_room_to_find_breach(
            commands,
            q_existing_waypoints,
            waypoint_queue,
            player_input,
            ctx.backpack_ui.as_deref(),
            autopilot,
            breach_room,
            "no recent evidence and unexplored rooms/floors remain; resuming breach sweep",
        );
        return;
    }

    // Gather carried evidence tools and identify which ones still discriminate among `possible`.
    let carried = carried_gear_kinds(gear, q_gear);
    let mut discriminating: Vec<Evidence> = Evidence::all()
        .filter(|ev| {
            !autopilot.memory.confirmed_evidences.contains(ev)
                && !autopilot.memory.ruled_out_evidences.contains(ev)
                && carried.contains(&evidence_to_gear_kind(*ev))
                && is_evidence_discriminating(*ev, &possible)
        })
        .collect();

    if discriminating.is_empty() {
        discriminating = Evidence::all()
            .filter(|ev| {
                !autopilot.memory.confirmed_evidences.contains(ev)
                    && !autopilot.memory.ruled_out_evidences.contains(ev)
                    && carried.contains(&evidence_to_gear_kind(*ev))
                    && (possible.is_empty() || possible.iter().any(|g| g.evidences().contains(ev)))
            })
            .collect();
    }

    // Remove tested markers for any evidence that is already confirmed.
    autopilot
        .tested_evidences_in_breach
        .retain(|ev| discriminating.contains(ev));

    let mut untested: Vec<Evidence> = discriminating
        .iter()
        .copied()
        .filter(|ev| !autopilot.tested_evidences_in_breach.contains(ev))
        .collect();
    if untested.is_empty() && !discriminating.is_empty() {
        if has_unexplored_target && possible.len() > 1 && autopilot.breach_gather_idle_secs >= 15.0
        {
            escape_breach_room_to_find_breach(
                commands,
                q_existing_waypoints,
                waypoint_queue,
                player_input,
                ctx.backpack_ui.as_deref(),
                autopilot,
                breach_room,
                "finished tool sweep without deducing ghost; resuming breach sweep",
            );
            return;
        }
        autopilot.tested_evidences_in_breach.clear();
        untested = discriminating.clone();
    }

    let on_belt = |ev: Evidence| -> bool {
        matches!(
            find_gear_location(gear, q_gear, evidence_to_gear_kind(ev)),
            Some(GearLocation::LeftHand | GearLocation::RightHand | GearLocation::Belt(_))
        )
    };
    untested.sort_by_key(|ev| (!on_belt(*ev), evidence_priority(*ev)));

    let target_right_ev = untested
        .iter()
        .copied()
        .find(|ev| !evidence_to_gear_kind(*ev).is_light_emitter());
    // Under single-selection, test non-light sensors first with Flashlight clipped ON
    // (or OFF for SpiritBox), then switch active_slot to light-emitter evidence tools.
    let target_left_ev = if target_right_ev.is_none() {
        untested
            .iter()
            .copied()
            .find(|ev| evidence_to_gear_kind(*ev).is_light_emitter())
    } else {
        None
    };

    // Reset dwell timer if our selected targets changed.
    if autopilot.active_left_evidence != target_left_ev
        || autopilot.active_right_evidence != target_right_ev
    {
        autopilot.active_left_evidence = target_left_ev;
        autopilot.active_right_evidence = target_right_ev;
        autopilot.current_tool_dwell_secs = 0.0;
        autopilot.douse_attempt_secs = 0.0;
    }

    let need_dark = target_left_ev.is_some() || target_right_ev == Some(Evidence::SpiritBox);
    if !need_dark {
        autopilot.douse_attempt_secs = 0.0;
    }

    // 1. Cut lights if testing SpiritBox / Videocam / UVTorch / RedTorch,
    //    or if the walkie warned that room lights are interfering with dark gear.
    if need_dark || autopilot.walkie_cut_lights_hint {
        let cut_hint = autopilot.walkie_cut_lights_hint;
        let room_to_darken = if cut_hint {
            current_room.as_deref().unwrap_or(breach_room.as_str())
        } else {
            breach_room.as_str()
        };
        if cut_hint {
            autopilot.lights_cut_rooms.remove(room_to_darken);
        }

        // Ensure Flashlight is OFF so stowed belt flashlight does not pollute light level.
        if need_dark {
            let (fl_loc, fl_is_on) = match find_gear_location(gear, q_gear, GearKind::Flashlight)
            {
                Some(GearLocation::LeftHand) => {
                    let is_on = gear
                        .and_then(|g| g.resolved_active_hand())
                        .and_then(|fl_ent| q_gear.get(fl_ent).ok())
                        .and_then(|(t, _, _, _, _, _, fl)| is_gear_item_on(t, fl))
                        .unwrap_or(left_on == Some(true));
                    (steering::NeedDarkFlashlightLoc::LeftHand, is_on)
                }
                Some(GearLocation::Belt(fl_slot)) => {
                    let is_on = gear
                        .and_then(|g| g.belt[fl_slot as usize])
                        .and_then(|fl_ent| q_gear.get(fl_ent).ok())
                        .and_then(|(t, _, _, _, _, _, fl)| is_gear_item_on(t, fl))
                        == Some(true);
                    (steering::NeedDarkFlashlightLoc::Belt(fl_slot), is_on)
                }
                Some(GearLocation::Overflow) => {
                    let is_on = gear
                        .and_then(|g| g.overflow_entity())
                        .and_then(|fl_ent| q_gear.get(fl_ent).ok())
                        .and_then(|(t, _, _, _, _, _, fl)| is_gear_item_on(t, fl))
                        == Some(true);
                    (steering::NeedDarkFlashlightLoc::Overflow, is_on)
                }
                _ => (steering::NeedDarkFlashlightLoc::NotFoundOrInBackpack, false),
            };
            if !fl_is_on {
                autopilot.douse_attempt_secs = 0.0;
            }
            let active_hand_is_other_light = gear
                .and_then(|g| g.resolved_active_hand())
                .and_then(|e| q_gear.get(e).ok())
                .and_then(|(_, _, gk, _, _, _, _)| gk.copied())
                .is_some_and(|k| k.is_light_emitter() && k != GearKind::Flashlight);
            let backpack_open = ctx.backpack_ui.as_ref().is_some_and(|b| b.is_open);

            match steering::douse_action_for_need_dark(
                fl_loc,
                fl_is_on,
                active_hand_is_other_light,
                backpack_open,
                autopilot.douse_attempt_secs,
            ) {
                steering::NeedDarkDouseAction::CloseBackpack => {
                    autopilot.douse_attempt_secs += dt;
                    if ctx
                        .backpack_ui
                        .as_ref()
                        .is_some_and(|b| b.active_channel.is_none())
                    {
                        player_input.cancel_backpack = true;
                    }
                    autopilot.last_note = "closing backpack to turn off Flashlight".to_string();
                    return;
                }
                steering::NeedDarkDouseAction::UseLeftHand => {
                    autopilot.douse_attempt_secs += dt;
                    if autopilot.interact_cooldown_secs <= 0.0
                        && autopilot
                            .pace_limiter
                            .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
                    {
                        player_input.use_left_hand = true;
                        autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                    }
                    autopilot.last_note = "turning off Flashlight for dark evidence".to_string();
                    return;
                }
                steering::NeedDarkDouseAction::BeltTap(fl_slot) => {
                    autopilot.douse_attempt_secs += dt;
                    if autopilot.interact_cooldown_secs <= 0.0
                        && autopilot
                            .pace_limiter
                            .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
                    {
                        let _ = try_belt_tap(
                            fl_slot as usize,
                            ctx.backpack_ui.as_deref(),
                            false,
                            player_input,
                            autopilot,
                            0.35,
                        );
                    }
                    autopilot.last_note = "drawing Flashlight to switch OFF".to_string();
                    return;
                }
                steering::NeedDarkDouseAction::None => {}
            }
        }

        // Flip OFF any visible ON light switch inside the target room on the same floor.
        let cur_z = player_pos.z.round() as i32;
        if let Some(sw) = autopilot
            .memory
            .known_switches
            .values()
            .filter(|sw| {
                let dist = player_pos.distance_zf(&sw.pos, 6.0);
                sw.kind != "breaker"
                    && sw.pos.z.round() as i32 == cur_z
                    && sw.is_on == Some(true)
                    && steering::can_toggle_switch(
                        sw.entity_bits,
                        now_secs,
                        &autopilot.switch_toggle_cooldowns,
                    )
                    && !autopilot.memory.is_blacklisted(sw.entity_bits, now_secs)
                    && ctx
                        .room_topology
                        .as_ref()
                        .and_then(|rt| rt.room_tiles.get(&sw.pos.to_board_position()))
                        .is_some_and(|r| r == room_to_darken)
                    && dist <= 10.0
                    && (dist > 1.4 || !breaker_blocks_interact(player_pos, dist, autopilot))
            })
            .min_by(|a, b| {
                player_pos
                    .distance(&a.pos)
                    .total_cmp(&player_pos.distance(&b.pos))
            })
            .cloned()
        {
            let dist = player_pos.distance_zf(&sw.pos, 6.0);
            if dist <= 1.4 {
                if autopilot.interact_cooldown_secs <= 0.0
                    && !breaker_blocks_interact(player_pos, dist, autopilot)
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::WorldInteract, ActionUrgency::Normal)
                {
                    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
                    player_input.interact = true;
                    autopilot.interact_cooldown_secs = 0.6;
                    autopilot.switch_toggle_cooldowns.insert(
                        sw.entity_bits,
                        now_secs + steering::SWITCH_TOGGLE_COOLDOWN_SECS,
                    );
                    autopilot
                        .memory
                        .switches_turned_off_externally
                        .insert(sw.entity_bits);
                    autopilot.walkie_cut_lights_hint = false;
                    autopilot.last_note = "turning off room light switch".to_string();
                }
            } else if waypoint_queue.is_empty()
                || autopilot.active_target_entity != Some(sw.entity_bits)
            {
                navigate_to_interact(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    sw.entity,
                    sw.pos,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                );
                autopilot.active_target_entity = Some(sw.entity_bits);
                autopilot.active_target_pos = Some(sw.pos);
                autopilot.last_note = "walking to turn off room light switch".to_string();
            }
            update_stuck_detector(
                commands,
                q_existing_waypoints,
                player_pos,
                player_input,
                waypoint_queue,
                autopilot,
                now_secs,
            );
            return;
        } else if cut_hint {
            autopilot.walkie_cut_lights_hint = false;
        }
    }

    // 2. Equip target tools into Left / Right hands.
    let mut protected = Vec::new();
    if let Some(ev) = target_left_ev {
        protected.push(evidence_to_gear_kind(ev));
    } else {
        protected.push(GearKind::Flashlight);
    }
    if let Some(ev) = target_right_ev {
        protected.push(evidence_to_gear_kind(ev));
    }

    let right_ready = match target_right_ev {
        Some(ev) => {
            let kind = evidence_to_gear_kind(ev);
            if !equip_kind_into_hand(
                kind,
                gear,
                q_gear,
                &protected,
                ctx,
                player_input,
                autopilot,
            ) {
                false
            } else if right_on == Some(false) {
                if autopilot.interact_cooldown_secs <= 0.0
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
                {
                    player_input.use_right_hand = true;
                    autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                }
                false
            } else {
                true
            }
        }
        None => true,
    };

    let left_ready = match target_left_ev {
        Some(ev) => {
            let kind = evidence_to_gear_kind(ev);
            let channel_busy = !right_ready
                && ctx
                    .backpack_ui
                    .as_ref()
                    .is_some_and(|b| b.active_channel.is_some());
            if channel_busy
                || !equip_kind_into_hand(
                    kind,
                    gear,
                    q_gear,
                    &protected,
                    ctx,
                    player_input,
                    autopilot,
                )
            {
                false
            } else if right_on == Some(false) {
                if autopilot.interact_cooldown_secs <= 0.0
                    && autopilot
                        .pace_limiter
                        .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
                {
                    player_input.use_right_hand = true;
                    autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                }
                false
            } else {
                true
            }
        }
        None => {
            let active_kind = gear
                .and_then(|g| g.resolved_active_hand())
                .and_then(|e| q_gear.get(e).ok())
                .and_then(|(_, _, gk, _, _, _, _)| gk.copied());
            let flashlight_is_on = gear
                .and_then(|g| {
                    g.belt
                        .iter()
                        .copied()
                        .flatten()
                        .chain(g.overflow_entity())
                        .find(|&e| {
                            q_gear
                                .get(e)
                                .ok()
                                .and_then(|(_, _, gk, _, _, _, _)| gk.copied())
                                == Some(GearKind::Flashlight)
                        })
                })
                .and_then(|e| q_gear.get(e).ok())
                .and_then(|(t, _, _, _, _, _, fl)| is_gear_item_on(t, fl));
            if right_ready
                && flashlight_is_on.is_some_and(|is_on| {
                    steering::flashlight_toggle_step_needed(true, is_on, 1)
                })
                && autopilot.interact_cooldown_secs <= 0.0
                && autopilot
                    .pace_limiter
                    .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
            {
                if active_kind.is_some_and(|k| k.is_light_emitter() && k != GearKind::Flashlight) {
                    if let Some(GearLocation::Belt(fl_slot)) =
                        find_gear_location(gear, q_gear, GearKind::Flashlight)
                    {
                        let _ = try_belt_tap(
                            fl_slot as usize,
                            ctx.backpack_ui.as_deref(),
                            false,
                            player_input,
                            autopilot,
                            0.35,
                        );
                    }
                } else {
                    player_input.use_left_hand = true;
                    autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                }
            }
            true
        }
    };

    let breach_mem = autopilot.memory.visited_rooms.get(&breach_room);
    let breach_min_temp = breach_mem.and_then(|r| r.min_temp_c);
    let has_localized_anchor = breach_min_temp.is_some_and(|t| t < 4.0)
        && (autopilot.breach_gather_idle_secs < 22.0
            || !autopilot.memory.confirmed_evidences.is_empty());

    autopilot.patrol_hold_secs = (autopilot.patrol_hold_secs - dt).max(0.0);

    let player_on_stair = (player_pos.z - player_pos.z.round()).abs() > 0.05
        || is_pos_near_stair(player_pos, &autopilot.memory.known_stairs);
    let player_bpos = player_pos.to_board_position();

    let safe_anchor = breach_mem.and_then(|r| {
        if is_pos_near_stair(r.anchor_pos, &autopilot.memory.known_stairs) {
            pick_breach_interior_pos(
                r.anchor_pos,
                pathfinder,
                ctx.room_topology.as_deref(),
                &autopilot.memory.known_stairs,
                &breach_room,
            )
        } else {
            Some(r.anchor_pos)
        }
    });

    let coldest_sample_pos = autopilot
        .memory
        .thermal_samples
        .iter()
        .filter(|s| {
            s.room.as_deref() == Some(breach_room.as_str())
                && s.temp_c.is_finite()
                && !is_pos_near_stair(s.pos, &autopilot.memory.known_stairs)
        })
        .min_by(|a, b| a.temp_c.total_cmp(&b.temp_c))
        .map(|s| s.pos);

    let raw_core_pos = autopilot
        .memory
        .sighted_breach_pos
        .filter(|_| autopilot.memory.sighted_breach_room.as_deref() == Some(breach_room.as_str()))
        .or(coldest_sample_pos)
        .or(safe_anchor);

    let is_valid_interior_breach_tile = |pos: Position| -> bool {
        if is_pos_near_stair(pos, &autopilot.memory.known_stairs) {
            return false;
        }
        let bpos = pos.to_board_position();
        let in_interior_room = ctx.room_topology.as_deref().is_some_and(|rt| {
            rt.room_tiles.get(&bpos).map(String::as_str) == Some(breach_room.as_str())
                && steering::is_interior_room_tile(&rt.room_tiles, &bpos, &breach_room)
        });
        if !in_interior_room {
            return false;
        }
        pathfinder.is_none_or(|pf| {
            bpos.ndidx_checked(pf.board_topology.map_size)
                .and_then(|idx| pf.board_collision.0.get(idx))
                .is_some_and(|c| c.player_free)
        })
    };

    let breach_core_pos = raw_core_pos.and_then(|pos| {
        if is_valid_interior_breach_tile(pos) {
            Some(pos)
        } else {
            pick_breach_interior_pos(
                pos,
                pathfinder,
                ctx.room_topology.as_deref(),
                &autopilot.memory.known_stairs,
                &breach_room,
            )
        }
    });

    let core_target = breach_core_pos.filter(|p| {
        !steering::is_nav_tile_blacklisted(
            &autopilot.failed_nav_tiles,
            &p.to_board_position(),
            now_secs,
        )
    });
    let far_from_core = core_target.is_some_and(|p| player_pos.distance_zf(&p, 6.0) > 3.0);

    let near_interior_flat = !player_on_stair
        && !far_from_core
        && ctx.room_topology.as_deref().is_some_and(|rt| {
            (-1..=1).any(|dy| {
                (-1..=1).any(|dx| {
                    let probe = BoardPosition {
                        x: player_bpos.x + dx,
                        y: player_bpos.y + dy,
                        z: player_bpos.z,
                    };
                    let probe_pos = probe.to_position();
                    !is_pos_near_stair(probe_pos, &autopilot.memory.known_stairs)
                        && steering::is_interior_room_tile(&rt.room_tiles, &probe, &breach_room)
                        && player_pos.distance(&probe_pos) <= 1.5
                })
            })
        });

    // Hold calmly on a flat non-stair interior tile near the breach core; never walk onto stair footprints.
    if waypoint_queue.is_empty()
        && let Some(pace_pos) = if player_on_stair {
            pick_breach_interior_pos(
                player_pos,
                pathfinder,
                ctx.room_topology.as_deref(),
                &autopilot.memory.known_stairs,
                &breach_room,
            )
            .or_else(|| {
                pick_unexplored_pos_in_room(
                    player_pos,
                    vis_data,
                    pathfinder,
                    ctx.room_topology.as_deref(),
                    &autopilot.memory.explored_tiles,
                    &autopilot.memory.known_stairs,
                    &autopilot.failed_nav_tiles,
                    now_secs,
                    &breach_room,
                )
            })
            .or_else(|| {
                pick_patrol_pos_in_room(
                    player_pos,
                    vis_data,
                    pathfinder,
                    ctx.room_topology.as_deref(),
                    &autopilot.memory.known_stairs,
                    &breach_room,
                    autopilot.elapsed_secs,
                )
            })
        } else if far_from_core {
            core_target
        } else if has_localized_anchor {
            core_target
                .or(safe_anchor)
                .filter(|p| player_pos.distance(p) > 2.0)
        } else if near_interior_flat {
            if autopilot.patrol_hold_secs <= 0.0 {
                autopilot.patrol_hold_secs = 4.5;
            }
            None
        } else {
            pick_unexplored_pos_in_room(
                player_pos,
                vis_data,
                pathfinder,
                ctx.room_topology.as_deref(),
                &autopilot.memory.explored_tiles,
                &autopilot.memory.known_stairs,
                &autopilot.failed_nav_tiles,
                now_secs,
                &breach_room,
            )
            .or_else(|| {
                if autopilot.patrol_hold_secs <= 0.0 {
                    pick_patrol_pos_in_room(
                        player_pos,
                        vis_data,
                        pathfinder,
                        ctx.room_topology.as_deref(),
                        &autopilot.memory.known_stairs,
                        &breach_room,
                        autopilot.elapsed_secs,
                    )
                } else {
                    None
                }
            })
            .or_else(|| {
                if autopilot.patrol_hold_secs <= 0.0 {
                    safe_anchor.filter(|p| player_pos.distance(p) > 1.5)
                } else {
                    None
                }
            })
        }
    {
        navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            pace_pos,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = Some(pace_pos);
        autopilot.patrol_hold_secs = 4.5;
    }

    if !(left_ready && right_ready) {
        autopilot.last_note = format!(
            "equipping tools in '{}' (L={:?}, R={:?}, rem={})",
            breach_room,
            target_left_ev,
            target_right_ev,
            possible.len()
        );
        return;
    }

    autopilot.current_tool_dwell_secs += dt;

    let mut required_dwell = if target_left_ev.is_some() {
        15.0
    } else if target_right_ev == Some(Evidence::CPM500) {
        14.0
    } else if target_right_ev == Some(Evidence::FreezingTemp)
        && breach_min_temp.is_some_and(|t| t < 8.5)
    {
        18.0
    } else if matches!(
        target_right_ev,
        Some(Evidence::SpiritBox | Evidence::EVPRecording)
    ) {
        10.5
    } else {
        8.5
    };

    // If CurrentEvidenceReadings shows active clarity ramp for an active tool, hold longer!
    if let Some(readings) = ctx.evidence_readings.as_ref() {
        let now_v = ctx.time.elapsed_secs_f64();
        for ev in [target_left_ev, target_right_ev].into_iter().flatten() {
            if let Some(r) = readings.get_reading(ev)
                && r.clarity > 0.05
                && r.clarity < HIGH_CLARITY_THRESHOLD
                && ((now_v - r.last_updated_time) < 5.0 || r.clarity >= 0.20)
            {
                required_dwell = 20.0;
            }
        }
    }

    autopilot.last_note = format!(
        "testing L={:?} R={:?} in '{}' ({:.1}/{:.1}s, candidates={})",
        target_left_ev,
        target_right_ev,
        breach_room,
        autopilot.current_tool_dwell_secs,
        required_dwell,
        possible.len()
    );

    if autopilot.current_tool_dwell_secs >= required_dwell {
        let need_turn_off =
            (target_left_ev.is_some() || target_right_ev.is_some()) && right_on == Some(true);
        if need_turn_off
            && (autopilot.interact_cooldown_secs > 0.0
                || !autopilot
                    .pace_limiter
                    .can_act(ActionCategory::GearAction, ActionUrgency::Normal))
        {
            return;
        }
        if let Some(ev) = target_left_ev {
            autopilot.tested_evidences_in_breach.insert(ev);
        }
        if let Some(ev) = target_right_ev {
            autopilot.tested_evidences_in_breach.insert(ev);
        }
        if need_turn_off {
            player_input.use_right_hand = true;
            autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
        }
        autopilot.current_tool_dwell_secs = 0.0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CraftWaitAction {
    HaveFlask,
    ReadyToCraft,
    WaitingForOwnFlask,
    RetryCraft,
    MissionCraftLimitExhausted,
}

pub(crate) fn evaluate_craft_wait_state(
    has_flask: bool,
    tracker_before_click: Option<u32>,
    current_crafted_count: u32,
    can_craft: bool,
    wait_secs: f32,
) -> CraftWaitAction {
    if has_flask {
        return CraftWaitAction::HaveFlask;
    }
    if tracker_before_click.is_some_and(|b| current_crafted_count > b) && wait_secs < 4.0 {
        return CraftWaitAction::WaitingForOwnFlask;
    }
    if !can_craft {
        return CraftWaitAction::MissionCraftLimitExhausted;
    }
    if tracker_before_click.is_some() {
        if wait_secs >= 4.0 {
            return CraftWaitAction::RetryCraft;
        }
        return CraftWaitAction::WaitingForOwnFlask;
    }
    CraftWaitAction::ReadyToCraft
}

#[allow(clippy::too_many_arguments)]
fn run_win_craft_repellent(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    dt: f32,
    in_truck_now: bool,
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    ctx: &mut AutopilotContextParams,
    truck_ui: &TruckLoadoutUiParams,
    action_state: &mut AgentActionState,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    let has_usable_flask = has_usable_repellent_flask(gear, q_gear);
    if has_usable_flask {
        autopilot.memory.repellent_crafted = true;
    }
    let (current_crafted_count, can_craft) = ctx
        .q_craft_tracker
        .iter()
        .next()
        .map(|ct| (ct.crafted_count, ct.can_craft()))
        .unwrap_or((0, true));

    if !in_truck_now {
        if has_usable_flask {
            clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = None;
            autopilot.craft_tracker_before_click = None;
            autopilot.phase = "expel_ghost".to_string();
            autopilot.expel_sprayed = false;
            autopilot.expel_spray_secs = 0.0;
            autopilot.expel_post_spray_secs = 0.0;
            autopilot.expel_roar1_secs = None;
            autopilot.expel_room_wait_secs = 0.0;
            autopilot.expel_visited_stairs.clear();
            autopilot.last_expel_floor_z = None;
            autopilot.last_note = "repellent ready; heading to breach room to expel ghost".to_string();
            return;
        }
        if !can_craft {
            clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = None;
            autopilot.craft_tracker_before_click = None;
            autopilot.phase = "end_mission".to_string();
            autopilot.last_note = "mission craft limit exhausted; returning to truck".to_string();
            return;
        }
        handle_return_to_truck(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        return;
    }

    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
    player_input.movement = Vec2::ZERO;
    player_input.run = false;
    autopilot.pack_click_cooldown_secs = (autopilot.pack_click_cooldown_secs - dt).max(0.0);

    match evaluate_craft_wait_state(
        has_usable_flask,
        autopilot.craft_tracker_before_click,
        current_crafted_count,
        can_craft,
        autopilot.craft_flask_wait_secs,
    ) {
        CraftWaitAction::HaveFlask => {
            autopilot.craft_tracker_before_click = None;
            autopilot.craft_flask_wait_secs = 0.0;
            if autopilot.pack_click_cooldown_secs <= 0.0 {
                click_exit_truck_ui(truck_ui, action_state, autopilot);
                autopilot.last_note = "crafted RepellentFlask in gear; exiting truck".to_string();
            }
            return;
        }
        CraftWaitAction::WaitingForOwnFlask => {
            autopilot.craft_hold_wait_secs = (autopilot.craft_hold_wait_secs - dt).max(0.0);
            autopilot.craft_flask_wait_secs += dt;
            autopilot.last_note = format!(
                "waiting for RepellentFlask replication ({:.1}s)",
                autopilot.craft_flask_wait_secs
            );
            return;
        }
        CraftWaitAction::RetryCraft => {
            autopilot.craft_tracker_before_click = None;
            autopilot.craft_flask_wait_secs = 0.0;
            autopilot.craft_hold_wait_secs = 0.0;
        }
        CraftWaitAction::MissionCraftLimitExhausted => {
            autopilot.craft_tracker_before_click = None;
            autopilot.craft_flask_wait_secs = 0.0;
            autopilot.craft_hold_wait_secs = 0.0;
            autopilot.phase = "end_mission".to_string();
            autopilot.last_note = "mission craft limit exhausted by team".to_string();
            return;
        }
        CraftWaitAction::ReadyToCraft => {}
    }

    if autopilot.craft_hold_wait_secs > 0.0 {
        autopilot.craft_hold_wait_secs = (autopilot.craft_hold_wait_secs - dt).max(0.0);
        return;
    }
    if autopilot.pack_click_cooldown_secs > 0.0 {
        return;
    }

    // 1. Select Journal tab.
    if let Some((journal_tab_ent, journal_tab)) = truck_ui
        .q_tabs
        .iter()
        .find(|(_, tab)| tab.contents == TabContents::Journal)
        && !matches!(journal_tab.state, TabState::Selected)
    {
        if autopilot
            .pace_limiter
            .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
        {
            action_state
                .pending_button_presses
                .push((journal_tab_ent, None, true));
            autopilot.pack_click_cooldown_secs = 0.45;
            autopilot.last_note = "selecting Journal tab".to_string();
        }
        return;
    }

    let gg = ctx.q_ghost_guess.iter().next();

    // 2. Click only locally-confirmed pending evidence buttons (never re-mark teammate-unchecked/ruled-out).
    let shared_found: HashSet<Evidence> = gg
        .map(|g| g.evidences_found.iter().copied().collect())
        .unwrap_or_default();
    let mut pending_sorted = autopilot.memory.pending_journal_writeouts(&shared_found);
    pending_sorted.sort_by_key(|e| evidence_priority(*e));
    for ev in pending_sorted {
        if gg.is_some_and(|g| g.evidences_found.contains(&ev)) {
            continue;
        }
        if let Some((btn_ent, btn)) = truck_ui
            .q_ui_buttons
            .iter()
            .find(|(_, b)| b.class == TruckButtonType::Evidence(ev))
            && !btn.disabled
            && !matches!(btn.status, TruckButtonState::Pressed)
        {
            if autopilot
                .pace_limiter
                .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
            {
                action_state
                    .pending_button_presses
                    .push((btn_ent, None, false));
                autopilot.memory.mark_evidence_written_out(ev);
                autopilot.pack_click_cooldown_secs = 0.4;
                autopilot.last_note = format!("marking journal evidence '{}'", ev.name());
            }
            return;
        }
    }

    // 3. Select deduced ghost in Journal.
    let difficulty_ghosts: Vec<GhostType> = ctx
        .difficulty
        .as_ref()
        .map(|d| d.0.ghost_set().as_vec())
        .unwrap_or_default();
    let target_ghost = autopilot.memory.deduced_ghost.or_else(|| {
        deduce_possible_ghosts_with_journal(
            &difficulty_ghosts,
            &autopilot.memory.confirmed_evidences,
            &autopilot.memory.ruled_out_evidences,
            &autopilot.memory.discarded_ghosts,
        )
        .into_iter()
        .next()
    });
    if let Some(ghost) = target_ghost {
        autopilot.memory.deduced_ghost = Some(ghost);
        if !gg.is_some_and(|g| g.ghost_type == Some(ghost))
            && let Some((btn_ent, btn)) = truck_ui
                .q_ui_buttons
                .iter()
                .find(|(_, b)| b.class == TruckButtonType::Ghost(ghost))
            && !btn.disabled
            && !matches!(btn.status, TruckButtonState::Pressed)
        {
            if autopilot
                .pace_limiter
                .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
            {
                action_state
                    .pending_button_presses
                    .push((btn_ent, None, false));
                autopilot.pack_click_cooldown_secs = 0.45;
                autopilot.last_note = format!("selecting ghost '{}'", ghost.name());
            }
            return;
        }
    }

    // 4. Hold Craft Repellent button (1.3s > 1.0s hold duration).
    if let Some((craft_ent, craft_btn)) = truck_ui
        .q_ui_buttons
        .iter()
        .find(|(_, b)| matches!(b.class, TruckButtonType::CraftRepellent))
        && !craft_btn.disabled
    {
        if autopilot
            .pace_limiter
            .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
        {
            action_state
                .pending_button_presses
                .push((craft_ent, Some(1.3), false));
            autopilot.craft_tracker_before_click = Some(current_crafted_count);
            autopilot.craft_hold_wait_secs = 2.0;
            autopilot.craft_flask_wait_secs = 0.0;
            autopilot.pack_click_cooldown_secs = 0.5;
            autopilot.last_note = format!(
                "holding Craft Repellent for {:?}",
                target_ghost.map(|g| g.name())
            );
        }
    } else {
        autopilot.last_note = "waiting for Craft Repellent button to enable".to_string();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_win_expel_ghost(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    dt: f32,
    in_truck_now: bool,
    current_room: &Option<String>,
    left_on: Option<bool>,
    gear: Option<&PlayerGear>,
    q_gear: &GearItemQuery,
    q_ghosts: &Query<&'static Position, With<GhostSprite>>,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    ctx: &mut AutopilotContextParams,
    truck_ui: &TruckLoadoutUiParams,
    action_state: &mut AgentActionState,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if in_truck_now {
        autopilot.expel_room_wait_secs = 0.0;
        autopilot.expel_visited_stairs.clear();
        autopilot.last_expel_floor_z = None;
        if autopilot.memory.ghost_expelled {
            autopilot.phase = "end_mission".to_string();
            return;
        }
        click_exit_truck_ui(truck_ui, action_state, autopilot);
        autopilot.last_note = "exiting truck to expel ghost".to_string();
        return;
    }

    let can_craft = ctx
        .q_craft_tracker
        .iter()
        .next()
        .is_none_or(|ct| ct.can_craft());
    let has_usable_flask = has_usable_repellent_flask(gear, q_gear);

    // Check fair expulsion signals after spraying has started.
    if autopilot.expel_sprayed {
        let spray_window_secs =
            (autopilot.expel_spray_secs + autopilot.expel_post_spray_secs + 2.0) as f64;
        let recent_entries = ctx.audio_log.entries.iter().filter(|e| {
            e.timestamp_secs > autopilot.repellent_exhaust_after_secs
                && now_secs - e.timestamp_secs <= spray_window_secs
        });

        let mut expelled_now = false;
        let mut need_refill = false;

        for ev in recent_entries {
            if ev.source == "walkie"
                && (ev.detail.contains("GhostExpelledPlayerLingers")
                    || ev.detail.contains("GhostExpelledPlayerMissed"))
            {
                expelled_now = true;
            } else if ev.source == "walkie"
                && ev.detail.contains("RepellentExhaustedGhostPresentCorrectType")
            {
                need_refill = true;
            } else if ev.volume.is_some_and(|v| v >= 1.5)
                && ev.detail.contains("ghost-roar-4.ogg")
            {
                expelled_now = true;
            } else if ev.volume.is_some_and(|v| v >= 1.5)
                && ev.detail.contains("ghost-roar-1.ogg")
                && autopilot.expel_roar1_secs.is_none()
            {
                autopilot.expel_roar1_secs = Some(autopilot.elapsed_secs);
            }
        }

        if let Some(t1) = autopilot.expel_roar1_secs
            && autopilot.elapsed_secs - t1 >= 4.5
        {
            expelled_now = true;
        }

        if expelled_now {
            stop_and_clear_waypoints(
                commands,
                q_existing_waypoints,
                waypoint_queue,
                player_input,
                autopilot,
            );
            autopilot.active_target_entity = None;
            autopilot.active_target_pos = None;
            autopilot.memory.ghost_expelled = true;
            autopilot.phase = "end_mission".to_string();
            autopilot.last_note = "ghost expelled; returning to truck to end mission".to_string();
            return;
        }

        if need_refill {
            autopilot.expel_sprayed = false;
            autopilot.expel_spray_secs = 0.0;
            autopilot.expel_post_spray_secs = 0.0;
            autopilot.expel_roar1_secs = None;
            autopilot.expel_room_wait_secs = 0.0;
            autopilot.expel_visited_stairs.clear();
            autopilot.last_expel_floor_z = None;
            autopilot.repellent_exhaust_after_secs = now_secs;
            autopilot.craft_hold_wait_secs = 0.0;
            autopilot.craft_flask_wait_secs = 0.0;
            autopilot.craft_tracker_before_click = None;
            if can_craft {
                autopilot.phase = "craft_repellent".to_string();
                autopilot.last_note = "repellent exhausted; returning to truck to refill".to_string();
            } else {
                autopilot.phase = "end_mission".to_string();
                autopilot.last_note =
                    "repellent exhausted and craft limit reached; ending mission".to_string();
            }
            return;
        }
    } else if !has_usable_flask {
        autopilot.expel_sprayed = false;
        autopilot.expel_spray_secs = 0.0;
        autopilot.expel_post_spray_secs = 0.0;
        autopilot.expel_roar1_secs = None;
        autopilot.expel_room_wait_secs = 0.0;
        autopilot.expel_visited_stairs.clear();
        autopilot.last_expel_floor_z = None;
        autopilot.repellent_exhaust_after_secs = now_secs;
        autopilot.craft_hold_wait_secs = 0.0;
        autopilot.craft_flask_wait_secs = 0.0;
        autopilot.craft_tracker_before_click = None;
        if can_craft {
            autopilot.phase = "craft_repellent".to_string();
            autopilot.last_note = "no usable repellent flask; returning to truck to craft".to_string();
        } else {
            autopilot.phase = "end_mission".to_string();
            autopilot.last_note =
                "no usable repellent flask and craft limit reached; ending mission".to_string();
        }
        return;
    }

    // Equip RepellentFlask in right hand (from belt or backpack).
    if !equip_kind_into_hand(
        GearKind::RepellentFlask,
        gear,
        q_gear,
        &[GearKind::RepellentFlask],
        ctx,
        player_input,
        autopilot,
    ) {
        autopilot.last_note = "equipping RepellentFlask into right hand".to_string();
        return;
    }

    let ambient = thermal::estimate_ambient_temp(&autopilot.memory.thermal_samples);
    if autopilot.memory.breach_room.is_none() {
        if autopilot.memory.deduced_ghost.is_none() {
            autopilot.phase = "find_breach".to_string();
            return;
        }
        let seeded = autopilot
            .memory
            .sighted_breach_room
            .clone()
            .or_else(|| {
                autopilot
                    .memory
                    .visited_rooms
                    .values()
                    .max_by(|a, b| {
                        score_breach_room(
                            a,
                            ambient,
                            autopilot.memory.sighted_breach_room.as_deref(),
                            autopilot.radio_reported_breach_room.as_deref(),
                        )
                        .total_cmp(&score_breach_room(
                            b,
                            ambient,
                            autopilot.memory.sighted_breach_room.as_deref(),
                            autopilot.radio_reported_breach_room.as_deref(),
                        ))
                    })
                    .map(|r| r.name.clone())
            });
        autopilot.memory.breach_room = seeded;
    }
    let breach_room = autopilot.memory.breach_room.clone();

    let cur_z = player_pos.z.round() as i32;
    if autopilot.last_expel_floor_z != Some(cur_z) {
        autopilot.last_expel_floor_z = Some(cur_z);
        autopilot.expel_room_wait_secs = 0.0;
    }

    let visible_ghost_pos = vis_data.and_then(|vis| {
        let map_size = vis.visibility_field.dim();
        q_ghosts
            .iter()
            .filter(|gpos| {
                gpos.z.round() as i32 == cur_z
                    && player_pos.distance_zf(gpos, 6.0) <= 8.0
                    && gpos
                        .to_board_position()
                        .ndidx_checked(map_size)
                        .and_then(|idx| vis.visibility_field.get(idx).copied())
                        .unwrap_or(0.0)
                        > 0.0
            })
            .copied()
            .min_by(|a, b| player_pos.distance(a).total_cmp(&player_pos.distance(b)))
    });
    let ghost_visible_in_los = visible_ghost_pos.is_some();

    let mut live_emf: Option<f32> = None;
    let mut any_glitching = false;
    if let Some(gear) = gear {
        let active = gear.resolved_active_hand();
        for slot in active
            .into_iter()
            .chain(gear.belt.iter().copied().flatten().filter(|&e| Some(e) != active))
        {
            if let Ok((toggle, elec, gk, _, st, _, fl)) = q_gear.get(slot) {
                if elec.is_some_and(|e| e.glitch_timer > 0.0 || e.glitch_intensity > 0.1) {
                    any_glitching = true;
                }
                if is_gear_item_on(toggle, fl) != Some(false)
                    && let Some(st) = st
                    && gk == Some(&GearKind::EMFMeter)
                    && let Some(e) = crate::autopilot::memory::parse_emf_level(&st.0)
                {
                    live_emf = Some(live_emf.map_or(e, |cur| cur.max(e)));
                }
            }
        }
    }
    let recent_glitch = any_glitching || (now_secs - autopilot.last_glitch_secs <= 3.0);
    let recent_ghost_audio = ctx.audio_log.entries.iter().any(|e| {
        e.timestamp_secs > autopilot.repellent_exhaust_after_secs
            && now_secs - e.timestamp_secs <= 5.0
            && (e.detail.contains("ghost-roar") || e.detail.contains("ghost-effect"))
            && e.volume.is_none_or(|v| v >= 0.4)
    });
    let ghost_presence_detected = ghost_visible_in_los
        || recent_glitch
        || recent_ghost_audio
        || live_emf.is_some_and(|e| e >= 3.0);

    if let Some(ref br) = breach_room
        && current_room.as_deref() != Some(br.as_str())
        && !autopilot.expel_sprayed
        && !ghost_presence_detected
        && autopilot.expel_visited_stairs.is_empty()
        && autopilot.expel_room_wait_secs < 15.0
    {
        if let Some(anchor) = autopilot
            .memory
            .visited_rooms
            .get(br)
            .map(|r| r.anchor_pos)
            .or_else(|| {
                autopilot
                    .memory
                    .sighted_breach_pos
                    .filter(|_| autopilot.memory.sighted_breach_room.as_deref() == Some(br.as_str()))
            })
        {
            navigate_to_room_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                anchor,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
            autopilot.last_note = format!("heading to '{}' with RepellentFlask", br);
            update_stuck_detector(
                commands,
                q_existing_waypoints,
                player_pos,
                player_input,
                waypoint_queue,
                autopilot,
                now_secs,
            );
        }
        return;
    }

    // Inside breach_room: keep Flashlight OFF to avoid provoking hunts / false glitch flee.
    if left_on == Some(true)
        && autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
    {
        player_input.use_left_hand = true;
        autopilot.interact_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
        return;
    }

    if !autopilot.expel_sprayed {
        autopilot.expel_room_wait_secs += dt;
    }

    // Close distance on a directly sighted ghost while spraying / baiting, or actively
    // patrol rooms and floors using `expel_visited_stairs` once 15s wait expires (or if no breach_room is known yet).
    if let Some(gpos) = visible_ghost_pos
        && player_pos.distance_zf(&gpos, 6.0) > 3.0
    {
        if waypoint_queue.is_empty()
            || autopilot
                .active_target_pos
                .is_none_or(|tp| tp.distance(&gpos) > 1.5)
        {
            navigate_to_room_pos(
                commands,
                q_existing_waypoints,
                player_entity,
                player_pos,
                gpos,
                player_input,
                waypoint_queue,
                vis_data,
                pathfinder,
                autopilot,
                now_secs,
            );
        }
        update_stuck_detector(
            commands,
            q_existing_waypoints,
            player_pos,
            player_input,
            waypoint_queue,
            autopilot,
            now_secs,
        );
    } else if !autopilot.expel_sprayed
        && !ghost_presence_detected
        && (breach_room.is_none()
            || autopilot.expel_room_wait_secs >= 15.0
            || !autopilot.expel_visited_stairs.is_empty())
    {
        if autopilot.traversing_stair.is_some() && !waypoint_queue.is_empty() {
            // Let active stair traversal complete before issuing new patrol waypoints.
        } else if waypoint_queue.is_empty() {
            let unused_stair = if autopilot.expel_room_wait_secs >= 15.0 {
                autopilot
                    .memory
                    .known_stairs
                    .values()
                    .filter(|s| {
                        s.pos.z.round() as i32 == cur_z
                            && !autopilot.expel_visited_stairs.contains(&s.entity_bits)
                            && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                            && s.orientation.is_some()
                            && s.stair_offset.is_some_and(|o| o != 0)
                    })
                    .min_by(|a, b| {
                        player_pos
                            .distance(&a.pos)
                            .total_cmp(&player_pos.distance(&b.pos))
                    })
                    .cloned()
            } else {
                None
            };

            if let Some(stair) = unused_stair {
                let stair_bits = stair.entity_bits;
                if route_via_stair(
                    commands,
                    q_existing_waypoints,
                    player_entity,
                    player_pos,
                    &stair,
                    player_input,
                    waypoint_queue,
                    vis_data,
                    pathfinder,
                    autopilot,
                    now_secs,
                ) && autopilot.traversing_stair == Some(stair_bits)
                {
                    autopilot.expel_visited_stairs.insert(stair_bits);
                }
            } else {
                let has_any_stair_on_floor = autopilot.memory.known_stairs.values().any(|s| {
                    s.pos.z.round() as i32 == cur_z
                        && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                        && s.orientation.is_some()
                        && s.stair_offset.is_some_and(|o| o != 0)
                });
                let mut floor_rooms: Vec<_> = autopilot
                    .memory
                    .visited_rooms
                    .values()
                    .filter(|r| {
                        r.anchor_pos.z.round() as i32 == cur_z
                            && Some(r.name.as_str()) != current_room.as_deref()
                    })
                    .cloned()
                    .collect();
                floor_rooms.sort_by(|a, b| {
                    score_breach_room(
                        b,
                        ambient,
                        autopilot.memory.sighted_breach_room.as_deref(),
                        autopilot.radio_reported_breach_room.as_deref(),
                    )
                    .total_cmp(&score_breach_room(
                        a,
                        ambient,
                        autopilot.memory.sighted_breach_room.as_deref(),
                        autopilot.radio_reported_breach_room.as_deref(),
                    ))
                });

                if autopilot.expel_room_wait_secs >= 15.0 && has_any_stair_on_floor {
                    autopilot.expel_visited_stairs.clear();
                    if let Some(stair) = autopilot
                        .memory
                        .known_stairs
                        .values()
                        .filter(|s| {
                            s.pos.z.round() as i32 == cur_z
                                && !autopilot.memory.is_blacklisted(s.entity_bits, now_secs)
                                && s.orientation.is_some()
                                && s.stair_offset.is_some_and(|o| o != 0)
                        })
                        .min_by(|a, b| {
                            player_pos
                                .distance(&a.pos)
                                .total_cmp(&player_pos.distance(&b.pos))
                        })
                        .cloned()
                    {
                        let stair_bits = stair.entity_bits;
                        if route_via_stair(
                            commands,
                            q_existing_waypoints,
                            player_entity,
                            player_pos,
                            &stair,
                            player_input,
                            waypoint_queue,
                            vis_data,
                            pathfinder,
                            autopilot,
                            now_secs,
                        ) && autopilot.traversing_stair == Some(stair_bits)
                        {
                            autopilot.expel_visited_stairs.insert(stair_bits);
                        }
                    }
                } else if !floor_rooms.is_empty() {
                    let idx =
                        ((autopilot.elapsed_secs.max(0.0) / 6.0) as usize) % floor_rooms.len();
                    let lead_room = &floor_rooms[idx];
                    navigate_to_room_pos(
                        commands,
                        q_existing_waypoints,
                        player_entity,
                        player_pos,
                        lead_room.anchor_pos,
                        player_input,
                        waypoint_queue,
                        vis_data,
                        pathfinder,
                        autopilot,
                        now_secs,
                    );
                    autopilot.last_note = format!(
                        "hunting ghost in '{}' on z={} ({:.1}s)",
                        lead_room.name, cur_z, autopilot.expel_room_wait_secs
                    );
                } else {
                    explore_current_floor_for_stairs(
                        commands,
                        q_existing_waypoints,
                        player_entity,
                        player_pos,
                        player_input,
                        waypoint_queue,
                        vis_data,
                        pathfinder,
                        autopilot,
                        now_secs,
                    );
                }
            }
        }
        update_stuck_detector(
            commands,
            q_existing_waypoints,
            player_pos,
            player_input,
            waypoint_queue,
            autopilot,
            now_secs,
        );
    } else if waypoint_queue.is_empty()
        && let Some(ref br) = breach_room
        && let Some(pace_pos) = pick_unexplored_pos_in_room(
            player_pos,
            vis_data,
            pathfinder,
            ctx.room_topology.as_deref(),
            &autopilot.memory.explored_tiles,
            &autopilot.memory.known_stairs,
            &autopilot.failed_nav_tiles,
            now_secs,
            br,
        )
        .or_else(|| {
            pick_patrol_pos_in_room(
                player_pos,
                vis_data,
                pathfinder,
                ctx.room_topology.as_deref(),
                &autopilot.memory.known_stairs,
                br,
                autopilot.elapsed_secs,
            )
        })
        .or_else(|| {
            autopilot
                .memory
                .visited_rooms
                .get(br)
                .map(|r| r.anchor_pos)
                .filter(|p| {
                    player_pos.distance(p) > 1.2
                        && !is_pos_near_stair(*p, &autopilot.memory.known_stairs)
                })
        })
    {
        navigate_to_pos(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            pace_pos,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        autopilot.active_target_entity = None;
        autopilot.active_target_pos = Some(pace_pos);
    }

    let breach_label = breach_room
        .as_deref()
        .or(current_room.as_deref())
        .unwrap_or("house");

    let rh_status = gear
        .and_then(|g| g.resolved_active_hand())
        .and_then(|e| q_gear.get(e).ok())
        .and_then(|(_, _, _, _, st, _, _)| st.map(|s| s.0.to_ascii_lowercase()))
        .unwrap_or_default();

    if rh_status.contains("emptying") {
        autopilot.expel_sprayed = true;
        autopilot.expel_room_wait_secs = 0.0;
        autopilot.expel_spray_secs += dt;
        autopilot.last_note = format!(
            "spraying RepellentFlask in '{}' ({:.1}s)",
            breach_label, autopilot.expel_spray_secs
        );
    } else if rh_status.contains("flask empty") {
        if autopilot.expel_sprayed {
            autopilot.expel_post_spray_secs += dt;
            autopilot.last_note = format!(
                "flask emptied in '{}'; awaiting expulsion confirmation ({:.1}s)",
                breach_label, autopilot.expel_post_spray_secs
            );
            if autopilot.expel_post_spray_secs >= 18.0 {
                autopilot.expel_sprayed = false;
                autopilot.expel_spray_secs = 0.0;
                autopilot.expel_post_spray_secs = 0.0;
                autopilot.expel_roar1_secs = None;
                autopilot.expel_room_wait_secs = 0.0;
                autopilot.repellent_exhaust_after_secs = now_secs;
                autopilot.craft_hold_wait_secs = 0.0;
                autopilot.craft_flask_wait_secs = 0.0;
                autopilot.craft_tracker_before_click = None;
                if can_craft {
                    autopilot.phase = "craft_repellent".to_string();
                    autopilot.last_note =
                        "no expulsion after flask empty; returning to truck".to_string();
                } else {
                    autopilot.phase = "end_mission".to_string();
                    autopilot.last_note =
                        "no expulsion and craft limit reached; ending mission".to_string();
                }
            }
        } else {
            autopilot.expel_room_wait_secs = 0.0;
            autopilot.repellent_exhaust_after_secs = now_secs;
            if can_craft {
                autopilot.phase = "craft_repellent".to_string();
                autopilot.last_note = "held flask empty; returning to truck to craft".to_string();
            } else {
                autopilot.phase = "end_mission".to_string();
                autopilot.last_note =
                    "held flask empty and craft limit reached; ending mission".to_string();
            }
        }
    } else if !autopilot.expel_sprayed
        && !steering::should_activate_repellent(
            ghost_presence_detected,
            autopilot.expel_room_wait_secs,
        )
    {
        autopilot.last_note = format!(
            "holding repellent fire in '{}' waiting for ghost presence ({:.1}s)",
            current_room.as_deref().unwrap_or(breach_label),
            autopilot.expel_room_wait_secs
        );
    } else if !autopilot.expel_sprayed
        && autopilot.interact_cooldown_secs <= 0.0
        && autopilot
            .pace_limiter
            .can_act(ActionCategory::GearAction, ActionUrgency::Normal)
    {
        autopilot.expel_sprayed = true;
        autopilot.expel_room_wait_secs = 0.0;
        player_input.use_right_hand = true;
        autopilot.interact_cooldown_secs = 0.5;
        autopilot.last_note = format!(
            "activating RepellentFlask in '{}'",
            current_room.as_deref().unwrap_or(breach_label)
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn run_win_end_mission(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    player_entity: Entity,
    player_pos: Position,
    dt: f32,
    in_truck_now: bool,
    player_input: &mut PlayerInput,
    waypoint_queue: &mut WaypointQueue,
    vis_data: Option<&VisibilityData>,
    pathfinder: Option<&Pathfinder>,
    ctx: &AutopilotContextParams,
    truck_ui: &TruckLoadoutUiParams,
    action_state: &mut AgentActionState,
    autopilot: &mut AutopilotState,
    now_secs: f64,
) {
    if !in_truck_now {
        if ctx.backpack_ui.as_ref().is_some_and(|b| b.is_open) {
            player_input.cancel_backpack = true;
        }
        handle_return_to_truck(
            commands,
            q_existing_waypoints,
            player_entity,
            player_pos,
            player_input,
            waypoint_queue,
            vis_data,
            pathfinder,
            autopilot,
            now_secs,
        );
        return;
    }

    clear_waypoints(commands, q_existing_waypoints, waypoint_queue);
    player_input.movement = Vec2::ZERO;
    player_input.run = false;
    autopilot.pack_click_cooldown_secs = (autopilot.pack_click_cooldown_secs - dt).max(0.0);

    if ctx
        .q_ui_texts
        .iter()
        .any(|t| t.0.contains("CLEAR") && t.0.contains("BASELINE"))
    {
        autopilot.memory.ghost_expelled = true;
    }

    if autopilot.end_mission_hold_wait_secs > 0.0 {
        autopilot.end_mission_hold_wait_secs = (autopilot.end_mission_hold_wait_secs - dt).max(0.0);
        return;
    }

    if autopilot.pack_click_cooldown_secs > 0.0 {
        return;
    }

    let can_end = ctx.mission_end_req.as_ref().is_none_or(|r| r.0);
    if can_end
        && let Some((end_ent, end_btn)) = truck_ui
            .q_ui_buttons
            .iter()
            .find(|(_, b)| matches!(b.class, TruckButtonType::EndMission))
        && !end_btn.disabled
    {
        if autopilot
            .pace_limiter
            .can_act(ActionCategory::UiClick, ActionUrgency::Normal)
        {
            action_state
                .pending_button_presses
                .push((end_ent, Some(1.3), false));
            autopilot.pack_click_cooldown_secs = 0.5;
            autopilot.end_mission_hold_wait_secs = 2.5;
            autopilot.last_note = "holding End Mission".to_string();
        }
    } else {
        autopilot.last_note = "waiting for End Mission button to enable".to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stair_entry_exit_matches_adjust_elevation_conventions() {
        let pos = Position::new_i64(24, 23, 0);

        let (entry, exit) = stair_entry_exit(pos, 1, Orientation::XAxis).unwrap();
        assert_eq!((entry.x, entry.y, entry.z), (24.0, 21.0, 0.0));
        assert_eq!((exit.x, exit.y, exit.z), (24.0, 25.0, 1.0));

        let (entry, exit) = stair_entry_exit(pos, 1, Orientation::YAxis).unwrap();
        assert_eq!((entry.x, entry.y, entry.z), (26.0, 23.0, 0.0));
        assert_eq!((exit.x, exit.y, exit.z), (22.0, 23.0, 1.0));

        let top = Position::new_i64(23, 23, 1);
        let (entry, exit) = stair_entry_exit(top, -1, Orientation::XAxis).unwrap();
        assert_eq!((entry.x, entry.y, entry.z), (23.0, 24.0, 1.0));
        assert_eq!((exit.x, exit.y, exit.z), (23.0, 20.0, 0.0));

        let (entry, exit) = stair_entry_exit(top, -1, Orientation::YAxis).unwrap();
        assert_eq!((entry.x, entry.y, entry.z), (22.0, 23.0, 1.0));
        assert_eq!((exit.x, exit.y, exit.z), (26.0, 23.0, 0.0));

        assert!(stair_entry_exit(pos, 0, Orientation::XAxis).is_none());
        assert!(stair_entry_exit(pos, 1, Orientation::None).is_none());
    }

    #[test]
    fn craft_wait_state_ignores_teammate_craft_and_retries_cleanly() {
        // Teammate already crafted -> bot is still ReadyToCraft.
        assert_eq!(
            evaluate_craft_wait_state(false, None, 1, true, 0.0),
            CraftWaitAction::ReadyToCraft
        );

        // Bot clicked craft (before=1), count incremented to 2, wait_secs=1.0 -> WaitingForOwnFlask.
        assert_eq!(
            evaluate_craft_wait_state(false, Some(1), 2, true, 1.0),
            CraftWaitAction::WaitingForOwnFlask
        );

        // Even if can_craft became false on our own craft, wait up to 4.0s for flask replication.
        assert_eq!(
            evaluate_craft_wait_state(false, Some(1), 2, false, 1.0),
            CraftWaitAction::WaitingForOwnFlask
        );

        // Count incremented by teammate during wait window (wait_secs=4.5, !has_flask, can_craft) -> RetryCraft.
        assert_eq!(
            evaluate_craft_wait_state(false, Some(1), 2, true, 4.5),
            CraftWaitAction::RetryCraft
        );

        // Team exhausted max crafts (!can_craft, !has_flask) -> MissionCraftLimitExhausted.
        assert_eq!(
            evaluate_craft_wait_state(false, None, 3, false, 0.0),
            CraftWaitAction::MissionCraftLimitExhausted
        );
        assert_eq!(
            evaluate_craft_wait_state(false, Some(1), 2, false, 4.5),
            CraftWaitAction::MissionCraftLimitExhausted
        );

        // Flask arrives in belt or backpack -> HaveFlask.
        assert_eq!(
            evaluate_craft_wait_state(true, Some(1), 2, false, 1.0),
            CraftWaitAction::HaveFlask
        );
    }
}
