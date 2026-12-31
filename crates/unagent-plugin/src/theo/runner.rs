//! Bevy runtime adapter & single-owner skill executor for Theo v3.

use std::collections::{HashMap, HashSet};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use unagent_core::AutopilotGoal;
use unbehavior_core::behavior::{Behavior, Interactive};
use unbehavior_core::components::{Door, Light, Stairs};
use unbehavior_core::state::TileState;
use unboard_core::components::spawning::VanEntryPoint;
use unboard_core::resources::{
    board_topology::{BoardCollisionField, BoardTopology},
    roomdb::RoomTopology,
    visibility_data::VisibilityData,
};
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::components::{
    core::{Battery, DockedInVan, Electronic, StatusText},
    deployedgear::DeployedGear,
    playergear::{BELT_SLOT_COUNT, PlayerGear},
};
use ungear_core::difficulty_ext::DifficultyGearExt;
use ungear_core::messages::{BackpackSwapTarget, RequestRummageAudio};
use ungear_core::resources::backpack::{BackpackUiState, InventoryChannel, RUMMAGE_CHANNEL_SECS};
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::{
    flashlight::{Flashlight, FlashlightStatus},
    repellentflask::RepellentFlask,
};
use unghost_core::components::logic::{
    ghost_breach::GhostBreach,
    ghost_sprite::{GhostBehaviorDynamics, GhostSprite},
};
use unghost_core::difficulty_ext::DifficultyGhostExt;
use uninput_core::{components::PlayerInput, states::InGameUiState};
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::messages::RequestJournalEvidenceToggle;
use uninvestigation_core::resources::current_evidence_readings::{
    CurrentEvidenceReadings, HIGH_CLARITY_THRESHOLD,
};
use unlight_core::resources::light_grid::LightGrid;
use unmission_core::resources::MissionEndRequested;
use unmission_core::types::SimulationState;
use unplayer_core::components::{Hiding, MainPlayer, PlayerSpectating, PlayerSprite};
use unreplicon_core::components::MissionGoalEntity;
use unreplicon_core::repellent_tracker::RepellentCraftTracker;
use unreplicon_core::resources::LocalPlayer;
use unspatial_core::{
    boardposition::BoardPosition, direction::Direction, orientation::Orientation,
    position::Position,
};
use unsquadradio_core::{
    ClientRadioMessage, RadioCallout, ServerRadioBroadcast, sanitize_radio_text,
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
use unwalkie_core::resources::WalkiePlay;

use crate::actions::AgentActionState;
use crate::autopilot::memory::{
    KnownObject, RoomMemory, detect_recorder_evp, detect_spirit_box_evp, parse_emf_level,
    parse_geiger_cpm, parse_temperature_c, sample_local_lux,
};
use crate::autopilot::pacing::{ActionUrgency, HumanPaceLimiter};
use crate::autopilot::survival::{
    HIDE_MAX_DURATION_SECS, HIDE_QUIET_CLEAR_SECS, is_van_recovery_complete, path_crosses_breach,
};
use crate::autopilot::{AutopilotState, is_player_incapacitated};
use crate::http_bridge::AgentCommandQueues;
use crate::perception::{RecentAudioLog, classify_behavior_kind};
use crate::theo::belief::{JournalBelief, ToolStageStatus, WorldBelief};
use crate::theo::blueprint::{ArchitecturalBlueprint, StaticDoorSpec, StaticStairSpec};
use crate::theo::dribbling::{DribbleInput, choose_dribble_step};
use crate::theo::navigator::{NavStatus, NavTarget, TheoNavigator};
use crate::theo::planner::{
    DEFAULT_MAX_ROAMS, HuntTriage, OpportunisticIntent, PlannerSnapshot, Priority, RoamPurpose,
    SkillRequest, VanRecoveryReason, decide_next_plan,
};
use crate::theo::staging::{
    compute_stage_drop_tile, pick_dark_room_for_spirit_box, plan_next_stage_tool,
    should_drop_after_staging, staging_dwell_secs,
};

const KIT_PRIORITY: &[GearKind] = &[
    GearKind::Thermometer,
    GearKind::EMFMeter,
    GearKind::UVTorch,
    GearKind::Flashlight,
    GearKind::SageBundle,
    GearKind::GeigerCounter,
    GearKind::RedTorch,
    GearKind::Videocam,
    GearKind::Recorder,
    GearKind::SpiritBox,
];

const SCAN_TOOL_ORDER: &[GearKind] = &[
    GearKind::Thermometer,
    GearKind::Videocam,
    GearKind::UVTorch,
    GearKind::RedTorch,
    GearKind::SpiritBox,
    GearKind::Recorder,
    GearKind::EMFMeter,
    GearKind::GeigerCounter,
];

const RADIO_COOLDOWN_SECS: f64 = 7.0;
const RADIO_URGENT_COOLDOWN_SECS: f64 = 2.0;

/// Returns `true` for skills that must run outside the Van/Truck UI.
pub(crate) fn should_exit_truck_for_skill(skill: &SkillRequest) -> bool {
    matches!(
        skill,
        SkillRequest::ExecuteRoam { .. }
            | SkillRequest::StageTool { .. }
            | SkillRequest::ObserveBreach { .. }
            | SkillRequest::LocateAndMoveHauntedObjects { .. }
            | SkillRequest::ScanGhostEvidence { .. }
            | SkillRequest::BaitAndExpel { .. }
    )
}

/// Pure guard preventing 15 Hz roam-counter churn when every target room is blocked.
pub(crate) fn should_complete_roam(reached_any_room: bool) -> bool {
    reached_any_room
}

/// Smoothly rotates unit vector `current` toward `target` at up to `max_turn_rate_rad_s`.
/// Prevents abrupt 8-direction aim snapping while avoiding wrap-around jumps across `-PI/+PI`.
pub(crate) fn smooth_aim_unit(
    current: Vec2,
    target: Vec2,
    dt_secs: f32,
    max_turn_rate_rad_s: f32,
) -> Vec2 {
    let tgt = target.normalize_or_zero();
    if tgt.length_squared() <= 1e-6 {
        return current.normalize_or_zero();
    }
    let cur = current.normalize_or_zero();
    if cur.length_squared() <= 1e-6 {
        return tgt;
    }
    let dot = cur.dot(tgt).clamp(-1.0, 1.0);
    let cross = cur.perp_dot(tgt);
    let delta = cross.atan2(dot);
    let max_step = (max_turn_rate_rad_s * dt_secs.max(0.0)).max(0.0);
    if delta.abs() <= max_step {
        tgt
    } else {
        let step = delta.clamp(-max_step, max_step);
        let (s, c) = step.sin_cos();
        Vec2::new(cur.x * c - cur.y * s, cur.x * s + cur.y * c).normalize_or_zero()
    }
}

/// Pure guard ensuring `douse_all_lights` never toggles OFF an active exempted scan tool.
pub(crate) fn douse_should_toggle_active(
    active_kind: Option<GearKind>,
    active_is_on: bool,
    exempt_kind: Option<GearKind>,
) -> bool {
    if !active_is_on {
        return false;
    }
    match exempt_kind {
        // During a hunt (exempt_kind == None), douse any active electronic item to cut EMI too.
        None => true,
        // During darkroom tool scanning, only douse light emitters — keep passive sensors
        // (Thermometer, Recorder, EMFMeter, GeigerCounter) running so they settle & capture!
        Some(exempt) => {
            active_kind != Some(exempt) && active_kind.is_some_and(|k| k.is_light_emitter())
        }
    }
}

/// Hard timeout (seconds) for a single `stage_<tool>` attempt once inside the target room.
pub(crate) const STAGE_ATTEMPT_TIMEOUT_SECS: f32 = 20.0;
/// Travel grace cap (seconds) while walking to `target_room` before entering.
pub(crate) const STAGE_TRAVEL_TIMEOUT_SECS: f32 = 60.0;
/// Maximum seconds to remain in `survive_hunt` while safely inside the Truck.
pub(crate) const MAX_TRUCK_HUNT_HOLD_SECS: f32 = 35.0;
/// Quiet duration (seconds) inside the Truck with no glitch/damage before clearing hunt state.
pub(crate) const TRUCK_HUNT_QUIET_CLEAR_SECS: f64 = 4.0;
/// Minimum continuous clear duration (seconds) before releasing a latched hunt-evasion
/// state so Theo commits to fleeing and never whipsaws back on brief signal flickers.
pub(crate) const HUNT_CLEAR_HOLD_SECS: f32 = 4.0;

/// Ideal standoff distance range (tiles) for kiting and spraying a hunting ghost in `BaitAndExpel`.
pub(crate) const BAIT_IDEAL_MIN_DIST: f32 = 2.5;
pub(crate) const BAIT_IDEAL_MAX_DIST: f32 = 4.0;

/// Dwell window (seconds) per tool during fair round-robin `exec_scan_evidence`.
pub(crate) const SCAN_TOOL_DWELL_SECS: f32 = 10.0;

/// Returns `true` when `tool` is one of the 4 passive sensors (`EMFMeter`, `Recorder`,
/// `SpiritBox`, `GeigerCounter`) AND the breach is known (sighted/confirmed or post-roam),
/// so they are dropped ON near the breach while `Thermometer` + `Videocam` stay carried.
pub(crate) fn should_drop_staged_tool_now(
    tool: GearKind,
    has_known_breach_in_room: bool,
    roams_completed: u32,
) -> bool {
    should_drop_after_staging(tool) && (has_known_breach_in_room || roams_completed >= 1)
}

/// Returns the visually sighted or teammate-reported breach room from `WorldBelief`, if any.
/// Priority: sustained LoS `sighted_breach_room` > teammate `radio_breach_room`.
/// Note: roaming-ghost evidence (e.g. `EMF Level 5` in a hallway) does NOT lock a room as the
/// breach — only visual LoS of the breach or an explicit radio callout locks it.
pub(crate) fn confirmed_or_sighted_breach_room(belief: &WorldBelief) -> Option<String> {
    if let Some((room, _, _)) = &belief.sighted_breach_room {
        return Some(room.clone());
    }
    if let Some(room) = &belief.radio.radio_breach_room {
        return Some(room.clone());
    }
    None
}

/// Returns `true` once `room` has been visually sighted or confirmed via teammate breach radio.
/// A confirmed/sighted breach must NEVER be demoted into `failed_breach_rooms` or `ExecuteRoam`.
pub(crate) fn is_breach_confirmed_or_sighted(belief: &WorldBelief, room: &str) -> bool {
    belief
        .sighted_breach_room
        .as_ref()
        .is_some_and(|(r, _, _)| r == room)
        || belief.radio.radio_breach_room.as_deref() == Some(room)
}

/// Handles scan timeout in `exec_scan_evidence`.
/// Confirmed/sighted breaches are NEVER blacklisted or cleared back to `ExecuteRoam`;
/// only unconfirmed contrast-analysis guesses are demoted to `failed_breach_rooms`.
pub(crate) fn handle_scan_timeout(
    state: &mut TheoV3State,
    belief: &mut WorldBelief,
    blueprint: &ArchitecturalBlueprint,
    room: &str,
    scan_candidates_len: usize,
) {
    if is_breach_confirmed_or_sighted(belief, room) {
        state.scan_evidence_elapsed_secs = 0.0;
        state.scan_dwell_secs = 0.0;
        if scan_candidates_len > 0 {
            state.scan_tool_idx = (state.scan_tool_idx + 1) % scan_candidates_len;
        }
        return;
    }

    state.failed_breach_rooms.insert(room.to_string());
    state.scan_evidence_elapsed_secs = 0.0;
    state.scan_dwell_secs = 0.0;
    state.scan_evidence_room = None;
    state.current_roam = None;
    state.nav.clear();

    let all_rooms_failed = !blueprint.rooms.is_empty()
        && blueprint
            .rooms
            .keys()
            .all(|r| state.failed_breach_rooms.contains(r));
    let has_unsampled_rooms = blueprint
        .rooms
        .keys()
        .any(|r| !belief.rooms.contains_key(r) && !state.failed_breach_rooms.contains(r));
    if all_rooms_failed {
        state.failed_breach_rooms.clear();
        state.force_roam_before_recommit = true;
    } else if has_unsampled_rooms {
        state.force_roam_before_recommit = true;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BaitMoveMode {
    NavigateToTarget,
    ApproachGhost,
    StandGround,
    KiteDribble,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BaitActionPlan {
    pub move_mode: BaitMoveMode,
    pub should_spray: bool,
}

/// Minimum settling time (seconds) after spraying repellent before crafting a replacement flask.
pub(crate) const REPELLENT_RECRAFT_COOLDOWN_SECS: f32 = 30.0;

/// Minimum wait (seconds) inside the Van after a repellent bottle finishes before leaving/recrafting.
pub(crate) const MIN_VAN_POST_SPRAY_STAY_SECS: f32 = 15.0;

/// Pure guard returning `true` only once Theo has stayed in the Van for at least
/// `MIN_VAN_POST_SPRAY_STAY_SECS` AND the `REPELLENT_RECRAFT_COOLDOWN_SECS` settling window elapsed.
pub(crate) fn post_spray_van_wait_complete(van_stay_secs: f32, recraft_cooldown_secs: f32) -> bool {
    van_stay_secs >= MIN_VAN_POST_SPRAY_STAY_SECS && recraft_cooldown_secs <= 0.0
}

/// Returns `true` when Theo should remain inside the Truck UI to watch post-spray results.
/// Mid-flask retreats (`expel_sprayed && !flask_empty && !post_empty_flask_van_wait_pending`)
/// MUST exit the truck instead of deadlocking inside `BaitAndExpel`.
pub(crate) fn should_hold_in_van_post_spray(
    skill: &SkillRequest,
    expel_sprayed: bool,
    flask_empty: bool,
    post_empty_flask_van_wait_pending: bool,
) -> bool {
    post_empty_flask_van_wait_pending
        || (matches!(skill, SkillRequest::BaitAndExpel { .. }) && expel_sprayed && flask_empty)
}

/// Advances the post-empty-flask Van hold timer independent of planner skill switches
/// (since `has_usable_flask == false` transitions `BaitAndExpel` -> `CraftRepellent`).
pub(crate) fn update_post_empty_flask_van_wait(
    state: &mut TheoV3State,
    has_usable_repellent: bool,
    in_truck_now: bool,
    dt: f32,
    now_secs: f64,
) {
    if state.ghost_expelled || has_usable_repellent {
        state.post_empty_flask_van_wait_pending = false;
        state.post_empty_flask_van_wait_secs = 0.0;
        return;
    }
    if !state.expel_sprayed {
        return;
    }
    if !state.post_empty_flask_van_wait_pending {
        state.post_empty_flask_van_wait_pending = true;
        state.post_empty_flask_van_wait_secs = 0.0;
        state.repellent_recraft_cooldown_secs = state
            .repellent_recraft_cooldown_secs
            .max(REPELLENT_RECRAFT_COOLDOWN_SECS);
    }
    if in_truck_now {
        state.post_empty_flask_van_wait_secs += dt;
        state.expel_van_stay_secs = state.post_empty_flask_van_wait_secs;
        if post_spray_van_wait_complete(
            state.post_empty_flask_van_wait_secs,
            state.repellent_recraft_cooldown_secs,
        ) {
            state.expel_sprayed = false;
            state.expel_spray_secs = 0.0;
            state.expel_post_spray_secs = 0.0;
            state.expel_van_stay_secs = 0.0;
            state.post_empty_flask_van_wait_secs = 0.0;
            state.post_empty_flask_van_wait_pending = false;
            state.expel_roar1_secs = None;
            state.expel_wait_secs = 0.0;
            state.expel_exhaust_after_secs = now_secs;
        }
    }
}

pub(crate) const GHOST_VISIBLE_LUX_THRESHOLD: f32 = 0.08;
pub(crate) const GHOST_VISIBLE_SPECTRAL_THRESHOLD: f32 = 0.08;
pub(crate) const GHOST_VISIBLE_MIN_ALPHA: f32 = 0.15;
pub(crate) const GHOST_FACING_COS_THRESHOLD: f32 = 0.15;

pub(crate) const BREACH_VISIBLE_LUX_THRESHOLD: f32 = 0.08;
pub(crate) const BREACH_VISIBLE_SPECTRAL_THRESHOLD: f32 = 0.08;
pub(crate) const BREACH_CLOSE_SIGHT_DIST_TILES: f32 = 3.5;

/// Fair-play visibility check matching how the renderer exposes ghosts to a human player:
/// - Always visible during active hunt/warning/target or repellent hit/miss flash.
/// - Roaming ghosts require LoS (`vis > 0.0`), forward facing cone, non-faded alpha, and illumination.
#[allow(clippy::too_many_arguments)]
pub(crate) fn is_ghost_fairly_visible(
    same_floor: bool,
    vis: f32,
    xy_dist: f32,
    hunting: f32,
    hunt_warning_active: bool,
    hunt_target: bool,
    repellent_hits_delta: f32,
    repellent_misses_delta: f32,
    visual_alpha_multiplier: f32,
    local_lux: f32,
    spectral_mag: f32,
    in_facing_cone: bool,
) -> bool {
    if !same_floor || vis <= 0.0 || xy_dist > 8.0 {
        return false;
    }
    let forced_visible = hunting > 0.0
        || hunt_warning_active
        || hunt_target
        || repellent_hits_delta > 0.0
        || repellent_misses_delta > 0.0;
    if forced_visible {
        return true;
    }
    in_facing_cone
        && visual_alpha_multiplier >= GHOST_VISIBLE_MIN_ALPHA
        && (local_lux >= GHOST_VISIBLE_LUX_THRESHOLD
            || spectral_mag >= GHOST_VISIBLE_SPECTRAL_THRESHOLD)
}

/// Fair-play breach sighting gate: requires LoS plus either illumination or very close range.
pub(crate) fn is_breach_fairly_visible(
    same_floor: bool,
    vis: f32,
    xy_dist: f32,
    local_lux: f32,
    spectral_mag: f32,
) -> bool {
    if !same_floor || vis < 0.25 || xy_dist > 10.0 {
        return false;
    }
    xy_dist <= BREACH_CLOSE_SIGHT_DIST_TILES
        || local_lux >= BREACH_VISIBLE_LUX_THRESHOLD
        || spectral_mag >= BREACH_VISIBLE_SPECTRAL_THRESHOLD
}

/// Matches recent ghost roar sound events against `detail` (sound asset name), not `source`.
pub(crate) fn is_recent_roar_event(entry: &unagent_core::HeardAudioEvent, now_secs: f64) -> bool {
    now_secs - entry.timestamp_secs <= 0.5 && entry.detail.to_ascii_lowercase().contains("roar")
}

/// Handles a `NavStatus::Blocked` abort for the active roam room, ensuring cold-spot
/// interrupts mark the blocked target/cold-spot parent so they never re-splice forever.
pub(crate) fn record_blocked_cold_spot(
    state: &mut TheoV3State,
    belief: &mut WorldBelief,
    blocked_room: &str,
    is_cold_spot_parent_hub: bool,
) {
    let matches_active = state.active_cold_spot_room.is_some();
    let matches_unhandled = belief
        .coldest_unhandled_cold_spot()
        .is_some_and(|(r, _, _)| r == blocked_room);
    if matches_active || matches_unhandled {
        state
            .blocked_cold_spot_rooms
            .insert(blocked_room.to_string());
        belief.mark_cold_spot_checked(blocked_room);
        if state.active_cold_spot_room.as_deref() == Some(blocked_room) && !is_cold_spot_parent_hub
        {
            state.active_cold_spot_room = None;
        }
    }
}

/// Pure movement & spray selector for `exec_bait_and_expel`.
/// - Keeps Theo engaged at `~2.5–4.0` tiles when starting to spray.
/// - While the flask is actively draining (`flask_draining`), chases the ghost fast instead of
///   standing still so the cloud covers its path.
/// - Never blindly pops repellent in a corridor solely because a timer elapsed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_bait_and_expel_step(
    visible_ghost_dist: Option<f32>,
    taking_damage: bool,
    ghost_present_sensor: bool,
    close_to_breach: bool,
    _expel_wait_secs: f32,
    flask_draining: bool,
    flask_empty: bool,
) -> BaitActionPlan {
    let can_trigger_spray = !flask_draining && !flask_empty;
    if let Some(d) = visible_ghost_dist {
        let move_mode = if flask_draining {
            if taking_damage {
                BaitMoveMode::KiteDribble
            } else {
                BaitMoveMode::ApproachGhost
            }
        } else if d > BAIT_IDEAL_MAX_DIST {
            BaitMoveMode::ApproachGhost
        } else if d < BAIT_IDEAL_MIN_DIST || taking_damage {
            BaitMoveMode::KiteDribble
        } else {
            BaitMoveMode::StandGround
        };
        let should_spray = can_trigger_spray && d <= BAIT_IDEAL_MAX_DIST;
        return BaitActionPlan {
            move_mode,
            should_spray,
        };
    }

    let move_mode = if taking_damage {
        BaitMoveMode::KiteDribble
    } else {
        BaitMoveMode::NavigateToTarget
    };
    let should_spray =
        can_trigger_spray && (taking_damage || (ghost_present_sensor && close_to_breach));
    BaitActionPlan {
        move_mode,
        should_spray,
    }
}

/// Builds the fair round-robin candidate list for `exec_scan_evidence` from ALL
/// carried tools (belt OR backpack) matching remaining discriminating evidences.
pub(crate) fn build_scan_candidates(
    target_evidences: &[Evidence],
    carried: &HashSet<GearKind>,
) -> Vec<GearKind> {
    SCAN_TOOL_ORDER
        .iter()
        .copied()
        .filter(|k| {
            carried.contains(k)
                && (target_evidences.is_empty()
                    || Evidence::try_from(*k)
                        .ok()
                        .is_some_and(|ev| target_evidences.contains(&ev)))
        })
        .collect()
}

/// Returns `true` only when the active tool is confirmed OFF and the interact cooldown elapsed.
pub(crate) fn should_toggle_active_tool_on(
    active_is_on: Option<bool>,
    interact_cooldown_secs: f32,
) -> bool {
    active_is_on == Some(false) && interact_cooldown_secs <= 0.0
}

/// Prevents `use_left_hand` from hitting `find_backcompat_light_entity` and toggling an active
/// `UVTorch`/`RedTorch` (or any other lit emitter) instead of the `Flashlight`.
pub(crate) fn safe_want_flashlight_via_left_hand(
    active_kind: Option<GearKind>,
    any_other_light_on: bool,
) -> bool {
    if active_kind.is_some_and(|k| k.is_light_emitter() && k != GearKind::Flashlight) {
        return false;
    }
    !any_other_light_on
}

/// Picks an exterior entry tile (open exterior archways first, then exterior doors)
/// on `floor_z`, cycling deterministically across retries so Theo never freezes on one wall.
pub(crate) fn pick_exterior_entry_tile(
    blueprint: &ArchitecturalBlueprint,
    floor_z: i32,
    attempt_idx: usize,
) -> Option<BoardPosition> {
    let mut candidates: Vec<BoardPosition> = Vec::new();
    for ep in &blueprint.exterior_passages {
        if ep.floor_z == floor_z && !candidates.contains(&ep.room_pos) {
            candidates.push(ep.room_pos.clone());
        }
    }
    for door in &blueprint.doors {
        if door.floor_z == floor_z
            && (door.room_a.is_none() || door.room_b.is_none())
            && !candidates.contains(&door.pos)
        {
            candidates.push(door.pos.clone());
        }
    }
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|p| (p.z, p.y, p.x));
    Some(candidates[attempt_idx % candidates.len()].clone())
}

/// Returns `true` when Theo should immediately deploy a carried `SageBundle` while
/// fleeing during a hunt (taking damage or threat within `4.0` tiles on the same floor).
pub(crate) fn should_pop_sage_while_fleeing(
    has_sage_ready: bool,
    sage_burning: bool,
    taking_damage: bool,
    dist_to_threat: Option<f32>,
) -> bool {
    has_sage_ready && !sage_burning && (taking_damage || dist_to_threat.is_some_and(|d| d <= 4.0))
}

/// Returns `true` only on authentic game-expulsion signals — never on empty `q_ghosts`
/// or normal hunt roars before repellent has actually been activated/consumed.
pub(crate) fn should_confirm_ghost_expelled(
    walkie_expelled: bool,
    in_truck_clear_baseline: bool,
    flask_actually_used: bool,
    loud_death_roar4: bool,
    roar1_elapsed_secs: Option<f32>,
) -> bool {
    walkie_expelled
        || in_truck_clear_baseline
        || (flask_actually_used
            && (loud_death_roar4 || roar1_elapsed_secs.is_some_and(|dt| dt >= 4.5)))
}

/// Returns `true` once a staging attempt has exceeded [`STAGE_ATTEMPT_TIMEOUT_SECS`].
pub(crate) fn should_abort_stage_attempt(attempt_elapsed_secs: f32) -> bool {
    attempt_elapsed_secs >= STAGE_ATTEMPT_TIMEOUT_SECS
}

/// Smooths/latches `hunt_active_or_warning` with hysteresis:
/// - Any raw danger signal latches `hunt_latched = true` and resets `hunt_clear_elapsed_secs = 0.0`.
/// - While latched, brief dips (`< HUNT_CLEAR_HOLD_SECS`) stay `true`.
/// - Only after `>= HUNT_CLEAR_HOLD_SECS` of continuous clear does the latch release.
pub(crate) fn update_hunt_clear_latch(
    hunt_latched: &mut bool,
    hunt_clear_elapsed_secs: &mut f32,
    raw_hunt_active: bool,
    dt_secs: f32,
) -> bool {
    if raw_hunt_active {
        *hunt_latched = true;
        *hunt_clear_elapsed_secs = 0.0;
        return true;
    }
    if *hunt_latched {
        *hunt_clear_elapsed_secs += dt_secs.max(0.0);
        if *hunt_clear_elapsed_secs >= HUNT_CLEAR_HOLD_SECS {
            *hunt_latched = false;
            *hunt_clear_elapsed_secs = 0.0;
            return false;
        }
        return true;
    }
    *hunt_clear_elapsed_secs = 0.0;
    false
}

/// Resolves whether `hunt_active_or_warning` should stay active while safely inside the Truck.
/// Returns `(effective_hunt_active, should_reset_hunt_timers)`.
pub(crate) fn resolve_truck_hunt_state(
    raw_hunt_active: bool,
    in_truck: bool,
    truck_hunt_hold_secs: f32,
    quiet_since_danger_secs: f64,
    any_glitching: bool,
    taking_damage: bool,
) -> (bool, bool) {
    if !in_truck || !raw_hunt_active {
        return (raw_hunt_active, false);
    }
    if truck_hunt_hold_secs >= MAX_TRUCK_HUNT_HOLD_SECS {
        return (false, true);
    }
    if !any_glitching && !taking_damage && quiet_since_danger_secs >= TRUCK_HUNT_QUIET_CLEAR_SECS {
        return (false, true);
    }
    (true, false)
}

/// Committed multi-room roam tour currently in progress.
#[derive(Debug, Clone)]
pub struct RoamProgress {
    pub roam_idx: u32,
    pub purpose: RoamPurpose,
    pub tour: Vec<String>,
    pub cursor: usize,
    pub waypoints: Vec<BoardPosition>,
    pub waypoint_cursor: usize,
    pub reached_any_room: bool,
}

/// Returns `true` when P0 survival requires immediately dropping any carried `held_item`
/// (e.g., hauled furniture/haunted object) so Theo isn't slowed or locked out of tools.
pub(crate) fn should_drop_held_for_survival(priority: Priority, has_held_item: bool) -> bool {
    priority == Priority::P0Survival && has_held_item
}

/// Emergency sprint safety invariant: whenever Theo is moving outside the truck during
/// P0 survival (hunt/evade/flee/recover), taking active hunt damage, or within 4.0 tiles
/// of a visible same-floor ghost, he MUST sprint as long as stamina allows (> 5%).
pub(crate) fn should_force_emergency_sprint(
    priority: Priority,
    taking_damage: bool,
    visible_ghost_dist: Option<f32>,
    stamina_pct: f32,
    is_moving: bool,
    in_truck: bool,
    hiding: bool,
) -> bool {
    if in_truck || hiding || !is_moving || !stamina_pct.is_finite() || stamina_pct <= 5.0 {
        return false;
    }
    priority == Priority::P0Survival
        || taking_damage
        || visible_ghost_dist.is_some_and(|d| d.is_finite() && d <= 4.0)
}

/// Boring = run (when stamina >= 50%), Interesting = walk so instruments settle cleanly.
pub(crate) fn should_sprint_during_roam(is_interesting: bool, stamina_pct: f32) -> bool {
    !is_interesting && stamina_pct >= 50.0
}

/// Picks the natural hand-held tool during Phase 1/2 roam while keeping
/// `Thermometer` + `EMFMeter` + `UVTorch` on the belt:
/// - Interesting reading (temp drop / EMF spike): hold `Thermometer` in hand.
/// - Boring sweep: hold `UVTorch` (if carried) to passively memorize haunted objects.
pub(crate) fn select_roam_hand_tool(
    is_interesting: bool,
    has_thermometer: bool,
    has_uv_torch: bool,
) -> Option<GearKind> {
    if is_interesting && has_thermometer {
        Some(GearKind::Thermometer)
    } else if has_uv_torch {
        Some(GearKind::UVTorch)
    } else if has_thermometer {
        Some(GearKind::Thermometer)
    } else {
        None
    }
}

/// Runtime state resource for Theo v3 execution.
#[derive(Resource, Debug, Clone)]
pub struct TheoV3State {
    pub current_roam: Option<RoamProgress>,
    pub roams_completed: u32,
    pub roam_dwell_secs: f32,
    pub roam_backoff_secs: f32,
    pub roam_backoff_attempts: usize,
    pub active_stage_tool: Option<GearKind>,
    pub stage_dwell_secs: f32,
    pub stage_attempt_elapsed_secs: f32,
    pub stage_entered_target_room: bool,
    pub stage_drop_tile: Option<BoardPosition>,
    pub staged_drop_tiles: Vec<BoardPosition>,
    pub deployed_on_breach_tools: HashSet<GearKind>,
    pub scan_tool_idx: usize,
    pub scan_dwell_secs: f32,
    pub scan_focus_angle: f32,
    pub scan_focus_hold_secs: f32,
    pub scan_focus_step: u32,
    pub scan_evidence_room: Option<String>,
    pub scan_evidence_elapsed_secs: f32,
    pub scan_evidence_last_confirmed_count: usize,
    pub force_roam_before_recommit: bool,
    pub failed_breach_rooms: HashSet<String>,
    /// Cold-spot room that triggered the currently spliced roam interrupt.
    pub active_cold_spot_room: Option<String>,
    /// Rooms whose cold-spot interrupt navigation returned `NavStatus::Blocked`.
    pub blocked_cold_spot_rooms: HashSet<String>,
    pub breach_sight_hold_secs: f32,
    pub last_danger_secs: f64,
    pub last_glitch_secs: f64,
    pub taking_damage_until_secs: f64,
    /// Latched deadline for lighting a `SageBundle` on tick 2 after `belt_tap`/backpack equip.
    pub sage_armed_until_secs: f64,
    pub truck_hunt_hold_secs: f32,
    pub hunt_latched: bool,
    pub hunt_clear_elapsed_secs: f32,
    pub prev_health: Option<f32>,
    pub post_hunt_recovery_pending: bool,
    pub asphyxia_recovery_pending: bool,
    pub sanity_recovery_pending: bool,
    pub health_recovery_pending: bool,
    pub battery_recovery_pending: bool,
    pub low_battery_needs_recharge: bool,
    pub battery_recovery_complete: bool,
    pub asphyxia_recovery_cooldown_secs: f32,
    pub sanity_retreat_cooldown_secs: f32,
    pub health_retreat_cooldown_secs: f32,
    pub battery_retreat_cooldown_secs: f32,
    pub p0_drop_stuck_secs: f32,
    pub in_truck_recovery_secs: f32,
    pub hide_elapsed_secs: f32,
    pub was_hiding: bool,
    pub prev_move_dir: Vec2,
    pub last_interact_door: Option<u64>,
    pub nav_telemetry: crate::theo::nav_telemetry::NavAnomalyRecorder,
    pub expel_wait_secs: f32,
    pub expel_sprayed: bool,
    pub expel_spray_secs: f32,
    pub expel_post_spray_secs: f32,
    pub expel_van_stay_secs: f32,
    pub post_empty_flask_van_wait_pending: bool,
    pub post_empty_flask_van_wait_secs: f32,
    pub repellent_recraft_cooldown_secs: f32,
    pub expel_roar1_secs: Option<f32>,
    pub expel_exhaust_after_secs: f64,
    pub last_expel_floor_z: Option<i32>,
    pub last_radio_sent_secs: f64,
    pub last_radio_text: Option<String>,
    pub walkie_active: bool,
    pub(crate) known_switches: HashMap<u64, KnownObject>,
    pub(crate) known_breakers: HashMap<u64, KnownObject>,
    pub(crate) known_hiding_spots: HashMap<u64, KnownObject>,
    pub known_van_entry: Option<(Entity, Position)>,
    pub switch_cooldowns: HashMap<u64, f64>,
    pub pending_switch_checks: HashMap<u64, (f64, Option<f32>)>,
    pub lit_hub_rooms: HashSet<String>,
    pub breaker_likely_off: bool,
    pub equipped: bool,
    pub pack_attempted_in_truck: bool,
    pub pack_cursor: f32,
    pub craft_hold_wait_secs: f32,
    pub craft_tracker_before_click: Option<u32>,
    pub end_mission_hold_wait_secs: f32,
    pub truck_exit_cooldown_secs: f32,
    pub interact_cooldown_secs: f32,
    pub douse_cooldown_secs: f32,
    pub backpack_swap_cooldown_secs: f32,
    pub journal_writeout_cooldowns: HashMap<Evidence, f64>,
    pub last_shared_found: HashSet<Evidence>,
    pub nav: TheoNavigator,
    pub(crate) pace_limiter: HumanPaceLimiter,
    pub blueprint_built: bool,
    pub bp_door_count: usize,
    pub bp_stair_count: usize,
    pub ghost_expelled: bool,
    pub haunted_herding_done: bool,
    pub herding: crate::theo::herding::HerdingState,
    pub visible_ghost_pos: Option<Vec3>,
    pub elapsed_secs: f32,
    pub last_room: Option<String>,
    pub current_aim_unit: Vec2,
    pub current_phase: String,
    pub current_note: String,
    pub current_reflex: Option<String>,
    pub completed: bool,
}

impl Default for TheoV3State {
    fn default() -> Self {
        Self {
            current_roam: None,
            roams_completed: 0,
            roam_dwell_secs: 0.0,
            roam_backoff_secs: 0.0,
            roam_backoff_attempts: 0,
            active_stage_tool: None,
            stage_dwell_secs: 0.0,
            stage_attempt_elapsed_secs: 0.0,
            stage_entered_target_room: false,
            stage_drop_tile: None,
            staged_drop_tiles: Vec::new(),
            deployed_on_breach_tools: HashSet::new(),
            scan_tool_idx: 0,
            scan_dwell_secs: 0.0,
            scan_focus_angle: 0.0,
            scan_focus_hold_secs: 0.0,
            scan_focus_step: 0,
            scan_evidence_room: None,
            scan_evidence_elapsed_secs: 0.0,
            scan_evidence_last_confirmed_count: 0,
            force_roam_before_recommit: false,
            failed_breach_rooms: HashSet::new(),
            active_cold_spot_room: None,
            blocked_cold_spot_rooms: HashSet::new(),
            breach_sight_hold_secs: 0.0,
            last_danger_secs: -100.0,
            last_glitch_secs: -100.0,
            taking_damage_until_secs: -100.0,
            sage_armed_until_secs: -100.0,
            truck_hunt_hold_secs: 0.0,
            hunt_latched: false,
            hunt_clear_elapsed_secs: 0.0,
            prev_health: None,
            post_hunt_recovery_pending: false,
            asphyxia_recovery_pending: false,
            sanity_recovery_pending: false,
            health_recovery_pending: false,
            battery_recovery_pending: false,
            low_battery_needs_recharge: false,
            battery_recovery_complete: true,
            asphyxia_recovery_cooldown_secs: 0.0,
            sanity_retreat_cooldown_secs: 0.0,
            health_retreat_cooldown_secs: 0.0,
            battery_retreat_cooldown_secs: 0.0,
            p0_drop_stuck_secs: 0.0,
            in_truck_recovery_secs: 0.0,
            hide_elapsed_secs: 0.0,
            was_hiding: false,
            prev_move_dir: Vec2::ZERO,
            last_interact_door: None,
            nav_telemetry: crate::theo::nav_telemetry::NavAnomalyRecorder::default(),
            expel_wait_secs: 0.0,
            expel_sprayed: false,
            expel_spray_secs: 0.0,
            expel_post_spray_secs: 0.0,
            expel_van_stay_secs: 0.0,
            post_empty_flask_van_wait_pending: false,
            post_empty_flask_van_wait_secs: 0.0,
            repellent_recraft_cooldown_secs: 0.0,
            expel_roar1_secs: None,
            expel_exhaust_after_secs: -100.0,
            last_expel_floor_z: None,
            last_radio_sent_secs: -100.0,
            last_radio_text: None,
            walkie_active: false,
            known_switches: HashMap::new(),
            known_breakers: HashMap::new(),
            known_hiding_spots: HashMap::new(),
            known_van_entry: None,
            switch_cooldowns: HashMap::new(),
            pending_switch_checks: HashMap::new(),
            lit_hub_rooms: HashSet::new(),
            breaker_likely_off: false,
            equipped: false,
            pack_attempted_in_truck: false,
            pack_cursor: 0.0,
            craft_hold_wait_secs: 0.0,
            craft_tracker_before_click: None,
            end_mission_hold_wait_secs: 0.0,
            truck_exit_cooldown_secs: 0.0,
            interact_cooldown_secs: 0.0,
            douse_cooldown_secs: 0.0,
            backpack_swap_cooldown_secs: 0.0,
            journal_writeout_cooldowns: HashMap::new(),
            last_shared_found: HashSet::new(),
            nav: TheoNavigator::new(),
            pace_limiter: HumanPaceLimiter::default(),
            blueprint_built: false,
            bp_door_count: 0,
            bp_stair_count: 0,
            ghost_expelled: false,
            haunted_herding_done: false,
            herding: crate::theo::herding::HerdingState::default(),
            visible_ghost_pos: None,
            elapsed_secs: 0.0,
            last_room: None,
            current_aim_unit: Vec2::X,
            current_phase: "idle".to_string(),
            current_note: "idle".to_string(),
            current_reflex: None,
            completed: false,
        }
    }
}

impl TheoV3State {
    /// Resets all mission runtime cursors, timers, caches, and navigator state.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn reset_for_new_goal(&mut self, goal: &AutopilotGoal) {
        let keep_bp = self.blueprint_built;
        let keep_sw = std::mem::take(&mut self.known_switches);
        let keep_br = std::mem::take(&mut self.known_breakers);
        let keep_hi = std::mem::take(&mut self.known_hiding_spots);
        let keep_van = self.known_van_entry;
        self.reset();
        self.blueprint_built = keep_bp;
        self.known_switches = keep_sw;
        self.known_breakers = keep_br;
        self.known_hiding_spots = keep_hi;
        self.known_van_entry = keep_van;
        self.current_phase = match goal {
            AutopilotGoal::Idle => "idle",
            AutopilotGoal::ReturnToTruck => "return_to_truck",
            AutopilotGoal::WinMission { .. } => "pack_kit",
            _ => "roam",
        }
        .to_string();
        self.current_note = format!("goal set: {}", self.current_phase);
    }
}

/// Resets Theo v3 state, architectural blueprint, and belief on `OnExit(UIContextState::InGame)`.
pub(crate) fn reset_theo_v3_on_exit_ingame(
    mut state: ResMut<TheoV3State>,
    mut blueprint: ResMut<ArchitecturalBlueprint>,
    mut belief: ResMut<WorldBelief>,
) {
    state.reset();
    *blueprint = ArchitecturalBlueprint::default();
    belief.reset();
}

#[derive(SystemParam)]
pub(crate) struct BeliefEnvParams<'w> {
    time: Res<'w, Time<Virtual>>,
    real_time: Option<Res<'w, Time<Real>>>,
    ui_context: Res<'w, State<UIContextState>>,
    sim_state: Res<'w, State<SimulationState>>,
    room_topology: Option<Res<'w, RoomTopology>>,
    board_topology: Option<Res<'w, BoardTopology>>,
    board_collision: Option<Res<'w, BoardCollisionField>>,
    difficulty: Option<Res<'w, CurrentDifficulty>>,
    evidence_readings: Option<Res<'w, CurrentEvidenceReadings>>,
    light_grid: Option<Res<'w, LightGrid>>,
    audio_log: Res<'w, RecentAudioLog>,
    walkie_play: Option<Res<'w, WalkiePlay>>,
    local_player: Option<Res<'w, LocalPlayer>>,
}

