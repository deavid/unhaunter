use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_replicon::prelude::{
    AppRuleExt, Channel, ClientId, ClientMessageAppExt, FromClient, Replicated, SendMode,
    ServerMessageAppExt, ToClients,
};
use unbehavior_core::behavior::Behavior;
use unbehavior_core::components::FloorItemCollidable;
use unboard_core::resources::board_topology::BoardCollisionField;
use uncommon_app_core::random_seed;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::catalog::{
    DevFreeAgencyGear, GearReturnDisposition, GearReturnSample, MissionGearOutcome,
    PersistentGearOwner, evaluate_gear_return,
};
use ungear_core::components::core::{Battery, DockedInVan, InitialVanManifest};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::{HeldObject, PlayerGear};
use ungear_core::difficulty_ext::DifficultyGearExt;
use ungear_core::drop_placement::find_drop_position;
use ungear_core::messages::{
    BackpackSwapTarget, BeltAction, PlayerGearAudioMessage, RemoteCamAction, RequestBackpackSwap,
    RequestBeltAction, RequestDropOverflow, RequestRemoteCamControl, RequestRummageAudio,
    TruckLoadoutAction, TruckLoadoutMessage,
};
use ungear_core::resources::spawner::{GearHydrated, GearMarker, GearSpawnerRegistry};
use ungear_core::types::gear::equipment::{EquipmentPosition, Hand};
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::flashlight::{Flashlight, FlashlightStatus};
use ungearitems_core::components::quartz::QuartzStoneData;
use ungearitems_core::components::redtorch::RedTorch;
use ungearitems_core::components::repellentflask::RepellentFlask;
use ungearitems_core::components::sage::SageBundleData;
use ungearitems_core::components::salt::SaltData;
use ungearitems_core::components::uvtorch::UVTorch;
use ungearitems_core::events::RequestCraftRepellent;
use uninteraction_core::interaction::Toggleable;
use unmission_core::types::{SimulationState, SimulationTeardownSet};
use unnoise_core::weather::VanPowerState;
use unplayer_core::components::{
    PlayerDisconnected, PlayerInactive, PlayerLeftMission, PlayerSpectating, PlayerSprite,
};
use unreplicon_core::components::{
    LobbyInfo, LockedVanManifest, NetworkEntityReady, SimulationAuthorized,
};
use unreplicon_core::events::{PlayerNetworkDisconnected, PlayerNetworkReconnected};
use unreplicon_core::messages::{
    MissionExposedGearReport, MissionGearSettlement, RequestDrop, RequestGrab,
};
use unreplicon_core::network_id::NetworkId;
use unreplicon_core::ownership::{LocallyOwned, Owner, OwnerId};
use unreplicon_core::resources::{AuthorityRole, LocalPlayerRole};
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;
use uuid::Uuid;

/// Authority-only guard ensuring `MissionGearSettlement` is emitted at most once per `mission_id`.
#[derive(Resource, Debug, Default)]
pub(crate) struct LastSettledMissionId(pub Option<Uuid>);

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

fn is_tile_player_free(board_collision: &BoardCollisionField, pos: &Position) -> bool {
    let bpos = pos.to_board_position();
    board_collision
        .0
        .get(bpos.ndidx())
        .is_some_and(|c| c.player_free)
}

fn collect_floor_item_positions(
    q_floor_items: &Query<(Entity, &Position), (With<FloorItemCollidable>, Without<PlayerSprite>)>,
    exclude: Option<Entity>,
) -> Vec<Position> {
    q_floor_items
        .iter()
        .filter(|(e, _)| Some(*e) != exclude)
        .map(|(_, p)| *p)
        .collect()
}

fn deploy_gear_entity_to_floor(
    commands: &mut Commands,
    entity: Entity,
    pos: Position,
    dir: Direction,
) {
    if let Ok(mut ec) = commands.get_entity(entity) {
        ec.insert((
            FloorItemCollidable,
            pos,
            DeployedGear { direction: dir },
            EquipmentPosition::Deployed,
        ));
    }
}

/// Automatic Van wall battery charging rate (`0% -> 100%` in `50s`).
pub(crate) const VAN_BATTERY_CHARGE_RATE_PER_SEC: f32 = 0.020;

/// Per-mission finite Van gear stock rule (Spec 13 §2.2).
pub(crate) fn van_stock_count(kind: GearKind, player_count: u32) -> u32 {
    let players = player_count.max(1);
    match kind {
        GearKind::None => 0,
        GearKind::Flashlight => 2.max(players + 1),
        GearKind::Videocam | GearKind::MotionSensor => 2.max(players.div_ceil(2)),
        GearKind::Thermometer | GearKind::EMFMeter => {
            if players >= 2 {
                2.max(players.div_ceil(2))
            } else {
                1
            }
        }
        GearKind::GeigerCounter
        | GearKind::Recorder
        | GearKind::SpiritBox
        | GearKind::UVTorch
        | GearKind::RedTorch => 1.max(players.div_ceil(2)),
        GearKind::Salt | GearKind::SageBundle | GearKind::QuartzStone => 2.max(players),
        GearKind::Compass | GearKind::EStaticMeter | GearKind::IonMeter => 1,
        _ => 1,
    }
}

fn force_item_inactive_in_backpack(commands: &mut Commands, entity: Entity) {
    commands.queue(move |world: &mut World| {
        let Ok(mut em) = world.get_entity_mut(entity) else {
            return;
        };
        if let Some(mut toggle) = em.get_mut::<Toggleable>() {
            toggle.is_on = false;
        }
        if let Some(mut fl) = em.get_mut::<Flashlight>() {
            fl.status = FlashlightStatus::Off;
        }
        if let Some(mut uv) = em.get_mut::<UVTorch>() {
            uv.enabled = false;
        }
        if let Some(mut rt) = em.get_mut::<RedTorch>() {
            rt.enabled = false;
        }
        if let Some(mut bat) = em.get_mut::<Battery>() {
            bat.drain_rate = 0.0;
        }
        if let Some(mut flask) = em.get_mut::<RepellentFlask>() {
            flask.active = false;
        }
        em.insert(EquipmentPosition::Backpacked);
    });
}

fn force_item_docked_in_van(commands: &mut Commands, entity: Entity) {
    if let Ok(mut ec) = commands.get_entity(entity) {
        ec.remove::<Owner>()
            .remove::<LocallyOwned>()
            .remove::<DeployedGear>()
            .remove::<FloorItemCollidable>()
            .remove::<Sprite>()
            .insert((DockedInVan, EquipmentPosition::InVan, SimulationAuthorized));
    }
    commands.queue(move |world: &mut World| {
        let Ok(mut em) = world.get_entity_mut(entity) else {
            return;
        };
        if let Some(mut toggle) = em.get_mut::<Toggleable>() {
            toggle.is_on = false;
        }
        if let Some(mut fl) = em.get_mut::<Flashlight>() {
            fl.status = FlashlightStatus::Off;
        }
        if let Some(mut uv) = em.get_mut::<UVTorch>() {
            uv.enabled = false;
        }
        if let Some(mut rt) = em.get_mut::<RedTorch>() {
            rt.enabled = false;
        }
        if let Some(mut bat) = em.get_mut::<Battery>() {
            bat.drain_rate = 0.0;
        }
        em.insert((DockedInVan, EquipmentPosition::InVan));
    });
}

fn docked_item_priority(
    battery: Option<&Battery>,
    salt: Option<&SaltData>,
    quartz: Option<&QuartzStoneData>,
    sage: Option<&SageBundleData>,
) -> f32 {
    if let Some(b) = battery {
        return b.level;
    }
    if let Some(s) = salt {
        return s.charges as f32 / 4.0;
    }
    if let Some(q) = quartz {
        return 4_u8.saturating_sub(q.cracks) as f32 / 4.0;
    }
    if let Some(sg) = sage {
        return if sg.consumed { 0.0 } else { 1.0 };
    }
    1.0
}

