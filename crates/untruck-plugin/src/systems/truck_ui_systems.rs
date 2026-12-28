use bevy::prelude::*;
use bevy_replicon::prelude::Remote;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use ungear_core::messages::{TruckLoadoutAction, TruckLoadoutMessage};
use uninput_core::states::InGameUiState;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use unmission_core::resources::MissionEndRequested;
use unplayer_core::components::MainPlayer;
use unreplicon_core::components::MissionGoalEntity;
use unreplicon_core::messages::{MissionEndReason, RequestEndMission};
use unreplicon_core::repellent_tracker::RepellentCraftTracker;
use untruck_core::components::in_truck::InTruck;
use untruck_core::events::truck::TruckUIEvent;

// Initialize the repellent craft tracker when entering a mission
pub(crate) fn init_repellent_tracker(
    q_missiongoal: Query<Entity, (Added<MissionGoalEntity>, Without<Remote>)>,
    difficulty: Res<CurrentDifficulty>,
    mut commands: Commands,
) {
    for e in q_missiongoal {
        let craft_limit = difficulty.0.repellent_craft_limit();
        info!(
            "Setting MissionGoal RepellentCraftTracker to {craft_limit} from {:?}",
            difficulty.0
        );
        commands
            .entity(e)
            .insert(RepellentCraftTracker::new(craft_limit));
    }
}

fn truckui_event_handle(
    mut commands: Commands,
    mut ev_truckui: MessageReader<TruckUIEvent>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    mut ev_loadout: MessageWriter<TruckLoadoutMessage>,
    mut ev_end_mission: MessageWriter<RequestEndMission>,
    mission_end_requested: Res<MissionEndRequested>,
    q_player: Query<Entity, (With<MainPlayer>, With<InTruck>)>,
) {
    if ev_truckui.is_empty() {
        return;
    }
    let Ok(gg) = q_gg.single() else {
        error!("TruckUI: truckui_event_handle running but MissionGoalEntity is missing!");
        return;
    };

    for ev in ev_truckui.read() {
        match ev {
            TruckUIEvent::EndMission => {
                if !mission_end_requested.0 {
                    continue;
                }
                ev_end_mission.write(RequestEndMission {
                    reason: MissionEndReason::TruckExitInitiated,
                });
            }
            TruckUIEvent::ExitTruck => {
                for entity in q_player.iter() {
                    commands.entity(entity).remove::<InTruck>();
                }
            }
            TruckUIEvent::CraftRepellent => {
                if let Some(ghost_type) = gg.ghost_type {
                    debug!(
                        "REPELLENT: sending TruckLoadoutMessage::CraftRepellent for ghost_type={:?}",
                        ghost_type
                    );
                    ev_loadout.write(TruckLoadoutMessage {
                        action: TruckLoadoutAction::CraftRepellent(ghost_type),
                    });
                } else {
                    warn!(
                        "REPELLENT: CraftRepellent requested but no ghost type selected in journal"
                    );
                }
            }
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        truckui_event_handle.run_if(in_state(InGameUiState::Truck)),
    );
}
