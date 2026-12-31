use crate::state::{HubState, ProcManSession};
use futures::{SinkExt, StreamExt};
use std::net::SocketAddr;
use tokio::net::{TcpListener, TcpStream};
use tokio_util::codec::{Framed, LinesCodec};
use tracing::{error, info, warn};
use unhub_client::protocol::ProcManMessage;

pub(crate) async fn run_procman_listener(state: HubState, addr: SocketAddr) -> anyhow::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    info!("ProcMan listener running on {}", addr);

    loop {
        let (stream, peer_addr) = listener.accept().await?;
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_procman_connection(state, stream, peer_addr).await {
                error!(
                    "Error handling ProcMan connection from {}: {}",
                    peer_addr, e
                );
            }
        });
    }
}

async fn handle_procman_connection(
    state: HubState,
    stream: TcpStream,
    peer_addr: SocketAddr,
) -> anyhow::Result<()> {
    let mut framed = Framed::new(stream, LinesCodec::new_with_max_length(65536));

    // 1. Handshake
    let line = framed
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("Connection closed"))??;
    let hello = serde_json::from_str::<ProcManMessage>(&line)?;

    let (uuid, public_addr, library, rooms, ticket_hmac_secret) = match hello {
        ProcManMessage::ProcManHello {
            uuid,
            public_addr,
            library,
            rooms,
            ticket_hmac_secret,
            ..
        } => (uuid, public_addr, library, rooms, ticket_hmac_secret),
        _ => return Err(anyhow::anyhow!("Expected ProcManHello")),
    };

    // Validate UUID
    {
        let config = state.config.read().await;
        if !config.allowed_procman_uuids.contains(&uuid) {
            warn!("ProcMan {} rejected (not in allow-list)", uuid);
            let msg = ProcManMessage::AuthRejected {
                reason: "UUID not in allow-list".to_string(),
            };
            let _ = framed.send(serde_json::to_string(&msg)?).await;
            return Err(anyhow::anyhow!("ProcMan {} not allowed", uuid));
        }
    }

    info!("ProcMan {} connected from {}", uuid, peer_addr);

    // Keep the original hostname for the client
    let public_hostname = public_addr.clone();

    // Resolve the public_addr hostname to all IPs once at handshake time so
    // that clients always receive raw IP:port addresses. IPv4 addresses are sorted first.
    let public_addrs: Vec<String> =
        match tokio::net::lookup_host(format!("{}:0", public_addr)).await {
            Ok(addrs) => {
                let mut ipv4: Vec<String> = Vec::new();
                let mut ipv6: Vec<String> = Vec::new();
                for sa in addrs {
                    let ip = sa.ip().to_string();
                    if sa.is_ipv4() {
                        ipv4.push(ip);
                    } else {
                        ipv6.push(ip);
                    }
                }
                let all: Vec<String> = ipv4.into_iter().chain(ipv6).collect();
                if all.is_empty() {
                    warn!(
                        "ProcMan {}: DNS lookup for '{}' returned no addresses; using as-is",
                        uuid, public_addr
                    );
                    vec![public_addr]
                } else {
                    info!("ProcMan {}: resolved '{}' → {:?}", uuid, public_addr, all);
                    all
                }
            }
            Err(e) => {
                warn!(
                    "ProcMan {}: failed to resolve public_addr '{}': {}; using as-is",
                    uuid, public_addr, e
                );
                vec![public_addr]
            }
        };

    // Accept ProcMan
    let accept = ProcManMessage::ProcManAccepted {
        hub_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    framed.send(serde_json::to_string(&accept)?).await?;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    // Register ProcMan
    state.procmans.insert(
        uuid,
        ProcManSession {
            tx,
            library,
            public_hostname,
            public_addrs,
            last_heartbeat: std::time::Instant::now(),
            ticket_hmac_secret,
        },
    );

    // Register existing rooms
    for room in rooms {
        state.rooms.insert(room.code.clone(), room);
    }

    // Main loop
    loop {
        tokio::select! {
            Some(msg) = rx.recv() => {
                let line = serde_json::to_string(&msg)?;
                framed.send(line).await?;
            }
            result = framed.next() => {
                match result {
                    Some(Ok(line)) => {
                        let msg = serde_json::from_str::<ProcManMessage>(&line)?;
                        handle_message(&state, uuid, msg).await?;
                    }
                    Some(Err(e)) => return Err(e.into()),
                    None => break,
                }
            }
        }
    }

    // Cleanup
    info!("ProcMan {} disconnected", uuid);
    state.procmans.remove(&uuid);

    let mut rooms_to_remove = Vec::new();
    for entry in state.rooms.iter() {
        if entry.value().server_id == uuid {
            rooms_to_remove.push(entry.key().clone());
        }
    }

    for room_code in rooms_to_remove {
        state.remove_room(&room_code);
    }

    let pending_to_fail: Vec<String> = state
        .pending_creations
        .iter()
        .filter(|entry| entry.value().server_id == uuid)
        .map(|entry| entry.key().clone())
        .collect();
    for room_code in pending_to_fail {
        if let Some((_, pending)) = state.pending_creations.remove(&room_code) {
            let _ = pending
                .tx
                .send(Err("Process manager disconnected".to_string()));
        }
        state.remove_room(&room_code);
    }

    Ok(())
}

