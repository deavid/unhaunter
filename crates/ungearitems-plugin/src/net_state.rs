//! Client-to-server gear component export.
//!
//! Each gear component type has a dedicated send system (client) and a matching
//! import system (server). Systems are registered here instead of in
//! `unreplicon-plugin`, keeping domain knowledge inside the gear domain crate.
//!
//! The host/offline authority already has the ground-truth gear state locally.
//! Running send systems on the authority would create a feedback loop where the
//! host's current state is overwritten by a one-frame-stale copy received via
//! the message path. All send systems are therefore gated to `LocalPlayerRole`.
//!
//! # Phase 2 (future)
//! Per-type boilerplate here is a candidate for macro generation once the
//! pattern stabilises. See `ExportClientComponent` docs for details.

use bevy::prelude::*;
use bevy_replicon::prelude::{
    Channel, ClientId, ClientMessageAppExt, FromClient, Replicated, SendMode, ToClients,
};
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use ungear_core::components::playergear::PlayerGear;
use ungearitems_core::components::flashlight::{Flashlight, FlashlightStatus};
use ungearitems_core::components::quartz::QuartzStoneData;
use ungearitems_core::components::redtorch::RedTorch;
use ungearitems_core::components::repellentflask::RepellentFlask;
use ungearitems_core::components::sage::SageBundleData;
use ungearitems_core::components::salt::SaltData;
use ungearitems_core::components::uvtorch::UVTorch;
use ungearitems_core::events::RepellentHitNetMessage;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use uninteraction_core::interaction::Toggleable;
use unplayer_core::components::PlayerSprite;
use unreplicon_core::client_export::ExportClientComponent;
use unreplicon_core::messages::ReplicatedSoundEvent;
use unreplicon_core::ownership::{LocallyOwned, Owner, OwnerId};
use unreplicon_core::resources::{AuthorityRole, LocalPlayerRole};
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;

pub(crate) fn app_setup(app: &mut App) {
    app.add_client_message::<RepellentHitNetMessage>(Channel::Unreliable);

    // Register one ExportClientComponent<T> per gear component type.
    // All use the mapped variant so replicon auto-translates entity IDs.
    app.add_mapped_client_message::<ExportClientComponent<Flashlight>>(Channel::Unreliable);
    app.add_mapped_client_message::<ExportClientComponent<UVTorch>>(Channel::Unreliable);
    app.add_mapped_client_message::<ExportClientComponent<RedTorch>>(Channel::Unreliable);
    app.add_mapped_client_message::<ExportClientComponent<RepellentFlask>>(Channel::Unreliable);
    app.add_mapped_client_message::<ExportClientComponent<SaltData>>(Channel::Unreliable);
    app.add_mapped_client_message::<ExportClientComponent<SageBundleData>>(Channel::Unreliable);
    app.add_mapped_client_message::<ExportClientComponent<QuartzStoneData>>(Channel::Unreliable);
    app.add_mapped_client_message::<ExportClientComponent<Toggleable>>(Channel::Unreliable);

    // Client-side: send gear state every frame.
    // Gated to pure clients — the authority already has ground-truth locally.
    app.add_systems(
        Update,
        (
            send_export_flashlight,
            send_export_uvtorch,
            send_export_redtorch,
            send_export_repellentflask,
            send_export_salt,
            send_export_sage,
            send_export_quartz,
            send_export_toggleable,
        )
            .in_set(ungearitems_core::GearStateExportSet)
            .run_if(in_state(UIContextState::InGame))
            .run_if(resource_exists::<LocalPlayerRole>),
    );

    // Server-side: receive and apply gear state from clients.
    app.add_systems(
        Update,
        (
            handle_import_flashlight,
            handle_import_uvtorch,
            handle_import_redtorch,
            handle_import_repellentflask,
            handle_import_salt,
            handle_import_sage,
            handle_import_quartz,
            handle_import_toggleable,
            handle_repellent_hits,
        )
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(UIContextState::InGame)),
    );

    // Server: drive ghost repellent delta accumulation / decay.
    app.add_systems(
        Update,
        repellent_ghost_delta_tick
            .after(handle_repellent_hits)
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(UIContextState::InGame)),
    );
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn from_owner_id(owner_id: OwnerId) -> ClientId {
    match owner_id {
        OwnerId::Client(e) => ClientId::Client(e),
    }
}

