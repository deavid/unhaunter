pub(crate) mod belt_and_backpack;

use bevy::prelude::*;
use unaudiospatial_core::components::FlatAudio;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unbehavior_core::behavior::Behavior;
use unbehavior_core::components::FloorItemCollidable;
use unboard_core::entity::GameSprite;
use unboard_core::resources::board_topology::BoardCollisionField;
use ungear_core::components::playergear::{BELT_SLOT_COUNT, PlayerGear};
use ungear_core::drop_placement::find_drop_position;
use ungear_core::messages::{BeltAction, PlayerGearAudioMessage, RequestBeltAction};
use ungear_core::resources::backpack::BeltUiFeedbackState;
use ungear_core::resources::spawner::GearMarker;
use ungear_core::types::gear::equipment::{EquipmentPosition, Hand};
use ungear_core::types::gear::kind::GearKind;
use uninput_core::components::PlayerInput;
use unlocomotion_core::components::PlayerLocomotionState;
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};
use unreplicon_core::components::SimulationAuthorized;
use unreplicon_core::messages::{RequestDrop, RequestGrab};
use unreplicon_core::ownership::LocallyOwned;
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;

pub(crate) fn sync_inventory_position_to_holder(
    q_player: Query<(&Position, &PlayerGear), With<PlayerSprite>>,
    mut q_gear: Query<&mut Position, (With<GearMarker>, Without<PlayerSprite>)>,
) {
    for (player_pos, player_gear) in q_player.iter() {
        for e in player_gear.all_gear_entities() {
            if let Ok(mut gear_pos) = q_gear.get_mut(e) {
                *gear_pos = *player_pos;
            }
        }
    }
}

pub(crate) fn sync_held_object_position_to_holder(
    q_player: Query<(&Position, &PlayerGear), With<PlayerSprite>>,
    mut q_held: Query<&mut Position, (Without<PlayerSprite>, Without<GearMarker>)>,
) {
    for (player_pos, player_gear) in q_player.iter() {
        if let Some(mut object_pos) = player_gear
            .held_item
            .as_ref()
            .and_then(|held| q_held.get_mut(held.entity).ok())
        {
            *object_pos = *player_pos;
            object_pos.z += 0.25;
        }
    }
}

pub(crate) fn queue_pickup_request(
    mut commands: Commands,
    board_collision: Res<BoardCollisionField>,
    mut players: Query<
        (&PlayerGear, &Position, &mut PlayerInput),
        (With<MainPlayer>, Without<PlayerSpectating>),
    >,
    pickables: Query<
        (Entity, &Position, Option<&GearKind>, Option<&Behavior>),
        (Without<PlayerSprite>, With<FloorItemCollidable>),
    >,
    mut writer_grab: MessageWriter<RequestGrab>,
) {
    for (player_gear, player_pos, mut player_input) in players.iter_mut() {
        if player_input.grab {
            player_input.grab = false;
            let mut closest = None;
            let mut min_dist = 1.0;

            for (entity, pos, gear_kind, behavior) in pickables.iter() {
                let dist = player_pos.distance(pos);
                if dist < min_dist {
                    min_dist = dist;
                    closest = Some((entity, pos, gear_kind, behavior));
                }
            }

            if let Some((entity, _pos, gear_kind, behavior)) = closest {
                if gear_kind.is_some() {
                    // Belt slot first, else Overflow Hand — only strip LocallyOwned on any
                    // existing overflow item when the belt is full (so Replicon's noop_write
                    // doesn't suppress incoming Position/DeployedGear/FloorItemCollidable on displacement).
                    if player_gear.is_belt_full() && player_gear.overflow_entity().is_some() {
                        let floor_positions: Vec<Position> = pickables
                            .iter()
                            .filter(|(e, _, _, _)| *e != entity)
                            .map(|(_, p, _, _)| *p)
                            .collect();
                        if find_drop_position(
                            player_pos,
                            |p| {
                                let bpos = p.to_board_position();
                                board_collision
                                    .0
                                    .get(bpos.ndidx())
                                    .is_some_and(|c| c.player_free)
                            },
                            &floor_positions,
                        )
                        .is_none()
                        {
                            FlatAudio::play_ui(
                                &mut commands,
                                "sounds/effects-chirp-click.ogg",
                                0.22,
                            );
                            continue;
                        }
                        if let Some(ovf_ent) = player_gear.overflow_entity() {
                            commands.entity(ovf_ent).remove::<LocallyOwned>();
                        }
                    }
                    writer_grab.write(RequestGrab { entity });
                } else if let Some(behavior) = behavior
                    && behavior.p.object.pickable
                    && player_gear.held_item.is_none()
                {
                    writer_grab.write(RequestGrab { entity });
                }
            }
        }
    }
}

