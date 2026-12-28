use bevy::prelude::*;
use bevy_replicon::prelude::{
    Channel, ClientId, ClientMessageAppExt, FromClient, Replicated, SendMode, ServerMessageAppExt,
    ToClients,
};
use unbehavior_core::behavior::Behavior;
use unbehavior_core::components::FloorItemCollidable;
use uncommon_app_core::random_seed;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::{HeldObject, PlayerGear};
use ungear_core::difficulty_ext::DifficultyGearExt;
use ungear_core::messages::{
    ExportPlayerGearMessage, PlayerGearAudioMessage, TruckLoadoutAction, TruckLoadoutMessage,
};
use ungear_core::resources::spawner::{GearHydrated, GearMarker, GearSpawnerRegistry};
use ungear_core::types::gear::equipment::{EquipmentPosition, Hand};
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::events::RequestCraftRepellent;
use unmission_core::types::SimulationState;
use unplayer_core::components::{PlayerDisconnected, PlayerSprite};
use unreplicon_core::components::{NetworkEntityReady, SimulationAuthorized};
use unreplicon_core::events::{PlayerNetworkDisconnected, PlayerNetworkReconnected};
use unreplicon_core::messages::{RequestDrop, RequestGrab};
use unreplicon_core::network_id::NetworkId;
use unreplicon_core::ownership::{LocallyOwned, Owner, OwnerId};
use unreplicon_core::resources::{AuthorityRole, LocalPlayerRole};
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;

fn from_owner_id(owner_id: OwnerId) -> ClientId {
    match owner_id {
        OwnerId::Client(e) => ClientId::Client(e),
    }
}

fn to_owner_id(client_id: ClientId) -> OwnerId {
    match client_id {
        ClientId::Client(e) => OwnerId::Client(e),
        ClientId::Server => unreachable!("Two-World topology has no ClientId::Server players"),
    }
}

fn gear_snapshot(gear: &PlayerGear) -> String {
    format!(
        "left={:?} right={:?} inv={:?} held={:?}",
        gear.left_hand, gear.right_hand, gear.inventory, gear.held_item
    )
}

fn emit_player_gear_audio(
    sound_file: &str,
    volume: f32,
    position: Position,
    client_id: ClientId,
    has_local_player: bool,
    local_audio: &mut MessageWriter<PlayerGearAudioMessage>,
    remote_audio: &mut MessageWriter<ToClients<PlayerGearAudioMessage>>,
) {
    let message = PlayerGearAudioMessage {
        sound_file: sound_file.to_string(),
        volume,
        position,
    };

    if client_id == ClientId::Server && has_local_player {
        local_audio.write(message.clone());
    }

    remote_audio.write(ToClients {
        mode: SendMode::Broadcast,
        message,
    });
}

fn send_export_player_gear(
    q_local: Query<(&PlayerGear, Has<InTruck>), (With<LocallyOwned>, With<PlayerSprite>)>,
    mut writer: MessageWriter<ExportPlayerGearMessage>,
    mut last_export_snapshot: Local<Option<String>>,
    mut export_suppressed: Local<bool>,
) {
    for (gear, in_truck) in q_local.iter() {
        if in_truck {
            if !*export_suppressed {
                info!(
                    "PLAYER_GEAR_EXPORT_CLIENT: suppressing export while local player is in truck"
                );
                *export_suppressed = true;
            }
            continue;
        }

        if *export_suppressed {
            info!("PLAYER_GEAR_EXPORT_CLIENT: resuming export after leaving truck");
            *export_suppressed = false;
        }

        let snapshot = gear_snapshot(gear);
        if last_export_snapshot.as_ref() != Some(&snapshot) {
            info!(
                "PLAYER_GEAR_EXPORT_CLIENT: exporting locally owned gear state {}",
                snapshot
            );
            *last_export_snapshot = Some(snapshot);

            writer.write(ExportPlayerGearMessage {
                left_hand: gear.left_hand,
                right_hand: gear.right_hand,
                inventory: gear.inventory.clone(),
                held_item: gear.held_item.clone(),
            });
        }
    }
}

