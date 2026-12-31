use bevy::prelude::*;
use bevy_platform::collections::HashMap;
use enum_iterator::all;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::components::core::EvidenceSensor;
use ungear_core::components::playergear::PlayerGear;
use unghost_core::resources::haunt_state::HauntState;
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::resources::current_evidence_readings::CurrentEvidenceReadings;
use unmission_core::resources::HauntingClearedState;
use unmission_core::types::SimulationState;
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};
use unreplicon_core::components::MissionGoalEntity;
use untruck_core::components::in_truck::InTruck;
use unwalkie_core::events::walkie_types::{WalkieEvent, WalkieTalkingEvent};
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

const DELAY_AFTER_INCORRECT_MARKING_SECONDS: f32 = 10.0;

#[derive(PartialEq, Clone, Debug, Default)]
struct IncorrectEvidenceMarkedState {
    // We only care about EMF5 for this specific event.
    // If we generalize, this could hold Option<Evidence>.
    emf5_incorrectly_marked_since: Option<f32>, // Timestamp when EMF5 was first detected as incorrectly marked
}

#[allow(clippy::too_many_arguments)]
fn trigger_emf_non_emf5_fixation_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    q_active_player: Query<(), (With<MainPlayer>, Without<PlayerSpectating>)>,
    haunt_state: Res<HauntState>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    current_difficulty_res: Res<CurrentDifficulty>,
    mut incorrect_marker_state: Local<IncorrectEvidenceMarkedState>,
) {
    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::EMFNonEMF5Fixation))
    {
        *incorrect_marker_state = IncorrectEvidenceMarkedState::default();
    }

    let difficulty_info = &current_difficulty_res.0;
    if !difficulty_info.is_tutorial_difficulty()
        || *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || q_active_player.is_empty()
        || haunting_cleared.as_deref().is_some_and(|s| s.cleared)
        || haunt_state.evidences.is_empty()
    {
        *incorrect_marker_state = IncorrectEvidenceMarkedState::default();
        return;
    }

    let Some(ghost_guess) = q_gg.iter().next() else {
        *incorrect_marker_state = IncorrectEvidenceMarkedState::default();
        return;
    };

    // 2. Check Journal State for EMF5
    let emf5_marked_in_journal = ghost_guess.evidences_found.contains(&Evidence::EMFLevel5);

    // 3. Check Actual Ghost Evidences
    let ghost_actually_has_emf5 = haunt_state.evidences.contains(&Evidence::EMFLevel5);

    // 4. Detect Conflict
    let conflict_exists = emf5_marked_in_journal && !ghost_actually_has_emf5;

    // 5. Manage Timer and Trigger
    if conflict_exists {
        if incorrect_marker_state
            .emf5_incorrectly_marked_since
            .is_none()
        {
            // Conflict just started (or was re-detected after a reset)
            incorrect_marker_state.emf5_incorrectly_marked_since = Some(time.elapsed_secs());
        } else if let Some(start_time) = incorrect_marker_state.emf5_incorrectly_marked_since {
            let duration_of_conflict = time.elapsed_secs() - start_time;
            if duration_of_conflict > DELAY_AFTER_INCORRECT_MARKING_SECONDS {
                crate::triggers::net::walkie_set_or_propose(
                    unwalkie_core::events::walkie_types::WalkieEvent::EMFNonEMF5Fixation,
                    time.elapsed_secs_f64(),
                    &mut walkie_play,
                    &mut ev_propose,
                );
            }
        }
    } else if incorrect_marker_state
        .emf5_incorrectly_marked_since
        .is_some()
    {
        *incorrect_marker_state = IncorrectEvidenceMarkedState::default();
    }
}

const CONFLICT_DURATION_THRESHOLD_SECONDS: f32 = 60.0;

// Local state to track how long a conflicting evidence state has persisted
#[derive(Default)]
struct ConflictingEvidenceTracker {
    conflict_active_since_timestamp: Option<f32>,
}

