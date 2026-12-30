use bevy::prelude::*;
use bevy::time::Stopwatch;
use bevy_persistent::Persistent;

use unbehavior_core::behavior::Behavior;
use unbehavior_core::components::Door;
use unbehavior_core::components::HidingSpot;
use unbehavior_core::state::TileState;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use ungear_core::components::playergear::PlayerGear;
use unghost_core::resources::signals::GhostHuntSignals;
use uninput_core::components::PlayerInputMapping;
use uninput_core::states::InGameUiState;
use unlocomotion_core::components::PlayerLocomotionState;
use unmetrics_core::metrics::SendMetric;
use unplayer_core::components::{Hiding, MainPlayer, PlayerSpectating, PlayerSprite};
use unprofile_core::profile::PlayerProfileData;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unwalkie_core::events::walkie_types::WalkieEvent;
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

use crate::metrics;

const PLAYER_STUCK_MAX_DISTANCE: f32 = 1.0;
const ERRATIC_MOVEMENT_EARLY_SECONDS: f32 = 5.0;
const PLAYER_ERRATIC_MAX_DISTANCE: f32 = 6.0;

/// Checks if the player is stuck at the spawn point for too long at the start of a mission.
///
/// If the player hasn't entered the location and remains near the spawn for a threshold duration,
/// triggers a walkie-talkie warning. The threshold is higher for experienced players.
fn check_player_stuck_at_start(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    game_state: Option<Res<State<InGameUiState>>>,
    room_topology: Res<RoomTopology>,
    player_query: Query<
        &Position,
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut stuck_timer: Local<Stopwatch>,
    player_profile: Res<Persistent<PlayerProfileData>>,
    mut initial_position: Local<Option<Position>>,
) {
    if app_state.get() != &UIContextState::InGame
        || game_state
            .as_deref()
            .is_some_and(|s| *s != InGameUiState::Running)
    {
        stuck_timer.reset();
        *initial_position = None;
        return;
    }
    if player_query.is_empty() {
        stuck_timer.reset();
        return;
    }
    for player_position in player_query.iter() {
        let spawn_position = *initial_position.get_or_insert(*player_position);
        let mut min_time_secs: f32 = 7.0;

        if player_profile.statistics.total_missions_completed > 1 {
            min_time_secs = 15.0;
        }
        if player_profile.statistics.total_missions_completed > 3 {
            min_time_secs = 30.0;
        }
        if player_profile.statistics.total_missions_completed > 6 {
            min_time_secs = 60.0;
        }
        if player_profile.statistics.total_missions_completed > 9 {
            min_time_secs = 90.0;
        }
        // If the player is already inside the location, reset the stuck time
        if room_topology
            .room_tiles
            .get(&player_position.to_board_position())
            .is_some()
        {
            stuck_timer.reset();
            walkie_play.mark(WalkieEvent::PlayerStuckAtStart, time.elapsed_secs_f64());
            continue;
        }

        let distance_from_spawn = player_position.distance(&spawn_position);

        if distance_from_spawn < PLAYER_STUCK_MAX_DISTANCE {
            stuck_timer.tick(time.delta());
        } else {
            stuck_timer.reset();
            walkie_play.mark(WalkieEvent::PlayerStuckAtStart, time.elapsed_secs_f64());
        }

        if stuck_timer.elapsed_secs() > min_time_secs {
            // warn!("Player stuck at start for {} seconds", stuck_timer.elapsed_secs());
            crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::PlayerStuckAtStart,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            );
        }
    }
}