fn handle_export_player_gear_state(
    mut reader: MessageReader<FromClient<ExportPlayerGearMessage>>,
    mut q_players: Query<(&Owner, &mut PlayerGear, Has<InTruck>), Without<LocallyOwned>>,
    q_equip_pos: Query<&EquipmentPosition>,
) {
    for msg in reader.read() {
        let mut found_player = false;
        for (owner, mut gear, in_truck) in q_players.iter_mut() {
            if from_owner_id(owner.0) == msg.client_id {
                found_player = true;
                if in_truck {
                    info!(
                        "PLAYER_GEAR_EXPORT_SERVER: ignoring client {:?} export while authoritative player is in truck",
                        msg.client_id
                    );
                    break;
                }
                let is_deployed = |e: Entity| {
                    q_equip_pos
                        .get(e)
                        .is_ok_and(|ep| matches!(ep, EquipmentPosition::Deployed))
                };
                let before_snapshot = gear_snapshot(&gear);
                gear.left_hand = msg.message.left_hand.filter(|&e| !is_deployed(e));
                gear.right_hand = msg.message.right_hand.filter(|&e| !is_deployed(e));
                gear.inventory = msg
                    .message
                    .inventory
                    .iter()
                    .copied()
                    .filter(|&e| !is_deployed(e))
                    .collect();
                gear.held_item = msg.message.held_item.clone();
                let after_snapshot = gear_snapshot(&gear);
                if before_snapshot != after_snapshot {
                    info!(
                        "PLAYER_GEAR_EXPORT_SERVER: applied client {:?} export; before={} after={}",
                        msg.client_id, before_snapshot, after_snapshot
                    );
                }
                break;
            }
        }
        if !found_player {
            warn!(
                "PLAYER_GEAR_EXPORT_SERVER: no PlayerGear found for client {:?}; export dropped",
                msg.client_id
            );
        }
    }
}

fn handle_request_grab(
    mut reader: MessageReader<FromClient<RequestGrab>>,
    mut commands: Commands,
    q_items: Query<
        (Entity, Option<&Owner>, Has<GearKind>, Has<Behavior>),
        With<FloorItemCollidable>,
    >,
    mut q_players: Query<(&Owner, &mut PlayerGear, &Position)>,
    local_player: Option<Res<LocalPlayerRole>>,
    mut local_audio: MessageWriter<PlayerGearAudioMessage>,
    mut remote_audio: MessageWriter<ToClients<PlayerGearAudioMessage>>,
) {
    for msg in reader.read() {
        let client_id = msg.client_id;
        let item_entity = msg.message.entity;

        let Ok((entity, old_owner, is_gear, is_furniture)) = q_items.get(item_entity) else {
            warn!(
                "handle_request_grab: requested entity {:?} is not a valid floor item for client {:?}",
                item_entity, client_id
            );
            continue;
        };

        // Find the PlayerGear component belonging to the client who sent the request.
        let Some((_owner, mut player_gear, player_pos)) = q_players
            .iter_mut()
            .find(|(o, _, _)| from_owner_id(o.0) == client_id)
        else {
            warn!(
                "handle_request_grab: could not find PlayerGear for client {:?}",
                client_id
            );
            continue;
        };

        if is_gear
            && player_gear.left_hand.is_some()
            && player_gear.right_hand.is_some()
            && player_gear.inventory.len() >= 2
        {
            warn!(
                "handle_request_grab: gear {:?} grab failed; all slots full for {:?}",
                entity, client_id
            );
            continue;
        }

        if is_furniture && player_gear.held_item.is_some() {
            warn!(
                "handle_request_grab: furniture {:?} grab failed; held_item occupied for {:?}",
                entity, client_id
            );
            continue;
        }

        // Revoke simulation authority from the old driver if different from the new grabber.
        if let Some(old_owner) = old_owner {
            let old_client_id = from_owner_id(old_owner.0);
            if old_client_id != client_id && old_client_id == ClientId::Server {
                commands.entity(entity).remove::<LocallyOwned>();
            }
        }

        let owner_id = to_owner_id(client_id);
        commands
            .entity(entity)
            .insert((Owner(owner_id), SimulationAuthorized));
        commands.entity(entity).remove::<FloorItemCollidable>();
        commands.entity(entity).remove::<DeployedGear>();

        if is_gear {
            if player_gear.left_hand.is_none() {
                player_gear.left_hand = Some(entity);
            } else if player_gear.right_hand.is_none() {
                player_gear.right_hand = Some(entity);
            } else {
                player_gear.inventory.push(entity);
            }
        }

        if is_furniture {
            player_gear.held_item = Some(HeldObject { entity });
        }

        emit_player_gear_audio(
            "sounds/item-pickup-whoosh.ogg",
            1.0,
            *player_pos,
            client_id,
            local_player.is_some(),
            &mut local_audio,
            &mut remote_audio,
        );
    }
}