/// Maximum world-space aim magnitude preserved on drop (matches `FlashlightData::new`).
const MAX_DROP_DIRECTION_LEN: f32 = 400.0;

/// Resolves the drop facing direction from cursor aim, preserving its magnitude (clamped to
/// `MAX_DROP_DIRECTION_LEN`) so dropped lights and cameras keep their focused beam and FOV cone.
/// Falls back to locomotion movement only when cursor aim magnitude is near zero.
pub(crate) fn resolve_drop_direction(aim: &Direction, movement: &Direction) -> Direction {
    let aim_len_sq = aim.dx * aim.dx + aim.dy * aim.dy;
    if aim_len_sq.is_finite() && aim_len_sq > 1e-4 {
        Direction {
            dx: aim.dx,
            dy: aim.dy,
            dz: 0.0,
        }
        .with_max_dist(MAX_DROP_DIRECTION_LEN)
    } else {
        Direction {
            dx: movement.dx,
            dy: movement.dy,
            dz: movement.dz,
        }
        .with_max_dist(MAX_DROP_DIRECTION_LEN)
    }
}

pub(crate) fn queue_drop_request(
    mut players: Query<
        (
            &mut PlayerGear,
            &Position,
            &Direction,
            &mut PlayerInput,
            &PlayerLocomotionState,
        ),
        (With<MainPlayer>, Without<PlayerSpectating>),
    >,
    mut commands: Commands,
    board_collision: Res<BoardCollisionField>,
    pickables: Query<&Position, (With<FloorItemCollidable>, Without<PlayerSprite>)>,
    mut writer_drop: MessageWriter<RequestDrop>,
) {
    for (player_gear, player_pos, player_dir, mut player_input, player_loco) in players.iter_mut() {
        if player_input.drop {
            player_input.drop = false;
            let floor_positions: Vec<Position> = pickables.iter().copied().collect();
            let Some(drop_pos) = find_drop_position(
                player_pos,
                |p| {
                    let bpos = p.to_board_position();
                    board_collision
                        .0
                        .get(bpos.ndidx())
                        .is_some_and(|c| c.player_free)
                },
                &floor_positions,
            ) else {
                FlatAudio::play_ui(&mut commands, "sounds/effects-chirp-click.ogg", 0.22);
                continue;
            };

            let entity = if let Some(held) = &player_gear.held_item {
                held.entity
            } else {
                let Some(gear_ent) = player_gear.resolved_active_hand() else {
                    continue;
                };
                gear_ent
            };

            let drop_direction = resolve_drop_direction(player_dir, &player_loco.movement);
            // Wait for server confirmation before mutating PlayerGear, stripping LocallyOwned,
            // or inserting FloorItemCollidable / DeployedGear so a denied drop never desyncs.
            writer_drop.write(RequestDrop {
                entity,
                position: [drop_pos.x, drop_pos.y, drop_pos.z],
                direction: [drop_direction.dx, drop_direction.dy, drop_direction.dz],
            });
        }
    }
}

fn play_player_gear_audio(
    mut reader: MessageReader<PlayerGearAudioMessage>,
    mut audio: LocalAudioEmitter,
) {
    for msg in reader.read() {
        audio.play_audio(msg.sound_file.clone(), msg.volume, &msg.position);
    }
}

pub(crate) fn strip_visuals_from_grabbed_gear(
    mut commands: Commands,
    mut removed: RemovedComponents<ungear_core::components::deployedgear::DeployedGear>,
    q_gear: Query<(), With<GearMarker>>,
) {
    for entity in removed.read() {
        if q_gear.contains(entity) {
            commands.entity(entity).remove::<(
                Sprite,
                Transform,
                Visibility,
                GameSprite,
                unrender_std::components::sprite_layer::SpriteLayer,
                unboard_core::components::mapcolor::MapColor,
            )>();
        }
    }
}

