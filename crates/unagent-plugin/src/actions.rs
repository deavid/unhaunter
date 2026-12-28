use crate::http_bridge::AgentCommandQueues;
use crate::perception::build_button_label;
use crate::timeline::MissionTimeline;
use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use unagent_core::{ActionResponse, PlayerAction, TimelineCategory, TimelineEvent};
use unboard_core::entity::GameSprite;
use unboard_core::resources::visibility_data::VisibilityData;
use ungear_core::components::playergear::{BELT_SLOT_COUNT, PlayerGear};
use ungear_core::messages::{BackpackSwapTarget, RequestRummageAudio};
use ungear_core::resources::backpack::{
    BackpackUiState, InventoryChannel, RUMMAGE_CHANNEL_SECS,
};
use uninput_core::components::PlayerInput;
use unmenu_core::components::{MenuItemDisabled, MenuItemInteractive};
use unnavigation_core::components::waypoint::{
    Waypoint, WaypointOwner, WaypointQueue, WaypointType,
};
use unnavigation_core::pathfinding::Pathfinder;
use unplayer_core::components::{MainPlayer, PlayerSprite};
use unspatial_core::{direction::Direction, position::Position};
use untruck_core::components::{
    truck_tab::TruckTab, truck_ui_button::TruckUIButton, truck_ui_markers::VanLoadoutButton,
};
use untruck_core::types::tab::TabState;

#[derive(Resource, Default)]
pub(crate) struct AgentActionState {
    pub(crate) pending_button_presses: Vec<(Entity, Option<f32>, bool)>,
    pub(crate) pending_button_releases: Vec<(Entity, f32, bool, bool)>,
    pub(crate) pending_truck_tab_none: Vec<Entity>,
    pub(crate) pending_key_presses: Vec<KeyCode>,
    pub(crate) pending_key_hold_starts: Vec<(KeyCode, f32)>,
    pub(crate) pending_key_holds: Vec<(KeyCode, f32)>,
    pub(crate) pending_key_releases: Vec<(KeyCode, u8)>,
    pub(crate) active_move_dir: Option<(Vec2, bool, f32)>,
    pub(crate) waypoint_run: bool,
}

#[derive(SystemParam)]
pub(crate) struct InventoryActionParams<'w, 's> {
    backpack_ui: Option<ResMut<'w, BackpackUiState>>,
    writer_audio: MessageWriter<'w, RequestRummageAudio>,
    q_gear: Query<'w, 's, &'static PlayerGear, (With<PlayerSprite>, With<MainPlayer>)>,
    q_positions: Query<'w, 's, &'static Position>,
}

#[derive(SystemParam)]
pub(crate) struct UiLookupParams<'w, 's> {
    q_children: Query<'w, 's, &'static Children>,
    q_text: Query<'w, 's, &'static Text>,
    q_nodes: Query<'w, 's, &'static Node>,
    q_parents: Query<'w, 's, &'static ChildOf>,
}

type ActionButtonQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Interaction,
        Option<&'static MenuItemInteractive>,
        Option<&'static MenuItemDisabled>,
        Option<&'static TruckUIButton>,
        Option<&'static TruckTab>,
        Option<&'static VanLoadoutButton>,
        Option<&'static Children>,
        Option<&'static InheritedVisibility>,
    ),
    Or<(With<Button>, With<TruckTab>, With<MenuItemInteractive>)>,
>;

pub(crate) fn inject_pending_key_presses(
    mut state: ResMut<AgentActionState>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut ev_keyboard: MessageWriter<KeyboardInput>,
    q_window: Query<Entity, With<PrimaryWindow>>,
) {
    let window = q_window.iter().next().unwrap_or(Entity::PLACEHOLDER);
    let presses = std::mem::take(&mut state.pending_key_presses);
    for kc in presses {
        keys.press(kc);
        let (logical_key, text) = key_code_to_logical_and_text(kc);
        ev_keyboard.write(KeyboardInput {
            key_code: kc,
            logical_key,
            state: ButtonState::Pressed,
            text: text.map(Into::into),
            repeat: false,
            window,
        });
        state.pending_key_releases.push((kc, 2));
    }
    let hold_starts = std::mem::take(&mut state.pending_key_hold_starts);
    for (kc, secs) in hold_starts {
        keys.press(kc);
        let (logical_key, text) = key_code_to_logical_and_text(kc);
        ev_keyboard.write(KeyboardInput {
            key_code: kc,
            logical_key,
            state: ButtonState::Pressed,
            text: text.map(Into::into),
            repeat: false,
            window,
        });
        state.pending_key_holds.push((kc, secs));
    }
}