type BeliefWorldObjects<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Position,
        &'static Behavior,
        Option<&'static Interactive>,
        Option<&'static Toggleable>,
        Option<&'static Stairs>,
    ),
    (
        Or<(With<Interactive>, With<Door>, With<Light>, With<Stairs>)>,
        Without<PlayerSprite>,
    ),
>;

#[derive(SystemParam)]
pub(crate) struct BeliefWorldParams<'w, 's> {
    q_player: Query<
        'w,
        's,
        (
            &'static Position,
            Option<&'static Direction>,
            Option<&'static PlayerGear>,
            Option<&'static VisibilityData>,
            Option<&'static InTruck>,
        ),
        (With<PlayerSprite>, With<MainPlayer>),
    >,
    q_gear: Query<
        'w,
        's,
        (
            Option<&'static StatusText>,
            Option<&'static Electronic>,
            Option<&'static GearKind>,
            Option<&'static Toggleable>,
            Option<&'static Battery>,
        ),
    >,
    q_deployed_gear: Query<
        'w,
        's,
        (
            &'static Position,
            Option<&'static StatusText>,
            Option<&'static Electronic>,
            Option<&'static GearKind>,
            Option<&'static Toggleable>,
        ),
        With<DeployedGear>,
    >,
    q_world_objects: BeliefWorldObjects<'w, 's>,
    q_breach: Query<'w, 's, &'static Position, With<GhostBreach>>,
    q_ghosts: Query<
        'w,
        's,
        (
            &'static Position,
            &'static GhostSprite,
            Option<&'static GhostBehaviorDynamics>,
        ),
        With<GhostSprite>,
    >,
    q_van_entry_pts: Query<'w, 's, &'static Position, With<VanEntryPoint>>,
    q_ghost_guess: Query<'w, 's, &'static GhostGuess, With<MissionGoalEntity>>,
    q_spectral: Query<
        'w,
        's,
        (
            Entity,
            &'static Position,
            &'static unlight_core::spectral::SpectralInfluence,
            Option<&'static Behavior>,
        ),
    >,
    ev_radio: MessageReader<'w, 's, ServerRadioBroadcast>,
    writer_journal: MessageWriter<'w, RequestJournalEvidenceToggle>,
}

/// Builds a [`StaticStairSpec`] matching `adjust_elevation_on_stairs` conventions.
pub(crate) fn build_static_stair_spec(
    id: u64,
    pos: Position,
    stair_offset: i32,
    orientation: Orientation,
) -> Option<StaticStairSpec> {
    if stair_offset == 0 {
        return None;
    }
    let bp = pos.to_board_position();
    let to_z = bp.z + i64::from(stair_offset);
    match orientation {
        Orientation::XAxis => {
            let (entry_y, land_y, axis_dir) = if stair_offset > 0 {
                (bp.y - 2, bp.y + 2, Vec2::Y)
            } else {
                (bp.y + 1, bp.y - 3, Vec2::NEG_Y)
            };
            Some(StaticStairSpec {
                id,
                entry_pos: BoardPosition {
                    x: bp.x,
                    y: entry_y,
                    z: bp.z,
                },
                landing_pos: BoardPosition {
                    x: bp.x,
                    y: land_y,
                    z: to_z,
                },
                axis_dir,
            })
        }
        Orientation::YAxis => {
            let (entry_x, land_x, axis_dir) = if stair_offset > 0 {
                (bp.x + 2, bp.x - 2, Vec2::NEG_X)
            } else {
                (bp.x - 1, bp.x + 3, Vec2::X)
            };
            Some(StaticStairSpec {
                id,
                entry_pos: BoardPosition {
                    x: entry_x,
                    y: bp.y,
                    z: bp.z,
                },
                landing_pos: BoardPosition {
                    x: land_x,
                    y: bp.y,
                    z: to_z,
                },
                axis_dir,
            })
        }
        _ => None,
    }
}