fn handle_request_drop(
    mut reader: MessageReader<FromClient<RequestDrop>>,
    mut commands: Commands,
    q_items: Query<(Entity, &Owner, Has<GearKind>, Has<Behavior>)>,
    mut q_players: Query<(&Owner, &mut PlayerGear, &Position)>,
    local_player: Option<Res<LocalPlayerRole>>,
    mut local_audio: MessageWriter<PlayerGearAudioMessage>,
    mut remote_audio: MessageWriter<ToClients<PlayerGearAudioMessage>>,
) {
    for msg in reader.read() {
        let client_id = msg.client_id;
        let item_entity = msg.message.entity;

        let Ok((entity, owner, is_gear, is_furniture)) = q_items.get(item_entity) else {
            warn!(
                "handle_request_drop: requested entity {:?} is not a valid owned item for client {:?}",
                item_entity, client_id
            );
            continue;
        };

        if from_owner_id(owner.0) != client_id {
            warn!(
                "handle_request_drop: client {:?} tried to drop entity {:?} owned by {:?}",
                client_id,
                entity,
                from_owner_id(owner.0)
            );
            continue;
        }

        // Ensure the item is removed from the dropping player's PlayerGear component on the server side.
        let Some((_owner, mut player_gear, player_pos)) = q_players
            .iter_mut()
            .find(|(o, _, _)| from_owner_id(o.0) == client_id)
        else {
            warn!(
                "handle_request_drop: could not find PlayerGear for client {:?}",
                client_id
            );
            continue;
        };

        if player_gear.left_hand == Some(entity) {
            player_gear.left_hand = None;
        } else if player_gear.right_hand == Some(entity) {
            player_gear.right_hand = None;
        } else if let Some(pos) = player_gear.inventory.iter().position(|&e| e == entity) {
            player_gear.inventory.remove(pos);
        } else if player_gear.held_item.as_ref().map(|h| h.entity) == Some(entity) {
            player_gear.held_item = None;
        } else {
            warn!(
                "handle_request_drop: entity {:?} was not present in PlayerGear for client {:?}",
                entity, client_id
            );
            continue;
        }

        // Owner is intentionally retained — the dropping player remains the Designated Driver
        // and continues simulating the gear's internal state while it is on the floor.
        commands.entity(entity).insert(FloorItemCollidable);
        commands.entity(entity).insert(Position {
            x: msg.message.position[0],
            y: msg.message.position[1],
            z: msg.message.position[2],
            ..Default::default()
        });

        if is_gear {
            commands.entity(entity).insert(DeployedGear {
                direction: Direction {
                    dx: msg.message.direction[0],
                    dy: msg.message.direction[1],
                    dz: msg.message.direction[2],
                },
            });
            commands.entity(entity).insert(EquipmentPosition::Deployed);
        }

        if is_furniture {
            // Furniture visuals are preserved while carried; no extra components needed.
            commands.entity(entity).insert(Direction {
                dx: msg.message.direction[0],
                dy: msg.message.direction[1],
                dz: msg.message.direction[2],
            });
        }

        emit_player_gear_audio(
            "sounds/item-drop-clunk.ogg",
            1.0,
            *player_pos,
            client_id,
            local_player.is_some(),
            &mut local_audio,
            &mut remote_audio,
        );
    }
}