/// Detects erratic movement patterns early in the mission for new players.
///
/// If the player moves back and forth near the spawn without entering the location for several seconds,
/// triggers a walkie-talkie warning. Only applies to players with few completed missions.
fn check_erratic_movement_early(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    room_topology: Res<RoomTopology>,
    player_query: Query<
        (&Position, &PlayerLocomotionState),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut not_entered_timer: Local<Stopwatch>,
    mut avg_position: Local<Option<Position>>,
    player_profile: Res<Persistent<PlayerProfileData>>,
    mut initial_position: Local<Option<Position>>,
) {
    if app_state.get() != &UIContextState::InGame {
        not_entered_timer.reset();
        *avg_position = None;
        *initial_position = None;
        return;
    }
    if player_query.is_empty() {
        not_entered_timer.reset();
        return;
    }

    // Trigger only if completed missions are 3 or less
    if player_profile.statistics.total_missions_completed > 3 {
        return;
    }

    for (player_position, player_loco) in player_query.iter() {
        let spawn_position = *initial_position.get_or_insert(*player_position);
        let m_avg = avg_position.get_or_insert_with(|| *player_position);
        *m_avg = m_avg.lerp(player_position, 0.5 * time.delta_secs());

        // Check if player is inside any room
        if room_topology
            .room_tiles
            .get(&player_position.to_board_position())
            .is_some()
        {
            not_entered_timer.reset();
            walkie_play.mark(WalkieEvent::ErraticMovementEarly, time.elapsed_secs_f64());
            continue;
        }

        // If player is not in a room, increment timer
        let distance_from_spawn = player_position.distance(&spawn_position);
        let distance_from_avg = player_position.distance(m_avg);

        if distance_from_avg > 3.0 {
            not_entered_timer.reset();
            continue;
        }
        if distance_from_spawn > PLAYER_STUCK_MAX_DISTANCE
            && distance_from_spawn < PLAYER_ERRATIC_MAX_DISTANCE
            && player_loco.movement.distance() > 60.0
        {
            // Ignore when the player is stuck or stopped.
            not_entered_timer.tick(time.delta());
        }

        if not_entered_timer.elapsed_secs() > ERRATIC_MOVEMENT_EARLY_SECONDS {
            crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::ErraticMovementEarly,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            );
        }
    }
}

