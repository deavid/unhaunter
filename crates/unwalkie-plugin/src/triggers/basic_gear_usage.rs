// In unwalkie/src/triggers/basic_gear_usage.rs

use bevy::prelude::*;
use bevy_platform::collections::HashMap;
use unboard_core::resources::roomdb::RoomTopology;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::components::core::Battery;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::flashlight::{Flashlight, FlashlightStatus};
use unghost_core::resources::haunt_state::HauntState;
use unghost_core::resources::signals::GhostHuntSignals;
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::evidence::Evidence;
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};

use uncommon_states_core::UIContextState;
use unmission_core::resources::HauntingClearedState;
use unmission_core::types::SimulationState;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unwalkie_core::events::walkie_types::WalkieEvent;
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay; // Core walkie types

fn is_gear_active(toggle: &Toggleable, flashlight: Option<&Flashlight>) -> bool {
    toggle.is_on || flashlight.is_some_and(|f| f.status != FlashlightStatus::Off)
}

#[derive(Default)]
struct GearTransitionState {
    initialized: bool,
    last_active_hand: Option<Entity>,
    last_gear_on: HashMap<Entity, bool>,
}

impl GearTransitionState {
    fn reset(&mut self) {
        self.initialized = false;
        self.last_active_hand = None;
        self.last_gear_on.clear();
    }

    /// Observes domain state transitions (`resolved_active_hand()` changing or any
    /// carried gear's active/lit state transitioning `false -> true`) and returns
    /// `(switched_hand, activated_gear)`.
    fn observe(
        &mut self,
        player_gear: &PlayerGear,
        q_gear: &Query<(
            &GearKind,
            &Toggleable,
            Option<&Battery>,
            Option<&Flashlight>,
        )>,
    ) -> (bool, bool) {
        let current_hand = player_gear.resolved_active_hand();
        let switched_hand = self.initialized && self.last_active_hand != current_hand;
        self.last_active_hand = current_hand;

        let mut activated_gear = false;
        let mut next_gear_on = HashMap::new();
        for entity in player_gear.all_gear_entities() {
            if let Ok((_, toggle, _, flashlight)) = q_gear.get(entity) {
                let is_on = is_gear_active(toggle, flashlight);
                if self.initialized
                    && self.last_gear_on.get(&entity).copied() == Some(false)
                    && is_on
                {
                    activated_gear = true;
                }
                next_gear_on.insert(entity, is_on);
            }
        }
        self.last_gear_on = next_gear_on;
        self.initialized = true;
        (switched_hand, activated_gear)
    }
}

// Local struct to track the state for this specific trigger
#[derive(Debug, PartialEq, Clone)] // Added Clone for easier assignment
struct RightHandGearStateTracker {
    gear_kind: GearKind,    // The kind of evidence-gathering gear in the right hand.
    inactive_duration: f32, // How long it's been in hand, inactive, and trigger key not pressed.
}