pub(crate) type PlayerSoundOriginQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static PlayerGear,
        Option<&'static Owner>,
        &'static Position,
        Has<InTruck>,
    ),
    With<PlayerSprite>,
>;

pub(crate) fn resolve_gear_sound_origin(
    gear_entity: Entity,
    gear_owner: OwnerId,
    gear_pos: Option<&Position>,
    q_players: &PlayerSoundOriginQuery,
) -> (Option<[f32; 3]>, bool) {
    if let Some((_, _, pos, in_truck)) = q_players.iter().find(|(pg, _, _, _)| {
        pg.left_hand == Some(gear_entity)
            || pg.right_hand == Some(gear_entity)
            || pg.inventory.contains(&gear_entity)
    }) {
        return (Some([pos.x, pos.y, pos.z]), in_truck);
    }

    if let Some((_, _, pos, in_truck)) = q_players
        .iter()
        .find(|(_, p_owner, _, _)| p_owner.is_some_and(|o| o.0 == gear_owner))
    {
        return (Some([pos.x, pos.y, pos.z]), in_truck);
    }

    (gear_pos.map(|p| [p.x, p.y, p.z]), false)
}

#[allow(clippy::too_many_arguments)]
fn emit_gear_sound(
    ev_replicated_sound: &mut MessageWriter<ToClients<ReplicatedSoundEvent>>,
    send_mode: SendMode,
    sound_file: &str,
    volume: f32,
    gear_entity: Entity,
    gear_owner: OwnerId,
    gear_pos: Option<&Position>,
    q_players: &PlayerSoundOriginQuery,
) {
    let (position, is_inside_truck) =
        resolve_gear_sound_origin(gear_entity, gear_owner, gear_pos, q_players);
    ev_replicated_sound.write(ToClients {
        mode: send_mode,
        message: ReplicatedSoundEvent {
            sound_file: sound_file.to_string(),
            volume,
            position,
            triggerer: gear_owner,
            zone: is_inside_truck
                .then_some(untruck_core::components::in_truck::TRUCK_ACOUSTIC_ZONE),
        },
    });
}

fn emit_gear_toggle_sound(
    ev_replicated_sound: &mut MessageWriter<ToClients<ReplicatedSoundEvent>>,
    is_on: bool,
    gear_entity: Entity,
    gear_owner: OwnerId,
    gear_pos: Option<&Position>,
    q_players: &PlayerSoundOriginQuery,
) {
    let sound_file = if is_on {
        "sounds/switch-on-1.ogg"
    } else {
        "sounds/switch-off-1.ogg"
    };
    // Triggering client plays switch audio locally at 0 ms; broadcast only to other clients.
    emit_gear_sound(
        ev_replicated_sound,
        SendMode::BroadcastExcept(from_owner_id(gear_owner)),
        sound_file,
        1.0,
        gear_entity,
        gear_owner,
        gear_pos,
        q_players,
    );
}

// ---------------------------------------------------------------------------
// Send systems (pure client only)
// ---------------------------------------------------------------------------

// TODO: Optimize/Throttle - Continuous state currently blasting every frame
fn send_export_flashlight(
    q_items: Query<(Entity, &Flashlight), With<LocallyOwned>>,
    mut writer: MessageWriter<ExportClientComponent<Flashlight>>,
) {
    for (entity, comp) in q_items.iter() {
        writer.write(ExportClientComponent {
            entity,
            data: comp.clone(),
        });
    }
}

// TODO: Optimize/Throttle - Continuous state currently blasting every frame
fn send_export_uvtorch(
    q_items: Query<(Entity, &UVTorch), With<LocallyOwned>>,
    mut writer: MessageWriter<ExportClientComponent<UVTorch>>,
) {
    for (entity, comp) in q_items.iter() {
        writer.write(ExportClientComponent {
            entity,
            data: comp.clone(),
        });
    }
}