fn handle_truck_loadout_message(
    mut reader: MessageReader<FromClient<TruckLoadoutMessage>>,
    mut q_players: Query<(Entity, &Owner, &mut PlayerGear)>,
    gear_registry: Res<GearSpawnerRegistry>,
    _q_gearkind: Query<&GearKind>,
    mut commands: Commands,
    mut ev_craft_req: MessageWriter<RequestCraftRepellent>,
) {
    for msg in reader.read() {
        let sender_id = msg.client_id;
        trace!(
            "TRUCK_NET: Received action {:?} from client {:?}",
            msg.message.action, sender_id
        );

        let Some((player_entity, owner, mut p_gear)) =
            q_players.iter_mut().find_map(|(entity, owner, gear)| {
                if from_owner_id(owner.0) == sender_id {
                    Some((entity, owner, gear))
                } else {
                    None
                }
            })
        else {
            warn!(
                "TRUCK_NET_FAIL: Could not find PlayerGear component for client {:?}",
                sender_id
            );
            continue;
        };

        trace!(
            "TRUCK_NET_STATE_BEFORE: client {:?} left={:?} right={:?} inv={:?}",
            sender_id, p_gear.left_hand, p_gear.right_hand, p_gear.inventory
        );

        match msg.message.action {
            TruckLoadoutAction::AddGear(kind) => {
                let has_space = p_gear.left_hand.is_none()
                    || p_gear.right_hand.is_none()
                    || p_gear.inventory.len() < 2;
                if !has_space {
                    warn!(
                        "TRUCK_NET_FAIL: Client {:?} AddGear but inventory is full on server!",
                        sender_id
                    );
                    continue;
                }
                let entity = gear_registry.spawn(&mut commands, kind);
                let rng_val = random_seed::heavy_rng_seed();
                let net_id = NetworkId(rng_val.max(1000));

                commands.entity(entity).insert((
                    Replicated,
                    Owner(owner.0),
                    net_id,
                    SimulationAuthorized,
                ));

                if p_gear.left_hand.is_none() {
                    p_gear.left_hand = Some(entity);
                } else if p_gear.right_hand.is_none() {
                    p_gear.right_hand = Some(entity);
                } else {
                    p_gear.inventory.push(entity);
                }
                trace!(
                    "TRUCK_NET: Spawned {:?} and added to PlayerGear for {:?}",
                    entity, sender_id
                );
                trace!(
                    "TRUCK_NET_STATE_AFTER: client {:?} left={:?} right={:?} inv={:?}",
                    sender_id, p_gear.left_hand, p_gear.right_hand, p_gear.inventory
                );
            }
            TruckLoadoutAction::CraftRepellent(ghost_type) => {
                trace!(
                    "TRUCK_NET: Translating CraftRepellent intent to RequestCraftRepellent event"
                );
                ev_craft_req.write(RequestCraftRepellent {
                    ghost_type,
                    player_entity,
                });
            }
            TruckLoadoutAction::ClearHand(hand) => {
                let entity = match hand {
                    Hand::Left => p_gear.left_hand.take(),
                    Hand::Right => p_gear.right_hand.take(),
                };
                if let Some(e) = entity {
                    trace!("TRUCK_NET: Despawning entity {:?} from hand {:?}", e, hand);
                    commands.entity(e).despawn();
                    trace!(
                        "TRUCK_NET_STATE_AFTER: client {:?} left={:?} right={:?} inv={:?}",
                        sender_id, p_gear.left_hand, p_gear.right_hand, p_gear.inventory
                    );
                } else {
                    warn!(
                        "TRUCK_NET_FAIL: Client {:?} requested ClearHand({:?}) but server's PlayerGear slot was ALREADY EMPTY!",
                        sender_id, hand
                    );
                    warn!(
                        "TRUCK_NET_STATE: Server thinks gear is -> left: {:?}, right: {:?}, inv: {:?}",
                        p_gear.left_hand, p_gear.right_hand, p_gear.inventory
                    );
                }
            }
            TruckLoadoutAction::ClearInventorySlot(idx) => {
                if idx < p_gear.inventory.len() {
                    let e = p_gear.inventory.remove(idx);
                    trace!(
                        "TRUCK_NET: Despawning entity {:?} from inventory slot {}",
                        e, idx
                    );
                    commands.entity(e).despawn();
                    trace!(
                        "TRUCK_NET_STATE_AFTER: client {:?} left={:?} right={:?} inv={:?}",
                        sender_id, p_gear.left_hand, p_gear.right_hand, p_gear.inventory
                    );
                } else {
                    warn!(
                        "TRUCK_NET_FAIL: Client {:?} requested ClearInventorySlot({}), but server's inventory length is {}",
                        sender_id,
                        idx,
                        p_gear.inventory.len()
                    );
                }
            }
        }
    }
}

