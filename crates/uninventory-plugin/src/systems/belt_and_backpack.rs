use bevy::prelude::*;
use unaudiospatial_core::components::FlatAudio;
use unboard_core::resources::board_topology::BoardCollisionField;
use ungear_core::components::core::{Battery, Electronic};
use ungear_core::components::playergear::{BELT_SLOT_COUNT, PlayerGear};
use ungear_core::drop_placement::find_drop_position;
use ungear_core::messages::{
    BackpackSwapTarget, BeltAction, RequestBackpackSwap, RequestBeltAction, RequestDropOverflow,
    RequestRummageAudio,
};
use ungear_core::resources::backpack::{
    BELT_HOLD_THRESHOLD_SECS, BackpackUiState, BeltUiFeedbackState, DEPLOY_CHANNEL_SECS,
    InventoryChannel, RUMMAGE_CHANNEL_SECS,
};
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::flashlight::Flashlight;
use uninput_core::components::PlayerInput;
use uninteraction_core::interaction::{Toggleable, Triggered};
use unlocomotion_core::components::PlayerLocomotionState;
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};
use unreplicon_core::ownership::LocallyOwned;
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;

#[derive(Default)]
pub(crate) struct BeltBackpackHoldState {
    hold_elapsed: [f32; BELT_SLOT_COUNT],
    pending_tap: [bool; BELT_SLOT_COUNT],
    deployed_this_hold: [bool; BELT_SLOT_COUNT],
    ovf_hold_elapsed: f32,
    ovf_deployed_this_hold: bool,
}