fn build_blueprint_if_ready(
    env: &BeliefEnvParams,
    world: &BeliefWorldParams,
    state: &mut TheoV3State,
    blueprint: &mut ArchitecturalBlueprint,
    belief: &mut WorldBelief,
) {
    let (Some(bt), Some(rt)) = (env.board_topology.as_ref(), env.room_topology.as_ref()) else {
        return;
    };
    if bt.map_size.0 == 0 || rt.room_tiles.is_empty() {
        return;
    }

    let mut static_doors = Vec::new();
    let mut static_stairs = Vec::new();
    let mut van_pos = None;

    for (entity, obj_pos, behavior, interactive, _, stairs) in world.q_world_objects.iter() {
        if behavior.p.is_door {
            static_doors.push(StaticDoorSpec {
                id: entity.to_bits(),
                pos: obj_pos.to_board_position(),
            });
        }
        let is_stairs = stairs.is_some() || behavior.p.movement.stair_offset != 0;
        if is_stairs {
            let offset = stairs
                .map(|s| s.z)
                .unwrap_or(behavior.p.movement.stair_offset);
            if let Some(spec) =
                build_static_stair_spec(entity.to_bits(), *obj_pos, offset, behavior.orientation())
            {
                static_stairs.push(spec);
            }
        }
        if behavior.p.is_van_entry && van_pos.is_none() {
            let delta = interactive
                .map(|i| i.control_point_delta(behavior))
                .unwrap_or(Vec3::ZERO);
            let p = Position {
                x: obj_pos.x + delta.x,
                y: obj_pos.y + delta.y,
                z: obj_pos.z + delta.z,
                visual_priority: obj_pos.visual_priority,
            };
            van_pos = Some(p.to_board_position());
            state.known_van_entry = Some((entity, p));
        }
    }
    if van_pos.is_none() {
        van_pos = world
            .q_van_entry_pts
            .iter()
            .next()
            .map(|p| p.to_board_position());
    }

    // Rebuild when doors/stairs finish replicating on headless clients (without resetting journal).
    let counts = (static_doors.len(), static_stairs.len());
    if state.blueprint_built && counts == (state.bp_door_count, state.bp_stair_count) {
        return;
    }

    *blueprint = ArchitecturalBlueprint::build_from_static_geometry(
        bt.map_size,
        van_pos,
        rt,
        env.board_collision.as_deref(),
        &static_doors,
        &static_stairs,
    );
    let spine = blueprint.spine_rooms();
    let mut ranked: Vec<(String, f32, usize)> = blueprint
        .rooms
        .keys()
        .map(|name| {
            let cent = blueprint
                .transit_centrality
                .get(name)
                .copied()
                .unwrap_or(0.0);
            let deg = blueprint.room_degree(name);
            (name.clone(), cent, deg)
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    ranked.truncate(15);
    info!("THEO_BLUEPRINT: spine={:?} top={:?}", spine, ranked);
    if !state.blueprint_built
        && let Some(diff) = env.difficulty.as_ref()
    {
        belief.journal =
            JournalBelief::for_difficulty(diff.0.ghost_set().as_vec(), diff.0.truck_gear());
    }
    state.blueprint_built = true;
    state.bp_door_count = counts.0;
    state.bp_stair_count = counts.1;
}

/// Fair-play `WorldBelief` update system for Theo v3.
pub(crate) fn update_theo_v3_belief(
    env: BeliefEnvParams,
    mut world: BeliefWorldParams,
    mut state: ResMut<TheoV3State>,
    mut blueprint: ResMut<ArchitecturalBlueprint>,
    mut belief: ResMut<WorldBelief>,
) {
    let cur_ctx = *env.ui_context.get();
    if !matches!(cur_ctx, UIContextState::InGame) {
        for _ in world.ev_radio.read() {}
        if cur_ctx != UIContextState::Summary && state.blueprint_built {
            state.reset();
            *blueprint = ArchitecturalBlueprint::default();
            belief.reset();
        }
        return;
    }
    if *env.sim_state.get() != SimulationState::Ready {
        for _ in world.ev_radio.read() {}
        return;
    }

    build_blueprint_if_ready(&env, &world, &mut state, &mut blueprint, &mut belief);

    let dt = env.time.delta_secs();
    let now_secs = env
        .real_time
        .as_ref()
        .map(|rt| rt.elapsed_secs_f64())
        .unwrap_or_else(|| env.time.elapsed_secs_f64());

    state.walkie_active = env
        .walkie_play
        .as_ref()
        .is_some_and(|w| w.current_voice_line.is_some());

    let my_player = env.local_player.as_deref();
    for msg in world.ev_radio.read() {
        if my_player.is_some_and(|lp| msg.sender_uuid == lp.uuid) {
            continue;
        }
        let room = msg.room.as_deref().map(str::trim).filter(|s| !s.is_empty());
        match msg.callout {
            Some(RadioCallout::BreachHere) => {
                if let Some(r) = room {
                    belief.radio.radio_breach_room = Some(r.to_string());
                    state.failed_breach_rooms.remove(r);
                    state.force_roam_before_recommit = false;
                }
            }
            Some(RadioCallout::LightsOffHere) => {
                if let Some(r) = room {
                    belief
                        .radio
                        .lights_off_rooms
                        .insert(r.to_string(), now_secs + 60.0);
                }
            }
            Some(RadioCallout::HuntTakeCover) => {
                belief.radio.hunt_warning_until_secs = now_secs + 10.0;
                state.last_danger_secs = state.last_danger_secs.max(now_secs);
            }
            Some(RadioCallout::RegroupAtVan) => belief.radio.regroup_requested = true,
            Some(RadioCallout::NeedHelpHere) => {
                if let Some(r) = room {
                    belief.radio.radio_help_room = Some((r.to_string(), now_secs + 20.0));
                }
            }
            Some(RadioCallout::ReadyToExpel) | None => {}
        }
    }

    for entry in env.audio_log.entries.iter().rev().take(16) {
        if now_secs - entry.timestamp_secs > 4.0 {
            break;
        }
        if entry.detail.contains("ghost-roar-") && entry.volume.is_none_or(|v| v >= 0.35) {
            state.last_danger_secs = state.last_danger_secs.max(entry.timestamp_secs);
        }
    }

    let Some((player_pos, player_dir, gear, vis_data, in_truck)) = world.q_player.iter().next()
    else {
        return;
    };
    let current_room = if in_truck.is_some() {
        None
    } else {
        env.room_topology
            .as_ref()
            .and_then(|rt| rt.room_tiles.get(&player_pos.to_board_position()).cloned())
    };
    state.last_room = current_room.clone();

    sample_instruments_and_evidence(
        &env,
        &world,
        &mut state,
        &mut belief,
        *player_pos,
        current_room.as_deref(),
        gear,
        vis_data,
        now_secs,
    );
    observe_visible_world(
        &env,
        &world,
        &mut state,
        &mut belief,
        *player_pos,
        player_dir,
        vis_data,
        dt,
        now_secs,
    );
    sync_shared_journal(
        &world.q_ghost_guess,
        &mut world.writer_journal,
        &mut state,
        &mut belief,
        now_secs,
    );
}

fn confirm_fair_evidence(
    _state: &mut TheoV3State,
    belief: &mut WorldBelief,
    ev: Evidence,
    room: Option<&str>,
) {
    if belief.journal.ruled_out.contains(&ev) {
        return;
    }
    let mut trial = belief.journal.clone();
    trial.self_confirmed.insert(ev);
    if !trial.allowed_ghosts.is_empty() && trial.compatible_ghosts().is_empty() {
        return;
    }
    belief.journal.self_confirmed.insert(ev);
    if ev != Evidence::FloatingOrbs
        && let Some(r) = room
    {
        // Boost anomaly score for this room, but do NOT clear failed_breach_rooms or
        // cancel a forced drill-down roam — a roaming ghost (e.g. EMF 5 / UV in a spine
        // hallway) is NOT a visually sighted breach.
        belief
            .rooms
            .entry(r.to_string())
            .or_default()
            .non_orb_evidence_seen = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn process_instrument_reading(
    env: &BeliefEnvParams,
    state: &mut TheoV3State,
    belief: &mut WorldBelief,
    room: Option<&str>,
    pos: Position,
    status_text: Option<&StatusText>,
    electronic: Option<&Electronic>,
    gear_kind: Option<&GearKind>,
    toggle: Option<&Toggleable>,
    is_active_hand: bool,
    now_secs: f64,
) {
    let is_on = toggle.is_none_or(|t| t.is_on);
    if electronic.is_some_and(|e| e.glitch_timer > 0.0 || e.glitch_intensity > 0.1) {
        state.last_glitch_secs = now_secs;
        if let Some(r) = room {
            belief
                .rooms
                .entry(r.to_string())
                .or_default()
                .glitch_seen_secs = Some(now_secs);
        }
        return;
    }
    if !is_on {
        return;
    }

    let roam_idx = belief.current_roam.max(1);
    let pos_v3 = Vec3::new(pos.x, pos.y, pos.z);
    if let Some(st) = status_text {
        if let Some(temp_c) = parse_temperature_c(&st.0) {
            if let Some(r) = room {
                belief.record_temp_sample(r, temp_c, pos_v3, now_secs, roam_idx);
            }
            if temp_c < 0.0 {
                confirm_fair_evidence(state, belief, Evidence::FreezingTemp, room);
            }
        }
        if let Some(emf) = parse_emf_level(&st.0) {
            if let Some(r) = room {
                belief.record_emf_sample(r, emf, pos_v3, now_secs, roam_idx);
                if emf >= 3.0 {
                    belief.record_activity_position(pos.to_board_position(), now_secs);
                }
            }
            if emf >= 5.0 {
                confirm_fair_evidence(state, belief, Evidence::EMFLevel5, room);
            }
        }
        if let Some(cpm) = parse_geiger_cpm(&st.0) {
            if let Some(r) = room {
                belief.record_cpm_sample(r, cpm, pos_v3, now_secs, roam_idx);
            }
            if cpm >= 500.0 {
                confirm_fair_evidence(state, belief, Evidence::CPM500, room);
            }
        }
        if gear_kind == Some(&GearKind::SpiritBox) && detect_spirit_box_evp(&st.0) {
            confirm_fair_evidence(state, belief, Evidence::SpiritBox, room);
        }
        if gear_kind == Some(&GearKind::Recorder) && detect_recorder_evp(&st.0) {
            confirm_fair_evidence(state, belief, Evidence::EVPRecording, room);
        }
    }

    if is_active_hand
        && let Some(kind) = gear_kind
        && let Ok(ev) = Evidence::try_from(kind)
        && env
            .evidence_readings
            .as_ref()
            .is_some_and(|r| r.is_clearly_visible(ev, HIGH_CLARITY_THRESHOLD))
    {
        confirm_fair_evidence(state, belief, ev, room);
    }
}

/// Confirms any fair player-perception evidence reading already at or above
/// `HIGH_CLARITY_THRESHOLD` in `CurrentEvidenceReadings` (the same fair-play
/// resource that triggers Emma's walkie confirmations), even if the active tool
/// has since glitched, turned off, or been swapped away.
pub(crate) fn confirm_visible_evidence_readings(
    readings: &CurrentEvidenceReadings,
    state: &mut TheoV3State,
    belief: &mut WorldBelief,
    room: Option<&str>,
) {
    for ev in Evidence::all() {
        if readings.is_clearly_visible(ev, HIGH_CLARITY_THRESHOLD) {
            confirm_fair_evidence(state, belief, ev, room);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sample_instruments_and_evidence(
    env: &BeliefEnvParams,
    world: &BeliefWorldParams,
    state: &mut TheoV3State,
    belief: &mut WorldBelief,
    player_pos: Position,
    current_room: Option<&str>,
    gear: Option<&PlayerGear>,
    vis_data: Option<&VisibilityData>,
    now_secs: f64,
) {
    let mut carried_batteries: Vec<(GearKind, f32)> = Vec::new();
    if let Some(gear) = gear {
        let active = gear.resolved_active_hand();
        for slot in active.into_iter().chain(
            gear.all_gear_entities()
                .into_iter()
                .filter(|&e| Some(e) != active),
        ) {
            if let Ok((st, elec, gk, tog, bat)) = world.q_gear.get(slot) {
                if let (Some(kind), Some(battery)) = (gk, bat)
                    && battery.level.is_finite()
                {
                    carried_batteries.push((*kind, battery.level.clamp(0.0, 1.0)));
                }
                process_instrument_reading(
                    env,
                    state,
                    belief,
                    current_room,
                    player_pos,
                    st,
                    elec,
                    gk,
                    tog,
                    Some(slot) == active,
                    now_secs,
                );
            }
        }
    }
    if let Some(readings) = env.evidence_readings.as_deref() {
        confirm_visible_evidence_readings(readings, state, belief, current_room);
    }

    state.low_battery_needs_recharge = evaluate_low_battery_needs_recharge(
        &carried_batteries,
        crate::theo::planner::LOW_BATTERY_ALL_TOOLS,
        crate::theo::planner::LOW_BATTERY_RETREAT_TOOL,
    );
    state.battery_recovery_complete = is_battery_recovery_complete(&carried_batteries);

    state.deployed_on_breach_tools.clear();
    if let (Some(bt), Some(rt)) = (env.board_topology.as_ref(), env.room_topology.as_ref()) {
        let known_breach = confirmed_or_sighted_breach_room(belief)
            .or_else(|| belief.best_breach_candidate().map(|(r, _)| r));
        let breach_pos_v3 = belief.sighted_breach_room.as_ref().map(|(_, p, _)| *p);
        for (gpos, st, elec, gk, tog) in world.q_deployed_gear.iter() {
            let bp = gpos.to_board_position();
            let room = rt.room_tiles.get(&bp).map(String::as_str);
            let vis = vis_data
                .and_then(|v| {
                    bp.ndidx_checked(bt.map_size)
                        .and_then(|i| v.visibility_field.get(i))
                })
                .copied()
                .unwrap_or(0.0);
            if vis > 0.0 {
                let is_on = tog.is_none_or(|t| t.is_on);
                if is_on && let Some(kind) = gk.copied() {
                    let near_breach = room.is_some_and(|r| known_breach.as_deref() == Some(r))
                        || breach_pos_v3.is_some_and(|p| {
                            (gpos.z.round() as i32) == (p.z.round() as i32)
                                && Vec2::new(gpos.x - p.x, gpos.y - p.y).length() <= 6.0
                        });
                    if near_breach {
                        state.deployed_on_breach_tools.insert(kind);
                    }
                }
            }
            if vis <= 0.0 && player_pos.distance_zf(gpos, 6.0) > 4.0 {
                continue;
            }
            process_instrument_reading(
                env, state, belief, room, *gpos, st, elec, gk, tog, false, now_secs,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn observe_visible_world(
    env: &BeliefEnvParams,
    world: &BeliefWorldParams,
    state: &mut TheoV3State,
    belief: &mut WorldBelief,
    player_pos: Position,
    player_dir: Option<&Direction>,
    vis_data: Option<&VisibilityData>,
    dt: f32,
    now_secs: f64,
) {
    let (Some(vis_data), Some(bt)) = (vis_data, env.board_topology.as_ref()) else {
        return;
    };
    let rt = env.room_topology.as_deref();

    for (entity, obj_pos, behavior, interactive, toggleable, stairs) in world.q_world_objects.iter()
    {
        if stairs.is_some() || behavior.p.movement.stair_offset != 0 {
            continue;
        }
        let obj_bpos = obj_pos.to_board_position();
        let vis = obj_bpos
            .ndidx_checked(bt.map_size)
            .and_then(|idx| vis_data.visibility_field.get(idx).copied())
            .unwrap_or(0.0);
        if vis <= 0.0 {
            continue;
        }
        let delta = interactive
            .map(|i| i.control_point_delta(behavior))
            .unwrap_or(Vec3::ZERO);
        let interact_pos = Position {
            x: obj_pos.x + delta.x,
            y: obj_pos.y + delta.y,
            z: obj_pos.z + delta.z,
            visual_priority: obj_pos.visual_priority,
        };
        let kind = classify_behavior_kind(behavior);
        let is_on = toggleable
            .map(|t| t.is_on)
            .or_else(|| match behavior.state() {
                TileState::On => Some(true),
                TileState::Off => Some(false),
                _ => None,
            });
        let is_open = behavior
            .p
            .is_door
            .then_some(matches!(behavior.state(), TileState::Open));
        let bits = entity.to_bits();
        let known = KnownObject {
            entity_bits: bits,
            entity,
            pos: interact_pos,
            kind: kind.clone(),
            is_open,
            is_on,
            stair_offset: None,
            orientation: None,
        };

        match kind.as_str() {
            "door" => {
                belief.doors.insert(
                    bits,
                    crate::theo::belief::DoorBelief {
                        entity_bits: bits,
                        is_open,
                        last_seen_secs: now_secs,
                    },
                );
            }
            "switch" => {
                state.known_switches.insert(bits, known);
                if let Some(room) =
                    rt.and_then(|r| r.room_tiles.get(&interact_pos.to_board_position()))
                {
                    let rb = belief.rooms.entry(room.clone()).or_default();
                    let pv3 = Vec3::new(interact_pos.x, interact_pos.y, interact_pos.z);
                    if let Some(slot) = rb.switch_positions.iter_mut().find(|(b, _, _)| *b == bits)
                    {
                        slot.2 = is_on;
                    } else {
                        rb.switch_positions.push((bits, pv3, is_on));
                    }
                    if is_on == Some(true)
                        && !state.breaker_likely_off
                        && state.lit_hub_rooms.len() < 3
                    {
                        state.lit_hub_rooms.insert(room.clone());
                    }
                }
            }
            "breaker" => {
                if is_on == Some(true) {
                    state.breaker_likely_off = false;
                } else if is_on == Some(false) {
                    state.breaker_likely_off = true;
                }
                state.known_breakers.insert(bits, known);
            }
            "hiding_spot" => {
                state.known_hiding_spots.insert(bits, known);
                if let Some(room) =
                    rt.and_then(|r| r.room_tiles.get(&interact_pos.to_board_position()))
                {
                    let pv3 = Vec3::new(interact_pos.x, interact_pos.y, interact_pos.z);
                    let spots = &mut belief.rooms.entry(room.clone()).or_default().hiding_spots;
                    if !spots.iter().any(|s| s.distance(pv3) < 0.2) {
                        spots.push(pv3);
                    }
                }
            }
            "van_entry" => state.known_van_entry = Some((entity, interact_pos)),
            _ => {}
        }
    }

    let expired: Vec<u64> = state
        .pending_switch_checks
        .iter()
        .filter_map(|(&b, &(deadline, _))| (now_secs >= deadline).then_some(b))
        .collect();
    for bits in expired {
        if let Some((_, baseline)) = state.pending_switch_checks.remove(&bits)
            && let Some(sw) = state.known_switches.get(&bits)
            && sw.is_on == Some(true)
            && let (Some(cur), Some(base)) = (
                env.light_grid
                    .as_deref()
                    .and_then(|lg| sample_local_lux(lg, sw.pos)),
                baseline,
            )
        {
            state.breaker_likely_off = cur <= base + 0.05 && cur <= 0.1;
        }
    }

    let player_z = player_pos.z.round() as i32;
    let facing_unit = player_dir
        .map(|d| Vec2::new(d.dx, d.dy))
        .filter(|v| v.length_squared() > 1e-4)
        .map(|v| v.normalize());
    let lg_ref = env.light_grid.as_deref();
    let best_breach = world
        .q_breach
        .iter()
        .filter_map(|bp_pos| {
            let bpos = bp_pos.to_board_position();
            let same_floor = (bp_pos.z.round() as i32) == player_z;
            let xy_dist = Vec2::new(bp_pos.x - player_pos.x, bp_pos.y - player_pos.y).length();
            let idx = bpos.ndidx_checked(bt.map_size);
            let vis = idx
                .and_then(|i| vis_data.visibility_field.get(i).copied())
                .unwrap_or(0.0);
            let (local_lux, spectral_mag) = lg_ref
                .zip(idx)
                .and_then(|(lg, i)| lg.light_field.get(i))
                .map(|lf| (lf.lux, lf.additional.magnitude()))
                .unwrap_or((0.0, 0.0));
            is_breach_fairly_visible(same_floor, vis, xy_dist, local_lux, spectral_mag)
                .then_some((*bp_pos, bpos, xy_dist))
        })
        .min_by(|a, b| a.2.total_cmp(&b.2));

    if let Some((bp_pos, bpos, _)) = best_breach {
        state.breach_sight_hold_secs += dt;
        if state.breach_sight_hold_secs >= 0.4
            && let Some(room) = rt.and_then(|r| r.room_tiles.get(&bpos).cloned())
        {
            state.failed_breach_rooms.remove(&room);
            state.force_roam_before_recommit = false;
            belief.sighted_breach_room =
                Some((room, Vec3::new(bp_pos.x, bp_pos.y, bp_pos.z), now_secs));
        }
    } else {
        state.breach_sight_hold_secs = 0.0;
    }

    state.visible_ghost_pos = world
        .q_ghosts
        .iter()
        .filter_map(|(gp, gs, dynamics)| {
            let same_floor = (gp.z.round() as i32) == player_z;
            let to_ghost = Vec2::new(gp.x - player_pos.x, gp.y - player_pos.y);
            let xy_dist = to_ghost.length();
            let idx = gp.to_board_position().ndidx_checked(bt.map_size);
            let vis = idx
                .and_then(|i| vis_data.visibility_field.get(i).copied())
                .unwrap_or(0.0);
            let (local_lux, spectral_mag) = lg_ref
                .zip(idx)
                .and_then(|(lg, i)| lg.light_field.get(i))
                .map(|lf| (lf.lux, lf.additional.magnitude()))
                .unwrap_or((0.0, 0.0));
            let in_facing_cone = match facing_unit {
                Some(fwd) if xy_dist > 1.25 => {
                    fwd.dot(to_ghost / xy_dist) >= GHOST_FACING_COS_THRESHOLD
                }
                _ => true,
            };
            let alpha_mult = dynamics.map_or(1.0, |d| d.visual_alpha_multiplier);
            is_ghost_fairly_visible(
                same_floor,
                vis,
                xy_dist,
                gs.hunting,
                gs.hunt_warning_active,
                gs.hunt_target,
                gs.repellent_hits_delta,
                gs.repellent_misses_delta,
                alpha_mult,
                local_lux,
                spectral_mag,
                in_facing_cone,
            )
            .then_some((xy_dist, Vec3::new(gp.x, gp.y, gp.z)))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, v)| v);

    // Fair-play perception of haunted objects via UVTorch/RedTorch spectral glow in LoS.
    if let Some(lg) = env.light_grid.as_deref() {
        for (entity, obj_pos, spectral, behavior_opt) in world.q_spectral.iter() {
            if !behavior_opt.is_some_and(|b| b.p.object.pickable) {
                continue;
            }
            let bpos = obj_pos.to_board_position();
            let Some(idx) = bpos.ndidx_checked(bt.map_size) else {
                continue;
            };
            let vis = vis_data.visibility_field.get(idx).copied().unwrap_or(0.0);
            if vis <= 0.0 {
                continue;
            }
            let Some(lf) = lg.light_field.get(idx) else {
                continue;
            };
            if let Some(glow) = crate::perception::compute_spectral_glow(
                spectral,
                lf.additional.ultraviolet,
                lf.additional.red,
                lf.additional.infrared,
            ) {
                let seen_xy = Vec2::new(obj_pos.x, obj_pos.y);
                crate::theo::herding::record_perceived_haunted_object_with_xy(
                    belief,
                    entity.to_bits(),
                    bpos,
                    Some(seen_xy),
                    &glow,
                );
                if crate::theo::herding::maybe_unskip_resighted_entity(
                    &mut state.herding,
                    entity.to_bits(),
                    seen_xy,
                    &glow,
                ) {
                    info!(
                        "THEO_HERDING: re-targeting entity={} after UV re-sight moved to ({:.1}, {:.1})",
                        entity.to_bits(),
                        seen_xy.x,
                        seen_xy.y
                    );
                }
            }
        }
    }
}

fn sync_shared_journal(
    q_ghost_guess: &Query<&GhostGuess, With<MissionGoalEntity>>,
    writer_journal: &mut MessageWriter<RequestJournalEvidenceToggle>,
    state: &mut TheoV3State,
    belief: &mut WorldBelief,
    now_secs: f64,
) {
    let Ok(gg) = q_ghost_guess.single() else {
        return;
    };
    let shared_found: HashSet<Evidence> = gg.evidences_found.iter().copied().collect();
    let shared_missing: HashSet<Evidence> = gg.evidences_missing.iter().copied().collect();

    let mut effective_found = shared_found.clone();
    for &ev in &belief.journal.self_confirmed {
        if !shared_found.contains(&ev)
            && !shared_missing.contains(&ev)
            && !state.last_shared_found.contains(&ev)
        {
            effective_found.insert(ev);
        }
    }
    belief
        .journal
        .sync_from_shared_journal(&effective_found, &shared_missing);
    state.last_shared_found = shared_found.clone();

    let mut to_write: Vec<Evidence> = belief
        .journal
        .self_confirmed
        .iter()
        .copied()
        .filter(|ev| {
            !shared_found.contains(ev)
                && !shared_missing.contains(ev)
                && !belief.journal.written_out.contains(ev)
        })
        .collect();
    to_write.sort_by_key(|e| e.name());

    for ev in to_write {
        if !state
            .journal_writeout_cooldowns
            .get(&ev)
            .is_some_and(|&u| now_secs < u)
        {
            writer_journal.write(RequestJournalEvidenceToggle {
                evidence: ev,
                discard: false,
                mark_as_found: true,
            });
            belief.journal.written_out.insert(ev);
            state.journal_writeout_cooldowns.insert(ev, now_secs + 2.5);
        }
    }
}

#[derive(SystemParam)]
pub(crate) struct DirectorEnvParams<'w, 's> {
    time: Res<'w, Time<Virtual>>,
    real_time: Option<Res<'w, Time<Real>>>,
    ui_context: Res<'w, State<UIContextState>>,
    sim_state: Res<'w, State<SimulationState>>,
    in_game_ui: Option<Res<'w, State<InGameUiState>>>,
    room_topology: Option<Res<'w, RoomTopology>>,
    board_topology: Option<Res<'w, BoardTopology>>,
    board_collision: Option<Res<'w, BoardCollisionField>>,
    light_grid: Option<Res<'w, LightGrid>>,
    audio_log: Res<'w, RecentAudioLog>,
    difficulty: Option<Res<'w, CurrentDifficulty>>,
    mission_end_req: Option<Res<'w, MissionEndRequested>>,
    backpack_ui: Option<ResMut<'w, BackpackUiState>>,
    writer_rummage_audio: MessageWriter<'w, RequestRummageAudio>,
    ev_walkie: MessageReader<'w, 's, WalkieTalkingEvent>,
    q_ghost_guess: Query<'w, 's, &'static GhostGuess, With<MissionGoalEntity>>,
    q_craft_tracker: Query<'w, 's, &'static RepellentCraftTracker, With<MissionGoalEntity>>,
    q_ui_texts: Query<'w, 's, &'static Text>,
    writer_radio: MessageWriter<'w, ClientRadioMessage>,
}

#[derive(SystemParam)]
pub(crate) struct DirectorUiParams<'w, 's> {
    q_tabs: Query<'w, 's, (Entity, &'static TruckTab)>,
    q_van_buttons: Query<'w, 's, (Entity, &'static VanLoadoutButton)>,
    q_ui_buttons: Query<'w, 's, (Entity, &'static TruckUIButton)>,
    q_docked_van: Query<'w, 's, &'static GearKind, With<DockedInVan>>,
}

type DirectorPlayerQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Position,
        &'static mut Direction,
        &'static mut PlayerInput,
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

type DirectorGearQuery<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static Toggleable>,
        Option<&'static Electronic>,
        Option<&'static GearKind>,
        Option<&'static StatusText>,
        Option<&'static RepellentFlask>,
        Option<&'static Flashlight>,
    ),
>;

struct ExecCtx<'a, 'ew, 'es, 'uw, 'us, 'gw, 'gs> {
    env: &'a mut DirectorEnvParams<'ew, 'es>,
    ui: &'a DirectorUiParams<'uw, 'us>,
    blueprint: &'a ArchitecturalBlueprint,
    belief: &'a mut WorldBelief,
    state: &'a mut TheoV3State,
    action_state: &'a mut AgentActionState,
    player_pos: Position,
    stamina_pct: f32,
    in_truck_now: bool,
    hiding_now: bool,
    gear: Option<&'a PlayerGear>,
    q_gear: &'a DirectorGearQuery<'gw, 'gs>,
    vitals: Option<&'a PlayerVitals>,
    player_input: &'a mut PlayerInput,
    dir: &'a mut Direction,
    dt: f32,
    now_secs: f64,
}

/// Single-owner GOAP director & skill executor system for Theo v3.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tick_theo_v3_director(
    mut env: DirectorEnvParams,
    ui: DirectorUiParams,
    mut queues: ResMut<AgentCommandQueues>,
    mut autopilot: ResMut<AutopilotState>,
    mut action_state: ResMut<AgentActionState>,
    mut state: ResMut<TheoV3State>,
    blueprint: Res<ArchitecturalBlueprint>,
    mut belief: ResMut<WorldBelief>,
    mut q_player: DirectorPlayerQuery,
    q_gear: DirectorGearQuery,
) {
    while let Some((new_goal, reply)) = queues.autopilot_set.pop_front() {
        autopilot.set_goal(new_goal.clone());
        state.reset_for_new_goal(&new_goal);
        if let Some((_, _, mut input, ..)) = q_player.iter_mut().next() {
            input.zero();
        }
        mirror_to_autopilot(&state, &belief, &blueprint, &mut autopilot);
        let _ = reply.send(autopilot.to_status());
    }
    while let Some(reply) = queues.autopilot_get.pop_front() {
        if *env.ui_context.get() == UIContextState::InGame || state.blueprint_built {
            mirror_to_autopilot(&state, &belief, &blueprint, &mut autopilot);
        }
        let _ = reply.send(autopilot.to_status());
    }

    if autopilot.goal == AutopilotGoal::Idle || autopilot.completed || state.completed {
        for _ in env.ev_walkie.read() {}
        return;
    }

    if matches!(autopilot.goal, AutopilotGoal::WinMission { .. })
        && *env.ui_context.get() == UIContextState::Summary
    {
        state.completed = true;
        state.current_phase = "completed".to_string();
        state.current_note = "mission ended; summary reached".to_string();
        autopilot.completed = true;
        autopilot.phase = "completed".to_string();
        autopilot.memory.mission_phase = "completed".to_string();
        autopilot.last_note = "mission ended; summary reached".to_string();
        for _ in env.ev_walkie.read() {}
        return;
    }

    if *env.ui_context.get() != UIContextState::InGame
        || *env.sim_state.get() != SimulationState::Ready
    {
        for _ in env.ev_walkie.read() {}
        return;
    }

    let Some((
        player_pos,
        mut dir,
        mut player_input,
        _vis,
        gear,
        vitals,
        stamina,
        in_truck,
        hiding,
        spectating,
    )) = q_player.iter_mut().next()
    else {
        for _ in env.ev_walkie.read() {}
        return;
    };

    if is_player_incapacitated(spectating.is_some(), vitals.map(|v| v.health)) {
        player_input.zero();
        state.completed = true;
        state.current_phase = "dead".to_string();
        autopilot.mark_dead();
        return;
    }

    let dt = env.time.delta_secs();
    let now_secs = env
        .real_time
        .as_ref()
        .map(|rt| rt.elapsed_secs_f64())
        .unwrap_or_else(|| env.time.elapsed_secs_f64());
    state.elapsed_secs += dt;
    state.pace_limiter.tick(dt);
    state.truck_exit_cooldown_secs = (state.truck_exit_cooldown_secs - dt).max(0.0);
    state.asphyxia_recovery_cooldown_secs = (state.asphyxia_recovery_cooldown_secs - dt).max(0.0);
    if in_truck.is_none() {
        state.sanity_retreat_cooldown_secs = (state.sanity_retreat_cooldown_secs - dt).max(0.0);
        state.health_retreat_cooldown_secs = (state.health_retreat_cooldown_secs - dt).max(0.0);
        state.battery_retreat_cooldown_secs = (state.battery_retreat_cooldown_secs - dt).max(0.0);
    }
    state.roam_backoff_secs = (state.roam_backoff_secs - dt).max(0.0);
    state.interact_cooldown_secs = (state.interact_cooldown_secs - dt).max(0.0);
    state.repellent_recraft_cooldown_secs = (state.repellent_recraft_cooldown_secs - dt).max(0.0);
    state.douse_cooldown_secs = (state.douse_cooldown_secs - dt).max(0.0);
    state.backpack_swap_cooldown_secs = (state.backpack_swap_cooldown_secs - dt).max(0.0);
    let pre_button_len = action_state.pending_button_presses.len();

    if let Some(v) = vitals {
        if state.prev_health.is_some_and(|prev| v.health < prev - 0.5) {
            state.taking_damage_until_secs = now_secs + 4.0;
            state.last_danger_secs = now_secs;
        }
        state.prev_health = Some(v.health);
    }
    let hiding_now = hiding.is_some();
    if hiding_now != state.was_hiding {
        state.hide_elapsed_secs = 0.0;
        state.was_hiding = hiding_now;
    }
    if hiding_now {
        state.hide_elapsed_secs += dt;
    }

    let in_truck_now = in_truck.is_some()
        || env
            .in_game_ui
            .as_ref()
            .is_some_and(|s| ***s == InGameUiState::Truck);

    let mut walkie_hunt = false;
    let mut walkie_expelled = false;
    for ev in env.ev_walkie.read() {
        match &ev.event {
            WalkieEvent::GhostNearHunt
            | WalkieEvent::HuntWarningNoPlayerEvasion
            | WalkieEvent::HuntActiveNearHidingSpotNoHide => {
                walkie_hunt = true;
                state.last_danger_secs = now_secs;
            }
            WalkieEvent::GhostExpelledPlayerLingers
            | WalkieEvent::GhostExpelledPlayerMissed
            | WalkieEvent::AllObjectivesMetReminderToEndMission => {
                walkie_expelled = true;
            }
            _ => {}
        }
    }
    let in_truck_clear_baseline = in_truck_now
        && env
            .q_ui_texts
            .iter()
            .any(|t| t.0.contains("CLEAR") && t.0.contains("BASELINE"));
    if should_confirm_ghost_expelled(walkie_expelled, in_truck_clear_baseline, false, false, None) {
        state.ghost_expelled = true;
    }

    let any_glitching = gear.is_some_and(|g| {
        g.belt
            .iter()
            .copied()
            .flatten()
            .chain(g.overflow_entity())
            .any(|e| {
                q_gear
                    .get(e)
                    .ok()
                    .and_then(|(_, el, _, _, _, _)| el)
                    .is_some_and(|el| el.glitch_timer > 0.0 || el.glitch_intensity > 0.1)
            })
    });
    let taking_damage_now = now_secs < state.taking_damage_until_secs;
    let raw_hunt_active = walkie_hunt
        || any_glitching
        || (now_secs - state.last_glitch_secs <= 2.5)
        || (now_secs - state.last_danger_secs <= 3.5)
        || belief.radio.is_hunt_warning_active(now_secs)
        || taking_damage_now;
    let state_ref = &mut *state;
    let latched_hunt_active = update_hunt_clear_latch(
        &mut state_ref.hunt_latched,
        &mut state_ref.hunt_clear_elapsed_secs,
        raw_hunt_active,
        dt,
    );
    if in_truck_now && latched_hunt_active {
        state.truck_hunt_hold_secs += dt;
    } else {
        state.truck_hunt_hold_secs = 0.0;
    }
    let quiet_since_danger =
        (now_secs - state.last_danger_secs.max(state.last_glitch_secs)).max(0.0);
    let (hunt_active_or_warning, reset_truck_hunt) = resolve_truck_hunt_state(
        latched_hunt_active,
        in_truck_now,
        state.truck_hunt_hold_secs,
        quiet_since_danger,
        any_glitching,
        taking_damage_now,
    );
    if reset_truck_hunt {
        belief.radio.hunt_warning_until_secs = 0.0;
        state.last_danger_secs = -100.0;
        state.last_glitch_secs = -100.0;
        state.taking_damage_until_secs = -100.0;
        state.truck_hunt_hold_secs = 0.0;
        state.hunt_latched = false;
        state.hunt_clear_elapsed_secs = 0.0;
    }

    let stamina_pct = stamina
        .filter(|s| s.max > 0.0)
        .map(|s| (s.current / s.max) * 100.0)
        .unwrap_or(100.0);

    let mut ctx = ExecCtx {
        env: &mut env,
        ui: &ui,
        blueprint: &blueprint,
        belief: &mut belief,
        state: &mut state,
        action_state: &mut action_state,
        player_pos: *player_pos,
        stamina_pct,
        in_truck_now,
        hiding_now,
        gear,
        q_gear: &q_gear,
        vitals,
        player_input: &mut player_input,
        dir: &mut dir,
        dt,
        now_secs,
    };

    if autopilot.goal == AutopilotGoal::ReturnToTruck {
        ctx.state.current_phase = "return_to_truck".to_string();
        exec_return_to_van_and_end(&mut ctx);
        if in_truck_now {
            ctx.state.completed = true;
            ctx.state.current_phase = "completed".to_string();
        }
        ctx.state
            .pace_limiter
            .enforce_discrete_inputs(ctx.player_input, ActionUrgency::Normal);
        ctx.state.pace_limiter.enforce_ui_presses(
            &mut ctx.action_state.pending_button_presses,
            pre_button_len,
            ActionUrgency::Normal,
        );
        mirror_to_autopilot(ctx.state, ctx.belief, ctx.blueprint, &mut autopilot);
        return;
    }

    let snap = build_planner_snapshot(&ctx, hunt_active_or_warning);
    update_post_empty_flask_van_wait(
        ctx.state,
        snap.has_usable_repellent,
        ctx.in_truck_now,
        ctx.dt,
        ctx.now_secs,
    );
    let decision = decide_next_plan(&snap);
    let urgency = if decision.priority == Priority::P0Survival
        || (matches!(decision.skill, SkillRequest::BaitAndExpel { .. })
            && snap.hunt_active_or_warning)
    {
        ActionUrgency::Emergency
    } else {
        ActionUrgency::Normal
    };
    ctx.state.current_reflex =
        (decision.priority == Priority::P0Survival).then(|| decision.reason.clone());
    ctx.state.current_note = decision.reason.clone();

    // Sync carry state strictly against actual `PlayerGear.held_item` (never optimistic).
    // Note: during P0 survival we request `drop = true` without prematurely clearing
    // `herding.carrying_entity` or falsely marking an item relocated.
    if !snap.has_held_item {
        ctx.state.p0_drop_stuck_secs = 0.0;
        if !matches!(
            decision.skill,
            SkillRequest::LocateAndMoveHauntedObjects { .. }
        ) {
            ctx.state.herding.carrying_entity = None;
            ctx.state.herding.drop_target = None;
            ctx.state.herding.pending_drop_entity = None;
            ctx.state.herding.pending_drop_tile = None;
        }
    }
    if should_drop_held_for_survival(decision.priority, snap.has_held_item) {
        ctx.player_input.drop = true;
        ctx.state.p0_drop_stuck_secs += ctx.dt;
    } else {
        ctx.state.p0_drop_stuck_secs = 0.0;
    }

    // Outdoor skills must exit the Truck UI before running movement or tool actions —
    // except during post-empty-flask Van settling when `expel_sprayed` is watching the result.
    let holding_in_van_post_spray = should_hold_in_van_post_spray(
        &decision.skill,
        ctx.state.expel_sprayed,
        !snap.has_usable_repellent,
        ctx.state.post_empty_flask_van_wait_pending,
    );
    if ctx.in_truck_now
        && should_exit_truck_for_skill(&decision.skill)
        && !holding_in_van_post_spray
    {
        ctx.player_input.movement = Vec2::ZERO;
        ctx.player_input.run = false;
        ctx.state.current_note = "exiting truck before resuming field skill".to_string();
        if ctx.state.truck_exit_cooldown_secs <= 0.0 {
            click_exit_truck(ctx.ui, ctx.action_state);
            ctx.state.truck_exit_cooldown_secs = 0.8;
        }
        ctx.state.pace_limiter.enforce_ui_presses(
            &mut ctx.action_state.pending_button_presses,
            pre_button_len,
            urgency,
        );
        mirror_to_autopilot(ctx.state, ctx.belief, ctx.blueprint, &mut autopilot);
        return;
    }

    match decision.skill {
        SkillRequest::PackKit => {
            ctx.state.current_phase = "pack_kit".to_string();
            exec_pack_kit(&mut ctx);
        }
        SkillRequest::ExecuteRoam {
            roam_idx,
            target_rooms,
            purpose,
        } => {
            ctx.state.current_phase = format!("roam_{roam_idx}");
            exec_execute_roam(&mut ctx, roam_idx, target_rooms, purpose);
        }
        SkillRequest::StageTool {
            tool,
            room,
            requires_dark,
        } => {
            ctx.state.current_phase = format!("stage_{tool:?}");
            exec_stage_tool(&mut ctx, tool, &room, requires_dark);
        }
        SkillRequest::ObserveBreach { room, .. } => {
            ctx.state.current_phase = "observe_breach".to_string();
            let _ = step_navigator_to(
                &mut ctx,
                NavTarget::Room {
                    name: room,
                    tile: None,
                },
                true,
                false,
            );
        }
        SkillRequest::LocateAndMoveHauntedObjects { breach_room } => {
            ctx.state.current_phase = "haunted_herding".to_string();
            exec_locate_and_move_haunted_objects(&mut ctx, &breach_room);
        }
        SkillRequest::ScanGhostEvidence {
            room,
            target_evidences,
        } => {
            ctx.state.current_phase = "scan_evidence".to_string();
            exec_scan_evidence(&mut ctx, &room, &target_evidences);
        }
        SkillRequest::CraftRepellent { ghost_name } => {
            ctx.state.current_phase = "craft_repellent".to_string();
            exec_craft_repellent(&mut ctx, &ghost_name);
        }
        SkillRequest::BaitAndExpel { breach_room } => {
            ctx.state.current_phase = "bait_and_expel".to_string();
            exec_bait_and_expel(&mut ctx, &breach_room);
        }
        SkillRequest::SurviveHunt { triage } => {
            ctx.state.current_phase = "survive_hunt".to_string();
            exec_survive_hunt(&mut ctx, triage);
        }
        SkillRequest::RecoverInVan { reason } => {
            ctx.state.current_phase = "recover_in_van".to_string();
            exec_recover_in_van(&mut ctx, reason);
        }
        SkillRequest::ReturnToVanAndEnd => {
            ctx.state.current_phase = "end_mission".to_string();
            exec_return_to_van_and_end(&mut ctx);
        }
    }

    // If P0 survival drop has been denied across ticks, nudge toward a clear adjacent tile
    // before retrying `drop` instead of standing still on an occupied/blocked tile.
    if decision.priority == Priority::P0Survival
        && snap.has_held_item
        && ctx.state.p0_drop_stuck_secs >= 0.25
        && ctx.player_input.movement.length_squared() <= 1e-4
        && !ctx.in_truck_now
        && !ctx.hiding_now
        && let Some(nudge) = find_clear_drop_nudge_dir(ctx.env, ctx.player_pos)
    {
        ctx.player_input.movement = nudge;
    }

    // Safety invariant: never slow-walk while fleeing an active hunt, taking damage,
    // or within 4.0 tiles of a visible same-floor ghost with stamina > 5%.
    let cur_z_sprint = ctx.player_pos.z.round() as i32;
    let visible_ghost_dist = ctx
        .state
        .visible_ghost_pos
        .filter(|gp| (gp.z.round() as i32) == cur_z_sprint)
        .map(|gp| Vec2::new(ctx.player_pos.x - gp.x, ctx.player_pos.y - gp.y).length());
    if should_force_emergency_sprint(
        decision.priority,
        taking_damage_now,
        visible_ghost_dist,
        ctx.stamina_pct,
        ctx.player_input.movement.length_squared() > 1e-4,
        ctx.in_truck_now,
        ctx.hiding_now,
    ) {
        ctx.player_input.run = true;
    }

    // Fair directional clues + breach presence tracking: if the ghost is seen rarely (< 10%
    // over 120s) on a large map with unswept rooms remaining, reopen herding cleanly.
    if let Some(ref breach_room) = snap.breach_room
        && let Some(breach_bp) = ctx
            .belief
            .sighted_breach_room
            .as_ref()
            .filter(|(r, _, _)| r == breach_room)
            .map(|(_, p, _)| vec3_to_board_pos(*p))
            .or_else(|| {
                ctx.blueprint.rooms.get(breach_room).map(|r| BoardPosition {
                    x: r.centroid.x.round() as i64,
                    y: r.centroid.y.round() as i64,
                    z: i64::from(r.floor_z),
                })
            })
    {
        if let Some(gp) = ctx.state.visible_ghost_pos {
            crate::theo::herding::record_directional_clue(&mut ctx.state.herding, gp, &breach_bp);
        }
        let heard_roar = ctx
            .env
            .audio_log
            .entries
            .iter()
            .rev()
            .any(|e| is_recent_roar_event(e, ctx.now_secs));
        if heard_roar {
            crate::theo::herding::record_directional_clue(
                &mut ctx.state.herding,
                Vec3::new(ctx.player_pos.x, ctx.player_pos.y, ctx.player_pos.z),
                &breach_bp,
            );
        }
        let near_breach = (ctx.player_pos.z.round() as i64) == breach_bp.z
            && Vec2::new(
                ctx.player_pos.x - breach_bp.x as f32,
                ctx.player_pos.y - breach_bp.y as f32,
            )
            .length()
                <= 10.0;
        if !hunt_active_or_warning && !ctx.in_truck_now && near_breach {
            ctx.state.herding.breach_observe_secs += ctx.dt;
            if visible_ghost_dist.is_some_and(|d| d <= 10.0) {
                ctx.state.herding.breach_ghost_seen_secs += ctx.dt;
            }
        }
        if crate::theo::herding::should_reopen_herding(
            ctx.state.herding.breach_observe_secs,
            ctx.state.herding.breach_ghost_seen_secs,
            ctx.state.haunted_herding_done,
            ctx.state.herding.all_rooms_swept,
            snap.is_large_map,
        ) {
            ctx.state.herding.prepare_for_reopen();
            let breach_floor_z = breach_bp.z as i32;
            crate::theo::herding::reorder_remaining_sweep(
                &mut ctx.state.herding,
                ctx.blueprint,
                breach_floor_z,
            );
            ctx.state.haunted_herding_done = false;
        }
    }

    if !in_truck_now && !hiding_now {
        exec_opportunistic(&mut ctx, &decision.opportunistic);
    }
    if !in_truck_now && !hiding_now && ctx.state.nav_telemetry.should_sample(now_secs) {
        let (nav_target, path_idx, next_tile, retry_count, blacklist_len) =
            ctx.state.nav.telemetry_snapshot();
        let _ = ctx
            .state
            .nav_telemetry
            .record(crate::theo::nav_telemetry::NavTelemetrySample {
                t_secs: now_secs,
                pos: Vec3::new(ctx.player_pos.x, ctx.player_pos.y, ctx.player_pos.z),
                move_intent: ctx.player_input.movement,
                actual_dp: 0.0,
                aim_dir: ctx.state.current_aim_unit,
                phase: ctx.state.current_phase.clone(),
                nav_target,
                path_idx,
                next_tile,
                interact_door: ctx.state.last_interact_door,
                retry_count,
                blacklist_len,
            });
    }
    if let Some(text) = decision.radio_announcement {
        emit_radio_if_ready(
            &mut ctx.env.writer_radio,
            ctx.state,
            &text,
            decision.priority,
            now_secs,
        );
    }

    ctx.state
        .pace_limiter
        .enforce_discrete_inputs(ctx.player_input, urgency);
    ctx.state.pace_limiter.enforce_ui_presses(
        &mut ctx.action_state.pending_button_presses,
        pre_button_len,
        urgency,
    );
    mirror_to_autopilot(ctx.state, ctx.belief, ctx.blueprint, &mut autopilot);
}

/// Selects the best unfailed breach room candidate, committing immediately for
/// sighted/confirmed breaches, after 2 roams (or 1 on small maps `<= 4` rooms), or on
/// strong physical anomaly signals. Sighted/confirmed breaches bypass `failed_rooms`.
pub(crate) fn pick_committed_breach_room(
    belief: &WorldBelief,
    failed_rooms: &HashSet<String>,
    roams_completed: u32,
    total_rooms: usize,
) -> Option<String> {
    if let Some(room) = confirmed_or_sighted_breach_room(belief) {
        return Some(room);
    }

    let has_strong_anomaly = |name: &str| {
        belief.rooms.get(name).is_some_and(|rb| {
            // Only cold air (< 9°C) is strongly breach-local during Roam 1; roaming-ghost
            // signals (EMF 4+, non-orb evidence) wait until the Pass 1 spine circuit finishes.
            rb.min_temp_seen_c.is_some_and(|t| t < 9.0)
                || (roams_completed >= 1
                    && (rb.non_orb_evidence_seen || rb.max_emf_seen.is_some_and(|e| e >= 4.0)))
        })
    };
    let commit_ready = roams_completed >= 2
        || (total_rooms > 0 && total_rooms <= 4 && roams_completed >= 1)
        || belief
            .rooms
            .keys()
            .any(|n| !failed_rooms.contains(n) && has_strong_anomaly(n));
    if !commit_ready {
        return None;
    }

    if let Some(best) = belief
        .best_breach_candidate()
        .map(|(r, _)| r)
        .filter(|r| !failed_rooms.contains(r))
    {
        return Some(best);
    }

    let baseline = belief.compute_baseline()?;
    let mut ranked: Vec<(String, f32)> = belief
        .rooms
        .keys()
        .filter(|n| !failed_rooms.contains(*n))
        .map(|n| (n.clone(), belief.room_anomaly_score(n, &baseline)))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.into_iter().next().map(|(name, _)| name)
}

fn build_planner_snapshot(ctx: &ExecCtx, hunt_active_or_warning: bool) -> PlannerSnapshot {
    let breach_room = if ctx.state.force_roam_before_recommit {
        confirmed_or_sighted_breach_room(ctx.belief)
    } else {
        pick_committed_breach_room(
            ctx.belief,
            &ctx.state.failed_breach_rooms,
            ctx.state.roams_completed,
            ctx.blueprint.rooms.len(),
        )
    };
    let breach_xy = breach_room
        .as_deref()
        .and_then(|r| ctx.blueprint.rooms.get(r))
        .map(|n| n.centroid);
    let van_xy = ctx
        .blueprint
        .van_pos
        .as_ref()
        .map(|p| Vec2::new(p.x as f32, p.y as f32))
        .or_else(|| ctx.state.known_van_entry.map(|(_, p)| Vec2::new(p.x, p.y)));
    let player_xy = Vec2::new(ctx.player_pos.x, ctx.player_pos.y);

    let compatible = ctx.belief.journal.compatible_ghosts();
    let deduced_ghost = (compatible.len() == 1).then(|| compatible[0].name().to_string());

    let mut remaining_evs = HashSet::new();
    if compatible.len() > 1 {
        let active = ctx.belief.journal.active_confirmed();
        for g in &compatible {
            for ev in g.evidences() {
                if !active.contains(&ev) && !ctx.belief.journal.ruled_out.contains(&ev) {
                    remaining_evs.insert(ev);
                }
            }
        }
    }
    let mut remaining_discriminating_evidences: Vec<Evidence> = remaining_evs.into_iter().collect();
    remaining_discriminating_evidences.sort_by_key(|e| e.name());

    let can_craft_repellent = ctx
        .env
        .q_craft_tracker
        .iter()
        .next()
        .is_none_or(|c| c.can_craft());
    let has_usable_repellent = has_usable_flask(ctx.gear, ctx.q_gear);
    let cur_z = ctx.player_pos.z.round() as i32;
    let rt = ctx.env.room_topology.as_deref();
    let non_breach_hiding_room = ctx
        .state
        .known_hiding_spots
        .values()
        .filter(|s| s.pos.z.round() as i32 == cur_z)
        .filter_map(|s| {
            let room = rt.and_then(|r| r.room_tiles.get(&s.pos.to_board_position()))?;
            (Some(room.as_str()) != breach_room.as_deref()).then_some((s.pos, room.clone()))
        })
        .min_by(|a, b| {
            ctx.player_pos
                .distance(&a.0)
                .total_cmp(&ctx.player_pos.distance(&b.0))
        })
        .map(|(_, r)| r);

    let suppressed_light_rooms = ctx
        .belief
        .rooms
        .iter()
        .filter(|(n, rb)| {
            rb.is_light_suppressed(ctx.now_secs)
                || ctx.belief.radio.is_lights_off_requested(n, ctx.now_secs)
        })
        .map(|(n, _)| n.clone())
        .collect();

    PlannerSnapshot {
        equipped: ctx.state.equipped,
        ghost_expelled: ctx.state.ghost_expelled,
        deduced_ghost,
        has_usable_repellent,
        can_craft_repellent,
        repellent_exhausted: !has_usable_repellent && !can_craft_repellent,
        hunt_active_or_warning,
        taking_hunt_damage: ctx.now_secs < ctx.state.taking_damage_until_secs,
        has_sage_ready: find_ready_sage(ctx.gear, ctx.q_gear).is_some(),
        dist_to_van_tiles: van_xy.map_or(0.0, |v| player_xy.distance(v)),
        path_to_van_crosses_breach: van_xy
            .is_some_and(|v| path_crosses_breach(player_xy, v, breach_xy)),
        has_non_breach_hiding_spot: non_breach_hiding_room,
        health: ctx.vitals.map_or(100.0, |v| v.health),
        sanity: ctx.vitals.map_or(100.0, |v| v.sanity),
        asphyxia_immediate: ctx.vitals.map_or(0.0, |v| v.asphyxia_immediate),
        asphyxia_acute: ctx.vitals.map_or(0.0, |v| v.asphyxia_acute),
        asphyxia_chronic: ctx.vitals.map_or(0.0, |v| v.asphyxia_chronic),
        in_truck: ctx.in_truck_now,
        post_hunt_recovery_pending: ctx.state.post_hunt_recovery_pending,
        teammate_regroup_requested: ctx.belief.radio.regroup_requested,
        breach_room: breach_room.clone(),
        roams_completed: ctx.state.roams_completed,
        max_roams: DEFAULT_MAX_ROAMS,
        top_20_rooms: ctx.belief.top_20_percent_anomalous_rooms(),
        all_roam_rooms: if ctx.state.roams_completed == 0 {
            ctx.blueprint.spine_rooms()
        } else {
            let hot_spine: Vec<String> = ctx
                .belief
                .top_20_percent_anomalous_rooms()
                .into_iter()
                .filter(|r| ctx.blueprint.room_degree(r) >= 2)
                .collect();
            let leaves = ctx.blueprint.adjacent_leaf_rooms(&hot_spine);
            if !leaves.is_empty() {
                leaves
            } else {
                ctx.blueprint.rooms.keys().cloned().collect()
            }
        },
        current_roam_in_progress: ctx.state.current_roam.as_ref().map(|r| {
            SkillRequest::ExecuteRoam {
                roam_idx: r.roam_idx,
                target_rooms: r.tour.clone(),
                purpose: r.purpose,
            }
        }),
        next_unstaged_tool: {
            // Only drop passive sensors once the breach room is actually visually sighted
            // or teammate-reported — never dump tools in an unsighted hallway.
            let breach_locked = breach_room
                .as_deref()
                .is_some_and(|r| is_breach_confirmed_or_sighted(ctx.belief, r));
            if breach_locked {
                let carried = carried_kinds(ctx.gear, ctx.q_gear);
                let confirmed = ctx.belief.journal.active_confirmed();
                plan_next_stage_tool(
                    &ctx.belief.tool_stages,
                    &ctx.belief.journal.available_tools,
                    &carried,
                    &ctx.state.deployed_on_breach_tools,
                    &confirmed,
                    &ctx.belief.journal.ruled_out,
                )
                .map(|plan| (plan.tool, plan.requires_dark_room))
            } else {
                None
            }
        },
        remaining_discriminating_evidences,
        ghost_contained: {
            let is_large = ctx.blueprint.rooms.len() >= 10;
            let breach_locked = breach_room
                .as_deref()
                .is_some_and(|r| is_breach_confirmed_or_sighted(ctx.belief, r));
            // Only haul Attractive haunted objects toward a visually sighted / radio-confirmed
            // breach — herding toward an unsighted hallway pulls the ghost away from the real breach!
            if is_large && breach_locked && !ctx.state.haunted_herding_done {
                let breach_floor = breach_room
                    .as_deref()
                    .and_then(|r| ctx.blueprint.rooms.get(r))
                    .map(|rn| rn.floor_z);
                let breach_xy_opt = ctx
                    .belief
                    .sighted_breach_room
                    .as_ref()
                    .map(|(_, p, _)| Vec2::new(p.x, p.y))
                    .or(breach_xy);
                let has_distant_attractive = ctx.belief.haunted_objects.iter().any(|ho| {
                    ho.polarity == crate::theo::belief::HauntedPolarity::Attractive
                        && !ho.relocated
                        && !ctx.state.herding.skipped_entities.contains(&ho.entity_bits)
                        && (breach_floor.is_none_or(|bf| ho.pos.z as i32 != bf)
                            || breach_xy_opt.is_some_and(|bxy| {
                                Vec2::new(ho.pos.x as f32, ho.pos.y as f32).distance(bxy)
                                    > crate::theo::herding::HERD_DROP_MAX_BREACH_DIST
                            }))
                });
                let ghost_absent_long_enough = ctx.state.scan_evidence_elapsed_secs >= 25.0
                    && ctx.state.visible_ghost_pos.is_none();
                if has_distant_attractive || ghost_absent_long_enough {
                    Some(false)
                } else {
                    None
                }
            } else {
                None
            }
        },
        haunted_herding_done: ctx.state.haunted_herding_done,
        is_large_map: ctx.blueprint.rooms.len() >= 10,
        breaker_likely_off: ctx.state.breaker_likely_off,
        transit_spine_rooms: ctx.blueprint.transit_spine.clone(),
        lit_hub_rooms: ctx.state.lit_hub_rooms.iter().cloned().collect(),
        suppressed_light_rooms,
        walkie_active: ctx.state.walkie_active,
        available_tools: ctx.belief.journal.available_tools.clone(),
        hunt_near_ghost_or_expelling: ctx.state.current_phase == "bait_and_expel"
            || ctx.state.visible_ghost_pos.is_some_and(|gp| {
                (gp.z.round() as i32) == cur_z && player_xy.distance(Vec2::new(gp.x, gp.y)) <= 10.0
            }),
        asphyxia_cooldown_active: ctx.state.asphyxia_recovery_cooldown_secs > 0.0,
        sanity_retreat_cooldown_active: ctx.state.sanity_retreat_cooldown_secs > 0.0,
        asphyxia_recovery_pending: ctx.state.asphyxia_recovery_pending,
        sanity_recovery_pending: ctx.state.sanity_recovery_pending,
        health_recovery_pending: ctx.state.health_recovery_pending,
        health_retreat_cooldown_active: ctx.state.health_retreat_cooldown_secs > 0.0,
        low_battery_needs_recharge: ctx.state.low_battery_needs_recharge,
        battery_recovery_pending: ctx.state.battery_recovery_pending,
        battery_retreat_cooldown_active: ctx.state.battery_retreat_cooldown_secs > 0.0,
        has_held_item: ctx.gear.is_some_and(|g| g.held_item.is_some()),
    }
}

fn find_clear_drop_nudge_dir(env: &DirectorEnvParams, player_pos: Position) -> Option<Vec2> {
    let base = player_pos.to_board_position();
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
            x: base.x + dx,
            y: base.y + dy,
            z: base.z,
        };
        if is_tile_non_stair_walkable(env, &cand) {
            return Some(Vec2::new(dx as f32, dy as f32).normalize());
        }
    }
    None
}

fn vec3_to_board_pos(v: Vec3) -> BoardPosition {
    BoardPosition {
        x: v.x.round() as i64,
        y: v.y.round() as i64,
        z: v.z.round() as i64,
    }
}

fn is_tile_walkable(env: &DirectorEnvParams, bp: BoardPosition) -> bool {
    match (env.board_topology.as_ref(), env.board_collision.as_ref()) {
        (Some(bt), Some(bc)) => bp
            .ndidx_checked(bt.map_size)
            .and_then(|idx| bc.0.get(idx))
            .is_some_and(|c| c.player_free),
        _ => false,
    }
}

fn is_tile_non_stair_walkable(env: &DirectorEnvParams, bp: &BoardPosition) -> bool {
    match (env.board_topology.as_ref(), env.board_collision.as_ref()) {
        (Some(bt), Some(bc)) => bp
            .ndidx_checked(bt.map_size)
            .and_then(|idx| bc.0.get(idx))
            .is_some_and(|c| c.player_free && c.stair_offset == 0),
        _ => false,
    }
}

fn is_tile_safe_stage_spot(
    env: &DirectorEnvParams,
    blueprint: &ArchitecturalBlueprint,
    room: &str,
    bp: &BoardPosition,
) -> bool {
    if !is_tile_non_stair_walkable(env, bp) {
        return false;
    }
    if env
        .room_topology
        .as_ref()
        .is_some_and(|rt| rt.room_tiles.get(bp).map(String::as_str) != Some(room))
    {
        return false;
    }
    if blueprint.doors.iter().any(|d| d.pos == *bp) {
        return false;
    }
    !blueprint
        .stairs
        .iter()
        .any(|s| s.entry_pos == *bp || s.landing_pos == *bp)
}

fn step_navigator_to(
    ctx: &mut ExecCtx,
    target: NavTarget,
    is_tense: bool,
    is_emergency: bool,
) -> NavStatus {
    let pos_v3 = Vec3::new(ctx.player_pos.x, ctx.player_pos.y, ctx.player_pos.z);
    let cur_room = ctx
        .env
        .room_topology
        .as_ref()
        .and_then(|rt| rt.room_tiles.get(&ctx.player_pos.to_board_position()))
        .map(String::as_str);
    let walkable_fn = |bp: BoardPosition| is_tile_walkable(ctx.env, bp);
    let door_is_open_fn = |id: u64| ctx.belief.doors.get(&id).and_then(|d| d.is_open);

    let status = ctx.state.nav.step(
        ctx.blueprint,
        target,
        crate::theo::navigator::NavStepInput {
            player_pos: pos_v3,
            current_room: cur_room,
            stamina_pct: ctx.stamina_pct,
            is_tense,
            is_emergency,
            dt_secs: ctx.dt,
            now_secs: ctx.now_secs,
            walkable_fn: &walkable_fn,
            door_is_open_fn: &door_is_open_fn,
        },
    );

    match &status {
        NavStatus::Moving {
            move_dir,
            aim_dir,
            should_sprint,
            interact_door,
        } => {
            ctx.player_input.movement = *move_dir;
            ctx.player_input.run = *should_sprint;
            let target_aim = if aim_dir.length_squared() > 1e-4 {
                aim_dir.normalize()
            } else {
                ctx.state.current_aim_unit
            };
            let aim = smooth_aim_unit(ctx.state.current_aim_unit, target_aim, ctx.dt, 7.5);
            ctx.state.current_aim_unit = aim;
            let scaled = aim * 200.0;
            ctx.player_input.aim_direction = scaled;
            ctx.dir.dx = scaled.x;
            ctx.dir.dy = scaled.y;
            ctx.dir.dz = 0.0;
            ctx.state.last_interact_door = *interact_door;
            if let Some(door_id) = interact_door
                && ctx.state.interact_cooldown_secs <= 0.0
            {
                ctx.player_input.interact = true;
                ctx.player_input.interact_target = Some(Entity::from_bits(*door_id));
                ctx.state.interact_cooldown_secs = 0.4;
            }
        }
        NavStatus::Arrived | NavStatus::Blocked { .. } => {
            ctx.player_input.movement = Vec2::ZERO;
            ctx.player_input.run = false;
        }
    }
    status
}

fn select_next_pack_kind(
    allowed: &[GearKind],
    carried: &HashSet<GearKind>,
    van_buttons: &[GearKind],
    docked_kinds: &HashSet<GearKind>,
) -> Option<GearKind> {
    KIT_PRIORITY.iter().copied().find(|k| {
        (allowed.is_empty() || allowed.contains(k))
            && !carried.contains(k)
            && van_buttons.contains(k)
            && docked_kinds.contains(k)
    })
}

fn exec_pack_kit(ctx: &mut ExecCtx) {
    let carried = carried_kinds(ctx.gear, ctx.q_gear);
    let has_slot = ctx
        .gear
        .is_some_and(|g| !g.is_belt_full() || !g.is_backpack_full());
    let allowed = ctx
        .env
        .difficulty
        .as_ref()
        .map(|d| d.0.truck_gear())
        .unwrap_or_default();
    let docked_kinds: HashSet<GearKind> = ctx.ui.q_docked_van.iter().copied().collect();

    if !ctx.in_truck_now {
        let missing_truck_tool = KIT_PRIORITY.iter().any(|k| {
            (allowed.is_empty() || allowed.contains(k))
                && !carried.contains(k)
                && docked_kinds.contains(k)
        });
        if missing_truck_tool
            && has_slot
            && !ctx.state.pack_attempted_in_truck
            && ctx.state.pack_cursor < 25.0
        {
            ctx.state.pack_cursor += ctx.dt;
            let status = step_navigator_to(ctx, NavTarget::ExteriorVan, false, false);
            if (matches!(status, NavStatus::Arrived)
                || ctx
                    .state
                    .known_van_entry
                    .is_some_and(|(_, vp)| ctx.player_pos.distance_zf(&vp, 6.0) <= 1.45))
                && ctx.state.interact_cooldown_secs <= 0.0
            {
                ctx.player_input.interact = true;
                ctx.player_input.interact_target = ctx.state.known_van_entry.map(|(e, _)| e);
                ctx.state.interact_cooldown_secs = 0.6;
            }
            return;
        }
        ctx.state.equipped = true;
        return;
    }

    ctx.state.pack_attempted_in_truck = true;
    ctx.state.pack_cursor += ctx.dt;

    let van_button_kinds: Vec<GearKind> = ctx.ui.q_van_buttons.iter().map(|(_, vb)| vb.0).collect();
    let next_kind = select_next_pack_kind(&allowed, &carried, &van_button_kinds, &docked_kinds);
    if next_kind.is_none() || !has_slot || ctx.state.pack_cursor >= 14.0 {
        if ctx.state.truck_exit_cooldown_secs <= 0.0 {
            click_exit_truck(ctx.ui, ctx.action_state);
            ctx.state.truck_exit_cooldown_secs = 0.8;
        }
        ctx.state.equipped = true;
        return;
    }
    if let Some((tab_ent, tab)) = ctx
        .ui
        .q_tabs
        .iter()
        .find(|(_, t)| t.contents == TabContents::Loadout)
        && !matches!(tab.state, TabState::Selected)
    {
        if !matches!(tab.state, TabState::Disabled) {
            ctx.action_state
                .pending_button_presses
                .push((tab_ent, None, true));
        }
        return;
    }
    if let Some(kind) = next_kind
        && let Some((btn_ent, _)) = ctx.ui.q_van_buttons.iter().find(|(_, vb)| vb.0 == kind)
    {
        ctx.action_state
            .pending_button_presses
            .push((btn_ent, None, false));
    }
}

fn exec_execute_roam(
    ctx: &mut ExecCtx,
    roam_idx: u32,
    target_rooms: Vec<String>,
    purpose: RoamPurpose,
) {
    let cur_room = ctx.env.room_topology.as_ref().and_then(|rt| {
        rt.room_tiles
            .get(&ctx.player_pos.to_board_position())
            .cloned()
    });

    if ctx
        .state
        .current_roam
        .as_ref()
        .is_none_or(|r| r.roam_idx != roam_idx)
    {
        let mut expanded_targets = target_rooms;
        if purpose == RoamPurpose::ContrastRefinement {
            let hot_spine: Vec<String> = expanded_targets
                .iter()
                .filter(|r| ctx.blueprint.room_degree(r) >= 2)
                .cloned()
                .collect();
            let leaf_candidates = ctx.blueprint.adjacent_leaf_rooms(&hot_spine);
            if !leaf_candidates.is_empty() {
                expanded_targets = leaf_candidates;
            } else {
                let cur_z = ctx.player_pos.z.round() as i32;
                for (rname, node) in &ctx.blueprint.rooms {
                    let unsampled = ctx
                        .belief
                        .rooms
                        .get(rname)
                        .is_none_or(|rb| rb.roams_sampled == 0);
                    if (unsampled || node.floor_z != cur_z)
                        && !ctx.state.failed_breach_rooms.contains(rname)
                        && !expanded_targets.contains(rname)
                    {
                        expanded_targets.push(rname.clone());
                    }
                }
            }
        } else if purpose == RoamPurpose::Baseline && roam_idx > 1 {
            let unvisited: Vec<String> = expanded_targets
                .iter()
                .filter(|rname| {
                    ctx.belief
                        .rooms
                        .get(*rname)
                        .is_none_or(|rb| rb.roams_sampled == 0)
                        && !ctx.state.failed_breach_rooms.contains(*rname)
                })
                .cloned()
                .collect();
            if !unvisited.is_empty() {
                expanded_targets = unvisited;
            }
        }
        let tour = if ctx.state.force_roam_before_recommit
            && !ctx.state.failed_breach_rooms.is_empty()
        {
            // A hot spine/candidate room timed out without sighting the breach:
            // drill directly into its adjacent unfailed leaf rooms (and unsampled same-floor rooms)
            // rather than re-running the spine-only circuit (which excludes leaf rooms!).
            let failed_vec: Vec<String> = ctx.state.failed_breach_rooms.iter().cloned().collect();
            let mut drill: Vec<String> = ctx
                .blueprint
                .adjacent_leaf_rooms(&failed_vec)
                .into_iter()
                .filter(|r| !ctx.state.failed_breach_rooms.contains(r))
                .collect();
            // Also include any unvisited rooms on the failed room's floor (e.g. degree>=2 wings
            // like Room C2/C3/C4 that were never reached if Roam 1 exited early).
            let hot_floors: HashSet<i32> = failed_vec
                .iter()
                .filter_map(|r| ctx.blueprint.rooms.get(r).map(|n| n.floor_z))
                .collect();
            for (rname, node) in &ctx.blueprint.rooms {
                let on_hot_floor = hot_floors.contains(&node.floor_z);
                let unsampled = ctx
                    .belief
                    .rooms
                    .get(rname)
                    .is_none_or(|rb| rb.roams_sampled == 0);
                if on_hot_floor
                    && unsampled
                    && !ctx.state.failed_breach_rooms.contains(rname)
                    && !drill.contains(rname)
                {
                    drill.push(rname.clone());
                }
            }
            if drill.is_empty() {
                let cur_z = ctx.player_pos.z.round() as i32;
                drill = ctx
                    .blueprint
                    .rooms
                    .iter()
                    .filter(|(rname, node)| {
                        node.floor_z == cur_z
                            && !ctx.state.failed_breach_rooms.contains(*rname)
                            && ctx
                                .belief
                                .rooms
                                .get(*rname)
                                .is_none_or(|rb| rb.roams_sampled == 0)
                    })
                    .map(|(rname, _)| rname.clone())
                    .collect();
            }
            if drill.is_empty() {
                drill = ctx
                    .blueprint
                    .rooms
                    .keys()
                    .filter(|rname| !ctx.state.failed_breach_rooms.contains(*rname))
                    .cloned()
                    .collect();
            }
            ctx.blueprint.plan_roam_tour_from(
                cur_room.as_deref(),
                Some(ctx.player_pos.to_board_position()),
                &drill,
            )
        } else if purpose == RoamPurpose::Baseline && roam_idx == 1 {
            let mut spine = ctx.blueprint.plan_spine_circuit_from(
                cur_room.as_deref(),
                Some(ctx.player_pos.to_board_position()),
            );
            spine.retain(|r| !ctx.state.failed_breach_rooms.contains(r));
            spine
        } else {
            let mut filtered: Vec<String> = expanded_targets
                .into_iter()
                .filter(|r| !ctx.state.failed_breach_rooms.contains(r))
                .collect();
            if filtered.is_empty() {
                filtered = ctx.blueprint.rooms.keys().cloned().collect();
            }
            ctx.blueprint.plan_roam_tour_from(
                cur_room.as_deref(),
                Some(ctx.player_pos.to_board_position()),
                &filtered,
            )
        };
        let initial_waypoints = tour
            .first()
            .map(|r| {
                ctx.blueprint
                    .room_roam_waypoints_from(r, Some(ctx.player_pos.to_board_position()))
            })
            .unwrap_or_default();
        ctx.state.current_roam = Some(RoamProgress {
            roam_idx,
            purpose,
            tour,
            cursor: 0,
            waypoints: initial_waypoints,
            waypoint_cursor: 0,
            reached_any_room: false,
        });
        ctx.state.roam_dwell_secs = 0.0;
    }

    // Keep Thermometer + EMFMeter ALWAYS on the belt during Phase 1 sweeping (never bumped
    // behind Flashlight), and hold UVTorch ON in hand (if carried) so haunted objects are
    // memorized passively while sweeping.
    let sensor_missing_from_belt = |kind: GearKind| -> bool {
        ctx.gear.is_some_and(|g| {
            let on_belt = g.belt.iter().any(|s| {
                s.is_some_and(|e| {
                    ctx.q_gear
                        .get(e)
                        .ok()
                        .and_then(|(_, _, gk, _, _, _)| gk.copied())
                        == Some(kind)
                })
            });
            let in_bag = g.backpack.iter().any(|s| {
                s.is_some_and(|e| {
                    ctx.q_gear
                        .get(e)
                        .ok()
                        .and_then(|(_, _, gk, _, _, _)| gk.copied())
                        == Some(kind)
                })
            });
            !on_belt && in_bag
        })
    };
    let is_interesting = cur_room
        .as_deref()
        .is_some_and(|r| ctx.belief.is_room_reading_interesting(r));

    if sensor_missing_from_belt(GearKind::Thermometer) {
        let _ = equip_tool(ctx, GearKind::Thermometer);
    } else if sensor_missing_from_belt(GearKind::EMFMeter) {
        let _ = equip_tool(ctx, GearKind::EMFMeter);
    } else {
        let has_thermo = has_gear_kind(ctx.gear, ctx.q_gear, GearKind::Thermometer);
        let has_uv = has_gear_kind(ctx.gear, ctx.q_gear, GearKind::UVTorch);
        let desired_hand = select_roam_hand_tool(is_interesting, has_thermo, has_uv);
        ensure_belt_sensors_on(
            ctx.gear,
            ctx.q_gear,
            ctx.player_input,
            ctx.state,
            desired_hand.is_none(),
        );
        if let Some(hand_tool) = desired_hand
            && equip_tool(ctx, hand_tool)
            && let Some(active) = ctx.gear.and_then(|g| g.resolved_active_hand())
            && ctx
                .q_gear
                .get(active)
                .ok()
                .and_then(|(tog, ..)| tog)
                .is_some_and(|t| !t.is_on)
            && ctx.state.interact_cooldown_secs <= 0.0
        {
            ctx.player_input.use_right_hand = true;
            ctx.state.interact_cooldown_secs = 0.4;
        }
    }

    if ctx.state.roam_backoff_secs > 0.0 {
        let cur_z = ctx.player_pos.z.round() as i32;
        if cur_room.is_none()
            && let Some(entry_tile) =
                pick_exterior_entry_tile(ctx.blueprint, cur_z, ctx.state.roam_backoff_attempts)
        {
            let _ = step_navigator_to(ctx, NavTarget::Tile(entry_tile), false, false);
            return;
        }
        ctx.player_input.movement = Vec2::ZERO;
        ctx.player_input.run = false;
        return;
    }

    // Mirrored-p50 cold-spot interrupt: once we have a baseline (>= 6 rooms), immediately
    // prioritize a >= 3.0σ cold room (or the unvisited side rooms of a >= 3.0σ corridor)
    // before finishing the rest of the map tour.
    if ctx.belief.sighted_breach_room.is_none()
        && let Some((cold_room, cold_temp, cold_z)) = ctx.belief.coldest_unhandled_cold_spot()
    {
        let is_hub = ctx.blueprint.room_degree(&cold_room) >= 2;
        let mut priority: Vec<String> = if is_hub {
            ctx.blueprint
                .adjacent_leaf_rooms(std::slice::from_ref(&cold_room))
                .into_iter()
                .filter(|r| {
                    !ctx.state.failed_breach_rooms.contains(r)
                        && !ctx.state.blocked_cold_spot_rooms.contains(r)
                        && ctx
                            .belief
                            .rooms
                            .get(r)
                            .is_none_or(|rb| rb.roams_sampled == 0)
                })
                .collect()
        } else if !ctx.state.failed_breach_rooms.contains(&cold_room)
            && !ctx.state.blocked_cold_spot_rooms.contains(&cold_room)
        {
            vec![cold_room.clone()]
        } else {
            Vec::new()
        };
        if priority.is_empty() {
            ctx.belief.mark_cold_spot_checked(&cold_room);
            ctx.state.active_cold_spot_room = None;
        } else {
            let player_bp = ctx.player_pos.to_board_position();
            let player_xy = Vec2::new(player_bp.x as f32, player_bp.y as f32);
            priority.sort_by(|a, b| {
                let da = ctx
                    .blueprint
                    .rooms
                    .get(a)
                    .map_or(f32::INFINITY, |n| n.centroid.distance(player_xy));
                let db = ctx
                    .blueprint
                    .rooms
                    .get(b)
                    .map_or(f32::INFINITY, |n| n.centroid.distance(player_xy));
                da.total_cmp(&db).then_with(|| a.cmp(b))
            });
            let needs_splice = ctx
                .state
                .current_roam
                .as_ref()
                .and_then(|r| r.tour.get(r.cursor))
                .is_none_or(|cur| !priority.contains(cur));
            if needs_splice && let Some(ref mut r) = ctx.state.current_roam {
                ctx.state.active_cold_spot_room = Some(cold_room.clone());
                info!(
                    "THEO_COLD_SPOT: interrupting tour for room='{}' ({:.1}°C, {:.1}σ) -> prioritizing {:?}",
                    cold_room, cold_temp, cold_z, priority
                );
                let mut head = r.tour[..r.cursor].to_vec();
                let mut tail: Vec<String> = r.tour[r.cursor..]
                    .iter()
                    .filter(|name| !priority.contains(*name))
                    .cloned()
                    .collect();
                head.extend(priority);
                head.append(&mut tail);
                r.tour = head;
                r.waypoint_cursor = 0;
                r.waypoints = r
                    .tour
                    .get(r.cursor)
                    .map(|name| {
                        ctx.blueprint
                            .room_roam_waypoints_from(name, Some(player_bp))
                    })
                    .unwrap_or_default();
                ctx.state.roam_dwell_secs = 0.0;
            }
        }
    }

    let Some(target_room) = ctx
        .state
        .current_roam
        .as_ref()
        .and_then(|r| r.tour.get(r.cursor).cloned())
    else {
        let reached_any = ctx
            .state
            .current_roam
            .as_ref()
            .is_some_and(|r| r.reached_any_room);
        if should_complete_roam(reached_any) {
            ctx.state.roams_completed = ctx.state.roams_completed.max(roam_idx);
            ctx.belief.current_roam = ctx.state.roams_completed;
            ctx.state.current_roam = None;
            ctx.state.force_roam_before_recommit = false;
        } else {
            // All targets blocked without reaching any room: back off cleanly and cycle entry candidates.
            ctx.state.roam_backoff_secs = 2.0;
            ctx.state.roam_backoff_attempts = ctx.state.roam_backoff_attempts.wrapping_add(1);
            ctx.state.nav.clear();
            if let Some(ref mut r) = ctx.state.current_roam {
                r.cursor = 0;
                r.waypoint_cursor = 0;
                r.waypoints = r
                    .tour
                    .first()
                    .map(|name| {
                        ctx.blueprint.room_roam_waypoints_from(
                            name,
                            Some(ctx.player_pos.to_board_position()),
                        )
                    })
                    .unwrap_or_default();
            }
        }
        return;
    };

    let active_waypoint = ctx
        .state
        .current_roam
        .as_ref()
        .and_then(|r| r.waypoints.get(r.waypoint_cursor).cloned());
    let is_interesting = cur_room
        .as_deref()
        .is_some_and(|r| ctx.belief.is_room_reading_interesting(r));
    let nav_target = match active_waypoint {
        Some(wp) => NavTarget::Tile(wp),
        None => NavTarget::Room {
            name: target_room.clone(),
            tile: None,
        },
    };
    let status = step_navigator_to(ctx, nav_target, is_interesting, false);
    if matches!(status, NavStatus::Moving { .. }) {
        ctx.player_input.run = should_sprint_during_roam(is_interesting, ctx.stamina_pct);
    }

    if matches!(status, NavStatus::Blocked { .. }) {
        let mut advance_room = false;
        if let Some(ref mut r) = ctx.state.current_roam {
            if r.waypoint_cursor + 1 < r.waypoints.len() {
                r.waypoint_cursor += 1;
            } else {
                advance_room = true;
                r.cursor += 1;
                r.waypoint_cursor = 0;
                r.waypoints = r
                    .tour
                    .get(r.cursor)
                    .map(|name| {
                        ctx.blueprint.room_roam_waypoints_from(
                            name,
                            Some(ctx.player_pos.to_board_position()),
                        )
                    })
                    .unwrap_or_default();
            }
        }
        if advance_room {
            let is_hub = ctx.blueprint.room_degree(&target_room) >= 2;
            record_blocked_cold_spot(ctx.state, ctx.belief, &target_room, is_hub);
        }
        ctx.state.roam_dwell_secs = 0.0;
        return;
    }
    if cur_room.as_deref() == Some(target_room.as_str()) {
        if let Some(ref mut r) = ctx.state.current_roam {
            r.reached_any_room = true;
        }
        // On a large spine room with doorway-adjacent waypoints, smoothly advance along the loop.
        let has_more_waypoints = ctx
            .state
            .current_roam
            .as_ref()
            .is_some_and(|r| r.waypoint_cursor + 1 < r.waypoints.len());
        if matches!(status, NavStatus::Arrived) && has_more_waypoints {
            if let Some(ref mut r) = ctx.state.current_roam {
                r.waypoint_cursor += 1;
            }
            ctx.state.roam_dwell_secs = 0.0;
            return;
        }

        ctx.state.roam_dwell_secs += ctx.dt;
        let is_cold_spot = ctx
            .belief
            .room_cold_sigma(&target_room)
            .is_some_and(|z| z >= crate::theo::belief::COLD_SPOT_Z_THRESHOLD);
        let required = if is_cold_spot {
            4.5
        } else if ctx.belief.is_temp_falling_fast(&target_room) {
            3.0
        } else if is_interesting {
            2.2
        } else {
            0.35
        };
        if matches!(status, NavStatus::Arrived) && ctx.state.roam_dwell_secs >= required {
            if is_cold_spot {
                ctx.belief.mark_cold_spot_checked(&target_room);
            }
            if let Some(ref mut r) = ctx.state.current_roam {
                r.cursor += 1;
                r.waypoint_cursor = 0;
                r.waypoints = r
                    .tour
                    .get(r.cursor)
                    .map(|name| {
                        ctx.blueprint.room_roam_waypoints_from(
                            name,
                            Some(ctx.player_pos.to_board_position()),
                        )
                    })
                    .unwrap_or_default();
            }
            ctx.state.roam_dwell_secs = 0.0;
        }
    }
}

fn exec_locate_and_move_haunted_objects(ctx: &mut ExecCtx, breach_room: &str) {
    use crate::theo::herding::{
        HERD_DROP_RANGE_TILES, HERD_GRAB_RANGE_TILES, HERD_ROOM_DWELL_SECS, HerdingAction,
        build_sweep_order, pick_adjacent_herd_drop_spot, pick_herd_drop_spot, plan_herding_step,
        select_herding_torch,
    };

    ctx.state.herding.elapsed_secs += ctx.dt;

    // Resolve breach floor/anchor from blueprint + sighted breach belief.
    let breach_floor_z = ctx
        .blueprint
        .rooms
        .get(breach_room)
        .map(|r| r.floor_z)
        .unwrap_or_else(|| ctx.player_pos.z.round() as i32);
    let breach_pos = ctx
        .belief
        .sighted_breach_room
        .as_ref()
        .filter(|(r, _, _)| r == breach_room)
        .map(|(_, p, _)| vec3_to_board_pos(*p))
        .or_else(|| {
            ctx.blueprint.rooms.get(breach_room).map(|r| BoardPosition {
                x: r.centroid.x.round() as i64,
                y: r.centroid.y.round() as i64,
                z: i64::from(r.floor_z),
            })
        })
        .unwrap_or_else(|| ctx.player_pos.to_board_position());

    ctx.state.herding.max_duration_secs =
        crate::theo::herding::max_herding_duration_secs(ctx.blueprint.rooms.len());
    if ctx.state.herding.sweep_rooms.is_empty() {
        ctx.state.herding.sweep_rooms =
            build_sweep_order(ctx.blueprint, breach_room, breach_floor_z);
        crate::theo::herding::reorder_remaining_sweep(
            &mut ctx.state.herding,
            ctx.blueprint,
            breach_floor_z,
        );
    }

    // Sync carrying/drop state strictly with actual PlayerGear.held_item (never optimistic).
    let actual_held_bits = ctx
        .gear
        .and_then(|g| g.held_item.as_ref())
        .map(|h| h.entity.to_bits());
    crate::theo::herding::confirm_herding_drop(
        &mut ctx.state.herding,
        ctx.belief,
        actual_held_bits,
    );

    // Choose a spaced 3-8 tile drop spot (biased toward 8.0 with LoS to breach) when carrying.
    if ctx.state.herding.carrying_entity.is_some() && ctx.state.herding.drop_target.is_none() {
        let walkable = |bp: BoardPosition| is_tile_walkable(ctx.env, bp);
        let los_passable = |bp: BoardPosition| match (
            ctx.env.board_topology.as_ref(),
            ctx.env.board_collision.as_ref(),
        ) {
            (Some(bt), Some(bc)) => bp
                .ndidx_checked(bt.map_size)
                .and_then(|idx| bc.0.get(idx))
                .is_some_and(|c| c.player_free || c.see_through),
            _ => false,
        };
        let has_los = |a: &BoardPosition, b: &BoardPosition| {
            unnavigation_core::pathfinding::has_line_of_sight_with_fn(a, b, &los_passable)
        };
        ctx.state.herding.drop_target = pick_herd_drop_spot(
            breach_pos.clone(),
            &ctx.belief.placed_haunted_objects,
            walkable,
            has_los,
        )
        .or_else(|| {
            pick_adjacent_herd_drop_spot(
                ctx.blueprint,
                breach_room,
                breach_pos.clone(),
                &ctx.belief.placed_haunted_objects,
                walkable,
            )
        });
    }

    let player_xy = Vec2::new(ctx.player_pos.x, ctx.player_pos.y);
    let ready_to_drop_now = ctx.state.herding.carrying_entity.is_some()
        && ctx.state.herding.drop_target.as_ref().is_some_and(|dt| {
            (ctx.player_pos.z - dt.z as f32).abs() <= 0.35
                && player_xy.distance(Vec2::new(dt.x as f32, dt.y as f32)) <= HERD_DROP_RANGE_TILES
        });

    // Equip matching torch ON while handling/hauling a haunted item so camera confirms polarity,
    // EXCEPT on the tick we are dropping so `use_right_hand` never trips `HumanPaceLimiter`.
    if !ready_to_drop_now && let Some(target_bits) = ctx.state.herding.carrying_entity {
        let polarity = ctx
            .belief
            .haunted_objects
            .iter()
            .find(|o| o.entity_bits == target_bits)
            .map(|o| o.polarity)
            .unwrap_or(crate::theo::belief::HauntedPolarity::Attractive);
        let desired_torch = select_herding_torch(
            polarity,
            has_gear_kind(ctx.gear, ctx.q_gear, GearKind::UVTorch),
            has_gear_kind(ctx.gear, ctx.q_gear, GearKind::RedTorch),
            has_gear_kind(ctx.gear, ctx.q_gear, GearKind::Videocam),
        );
        if let Some(torch) = desired_torch
            && equip_tool(ctx, torch)
            && let Some(active) = ctx.gear.and_then(|g| g.resolved_active_hand())
            && ctx
                .q_gear
                .get(active)
                .ok()
                .and_then(|(tog, ..)| tog)
                .is_some_and(|t| !t.is_on)
            && ctx.state.interact_cooldown_secs <= 0.0
        {
            ctx.player_input.use_right_hand = true;
            ctx.state.interact_cooldown_secs = 0.4;
        }
    }

    let action = plan_herding_step(
        &ctx.state.herding,
        ctx.belief,
        player_xy,
        ctx.stamina_pct,
        breach_pos,
        ctx.state.herding.drop_target.clone(),
        |name| ctx.blueprint.rooms.get(name).map(|r| r.centroid),
    );

    match action {
        HerdingAction::Finish => {
            if ctx.gear.is_some_and(|g| g.held_item.is_some()) {
                ctx.player_input.drop = true;
            }
            ctx.state.herding.all_rooms_swept = !ctx.state.herding.sweep_rooms.is_empty()
                && ctx.state.herding.sweep_cursor >= ctx.state.herding.sweep_rooms.len();
            ctx.state.haunted_herding_done = true;
            // Keep sweep_cursor/skipped_entities/relocated_count so reopen resumes unvisited rooms.
            ctx.state.herding.prepare_for_reopen();
            ctx.state.nav.clear();
            ctx.player_input.movement = Vec2::ZERO;
            ctx.player_input.run = false;
        }
        HerdingAction::CarryToDrop {
            drop_tile,
            should_sprint,
        } => {
            let target_xy = Vec2::new(drop_tile.x as f32, drop_tile.y as f32);
            let same_floor = (ctx.player_pos.z - drop_tile.z as f32).abs() <= 0.35;
            let dist = player_xy.distance(target_xy);
            if same_floor && dist <= HERD_DROP_RANGE_TILES {
                ctx.player_input.drop = true;
                ctx.player_input.movement = Vec2::ZERO;
                ctx.player_input.run = false;
                ctx.state.herding.pending_drop_entity = ctx.state.herding.carrying_entity;
                ctx.state.herding.pending_drop_tile = Some(drop_tile);
                ctx.state.herding.drop_denied_secs += ctx.dt;
                if ctx.state.herding.drop_denied_secs >= 1.0 {
                    ctx.state.herding.drop_denied_secs = 0.0;
                    ctx.state.herding.drop_target = None;
                }
            } else {
                let status = step_navigator_to(ctx, NavTarget::Tile(drop_tile), false, false);
                if !should_sprint {
                    ctx.player_input.run = false;
                }
                if matches!(status, NavStatus::Blocked { .. }) {
                    ctx.state.herding.drop_target = None;
                }
            }
        }
        HerdingAction::FetchAttractive {
            entity_bits,
            target_tile,
            should_sprint,
        } => {
            let exact_xy = ctx
                .belief
                .haunted_objects
                .iter()
                .find(|o| o.entity_bits == entity_bits)
                .and_then(|o| o.exact_xy);
            let target_xy =
                exact_xy.unwrap_or_else(|| Vec2::new(target_tile.x as f32, target_tile.y as f32));
            let same_floor = (ctx.player_pos.z - target_tile.z as f32).abs() <= 0.35;
            let dist = player_xy.distance(target_xy);
            if same_floor && dist <= HERD_GRAB_RANGE_TILES {
                ctx.player_input.movement = Vec2::ZERO;
                ctx.player_input.run = false;
                let prev_attempts = ctx
                    .state
                    .herding
                    .fetch_attempts
                    .get(&entity_bits)
                    .copied()
                    .unwrap_or(0);
                // After a missed grab, sweep UVTorch locally so if the ghost just nudged the
                // item 1-2 tiles away, observe_visible_world refreshes exact_xy live.
                if prev_attempts > 0 {
                    if equip_tool(ctx, GearKind::UVTorch)
                        && let Some(active) = ctx.gear.and_then(|g| g.resolved_active_hand())
                        && ctx
                            .q_gear
                            .get(active)
                            .ok()
                            .and_then(|(tog, ..)| tog)
                            .is_some_and(|t| !t.is_on)
                        && ctx.state.interact_cooldown_secs <= 0.0
                    {
                        ctx.player_input.use_right_hand = true;
                        ctx.state.interact_cooldown_secs = 0.25;
                    }
                    let angle = ctx.state.herding.elapsed_secs * 3.2;
                    let aim = Vec2::new(angle.cos(), angle.sin());
                    ctx.state.current_aim_unit = aim;
                    ctx.player_input.aim_direction = aim * 200.0;
                    ctx.dir.dx = aim.x * 200.0;
                    ctx.dir.dy = aim.y * 200.0;
                }
                if ctx.state.interact_cooldown_secs <= 0.0 {
                    if crate::theo::herding::record_fetch_attempt_or_skip_at(
                        &mut ctx.state.herding,
                        entity_bits,
                        Some(target_xy),
                    ) {
                        info!(
                            "THEO_HERDING: skipping entity={} after {} failed grab attempts (stale or unreachable tile {:?})",
                            entity_bits,
                            crate::theo::herding::MAX_FETCH_ATTEMPTS_PER_ENTITY,
                            target_tile
                        );
                    } else {
                        ctx.player_input.grab = true;
                        ctx.player_input.interact_target = Some(Entity::from_bits(entity_bits));
                        ctx.state.interact_cooldown_secs = 0.55;
                        ctx.state.herding.drop_target = None;
                    }
                }
            } else if same_floor && dist <= 1.8 && exact_xy.is_some() {
                // Close final sub-tile gap straight onto the item's exact world XY so
                // `queue_pickup_request`'s strict `< 1.0` radius succeeds reliably.
                let dir_vec = (target_xy - player_xy).normalize_or_zero();
                ctx.player_input.movement = dir_vec;
                ctx.player_input.run = false;
                ctx.state.current_aim_unit = dir_vec;
                ctx.player_input.aim_direction = dir_vec * 200.0;
                ctx.dir.dx = dir_vec.x * 200.0;
                ctx.dir.dy = dir_vec.y * 200.0;
            } else {
                let status = step_navigator_to(ctx, NavTarget::Tile(target_tile), false, false);
                if !should_sprint {
                    ctx.player_input.run = false;
                }
                if matches!(status, NavStatus::Blocked { .. }) {
                    ctx.state.herding.skipped_entities.insert(entity_bits);
                }
            }
        }
        HerdingAction::SweepRoom {
            room,
            should_sprint,
        } => {
            // Equip UVTorch ON so observe_visible_world fairly reveals uv_attractive objects.
            if equip_tool(ctx, GearKind::UVTorch)
                && let Some(active) = ctx.gear.and_then(|g| g.resolved_active_hand())
                && ctx
                    .q_gear
                    .get(active)
                    .ok()
                    .and_then(|(tog, ..)| tog)
                    .is_some_and(|t| !t.is_on)
                && ctx.state.interact_cooldown_secs <= 0.0
            {
                ctx.player_input.use_right_hand = true;
                ctx.state.interact_cooldown_secs = 0.4;
            }

            let cur_room = ctx
                .env
                .room_topology
                .as_deref()
                .and_then(|rt| rt.room_tiles.get(&ctx.player_pos.to_board_position()))
                .map(String::as_str);

            if cur_room == Some(room.as_str()) {
                ctx.state.herding.room_dwell_secs += ctx.dt;
                let angle = ctx.state.herding.room_dwell_secs * 2.2;
                let aim = Vec2::new(angle.cos(), angle.sin());
                ctx.state.current_aim_unit = aim;
                ctx.player_input.aim_direction = aim * 200.0;
                ctx.dir.dx = aim.x * 200.0;
                ctx.dir.dy = aim.y * 200.0;
                ctx.player_input.movement = Vec2::ZERO;
                ctx.player_input.run = false;
                if ctx.state.herding.room_dwell_secs >= HERD_ROOM_DWELL_SECS {
                    ctx.state.herding.room_dwell_secs = 0.0;
                    ctx.state.herding.sweep_cursor += 1;
                }
            } else {
                let status = step_navigator_to(
                    ctx,
                    NavTarget::Room {
                        name: room,
                        tile: None,
                    },
                    false,
                    false,
                );
                if !should_sprint {
                    ctx.player_input.run = false;
                }
                if matches!(status, NavStatus::Blocked { .. }) {
                    ctx.state.herding.room_dwell_secs = 0.0;
                    ctx.state.herding.sweep_cursor += 1;
                }
            }
        }
    }
}

fn exec_stage_tool(ctx: &mut ExecCtx, tool: GearKind, room: &str, requires_dark: bool) {
    if ctx.state.active_stage_tool != Some(tool) {
        ctx.state.active_stage_tool = Some(tool);
        ctx.state.stage_dwell_secs = 0.0;
        ctx.state.stage_attempt_elapsed_secs = 0.0;
        ctx.state.stage_entered_target_room = false;
        ctx.state.stage_drop_tile = None;
    }

    // Never loop on tools already deployed ON near the breach or already resolved in Journal.
    if ctx.state.deployed_on_breach_tools.contains(&tool) {
        ctx.belief.set_tool_stage(tool, ToolStageStatus::Staged);
        ctx.state.active_stage_tool = None;
        ctx.state.stage_drop_tile = None;
        ctx.state.stage_dwell_secs = 0.0;
        ctx.state.stage_attempt_elapsed_secs = 0.0;
        ctx.state.stage_entered_target_room = false;
        return;
    }
    if let Ok(ev) = Evidence::try_from(tool) {
        let confirmed = ctx.belief.journal.active_confirmed();
        if confirmed.contains(&ev) || ctx.belief.journal.ruled_out.contains(&ev) {
            ctx.belief.set_tool_stage(
                tool,
                if confirmed.contains(&ev) {
                    ToolStageStatus::CompletedPositive
                } else {
                    ToolStageStatus::CompletedNegative
                },
            );
            ctx.state.active_stage_tool = None;
            ctx.state.stage_drop_tile = None;
            ctx.state.stage_dwell_secs = 0.0;
            ctx.state.stage_attempt_elapsed_secs = 0.0;
            ctx.state.stage_entered_target_room = false;
            return;
        }
    }

    ctx.state.stage_attempt_elapsed_secs += ctx.dt;
    let timed_out = if ctx.state.stage_entered_target_room {
        should_abort_stage_attempt(ctx.state.stage_attempt_elapsed_secs)
    } else {
        ctx.state.stage_attempt_elapsed_secs >= STAGE_TRAVEL_TIMEOUT_SECS
    };
    if timed_out {
        ctx.belief.set_tool_stage(tool, ToolStageStatus::Skipped);
        ctx.state.active_stage_tool = None;
        ctx.state.stage_drop_tile = None;
        ctx.state.stage_dwell_secs = 0.0;
        ctx.state.stage_attempt_elapsed_secs = 0.0;
        ctx.state.stage_entered_target_room = false;
        ctx.state.nav.clear();
        return;
    }
    if !has_gear_kind(ctx.gear, ctx.q_gear, tool) {
        ctx.belief.set_tool_stage(tool, ToolStageStatus::Skipped);
        ctx.state.active_stage_tool = None;
        ctx.state.stage_attempt_elapsed_secs = 0.0;
        ctx.state.stage_entered_target_room = false;
        return;
    }

    let target_room = if tool == GearKind::SpiritBox {
        let sample_room_lux = |rname: &str| -> f32 {
            ctx.env
                .light_grid
                .as_deref()
                .zip(ctx.blueprint.rooms.get(rname))
                .and_then(|(lg, rn)| {
                    sample_local_lux(
                        lg,
                        Position::new_i64(
                            rn.centroid.x.round() as i64,
                            rn.centroid.y.round() as i64,
                            i64::from(rn.floor_z),
                        ),
                    )
                })
                .unwrap_or(0.5)
        };
        let adj: Vec<(String, f32)> = ctx
            .blueprint
            .doors
            .iter()
            .filter_map(|d| match (d.room_a.as_deref(), d.room_b.as_deref()) {
                (Some(a), Some(b)) if a == room => Some(b.to_string()),
                (Some(a), Some(b)) if b == room => Some(a.to_string()),
                _ => None,
            })
            .map(|r| {
                let lux = sample_room_lux(&r);
                (r, lux)
            })
            .collect();
        pick_dark_room_for_spirit_box(room, sample_room_lux(room), 0.7, &adj)
            .unwrap_or_else(|| room.to_string())
    } else {
        room.to_string()
    };

    if ctx.state.stage_drop_tile.is_none() {
        let anchor = ctx
            .belief
            .sighted_breach_room
            .as_ref()
            .filter(|(r, _, _)| r == &target_room)
            .map(|(_, p, _)| vec3_to_board_pos(*p))
            .filter(|bp| is_tile_safe_stage_spot(ctx.env, ctx.blueprint, &target_room, bp))
            .or_else(|| {
                // If SpiritBox routed to an adjacent dark room, anchor nearest the breach itself.
                let near_xy = ctx
                    .belief
                    .sighted_breach_room
                    .as_ref()
                    .filter(|(r, _, _)| r == room)
                    .map(|(_, p, _)| Vec2::new(p.x, p.y))
                    .or_else(|| ctx.blueprint.rooms.get(room).map(|n| n.centroid))
                    .or_else(|| ctx.blueprint.rooms.get(&target_room).map(|n| n.centroid))
                    .unwrap_or_else(|| Vec2::new(ctx.player_pos.x, ctx.player_pos.y));
                ctx.blueprint.nearest_interior_tile(&target_room, near_xy)
            });
        if let Some(btile) = anchor {
            let env = &*ctx.env;
            let bp_ref = ctx.blueprint;
            let drop_tile =
                compute_stage_drop_tile(btile.clone(), &ctx.state.staged_drop_tiles, |bp| {
                    is_tile_safe_stage_spot(env, bp_ref, &target_room, &bp)
                });
            ctx.state.stage_drop_tile = drop_tile.or_else(|| {
                is_tile_safe_stage_spot(env, bp_ref, &target_room, &btile).then_some(btile)
            });
        }
    }

    let cur_bpos = ctx.player_pos.to_board_position();
    let cur_room = ctx
        .env
        .room_topology
        .as_ref()
        .and_then(|rt| rt.room_tiles.get(&cur_bpos));
    let on_flat_floor = (ctx.player_pos.z - ctx.player_pos.z.round()).abs() <= 0.05;
    let in_target_room =
        cur_room.map(String::as_str) == Some(target_room.as_str()) && on_flat_floor;
    if in_target_room && !ctx.state.stage_entered_target_room {
        ctx.state.stage_entered_target_room = true;
        ctx.state.stage_attempt_elapsed_secs = 0.0;
    }

    let nav_target = NavTarget::Room {
        name: target_room.clone(),
        tile: ctx.state.stage_drop_tile.clone(),
    };
    let status = step_navigator_to(ctx, nav_target, true, false);
    let drop_here_fallback = in_target_room
        && is_tile_non_stair_walkable(ctx.env, &cur_bpos)
        && (matches!(status, NavStatus::Blocked { .. })
            || (ctx.state.stage_entered_target_room
                && ctx.state.stage_attempt_elapsed_secs >= 6.0
                && !matches!(status, NavStatus::Arrived)));
    if drop_here_fallback {
        ctx.player_input.movement = Vec2::ZERO;
        ctx.player_input.run = false;
        ctx.state.stage_drop_tile = Some(cur_bpos);
        ctx.state.nav.clear();
    } else if matches!(status, NavStatus::Blocked { .. }) {
        ctx.belief.set_tool_stage(tool, ToolStageStatus::Skipped);
        ctx.state.active_stage_tool = None;
        ctx.state.stage_drop_tile = None;
        ctx.state.stage_dwell_secs = 0.0;
        ctx.state.stage_attempt_elapsed_secs = 0.0;
        ctx.state.stage_entered_target_room = false;
        return;
    } else if !matches!(status, NavStatus::Arrived) {
        return;
    }

    if requires_dark {
        douse_all_lights(
            ctx.gear,
            ctx.q_gear,
            ctx.player_input,
            ctx.state,
            Some(tool),
        );
        let rt = ctx.env.room_topology.as_deref();
        if ctx.state.interact_cooldown_secs <= 0.0
            && let Some(sw) = ctx
                .state
                .known_switches
                .values()
                .find(|s| {
                    s.is_on == Some(true)
                        && s.pos.z.round() as i32 == ctx.player_pos.z.round() as i32
                        && ctx.player_pos.distance_zf(&s.pos, 6.0) <= 1.4
                        && ctx
                            .state
                            .switch_cooldowns
                            .get(&s.entity_bits)
                            .is_none_or(|&u| ctx.now_secs >= u)
                        && rt
                            .and_then(|r| r.room_tiles.get(&s.pos.to_board_position()))
                            .is_none_or(|rn| rn == &target_room)
                })
                .cloned()
        {
            ctx.player_input.interact = true;
            ctx.player_input.interact_target = Some(Entity::from_bits(sw.entity_bits));
            ctx.state.interact_cooldown_secs = 0.5;
            ctx.state
                .switch_cooldowns
                .insert(sw.entity_bits, ctx.now_secs + 15.0);
            if let Some(rb) = ctx.belief.rooms.get_mut(&target_room) {
                rb.light_suppressed_until_secs = ctx.now_secs + 60.0;
            }
            return;
        }
    }
    if !equip_tool(ctx, tool) {
        return;
    }
    if let Some(active) = ctx.gear.and_then(|g| g.resolved_active_hand())
        && let Ok((tog, _, _, _, _, fl)) = ctx.q_gear.get(active)
        && should_toggle_active_tool_on(is_item_on(tog, fl), ctx.state.interact_cooldown_secs)
    {
        ctx.player_input.use_right_hand = true;
        ctx.state.interact_cooldown_secs = 0.5;
        return;
    }

    ctx.state.stage_dwell_secs += ctx.dt;
    if tool == GearKind::Videocam {
        let angle = ctx.state.stage_dwell_secs * 0.9;
        let pan = Vec2::new(angle.cos(), angle.sin());
        ctx.state.current_aim_unit = pan;
        ctx.player_input.aim_direction = pan * 200.0;
        ctx.dir.dx = pan.x * 200.0;
        ctx.dir.dy = pan.y * 200.0;
    }
    if ctx.state.stage_dwell_secs < staging_dwell_secs(tool) {
        return;
    }

    let has_known_breach = is_breach_confirmed_or_sighted(ctx.belief, room);
    if should_drop_staged_tool_now(tool, has_known_breach, ctx.state.roams_completed) {
        // Wait for gear cooldown & clean frame so HumanPaceLimiter never drops the drop command.
        if ctx.state.interact_cooldown_secs > 0.0
            || ctx.player_input.use_right_hand
            || ctx.player_input.use_left_hand
        {
            return;
        }
        ctx.player_input.drop = true;
        ctx.state.interact_cooldown_secs = 0.5;
        if let Some(tile) = ctx.state.stage_drop_tile.take() {
            ctx.state.staged_drop_tiles.push(tile);
        }
        ctx.belief.set_tool_stage(tool, ToolStageStatus::Staged);
    } else {
        let pos = Evidence::try_from(tool)
            .ok()
            .is_some_and(|ev| ctx.belief.journal.active_confirmed().contains(&ev));
        ctx.belief.set_tool_stage(
            tool,
            if pos {
                ToolStageStatus::CompletedPositive
            } else {
                ToolStageStatus::CompletedNegative
            },
        );
    }
    ctx.state.active_stage_tool = None;
    ctx.state.stage_attempt_elapsed_secs = 0.0;
    ctx.state.stage_entered_target_room = false;
}

fn exec_scan_evidence(ctx: &mut ExecCtx, room: &str, target_evidences: &[Evidence]) {
    if ctx.state.scan_evidence_room.as_deref() != Some(room) {
        ctx.state.scan_evidence_room = Some(room.to_string());
        ctx.state.scan_evidence_elapsed_secs = 0.0;
        ctx.state.scan_dwell_secs = 0.0;
    }

    let breach_tile = ctx
        .belief
        .sighted_breach_room
        .as_ref()
        .filter(|(r, _, _)| r == room)
        .map(|(_, p, _)| vec3_to_board_pos(*p));
    let is_confirmed_or_sighted = is_breach_confirmed_or_sighted(ctx.belief, room);
    let cur_bpos = ctx.player_pos.to_board_position();
    let on_stair = (ctx.player_pos.z - ctx.player_pos.z.round()).abs() > 0.08
        || ctx
            .blueprint
            .stairs
            .iter()
            .any(|s| s.entry_pos == cur_bpos || s.landing_pos == cur_bpos);
    let cur_room = ctx
        .env
        .room_topology
        .as_ref()
        .and_then(|rt| rt.room_tiles.get(&cur_bpos));
    let in_target_room = !on_stair && cur_room.map(String::as_str) == Some(room);
    let need_move = !in_target_room
        || breach_tile.as_ref().is_some_and(|bt| {
            Vec2::new(
                ctx.player_pos.x - bt.x as f32,
                ctx.player_pos.y - bt.y as f32,
            )
            .length()
                > 3.0
        });

    let confirmed_count = ctx.belief.journal.active_confirmed().len();
    if confirmed_count != ctx.state.scan_evidence_last_confirmed_count {
        ctx.state.scan_evidence_last_confirmed_count = confirmed_count;
        ctx.state.scan_evidence_elapsed_secs = 0.0;
    } else if in_target_room {
        // Count scan time while actually on site in the room — walking across a multi-floor map
        // must never blacklist a room before arriving, while patrolling an unsighted room's
        // interior still respects the 20s unsighted timeout.
        ctx.state.scan_evidence_elapsed_secs += ctx.dt;
    }
    let carried = carried_kinds(ctx.gear, ctx.q_gear);
    let candidates =
        select_scan_tool_candidates(is_confirmed_or_sighted, target_evidences, &carried);
    let scan_timeout = if is_confirmed_or_sighted { 240.0 } else { 20.0 };
    if ctx.state.scan_evidence_elapsed_secs >= scan_timeout
        && ctx.belief.journal.compatible_ghosts().len() > 1
    {
        handle_scan_timeout(ctx.state, ctx.belief, ctx.blueprint, room, candidates.len());
        return;
    }

    if need_move {
        let _ = step_navigator_to(
            ctx,
            NavTarget::Room {
                name: room.to_string(),
                tile: breach_tile,
            },
            true,
            false,
        );
        return;
    }

    // If we are inside an unsighted candidate room, patrol its interior sweep points instead of
    // standing frozen 1 tile past the doorway (otherwise large rooms like Room B4/C4 never
    // bring the far-corner breach within visual LoS).
    if breach_tile.is_none() {
        let sweep_pts = ctx.blueprint.room_interior_sweep_points(room);
        if !sweep_pts.is_empty() {
            let idx = (ctx.state.scan_focus_step as usize) % sweep_pts.len();
            let wp = sweep_pts[idx].clone();
            let dist = Vec2::new(
                ctx.player_pos.x - wp.x as f32,
                ctx.player_pos.y - wp.y as f32,
            )
            .length();
            if dist <= 1.8 {
                ctx.state.scan_focus_step = ctx.state.scan_focus_step.wrapping_add(1);
            } else {
                let st = step_navigator_to(ctx, NavTarget::Tile(wp), true, false);
                if matches!(st, NavStatus::Arrived | NavStatus::Blocked { .. }) {
                    ctx.state.scan_focus_step = ctx.state.scan_focus_step.wrapping_add(1);
                }
            }
        }
    }

    if candidates.is_empty() {
        let allowed = ctx
            .env
            .difficulty
            .as_ref()
            .map(|d| d.0.truck_gear())
            .unwrap_or_default();
        let missing_truck_tool = KIT_PRIORITY
            .iter()
            .any(|k| (allowed.is_empty() || allowed.contains(k)) && !carried.contains(k));
        if missing_truck_tool && !ctx.state.pack_attempted_in_truck {
            ctx.state.equipped = false;
            ctx.state.pack_cursor = 0.0;
        }
        return;
    }
    let idx = ctx.state.scan_tool_idx % candidates.len();
    let tool = candidates[idx];

    let spiritbox_deployed_waiting = ctx
        .state
        .deployed_on_breach_tools
        .contains(&GearKind::SpiritBox)
        && target_evidences.contains(&Evidence::SpiritBox);
    let needs_dark = spiritbox_deployed_waiting
        || matches!(
            tool,
            GearKind::SpiritBox | GearKind::Videocam | GearKind::UVTorch | GearKind::RedTorch
        );
    if needs_dark {
        douse_all_lights(
            ctx.gear,
            ctx.q_gear,
            ctx.player_input,
            ctx.state,
            Some(tool),
        );
        // Flip off lit room light switches (with 15s cooldown) for dark-requiring tools.
        let rt = ctx.env.room_topology.as_deref();
        if ctx.state.interact_cooldown_secs <= 0.0
            && let Some(sw) = ctx
                .state
                .known_switches
                .values()
                .find(|s| {
                    s.is_on == Some(true)
                        && s.pos.z.round() as i32 == ctx.player_pos.z.round() as i32
                        && ctx.player_pos.distance_zf(&s.pos, 6.0) <= 1.4
                        && ctx
                            .state
                            .switch_cooldowns
                            .get(&s.entity_bits)
                            .is_none_or(|&u| ctx.now_secs >= u)
                        && rt
                            .and_then(|r| r.room_tiles.get(&s.pos.to_board_position()))
                            .is_none_or(|rn| rn == room)
                })
                .cloned()
        {
            ctx.player_input.interact = true;
            ctx.player_input.interact_target = Some(Entity::from_bits(sw.entity_bits));
            ctx.state.interact_cooldown_secs = 0.5;
            ctx.state
                .switch_cooldowns
                .insert(sw.entity_bits, ctx.now_secs + 15.0);
            if let Some(rb) = ctx.belief.rooms.get_mut(room) {
                rb.light_suppressed_until_secs = ctx.now_secs + 60.0;
            }
            return;
        }
    } else {
        ensure_belt_sensors_on(ctx.gear, ctx.q_gear, ctx.player_input, ctx.state, false);
    }
    if !equip_tool(ctx, tool) {
        return;
    }
    if let Some(active) = ctx.gear.and_then(|g| g.resolved_active_hand())
        && let Ok((tog, _, _, _, _, fl)) = ctx.q_gear.get(active)
        && should_toggle_active_tool_on(is_item_on(tog, fl), ctx.state.interact_cooldown_secs)
    {
        ctx.player_input.use_right_hand = true;
        ctx.state.interact_cooldown_secs = 0.5;
        return;
    }

    ctx.state.scan_dwell_secs += ctx.dt;
    ctx.state.scan_focus_hold_secs += ctx.dt;
    // Natural dwell-and-peek: hold a sector for ~2.4s with small subtle glances instead of
    // spinning continuously like a lighthouse, then pan to a new sector via golden-angle stride.
    const FOCUS_HOLD_SECS: f32 = 2.4;
    const GOLDEN_ANGLE_RAD: f32 = 2.399_963_2;
    if ctx.state.scan_focus_hold_secs >= FOCUS_HOLD_SECS {
        ctx.state.scan_focus_hold_secs = 0.0;
        ctx.state.scan_focus_step = ctx.state.scan_focus_step.wrapping_add(1);
        ctx.state.scan_focus_angle =
            (ctx.state.scan_focus_step as f32 * GOLDEN_ANGLE_RAD) % std::f32::consts::TAU;
    }
    let subtle_peek = (ctx.state.scan_focus_hold_secs * 2.1).sin() * 0.18;
    let angle = ctx.state.scan_focus_angle + subtle_peek;
    let target_aim = Vec2::new(angle.cos(), angle.sin());
    let aim = smooth_aim_unit(ctx.state.current_aim_unit, target_aim, ctx.dt, 4.2);
    ctx.state.current_aim_unit = aim;
    ctx.player_input.aim_direction = aim * 200.0;
    ctx.dir.dx = aim.x * 200.0;
    ctx.dir.dy = aim.y * 200.0;

    let room_is_cold = ctx
        .belief
        .rooms
        .get(room)
        .and_then(|rb| rb.min_temp_seen_c)
        .is_some_and(|t| t < 8.0);
    let min_dwell = if tool == GearKind::Thermometer
        && (ctx.belief.is_temp_falling_fast(room) || room_is_cold)
    {
        20.0
    } else {
        SCAN_TOOL_DWELL_SECS
    };
    if ctx.state.scan_dwell_secs >= min_dwell {
        ctx.state.scan_dwell_secs = 0.0;
        ctx.state.scan_tool_idx = (idx + 1) % candidates.len();
    }
}

fn exec_craft_repellent(ctx: &mut ExecCtx, ghost_name: &str) {
    if has_usable_flask(ctx.gear, ctx.q_gear) {
        ctx.state.craft_hold_wait_secs = 0.0;
        ctx.state.craft_tracker_before_click = None;
        if ctx.in_truck_now && ctx.state.truck_exit_cooldown_secs <= 0.0 {
            click_exit_truck(ctx.ui, ctx.action_state);
            ctx.state.truck_exit_cooldown_secs = 0.8;
        }
        return;
    }
    if !ctx.in_truck_now {
        let status = step_navigator_to(ctx, NavTarget::ExteriorVan, false, false);
        if matches!(status, NavStatus::Arrived)
            || ctx
                .state
                .known_van_entry
                .is_some_and(|(_, vp)| ctx.player_pos.distance_zf(&vp, 6.0) <= 1.45)
        {
            ctx.player_input.interact = true;
            ctx.player_input.interact_target = ctx.state.known_van_entry.map(|(e, _)| e);
        }
        return;
    }
    if ctx.state.craft_hold_wait_secs > 0.0 {
        ctx.state.craft_hold_wait_secs = (ctx.state.craft_hold_wait_secs - ctx.dt).max(0.0);
        return;
    }
    if ctx.state.post_empty_flask_van_wait_pending {
        ctx.state.current_note = format!(
            "waiting in Van post-spray ({:.0}/{}s)",
            ctx.state.post_empty_flask_van_wait_secs, MIN_VAN_POST_SPRAY_STAY_SECS as i32
        );
        return;
    }
    if ctx.state.repellent_recraft_cooldown_secs > 0.0 {
        ctx.state.current_note = format!(
            "waiting for repellent to settle ({:.0}s left)",
            ctx.state.repellent_recraft_cooldown_secs
        );
        return;
    }
    if let Some((tab_ent, tab)) = ctx
        .ui
        .q_tabs
        .iter()
        .find(|(_, t)| t.contents == TabContents::Journal)
        && !matches!(tab.state, TabState::Selected)
    {
        ctx.action_state
            .pending_button_presses
            .push((tab_ent, None, true));
        return;
    }

    let target_ghost = ctx
        .belief
        .journal
        .compatible_ghosts()
        .into_iter()
        .find(|g| g.name() == ghost_name);
    let gg = ctx.env.q_ghost_guess.iter().next();

    for ev in ctx.belief.journal.active_confirmed() {
        if !gg.is_some_and(|g| g.evidences_found.contains(&ev))
            && let Some((btn_ent, btn)) = ctx
                .ui
                .q_ui_buttons
                .iter()
                .find(|(_, b)| b.class == TruckButtonType::Evidence(ev))
            && !btn.disabled
            && !matches!(btn.status, TruckButtonState::Pressed)
        {
            ctx.action_state
                .pending_button_presses
                .push((btn_ent, None, false));
            return;
        }
    }
    if let Some(ghost) = target_ghost
        && !gg.is_some_and(|g| g.ghost_type == Some(ghost))
        && let Some((btn_ent, btn)) = ctx
            .ui
            .q_ui_buttons
            .iter()
            .find(|(_, b)| b.class == TruckButtonType::Ghost(ghost))
        && !btn.disabled
        && !matches!(btn.status, TruckButtonState::Pressed)
    {
        ctx.action_state
            .pending_button_presses
            .push((btn_ent, None, false));
        return;
    }
    if let Some((craft_ent, craft_btn)) = ctx
        .ui
        .q_ui_buttons
        .iter()
        .find(|(_, b)| matches!(b.class, TruckButtonType::CraftRepellent))
        && !craft_btn.disabled
    {
        let count = ctx
            .env
            .q_craft_tracker
            .iter()
            .next()
            .map_or(0, |c| c.crafted_count);
        ctx.state.craft_tracker_before_click = Some(count);
        ctx.state.craft_hold_wait_secs = 2.0;
        ctx.action_state
            .pending_button_presses
            .push((craft_ent, Some(1.3), false));
    }
}

/// Picks a concrete room to search during `BaitAndExpel` when no breach room has been
/// sighted yet (`breach_room` is empty). Never returns an empty room name when any room
/// is known, preferring rooms with higher recorded EMF, then `transit_spine`, then all
/// blueprint rooms.
pub(crate) fn select_bait_search_room(
    hot_rooms: &[String],
    transit_spine: &[String],
    all_rooms: &[String],
    elapsed_secs: f32,
    step_secs: f32,
) -> Option<String> {
    let mut sweep = Vec::new();
    for r in hot_rooms
        .iter()
        .chain(transit_spine.iter())
        .chain(all_rooms.iter())
    {
        if !r.is_empty() && !sweep.contains(r) {
            sweep.push(r.clone());
        }
    }
    if sweep.is_empty() {
        return None;
    }
    let idx = ((elapsed_secs.max(0.0) / step_secs.max(1.0)) as usize) % sweep.len();
    Some(sweep[idx].clone())
}

fn exec_bait_and_expel(ctx: &mut ExecCtx, breach_room: &str) {
    if !equip_tool(ctx, GearKind::RepellentFlask) {
        return;
    }
    let cur_z = ctx.player_pos.z.round() as i32;
    if ctx.state.last_expel_floor_z != Some(cur_z) {
        ctx.state.last_expel_floor_z = Some(cur_z);
        ctx.state.expel_wait_secs = 0.0;
    }

    let (rh_status, active_flask) = ctx
        .gear
        .and_then(|g| g.resolved_active_hand())
        .and_then(|e| ctx.q_gear.get(e).ok())
        .map(|(_, _, _, st, fl, _)| {
            (
                st.map(|s| s.0.to_ascii_lowercase()).unwrap_or_default(),
                fl.cloned(),
            )
        })
        .unwrap_or_default();
    let flask_draining =
        active_flask.as_ref().is_some_and(|f| f.active) || rh_status.contains("emptying");
    let flask_empty =
        active_flask.as_ref().is_some_and(|f| f.qty <= 0) || rh_status.contains("flask empty");
    let flask_partially_used = active_flask
        .as_ref()
        .is_some_and(|f| f.qty < RepellentFlask::MAX_QTY);
    if flask_draining || flask_empty || flask_partially_used {
        ctx.state.expel_sprayed = true;
    }
    let flask_actually_used = ctx.state.expel_sprayed
        || flask_draining
        || flask_partially_used
        || ctx.state.expel_spray_secs > 0.0;

    let live_emf = ctx
        .gear
        .map(|g| {
            g.all_gear_entities()
                .into_iter()
                .filter_map(|e| ctx.q_gear.get(e).ok())
                .filter(|(_, _, gk, _, _, _)| gk.copied() == Some(GearKind::EMFMeter))
                .filter_map(|(_, _, _, st, _, _)| st.and_then(|s| parse_emf_level(&s.0)))
                .fold(0.0_f32, f32::max)
        })
        .unwrap_or(0.0);
    let mut recent_audio = false;
    let mut loud_death_roar4 = false;
    for e in ctx.env.audio_log.entries.iter().rev() {
        if e.timestamp_secs <= ctx.state.expel_exhaust_after_secs
            || ctx.now_secs - e.timestamp_secs > 5.0
        {
            continue;
        }
        if (e.detail.contains("ghost-roar") || e.detail.contains("ghost-effect"))
            && e.volume.is_none_or(|v| v >= 0.4)
        {
            recent_audio = true;
        }
        if flask_actually_used && e.volume.is_some_and(|v| v >= 1.5) {
            if e.detail.contains("ghost-roar-4.ogg") {
                loud_death_roar4 = true;
            } else if e.detail.contains("ghost-roar-1.ogg") && ctx.state.expel_roar1_secs.is_none()
            {
                ctx.state.expel_roar1_secs = Some(ctx.state.elapsed_secs);
            }
        }
    }
    let roar1_elapsed = ctx
        .state
        .expel_roar1_secs
        .map(|t1| ctx.state.elapsed_secs - t1);
    if should_confirm_ghost_expelled(
        false,
        false,
        flask_actually_used,
        loud_death_roar4,
        roar1_elapsed,
    ) {
        ctx.state.ghost_expelled = true;
    }

    let ghost_present = ctx.state.visible_ghost_pos.is_some()
        || (ctx.now_secs - ctx.state.last_glitch_secs <= 3.0)
        || live_emf >= 3.0
        || recent_audio;
    if !ctx.state.expel_sprayed {
        ctx.state.expel_wait_secs += ctx.dt;
    }

    // Once the bottle has emptied after spraying, retreat to the Van and stay inside for
    // at least 15s (and until the 30s recraft settling window elapses) to watch the result.
    if flask_empty && ctx.state.expel_sprayed {
        if !ctx.state.post_empty_flask_van_wait_pending {
            ctx.state.post_empty_flask_van_wait_pending = true;
            ctx.state.post_empty_flask_van_wait_secs = 0.0;
        }
        if ctx.state.repellent_recraft_cooldown_secs <= 0.0
            && ctx.state.post_empty_flask_van_wait_secs <= 0.0
        {
            ctx.state.repellent_recraft_cooldown_secs = REPELLENT_RECRAFT_COOLDOWN_SECS;
        }
        ctx.state.expel_post_spray_secs += ctx.dt;
        if !ctx.in_truck_now {
            let status = step_navigator_to(ctx, NavTarget::ExteriorVan, true, true);
            if matches!(status, NavStatus::Arrived)
                || ctx
                    .state
                    .known_van_entry
                    .is_some_and(|(_, vp)| ctx.player_pos.distance_zf(&vp, 6.0) <= 1.45)
            {
                ctx.player_input.interact = true;
                ctx.player_input.interact_target = ctx.state.known_van_entry.map(|(e, _)| e);
            }
            ctx.state.current_note = "bottle empty — returning to Van to watch".to_string();
            return;
        }
        ctx.player_input.movement = Vec2::ZERO;
        ctx.player_input.run = false;
        ctx.state.current_note = format!(
            "waiting in Van post-spray ({:.0}/{}s)",
            ctx.state.post_empty_flask_van_wait_secs, MIN_VAN_POST_SPRAY_STAY_SECS as i32
        );
        return;
    }

    let breach_tile = ctx
        .belief
        .sighted_breach_room
        .as_ref()
        .filter(|(r, _, _)| r == breach_room)
        .map(|(_, p, _)| vec3_to_board_pos(*p));
    let visible_ghost_same_floor = ctx
        .state
        .visible_ghost_pos
        .filter(|gp| (gp.z.round() as i32) == cur_z);
    let visible_ghost_dist = visible_ghost_same_floor
        .map(|gp| Vec2::new(ctx.player_pos.x - gp.x, ctx.player_pos.y - gp.y).length());
    let cur_room_name = ctx
        .env
        .room_topology
        .as_ref()
        .and_then(|rt| rt.room_tiles.get(&ctx.player_pos.to_board_position()))
        .map(String::as_str);
    let close_to_breach = match breach_tile.as_ref() {
        Some(bt) => {
            bt.z as i32 == cur_z
                && Vec2::new(
                    ctx.player_pos.x - bt.x as f32,
                    ctx.player_pos.y - bt.y as f32,
                )
                .length()
                    <= 3.5
        }
        None => cur_room_name == Some(breach_room),
    };
    let target = if let Some(gp) = visible_ghost_same_floor {
        NavTarget::Tile(vec3_to_board_pos(gp))
    } else if flask_draining
        || (close_to_breach && !ctx.state.expel_sprayed && ctx.state.expel_wait_secs >= 20.0)
    {
        // Chase through the breach room and its directly connected neighbor rooms (never random
        // rooms on the opposite side of a huge map).
        let mut sweep = vec![breach_room.to_string()];
        for d in &ctx.blueprint.doors {
            if d.room_a.as_deref() == Some(breach_room)
                && let Some(rb) = d.room_b.as_ref()
                && !sweep.contains(rb)
            {
                sweep.push(rb.clone());
            } else if d.room_b.as_deref() == Some(breach_room)
                && let Some(ra) = d.room_a.as_ref()
                && !sweep.contains(ra)
            {
                sweep.push(ra.clone());
            }
        }
        for op in &ctx.blueprint.open_passages {
            if op.room_a == breach_room && !sweep.contains(&op.room_b) {
                sweep.push(op.room_b.clone());
            } else if op.room_b == breach_room && !sweep.contains(&op.room_a) {
                sweep.push(op.room_a.clone());
            }
        }
        let step_secs = if flask_draining { 4.0 } else { 8.0 };
        let pick = sweep[((ctx.state.elapsed_secs / step_secs) as usize) % sweep.len()].clone();
        NavTarget::Room {
            name: pick,
            tile: None,
        }
    } else if breach_room.is_empty() {
        // Ghost deduced before sighting a breach room: never stall on `NavTarget::Room { name: "" }`.
        // Sweep rooms with recorded EMF/visits first, then transit spine, then all known rooms.
        let mut hot: Vec<(f32, String)> = ctx
            .belief
            .rooms
            .iter()
            .filter(|(name, rb)| {
                !name.is_empty() && (rb.max_emf_seen.unwrap_or(0.0) > 0.0 || rb.roams_sampled > 0)
            })
            .map(|(name, rb)| (rb.max_emf_seen.unwrap_or(0.0), name.clone()))
            .collect();
        hot.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let hot_rooms: Vec<String> = hot.into_iter().map(|(_, n)| n).collect();
        let all_rooms: Vec<String> = ctx.blueprint.rooms.keys().cloned().collect();
        let step_secs = if flask_draining { 4.0 } else { 8.0 };
        if let Some(pick) = select_bait_search_room(
            &hot_rooms,
            &ctx.blueprint.transit_spine,
            &all_rooms,
            ctx.state.elapsed_secs,
            step_secs,
        ) {
            NavTarget::Room {
                name: pick,
                tile: None,
            }
        } else {
            NavTarget::Room {
                name: breach_room.to_string(),
                tile: breach_tile.clone(),
            }
        }
    } else {
        NavTarget::Room {
            name: breach_room.to_string(),
            tile: breach_tile.clone(),
        }
    };
    let taking_damage = ctx.now_secs < ctx.state.taking_damage_until_secs;
    let hunt_underway = flask_draining
        || (ctx.now_secs - ctx.state.last_danger_secs <= 3.5)
        || taking_damage
        || (ctx.now_secs - ctx.state.last_glitch_secs <= 2.5);
    let plan = plan_bait_and_expel_step(
        visible_ghost_dist,
        taking_damage,
        ghost_present,
        close_to_breach,
        ctx.state.expel_wait_secs,
        flask_draining,
        flask_empty,
    );

    match plan.move_mode {
        BaitMoveMode::NavigateToTarget => {
            let _ = step_navigator_to(ctx, target, true, hunt_underway);
        }
        BaitMoveMode::ApproachGhost => {
            let _ = step_navigator_to(ctx, target, true, true);
        }
        BaitMoveMode::StandGround => {
            ctx.player_input.movement = Vec2::ZERO;
            ctx.player_input.run = false;
        }
        BaitMoveMode::KiteDribble => {
            // Keep RepellentFlask in active hand while kiting at ~2.5-4.0 tiles.
            run_hunt_dribble(ctx, false);
        }
    }

    if let Some(gp) = visible_ghost_same_floor {
        let to_ghost = Vec2::new(gp.x - ctx.player_pos.x, gp.y - ctx.player_pos.y);
        if to_ghost.length_squared() > 1e-4 {
            let aim = smooth_aim_unit(
                ctx.state.current_aim_unit,
                to_ghost.normalize(),
                ctx.dt,
                10.0,
            );
            ctx.state.current_aim_unit = aim;
            ctx.player_input.aim_direction = aim * 200.0;
            ctx.dir.dx = aim.x * 200.0;
            ctx.dir.dy = aim.y * 200.0;
        }
    }

    if flask_draining {
        ctx.state.expel_sprayed = true;
        ctx.state.expel_spray_secs += ctx.dt;
        ctx.state.repellent_recraft_cooldown_secs = ctx
            .state
            .repellent_recraft_cooldown_secs
            .max(REPELLENT_RECRAFT_COOLDOWN_SECS);
    } else if flask_empty {
        ctx.state.expel_exhaust_after_secs = ctx.now_secs;
    } else if plan.should_spray && ctx.state.interact_cooldown_secs <= 0.0 {
        ctx.player_input.use_right_hand = true;
        ctx.state.interact_cooldown_secs = 0.45;
    }
}

/// Pure guard ensuring `FleeToVan` falls back to dribbling instead of freezing during a hunt.
pub(crate) fn flee_to_van_needs_dribble_fallback(status: &NavStatus, move_dir: Vec2) -> bool {
    matches!(status, NavStatus::Blocked { .. }) || move_dir == Vec2::ZERO
}

fn run_hunt_dribble(ctx: &mut ExecCtx, allow_sage: bool) {
    let threat = ctx
        .state
        .visible_ghost_pos
        .map(|v| Vec2::new(v.x, v.y))
        .or_else(|| {
            ctx.belief
                .sighted_breach_room
                .as_ref()
                .map(|(_, p, _)| Vec2::new(p.x, p.y))
        })
        .unwrap_or_else(|| Vec2::new(ctx.player_pos.x, ctx.player_pos.y));
    let cur_z = ctx.player_pos.z.round() as i32;
    let taking_damage = ctx.now_secs < ctx.state.taking_damage_until_secs;
    // Never pop SageBundle off the breach/player fallback position (distance 0.0!) —
    // only allow defensive sage when actually taking damage or seeing the ghost close.
    let visible_ghost_close = ctx.state.visible_ghost_pos.is_some_and(|gp| {
        (gp.z.round() as i32) == cur_z
            && Vec2::new(ctx.player_pos.x - gp.x, ctx.player_pos.y - gp.y).length() <= 4.0
    });
    let env = &*ctx.env;
    let walkable = |bp: BoardPosition| is_tile_walkable(env, bp);
    let dribble = choose_dribble_step(&DribbleInput {
        player_pos: Vec2::new(ctx.player_pos.x, ctx.player_pos.y),
        floor_z: cur_z,
        threat_pos: threat,
        prev_move_dir: ctx.state.prev_move_dir,
        stamina_pct: ctx.stamina_pct,
        taking_damage,
        has_sage_ready: allow_sage
            && (taking_damage || visible_ghost_close)
            && find_ready_sage(ctx.gear, ctx.q_gear).is_some(),
        sage_already_burning: has_burning_sage(ctx.gear, ctx.q_gear),
        walkable_fn: &walkable,
        map_size: ctx.blueprint.map_size,
    });
    if allow_sage && dribble.pop_sage {
        let _ = try_pop_sage(ctx);
    }
    ctx.player_input.movement = dribble.move_dir;
    ctx.player_input.run = dribble.should_sprint;
    ctx.state.prev_move_dir = dribble.move_dir;
}

fn try_pop_sage(ctx: &mut ExecCtx) -> bool {
    match find_ready_sage(ctx.gear, ctx.q_gear) {
        Some(SageLoc::ActiveHand) => {
            if ctx
                .env
                .backpack_ui
                .as_ref()
                .is_some_and(|b| b.is_open && b.active_channel.is_none())
            {
                ctx.player_input.cancel_backpack = true;
            }
            ctx.player_input.use_right_hand = true;
            ctx.state.sage_armed_until_secs = -100.0;
            true
        }
        Some(SageLoc::Belt(slot)) => {
            if ctx
                .env
                .backpack_ui
                .as_ref()
                .is_some_and(|b| b.active_channel.is_some())
            {
                ctx.state.sage_armed_until_secs = ctx.now_secs + 3.0;
                return true;
            }
            if ctx.env.backpack_ui.as_ref().is_some_and(|b| b.is_open) {
                ctx.player_input.cancel_backpack = true;
                ctx.state.sage_armed_until_secs = ctx.now_secs + 3.0;
                return true;
            }
            ctx.player_input.belt_tap[slot] = true;
            ctx.state.sage_armed_until_secs = ctx.now_secs + 3.0;
            true
        }
        Some(SageLoc::Backpack) => {
            let _ = equip_tool(ctx, GearKind::SageBundle);
            ctx.state.sage_armed_until_secs = ctx.now_secs + 3.0;
            true
        }
        None => false,
    }
}

fn exec_survive_hunt(ctx: &mut ExecCtx, triage: HuntTriage) {
    if ctx.in_truck_now {
        ctx.player_input.movement = Vec2::ZERO;
        ctx.player_input.run = false;
        return;
    }
    let cur_z = ctx.player_pos.z.round() as i32;
    let dist_to_threat = ctx
        .state
        .visible_ghost_pos
        .filter(|gp| (gp.z.round() as i32) == cur_z)
        .map(|gp| Vec2::new(ctx.player_pos.x - gp.x, ctx.player_pos.y - gp.y).length());
    let taking_damage = ctx.now_secs < ctx.state.taking_damage_until_secs;
    let sage_armed_followthrough = ctx.now_secs < ctx.state.sage_armed_until_secs
        && !has_burning_sage(ctx.gear, ctx.q_gear)
        && find_ready_sage(ctx.gear, ctx.q_gear).is_some();
    let popped_sage = (sage_armed_followthrough
        || should_pop_sage_while_fleeing(
            find_ready_sage(ctx.gear, ctx.q_gear).is_some(),
            has_burning_sage(ctx.gear, ctx.q_gear),
            taking_damage,
            dist_to_threat,
        ))
        && try_pop_sage(ctx);
    if !popped_sage {
        douse_all_lights(ctx.gear, ctx.q_gear, ctx.player_input, ctx.state, None);
    }

    match triage {
        HuntTriage::FleeToVan => {
            if ctx.hiding_now {
                ctx.player_input.unhide_requested = true;
            }
            let status = step_navigator_to(ctx, NavTarget::ExteriorVan, true, true);
            if matches!(status, NavStatus::Arrived)
                || ctx
                    .state
                    .known_van_entry
                    .is_some_and(|(_, vp)| ctx.player_pos.distance_zf(&vp, 6.0) <= 1.45)
            {
                ctx.player_input.interact = true;
            } else if flee_to_van_needs_dribble_fallback(&status, ctx.player_input.movement) {
                // Fallback to direct same-floor Van tile or soccer dribble — never stand still in a hunt.
                let tile_status = ctx.blueprint.van_pos.clone().and_then(|vp| {
                    (vp.z == ctx.player_pos.z.round() as i64)
                        .then(|| step_navigator_to(ctx, NavTarget::Tile(vp), true, true))
                });
                if !matches!(tile_status, Some(NavStatus::Moving { move_dir, .. }) if move_dir != Vec2::ZERO)
                {
                    run_hunt_dribble(ctx, true);
                }
            }
        }
        HuntTriage::DouseAndHide { spot_room } => {
            if ctx.hiding_now {
                ctx.player_input.movement = Vec2::ZERO;
                let quiet = (ctx.now_secs - ctx.state.last_danger_secs).max(0.0) as f32;
                if quiet >= HIDE_QUIET_CLEAR_SECS
                    || ctx.state.hide_elapsed_secs >= HIDE_MAX_DURATION_SECS
                {
                    ctx.player_input.unhide_requested = true;
                    ctx.state.post_hunt_recovery_pending = true;
                }
                return;
            }
            // Never attempt to enter a hiding spot while physically holding an object.
            if ctx.gear.is_some_and(|g| g.held_item.is_some()) {
                ctx.state.post_hunt_recovery_pending = true;
                run_hunt_dribble(ctx, true);
                return;
            }
            let rt = ctx.env.room_topology.as_deref();
            let spot = ctx
                .state
                .known_hiding_spots
                .values()
                .filter(|s| {
                    rt.and_then(|r| r.room_tiles.get(&s.pos.to_board_position()))
                        .is_some_and(|rn| rn == &spot_room)
                })
                .min_by(|a, b| {
                    ctx.player_pos
                        .distance(&a.pos)
                        .total_cmp(&ctx.player_pos.distance(&b.pos))
                })
                .or_else(|| ctx.state.known_hiding_spots.values().next())
                .cloned();
            if let Some(spot) = spot {
                if ctx.player_pos.distance_zf(&spot.pos, 6.0) <= 1.4 {
                    ctx.player_input.movement = Vec2::ZERO;
                    ctx.player_input.hide_requested = true;
                } else {
                    let _ = step_navigator_to(
                        ctx,
                        NavTarget::Tile(spot.pos.to_board_position()),
                        true,
                        true,
                    );
                }
            }
        }
        HuntTriage::PopSageAndDribble => {
            if ctx.hiding_now {
                ctx.player_input.unhide_requested = true;
            }
            ctx.state.post_hunt_recovery_pending = true;
            run_hunt_dribble(ctx, true);
        }
    }
}

/// Primary investigation tools whose depletion forces Theo back to the Van to recharge.
fn is_primary_investigation_tool(kind: GearKind) -> bool {
    matches!(
        kind,
        GearKind::Thermometer
            | GearKind::EMFMeter
            | GearKind::UVTorch
            | GearKind::Flashlight
            | GearKind::GeigerCounter
            | GearKind::RedTorch
            | GearKind::SpiritBox
            | GearKind::Recorder
    )
}

/// Returns `true` when any primary investigation tool in Theo's belt is depleted
/// (`<= depleted_tool_threshold`) OR every carried battery-powered tool is below
/// `min_all_threshold`.
pub(crate) fn evaluate_low_battery_needs_recharge(
    carried_batteries: &[(GearKind, f32)],
    min_all_threshold: f32,
    depleted_tool_threshold: f32,
) -> bool {
    if carried_batteries.is_empty() {
        return false;
    }
    let any_primary_depleted = carried_batteries.iter().any(|&(kind, level)| {
        is_primary_investigation_tool(kind) && level <= depleted_tool_threshold
    });
    let all_low = carried_batteries
        .iter()
        .all(|&(_, level)| level < min_all_threshold);
    any_primary_depleted || all_low
}

/// Returns `true` when Theo's carried battery-powered tools are recharged enough to
/// resume field investigation (or if no battery-powered tools are carried).
pub(crate) fn is_battery_recovery_complete(carried_batteries: &[(GearKind, f32)]) -> bool {
    carried_batteries
        .iter()
        .all(|&(_, level)| level >= crate::theo::planner::BATTERY_RECOVERY_TARGET)
}

/// Evaluates whether a Van recovery stay has completed (with hysteresis: Trigger != Exit).
pub(crate) fn should_exit_van_recovery(
    asphyxia_pending: bool,
    sanity_pending: bool,
    health_pending: bool,
    base_complete: bool,
    sanity: f32,
    health: f32,
    in_truck_recovery_secs: f32,
) -> bool {
    use crate::theo::planner::{
        HEALTH_RECOVERY_TARGET, MAX_VAN_RECOVERY_SECS, MIN_VAN_RECOVERY_STAY_SECS,
        SANITY_RECOVERY_TARGET,
    };
    let capped = in_truck_recovery_secs >= MAX_VAN_RECOVERY_SECS
        || (asphyxia_pending && in_truck_recovery_secs >= 25.0);
    if capped {
        return true;
    }
    if in_truck_recovery_secs < MIN_VAN_RECOVERY_STAY_SECS {
        return false;
    }
    if sanity_pending && sanity < SANITY_RECOVERY_TARGET {
        return false;
    }
    if health_pending && health < HEALTH_RECOVERY_TARGET {
        return false;
    }
    base_complete
}

pub(crate) fn can_exit_truck_after_van_recovery(
    truck_exit_cooldown_secs: f32,
    post_empty_flask_van_wait_pending: bool,
) -> bool {
    truck_exit_cooldown_secs <= 0.0 && !post_empty_flask_van_wait_pending
}

fn exec_recover_in_van(ctx: &mut ExecCtx, reason: VanRecoveryReason) {
    match reason {
        VanRecoveryReason::HighAsphyxia => ctx.state.asphyxia_recovery_pending = true,
        VanRecoveryReason::LowSanity => ctx.state.sanity_recovery_pending = true,
        VanRecoveryReason::LowHealth => ctx.state.health_recovery_pending = true,
        VanRecoveryReason::LowBattery => ctx.state.battery_recovery_pending = true,
        _ => {}
    }
    if !ctx.in_truck_now {
        ctx.state.in_truck_recovery_secs = 0.0;
        let urgent = ctx.now_secs < ctx.state.taking_damage_until_secs
            || ctx.state.visible_ghost_pos.is_some_and(|gp| {
                (gp.z.round() as i32) == (ctx.player_pos.z.round() as i32)
                    && Vec2::new(ctx.player_pos.x - gp.x, ctx.player_pos.y - gp.y).length() <= 4.0
            });
        let status = step_navigator_to(ctx, NavTarget::ExteriorVan, true, urgent);
        if matches!(status, NavStatus::Arrived)
            || ctx
                .state
                .known_van_entry
                .is_some_and(|(_, vp)| ctx.player_pos.distance_zf(&vp, 6.0) <= 1.45)
        {
            ctx.player_input.interact = true;
            ctx.player_input.interact_target = ctx.state.known_van_entry.map(|(e, _)| e);
        }
        return;
    }

    ctx.player_input.movement = Vec2::ZERO;
    ctx.player_input.run = false;
    ctx.state.in_truck_recovery_secs += ctx.dt;
    let quiet = (ctx.now_secs - ctx.state.last_danger_secs).max(0.0);
    let (imm, acute, sanity, health) = ctx
        .vitals
        .map(|v| (v.asphyxia_immediate, v.asphyxia_acute, v.sanity, v.health))
        .unwrap_or((0.0, 0.0, 100.0, 100.0));

    let base_complete = is_van_recovery_complete(
        ctx.state.asphyxia_recovery_pending,
        imm,
        acute,
        quiet,
        sanity,
        ctx.state.in_truck_recovery_secs,
    );
    let battery_wait_incomplete = ctx.state.battery_recovery_pending
        && !ctx.state.battery_recovery_complete
        && ctx.state.in_truck_recovery_secs < crate::theo::planner::MAX_VAN_RECOVERY_SECS;
    if !battery_wait_incomplete
        && should_exit_van_recovery(
            ctx.state.asphyxia_recovery_pending,
            ctx.state.sanity_recovery_pending,
            ctx.state.health_recovery_pending,
            base_complete,
            sanity,
            health,
            ctx.state.in_truck_recovery_secs,
        )
    {
        if ctx.state.asphyxia_recovery_pending {
            ctx.state.asphyxia_recovery_cooldown_secs = 30.0;
        }
        if ctx.state.health_recovery_pending && health < crate::theo::planner::LOW_HEALTH_RETREAT {
            ctx.state.health_retreat_cooldown_secs =
                crate::theo::planner::HEALTH_RETREAT_COOLDOWN_SECS;
        }
        if ctx.state.battery_recovery_pending && !ctx.state.battery_recovery_complete {
            ctx.state.battery_retreat_cooldown_secs =
                crate::theo::planner::BATTERY_RETREAT_COOLDOWN_SECS;
        }
        ctx.state.sanity_retreat_cooldown_secs = crate::theo::planner::MIN_FIELD_WORK_SECS;
        ctx.state.asphyxia_recovery_pending = false;
        ctx.state.sanity_recovery_pending = false;
        ctx.state.health_recovery_pending = false;
        ctx.state.battery_recovery_pending = false;
        ctx.state.post_hunt_recovery_pending = false;
        ctx.belief.radio.regroup_requested = false;
        ctx.state.in_truck_recovery_secs = 0.0;
        if can_exit_truck_after_van_recovery(
            ctx.state.truck_exit_cooldown_secs,
            ctx.state.post_empty_flask_van_wait_pending,
        ) {
            click_exit_truck(ctx.ui, ctx.action_state);
            ctx.state.truck_exit_cooldown_secs = 0.8;
        }
    }
}

fn exec_return_to_van_and_end(ctx: &mut ExecCtx) {
    if !ctx.in_truck_now {
        let status = step_navigator_to(ctx, NavTarget::ExteriorVan, false, false);
        if matches!(status, NavStatus::Arrived)
            || ctx
                .state
                .known_van_entry
                .is_some_and(|(_, vp)| ctx.player_pos.distance_zf(&vp, 6.0) <= 1.45)
        {
            ctx.player_input.interact = true;
            ctx.player_input.interact_target = ctx.state.known_van_entry.map(|(e, _)| e);
        }
        return;
    }
    ctx.player_input.movement = Vec2::ZERO;
    ctx.player_input.run = false;
    if ctx.state.post_empty_flask_van_wait_pending && !ctx.state.ghost_expelled {
        ctx.state.current_note = format!(
            "waiting in Van post-spray ({:.0}/{}s)",
            ctx.state.post_empty_flask_van_wait_secs, MIN_VAN_POST_SPRAY_STAY_SECS as i32
        );
        return;
    }
    if ctx.state.end_mission_hold_wait_secs > 0.0 {
        ctx.state.end_mission_hold_wait_secs =
            (ctx.state.end_mission_hold_wait_secs - ctx.dt).max(0.0);
        return;
    }
    let can_end = ctx.env.mission_end_req.as_ref().is_none_or(|r| r.0);
    if can_end
        && let Some((ent, btn)) = ctx
            .ui
            .q_ui_buttons
            .iter()
            .find(|(_, b)| matches!(b.class, TruckButtonType::EndMission))
        && !btn.disabled
    {
        ctx.state.end_mission_hold_wait_secs = 2.5;
        ctx.action_state
            .pending_button_presses
            .push((ent, Some(1.3), false));
    }
}

fn exec_opportunistic(ctx: &mut ExecCtx, intents: &[OpportunisticIntent]) {
    if ctx.state.interact_cooldown_secs > 0.0 || ctx.player_input.interact {
        return;
    }
    let cur_z = ctx.player_pos.z.round() as i32;
    for intent in intents {
        match intent {
            OpportunisticIntent::TurnBreakerOn { max_detour_tiles } => {
                if let Some((bits, _)) = ctx
                    .state
                    .known_breakers
                    .iter()
                    .filter(|(b, obj)| {
                        obj.is_on != Some(true)
                            && obj.pos.z.round() as i32 == cur_z
                            && ctx.player_pos.distance_zf(&obj.pos, 6.0)
                                <= (*max_detour_tiles).min(1.4)
                            && ctx
                                .state
                                .switch_cooldowns
                                .get(b)
                                .is_none_or(|&u| ctx.now_secs >= u)
                    })
                    .min_by(|a, b| {
                        ctx.player_pos
                            .distance(&a.1.pos)
                            .total_cmp(&ctx.player_pos.distance(&b.1.pos))
                    })
                    .map(|(b, o)| (*b, o.pos))
                {
                    ctx.player_input.interact = true;
                    ctx.player_input.interact_target = Some(Entity::from_bits(bits));
                    ctx.state.interact_cooldown_secs = 0.5;
                    ctx.state.switch_cooldowns.insert(bits, ctx.now_secs + 15.0);
                    return;
                }
            }
            OpportunisticIntent::TurnHubLightOn {
                room,
                max_detour_tiles,
            } => {
                if ctx.state.lit_hub_rooms.len() >= 3
                    || ctx.state.breaker_likely_off
                    || ctx.belief.radio.is_lights_off_requested(room, ctx.now_secs)
                    || ctx
                        .belief
                        .rooms
                        .get(room)
                        .is_some_and(|r| r.is_light_suppressed(ctx.now_secs))
                {
                    continue;
                }
                let rt = ctx.env.room_topology.as_deref();
                if let Some((bits, sw_pos)) = ctx
                    .state
                    .known_switches
                    .iter()
                    .filter(|(b, obj)| {
                        obj.is_on == Some(false)
                            && obj.pos.z.round() as i32 == cur_z
                            && ctx.player_pos.distance_zf(&obj.pos, 6.0)
                                <= (*max_detour_tiles).min(1.4)
                            && ctx
                                .state
                                .switch_cooldowns
                                .get(b)
                                .is_none_or(|&u| ctx.now_secs >= u)
                            && rt
                                .and_then(|r| r.room_tiles.get(&obj.pos.to_board_position()))
                                .is_some_and(|rn| rn == room)
                    })
                    .map(|(b, o)| (*b, o.pos))
                    .next()
                {
                    let base_lux = ctx
                        .env
                        .light_grid
                        .as_deref()
                        .and_then(|lg| sample_local_lux(lg, sw_pos));
                    ctx.player_input.interact = true;
                    ctx.player_input.interact_target = Some(Entity::from_bits(bits));
                    ctx.state.interact_cooldown_secs = 0.5;
                    ctx.state.switch_cooldowns.insert(bits, ctx.now_secs + 15.0);
                    ctx.state
                        .pending_switch_checks
                        .insert(bits, (ctx.now_secs + 1.2, base_lux));
                    ctx.state.lit_hub_rooms.insert(room.clone());
                    return;
                }
            }
            OpportunisticIntent::BookmarkHidingSpot => {}
        }
    }
}

fn emit_radio_if_ready(
    writer: &mut MessageWriter<ClientRadioMessage>,
    state: &mut TheoV3State,
    raw_text: &str,
    priority: Priority,
    now_secs: f64,
) {
    let text = sanitize_radio_text(raw_text);
    if text.is_empty() || state.last_radio_text.as_deref() == Some(text.as_str()) {
        return;
    }
    let cd = if priority == Priority::P0Survival {
        RADIO_URGENT_COOLDOWN_SECS
    } else {
        RADIO_COOLDOWN_SECS
    };
    if now_secs - state.last_radio_sent_secs < cd {
        return;
    }
    let callout = (priority == Priority::P0Survival && text.contains("Hunt"))
        .then_some(RadioCallout::HuntTakeCover);
    writer.write(ClientRadioMessage {
        callout,
        room: None,
        text: text.clone(),
    });
    state.last_radio_sent_secs = now_secs;
    state.last_radio_text = Some(text);
}

fn click_exit_truck(ui: &DirectorUiParams, action_state: &mut AgentActionState) {
    if let Some((ent, _)) = ui
        .q_ui_buttons
        .iter()
        .find(|(_, b)| matches!(b.class, TruckButtonType::ExitTruck) && !b.disabled)
    {
        action_state.pending_button_presses.push((ent, None, false));
    } else {
        action_state.pending_key_presses.push(KeyCode::Escape);
    }
}

fn is_item_on(tog: Option<&Toggleable>, fl: Option<&Flashlight>) -> Option<bool> {
    fl.map(|f| f.status != FlashlightStatus::Off)
        .or_else(|| tog.map(|t| t.is_on))
}

fn carried_kinds(gear: Option<&PlayerGear>, q_gear: &DirectorGearQuery) -> HashSet<GearKind> {
    gear.map(|g| {
        g.all_gear_entities()
            .into_iter()
            .filter_map(|e| q_gear.get(e).ok().and_then(|(_, _, k, _, _, _)| k.copied()))
            .collect()
    })
    .unwrap_or_default()
}

fn has_gear_kind(gear: Option<&PlayerGear>, q_gear: &DirectorGearQuery, kind: GearKind) -> bool {
    gear.is_some_and(|g| {
        g.all_gear_entities().into_iter().any(|e| {
            q_gear
                .get(e)
                .ok()
                .and_then(|(_, _, gk, _, _, _)| gk.copied())
                == Some(kind)
        })
    })
}

fn has_usable_flask(gear: Option<&PlayerGear>, q_gear: &DirectorGearQuery) -> bool {
    gear.is_some_and(|g| {
        g.all_gear_entities().into_iter().any(|e| {
            q_gear.get(e).ok().is_some_and(|(_, _, gk, st, flask, _)| {
                gk.copied() == Some(GearKind::RepellentFlask)
                    && flask.is_some_and(|f| f.qty > 0 && f.liquid_content.is_some())
                    && !st.is_some_and(|s| s.0.to_ascii_lowercase().contains("flask empty"))
            })
        })
    })
}

enum SageLoc {
    ActiveHand,
    Belt(usize),
    Backpack,
}

fn find_ready_sage(gear: Option<&PlayerGear>, q_gear: &DirectorGearQuery) -> Option<SageLoc> {
    let g = gear?;
    let ready = |e: Entity| {
        q_gear.get(e).ok().is_some_and(|(_, _, gk, st, _, _)| {
            gk.copied() == Some(GearKind::SageBundle)
                && !st.is_some_and(|s| s.0.contains("Consumed") || s.0.contains("Burning"))
        })
    };
    if g.resolved_active_hand().is_some_and(ready) {
        return Some(SageLoc::ActiveHand);
    }
    if let Some(loc) = g
        .belt
        .iter()
        .enumerate()
        .find_map(|(i, s)| s.is_some_and(ready).then_some(SageLoc::Belt(i)))
    {
        return Some(loc);
    }
    g.backpack
        .iter()
        .find_map(|s| s.is_some_and(ready).then_some(SageLoc::Backpack))
}

fn has_burning_sage(gear: Option<&PlayerGear>, q_gear: &DirectorGearQuery) -> bool {
    gear.is_some_and(|g| {
        g.all_gear_entities().into_iter().any(|e| {
            q_gear.get(e).ok().is_some_and(|(_, _, gk, st, _, _)| {
                gk.copied() == Some(GearKind::SageBundle)
                    && st.is_some_and(|s| s.0.contains("Burning"))
            })
        })
    })
}

fn douse_all_lights(
    gear: Option<&PlayerGear>,
    q_gear: &DirectorGearQuery,
    player_input: &mut PlayerInput,
    state: &mut TheoV3State,
    exempt_kind: Option<GearKind>,
) {
    if state.douse_cooldown_secs > 0.0 {
        return;
    }
    let Some(g) = gear else {
        return;
    };
    let active_info = g
        .resolved_active_hand()
        .and_then(|e| q_gear.get(e).ok())
        .map(|(tog, el, gk, _, _, fl)| {
            (
                gk.copied(),
                el.is_some() && is_item_on(tog, fl) == Some(true),
            )
        });
    let active_should_douse =
        active_info.is_some_and(|(gk, on)| douse_should_toggle_active(gk, on, exempt_kind));
    let other_light_on = g
        .belt
        .iter()
        .copied()
        .flatten()
        .chain(g.overflow_entity())
        .any(|e| {
            q_gear.get(e).ok().is_some_and(|(tog, el, gk, _, _, fl)| {
                let k = gk.copied();
                el.is_some()
                    && k.is_some_and(|kk| kk.is_light_emitter() && Some(kk) != exempt_kind)
                    && is_item_on(tog, fl) == Some(true)
            })
        });
    if active_should_douse {
        player_input.use_right_hand = true;
    }
    if other_light_on && !active_should_douse {
        player_input.use_left_hand = true;
    }
    if active_should_douse || other_light_on {
        state.douse_cooldown_secs = 0.1;
    }
}

fn ensure_belt_sensors_on(
    gear: Option<&PlayerGear>,
    q_gear: &DirectorGearQuery,
    player_input: &mut PlayerInput,
    state: &mut TheoV3State,
    want_flashlight: bool,
) {
    if state.interact_cooldown_secs > 0.0 {
        return;
    }
    let Some(g) = gear else {
        return;
    };
    let is_sensor_off = |e: Entity| {
        q_gear.get(e).ok().is_some_and(|(tog, _, gk, _, _, fl)| {
            matches!(
                gk,
                Some(
                    GearKind::Thermometer
                        | GearKind::EMFMeter
                        | GearKind::GeigerCounter
                        | GearKind::Recorder
                )
            ) && is_item_on(tog, fl) == Some(false)
        })
    };
    if g.resolved_active_hand().is_some_and(is_sensor_off) {
        player_input.use_right_hand = true;
        state.interact_cooldown_secs = 0.5;
        return;
    }
    for (idx, slot) in g.belt.iter().enumerate() {
        if slot.is_some_and(is_sensor_off) {
            player_input.belt_tap[idx] = true;
            state.interact_cooldown_secs = 0.5;
            return;
        }
    }
    if want_flashlight {
        let active_kind = g
            .resolved_active_hand()
            .and_then(|e| q_gear.get(e).ok())
            .and_then(|(_, _, gk, _, _, _)| gk.copied());
        let any_other_light_on = g
            .belt
            .iter()
            .copied()
            .flatten()
            .chain(g.overflow_entity())
            .any(|e| {
                q_gear.get(e).ok().is_some_and(|(tog, _, gk, _, _, fl)| {
                    gk.is_some_and(|k| k.is_light_emitter() && *k != GearKind::Flashlight)
                        && is_item_on(tog, fl) == Some(true)
                })
            });
        if !safe_want_flashlight_via_left_hand(active_kind, any_other_light_on) {
            return;
        }
        let fl_off = |e: Entity| {
            q_gear.get(e).ok().is_some_and(|(tog, _, gk, _, _, fl)| {
                gk.copied() == Some(GearKind::Flashlight) && is_item_on(tog, fl) == Some(false)
            })
        };
        if g.belt
            .iter()
            .copied()
            .flatten()
            .chain(g.overflow_entity())
            .chain(g.resolved_active_hand())
            .any(fl_off)
        {
            player_input.use_left_hand = true;
            state.interact_cooldown_secs = 0.5;
        }
    }
}

/// Chooses which belt slot to swap out when pulling a tool from the backpack.
/// Never lets `Flashlight` evict `Thermometer` or `EMFMeter`:
/// 1. Empty slot first.
/// 2. `Flashlight` slot (when pulling anything other than `Flashlight`).
/// 3. Any slot other than `Thermometer`, `EMFMeter`, or `UVTorch`.
/// 4. Any slot other than `Thermometer` or `EMFMeter`.
pub(crate) fn choose_belt_swap_victim(
    belt_kinds: &[Option<GearKind>; BELT_SLOT_COUNT],
    incoming: GearKind,
) -> usize {
    if let Some(empty) = belt_kinds.iter().position(Option::is_none) {
        return empty;
    }
    if incoming != GearKind::Flashlight
        && let Some(fl_slot) = belt_kinds
            .iter()
            .position(|k| *k == Some(GearKind::Flashlight))
    {
        return fl_slot;
    }
    if let Some(non_core) = belt_kinds.iter().position(|k| {
        !matches!(
            k,
            Some(GearKind::Thermometer | GearKind::EMFMeter | GearKind::UVTorch)
        )
    }) {
        return non_core;
    }
    if let Some(non_sensor) = belt_kinds
        .iter()
        .position(|k| !matches!(k, Some(GearKind::Thermometer | GearKind::EMFMeter)))
    {
        return non_sensor;
    }
    BELT_SLOT_COUNT - 1
}

/// Selects tool candidates for `exec_scan_evidence`.
/// - Confirmed/sighted breach: full round-robin discriminating evidence list.
/// - Unsighted candidate room: ONLY breach-search tools (`Thermometer`, `UVTorch`),
///   never cycling `Videocam`/`RedTorch`/`SpiritBox` before the breach is found.
pub(crate) fn select_scan_tool_candidates(
    is_confirmed_or_sighted: bool,
    target_evidences: &[Evidence],
    carried: &HashSet<GearKind>,
) -> Vec<GearKind> {
    if is_confirmed_or_sighted {
        return build_scan_candidates(target_evidences, carried);
    }
    let mut search_tools = Vec::new();
    for kind in [GearKind::Thermometer, GearKind::UVTorch] {
        if carried.contains(&kind) {
            search_tools.push(kind);
        }
    }
    search_tools
}

fn equip_tool(ctx: &mut ExecCtx, kind: GearKind) -> bool {
    let Some(g) = ctx.gear else {
        return false;
    };
    let matches_kind = |e: Entity| -> bool {
        if kind == GearKind::RepellentFlask {
            ctx.q_gear
                .get(e)
                .ok()
                .is_some_and(|(_, _, gk, st, flask, _)| {
                    gk.copied() == Some(GearKind::RepellentFlask)
                        && flask.is_some_and(|f| f.qty > 0 && f.liquid_content.is_some())
                        && !st.is_some_and(|s| s.0.to_ascii_lowercase().contains("flask empty"))
                })
        } else {
            ctx.q_gear
                .get(e)
                .ok()
                .and_then(|(_, _, gk, _, _, _)| gk.copied())
                == Some(kind)
        }
    };

    if g.resolved_active_hand().is_some_and(matches_kind) {
        if ctx
            .env
            .backpack_ui
            .as_ref()
            .is_some_and(|b| b.is_open && b.active_channel.is_none())
        {
            ctx.player_input.cancel_backpack = true;
        }
        return true;
    }
    if ctx
        .env
        .backpack_ui
        .as_ref()
        .is_some_and(|b| b.active_channel.is_some())
    {
        ctx.state.backpack_swap_cooldown_secs = 0.6;
        return false;
    }
    if let Some((slot, _)) = g
        .belt
        .iter()
        .enumerate()
        .find(|(_, s)| s.is_some_and(matches_kind))
    {
        if ctx.env.backpack_ui.as_ref().is_some_and(|b| b.is_open) {
            ctx.player_input.cancel_backpack = true;
            return false;
        }
        if ctx.state.interact_cooldown_secs <= 0.0 {
            ctx.player_input.belt_tap[slot] = true;
            ctx.state.interact_cooldown_secs = 0.35;
        }
        return false;
    }
    if let Some((bag_slot, _)) = g
        .backpack
        .iter()
        .enumerate()
        .find(|(_, s)| s.is_some_and(matches_kind))
    {
        if ctx.state.backpack_swap_cooldown_secs > 0.0 {
            return false;
        }
        let Some(bp) = ctx.env.backpack_ui.as_deref_mut() else {
            return false;
        };
        if !bp.is_open {
            if ctx.state.interact_cooldown_secs <= 0.0 {
                ctx.player_input.toggle_backpack = true;
                ctx.state.interact_cooldown_secs = 0.35;
            }
            return false;
        }
        let mut belt_kinds = [None; BELT_SLOT_COUNT];
        for (idx, slot) in g.belt.iter().enumerate() {
            belt_kinds[idx] = slot
                .and_then(|e| ctx.q_gear.get(e).ok())
                .and_then(|(_, _, gk, _, _, _)| gk.copied());
        }
        let victim = choose_belt_swap_victim(&belt_kinds, kind) as u8;
        bp.active_channel = Some(InventoryChannel::RummageSwap {
            bag_slot: bag_slot as u8,
            target: BackpackSwapTarget::BeltSlot(victim),
            elapsed: 0.0,
            duration: RUMMAGE_CHANNEL_SECS,
        });
        ctx.env
            .writer_rummage_audio
            .write(RequestRummageAudio { active: true });
        ctx.state.backpack_swap_cooldown_secs = 0.6;
    }
    false
}

/// Mirrors key Theo v3 runtime & belief fields onto `AutopilotState` for `/autopilot` & benchmarks.
pub(crate) fn mirror_to_autopilot(
    state: &TheoV3State,
    belief: &WorldBelief,
    blueprint: &ArchitecturalBlueprint,
    autopilot: &mut AutopilotState,
) {
    autopilot.phase = state.current_phase.clone();
    autopilot.memory.mission_phase = state.current_phase.clone();
    autopilot.completed = state.completed;
    autopilot.last_note = state.current_note.clone();
    autopilot.elapsed_secs = state.elapsed_secs;
    autopilot.reflex_active = state.current_reflex.clone();
    autopilot.last_room = state.last_room.clone();
    autopilot.prepared_gear = state.equipped;

    autopilot.memory.visited_rooms.clear();
    for (name, rb) in &belief.rooms {
        let anchor = blueprint
            .rooms
            .get(name)
            .map(|rn| {
                Position::new_i64(
                    rn.centroid.x.round() as i64,
                    rn.centroid.y.round() as i64,
                    i64::from(rn.floor_z),
                )
            })
            .unwrap_or_else(|| Position::new_i64(0, 0, 0));
        autopilot.memory.visited_rooms.insert(
            name.clone(),
            RoomMemory {
                name: name.clone(),
                visits: rb.roams_sampled.max(1),
                dwell_secs: 0.0,
                min_temp_c: rb.min_temp_seen_c,
                max_temp_c: rb.latest_temp_c.map(|r| r.value),
                max_emf: rb.max_emf_seen,
                glitch_seen: rb.glitch_seen_secs.is_some(),
                non_orb_evidence_seen: rb.non_orb_evidence_seen,
                anchor_pos: anchor,
            },
        );
    }

    autopilot.memory.known_doors.clear();
    for (bits, db) in &belief.doors {
        autopilot.memory.known_doors.insert(
            *bits,
            KnownObject {
                entity_bits: *bits,
                entity: Entity::from_bits(*bits),
                pos: Position::new_i64(0, 0, 0),
                kind: "door".to_string(),
                is_open: db.is_open,
                is_on: None,
                stair_offset: None,
                orientation: None,
            },
        );
    }
    autopilot.memory.known_switches = state.known_switches.clone();
    autopilot.memory.known_breakers = state.known_breakers.clone();
    autopilot.memory.known_hiding_spots = state.known_hiding_spots.clone();
    autopilot.memory.known_van_entry = state.known_van_entry;
    autopilot.memory.confirmed_evidences = belief.journal.active_confirmed();
    autopilot.memory.confirmed_evidence = autopilot
        .memory
        .confirmed_evidences
        .iter()
        .map(|e| e.name().to_string())
        .collect();
    autopilot.memory.confirmed_evidence.sort();
    let compatible = belief.journal.compatible_ghosts();
    autopilot.memory.possible_ghosts_count = compatible.len();
    autopilot.memory.deduced_ghost = (compatible.len() == 1).then_some(compatible[0]);
    autopilot.memory.repellent_crafted = state.ghost_expelled || state.expel_sprayed;
    autopilot.memory.ghost_expelled = state.ghost_expelled;
    autopilot.memory.breach_room = belief.best_breach_candidate().map(|(r, _)| r);
}

#[cfg(test)]
mod tests {
    use super::*;
    use uninvestigation_core::ghost::GhostType;

    #[test]
    fn build_static_stair_spec_matches_elevation_conventions() {
        let p = Position::new_i64(10, 12, 0);
        let x_up = build_static_stair_spec(1, p, 1, Orientation::XAxis).unwrap();
        assert_eq!(x_up.entry_pos, BoardPosition { x: 10, y: 10, z: 0 });
        assert_eq!(x_up.landing_pos, BoardPosition { x: 10, y: 14, z: 1 });
        assert_eq!(x_up.axis_dir, Vec2::Y);

        let y_up = build_static_stair_spec(2, p, 1, Orientation::YAxis).unwrap();
        assert_eq!(y_up.entry_pos, BoardPosition { x: 12, y: 12, z: 0 });
        assert_eq!(y_up.landing_pos, BoardPosition { x: 8, y: 12, z: 1 });
        assert_eq!(y_up.axis_dir, Vec2::NEG_X);

        assert!(build_static_stair_spec(3, p, 0, Orientation::XAxis).is_none());
        assert!(build_static_stair_spec(4, p, 1, Orientation::None).is_none());
    }

    #[test]
    fn theo_v3_state_reset_clears_progress_and_mirror_populates_autopilot() {
        let mut state = TheoV3State {
            roams_completed: 2,
            equipped: true,
            ghost_expelled: true,
            current_phase: "end_mission".to_string(),
            ..Default::default()
        };
        let mut belief = WorldBelief::default();
        belief.journal.allowed_ghosts = vec![GhostType::BeanSidhe];
        belief.journal.self_confirmed.insert(Evidence::FreezingTemp);
        belief.record_temp_sample("Kitchen", -1.5, Vec3::ZERO, 10.0, 1);

        let mut ap = AutopilotState::default();
        mirror_to_autopilot(&state, &belief, &ArchitecturalBlueprint::default(), &mut ap);
        assert_eq!(ap.phase, "end_mission");
        assert!(ap.memory.ghost_expelled);
        assert_eq!(ap.memory.deduced_ghost, Some(GhostType::BeanSidhe));
        assert!(ap.memory.visited_rooms.contains_key("Kitchen"));

        state.reset();
        assert_eq!(state.roams_completed, 0);
        assert!(!state.equipped);
        assert!(!state.ghost_expelled);
        assert_eq!(state.current_phase, "idle");
    }

    #[test]
    fn should_exit_truck_for_skill_covers_all_outdoor_and_intruck_skills() {
        let outdoor = [
            SkillRequest::ExecuteRoam {
                roam_idx: 1,
                target_rooms: vec!["Foyer".to_string()],
                purpose: RoamPurpose::Baseline,
            },
            SkillRequest::StageTool {
                tool: GearKind::Thermometer,
                room: "Kitchen".to_string(),
                requires_dark: false,
            },
            SkillRequest::ObserveBreach {
                room: "Kitchen".to_string(),
                duration_secs: 5.0,
            },
            SkillRequest::LocateAndMoveHauntedObjects {
                breach_room: "Kitchen".to_string(),
            },
            SkillRequest::ScanGhostEvidence {
                room: "Kitchen".to_string(),
                target_evidences: vec![Evidence::EMFLevel5],
            },
            SkillRequest::BaitAndExpel {
                breach_room: "Kitchen".to_string(),
            },
        ];
        for skill in outdoor {
            assert!(
                should_exit_truck_for_skill(&skill),
                "expected exit truck for {skill:?}"
            );
        }

        let inside_or_survive = [
            SkillRequest::PackKit,
            SkillRequest::CraftRepellent {
                ghost_name: "Banshee".to_string(),
            },
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::HighAsphyxia,
            },
            SkillRequest::ReturnToVanAndEnd,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::FleeToVan,
            },
        ];
        for skill in inside_or_survive {
            assert!(
                !should_exit_truck_for_skill(&skill),
                "must not force exit truck for {skill:?}"
            );
        }
    }

    #[test]
    fn blocked_roam_does_not_increment_roams_completed_without_visiting_room() {
        assert!(!should_complete_roam(false));
        assert!(should_complete_roam(true));
    }

    #[test]
    fn douse_lights_except_active_preserves_active_dark_tool_and_douses_flashlight() {
        assert!(!douse_should_toggle_active(
            Some(GearKind::UVTorch),
            true,
            Some(GearKind::UVTorch)
        ));
        assert!(!douse_should_toggle_active(
            Some(GearKind::Videocam),
            true,
            Some(GearKind::Videocam)
        ));
        assert!(douse_should_toggle_active(
            Some(GearKind::Flashlight),
            true,
            Some(GearKind::UVTorch)
        ));
        assert!(douse_should_toggle_active(
            Some(GearKind::UVTorch),
            true,
            None
        ));
        assert!(!douse_should_toggle_active(
            Some(GearKind::Flashlight),
            false,
            None
        ));
    }

    #[test]
    fn flee_to_van_blocked_falls_back_to_dribble_not_stationary() {
        assert!(flee_to_van_needs_dribble_fallback(
            &NavStatus::Blocked {
                reason: "no path".to_string(),
            },
            Vec2::X,
        ));
        assert!(flee_to_van_needs_dribble_fallback(
            &NavStatus::Moving {
                move_dir: Vec2::ZERO,
                aim_dir: Vec2::X,
                should_sprint: true,
                interact_door: None,
            },
            Vec2::ZERO,
        ));
        assert!(!flee_to_van_needs_dribble_fallback(
            &NavStatus::Moving {
                move_dir: Vec2::X,
                aim_dir: Vec2::X,
                should_sprint: true,
                interact_door: None,
            },
            Vec2::X,
        ));
    }

    #[test]
    fn committed_breach_room_skips_failed_and_locks_after_roams_or_strong_signal() {
        let mut belief = WorldBelief::default();
        belief.record_temp_sample("Foyer", 15.0, Vec3::ZERO, 1.0, 1);
        belief.record_temp_sample("Hallway", 15.0, Vec3::ZERO, 1.5, 1);
        belief.record_temp_sample("Kitchen", 10.5, Vec3::ZERO, 2.0, 1);
        belief.record_temp_sample("Study", 11.0, Vec3::ZERO, 3.0, 1);
        let mut failed = HashSet::new();

        // On a large map before 2 roams and without strong anomaly, wait for more contrast.
        assert_eq!(pick_committed_breach_room(&belief, &failed, 1, 8), None);
        // After 2 roams, commits to top contrast room (Kitchen).
        assert_eq!(
            pick_committed_breach_room(&belief, &failed, 2, 8).as_deref(),
            Some("Kitchen")
        );
        // If Kitchen failed, skips Kitchen and commits to next-best unfailed room (Study) instead of None!
        failed.insert("Kitchen".to_string());
        assert_eq!(
            pick_committed_breach_room(&belief, &failed, 2, 8).as_deref(),
            Some("Study")
        );
        // On a small map (<= 4 rooms), commits after 1 roam.
        assert_eq!(
            pick_committed_breach_room(&belief, &failed, 1, 3).as_deref(),
            Some("Study")
        );
        // Strong anomaly (< 9.0C) commits immediately even after 0 roams.
        belief.record_temp_sample("Bathroom", 6.5, Vec3::ZERO, 4.0, 1);
        assert_eq!(
            pick_committed_breach_room(&belief, &failed, 0, 8).as_deref(),
            Some("Bathroom")
        );
    }

    #[test]
    fn ghost_expelled_never_triggers_with_zero_repellent_or_normal_hunt_roar() {
        // Without repellent actually activated/consumed, even loud death roars must NOT mark expelled.
        assert!(!should_confirm_ghost_expelled(
            false, false, false, true, None
        ));
        assert!(!should_confirm_ghost_expelled(
            false,
            false,
            false,
            false,
            Some(5.0)
        ));
        // With repellent used, a normal hunt roar (loud_death_roar4=false) or short roar1 still must not confirm.
        assert!(!should_confirm_ghost_expelled(
            false,
            false,
            true,
            false,
            Some(2.0)
        ));
        assert!(!should_confirm_ghost_expelled(
            false, false, true, false, None
        ));
        // Authentic signals DO confirm expulsion.
        assert!(should_confirm_ghost_expelled(
            true, false, false, false, None
        ));
        assert!(should_confirm_ghost_expelled(
            false, true, false, false, None
        ));
        assert!(should_confirm_ghost_expelled(
            false, false, true, true, None
        ));
        assert!(should_confirm_ghost_expelled(
            false,
            false,
            true,
            false,
            Some(4.5)
        ));
    }

    #[test]
    fn stage_attempt_aborts_after_20s_timeout() {
        assert!(!should_abort_stage_attempt(0.0));
        assert!(!should_abort_stage_attempt(19.99));
        assert!(should_abort_stage_attempt(20.0));
        assert!(should_abort_stage_attempt(45.0));
    }

    #[test]
    fn truck_hunt_warning_clears_after_35s_or_quiet_in_truck() {
        // Outside Truck: never suppressed.
        assert_eq!(
            resolve_truck_hunt_state(true, false, 60.0, 10.0, false, false),
            (true, false)
        );
        // Inside Truck with active glitch/damage under 35s: stays active.
        assert_eq!(
            resolve_truck_hunt_state(true, true, 12.0, 1.0, true, false),
            (true, false)
        );
        assert_eq!(
            resolve_truck_hunt_state(true, true, 34.9, 0.5, false, true),
            (true, false)
        );
        // Inside Truck once 35s cap hits: clears and resets hunt timers.
        assert_eq!(
            resolve_truck_hunt_state(true, true, 35.0, 0.5, true, false),
            (false, true)
        );
        // Inside Truck once quiet >= 4s with no glitch or damage: clears promptly.
        assert_eq!(
            resolve_truck_hunt_state(true, true, 5.0, 4.0, false, false),
            (false, true)
        );
        // Inactive hunt stays inactive without redundant reset.
        assert_eq!(
            resolve_truck_hunt_state(false, true, 0.0, 10.0, false, false),
            (false, false)
        );
    }

    #[test]
    fn scan_round_robin_gives_every_discriminating_tool_fair_airtime() {
        let carried: HashSet<GearKind> = [
            GearKind::UVTorch,
            GearKind::Videocam,
            GearKind::Recorder,
            GearKind::Thermometer,
            GearKind::EMFMeter,
        ]
        .into_iter()
        .collect();
        let remaining = vec![
            Evidence::FreezingTemp,
            Evidence::EMFLevel5,
            Evidence::EVPRecording,
            Evidence::FloatingOrbs,
            Evidence::UVEctoplasm,
        ];
        let candidates = build_scan_candidates(&remaining, &carried);
        assert!(candidates.contains(&GearKind::Thermometer));
        assert!(candidates.contains(&GearKind::EMFMeter));
        assert!(candidates.contains(&GearKind::Recorder));
        assert!(candidates.contains(&GearKind::Videocam));
        assert!(candidates.contains(&GearKind::UVTorch));
        assert_eq!(candidates.len(), 5);
        // Stepping round-robin index hits every single discriminating tool once per cycle.
        let mut seen = HashSet::new();
        for i in 0..candidates.len() {
            seen.insert(candidates[i % candidates.len()]);
        }
        assert_eq!(seen.len(), 5);
    }

    #[test]
    fn active_uvtorch_never_retoggled_while_on_or_by_left_hand_flashlight() {
        // Already ON or unknown state or active cooldown must NEVER re-toggle.
        assert!(!should_toggle_active_tool_on(Some(true), 0.0));
        assert!(!should_toggle_active_tool_on(None, 0.0));
        assert!(!should_toggle_active_tool_on(Some(false), 0.2));
        assert!(should_toggle_active_tool_on(Some(false), 0.0));

        // Left-hand flashlight shortcut must back off when UVTorch/RedTorch is active or another light is on.
        assert!(!safe_want_flashlight_via_left_hand(
            Some(GearKind::UVTorch),
            false
        ));
        assert!(!safe_want_flashlight_via_left_hand(
            Some(GearKind::RedTorch),
            false
        ));
        assert!(!safe_want_flashlight_via_left_hand(
            Some(GearKind::Thermometer),
            true
        ));
        assert!(safe_want_flashlight_via_left_hand(
            Some(GearKind::Thermometer),
            false
        ));
        assert!(safe_want_flashlight_via_left_hand(
            Some(GearKind::Flashlight),
            false
        ));
    }

    #[test]
    fn sole_survey_tools_stay_carried_and_asphyxia_pending_prevents_thrash() {
        // Active survey tools (Thermometer, Videocam) stay carried even after roams / sighted breach.
        assert!(!should_drop_staged_tool_now(GearKind::Thermometer, true, 2));
        assert!(!should_drop_staged_tool_now(GearKind::Videocam, true, 2));
        // All 4 passive sensors stay carried on roam 0 without a known breach, and drop ON once breach is known.
        for passive in [
            GearKind::EMFMeter,
            GearKind::Recorder,
            GearKind::SpiritBox,
            GearKind::GeigerCounter,
        ] {
            assert!(!should_drop_staged_tool_now(passive, false, 0));
            assert!(should_drop_staged_tool_now(passive, true, 0));
            assert!(should_drop_staged_tool_now(passive, false, 1));
        }

        // Hysteresis: asphyxia_recovery_pending keeps RecoverInVan latched even when asphyxia dips to 11.95.
        let snap = PlannerSnapshot {
            equipped: true,
            asphyxia_immediate: 11.95,
            asphyxia_recovery_pending: true,
            asphyxia_cooldown_active: false,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&snap).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::HighAsphyxia
            }
        );
    }

    #[test]
    fn exterior_entry_cycles_archways_and_doors_without_freezing() {
        let mut bp = ArchitecturalBlueprint::default();
        bp.exterior_passages
            .push(crate::theo::blueprint::ExteriorPassageEdge {
                exterior_pos: BoardPosition { x: 32, y: 28, z: 0 },
                room_pos: BoardPosition { x: 31, y: 28, z: 0 },
                room: "Foyer".to_string(),
                floor_z: 0,
            });
        bp.doors.push(crate::theo::blueprint::DoorEdge {
            id: 7,
            pos: BoardPosition { x: 24, y: 37, z: 0 },
            floor_z: 0,
            room_a: Some("Lobby".to_string()),
            room_b: None,
        });
        let first = pick_exterior_entry_tile(&bp, 0, 0).unwrap();
        let second = pick_exterior_entry_tile(&bp, 0, 1).unwrap();
        let third = pick_exterior_entry_tile(&bp, 0, 2).unwrap();
        assert_ne!(first, second);
        assert_eq!(first, third);
        assert!(pick_exterior_entry_tile(&bp, 1, 0).is_none());
    }

    #[test]
    fn sage_packed_early_on_ch5_and_pops_during_flee_damage_or_close_threat() {
        let sage_idx = KIT_PRIORITY
            .iter()
            .position(|k| *k == GearKind::SageBundle)
            .expect("SageBundle must be in KIT_PRIORITY");
        assert!(
            sage_idx < 5,
            "SageBundle must land within initial belt priority, got index {sage_idx}"
        );
        assert!(should_pop_sage_while_fleeing(true, false, true, None));
        assert!(should_pop_sage_while_fleeing(true, false, false, Some(4.0)));
        assert!(!should_pop_sage_while_fleeing(
            true,
            false,
            false,
            Some(4.5)
        ));
        assert!(!should_pop_sage_while_fleeing(true, true, true, Some(1.0)));
        assert!(!should_pop_sage_while_fleeing(
            false,
            false,
            true,
            Some(1.0)
        ));
    }

    #[test]
    fn sighted_or_confirmed_breach_never_demoted_to_failed_or_roam() {
        let mut bp = ArchitecturalBlueprint::default();
        let mk_room = |name: &str| crate::theo::blueprint::RoomNode {
            name: name.to_string(),
            floor_z: 0,
            tiles: Vec::new(),
            interior_tiles: Vec::new(),
            centroid: Vec2::ZERO,
            area: 4,
            has_exterior_access: false,
        };
        bp.rooms
            .insert("ReadingRoom".to_string(), mk_room("ReadingRoom"));
        bp.rooms.insert("Hallway".to_string(), mk_room("Hallway"));

        // 1. Visually sighted breach: scan timeout resets dwell/idx and NEVER blacklists or clears lock.
        let mut belief = WorldBelief {
            sighted_breach_room: Some(("ReadingRoom".to_string(), Vec3::new(5.0, 5.0, 0.0), 10.0)),
            ..Default::default()
        };
        let mut state = TheoV3State {
            scan_evidence_elapsed_secs: 245.0,
            scan_dwell_secs: 10.0,
            scan_tool_idx: 0,
            ..Default::default()
        };
        handle_scan_timeout(&mut state, &mut belief, &bp, "ReadingRoom", 3);
        assert!(!state.failed_breach_rooms.contains("ReadingRoom"));
        assert!(!state.force_roam_before_recommit);
        assert!(belief.sighted_breach_room.is_some());
        assert_eq!(state.scan_evidence_elapsed_secs, 0.0);
        assert_eq!(state.scan_tool_idx, 1);
        assert_eq!(
            pick_committed_breach_room(&belief, &state.failed_breach_rooms, 0, bp.rooms.len())
                .as_deref(),
            Some("ReadingRoom")
        );

        // 2. Radio-confirmed breach: also protected from failed_breach_rooms and ExecuteRoam fallback.
        let mut radio_belief = WorldBelief::default();
        radio_belief.radio.radio_breach_room = Some("ReadingRoom".to_string());
        let mut radio_state = TheoV3State {
            scan_evidence_elapsed_secs: 245.0,
            ..Default::default()
        };
        handle_scan_timeout(&mut radio_state, &mut radio_belief, &bp, "ReadingRoom", 2);
        assert!(!radio_state.failed_breach_rooms.contains("ReadingRoom"));
        assert!(!radio_state.force_roam_before_recommit);
        assert_eq!(
            radio_belief.radio.radio_breach_room.as_deref(),
            Some("ReadingRoom")
        );

        // 3. Roaming-ghost non-orb evidence (e.g. EMF 5 in a hallway without visual breach LoS)
        // does NOT lock the room forever — timeout demotes it so Theo finds the real breach room.
        let mut ev_belief = WorldBelief::default();
        ev_belief
            .rooms
            .entry("ReadingRoom".to_string())
            .or_default()
            .non_orb_evidence_seen = true;
        let mut ev_state = TheoV3State {
            scan_evidence_elapsed_secs: 45.0,
            ..Default::default()
        };
        handle_scan_timeout(&mut ev_state, &mut ev_belief, &bp, "ReadingRoom", 2);
        assert!(ev_state.failed_breach_rooms.contains("ReadingRoom"));
        assert!(ev_state.force_roam_before_recommit);

        // 4. Unconfirmed contrast guess STILL blacklists and triggers roam refinement when unsampled rooms exist.
        let mut guess_belief = WorldBelief::default();
        guess_belief.record_temp_sample("ReadingRoom", 11.0, Vec3::ZERO, 5.0, 1);
        let mut guess_state = TheoV3State {
            scan_evidence_elapsed_secs: 45.0,
            ..Default::default()
        };
        handle_scan_timeout(&mut guess_state, &mut guess_belief, &bp, "ReadingRoom", 2);
        assert!(guess_state.failed_breach_rooms.contains("ReadingRoom"));
        assert!(guess_state.force_roam_before_recommit);
    }

    #[test]
    fn bait_and_expel_step_kites_at_sweet_spot_and_sprays_only_in_range() {
        // Ghost too far (> 4.0 tiles): approach, do NOT waste repellent yet.
        let far = plan_bait_and_expel_step(Some(6.5), false, true, false, 0.0, false, false);
        assert_eq!(far.move_mode, BaitMoveMode::ApproachGhost);
        assert!(!far.should_spray);

        // Ghost in 2.5..=4.0 sweet spot: stand ground and spray cleanly.
        let sweet = plan_bait_and_expel_step(Some(3.2), false, true, false, 0.0, false, false);
        assert_eq!(sweet.move_mode, BaitMoveMode::StandGround);
        assert!(sweet.should_spray);

        // Ghost too close (< 2.5 tiles): kite smoothly while spraying.
        let close = plan_bait_and_expel_step(Some(1.8), false, true, false, 0.0, false, false);
        assert_eq!(close.move_mode, BaitMoveMode::KiteDribble);
        assert!(close.should_spray);

        // Already draining flask: chase ghost fast instead of standing still, never spam use_right_hand.
        let draining = plan_bait_and_expel_step(Some(3.0), false, true, false, 0.0, true, false);
        assert_eq!(draining.move_mode, BaitMoveMode::ApproachGhost);
        assert!(!draining.should_spray);

        // Invisible ghost while not at breach and not taking damage: navigate toward breach/target,
        // NEVER blindly pop repellent in a corridor even after 60s.
        let hidden_en_route =
            plan_bait_and_expel_step(None, false, true, false, 60.0, false, false);
        assert_eq!(hidden_en_route.move_mode, BaitMoveMode::NavigateToTarget);
        assert!(!hidden_en_route.should_spray);

        // Post-spray Van wait requires BOTH >= 15s inside the Van AND 30s recraft cooldown elapsed.
        assert!(!post_spray_van_wait_complete(10.0, 0.0));
        assert!(!post_spray_van_wait_complete(15.0, 12.0));
        assert!(post_spray_van_wait_complete(15.0, 0.0));
    }

    #[test]
    fn select_bait_search_room_never_returns_empty_and_prioritizes_hot_rooms() {
        let hot = vec!["Foyer".to_string(), "".to_string()];
        let spine = vec!["Hallway".to_string(), "Foyer".to_string()];
        let all = vec!["Kitchen".to_string(), "Hallway".to_string()];
        assert_eq!(
            select_bait_search_room(&hot, &spine, &all, 0.0, 8.0).as_deref(),
            Some("Foyer")
        );
        assert_eq!(
            select_bait_search_room(&hot, &spine, &all, 8.0, 8.0).as_deref(),
            Some("Hallway")
        );
        assert_eq!(
            select_bait_search_room(&hot, &spine, &all, 16.0, 8.0).as_deref(),
            Some("Kitchen")
        );
        assert_eq!(
            select_bait_search_room(&hot, &spine, &all, 24.0, 8.0).as_deref(),
            Some("Foyer")
        );
        assert_eq!(select_bait_search_room(&[], &[], &[], 0.0, 8.0), None);
    }

    #[test]
    fn confirm_visible_evidence_readings_confirms_without_active_tool_gate() {
        let mut readings = CurrentEvidenceReadings::default();
        readings.readings[Evidence::UVEctoplasm as usize].clarity = HIGH_CLARITY_THRESHOLD;
        readings.readings[Evidence::FloatingOrbs as usize].clarity = HIGH_CLARITY_THRESHOLD - 0.1;

        let mut state = TheoV3State::default();
        let mut belief = WorldBelief::default();
        confirm_visible_evidence_readings(&readings, &mut state, &mut belief, Some("Bathroom"));

        assert!(
            belief
                .journal
                .self_confirmed
                .contains(&Evidence::UVEctoplasm)
        );
        assert!(
            !belief
                .journal
                .self_confirmed
                .contains(&Evidence::FloatingOrbs)
        );
        assert!(belief.rooms["Bathroom"].non_orb_evidence_seen);
    }

    #[test]
    fn boring_reading_runs_and_interesting_reading_walks_respecting_stamina() {
        let mut belief = WorldBelief::default();
        belief.record_temp_sample("Hall", 15.0, Vec3::ZERO, 1.0, 1);
        belief.record_emf_sample("Hall", 1.0, Vec3::ZERO, 1.0, 1);
        assert!(!belief.is_room_reading_interesting("Hall"));
        assert!(should_sprint_during_roam(false, 80.0));
        assert!(!should_sprint_during_roam(false, 49.0));

        // Temperature drop >= 1.5°C below ambient marks room interesting -> slow down to walk.
        belief.record_temp_sample("ColdHall", 12.0, Vec3::ZERO, 2.0, 1);
        assert!(belief.is_room_reading_interesting("ColdHall"));
        assert!(!should_sprint_during_roam(true, 95.0));

        // EMF spike marks room interesting -> walk so sensors settle.
        belief.record_temp_sample("EmfHall", 15.0, Vec3::ZERO, 3.0, 1);
        belief.record_emf_sample("EmfHall", 3.5, Vec3::ZERO, 3.0, 1);
        assert!(belief.is_room_reading_interesting("EmfHall"));
        assert!(!should_sprint_during_roam(true, 100.0));
    }

    #[test]
    fn belt_swap_victim_protects_thermometer_and_emf_from_flashlight_eviction() {
        // Classic Tarin Library bug: pulling UVTorch with Flashlight/Thermometer/EMFMeter/Geiger
        // must evict Flashlight (slot 0), NEVER Thermometer (slot 1) or EMFMeter (slot 2).
        let belt = [
            Some(GearKind::Flashlight),
            Some(GearKind::Thermometer),
            Some(GearKind::EMFMeter),
            Some(GearKind::GeigerCounter),
        ];
        assert_eq!(choose_belt_swap_victim(&belt, GearKind::UVTorch), 0);

        // Pulling Thermometer back when Flashlight is hogging slot 0 evicts Flashlight.
        let bad_belt = [
            Some(GearKind::Flashlight),
            Some(GearKind::UVTorch),
            Some(GearKind::EMFMeter),
            Some(GearKind::GeigerCounter),
        ];
        assert_eq!(choose_belt_swap_victim(&bad_belt, GearKind::Thermometer), 0);

        // Without Flashlight, evicts non-core GeigerCounter (slot 3), preserving Thermo/EMF/UV.
        let no_fl = [
            Some(GearKind::UVTorch),
            Some(GearKind::Thermometer),
            Some(GearKind::EMFMeter),
            Some(GearKind::GeigerCounter),
        ];
        assert_eq!(choose_belt_swap_victim(&no_fl, GearKind::RedTorch), 3);

        // Empty slot is always preferred over evicting anything.
        let with_empty = [
            Some(GearKind::Flashlight),
            Some(GearKind::Thermometer),
            None,
            Some(GearKind::EMFMeter),
        ];
        assert_eq!(choose_belt_swap_victim(&with_empty, GearKind::UVTorch), 2);
    }

    #[test]
    fn unsighted_candidate_only_searches_with_thermo_and_uv_until_breach_confirmed() {
        let carried: HashSet<GearKind> = [
            GearKind::Thermometer,
            GearKind::UVTorch,
            GearKind::Videocam,
            GearKind::RedTorch,
            GearKind::SpiritBox,
            GearKind::EMFMeter,
            GearKind::GeigerCounter,
        ]
        .into_iter()
        .collect();
        let target_evs = vec![
            Evidence::FloatingOrbs,
            Evidence::RLPresence,
            Evidence::SpiritBox,
            Evidence::FreezingTemp,
        ];

        // Unsighted candidate room: MUST NOT cycle Videocam/RedTorch/SpiritBox!
        let unsighted = select_scan_tool_candidates(false, &target_evs, &carried);
        assert_eq!(unsighted, vec![GearKind::Thermometer, GearKind::UVTorch]);

        // Once breach IS sighted or radio-confirmed: full discriminating round-robin runs.
        let confirmed = select_scan_tool_candidates(true, &target_evs, &carried);
        assert!(confirmed.contains(&GearKind::Videocam));
        assert!(confirmed.contains(&GearKind::RedTorch));
        assert!(confirmed.contains(&GearKind::SpiritBox));
    }

    #[test]
    fn p0_survival_drops_held_item_and_roam_holds_thermometer_when_interesting() {
        assert!(should_drop_held_for_survival(Priority::P0Survival, true));
        assert!(!should_drop_held_for_survival(Priority::P0Survival, false));
        assert!(!should_drop_held_for_survival(Priority::P1Mission, true));

        // Boring sweep holds UVTorch to memorize haunted objects; interesting reading holds Thermometer.
        assert_eq!(
            select_roam_hand_tool(false, true, true),
            Some(GearKind::UVTorch)
        );
        assert_eq!(
            select_roam_hand_tool(true, true, true),
            Some(GearKind::Thermometer)
        );
        // Without UVTorch, falls back to Thermometer; without either, None (Flashlight).
        assert_eq!(
            select_roam_hand_tool(false, true, false),
            Some(GearKind::Thermometer)
        );
        assert_eq!(
            select_roam_hand_tool(true, false, true),
            Some(GearKind::UVTorch)
        );
        assert_eq!(select_roam_hand_tool(false, false, false), None);
    }

    #[test]
    fn emergency_sprint_forces_run_during_hunt_damage_or_close_ghost() {
        // Active hunt P0 survival with stamina 100 -> MUST sprint.
        assert!(should_force_emergency_sprint(
            Priority::P0Survival,
            false,
            None,
            100.0,
            true,
            false,
            false
        ));
        // Taking active damage even if phase isn't P0 yet -> MUST sprint.
        assert!(should_force_emergency_sprint(
            Priority::P1Mission,
            true,
            None,
            100.0,
            true,
            false,
            false
        ));
        // Ghost within 4.0 tiles (e.g. University KIA dist=0.07..0.84) -> MUST sprint.
        assert!(should_force_emergency_sprint(
            Priority::P1Mission,
            false,
            Some(0.84),
            100.0,
            true,
            false,
            false
        ));
        // Calm P1 outside 4.0 tiles -> do NOT force sprint.
        assert!(!should_force_emergency_sprint(
            Priority::P1Mission,
            false,
            Some(6.0),
            100.0,
            true,
            false,
            false
        ));
        // Respect exhausted stamina (<= 5%), truck, hiding, and stationary states.
        assert!(!should_force_emergency_sprint(
            Priority::P0Survival,
            true,
            Some(0.5),
            5.0,
            true,
            false,
            false
        ));
        assert!(!should_force_emergency_sprint(
            Priority::P0Survival,
            true,
            Some(0.5),
            100.0,
            false,
            false,
            false
        ));
        assert!(!should_force_emergency_sprint(
            Priority::P0Survival,
            true,
            Some(0.5),
            100.0,
            true,
            true,
            false
        ));
        assert!(!should_force_emergency_sprint(
            Priority::P0Survival,
            true,
            Some(0.5),
            100.0,
            true,
            false,
            true
        ));
    }

    #[test]
    fn hunt_clear_latch_holds_through_brief_dips_and_releases_after_4s() {
        let mut latched = false;
        let mut clear_elapsed = 0.0;

        // Idle initially.
        assert!(!update_hunt_clear_latch(
            &mut latched,
            &mut clear_elapsed,
            false,
            0.5
        ));
        assert!(!latched);

        // Raw danger latches immediately.
        assert!(update_hunt_clear_latch(
            &mut latched,
            &mut clear_elapsed,
            true,
            0.1
        ));
        assert!(latched);
        assert_eq!(clear_elapsed, 0.0);

        // Brief dip (< 4.0s) stays latched true so Theo commits to fleeing.
        assert!(update_hunt_clear_latch(
            &mut latched,
            &mut clear_elapsed,
            false,
            2.5
        ));
        assert!(latched);
        assert!((clear_elapsed - 2.5).abs() < 1e-5);

        // Fresh danger resets the clear timer back to 0.
        assert!(update_hunt_clear_latch(
            &mut latched,
            &mut clear_elapsed,
            true,
            0.1
        ));
        assert!(latched);
        assert_eq!(clear_elapsed, 0.0);

        // Another 3.5s clear still holds latch.
        assert!(update_hunt_clear_latch(
            &mut latched,
            &mut clear_elapsed,
            false,
            3.5
        ));
        assert!(latched);

        // Reaching >= 4.0s continuous clear releases the latch cleanly.
        assert!(!update_hunt_clear_latch(
            &mut latched,
            &mut clear_elapsed,
            false,
            0.6
        ));
        assert!(!latched);
        assert_eq!(clear_elapsed, 0.0);
    }

    #[test]
    fn van_recovery_stay_enforces_min_stay_target_and_safety_cap() {
        // Sanity 55.1 after 0.5s must NOT exit the van!
        assert!(!should_exit_van_recovery(
            false, true, false, true, 55.1, 100.0, 0.5
        ));
        // Still below 8.0s min stay even if sanity already reached 85.
        assert!(!should_exit_van_recovery(
            false, true, false, true, 88.0, 100.0, 5.0
        ));
        // Past 8.0s min stay but sanity still below 85.0 -> keep resting.
        assert!(!should_exit_van_recovery(
            false, true, false, true, 75.0, 100.0, 12.0
        ));
        // Sanity >= 85.0 after >= 8.0s -> clean exit.
        assert!(should_exit_van_recovery(
            false, true, false, true, 85.0, 100.0, 8.0
        ));
        // Health target works identically.
        assert!(!should_exit_van_recovery(
            false, false, true, true, 100.0, 80.0, 10.0
        ));
        assert!(should_exit_van_recovery(
            false, false, true, true, 100.0, 85.0, 10.0
        ));
        // Safety cap (45.0s) exits cleanly if regen stalls.
        assert!(should_exit_van_recovery(
            false, true, false, false, 60.0, 100.0, 45.0
        ));
    }

    #[test]
    fn low_battery_trigger_and_recharge_exit_hysteresis() {
        use crate::theo::planner::{
            BATTERY_RECOVERY_TARGET, LOW_BATTERY_ALL_TOOLS, LOW_BATTERY_RETREAT_TOOL,
        };

        assert!(!evaluate_low_battery_needs_recharge(
            &[],
            LOW_BATTERY_ALL_TOOLS,
            LOW_BATTERY_RETREAT_TOOL
        ));
        // Healthy mix -> keep investigating.
        assert!(!evaluate_low_battery_needs_recharge(
            &[(GearKind::Thermometer, 0.45), (GearKind::EMFMeter, 0.80)],
            LOW_BATTERY_ALL_TOOLS,
            LOW_BATTERY_RETREAT_TOOL
        ));
        // Single depleted primary investigation tool (<= 0.05) -> return to Van.
        assert!(evaluate_low_battery_needs_recharge(
            &[(GearKind::Thermometer, 0.04), (GearKind::EMFMeter, 0.85)],
            LOW_BATTERY_ALL_TOOLS,
            LOW_BATTERY_RETREAT_TOOL
        ));
        // All carried battery-powered tools below 0.15 -> return to Van.
        assert!(evaluate_low_battery_needs_recharge(
            &[(GearKind::Thermometer, 0.12), (GearKind::Flashlight, 0.10)],
            LOW_BATTERY_ALL_TOOLS,
            LOW_BATTERY_RETREAT_TOOL
        ));
        // Hysteresis: must reach BATTERY_RECOVERY_TARGET (0.85) before resuming field work.
        assert!(!is_battery_recovery_complete(&[
            (GearKind::Thermometer, 0.60),
            (GearKind::EMFMeter, 0.90),
        ]));
        assert!(is_battery_recovery_complete(&[
            (GearKind::Thermometer, BATTERY_RECOVERY_TARGET),
            (GearKind::EMFMeter, 0.95),
        ]));
    }

    #[test]
    fn ghost_and_breach_visibility_gate_pitch_dark_and_behind_player() {
        // Roaming ghost in pitch darkness -> hidden even in LoS and facing cone.
        assert!(!is_ghost_fairly_visible(
            true, 1.0, 3.0, 0.0, false, false, 0.0, 0.0, 1.0, 0.0, 0.0, true
        ));
        // Roaming ghost behind Theo -> hidden even when room is brightly lit.
        assert!(!is_ghost_fairly_visible(
            true, 1.0, 3.0, 0.0, false, false, 0.0, 0.0, 1.0, 0.8, 0.0, false
        ));
        // Roaming ghost with low visual alpha -> hidden.
        assert!(!is_ghost_fairly_visible(
            true, 1.0, 3.0, 0.0, false, false, 0.0, 0.0, 0.05, 0.8, 0.0, true
        ));
        // Illuminated roaming ghost in facing cone & LoS -> visible.
        assert!(is_ghost_fairly_visible(
            true, 1.0, 3.0, 0.0, false, false, 0.0, 0.0, 1.0, 0.25, 0.0, true
        ));
        // Hunting / warning / target / repellent flash bypass darkness & cone when in LoS.
        assert!(is_ghost_fairly_visible(
            true, 0.5, 6.0, 1.0, false, false, 0.0, 0.0, 0.0, 0.0, 0.0, false
        ));
        assert!(is_ghost_fairly_visible(
            true, 0.5, 6.0, 0.0, true, false, 0.0, 0.0, 0.0, 0.0, 0.0, false
        ));
        assert!(is_ghost_fairly_visible(
            true, 0.5, 6.0, 0.0, false, true, 0.0, 0.0, 0.0, 0.0, 0.0, false
        ));
        assert!(is_ghost_fairly_visible(
            true, 0.5, 6.0, 0.0, false, false, 0.2, 0.0, 0.0, 0.0, 0.0, false
        ));
        assert!(is_ghost_fairly_visible(
            true, 0.5, 6.0, 0.0, false, false, 0.0, 0.2, 0.0, 0.0, 0.0, false
        ));
        // Behind wall (vis == 0.0) -> still hidden even during hunt.
        assert!(!is_ghost_fairly_visible(
            true, 0.0, 3.0, 1.0, true, true, 0.0, 0.0, 1.0, 1.0, 1.0, true
        ));

        // Breach in pitch darkness 8 tiles away -> NOT sighted.
        assert!(!is_breach_fairly_visible(true, 1.0, 8.0, 0.0, 0.0));
        // Breach very close (<= 3.5 tiles) in LoS -> sighted.
        assert!(is_breach_fairly_visible(true, 1.0, 3.2, 0.0, 0.0));
        // Breach illuminated from afar -> sighted.
        assert!(is_breach_fairly_visible(true, 1.0, 8.0, 0.2, 0.0));
    }

    #[test]
    fn blocked_cold_spot_interrupt_terminates_without_resplicing() {
        let mut belief = WorldBelief::default();
        for (room, temp) in [
            ("R1", 18.0),
            ("R2", 18.2),
            ("R3", 17.9),
            ("R4", 18.1),
            ("R5", 18.0),
            ("R6", 17.8),
            ("IceLeaf", 4.0),
        ] {
            belief.record_temp_sample(room, temp, Vec3::ZERO, 1.0, 1);
        }
        assert_eq!(
            belief.coldest_unhandled_cold_spot().map(|(r, _, _)| r),
            Some("IceLeaf".to_string())
        );

        let mut state = TheoV3State {
            active_cold_spot_room: Some("IceLeaf".to_string()),
            ..Default::default()
        };
        record_blocked_cold_spot(&mut state, &mut belief, "IceLeaf", false);
        assert!(state.blocked_cold_spot_rooms.contains("IceLeaf"));
        assert!(state.active_cold_spot_room.is_none());
        assert!(belief.coldest_unhandled_cold_spot().is_none());
    }

    #[test]
    fn post_spray_hold_exits_truck_mid_flask_and_waits_15s_when_empty() {
        let bait = SkillRequest::BaitAndExpel {
            breach_room: "Kitchen".to_string(),
        };
        // Mid-flask retreat (expel_sprayed=true, flask_empty=false) must NOT trap Theo in Truck.
        assert!(!should_hold_in_van_post_spray(&bait, true, false, false));
        // Empty flask post-spray MUST hold inside Truck even after planner switches to CraftRepellent.
        let craft = SkillRequest::CraftRepellent {
            ghost_name: "Wraith".to_string(),
        };
        assert!(should_hold_in_van_post_spray(&craft, true, true, true));

        let mut state = TheoV3State {
            expel_sprayed: true,
            ..Default::default()
        };
        // Flask empties outside Van -> latches pending hold + 30s recraft cooldown.
        update_post_empty_flask_van_wait(&mut state, false, false, 0.1, 10.0);
        assert!(state.post_empty_flask_van_wait_pending);
        assert!(state.repellent_recraft_cooldown_secs >= REPELLENT_RECRAFT_COOLDOWN_SECS);
        // Even if recraft cooldown hits 0 early, Theo stays inside Van for full 15s.
        state.repellent_recraft_cooldown_secs = 0.0;
        update_post_empty_flask_van_wait(&mut state, false, true, 10.0, 20.0);
        assert!(state.post_empty_flask_van_wait_pending);
        update_post_empty_flask_van_wait(&mut state, false, true, 5.1, 25.1);
        assert!(!state.post_empty_flask_van_wait_pending);
        assert!(!state.expel_sprayed);
    }

    #[test]
    fn recover_in_van_suppresses_truck_exit_during_post_empty_flask_wait() {
        // Cooldown expired + no pending post-empty-flask wait -> allowed to exit.
        assert!(can_exit_truck_after_van_recovery(0.0, false));
        // Cooldown active -> cannot exit.
        assert!(!can_exit_truck_after_van_recovery(0.2, false));
        // Post-empty-flask wait pending -> must stay inside Truck even with zero cooldown.
        assert!(!can_exit_truck_after_van_recovery(0.0, true));
    }

    #[test]
    fn heard_roar_matches_audio_detail_not_source() {
        let roar = unagent_core::HeardAudioEvent {
            timestamp_secs: 10.0,
            source: "sound".to_string(),
            detail: "sounds/ghost-roar-1.ogg".to_string(),
            volume: Some(1.0),
        };
        assert!(is_recent_roar_event(&roar, 10.3));
        assert!(!is_recent_roar_event(&roar, 10.8));

        let footstep = unagent_core::HeardAudioEvent {
            timestamp_secs: 10.0,
            source: "roar_category".to_string(),
            detail: "sounds/player-footstep.ogg".to_string(),
            volume: Some(0.5),
        };
        assert!(!is_recent_roar_event(&footstep, 10.1));
    }

    #[test]
    fn pack_kit_skips_exhausted_zero_stock_tools_without_looping() {
        let allowed = vec![
            GearKind::Flashlight,
            GearKind::Thermometer,
            GearKind::EMFMeter,
            GearKind::UVTorch,
        ];
        let carried: HashSet<GearKind> = [GearKind::Flashlight].into_iter().collect();
        let van_buttons = allowed.clone();
        // Thermometer and EMFMeter have 0/1 docked in Van; only UVTorch is docked.
        let docked: HashSet<GearKind> = [GearKind::UVTorch].into_iter().collect();

        assert_eq!(
            select_next_pack_kind(&allowed, &carried, &van_buttons, &docked),
            Some(GearKind::UVTorch)
        );

        // Once UVTorch is carried (or 0 docked remain), PackKit finishes cleanly (None) instead of looping.
        let carried_all: HashSet<GearKind> = [GearKind::Flashlight, GearKind::UVTorch]
            .into_iter()
            .collect();
        assert_eq!(
            select_next_pack_kind(&allowed, &carried_all, &van_buttons, &docked),
            None
        );
        let empty_docked: HashSet<GearKind> = HashSet::new();
        assert_eq!(
            select_next_pack_kind(&allowed, &carried, &van_buttons, &empty_docked),
            None
        );
    }
}
