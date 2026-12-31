use crate::colors;
use crate::evidence_status::EvidenceStatus;
use bevy::prelude::*;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::assets::GearAssets;
use ungear_core::components::core::{Battery, DockedInVan};
use ungear_core::components::playergear::{BELT_SLOT_COUNT, DEFAULT_BACKPACK_CAPACITY, PlayerGear};
use ungear_core::difficulty_ext::DifficultyGearExt;
use ungear_core::messages::{TruckLoadoutAction, TruckLoadoutMessage};
use ungear_core::resources::spawner::{GearMarker, GearSpawnerRegistry};
use ungear_core::types::gear::equipment::VisualKey;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::quartz::QuartzStoneData;
use ungearitems_core::components::sage::SageBundleData;
use ungearitems_core::components::salt::SaltData;
use uninput_core::states::InGameUiState;
use uninvestigation_core::evidence::Evidence;
use unplayer_core::components::{MainPlayer, PlayerSprite};
use unrender_std::custom_material2::UIPanelMaterial;
use unrender_std::resources::sprite_registry::SpriteRegistry;
use untruck_core::components::truck_ui_button::TruckUIButton;
use untruck_core::components::truck_ui_markers::VanLoadoutButton;
use untruck_core::types::truck_button::{TruckButtonState, TruckButtonType};

use crate::assets::TruckUiAssets;

#[derive(Debug, Component, Clone)]
pub(crate) enum LoadoutButton {
    Belt(u8),
    Backpack(u8),
    Van(GearKind),
}

#[derive(Debug, Message, Clone)]
pub(crate) struct EventButtonClicked(pub(crate) LoadoutButton);

#[derive(Debug, Component, Clone)]
pub(crate) struct GearHelp;

#[derive(Debug, Component, Clone)]
pub(crate) struct GearHelpTitle;

#[derive(Debug, Component, Clone, Copy)]
pub(crate) struct VanStockBadge(pub(crate) GearKind);

#[derive(Debug, Component, Clone, Copy)]
pub(crate) struct VanStatusBadge(pub(crate) GearKind);

#[derive(Debug, Component, Clone, Copy)]
pub(crate) struct VanCardIcon(pub(crate) GearKind);

#[derive(Debug, Component, Clone, Copy)]
pub(crate) struct SlotBatteryBadge;

fn format_slot_battery_badge(level: f32, shore_power_up: bool) -> (String, Color) {
    let pct = (level.clamp(0.0, 1.0) * 100.0).round() as i32;
    if level >= 0.995 {
        return ("100%".to_string(), Color::srgba(0.55, 0.88, 0.68, 0.80));
    }
    let color = if level < 0.20 {
        Color::srgb(0.95, 0.34, 0.36)
    } else if level < 0.50 {
        Color::srgb(0.98, 0.72, 0.25)
    } else {
        Color::srgb(0.32, 0.92, 0.62)
    };
    let label = if shore_power_up {
        format!("{pct}%+")
    } else {
        format!("{pct}%")
    };
    (label, color)
}

fn spawn_slot_battery_badge(b: &mut ChildSpawnerCommands, truck_ui_assets: &TruckUiAssets) {
    b.spawn((
        Text::new(""),
        TextFont {
            font: truck_ui_assets.font_chakra_light.clone(),
            font_size: 9.5 * FONT_SCALE,
            ..default()
        },
        TextColor(colors::TRUCKUI_TEXT_COLOR),
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(1.0 * UI_SCALE),
            left: Val::Px(2.0 * UI_SCALE),
            right: Val::Px(2.0 * UI_SCALE),
            ..default()
        },
        SlotBatteryBadge,
    ));
}