#[allow(clippy::too_many_arguments)]
fn trigger_journal_conflicting_evidence_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    q_active_player: Query<(), (With<MainPlayer>, Without<PlayerSpectating>)>,
    haunt_state: Res<HauntState>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    mut tracker: Local<ConflictingEvidenceTracker>,
    current_difficulty_res: Res<CurrentDifficulty>,
) {
    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::JournalConflictingEvidence))
    {
        tracker.conflict_active_since_timestamp = None;
    }

    // 1. System Run Condition Checks
    // Never accuse the player of conflicting evidence after the haunting is cleared or when
    // `haunt_state.evidences` is empty (expelling the ghost clears it while GhostGuess stays intact).
    if *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || !current_difficulty_res.0.is_tutorial_difficulty()
        || q_active_player.is_empty()
        || haunting_cleared.as_deref().is_some_and(|s| s.cleared)
        || haunt_state.evidences.is_empty()
    {
        *tracker = ConflictingEvidenceTracker::default();
        return;
    }

    let Some(ghost_guess) = q_gg.iter().next() else {
        *tracker = ConflictingEvidenceTracker::default();
        return;
    };

    // 2. Check for Any Conflicting Evidence
    let current_conflict_exists = ghost_guess
        .evidences_found
        .iter()
        .any(|ev| !haunt_state.evidences.contains(ev))
        || ghost_guess
            .evidences_missing
            .iter()
            .any(|ev| haunt_state.evidences.contains(ev));

    // 3. Manage Timer and Trigger
    if current_conflict_exists {
        if tracker.conflict_active_since_timestamp.is_none() {
            // A conflict just started (or was re-detected after a reset/previous clear state)
            tracker.conflict_active_since_timestamp = Some(time.elapsed_secs());
        } else if let Some(start_time) = tracker.conflict_active_since_timestamp {
            let duration_of_conflict = time.elapsed_secs() - start_time;
            if duration_of_conflict > CONFLICT_DURATION_THRESHOLD_SECONDS {
                // TODO: Add PlayerProfileData check here.
                // FIXME: Verification needed: Not sure if this trigger actually fires. Don't recall it having fired in testing.
                crate::triggers::net::walkie_set_or_propose(
                    unwalkie_core::events::walkie_types::WalkieEvent::JournalConflictingEvidence,
                    time.elapsed_secs_f64(),
                    &mut walkie_play,
                    &mut ev_propose,
                );
            }
        }
    } else {
        // No conflict currently exists
        if tracker.conflict_active_since_timestamp.is_some() {
            // Conflict was just resolved
            tracker.conflict_active_since_timestamp = None;
        }
    }
}

#[derive(Resource, Default)] // Added derive Resource
struct ClearEvidenceTrackedState {
    tracked_clear_evidence: HashMap<Evidence, f64>, // time when it became clear
}

// How clear evidence needs to be to trigger the "confirmed" hint.
const CLEAR_EVIDENCE_THRESHOLD_FOR_HINT: f32 = 0.5; // Renamed for clarity
const TIME_VISIBLE_FOR_CKEY_HINT_SECONDS: f64 = 10.0;

#[allow(clippy::too_many_arguments)]
fn trigger_clear_evidence_no_action_ckey_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    evidence_readings: Res<CurrentEvidenceReadings>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    player_query: Query<
        (&PlayerSprite, &PlayerGear),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    mut tracked_state: ResMut<ClearEvidenceTrackedState>,
    q_evidence_sensor: Query<(&EvidenceSensor, Option<&Toggleable>)>,
) {
    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::ClearEvidenceFoundNoActionCKey))
    {
        tracked_state.tracked_clear_evidence.clear();
    }

    if *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || haunting_cleared.as_deref().is_some_and(|s| s.cleared)
        || player_query.is_empty()
    {
        tracked_state.tracked_clear_evidence.clear();
        return;
    }

    let ghost_guess = q_gg.iter().next();

    for (_player_sprite, player_gear) in player_query.iter() {
        let current_time = time.elapsed_secs_f64();
        let mut to_remove: Vec<Evidence> = Vec::new();

        for evidence_type in all::<Evidence>() {
            let already_marked =
                ghost_guess.is_some_and(|gg| gg.evidences_found.contains(&evidence_type));
            if already_marked {
                if tracked_state
                    .tracked_clear_evidence
                    .contains_key(&evidence_type)
                {
                    to_remove.push(evidence_type);
                }
                continue;
            }

            let mut is_evidence_clear_on_active_gear = false;

            let is_sensor_for_evidence = |entity: Option<Entity>| {
                entity
                    .and_then(|e| q_evidence_sensor.get(e).ok())
                    .is_some_and(|(s, toggle)| {
                        s.evidence == evidence_type && toggle.is_none_or(|t| t.is_on)
                    })
            };

            if is_sensor_for_evidence(player_gear.resolved_active_hand())
                && let Some(reading) = evidence_readings.get_reading(evidence_type)
                && reading.clarity >= CLEAR_EVIDENCE_THRESHOLD_FOR_HINT
            {
                is_evidence_clear_on_active_gear = true;
            }

            if is_evidence_clear_on_active_gear {
                let entry = tracked_state
                    .tracked_clear_evidence
                    .entry(evidence_type)
                    .or_insert(current_time);
                if current_time - *entry >= TIME_VISIBLE_FOR_CKEY_HINT_SECONDS {
                    crate::triggers::net::walkie_set_or_propose(
                        WalkieEvent::ClearEvidenceFoundNoActionCKey,
                        current_time,
                        &mut walkie_play,
                        &mut ev_propose,
                    );
                }
            } else {
                // Evidence is no longer clear for this type, remove from tracking
                if tracked_state
                    .tracked_clear_evidence
                    .contains_key(&evidence_type)
                {
                    to_remove.push(evidence_type);
                }
            }
        }
        for to_remove in to_remove {
            tracked_state.tracked_clear_evidence.remove(&to_remove);
        }
    }
}