/// Generous reach-distance sanity threshold (tiles). Far above the normal `1.0` pickup
/// reach so high-ping movement lag never triggers false warnings.
const MAX_INTERACT_REACH_SANITY: f32 = 12.0;

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_request_grab(
    mut reader: MessageReader<FromClient<RequestGrab>>,
    mut commands: Commands,
    q_items: Query<
        (
            Entity,
            Option<&Owner>,
            Option<&GearKind>,
            Has<Behavior>,
            Option<&Position>,
        ),
        With<FloorItemCollidable>,
    >,
    q_floor_positions: Query<
        (Entity, &Position),
        (With<FloorItemCollidable>, Without<PlayerSprite>),
    >,
    board_collision: Res<BoardCollisionField>,
    mut q_light_state: Query<(
        &GearKind,
        Option<&mut Toggleable>,
        Option<&mut Flashlight>,
        Option<&mut UVTorch>,
        Option<&mut RedTorch>,
    )>,
    mut q_players: Query<(
        &Owner,
        &mut PlayerGear,
        &Position,
        Option<&Direction>,
        Has<PlayerSpectating>,
    )>,
    local_player: Option<Res<LocalPlayerRole>>,
    mut local_audio: MessageWriter<PlayerGearAudioMessage>,
    mut remote_audio: MessageWriter<ToClients<PlayerGearAudioMessage>>,
) {
    for msg in reader.read() {
        let client_id = msg.client_id;
        let item_entity = msg.message.entity;

        let Ok((entity, old_owner, gear_kind, is_furniture, item_pos)) = q_items.get(item_entity)
        else {
            warn!(
                "handle_request_grab: requested entity {:?} is not a valid floor item for client {:?}",
                item_entity, client_id
            );
            continue;
        };

        let Some((_owner, mut player_gear, player_pos, player_dir, is_spectating)) = q_players
            .iter_mut()
            .find(|(o, _, _, _, _)| from_owner_id(o.0) == client_id)
        else {
            warn!(
                "handle_request_grab: could not find PlayerGear for client {:?}",
                client_id
            );
            continue;
        };

        if is_spectating {
            warn!(
                "handle_request_grab: rejected grab of {:?} from spectating client {:?}",
                entity, client_id
            );
            continue;
        }

        if let Some(item_pos) = item_pos {
            let dist = player_pos.distance(item_pos);
            if !dist.is_finite() || dist > MAX_INTERACT_REACH_SANITY {
                warn!(
                    "handle_request_grab: suspicious reach distance {:.2} for {:?} from client {:?} (lenient accept)",
                    dist, entity, client_id
                );
            }
        }

        let is_gear = gear_kind.is_some();
        if is_furniture && !is_gear && player_gear.held_item.is_some() {
            warn!(
                "handle_request_grab: furniture {:?} grab failed; held_item occupied for {:?}",
                entity, client_id
            );
            continue;
        }

        // If grabbing gear with a full belt and an overflow item in hand, reserve a valid
        // `< 1.0` drop spot (excluding the item being grabbed) before mutating any state.
        let overflow_drop_pos = if is_gear
            && player_gear.is_belt_full()
            && player_gear.overflow_entity().is_some()
        {
            let floor_positions = collect_floor_item_positions(&q_floor_positions, Some(entity));
            let Some(drop_pos) = find_drop_position(
                player_pos,
                |p| is_tile_player_free(&board_collision, p),
                &floor_positions,
            ) else {
                warn!(
                    "handle_request_grab: denied grab of {:?} for {:?}; no valid <1.0 drop spot for overflow item",
                    entity, client_id
                );
                continue;
            };
            Some(drop_pos)
        } else {
            None
        };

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

        if let Some(kind) = gear_kind {
            if let Some(displaced_overflow) = player_gear.place_grabbed_gear(entity) {
                let dir = player_dir.copied().unwrap_or_default();
                let drop_pos = overflow_drop_pos.unwrap_or(*player_pos);
                deploy_gear_entity_to_floor(&mut commands, displaced_overflow, drop_pos, dir);
            }
            if kind.is_light_emitter() {
                let grabbed_is_on = q_light_state
                    .get(entity)
                    .map(|(_, t, fl, uv, rt)| {
                        t.is_some_and(|t| t.is_on)
                            || fl.is_some_and(|f| f.status != FlashlightStatus::Off)
                            || uv.is_some_and(|u| u.enabled)
                            || rt.is_some_and(|r| r.enabled)
                    })
                    .unwrap_or(false);
                if grabbed_is_on {
                    let carried_others: Vec<Entity> = player_gear
                        .belt
                        .iter()
                        .copied()
                        .flatten()
                        .chain(player_gear.overflow_entity())
                        .filter(|&e| e != entity)
                        .collect();
                    for other in carried_others {
                        if let Ok((other_kind, t, fl, uv, rt)) = q_light_state.get_mut(other)
                            && other_kind.is_light_emitter()
                        {
                            if let Some(mut t) = t {
                                t.is_on = false;
                            }
                            if let Some(mut f) = fl {
                                f.status = FlashlightStatus::Off;
                            }
                            if let Some(mut u) = uv {
                                u.enabled = false;
                            }
                            if let Some(mut r) = rt {
                                r.enabled = false;
                            }
                        }
                    }
                }
            }
        } else if is_furniture {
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

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_request_drop(
    mut reader: MessageReader<FromClient<RequestDrop>>,
    mut commands: Commands,
    q_items: Query<(Entity, &Owner, Has<GearKind>, Has<Behavior>)>,
    q_floor_positions: Query<
        (Entity, &Position),
        (With<FloorItemCollidable>, Without<PlayerSprite>),
    >,
    board_collision: Res<BoardCollisionField>,
    mut q_players: Query<(&Owner, &mut PlayerGear, &Position, Has<PlayerSpectating>)>,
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

        let Some((_owner, mut player_gear, player_pos, is_spectating)) = q_players
            .iter_mut()
            .find(|(o, _, _, _)| from_owner_id(o.0) == client_id)
        else {
            continue;
        };

        if is_spectating {
            warn!(
                "handle_request_drop: rejected drop of {:?} from spectating client {:?}",
                entity, client_id
            );
            continue;
        }

        let requested_pos = Position {
            x: msg.message.position[0],
            y: msg.message.position[1],
            z: msg.message.position[2],
            ..Default::default()
        };
        if !requested_pos.x.is_finite()
            || !requested_pos.y.is_finite()
            || !requested_pos.z.is_finite()
        {
            warn!(
                "handle_request_drop: rejected non-finite drop position {:?} for {:?} from client {:?}",
                msg.message.position, entity, client_id
            );
            continue;
        }
        let dist = player_pos.distance(&requested_pos);
        if !dist.is_finite() || dist > MAX_INTERACT_REACH_SANITY {
            warn!(
                "handle_request_drop: suspicious drop distance {:.2} for {:?} from client {:?} (lenient accept)",
                dist, entity, client_id
            );
        }
        let floor_positions = collect_floor_item_positions(&q_floor_positions, None);
        let Some(drop_pos) = find_drop_position(
            &requested_pos,
            |p| is_tile_player_free(&board_collision, p),
            &floor_positions,
        ) else {
            warn!(
                "handle_request_drop: denied drop of {:?} for {:?}; no valid <1.0 drop spot",
                entity, client_id
            );
            continue;
        };

        let drop_dir = Direction {
            dx: msg.message.direction[0],
            dy: msg.message.direction[1],
            dz: msg.message.direction[2],
        };
        if !drop_dir.dx.is_finite() || !drop_dir.dy.is_finite() || !drop_dir.dz.is_finite() {
            warn!(
                "handle_request_drop: rejected non-finite drop direction {:?} for {:?} from client {:?}",
                msg.message.direction, entity, client_id
            );
            continue;
        }

        if !player_gear.remove_entity(entity) {
            warn!(
                "handle_request_drop: entity {:?} was not present in PlayerGear for client {:?}",
                entity, client_id
            );
            continue;
        }

        if is_gear {
            deploy_gear_entity_to_floor(&mut commands, entity, drop_pos, drop_dir);
        } else if is_furniture {
            commands
                .entity(entity)
                .insert((FloorItemCollidable, drop_pos, drop_dir));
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

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_request_belt_action(
    mut reader: MessageReader<FromClient<RequestBeltAction>>,
    mut commands: Commands,
    q_floor_positions: Query<
        (Entity, &Position),
        (With<FloorItemCollidable>, Without<PlayerSprite>),
    >,
    board_collision: Res<BoardCollisionField>,
    mut q_players: Query<(
        &Owner,
        &mut PlayerGear,
        &Position,
        Option<&Direction>,
        Has<PlayerSpectating>,
    )>,
    local_player: Option<Res<LocalPlayerRole>>,
    mut local_audio: MessageWriter<PlayerGearAudioMessage>,
    mut remote_audio: MessageWriter<ToClients<PlayerGearAudioMessage>>,
) {
    for msg in reader.read() {
        let client_id = msg.client_id;
        let slot = msg.message.slot as usize;
        if slot >= ungear_core::components::playergear::BELT_SLOT_COUNT {
            continue;
        }
        let Some((_owner, mut p_gear, player_pos, player_dir, is_spectating)) = q_players
            .iter_mut()
            .find(|(o, _, _, _, _)| from_owner_id(o.0) == client_id)
        else {
            continue;
        };
        if is_spectating {
            warn!(
                "handle_request_belt_action: rejected belt action from spectating client {:?}",
                client_id
            );
            continue;
        }

        let Some(entity) = p_gear.belt[slot] else {
            // Clip OVF item straight into an empty belt slot on DrawOrToggle.
            if matches!(msg.message.action, BeltAction::DrawOrToggle)
                && p_gear.clip_overflow_to_belt(slot).is_some()
            {
                continue;
            }
            continue;
        };

        match msg.message.action {
            BeltAction::DrawOrToggle => {
                // If an overflow item is currently held, reserve a valid `< 1.0` drop spot
                // before switching belt slots so the player never loses OVF.
                let overflow_drop_pos = if p_gear.overflow_entity().is_some() {
                    let floor_positions = collect_floor_item_positions(&q_floor_positions, None);
                    let Some(drop_pos) = find_drop_position(
                        player_pos,
                        |p| is_tile_player_free(&board_collision, p),
                        &floor_positions,
                    ) else {
                        warn!(
                            "handle_request_belt_action: denied DrawOrToggle slot {slot} for {:?}; no valid <1.0 drop spot for overflow item",
                            client_id
                        );
                        continue;
                    };
                    Some(drop_pos)
                } else {
                    None
                };

                let (_equipped, displaced_overflow) = p_gear.draw_belt_slot(slot);
                if let Some(overflow_ent) = displaced_overflow {
                    let dir = player_dir.copied().unwrap_or_default();
                    let drop_pos = overflow_drop_pos.unwrap_or(*player_pos);
                    deploy_gear_entity_to_floor(&mut commands, overflow_ent, drop_pos, dir);
                    emit_player_gear_audio(
                        "sounds/item-drop-clunk.ogg",
                        0.9,
                        drop_pos,
                        client_id,
                        local_player.is_some(),
                        &mut local_audio,
                        &mut remote_audio,
                    );
                }
            }
            BeltAction::Drop {
                position,
                direction,
            } => {
                if position.iter().any(|v| !v.is_finite())
                    || direction.iter().any(|v| !v.is_finite())
                {
                    warn!(
                        "handle_request_belt_action: rejected non-finite drop pos/dir from client {:?}",
                        client_id
                    );
                    continue;
                }
                let requested_pos = Position {
                    x: position[0],
                    y: position[1],
                    z: position[2],
                    ..Default::default()
                };
                let dist = player_pos.distance(&requested_pos);
                if !dist.is_finite() || dist > MAX_INTERACT_REACH_SANITY {
                    warn!(
                        "handle_request_belt_action: suspicious drop distance {:.2} from client {:?} (lenient accept)",
                        dist, client_id
                    );
                }
                let floor_positions = collect_floor_item_positions(&q_floor_positions, None);
                let Some(drop_pos) = find_drop_position(
                    &requested_pos,
                    |p| is_tile_player_free(&board_collision, p),
                    &floor_positions,
                ) else {
                    warn!(
                        "handle_request_belt_action: denied Drop slot {slot} for {:?}; no valid <1.0 drop spot",
                        client_id
                    );
                    continue;
                };
                if !p_gear.remove_entity(entity) {
                    continue;
                }
                let drop_dir = Direction {
                    dx: direction[0],
                    dy: direction[1],
                    dz: direction[2],
                };
                deploy_gear_entity_to_floor(&mut commands, entity, drop_pos, drop_dir);
                emit_player_gear_audio(
                    "sounds/item-drop-clunk.ogg",
                    1.0,
                    drop_pos,
                    client_id,
                    local_player.is_some(),
                    &mut local_audio,
                    &mut remote_audio,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_request_drop_overflow(
    mut reader: MessageReader<FromClient<RequestDropOverflow>>,
    mut commands: Commands,
    q_floor_positions: Query<
        (Entity, &Position),
        (With<FloorItemCollidable>, Without<PlayerSprite>),
    >,
    board_collision: Res<BoardCollisionField>,
    mut q_players: Query<(&Owner, &mut PlayerGear, &Position, Has<PlayerSpectating>)>,
    local_player: Option<Res<LocalPlayerRole>>,
    mut local_audio: MessageWriter<PlayerGearAudioMessage>,
    mut remote_audio: MessageWriter<ToClients<PlayerGearAudioMessage>>,
) {
    for msg in reader.read() {
        let client_id = msg.client_id;
        let Some((_owner, mut p_gear, player_pos, is_spectating)) = q_players
            .iter_mut()
            .find(|(o, _, _, _)| from_owner_id(o.0) == client_id)
        else {
            continue;
        };
        if is_spectating {
            warn!(
                "handle_request_drop_overflow: rejected overflow drop from spectating client {:?}",
                client_id
            );
            continue;
        }
        let Some(entity) = p_gear.overflow_entity() else {
            continue;
        };
        if msg.message.position.iter().any(|v| !v.is_finite())
            || msg.message.direction.iter().any(|v| !v.is_finite())
        {
            warn!(
                "handle_request_drop_overflow: rejected non-finite drop pos/dir from client {:?}",
                client_id
            );
            continue;
        }
        let requested_pos = Position {
            x: msg.message.position[0],
            y: msg.message.position[1],
            z: msg.message.position[2],
            ..Default::default()
        };
        let dist = player_pos.distance(&requested_pos);
        if !dist.is_finite() || dist > MAX_INTERACT_REACH_SANITY {
            warn!(
                "handle_request_drop_overflow: suspicious drop distance {:.2} from client {:?} (lenient accept)",
                dist, client_id
            );
        }
        let floor_positions = collect_floor_item_positions(&q_floor_positions, None);
        let Some(drop_pos) = find_drop_position(
            &requested_pos,
            |p| is_tile_player_free(&board_collision, p),
            &floor_positions,
        ) else {
            warn!(
                "handle_request_drop_overflow: denied overflow drop for {:?}; no valid <1.0 drop spot",
                client_id
            );
            continue;
        };
        if !p_gear.remove_entity(entity) {
            continue;
        }
        let drop_dir = Direction {
            dx: msg.message.direction[0],
            dy: msg.message.direction[1],
            dz: msg.message.direction[2],
        };
        if !drop_dir.dx.is_finite() || !drop_dir.dy.is_finite() || !drop_dir.dz.is_finite() {
            warn!(
                "handle_request_drop: rejected non-finite drop direction {:?} for {:?} from client {:?}",
                msg.message.direction, entity, client_id
            );
            continue;
        }
        deploy_gear_entity_to_floor(&mut commands, entity, drop_pos, drop_dir);
        emit_player_gear_audio(
            "sounds/item-drop-clunk.ogg",
            1.0,
            drop_pos,
            client_id,
            local_player.is_some(),
            &mut local_audio,
            &mut remote_audio,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_request_backpack_swap(
    mut reader: MessageReader<FromClient<RequestBackpackSwap>>,
    mut commands: Commands,
    mut q_players: Query<(&Owner, &mut PlayerGear, &Position)>,
    local_player: Option<Res<LocalPlayerRole>>,
    mut local_audio: MessageWriter<PlayerGearAudioMessage>,
    mut remote_audio: MessageWriter<ToClients<PlayerGearAudioMessage>>,
) {
    for msg in reader.read() {
        let client_id = msg.client_id;
        let bag_slot = msg.message.backpack_slot as usize;
        let Some((_owner, mut p_gear, player_pos)) = q_players
            .iter_mut()
            .find(|(o, _, _)| from_owner_id(o.0) == client_id)
        else {
            continue;
        };
        p_gear.ensure_backpack_capacity();

        match msg.message.target {
            BackpackSwapTarget::BeltSlot(belt_slot) => {
                if let Some((into_bag, _into_belt)) =
                    p_gear.swap_backpack_and_belt(bag_slot, belt_slot as usize)
                {
                    if let Some(e) = into_bag {
                        force_item_inactive_in_backpack(&mut commands, e);
                    }
                    emit_player_gear_audio(
                        "sounds/item-pickup-whoosh.ogg",
                        0.5,
                        *player_pos,
                        client_id,
                        local_player.is_some(),
                        &mut local_audio,
                        &mut remote_audio,
                    );
                }
            }
            BackpackSwapTarget::Overflow => {
                if let Some(tucked) = p_gear.tuck_overflow_into_backpack(bag_slot) {
                    force_item_inactive_in_backpack(&mut commands, tucked);
                    emit_player_gear_audio(
                        "sounds/item-pickup-whoosh.ogg",
                        0.5,
                        *player_pos,
                        client_id,
                        local_player.is_some(),
                        &mut local_audio,
                        &mut remote_audio,
                    );
                }
            }
        }
    }
}

fn handle_request_rummage_audio(
    mut reader: MessageReader<FromClient<RequestRummageAudio>>,
    q_players: Query<(&Owner, &Position)>,
    local_player: Option<Res<LocalPlayerRole>>,
    mut local_audio: MessageWriter<PlayerGearAudioMessage>,
    mut remote_audio: MessageWriter<ToClients<PlayerGearAudioMessage>>,
) {
    for msg in reader.read() {
        if !msg.message.active {
            continue;
        }
        let client_id = msg.client_id;
        if let Some((_, player_pos)) = q_players
            .iter()
            .find(|(o, _)| from_owner_id(o.0) == client_id)
        {
            emit_player_gear_audio(
                "sounds/item-pickup-whoosh.ogg",
                0.35,
                *player_pos,
                client_id,
                local_player.is_some(),
                &mut local_audio,
                &mut remote_audio,
            );
        }
    }
}

fn spawn_replicated_gear_for_van(
    commands: &mut Commands,
    gear_registry: &GearSpawnerRegistry,
    kind: GearKind,
    owner_uuid: Option<Uuid>,
) -> Entity {
    let entity = gear_registry.spawn(commands, kind);
    let rng_val = random_seed::heavy_rng_seed();
    let net_id = NetworkId(rng_val.max(1000));
    commands.entity(entity).insert((
        Replicated,
        net_id,
        SimulationAuthorized,
        DockedInVan,
        EquipmentPosition::InVan,
        PersistentGearOwner(owner_uuid),
    ));
    force_item_docked_in_van(commands, entity);
    entity
}

#[allow(dead_code)]
fn spawn_replicated_gear_for_player(
    commands: &mut Commands,
    gear_registry: &GearSpawnerRegistry,
    owner: OwnerId,
    kind: GearKind,
) -> Entity {
    let entity = gear_registry.spawn(commands, kind);
    let rng_val = random_seed::heavy_rng_seed();
    let net_id = NetworkId(rng_val.max(1000));
    commands
        .entity(entity)
        .insert((Replicated, Owner(owner), net_id, SimulationAuthorized));
    entity
}

fn return_item_to_van(
    commands: &mut Commands,
    entity: Entity,
    q_repellent: &Query<&RepellentFlask>,
) {
    if let Ok(flask) = q_repellent.get(entity) {
        if flask.qty == 0 && !flask.active {
            commands.entity(entity).despawn();
        } else {
            warn!(
                "return_item_to_van: refusing to dock non-empty RepellentFlask {:?} into Van pool (no Van UI card to retrieve it)",
                entity
            );
        }
        return;
    }
    force_item_docked_in_van(commands, entity);
}

fn is_allowed_truck_gear(kind: GearKind, manifest: &InitialVanManifest) -> bool {
    if kind == GearKind::None {
        return false;
    }
    kind == GearKind::RepellentFlask || manifest.counts.get(&kind).copied().unwrap_or(0) > 0
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn handle_truck_loadout_message(
    mut reader: MessageReader<FromClient<TruckLoadoutMessage>>,
    mut q_players: Query<(
        Entity,
        &Owner,
        Option<&LocallyOwned>,
        &mut PlayerGear,
        Has<untruck_core::components::in_truck::InTruck>,
    )>,
    q_docked: Query<
        (
            Entity,
            &GearKind,
            Option<&Battery>,
            Option<&SaltData>,
            Option<&QuartzStoneData>,
            Option<&SageBundleData>,
        ),
        With<DockedInVan>,
    >,
    q_repellent: Query<&RepellentFlask>,
    manifest: Res<InitialVanManifest>,
    mut commands: Commands,
    mut ev_craft_req: MessageWriter<RequestCraftRepellent>,
) {
    let mut claimed_this_frame: bevy::platform::collections::HashSet<Entity> =
        bevy::platform::collections::HashSet::new();

    let pick_best_docked = |kind: GearKind,
                            claimed: &bevy::platform::collections::HashSet<Entity>|
     -> Option<Entity> {
        q_docked
            .iter()
            .filter(|(e, k, ..)| **k == kind && !claimed.contains(e))
            .max_by(
                |(e_a, _, b_a, s_a, q_a, sg_a), (e_b, _, b_b, s_b, q_b, sg_b)| {
                    let pa = docked_item_priority(*b_a, *s_a, *q_a, *sg_a);
                    let pb = docked_item_priority(*b_b, *s_b, *q_b, *sg_b);
                    pa.total_cmp(&pb).then_with(|| e_b.cmp(e_a))
                },
            )
            .map(|(e, ..)| e)
    };

    for msg in reader.read() {
        let sender_id = msg.client_id;
        let Some((player_entity, owner, player_locally_owned, mut p_gear, in_truck)) = q_players
            .iter_mut()
            .find_map(|(entity, owner, locally_owned, gear, in_truck)| {
                if from_owner_id(owner.0) == sender_id {
                    Some((entity, owner, locally_owned, gear, in_truck))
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
        if !in_truck {
            warn!(
                "TRUCK_NET_WARN: Client {:?} sent {:?} while not marked InTruck (lenient accept for exit race)",
                sender_id, msg.message.action
            );
        }
        let owner_id = owner.0;
        let is_local_player = player_locally_owned.is_some();

        let claim_from_van = |commands: &mut Commands, entity: Entity, placed_in_backpack: bool| {
            let mut ec = commands.entity(entity);
            ec.remove::<DockedInVan>()
                .insert((Owner(owner_id), SimulationAuthorized));
            if is_local_player {
                ec.insert(LocallyOwned);
            }
            if placed_in_backpack {
                force_item_inactive_in_backpack(commands, entity);
            } else {
                ec.insert(EquipmentPosition::Stowed);
            }
        };

        match msg.message.action {
            TruckLoadoutAction::AddGear(kind) => {
                if !is_allowed_truck_gear(kind, &manifest) {
                    warn!(
                        "TRUCK_NET_REJECT: Client {:?} requested disallowed AddGear({:?})",
                        sender_id, kind
                    );
                    continue;
                }
                if p_gear.is_belt_full() && p_gear.is_backpack_full() {
                    warn!(
                        "TRUCK_NET_FAIL: Client {:?} AddGear but belt+backpack are full on server!",
                        sender_id
                    );
                    continue;
                }
                let Some(entity) = pick_best_docked(kind, &claimed_this_frame) else {
                    debug!(
                        "TRUCK_NET_EMPTY: Client {:?} requested {:?} but 0 docked in Van pool",
                        sender_id, kind
                    );
                    continue;
                };
                claimed_this_frame.insert(entity);
                let placed_on_belt = !p_gear.is_belt_full();
                p_gear.add_gear_auto(entity);
                claim_from_van(&mut commands, entity, !placed_on_belt);
            }
            TruckLoadoutAction::AddToBelt { slot, kind } => {
                if !is_allowed_truck_gear(kind, &manifest) {
                    warn!(
                        "TRUCK_NET_REJECT: Client {:?} requested disallowed AddToBelt({slot}, {:?})",
                        sender_id, kind
                    );
                    continue;
                }
                let slot_idx = slot as usize;
                if slot_idx >= ungear_core::components::playergear::BELT_SLOT_COUNT {
                    continue;
                }
                let Some(entity) = pick_best_docked(kind, &claimed_this_frame) else {
                    debug!(
                        "TRUCK_NET_EMPTY: Client {:?} AddToBelt({slot}, {:?}) rejected; 0 docked",
                        sender_id, kind
                    );
                    continue;
                };
                if let Some(existing) = p_gear.belt.get(slot_idx).copied().flatten()
                    && q_repellent.get(existing).is_ok_and(|f| f.qty > 0)
                {
                    debug!(
                        "TRUCK_NET_SKIP: refusing to displace active RepellentFlask {:?} in belt slot {}",
                        existing, slot_idx
                    );
                    continue;
                }
                claimed_this_frame.insert(entity);
                claim_from_van(&mut commands, entity, false);
                if let Some(old) = p_gear.set_belt_slot(slot_idx, Some(entity)) {
                    return_item_to_van(&mut commands, old, &q_repellent);
                }
            }
            TruckLoadoutAction::ClearBeltSlot(slot) => {
                let slot_idx = slot as usize;
                if let Some(existing) = p_gear.belt.get(slot_idx).copied().flatten()
                    && q_repellent.get(existing).is_ok_and(|f| f.qty > 0)
                {
                    continue;
                }
                if let Some(e) = p_gear.clear_belt_slot(slot_idx) {
                    return_item_to_van(&mut commands, e, &q_repellent);
                }
            }
            TruckLoadoutAction::AddToBackpack { slot, kind } => {
                if !is_allowed_truck_gear(kind, &manifest) {
                    warn!(
                        "TRUCK_NET_REJECT: Client {:?} requested disallowed AddToBackpack({slot}, {:?})",
                        sender_id, kind
                    );
                    continue;
                }
                let slot_idx = slot as usize;
                p_gear.ensure_backpack_capacity();
                if slot_idx >= p_gear.backpack.len() {
                    continue;
                }
                if let Some(existing) = p_gear.backpack.get(slot_idx).copied().flatten()
                    && q_repellent.get(existing).is_ok_and(|f| f.qty > 0)
                {
                    continue;
                }
                let Some(entity) = pick_best_docked(kind, &claimed_this_frame) else {
                    debug!(
                        "TRUCK_NET_EMPTY: Client {:?} AddToBackpack({slot}, {:?}) rejected; 0 docked",
                        sender_id, kind
                    );
                    continue;
                };
                claimed_this_frame.insert(entity);
                claim_from_van(&mut commands, entity, true);
                if let Some(old) = p_gear.set_backpack_slot(slot_idx, Some(entity)) {
                    return_item_to_van(&mut commands, old, &q_repellent);
                }
            }
            TruckLoadoutAction::ClearBackpackSlot(slot) => {
                let slot_idx = slot as usize;
                if let Some(existing) = p_gear.backpack.get(slot_idx).copied().flatten()
                    && q_repellent.get(existing).is_ok_and(|f| f.qty > 0)
                {
                    continue;
                }
                if let Some(e) = p_gear.clear_backpack_slot(slot_idx) {
                    return_item_to_van(&mut commands, e, &q_repellent);
                }
            }
            TruckLoadoutAction::ClearInventorySlot(slot) => {
                if let Some(existing) = p_gear.backpack.get(slot).copied().flatten()
                    && q_repellent.get(existing).is_ok_and(|f| f.qty > 0)
                {
                    continue;
                }
                if let Some(e) = p_gear.clear_backpack_slot(slot) {
                    return_item_to_van(&mut commands, e, &q_repellent);
                }
            }
            TruckLoadoutAction::CraftRepellent(ghost_type) => {
                ev_craft_req.write(RequestCraftRepellent {
                    ghost_type,
                    player_entity,
                });
            }
            TruckLoadoutAction::ClearHand(_hand) => {
                if let Some(existing) = p_gear.resolved_active_hand()
                    && q_repellent.get(existing).is_ok_and(|f| f.qty > 0)
                {
                    continue;
                }
                if let Some(e) = p_gear.clear_active_hand() {
                    return_item_to_van(&mut commands, e, &q_repellent);
                }
            }
        }
    }
}

fn orphan_catcher(
    mut reader: MessageReader<PlayerNetworkDisconnected>,
    mut q_all_players: Query<(
        &PlayerSprite,
        &Owner,
        &Position,
        Option<&Direction>,
        &mut PlayerGear,
    )>,
    q_eligible_survivors: Query<
        (&PlayerSprite, &Owner),
        (With<NetworkEntityReady>, Without<PlayerDisconnected>),
    >,
    mut q_gear: Query<(Entity, &mut Owner), Without<PlayerSprite>>,
    mut commands: Commands,
) {
    for msg in reader.read() {
        let Some((disconnected_owner, disc_pos, disc_dir, carried_entities, held_entity)) =
            q_all_players
                .iter_mut()
                .find(|(sprite, ..)| sprite.id == msg.player_uuid)
                .map(|(_, owner, pos, dir, mut gear)| {
                    let carried = gear.all_gear_entities();
                    let held = gear.held_item.take().map(|h| h.entity);
                    let had_items = !carried.is_empty() || held.is_some();
                    if had_items {
                        *gear = PlayerGear::default();
                    }
                    (
                        owner.0,
                        *pos,
                        dir.copied().unwrap_or_default(),
                        carried,
                        held,
                    )
                })
        else {
            warn!(
                "orphan_catcher: no player entity found for UUID {}",
                msg.player_uuid
            );
            continue;
        };

        // Drop carried gear & held furniture to the floor so stock-1 tools are never trapped.
        for gear_ent in carried_entities {
            if let Ok(mut ec) = commands.get_entity(gear_ent) {
                ec.remove::<(Owner, LocallyOwned)>().insert((
                    FloorItemCollidable,
                    disc_pos,
                    disc_dir,
                    DeployedGear {
                        direction: disc_dir,
                    },
                    EquipmentPosition::Deployed,
                    SimulationAuthorized,
                ));
            }
        }
        if let Some(held_ent) = held_entity
            && let Ok(mut ec) = commands.get_entity(held_ent)
        {
            ec.remove::<(Owner, LocallyOwned)>().insert((
                FloorItemCollidable,
                disc_pos,
                disc_dir,
                SimulationAuthorized,
            ));
        }

        let Some(survivor_owner) = q_eligible_survivors
            .iter()
            .find(|(sprite, _)| sprite.id != msg.player_uuid)
            .map(|(_, owner)| owner.0)
        else {
            warn!(
                "orphan_catcher: no surviving player for orphaned gear of UUID {} (dropped to floor)",
                msg.player_uuid
            );
            continue;
        };

        let survivor_client_id = from_owner_id(survivor_owner);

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

        commands
            .entity(player_entity)
            .insert(Owner(msg.new_owner_id))
            .remove::<unreplicon_core::components::OwnershipSentMarker>()
            .remove::<LocallyOwned>();

        for gear_entity in gear.all_gear_entities() {
            commands
                .entity(gear_entity)
                .insert(Owner(msg.new_owner_id))
                .remove::<LocallyOwned>();
        }
        if let Some(held) = &gear.held_item {
            commands
                .entity(held.entity)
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

/// Authority: hydrates the finite per-mission Van gear pool (`DockedInVan`) once per mission
/// strictly from `LockedVanManifest` (or `van_stock_count` fallback ONLY when `DevFreeAgencyGear`
/// is present), then draws each newly joined player's starting gear from that same pool.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hydrate_player_gear(
    mut commands: Commands,
    q_new: Query<(Entity, &PlayerSprite, Option<&LocallyOwned>, &Owner), Without<PlayerGear>>,
    q_all_players: Query<(), With<PlayerSprite>>,
    q_docked: Query<(Entity, &GearKind), With<DockedInVan>>,
    q_locked_manifest: Query<&LockedVanManifest>,
    difficulty: Res<CurrentDifficulty>,
    free_agency_gear: Option<Res<DevFreeAgencyGear>>,
    gear_registry: Res<GearSpawnerRegistry>,
    mut manifest: ResMut<InitialVanManifest>,
) {
    if q_new.is_empty() && manifest.hydrated {
        return;
    }

    let mut available_pool: Vec<(Entity, GearKind)> =
        q_docked.iter().map(|(e, k)| (e, *k)).collect();

    if !manifest.hydrated {
        manifest.counts.clear();
        if free_agency_gear.is_some() {
            let player_count = q_all_players.iter().count().max(1) as u32;
            for kind in difficulty.0.truck_gear() {
                if kind.is_none() {
                    continue;
                }
                let stock = van_stock_count(kind, player_count);
                manifest.counts.insert(kind, stock);
                for _ in 0..stock {
                    let entity =
                        spawn_replicated_gear_for_van(&mut commands, &gear_registry, kind, None);
                    available_pool.push((entity, kind));
                }
            }
            manifest.hydrated = true;
            info!(
                "hydrate_player_gear: hydrated DevFreeAgencyGear VanGearPool for {} player(s), {} total entities",
                player_count,
                available_pool.len()
            );
        } else if let Ok(locked) = q_locked_manifest.single() {
            for entry in &locked.entries {
                if entry.kind.is_none() {
                    continue;
                }
                *manifest.counts.entry(entry.kind).or_insert(0) += 1;
                let entity = spawn_replicated_gear_for_van(
                    &mut commands,
                    &gear_registry,
                    entry.kind,
                    entry.owner_uuid,
                );
                available_pool.push((entity, entry.kind));
            }
            manifest.hydrated = true;
            info!(
                "hydrate_player_gear: hydrated VanGearPool from LockedVanManifest {} ({} total entities)",
                locked.mission_id,
                available_pool.len()
            );
        } else {
            warn!(
                "hydrate_player_gear: missing LockedVanManifest and DevFreeAgencyGear is not set; Van pool remains empty"
            );
            manifest.hydrated = true;
        }
    }

    for (entity, _player_sprite, locally_owned, owner) in q_new.iter() {
        let gear_owner_id = owner.0;

        let loadout = difficulty.0.player_gear();
        let mut player_gear = PlayerGear::default();
        let mut gear_entities = Vec::new();

        let starting_kinds: Vec<GearKind> = std::iter::once(loadout.left_hand)
            .chain(std::iter::once(loadout.right_hand))
            .chain(loadout.inventory.iter().copied())
            .filter(GearKind::is_some)
            .collect();

        for kind in starting_kinds {
            let gear_entity = if let Some(idx) = available_pool.iter().position(|(_, k)| *k == kind)
            {
                let (pooled, _) = available_pool.swap_remove(idx);
                commands
                    .entity(pooled)
                    .remove::<DockedInVan>()
                    .insert((Owner(gear_owner_id), SimulationAuthorized));
                pooled
            } else {
                warn!(
                    "hydrate_player_gear: Van pool exhausted for starting item {:?} on player {:?}",
                    kind, entity
                );
                continue;
            };

            let placed_belt = !player_gear.is_belt_full();
            player_gear.add_gear_auto(gear_entity);
            gear_entities.push(gear_entity);
            if !placed_belt {
                force_item_inactive_in_backpack(&mut commands, gear_entity);
            } else {
                commands
                    .entity(gear_entity)
                    .insert(EquipmentPosition::Stowed);
            }
        }

        player_gear.sync_legacy_mirrors();
        commands.entity(entity).insert(player_gear);
        commands
            .entity(entity)
            .insert(unreplicon_core::components::NetworkEntityReady);

        if locally_owned.is_some() {
            for &gear_entity in &gear_entities {
                commands.entity(gear_entity).insert(LocallyOwned);
            }
        }

        info!(
            "hydrate_player_gear: equipped {} starting gear entities from Van pool for player {:?} (owner={:?})",
            gear_entities.len(),
            entity,
            gear_owner_id
        );
    }
}

/// Authority: evaluates `evaluate_gear_return` for every `GearMarker` entity before teardown
/// despawns them, and emits a per-player `MissionGearSettlement` once per `mission_id`.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn settle_and_emit_mission_gear(
    q_locked_manifest: Query<&LockedVanManifest>,
    q_lobby: Query<&LobbyInfo>,
    q_players: Query<
        (&PlayerSprite, &Owner, Has<PlayerSpectating>),
        (
            Without<PlayerLeftMission>,
            Without<PlayerDisconnected>,
            Without<PlayerInactive>,
        ),
    >,
    q_living_ghosts: Query<
        (),
        (
            With<unghost_core::tags::GhostTag>,
            Without<unghost_core::components::logic::ghost_death::GhostDeathSignal>,
        ),
    >,
    q_gear: Query<
        (
            &GearKind,
            Option<&PersistentGearOwner>,
            Has<DockedInVan>,
            Option<&QuartzStoneData>,
            Option<&SaltData>,
            Option<&SageBundleData>,
        ),
        With<GearMarker>,
    >,
    mut last_settled: ResMut<LastSettledMissionId>,
    mut ev_settlement: MessageWriter<ToClients<MissionGearSettlement>>,
    mut ev_exposed: Option<MessageWriter<ToClients<MissionExposedGearReport>>>,
) {
    let Ok(locked) = q_locked_manifest.single() else {
        return;
    };
    if last_settled.0 == Some(locked.mission_id) {
        return;
    }

    let living_players = q_players
        .iter()
        .filter(|(_, _, is_spectating)| !*is_spectating)
        .count();
    let outcome = if living_players == 0 {
        MissionGearOutcome::Defeat
    } else if !q_living_ghosts.is_empty() {
        MissionGearOutcome::Abort
    } else {
        MissionGearOutcome::Win
    };

    #[derive(Default)]
    struct PlayerCounts {
        returned: HashMap<GearKind, u32>,
        consumed: HashMap<GearKind, u32>,
        lost: HashMap<GearKind, u32>,
        exposed_personal_gear_value: i64,
    }

    let mut per_player: HashMap<Uuid, PlayerCounts> = HashMap::new();
    let mut loaners_used: HashMap<GearKind, u32> = HashMap::new();

    for (kind, persistent_owner, docked_in_van, quartz, salt, sage) in q_gear.iter() {
        if kind.is_none() {
            continue;
        }
        let sample = GearReturnSample {
            kind: *kind,
            docked_in_van,
            quartz_cracks: quartz.map_or(0, |q| q.cracks),
            salt_charges: salt.map_or(4, |s| s.charges),
            sage_active: sage.is_some_and(|s| s.is_active),
            sage_consumed: sage.is_some_and(|s| s.consumed),
        };
        let disposition = evaluate_gear_return(&sample, outcome);
        match persistent_owner.and_then(|o| o.0) {
            None => {
                *loaners_used.entry(*kind).or_insert(0) += 1;
            }
            Some(owner_uuid) => {
                let entry = per_player.entry(owner_uuid).or_default();
                match disposition {
                    GearReturnDisposition::Returned => {
                        *entry.returned.entry(*kind).or_insert(0) += 1;
                        // Spec 25: non-consumed, non-loaner personal gear left outside the Van
                        // accrues exposure value for the itemized recovery/repair claim.
                        if !docked_in_van
                            && let Some(price) = ungear_core::catalog::gear_price(*kind)
                        {
                            entry.exposed_personal_gear_value =
                                entry.exposed_personal_gear_value.saturating_add(price);
                        }
                    }
                    GearReturnDisposition::Consumed => {
                        *entry.consumed.entry(*kind).or_insert(0) += 1;
                    }
                    GearReturnDisposition::Lost => {
                        *entry.lost.entry(*kind).or_insert(0) += 1;
                    }
                }
            }
        }
    }

    let total_lost_all: u32 = per_player
        .values()
        .map(|c| c.lost.values().copied().sum::<u32>())
        .sum();
    let mut loaners_vec: Vec<(GearKind, u32)> = loaners_used.into_iter().collect();
    loaners_vec.sort_by_key(|(kind, _)| format!("{kind:?}"));

    // Build recipient list from LobbyInfo sockets (falling back to live player entities).
    let mut recipients: HashMap<Uuid, ClientId> = HashMap::new();
    for lobby in q_lobby.iter() {
        for p in &lobby.players {
            if let Some(socket) = p.current_socket {
                recipients.insert(p.player_uuid, from_owner_id(socket));
            }
        }
    }
    for (sprite, owner, _) in q_players.iter() {
        recipients
            .entry(sprite.id)
            .or_insert_with(|| from_owner_id(owner.0));
    }

    for (uuid, client_id) in recipients {
        let counts = per_player.remove(&uuid).unwrap_or_default();
        let my_lost: u32 = counts.lost.values().copied().sum();
        let other_players_lost_count = total_lost_all.saturating_sub(my_lost);

        ev_settlement.write(ToClients {
            mode: SendMode::Direct(client_id),
            message: MissionGearSettlement {
                mission_id: locked.mission_id,
                outcome,
                returned: counts.returned.into_iter().collect(),
                consumed: counts.consumed.into_iter().collect(),
                lost: counts.lost.into_iter().collect(),
                loaners_used: loaners_vec.clone(),
                other_players_lost_count,
            },
        });
        if let Some(ref mut writer) = ev_exposed {
            writer.write(ToClients {
                mode: SendMode::Direct(client_id),
                message: MissionExposedGearReport {
                    mission_id: locked.mission_id,
                    exposed_personal_gear_value: counts.exposed_personal_gear_value,
                },
            });
        }
    }

    last_settled.0 = Some(locked.mission_id);
    info!(
        "settle_and_emit_mission_gear: settled mission {} with outcome {:?}",
        locked.mission_id, outcome
    );
}

pub(crate) fn despawn_gear_on_teardown(
    mut commands: Commands,
    q_gear: Query<Entity, With<GearMarker>>,
    mut manifest: ResMut<InitialVanManifest>,
) {
    for entity in q_gear.iter() {
        commands.entity(entity).despawn();
    }
    manifest.counts.clear();
    manifest.hydrated = false;
}

/// Authority: automatically recharges all electronic gear docked on the Van wall at
/// `+0.020/sec` scaled by `VanPowerState::charger_rate_multiplier()` (`1.0` ShoreNormal,
/// `0.25` ShoreBrownout, `0.60` OnUpsBattery Tier 0, `0.0` Tier 1+), AND recharges
/// battery-powered gear carried by living players currently `InTruck` whenever shore power
/// is up (`ShoreNormal` or `ShoreBrownout`, cut out during any outage / UPS mode).
#[allow(clippy::type_complexity)]
pub(crate) fn system_van_battery_charging(
    time: Res<Time>,
    q_in_truck_players: Query<
        &PlayerGear,
        (
            With<untruck_core::components::in_truck::InTruck>,
            Without<PlayerSpectating>,
            Without<PlayerDisconnected>,
            Without<PlayerLeftMission>,
        ),
    >,
    mut q_batteries: Query<(Entity, &mut Battery, Has<DockedInVan>)>,
    mut van_power: Option<ResMut<VanPowerState>>,
) {
    let dt = time.delta_secs();
    let charge_mult = van_power
        .as_deref()
        .map_or(1.0, VanPowerState::charger_rate_multiplier);
    let shore_power_up = van_power.as_deref().is_none_or(|vp| {
        !vp.grid_outage_active
            && matches!(
                vp.mode,
                unnoise_core::weather::VanPowerMode::ShoreNormal
                    | unnoise_core::weather::VanPowerMode::ShoreBrownout
            )
    });

    let mut carried_in_truck: std::collections::HashSet<Entity> = std::collections::HashSet::new();
    if shore_power_up {
        for p_gear in q_in_truck_players.iter() {
            for ent in p_gear.all_gear_entities() {
                carried_in_truck.insert(ent);
            }
        }
    }

    let mut active_charging_items = 0_u32;

    for (entity, mut battery, is_docked) in q_batteries.iter_mut() {
        let should_charge = is_docked || carried_in_truck.contains(&entity);
        if !should_charge {
            continue;
        }
        if battery.drain_rate != 0.0 {
            battery.drain_rate = 0.0;
        }
        if battery.level < 1.0 {
            active_charging_items += 1;
            if dt > 0.0 && charge_mult > 0.0 {
                battery.level =
                    (battery.level + VAN_BATTERY_CHARGE_RATE_PER_SEC * charge_mult * dt).min(1.0);
            }
        }
    }

    if let Some(ref mut vp) = van_power {
        vp.active_charging_items = active_charging_items;
    }
}

#[allow(clippy::type_complexity)]
fn propagate_gear_ownership(
    mut commands: Commands,
    player_q: Query<
        &PlayerGear,
        (
            With<LocallyOwned>,
            Or<(Changed<PlayerGear>, Added<LocallyOwned>)>,
        ),
    >,
    gear_q: Query<
        Entity,
        (
            With<GearMarker>,
            Without<LocallyOwned>,
            Without<DeployedGear>,
        ),
    >,
) {
    for player_gear in player_q.iter() {
        for gear_entity in player_gear.all_gear_entities() {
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
            for gear_entity in player_gear.all_gear_entities() {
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

/// Client: when PlayerGear changes on a locally-owned entity, update `EquipmentPosition`
/// across active hands, clipped belt slots, and backpack slots.
#[allow(clippy::type_complexity)]
fn reconcile_gear_equipment_positions(
    q_gear: Query<
        &PlayerGear,
        (
            With<LocallyOwned>,
            Or<(Changed<PlayerGear>, Added<LocallyOwned>)>,
        ),
    >,
    mut commands: Commands,
) {
    for gear in q_gear.iter() {
        let active = gear.resolved_active_hand();
        if let Some(e) = active {
            commands
                .entity(e)
                .insert(EquipmentPosition::Hand(Hand::Right));
        }
        for e in gear.belt.iter().copied().flatten() {
            if Some(e) != active {
                commands.entity(e).insert(EquipmentPosition::Stowed);
            }
        }
        for e in gear.backpack.iter().copied().flatten() {
            force_item_inactive_in_backpack(&mut commands, e);
        }
    }
}

/// Enforces that any item zipped inside a player's backpack or docked on the Van rack stays
/// switched OFF (no audio, light, or battery drain).
#[allow(clippy::type_complexity)]
fn enforce_backpacked_items_off(
    q_gear: Query<&PlayerGear>,
    q_docked: Query<Entity, With<DockedInVan>>,
    mut q_items: Query<(
        Option<&mut Toggleable>,
        Option<&mut Flashlight>,
        Option<&mut UVTorch>,
        Option<&mut RedTorch>,
        Option<&mut Battery>,
        Option<&mut RepellentFlask>,
    )>,
) {
    let mut shut_off = |entity: Entity| {
        let Ok((toggle, fl, uv, rt, bat, flask)) = q_items.get_mut(entity) else {
            return;
        };
        if let Some(mut t) = toggle
            && t.is_on
        {
            t.is_on = false;
        }
        if let Some(mut f) = fl
            && f.status != FlashlightStatus::Off
        {
            f.status = FlashlightStatus::Off;
        }
        if let Some(mut u) = uv
            && u.enabled
        {
            u.enabled = false;
        }
        if let Some(mut r) = rt
            && r.enabled
        {
            r.enabled = false;
        }
        if let Some(mut b) = bat
            && b.drain_rate != 0.0
        {
            b.drain_rate = 0.0;
        }
        if let Some(mut flask) = flask
            && flask.active
        {
            flask.active = false;
        }
    };

    for gear in q_gear.iter() {
        for entity in gear.backpack.iter().copied().flatten() {
            shut_off(entity);
        }
    }
    for entity in q_docked.iter() {
        shut_off(entity);
    }
}

/// Client: keep `EquipmentPosition::InVan` in sync with replicated `DockedInVan` and ensure
/// docked rack items never retain `LocallyOwned`, `FloorItemCollidable`, `DeployedGear`, or world `Sprite`.
#[allow(clippy::type_complexity)]
fn sync_docked_in_van_position(
    mut commands: Commands,
    q_docked: Query<
        (
            Entity,
            Option<&EquipmentPosition>,
            Has<LocallyOwned>,
            Has<FloorItemCollidable>,
            Has<DeployedGear>,
            Has<Sprite>,
        ),
        With<DockedInVan>,
    >,
) {
    for (entity, ep, has_local, has_collidable, has_deployed, has_sprite) in q_docked.iter() {
        if ep != Some(&EquipmentPosition::InVan) {
            commands.entity(entity).insert(EquipmentPosition::InVan);
        }
        if has_local {
            commands.entity(entity).remove::<LocallyOwned>();
        }
        if has_collidable {
            commands.entity(entity).remove::<FloorItemCollidable>();
        }
        if has_deployed {
            commands.entity(entity).remove::<DeployedGear>();
        }
        if has_sprite {
            commands.entity(entity).remove::<Sprite>();
        }
    }
}

/// Client: keep `EquipmentPosition::Deployed` and `FloorItemCollidable` in sync with
/// replicated `DeployedGear` so dropped floor tools (own or teammate) simulate and remain
/// pickable via `[F]` on every client.
fn sync_deployed_equipment_position(
    mut commands: Commands,
    q_deployed: Query<
        (Entity, Option<&EquipmentPosition>, Has<FloorItemCollidable>),
        (With<DeployedGear>, With<GearHydrated>),
    >,
    mut removed_deployed: RemovedComponents<DeployedGear>,
    q_local_gear: Query<&PlayerGear, With<LocallyOwned>>,
) {
    for (entity, ep, has_collidable) in q_deployed.iter() {
        if ep != Some(&EquipmentPosition::Deployed) {
            commands.entity(entity).insert(EquipmentPosition::Deployed);
        }
        if !has_collidable {
            commands.entity(entity).insert(FloorItemCollidable);
        }
    }

    for entity in removed_deployed.read() {
        let in_local_gear = q_local_gear.iter().any(|pg| pg.contains_entity(entity));
        if let Ok(mut ec) = commands.get_entity(entity) {
            ec.remove::<FloorItemCollidable>();
            if !in_local_gear {
                ec.insert(EquipmentPosition::Stowed);
            }
        }
    }
}

/// Rotates a deployed `Videocam`'s horizontal heading by `delta_radians` (clamped to `±π/2`).
/// Non-finite deltas are ignored; near-zero directions seed from `+X` before rotating.
pub(crate) fn apply_remote_cam_pan(dir: &mut Direction, delta_radians: f32) {
    if !delta_radians.is_finite() {
        return;
    }
    let delta = delta_radians.clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2);
    let len_sq = dir.dx * dir.dx + dir.dy * dir.dy;
    let (bx, by) = if len_sq.is_finite() && len_sq > 1e-6 {
        let inv = len_sq.sqrt().recip();
        (dir.dx * inv, dir.dy * inv)
    } else {
        (1.0, 0.0)
    };
    let (sin_d, cos_d) = delta.sin_cos();
    dir.dx = bx * cos_d - by * sin_d;
    dir.dy = bx * sin_d + by * cos_d;
    dir.dz = 0.0;
}

const REMOTE_CAM_COOLDOWN_SECS: f64 = 0.12;

fn handle_request_remote_cam_control(
    mut reader: MessageReader<FromClient<RequestRemoteCamControl>>,
    mut q_cams: Query<(
        &GearKind,
        &mut DeployedGear,
        Option<&mut Toggleable>,
        Option<&Battery>,
    )>,
    q_players: Query<
        (&Owner, Has<unplayer_core::components::PlayerSpectating>),
        With<PlayerSprite>,
    >,
    time: Res<Time>,
    mut last_req: Local<bevy::platform::collections::HashMap<(ClientId, bool), f64>>,
) {
    let now_secs = time.elapsed_secs_f64();
    for msg in reader.read() {
        let req = &msg.message;
        let is_toggle = matches!(req.action, RemoteCamAction::ToggleNightVision);

        // Per-client rate limit (bucketed by toggle vs pan so clicking NV and Pan together works).
        if let Some(&prev) = last_req.get(&(msg.client_id, is_toggle))
            && now_secs - prev < REMOTE_CAM_COOLDOWN_SECS
        {
            continue;
        }

        // Reject spectators from remotely toggling or panning deployed Videocams.
        if let ClientId::Client(_) = msg.client_id
            && q_players
                .iter()
                .any(|(o, spectating)| from_owner_id(o.0) == msg.client_id && spectating)
        {
            continue;
        }

        let Ok((kind, mut deployed, toggleable, battery)) = q_cams.get_mut(req.entity) else {
            continue;
        };
        if *kind != GearKind::Videocam {
            continue;
        }
        last_req.insert((msg.client_id, is_toggle), now_secs);
        match req.action {
            RemoteCamAction::ToggleNightVision => {
                if let Some(mut tog) = toggleable {
                    // Refuse turning ON when battery is depleted to avoid 1-frame flicker.
                    if !tog.is_on && battery.is_some_and(|b| b.level <= 0.0) {
                        continue;
                    }
                    tog.is_on = !tog.is_on;
                }
            }
            RemoteCamAction::PanDelta(delta_rad) => {
                apply_remote_cam_pan(&mut deployed.direction, delta_rad);
            }
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_client_message::<TruckLoadoutMessage>(Channel::Ordered);
    app.add_client_message::<RequestBeltAction>(Channel::Ordered);
    app.add_client_message::<RequestDropOverflow>(Channel::Ordered);
    app.add_client_message::<RequestBackpackSwap>(Channel::Ordered);
    app.add_client_message::<RequestRummageAudio>(Channel::Ordered);
    app.add_server_message::<PlayerGearAudioMessage>(Channel::Ordered);
    app.add_mapped_client_message::<RequestGrab>(Channel::Ordered);
    app.add_mapped_client_message::<RequestDrop>(Channel::Ordered);
    app.add_mapped_client_message::<RequestRemoteCamControl>(Channel::Ordered);

    app.add_systems(
        Update,
        (
            handle_request_grab,
            handle_request_drop,
            handle_request_belt_action,
            handle_request_drop_overflow,
            handle_request_backpack_swap,
            handle_request_rummage_audio,
            handle_request_remote_cam_control,
        )
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(SimulationState::Ready)),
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
            .run_if(in_state(UIContextState::InGame))
            .run_if(in_state(SimulationState::Ready)),
    );
    app.add_systems(
        Update,
        (handle_truck_loadout_message, system_van_battery_charging)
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
            sync_docked_in_van_position,
        )
            .run_if(in_state(UIContextState::InGame))
            .run_if(resource_exists::<LocalPlayerRole>),
    );
    app.add_systems(
        Update,
        enforce_backpacked_items_off.run_if(in_state(UIContextState::InGame)),
    );
    app.replicate::<PersistentGearOwner>();
    app.init_resource::<LastSettledMissionId>();
    app.configure_sets(
        OnEnter(SimulationState::TearingDown),
        SimulationTeardownSet::Settle.before(SimulationTeardownSet::Despawn),
    );
    app.add_systems(
        OnEnter(SimulationState::TearingDown),
        settle_and_emit_mission_gear
            .in_set(SimulationTeardownSet::Settle)
            .run_if(resource_exists::<AuthorityRole>),
    );
    app.add_systems(
        OnEnter(SimulationState::TearingDown),
        despawn_gear_on_teardown
            .in_set(SimulationTeardownSet::Despawn)
            .run_if(resource_exists::<AuthorityRole>),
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
        let bag_gear = app.world_mut().spawn((Owner(old_owner), LocallyOwned)).id();
        let held_item = app.world_mut().spawn((Owner(old_owner), LocallyOwned)).id();

        let mut pg = PlayerGear::default();
        pg.set_belt_slot(0, Some(left_gear));
        pg.set_belt_slot(1, Some(right_gear));
        pg.set_backpack_slot(0, Some(bag_gear));
        pg.held_item = Some(ungear_core::components::playergear::HeldObject { entity: held_item });

        let sprite = PlayerSprite::new(Default::default(), NetworkId(1));
        let player_uuid = sprite.id;
        let player_entity = app
            .world_mut()
            .spawn((
                sprite,
                pg,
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

        for entity in [player_entity, left_gear, right_gear, bag_gear, held_item] {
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

    #[test]
    fn remote_cam_control_validates_deployed_videocam_and_pans_22_5_deg() {
        let mut dir = Direction {
            dx: 1.0,
            dy: 0.0,
            dz: 0.0,
        };
        let step = 22.5_f32.to_radians();
        apply_remote_cam_pan(&mut dir, step);
        assert!((dir.dx - step.cos()).abs() < 1e-4);
        assert!((dir.dy - step.sin()).abs() < 1e-4);
        apply_remote_cam_pan(&mut dir, -step);
        assert!((dir.dx - 1.0).abs() < 1e-4);
        assert!(dir.dy.abs() < 1e-4);
        // Non-finite delta is safely ignored.
        apply_remote_cam_pan(&mut dir, f32::NAN);
        assert!((dir.dx - 1.0).abs() < 1e-4);

        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_message::<FromClient<RequestRemoteCamControl>>();
        app.add_systems(Update, handle_request_remote_cam_control);

        let cam = app
            .world_mut()
            .spawn((
                GearKind::Videocam,
                DeployedGear {
                    direction: Direction {
                        dx: 1.0,
                        dy: 0.0,
                        dz: 0.0,
                    },
                },
                Toggleable { is_on: false },
            ))
            .id();
        let non_cam = app
            .world_mut()
            .spawn((
                GearKind::EMFMeter,
                DeployedGear {
                    direction: Direction {
                        dx: 1.0,
                        dy: 0.0,
                        dz: 0.0,
                    },
                },
                Toggleable { is_on: false },
            ))
            .id();

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(Entity::from_bits(1)),
            message: RequestRemoteCamControl {
                entity: cam,
                action: RemoteCamAction::ToggleNightVision,
            },
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(Entity::from_bits(1)),
            message: RequestRemoteCamControl {
                entity: cam,
                action: RemoteCamAction::PanDelta(step),
            },
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(Entity::from_bits(1)),
            message: RequestRemoteCamControl {
                entity: non_cam,
                action: RemoteCamAction::ToggleNightVision,
            },
        });
        app.update();

        assert!(app.world().get::<Toggleable>(cam).unwrap().is_on);
        let cam_dir = app.world().get::<DeployedGear>(cam).unwrap().direction;
        assert!((cam_dir.dx - step.cos()).abs() < 1e-4);
        assert!((cam_dir.dy - step.sin()).abs() < 1e-4);
        // Non-Videocam entity must be rejected untouched.
        assert!(!app.world().get::<Toggleable>(non_cam).unwrap().is_on);

        // Dead battery must refuse turning NV ON (prevents 1-frame flicker).
        let dead_cam = app
            .world_mut()
            .spawn((
                GearKind::Videocam,
                DeployedGear {
                    direction: Direction {
                        dx: 1.0,
                        dy: 0.0,
                        dz: 0.0,
                    },
                },
                Toggleable { is_on: false },
                Battery {
                    level: 0.0,
                    drain_rate: 0.01,
                },
            ))
            .id();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(Entity::from_bits(2)),
            message: RequestRemoteCamControl {
                entity: dead_cam,
                action: RemoteCamAction::ToggleNightVision,
            },
        });
        app.update();
        assert!(!app.world().get::<Toggleable>(dead_cam).unwrap().is_on);

        // Spectating client must be rejected from panning/toggling Videocams.
        let spec_client = Entity::from_bits(3);
        app.world_mut().spawn((
            Owner(OwnerId::Client(spec_client)),
            PlayerSprite::default(),
            unplayer_core::components::PlayerSpectating,
        ));
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(spec_client),
            message: RequestRemoteCamControl {
                entity: cam,
                action: RemoteCamAction::ToggleNightVision,
            },
        });
        app.update();
        assert!(app.world().get::<Toggleable>(cam).unwrap().is_on);
    }

    fn make_board_field(free: bool) -> BoardCollisionField {
        use ndarray::Array3;
        use unboard_core::types::fielddata::CollisionFieldData;
        let cell = CollisionFieldData {
            player_free: free,
            ..Default::default()
        };
        BoardCollisionField(Array3::from_elem((10, 10, 3), cell))
    }

    fn setup_ovf_test_app(board_free: bool) -> (App, Entity, Entity, Entity, Entity) {
        use ungear_core::components::playergear::ActiveHandSlot;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(make_board_field(board_free));
        app.add_message::<FromClient<RequestBeltAction>>();
        app.add_message::<FromClient<RequestGrab>>();
        app.add_message::<FromClient<RequestDrop>>();
        app.add_message::<FromClient<RequestDropOverflow>>();
        app.add_message::<PlayerGearAudioMessage>();
        app.add_message::<ToClients<PlayerGearAudioMessage>>();

        let client_ent = Entity::from_bits(7);
        let b0 = app
            .world_mut()
            .spawn((GearMarker, GearKind::Flashlight))
            .id();
        let b1 = app.world_mut().spawn((GearMarker, GearKind::EMFMeter)).id();
        let b2 = app
            .world_mut()
            .spawn((GearMarker, GearKind::Thermometer))
            .id();
        let b3 = app.world_mut().spawn((GearMarker, GearKind::UVTorch)).id();
        let ovf = app
            .world_mut()
            .spawn((GearMarker, GearKind::SpiritBox))
            .id();

        let mut pg = PlayerGear {
            belt: [Some(b0), Some(b1), Some(b2), Some(b3)],
            active_slot: Some(ActiveHandSlot::Overflow(ovf)),
            ..Default::default()
        };
        pg.sync_legacy_mirrors();

        let player_ent = app
            .world_mut()
            .spawn((
                Owner(OwnerId::Client(client_ent)),
                pg,
                Position {
                    x: 4.0,
                    y: 4.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
                Direction {
                    dx: 1.0,
                    dy: 0.0,
                    dz: 0.0,
                },
                LocallyOwned,
            ))
            .id();

        app.add_systems(
            Update,
            (
                handle_request_belt_action,
                handle_request_grab,
                handle_request_drop,
                handle_request_drop_overflow,
                propagate_gear_ownership,
            ),
        );
        app.update(); // flush initial Changed<PlayerGear> so propagate_gear_ownership settles

        (app, client_ent, player_ent, ovf, b0)
    }

    #[test]
    fn propagate_gear_ownership_does_not_reinsert_locally_owned_before_player_gear_changes() {
        let (mut app, _client, _player, ovf, _b0) = setup_ovf_test_app(true);
        // Simulate client stripping LocallyOwned right before sending DrawOrToggle / Grab RPC.
        app.world_mut().entity_mut(ovf).remove::<LocallyOwned>();
        app.update();
        assert!(
            app.world().get::<LocallyOwned>(ovf).is_none(),
            "propagate_gear_ownership must not re-insert LocallyOwned mid-flight before PlayerGear changes"
        );
    }

    #[test]
    fn ovf_displacement_on_draw_and_grab_uses_fallback_within_unit_radius() {
        // Case A: DrawOrToggle with player_pos blocked by an existing floor item.
        let (mut app, client, player, ovf, b0) = setup_ovf_test_app(true);
        let origin = *app.world().get::<Position>(player).unwrap();
        app.world_mut().spawn((FloorItemCollidable, origin));
        app.world_mut().entity_mut(ovf).remove::<LocallyOwned>();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client),
            message: RequestBeltAction {
                slot: 0,
                action: BeltAction::DrawOrToggle,
            },
        });
        app.update();

        let pg = app.world().get::<PlayerGear>(player).unwrap();
        assert_eq!(pg.resolved_active_hand(), Some(b0));
        assert_eq!(pg.overflow_entity(), None);
        assert!(app.world().get::<DeployedGear>(ovf).is_some());
        assert!(app.world().get::<FloorItemCollidable>(ovf).is_some());
        let ovf_pos = *app.world().get::<Position>(ovf).unwrap();
        let dist = ovf_pos.distance(&origin);
        assert!(
            (0.5..1.0).contains(&dist),
            "expected fallback drop within [0.5, 1.0), got {dist}"
        );
        assert!(app.world().get::<LocallyOwned>(ovf).is_none());

        // Case B: Full-belt grab swaps OVF onto the floor, excluding the grabbed item itself.
        let (mut app2, client2, player2, ovf2, _b0_2) = setup_ovf_test_app(true);
        let origin2 = *app2.world().get::<Position>(player2).unwrap();
        let floor_gear = app2
            .world_mut()
            .spawn((
                GearMarker,
                GearKind::RedTorch,
                FloorItemCollidable,
                DeployedGear {
                    direction: Direction::default(),
                },
                origin2,
            ))
            .id();
        app2.world_mut().entity_mut(ovf2).remove::<LocallyOwned>();
        app2.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client2),
            message: RequestGrab { entity: floor_gear },
        });
        app2.update();

        let pg2 = app2.world().get::<PlayerGear>(player2).unwrap();
        assert_eq!(pg2.overflow_entity(), Some(floor_gear));
        assert!(app2.world().get::<DeployedGear>(ovf2).is_some());
        assert!(app2.world().get::<FloorItemCollidable>(ovf2).is_some());
        assert_eq!(*app2.world().get::<Position>(ovf2).unwrap(), origin2);
        assert!(app2.world().get::<LocallyOwned>(ovf2).is_none());
    }

    #[test]
    fn boxed_in_player_denies_ovf_displacement_and_keeps_ovf_in_hand() {
        let (mut app, client, player, ovf, b0) = setup_ovf_test_app(false);
        let origin = *app.world().get::<Position>(player).unwrap();
        let floor_gear = app
            .world_mut()
            .spawn((
                GearMarker,
                GearKind::RedTorch,
                FloorItemCollidable,
                DeployedGear {
                    direction: Direction::default(),
                },
                origin,
            ))
            .id();

        // DrawOrToggle denied: OVF stays in hand, belt slot does not switch.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client),
            message: RequestBeltAction {
                slot: 0,
                action: BeltAction::DrawOrToggle,
            },
        });
        // Full-belt Grab denied: OVF stays in hand, floor_gear stays on floor.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client),
            message: RequestGrab { entity: floor_gear },
        });
        // Belt Drop denied: b0 stays in belt.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client),
            message: RequestBeltAction {
                slot: 0,
                action: BeltAction::Drop {
                    position: [origin.x, origin.y, origin.z],
                    direction: [1.0, 0.0, 0.0],
                },
            },
        });
        // Overflow Drop denied: OVF stays in hand.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client),
            message: RequestDropOverflow {
                position: [origin.x, origin.y, origin.z],
                direction: [1.0, 0.0, 0.0],
            },
        });
        app.update();

        let pg = app.world().get::<PlayerGear>(player).unwrap();
        assert_eq!(pg.overflow_entity(), Some(ovf));
        assert_eq!(pg.belt[0], Some(b0));
        assert!(app.world().get::<DeployedGear>(ovf).is_none());
        assert!(app.world().get::<FloorItemCollidable>(floor_gear).is_some());
    }

    #[test]
    fn van_gear_pool_preserves_battery_and_consumables_and_blocks_zero_stock_spawn() {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.insert_resource(CurrentDifficulty(
            undifficulty_core::difficulty::Difficulty::StandardChallenge,
        ));
        let mut manifest = InitialVanManifest::default();
        manifest.counts.insert(GearKind::Flashlight, 2);
        manifest.counts.insert(GearKind::Salt, 1);
        manifest.hydrated = true;
        app.insert_resource(manifest);
        app.add_message::<FromClient<TruckLoadoutMessage>>();
        app.add_message::<RequestCraftRepellent>();
        app.add_systems(
            Update,
            (handle_truck_loadout_message, system_van_battery_charging),
        );

        let client_ent = Entity::from_bits(42);
        let owner = OwnerId::Client(client_ent);
        let player = app
            .world_mut()
            .spawn((Owner(owner), PlayerGear::default(), LocallyOwned))
            .id();

        // Spawn 2 Flashlights in Van (one at 30%, one at 80%) and 1 Salt with 2/4 charges.
        let fl_low = app
            .world_mut()
            .spawn((
                GearMarker,
                GearKind::Flashlight,
                DockedInVan,
                EquipmentPosition::InVan,
                Toggleable { is_on: false },
                Battery {
                    level: 0.30,
                    drain_rate: 0.0,
                },
            ))
            .id();
        let fl_high = app
            .world_mut()
            .spawn((
                GearMarker,
                GearKind::Flashlight,
                DockedInVan,
                EquipmentPosition::InVan,
                Toggleable { is_on: false },
                Battery {
                    level: 0.80,
                    drain_rate: 0.0,
                },
            ))
            .id();
        let salt = app
            .world_mut()
            .spawn((
                GearMarker,
                GearKind::Salt,
                DockedInVan,
                EquipmentPosition::InVan,
                SaltData { charges: 2 },
            ))
            .id();

        // Pulling Flashlight picks the highest-battery docked copy (fl_high @ 80%).
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: TruckLoadoutMessage {
                action: TruckLoadoutAction::AddGear(GearKind::Flashlight),
            },
        });
        // Pulling Salt picks our 2/4 Salt entity.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: TruckLoadoutMessage {
                action: TruckLoadoutAction::AddGear(GearKind::Salt),
            },
        });
        app.update();

        let pg = app.world().get::<PlayerGear>(player).unwrap();
        assert_eq!(pg.belt[0], Some(fl_high));
        assert_eq!(pg.belt[1], Some(salt));
        assert!(app.world().get::<DockedInVan>(fl_high).is_none());
        assert!(app.world().get::<DockedInVan>(salt).is_none());
        assert_eq!(app.world().get::<SaltData>(salt).unwrap().charges, 2);

        // Trying to pull another Salt when 0/1 remain in Van is rejected cleanly (no duplicate spawned!).
        let count_before = app
            .world_mut()
            .query_filtered::<Entity, With<GearMarker>>()
            .iter(app.world())
            .count();
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: TruckLoadoutMessage {
                action: TruckLoadoutAction::AddGear(GearKind::Salt),
            },
        });
        app.update();
        let count_after = app
            .world_mut()
            .query_filtered::<Entity, With<GearMarker>>()
            .iter(app.world())
            .count();
        assert_eq!(count_before, count_after, "must not spawn duplicate Salt");
        assert_eq!(app.world().get::<PlayerGear>(player).unwrap().belt[2], None);

        // Drain fl_high to 0.15 and turn it ON, then return it to the Van: must NOT despawn,
        // must shut OFF, preserve 0.15 battery, and dock back into DockedInVan.
        app.world_mut().get_mut::<Battery>(fl_high).unwrap().level = 0.15;
        app.world_mut()
            .get_mut::<Toggleable>(fl_high)
            .unwrap()
            .is_on = true;
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_ent),
            message: TruckLoadoutMessage {
                action: TruckLoadoutAction::ClearBeltSlot(0),
            },
        });
        app.update();
        // Flush deferred command queue from force_item_docked_in_van.
        app.update();

        assert!(app.world().get_entity(fl_high).is_ok());
        assert!(app.world().get::<DockedInVan>(fl_high).is_some());
        assert!(!app.world().get::<Toggleable>(fl_high).unwrap().is_on);
        assert!(
            (app.world().get::<Battery>(fl_high).unwrap().level - 0.15).abs() < 1e-4,
            "returned flashlight must preserve drained battery level"
        );

        // Advance time by 10.0s -> DockedInVan items recharge at +0.020/s (+0.20), capped at 1.0.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(10));
        app.update();
        assert!(
            (app.world().get::<Battery>(fl_high).unwrap().level - 0.35).abs() < 1e-3,
            "expected fl_high to recharge from 0.15 to 0.35 in 10s"
        );
        assert!(
            (app.world().get::<Battery>(fl_low).unwrap().level - 0.50).abs() < 1e-3,
            "expected fl_low to recharge from 0.30 to 0.50 in 10s"
        );

        // Advance another 40.0s -> both clamp at 1.0.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(40));
        app.update();
        assert_eq!(app.world().get::<Battery>(fl_high).unwrap().level, 1.0);
        assert_eq!(app.world().get::<Battery>(fl_low).unwrap().level, 1.0);
    }

    #[test]
    fn van_stock_count_matches_spec_13_rules() {
        assert_eq!(van_stock_count(GearKind::Flashlight, 1), 2);
        assert_eq!(van_stock_count(GearKind::Flashlight, 4), 5);
        assert_eq!(van_stock_count(GearKind::Videocam, 1), 2);
        assert_eq!(van_stock_count(GearKind::MotionSensor, 1), 2);
        assert_eq!(van_stock_count(GearKind::Thermometer, 1), 1);
        assert_eq!(van_stock_count(GearKind::Thermometer, 2), 2);
        assert_eq!(van_stock_count(GearKind::GeigerCounter, 1), 1);
        assert_eq!(van_stock_count(GearKind::GeigerCounter, 3), 2);
        assert_eq!(van_stock_count(GearKind::Salt, 1), 2);
        assert_eq!(van_stock_count(GearKind::Salt, 4), 4);
        assert_eq!(van_stock_count(GearKind::Compass, 4), 1);
    }

    #[test]
    fn truck_loadout_rejects_none_and_disallowed_gear() {
        let mut manifest = InitialVanManifest::default();
        manifest.counts.insert(GearKind::Flashlight, 1);
        manifest.counts.insert(GearKind::Compass, 1);
        manifest.hydrated = true;

        assert!(!is_allowed_truck_gear(GearKind::None, &manifest));
        assert!(is_allowed_truck_gear(GearKind::Flashlight, &manifest));
        assert!(is_allowed_truck_gear(GearKind::RepellentFlask, &manifest));
        // Manifest-driven allowance lets staged experimental gear through.
        assert!(is_allowed_truck_gear(GearKind::Compass, &manifest));
        // Absent from manifest -> rejected.
        assert!(!is_allowed_truck_gear(GearKind::GeigerCounter, &manifest));
    }

    #[test]
    fn request_grab_and_drop_reject_spectator_and_non_finite_drop() {
        let mut app = App::new();
        app.insert_resource(make_board_field(true));
        app.add_message::<FromClient<RequestGrab>>();
        app.add_message::<FromClient<RequestDrop>>();
        app.add_message::<PlayerGearAudioMessage>();
        app.add_message::<ToClients<PlayerGearAudioMessage>>();
        app.add_systems(Update, (handle_request_grab, handle_request_drop));

        let client_entity = app.world_mut().spawn_empty().id();
        let owner = Owner(OwnerId::Client(client_entity));
        let client_id = ClientId::Client(client_entity);

        let floor_item = app
            .world_mut()
            .spawn((
                GearKind::Flashlight,
                FloorItemCollidable,
                Position::new_i64(2, 2, 0),
            ))
            .id();
        let held_item = app
            .world_mut()
            .spawn((GearKind::Thermometer, owner.clone()))
            .id();
        let mut pg = PlayerGear::default();
        pg.set_belt_slot(0, Some(held_item));

        let player_entity = app
            .world_mut()
            .spawn((owner, pg, Position::new_i64(2, 2, 0), PlayerSpectating))
            .id();

        app.world_mut().write_message(FromClient {
            client_id,
            message: RequestGrab { entity: floor_item },
        });
        app.world_mut().write_message(FromClient {
            client_id,
            message: RequestDrop {
                entity: held_item,
                position: [2.0, 2.0, 0.0],
                direction: [1.0, 0.0, 0.0],
            },
        });
        app.update();

        // Spectating player must neither grab nor drop.
        assert!(app.world().get::<FloorItemCollidable>(floor_item).is_some());
        assert!(
            app.world()
                .get::<PlayerGear>(player_entity)
                .unwrap()
                .contains_entity(held_item)
        );

        // Remove PlayerSpectating and send a non-finite drop position -> still rejected.
        app.world_mut()
            .entity_mut(player_entity)
            .remove::<PlayerSpectating>();
        app.world_mut().write_message(FromClient {
            client_id,
            message: RequestDrop {
                entity: held_item,
                position: [f32::NAN, 2.0, 0.0],
                direction: [1.0, 0.0, 0.0],
            },
        });
        app.update();
        assert!(
            app.world()
                .get::<PlayerGear>(player_entity)
                .unwrap()
                .contains_entity(held_item)
        );
    }

    #[test]
    fn settle_and_emit_mission_gear_evaluates_win_and_defeat() {
        let mut app = App::new();
        app.init_resource::<LastSettledMissionId>();
        app.add_message::<ToClients<MissionGearSettlement>>();
        app.add_systems(Update, settle_and_emit_mission_gear);

        let mission_id = Uuid::new_v4();
        let player_uuid = Uuid::new_v4();
        let client_entity = app.world_mut().spawn_empty().id();
        let owner = Owner(OwnerId::Client(client_entity));

        app.world_mut().spawn(LockedVanManifest {
            mission_id,
            entries: vec![],
        });
        app.world_mut().spawn(LobbyInfo {
            players: vec![unreplicon_core::components::LobbyPlayerInfo {
                player_uuid,
                current_socket: Some(owner.0),
                tint_color_index: 0,
                connected: true,
                nickname: None,
            }],
            selected_map: None,
            selected_difficulty: String::new(),
            leader_uuid: Some(player_uuid),
        });
        // Living player -> Win outcome
        app.world_mut().spawn((
            PlayerSprite {
                id: player_uuid,
                ..default()
            },
            owner,
        ));
        // Cracked quartz stone -> Lost even on Win
        app.world_mut().spawn((
            GearMarker,
            GearKind::QuartzStone,
            PersistentGearOwner(Some(player_uuid)),
            DockedInVan,
            QuartzStoneData { cracks: 1 },
        ));
        // Undamaged thermometer -> Returned on Win
        app.world_mut().spawn((
            GearMarker,
            GearKind::Thermometer,
            PersistentGearOwner(Some(player_uuid)),
            DockedInVan,
        ));

        app.update();
        // Calling a second time must be idempotent for the same mission_id.
        app.update();

        let msgs = app
            .world()
            .resource::<Messages<ToClients<MissionGearSettlement>>>();
        let mut reader = msgs.get_cursor();
        let collected: Vec<_> = reader.read(msgs).collect();
        assert_eq!(collected.len(), 1);
        let settlement = &collected[0].message;
        assert_eq!(settlement.mission_id, mission_id);
        assert_eq!(settlement.outcome, MissionGearOutcome::Win);
        assert_eq!(settlement.lost, vec![(GearKind::QuartzStone, 1)]);
        assert_eq!(settlement.returned, vec![(GearKind::Thermometer, 1)]);
    }

    #[test]
    fn settle_and_emit_mission_gear_defeat_returns_van_and_loses_field() {
        let mut app = App::new();
        app.init_resource::<LastSettledMissionId>();
        app.add_message::<ToClients<MissionGearSettlement>>();
        app.add_systems(Update, settle_and_emit_mission_gear);

        let mission_id = Uuid::new_v4();
        let player_uuid = Uuid::new_v4();
        let client_entity = app.world_mut().spawn_empty().id();
        let owner = Owner(OwnerId::Client(client_entity));

        app.world_mut().spawn(LockedVanManifest {
            mission_id,
            entries: vec![],
        });
        // Spectating player -> Defeat outcome
        app.world_mut().spawn((
            PlayerSprite {
                id: player_uuid,
                ..default()
            },
            owner,
            PlayerSpectating,
        ));
        // Docked in van -> Returned
        app.world_mut().spawn((
            GearMarker,
            GearKind::EMFMeter,
            PersistentGearOwner(Some(player_uuid)),
            DockedInVan,
        ));
        // Dropped in field -> Lost
        app.world_mut().spawn((
            GearMarker,
            GearKind::UVTorch,
            PersistentGearOwner(Some(player_uuid)),
        ));

        app.update();

        let msgs = app
            .world()
            .resource::<Messages<ToClients<MissionGearSettlement>>>();
        let mut reader = msgs.get_cursor();
        let collected: Vec<_> = reader.read(msgs).collect();
        assert_eq!(collected.len(), 1);
        let settlement = &collected[0].message;
        assert_eq!(settlement.outcome, MissionGearOutcome::Defeat);
        // Spec 25: permanent hardware (both Van EMFMeter and field UVTorch) always returns.
        assert_eq!(settlement.returned.len(), 2);
        assert!(settlement.returned.contains(&(GearKind::EMFMeter, 1)));
        assert!(settlement.returned.contains(&(GearKind::UVTorch, 1)));
        assert!(settlement.lost.is_empty());
    }

    #[test]
    fn settle_and_emit_mission_gear_reports_exposed_personal_gear_value_only() {
        let mut app = App::new();
        app.add_message::<ToClients<MissionGearSettlement>>();
        app.add_message::<ToClients<MissionExposedGearReport>>();
        app.init_resource::<LastSettledMissionId>();
        app.add_systems(Update, settle_and_emit_mission_gear);

        let player_uuid = Uuid::new_v4();
        let client_ent = app.world_mut().spawn_empty().id();
        let mission_id = Uuid::new_v4();
        app.world_mut().spawn(LockedVanManifest {
            mission_id,
            entries: Vec::new(),
        });
        app.world_mut().spawn(LobbyInfo {
            players: vec![unreplicon_core::components::LobbyPlayerInfo {
                player_uuid,
                nickname: Some("Host".to_string()),
                tint_color_index: 0,
                current_socket: Some(OwnerId::Client(client_ent)),
                connected: true,
            }],
            leader_uuid: Some(player_uuid),
            selected_map: None,
            selected_difficulty: String::new(),
        });

        // Exposed personal Videocam ($200) -> INCLUDED
        app.world_mut().spawn((
            GearMarker,
            GearKind::Videocam,
            PersistentGearOwner(Some(player_uuid)),
        ));
        // Docked personal EMFMeter ($60) -> EXCLUDED
        app.world_mut().spawn((
            GearMarker,
            GearKind::EMFMeter,
            PersistentGearOwner(Some(player_uuid)),
            DockedInVan,
        ));
        // Agency loaner Thermometer ($45) -> EXCLUDED
        app.world_mut()
            .spawn((GearMarker, GearKind::Thermometer, PersistentGearOwner(None)));
        // Cracked QuartzStone ($480, Lost) -> EXCLUDED
        app.world_mut().spawn((
            GearMarker,
            GearKind::QuartzStone,
            PersistentGearOwner(Some(player_uuid)),
            QuartzStoneData { cracks: 1 },
        ));
        // Partially used Salt ($55, Consumed) -> EXCLUDED
        app.world_mut().spawn((
            GearMarker,
            GearKind::Salt,
            PersistentGearOwner(Some(player_uuid)),
            SaltData { charges: 2 },
        ));
        // Lit SageBundle ($95, Consumed) -> EXCLUDED
        app.world_mut().spawn((
            GearMarker,
            GearKind::SageBundle,
            PersistentGearOwner(Some(player_uuid)),
            SageBundleData {
                is_active: true,
                consumed: false,
            },
        ));

        app.update();

        let msgs = app
            .world()
            .resource::<Messages<ToClients<MissionExposedGearReport>>>();
        let mut reader = msgs.get_cursor();
        let collected: Vec<_> = reader.read(msgs).collect();
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].message.mission_id, mission_id);
        assert_eq!(collected[0].message.exposed_personal_gear_value, 200);
    }

    #[test]
    fn hydrate_player_gear_free_agency_fills_van_even_with_empty_locked_manifest() {
        let mut app = App::new();
        app.insert_resource(CurrentDifficulty(
            undifficulty_core::difficulty::Difficulty::HardChallenge,
        ));
        app.insert_resource(DevFreeAgencyGear);
        app.init_resource::<InitialVanManifest>();
        app.init_resource::<GearSpawnerRegistry>();
        app.add_systems(Update, hydrate_player_gear);

        // HardChallenge with 0 owned gear produces an empty LockedVanManifest.
        app.world_mut().spawn(LockedVanManifest {
            mission_id: Uuid::new_v4(),
            entries: vec![],
        });

        app.update();

        let manifest = app.world().resource::<InitialVanManifest>();
        assert!(manifest.hydrated);
        assert!(
            !manifest.counts.is_empty(),
            "DevFreeAgencyGear must populate Van stock even when LockedVanManifest is empty"
        );
        for kind in undifficulty_core::difficulty::Difficulty::HardChallenge.truck_gear() {
            if kind.is_none() {
                continue;
            }
            assert_eq!(
                manifest.counts.get(&kind).copied(),
                Some(van_stock_count(kind, 1)),
                "expected free-agency stock for {kind:?}"
            );
        }
    }

    #[test]
    fn settle_and_emit_mission_gear_treats_left_plus_spectating_as_defeat() {
        let mut app = App::new();
        app.init_resource::<LastSettledMissionId>();
        app.add_message::<ToClients<MissionGearSettlement>>();
        app.add_systems(Update, settle_and_emit_mission_gear);

        let mission_id = Uuid::new_v4();
        let left_uuid = Uuid::new_v4();
        let dead_uuid = Uuid::new_v4();
        let left_client = app.world_mut().spawn_empty().id();
        let dead_client = app.world_mut().spawn_empty().id();

        app.world_mut().spawn(LockedVanManifest {
            mission_id,
            entries: vec![],
        });
        app.world_mut().spawn(LobbyInfo {
            players: vec![unreplicon_core::components::LobbyPlayerInfo {
                player_uuid: dead_uuid,
                current_socket: Some(OwnerId::Client(dead_client)),
                tint_color_index: 0,
                connected: true,
                nickname: None,
            }],
            selected_map: None,
            selected_difficulty: String::new(),
            leader_uuid: Some(dead_uuid),
        });

        // Player A previously left mission (so NOT marked PlayerSpectating, but has PlayerLeftMission).
        app.world_mut().spawn((
            PlayerSprite {
                id: left_uuid,
                ..default()
            },
            Owner(OwnerId::Client(left_client)),
            PlayerLeftMission,
        ));
        // Player B died (PlayerSpectating) -> total wipe must settle as Defeat!
        app.world_mut().spawn((
            PlayerSprite {
                id: dead_uuid,
                ..default()
            },
            Owner(OwnerId::Client(dead_client)),
            PlayerSpectating,
        ));
        app.world_mut().spawn((
            GearMarker,
            GearKind::SpiritBox,
            PersistentGearOwner(Some(dead_uuid)),
        ));

        app.update();

        let msgs = app
            .world()
            .resource::<Messages<ToClients<MissionGearSettlement>>>();
        let mut reader = msgs.get_cursor();
        let collected: Vec<_> = reader.read(msgs).collect();
        assert_eq!(collected.len(), 1);
        let settlement = &collected[0].message;
        assert_eq!(settlement.outcome, MissionGearOutcome::Defeat);
        // Spec 25: permanent hardware (SpiritBox) always returns even on Defeat.
        assert_eq!(settlement.returned, vec![(GearKind::SpiritBox, 1)]);
        assert!(settlement.lost.is_empty());
    }

    #[test]
    fn simulation_teardown_set_settles_win_before_despawn_players_runs() {
        fn mock_despawn_players(
            mut commands: Commands,
            q_players: Query<Entity, With<PlayerSprite>>,
        ) {
            for entity in q_players.iter() {
                commands.entity(entity).despawn();
            }
        }

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.insert_state(SimulationState::Ready);
        app.insert_resource(AuthorityRole);
        app.init_resource::<InitialVanManifest>();
        app.init_resource::<LastSettledMissionId>();
        app.add_message::<ToClients<MissionGearSettlement>>();

        app.configure_sets(
            OnEnter(SimulationState::TearingDown),
            SimulationTeardownSet::Settle.before(SimulationTeardownSet::Despawn),
        );
        // Register Despawn systems BEFORE Settle to prove the shared SystemSet enforces ordering.
        app.add_systems(
            OnEnter(SimulationState::TearingDown),
            (mock_despawn_players, despawn_gear_on_teardown)
                .in_set(SimulationTeardownSet::Despawn)
                .run_if(resource_exists::<AuthorityRole>),
        );
        app.add_systems(
            OnEnter(SimulationState::TearingDown),
            settle_and_emit_mission_gear
                .in_set(SimulationTeardownSet::Settle)
                .run_if(resource_exists::<AuthorityRole>),
        );

        let mission_id = Uuid::new_v4();
        let player_uuid = Uuid::new_v4();
        let client_entity = app.world_mut().spawn_empty().id();
        let owner = Owner(OwnerId::Client(client_entity));

        app.world_mut().spawn(LockedVanManifest {
            mission_id,
            entries: vec![],
        });
        app.world_mut().spawn((
            PlayerSprite {
                id: player_uuid,
                ..default()
            },
            owner,
        ));
        app.world_mut().spawn((
            GearMarker,
            GearKind::Thermometer,
            PersistentGearOwner(Some(player_uuid)),
        ));

        app.world_mut()
            .resource_mut::<NextState<SimulationState>>()
            .set(SimulationState::TearingDown);
        app.update();

        let msgs = app
            .world()
            .resource::<Messages<ToClients<MissionGearSettlement>>>();
        let mut reader = msgs.get_cursor();
        let collected: Vec<_> = reader.read(msgs).collect();
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].message.outcome, MissionGearOutcome::Win);
        assert_eq!(
            collected[0].message.returned,
            vec![(GearKind::Thermometer, 1)]
        );
    }

    fn run_settlement_with_ghost(
        living_player: bool,
        ghost_state: Option<bool>, // None = absent, Some(true) = alive, Some(false) = GhostDeathSignal
    ) -> MissionGearSettlement {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(AuthorityRole);
        app.init_resource::<LastSettledMissionId>();
        app.add_message::<ToClients<MissionGearSettlement>>();
        app.add_systems(Update, settle_and_emit_mission_gear);

        let mission_id = Uuid::new_v4();
        let player_uuid = Uuid::new_v4();
        let client_entity = app.world_mut().spawn_empty().id();
        let owner = Owner(OwnerId::Client(client_entity));

        app.world_mut().spawn(LockedVanManifest {
            mission_id,
            entries: vec![],
        });
        let mut player = app.world_mut().spawn((
            PlayerSprite {
                id: player_uuid,
                ..default()
            },
            owner,
        ));
        if !living_player {
            player.insert(PlayerSpectating);
        }

        if let Some(is_alive) = ghost_state {
            let mut ghost = app.world_mut().spawn(unghost_core::tags::GhostTag);
            if !is_alive {
                ghost.insert(
                    unghost_core::components::logic::ghost_death::GhostDeathSignal {
                        started_at_secs: 0.0,
                        duration_secs: 1.0,
                    },
                );
            }
        }

        // Owned tool + used consumable
        app.world_mut().spawn((
            GearMarker,
            GearKind::SpiritBox,
            PersistentGearOwner(Some(player_uuid)),
        ));
        app.world_mut().spawn((
            GearMarker,
            GearKind::SageBundle,
            PersistentGearOwner(Some(player_uuid)),
            SageBundleData {
                is_active: false,
                consumed: true,
            },
        ));
        // Surviving agency-loaned tools (all must appear sorted in loaners_used)
        app.world_mut()
            .spawn((GearMarker, GearKind::Thermometer, PersistentGearOwner(None)));
        app.world_mut()
            .spawn((GearMarker, GearKind::EMFMeter, PersistentGearOwner(None)));
        app.world_mut()
            .spawn((GearMarker, GearKind::Flashlight, PersistentGearOwner(None)));

        app.update();

        let msgs = app
            .world()
            .resource::<Messages<ToClients<MissionGearSettlement>>>();
        let mut reader = msgs.get_cursor();
        let collected: Vec<_> = reader.read(msgs).collect();
        assert_eq!(collected.len(), 1);
        collected[0].message.clone()
    }

    #[test]
    fn settle_distinguishes_abort_win_defeat_and_lists_all_loaners_sorted() {
        let abort = run_settlement_with_ghost(true, Some(true));
        assert_eq!(abort.outcome, MissionGearOutcome::Abort);
        assert_eq!(abort.returned, vec![(GearKind::SpiritBox, 1)]);
        assert_eq!(abort.consumed, vec![(GearKind::SageBundle, 1)]);
        assert!(abort.lost.is_empty());
        assert_eq!(
            abort.loaners_used,
            vec![
                (GearKind::EMFMeter, 1),
                (GearKind::Flashlight, 1),
                (GearKind::Thermometer, 1),
            ]
        );

        let win_dying_ghost = run_settlement_with_ghost(true, Some(false));
        assert_eq!(win_dying_ghost.outcome, MissionGearOutcome::Win);
        assert_eq!(win_dying_ghost.returned, vec![(GearKind::SpiritBox, 1)]);
        assert_eq!(
            win_dying_ghost.loaners_used,
            vec![
                (GearKind::EMFMeter, 1),
                (GearKind::Flashlight, 1),
                (GearKind::Thermometer, 1),
            ]
        );

        let defeat_living_ghost = run_settlement_with_ghost(false, Some(true));
        assert_eq!(defeat_living_ghost.outcome, MissionGearOutcome::Defeat);
        assert_eq!(defeat_living_ghost.returned, vec![(GearKind::SpiritBox, 1)]);
        assert!(defeat_living_ghost.lost.is_empty());
    }

    #[test]
    fn van_battery_charging_throttles_by_van_power_tier_and_counts_active_items() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs(1));
        app.insert_resource(time);
        app.init_resource::<VanPowerState>();
        app.add_systems(Update, system_van_battery_charging);

        let item_a = app
            .world_mut()
            .spawn((
                DockedInVan,
                Battery {
                    level: 0.20,
                    drain_rate: 0.0,
                },
            ))
            .id();
        let item_b = app
            .world_mut()
            .spawn((
                DockedInVan,
                Battery {
                    level: 0.50,
                    drain_rate: 0.0,
                },
            ))
            .id();
        let _full_item = app
            .world_mut()
            .spawn((
                DockedInVan,
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
            ))
            .id();

        // ShoreBrownout -> 25% of +0.020/s = +0.005/s, active_charging_items == 2.
        app.world_mut().resource_mut::<VanPowerState>().mode =
            unnoise_core::weather::VanPowerMode::ShoreBrownout;
        app.update();
        assert_eq!(
            app.world()
                .resource::<VanPowerState>()
                .active_charging_items,
            2
        );
        assert!((app.world().get::<Battery>(item_a).unwrap().level - 0.205).abs() < 1e-4);

        // OnUpsBattery Tier 0 (>= 0.40) -> 60% of +0.020/s = +0.012/s.
        {
            let mut vp = app.world_mut().resource_mut::<VanPowerState>();
            vp.mode = unnoise_core::weather::VanPowerMode::OnUpsBattery;
            vp.ups_charge = 0.70;
        }
        app.update();
        assert!((app.world().get::<Battery>(item_b).unwrap().level - 0.517).abs() < 1e-4);

        // OnUpsBattery Tier 1 (< 0.40) -> ChargerShed 0% rate.
        app.world_mut().resource_mut::<VanPowerState>().ups_charge = 0.30;
        let before = app.world().get::<Battery>(item_a).unwrap().level;
        app.update();
        assert_eq!(app.world().get::<Battery>(item_a).unwrap().level, before);
    }

    #[test]
    fn in_truck_carried_gear_charges_on_shore_power_and_stops_on_ups_or_outage() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs(1));
        app.insert_resource(time);
        app.init_resource::<VanPowerState>();
        app.add_systems(Update, system_van_battery_charging);

        let belt_item = app
            .world_mut()
            .spawn(Battery {
                level: 0.40,
                drain_rate: 0.01,
            })
            .id();
        let bag_item = app
            .world_mut()
            .spawn(Battery {
                level: 0.60,
                drain_rate: 0.0,
            })
            .id();
        let mut p_gear = PlayerGear::default();
        p_gear.belt[0] = Some(belt_item);
        p_gear.backpack = vec![Some(bag_item)];
        app.world_mut()
            .spawn((untruck_core::components::in_truck::InTruck, p_gear));

        // ShoreNormal -> charges both belt and backpack items (+0.020/s).
        app.update();
        assert!((app.world().get::<Battery>(belt_item).unwrap().level - 0.42).abs() < 1e-4);
        assert!((app.world().get::<Battery>(bag_item).unwrap().level - 0.62).abs() < 1e-4);
        assert_eq!(
            app.world().get::<Battery>(belt_item).unwrap().drain_rate,
            0.0
        );

        // ShoreBrownout -> still charges at 25% (+0.005/s).
        app.world_mut().resource_mut::<VanPowerState>().mode =
            unnoise_core::weather::VanPowerMode::ShoreBrownout;
        app.update();
        assert!((app.world().get::<Battery>(belt_item).unwrap().level - 0.425).abs() < 1e-4);

        // OnUpsBattery (even Tier 0) -> wireless carried charging cuts out completely.
        {
            let mut vp = app.world_mut().resource_mut::<VanPowerState>();
            vp.mode = unnoise_core::weather::VanPowerMode::OnUpsBattery;
            vp.ups_charge = 0.80;
        }
        let belt_before_ups = app.world().get::<Battery>(belt_item).unwrap().level;
        app.update();
        assert_eq!(
            app.world().get::<Battery>(belt_item).unwrap().level,
            belt_before_ups
        );

        // Active grid outage -> also stops charging.
        {
            let mut vp = app.world_mut().resource_mut::<VanPowerState>();
            vp.mode = unnoise_core::weather::VanPowerMode::ShoreNormal;
            vp.grid_outage_active = true;
        }
        app.update();
        assert_eq!(
            app.world().get::<Battery>(belt_item).unwrap().level,
            belt_before_ups
        );
    }

    #[test]
    fn clip_overflow_to_belt_moves_ovf_into_empty_slot_and_selects_it() {
        let mut world = World::new();
        let ovf = world.spawn_empty().id();
        let occupied = world.spawn_empty().id();
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(occupied);
        gear.active_slot = Some(ungear_core::components::playergear::ActiveHandSlot::Overflow(ovf));
        gear.sync_legacy_mirrors();

        // Refuses occupied slot 0.
        assert_eq!(gear.clip_overflow_to_belt(0), None);
        assert_eq!(gear.overflow_entity(), Some(ovf));

        // Clips into empty slot 1 and selects it.
        assert_eq!(gear.clip_overflow_to_belt(1), Some(ovf));
        assert_eq!(gear.belt[1], Some(ovf));
        assert_eq!(gear.overflow_entity(), None);
        assert_eq!(gear.active_belt_index(), Some(1));
    }
}
