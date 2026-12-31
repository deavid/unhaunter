use bevy::prelude::*;
use bevy_replicon::prelude::{Channel, ClientMessageAppExt, FromClient};
use unboard_core::entity::GameSprite;
use unreplicon_core::ownership::{Owner, OwnerId};
use unreplicon_core::resources::AuthorityRole;

fn from_owner_id(owner_id: OwnerId) -> bevy_replicon::prelude::ClientId {
    match owner_id {
        OwnerId::Client(e) => bevy_replicon::prelude::ClientId::Client(e),
    }
}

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
    q_salt: Query<(&Owner, &ungearitems_core::components::salt::SaltData)>,
) {
    for ev in ev_salt.read() {
        let pos = ev.pos;
        if pos.iter().any(|v| !v.is_finite()) {
            warn!(
                "handle_salt_drop_requests: rejected non-finite position {:?} from client {:?}",
                pos, ev.client_id
            );
            continue;
        }
        let mut owns_salt = false;
        let mut has_charge = false;
        for (owner, salt) in q_salt.iter() {
            if from_owner_id(owner.0) == ev.client_id {
                owns_salt = true;
                if salt.charges > 0 {
                    has_charge = true;
                    break;
                }
            }
        }
        if !owns_salt {
            warn!(
                "handle_salt_drop_requests: client {:?} dropped salt without owning a SaltData entity (lenient accept)",
                ev.client_id
            );
        } else if !has_charge {
            warn!(
                "handle_salt_drop_requests: client {:?} dropped salt with zero remaining charges (lenient accept)",
                ev.client_id
            );
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_replicon::prelude::ClientId;
    use ungearitems_core::components::salt::{SaltData, SaltPile};
    use unreplicon_core::messages::SaltDroppedMessage;

    #[test]
    fn handle_salt_drop_rejects_non_finite_pos_and_accepts_valid_drop() {
        let mut app = App::new();
        app.add_message::<FromClient<SaltDroppedMessage>>();
        app.add_systems(Update, handle_salt_drop_requests);

        let client_entity = app.world_mut().spawn_empty().id();
        let client_id = ClientId::Client(client_entity);
        app.world_mut().spawn((
            Owner(OwnerId::Client(client_entity)),
            SaltData { charges: 2 },
        ));

        app.world_mut().write_message(FromClient {
            client_id,
            message: SaltDroppedMessage {
                pos: [f32::NAN, 1.0, 0.0, 0.0],
            },
        });
        app.world_mut().write_message(FromClient {
            client_id,
            message: SaltDroppedMessage {
                pos: [1.0, 2.0, 0.0, 0.0],
            },
        });
        app.update();

        let pile_count = app
            .world_mut()
            .query::<&SaltPile>()
            .iter(app.world())
            .count();
        assert_eq!(pile_count, 1);
    }

    #[test]
    fn handle_salt_drop_stays_lenient_for_missing_salt_high_ping_race() {
        let mut app = App::new();
        app.add_message::<FromClient<SaltDroppedMessage>>();
        app.add_systems(Update, handle_salt_drop_requests);

        let client_entity = app.world_mut().spawn_empty().id();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_entity),
            message: SaltDroppedMessage {
                pos: [3.0, 4.0, 0.0, 0.0],
            },
        });
        app.update();

        let pile_count = app
            .world_mut()
            .query::<&SaltPile>()
            .iter(app.world())
            .count();
        assert_eq!(pile_count, 1);
    }
}