#[derive(Resource, Default)] // Added derive Resource
struct NoActionTruckTrackedState {
    tracked_for_no_action_truck: HashMap<Evidence, f64>, // time when it became clear and unlogged
}
const TIME_UNLOGGED_FOR_TRUCK_HINT_SECONDS: f64 = 45.0;

#[allow(clippy::too_many_arguments)]
fn trigger_clear_evidence_no_action_truck_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    evidence_readings: Res<CurrentEvidenceReadings>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    q_field_player: Query<
        (),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    mut tracked_state: ResMut<NoActionTruckTrackedState>,
) {
    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::ClearEvidenceFoundNoActionTruck))
    {
        tracked_state.tracked_for_no_action_truck.clear();
    }

    if *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || haunting_cleared.as_deref().is_some_and(|s| s.cleared)
        || q_field_player.is_empty()
    {
        // Only trigger this hint when living MainPlayer is NOT in the truck
        tracked_state.tracked_for_no_action_truck.clear();
        return;
    }
    let Some(ghost_guess) = q_gg.iter().next() else {
        tracked_state.tracked_for_no_action_truck.clear();
        return;
    };

    let current_time = time.elapsed_secs_f64();
    let mut to_remove: Vec<Evidence> = Vec::new();

    for evidence_type in all::<Evidence>() {
        let mut is_evidence_clear_globally = false;
        if let Some(reading) = evidence_readings.get_reading(evidence_type)
            && reading.clarity >= CLEAR_EVIDENCE_THRESHOLD_FOR_HINT
        {
            is_evidence_clear_globally = true;
        }

        let player_already_marked_evidence = ghost_guess.evidences_found.contains(&evidence_type);

        if is_evidence_clear_globally && !player_already_marked_evidence {
            let entry = tracked_state
                .tracked_for_no_action_truck
                .entry(evidence_type)
                .or_insert(current_time);
            if current_time - *entry >= TIME_UNLOGGED_FOR_TRUCK_HINT_SECONDS {
                crate::triggers::net::walkie_set_or_propose(
                    WalkieEvent::ClearEvidenceFoundNoActionTruck,
                    current_time,
                    &mut walkie_play,
                    &mut ev_propose,
                );
            }
        } else {
            // Evidence no longer clear, or player marked it
            if tracked_state
                .tracked_for_no_action_truck
                .contains_key(&evidence_type)
            {
                to_remove.push(evidence_type);
            }
        }
    }
    for ev_type in to_remove {
        tracked_state.tracked_for_no_action_truck.remove(&ev_type);
    }
}

const MIN_EVIDENCE_COUNT_FOR_NO_JOURNAL_HINT: usize = 1;
const TIME_IN_TRUCK_NO_JOURNAL_ACTION_SECONDS: f64 = 20.0;

#[derive(Resource, Default)]
struct InTruckNoJournalActionState {
    time_entered_truck_with_unlogged_evidence: Option<f64>,
    hinted_this_truck_session: bool,
    last_seen_guess: Option<GhostGuess>,
}

