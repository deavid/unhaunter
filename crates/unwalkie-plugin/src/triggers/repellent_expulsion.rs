use bevy::prelude::*;
use bevy_platform::collections::HashSet;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::repellentflask::RepellentFlask;
use unghost_core::components::logic::ghost_death::GhostDeathSignal;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::components::presentation::repellent_particle::RepellentParticle;
use unghost_core::resources::signals::GhostHuntSignals;
use uninvestigation_core::ghost::GhostType;
use unmission_core::resources::HauntingClearedState;
use unmission_core::types::SimulationState;
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unwalkie_core::events::walkie_types::{WalkieEvent, WalkieTalkingEvent};
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

/// How long player must linger after ghost is gone
const LINGER_THRESHOLD_SECONDS: f64 = 10.0;

#[allow(clippy::too_many_arguments)]
fn trigger_ghost_expelled_player_lingers_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    hunt_signals: Res<GhostHuntSignals>,
    player_query: Query<
        &Position,
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    q_ghosts: Query<Has<GhostDeathSignal>, With<GhostSprite>>,
    room_topology: Res<RoomTopology>,
    mut ghost_gone_and_player_in_location_timestamp: Local<Option<f64>>,
) {
    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::GhostExpelledPlayerLingers))
    {
        *ghost_gone_and_player_in_location_timestamp = None;
    }

    // 1. System Run Condition Checks
    if *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || player_query.is_empty()
    {
        // If not in the right state, reset the timer and do nothing
        if ghost_gone_and_player_in_location_timestamp.is_some() {
            *ghost_gone_and_player_in_location_timestamp = None;
        }
        return;
    }

    // 2. Check Ghost Presence (a dying ghost with GhostDeathSignal is already expelled)
    let all_spawned_ghosts_dying =
        !q_ghosts.is_empty() && q_ghosts.iter().all(|has_death| has_death);
    let ghost_is_present = hunt_signals.any_present && !all_spawned_ghosts_dying;

    // 3. Check Player Location - iterate all players (First Responder)
    for player_pos in player_query.iter() {
        let player_is_inside_location = room_topology
            .room_tiles
            .get(&player_pos.to_board_position())
            .is_some();

        // 4. Manage Timer and Trigger Logic
        if !ghost_is_present && player_is_inside_location {
            // Ghost is gone AND player is inside the location
            if ghost_gone_and_player_in_location_timestamp.is_none() {
                // Start the timer
                *ghost_gone_and_player_in_location_timestamp = Some(time.elapsed_secs_f64());
            } else if let Some(start_time) = *ghost_gone_and_player_in_location_timestamp {
                let duration_lingering = time.elapsed_secs_f64() - start_time;
                if duration_lingering > LINGER_THRESHOLD_SECONDS {
                    crate::triggers::net::walkie_set_or_propose(
                        unwalkie_core::events::walkie_types::WalkieEvent::GhostExpelledPlayerLingers,
                        time.elapsed_secs_f64(),
                        &mut walkie_play,
                        &mut ev_propose,
                    );
                }
            }
        } else {
            // Ghost is present OR player is outside, reset the timer
            if ghost_gone_and_player_in_location_timestamp.is_some() {
                *ghost_gone_and_player_in_location_timestamp = None;
            }
        }
    }
}

fn trigger_has_repellent_enters_location_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        (&PlayerGear, &Position),
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    room_topology: Res<RoomTopology>,
    q_gear: Query<&GearKind>,
    q_repellent: Query<&RepellentFlask>,
) {
    // 1. System Run Condition Checks
    if *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || haunting_cleared.as_deref().is_some_and(|s| s.cleared)
    {
        return;
    }

    // Iterate all players (First Responder)
    for (player_gear, player_pos) in player_query.iter() {
        // 3. Check Repellent Status
        let check_repellent = |entity: Entity| -> bool {
            if let Ok(kind) = q_gear.get(entity)
                && *kind == GearKind::RepellentFlask
                && let Ok(repellent) = q_repellent.get(entity)
            {
                return repellent.qty > 0;
            }
            false
        };

        let has_valid_repellent = player_gear
            .all_gear_entities()
            .into_iter()
            .any(check_repellent);

        // 4. Determine Current Location Status
        let player_is_currently_inside = room_topology
            .room_tiles
            .get(&player_pos.to_board_position())
            .is_some();

        if player_is_currently_inside && has_valid_repellent {
            crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::HasRepellentEntersLocation,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            );
            return; // First responder wins
        }
    }
}

