use bevy::prelude::*;
use bevy_replicon::prelude::{Channel, ClientMessageAppExt, FromClient};
use unboard_core::entity::GameSprite;
use unreplicon_core::resources::AuthorityRole;

pub(crate) fn app_setup(app: &mut App) {
    app.add_client_message::<unreplicon_core::messages::SaltDroppedMessage>(Channel::Ordered);

    app.add_systems(
        Update,
        handle_salt_drop_requests
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(uncommon_states_core::UIContextState::InGame)),
    );
}

pub(crate) fn handle_salt_drop_requests(
    mut commands: Commands,
    mut ev_salt: MessageReader<FromClient<unreplicon_core::messages::SaltDroppedMessage>>,
) {
    for ev in ev_salt.read() {
        let pos = ev.pos;
        commands.spawn((
            ungearitems_core::components::salt::SaltPile,
            ungearitems_core::components::salt::SaltPileArmingTimer(Timer::from_seconds(
                0.10,
                TimerMode::Once,
            )),
            unspatial_core::position::Position {
                x: pos[0],
                y: pos[1],
                z: pos[2],
                visual_priority: pos[3],
            },
            bevy_replicon::prelude::Replicated,
            GameSprite,
        ));
    }
}