// TODO: Optimize/Throttle - Continuous state currently blasting every frame
fn send_export_redtorch(
    q_items: Query<(Entity, &RedTorch), With<LocallyOwned>>,
    mut writer: MessageWriter<ExportClientComponent<RedTorch>>,
) {
    for (entity, comp) in q_items.iter() {
        writer.write(ExportClientComponent {
            entity,
            data: comp.clone(),
        });
    }
}

// TODO: Optimize/Throttle - Continuous state currently blasting every frame
fn send_export_repellentflask(
    q_items: Query<(Entity, &RepellentFlask), With<LocallyOwned>>,
    mut writer: MessageWriter<ExportClientComponent<RepellentFlask>>,
) {
    for (entity, comp) in q_items.iter() {
        writer.write(ExportClientComponent {
            entity,
            data: comp.clone(),
        });
    }
}

// TODO: Optimize/Throttle - Continuous state currently blasting every frame
fn send_export_salt(
    q_items: Query<(Entity, &SaltData), With<LocallyOwned>>,
    mut writer: MessageWriter<ExportClientComponent<SaltData>>,
) {
    for (entity, comp) in q_items.iter() {
        writer.write(ExportClientComponent {
            entity,
            data: comp.clone(),
        });
    }
}

// TODO: Optimize/Throttle - Continuous state currently blasting every frame
fn send_export_sage(
    q_items: Query<(Entity, &SageBundleData), With<LocallyOwned>>,
    mut writer: MessageWriter<ExportClientComponent<SageBundleData>>,
) {
    for (entity, comp) in q_items.iter() {
        writer.write(ExportClientComponent {
            entity,
            data: comp.clone(),
        });
    }
}

// TODO: Optimize/Throttle - Continuous state currently blasting every frame
fn send_export_quartz(
    q_items: Query<(Entity, &QuartzStoneData), With<LocallyOwned>>,
    mut writer: MessageWriter<ExportClientComponent<QuartzStoneData>>,
) {
    for (entity, comp) in q_items.iter() {
        writer.write(ExportClientComponent {
            entity,
            data: comp.clone(),
        });
    }
}

/// Catch-all: sends `Toggleable` for gear entities that have no specialist
/// component (e.g. Thermometer, EMFMeter, Recorder, etc.).
/// Entities covered by a specialist send system are explicitly skipped to
/// avoid duplicate messages.
// TODO: Optimize/Throttle - Continuous state currently blasting every frame
fn send_export_toggleable(
    q_items: Query<
        (Entity, &Toggleable),
        (
            With<LocallyOwned>,
            Without<Flashlight>,
            Without<UVTorch>,
            Without<RedTorch>,
        ),
    >,
    mut writer: MessageWriter<ExportClientComponent<Toggleable>>,
) {
    for (entity, comp) in q_items.iter() {
        writer.write(ExportClientComponent {
            entity,
            data: *comp,
        });
    }
}

// ---------------------------------------------------------------------------
// Import systems (authority only)
// ---------------------------------------------------------------------------

fn handle_import_flashlight(
    mut reader: MessageReader<FromClient<ExportClientComponent<Flashlight>>>,
    mut q_gear: Query<
        (
            &Owner,
            &mut Flashlight,
            Option<&mut Toggleable>,
            Option<&Position>,
        ),
        (Without<LocallyOwned>, With<Replicated>),
    >,
    q_players: PlayerSoundOriginQuery,
    mut ev_replicated_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
) {
    for msg in reader.read() {
        let entity = msg.message.entity;
        let Ok((owner, mut flashlight, toggleable, gear_pos)) = q_gear.get_mut(entity) else {
            warn!("handle_import_flashlight: entity {:?} not found", entity);
            continue;
        };
        if from_owner_id(owner.0) != msg.client_id {
            warn!(
                "handle_import_flashlight: ownership mismatch for {:?}",
                entity
            );
            continue;
        }
        let is_on = msg.message.data.status != FlashlightStatus::Off;
        if flashlight.status != msg.message.data.status {
            info!(
                "RECV: UPDATING FLASHLIGHT: Entity: {:?}, New Status: {:?}",
                entity, msg.message.data.status
            );
            emit_gear_toggle_sound(
                &mut ev_replicated_sound,
                is_on,
                entity,
                owner.0,
                gear_pos,
                &q_players,
            );
        }
        *flashlight = msg.message.data.clone();
        if let Some(mut t) = toggleable {
            t.is_on = is_on;
        }
    }
}