const EFFECTIVE_REPELLENT_RANGE: f32 = 3.0;
const TOO_FAR_DURATION_SECONDS: f64 = 5.0;

// Local state to track when the "too far" condition started
#[derive(Default)]
struct PrevRepellentState {
    too_far_started: Option<f64>,
}

#[allow(clippy::too_many_arguments)]
fn trigger_repellent_used_too_far_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    player_query: Query<
        (&PlayerGear, &Position),
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    hunt_signals: Res<GhostHuntSignals>,
    mut prev_repellent_state: Local<PrevRepellentState>,
    q_gear: Query<&GearKind>,
    q_repellent: Query<&RepellentFlask>,
) {
    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::RepellentUsedTooFar))
    {
        prev_repellent_state.too_far_started = None;
    }

    // 1. System Run Condition Checks (reset stale timers on exit, non-Ready simulation, truck, or spectator)
    if *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || player_query.is_empty()
    {
        *prev_repellent_state = PrevRepellentState::default();
        return;
    }

    // Iterate all players and ghosts (Simulation pattern - multi-entity)
    for (player_gear, player_pos) in player_query.iter() {
        let mut current_repellent_is_active = false;
        let check_repellent = |entity: Entity| -> bool {
            if let Ok(kind) = q_gear.get(entity)
                && *kind == GearKind::RepellentFlask
                && let Ok(repellent) = q_repellent.get(entity)
            {
                return repellent.active && repellent.qty > 0;
            }
            false
        };

        if player_gear
            .all_gear_entities()
            .into_iter()
            .any(check_repellent)
        {
            current_repellent_is_active = true;
        }

        // 3. Check if repellent is active and player is too far
        if current_repellent_is_active {
            let Some(primary) = hunt_signals.primary.clone() else {
                prev_repellent_state.too_far_started = None;
                continue;
            };

            if primary.health < 0.5 {
                // Don't warn on this if the ghost is about to die.
                continue;
            }
            let distance = player_pos.distance(&primary.position);
            let is_too_far = distance > EFFECTIVE_REPELLENT_RANGE;

            if is_too_far {
                if prev_repellent_state.too_far_started.is_none() {
                    prev_repellent_state.too_far_started = Some(time.elapsed_secs_f64());
                } else if let Some(start_time) = prev_repellent_state.too_far_started
                    && time.elapsed_secs_f64() - start_time >= TOO_FAR_DURATION_SECONDS
                {
                    crate::triggers::net::walkie_set_or_propose(
                        WalkieEvent::RepellentUsedTooFar,
                        time.elapsed_secs_f64(),
                        &mut walkie_play,
                        &mut ev_propose,
                    );
                }
            } else {
                prev_repellent_state.too_far_started = None; // Reset if not too far
            }
        } else {
            prev_repellent_state.too_far_started = None; // Reset if repellent not active
        }
    }
}

const REACTION_WINDOW_SECONDS: f32 = 5.0;
const PARTICLE_NEARBY_THRESHOLD: f32 = 3.5; // How close particles need to be to the ghost

#[derive(Default)]
struct RepellentReactionTracker {
    repellent_activated_time: f32,
    initial_ghost_hunting_state: f32, // Using f32 to directly compare with GhostSprite.hunting
                                      // Potentially add ghost_entity_id if multiple ghosts were possible
}

// Local state to track if the repellent was active in the previous frame for activation detection
#[derive(Default)]
struct PrevRepellentActiveState {
    was_active: bool,
}

