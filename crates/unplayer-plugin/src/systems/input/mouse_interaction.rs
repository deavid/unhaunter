use bevy::prelude::*;
use ungear_core::components::playergear::PlayerGear;
use ungearitems_core::components::flashlight::Flashlight;
use uninput_core::components::PlayerInput;
use uninteraction_core::interaction::{Toggleable, Triggered};
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};

fn handle_hand_toggle(
    commands: &mut Commands,
    entity: Entity,
    is_main: bool,
    q_toggleable: &mut Query<(&mut Toggleable, Option<&Flashlight>)>,
) {
    if let Ok((mut toggle, _flashlight)) = q_toggleable.get_mut(entity) {
        let target_on = if is_main { !toggle.is_on } else { toggle.is_on };
        if toggle.is_on != target_on {
            toggle.is_on = target_on;
        }
    }
    commands.entity(entity).insert(Triggered);
}

pub(crate) fn toggle_gear_from_use_intent(
    mut commands: Commands,
    mut q_players: Query<
        (&PlayerGear, &mut PlayerInput, Option<&MainPlayer>),
        (With<PlayerSprite>, Without<PlayerSpectating>),
    >,
    mut q_toggleable: Query<(&mut Toggleable, Option<&Flashlight>)>,
) {
    for (player_gear, mut player_input, main_player) in q_players.iter_mut() {
        let is_main = main_player.is_some();
        if player_input.use_right_hand {
            player_input.use_right_hand = false;
            if let Some(entity) = player_gear.right_hand {
                debug!(
                    "player_gear_usage_system: Processing right-hand item {:?} (is_main={:?})",
                    entity, is_main
                );
                handle_hand_toggle(&mut commands, entity, is_main, &mut q_toggleable);
            }
        }
        if player_input.use_left_hand {
            player_input.use_left_hand = false;
            if let Some(entity) = player_gear.left_hand {
                debug!(
                    "player_gear_usage_system: Processing left-hand item {:?} (is_main={:?})",
                    entity, is_main
                );
                handle_hand_toggle(&mut commands, entity, is_main, &mut q_toggleable);
            }
        }
    }
}
