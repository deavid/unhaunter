use bevy::prelude::*;
use bevy::window::WindowFocused;
use uncommon_states_core::UIContextState;
use uninput_core::components::PlayerInput;
use uninput_core::resources::MissionInputFocus;
use uninput_core::states::InGameUiState;

/// Derives MissionInputFocus from AppState + InGameUiState.
/// A single canonical answer to "should the mission window receive input?":
/// - Must be in AppState::InGame (not in main menu, lobby, summary, etc.)
/// - AND InGameUiState must be Running (no modal: not Paused, not in Truck, not in NPC dialog)
fn derive_mission_input_focus(
    app_state: Res<State<UIContextState>>,
    game_state: Res<State<InGameUiState>>,
    mut focus: ResMut<MissionInputFocus>,
) {
    focus.has_focus =
        *app_state.get() == UIContextState::InGame && *game_state.get() == InGameUiState::Running;
}

/// Resets stale input the frame focus is lost (modal open or OS/browser window blur),
/// preventing drift/walking-in-place or stuck belt keys on Alt-Tab / WASM blur.
fn reset_stale_input_on_focus_loss(
    mut q_input: Query<&mut PlayerInput>,
    focus: Res<MissionInputFocus>,
    mut ev_window_focus: MessageReader<WindowFocused>,
    mut had_focus: Local<bool>,
) {
    let window_lost_focus = ev_window_focus.read().any(|ev| !ev.focused);
    let has_focus = focus.has_focus;
    if (*had_focus && !has_focus) || window_lost_focus {
        for mut input in &mut q_input {
            input.zero();
        }
    }
    *had_focus = has_focus;
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        PreUpdate,
        (derive_mission_input_focus, reset_stale_input_on_focus_loss).chain(),
    );
}
