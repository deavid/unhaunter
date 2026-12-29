use bevy::app::App;
use bevy::prelude::*;
use bevy::time::Stopwatch;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unplayer_core::components::{Hiding, MainPlayer, PlayerSpectating};
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unvitals_core::components::PlayerVitals;
use unwalkie_core::events::walkie_types::WalkieEvent;
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

// SANITY_DROP_THRESHOLD_POINTS and MAX_SANITY_FOR_HINT_PERCENT are now shared
const SANITY_DROP_THRESHOLD_POINTS_SHARED: f32 = 10.0; // Reduced from 15 to 10 points
const MAX_SANITY_FOR_HINT_PERCENT_SHARED: f32 = 70.0; // Increased from 65% to 70%

// Constants for SanityDroppedBelowThresholdGhost
const GHOST_PROXIMITY_THRESHOLD: f32 = 3.0;
const MIN_INTERACTION_DURATION_SECONDS: f32 = 7.0; // Reduced from 10 to 7 seconds

/// Triggers a warning if the player's sanity drops below 45% and they don't return to the truck within 15 seconds.
/// This has been made more sensitive to help players when their sanity is critically low.
fn very_low_sanity_no_truck_return(
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    qp: Query<
        (&PlayerVitals, &Position),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    room_topology: Res<RoomTopology>,
    app_state: Res<State<UIContextState>>,
    mut stopwatch: Local<Stopwatch>,
    time: Res<Time>,
) {
    if app_state.get() != &UIContextState::InGame {
        stopwatch.reset();
        return;
    }
    let Some((vitals, pos)) = qp.iter().next() else {
        stopwatch.reset();
        return;
    };
    if vitals.sanity >= 45.0 {
        stopwatch.reset();
        return;
    }
    let player_bpos = pos.to_board_position();
    if room_topology.room_tiles.get(&player_bpos).is_none() {
        // Player is not inside the location, reset timer
        stopwatch.reset();
        return;
    }
    stopwatch.tick(time.delta());
    if stopwatch.elapsed_secs() > 15.0
        && crate::triggers::net::walkie_set_or_propose(
            WalkieEvent::VeryLowSanityNoTruckReturn,
            time.elapsed_secs_f64(),
            &mut walkie_play,
            &mut ev_propose,
        )
    {
        stopwatch.reset();
    }
}

/// Triggers a warning if the player's health drops below 50% for 30 seconds while inside the location.
fn low_health_general_warning(
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    qp: Query<
        (&PlayerVitals, &Position),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    room_topology: Res<RoomTopology>,
    app_state: Res<State<UIContextState>>,
    mut stopwatch: Local<Stopwatch>,
    time: Res<Time>,
) {
    if app_state.get() != &UIContextState::InGame {
        stopwatch.reset();
        return;
    }
    let Some((vitals, pos)) = qp.iter().next() else {
        stopwatch.reset();
        return;
    };
    if vitals.health >= 50.0 {
        stopwatch.reset();
        return;
    }
    let player_bpos = pos.to_board_position();
    if room_topology.room_tiles.get(&player_bpos).is_none() {
        // Player is not inside the location, reset timer
        stopwatch.reset();
        return;
    }
    stopwatch.tick(time.delta());
    if stopwatch.elapsed_secs() > 30.0
        && crate::triggers::net::walkie_set_or_propose(
            WalkieEvent::LowHealthGeneralWarning,
            time.elapsed_secs_f64(),
            &mut walkie_play,
            &mut ev_propose,
        )
    {
        stopwatch.reset();
    }
}