pub(crate) fn cycle_inventory(
    mut players: Query<
        (
            &mut PlayerGear,
            &Position,
            &mut PlayerInput,
            Option<&MainPlayer>,
        ),
        (With<MainPlayer>, Without<PlayerSpectating>),
    >,
    board_collision: Res<BoardCollisionField>,
    pickables: Query<&Position, (With<FloorItemCollidable>, Without<PlayerSprite>)>,
    mut commands: Commands,
    mut writer_belt: MessageWriter<RequestBeltAction>,
    mut feedback: Option<ResMut<BeltUiFeedbackState>>,
) {
    for (mut player_gear, player_pos, mut player_input, main_player) in players.iter_mut() {
        let dir = if player_input.inventory_cycle {
            player_input.inventory_cycle = false;
            1_isize
        } else if player_input.inventory_cycle_prev {
            player_input.inventory_cycle_prev = false;
            -1_isize
        } else {
            continue;
        };

        let cur = match player_gear.active_belt_index() {
            Some(i) => i as isize,
            None if dir > 0 => -1,
            None => 0,
        };
        for step in 1..=BELT_SLOT_COUNT as isize {
            let idx = (cur + step * dir).rem_euclid(BELT_SLOT_COUNT as isize) as usize;
            if let Some(entity) = player_gear.belt[idx] {
                if player_gear.active_belt_index() == Some(idx) {
                    break;
                }
                if player_gear.overflow_entity().is_some() {
                    let floor_positions: Vec<Position> = pickables.iter().copied().collect();
                    if find_drop_position(
                        player_pos,
                        |p| {
                            let bpos = p.to_board_position();
                            board_collision
                                .0
                                .get(bpos.ndidx())
                                .is_some_and(|c| c.player_free)
                        },
                        &floor_positions,
                    )
                    .is_none()
                    {
                        if main_player.is_some() {
                            FlatAudio::play_ui(
                                &mut commands,
                                "sounds/effects-chirp-click.ogg",
                                0.22,
                            );
                        }
                        break;
                    }
                }
                let prev = player_gear.resolved_active_hand();
                let (_eq, displaced_overflow) = player_gear.draw_belt_slot(idx);
                if let Some(ovf_ent) = displaced_overflow {
                    commands.entity(ovf_ent).remove::<LocallyOwned>();
                }
                if let Some(pe) = prev
                    && Some(pe) != displaced_overflow
                {
                    commands.entity(pe).insert(EquipmentPosition::Stowed);
                }
                commands
                    .entity(entity)
                    .insert(EquipmentPosition::Hand(Hand::Right));
                writer_belt.write(RequestBeltAction {
                    slot: idx as u8,
                    action: BeltAction::DrawOrToggle,
                });
                if main_player.is_some() {
                    if let Some(fb) = feedback.as_deref_mut() {
                        fb.trigger_select(idx);
                    }
                    FlatAudio::play_ui(&mut commands, "sounds/item-pickup-whoosh.ogg", 0.42);
                }
                break;
            }
        }
    }
}

pub(crate) fn swap_hand_equipment(mut players: Query<&mut PlayerInput>) {
    // Hand swapping is retired under the type-locked tool belt spec (Left = light, Right = tool).
    for mut player_input in players.iter_mut() {
        if player_input.inventory_swap {
            player_input.inventory_swap = false;
        }
    }
}

/// When a player dies (PlayerDiedEvent fires), drop all their gear & held furniture
/// to the floor at the player's position so finite `VanGearPool` tools and map props
/// are never permanently deleted (Authoritative only).
pub(crate) fn despawn_gear_on_player_death(
    mut reader: MessageReader<unvitals_core::events::PlayerDiedEvent>,
    mut q_players: Query<(
        &PlayerSprite,
        &Position,
        Option<&Direction>,
        &mut PlayerGear,
    )>,
    mut commands: Commands,
    authority: Option<Res<unreplicon_core::resources::AuthorityRole>>,
) {
    if authority.is_none() {
        return;
    }

    for msg in reader.read() {
        for (sprite, pos, dir, mut gear) in q_players.iter_mut() {
            if sprite.network_id == msg.id {
                let drop_dir = dir.copied().unwrap_or_default();
                for e in gear.all_gear_entities() {
                    if let Ok(mut ec) = commands.get_entity(e) {
                        ec.remove::<(unreplicon_core::ownership::Owner, LocallyOwned)>()
                            .insert((
                                FloorItemCollidable,
                                *pos,
                                drop_dir,
                                ungear_core::components::deployedgear::DeployedGear {
                                    direction: drop_dir,
                                },
                                EquipmentPosition::Deployed,
                                SimulationAuthorized,
                            ));
                    }
                }
                if let Some(h) = &gear.held_item
                    && let Ok(mut ec) = commands.get_entity(h.entity)
                {
                    ec.remove::<(unreplicon_core::ownership::Owner, LocallyOwned)>()
                        .insert((FloorItemCollidable, *pos, drop_dir, SimulationAuthorized));
                }
                *gear = PlayerGear::default();
            }
        }
    }
}