fn handle_import_uvtorch(
    mut reader: MessageReader<FromClient<ExportClientComponent<UVTorch>>>,
    mut q_gear: Query<
        (
            &Owner,
            &mut UVTorch,
            Option<&mut Toggleable>,
            Option<&Position>,
        ),
        (Without<LocallyOwned>, With<Replicated>),
    >,
    q_players: PlayerSoundOriginQuery,
    mut ev_replicated_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
) {
    for msg in reader.read() {
        let entity = msg.message.entity;
        let Ok((owner, mut uvtorch, toggleable, gear_pos)) = q_gear.get_mut(entity) else {
            warn!("handle_import_uvtorch: entity {:?} not found", entity);
            continue;
        };
        if from_owner_id(owner.0) != msg.client_id {
            warn!("handle_import_uvtorch: ownership mismatch for {:?}", entity);
            continue;
        }
        let enabled = msg.message.data.enabled;
        if uvtorch.enabled != enabled {
            emit_gear_toggle_sound(
                &mut ev_replicated_sound,
                enabled,
                entity,
                owner.0,
                gear_pos,
                &q_players,
            );
        }
        *uvtorch = msg.message.data.clone();
        if let Some(mut t) = toggleable {
            t.is_on = enabled;
        }
    }
}

fn handle_import_redtorch(
    mut reader: MessageReader<FromClient<ExportClientComponent<RedTorch>>>,
    mut q_gear: Query<
        (
            &Owner,
            &mut RedTorch,
            Option<&mut Toggleable>,
            Option<&Position>,
        ),
        (Without<LocallyOwned>, With<Replicated>),
    >,
    q_players: PlayerSoundOriginQuery,
    mut ev_replicated_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
) {
    for msg in reader.read() {
        let entity = msg.message.entity;
        let Ok((owner, mut redtorch, toggleable, gear_pos)) = q_gear.get_mut(entity) else {
            warn!("handle_import_redtorch: entity {:?} not found", entity);
            continue;
        };
        if from_owner_id(owner.0) != msg.client_id {
            warn!(
                "handle_import_redtorch: ownership mismatch for {:?}",
                entity
            );
            continue;
        }
        let enabled = msg.message.data.enabled;
        if redtorch.enabled != enabled {
            emit_gear_toggle_sound(
                &mut ev_replicated_sound,
                enabled,
                entity,
                owner.0,
                gear_pos,
                &q_players,
            );
        }
        *redtorch = msg.message.data.clone();
        if let Some(mut t) = toggleable {
            t.is_on = enabled;
        }
    }
}

fn handle_import_repellentflask(
    mut reader: MessageReader<FromClient<ExportClientComponent<RepellentFlask>>>,
    mut q_gear: Query<
        (&Owner, &mut RepellentFlask, Option<&Position>),
        (Without<LocallyOwned>, With<Replicated>),
    >,
    q_players: PlayerSoundOriginQuery,
    mut ev_replicated_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
) {
    for msg in reader.read() {
        let entity = msg.message.entity;
        let Ok((owner, mut flask, gear_pos)) = q_gear.get_mut(entity) else {
            warn!(
                "handle_import_repellentflask: entity {:?} not found",
                entity
            );
            continue;
        };
        if from_owner_id(owner.0) != msg.client_id {
            warn!(
                "handle_import_repellentflask: ownership mismatch for {:?}",
                entity
            );
            continue;
        }
        let was_active = flask.active;
        *flask = msg.message.data.clone();
        flask.qty = flask.qty.clamp(0, RepellentFlask::MAX_QTY);
        flask.active = flask.active && flask.qty > 0 && flask.liquid_content.is_some();
        if !was_active && flask.active {
            emit_gear_sound(
                &mut ev_replicated_sound,
                SendMode::Broadcast,
                "sounds/spray.ogg",
                0.8,
                entity,
                owner.0,
                gear_pos,
                &q_players,
            );
        }
    }
}

