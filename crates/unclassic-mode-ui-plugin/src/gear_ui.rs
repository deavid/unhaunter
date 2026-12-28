use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use unclassic_mode_core::colors;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uncommon_states_core::UIContextState;
use ungear_core::assets::GearAssets;
use ungear_core::components::playergear::{BELT_SLOT_COUNT, DEFAULT_BACKPACK_CAPACITY, PlayerGear};
use ungear_core::messages::{BackpackSwapTarget, RequestRummageAudio};
use ungear_core::resources::backpack::{
    BackpackChannelStatusText, BackpackCountText, BackpackOverlayRoot, BackpackSlotIcon,
    BackpackSlotProgress, BackpackSlotUi, BackpackToggleButton, BackpackUiState, BeltSlotIcon,
    BeltSlotKeycap, BeltSlotOnDot, BeltSlotProgress, BeltSlotUi, InventoryChannel,
    OverflowSlotIcon, OverflowSlotProgress, OverflowSlotRoot, RUMMAGE_CHANNEL_SECS,
};
use ungear_core::types::gear::sprite_id::GearSpriteID;
use uninput_core::components::{PlayerInput, PlayerInputMapping};
use uninput_core::resources::MissionInputFocus;
use unplayer_core::components::{InventoryStats, MainPlayer, PlayerSprite};

use crate::assets::GameUiAssets;

#[derive(Component, Debug)]
struct SwapPanelClickGuard;

#[derive(Default)]
struct GearPrevPressed {
    toggle: bool,
    belt: [bool; BELT_SLOT_COUNT],
    overflow: bool,
    bag: [bool; DEFAULT_BACKPACK_CAPACITY],
}

#[derive(SystemParam)]
struct GearUiQueries<'w, 's> {
    q_bag_toggle: Query<
        'w,
        's,
        (&'static Interaction, &'static mut BackgroundColor),
        (
            With<BackpackToggleButton>,
            Without<BeltSlotUi>,
            Without<OverflowSlotRoot>,
            Without<BackpackSlotUi>,
            Without<BackpackOverlayRoot>,
        ),
    >,
    q_belt: Query<
        'w,
        's,
        (&'static BeltSlotUi, &'static Interaction),
        (
            Without<BackpackToggleButton>,
            Without<OverflowSlotRoot>,
            Without<BackpackSlotUi>,
            Without<BackpackOverlayRoot>,
        ),
    >,
    q_ovf: Query<
        'w,
        's,
        (&'static Interaction, &'static mut BackgroundColor),
        (
            With<OverflowSlotRoot>,
            Without<BackpackToggleButton>,
            Without<BeltSlotUi>,
            Without<BackpackSlotUi>,
            Without<BackpackOverlayRoot>,
        ),
    >,
    q_bag_slot: Query<
        'w,
        's,
        (
            &'static BackpackSlotUi,
            &'static Interaction,
            &'static mut BackgroundColor,
        ),
        (
            Without<BackpackToggleButton>,
            Without<BeltSlotUi>,
            Without<OverflowSlotRoot>,
            Without<BackpackOverlayRoot>,
        ),
    >,
    q_overlay: Query<
        'w,
        's,
        &'static Interaction,
        (
            With<BackpackOverlayRoot>,
            Without<BackpackToggleButton>,
            Without<BeltSlotUi>,
            Without<OverflowSlotRoot>,
            Without<BackpackSlotUi>,
        ),
    >,
}

fn interaction_bg(interaction: Interaction, base: Color, hovered: Color, pressed: Color) -> Color {
    match interaction {
        Interaction::Pressed => pressed,
        Interaction::Hovered => hovered,
        Interaction::None => base,
    }
}

