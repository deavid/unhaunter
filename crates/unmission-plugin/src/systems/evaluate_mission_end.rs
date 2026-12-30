use bevy::prelude::*;
use unmission_core::resources::MissionEndRequested;
use unmission_core::types::MissionEvent;
use unplayer_core::components::PlayerDisconnected;
use unplayer_core::components::PlayerInactive;
use unplayer_core::components::PlayerLeftMission;
use unplayer_core::components::PlayerSpectating;
use unplayer_core::components::PlayerSprite;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;

const EMPTY_MISSION_END_GRACE_SECS: f32 = 5.0;

#[derive(Resource, Debug, Default)]
pub(crate) struct EmptyMissionEndTimer(pub(crate) Option<f32>);

pub(crate) fn reset_mission_end_state(
    mut mission_end_requested: ResMut<MissionEndRequested>,
    mut empty_timer: ResMut<EmptyMissionEndTimer>,
) {
    mission_end_requested.0 = false;
    empty_timer.0 = None;
}

pub(crate) fn evaluate_mission_end(
    query_players: Query<
        (
            &Position,
            Has<InTruck>,
            Has<PlayerSpectating>,
            Has<PlayerDisconnected>,
            Has<PlayerInactive>,
            Has<PlayerLeftMission>,
        ),
        With<PlayerSprite>,
    >,
    mut ev_mission: MessageWriter<MissionEvent>,
    mut mission_end_requested: ResMut<MissionEndRequested>,
    authority: Option<Res<unreplicon_core::resources::AuthorityRole>>,
    time: Res<Time>,
    mut empty_timer: ResMut<EmptyMissionEndTimer>,
) {
    let mut active_players = 0;
    let mut players_in_truck = 0;
    let mut disconnected_or_inactive_players = 0;
    let mut left_mission_players = 0;

    for (_, in_truck, spectating, disconnected, inactive, left_mission) in query_players.iter() {
        if left_mission {
            left_mission_players += 1;
            continue;
        }
        if disconnected || inactive {
            disconnected_or_inactive_players += 1;
            continue;
        }
        if spectating {
            continue;
        }
        active_players += 1;
        if in_truck {
            players_in_truck += 1;
        }
    }

    let all_in_truck = active_players > 0 && active_players == players_in_truck;

    // Condition A: Update availability for clients/UI
    mission_end_requested.0 = all_in_truck;

    // Condition B: all active players dead or gone
    if active_players == 0 {
        if left_mission_players > 0 {
            if authority.is_some() {
                info!(
                    "MISSION_END_ALL_PLAYERS_LEFT: ending mission immediately (left_mission={} disconnected_or_inactive={} truck_players={})",
                    left_mission_players, disconnected_or_inactive_players, players_in_truck
                );
                ev_mission.write(MissionEvent::End);
            }
            empty_timer.0 = None;
            return;
        }

        let now = time.elapsed_secs();
        let start = empty_timer.0.get_or_insert(now);
        if (now - *start) <= f32::EPSILON {
            debug!(
                "MISSION_END_EMPTY_TIMER_STARTED: active_players=0 truck_players={} disconnected_or_inactive={} authority={} time={:.3}",
                players_in_truck,
                disconnected_or_inactive_players,
                authority.is_some(),
                now
            );
        }
        if now - *start > EMPTY_MISSION_END_GRACE_SECS {
            if authority.is_some() {
                warn!(
                    "MISSION_END_EMPTY_TIMER_ELAPSED: requesting mission end after {:.3}s with active_players=0 disconnected_or_inactive={} truck_players={}",
                    now - *start,
                    disconnected_or_inactive_players,
                    players_in_truck
                );
                ev_mission.write(MissionEvent::End);
            }
            empty_timer.0 = None;
        }
    } else {
        if empty_timer.0.is_some() {
            debug!(
                "MISSION_END_EMPTY_TIMER_CLEARED: active_players={} truck_players={} disconnected_or_inactive={}",
                active_players, players_in_truck, disconnected_or_inactive_players
            );
        }
        empty_timer.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unreplicon_core::resources::AuthorityRole;

    #[test]
    fn reset_mission_end_state_clears_timer_and_flag() {
        let mut app = App::new();
        app.insert_resource(MissionEndRequested(true));
        app.insert_resource(EmptyMissionEndTimer(Some(42.0)));
        app.add_systems(Update, reset_mission_end_state);

        app.update();

        assert!(!app.world().resource::<MissionEndRequested>().0);
        assert_eq!(app.world().resource::<EmptyMissionEndTimer>().0, None);
    }

    fn build_eval_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_message::<MissionEvent>();
        app.init_resource::<MissionEndRequested>();
        app.init_resource::<EmptyMissionEndTimer>();
        app.insert_resource(AuthorityRole);
        app.add_systems(Update, evaluate_mission_end);
        app
    }

    #[test]
    fn left_mission_player_ends_mission_immediately_even_when_in_truck() {
        let mut app = build_eval_app();
        app.world_mut().spawn((
            PlayerSprite::default(),
            Position::new_i64(0, 0, 0),
            InTruck,
            PlayerLeftMission,
        ));

        app.update();

        let mission_events: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<MissionEvent>>()
            .drain()
            .collect();
        assert_eq!(mission_events.len(), 1);
        assert!(matches!(mission_events[0], MissionEvent::End));
        assert!(!app.world().resource::<MissionEndRequested>().0);
        assert_eq!(app.world().resource::<EmptyMissionEndTimer>().0, None);
    }

    #[test]
    fn left_mission_player_does_not_block_remaining_player_in_truck() {
        let mut app = build_eval_app();
        // Player A left the mission while outside the truck.
        app.world_mut().spawn((
            PlayerSprite::default(),
            Position::new_i64(5, 5, 0),
            PlayerLeftMission,
        ));
        // Player B is still active and inside the truck.
        app.world_mut()
            .spawn((PlayerSprite::default(), Position::new_i64(0, 0, 0), InTruck));

        app.update();

        let mission_events: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<MissionEvent>>()
            .drain()
            .collect();
        assert!(mission_events.is_empty());
        assert!(app.world().resource::<MissionEndRequested>().0);
    }

    #[test]
    fn disconnected_player_without_left_mission_uses_grace_timer() {
        let mut app = build_eval_app();
        app.world_mut().spawn((
            PlayerSprite::default(),
            Position::new_i64(0, 0, 0),
            PlayerDisconnected,
        ));

        app.update();

        let mission_events: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<MissionEvent>>()
            .drain()
            .collect();
        assert!(mission_events.is_empty());
        assert!(app.world().resource::<EmptyMissionEndTimer>().0.is_some());
    }
}
