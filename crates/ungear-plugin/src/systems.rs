use bevy::prelude::*;
use unboard_core::components::mapcolor::MapColor;
use unboard_core::entity::GameSprite;
use uncommon_app_core::platform::plt::UI_SCALE;
use uncommon_states_core::UIContextState;
use ungear_core::assets::GearAssets;
use ungear_core::components::core::{
    GearSprite, StatusAccentColor, StatusText, StatusTextRefreshTimer,
};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::{DEFAULT_BACKPACK_CAPACITY, PlayerGear};
use ungear_core::resources::backpack::{
    BackpackChannelStatusText, BackpackCountText, BackpackOverlayRoot, BackpackSlotIcon,
    BackpackSlotProgress, BackpackSlotUi, BackpackUiState, BeltSlotAnimKind, BeltSlotIcon,
    BeltSlotKeycap, BeltSlotOnDot, BeltSlotProgress, BeltSlotUi, BeltUiFeedbackState,
    InventoryChannel, OverflowSlotIcon, OverflowSlotProgress, OverflowSlotRoot,
    horizontal_offset_px, icon_size_px, lerp_srgba, vertical_offset_px,
};
use ungear_core::resources::spawner::GearSpawnerRegistry;
use ungear_core::types::gear::equipment::{Hand, VisualKey};
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::flashlight::{Flashlight, FlashlightStatus};
use uninteraction_core::interaction::Toggleable;
use unmetrics_core::metrics::SendMetric;
use unplayer_core::components::PlayerTag;
use unplayer_core::components::{Inventory, InventoryNext, InventoryStats, MainPlayer};
use unrender_std::components::sprite_layer::SpriteLayer;
use unrender_std::resources::sprite_registry::SpriteRegistry;
use unspatial_core::perspective;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;

use crate::metrics;

fn update_deployed_gear_sprites(
    mut commands: Commands,
    mut q_gear: Query<(Entity, &Position, &GearSprite, Option<&mut Sprite>), With<DeployedGear>>,
    gear_assets: Res<GearAssets>,
    sprite_registry: Res<SpriteRegistry>,
) {
    let measure = metrics::UPDATE_DEPLOYED_GEAR_SPRITES.time_measure();
    for (entity, pos, gear_sprite, sprite) in q_gear.iter_mut() {
        let index = sprite_registry.get(&gear_sprite.0);
        if let Some(mut sprite) = sprite {
            if let Some(atlas) = &mut sprite.texture_atlas {
                atlas.index = index;
            }
        } else {
            commands.entity(entity).insert((
                Sprite {
                    image: gear_assets.gear.clone(),
                    texture_atlas: Some(TextureAtlas {
                        layout: gear_assets.gear_layout.clone(),
                        index,
                    }),
                    ..default()
                },
                Transform::from_translation(perspective::to_screen_coord(*pos))
                    .with_scale(Vec3::splat(0.25)),
                Visibility::Inherited,
                GameSprite,
                SpriteLayer::default(),
                MapColor::default(),
            ));
        }
    }
    measure.end_ms();
}

fn keyboard_gear(
    _keyboard_input: Res<ButtonInput<KeyCode>>,
    mut _q_gear: Query<&mut PlayerGear, With<PlayerTag>>,
    q_in_truck: Query<(), (With<MainPlayer>, With<InTruck>)>,
) {
    if !q_in_truck.is_empty() {
        // TODO: Implement using Entity-based gear
    }
}

/// Matches `unclassic_mode_core::colors::INVENTORY_STATS_COLOR` (`gear_ui.rs`).
const DEFAULT_INVENTORY_STATS_COLOR: Color = Color::srgba(0.7, 0.7, 0.7, 0.9);
const ACTIVE_BELT_BORDER_COLOR: Color = Color::srgba(1.0, 0.80, 0.28, 1.0);
const ACTIVE_BELT_BG_COLOR: Color = Color::srgba(0.15, 0.20, 0.27, 0.96);
const UNSELECTED_ON_BELT_BORDER_COLOR: Color = Color::srgba(0.22, 0.78, 0.42, 0.55);
const SELECTED_SLOT_BORDER_COLOR: Color = Color::srgba(0.88, 0.98, 1.0, 0.98);
const HOVERED_BAG_BORDER_COLOR: Color = Color::srgba(0.45, 0.82, 0.95, 0.75);
const INACTIVE_SLOT_BORDER_COLOR: Color = Color::srgba(0.30, 0.36, 0.42, 0.65);
const INACTIVE_BELT_BG_COLOR: Color = Color::srgba(0.07, 0.09, 0.12, 0.82);