#[allow(clippy::too_many_arguments)]
fn gear_ui_interaction_system(
    focus: Res<MissionInputFocus>,
    mouse_input: Res<ButtonInput<MouseButton>>,
    keyboard_input: Option<Res<ButtonInput<KeyCode>>>,
    mut backpack_ui: ResMut<BackpackUiState>,
    mut writer_audio: MessageWriter<RequestRummageAudio>,
    mut q_player: Query<
        (&PlayerGear, &mut PlayerInput, Option<&PlayerInputMapping>),
        (With<PlayerSprite>, With<MainPlayer>),
    >,
    mut ui: GearUiQueries,
    mut prev: Local<GearPrevPressed>,
) {
    if !focus.has_focus {
        backpack_ui.cursor_over_ui = false;
        backpack_ui.cursor_over_hud = false;
        backpack_ui.hovered_bag_slot = None;
        backpack_ui.mouse_belt_hold = [false; BELT_SLOT_COUNT];
        backpack_ui.mouse_overflow_hold = false;
        *prev = GearPrevPressed::default();
        return;
    }

    let Ok((player_gear, mut player_input, input_mapping)) = q_player.single_mut() else {
        return;
    };

    let mut over_hud = false;
    let mut over_overlay = backpack_ui.is_open
        && ui
            .q_overlay
            .iter()
            .any(|i| matches!(*i, Interaction::Hovered | Interaction::Pressed));

    let mut toggle_pressed = false;
    for (interaction, mut bg) in &mut ui.q_bag_toggle {
        if matches!(*interaction, Interaction::Hovered | Interaction::Pressed) {
            over_hud = true;
        }
        if *interaction == Interaction::Pressed {
            toggle_pressed = true;
        }
        bg.0 = interaction_bg(
            *interaction,
            Color::srgba(0.11, 0.15, 0.19, 0.90),
            Color::srgba(0.17, 0.23, 0.29, 0.94),
            Color::srgba(0.22, 0.30, 0.38, 0.96),
        );
    }
    if toggle_pressed && !prev.toggle {
        player_input.toggle_backpack = true;
    }
    prev.toggle = toggle_pressed;

    for (belt_slot, interaction) in &ui.q_belt {
        let slot_idx = belt_slot.0 as usize;
        if slot_idx >= BELT_SLOT_COUNT {
            continue;
        }
        if matches!(*interaction, Interaction::Hovered | Interaction::Pressed) {
            over_hud = true;
        }

        let pressed = *interaction == Interaction::Pressed;
        let just_pressed = pressed && !prev.belt[slot_idx];

        if backpack_ui.is_open {
            backpack_ui.mouse_belt_hold[slot_idx] = false;
            if just_pressed {
                if let Some(bag_slot) = backpack_ui.selected_bag_slot {
                    let bag_occ = player_gear
                        .backpack
                        .get(bag_slot as usize)
                        .copied()
                        .flatten()
                        .is_some();
                    let belt_occ = player_gear
                        .belt
                        .get(slot_idx)
                        .copied()
                        .flatten()
                        .is_some();
                    if (bag_occ || belt_occ) && backpack_ui.active_channel.is_none() {
                        backpack_ui.active_channel = Some(InventoryChannel::RummageSwap {
                            bag_slot,
                            target: BackpackSwapTarget::BeltSlot(belt_slot.0),
                            elapsed: 0.0,
                            duration: RUMMAGE_CHANNEL_SECS,
                        });
                        writer_audio.write(RequestRummageAudio { active: true });
                    }
                    backpack_ui.selected_bag_slot = None;
                    backpack_ui.selected_belt_slot = None;
                } else if backpack_ui.selected_belt_slot == Some(belt_slot.0) {
                    backpack_ui.selected_belt_slot = None;
                } else {
                    backpack_ui.selected_belt_slot = Some(belt_slot.0);
                }
            }
        } else {
            if just_pressed {
                player_input.belt_tap[slot_idx] = true;
            }
            backpack_ui.mouse_belt_hold[slot_idx] = pressed;
        }

        prev.belt[slot_idx] = pressed;
    }

    let mut ovf_pressed = false;
    for (interaction, mut bg) in &mut ui.q_ovf {
        if matches!(*interaction, Interaction::Hovered | Interaction::Pressed) {
            over_hud = true;
        }
        if *interaction == Interaction::Pressed {
            ovf_pressed = true;
        }
        bg.0 = interaction_bg(
            *interaction,
            Color::srgba(0.20, 0.09, 0.05, 0.92),
            Color::srgba(0.27, 0.13, 0.07, 0.95),
            Color::srgba(0.34, 0.17, 0.09, 0.98),
        );
    }
    let ovf_just_pressed = ovf_pressed && !prev.overflow;
    if backpack_ui.is_open {
        backpack_ui.mouse_overflow_hold = false;
        if ovf_just_pressed && player_gear.overflow_entity().is_some() {
            let target_bag = backpack_ui
                .selected_bag_slot
                .filter(|&s| {
                    player_gear
                        .backpack
                        .get(s as usize)
                        .copied()
                        .flatten()
                        .is_none()
                })
                .or_else(|| {
                    player_gear
                        .backpack
                        .iter()
                        .position(Option::is_none)
                        .map(|i| i as u8)
                });
            if let Some(bag_slot) = target_bag
                && backpack_ui.active_channel.is_none()
            {
                backpack_ui.active_channel = Some(InventoryChannel::RummageSwap {
                    bag_slot,
                    target: BackpackSwapTarget::Overflow,
                    elapsed: 0.0,
                    duration: RUMMAGE_CHANNEL_SECS,
                });
                writer_audio.write(RequestRummageAudio { active: true });
                backpack_ui.selected_bag_slot = None;
                backpack_ui.selected_belt_slot = None;
            }
        }
    } else {
        backpack_ui.mouse_overflow_hold = ovf_pressed;
    }
    prev.overflow = ovf_pressed;

    let mut hovered_slot = None;
    for (bag_slot, interaction, mut bg) in &mut ui.q_bag_slot {
        let bag_idx = bag_slot.0 as usize;
        if bag_idx >= DEFAULT_BACKPACK_CAPACITY {
            continue;
        }
        bg.0 = interaction_bg(
            *interaction,
            Color::srgba(0.09, 0.12, 0.16, 0.92),
            Color::srgba(0.14, 0.19, 0.25, 0.95),
            Color::srgba(0.20, 0.26, 0.34, 0.98),
        );

        if !backpack_ui.is_open {
            prev.bag[bag_idx] = false;
            continue;
        }

        if matches!(*interaction, Interaction::Hovered | Interaction::Pressed) {
            over_overlay = true;
            hovered_slot = Some(bag_slot.0);
        }

        let pressed = *interaction == Interaction::Pressed;
        let just_pressed = pressed && !prev.bag[bag_idx];
        if just_pressed {
            let bag_occ = player_gear
                .backpack
                .get(bag_idx)
                .copied()
                .flatten()
                .is_some();
            if let Some(belt_idx) = backpack_ui.selected_belt_slot {
                let belt_occ = player_gear
                    .belt
                    .get(belt_idx as usize)
                    .copied()
                    .flatten()
                    .is_some();
                if (bag_occ || belt_occ) && backpack_ui.active_channel.is_none() {
                    backpack_ui.active_channel = Some(InventoryChannel::RummageSwap {
                        bag_slot: bag_slot.0,
                        target: BackpackSwapTarget::BeltSlot(belt_idx),
                        elapsed: 0.0,
                        duration: RUMMAGE_CHANNEL_SECS,
                    });
                    writer_audio.write(RequestRummageAudio { active: true });
                }
                backpack_ui.selected_bag_slot = None;
                backpack_ui.selected_belt_slot = None;
            } else if !bag_occ
                && backpack_ui.selected_bag_slot.is_none()
                && player_gear.overflow_entity().is_some()
                && backpack_ui.active_channel.is_none()
            {
                backpack_ui.active_channel = Some(InventoryChannel::RummageSwap {
                    bag_slot: bag_slot.0,
                    target: BackpackSwapTarget::Overflow,
                    elapsed: 0.0,
                    duration: RUMMAGE_CHANNEL_SECS,
                });
                writer_audio.write(RequestRummageAudio { active: true });
            } else if backpack_ui.selected_bag_slot == Some(bag_slot.0) {
                backpack_ui.selected_bag_slot = None;
            } else {
                backpack_ui.selected_bag_slot = Some(bag_slot.0);
            }
        }
        prev.bag[bag_idx] = pressed;
    }

    backpack_ui.cursor_over_ui = over_overlay;
    backpack_ui.cursor_over_hud = over_hud;
    backpack_ui.hovered_bag_slot = hovered_slot;

    if (over_overlay || over_hud) && mouse_input.just_pressed(MouseButton::Right) {
        let kbd_right_hand = input_mapping
            .zip(keyboard_input.as_deref())
            .is_some_and(|(m, k)| k.just_pressed(m.controls.right_hand_trigger));
        if !kbd_right_hand {
            player_input.use_right_hand = false;
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        gear_ui_interaction_system
            .in_set(uninput_core::PlayerInputSet)
            .after(uninput_core::PlayerInputCollectSet)
            .run_if(in_state(UIContextState::InGame)),
    );
}

fn spawn_belt_slot(
    p: &mut ChildSpawnerCommands,
    slot: u8,
    ui_assets: &GameUiAssets,
    gear_assets: &GearAssets,
) {
    p.spawn((
        BeltSlotUi(slot),
        Button,
        Interaction::default(),
        Pickable::default(),
        BackgroundColor(Color::srgba(0.08, 0.10, 0.13, 0.85)),
        BorderColor::all(Color::srgba(0.32, 0.38, 0.44, 0.7)),
        Node {
            position_type: PositionType::Relative,
            width: Val::Px(56.0 * UI_SCALE),
            height: Val::Px(64.0 * UI_SCALE),
            border: UiRect::all(Val::Px(2.0 * UI_SCALE)),
            border_radius: BorderRadius::all(Val::Px(4.0 * UI_SCALE)),
            margin: UiRect::horizontal(Val::Px(3.0 * UI_SCALE)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            overflow: Overflow::clip(),
            ..default()
        },
    ))
    .with_children(|slot_node| {
        // Keycap badge ([1]-[4])
        slot_node.spawn((
            BeltSlotKeycap(slot),
            Text::new(format!("{}", slot + 1)),
            TextFont {
                font: ui_assets.font_chakra_regular.clone(),
                font_size: 12.0 * FONT_SCALE,
                ..default()
            },
            TextColor(Color::srgba(0.86, 0.90, 0.95, 0.9)),
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(2.0 * UI_SCALE),
                left: Val::Px(4.0 * UI_SCALE),
                ..default()
            },
        ));

        // Gear sprite
        slot_node.spawn((
            BeltSlotIcon(slot),
            ImageNode {
                image: gear_assets.gear.clone(),
                texture_atlas: Some(TextureAtlas {
                    index: GearSpriteID::None as usize,
                    layout: gear_assets.gear_layout.clone(),
                }),
                ..default()
            },
            Pickable::IGNORE,
            Node {
                width: Val::Px(48.0 * UI_SCALE),
                height: Val::Px(48.0 * UI_SCALE),
                ..default()
            },
        ));

        // Compact ON indicator dot
        slot_node.spawn((
            BeltSlotOnDot(slot),
            BackgroundColor(Color::srgba(0.30, 0.95, 0.45, 0.95)),
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(4.0 * UI_SCALE),
                bottom: Val::Px(6.0 * UI_SCALE),
                width: Val::Px(7.0 * UI_SCALE),
                height: Val::Px(7.0 * UI_SCALE),
                border_radius: BorderRadius::all(Val::Px(4.0 * UI_SCALE)),
                display: Display::None,
                ..default()
            },
        ));

        // Deploy channel progress bar fill along bottom edge
        slot_node.spawn((
            BeltSlotProgress(slot),
            BackgroundColor(Color::srgba(1.0, 0.65, 0.18, 0.9)),
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                bottom: Val::Px(0.0),
                height: Val::Px(4.0 * UI_SCALE),
                width: Val::Percent(0.0),
                ..default()
            },
        ));
    });
}