fn orphan_catcher(
    mut reader: MessageReader<PlayerNetworkDisconnected>,
    q_all_players: Query<(&PlayerSprite, &Owner)>,
    q_eligible_survivors: Query<
        (&PlayerSprite, &Owner),
        (With<NetworkEntityReady>, Without<PlayerDisconnected>),
    >,
    mut q_gear: Query<(Entity, &mut Owner), Without<PlayerSprite>>,
    mut commands: Commands,
) {
    for msg in reader.read() {
        // Identify the disconnected player's OwnerId (may already have PlayerDisconnected,
        // so we search all players to reliably find their OwnerId).
        let Some(disconnected_owner) = q_all_players
            .iter()
            .find(|(sprite, _)| sprite.id == msg.player_uuid)
            .map(|(_, owner)| owner.0)
        else {
            warn!(
                "orphan_catcher: no player entity found for UUID {}",
                msg.player_uuid
            );
            continue;
        };

        // Find a surviving, ready, connected player to inherit simulation authority.
        let Some(survivor_owner) = q_eligible_survivors
            .iter()
            .find(|(sprite, _)| sprite.id != msg.player_uuid)
            .map(|(_, owner)| owner.0)
        else {
            warn!(
                "orphan_catcher: no surviving player for orphaned gear of UUID {}",
                msg.player_uuid
            );
            continue;
        };

        let survivor_client_id = from_owner_id(survivor_owner);

        // Reassign all gear (inventory or deployed) owned by the disconnected player.
        for (entity, mut owner) in q_gear.iter_mut() {
            if owner.0 != disconnected_owner {
                continue;
            }
            owner.0 = survivor_owner;
            commands.entity(entity).insert(SimulationAuthorized);
            if survivor_client_id == ClientId::Server {
                commands.entity(entity).insert(LocallyOwned);
            }
            info!(
                "orphan_catcher: reassigned entity {:?} from {:?} to {:?}",
                entity, disconnected_owner, survivor_owner
            );
        }
    }
}

fn reconcile_gear_on_reconnect(
    mut reader: MessageReader<PlayerNetworkReconnected>,
    q_players: Query<(Entity, &PlayerSprite, &PlayerGear)>,
    mut commands: Commands,
) {
    for msg in reader.read() {
        let Some((player_entity, _sprite, gear)) = q_players
            .iter()
            .find(|(_, sprite, _)| sprite.id == msg.player_uuid)
        else {
            warn!(
                "reconcile_gear_on_reconnect: no player found for UUID {}",
                msg.player_uuid
            );
            continue;
        };

        // Update owner on the parent player entity and remove OwnershipSentMarker so the server resends it.
        // Also clear LocallyOwned on non-server ownership so PeerHost stops simulating orphaned gear
        // locally and resumes accepting ExportClientComponent<*> from the reconnected client.
        let mut player_cmd = commands.entity(player_entity);
        player_cmd
            .insert(Owner(msg.new_owner_id))
            .remove::<unreplicon_core::components::OwnershipSentMarker>()
            .remove::<LocallyOwned>();

        for gear_entity in gear
            .left_hand
            .into_iter()
            .chain(gear.right_hand)
            .chain(gear.inventory.iter().copied())
        {
            commands
                .entity(gear_entity)
                .insert(Owner(msg.new_owner_id))
                .remove::<LocallyOwned>();
        }
    }
}