fn sprite_idx_for_entity(
    entity: Option<Entity>,
    q_gearkind: &Query<&GearKind>,
    q_sprite: &Query<&GearSprite>,
    gear_registry: &GearSpawnerRegistry,
    sprite_registry: &SpriteRegistry,
) -> usize {
    let kind = entity
        .and_then(|e| q_gearkind.get(e).ok())
        .unwrap_or(&GearKind::None);
    entity
        .and_then(|e| q_sprite.get(e).ok())
        .map(|s| sprite_registry.get(&s.0))
        .or_else(|| {
            gear_registry
                .metadata
                .get(kind)
                .map(|m| sprite_registry.get(&m.sprite_idx))
        })
        .unwrap_or_else(|| sprite_registry.get(&VisualKey::new(VisualKey::NONE)))
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_gear_ui(
    q_gear: Query<&PlayerGear, With<MainPlayer>>,
    q_main_player: Query<(Entity, Has<PlayerGear>), With<MainPlayer>>,
    mut qi: Query<(&Inventory, &mut ImageNode), Without<InventoryNext>>,
    mut qin: Query<(&InventoryNext, &mut ImageNode), Without<Inventory>>,
    mut qs: Query<(&InventoryStats, &mut Text, &mut TextColor, &mut Node)>,
    q_gearkind: Query<&GearKind>,
    q_status: Query<(&StatusText, Option<&StatusAccentColor>)>,
    q_sprite: Query<&GearSprite>,
    gear_registry: Res<GearSpawnerRegistry>,
    sprite_registry: Res<SpriteRegistry>,
    mut dbg_timer: Local<u32>,
) {
    let measure = metrics::UPDATE_GEAR_UI.time_measure();
    let Some(player_gear) = q_gear.iter().next() else {
        *dbg_timer += 1;
        if *dbg_timer % 120 == 1 {
            let player_stats = q_main_player
                .iter()
                .map(|(ent, has_gear)| format!("{:?} (has_gear: {})", ent, has_gear))
                .collect::<Vec<_>>();
            warn!(
                "update_gear_ui: no MainPlayer with PlayerGear found (tick {}). Found players: {:?}",
                *dbg_timer, player_stats
            );
        }
        measure.end_ms();
        return;
    };
    *dbg_timer += 1;
    let active_ent = player_gear.resolved_active_hand();
    if *dbg_timer % 120 == 1 {
        let active_kind = active_ent.map(|e| (e, q_gearkind.get(e).ok()));
        debug!(
            "update_gear_ui: active_slot={:?} active_hand={:?} belt={:?} backpack_used={} (tick {})",
            player_gear.active_slot,
            active_kind,
            player_gear.belt,
            player_gear.backpack.iter().filter(|s| s.is_some()).count(),
            *dbg_timer
        );
    }

    // Legacy markers (kept harmlessly for compatibility)
    for (inv, mut image) in qi.iter_mut() {
        let entity = match inv.hand {
            Hand::Left => None,
            Hand::Right => active_ent,
        };
        if let Some(atlas) = &mut image.texture_atlas {
            atlas.index = sprite_idx_for_entity(
                entity,
                &q_gearkind,
                &q_sprite,
                &gear_registry,
                &sprite_registry,
            );
        }
    }

    for (inv_next, mut image) in qin.iter_mut() {
        let entity = inv_next
            .idx
            .and_then(|idx| player_gear.inventory.get(idx))
            .copied();
        if let Some(atlas) = &mut image.texture_atlas {
            atlas.index = sprite_idx_for_entity(
                entity,
                &q_gearkind,
                &q_sprite,
                &gear_registry,
                &sprite_registry,
            );
        }
    }

    // Active hand status readout (single selection)
    for (stats, mut text, mut text_color, mut node) in qs.iter_mut() {
        let entity = match stats.hand {
            Hand::Left => None,
            Hand::Right => active_ent,
        };
        let (status, accent) = entity
            .and_then(|e| q_status.get(e).ok())
            .map(|(s, a)| (s.0.clone(), a.and_then(|c| c.0)))
            .unwrap_or_default();
        text.0 = status;
        text_color.0 = accent.unwrap_or(DEFAULT_INVENTORY_STATS_COLOR);

        let is_visible = stats.hand == Hand::Right && !text.0.is_empty();
        node.display = if is_visible {
            Display::Flex
        } else {
            Display::None
        };
    }

    measure.end_ms();
}

fn tick_belt_ui_feedback(time: Res<Time>, mut feedback: ResMut<BeltUiFeedbackState>) {
    feedback.tick(time.delta_secs());
}

fn sync_background_belt_power_off_feedback(
    q_gear: Query<&PlayerGear, With<MainPlayer>>,
    q_gearkind: Query<&GearKind>,
    q_toggle: Query<(Option<&Toggleable>, Option<&Flashlight>)>,
    mut feedback: Option<ResMut<BeltUiFeedbackState>>,
    mut prev_slot_on: Local<[(Option<Entity>, bool); 4]>,
) {
    let Some(player_gear) = q_gear.iter().next() else {
        return;
    };
    for (idx, prev_entry) in prev_slot_on.iter_mut().enumerate() {
        let entity = player_gear.belt.get(idx).copied().flatten();
        let is_on = entity.is_some_and(|e| {
            q_toggle
                .get(e)
                .map(|(t, fl)| {
                    t.is_some_and(|t| t.is_on)
                        || fl.is_some_and(|f| f.status != FlashlightStatus::Off)
                })
                .unwrap_or(false)
        });
        let (prev_ent, prev_on) = *prev_entry;
        if let Some(ent) = entity
            && prev_ent == Some(ent)
            && prev_on
            && !is_on
            && q_gearkind.get(ent).is_ok_and(GearKind::is_light_emitter)
            && let Some(fb) = feedback.as_deref_mut()
            && fb.slot_anims[idx].is_none()
        {
            fb.trigger_power(idx, false, false);
        }
        *prev_entry = (entity, is_on);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_belt_ui(
    q_gear: Query<&PlayerGear, With<MainPlayer>>,
    mut q_belt_ui: Query<
        (
            &BeltSlotUi,
            Option<&Interaction>,
            &mut BorderColor,
            &mut BackgroundColor,
            &mut Node,
        ),
        (
            Without<BeltSlotIcon>,
            Without<BeltSlotOnDot>,
            Without<BeltSlotProgress>,
            Without<BeltSlotKeycap>,
            Without<OverflowSlotRoot>,
            Without<OverflowSlotProgress>,
        ),
    >,
    mut q_belt_icon: Query<
        (&BeltSlotIcon, &mut ImageNode, &mut Node),
        (
            Without<OverflowSlotIcon>,
            Without<BeltSlotUi>,
            Without<BeltSlotOnDot>,
            Without<BeltSlotProgress>,
            Without<BeltSlotKeycap>,
            Without<OverflowSlotRoot>,
            Without<OverflowSlotProgress>,
        ),
    >,
    mut q_belt_dot: Query<
        (&BeltSlotOnDot, &mut Node, &mut BackgroundColor),
        (
            Without<BeltSlotUi>,
            Without<BeltSlotIcon>,
            Without<BeltSlotProgress>,
            Without<BeltSlotKeycap>,
            Without<OverflowSlotRoot>,
            Without<OverflowSlotProgress>,
        ),
    >,
    mut q_belt_keycap: Query<(&BeltSlotKeycap, &mut TextColor)>,
    mut q_belt_prog: Query<
        (&BeltSlotProgress, &mut Node),
        (
            Without<BeltSlotUi>,
            Without<BeltSlotIcon>,
            Without<BeltSlotOnDot>,
            Without<BeltSlotKeycap>,
            Without<OverflowSlotRoot>,
            Without<OverflowSlotProgress>,
        ),
    >,
    mut q_ovf_root: Query<
        &mut Node,
        (
            With<OverflowSlotRoot>,
            Without<BeltSlotUi>,
            Without<BeltSlotIcon>,
            Without<BeltSlotOnDot>,
            Without<BeltSlotProgress>,
            Without<OverflowSlotProgress>,
        ),
    >,
    mut q_ovf_icon: Query<&mut ImageNode, (With<OverflowSlotIcon>, Without<BeltSlotIcon>)>,
    mut q_ovf_prog: Query<
        &mut Node,
        (
            With<OverflowSlotProgress>,
            Without<BeltSlotUi>,
            Without<BeltSlotIcon>,
            Without<BeltSlotOnDot>,
            Without<BeltSlotProgress>,
            Without<OverflowSlotRoot>,
        ),
    >,
    q_gearkind: Query<&GearKind>,
    q_sprite: Query<&GearSprite>,
    q_toggle: Query<(Option<&Toggleable>, Option<&Flashlight>)>,
    gear_registry: Res<GearSpawnerRegistry>,
    sprite_registry: Res<SpriteRegistry>,
    backpack_ui: Option<Res<BackpackUiState>>,
    feedback: Option<Res<BeltUiFeedbackState>>,
) {
    let Some(player_gear) = q_gear.iter().next() else {
        return;
    };
    let bp = backpack_ui.as_deref();
    let fb = feedback.as_deref();

    let active_belt_idx = player_gear.active_belt_index();
    let mut slot_is_on = [false; 4];
    for (idx, on_ref) in slot_is_on.iter_mut().enumerate() {
        let entity = player_gear.belt.get(idx).copied().flatten();
        *on_ref = entity.is_some_and(|e| {
            q_toggle
                .get(e)
                .map(|(t, fl)| {
                    t.is_some_and(|t| t.is_on)
                        || fl.is_some_and(|f| f.status != FlashlightStatus::Off)
                })
                .unwrap_or(false)
        });
    }

    for (slot_ui, interaction, mut border, mut bg, mut node) in &mut q_belt_ui {
        let idx = slot_ui.0;
        let idx_usize = idx as usize;
        let is_selected = active_belt_idx == Some(idx_usize);
        let is_bag_selected = bp.is_some_and(|b| b.selected_belt_slot == Some(idx));
        let is_on = slot_is_on.get(idx_usize).copied().unwrap_or(false);
        let anim = fb.and_then(|f| f.slot_anims.get(idx_usize).copied().flatten());

        node.top = Val::Px(vertical_offset_px(is_selected, anim) * UI_SCALE);
        node.left = Val::Px(horizontal_offset_px(anim) * UI_SCALE);
        let border_px = if is_selected || is_bag_selected {
            2.5
        } else {
            2.0
        };
        node.border = UiRect::all(Val::Px(border_px * UI_SCALE));

        let base_border = if is_bag_selected {
            SELECTED_SLOT_BORDER_COLOR
        } else if is_selected {
            ACTIVE_BELT_BORDER_COLOR
        } else if is_on {
            UNSELECTED_ON_BELT_BORDER_COLOR
        } else {
            INACTIVE_SLOT_BORDER_COLOR
        };

        let mut base_bg = if is_selected {
            ACTIVE_BELT_BG_COLOR
        } else {
            INACTIVE_BELT_BG_COLOR
        };
        match interaction.copied().unwrap_or(Interaction::None) {
            Interaction::Pressed => {
                base_bg = lerp_srgba(base_bg, Color::srgba(0.26, 0.34, 0.42, 0.98), 0.35);
            }
            Interaction::Hovered => {
                base_bg = lerp_srgba(base_bg, Color::srgba(0.20, 0.26, 0.34, 0.95), 0.25);
            }
            Interaction::None => {}
        }

        let (border_color, bg_color) = match anim {
            Some(a) => {
                let decay = 1.0 - a.progress();
                match a.kind {
                    BeltSlotAnimKind::SelectPop => (
                        lerp_srgba(base_border, Color::srgba(1.0, 0.98, 0.78, 1.0), decay),
                        lerp_srgba(base_bg, Color::srgba(0.32, 0.31, 0.22, 0.98), decay),
                    ),
                    BeltSlotAnimKind::PowerPulse { is_on: true } => (
                        lerp_srgba(base_border, Color::srgba(0.30, 0.96, 0.52, 1.0), decay),
                        lerp_srgba(base_bg, Color::srgba(0.12, 0.32, 0.20, 0.98), decay),
                    ),
                    BeltSlotAnimKind::PowerPulse { is_on: false } => (
                        lerp_srgba(base_border, Color::srgba(0.85, 0.55, 0.24, 0.95), decay),
                        lerp_srgba(base_bg, Color::srgba(0.22, 0.16, 0.12, 0.94), decay),
                    ),
                    BeltSlotAnimKind::EmptyShake => (
                        lerp_srgba(base_border, Color::srgba(0.75, 0.35, 0.28, 0.85), decay),
                        lerp_srgba(base_bg, Color::srgba(0.16, 0.09, 0.10, 0.88), decay),
                    ),
                }
            }
            None => (base_border, base_bg),
        };

        *border = BorderColor::all(border_color);
        bg.0 = bg_color;
    }

    for (icon, mut image, mut node) in &mut q_belt_icon {
        let idx_usize = icon.0 as usize;
        let entity = player_gear.belt.get(idx_usize).copied().flatten();
        if let Some(atlas) = &mut image.texture_atlas {
            atlas.index = sprite_idx_for_entity(
                entity,
                &q_gearkind,
                &q_sprite,
                &gear_registry,
                &sprite_registry,
            );
        }
        let anim = fb.and_then(|f| f.slot_anims.get(idx_usize).copied().flatten());
        let px = icon_size_px(anim) * UI_SCALE;
        node.width = Val::Px(px);
        node.height = Val::Px(px);
    }

    for (dot, mut node, mut bg) in &mut q_belt_dot {
        let idx_usize = dot.0 as usize;
        let is_on = slot_is_on.get(idx_usize).copied().unwrap_or(false);
        node.display = if is_on { Display::Flex } else { Display::None };
        let anim = fb.and_then(|f| f.slot_anims.get(idx_usize).copied().flatten());
        let base_dot = Color::srgba(0.30, 0.95, 0.45, 0.95);
        bg.0 = match anim {
            Some(a) if matches!(a.kind, BeltSlotAnimKind::PowerPulse { is_on: true }) => {
                lerp_srgba(
                    base_dot,
                    Color::srgba(0.65, 1.0, 0.75, 1.0),
                    1.0 - a.progress(),
                )
            }
            _ => base_dot,
        };
    }

    for (keycap, mut text_color) in &mut q_belt_keycap {
        let is_selected = active_belt_idx == Some(keycap.0 as usize);
        text_color.0 = if is_selected {
            Color::srgba(1.0, 0.90, 0.55, 1.0)
        } else {
            Color::srgba(0.72, 0.78, 0.85, 0.78)
        };
    }

    for (prog, mut node) in &mut q_belt_prog {
        let pct = match bp.and_then(|b| b.active_channel.as_ref()) {
            Some(ch @ InventoryChannel::DeployBelt { slot, .. }) if *slot == prog.0 => {
                ch.progress() * 100.0
            }
            _ => 0.0,
        };
        node.width = Val::Percent(pct);
    }

    let overflow = player_gear.overflow_entity();
    for mut node in &mut q_ovf_root {
        node.display = if overflow.is_some() {
            Display::Flex
        } else {
            Display::None
        };
    }
    for mut image in &mut q_ovf_icon {
        if let Some(atlas) = &mut image.texture_atlas {
            atlas.index = sprite_idx_for_entity(
                overflow,
                &q_gearkind,
                &q_sprite,
                &gear_registry,
                &sprite_registry,
            );
        }
    }
    for mut node in &mut q_ovf_prog {
        let pct = match bp.and_then(|b| b.active_channel.as_ref()) {
            Some(ch @ InventoryChannel::DeployOverflow { .. }) => ch.progress() * 100.0,
            _ => 0.0,
        };
        node.width = Val::Percent(pct);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_backpack_overlay_ui(
    q_gear: Query<&PlayerGear, With<MainPlayer>>,
    mut q_bag_root: Query<&mut Node, (With<BackpackOverlayRoot>, Without<BackpackSlotProgress>)>,
    mut q_bag_count: Query<
        &mut Text,
        (With<BackpackCountText>, Without<BackpackChannelStatusText>),
    >,
    mut q_bag_status: Query<
        &mut Text,
        (With<BackpackChannelStatusText>, Without<BackpackCountText>),
    >,
    mut q_bag_ui: Query<(&BackpackSlotUi, &mut BorderColor)>,
    mut q_bag_icon: Query<(&BackpackSlotIcon, &mut ImageNode)>,
    mut q_bag_prog: Query<(&BackpackSlotProgress, &mut Node), Without<BackpackOverlayRoot>>,
    q_gearkind: Query<&GearKind>,
    q_sprite: Query<&GearSprite>,
    gear_registry: Res<GearSpawnerRegistry>,
    sprite_registry: Res<SpriteRegistry>,
    backpack_ui: Option<Res<BackpackUiState>>,
) {
    let Some(player_gear) = q_gear.iter().next() else {
        return;
    };
    let bp = backpack_ui.as_deref();

    let bag_used = player_gear.backpack.iter().filter(|s| s.is_some()).count();
    let bag_cap = player_gear.backpack.len().max(DEFAULT_BACKPACK_CAPACITY);
    for mut text in &mut q_bag_count {
        let label = format!("{bag_used}/{bag_cap}");
        if text.0 != label {
            text.0 = label;
        }
    }

    let bag_open = bp.is_some_and(|b| b.is_open);
    for mut node in &mut q_bag_root {
        node.display = if bag_open {
            Display::Flex
        } else {
            Display::None
        };
    }

    for mut text in &mut q_bag_status {
        let status = match bp.and_then(|b| b.active_channel.as_ref()) {
            Some(ch) => format!("{} ({:.0}%)", ch.label(), ch.progress() * 100.0),
            None => "Click or [1]-[4] to swap · [Esc]/[Shift] Close".to_string(),
        };
        if text.0 != status {
            text.0 = status;
        }
    }

    for (slot_ui, mut border) in &mut q_bag_ui {
        let idx = slot_ui.0;
        let color = if bp.is_some_and(|b| b.selected_bag_slot == Some(idx)) {
            SELECTED_SLOT_BORDER_COLOR
        } else if bp.is_some_and(|b| b.hovered_bag_slot == Some(idx)) {
            HOVERED_BAG_BORDER_COLOR
        } else {
            INACTIVE_SLOT_BORDER_COLOR
        };
        *border = BorderColor::all(color);
    }

    for (icon, mut image) in &mut q_bag_icon {
        let entity = player_gear.backpack.get(icon.0 as usize).copied().flatten();
        if let Some(atlas) = &mut image.texture_atlas {
            atlas.index = sprite_idx_for_entity(
                entity,
                &q_gearkind,
                &q_sprite,
                &gear_registry,
                &sprite_registry,
            );
        }
    }

    for (prog, mut node) in &mut q_bag_prog {
        let pct = match bp.and_then(|b| b.active_channel.as_ref()) {
            Some(ch @ InventoryChannel::RummageSwap { bag_slot, .. }) if *bag_slot == prog.0 => {
                ch.progress() * 100.0
            }
            _ => 0.0,
        };
        node.width = Val::Percent(pct);
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        FixedUpdate,
        (
            update_gear_ui,
            update_backpack_overlay_ui,
            update_status_refresh_timers,
        )
            .run_if(in_state(UIContextState::InGame)),
    )
    .add_systems(
        Update,
        (
            tick_belt_ui_feedback
                .before(sync_background_belt_power_off_feedback)
                .run_if(resource_exists::<BeltUiFeedbackState>),
            sync_background_belt_power_off_feedback.before(update_belt_ui),
            update_belt_ui,
            update_deployed_gear_sprites,
            keyboard_gear,
        )
            .run_if(in_state(UIContextState::InGame)),
    );
}

fn update_status_refresh_timers(
    mut commands: Commands,
    mut q_status: Query<(Entity, &mut StatusTextRefreshTimer)>,
    time: Res<Time>,
) {
    for (entity, mut timer) in q_status.iter_mut() {
        timer.0.tick(time.delta());
        if timer.0.just_finished() {
            commands.entity(entity).remove::<StatusTextRefreshTimer>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_light_auto_off_triggers_power_off_pulse_without_pill_pulse() {
        let mut app = App::new();
        app.init_resource::<BeltUiFeedbackState>();
        app.add_systems(Update, sync_background_belt_power_off_feedback);

        let flashlight = app
            .world_mut()
            .spawn((
                GearKind::Flashlight,
                Flashlight {
                    status: FlashlightStatus::Mid,
                },
                Toggleable { is_on: true },
            ))
            .id();
        let uv = app
            .world_mut()
            .spawn((GearKind::UVTorch, Toggleable { is_on: false }))
            .id();

        let mut pg = PlayerGear::default();
        pg.add_gear_auto(flashlight);
        pg.add_gear_auto(uv);
        app.world_mut().spawn((pg, MainPlayer));

        app.update();
        assert!(app.world().resource::<BeltUiFeedbackState>().slot_anims[0].is_none());

        // Simulate background exclusion turning slot 0 OFF without manual input pulse.
        app.world_mut()
            .get_mut::<Toggleable>(flashlight)
            .unwrap()
            .is_on = false;
        app.world_mut()
            .get_mut::<Flashlight>(flashlight)
            .unwrap()
            .status = FlashlightStatus::Off;
        app.update();

        let fb = app.world().resource::<BeltUiFeedbackState>();
        assert!(matches!(
            fb.slot_anims[0],
            Some(anim) if anim.kind == BeltSlotAnimKind::PowerPulse { is_on: false }
        ));
        assert!(fb.pill_pulse.is_none());
    }
}