#[allow(clippy::too_many_arguments)]
fn trigger_gear_selected_not_activated_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    room_topology: Res<RoomTopology>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        (&PlayerGear, &Position),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    q_gear: Query<(
        &GearKind,
        &Toggleable,
        Option<&Battery>,
        Option<&Flashlight>,
    )>,
    mut tracker: Local<Option<RightHandGearStateTracker>>,
    mut r_triggered: Local<i32>,
    mut gear_transitions: Local<GearTransitionState>,
) {
    // 1. Check Global Conditions (InGame, Player inside location)
    if *app_state.get() != UIContextState::InGame {
        *tracker = None;
        *r_triggered = 0;
        gear_transitions.reset();
        return;
    }

    let mut any_player_matches = false;
    let mut current_gear_kind = GearKind::None;
    let mut reset_timer_this_frame = false;

    for (player_gear, player_pos) in player_query.iter() {
        let (switched_hand, activated_gear) = gear_transitions.observe(player_gear, &q_gear);
        if activated_gear {
            *r_triggered += 1;
            reset_timer_this_frame = true;
        } else if switched_hand {
            reset_timer_this_frame = true;
        }

        if room_topology
            .room_tiles
            .get(&player_pos.to_board_position())
            .is_none()
        {
            continue;
        }

        // 2. Inspect Active-Hand Gear & Check if it's an Evidence Tool
        let Some(right_hand_entity) = player_gear.resolved_active_hand() else {
            continue;
        };

        let Ok((gear_kind, toggle, battery_opt, flashlight_opt)) = q_gear.get(right_hand_entity)
        else {
            continue;
        };

        if *gear_kind == GearKind::None {
            continue;
        }

        if Evidence::try_from(gear_kind).is_err() {
            // Not an evidence-gathering tool (e.g., Flashlight, Quartz, Salt, Sage)
            continue;
        }

        // 3. Check Gear State Conditions (Can be enabled AND is not currently enabled)
        let can_enable = if let Some(battery) = battery_opt {
            battery.level > 0.0
        } else {
            true
        };

        if !can_enable || is_gear_active(toggle, flashlight_opt) {
            continue;
        }

        any_player_matches = true;
        current_gear_kind = *gear_kind;
        break;
    }

    if player_query.is_empty() {
        gear_transitions.reset();
    }

    if !any_player_matches {
        if tracker.is_some() {
            *tracker = None;
        }
        return;
    }

    // 4. Manage Tracker State & Timer
    match tracker.as_mut() {
        Some(current_tracker_mut) => {
            if current_tracker_mut.gear_kind != current_gear_kind || reset_timer_this_frame {
                // Gear changed or player activated/switched gear -> reset tracker
                *current_tracker_mut = RightHandGearStateTracker {
                    gear_kind: current_gear_kind,
                    inactive_duration: 0.0,
                };
            } else {
                // Same gear, not enabled, no activation/switch -> increment duration.
                current_tracker_mut.inactive_duration += time.delta_secs();
            }
        }
        None => {
            // No tracker existed, or it was reset. Initialize for the current gear.
            // Don't start timer on the frame of an activation/switch transition.
            if !reset_timer_this_frame {
                *tracker = Some(RightHandGearStateTracker {
                    gear_kind: current_gear_kind,
                    inactive_duration: 0.0,
                });
            }
        }
    }

    // 5. Check Duration and Trigger Event
    if let Some(current_tracker_ref) = tracker.as_ref() {
        const INACTIVITY_THRESHOLD_SECONDS: f32 = 10.0;
        if current_tracker_ref.inactive_duration
            >= INACTIVITY_THRESHOLD_SECONDS * (1 + *r_triggered * 5) as f32
            && crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::GearSelectedNotActivated,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            )
        {
            // Event was successfully set to play. Reset local tracker to prevent immediate re-trigger for this instance.
            *tracker = None;
        }
    }
}

const HOTSPOT_DURATION_THRESHOLD: f32 = 30.0; // Seconds
const HOTSPOT_PROXIMITY_THRESHOLD: f32 = 5.0; // Game units for "near ghost"

#[derive(PartialEq, Clone, Debug)]
struct IneffectiveToolInHotspotTracker {
    tool_in_hand: GearKind, // Thermometer or EMFMeter
    duration_in_hotspot_with_ineffective_tool_active: f32,
}

