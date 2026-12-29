pub(crate) mod belt_and_backpack;

use bevy::prelude::*;
use unaudiospatial_core::components::FlatAudio;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unbehavior_core::behavior::Behavior;
use unbehavior_core::components::FloorItemCollidable;
use unboard_core::entity::GameSprite;
use unboard_core::resources::board_topology::BoardCollisionField;
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::{BELT_SLOT_COUNT, PlayerGear};
use ungear_core::drop_placement::find_drop_position;
use ungear_core::messages::{BeltAction, PlayerGearAudioMessage, RequestBeltAction};
use ungear_core::resources::backpack::BeltUiFeedbackState;
use ungear_core::resources::spawner::GearMarker;
use ungear_core::types::gear::equipment::{EquipmentPosition, Hand};
use ungear_core::types::gear::kind::GearKind;
use uninput_core::components::PlayerInput;
use unlocomotion_core::components::PlayerLocomotionState;
use unplayer_core::components::{MainPlayer, PlayerSprite};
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
    mut players: Query<(&PlayerGear, &Position, &mut PlayerInput), With<MainPlayer>>,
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

/// Resolves the drop facing direction from cursor aim, falling back to locomotion movement
/// only when cursor aim magnitude is near zero.
pub(crate) fn resolve_drop_direction(aim: &Direction, movement: &Direction) -> Direction {
    let aim_len_sq = aim.dx * aim.dx + aim.dy * aim.dy;
    if aim_len_sq.is_finite() && aim_len_sq > 1e-4 {
        let inv = aim_len_sq.sqrt().recip();
        Direction {
            dx: aim.dx * inv,
            dy: aim.dy * inv,
            dz: 0.0,
        }
    } else {
        Direction {
            dx: movement.dx,
            dy: movement.dy,
            dz: movement.dz,
        }
    }
}

pub(crate) fn queue_drop_request(
    mut players: Query<(
        &mut PlayerGear,
        &Position,
        &Direction,
        &mut PlayerInput,
        &PlayerLocomotionState,
    )>,
    mut commands: Commands,
    board_collision: Res<BoardCollisionField>,
    pickables: Query<&Position, (With<FloorItemCollidable>, Without<PlayerSprite>)>,
    mut writer_drop: MessageWriter<RequestDrop>,
) {
    for (mut player_gear, player_pos, player_dir, mut player_input, player_loco) in
        players.iter_mut()
    {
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

            let mut dropped_gear = false;
            let entity = if let Some(held) = player_gear.held_item.take() {
                player_gear.sync_legacy_mirrors();
                held.entity
            } else {
                let Some(gear_ent) = player_gear.resolved_active_hand() else {
                    continue;
                };
                player_gear.remove_entity(gear_ent);
                dropped_gear = true;
                gear_ent
            };

            // Remove LocallyOwned - the server dictates inventory slots.
            commands.entity(entity).remove::<LocallyOwned>();

            let drop_direction = resolve_drop_direction(player_dir, &player_loco.movement);
            commands
                .entity(entity)
                .insert((FloorItemCollidable, drop_pos, drop_direction));
            if dropped_gear {
                commands.entity(entity).insert((
                    DeployedGear {
                        direction: drop_direction,
                    },
                    EquipmentPosition::Deployed,
                ));
            }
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
    mut players: Query<(
        &mut PlayerGear,
        &Position,
        &mut PlayerInput,
        Option<&MainPlayer>,
    )>,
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

/// When a player dies (PlayerDiedEvent fires), despawn all their gear (Authoritative only).
pub(crate) fn despawn_gear_on_player_death(
    mut reader: MessageReader<unvitals_core::events::PlayerDiedEvent>,
    mut q_players: Query<(&PlayerSprite, &mut PlayerGear)>,
    mut commands: Commands,
    authority: Option<Res<unreplicon_core::resources::AuthorityRole>>,
) {
    if authority.is_none() {
        return;
    }

    for msg in reader.read() {
        for (sprite, mut gear) in q_players.iter_mut() {
            if sprite.network_id == msg.id {
                for e in gear.all_gear_entities() {
                    commands.entity(e).despawn();
                }
                if let Some(h) = &gear.held_item {
                    commands.entity(h.entity).despawn();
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
    app.add_systems(OnExit(UIContextState::InGame), reset_backpack_ui_on_exit);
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
            dx: 3.0,
            dy: 4.0,
            dz: 0.0,
        };
        let move_zero = Direction::zero();
        let d = resolve_drop_direction(&aim, &move_zero);
        assert!((d.dx - 0.6).abs() < 1e-4);
        assert!((d.dy - 0.8).abs() < 1e-4);
        assert_eq!(d.dz, 0.0);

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
}
