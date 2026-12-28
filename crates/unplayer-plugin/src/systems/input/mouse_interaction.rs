use bevy::prelude::*;
use bevy_replicon::prelude::{SendMode, ToClients};
use unaudiospatial_core::emitter::LocalAudioEmitter;
use ungear_core::components::playergear::PlayerGear;
use ungearitems_core::components::flashlight::{Flashlight, FlashlightStatus};
use uninput_core::components::PlayerInput;
use uninteraction_core::interaction::{Toggleable, Triggered};
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};
use unreplicon_core::messages::ReplicatedSoundEvent;
use unreplicon_core::ownership::{Owner, OwnerId};
use unreplicon_core::resources::{AuthorityRole, LobbyPresenceRole};
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;

#[allow(clippy::too_many_arguments)]
fn handle_hand_toggle(
    commands: &mut Commands,
    entity: Entity,
    is_main: bool,
    player_pos: &Position,
    in_truck: bool,
    owner: Option<&Owner>,
    q_toggleable: &mut Query<(&mut Toggleable, Option<&Flashlight>)>,
    ga: &mut LocalAudioEmitter,
    lobby_presence: Option<&LobbyPresenceRole>,
    authority: Option<&AuthorityRole>,
    ev_replicated_sound: &mut MessageWriter<ToClients<ReplicatedSoundEvent>>,
) {
    if let Ok((mut toggle, flashlight)) = q_toggleable.get_mut(entity) {
        let target_on = if is_main { !toggle.is_on } else { toggle.is_on };

        if toggle.is_on != target_on {
            toggle.is_on = target_on;
            if is_main {
                let sound_file = if let Some(fl) = flashlight {
                    if fl.status == FlashlightStatus::High {
                        "sounds/switch-off-1.ogg"
                    } else {
                        "sounds/switch-on-1.ogg"
                    }
                } else if target_on {
                    "sounds/switch-on-1.ogg"
                } else {
                    "sounds/switch-off-1.ogg"
                };

                if lobby_presence.is_none() {
                    ga.play_audio(sound_file.into(), 1.0, player_pos);
                } else if authority.is_some() {
                    ev_replicated_sound.write(ToClients {
                        mode: SendMode::Broadcast,
                        message: ReplicatedSoundEvent {
                            sound_file: sound_file.to_string(),
                            volume: 1.0,
                            position: Some([player_pos.x, player_pos.y, player_pos.z]),
                            triggerer: owner.map(|o| o.0).unwrap_or(OwnerId::Server),
                            zone: in_truck
                                .then_some(untruck_core::components::in_truck::TRUCK_ACOUSTIC_ZONE),
                        },
                    });
                }
            }
        }
    }
    commands.entity(entity).insert(Triggered);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn toggle_gear_from_use_intent(
    mut commands: Commands,
    mut q_players: Query<
        (
            &PlayerGear,
            &mut PlayerInput,
            Option<&MainPlayer>,
            Option<&Owner>,
            &Position,
            Has<InTruck>,
        ),
        (With<PlayerSprite>, Without<PlayerSpectating>),
    >,
    mut q_toggleable: Query<(&mut Toggleable, Option<&Flashlight>)>,
    mut ga: LocalAudioEmitter,
    lobby_presence: Option<Res<LobbyPresenceRole>>,
    authority: Option<Res<AuthorityRole>>,
    mut ev_replicated_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
) {
    for (player_gear, mut player_input, main_player, owner, player_pos, in_truck) in
        q_players.iter_mut()
    {
        let is_main = main_player.is_some();
        if player_input.use_right_hand {
            player_input.use_right_hand = false;
            if let Some(entity) = player_gear.right_hand {
                debug!(
                    "player_gear_usage_system: Processing right-hand item {:?} (is_main={:?})",
                    entity, is_main
                );
                handle_hand_toggle(
                    &mut commands,
                    entity,
                    is_main,
                    player_pos,
                    in_truck,
                    owner,
                    &mut q_toggleable,
                    &mut ga,
                    lobby_presence.as_deref(),
                    authority.as_deref(),
                    &mut ev_replicated_sound,
                );
            }
        }
        if player_input.use_left_hand {
            player_input.use_left_hand = false;
            if let Some(entity) = player_gear.left_hand {
                debug!(
                    "player_gear_usage_system: Processing left-hand item {:?} (is_main={:?})",
                    entity, is_main
                );
                handle_hand_toggle(
                    &mut commands,
                    entity,
                    is_main,
                    player_pos,
                    in_truck,
                    owner,
                    &mut q_toggleable,
                    &mut ga,
                    lobby_presence.as_deref(),
                    authority.as_deref(),
                    &mut ev_replicated_sound,
                );
            }
        }
    }
}