/// Apply queued UI button presses and keep explicit holds pressed *after*
/// `bevy::ui::UiSystems::Focus` so `ui_focus_system` does not overwrite them
/// before `Update` button/hold systems observe `Interaction::Pressed`.
pub(crate) fn inject_pending_button_presses(
    real_time: Res<Time<Real>>,
    mut state: ResMut<AgentActionState>,
    mut q_interactions: Query<&mut Interaction>,
) {
    let dt = real_time.delta_secs();

    // Finish TruckTab Hovered -> None transitions.
    for tab_entity in state.pending_truck_tab_none.drain(..) {
        if let Ok(mut interaction) = q_interactions.get_mut(tab_entity) {
            *interaction = Interaction::None;
        }
    }

    // Advance ongoing button presses/holds (re-assert Pressed for explicit holds).
    let pending_buttons = std::mem::take(&mut state.pending_button_releases);
    let mut still_pending_buttons = Vec::with_capacity(pending_buttons.len());
    for (entity, mut remaining, is_truck_tab, is_hold) in pending_buttons {
        remaining -= dt;
        if remaining <= 0.0 {
            if let Ok(mut interaction) = q_interactions.get_mut(entity) {
                if is_truck_tab {
                    *interaction = Interaction::Hovered;
                    state.pending_truck_tab_none.push(entity);
                } else {
                    *interaction = Interaction::None;
                }
            }
        } else {
            if is_hold && let Ok(mut interaction) = q_interactions.get_mut(entity) {
                *interaction = Interaction::Pressed;
            }
            still_pending_buttons.push((entity, remaining, is_truck_tab, is_hold));
        }
    }
    state.pending_button_releases = still_pending_buttons;

    // Fire newly queued button clicks right after UiSystems::Focus.
    let presses = std::mem::take(&mut state.pending_button_presses);
    for (entity, hold_secs, is_truck_tab) in presses {
        if let Ok(mut interaction) = q_interactions.get_mut(entity) {
            *interaction = Interaction::Pressed;
            let is_hold = hold_secs.is_some();
            let duration = hold_secs.unwrap_or(0.0);
            state
                .pending_button_releases
                .push((entity, duration, is_truck_tab, is_hold));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_agent_actions(
    mut commands: Commands,
    real_time: Res<Time<Real>>,
    virtual_time: Res<Time<Virtual>>,
    mut queues: ResMut<AgentCommandQueues>,
    mut state: ResMut<AgentActionState>,
    mut timeline: ResMut<MissionTimeline>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut ev_keyboard: MessageWriter<KeyboardInput>,
    q_window: Query<Entity, With<PrimaryWindow>>,
    mut q_buttons: ActionButtonQuery,
    ui_lookup: UiLookupParams,
    mut q_player: Query<
        (
            Entity,
            &Position,
            &mut Direction,
            &mut PlayerInput,
            &mut WaypointQueue,
            Option<&VisibilityData>,
        ),
        (With<PlayerSprite>, With<MainPlayer>),
    >,
    q_existing_waypoints: Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    pathfinder: Option<Pathfinder>,
    mut inv: InventoryActionParams,
) {
    let dt = real_time.delta_secs();
    let vdt = virtual_time.delta_secs();

    // 0. Advance timed key holds (e.g. HoldDropBeltSlot).
    let mut still_held = Vec::with_capacity(state.pending_key_holds.len());
    let pending_holds = std::mem::take(&mut state.pending_key_holds);
    for (kc, mut remaining) in pending_holds {
        remaining -= vdt;
        if remaining <= 0.0 {
            state.pending_key_releases.push((kc, 1));
        } else {
            still_held.push((kc, remaining));
        }
    }
    state.pending_key_holds = still_held;

    // 1. Advance pending key releases.
    let window = q_window.iter().next().unwrap_or(Entity::PLACEHOLDER);
    let mut still_pending_keys = Vec::with_capacity(state.pending_key_releases.len());
    for (kc, mut frames) in state.pending_key_releases.drain(..) {
        if frames <= 1 {
            keys.release(kc);
            let (logical_key, _) = key_code_to_logical_and_text(kc);
            ev_keyboard.write(KeyboardInput {
                key_code: kc,
                logical_key,
                state: ButtonState::Released,
                text: None,
                repeat: false,
                window,
            });
        } else {
            frames -= 1;
            still_pending_keys.push((kc, frames));
        }
    }
    state.pending_key_releases = still_pending_keys;

    // 4. Apply ongoing active_move_dir or waypoint_run to the local player.
    if let Some((_, _, _, mut player_input, waypoint_queue, _)) = q_player.iter_mut().next() {
        if let Some((dir, run, mut remaining)) = state.active_move_dir {
            player_input.movement = dir;
            player_input.run = run;
            remaining -= dt;
            if remaining <= 0.0 {
                state.active_move_dir = None;
                player_input.movement = Vec2::ZERO;
                player_input.run = false;
            } else {
                state.active_move_dir = Some((dir, run, remaining));
            }
        } else if state.waypoint_run {
            if waypoint_queue.is_empty() {
                state.waypoint_run = false;
            } else {
                player_input.run = true;
            }
        }
    }

    // 5. Process queued PlayerActions.
    while let Some((action, reply)) = queues.actions.pop_front() {
        let resp = match action {
            PlayerAction::ClickButton {
                entity_bits,
                label,
                hold_secs,
            } => handle_click_button(
                entity_bits,
                label,
                hold_secs,
                virtual_time.elapsed_secs_f64(),
                &mut state,
                &mut timeline,
                &mut q_buttons,
                &ui_lookup,
            ),
            PlayerAction::PressKey { key } => match parse_key_code(&key) {
                Some(kc) => {
                    state.pending_key_presses.push(kc);
                    ActionResponse {
                        ok: true,
                        detail: format!("queued key press {:?}", kc),
                    }
                }
                None => ActionResponse {
                    ok: false,
                    detail: format!("unknown key '{}'", key),
                },
            },
            PlayerAction::MoveTo { x, y, z, run } => {
                if let Some((
                    player_entity,
                    player_pos,
                    _dir,
                    mut player_input,
                    mut waypoint_queue,
                    vis_data,
                )) = q_player.iter_mut().next()
                {
                    state.active_move_dir = None;
                    clear_waypoints(
                        &mut commands,
                        &q_existing_waypoints,
                        &mut waypoint_queue,
                    );

                    let target_pos = Position {
                        x,
                        y,
                        z: z.unwrap_or(player_pos.z),
                        visual_priority: 0.0,
                    };

                    let path = pathfinder
                        .as_ref()
                        .zip(vis_data)
                        .map(|(pf, vis)| pf.find_path(*player_pos, target_pos, vis))
                        .unwrap_or_default();

                    if path.len() > 1 {
                        for (i, board_pos) in path.iter().skip(1).enumerate() {
                            spawn_waypoint(
                                &mut commands,
                                player_entity,
                                board_pos.to_position(),
                                WaypointType::MoveTo,
                                i as u32,
                                &mut waypoint_queue,
                            );
                        }
                    } else {
                        spawn_waypoint(
                            &mut commands,
                            player_entity,
                            target_pos,
                            WaypointType::MoveTo,
                            0,
                            &mut waypoint_queue,
                        );
                    }

                    let want_run = run.unwrap_or(false);
                    state.waypoint_run = want_run;
                    player_input.run = want_run;

                    ActionResponse {
                        ok: true,
                        detail: format!(
                            "navigating to ({:.2}, {:.2}, {:.2}) with {} waypoints",
                            target_pos.x,
                            target_pos.y,
                            target_pos.z,
                            waypoint_queue.0.len()
                        ),
                    }
                } else {
                    ActionResponse {
                        ok: false,
                        detail: "no local player entity".to_string(),
                    }
                }
            }
            PlayerAction::MoveDirection {
                dx,
                dy,
                run,
                duration_secs,
            } => {
                if let Some((_player_entity, _pos, _dir, mut player_input, mut waypoint_queue, _)) =
                    q_player.iter_mut().next()
                {
                    clear_waypoints(
                        &mut commands,
                        &q_existing_waypoints,
                        &mut waypoint_queue,
                    );
                    state.waypoint_run = false;

                    let dir_vec = Vec2::new(dx, dy).normalize_or_zero();
                    let want_run = run.unwrap_or(false);
                    let duration = duration_secs.max(0.0);
                    if duration > 0.0 && dir_vec != Vec2::ZERO {
                        state.active_move_dir = Some((dir_vec, want_run, duration));
                        player_input.movement = dir_vec;
                        player_input.run = want_run;
                    } else {
                        state.active_move_dir = None;
                        player_input.movement = Vec2::ZERO;
                        player_input.run = false;
                    }

                    ActionResponse {
                        ok: true,
                        detail: format!(
                            "moving dir=({:.2}, {:.2}) run={} for {:.2}s",
                            dir_vec.x, dir_vec.y, want_run, duration
                        ),
                    }
                } else {
                    ActionResponse {
                        ok: false,
                        detail: "no local player entity".to_string(),
                    }
                }
            }
            PlayerAction::AimAt { dx, dy } => {
                if let Some((_e, _pos, mut dir, mut player_input, _, _)) =
                    q_player.iter_mut().next()
                {
                    let v = Vec2::new(dx, dy).normalize_or_zero();
                    player_input.aim_direction = v;
                    if v != Vec2::ZERO {
                        dir.dx = v.x;
                        dir.dy = v.y;
                        dir.dz = 0.0;
                    }
                    ActionResponse {
                        ok: true,
                        detail: format!("aimed at ({:.2}, {:.2})", v.x, v.y),
                    }
                } else {
                    ActionResponse {
                        ok: false,
                        detail: "no local player entity".to_string(),
                    }
                }
            }
            PlayerAction::Interact { entity_bits } => {
                if let Some((
                    player_entity,
                    player_pos,
                    _dir,
                    mut player_input,
                    mut waypoint_queue,
                    vis_data,
                )) = q_player.iter_mut().next()
                {
                    if let Some(bits) = entity_bits {
                        let target_entity = Entity::from_bits(bits);
                        if let Ok(&target_pos) = inv.q_positions.get(target_entity) {
                            let dist = player_pos.distance(&target_pos);
                            if dist > 1.4 {
                                state.active_move_dir = None;
                                state.waypoint_run = false;
                                clear_waypoints(
                                    &mut commands,
                                    &q_existing_waypoints,
                                    &mut waypoint_queue,
                                );

                                let path = pathfinder
                                    .as_ref()
                                    .zip(vis_data)
                                    .map(|(pf, vis)| {
                                        pf.find_path_to_interactive(*player_pos, target_pos, vis)
                                    })
                                    .unwrap_or_default();

                                if path.len() > 1 {
                                    let len = path.len();
                                    for (i, board_pos) in path.iter().skip(1).enumerate() {
                                        if i == len - 2 {
                                            spawn_waypoint(
                                                &mut commands,
                                                player_entity,
                                                target_pos,
                                                WaypointType::Interact(target_entity),
                                                i as u32,
                                                &mut waypoint_queue,
                                            );
                                        } else {
                                            spawn_waypoint(
                                                &mut commands,
                                                player_entity,
                                                board_pos.to_position(),
                                                WaypointType::MoveTo,
                                                i as u32,
                                                &mut waypoint_queue,
                                            );
                                        }
                                    }
                                } else {
                                    spawn_waypoint(
                                        &mut commands,
                                        player_entity,
                                        target_pos,
                                        WaypointType::Interact(target_entity),
                                        0,
                                        &mut waypoint_queue,
                                    );
                                }

                                ActionResponse {
                                    ok: true,
                                    detail: format!(
                                        "navigating to interact with entity {} (dist={:.2})",
                                        bits, dist
                                    ),
                                }
                            } else {
                                player_input.interact = true;
                                ActionResponse {
                                    ok: true,
                                    detail: format!("interacted immediately (dist={:.2})", dist),
                                }
                            }
                        } else {
                            ActionResponse {
                                ok: false,
                                detail: format!("target entity {} not found or has no Position", bits),
                            }
                        }
                    } else {
                        player_input.interact = true;
                        ActionResponse {
                            ok: true,
                            detail: "triggered interact".to_string(),
                        }
                    }
                } else {
                    ActionResponse {
                        ok: false,
                        detail: "no local player entity".to_string(),
                    }
                }
            }
            PlayerAction::UseLeftHand => set_player_flag(&mut q_player, "use_left_hand", |i| {
                i.use_left_hand = true;
            }),
            PlayerAction::UseRightHand => set_player_flag(&mut q_player, "use_right_hand", |i| {
                i.use_right_hand = true;
            }),
            PlayerAction::CycleInventory { prev } => {
                if prev.unwrap_or(false) {
                    set_player_flag(&mut q_player, "inventory_cycle_prev", |i| {
                        i.inventory_cycle_prev = true;
                    })
                } else {
                    set_player_flag(&mut q_player, "inventory_cycle", |i| {
                        i.inventory_cycle = true;
                    })
                }
            }
            PlayerAction::SwapHands => set_player_flag(&mut q_player, "inventory_swap", |i| {
                i.inventory_swap = true;
            }),
            PlayerAction::TapBeltSlot { slot } => {
                if (slot as usize) < BELT_SLOT_COUNT {
                    set_player_flag(&mut q_player, "belt_tap", |i| {
                        i.belt_tap[slot as usize] = true;
                        i.belt_hold[slot as usize] = false;
                    })
                } else {
                    ActionResponse {
                        ok: false,
                        detail: format!("belt slot {slot} out of range 0..{BELT_SLOT_COUNT}"),
                    }
                }
            }
            PlayerAction::HoldDropBeltSlot { slot, hold_secs } => {
                let kc = match slot {
                    0 => Some(KeyCode::Digit1),
                    1 => Some(KeyCode::Digit2),
                    2 => Some(KeyCode::Digit3),
                    3 => Some(KeyCode::Digit4),
                    _ => None,
                };
                if let Some(kc) = kc {
                    state
                        .pending_key_hold_starts
                        .push((kc, hold_secs.max(0.05)));
                    ActionResponse {
                        ok: true,
                        detail: format!("holding belt slot {slot} ({kc:?}) for {hold_secs:.2}s"),
                    }
                } else {
                    ActionResponse {
                        ok: false,
                        detail: format!("belt slot {slot} out of range 0..{BELT_SLOT_COUNT}"),
                    }
                }
            }
            PlayerAction::ToggleBackpack => {
                set_player_flag(&mut q_player, "toggle_backpack", |i| {
                    i.toggle_backpack = true;
                })
            }
            PlayerAction::SwapBackpackBelt {
                bag_slot,
                belt_slot,
            } => {
                let Some(bp) = inv.backpack_ui.as_deref_mut() else {
                    let _ = reply.send(ActionResponse {
                        ok: false,
                        detail: "BackpackUiState resource missing".to_string(),
                    });
                    continue;
                };
                let Some(gear) = inv.q_gear.iter().next() else {
                    let _ = reply.send(ActionResponse {
                        ok: false,
                        detail: "no local PlayerGear".to_string(),
                    });
                    continue;
                };
                if !bp.is_open {
                    ActionResponse {
                        ok: false,
                        detail: "backpack is closed".to_string(),
                    }
                } else if (belt_slot as usize) >= BELT_SLOT_COUNT
                    || (bag_slot as usize) >= gear.backpack.len()
                {
                    ActionResponse {
                        ok: false,
                        detail: format!(
                            "slot out of range (bag_slot={bag_slot}, belt_slot={belt_slot})"
                        ),
                    }
                } else {
                    bp.active_channel = Some(InventoryChannel::RummageSwap {
                        bag_slot,
                        target: BackpackSwapTarget::BeltSlot(belt_slot),
                        elapsed: 0.0,
                        duration: RUMMAGE_CHANNEL_SECS,
                    });
                    inv.writer_audio.write(RequestRummageAudio { active: true });
                    ActionResponse {
                        ok: true,
                        detail: format!(
                            "started rummage swap bag[{bag_slot}] <-> belt[{belt_slot}]"
                        ),
                    }
                }
            }
            PlayerAction::TuckOverflowToBackpack { bag_slot } => {
                let Some(bp) = inv.backpack_ui.as_deref_mut() else {
                    let _ = reply.send(ActionResponse {
                        ok: false,
                        detail: "BackpackUiState resource missing".to_string(),
                    });
                    continue;
                };
                let Some(gear) = inv.q_gear.iter().next() else {
                    let _ = reply.send(ActionResponse {
                        ok: false,
                        detail: "no local PlayerGear".to_string(),
                    });
                    continue;
                };
                if !bp.is_open {
                    ActionResponse {
                        ok: false,
                        detail: "backpack is closed".to_string(),
                    }
                } else if (bag_slot as usize) >= gear.backpack.len() {
                    ActionResponse {
                        ok: false,
                        detail: format!("bag_slot {bag_slot} out of range"),
                    }
                } else if gear.overflow_entity().is_some() {
                    if gear
                        .backpack
                        .get(bag_slot as usize)
                        .copied()
                        .flatten()
                        .is_some()
                    {
                        ActionResponse {
                            ok: false,
                            detail: format!("backpack slot {bag_slot} is occupied"),
                        }
                    } else {
                        bp.active_channel = Some(InventoryChannel::RummageSwap {
                            bag_slot,
                            target: BackpackSwapTarget::Overflow,
                            elapsed: 0.0,
                            duration: RUMMAGE_CHANNEL_SECS,
                        });
                        inv.writer_audio.write(RequestRummageAudio { active: true });
                        ActionResponse {
                            ok: true,
                            detail: format!("started tuck overflow -> bag[{bag_slot}]"),
                        }
                    }
                } else {
                    ActionResponse {
                        ok: false,
                        detail: "no overflow item held".to_string(),
                    }
                }
            }
            PlayerAction::CancelBackpack => {
                set_player_flag(&mut q_player, "cancel_backpack", |i| {
                    i.cancel_backpack = true;
                })
            }
            PlayerAction::Grab => set_player_flag(&mut q_player, "grab", |i| {
                i.grab = true;
            }),
            PlayerAction::Drop => set_player_flag(&mut q_player, "drop", |i| {
                i.drop = true;
            }),
            PlayerAction::Hide => set_player_flag(&mut q_player, "hide", |i| {
                i.hide_requested = true;
            }),
            PlayerAction::Unhide => set_player_flag(&mut q_player, "unhide", |i| {
                i.unhide_requested = true;
            }),
            PlayerAction::Stop => {
                state.active_move_dir = None;
                state.waypoint_run = false;
                if let Some((_, _, _, mut player_input, mut waypoint_queue, _)) =
                    q_player.iter_mut().next()
                {
                    clear_waypoints(&mut commands, &q_existing_waypoints, &mut waypoint_queue);
                    player_input.movement = Vec2::ZERO;
                    player_input.run = false;
                    ActionResponse {
                        ok: true,
                        detail: "stopped movement and cleared waypoints".to_string(),
                    }
                } else {
                    ActionResponse {
                        ok: true,
                        detail: "stopped".to_string(),
                    }
                }
            }
        };

        let _ = reply.send(resp);
    }
}

fn is_hidden_by_display_none(
    entity: Entity,
    q_nodes: &Query<&Node>,
    q_parents: &Query<&ChildOf>,
) -> bool {
    let mut current = entity;
    loop {
        if q_nodes
            .get(current)
            .is_ok_and(|node| node.display == Display::None)
        {
            return true;
        }
        let Ok(parent) = q_parents.get(current) else {
            return false;
        };
        current = parent.parent();
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_click_button(
    entity_bits: Option<u64>,
    label: Option<String>,
    hold_secs: Option<f32>,
    app_secs: f64,
    state: &mut AgentActionState,
    timeline: &mut MissionTimeline,
    q_buttons: &mut ActionButtonQuery,
    ui_lookup: &UiLookupParams,
) -> ActionResponse {
    let needle = label.as_deref().map(|s| s.to_lowercase());
    let mut matched: Option<(Entity, String, &'static str, bool, bool)> = None;

    for (entity, _interaction, mi, mi_disabled, tbtn, tab, van_btn, children, inherited_vis) in
        q_buttons.iter()
    {
        if inherited_vis.is_some_and(|v| *v == InheritedVisibility::HIDDEN)
            || is_hidden_by_display_none(entity, &ui_lookup.q_nodes, &ui_lookup.q_parents)
        {
            continue;
        }

        let btn_label = build_button_label(
            entity,
            children,
            mi,
            tbtn,
            tab,
            van_btn,
            &ui_lookup.q_children,
            &ui_lookup.q_text,
        );
        let is_match = if let Some(bits) = entity_bits {
            entity.to_bits() == bits
        } else if let Some(ref n) = needle {
            btn_label.to_lowercase().contains(n)
        } else {
            false
        };

        if is_match {
            let kind = if van_btn.is_some() {
                "loadout_button"
            } else if tab.is_some() {
                "truck_tab"
            } else if tbtn.is_some() {
                "truck_button"
            } else if mi.is_some() {
                "menu_item"
            } else {
                "button"
            };
            let disabled = mi_disabled.is_some()
                || tbtn.is_some_and(|b| b.disabled)
                || tab.is_some_and(|t| matches!(t.state, TabState::Disabled));
            matched = Some((entity, btn_label, kind, tab.is_some(), disabled));
            break;
        }
    }

    let Some((entity, btn_label, btn_kind, is_truck_tab, disabled)) = matched else {
        return ActionResponse {
            ok: false,
            detail: "no matching visible button found".to_string(),
        };
    };

    if disabled {
        return ActionResponse {
            ok: false,
            detail: format!("button '{}' is disabled", btn_label),
        };
    }

    state
        .pending_button_presses
        .push((entity, hold_secs, is_truck_tab));
    timeline.push(
        app_secs,
        TimelineCategory::Ui,
        TimelineEvent::UiClick {
            label: btn_label.clone(),
            kind: btn_kind.to_string(),
        },
    );
    ActionResponse {
        ok: true,
        detail: format!("clicked button '{}'", btn_label),
    }
}

fn set_player_flag(
    q_player: &mut Query<
        (
            Entity,
            &Position,
            &mut Direction,
            &mut PlayerInput,
            &mut WaypointQueue,
            Option<&VisibilityData>,
        ),
        (With<PlayerSprite>, With<MainPlayer>),
    >,
    name: &str,
    setter: impl FnOnce(&mut PlayerInput),
) -> ActionResponse {
    if let Some((_, _, _, mut player_input, _, _)) = q_player.iter_mut().next() {
        setter(&mut player_input);
        ActionResponse {
            ok: true,
            detail: format!("triggered {}", name),
        }
    } else {
        ActionResponse {
            ok: false,
            detail: "no local player entity".to_string(),
        }
    }
}

pub(crate) fn clear_waypoints(
    commands: &mut Commands,
    q_existing_waypoints: &Query<Entity, (With<Waypoint>, With<WaypointOwner>)>,
    waypoint_queue: &mut WaypointQueue,
) {
    for &wp in &waypoint_queue.0 {
        if q_existing_waypoints.contains(wp) {
            commands.entity(wp).despawn();
        }
    }
    waypoint_queue.clear();
}

pub(crate) fn spawn_waypoint(
    commands: &mut Commands,
    player_entity: Entity,
    pos: Position,
    waypoint_type: WaypointType,
    order: u32,
    waypoint_queue: &mut WaypointQueue,
) {
    let wp_entity = commands
        .spawn((
            pos,
            GameSprite,
            Waypoint {
                waypoint_type,
                order,
            },
            WaypointOwner(player_entity),
        ))
        .id();
    waypoint_queue.push(wp_entity);
}

fn key_code_to_logical_and_text(kc: KeyCode) -> (Key, Option<&'static str>) {
    match kc {
        KeyCode::Enter => (Key::Enter, None),
        KeyCode::Escape => (Key::Escape, None),
        KeyCode::Backspace => (Key::Backspace, None),
        KeyCode::Tab => (Key::Tab, None),
        KeyCode::Space => (Key::Space, Some(" ")),
        KeyCode::ArrowUp => (Key::ArrowUp, None),
        KeyCode::ArrowDown => (Key::ArrowDown, None),
        KeyCode::ArrowLeft => (Key::ArrowLeft, None),
        KeyCode::ArrowRight => (Key::ArrowRight, None),
        KeyCode::KeyA => (Key::Character("a".into()), Some("a")),
        KeyCode::KeyB => (Key::Character("b".into()), Some("b")),
        KeyCode::KeyC => (Key::Character("c".into()), Some("c")),
        KeyCode::KeyD => (Key::Character("d".into()), Some("d")),
        KeyCode::KeyE => (Key::Character("e".into()), Some("e")),
        KeyCode::KeyF => (Key::Character("f".into()), Some("f")),
        KeyCode::KeyG => (Key::Character("g".into()), Some("g")),
        KeyCode::KeyH => (Key::Character("h".into()), Some("h")),
        KeyCode::KeyI => (Key::Character("i".into()), Some("i")),
        KeyCode::KeyJ => (Key::Character("j".into()), Some("j")),
        KeyCode::KeyK => (Key::Character("k".into()), Some("k")),
        KeyCode::KeyL => (Key::Character("l".into()), Some("l")),
        KeyCode::KeyM => (Key::Character("m".into()), Some("m")),
        KeyCode::KeyN => (Key::Character("n".into()), Some("n")),
        KeyCode::KeyO => (Key::Character("o".into()), Some("o")),
        KeyCode::KeyP => (Key::Character("p".into()), Some("p")),
        KeyCode::KeyQ => (Key::Character("q".into()), Some("q")),
        KeyCode::KeyR => (Key::Character("r".into()), Some("r")),
        KeyCode::KeyS => (Key::Character("s".into()), Some("s")),
        KeyCode::KeyT => (Key::Character("t".into()), Some("t")),
        KeyCode::KeyU => (Key::Character("u".into()), Some("u")),
        KeyCode::KeyV => (Key::Character("v".into()), Some("v")),
        KeyCode::KeyW => (Key::Character("w".into()), Some("w")),
        KeyCode::KeyX => (Key::Character("x".into()), Some("x")),
        KeyCode::KeyY => (Key::Character("y".into()), Some("y")),
        KeyCode::KeyZ => (Key::Character("z".into()), Some("z")),
        KeyCode::Digit0 => (Key::Character("0".into()), Some("0")),
        KeyCode::Digit1 => (Key::Character("1".into()), Some("1")),
        KeyCode::Digit2 => (Key::Character("2".into()), Some("2")),
        KeyCode::Digit3 => (Key::Character("3".into()), Some("3")),
        KeyCode::Digit4 => (Key::Character("4".into()), Some("4")),
        KeyCode::Digit5 => (Key::Character("5".into()), Some("5")),
        KeyCode::Digit6 => (Key::Character("6".into()), Some("6")),
        KeyCode::Digit7 => (Key::Character("7".into()), Some("7")),
        KeyCode::Digit8 => (Key::Character("8".into()), Some("8")),
        KeyCode::Digit9 => (Key::Character("9".into()), Some("9")),
        _ => (Key::Unidentified(NativeKey::Unidentified), None),
    }
}

fn parse_key_code(key: &str) -> Option<KeyCode> {
    match key {
        "Enter" => Some(KeyCode::Enter),
        "Escape" => Some(KeyCode::Escape),
        "Backspace" => Some(KeyCode::Backspace),
        "Tab" => Some(KeyCode::Tab),
        "Space" => Some(KeyCode::Space),
        "ArrowUp" => Some(KeyCode::ArrowUp),
        "ArrowDown" => Some(KeyCode::ArrowDown),
        "ArrowLeft" => Some(KeyCode::ArrowLeft),
        "ArrowRight" => Some(KeyCode::ArrowRight),
        "KeyA" => Some(KeyCode::KeyA),
        "KeyB" => Some(KeyCode::KeyB),
        "KeyC" => Some(KeyCode::KeyC),
        "KeyD" => Some(KeyCode::KeyD),
        "KeyE" => Some(KeyCode::KeyE),
        "KeyF" => Some(KeyCode::KeyF),
        "KeyG" => Some(KeyCode::KeyG),
        "KeyH" => Some(KeyCode::KeyH),
        "KeyI" => Some(KeyCode::KeyI),
        "KeyJ" => Some(KeyCode::KeyJ),
        "KeyK" => Some(KeyCode::KeyK),
        "KeyL" => Some(KeyCode::KeyL),
        "KeyM" => Some(KeyCode::KeyM),
        "KeyN" => Some(KeyCode::KeyN),
        "KeyO" => Some(KeyCode::KeyO),
        "KeyP" => Some(KeyCode::KeyP),
        "KeyQ" => Some(KeyCode::KeyQ),
        "KeyR" => Some(KeyCode::KeyR),
        "KeyS" => Some(KeyCode::KeyS),
        "KeyT" => Some(KeyCode::KeyT),
        "KeyU" => Some(KeyCode::KeyU),
        "KeyV" => Some(KeyCode::KeyV),
        "KeyW" => Some(KeyCode::KeyW),
        "KeyX" => Some(KeyCode::KeyX),
        "KeyY" => Some(KeyCode::KeyY),
        "KeyZ" => Some(KeyCode::KeyZ),
        "Digit0" => Some(KeyCode::Digit0),
        "Digit1" => Some(KeyCode::Digit1),
        "Digit2" => Some(KeyCode::Digit2),
        "Digit3" => Some(KeyCode::Digit3),
        "Digit4" => Some(KeyCode::Digit4),
        "Digit5" => Some(KeyCode::Digit5),
        "Digit6" => Some(KeyCode::Digit6),
        "Digit7" => Some(KeyCode::Digit7),
        "Digit8" => Some(KeyCode::Digit8),
        "Digit9" => Some(KeyCode::Digit9),
        _ => None,
    }
}