fn handle_import_salt(
    mut reader: MessageReader<FromClient<ExportClientComponent<SaltData>>>,
    mut q_gear: Query<(&Owner, &mut SaltData), (Without<LocallyOwned>, With<Replicated>)>,
) {
    for msg in reader.read() {
        let entity = msg.message.entity;
        let Ok((owner, mut salt)) = q_gear.get_mut(entity) else {
            warn!("handle_import_salt: entity {:?} not found", entity);
            continue;
        };
        if from_owner_id(owner.0) != msg.client_id {
            warn!("handle_import_salt: ownership mismatch for {:?}", entity);
            continue;
        }
        *salt = msg.message.data.clone();
    }
}

fn handle_import_sage(
    mut reader: MessageReader<FromClient<ExportClientComponent<SageBundleData>>>,
    mut q_gear: Query<(&Owner, &mut SageBundleData), (Without<LocallyOwned>, With<Replicated>)>,
) {
    for msg in reader.read() {
        let entity = msg.message.entity;
        let Ok((owner, mut sage)) = q_gear.get_mut(entity) else {
            warn!("handle_import_sage: entity {:?} not found", entity);
            continue;
        };
        if from_owner_id(owner.0) != msg.client_id {
            warn!("handle_import_sage: ownership mismatch for {:?}", entity);
            continue;
        }
        *sage = msg.message.data.clone();
    }
}

fn handle_import_quartz(
    mut reader: MessageReader<FromClient<ExportClientComponent<QuartzStoneData>>>,
    mut q_gear: Query<(&Owner, &mut QuartzStoneData), (Without<LocallyOwned>, With<Replicated>)>,
) {
    for msg in reader.read() {
        let entity = msg.message.entity;
        let Ok((owner, mut quartz)) = q_gear.get_mut(entity) else {
            warn!("handle_import_quartz: entity {:?} not found", entity);
            continue;
        };
        if from_owner_id(owner.0) != msg.client_id {
            warn!("handle_import_quartz: ownership mismatch for {:?}", entity);
            continue;
        }
        *quartz = msg.message.data.clone();
    }
}

/// Handles `Toggleable` for generic gear types (Thermometer, EMFMeter, etc.)
/// that have no specialist component. Flashlight/UVTorch/RedTorch are excluded
/// on the send side and will not produce these messages.
fn handle_import_toggleable(
    mut reader: MessageReader<FromClient<ExportClientComponent<Toggleable>>>,
    mut q_gear: Query<
        (&Owner, &mut Toggleable, Option<&Position>),
        (Without<LocallyOwned>, With<Replicated>),
    >,
    q_players: PlayerSoundOriginQuery,
    mut ev_replicated_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
) {
    for msg in reader.read() {
        let entity = msg.message.entity;
        let Ok((owner, mut toggleable, gear_pos)) = q_gear.get_mut(entity) else {
            warn!("handle_import_toggleable: entity {:?} not found", entity);
            continue;
        };
        if from_owner_id(owner.0) != msg.client_id {
            warn!(
                "handle_import_toggleable: ownership mismatch for {:?}",
                entity
            );
            continue;
        }
        if toggleable.is_on != msg.message.data.is_on {
            emit_gear_toggle_sound(
                &mut ev_replicated_sound,
                msg.message.data.is_on,
                entity,
                owner.0,
                gear_pos,
                &q_players,
            );
        }
        *toggleable = msg.message.data;
    }
}

// ---------------------------------------------------------------------------
// Repellent hit forwarding (dedicated server)
// ---------------------------------------------------------------------------