pub(crate) fn setup_loadout_ui(
    p: &mut ChildSpawnerCommands,
    truck_ui_assets: &TruckUiAssets,
    gear_assets: &GearAssets,
    materials: &mut Assets<UIPanelMaterial>,
    difficulty: &CurrentDifficulty,
    gear_registry: &GearSpawnerRegistry,
    sprite_registry: &SpriteRegistry,
) {
    let button = || {
        (
            Button,
            BackgroundColor(colors::TRUCKUI_ACCENT2_COLOR),
            BorderColor::all(colors::TRUCKUI_ACCENT_COLOR),
            Node {
                position_type: PositionType::Relative,
                justify_content: JustifyContent::Center,
                justify_items: JustifyItems::Center,
                justify_self: JustifySelf::Center,
                align_content: AlignContent::Center,
                align_items: AlignItems::Center,
                align_self: AlignSelf::Center,
                border: UiRect::all(Val::Px(2.0 * UI_SCALE)),
                margin: UiRect::all(Val::Px(3.0 * UI_SCALE)),
                width: Val::Px(64.0 * UI_SCALE),
                height: Val::Px(64.0 * UI_SCALE),
                ..default()
            },
        )
    };
    let equipment = |g: VisualKey| {
        (
            ImageNode {
                image: gear_assets.gear.clone(),
                texture_atlas: Some(TextureAtlas {
                    index: sprite_registry.get(&g),
                    layout: gear_assets.gear_layout.clone(),
                }),
                ..default()
            },
            Node {
                width: Val::Px(56.0 * UI_SCALE),
                height: Val::Px(56.0 * UI_SCALE),
                margin: UiRect::all(Val::Px(-2.0)),
                ..default()
            },
        )
    };
    let equipment_def = || equipment(VisualKey::new(VisualKey::NONE));

    let left_side = |p: &mut ChildSpawnerCommands| {
        // Section 1: Quick-access Tool Belt ([1]-[4])
        p.spawn((
            Text::new("Tool Belt ([1]–[4]):"),
            TextFont {
                font: truck_ui_assets.font_chakra_light.clone(),
                font_size: 22.0 * FONT_SCALE,
                ..default()
            },
            TextColor(colors::TRUCKUI_TEXT_COLOR),
            TextLayout::default(),
            Node {
                margin: UiRect::all(Val::Px(4.0 * UI_SCALE)),
                ..default()
            },
        ));
        p.spawn((
            MaterialNode(materials.add(UIPanelMaterial {
                color: colors::TRUCKUI_BGCOLOR.into(),
            })),
            Node {
                flex_direction: FlexDirection::Row,
                padding: UiRect::all(Val::Px(6.0 * UI_SCALE)),
                margin: UiRect::all(Val::Px(2.0 * UI_SCALE)),
                align_self: AlignSelf::FlexStart,
                ..default()
            },
        ))
        .with_children(|row| {
            for slot in 0..BELT_SLOT_COUNT as u8 {
                row.spawn(button())
                    .insert(LoadoutButton::Belt(slot))
                    .with_children(|b| {
                        b.spawn(equipment_def());
                        b.spawn((
                            Text::new(format!("{}", slot + 1)),
                            TextFont {
                                font: truck_ui_assets.font_chakra_light.clone(),
                                font_size: 13.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(colors::TRUCKUI_TEXT_COLOR.with_alpha(0.9)),
                            Node {
                                position_type: PositionType::Absolute,
                                top: Val::Px(2.0 * UI_SCALE),
                                left: Val::Px(4.0 * UI_SCALE),
                                ..default()
                            },
                        ));
                        spawn_slot_battery_badge(b, truck_ui_assets);
                    });
            }
        });

        // Section 2: Backpack (8 slots, 4×2 grid)
        p.spawn((
            Text::new("Backpack (8 slots · stowed OFF):"),
            TextFont {
                font: truck_ui_assets.font_chakra_light.clone(),
                font_size: 22.0 * FONT_SCALE,
                ..default()
            },
            TextColor(colors::TRUCKUI_TEXT_COLOR),
            TextLayout::default(),
            Node {
                margin: UiRect::all(Val::Px(4.0 * UI_SCALE)),
                ..default()
            },
        ));
        p.spawn((
            MaterialNode(materials.add(UIPanelMaterial {
                color: colors::TRUCKUI_BGCOLOR.into(),
            })),
            Node {
                display: Display::Grid,
                grid_template_columns: RepeatedGridTrack::flex(4, 1.0),
                grid_template_rows: RepeatedGridTrack::flex(2, 1.0),
                row_gap: Val::Px(4.0 * UI_SCALE),
                column_gap: Val::Px(4.0 * UI_SCALE),
                padding: UiRect::all(Val::Px(6.0 * UI_SCALE)),
                margin: UiRect::all(Val::Px(2.0 * UI_SCALE)),
                align_self: AlignSelf::FlexStart,
                ..default()
            },
        ))
        .with_children(|grid| {
            for slot in 0..DEFAULT_BACKPACK_CAPACITY as u8 {
                grid.spawn(button())
                    .insert(LoadoutButton::Backpack(slot))
                    .with_children(|b| {
                        b.spawn(equipment_def());
                        spawn_slot_battery_badge(b, truck_ui_assets);
                    });
            }
        });

        // Section 3: Van Inventory
        p.spawn((
            Text::new("Van Inventory (click to pack):"),
            TextFont {
                font: truck_ui_assets.font_chakra_light.clone(),
                font_size: 22.0 * FONT_SCALE,
                ..default()
            },
            TextColor(colors::TRUCKUI_TEXT_COLOR),
            TextLayout::default(),
            Node {
                margin: UiRect::all(Val::Px(4.0 * UI_SCALE)),
                ..default()
            },
        ));
        p.spawn(Node { ..default() }).with_children(|p| {
            p.spawn((
                MaterialNode(materials.add(UIPanelMaterial {
                    color: colors::TRUCKUI_BGCOLOR.into(),
                })),
                Node {
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    display: Display::Grid,
                    grid_template_columns: RepeatedGridTrack::flex(5, 1.0),
                    grid_template_rows: RepeatedGridTrack::flex(5, 1.0),
                    grid_auto_flow: GridAutoFlow::Row,
                    row_gap: Val::Px(6.0 * UI_SCALE),
                    column_gap: Val::Px(6.0 * UI_SCALE),
                    min_height: Val::Px(180.0 * UI_SCALE),
                    max_width: Val::Px(600.0 * UI_SCALE),
                    padding: UiRect::all(Val::Px(10.0 * UI_SCALE)),
                    margin: UiRect::all(Val::Px(2.0 * UI_SCALE)),
                    ..default()
                },
            ))
            .with_children(|p| {
                for gear_kind in &difficulty.0.truck_gear() {
                    let sprite_idx = gear_registry
                        .metadata
                        .get(gear_kind)
                        .map(|m| m.sprite_idx.clone())
                        .unwrap_or_else(|| VisualKey::new(VisualKey::NONE));
                    p.spawn(button())
                        .insert(LoadoutButton::Van(*gear_kind))
                        .insert(VanLoadoutButton(*gear_kind))
                        .with_children(|p| {
                            p.spawn(equipment(sprite_idx))
                                .insert(VanCardIcon(*gear_kind));
                            p.spawn((
                                Text::new(""),
                                TextFont {
                                    font: truck_ui_assets.font_chakra_light.clone(),
                                    font_size: 11.5 * FONT_SCALE,
                                    ..default()
                                },
                                TextColor(colors::TRUCKUI_TEXT_COLOR),
                                Node {
                                    position_type: PositionType::Absolute,
                                    top: Val::Px(1.0 * UI_SCALE),
                                    right: Val::Px(3.0 * UI_SCALE),
                                    ..default()
                                },
                                VanStockBadge(*gear_kind),
                            ));
                            p.spawn((
                                Text::new(""),
                                TextFont {
                                    font: truck_ui_assets.font_chakra_light.clone(),
                                    font_size: 9.5 * FONT_SCALE,
                                    ..default()
                                },
                                TextColor(colors::TRUCKUI_TEXT_COLOR),
                                Node {
                                    position_type: PositionType::Absolute,
                                    bottom: Val::Px(1.0 * UI_SCALE),
                                    left: Val::Px(2.0 * UI_SCALE),
                                    right: Val::Px(2.0 * UI_SCALE),
                                    ..default()
                                },
                                VanStatusBadge(*gear_kind),
                            ));
                        });
                }
            });
        });
    };

    p.spawn(Node {
        flex_direction: FlexDirection::Row,
        ..default()
    })
    .with_children(|p| {
        p.spawn(Node {
            flex_direction: FlexDirection::Column,
            flex_basis: Val::Percent(60.0),
            flex_grow: 1.0,
            flex_shrink: 0.0,
            min_width: Val::Px(350.0 * UI_SCALE),
            ..default()
        })
        .with_children(left_side);
        p.spawn(Node {
            flex_direction: FlexDirection::Column,
            flex_basis: Val::Percent(40.0),
            flex_grow: 0.0,
            flex_shrink: 1.0,
            ..default()
        })
        .with_children(|p| {
            p.spawn((
                Text::new("Help and Item description:"),
                TextFont {
                    font: truck_ui_assets.font_chakra_light.clone(),
                    font_size: 25.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(colors::TRUCKUI_TEXT_COLOR),
                TextLayout::default(),
                Node {
                    margin: UiRect::all(Val::Px(4.0 * UI_SCALE)),
                    ..default()
                },
                GearHelpTitle,
            ));
            p.spawn((
                Text::new("Click items in Van Inventory to pack them instantly into your Tool Belt ([1]–[4]) first, then your 8-slot Backpack. Click any Belt or Backpack slot to return it to the van. Hover items to inspect details."),
                TextFont {
                    font: truck_ui_assets.font_titillium_regular.clone(),
                    font_size: 16.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(colors::TRUCKUI_TEXT_COLOR.with_alpha(0.7)),
                TextLayout::default(),
                Node {
                    margin: UiRect::all(Val::Px(4.0 * UI_SCALE)),
                    flex_grow: 0.0,
                    flex_shrink: 0.0,
                    flex_basis: Val::Px(400.0 * UI_SCALE),
                    height: Val::Px(220.0 * UI_SCALE),
                    overflow: Overflow::visible(),
                    ..default()
                },
                GearHelp,
            ));
        });
    });
}

fn update_loadout_buttons(
    mut qbut: Query<
        (
            &Interaction,
            &LoadoutButton,
            &mut BorderColor,
            &mut BackgroundColor,
        ),
        Changed<Interaction>,
    >,
    mut qh: Query<(&mut Text, Option<&GearHelp>, Option<&GearHelpTitle>)>,
    q_gear: Query<(&PlayerSprite, &PlayerGear, Has<MainPlayer>)>,
    q_gearkind: Query<&GearKind>,
    interaction_query_journal_buttons: Query<&TruckUIButton, With<Button>>,
    mut ev_clk: MessageWriter<EventButtonClicked>,
    gear_registry: Res<GearSpawnerRegistry>,
) {
    let mut changed = false;
    let mut elem = None;
    for (int, lbut, mut border, mut bg) in &mut qbut {
        changed = true;
        let bgalpha = match int {
            Interaction::Pressed => 1.0,
            Interaction::Hovered => 0.2,
            Interaction::None => 0.01,
        };
        let bdalpha = match int {
            Interaction::Pressed => 1.0,
            Interaction::Hovered => 0.5,
            Interaction::None => 0.01,
        };
        *border = BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(bdalpha));
        *bg = BackgroundColor(colors::TRUCKUI_ACCENT2_COLOR.with_alpha(bgalpha));
        if *int == Interaction::Pressed {
            ev_clk.write(EventButtonClicked(lbut.clone()));
        }
        if *int != Interaction::None {
            elem = Some(lbut.clone());
        }
    }
    if !changed && elem.is_none() {
        return;
    }

    let Some(p_gear) = q_gear
        .iter()
        .find_map(|(_p, g, is_main)| if is_main { Some(g) } else { None })
    else {
        return;
    };

    let gear_kind_for_help = if let Some(lbut) = &elem {
        match lbut {
            LoadoutButton::Belt(slot) => p_gear
                .belt
                .get(*slot as usize)
                .copied()
                .flatten()
                .and_then(|e| q_gearkind.get(e).ok())
                .cloned()
                .unwrap_or(GearKind::None),
            LoadoutButton::Backpack(slot) => p_gear
                .backpack
                .get(*slot as usize)
                .copied()
                .flatten()
                .and_then(|e| q_gearkind.get(e).ok())
                .cloned()
                .unwrap_or(GearKind::None),
            LoadoutButton::Van(kind) => *kind,
        }
    } else {
        GearKind::None
    };

    let click_help = match &elem {
        Some(LoadoutButton::Belt(slot)) => {
            format!("(Click to return Belt slot [{}] to van)", slot + 1)
        }
        Some(LoadoutButton::Backpack(_)) => "(Click to return Backpack item to van)".to_string(),
        Some(LoadoutButton::Van(_)) => "(Click to pack into Belt, else Backpack)".to_string(),
        None => String::new(),
    };

    let (help_title, help_text) = if matches!(gear_kind_for_help, GearKind::None) && elem.is_none()
    {
        (
            "Loadout Management:".to_string(),
            "Select gear from the Van Inventory to pack into your Tool Belt ([1]–[4]) or 8-slot Backpack.\nClick any Belt or Backpack slot to return it to the van.\nHover over any item to see its description and associated evidence here.".to_string(),
        )
    } else {
        let o_evidence = Evidence::try_from(&gear_kind_for_help).ok();
        let ev_state = match o_evidence {
            Some(ev) => interaction_query_journal_buttons
                .iter()
                .find(|t| t.class == TruckButtonType::Evidence(ev))
                .map(|t| t.status)
                .unwrap_or(TruckButtonState::Off),
            None => TruckButtonState::Off,
        };
        let status = EvidenceStatus::from_gearkind(o_evidence, ev_state);
        let evidence_text = if status.title.trim().is_empty() {
            String::new()
        } else {
            format!(
                "\n\nEvidence: {} ({})",
                status.title.trim().trim_end_matches(':'),
                status.status_desc,
            )
        };
        let (gear_name, gear_desc) = gear_registry
            .metadata
            .get(&gear_kind_for_help)
            .map(|m| (m.name.as_str(), m.description.as_str()))
            .unwrap_or(("None", ""));

        (
            format!("{}:", gear_name),
            format!(
                "{}{}{}{}",
                gear_desc,
                evidence_text,
                if click_help.is_empty() { "" } else { "\n" },
                click_help
            ),
        )
    };

    for (mut text, ohelp_body, ohelp_title) in &mut qh {
        if ohelp_body.is_some() && help_text != text.0 {
            text.0.clone_from(&help_text);
        }
        if ohelp_title.is_some() && help_title != text.0 {
            text.0.clone_from(&help_title);
        }
    }
}

fn update_loadout_icons(
    q_gear: Query<(&PlayerSprite, &PlayerGear, Has<MainPlayer>)>,
    q_item_data: Query<(&GearKind, Option<&Battery>)>,
    q_but: Query<(&LoadoutButton, &Children)>,
    mut q_image: Query<&mut ImageNode>,
    mut q_slot_battery: Query<(&mut Text, &mut TextColor), With<SlotBatteryBadge>>,
    van_power: Option<Res<unnoise_core::weather::VanPowerState>>,
    gear_registry: Res<GearSpawnerRegistry>,
    sprite_registry: Res<SpriteRegistry>,
) {
    let Some(p_gear) = q_gear
        .iter()
        .find_map(|(_p, g, is_main)| if is_main { Some(g) } else { None })
    else {
        return;
    };
    let shore_power_up = van_power.as_deref().is_some_and(|p| {
        matches!(
            p.mode,
            unnoise_core::weather::VanPowerMode::ShoreNormal
                | unnoise_core::weather::VanPowerMode::ShoreBrownout
        )
    });

    for (lbut, children) in q_but.iter() {
        let slot_entity = match lbut {
            LoadoutButton::Belt(slot) => p_gear.belt.get(*slot as usize).copied().flatten(),
            LoadoutButton::Backpack(slot) => p_gear.backpack.get(*slot as usize).copied().flatten(),
            LoadoutButton::Van(_) => None,
        };
        let (kind, battery_level) = match lbut {
            LoadoutButton::Belt(_) | LoadoutButton::Backpack(_) => slot_entity
                .and_then(|e| q_item_data.get(e).ok())
                .map(|(k, b)| (*k, b.map(|bat| bat.level)))
                .unwrap_or((GearKind::None, None)),
            LoadoutButton::Van(kind) => (*kind, None),
        };

        for &child in children {
            if let Ok(mut image) = q_image.get_mut(child)
                && let Some(atlas) = &mut image.texture_atlas
            {
                let sprite_idx = gear_registry
                    .metadata
                    .get(&kind)
                    .map(|m| sprite_registry.get(&m.sprite_idx))
                    .unwrap_or_else(|| sprite_registry.get(&VisualKey::new(VisualKey::NONE)));
                atlas.index = sprite_idx;
            }
            if let Ok((mut text, mut color)) = q_slot_battery.get_mut(child) {
                let (label, col) = match battery_level {
                    Some(level) => format_slot_battery_badge(level, shore_power_up),
                    None => (String::new(), colors::TRUCKUI_TEXT_COLOR),
                };
                if text.0 != label {
                    text.0 = label;
                }
                color.0 = col;
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum DockedCardStatus {
    OutInField,
    Battery { level: f32 },
    Salt { charges: u8 },
    Quartz { cracks: u8 },
    Sage { consumed: bool },
    Ready,
}

fn docked_card_priority(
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

#[allow(clippy::type_complexity)]
fn update_van_stock_badges(
    q_all_gear: Query<
        (
            &GearKind,
            Has<DockedInVan>,
            Option<&Battery>,
            Option<&SaltData>,
            Option<&QuartzStoneData>,
            Option<&SageBundleData>,
        ),
        With<GearMarker>,
    >,
    mut q_stock: Query<(&VanStockBadge, &mut Text, &mut TextColor), Without<VanStatusBadge>>,
    mut q_status: Query<(&VanStatusBadge, &mut Text, &mut TextColor), Without<VanStockBadge>>,
    mut q_icons: Query<(&VanCardIcon, &mut ImageNode)>,
) {
    let mut totals: bevy::platform::collections::HashMap<GearKind, u32> =
        bevy::platform::collections::HashMap::new();
    let mut avails: bevy::platform::collections::HashMap<GearKind, u32> =
        bevy::platform::collections::HashMap::new();
    let mut best_status: bevy::platform::collections::HashMap<GearKind, (f32, DockedCardStatus)> =
        bevy::platform::collections::HashMap::new();

    for (kind, docked, battery, salt, quartz, sage) in q_all_gear.iter() {
        *totals.entry(*kind).or_insert(0) += 1;
        if docked {
            *avails.entry(*kind).or_insert(0) += 1;
            let prio = docked_card_priority(battery, salt, quartz, sage);
            let status = if let Some(b) = battery {
                DockedCardStatus::Battery { level: b.level }
            } else if let Some(s) = salt {
                DockedCardStatus::Salt { charges: s.charges }
            } else if let Some(q) = quartz {
                DockedCardStatus::Quartz { cracks: q.cracks }
            } else if let Some(sg) = sage {
                DockedCardStatus::Sage {
                    consumed: sg.consumed,
                }
            } else {
                DockedCardStatus::Ready
            };
            best_status
                .entry(*kind)
                .and_modify(|cur| {
                    if prio > cur.0 {
                        *cur = (prio, status);
                    }
                })
                .or_insert((prio, status));
        }
    }

    for (badge, mut text, mut color) in q_stock.iter_mut() {
        let total = totals.get(&badge.0).copied().unwrap_or(0);
        let avail = avails.get(&badge.0).copied().unwrap_or(0);
        let label = format!("{avail}/{total}");
        if text.0 != label {
            text.0 = label;
        }
        color.0 = if avail == 0 {
            Color::srgba(0.85, 0.35, 0.35, 0.75)
        } else {
            colors::TRUCKUI_TEXT_COLOR.with_alpha(0.95)
        };
    }

    for (badge, mut text, mut color) in q_status.iter_mut() {
        let avail = avails.get(&badge.0).copied().unwrap_or(0);
        let status = if avail == 0 {
            DockedCardStatus::OutInField
        } else {
            best_status
                .get(&badge.0)
                .map(|(_, s)| *s)
                .unwrap_or(DockedCardStatus::Ready)
        };
        let (label, col) = match status {
            DockedCardStatus::OutInField => (
                "OUT IN FIELD".to_string(),
                Color::srgba(0.85, 0.45, 0.40, 0.85),
            ),
            DockedCardStatus::Battery { level } => {
                let pct = (level.clamp(0.0, 1.0) * 100.0).round();
                if level < 0.995 {
                    let c = if level < 0.5 {
                        Color::srgb(0.98, 0.72, 0.25)
                    } else {
                        Color::srgb(0.32, 0.92, 0.62)
                    };
                    (format!("⚡ {pct:.0}%"), c)
                } else {
                    ("100%".to_string(), Color::srgba(0.55, 0.88, 0.68, 0.80))
                }
            }
            DockedCardStatus::Salt { charges } => {
                let c = if charges < 4 {
                    Color::srgb(0.98, 0.72, 0.25)
                } else {
                    Color::srgba(0.75, 0.85, 0.82, 0.75)
                };
                (format!("{charges}/4"), c)
            }
            DockedCardStatus::Quartz { cracks } => {
                let integrity = 4_u8.saturating_sub(cracks);
                let c = if cracks > 0 {
                    Color::srgb(0.98, 0.72, 0.25)
                } else {
                    Color::srgba(0.75, 0.85, 0.82, 0.75)
                };
                (format!("{integrity}/4"), c)
            }
            DockedCardStatus::Sage { consumed } => {
                if consumed {
                    ("USED".to_string(), Color::srgba(0.75, 0.40, 0.35, 0.75))
                } else {
                    ("1/1".to_string(), Color::srgba(0.75, 0.85, 0.82, 0.75))
                }
            }
            DockedCardStatus::Ready => (String::new(), colors::TRUCKUI_TEXT_COLOR),
        };
        if text.0 != label {
            text.0 = label;
        }
        color.0 = col;
    }

    for (icon, mut img) in q_icons.iter_mut() {
        let avail = avails.get(&icon.0).copied().unwrap_or(0);
        img.color = if avail == 0 {
            Color::WHITE.with_alpha(0.30)
        } else {
            Color::WHITE
        };
    }
}

fn button_clicked(
    mut ev_clk: MessageReader<EventButtonClicked>,
    mut q_gear: Query<(&PlayerSprite, &mut PlayerGear, Has<MainPlayer>)>,
    q_docked: Query<&GearKind, With<DockedInVan>>,
    mut ev_loadout: MessageWriter<TruckLoadoutMessage>,
) {
    let Some(ev) = ev_clk.read().next() else {
        return;
    };

    let Some(mut p_gear) = q_gear
        .iter_mut()
        .find_map(|(_p, g, is_main)| if is_main { Some(g) } else { None })
    else {
        warn!(
            "button_clicked: no MainPlayer entity found; ignoring {:?}",
            ev.0
        );
        return;
    };
    match &ev.0 {
        LoadoutButton::Belt(slot) => {
            let slot_idx = *slot as usize;
            if p_gear.belt.get(slot_idx).copied().flatten().is_none() {
                return;
            }
            info!(
                "TRUCK_UI_CLIENT: sending ClearBeltSlot({}) with belt={:?}",
                slot, p_gear.belt
            );
            p_gear.clear_belt_slot(slot_idx);
            ev_loadout.write(TruckLoadoutMessage {
                action: TruckLoadoutAction::ClearBeltSlot(*slot),
            });
        }
        LoadoutButton::Backpack(slot) => {
            let slot_idx = *slot as usize;
            if p_gear.backpack.get(slot_idx).copied().flatten().is_none() {
                return;
            }
            info!("TRUCK_UI_CLIENT: sending ClearBackpackSlot({})", slot);
            p_gear.clear_backpack_slot(slot_idx);
            ev_loadout.write(TruckLoadoutMessage {
                action: TruckLoadoutAction::ClearBackpackSlot(*slot),
            });
        }
        LoadoutButton::Van(kind) => {
            if *kind == GearKind::None {
                warn!("Van button clicked but GearKind::None!");
                return;
            }
            if !q_docked.iter().any(|k| k == kind) {
                debug!(
                    "TRUCK_UI_CLIENT: ignoring Van({:?}) click; 0 copies docked in Van",
                    kind
                );
                return;
            }
            info!("TRUCK_UI_CLIENT: sending AddGear({:?})", kind);
            ev_loadout.write(TruckLoadoutMessage {
                action: TruckLoadoutAction::AddGear(*kind),
            });
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        (
            update_loadout_buttons,
            update_loadout_icons,
            update_van_stock_badges,
            button_clicked,
        )
            .run_if(in_state(InGameUiState::Truck)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_battery_badge_formats_thresholds_and_charging() {
        let (full, full_col) = format_slot_battery_badge(1.0, true);
        assert_eq!(full, "100%");
        assert!(full_col.to_srgba().green > full_col.to_srgba().red);

        let (mid_chg, mid_col) = format_slot_battery_badge(0.82, true);
        assert_eq!(mid_chg, "82%+");
        assert!(mid_col.to_srgba().green > mid_col.to_srgba().red);

        let (low, low_col) = format_slot_battery_badge(0.35, false);
        assert_eq!(low, "35%");
        assert!(low_col.to_srgba().red > 0.9 && low_col.to_srgba().green > 0.6);

        let (crit, crit_col) = format_slot_battery_badge(0.12, false);
        assert_eq!(crit, "12%");
        assert!(crit_col.to_srgba().red > 0.9 && crit_col.to_srgba().green < 0.5);
    }
}