/// Bottom-left Tool Belt (`[1]`–`[4]`), Overflow (unclipped) slot, and `[Tab]` Backpack button.
pub(crate) fn setup_ui_gear_inv_left(
    p: &mut ChildSpawnerCommands,
    ui_assets: &GameUiAssets,
    gear_assets: &GearAssets,
) {
    p.spawn(Node {
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::Center,
        column_gap: Val::Px(2.0 * UI_SCALE),
        padding: UiRect::axes(Val::Px(6.0 * UI_SCALE), Val::Px(6.0 * UI_SCALE)),
        ..default()
    })
    .with_children(|row| {
        for slot in 0..BELT_SLOT_COUNT as u8 {
            spawn_belt_slot(row, slot, ui_assets, gear_assets);
        }

        // Distinct Overflow (Unclipped) Hand slot — only displayed when carrying a 5th item
        row.spawn((
            OverflowSlotRoot,
            Button,
            Interaction::default(),
            Pickable::default(),
            BackgroundColor(Color::srgba(0.20, 0.09, 0.05, 0.92)),
            BorderColor::all(Color::srgba(1.0, 0.45, 0.18, 0.95)),
            Node {
                position_type: PositionType::Relative,
                display: Display::None,
                width: Val::Px(56.0 * UI_SCALE),
                height: Val::Px(64.0 * UI_SCALE),
                border: UiRect::all(Val::Px(2.0 * UI_SCALE)),
                border_radius: BorderRadius::all(Val::Px(4.0 * UI_SCALE)),
                margin: UiRect::left(Val::Px(6.0 * UI_SCALE)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                overflow: Overflow::clip(),
                ..default()
            },
        ))
        .with_children(|ovf| {
            ovf.spawn((
                Text::new("OVF"),
                TextFont {
                    font: ui_assets.font_chakra_regular.clone(),
                    font_size: 10.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(Color::srgba(1.0, 0.65, 0.35, 1.0)),
                Pickable::IGNORE,
                Node {
                    position_type: PositionType::Absolute,
                    top: Val::Px(2.0 * UI_SCALE),
                    left: Val::Px(4.0 * UI_SCALE),
                    ..default()
                },
            ));
            ovf.spawn((
                OverflowSlotIcon,
                ImageNode {
                    image: gear_assets.gear.clone(),
                    texture_atlas: Some(TextureAtlas {
                        index: GearSpriteID::None as usize,
                        layout: gear_assets.gear_layout.clone(),
                    }),
                    ..default()
                },
                Pickable::IGNORE,
                Node {
                    width: Val::Px(48.0 * UI_SCALE),
                    height: Val::Px(48.0 * UI_SCALE),
                    ..default()
                },
            ));
            ovf.spawn((
                OverflowSlotProgress,
                BackgroundColor(Color::srgba(1.0, 0.45, 0.18, 0.95)),
                Pickable::IGNORE,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    bottom: Val::Px(0.0),
                    height: Val::Px(4.0 * UI_SCALE),
                    width: Val::Percent(0.0),
                    ..default()
                },
            ));
        });

        // Clickable Backpack ([Tab]) toggle button showing N/8 count
        row.spawn((
            BackpackToggleButton,
            Button,
            Interaction::default(),
            Pickable::default(),
            BackgroundColor(Color::srgba(0.11, 0.15, 0.19, 0.90)),
            BorderColor::all(Color::srgba(0.40, 0.56, 0.64, 0.85)),
            Node {
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                width: Val::Px(64.0 * UI_SCALE),
                height: Val::Px(64.0 * UI_SCALE),
                border: UiRect::all(Val::Px(1.5 * UI_SCALE)),
                border_radius: BorderRadius::all(Val::Px(4.0 * UI_SCALE)),
                margin: UiRect::left(Val::Px(8.0 * UI_SCALE)),
                padding: UiRect::all(Val::Px(2.0 * UI_SCALE)),
                ..default()
            },
        ))
        .with_children(|btn| {
            btn.spawn((
                Text::new("BAG"),
                TextFont {
                    font: ui_assets.font_chakra_regular.clone(),
                    font_size: 13.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(colors::INVENTORY_STATS_COLOR),
                Pickable::IGNORE,
            ));
            btn.spawn((
                BackpackCountText,
                Text::new("0/8"),
                TextFont {
                    font: ui_assets.font_victor_semibold.clone(),
                    font_size: 15.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(Color::srgba(0.88, 0.94, 0.98, 0.95)),
                Pickable::IGNORE,
            ));
            btn.spawn((
                Text::new("[TAB]"),
                TextFont {
                    font: ui_assets.font_chakra_light.clone(),
                    font_size: 11.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(colors::INVENTORY_STATS_COLOR.with_alpha(0.8)),
                Pickable::IGNORE,
            ));
        });
    });
}

/// Bottom-right active hand status readouts (keeps Spec 01 compatibility) & quick key hints.
pub(crate) fn setup_ui_gear_inv_right(
    p: &mut ChildSpawnerCommands,
    ui_assets: &GameUiAssets,
    _gear_assets: &GearAssets,
) {
    p.spawn(Node {
        flex_direction: FlexDirection::Column,
        flex_grow: 1.0,
        width: Val::Percent(100.0),
        padding: UiRect::axes(Val::Px(6.0 * UI_SCALE), Val::Px(4.0 * UI_SCALE)),
        ..default()
    })
    .with_children(|col| {
        col.spawn(Text::new("-"))
            .insert(TextFont {
                font: ui_assets.font_victor_semibold.clone(),
                font_size: 15.0 * FONT_SCALE,
                ..default()
            })
            .insert(TextColor(colors::INVENTORY_STATS_COLOR))
            .insert(Node {
                justify_content: JustifyContent::Start,
                width: Val::Percent(100.0),
                min_width: Val::Px(220.0),
                ..default()
            })
            .insert(TextLayout::default())
            .insert(InventoryStats::left());

        col.spawn(Text::new("-"))
            .insert(TextFont {
                font: ui_assets.font_victor_semibold.clone(),
                font_size: 15.0 * FONT_SCALE,
                ..default()
            })
            .insert(TextColor(colors::INVENTORY_STATS_COLOR))
            .insert(Node {
                justify_content: JustifyContent::Start,
                width: Val::Percent(100.0),
                min_width: Val::Px(220.0),
                ..default()
            })
            .insert(TextLayout::default())
            .insert(InventoryStats::right());

        col.spawn(Text::new("[R] / Right-Click: Toggle · [C]: Evidence · [F]: Grab"))
            .insert(TextFont {
                font: ui_assets.font_chakra_light.clone(),
                font_size: 14.0 * FONT_SCALE,
                ..default()
            })
            .insert(TextColor(colors::INVENTORY_STATS_COLOR.with_alpha(0.85)))
            .insert(Node {
                margin: UiRect::top(Val::Px(4.0 * UI_SCALE)),
                ..default()
            })
            .insert(TextLayout::default());
    });
}

/// Docked 2×4 Backpack overlay rendered directly above the `[1]`–`[4]` tool belt bar.
pub(crate) fn setup_ui_backpack_overlay(
    p: &mut ChildSpawnerCommands,
    ui_assets: &GameUiAssets,
    gear_assets: &GearAssets,
) {
    p.spawn((
        BackpackOverlayRoot,
        SwapPanelClickGuard,
        Interaction::default(),
        Pickable::default(),
        BackgroundColor(Color::srgba(0.06, 0.08, 0.11, 0.94)),
        BorderColor::all(Color::srgba(0.35, 0.52, 0.62, 0.90)),
        ZIndex(120),
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(152.0 * UI_SCALE),
            left: Val::Px(10.0 * UI_SCALE),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(6.0 * UI_SCALE),
            padding: UiRect::all(Val::Px(10.0 * UI_SCALE)),
            border: UiRect::all(Val::Px(1.5 * UI_SCALE)),
            border_radius: BorderRadius::all(Val::Px(6.0 * UI_SCALE)),
            ..default()
        },
    ))
    .with_children(|panel| {
        panel
            .spawn(Node {
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(2.0 * UI_SCALE),
                ..default()
            })
            .with_children(|hdr| {
                hdr.spawn((
                    Text::new("BACKPACK (OFFLINE)"),
                    TextFont {
                        font: ui_assets.font_chakra_regular.clone(),
                        font_size: 14.0 * FONT_SCALE,
                        ..default()
                    },
                    TextColor(Color::srgba(0.84, 0.91, 0.96, 0.95)),
                    Pickable::IGNORE,
                ));
                hdr.spawn((
                    BackpackChannelStatusText,
                    Text::new("Click or [1]-[4] to swap · [Esc]/[Shift] Close"),
                    TextFont {
                        font: ui_assets.font_chakra_light.clone(),
                        font_size: 12.0 * FONT_SCALE,
                        ..default()
                    },
                    TextColor(Color::srgba(0.68, 0.78, 0.85, 0.9)),
                    Pickable::IGNORE,
                ));
            });

        // 2 rows × 4 columns uniform grid
        panel
            .spawn(Node {
                display: Display::Grid,
                grid_template_columns: RepeatedGridTrack::flex(4, 1.0),
                grid_template_rows: RepeatedGridTrack::flex(2, 1.0),
                row_gap: Val::Px(6.0 * UI_SCALE),
                column_gap: Val::Px(6.0 * UI_SCALE),
                ..default()
            })
            .with_children(|grid| {
                for slot in 0..DEFAULT_BACKPACK_CAPACITY as u8 {
                    grid.spawn((
                        BackpackSlotUi(slot),
                        Button,
                        Interaction::default(),
                        Pickable::default(),
                        BackgroundColor(Color::srgba(0.09, 0.12, 0.16, 0.92)),
                        BorderColor::all(Color::srgba(0.28, 0.36, 0.44, 0.75)),
                        Node {
                            position_type: PositionType::Relative,
                            width: Val::Px(60.0 * UI_SCALE),
                            height: Val::Px(60.0 * UI_SCALE),
                            border: UiRect::all(Val::Px(2.0 * UI_SCALE)),
                            border_radius: BorderRadius::all(Val::Px(4.0 * UI_SCALE)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            overflow: Overflow::clip(),
                            ..default()
                        },
                    ))
                    .with_children(|cell| {
                        cell.spawn((
                            Text::new(format!("B{}", slot + 1)),
                            TextFont {
                                font: ui_assets.font_chakra_regular.clone(),
                                font_size: 10.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(Color::srgba(0.70, 0.80, 0.88, 0.72)),
                            Pickable::IGNORE,
                            Node {
                                position_type: PositionType::Absolute,
                                top: Val::Px(2.0 * UI_SCALE),
                                left: Val::Px(4.0 * UI_SCALE),
                                ..default()
                            },
                        ));
                        cell.spawn((
                            BackpackSlotIcon(slot),
                            ImageNode {
                                image: gear_assets.gear.clone(),
                                texture_atlas: Some(TextureAtlas {
                                    index: GearSpriteID::None as usize,
                                    layout: gear_assets.gear_layout.clone(),
                                }),
                                ..default()
                            },
                            Pickable::IGNORE,
                            Node {
                                width: Val::Px(48.0 * UI_SCALE),
                                height: Val::Px(48.0 * UI_SCALE),
                                ..default()
                            },
                        ));
                        cell.spawn((
                            BackpackSlotProgress(slot),
                            BackgroundColor(Color::srgba(0.25, 0.85, 1.0, 0.92)),
                            Pickable::IGNORE,
                            Node {
                                position_type: PositionType::Absolute,
                                left: Val::Px(0.0),
                                bottom: Val::Px(0.0),
                                height: Val::Px(4.0 * UI_SCALE),
                                width: Val::Percent(0.0),
                                ..default()
                            },
                        ));
                    });
                }
            });
    });
}