#[allow(clippy::too_many_arguments)]
fn trigger_repellent_provokes_strong_reaction_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    player_query: Query<
        (&PlayerGear, &Position),
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    hunt_signals: Res<GhostHuntSignals>,
    repellent_particle_query: Query<&Position, With<RepellentParticle>>,
    mut tracker: Local<Option<RepellentReactionTracker>>,
    mut prev_rep_active_state: Local<PrevRepellentActiveState>,
    current_difficulty_res: Res<CurrentDifficulty>,
    q_gear: Query<&GearKind>,
    q_repellent: Query<&RepellentFlask>,
) {
    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::RepellentUsedGhostEnragesPlayerFlees))
    {
        *tracker = None;
    }

    let difficulty_info = &current_difficulty_res.0;
    if !difficulty_info.is_tutorial_difficulty()
        || *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || player_query.is_empty()
    {
        *tracker = None;
        prev_rep_active_state.was_active = false;
        return;
    }

    // Iterate all players and ghosts (Simulation pattern)
    for (player_gear, _player_pos) in player_query.iter() {
        let mut current_repellent_is_active_and_has_qty = false;
        let check_repellent = |entity: Entity| -> bool {
            if let Ok(kind) = q_gear.get(entity)
                && *kind == GearKind::RepellentFlask
                && let Ok(repellent) = q_repellent.get(entity)
            {
                return repellent.active && repellent.qty > 0;
            }
            false
        };

        if player_gear
            .all_gear_entities()
            .into_iter()
            .any(check_repellent)
        {
            current_repellent_is_active_and_has_qty = true;
        }

        let Some(primary) = hunt_signals.primary.clone() else {
            *tracker = None;
            prev_rep_active_state.was_active = current_repellent_is_active_and_has_qty;
            continue;
        };

        if current_repellent_is_active_and_has_qty && !prev_rep_active_state.was_active {
            // Repellent was just activated this frame by the player
            *tracker = Some(RepellentReactionTracker {
                repellent_activated_time: time.elapsed_secs(),
                initial_ghost_hunting_state: primary.hunting,
            });
        }
        prev_rep_active_state.was_active = current_repellent_is_active_and_has_qty;

        // 3. Monitor Ghost Reaction (if tracker is active)
        if let Some(tracker_data) = tracker.as_ref() {
            let time_since_activation = time.elapsed_secs() - tracker_data.repellent_activated_time;

            if time_since_activation <= REACTION_WINDOW_SECONDS {
                let hunt_just_started =
                    primary.hunting > 0.0 && tracker_data.initial_ghost_hunting_state == 0.0;
                // Also consider if hunt_warning_active just became true, if initial_ghost_hunting_state was low and warning was false
                let warning_just_started = primary.hunt_warning_active
                    && primary.hunting < 1.0
                    && tracker_data.initial_ghost_hunting_state < 1.0;

                let particles_nearby = repellent_particle_query.iter().any(|particle_pos| {
                    primary.position.distance(particle_pos) < PARTICLE_NEARBY_THRESHOLD
                });
                if (hunt_just_started || warning_just_started) && particles_nearby {
                    crate::triggers::net::walkie_set_or_propose(
                        WalkieEvent::RepellentUsedGhostEnragesPlayerFlees,
                        time.elapsed_secs_f64(),
                        &mut walkie_play,
                        &mut ev_propose,
                    );
                }
            } else {
                // Window has passed
                *tracker = None;
            }
        }
    }
}

// The concept of `just_emptied_with_type` is now handled by RepellentFlaskData
// retaining its `liquid_content` (GhostType) even when `qty` becomes 0.
// The `update` method in `RepellentFlaskData` ensures `active` is false and `qty` is 0,
// while `liquid_content` preserves the type of ghost it was filled with.

#[derive(Default)]
struct RepellentExhaustedCheckState {
    // Stores the type of ghost the (now empty) repellent was for, if conditions were met
    pending_check_for_ghost_type: Option<GhostType>,
    // Entity of the flask currently pending check
    pending_flask: Option<Entity>,
    // Time when the repellent was confirmed exhausted and correct
    time_exhaustion_confirmed: f32,
    // Flasks already handled while empty (prevents infinite re-arm loop while qty == 0)
    triggered_flasks: HashSet<Entity>,
}

