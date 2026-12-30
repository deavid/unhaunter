mod board_sync;
mod boardfield_update;
mod mundane_emf;
mod weather;

use bevy::prelude::*;

pub(crate) fn app_setup(app: &mut App) {
    board_sync::register_diagnostics(app);
    board_sync::app_setup(app);
    boardfield_update::app_setup(app);
    mundane_emf::app_setup(app);
    weather::app_setup(app);
}