fn hydrate_gear_system(
    mut commands: Commands,
    gear_registry: Res<GearSpawnerRegistry>,
    q_added: Query<(Entity, &GearKind), (With<GearMarker>, Without<GearHydrated>)>,
) {
    for (entity, kind) in q_added.iter() {
        gear_registry.hydrate(&mut commands, entity, *kind);
        commands.entity(entity).insert(GearHydrated);
        info!(
            "hydrate_gear_system: hydrated gear entity {:?} kind={:?}",
            entity, kind
        );
    }
}

/// Authority: spawns gear entities and inserts PlayerGear for any player entity that is
/// missing it. Reacts to PlayerSprite entities added by the network layer (setup_mission_players
/// and spawn_late_joining_players). Uses PlayerSprite.network_id and Owner already on the
/// player entity so no LobbyInfo lookup is required.
pub(crate) fn hydrate_player_gear(
    mut commands: Commands,
    q_new: Query<(Entity, &PlayerSprite, Option<&LocallyOwned>, &Owner), Without<PlayerGear>>,
    difficulty: Res<CurrentDifficulty>,
    gear_registry: Res<GearSpawnerRegistry>,
) {
    for (entity, player_sprite, locally_owned, owner) in q_new.iter() {
        let gear_owner_id = owner.0;
        let mut gear_id_counter = (player_sprite.network_id.0 % 1_000_000) * 1000;

        let player_gear_loadout = difficulty.0.player_gear();
        let mut player_gear = PlayerGear::default();
        let mut gear_entities = Vec::new();

        if player_gear_loadout.left_hand.is_some() {
            let gear_entity = gear_registry.spawn(&mut commands, player_gear_loadout.left_hand);
            player_gear.left_hand = Some(gear_entity);
            gear_entities.push(gear_entity);
            commands.entity(gear_entity).insert((
                NetworkId(gear_id_counter),
                Replicated,
                Owner(gear_owner_id),
                SimulationAuthorized,
            ));
            gear_id_counter += 1;
        }
        if player_gear_loadout.right_hand.is_some() {
            let gear_entity = gear_registry.spawn(&mut commands, player_gear_loadout.right_hand);
            player_gear.right_hand = Some(gear_entity);
            gear_entities.push(gear_entity);
            commands.entity(gear_entity).insert((
                NetworkId(gear_id_counter),
                Replicated,
                Owner(gear_owner_id),
                SimulationAuthorized,
            ));
            gear_id_counter += 1;
        }
        for kind in &player_gear_loadout.inventory {
            if kind.is_some() {
                let gear_entity = gear_registry.spawn(&mut commands, *kind);
                player_gear.inventory.push(gear_entity);
                gear_entities.push(gear_entity);
                commands.entity(gear_entity).insert((
                    NetworkId(gear_id_counter),
                    Replicated,
                    Owner(gear_owner_id),
                    SimulationAuthorized,
                ));
                gear_id_counter += 1;
            }
        }

        commands.entity(entity).insert(player_gear);

        // Fulfill the readiness contract: signal to the network layer that this
        // entity is safe to hand over to the client.
        commands
            .entity(entity)
            .insert(unreplicon_core::components::NetworkEntityReady);

        // Propagate LocallyOwned to gear if the player entity is locally owned.
        if locally_owned.is_some() {
            for &gear_entity in &gear_entities {
                commands.entity(gear_entity).insert(LocallyOwned);
            }
        }

        info!(
            "hydrate_player_gear: spawned {} gear entities for player {:?} (owner={:?})",
            gear_entities.len(),
            entity,
            gear_owner_id
        );
    }
}