fn resolve_drop_spot(
    player_pos: &Position,
    board_collision: &BoardCollisionField,
    pickables: &Query<
        &Position,
        (
            With<unbehavior_core::components::FloorItemCollidable>,
            Without<PlayerSprite>,
        ),
    >,
) -> Option<Position> {
    let floor_positions: Vec<Position> = pickables.iter().copied().collect();
    find_drop_position(
        player_pos,
        |pos| {
            let bpos = pos.to_board_position();
            board_collision
                .0
                .get(bpos.ndidx())
                .is_some_and(|c| c.player_free)
        },
        &floor_positions,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn belt_and_backpack_system(
    mut commands: Commands,
    time: Res<Time>,
    keyboard_input: Option<Res<ButtonInput<KeyCode>>>,
    mut backpack_ui: ResMut<BackpackUiState>,
    mut feedback: Option<ResMut<BeltUiFeedbackState>>,
    mut q_player: Query<
        (
            &PlayerGear,
            &Position,
            &Direction,
            &mut PlayerInput,
            &PlayerLocomotionState,
        ),
        (With<MainPlayer>, Without<PlayerSpectating>),
    >,
    mut q_gear_item: Query<(
        &GearKind,
        Option<&mut Toggleable>,
        Option<&Flashlight>,
        Option<&Battery>,
        Option<&Electronic>,
    )>,
    board_collision: Res<BoardCollisionField>,
    pickables: Query<
        &Position,
        (
            With<unbehavior_core::components::FloorItemCollidable>,
            Without<PlayerSprite>,
        ),
    >,
    mut writer_belt: MessageWriter<RequestBeltAction>,
    mut writer_drop_overflow: MessageWriter<RequestDropOverflow>,
    mut writer_swap: MessageWriter<RequestBackpackSwap>,
    mut writer_audio: MessageWriter<RequestRummageAudio>,
    mut hold_state: Local<BeltBackpackHoldState>,
) {
    backpack_ui.escape_consumed_frame = false;

    let Ok((player_gear, player_pos, player_dir, mut player_input, player_loco)) =
        q_player.single_mut()
    else {
        return;
    };

    let dt = time.delta_secs();

    // Cancel/snap-close (Esc or Shift).
    if player_input.cancel_backpack {
        player_input.cancel_backpack = false;
        let had_rummage = matches!(
            backpack_ui.active_channel,
            Some(InventoryChannel::RummageSwap { .. })
        );
        if backpack_ui.close_and_cancel() {
            if keyboard_input
                .as_ref()
                .is_some_and(|k| k.just_pressed(KeyCode::Escape))
            {
                backpack_ui.escape_consumed_frame = true;
            }
            if had_rummage {
                writer_audio.write(RequestRummageAudio { active: false });
            }
            hold_state.pending_tap = [false; BELT_SLOT_COUNT];
            hold_state.hold_elapsed = [0.0; BELT_SLOT_COUNT];
            hold_state.deployed_this_hold = [false; BELT_SLOT_COUNT];
            hold_state.ovf_hold_elapsed = 0.0;
            hold_state.ovf_deployed_this_hold = false;
        }
    }

    // Toggle docked 2×4 Backpack overlay ([Tab] or HUD button).
    if player_input.toggle_backpack {
        player_input.toggle_backpack = false;
        if backpack_ui.is_open {
            let had_rummage = matches!(
                backpack_ui.active_channel,
                Some(InventoryChannel::RummageSwap { .. })
            );
            backpack_ui.close_and_cancel();
            if had_rummage {
                writer_audio.write(RequestRummageAudio { active: false });
            }
        } else {
            backpack_ui.is_open = true;
            backpack_ui.selected_bag_slot = None;
            backpack_ui.selected_belt_slot = None;
        }
    }

    // Helper closure for a crisp belt slot tap (selects slot if unselected, or toggles power if already selected).
    let fire_belt_tap =
        |slot: usize,
         commands: &mut Commands,
         q_gear_item: &mut Query<(
            &GearKind,
            Option<&mut Toggleable>,
            Option<&Flashlight>,
            Option<&Battery>,
            Option<&Electronic>,
        )>,
         writer_belt: &mut MessageWriter<RequestBeltAction>,
         backpack_ui: &mut BackpackUiState,
         feedback: Option<&mut BeltUiFeedbackState>,
         writer_audio: &mut MessageWriter<RequestRummageAudio>| {
            if backpack_ui.is_open {
                let target_bag = backpack_ui
                    .hovered_bag_slot
                    .or(backpack_ui.selected_bag_slot);
                if let Some(bag_slot) = target_bag {
                    let bag_occupied = player_gear
                        .backpack
                        .get(bag_slot as usize)
                        .copied()
                        .flatten()
                        .is_some();
                    let belt_occupied = player_gear.belt[slot].is_some();
                    if bag_occupied || belt_occupied {
                        backpack_ui.active_channel = Some(InventoryChannel::RummageSwap {
                            bag_slot,
                            target: BackpackSwapTarget::BeltSlot(slot as u8),
                            elapsed: 0.0,
                            duration: RUMMAGE_CHANNEL_SECS,
                        });
                        writer_audio.write(RequestRummageAudio { active: true });
                    }
                    backpack_ui.selected_bag_slot = None;
                    backpack_ui.selected_belt_slot = None;
                }
                return;
            }

            let Some(entity) = player_gear.belt[slot] else {
                // Pressing [1]-[4] on an empty belt slot while holding an OVF item clips it onto the belt.
                if player_gear.overflow_entity().is_some() {
                    writer_belt.write(RequestBeltAction {
                        slot: slot as u8,
                        action: BeltAction::DrawOrToggle,
                    });
                    if let Some(fb) = feedback {
                        fb.trigger_select(slot);
                    }
                    FlatAudio::play_ui(commands, "sounds/item-pickup-whoosh.ogg", 0.42);
                    return;
                }
                if let Some(fb) = feedback {
                    fb.trigger_empty(slot);
                }
                FlatAudio::play_ui(commands, "sounds/effects-chirp-click.ogg", 0.22);
                return;
            };

            if player_gear.active_belt_index() == Some(slot) {
                // Never double-tap-consume consumables via [1]-[4]; require explicit [R] / right-click.
                if let Ok((kind, ..)) = q_gear_item.get_mut(entity)
                    && matches!(
                        *kind,
                        GearKind::Salt
                            | GearKind::SageBundle
                            | GearKind::RepellentFlask
                            | GearKind::QuartzStone
                    )
                {
                    return;
                }
                let target_is_on =
                    if let Ok((kind, toggle_opt, flashlight_opt, battery_opt, elec_opt)) =
                        q_gear_item.get_mut(entity)
                    {
                        if *kind == GearKind::Flashlight {
                            flashlight_opt.map(|fl| {
                                fl.status.predicted_toggle_is_on(
                                    battery_opt.map_or(1.0, |b| b.level),
                                    elec_opt.map_or(0.0, |e| e.glitch_timer),
                                )
                            })
                        } else if let Some(mut toggle) = toggle_opt {
                            if !toggle.is_on && battery_opt.is_some_and(|b| b.level <= 0.0) {
                                // Block toggling a depleted (0%) battery item ON.
                                FlatAudio::play_ui(
                                    commands,
                                    "sounds/effects-chirp-click.ogg",
                                    0.22,
                                );
                                return;
                            }
                            toggle.is_on = !toggle.is_on;
                            Some(toggle.is_on)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                commands.entity(entity).insert(Triggered);
                if let Some(is_on) = target_is_on {
                    if let Some(fb) = feedback {
                        fb.trigger_power(slot, is_on, true);
                    }
                    let sound = if is_on {
                        "sounds/switch-on-1.ogg"
                    } else {
                        "sounds/switch-off-1.ogg"
                    };
                    FlatAudio::play_ui(commands, sound, 0.45);
                }
            } else {
                // Selecting a belt slot displaces any unclipped Overflow item back to the floor.
                // Verify a valid `< 1.0` drop spot exists before stripping LocallyOwned or sending RPC.
                if player_gear.overflow_entity().is_some()
                    && resolve_drop_spot(player_pos, &board_collision, &pickables).is_none()
                {
                    FlatAudio::play_ui(commands, "sounds/effects-chirp-click.ogg", 0.22);
                    return;
                }
                if let Some(ovf_ent) = player_gear.overflow_entity() {
                    commands.entity(ovf_ent).remove::<LocallyOwned>();
                }
                writer_belt.write(RequestBeltAction {
                    slot: slot as u8,
                    action: BeltAction::DrawOrToggle,
                });

                // Auto-enable non-consumable toggleable gadgets (and OFF Flashlight -> Low)
                // when switching into their [1]-[4] belt slot.
                if let Ok((kind, toggle_opt, flashlight_opt, battery_opt, _elec_opt)) =
                    q_gear_item.get_mut(entity)
                {
                    let has_battery = battery_opt.is_none_or(|b| b.level > 0.0);
                    let is_consumable_or_passive = matches!(
                        *kind,
                        GearKind::RepellentFlask
                            | GearKind::Salt
                            | GearKind::SageBundle
                            | GearKind::QuartzStone
                            | GearKind::MotionSensor
                            | GearKind::None
                    );
                    if has_battery && !is_consumable_or_passive {
                        if *kind == GearKind::Flashlight {
                            if flashlight_opt.is_some_and(|fl| {
                                fl.status
                                    == ungearitems_core::components::flashlight::FlashlightStatus::Off
                            }) {
                                commands.entity(entity).insert(Triggered);
                            }
                        } else if let Some(mut toggle) = toggle_opt
                            && !toggle.is_on
                        {
                            toggle.is_on = true;
                            commands.entity(entity).insert(Triggered);
                        }
                    }
                }

                if let Some(fb) = feedback {
                    fb.trigger_select(slot);
                }
                FlatAudio::play_ui(commands, "sounds/item-pickup-whoosh.ogg", 0.42);
            }
        };

    // Process [1]-[4] tap vs hold for deploy/drop.
    for slot in 0..BELT_SLOT_COUNT {
        let tapped = player_input.belt_tap[slot];
        let held = player_input.belt_hold[slot] || backpack_ui.mouse_belt_hold[slot];
        if tapped {
            player_input.belt_tap[slot] = false;
            if backpack_ui.is_open || !held {
                fire_belt_tap(
                    slot,
                    &mut commands,
                    &mut q_gear_item,
                    &mut writer_belt,
                    &mut backpack_ui,
                    feedback.as_deref_mut(),
                    &mut writer_audio,
                );
                hold_state.hold_elapsed[slot] = 0.0;
                hold_state.pending_tap[slot] = false;
                hold_state.deployed_this_hold[slot] = false;
                continue;
            }
            hold_state.pending_tap[slot] = true;
            hold_state.hold_elapsed[slot] = 0.0;
            hold_state.deployed_this_hold[slot] = false;
        }

        if held && !backpack_ui.is_open {
            hold_state.hold_elapsed[slot] += dt;
            if hold_state.hold_elapsed[slot] >= BELT_HOLD_THRESHOLD_SECS
                && !hold_state.deployed_this_hold[slot]
                && player_gear.belt[slot].is_some()
            {
                hold_state.pending_tap[slot] = false;
                if !matches!(
                    backpack_ui.active_channel,
                    Some(InventoryChannel::DeployBelt { slot: s, .. }) if s as usize == slot
                ) {
                    debug!("belt_and_backpack: started DeployBelt channel for slot {slot}");
                    backpack_ui.active_channel = Some(InventoryChannel::DeployBelt {
                        slot: slot as u8,
                        elapsed: 0.0,
                        duration: DEPLOY_CHANNEL_SECS,
                    });
                }
            }
        } else {
            if hold_state.pending_tap[slot] {
                hold_state.pending_tap[slot] = false;
                fire_belt_tap(
                    slot,
                    &mut commands,
                    &mut q_gear_item,
                    &mut writer_belt,
                    &mut backpack_ui,
                    feedback.as_deref_mut(),
                    &mut writer_audio,
                );
            }
            if matches!(
                backpack_ui.active_channel,
                Some(InventoryChannel::DeployBelt { slot: s, .. }) if s as usize == slot
            ) && !hold_state.deployed_this_hold[slot]
            {
                backpack_ui.active_channel = None;
            }
            hold_state.hold_elapsed[slot] = 0.0;
            hold_state.deployed_this_hold[slot] = false;
        }
    }

    // Mouse hold on Overflow HUD slot deploys the overflow item to the floor.
    if backpack_ui.mouse_overflow_hold && !backpack_ui.is_open {
        hold_state.ovf_hold_elapsed += dt;
        if hold_state.ovf_hold_elapsed >= BELT_HOLD_THRESHOLD_SECS
            && !hold_state.ovf_deployed_this_hold
            && player_gear.overflow_entity().is_some()
            && !matches!(
                backpack_ui.active_channel,
                Some(InventoryChannel::DeployOverflow { .. })
            )
        {
            backpack_ui.active_channel = Some(InventoryChannel::DeployOverflow {
                elapsed: 0.0,
                duration: DEPLOY_CHANNEL_SECS,
            });
        }
    } else {
        if matches!(
            backpack_ui.active_channel,
            Some(InventoryChannel::DeployOverflow { .. })
        ) && !hold_state.ovf_deployed_this_hold
        {
            backpack_ui.active_channel = None;
        }
        hold_state.ovf_hold_elapsed = 0.0;
        hold_state.ovf_deployed_this_hold = false;
    }

    // Advance active channel (deploy or rummage swap).
    let mut completed = None;
    if let Some(channel) = backpack_ui.active_channel.as_mut() {
        match channel {
            InventoryChannel::DeployBelt {
                elapsed, duration, ..
            }
            | InventoryChannel::DeployOverflow {
                elapsed, duration, ..
            }
            | InventoryChannel::RummageSwap {
                elapsed, duration, ..
            } => {
                *elapsed += dt;
                if *elapsed >= *duration {
                    completed = backpack_ui.active_channel.take();
                }
            }
        }
    }

    if let Some(channel) = completed {
        let drop_dir = super::resolve_drop_direction(player_dir, &player_loco.movement);
        match channel {
            InventoryChannel::DeployBelt { slot, .. } => {
                hold_state.deployed_this_hold[slot as usize] = true;
                if let Some(drop_pos) = resolve_drop_spot(player_pos, &board_collision, &pickables)
                {
                    // Wait for server confirmation before stripping LocallyOwned or inserting
                    // FloorItemCollidable / DeployedGear so a denied drop never desyncs.
                    debug!(
                        "belt_and_backpack: completing DeployBelt drop for slot {slot} at ({:.2}, {:.2}, {:.2})",
                        drop_pos.x, drop_pos.y, drop_pos.z
                    );
                    writer_belt.write(RequestBeltAction {
                        slot,
                        action: BeltAction::Drop {
                            position: [drop_pos.x, drop_pos.y, drop_pos.z],
                            direction: [drop_dir.dx, drop_dir.dy, drop_dir.dz],
                        },
                    });
                } else {
                    FlatAudio::play_ui(&mut commands, "sounds/effects-chirp-click.ogg", 0.22);
                    warn!(
                        "belt_and_backpack: DeployBelt drop for slot {slot} blocked at ({:.2}, {:.2}, {:.2})",
                        player_pos.x, player_pos.y, player_pos.z
                    );
                }
            }
            InventoryChannel::DeployOverflow { .. } => {
                hold_state.ovf_deployed_this_hold = true;
                if let Some(drop_pos) = resolve_drop_spot(player_pos, &board_collision, &pickables)
                {
                    // Wait for server confirmation before mutating entity ownership or floor tags.
                    writer_drop_overflow.write(RequestDropOverflow {
                        position: [drop_pos.x, drop_pos.y, drop_pos.z],
                        direction: [drop_dir.dx, drop_dir.dy, drop_dir.dz],
                    });
                } else {
                    FlatAudio::play_ui(&mut commands, "sounds/effects-chirp-click.ogg", 0.22);
                }
            }
            InventoryChannel::RummageSwap {
                bag_slot, target, ..
            } => {
                writer_audio.write(RequestRummageAudio { active: false });
                writer_swap.write(RequestBackpackSwap {
                    backpack_slot: bag_slot,
                    target,
                });
            }
        }
    }
}