const MAX_PARTICLE_CLEAR_WAIT_SECONDS: f32 = 10.0; // Max time to wait for particles to clear

#[allow(clippy::too_many_arguments)]
fn trigger_repellent_exhausted_correct_type_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    player_query: Query<
        &PlayerGear,
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    ghost_query: Query<&GhostSprite, Without<GhostDeathSignal>>,
    repellent_particle_query: Query<Entity, With<RepellentParticle>>,
    mut check_state: Local<RepellentExhaustedCheckState>,
    current_difficulty_res: Res<CurrentDifficulty>,
    q_gear: Query<&GearKind>,
    q_repellent: Query<&RepellentFlask>,
) {
    if ev_walkie_talking.read().any(|e| {
        matches!(
            e.event,
            WalkieEvent::RepellentExhaustedGhostPresentCorrectType
        )
    }) {
        if let Some(flask_ent) = check_state.pending_flask.take() {
            check_state.triggered_flasks.insert(flask_ent);
        }
        check_state.pending_check_for_ghost_type = None;
    }

    // 1. System Run Condition Checks & Reset
    if *app_state.get() != UIContextState::InGame
        || !current_difficulty_res.0.is_tutorial_difficulty()
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
    {
        *check_state = RepellentExhaustedCheckState::default();
        return;
    }

    if player_query.is_empty() || ghost_query.is_empty() {
        check_state.pending_check_for_ghost_type = None;
        check_state.pending_flask = None;
        return;
    }

    // Iterate all players and ghosts (Simulation pattern)
    for player_gear in player_query.iter() {
        for entity in player_gear.all_gear_entities() {
            if let Ok(rep_data) = q_repellent.get(entity)
                && rep_data.qty > 0
            {
                check_state.triggered_flasks.remove(&entity);
            }
        }

        for ghost_sprite in ghost_query.iter() {
            if ghost_sprite.get_health() < 0.0 {
                continue;
            }

            // 2. Detect if a Repellent Flask was emptied and it was of the correct type for the current ghost
            if check_state.pending_check_for_ghost_type.is_none() {
                // Only check for new exhaustion events
                for entity in player_gear.all_gear_entities() {
                    if check_state.triggered_flasks.contains(&entity) {
                        continue;
                    }
                    if let Ok(kind) = q_gear.get(entity)
                        && *kind == GearKind::RepellentFlask
                        && let Ok(rep_data) = q_repellent.get(entity)
                    {
                        // Condition 1: Flask is now empty
                        if rep_data.qty == 0 {
                            // Condition 2: Flask *was* filled with a type (which is still stored in liquid_content)
                            if let Some(flask_content_type) = rep_data.liquid_content {
                                // Condition 3: The flask's content type matches the current ghost's type
                                // Condition 4: The ghost has registered hits from the correct repellent type
                                // (ghost_sprite.repellent_hits implies hits from its own class type)
                                if flask_content_type == ghost_sprite.class
                                    && ghost_sprite.repellent_hits > 0
                                {
                                    // This flask, of the correct type, is now empty, and the ghost was affected.
                                    check_state.pending_check_for_ghost_type =
                                        Some(ghost_sprite.class);
                                    check_state.pending_flask = Some(entity);
                                    check_state.time_exhaustion_confirmed = time.elapsed_secs();
                                    // `liquid_content` is intentionally not cleared in RepellentFlaskData as per new design.
                                    break; // Found a relevant exhausted flask
                                }
                            }
                        }
                    }
                }
            }

            // 3. If pending check, monitor particle dissipation
            if let Some(confirmed_ghost_type) = check_state.pending_check_for_ghost_type {
                // Ensure ghost is still present and of the same type (should be, but good check)
                if ghost_sprite.class != confirmed_ghost_type {
                    check_state.pending_check_for_ghost_type = None;
                    check_state.pending_flask = None;
                    continue;
                }
                let particles_are_few = repellent_particle_query.iter().count() < 10; // Threshold for "few" particles
                let time_since_exhaustion =
                    time.elapsed_secs() - check_state.time_exhaustion_confirmed;
                // FIXME: Verification needed: Not sure if this trigger actually fires. Don't recall it having fired in testing.
                if (particles_are_few || time_since_exhaustion > MAX_PARTICLE_CLEAR_WAIT_SECONDS)
                    && crate::triggers::net::walkie_set_or_propose(
                        WalkieEvent::RepellentExhaustedGhostPresentCorrectType,
                        time.elapsed_secs_f64(),
                        &mut walkie_play,
                        &mut ev_propose,
                    )
                    && let Some(flask_ent) = check_state.pending_flask
                {
                    check_state.triggered_flasks.insert(flask_ent);
                }
            }
        }
    }
}