/// Authority-owned teardown for gear entities.
pub(crate) fn despawn_gear_on_teardown(
    mut commands: Commands,
    q_gear: Query<Entity, With<GearMarker>>,
) {
    for entity in q_gear.iter() {
        commands.entity(entity).despawn();
    }
}

fn propagate_gear_ownership(
    mut commands: Commands,
    player_q: Query<(&PlayerGear, &LocallyOwned)>,
    gear_q: Query<Entity, (With<GearMarker>, Without<LocallyOwned>)>,
) {
    for (player_gear, _locally_owned) in player_q.iter() {
        let gear_entities = player_gear
            .left_hand
            .into_iter()
            .chain(player_gear.right_hand)
            .chain(player_gear.inventory.iter().copied());

        for gear_entity in gear_entities {
            if gear_q.get(gear_entity).is_ok() {
                commands.entity(gear_entity).insert(LocallyOwned);
                info!(
                    "propagate_gear_ownership: Added LocallyOwned to gear entity {:?}",
                    gear_entity
                );
            }
        }
    }
}

fn cleanup_gear_ownership(
    mut commands: Commands,
    mut removed: RemovedComponents<LocallyOwned>,
    player_q: Query<&PlayerGear>,
    gear_q: Query<Entity, (With<GearMarker>, With<LocallyOwned>)>,
) {
    for player_entity in removed.read() {
        if let Ok(player_gear) = player_q.get(player_entity) {
            let gear_entities = player_gear
                .left_hand
                .into_iter()
                .chain(player_gear.right_hand)
                .chain(player_gear.inventory.iter().copied());

            for gear_entity in gear_entities {
                if gear_q.get(gear_entity).is_ok() {
                    commands.entity(gear_entity).remove::<LocallyOwned>();
                    debug!(
                        "cleanup_gear_ownership: Removed LocallyOwned from gear entity {:?}",
                        gear_entity
                    );
                }
            }
        }
    }
}

/// Client: when PlayerGear changes on a locally-owned entity, update EquipmentPosition
/// for each held/stowed gear item to reflect current slot assignments.
/// This replaces the former ServerSyncPlayerGearMessage forced-overwrite mechanism.
fn reconcile_gear_equipment_positions(
    q_gear: Query<&PlayerGear, (With<LocallyOwned>, Changed<PlayerGear>)>,
    mut commands: Commands,
) {
    for gear in q_gear.iter() {
        if let Some(e) = gear.left_hand {
            commands
                .entity(e)
                .insert(EquipmentPosition::Hand(Hand::Left));
        }
        if let Some(e) = gear.right_hand {
            commands
                .entity(e)
                .insert(EquipmentPosition::Hand(Hand::Right));
        }
        for &e in &gear.inventory {
            commands.entity(e).insert(EquipmentPosition::Stowed);
        }
    }
}

