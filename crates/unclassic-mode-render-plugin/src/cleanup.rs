use crate::camera::GCameraArenaUi;
use bevy::prelude::*;
use bevy_replicon::prelude::Remote;
use unclassic_mode_core::components::GCameraArena;
use uncommon_states_core::UIContextState;

fn cleanup_game(
    mut commands: Commands,
    qc: Query<
        Entity,
        (
            Or<(With<GCameraArena>, With<GCameraArenaUi>)>,
            Without<Remote>,
        ),
    >,
) {
    // Despawn old cameras if they exist
    for cam in qc.iter() {
        commands.entity(cam).despawn();
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(OnExit(UIContextState::InGame), cleanup_game);
}