// New System for SanityDroppedBelowThresholdGhost
fn trigger_sanity_dropped_due_to_ghost_system(
    time: Res<Time>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        (&PlayerVitals, &Position, Option<&Hiding>),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    ghost_query: Query<(Entity, &GhostSprite, &Position)>, // Query Entity to track specific ghost
    room_topology: Res<RoomTopology>,
    app_state: Res<State<UIContextState>>,
    mut interaction_sanity_tracker: Local<Option<(f32, Stopwatch, Entity)>>, // (sanity_at_interaction_start, timer, ghost_entity)
    mut hint_triggered_this_episode: Local<bool>,
) {
    // 1. System Run Condition Checks
    if *app_state.get() != UIContextState::InGame {
        *interaction_sanity_tracker = None;
        *hint_triggered_this_episode = false;
        return;
    }
    if player_query.is_empty() {
        *interaction_sanity_tracker = None;
        *hint_triggered_this_episode = false;
        return;
    }

    // Iterate all players and ghosts (Simulation pattern)
    for (player_vitals, player_pos, maybe_hiding) in player_query.iter() {
        // 2.b. Reset Conditions - Player not inside location or is hiding
        if room_topology
            .room_tiles
            .get(&player_pos.to_board_position())
            .is_none()
            || maybe_hiding.is_some()
        {
            *interaction_sanity_tracker = None;
            *hint_triggered_this_episode = false;
            continue;
        }

        let player_bpos = player_pos.to_board_position();
        let player_room_name_opt = room_topology.room_tiles.get(&player_bpos);

        let mut current_interaction_ghost_entity: Option<Entity> = None;

        // 3.c. Defining "Ghost Interaction Period"
        if let Some(p_room_name) = player_room_name_opt {
            for (ghost_entity, ghost_sprite, ghost_pos) in ghost_query.iter() {
                // 3.c.i. Non-hunting ghost
                if ghost_sprite.hunting > 0.0 {
                    // Consider if > 0.1 is better if hunting has a brief ramp-up
                    continue;
                }
                // 3.c.iii. Player in same room
                let ghost_bpos = ghost_pos.to_board_position();
                if room_topology.room_tiles.get(&ghost_bpos) == Some(p_room_name)
                // Simplified map_or
                {
                    // 3.c.ii. Player is close to this ghost
                    if player_pos.distance(ghost_pos) < GHOST_PROXIMITY_THRESHOLD {
                        // Fallback visibility check: if ghost is in same room and not hunting, assume potentially visible.
                        // A more specific check like `ghost_sprite.is_manifested` or `ghost_sprite.alpha > 0.1` would be ideal.
                        // For now, proximity in same room for non-hunting ghost is the trigger.
                        current_interaction_ghost_entity = Some(ghost_entity);
                        break; // Interact with the first ghost that meets criteria
                    }
                }
            }
        }

        // 3.d. Managing Interaction Timer
        if let Some(interacting_ghost_e) = current_interaction_ghost_entity {
            match interaction_sanity_tracker.as_mut() {
                Some((_initial_sanity, timer, tracked_e)) if *tracked_e == interacting_ghost_e => {
                    // Still interacting with the same ghost, let timer tick
                    timer.tick(time.delta());
                }
                _ => {
                    // New interaction or different ghost
                    *interaction_sanity_tracker =
                        Some((player_vitals.sanity, Stopwatch::new(), interacting_ghost_e));
                    *hint_triggered_this_episode = false; // Reset hint flag for new interaction episode
                }
            }
        } else {
            // No active interaction period
            *interaction_sanity_tracker = None;
            // *hint_triggered_this_episode = false; // Decided against resetting here to avoid re-trigger spam if player dips in/out of range
        }

        // 3.e. Trigger Conditions
        if let Some((initial_sanity, timer, _tracked_ghost_e)) = interaction_sanity_tracker.as_ref()
        {
            if *hint_triggered_this_episode {
                // If hint already fired for this specific interaction episode
                continue;
            }
            // FIXME: Verification needed: Not sure if this trigger actually fires. Don't recall it having fired in testing.
            if timer.elapsed_secs() >= MIN_INTERACTION_DURATION_SECONDS
                && player_vitals.sanity < MAX_SANITY_FOR_HINT_PERCENT_SHARED
                && (*initial_sanity - player_vitals.sanity) >= SANITY_DROP_THRESHOLD_POINTS_SHARED // Dereference initial_sanity
                && crate::triggers::net::walkie_set_or_propose(
                    WalkieEvent::SanityDroppedBelowThresholdGhost,
                    time.elapsed_secs_f64(),
                    &mut walkie_play,
                    &mut ev_propose,
                )
            {
                *hint_triggered_this_episode = true;
            }
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Update, very_low_sanity_no_truck_return);
    app.add_systems(Update, low_health_general_warning);
    app.add_systems(Update, trigger_sanity_dropped_due_to_ghost_system);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use unspatial_core::boardposition::BoardPosition;

    fn setup_wellbeing_test_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(16)));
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
            .insert(BoardPosition::from_ndidx((3, 3, 0)), "Hallway".to_string());
        app.insert_resource(room_topology);

        app.add_systems(
            Update,
            (very_low_sanity_no_truck_return, low_health_general_warning),
        );
        app.update();
        app
    }

    #[test]
    fn low_health_and_low_sanity_ignore_spectators_and_teammates_but_fire_for_main_player() {
        let mut app = setup_wellbeing_test_app();

        // Remote teammate with critical vitals inside the house
        app.world_mut().spawn((
            PlayerVitals {
                health: 20.0,
                sanity: 20.0,
                ..Default::default()
            },
            Position::new_i64(3, 3, 0),
        ));
        // Dead spectating main player with critical vitals inside the house
        app.world_mut().spawn((
            PlayerVitals {
                health: 20.0,
                sanity: 20.0,
                ..Default::default()
            },
            Position::new_i64(3, 3, 0),
            MainPlayer,
            PlayerSpectating,
        ));

        app.update(); // +16s
        app.update(); // +32s
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Living field MainPlayer with critical sanity and health
        app.world_mut().spawn((
            PlayerVitals {
                health: 30.0,
                sanity: 30.0,
                ..Default::default()
            },
            Position::new_i64(3, 3, 0),
            MainPlayer,
        ));

        app.update(); // +16s (>15s for low sanity)
        let first_proposals = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(first_proposals, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::VeryLowSanityNoTruckReturn)
        );

        // Clear active event and priority_bar before next phase (preserving played_events cooldowns)
        {
            let mut wp = app.world_mut().resource_mut::<WalkiePlay>();
            wp.event = None;
            wp.priority_bar = 0.0;
        }

        app.update(); // +32s (>30s for low health)
        let second_proposals = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(second_proposals, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::LowHealthGeneralWarning)
        );
    }
}