fn client_sync_inventory_state(
    q_player: Query<&PlayerGear, (With<LocallyOwned>, Changed<PlayerGear>)>,
    mut commands: Commands,
) {
    for gear in q_player.iter() {
        let active = gear.resolved_active_hand();
        if let Some(e) = active {
            commands.entity(e).insert((
                EquipmentPosition::Hand(Hand::Right),
                LocallyOwned,
                SimulationAuthorized,
            ));
        }
        for e in gear.belt.iter().copied().flatten() {
            if Some(e) != active {
                commands.entity(e).insert((
                    EquipmentPosition::Stowed,
                    LocallyOwned,
                    SimulationAuthorized,
                ));
            }
        }
        for e in gear.backpack.iter().copied().flatten() {
            commands.entity(e).insert((
                EquipmentPosition::Backpacked,
                LocallyOwned,
                SimulationAuthorized,
            ));
        }
        if let Some(held) = &gear.held_item {
            commands
                .entity(held.entity)
                .insert((LocallyOwned, SimulationAuthorized));
        }
    }
}

fn client_cleanup_orphaned_shields(
    q_shielded: Query<Entity, (With<LocallyOwned>, Or<(With<GearMarker>, With<Behavior>)>)>,
    q_player: Query<&PlayerGear, With<LocallyOwned>>,
    mut commands: Commands,
) {
    let Ok(gear) = q_player.single() else {
        return;
    };

    for entity in q_shielded.iter() {
        if !gear.contains_entity(entity) {
            commands.entity(entity).remove::<LocallyOwned>();
        }
    }
}

fn cancel_inventory_channel_on_modal(
    mut backpack_ui: Option<ResMut<ungear_core::resources::backpack::BackpackUiState>>,
) {
    if let Some(bp) = backpack_ui.as_mut() {
        bp.active_channel = None;
    }
}

fn reset_backpack_ui_on_exit(
    mut backpack_ui: Option<ResMut<ungear_core::resources::backpack::BackpackUiState>>,
    mut feedback: Option<ResMut<BeltUiFeedbackState>>,
) {
    if let Some(bp) = backpack_ui.as_mut() {
        bp.close_and_cancel();
    }
    if let Some(fb) = feedback.as_mut() {
        *fb.as_mut() = BeltUiFeedbackState::default();
    }
}