#[allow(clippy::too_many_arguments)]
fn trigger_in_truck_with_evidence_no_journal_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    evidence_readings: Res<CurrentEvidenceReadings>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    mut system_state: ResMut<InTruckNoJournalActionState>,
    qp_in_truck: Query<&InTruck, (With<MainPlayer>, Without<PlayerSpectating>)>,
) {
    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::InTruckWithEvidenceNoJournal))
    {
        system_state.hinted_this_truck_session = true;
    }

    if *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || haunting_cleared.as_deref().is_some_and(|s| s.cleared)
    {
        system_state.time_entered_truck_with_unlogged_evidence = None;
        system_state.hinted_this_truck_session = false;
        system_state.last_seen_guess = None;
        return;
    }

    let current_time = time.elapsed_secs_f64();

    if !qp_in_truck.is_empty() {
        if system_state.hinted_this_truck_session {
            return; // Already hinted this session
        }

        let Some(ghost_guess) = q_gg.iter().next() else {
            return;
        };

        let player_interacted_with_journal_this_frame = system_state
            .last_seen_guess
            .as_ref()
            .is_some_and(|prev| prev != ghost_guess);
        system_state.last_seen_guess = Some(ghost_guess.clone());

        let mut unlogged_clear_evidence_count = 0;

        for evidence_type in all::<Evidence>() {
            let is_evidence_clear = evidence_readings
                .get_reading(evidence_type)
                .is_some_and(|reading| reading.clarity >= CLEAR_EVIDENCE_THRESHOLD_FOR_HINT);

            if is_evidence_clear && !ghost_guess.evidences_found.contains(&evidence_type) {
                unlogged_clear_evidence_count += 1;
            }
        }

        if unlogged_clear_evidence_count >= MIN_EVIDENCE_COUNT_FOR_NO_JOURNAL_HINT {
            if player_interacted_with_journal_this_frame {
                // Player interacted with journal while in truck; reset timer so they aren't nagged mid-edit
                system_state.time_entered_truck_with_unlogged_evidence = None;
            } else if let Some(time_entered) =
                system_state.time_entered_truck_with_unlogged_evidence
            {
                if current_time - time_entered >= TIME_IN_TRUCK_NO_JOURNAL_ACTION_SECONDS {
                    // FIXME: Verification needed: Not sure if this trigger actually fires. Don't recall it having fired in testing.
                    crate::triggers::net::walkie_set_or_propose(
                        WalkieEvent::InTruckWithEvidenceNoJournal,
                        current_time,
                        &mut walkie_play,
                        &mut ev_propose,
                    );
                }
            } else {
                system_state.time_entered_truck_with_unlogged_evidence = Some(current_time);
            }
        } else {
            // Not enough unlogged evidence, or all evidence logged
            system_state.time_entered_truck_with_unlogged_evidence = None;
        }
    } else {
        // Not in truck
        system_state.time_entered_truck_with_unlogged_evidence = None;
        system_state.hinted_this_truck_session = false;
        system_state.last_seen_guess = None;
    }
}

// How clear evidence needs to be to trigger the "confirmed" hint.
const CLEAR_EVIDENCE_CONFIRMATION_THRESHOLD: f32 = 0.5;

