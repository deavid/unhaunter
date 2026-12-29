use bevy::prelude::*;
use uninput_core::states::InGameUiState;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use unreplicon_core::components::MissionGoalEntity;
use untruck_core::components::truck_ui_markers::TruckUIGhostGuess;
use untruck_core::journal::ForceDiscardEvidenceEvent;

fn ghost_guess_system(
    q_gg_res: Query<&GhostGuess, (With<MissionGoalEntity>, Changed<GhostGuess>)>,
    mut q_gg_text: Query<&mut Text, With<TruckUIGhostGuess>>,
) {
    let Ok(gg) = q_gg_res.single() else {
        return;
    };
    let ghost_name = gg
        .ghost_type
        .map(|g| g.name().to_string())
        .unwrap_or_else(|| "-- Unknown --".to_string());

    for mut text in q_gg_text.iter_mut() {
        if text.0 != ghost_name {
            text.0 = ghost_name.clone();
        }
    }
}

pub(crate) fn app_setup_core(app: &mut App) {
    app.add_message::<ForceDiscardEvidenceEvent>();
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        ghost_guess_system.run_if(in_state(InGameUiState::Truck)),
    );
}