/// Client: keep `EquipmentPosition::Deployed` in sync with replicated `DeployedGear`
/// so hydrated remote-dropped floor tools simulate with the correct deployment state.
fn sync_deployed_equipment_position(
    mut commands: Commands,
    q_deployed: Query<(Entity, Option<&EquipmentPosition>), (With<DeployedGear>, With<GearHydrated>)>,
    mut removed_deployed: RemovedComponents<DeployedGear>,
    q_local_gear: Query<&PlayerGear, With<LocallyOwned>>,
) {
    for (entity, ep) in q_deployed.iter() {
        if ep != Some(&EquipmentPosition::Deployed) {
            commands.entity(entity).insert(EquipmentPosition::Deployed);
        }
    }

    for entity in removed_deployed.read() {
        let in_local_hands = q_local_gear.iter().any(|pg| {
            pg.left_hand == Some(entity)
                || pg.right_hand == Some(entity)
                || pg.inventory.contains(&entity)
        });
        if !in_local_hands
            && let Ok(mut ec) = commands.get_entity(entity)
        {
            ec.insert(EquipmentPosition::Stowed);
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_client_message::<TruckLoadoutMessage>(Channel::Ordered);
    app.add_server_message::<PlayerGearAudioMessage>(Channel::Ordered);
    app.add_mapped_client_message::<RequestGrab>(Channel::Ordered);
    app.add_mapped_client_message::<RequestDrop>(Channel::Ordered);
    app.add_mapped_client_message::<ExportPlayerGearMessage>(Channel::Ordered);
    app.add_systems(
        Update,
        send_export_player_gear
            .run_if(in_state(UIContextState::InGame))
            .run_if(resource_exists::<LocalPlayerRole>),
    );
    app.add_systems(
        Update,
        handle_export_player_gear_state
            .run_if(in_state(UIContextState::InGame))
            .run_if(resource_exists::<AuthorityRole>),
    );
    app.add_systems(
        Update,
        (handle_request_grab, handle_request_drop).run_if(resource_exists::<AuthorityRole>),
    );
    app.add_systems(
        Update,
        (reconcile_gear_on_reconnect, orphan_catcher)
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(SimulationState::Ready)),
    );
    app.add_systems(
        Update,
        hydrate_gear_system
            .run_if(resource_exists::<LocalPlayerRole>)
            .run_if(in_state(UIContextState::InGame)),
    );
    app.add_systems(
        Update,
        hydrate_player_gear
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(UIContextState::InGame)),
    );
    app.add_systems(
        Update,
        handle_truck_loadout_message
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(SimulationState::Ready)),
    );
    app.add_systems(
        Update,
        (propagate_gear_ownership, cleanup_gear_ownership)
            .run_if(in_state(UIContextState::InGame))
            .run_if(resource_exists::<LocalPlayerRole>),
    );
    app.add_systems(
        Update,
        (
            reconcile_gear_equipment_positions,
            sync_deployed_equipment_position,
        )
            .run_if(in_state(UIContextState::InGame))
            .run_if(resource_exists::<LocalPlayerRole>),
    );
    app.add_systems(
        OnEnter(SimulationState::TearingDown),
        despawn_gear_on_teardown.run_if(resource_exists::<AuthorityRole>),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_gear_on_reconnect_clears_locally_owned_for_client() {
        let mut app = App::new();
        app.add_message::<PlayerNetworkReconnected>();
        app.add_systems(Update, reconcile_gear_on_reconnect);

        let old_client = app.world_mut().spawn_empty().id();
        let old_owner = OwnerId::Client(old_client);
        let left_gear = app.world_mut().spawn((Owner(old_owner), LocallyOwned)).id();
        let right_gear = app.world_mut().spawn((Owner(old_owner), LocallyOwned)).id();
        let inv_gear = app.world_mut().spawn((Owner(old_owner), LocallyOwned)).id();

        let sprite = PlayerSprite::new(Default::default(), NetworkId(1));
        let player_uuid = sprite.id;
        let player_entity = app
            .world_mut()
            .spawn((
                sprite,
                PlayerGear {
                    left_hand: Some(left_gear),
                    right_hand: Some(right_gear),
                    inventory: vec![inv_gear],
                    ..default()
                },
                Owner(old_owner),
                LocallyOwned,
                unreplicon_core::components::OwnershipSentMarker,
            ))
            .id();

        let client_entity = app.world_mut().spawn_empty().id();
        let new_owner = OwnerId::Client(client_entity);
        app.world_mut().write_message(PlayerNetworkReconnected {
            player_uuid,
            new_owner_id: new_owner,
        });
        app.update();

        for entity in [player_entity, left_gear, right_gear, inv_gear] {
            assert_eq!(
                app.world().get::<Owner>(entity).map(|o| o.0),
                Some(new_owner)
            );
            assert!(app.world().get::<LocallyOwned>(entity).is_none());
        }
        assert!(
            app.world()
                .get::<unreplicon_core::components::OwnershipSentMarker>(player_entity)
                .is_none()
        );
    }
}