pub(crate) async fn handle_message(
    state: &HubState,
    uuid: uuid::Uuid,
    msg: ProcManMessage,
) -> anyhow::Result<()> {
    if let Some(mut pm) = state.procmans.get_mut(&uuid) {
        pm.last_heartbeat = std::time::Instant::now();
    }
    match msg {
        ProcManMessage::Heartbeat { library, rooms } => {
            if let Some(mut pm) = state.procmans.get_mut(&uuid) {
                pm.library = library;
            }
            let reported_codes: std::collections::HashSet<&str> =
                rooms.iter().map(|r| r.code.as_str()).collect();
            let stale_codes: Vec<String> = state
                .rooms
                .iter()
                .filter(|entry| {
                    entry.value().server_id == uuid
                        && !reported_codes.contains(entry.key().as_str())
                })
                .map(|entry| entry.key().clone())
                .collect();
            for code in stale_codes {
                warn!(
                    "Heartbeat from ProcMan {}: removing stale room {}",
                    uuid, code
                );
                state.remove_room(&code);
            }
            for room in rooms {
                state.rooms.insert(room.code.clone(), room);
            }
        }
        ProcManMessage::RoomReady { room } => {
            if let Some((_, pending)) = state.pending_creations.remove(&room.code) {
                let room_code = room.code.clone();
                state.rooms.insert(room_code.clone(), room.clone());
                if pending.tx.send(Ok(room)).is_err() {
                    warn!(
                        "RoomReady for room {} arrived as create_room waiter dropped; removing room",
                        room_code
                    );
                    state.remove_room(&room_code);
                }
            } else {
                warn!(
                    "Ignoring late RoomReady for room {} from ProcMan {} (no pending create_room request)",
                    room.code, uuid
                );
            }
        }
        ProcManMessage::CreateRoomFailed { room_code, reason } => {
            error!(
                "ProcMan {} failed to create room {}: {}",
                uuid, room_code, reason
            );
            state.remove_room(&room_code);
            if let Some((_, pending)) = state.pending_creations.remove(&room_code) {
                let _ = pending.tx.send(Err(reason));
            }
        }
        ProcManMessage::PlayerJoined {
            room_code,
            player_uuid,
            ..
        } => {
            if let Some(mut room) = state.rooms.get_mut(&room_code) {
                room.player_count += 1;
            }
            state.player_to_room.insert(player_uuid, room_code);
        }
        ProcManMessage::PlayerLeft {
            room_code,
            player_uuid,
            ..
        } => {
            if let Some(mut room) = state.rooms.get_mut(&room_code) {
                room.player_count = room.player_count.saturating_sub(1);
            }
            state.player_to_room.remove(&player_uuid);
        }
        ProcManMessage::RoomStateChanged {
            room_code,
            new_state,
            metadata,
            ..
        } => {
            if let Some(mut room) = state.rooms.get_mut(&room_code) {
                room.state = new_state;
                room.metadata = metadata;
            }
        }
        ProcManMessage::RoomClosed { room_code, .. } => {
            state.remove_room(&room_code);
        }
        _ => warn!("Unhandled message from ProcMan {}: {:?}", uuid, msg),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{PendingRoomCreation, tests::test_config};
    use std::net::{IpAddr, Ipv4Addr};
    use unhub_client::protocol::{RoomMetadata, RoomState, RoomSummary};
    use uuid::Uuid;

    fn sample_room(code: &str, server_id: Uuid) -> RoomSummary {
        RoomSummary {
            code: code.to_string(),
            port: 12000,
            game_version: "0.4.0-dev".to_string(),
            secret: "sec".to_string(),
            state: RoomState::Lobby,
            player_count: 0,
            metadata: RoomMetadata {
                map: String::new(),
                difficulty: String::new(),
            },
            server_id,
            cert_hash: None,
        }
    }

    #[tokio::test]
    async fn create_room_failed_notifies_waiter_and_cleans_up() {
        let state = HubState::new(test_config());
        let pm_id = Uuid::new_v4();
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        state.rooms_by_ip.insert(ip, vec!["FAIL1".to_string()]);
        state.room_to_ip.insert("FAIL1".to_string(), ip);

        let (tx, rx) = tokio::sync::oneshot::channel();
        state.pending_creations.insert(
            "FAIL1".to_string(),
            PendingRoomCreation {
                server_id: pm_id,
                tx,
            },
        );

        handle_message(
            &state,
            pm_id,
            ProcManMessage::CreateRoomFailed {
                room_code: "FAIL1".to_string(),
                reason: "No capacity available".to_string(),
            },
        )
        .await
        .expect("handle_message should succeed");

        let res = rx.await.expect("oneshot should receive failure");
        assert_eq!(res.unwrap_err(), "No capacity available");
        assert!(!state.rooms.contains_key("FAIL1"));
        assert!(!state.room_to_ip.contains_key("FAIL1"));
        assert!(!state.rooms_by_ip.contains_key(&ip));
        assert!(!state.pending_creations.contains_key("FAIL1"));
    }

    #[tokio::test]
    async fn late_room_ready_without_pending_entry_is_ignored() {
        let state = HubState::new(test_config());
        let pm_id = Uuid::new_v4();
        let room = sample_room("LATE1", pm_id);

        handle_message(&state, pm_id, ProcManMessage::RoomReady { room })
            .await
            .expect("handle_message should succeed");

        assert!(
            !state.rooms.contains_key("LATE1"),
            "late RoomReady after timeout/cleanup must not populate state.rooms"
        );
    }

    #[tokio::test]
    async fn room_ready_for_pending_creation_inserts_and_resolves() {
        let state = HubState::new(test_config());
        let pm_id = Uuid::new_v4();
        let (tx, rx) = tokio::sync::oneshot::channel();
        state.pending_creations.insert(
            "GOOD1".to_string(),
            PendingRoomCreation {
                server_id: pm_id,
                tx,
            },
        );

        let room = sample_room("GOOD1", pm_id);
        handle_message(&state, pm_id, ProcManMessage::RoomReady { room })
            .await
            .expect("handle_message should succeed");

        let received = rx
            .await
            .expect("oneshot should receive room")
            .expect("room creation should succeed");
        assert_eq!(received.code, "GOOD1");
        assert!(state.rooms.contains_key("GOOD1"));
        assert!(!state.pending_creations.contains_key("GOOD1"));
    }
}
