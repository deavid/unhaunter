mod relay;
mod ui;

use bevy::prelude::*;

pub struct UnhaunterSquadRadioPlugin {
    pub enable_ui: bool,
}

impl Plugin for UnhaunterSquadRadioPlugin {
    fn build(&self, app: &mut App) {
        relay::app_setup(app);
        if self.enable_ui {
            ui::app_setup(app);
        }
    }
}