/// Checks if the player hesitates at a closed door near the entrance for too long.
///
/// If the player remains outside, close to a closed door, and doesn't interact for over 10 seconds,
/// triggers a walkie-talkie hint about door interaction.
fn check_door_interaction_hesitation(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    room_topology: Res<RoomTopology>,
    player_query: Query<
        (&Position, &PlayerSprite),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    door_query: Query<(&Position, &Behavior), With<Door>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut hesitation_timer: Local<Stopwatch>,
) {
    if app_state.get() != &UIContextState::InGame {
        hesitation_timer.reset();
        return;
    }
    if player_query.is_empty() {
        hesitation_timer.reset();
        return;
    }

    for (player_position, _) in player_query.iter() {
        // Check if the player is outside the location
        let is_outside = room_topology
            .room_tiles
            .get(&player_position.to_board_position())
            .is_none();

        if !is_outside {
            hesitation_timer.reset();
            return;
        }

        // Find the closest door to the player
        let closest_door = door_query.iter().min_by(|(pos_a, _), (pos_b, _)| {
            player_position
                .distance(pos_a)
                .partial_cmp(&player_position.distance(pos_b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let Some((door_position, door_behavior)) = closest_door else {
            return;
        };

        let distance_to_door = player_position.distance(door_position);
        if distance_to_door > 1.5 || door_behavior.state() != TileState::Closed {
            hesitation_timer.reset();
            continue;
        }

        hesitation_timer.tick(time.delta());

        if hesitation_timer.elapsed_secs() > 3.0
            && crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::DoorInteractionHesitation,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            )
        {
            hesitation_timer.reset();
        }
    }
}

/// In `0.4.0`, a player is struggling with grab/drop when all 4 belt slots are full
/// and an unclipped overflow item is also occupying the overflow hand.
fn is_inventory_full_for_grab_struggle(player_gear: &PlayerGear) -> bool {
    player_gear.is_belt_full() && player_gear.overflow_entity().is_some()
}

/// Triggers a walkie-talkie event if the player attempts to grab an item when their belt
/// and overflow hand are full, and this state persists.
fn trigger_struggling_with_grab_drop(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    keyboard_input: Res<ButtonInput<KeyCode>>,
    player_query: Query<
        (&PlayerGear, &PlayerInputMapping),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    mut full_and_failed_grab_timer: Local<Option<Stopwatch>>,
) {
    // 1. System Run Condition
    if *app_state.get() != UIContextState::InGame {
        *full_and_failed_grab_timer = None;
        return;
    }
    if player_query.is_empty() {
        *full_and_failed_grab_timer = None;
        return;
    }

    // Iterate all players (First Responder)
    for (player_gear, input_mapping) in player_query.iter() {
        if player_gear.held_item.is_some() {
            // If the player is already carrying furniture, skip this hint.
            continue;
        }
        let player_is_completely_full = is_inventory_full_for_grab_struggle(player_gear);

        // Detecting a Failed Grab Attempt to Start/Check Timer
        if keyboard_input.just_pressed(input_mapping.controls.grab) && player_is_completely_full {
            if full_and_failed_grab_timer.is_none() {
                *full_and_failed_grab_timer = Some(Stopwatch::new());
            }
        } else if !player_is_completely_full && full_and_failed_grab_timer.is_some() {
            *full_and_failed_grab_timer = None;
        }

        if player_is_completely_full {
            if let Some(ref mut stopwatch) = *full_and_failed_grab_timer {
                stopwatch.tick(time.delta());
                if stopwatch.elapsed_secs() > 5.0
                    && crate::triggers::net::walkie_set_or_propose(
                        WalkieEvent::StrugglingWithGrabDrop,
                        time.elapsed_secs_f64(),
                        &mut walkie_play,
                        &mut ev_propose,
                    )
                {
                    *full_and_failed_grab_timer = None;
                }
            }
        } else {
            // Player resolved the full state while timer was running
            *full_and_failed_grab_timer = None;
        }
    }
}

/// Triggers a walkie-talkie event if the player struggles to hide by holding [E] for over 2 seconds while not hidden.
///
/// This detects when a player holds the hide key ([E]) for over 2 seconds consecutively
/// without successfully hiding, indicating they're struggling because they're carrying a house item.
fn trigger_struggling_with_hide_unhide(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    keyboard_input: Res<ButtonInput<KeyCode>>,
    player_query: Query<
        &PlayerInputMapping,
        (
            With<MainPlayer>,
            Without<Hiding>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    mut hide_key_timer: Local<Option<Stopwatch>>,
) {
    if app_state.get() != &UIContextState::InGame {
        *hide_key_timer = None;
        return;
    }
    if player_query.is_empty() {
        *hide_key_timer = None;
        return;
    }

    // Only proceed if player is not hiding - iterate all non-hiding players (First Responder)
    for input_mapping in player_query.iter() {
        // Check if the hide key (activate key, typically [E]) is currently pressed
        let hide_key_pressed = keyboard_input.pressed(input_mapping.controls.activate);

        if hide_key_pressed {
            // Start or continue timer if key is pressed
            if hide_key_timer.is_none() {
                *hide_key_timer = Some(Stopwatch::new());
            }

            if let Some(ref mut timer) = *hide_key_timer {
                timer.tick(time.delta());

                // If player has been holding [E] for over 2 seconds while not hidden, trigger event
                if timer.elapsed_secs() > 2.0
                    && crate::triggers::net::walkie_set_or_propose(
                        WalkieEvent::StrugglingWithHideUnhide,
                        time.elapsed_secs_f64(),
                        &mut walkie_play,
                        &mut ev_propose,
                    )
                {
                    // FIXME: Additional verification and tuning is needed for this trigger.
                    // Reset timer after successful trigger to avoid spam
                    *hide_key_timer = None;
                    break; // First responder wins - exit after first player triggers
                }
            }
        } else {
            // Reset timer if key is not pressed
            *hide_key_timer = None;
        }
    }
}

/// Triggers a walkie-talkie event if the player stays hidden for too long after a hunt ends.
///
/// If the player remains hidden for 10+ seconds after the ghost's hunt ends, this event is triggered to inform them it's safe to unhide.
/// This event will not fire if any ghost's rage is above 20% of its rage limit.
fn trigger_player_stays_hidden_too_long(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    game_state: Res<State<InGameUiState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    hiding_query: Query<
        Entity,
        (
            With<Hiding>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    hunt_signals: Res<GhostHuntSignals>,
    ghost_query: Query<&unghost_core::components::logic::ghost_sprite::GhostSprite>,
    mut post_hunt_hidden_timer: Local<Option<f32>>,
) {
    if app_state.get() != &UIContextState::InGame {
        *post_hunt_hidden_timer = None;
        return;
    }
    if *game_state.get() != InGameUiState::Running {
        *post_hunt_hidden_timer = None;
        return;
    }
    // Only proceed if ANY player is hiding (and not in the truck)
    let any_player_hiding = !hiding_query.is_empty();
    if !any_player_hiding {
        *post_hunt_hidden_timer = None;
        return;
    }
    // Check if any ghost is currently hunting
    if hunt_signals.any_hunting {
        *post_hunt_hidden_timer = None;
        return;
    }
    // Check if any ghost's rage is above 20% of its rage limit
    let high_rage = ghost_query.iter().any(|g| g.rage > g.rage_limit * 0.2);
    if high_rage {
        *post_hunt_hidden_timer = None;
        return;
    }
    // Player is hiding and hunt is over
    let now = time.elapsed_secs_f64() as f32;
    if let Some(start_time) = *post_hunt_hidden_timer {
        if now - start_time > 10.0 {
            // FIXME: Additional verification and tuning is needed for this trigger.
            crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::PlayerStaysHiddenTooLong,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            );
            // Only trigger once per hiding session
            *post_hunt_hidden_timer = None;
        }
    } else {
        // Start timer when hunt ends and player is still hiding
        *post_hunt_hidden_timer = Some(now);
    }
}

fn trigger_hunt_active_near_hiding_spot_no_hide(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        (&Position, Entity),
        (
            With<MainPlayer>,
            With<PlayerSprite>,
            Without<Hiding>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    hiding_spots: Query<&Position, With<HidingSpot>>,
    hunt_signals: Res<GhostHuntSignals>,
    mut near_hiding_timer: Local<Option<f32>>,
) {
    if app_state.get() != &UIContextState::InGame {
        *near_hiding_timer = None;
        return;
    }
    let measure = metrics::TRIGGER_HUNT_ACTIVE_NEAR_HIDING_SPOT_NO_HIDE.time_measure();
    // Check if any ghost is actively hunting (hunting > 10.0)
    if !hunt_signals.any_hunting || player_query.is_empty() {
        *near_hiding_timer = None;
        measure.end_ms();
        return;
    }
    // Get player position (not hiding) - iterate all non-hiding players (First Responder)
    for (player_pos, _) in player_query.iter() {
        // Find a hiding spot nearby
        // FIXME: This is slow on some maps / computers.
        let near_hiding = hiding_spots
            .iter()
            .any(|spot_pos| player_pos.distance2(spot_pos) < 3.0);
        if near_hiding {
            let now = time.elapsed_secs_f64() as f32;
            if let Some(start) = *near_hiding_timer {
                if now - start > 2.0 {
                    // FIXME: Verification needed: Not sure if this trigger actually fires. Don't recall it having fired in testing.
                    if crate::triggers::net::walkie_set_or_propose(
                        WalkieEvent::HuntActiveNearHidingSpotNoHide,
                        time.elapsed_secs_f64(),
                        &mut walkie_play,
                        &mut ev_propose,
                    ) {
                        // Only trigger once per hunt
                        *near_hiding_timer = None;
                    }
                    break; // First responder wins - exit after first player triggers
                }
            } else {
                *near_hiding_timer = Some(now);
            }
        } else {
            *near_hiding_timer = None;
        }
    }
    measure.end_ms();
}

/// Registers the locomotion and interaction systems to the Bevy app.
///
/// These systems monitor player movement and interaction patterns to provide hints or warnings via walkie-talkie.
pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        (
            check_player_stuck_at_start,
            check_erratic_movement_early,
            check_door_interaction_hesitation,
            trigger_struggling_with_grab_drop, // This is the modified system
            trigger_struggling_with_hide_unhide,
            trigger_player_stays_hidden_too_long,
            trigger_hunt_active_near_hiding_spot_no_hide,
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    fn setup_hunt_hide_test_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(3)));
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(60));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        });
        app.insert_resource(GhostHuntSignals {
            any_hunting: true,
            ..Default::default()
        });
        app.add_message::<ProposeWalkieEvent>();
        metrics::register_all(&mut app);
        app.add_systems(Update, trigger_hunt_active_near_hiding_spot_no_hide);
        app.update();
        app
    }

    #[test]
    fn hunt_near_hiding_spot_ignores_non_players_spectators_and_in_truck_but_fires_for_living_main_player()
     {
        let mut app = setup_hunt_hide_test_app();
        let spot_pos = Position::new_i64(5, 5, 0);
        app.world_mut().spawn((spot_pos, HidingSpot));

        // 1. Non-player entity with Position (e.g. door/prop) near hiding spot
        app.world_mut().spawn(Position::new_i64(5, 5, 0));
        // 2. Dead/spectating main player near hiding spot
        app.world_mut().spawn((
            Position::new_i64(5, 5, 0),
            MainPlayer,
            PlayerSprite::default(),
            PlayerSpectating,
        ));
        // 3. InTruck main player near hiding spot
        app.world_mut().spawn((
            Position::new_i64(5, 5, 0),
            MainPlayer,
            PlayerSprite::default(),
            InTruck,
        ));
        // 4. Remote teammate without MainPlayer near hiding spot
        app.world_mut()
            .spawn((Position::new_i64(5, 5, 0), PlayerSprite::default()));

        // Run twice (>2s elapsed) - none of those should trigger
        app.update();
        app.update();
        let proposals: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .collect();
        assert!(
            proposals.is_empty(),
            "non-players, spectators, InTruck, and teammates must not trigger HuntActiveNearHidingSpotNoHide"
        );
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            None,
            "non-players, spectators, InTruck, and teammates must not set WalkiePlay.event"
        );

        // Now spawn a living field MainPlayer near the hiding spot
        app.world_mut().spawn((
            Position::new_i64(5, 5, 0),
            MainPlayer,
            PlayerSprite::default(),
        ));

        app.update(); // starts timer
        app.update(); // +3s > 2s -> fires locally
        let proposal_count = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(proposal_count, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::HuntActiveNearHidingSpotNoHide)
        );
    }

    #[test]
    fn struggling_with_grab_drop_uses_0_4_belt_and_overflow_model() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(3)));
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(60));
        app.init_state::<UIContextState>();
        app.insert_resource(WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        });
        app.add_message::<ProposeWalkieEvent>();
        let mut keys = ButtonInput::<KeyCode>::default();
        let input_mapping = PlayerInputMapping::default();
        let grab_key = input_mapping.controls.grab;
        keys.press(grab_key);
        app.insert_resource(keys);
        app.add_systems(Update, trigger_struggling_with_grab_drop);

        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::InGame);

        // Case 1: Only 3 belt slots filled (even with legacy inventory.len() >= 2) -> must NOT fire.
        let mut partial_gear = PlayerGear::default();
        let e0 = app.world_mut().spawn_empty().id();
        let e1 = app.world_mut().spawn_empty().id();
        let e2 = app.world_mut().spawn_empty().id();
        partial_gear.set_belt_slot(0, Some(e0));
        partial_gear.set_belt_slot(1, Some(e1));
        partial_gear.set_belt_slot(2, Some(e2));
        partial_gear.right_hand = Some(e0);
        partial_gear.inventory = vec![e1, e2];
        assert!(!is_inventory_full_for_grab_struggle(&partial_gear));

        let player = app
            .world_mut()
            .spawn((MainPlayer, partial_gear, input_mapping))
            .id();
        app.update();
        app.update();
        app.update();
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Case 2: All 4 belt slots full, NO overflow item -> must NOT fire.
        let e3 = app.world_mut().spawn_empty().id();
        {
            let mut pg = app.world_mut().get_mut::<PlayerGear>(player).unwrap();
            pg.set_belt_slot(3, Some(e3));
        }
        app.update();
        app.update();
        app.update();
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Case 3: All 4 belt slots full AND overflow item present -> fires after >5s.
        let ovf = app.world_mut().spawn_empty().id();
        {
            let mut pg = app.world_mut().get_mut::<PlayerGear>(player).unwrap();
            pg.place_grabbed_gear(ovf);
            assert!(is_inventory_full_for_grab_struggle(&pg));
        }
        // Explicitly re-trigger just_pressed for grab key (Case 1/2 updates consumed it).
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(grab_key);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(grab_key);
        app.update(); // starts stopwatch and ticks +3s
        app.update(); // +6s > 5s -> fires
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::StrugglingWithGrabDrop)
        );
    }
}
