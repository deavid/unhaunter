use bevy::prelude::*;
use uncommon_states_core::UIContextState;
use unmission_core::events::QuitMissionEvent;
use unmission_core::types::SimulationState;
use unreplicon_core::messages::{MissionEndReason, RequestEndMission};
use unreplicon_core::resources::SessionOrigin;

pub(crate) fn handle_quit_mission(
    mut ev: MessageReader<QuitMissionEvent>,
    mut ev_end: MessageWriter<RequestEndMission>,
    mut next_ui_state: ResMut<NextState<UIContextState>>,
    mut next_sim_state: ResMut<NextState<SimulationState>>,
    session_origin: Option<Res<SessionOrigin>>,
) {
    for _ in ev.read() {
        let is_mp_lobby =
            session_origin.as_deref() == Some(&SessionOrigin::MultiplayerLobby);
        next_sim_state.set(SimulationState::TearingDown);
        if is_mp_lobby {
            // Multiplayer Lobby: leave locally without aborting the match for others.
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