#[allow(clippy::too_many_arguments)]
fn trigger_did_not_switch_starting_gear_in_hotspot_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        (&PlayerSprite, &PlayerGear, &Position),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    hunt_signals: Res<GhostHuntSignals>,
    haunt_state: Res<HauntState>, // For actual ghost evidences & fallback breach_pos
    room_topology: Res<RoomTopology>,
    difficulty: Res<CurrentDifficulty>,
    q_gear: Query<(
        &GearKind,
        &Toggleable,
        Option<&Battery>,
        Option<&Flashlight>,
    )>,
    mut tracker: Local<Option<IneffectiveToolInHotspotTracker>>,
    mut gear_transitions: Local<GearTransitionState>,
) {
    // 1. System Run Condition & Chapter Check
    if *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || haunting_cleared.as_deref().is_some_and(|s| s.cleared)
        || haunt_state.evidences.is_empty()
    {
        if tracker.is_some() {
            *tracker = None;
        }
        gear_transitions.reset();
        return;
    }
    let current_chapter_index = difficulty.0.index();
    if current_chapter_index > undifficulty_core::difficulty::Difficulty::TutorialChapter2.index() {
        // Only for Chapter 1 & 2 (or non-tutorial)
        if tracker.is_some() {
            *tracker = None;
        } // Reset if chapter is too high
        gear_transitions.reset();
        return;
    }

    if player_query.is_empty() {
        gear_transitions.reset();
    }

    // 2. Get Ghost Info
    // Ghost's current position (if available) and its definitive spawn_point (breach)
    let mut ghost_targets = vec![];
    if let Some(primary) = hunt_signals.primary.clone() {
        ghost_targets.push((primary.spawn_point, Some(primary.position)));
    }
    if ghost_targets.is_empty() {
        ghost_targets.push((haunt_state.breach_pos.to_board_position(), None));
    }

    let mut any_in_hotspot_with_ineffective_tool = false;
    let mut current_tool_kind = GearKind::None;
    let mut reset_timer_this_frame = false;

    for (_player_sprite, player_gear, player_pos) in player_query.iter() {
        let (switched_hand, activated_gear) = gear_transitions.observe(player_gear, &q_gear);
        if switched_hand || activated_gear {
            reset_timer_this_frame = true;
        }

        for (ghost_spawn_bpos, current_ghost_live_pos_opt) in &ghost_targets {
            // 3. Hotspot Check
            let player_bpos = player_pos.to_board_position();
            let player_room = room_topology.room_tiles.get(&player_bpos);
            let breach_room = room_topology.room_tiles.get(ghost_spawn_bpos);

            let mut in_hotspot = false;
            if player_room.is_some() {
                if player_room == breach_room {
                    // In breach room
                    in_hotspot = true;
                }
                if let Some(ghost_live_pos) = current_ghost_live_pos_opt
                    && player_room
                        == room_topology
                            .room_tiles
                            .get(&ghost_live_pos.to_board_position())
                {
                    // In live ghost's current room
                    in_hotspot = true;
                }
            }
            if !in_hotspot {
                // Proximity check if not in same room by definition
                if let Some(ghost_live_pos) = current_ghost_live_pos_opt {
                    if player_pos.distance(ghost_live_pos) < HOTSPOT_PROXIMITY_THRESHOLD {
                        in_hotspot = true;
                    }
                } else {
                    // If no live ghost, check proximity to breach
                    if player_pos.distance(&ghost_spawn_bpos.to_position_center())
                        < HOTSPOT_PROXIMITY_THRESHOLD
                    {
                        in_hotspot = true;
                    }
                }
            }

            if !in_hotspot {
                continue;
            }

            // 4. Inspect Active-Hand Gear
            let Some(right_hand_entity) = player_gear.resolved_active_hand() else {
                continue;
            };
            let Ok((gear_kind, toggle, _, flashlight_opt)) = q_gear.get(right_hand_entity) else {
                continue;
            };
            let tool_kind = *gear_kind;

            if tool_kind != GearKind::Thermometer && tool_kind != GearKind::EMFMeter {
                continue;
            }
            if !is_gear_active(toggle, flashlight_opt) {
                continue;
            }

            // 5. Check Tool Effectiveness
            let evidence_from_current_tool = Evidence::try_from(&tool_kind).ok();
            let tool_is_ineffective =
                evidence_from_current_tool.is_none_or(|ev| !haunt_state.evidences.contains(&ev));

            if !tool_is_ineffective {
                // Tool *could* be useful for this ghost
                continue;
            }

            // 6. Check if Player Has the *Other* Starting Tool on their Belt (cycleable via [Q]/[1]-[4]/scroll; exclude zipped backpack!)
            let other_tool_kind = if tool_kind == GearKind::Thermometer {
                GearKind::EMFMeter
            } else {
                GearKind::Thermometer
            };

            let mut player_has_other_tool = false;
            for e in player_gear.belt.iter().copied().flatten() {
                if Some(e) != Some(right_hand_entity)
                    && let Ok((k, _, _, _)) = q_gear.get(e)
                    && *k == other_tool_kind
                {
                    player_has_other_tool = true;
                    break;
                }
            }

            if player_has_other_tool {
                any_in_hotspot_with_ineffective_tool = true;
                current_tool_kind = tool_kind;
                break;
            }
        }
        if any_in_hotspot_with_ineffective_tool {
            break;
        }
    }

    if !any_in_hotspot_with_ineffective_tool || reset_timer_this_frame {
        if tracker.is_some() {
            *tracker = None;
        }
        return;
    }

    // 7. Manage Tracker & Trigger
    match tracker.as_mut() {
        Some(current_tracker_mut) => {
            if current_tracker_mut.tool_in_hand == current_tool_kind {
                current_tracker_mut.duration_in_hotspot_with_ineffective_tool_active +=
                    time.delta_secs();
            } else {
                // Tool in hand changed, reset tracker
                *current_tracker_mut = IneffectiveToolInHotspotTracker {
                    tool_in_hand: current_tool_kind,
                    duration_in_hotspot_with_ineffective_tool_active: 0.0,
                };
            }
        }
        None => {
            *tracker = Some(IneffectiveToolInHotspotTracker {
                tool_in_hand: current_tool_kind,
                duration_in_hotspot_with_ineffective_tool_active: 0.0,
            });
        }
    }

    if let Some(current_tracker_ref) = tracker.as_ref()
        && current_tracker_ref.duration_in_hotspot_with_ineffective_tool_active
            > HOTSPOT_DURATION_THRESHOLD
        && crate::triggers::net::walkie_set_or_propose(
            WalkieEvent::DidNotSwitchStartingGearInHotspot,
            time.elapsed_secs_f64(),
            &mut walkie_play,
            &mut ev_propose,
        )
    {
        *tracker = None; // Reset after triggering
    }
}