/// Server side: receives accumulated repellent hit data sent by pure join
/// clients each frame that their local particles register contact with the
/// ghost. Adds the reported amounts to the ghost's frame accumulators so the
/// authority `GhostSprite` reflects the actual damage.
///
/// Runs on all authority nodes. On host/single-player, no messages will arrive
/// from the pure-client path (there are no pure clients), so this is a no-op.
fn handle_repellent_hits(
    mut reader: MessageReader<FromClient<RepellentHitNetMessage>>,
    mut q_ghost: Query<&mut GhostSprite>,
) {
    for msg in reader.read() {
        let hits = msg.message.hits_this_frame;
        let misses = msg.message.misses_this_frame;
        for mut ghost in q_ghost.iter_mut() {
            ghost.repellent_hits_frame += hits;
            ghost.repellent_misses_frame += misses;
        }
        debug!(
            "handle_repellent_hits: applied hits={:.3} misses={:.3} from client {:?}",
            hits, misses, msg.client_id
        );
    }
}

/// Dedicated-server only: drives ghost repellent delta accumulation and decay
/// every frame. On host/single-player the equivalent logic runs inside the
/// authority branch of `repellent_update` (which only executes when
/// `LocalPlayerRole` is present). This system fills the gap on a dedicated
/// server where `repellent_update` never runs.
fn repellent_ghost_delta_tick(
    mut q_ghost: Query<&mut GhostSprite>,
    difficulty: Res<CurrentDifficulty>,
    time: Res<Time>,
) {
    let dt = time.delta_secs();
    for mut ghost in q_ghost.iter_mut() {
        if ghost.repellent_hits_frame >= 1.0 {
            while ghost.repellent_hits_frame >= 1.0 {
                ghost.repellent_hits += 1;
                ghost.repellent_hits_frame -= 1.0;
                ghost.rage += 0.6 * difficulty.0.ghost_rage_likelihood();
            }
            ghost.repellent_hits_delta = 1.0;
        } else {
            ghost.repellent_hits_frame = (ghost.repellent_hits_frame - dt).max(0.0);
            ghost.repellent_hits_delta -= dt;
            ghost.repellent_hits_delta = ghost
                .repellent_hits_delta
                .clamp(0.0, 1.0)
                .max(ghost.repellent_hits_frame);
        }
        if ghost.repellent_misses_frame >= 1.0 {
            while ghost.repellent_misses_frame >= 1.0 {
                ghost.repellent_misses += 1;
                ghost.repellent_misses_frame -= 1.0;
                ghost.rage += 0.6 * difficulty.0.ghost_rage_likelihood();
            }
            ghost.repellent_misses_delta = 1.0;
        } else {
            ghost.repellent_misses_frame = (ghost.repellent_misses_frame - dt).max(0.0);
            ghost.repellent_misses_delta -= dt;
            ghost.repellent_misses_delta = ghost
                .repellent_misses_delta
                .clamp(0.0, 1.0)
                .max(ghost.repellent_misses_frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource, Default)]
    struct OriginResult(Option<(Option<[f32; 3]>, bool)>);

    fn run_lookup_system(
        mut res: ResMut<OriginResult>,
        q_gear: Query<(Entity, &Owner, Option<&Position>), Without<PlayerSprite>>,
        q_players: PlayerSoundOriginQuery,
    ) {
        if let Ok((entity, owner, gear_pos)) = q_gear.single() {
            res.0 = Some(resolve_gear_sound_origin(
                entity, owner.0, gear_pos, &q_players,
            ));
        }
    }

    #[test]
    fn resolve_gear_sound_origin_uses_owning_player_position_and_in_truck() {
        let mut app = App::new();
        app.init_resource::<OriginResult>();
        app.add_systems(Update, run_lookup_system);

        let owner_id = OwnerId::Client(Entity::from_bits(42));
        let gear_entity = app
            .world_mut()
            .spawn((
                Owner(owner_id),
                Position {
                    x: 1.0,
                    y: 2.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
            ))
            .id();

        let pg = PlayerGear {
            left_hand: Some(gear_entity),
            ..default()
        };

        app.world_mut().spawn((
            PlayerSprite::new(
                Default::default(),
                unreplicon_core::network_id::NetworkId(1),
            ),
            pg,
            Owner(owner_id),
            Position {
                x: 17.5,
                y: 24.25,
                z: 0.0,
                visual_priority: 0.0,
            },
            InTruck,
        ));

        app.update();

        let got = app.world().resource::<OriginResult>().0;
        assert_eq!(got, Some((Some([17.5, 24.25, 0.0]), true)));
    }

    #[test]
    fn import_repellentflask_preserves_closed_full_state_and_emits_on_open() {
        use uninvestigation_core::ghost::GhostType;

        let mut app = App::new();
        app.add_message::<FromClient<ExportClientComponent<RepellentFlask>>>();
        app.add_message::<ToClients<ReplicatedSoundEvent>>();
        app.add_systems(Update, handle_import_repellentflask);

        let client_entity = app.world_mut().spawn_empty().id();
        let owner_id = OwnerId::Client(client_entity);

        let flask_entity = app
            .world_mut()
            .spawn((
                Replicated,
                Owner(owner_id),
                RepellentFlask {
                    liquid_content: None,
                    active: false,
                    qty: 0,
                },
            ))
            .id();

        app.world_mut().spawn((
            PlayerSprite::new(
                Default::default(),
                unreplicon_core::network_id::NetworkId(2),
            ),
            PlayerGear {
                right_hand: Some(flask_entity),
                ..default()
            },
            Owner(owner_id),
            Position {
                x: 5.0,
                y: 8.0,
                z: 0.0,
                visual_priority: 0.0,
            },
            InTruck,
        ));

        // 1. Closed non-empty flask (qty=400, active=false) stays closed and preserves 400 without u8 truncation.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_entity),
            message: ExportClientComponent {
                entity: flask_entity,
                data: RepellentFlask {
                    liquid_content: Some(GhostType::BeanSidhe),
                    active: false,
                    qty: RepellentFlask::MAX_QTY,
                },
            },
        });
        app.update();

        let flask = app.world().get::<RepellentFlask>(flask_entity).unwrap();
        assert!(!flask.active);
        assert_eq!(flask.qty, 400);
        assert_eq!(flask.liquid_content, Some(GhostType::BeanSidhe));
        let sound_events = app
            .world()
            .resource::<Messages<ToClients<ReplicatedSoundEvent>>>();
        assert!(sound_events.is_empty());

        // 2. Transition from closed -> active emits spray sound with owning player's origin & InTruck.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_entity),
            message: ExportClientComponent {
                entity: flask_entity,
                data: RepellentFlask {
                    liquid_content: Some(GhostType::BeanSidhe),
                    active: true,
                    qty: RepellentFlask::MAX_QTY,
                },
            },
        });
        app.update();

        let flask = app.world().get::<RepellentFlask>(flask_entity).unwrap();
        assert!(flask.active);
        assert_eq!(flask.qty, 400);

        let mut sound_reader = app
            .world_mut()
            .resource_mut::<Messages<ToClients<ReplicatedSoundEvent>>>()
            .drain()
            .collect::<Vec<_>>();
        assert_eq!(sound_reader.len(), 1);
        let emitted = sound_reader.pop().unwrap();
        assert_eq!(emitted.message.sound_file, "sounds/spray.ogg");
        assert_eq!(emitted.message.position, Some([5.0, 8.0, 0.0]));
        assert_eq!(
            emitted.message.zone,
            Some(untruck_core::components::in_truck::TRUCK_ACOUSTIC_ZONE)
        );
        assert_eq!(emitted.message.triggerer, owner_id);

        // 3. Subsequent frame while already active does not re-emit spray sound.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_entity),
            message: ExportClientComponent {
                entity: flask_entity,
                data: RepellentFlask {
                    liquid_content: Some(GhostType::BeanSidhe),
                    active: true,
                    qty: 350,
                },
            },
        });
        app.update();

        let flask = app.world().get::<RepellentFlask>(flask_entity).unwrap();
        assert!(flask.active);
        assert_eq!(flask.qty, 350);
        assert!(
            app.world()
                .resource::<Messages<ToClients<ReplicatedSoundEvent>>>()
                .is_empty()
        );
    }
}