// Local resource to track ghost entities for which this hint has already been triggered
// in the current "expulsion event" to avoid multiple triggers if, for some reason,
// a ghost removal is processed across multiple system runs or frames without an intervening
// state change that would clear this.
#[derive(Resource, Default)]
struct ProcessedMissedExpulsionGhosts {
    processed: HashSet<Entity>,
    pending: HashSet<Entity>,
}

// System to clear the ProcessedMissedExpulsionGhosts on entering a new game state
// or loading, to ensure it's fresh for each mission.
fn reset_processed_missed_expulsion_ghosts_on_new_mission(
    mut processed_ghosts: ResMut<ProcessedMissedExpulsionGhosts>,
    app_state: Res<State<UIContextState>>, // For detecting transitions away from InGame
    sim_state: Option<Res<State<SimulationState>>>,
    mut last_app_state: Local<Option<UIContextState>>,
) {
    let current_app_state = *app_state.get();
    let sim_not_ready = sim_state
        .as_deref()
        .is_some_and(|s| *s != SimulationState::Ready);
    let should_reset = sim_not_ready
        || current_app_state != UIContextState::InGame
        || (*last_app_state != Some(current_app_state)
            && last_app_state.is_some_and(|prev| {
                prev != UIContextState::InGame && current_app_state == UIContextState::InGame
            }));
    if should_reset
        && (!processed_ghosts.processed.is_empty() || !processed_ghosts.pending.is_empty())
    {
        processed_ghosts.processed.clear();
        processed_ghosts.pending.clear();
    }
    *last_app_state = Some(current_app_state);
}