/// Generic system to trigger "Evidence Confirmed" walkie events.
#[allow(clippy::too_many_arguments)]
fn trigger_evidence_confirmed_feedback_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    haunt_state: Res<HauntState>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    evidence_readings: Res<CurrentEvidenceReadings>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    q_active_player: Query<(), (With<MainPlayer>, Without<PlayerSpectating>)>,
    current_difficulty_res: Res<CurrentDifficulty>,
) {
    let is_ready_and_active = *app_state.get() == UIContextState::InGame
        && sim_state
            .as_deref()
            .is_none_or(|s| *s == SimulationState::Ready)
        && !haunting_cleared.as_deref().is_some_and(|s| s.cleared);

    for talking_ev in ev_walkie_talking.read() {
        let confirmed_evidence = match talking_ev.event {
            WalkieEvent::FreezingTempsEvidenceConfirmed => Some(Evidence::FreezingTemp),
            WalkieEvent::FloatingOrbsEvidenceConfirmed => Some(Evidence::FloatingOrbs),
            WalkieEvent::UVEctoplasmEvidenceConfirmed => Some(Evidence::UVEctoplasm),
            WalkieEvent::EMFLevel5EvidenceConfirmed => Some(Evidence::EMFLevel5),
            WalkieEvent::EVPEvidenceConfirmed => Some(Evidence::EVPRecording),
            WalkieEvent::SpiritBoxEvidenceConfirmed => Some(Evidence::SpiritBox),
            WalkieEvent::RLPresenceEvidenceConfirmed => Some(Evidence::RLPresence),
            WalkieEvent::CPM500EvidenceConfirmed => Some(Evidence::CPM500),
            _ => None,
        };
        if let Some(evidence_type) = confirmed_evidence
            && is_ready_and_active
            && haunt_state.evidences.contains(&evidence_type)
        {
            walkie_play.set_evidence_hint(evidence_type, time.elapsed_secs_f64());
        }
    }

    let difficulty_info = &current_difficulty_res.0;
    if !difficulty_info.is_tutorial_difficulty()
        || !is_ready_and_active
        || q_active_player.is_empty()
    {
        return;
    }

    let ghost_guess = q_gg.iter().next();
    use enum_iterator::all;

    for evidence_type in all::<Evidence>() {
        // Never confirm stale/non-ghost clarity as real evidence
        if !haunt_state.evidences.contains(&evidence_type) {
            continue;
        }
        // Iterate through all defined Evidence types
        if let Some(reading) = evidence_readings.get_reading(evidence_type)
            && reading.clarity >= CLEAR_EVIDENCE_CONFIRMATION_THRESHOLD
        {
            // Evidence is currently clearly visible/audible

            // Skip hint if player has already acknowledged this evidence in their journal
            if ghost_guess.is_some_and(|gg| gg.evidences_found.contains(&evidence_type)) {
                continue;
            }

            // TODO: Add PlayerProfileData check here to limit hints for experienced players
            // e.g., if player_profile.level > 5 && evidence_type == Evidence::FreezingTemp { continue; }

            let walkie_event_to_send = match evidence_type {
                Evidence::FreezingTemp => Some(WalkieEvent::FreezingTempsEvidenceConfirmed),
                Evidence::FloatingOrbs => Some(WalkieEvent::FloatingOrbsEvidenceConfirmed),
                Evidence::UVEctoplasm => Some(WalkieEvent::UVEctoplasmEvidenceConfirmed),
                Evidence::EMFLevel5 => Some(WalkieEvent::EMFLevel5EvidenceConfirmed),
                Evidence::EVPRecording => Some(WalkieEvent::EVPEvidenceConfirmed),
                Evidence::SpiritBox => Some(WalkieEvent::SpiritBoxEvidenceConfirmed),
                Evidence::RLPresence => Some(WalkieEvent::RLPresenceEvidenceConfirmed),
                Evidence::CPM500 => Some(WalkieEvent::CPM500EvidenceConfirmed),
            };

            if let Some(event_to_send) = walkie_event_to_send {
                crate::triggers::net::walkie_set_or_propose(
                    event_to_send,
                    time.elapsed_secs_f64(),
                    &mut walkie_play,
                    &mut ev_propose,
                );
            }
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Update, trigger_emf_non_emf5_fixation_system);
    app.add_systems(Update, trigger_journal_conflicting_evidence_system);
    app.init_resource::<ClearEvidenceTrackedState>();
    app.init_resource::<NoActionTruckTrackedState>();
    app.init_resource::<InTruckNoJournalActionState>();
    app.add_systems(Update, trigger_clear_evidence_no_action_ckey_system);
    app.add_systems(Update, trigger_clear_evidence_no_action_truck_system);
    app.add_systems(Update, trigger_in_truck_with_evidence_no_journal_system);
    app.add_systems(Update, trigger_evidence_confirmed_feedback_system);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use undifficulty_core::difficulty::Difficulty;

    #[test]
    fn emf_non_emf5_and_in_truck_journal_use_ghost_guess_and_ignore_spectators() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(11)));
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(60));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        });
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter2));
        app.insert_resource(HauntState::default());
        app.insert_resource(CurrentEvidenceReadings::default());
        app.add_message::<ProposeWalkieEvent>();
        app.add_message::<WalkieTalkingEvent>();
        app_setup(&mut app);
        app.update();

        // Mark EMF5 in GhostGuess (no TruckUIButton needed) while HauntState has no EMF5
        let mut guess = GhostGuess::default();
        guess.evidences_found.insert(Evidence::EMFLevel5);
        let guess_ent = app.world_mut().spawn((MissionGoalEntity, guess)).id();

        // Spectating player should NOT trigger
        let player = app
            .world_mut()
            .spawn((MainPlayer, PlayerSprite::default(), PlayerSpectating))
            .id();
        app.update();
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Living MainPlayer with empty HauntState.evidences must NOT trigger EMFNonEMF5Fixation
        app.world_mut()
            .entity_mut(player)
            .remove::<PlayerSpectating>();
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            None,
            "empty haunt_state.evidences must not trigger EMFNonEMF5Fixation"
        );

        // Cleared haunting must NOT trigger EMFNonEMF5Fixation even with non-empty evidences
        app.world_mut()
            .resource_mut::<HauntState>()
            .evidences
            .insert(Evidence::FreezingTemp);
        app.world_mut().insert_resource(HauntingClearedState {
            cleared: true,
            ..Default::default()
        });
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            None,
            "cleared haunting must not trigger EMFNonEMF5Fixation"
        );
        app.world_mut().insert_resource(HauntingClearedState {
            cleared: false,
            ..Default::default()
        });

        // Living MainPlayer with active haunting & non-EMF5 evidence -> EMFNonEMF5Fixation fires locally after >10s
        app.update(); // starts conflict timer
        app.update(); // +11s > 10s
        let proposal_count = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(proposal_count, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::EMFNonEMF5Fixation)
        );

        // Extend: evidences_missing conflict triggers JournalConflictingEvidence (Squad) for living MainPlayer
        {
            let mut g = app.world_mut().get_mut::<GhostGuess>(guess_ent).unwrap();
            g.evidences_found.clear();
            g.evidences_missing.insert(Evidence::FreezingTemp);
        }
        app.world_mut()
            .resource_mut::<HauntState>()
            .evidences
            .insert(Evidence::FreezingTemp);
        *app.world_mut().resource_mut::<WalkiePlay>() = WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        };
        app.world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .clear();

        // While spectating, evidences_missing conflict must NOT trigger
        app.world_mut().entity_mut(player).insert(PlayerSpectating);
        for _ in 0..7 {
            app.update();
        }
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );

        // Living MainPlayer -> after >60s (7 * 11s = 77s), emits JournalConflictingEvidence proposal
        app.world_mut()
            .entity_mut(player)
            .remove::<PlayerSpectating>();
        for _ in 0..7 {
            app.update();
        }
        let proposals: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .map(|e| e.event)
            .collect();
        assert_eq!(proposals, vec![WalkieEvent::JournalConflictingEvidence]);
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Once HauntingClearedState is cleared (or haunt_state.evidences is empty after expel),
        // correct journal marks must NEVER trigger JournalConflictingEvidence.
        {
            let mut g = app.world_mut().get_mut::<GhostGuess>(guess_ent).unwrap();
            g.evidences_found.insert(Evidence::FreezingTemp);
            g.evidences_missing.clear();
        }
        app.world_mut()
            .resource_mut::<HauntState>()
            .evidences
            .clear();
        app.world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .clear();
        for _ in 0..7 {
            app.update();
        }
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none(),
            "empty haunt_state.evidences must not trigger JournalConflictingEvidence"
        );

        app.world_mut()
            .resource_mut::<HauntState>()
            .evidences
            .insert(Evidence::EMFLevel5);
        app.world_mut().insert_resource(HauntingClearedState {
            cleared: true,
            ..Default::default()
        });
        for _ in 0..7 {
            app.update();
        }
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none(),
            "cleared haunting must not trigger JournalConflictingEvidence"
        );
        app.world_mut().insert_resource(HauntingClearedState {
            cleared: false,
            ..Default::default()
        });
        app.world_mut()
            .get_mut::<GhostGuess>(guess_ent)
            .unwrap()
            .evidences_found
            .clear();
        app.world_mut()
            .resource_mut::<HauntState>()
            .evidences
            .clear();

        // Extend: InTruckWithEvidenceNoJournal uses GhostGuess + CurrentEvidenceReadings and ignores spectators
        app.world_mut()
            .get_mut::<GhostGuess>(guess_ent)
            .unwrap()
            .evidences_missing
            .clear();
        app.world_mut().resource_mut::<CurrentDifficulty>().0 = Difficulty::StandardChallenge;
        {
            let mut readings = app.world_mut().resource_mut::<CurrentEvidenceReadings>();
            let idx = Evidence::FreezingTemp as usize;
            readings.readings[idx].clarity = 0.8;
        }
        *app.world_mut().resource_mut::<WalkiePlay>() = WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        };
        app.world_mut()
            .entity_mut(player)
            .insert((InTruck, PlayerSpectating));
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Living MainPlayer in truck with unlogged clear evidence >= 20s -> fires InTruckWithEvidenceNoJournal locally
        app.world_mut()
            .entity_mut(player)
            .remove::<PlayerSpectating>();
        for _ in 0..3 {
            app.update();
        }
        let truck_proposals = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(truck_proposals, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::InTruckWithEvidenceNoJournal)
        );
    }

    #[test]
    fn evidence_confirmed_requires_real_ghost_evidence_ready_and_not_cleared() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(1)));
        app.init_state::<UIContextState>();
        app.init_state::<SimulationState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(NextState::Pending(SimulationState::Ready));
        app.insert_resource(WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        });
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter2));
        app.insert_resource(HauntState::default());
        app.insert_resource(HauntingClearedState::default());
        let mut readings = CurrentEvidenceReadings::default();
        readings.readings[Evidence::EMFLevel5 as usize].clarity = 0.9;
        app.insert_resource(readings);
        app.add_message::<ProposeWalkieEvent>();
        app.add_message::<WalkieTalkingEvent>();
        app_setup(&mut app);
        app.update();

        app.world_mut()
            .spawn((MissionGoalEntity, GhostGuess::default()));
        app.world_mut().spawn((MainPlayer, PlayerSprite::default()));

        // Stale clarity for evidence NOT in haunt_state.evidences must NOT trigger or blink journal button
        app.world_mut().write_message(WalkieTalkingEvent {
            event: WalkieEvent::EMFLevel5EvidenceConfirmed,
        });
        app.update();
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);
        assert!(
            app.world()
                .resource::<WalkiePlay>()
                .evidence_hinted_not_logged_via_walkie
                .is_none()
        );

        // Add EMF5 to haunt_state.evidences, but gate out on SimulationState != Ready
        app.world_mut()
            .resource_mut::<HauntState>()
            .evidences
            .insert(Evidence::EMFLevel5);
        app.insert_resource(NextState::Pending(SimulationState::TearingDown));
        app.update();
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Ready, but haunting is cleared -> must NOT trigger
        app.insert_resource(NextState::Pending(SimulationState::Ready));
        app.insert_resource(HauntingClearedState {
            cleared: true,
            ..Default::default()
        });
        app.update();
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Ready and not cleared, with real ghost evidence -> fires EMFLevel5EvidenceConfirmed
        app.insert_resource(HauntingClearedState {
            cleared: false,
            ..Default::default()
        });
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::EMFLevel5EvidenceConfirmed)
        );
    }

    #[test]
    fn clear_evidence_ckey_ignores_off_active_hand_sensor() {
        use ungear_core::components::playergear::ActiveHandSlot;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(6)));
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(60));
        app.init_state::<UIContextState>();
        app.init_state::<SimulationState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(NextState::Pending(SimulationState::Ready));
        app.insert_resource(WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        });
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter2));
        app.insert_resource(HauntState::default());
        app.insert_resource(HauntingClearedState::default());
        let mut readings = CurrentEvidenceReadings::default();
        readings.readings[Evidence::EMFLevel5 as usize].clarity = 0.9;
        app.insert_resource(readings);
        app.add_message::<ProposeWalkieEvent>();
        app.add_message::<WalkieTalkingEvent>();
        app_setup(&mut app);
        app.update();

        app.world_mut()
            .spawn((MissionGoalEntity, GhostGuess::default()));
        let sensor = app
            .world_mut()
            .spawn((
                EvidenceSensor {
                    evidence: Evidence::EMFLevel5,
                },
                Toggleable { is_on: false },
            ))
            .id();
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(sensor);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        gear.sync_legacy_mirrors();
        app.world_mut()
            .spawn((MainPlayer, PlayerSprite::default(), gear));

        // OFF sensor in hand must NOT trigger even after 18s (> 10s threshold)
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Switching sensor ON allows ClearEvidenceFoundNoActionCKey to fire after >= 10s
        app.world_mut().get_mut::<Toggleable>(sensor).unwrap().is_on = true;
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::ClearEvidenceFoundNoActionCKey)
        );
    }
}