const MIN_CHAPTER_FOR_CYCLE_HINT: usize = 1; // TutorialChapter2 is at index 1
const TOOL_ACTIVE_THRESHOLD_SECONDS: f32 = 90.0;
const Q_PRESS_INACTIVITY_THRESHOLD_SECONDS: f32 = 75.0;

#[derive(PartialEq, Clone, Debug, Default)]
struct GearCycleUsageTracker {
    right_hand_tool_active: Option<GearKind>,
    time_with_current_tool_continuously_active: f32,
    time_since_last_q_press: f32,
}

#[allow(clippy::too_many_arguments)]
fn trigger_did_not_cycle_to_other_gear_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        (&PlayerGear, &Position),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    room_topology: Res<RoomTopology>,
    difficulty: Res<CurrentDifficulty>,
    hunt_signals: Res<GhostHuntSignals>,
    q_gear: Query<(
        &GearKind,
        &Toggleable,
        Option<&Battery>,
        Option<&Flashlight>,
    )>,
    mut tracker: Local<GearCycleUsageTracker>, // No Option, always track
    mut gear_transitions: Local<GearTransitionState>,
) {
    // 1. System Run Condition & Chapter Check
    if *app_state.get() != UIContextState::InGame {
        *tracker = GearCycleUsageTracker::default(); // Reset on state change
        gear_transitions.reset();
        return;
    }
    let current_chapter_index = difficulty.0.index();
    if current_chapter_index < MIN_CHAPTER_FOR_CYCLE_HINT {
        *tracker = GearCycleUsageTracker::default();
        gear_transitions.reset();
        return;
    }

    // 2. Get Player Info & Location Check
    let mut matched_player_gear: Option<&PlayerGear> = None;

    for (player_gear, player_pos) in player_query.iter() {
        if room_topology
            .room_tiles
            .get(&player_pos.to_board_position())
            .is_some()
        {
            matched_player_gear = Some(player_gear);
            break;
        }
    }

    let Some(player_gear) = matched_player_gear else {
        *tracker = GearCycleUsageTracker::default();
        gear_transitions.reset();
        return;
    };

    let (switched_hand, activated_gear) = gear_transitions.observe(player_gear, &q_gear);

    // Check if any ghost is currently hunting - pause tracking if so
    if hunt_signals.any_hunting {
        // Don't reset tracker, just return and pause tracking while ghost is hunting
        return;
    }

    // 3. Manage Tracker - time_since_last_q_press (reset on any active-hand switch)
    if switched_hand {
        tracker.time_since_last_q_press = 0.0;
    } else {
        tracker.time_since_last_q_press += time.delta_secs();
    }

    // 4. Manage Tracker - time_with_current_tool_continuously_active
    let mut current_right_tool_kind = GearKind::None;
    let mut is_current_tool_an_active_evidence_tool = false;
    let right_hand_opt = player_gear.resolved_active_hand();

    if let Some(right_hand_entity) = right_hand_opt
        && let Ok((kind, toggle, _, flashlight_opt)) = q_gear.get(right_hand_entity)
    {
        current_right_tool_kind = *kind;
        if *kind != GearKind::None
            && Evidence::try_from(kind).is_ok()
            && is_gear_active(toggle, flashlight_opt)
        {
            is_current_tool_an_active_evidence_tool = true;
        }
    }

    if activated_gear || switched_hand {
        tracker.time_with_current_tool_continuously_active = 0.0;
        tracker.right_hand_tool_active = if is_current_tool_an_active_evidence_tool {
            Some(current_right_tool_kind)
        } else {
            None
        };
    } else if is_current_tool_an_active_evidence_tool {
        if tracker.right_hand_tool_active == Some(current_right_tool_kind) {
            tracker.time_with_current_tool_continuously_active += time.delta_secs();
        } else {
            // Tool changed or just became an active evidence tool
            tracker.right_hand_tool_active = Some(current_right_tool_kind);
            tracker.time_with_current_tool_continuously_active = 0.0;
        }
    } else {
        // No active evidence tool in right hand, or not an evidence tool
        tracker.right_hand_tool_active = None;
        tracker.time_with_current_tool_continuously_active = 0.0;
    }

    // 5. Check for Other Usable Evidence Tools on the Belt (belt-only [Q] excludes zipped-away backpack!)
    if !is_current_tool_an_active_evidence_tool {
        // Only proceed if current tool is an active evidence one
        return;
    }

    let mut has_other_usable_evidence_tools = false;

    let check_gear = |entity: Entity| -> bool {
        if Some(entity) == right_hand_opt {
            return false;
        }
        if let Ok((kind, _, battery_opt, _)) = q_gear.get(entity)
            && *kind != GearKind::None &&
               *kind != current_right_tool_kind && // Different tool
               Evidence::try_from(kind).is_ok()
        {
            // Check if it *can* be enabled
            if let Some(battery) = battery_opt {
                return battery.level > 0.0;
            }
            return true;
        }
        false
    };

    for e in player_gear.belt.iter().copied().flatten() {
        if check_gear(e) {
            has_other_usable_evidence_tools = true;
            break;
        }
    }

    if !has_other_usable_evidence_tools {
        return; // No other distinct, usable evidence tools on belt to cycle to
    }
    // 6. Trigger Condition
    // FIXME: Verification needed: Not sure if this trigger actually fires. Don't recall it having fired in testing.
    if tracker.time_with_current_tool_continuously_active > TOOL_ACTIVE_THRESHOLD_SECONDS
        && tracker.time_since_last_q_press > Q_PRESS_INACTIVITY_THRESHOLD_SECONDS
        && crate::triggers::net::walkie_set_or_propose(
            WalkieEvent::DidNotCycleToOtherGear,
            time.elapsed_secs_f64(),
            &mut walkie_play,
            &mut ev_propose,
        )
    {
        // Reset timers after successfully triggering to give player time
        tracker.time_with_current_tool_continuously_active = 0.0;
        tracker.time_since_last_q_press = 0.0;
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        (
            trigger_gear_selected_not_activated_system,
            trigger_did_not_switch_starting_gear_in_hotspot_system,
            trigger_did_not_cycle_to_other_gear_system,
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use undifficulty_core::difficulty::Difficulty;
    use ungear_core::components::playergear::ActiveHandSlot;
    use unspatial_core::boardposition::BoardPosition;

    #[test]
    fn did_not_cycle_ignores_zipped_backpack_and_resets_on_domain_hand_switch_and_activation() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(25)));
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(60));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        });
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter3));
        app.insert_resource(GhostHuntSignals::default());
        app.insert_resource(HauntState::default());
        app.add_message::<ProposeWalkieEvent>();

        let mut room_topology = RoomTopology::default();
        room_topology.room_tiles.insert(
            BoardPosition::from_ndidx((20, 20, 0)),
            "Kitchen".to_string(),
        );
        app.insert_resource(room_topology);
        app_setup(&mut app);
        app.update();

        // Active EMF on belt[0], Thermometer zipped in backpack[0] (NOT on belt!)
        let emf = app
            .world_mut()
            .spawn((GearKind::EMFMeter, Toggleable { is_on: true }))
            .id();
        let thermo = app
            .world_mut()
            .spawn((GearKind::Thermometer, Toggleable { is_on: false }))
            .id();

        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(emf);
        gear.backpack[0] = Some(thermo);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        gear.sync_legacy_mirrors();

        let player = app
            .world_mut()
            .spawn((
                Position::new_i64(20, 20, 0),
                MainPlayer,
                PlayerSprite::default(),
                gear,
            ))
            .id();

        // Even after 125s (5 * 25s), must NOT suggest [Q] cycle because Thermometer is in backpack, not belt!
        for _ in 0..5 {
            app.update();
        }
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Move Thermometer onto belt[1] and switch active hand to thermo -> back to emf (domain hand change resets timers)
        {
            let mut pgear = app.world_mut().get_mut::<PlayerGear>(player).unwrap();
            pgear.backpack[0] = None;
            pgear.belt[1] = Some(thermo);
            pgear.active_slot = Some(ActiveHandSlot::Belt(1));
            pgear.sync_legacy_mirrors();
        }
        app.update();
        {
            let mut pgear = app.world_mut().get_mut::<PlayerGear>(player).unwrap();
            pgear.active_slot = Some(ActiveHandSlot::Belt(0));
            pgear.sync_legacy_mirrors();
        }
        app.update(); // active = 0s, since_q = 0s

        // Advance 3 frames (75s), then switch active hand to belt[1] and back to belt[0] to reset since_q
        for _ in 0..3 {
            app.update();
        }
        {
            let mut pgear = app.world_mut().get_mut::<PlayerGear>(player).unwrap();
            pgear.active_slot = Some(ActiveHandSlot::Belt(1));
            pgear.sync_legacy_mirrors();
        }
        app.update(); // resolved_active_hand() changed -> since_q = 0s
        {
            let mut pgear = app.world_mut().get_mut::<PlayerGear>(player).unwrap();
            pgear.active_slot = Some(ActiveHandSlot::Belt(0));
            pgear.sync_legacy_mirrors();
        }
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Advance 2 frames (50s), then deactivate & reactivate thermo on belt (Toggleable.is_on false -> true)
        app.update();
        app.update();
        app.world_mut().get_mut::<Toggleable>(thermo).unwrap().is_on = true;
        app.update(); // activated_gear = true -> active = 0s (since_q = 75s)
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Spectating player must NOT trigger even after 125s
        app.world_mut().entity_mut(player).insert(PlayerSpectating);
        for _ in 0..5 {
            app.update();
        }
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Remove PlayerSpectating and let 5 frames pass (125s > 90s active & > 75s since switch) -> fires DidNotCycleToOtherGear
        app.world_mut()
            .entity_mut(player)
            .remove::<PlayerSpectating>();
        for _ in 0..5 {
            app.update();
        }
        let proposals = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(proposals, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::DidNotCycleToOtherGear)
        );
    }

    #[test]
    fn gear_selected_not_activated_tracks_domain_activation_and_resets_r_triggered_on_exit() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(6)));
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(60));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        });
        app.add_message::<ProposeWalkieEvent>();

        let mut room_topology = RoomTopology::default();
        room_topology
            .room_tiles
            .insert(BoardPosition::from_ndidx((5, 5, 0)), "Hall".to_string());
        app.insert_resource(room_topology);
        app.add_systems(Update, trigger_gear_selected_not_activated_system);
        app.update();

        let emf = app
            .world_mut()
            .spawn((GearKind::EMFMeter, Toggleable { is_on: false }))
            .id();
        let flashlight = app
            .world_mut()
            .spawn((
                GearKind::Flashlight,
                Toggleable { is_on: false },
                Flashlight {
                    status: FlashlightStatus::Off,
                },
            ))
            .id();
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(emf);
        gear.belt[1] = Some(flashlight);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        gear.sync_legacy_mirrors();

        app.world_mut().spawn((
            Position::new_i64(5, 5, 0),
            MainPlayer,
            PlayerSprite::default(),
            gear,
        ));

        // Activate flashlight via domain state (status != Off) -> increments r_triggered (threshold becomes 60s)
        app.update(); // initializes gear_transitions + tracker (0s)
        app.world_mut()
            .get_mut::<Flashlight>(flashlight)
            .unwrap()
            .status = FlashlightStatus::Low;
        app.update(); // activated_gear -> r_triggered == 1, resets tracker

        // Wait 24s (4 frames * 6s) -> >= 10s base threshold, < 60s scaled threshold -> must NOT fire
        for _ in 0..4 {
            app.update();
        }
        assert!(app.world().resource::<WalkiePlay>().event.is_none());

        // Leave InGame while tracker could be None (e.g. switch to active flashlight first), then re-enter InGame:
        // r_triggered must reset to 0 even when tracker was None!
        app.world_mut().get_mut::<Toggleable>(emf).unwrap().is_on = true;
        app.update(); // tracker becomes None
        app.insert_resource(NextState::Pending(UIContextState::MainMenu));
        app.update();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.world_mut().get_mut::<Toggleable>(emf).unwrap().is_on = false;
        app.update(); // enter InGame, initializes tracker (0s) with r_triggered == 0

        // After 12s (2 frames * 6s >= 10s), fires GearSelectedNotActivated immediately because r_triggered reset to 0
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::GearSelectedNotActivated)
        );
    }
}
