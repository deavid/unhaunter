use bevy::prelude::*;
use uncommon_states_core::UIContextState;
use unmission_core::events::QuitMissionEvent;
use unmission_core::types::SimulationState;
use unreplicon_core::messages::{MissionEndReason, RequestEndMission, RequestLeaveMission};
use unreplicon_core::resources::SessionOrigin;

pub(crate) fn handle_quit_mission(
    mut ev: MessageReader<QuitMissionEvent>,
    mut ev_end: MessageWriter<RequestEndMission>,
    mut ev_leave: MessageWriter<RequestLeaveMission>,
    mut next_ui_state: ResMut<NextState<UIContextState>>,
    mut next_sim_state: ResMut<NextState<SimulationState>>,
    session_origin: Option<Res<SessionOrigin>>,
) {
    for _ in ev.read() {
        let is_mp_lobby = session_origin.as_deref() == Some(&SessionOrigin::MultiplayerLobby);
        next_sim_state.set(SimulationState::TearingDown);
        if is_mp_lobby {
            // Multiplayer Lobby: notify server that this player left the mission
            // without disconnecting or aborting the match for others.
            ev_leave.write(RequestLeaveMission);
            next_ui_state.set(UIContextState::Lobby);
        } else {
            // Watchpoint #6: Solo mission quit must notify EmbeddedServer so it
            // leaves ServerGamePhase::InProgress cleanly before the next mission.
            ev_end.write(RequestEndMission {
                reason: MissionEndReason::LeaderAborted,
            });
            next_ui_state.set(UIContextState::MissionSelect);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::state::app::StatesPlugin;

    fn build_quit_app(origin: SessionOrigin) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.init_state::<UIContextState>();
        app.init_state::<SimulationState>();
        app.add_message::<QuitMissionEvent>();
        app.add_message::<RequestEndMission>();
        app.add_message::<RequestLeaveMission>();
        app.insert_resource(origin);
        app.add_systems(Update, handle_quit_mission);
        app
    }

    #[test]
    fn mp_lobby_quit_sends_request_leave_mission_not_end_mission() {
        let mut app = build_quit_app(SessionOrigin::MultiplayerLobby);
        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        let leave_msgs: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<RequestLeaveMission>>()
            .drain()
            .collect();
        let end_msgs: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<RequestEndMission>>()
            .drain()
            .collect();

        assert_eq!(leave_msgs.len(), 1);
        assert!(end_msgs.is_empty());
    }

    #[test]
    fn solo_quit_sends_request_end_mission_not_leave_mission() {
        let mut app = build_quit_app(SessionOrigin::Campaign);
        app.world_mut().write_message(QuitMissionEvent);
        app.update();

        let leave_msgs: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<RequestLeaveMission>>()
            .drain()
            .collect();
        let end_msgs: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<RequestEndMission>>()
            .drain()
            .collect();

        assert!(leave_msgs.is_empty());
        assert_eq!(end_msgs.len(), 1);
        assert_eq!(end_msgs[0].reason, MissionEndReason::LeaderAborted);
    }
}