pub(crate) fn app_setup(app: &mut App) {
    use uncommon_states_core::UIContextState;
    use uninput_core::states::InGameUiState;
    app.add_systems(OnExit(UIContextState::InGame), reset_backpack_ui_on_exit);
    app.add_systems(
        OnExit(InGameUiState::Running),
        cancel_inventory_channel_on_modal,
    );
    app.add_systems(
        Update,
        (
            sync_inventory_position_to_holder,
            sync_held_object_position_to_holder,
        )
            .run_if(in_state(UIContextState::InGame)),
    );
    app.add_systems(
        Update,
        belt_and_backpack::belt_and_backpack_system
            .after(uninput_core::PlayerInputSet)
            .run_if(in_state(UIContextState::InGame))
            .run_if(in_state(InGameUiState::Running))
            .run_if(resource_exists::<unreplicon_core::resources::LocalPlayerRole>),
    );
    app.add_systems(
        Update,
        (
            queue_pickup_request,
            queue_drop_request,
            cycle_inventory,
            swap_hand_equipment,
        )
            .after(uninput_core::PlayerInputSet)
            .run_if(in_state(UIContextState::InGame)),
    );
    app.add_systems(
        Update,
        play_player_gear_audio
            .run_if(in_state(UIContextState::InGame))
            .run_if(resource_exists::<unreplicon_core::resources::LocalPlayerRole>),
    );
    app.add_systems(
        Update,
        (
            client_sync_inventory_state,
            client_cleanup_orphaned_shields,
            strip_visuals_from_grabbed_gear,
            despawn_gear_on_player_death,
        )
            .run_if(in_state(UIContextState::InGame)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_drop_direction_prefers_cursor_aim_and_falls_back_to_movement() {
        let aim = Direction {
            dx: 90.0,
            dy: 120.0,
            dz: 0.0,
        };
        let move_zero = Direction::zero();
        let d = resolve_drop_direction(&aim, &move_zero);
        assert!((d.dx - 90.0).abs() < 1e-4);
        assert!((d.dy - 120.0).abs() < 1e-4);
        assert_eq!(d.dz, 0.0);

        // Extreme cursor aim clamps magnitude to MAX_DROP_DIRECTION_LEN while preserving angle.
        let far_aim = Direction {
            dx: 600.0,
            dy: 800.0,
            dz: 5.0,
        };
        let df = resolve_drop_direction(&far_aim, &move_zero);
        assert!((df.distance() - MAX_DROP_DIRECTION_LEN).abs() < 1e-3);
        assert!((df.dx / df.dy - 0.75).abs() < 1e-4);
        assert_eq!(df.dz, 0.0);

        // Near-zero cursor aim falls back to locomotion movement.
        let aim_tiny = Direction {
            dx: 0.001,
            dy: -0.001,
            dz: 0.0,
        };
        let move_dir = Direction {
            dx: 0.0,
            dy: -1.0,
            dz: 0.0,
        };
        let fallback = resolve_drop_direction(&aim_tiny, &move_dir);
        assert_eq!(fallback.dx, 0.0);
        assert_eq!(fallback.dy, -1.0);
    }

    #[test]
    fn queue_drop_request_does_not_optimistically_mutate_client_state() {
        use ndarray::Array3;
        use unboard_core::types::fielddata::CollisionFieldData;
        use ungear_core::components::deployedgear::DeployedGear;

        let mut app = App::new();
        let cell = CollisionFieldData {
            player_free: true,
            ..Default::default()
        };
        app.insert_resource(BoardCollisionField(Array3::from_elem((8, 8, 1), cell)));
        app.add_message::<RequestDrop>();
        app.add_systems(Update, queue_drop_request);

        let item = app.world_mut().spawn(LocallyOwned).id();
        let mut pg = PlayerGear::default();
        pg.set_belt_slot(0, Some(item));
        pg.draw_belt_slot(0);

        let input = PlayerInput {
            drop: true,
            ..Default::default()
        };

        let player = app
            .world_mut()
            .spawn((
                MainPlayer,
                pg,
                Position::new_i64(2, 2, 0),
                Direction {
                    dx: 1.0,
                    dy: 0.0,
                    dz: 0.0,
                },
                input,
                PlayerLocomotionState::default(),
            ))
            .id();

        app.update();

        // RequestDrop was sent, but client state was NOT mutated prematurely.
        let drops: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<RequestDrop>>()
            .drain()
            .collect();
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].entity, item);

        let pg = app.world().get::<PlayerGear>(player).unwrap();
        assert_eq!(pg.belt[0], Some(item));
        assert!(app.world().get::<LocallyOwned>(item).is_some());
        assert!(app.world().get::<FloorItemCollidable>(item).is_none());
        assert!(app.world().get::<DeployedGear>(item).is_none());
        assert!(app.world().get::<EquipmentPosition>(item).is_none());
    }

    #[test]
    fn player_death_drops_gear_and_held_item_instead_of_despawning() {
        let mut app = App::new();
        app.insert_resource(unreplicon_core::resources::AuthorityRole);
        app.add_message::<unvitals_core::events::PlayerDiedEvent>();
        app.add_systems(Update, despawn_gear_on_player_death);

        let tool = app.world_mut().spawn(LocallyOwned).id();
        let prop = app.world_mut().spawn(LocallyOwned).id();
        let mut pg = PlayerGear::default();
        pg.set_belt_slot(0, Some(tool));
        pg.held_item = Some(ungear_core::components::playergear::HeldObject { entity: prop });

        let sprite = PlayerSprite::new(
            Default::default(),
            unreplicon_core::network_id::NetworkId(7),
        );
        let player = app
            .world_mut()
            .spawn((sprite, Position::new_i64(4, 5, 0), pg))
            .id();

        app.world_mut()
            .write_message(unvitals_core::events::PlayerDiedEvent {
                id: unreplicon_core::network_id::NetworkId(7),
            });
        app.update();

        assert!(
            app.world().get_entity(tool).is_ok(),
            "finite VanGearPool tool must not despawn"
        );
        assert!(
            app.world().get_entity(prop).is_ok(),
            "held map prop must not despawn"
        );
        assert!(app.world().get::<FloorItemCollidable>(tool).is_some());
        assert!(app.world().get::<FloorItemCollidable>(prop).is_some());
        assert!(app.world().get::<LocallyOwned>(tool).is_none());
        assert!(
            app.world()
                .get::<PlayerGear>(player)
                .unwrap()
                .all_gear_entities()
                .is_empty()
        );
    }
}