#[allow(clippy::too_many_arguments)]
fn trigger_ghost_expelled_player_missed_simplified_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    dying_ghost_query: Query<Entity, (With<GhostSprite>, With<GhostDeathSignal>)>,
    player_query: Query<
        &Position,
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<PlayerSpectating>,
        ),
    >,
    room_topology: Res<RoomTopology>,
    mut processed_ghosts: ResMut<ProcessedMissedExpulsionGhosts>,
) {
    // 1. System Run Condition Check (InGame & Ready simulation)
    if *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
    {
        return;
    }

    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::GhostExpelledPlayerMissed))
    {
        let pending: Vec<Entity> = processed_ghosts.pending.drain().collect();
        processed_ghosts.processed.extend(pending);
    }

    // Iterate all players (First Responder)
    for player_pos in player_query.iter() {
        let player_is_outside_location = room_topology
            .room_tiles
            .get(&player_pos.to_board_position())
            .is_none();

        for dying_ghost_entity in dying_ghost_query.iter() {
            if processed_ghosts.processed.contains(&dying_ghost_entity)
                || processed_ghosts.pending.contains(&dying_ghost_entity)
            {
                continue;
            }

            if player_is_outside_location {
                processed_ghosts.pending.insert(dying_ghost_entity);
            } else {
                // Player was inside when GhostDeathSignal started; mark processed so stepping out mid-fade doesn't false-fire.
                processed_ghosts.processed.insert(dying_ghost_entity);
            }
        }

        if player_is_outside_location && !processed_ghosts.pending.is_empty() {
            crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::GhostExpelledPlayerMissed,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            );
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Update, trigger_ghost_expelled_player_lingers_system);
    app.add_systems(Update, trigger_has_repellent_enters_location_system);
    app.add_systems(Update, trigger_repellent_provokes_strong_reaction_system);
    app.add_systems(Update, trigger_repellent_used_too_far_system);
    app.add_systems(Update, trigger_repellent_exhausted_correct_type_system);
    app.init_resource::<ProcessedMissedExpulsionGhosts>()
        .add_systems(
            Update,
            reset_processed_missed_expulsion_ghosts_on_new_mission,
        )
        .add_systems(
            Update,
            trigger_ghost_expelled_player_missed_simplified_system
                .after(reset_processed_missed_expulsion_ghosts_on_new_mission),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use undifficulty_core::difficulty::Difficulty;
    use ungear_core::components::playergear::ActiveHandSlot;

    #[test]
    fn repellent_exhausted_does_not_rearm_infinitely_while_qty_stays_zero() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(6)));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay::default());
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter2));
        app.add_message::<ProposeWalkieEvent>();
        app.add_message::<WalkieTalkingEvent>();
        app.add_systems(Update, trigger_repellent_exhausted_correct_type_system);
        app.update();

        let flask = app
            .world_mut()
            .spawn((
                GearKind::RepellentFlask,
                RepellentFlask {
                    liquid_content: Some(GhostType::Afrit),
                    qty: 0,
                    active: false,
                },
            ))
            .id();
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(flask);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        gear.sync_legacy_mirrors();
        app.world_mut()
            .spawn((MainPlayer, PlayerSprite::default(), gear));
        app.world_mut().spawn(GhostSprite {
            class: GhostType::Afrit,
            repellent_hits: 50,
            ..Default::default()
        });

        // First trigger fires locally without proposing
        app.update();
        let first_proposals = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(first_proposals, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::RepellentExhaustedGhostPresentCorrectType)
        );

        // Simulate WalkieTalkingEvent confirming the line, and expire cooldown
        app.world_mut().write_message(WalkieTalkingEvent {
            event: WalkieEvent::RepellentExhaustedGhostPresentCorrectType,
        });
        app.update();
        *app.world_mut().resource_mut::<WalkiePlay>() = WalkiePlay::default();

        // Subsequent updates with the same empty flask must NOT re-arm or fire again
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
    }

    #[test]
    fn ghost_death_signal_guards_missed_expulsion_lingers_and_exhausted_repellent() {
        use unspatial_core::boardposition::BoardPosition;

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
        app.insert_resource(GhostHuntSignals {
            any_present: true,
            ..Default::default()
        });
        app.add_message::<ProposeWalkieEvent>();
        app.add_message::<WalkieTalkingEvent>();

        let mut room_topology = RoomTopology::default();
        room_topology
            .room_tiles
            .insert(BoardPosition::from_ndidx((5, 5, 0)), "Study".to_string());
        app.insert_resource(room_topology);
        app_setup(&mut app);
        app.update();

        // Living ghost & player outside: despawning GhostSprite WITHOUT GhostDeathSignal must NOT trigger GhostExpelledPlayerMissed
        let ghost_no_signal = app.world_mut().spawn(GhostSprite::default()).id();
        let player = app
            .world_mut()
            .spawn((
                Position::new_i64(20, 20, 0),
                MainPlayer,
                PlayerSprite::default(),
                PlayerGear::default(),
            ))
            .id();
        app.update();
        app.world_mut().entity_mut(ghost_no_signal).despawn();
        app.update();
        assert!(app.world().resource::<WalkiePlay>().event.is_none());

        // Ghost enters dying phase (GhostDeathSignal inserted ~5s before despawn) while player is outside -> fires GhostExpelledPlayerMissed immediately
        let dying_ghost = app
            .world_mut()
            .spawn((GhostSprite::default(), GhostDeathSignal::new(0.0, 5.0)))
            .id();
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::GhostExpelledPlayerMissed)
        );
        app.world_mut().write_message(WalkieTalkingEvent {
            event: WalkieEvent::GhostExpelledPlayerMissed,
        });
        app.update();
        *app.world_mut().resource_mut::<WalkiePlay>() = WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        };

        // Despawning the dying ghost afterward must NOT re-trigger
        app.world_mut().entity_mut(dying_ghost).despawn();
        app.update();
        assert!(app.world().resource::<WalkiePlay>().event.is_none());

        // Player inside while GhostDeathSignal is active (even while GhostHuntSignals.any_present is still true during the 5s fade):
        // GhostExpelledPlayerLingers starts counting immediately and fires after >10s
        let _dying_ghost_2 = app
            .world_mut()
            .spawn((GhostSprite::default(), GhostDeathSignal::new(0.0, 5.0)))
            .id();
        app.world_mut()
            .entity_mut(player)
            .insert(Position::new_i64(5, 5, 0));
        app.update(); // starts linger timer
        app.update(); // +6s
        app.update(); // +12s > 10s
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::GhostExpelledPlayerLingers)
        );
    }

    #[test]
    fn repellent_used_too_far_clears_stale_timer_on_truck_spectator_and_state_exit() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(3)));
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
        app.insert_resource(GhostHuntSignals {
            any_present: true,
            primary: Some(unghost_core::resources::signals::PrimaryGhostSignal {
                class: GhostType::Afrit,
                position: Position::new_i64(20, 20, 0),
                spawn_point: unspatial_core::boardposition::BoardPosition::from_ndidx((20, 20, 0)),
                health: 1.0,
                hunting: 0.0,
                hunt_warning_active: false,
                repellent_hits: 0,
            }),
            ..Default::default()
        });
        app.add_message::<ProposeWalkieEvent>();
        app.add_message::<WalkieTalkingEvent>();
        app.add_systems(Update, trigger_repellent_used_too_far_system);
        app.update();

        let flask = app
            .world_mut()
            .spawn((
                GearKind::RepellentFlask,
                RepellentFlask {
                    liquid_content: Some(GhostType::Afrit),
                    qty: 50,
                    active: true,
                },
            ))
            .id();
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(flask);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        gear.sync_legacy_mirrors();
        let player = app
            .world_mut()
            .spawn((
                Position::new_i64(0, 0, 0),
                MainPlayer,
                PlayerSprite::default(),
                gear,
            ))
            .id();

        // Frame 1: starts too_far_started at t=3s
        app.update();
        assert!(app.world().resource::<WalkiePlay>().event.is_none());

        // Player enters truck -> must clear too_far_started so exiting later doesn't immediately fire
        app.world_mut().entity_mut(player).insert(InTruck);
        app.update(); // t=6s
        app.world_mut().entity_mut(player).remove::<InTruck>();
        app.update(); // t=9s: if stale t=3s remained, 9 - 3 = 6 >= 5 would falsely fire!
        assert!(app.world().resource::<WalkiePlay>().event.is_none());

        // Player starts spectating -> clears too_far_started
        app.world_mut().entity_mut(player).insert(PlayerSpectating);
        app.update(); // t=12s
        app.world_mut()
            .entity_mut(player)
            .remove::<PlayerSpectating>();
        app.update(); // t=15s: starts fresh at 15s (not 9s!)
        assert!(app.world().resource::<WalkiePlay>().event.is_none());

        // SimulationState != Ready -> clears too_far_started
        app.insert_resource(NextState::Pending(SimulationState::TearingDown));
        app.update(); // t=18s
        app.insert_resource(NextState::Pending(SimulationState::Ready));
        app.update(); // t=21s: starts fresh at 21s
        assert!(app.world().resource::<WalkiePlay>().event.is_none());

        // Waiting >= 5s continuously (27 - 21 = 6 >= 5) fires RepellentUsedTooFar
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::RepellentUsedTooFar)
        );
    }
}
