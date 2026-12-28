use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_replicon::prelude::{
    Channel, ClientId, ClientMessageAppExt, FromClient, SendMode, ServerMessageAppExt, ToClients,
};
use unreplicon_core::components::LobbyInfo;
use unreplicon_core::identity::generate_deterministic_name;
use unreplicon_core::ownership::OwnerId;
use unreplicon_core::resources::{AuthorityRole, ClientUuidMap};
use unsquadradio_core::{
    ClientRadioMessage, RadioCallout, RecentSquadRadioLog, ServerRadioBroadcast,
    sanitize_radio_text,
};

const RADIO_CLIENT_COOLDOWN_SECS: f64 = 0.75;

/// Resolves the authoritative broadcast text for a radio message.
/// Structured callouts are always formatted canonically on the server so clients cannot spoof text.
fn resolve_radio_broadcast_text(
    callout: Option<RadioCallout>,
    room: Option<&str>,
    raw_text: &str,
) -> String {
    match callout {
        Some(c) => sanitize_radio_text(&c.format_message(room)),
        None => sanitize_radio_text(raw_text),
    }
}

fn check_client_rate_limit(
    last_sent: &mut HashMap<ClientId, f64>,
    client_id: ClientId,
    now_secs: f64,
    cooldown_secs: f64,
) -> bool {
    if let Some(&prev) = last_sent.get(&client_id)
        && now_secs - prev < cooldown_secs
    {
        return false;
    }
    last_sent.insert(client_id, now_secs);
    true
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_client_message::<ClientRadioMessage>(Channel::Ordered);
    app.add_server_message::<ServerRadioBroadcast>(Channel::Ordered);
    app.init_resource::<RecentSquadRadioLog>();

    app.add_systems(
        Update,
        relay_client_radio_messages.run_if(resource_exists::<AuthorityRole>),
    );
}

fn relay_client_radio_messages(
    mut reader: MessageReader<FromClient<ClientRadioMessage>>,
    mut writer: MessageWriter<ToClients<ServerRadioBroadcast>>,
    uuid_map: Res<ClientUuidMap>,
    q_lobby: Query<&LobbyInfo>,
    time: Res<Time>,
    mut last_sent: Local<HashMap<ClientId, f64>>,
) {
    let lobby = q_lobby.iter().next();
    let now_secs = time.elapsed_secs_f64();

    for msg in reader.read() {
        let ClientId::Client(client_entity) = msg.client_id else {
            continue;
        };
        if !check_client_rate_limit(
            &mut last_sent,
            msg.client_id,
            now_secs,
            RADIO_CLIENT_COOLDOWN_SECS,
        ) {
            continue;
        }
        let owner_id = OwnerId::Client(client_entity);
        let Some(sender_uuid) = uuid_map.0.get(&owner_id).copied() else {
            warn!(
                "relay_client_radio_messages: missing UUID mapping for {:?}",
                msg.client_id
            );
            continue;
        };

        let (sender_name, sender_tint) = lobby
            .and_then(|l| l.players.iter().find(|p| p.player_uuid == sender_uuid))
            .map(|player| {
                let name = player
                    .nickname
                    .as_deref()
                    .map(sanitize_radio_text)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| generate_deterministic_name(sender_uuid));
                (name, player.tint_color_index)
            })
            .unwrap_or_else(|| (generate_deterministic_name(sender_uuid), 0));

        let room = msg
            .message
            .room
            .as_deref()
            .map(sanitize_radio_text)
            .filter(|s| !s.is_empty());

        let text = resolve_radio_broadcast_text(
            msg.message.callout,
            room.as_deref(),
            &msg.message.text,
        );
        if text.is_empty() {
            continue;
        }

        writer.write(ToClients {
            mode: SendMode::Broadcast,
            message: ServerRadioBroadcast {
                sender_uuid,
                sender_name,
                sender_tint,
                callout: msg.message.callout,
                room,
                text,
            },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_callout_ignores_spoofed_client_text() {
        let canonical = resolve_radio_broadcast_text(
            Some(RadioCallout::HuntTakeCover),
            Some("Kitchen"),
            "FAKE SPOOFED MESSAGE",
        );
        assert_eq!(
            canonical,
            sanitize_radio_text(&RadioCallout::HuntTakeCover.format_message(Some("Kitchen")))
        );
        assert!(!canonical.contains("FAKE"));

        let free_text = resolve_radio_broadcast_text(None, None, "checking basement");
        assert_eq!(free_text, "checking basement");
    }

    #[test]
    fn radio_rate_limit_blocks_rapid_repeats_per_client() {
        let mut last = HashMap::default();
        let c1 = ClientId::Client(Entity::from_bits(1));
        let c2 = ClientId::Client(Entity::from_bits(2));

        assert!(check_client_rate_limit(&mut last, c1, 10.0, 0.75));
        assert!(!check_client_rate_limit(&mut last, c1, 10.2, 0.75));
        assert!(check_client_rate_limit(&mut last, c2, 10.2, 0.75));
        assert!(check_client_rate_limit(&mut last, c1, 10.8, 0.75));
    }
}
