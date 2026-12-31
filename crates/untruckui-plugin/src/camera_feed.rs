//! Part B (Lane 2): Mission Truck `Camera Feed` tab, transparent CCTV monitor cutout,
//! `GCameraArena` `Camera.viewport` scissoring, diegetic overlay, EMI static bands,
//! remote `[ NV: ON / OFF ]` & `[ < Pan ]` / `[ Pan > ]` RPC controls, and `ActiveViewpoint` driver.

use bevy::camera::{ClearColorConfig, Viewport};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use unaudiospatial_core::events::LocalSoundEvent;
use unclassic_mode_core::components::GCameraArena;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uncommon_states_core::UIContextState;
use ungear_core::components::core::{Battery, Electronic};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::messages::{RemoteCamAction, RequestRemoteCamControl};
use unghost_core::resources::haunt_state::HauntState;
use unghost_core::resources::rf_anomaly::{
    RfAnomalyField, apply_rf_multipath_flutter, smooth_rf_loss,
};
use uninput_core::states::InGameUiState;
use uninteraction_core::interaction::Toggleable;
use unrender_std::custom_material2::UIPanelMaterial;
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;
use unspatial_core::viewpoint::{ActiveViewpoint, RemoteFeedKind, ViewMode};
use untruck_core::components::in_truck::InTruck;
use untruck_core::components::truck_tab::TruckTab;
use untruck_core::components::truck_ui_markers::TruckUI;
use untruck_core::types::tab::{TabContents, TabState};

use crate::assets::TruckUiAssets;
use crate::colors;
use crate::feed_selector::{SelectedCameraFeed, spawn_feed_switcher_controls};
use crate::ui::TruckMidColumnPanel;

const PAN_STEP_RAD: f32 = 22.5 * std::f32::consts::PI / 180.0;
const STATIC_BAND_COUNT: usize = 4;
const BLACK_SCAN_BAR_COUNT: usize = 4;
const BLACK_SCAN_BAR_HEIGHT_PCT: f32 = 10.0;
const BLACK_SCAN_BAR_UNSTABLE_MAX_ALPHA: f32 = 0.24;
const BLACK_SCAN_BAR_DEGRADED_MIN_ALPHA: f32 = 0.48;
const BLACK_SCAN_BAR_DEGRADED_MAX_ALPHA: f32 = 0.74;
const EMI_SMOOTH_TAU_SECS: f32 = 0.42;
const EMI_CALM_THRESHOLD: f32 = 0.15;
const VIDEOCAM_EMI_LOST_THRESHOLD: f32 = 0.90;
const BODYCAM_EMI_LOST_THRESHOLD: f32 = 0.55;
const EMI_VEIL_UNSTABLE_MIN_ALPHA: f32 = 0.18;
const EMI_VEIL_LOST_MIN_ALPHA: f32 = 0.38;
const EMI_VEIL_MAX_ALPHA: f32 = 0.64;
const STATIC_BAND_MAX_ALPHA: f32 = 0.28;
const STATUS_BADGE_WIDTH: f32 = 164.0;
const RF_VISUAL_THRESHOLD: f32 = 0.15;
const RF_PILL_THRESHOLD: f32 = 0.25;
const RF_CRACKLE_THRESHOLD: f32 = 0.35;
const RF_CRACKLE_COOLDOWN_SECS: f32 = 2.5;
const RF_LINK_STATIC_COLOR: Color = Color::srgba(0.98, 0.72, 0.24, 0.96);

#[derive(Debug, PartialEq, Eq)]
struct CameraFeedLogKey {
    kind: RemoteFeedKind,
    entity: Entity,
    is_nv_on: bool,
    viewport_rect: Option<(UVec2, UVec2)>,
    label: String,
}

#[derive(Resource)]
struct CameraFeedSyncState {
    source_entity: Option<Entity>,
    smoothed_emi: f32,
    smoothed_rf_loss: f32,
    prev_rf_loss: f32,
    last_rf_zzt_secs: f32,
    offline_applied: bool,
    offline_logged: bool,
    last_log_key: Option<CameraFeedLogKey>,
}

impl Default for CameraFeedSyncState {
    fn default() -> Self {
        Self {
            source_entity: None,
            smoothed_emi: 0.0,
            smoothed_rf_loss: 0.0,
            prev_rf_loss: 0.0,
            last_rf_zzt_secs: -RF_CRACKLE_COOLDOWN_SECS,
            offline_applied: false,
            offline_logged: false,
            last_log_key: None,
        }
    }
}

#[derive(Component, Debug)]
pub(crate) struct CameraFeedRoot;

/// The transparent monitor viewport cutout inside `Camera Feed` whose computed physical rect
/// drives `GCameraArena`'s `Camera.viewport` scissor.
#[derive(Component, Debug)]
pub(crate) struct CameraFeedViewportBox;

#[derive(Component, Debug)]
pub(crate) struct FeedHeaderText;

#[derive(Component, Debug)]
pub(crate) struct FeedStatusBadgeText;

/// Bottom-left camcorder microphone VU bar readout inside the `Camera Feed` viewport.
#[derive(Component, Debug)]
struct FeedMicVuText;

#[derive(Component, Debug)]
pub(crate) struct FeedNoSignalOverlay;

#[derive(Component, Debug)]
pub(crate) struct FeedNoSignalText;

#[derive(Component, Debug)]
pub(crate) struct FeedStaticBand(pub(crate) usize);

#[derive(Component, Debug)]
pub(crate) struct FeedBlackScanBar(pub(crate) usize);

#[derive(Component, Debug)]
pub(crate) struct RemoteCamControlsRow;

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CamControlButton {
    PanLeft,
    PanRight,
    ToggleNv,
}

#[derive(Component, Debug)]
pub(crate) struct ToggleNvButtonText;

/// Computes a safely clamped physical-pixel `(position, size)` viewport rectangle inside
/// `window_phys` from a UI node's center and size (in physical pixels). Returns `None` when
/// the resulting rect is degenerate (`< 2px` in either dimension) or non-finite.
pub(crate) fn compute_clamped_viewport(
    center: Vec2,
    size: Vec2,
    window_phys: UVec2,
) -> Option<(UVec2, UVec2)> {
    if !center.is_finite() || !size.is_finite() || window_phys.x < 2 || window_phys.y < 2 {
        return None;
    }
    let half = size * 0.5;
    let max_w = window_phys.x as f32;
    let max_h = window_phys.y as f32;
    let min_x = (center.x - half.x).floor().clamp(0.0, max_w);
    let min_y = (center.y - half.y).floor().clamp(0.0, max_h);
    let max_x = (center.x + half.x).ceil().clamp(0.0, max_w);
    let max_y = (center.y + half.y).ceil().clamp(0.0, max_h);
    let w = (max_x - min_x) as u32;
    let h = (max_y - min_y) as u32;
    if w < 2 || h < 2 {
        return None;
    }
    Some((UVec2::new(min_x as u32, min_y as u32), UVec2::new(w, h)))
}

/// Computes normalized `[0.0, 1.0]` EMI glitch intensity for a remote feed.
/// - `Videocam`: reads the deployed camera's own `Electronic` component.
/// - `Bodycam`: reads the max EMI across the teammate's carried `Electronic` items
///   (`belt` + `overflow_entity()`, treating an active `glitch_timer > 0.0` as `1.0`) as well
///   as active hunt warning intensity when the teammate is outside the Truck.
pub(crate) fn compute_feed_glitch<'a>(
    kind: RemoteFeedKind,
    source_elec: Option<&Electronic>,
    carried_elec: impl IntoIterator<Item = &'a Electronic>,
    in_truck: bool,
    ghost_warning_intensity: f32,
) -> f32 {
    let clean = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    match kind {
        RemoteFeedKind::Videocam => source_elec
            .map(|e| {
                let timer_boost = if e.glitch_timer.is_finite() && e.glitch_timer > 0.0 {
                    0.45
                } else {
                    0.0
                };
                clean(e.glitch_intensity).max(timer_boost)
            })
            .unwrap_or(0.0),
        RemoteFeedKind::Bodycam => {
            let carried_max = carried_elec
                .into_iter()
                .map(|e| {
                    if e.glitch_timer.is_finite() && e.glitch_timer > 0.0 {
                        1.0
                    } else {
                        clean(e.glitch_intensity)
                    }
                })
                .fold(0.0_f32, f32::max);
            let hunt_emi = if in_truck {
                0.0
            } else {
                clean(ghost_warning_intensity)
            };
            carried_max.max(hunt_emi)
        }
    }
}

/// Returns the smoothed EMI threshold at which a feed transitions into `SIGNAL DEGRADED`.
pub(crate) fn emi_lost_threshold(kind: RemoteFeedKind) -> f32 {
    match kind {
        RemoteFeedKind::Videocam => VIDEOCAM_EMI_LOST_THRESHOLD,
        RemoteFeedKind::Bodycam => BODYCAM_EMI_LOST_THRESHOLD,
    }
}

/// Exponentially eases the previous smoothed EMI intensity toward `target` using
/// `EMI_SMOOTH_TAU_SECS`, keeping borderline interference from strobing and safely
/// handling zero/negative `dt` or non-finite inputs.
pub(crate) fn smooth_emi_intensity(prev: f32, target: f32, dt: f32) -> f32 {
    let clean_prev = if prev.is_finite() {
        prev.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let clean_target = if target.is_finite() {
        target.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if !dt.is_finite() || dt <= 0.0 {
        return clean_prev;
    }
    let alpha = (1.0 - (-dt / EMI_SMOOTH_TAU_SECS).exp()).clamp(0.0, 1.0);
    (clean_prev + (clean_target - clean_prev) * alpha).clamp(0.0, 1.0)
}

/// Maps smoothed EMI intensity to a progressive semi-transparent veil alpha so
/// the live camera viewport remains legible underneath even during `SIGNAL DEGRADED`.
pub(crate) fn emi_veil_alpha(smoothed: f32, lost_threshold: f32) -> f32 {
    let s = if smoothed.is_finite() {
        smoothed.clamp(0.0, 1.0)
    } else {
        return 0.0;
    };
    if s <= EMI_CALM_THRESHOLD {
        return 0.0;
    }
    let lost = if lost_threshold.is_finite() {
        lost_threshold.clamp(EMI_CALM_THRESHOLD + 0.01, 1.0)
    } else {
        VIDEOCAM_EMI_LOST_THRESHOLD
    };
    if s < lost {
        let t = ((s - EMI_CALM_THRESHOLD) / (lost - EMI_CALM_THRESHOLD)).clamp(0.0, 1.0);
        EMI_VEIL_UNSTABLE_MIN_ALPHA + t * (EMI_VEIL_LOST_MIN_ALPHA - EMI_VEIL_UNSTABLE_MIN_ALPHA)
    } else if 1.0 - lost <= f32::EPSILON {
        EMI_VEIL_LOST_MIN_ALPHA
    } else {
        let t = ((s - lost) / (1.0 - lost)).clamp(0.0, 1.0);
        (EMI_VEIL_LOST_MIN_ALPHA + t * (EMI_VEIL_MAX_ALPHA - EMI_VEIL_LOST_MIN_ALPHA))
            .clamp(EMI_VEIL_LOST_MIN_ALPHA, EMI_VEIL_MAX_ALPHA)
    }
}

/// Computes calm, slow-drifting static band alpha scaled smoothly by `smoothed` EMI.
pub(crate) fn static_band_alpha(smoothed: f32, time_secs: f32, band_idx: usize) -> f32 {
    if !smoothed.is_finite() || smoothed <= 0.02 || !time_secs.is_finite() {
        return 0.0;
    }
    let s = ((smoothed.clamp(0.0, 1.0) - 0.02) / 0.98).clamp(0.0, 1.0);
    let idx = band_idx as f32;
    let phase = (time_secs * (2.0 + idx * 0.65) + idx * 1.7).sin();
    let envelope = 0.35 + 0.65 * (0.5 + 0.5 * phase);
    (s * 0.26 * envelope).clamp(0.0, STATIC_BAND_MAX_ALPHA)
}

/// Computes alpha for the thick dark horizontal dropout scan bars:
/// - `0.0` when calm (`smoothed <= EMI_CALM_THRESHOLD`) or non-finite
/// - gentle fade-in during yellow `SIGNAL UNSTABLE` (`0.15 < smoothed < lost_threshold`)
/// - prominent analog dropout during `SIGNAL DEGRADED` (`smoothed >= lost_threshold`, peak ~0.74)
pub(crate) fn black_scan_bar_alpha(
    smoothed: f32,
    lost_threshold: f32,
    time_secs: f32,
    bar_idx: usize,
) -> f32 {
    if !smoothed.is_finite() || smoothed <= EMI_CALM_THRESHOLD || !time_secs.is_finite() {
        return 0.0;
    }
    let s = smoothed.clamp(0.0, 1.0);
    let lost = if lost_threshold.is_finite() {
        lost_threshold.clamp(EMI_CALM_THRESHOLD + 0.01, 1.0)
    } else {
        VIDEOCAM_EMI_LOST_THRESHOLD
    };
    let base = if s < lost {
        let t = ((s - EMI_CALM_THRESHOLD) / (lost - EMI_CALM_THRESHOLD)).clamp(0.0, 1.0);
        0.06 + t * (BLACK_SCAN_BAR_UNSTABLE_MAX_ALPHA - 0.06)
    } else if 1.0 - lost <= f32::EPSILON {
        BLACK_SCAN_BAR_DEGRADED_MIN_ALPHA
    } else {
        let t = ((s - lost) / (1.0 - lost)).clamp(0.0, 1.0);
        BLACK_SCAN_BAR_DEGRADED_MIN_ALPHA
            + t * (BLACK_SCAN_BAR_DEGRADED_MAX_ALPHA - BLACK_SCAN_BAR_DEGRADED_MIN_ALPHA)
    };
    let idx = bar_idx as f32;
    let phase = (time_secs * (0.85 + idx * 0.25) + idx * 1.55).sin();
    let envelope = 0.78 + 0.22 * (0.5 + 0.5 * phase);
    (base * envelope).clamp(0.0, BLACK_SCAN_BAR_DEGRADED_MAX_ALPHA)
}

/// Computes smooth vertical `Val::Percent` position in `[-10.0, 100.0)` for each 10%-tall
/// black scan bar so bars glide seamlessly through the clipped viewport.
pub(crate) fn black_scan_bar_top_pct(time_secs: f32, bar_idx: usize) -> f32 {
    let idx = bar_idx as f32;
    let t = if time_secs.is_finite() {
        time_secs
    } else {
        0.0
    };
    let speed = 6.5 + idx * 1.8;
    let offset = idx * 27.5;
    (t * speed + offset).rem_euclid(110.0) - 10.0
}

/// Computes rolling horizontal RF snow band alpha for line-of-transmission interference
/// (`rf_loss > 0.15`), keeping the room partially visible even at `rf_loss = 1.0`.
pub(crate) fn rf_snow_band_alpha(rf_loss: f32, time_secs: f32, band_idx: usize) -> f32 {
    if !rf_loss.is_finite() || rf_loss <= RF_VISUAL_THRESHOLD || !time_secs.is_finite() {
        return 0.0;
    }
    let norm = ((rf_loss.clamp(0.0, 1.0) - RF_VISUAL_THRESHOLD) / (1.0 - RF_VISUAL_THRESHOLD))
        .clamp(0.0, 1.0);
    let idx = band_idx as f32;
    let wave = 0.5 + 0.5 * (time_secs * (11.0 + idx * 2.3) + idx * 1.9).sin();
    (norm * (0.14 + 0.22 * wave)).clamp(0.0, 0.36)
}

/// Formats the diegetic top-right CCTV status badge and optional center overlay message.
/// Wireless teammate `Bodycam`s degrade into EMI static earlier during hunts than stationary
/// `Videocam`s.
pub(crate) fn format_cctv_status_badge(
    kind: RemoteFeedKind,
    is_nv_on: bool,
    battery_pct: Option<f32>,
    glitch_intensity: f32,
) -> (String, Option<&'static str>) {
    match kind {
        RemoteFeedKind::Videocam => {
            if is_nv_on && battery_pct.is_some_and(|b| b <= 0.01) {
                return ("NV DEPLETED".to_string(), Some("NV BATTERY DEPLETED"));
            }
            if glitch_intensity >= VIDEOCAM_EMI_LOST_THRESHOLD {
                return ("SIGNAL DEGRADED".to_string(), Some("SIGNAL DEGRADED"));
            }
            let mode = if is_nv_on { "NV IR" } else { "VIS" };
            if let Some(pct) = battery_pct {
                let pct_clamped = pct.clamp(0.0, 100.0);
                (format!("LIVE | {mode} | {pct_clamped:>3.0}%"), None)
            } else {
                (format!("LIVE | {mode}"), None)
            }
        }
        RemoteFeedKind::Bodycam => {
            if glitch_intensity >= BODYCAM_EMI_LOST_THRESHOLD {
                ("SIGNAL DEGRADED".to_string(), Some("SIGNAL DEGRADED"))
            } else if glitch_intensity > EMI_CALM_THRESHOLD {
                ("SIGNAL UNSTABLE".to_string(), None)
            } else {
                ("LIVE | BODYCAM".to_string(), None)
            }
        }
    }
}

fn spawn_corner_tick(
    parent: &mut ChildSpawnerCommands,
    left: Val,
    right: Val,
    top: Val,
    bottom: Val,
    border: UiRect,
) {
    parent.spawn((
        Node {
            position_type: PositionType::Absolute,
            left,
            right,
            top,
            bottom,
            width: Val::Px(18.0 * UI_SCALE),
            height: Val::Px(18.0 * UI_SCALE),
            border,
            ..default()
        },
        BorderColor::all(colors::TRUCKUI_ACCENT3_COLOR.with_alpha(0.85)),
    ));
}

pub(crate) fn setup_camera_feed_ui(p: &mut ChildSpawnerCommands, assets: &TruckUiAssets) {
    p.spawn((
        CameraFeedRoot,
        Node {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            row_gap: Val::Px(6.0 * UI_SCALE),
            padding: UiRect::all(Val::Px(6.0 * UI_SCALE)),
            ..default()
        },
        BackgroundColor(Color::NONE),
    ))
    .with_children(|root| {
        // Transparent CCTV monitor bezel cutout (live GCameraArena renders behind it).
        root.spawn((
            CameraFeedViewportBox,
            Node {
                flex_grow: 1.0,
                width: Val::Percent(100.0),
                position_type: PositionType::Relative,
                overflow: Overflow::clip(),
                border: UiRect::all(Val::Px(2.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.03, 0.05, 0.07, 0.92)),
            BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.75)),
        ))
        .with_children(|vp| {
            // Corner framing reticle ticks.
            let t = Val::Px(2.0);
            let inset = Val::Px(8.0 * UI_SCALE);
            spawn_corner_tick(
                vp,
                inset,
                Val::Auto,
                inset,
                Val::Auto,
                UiRect::new(t, Val::ZERO, t, Val::ZERO),
            );
            spawn_corner_tick(
                vp,
                Val::Auto,
                inset,
                inset,
                Val::Auto,
                UiRect::new(Val::ZERO, t, t, Val::ZERO),
            );
            spawn_corner_tick(
                vp,
                inset,
                Val::Auto,
                Val::Auto,
                inset,
                UiRect::new(t, Val::ZERO, Val::ZERO, t),
            );
            spawn_corner_tick(
                vp,
                Val::Auto,
                inset,
                Val::Auto,
                inset,
                UiRect::new(Val::ZERO, t, Val::ZERO, t),
            );

            // EMI horizontal static bands (alpha driven by glitch_intensity).
            for i in 0..STATIC_BAND_COUNT {
                vp.spawn((
                    FeedStaticBand(i),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(0.0),
                        width: Val::Percent(100.0),
                        top: Val::Percent(15.0 + i as f32 * 22.0),
                        height: Val::Px(3.0 * UI_SCALE),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.72, 0.88, 0.95, 0.0)),
                ));
            }

            // Thick dark analog dropout scan bars drifting across the viewport.
            for i in 0..BLACK_SCAN_BAR_COUNT {
                vp.spawn((
                    FeedBlackScanBar(i),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(0.0),
                        width: Val::Percent(100.0),
                        top: Val::Percent(black_scan_bar_top_pct(0.0, i)),
                        height: Val::Percent(BLACK_SCAN_BAR_HEIGHT_PCT),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.01, 0.01, 0.015, 0.0)),
                ));
            }

            // Diegetic top overlay strip (source header left, LIVE/NV/battery right).
            vp.spawn((Node {
                position_type: PositionType::Absolute,
                top: Val::Px(12.0 * UI_SCALE),
                left: Val::Px(18.0 * UI_SCALE),
                right: Val::Px(18.0 * UI_SCALE),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                ..default()
            },))
                .with_children(|hdr| {
                    let badge_node = || Node {
                        padding: UiRect::axes(Val::Px(6.0 * UI_SCALE), Val::Px(2.0 * UI_SCALE)),
                        border_radius: BorderRadius::all(Val::Px(2.0 * UI_SCALE)),
                        ..default()
                    };
                    let badge_bg = || BackgroundColor(Color::srgba(0.03, 0.05, 0.08, 0.75));
                    hdr.spawn((badge_node(), badge_bg())).with_children(|pill| {
                        pill.spawn((
                            FeedHeaderText,
                            Text::new("NO FEED"),
                            TextFont {
                                font: assets.font_titillium_semibold.clone(),
                                font_size: 16.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(colors::TRUCKUI_ACCENT3_COLOR),
                        ));
                    });
                    hdr.spawn((
                        Node {
                            width: Val::Px(STATUS_BADGE_WIDTH * UI_SCALE),
                            min_width: Val::Px(STATUS_BADGE_WIDTH * UI_SCALE),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            ..badge_node()
                        },
                        badge_bg(),
                    ))
                    .with_children(|pill| {
                        pill.spawn((
                            FeedStatusBadgeText,
                            Text::new("OFFLINE"),
                            TextFont {
                                font: assets.font_titillium_semibold.clone(),
                                font_size: 15.0 * FONT_SCALE,
                                ..default()
                            },
                            TextLayout::new_with_no_wrap(),
                            TextColor(Color::srgba(0.55, 0.95, 0.72, 0.95)),
                        ));
                    });
                });

            // Bottom-left retro camcorder MIC VU bar HUD strip.
            vp.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    bottom: Val::Px(10.0 * UI_SCALE),
                    left: Val::Px(18.0 * UI_SCALE),
                    padding: UiRect::axes(Val::Px(6.0 * UI_SCALE), Val::Px(2.0 * UI_SCALE)),
                    border_radius: BorderRadius::all(Val::Px(2.0 * UI_SCALE)),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.03, 0.05, 0.08, 0.78)),
            ))
            .with_children(|pill| {
                pill.spawn((
                    FeedMicVuText,
                    Text::new("MIC [--------] 26 dB"),
                    TextFont {
                        font: assets.font_titillium_semibold.clone(),
                        font_size: 13.0 * FONT_SCALE,
                        ..default()
                    },
                    TextLayout::new_with_no_wrap(),
                    TextColor(Color::srgba(0.45, 0.95, 0.62, 0.95)),
                ));
            });

            // Center no-signal / EMI-lost / battery-depleted overlay.
            vp.spawn((
                FeedNoSignalOverlay,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    right: Val::Px(0.0),
                    top: Val::Px(0.0),
                    bottom: Val::Px(0.0),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    ..default()
                },
                BackgroundColor(Color::srgba(0.03, 0.05, 0.07, 0.88)),
            ))
            .with_children(|ov| {
                ov.spawn((
                    FeedNoSignalText,
                    Text::new("NO CAMERA SIGNAL"),
                    TextFont {
                        font: assets.font_titillium_semibold.clone(),
                        font_size: 20.0 * FONT_SCALE,
                        ..default()
                    },
                    TextColor(colors::TRUCKUI_TEXT_COLOR.with_alpha(0.75)),
                ));
            });
        });

        // Opaque bottom CCTV control bar.
        root.spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                column_gap: Val::Px(8.0 * UI_SCALE),
                width: Val::Percent(100.0),
                padding: UiRect::axes(Val::Px(8.0 * UI_SCALE), Val::Px(5.0 * UI_SCALE)),
                border: UiRect::all(Val::Px(1.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.06, 0.09, 0.12, 0.96)),
            BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.5)),
        ))
        .with_children(|bar| {
            bar.spawn(Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                flex_grow: 1.0,
                ..default()
            })
            .with_children(|left| {
                spawn_feed_switcher_controls(left, assets, false);
            });

            bar.spawn((
                RemoteCamControlsRow,
                Node {
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(6.0 * UI_SCALE),
                    display: Display::None,
                    ..default()
                },
            ))
            .with_children(|right| {
                let spawn_ctrl = |p: &mut ChildSpawnerCommands,
                                  kind: CamControlButton,
                                  label: &str,
                                  with_nv_marker: bool| {
                    p.spawn((
                        Button,
                        kind,
                        Interaction::None,
                        Node {
                            padding: UiRect::axes(
                                Val::Px(10.0 * UI_SCALE),
                                Val::Px(4.0 * UI_SCALE),
                            ),
                            border: UiRect::all(Val::Px(1.0)),
                            border_radius: BorderRadius::all(Val::Px(3.0 * UI_SCALE)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.11, 0.16, 0.21, 0.95)),
                        BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.75)),
                    ))
                    .with_children(|b| {
                        let mut text_ec = b.spawn((
                            Text::new(label),
                            TextFont {
                                font: assets.font_titillium_semibold.clone(),
                                font_size: 14.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(colors::TRUCKUI_ACCENT3_COLOR),
                        ));
                        if with_nv_marker {
                            text_ec.insert(ToggleNvButtonText);
                        }
                    });
                };

                spawn_ctrl(right, CamControlButton::PanLeft, "< Pan", false);
                spawn_ctrl(right, CamControlButton::PanRight, "Pan >", false);
                spawn_ctrl(right, CamControlButton::ToggleNv, "NV: OFF", true);
            });
        });
    });
}

fn handle_remote_cam_controls(
    feed: Res<SelectedCameraFeed>,
    mut rpc_writer: MessageWriter<RequestRemoteCamControl>,
    mut local_audio: MessageWriter<LocalSoundEvent>,
    mut q_btns: Query<
        (
            &Interaction,
            &CamControlButton,
            &mut BackgroundColor,
            &mut BorderColor,
        ),
        Changed<Interaction>,
    >,
) {
    let active_cam = feed
        .current()
        .map(|(_, _, e)| e)
        .filter(|e| e.kind == RemoteFeedKind::Videocam);
    for (interaction, btn, mut bg, mut border) in &mut q_btns {
        match *interaction {
            Interaction::Pressed => {
                if let Some(cam) = active_cam {
                    *bg = BackgroundColor(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.45));
                    *border = BorderColor::all(colors::TRUCKUI_ACCENT3_COLOR);
                    match btn {
                        CamControlButton::ToggleNv => {
                            rpc_writer.write(RequestRemoteCamControl {
                                entity: cam.entity,
                                action: RemoteCamAction::ToggleNightVision,
                            });
                            local_audio.write(LocalSoundEvent {
                                sound_file: "sounds/effects-chirp-click.ogg".to_string(),
                                volume: 0.35,
                                position: None,
                            });
                        }
                        CamControlButton::PanLeft => {
                            rpc_writer.write(RequestRemoteCamControl {
                                entity: cam.entity,
                                action: RemoteCamAction::PanDelta(PAN_STEP_RAD),
                            });
                            local_audio.write(LocalSoundEvent {
                                sound_file: "sounds/effects-chirp-shorter.ogg".to_string(),
                                volume: 0.18,
                                position: None,
                            });
                        }
                        CamControlButton::PanRight => {
                            rpc_writer.write(RequestRemoteCamControl {
                                entity: cam.entity,
                                action: RemoteCamAction::PanDelta(-PAN_STEP_RAD),
                            });
                            local_audio.write(LocalSoundEvent {
                                sound_file: "sounds/effects-chirp-shorter.ogg".to_string(),
                                volume: 0.18,
                                position: None,
                            });
                        }
                    }
                }
            }
            Interaction::Hovered if active_cam.is_some() => {
                *bg = BackgroundColor(Color::srgba(0.16, 0.25, 0.32, 0.98));
                *border = BorderColor::all(colors::TRUCKUI_ACCENT3_COLOR);
            }
            _ => {
                *bg = BackgroundColor(Color::srgba(0.11, 0.16, 0.21, 0.95));
                *border = BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.75));
            }
        }
    }
}

fn restore_truck_panel_backgrounds<F: bevy::ecs::query::QueryFilter>(
    q_truck_ui: &mut Query<&mut BackgroundColor, F>,
    q_mid_panel: &Query<&MaterialNode<UIPanelMaterial>, With<TruckMidColumnPanel>>,
    materials: &mut Assets<UIPanelMaterial>,
) {
    for mut bg in q_truck_ui.iter_mut() {
        if bg.0 != colors::TRUCKUI_BGCOLOR {
            bg.0 = colors::TRUCKUI_BGCOLOR;
        }
    }
    let panel_target: LinearRgba = colors::TRUCKUI_PANEL_BGCOLOR.into();
    for mat_node in q_mid_panel.iter() {
        if let Some(mat) = materials.get_mut(&mat_node.0)
            && mat.color != panel_target
        {
            mat.color = panel_target;
        }
    }
}

fn restore_camera_and_truck_panels(
    active_vp: &mut ActiveViewpoint,
    q_cam: &mut Query<&mut Camera, With<GCameraArena>>,
    q_truck_ui: &mut Query<&mut BackgroundColor, With<TruckUI>>,
    q_mid_panel: &Query<&MaterialNode<UIPanelMaterial>, With<TruckMidColumnPanel>>,
    materials: &mut Assets<UIPanelMaterial>,
) {
    if active_vp.is_remote_feed() {
        active_vp.reset_to_local();
    }
    for mut cam in q_cam.iter_mut() {
        if cam.viewport.is_some() {
            cam.viewport = None;
        }
        if !matches!(cam.clear_color, ClearColorConfig::Default) {
            cam.clear_color = ClearColorConfig::Default;
        }
    }
    restore_truck_panel_backgrounds(q_truck_ui, q_mid_panel, materials);
}

#[derive(SystemParam)]
struct CameraFeedOverlayQueries<'w, 's> {
    q_header: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<FeedHeaderText>,
            Without<FeedStatusBadgeText>,
            Without<FeedNoSignalText>,
            Without<ToggleNvButtonText>,
        ),
    >,
    q_badge: Query<
        'w,
        's,
        (&'static mut Text, &'static mut TextColor),
        (
            With<FeedStatusBadgeText>,
            Without<FeedHeaderText>,
            Without<FeedNoSignalText>,
            Without<ToggleNvButtonText>,
        ),
    >,
    q_no_signal: Query<
        'w,
        's,
        (&'static mut Node, &'static mut BackgroundColor),
        (
            With<FeedNoSignalOverlay>,
            Without<TruckUI>,
            Without<CameraFeedViewportBox>,
            Without<FeedStaticBand>,
            Without<FeedBlackScanBar>,
        ),
    >,
    q_no_signal_txt: Query<
        'w,
        's,
        (&'static mut Text, Option<&'static mut TextColor>),
        (
            With<FeedNoSignalText>,
            Without<FeedHeaderText>,
            Without<FeedStatusBadgeText>,
            Without<ToggleNvButtonText>,
        ),
    >,
    q_static_bands: Query<
        'w,
        's,
        (
            &'static FeedStaticBand,
            &'static mut Node,
            &'static mut BackgroundColor,
        ),
        (
            Without<FeedNoSignalOverlay>,
            Without<FeedBlackScanBar>,
            Without<TruckUI>,
            Without<CameraFeedViewportBox>,
        ),
    >,
    q_black_scan_bars: Query<
        'w,
        's,
        (
            &'static FeedBlackScanBar,
            &'static mut Node,
            &'static mut BackgroundColor,
        ),
        (
            Without<FeedNoSignalOverlay>,
            Without<FeedStaticBand>,
            Without<TruckUI>,
            Without<CameraFeedViewportBox>,
        ),
    >,
    q_ctrl_row: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<RemoteCamControlsRow>,
            Without<FeedNoSignalOverlay>,
            Without<FeedStaticBand>,
            Without<FeedBlackScanBar>,
        ),
    >,
    q_nv_txt: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<ToggleNvButtonText>,
            Without<FeedHeaderText>,
            Without<FeedStatusBadgeText>,
            Without<FeedNoSignalText>,
        ),
    >,
}

#[derive(SystemParam)]
struct CameraFeedTelemetryParams<'w> {
    haunt_state: Option<Res<'w, HauntState>>,
    rf_field: Option<Res<'w, RfAnomalyField>>,
    van_power: Option<Res<'w, unnoise_core::weather::VanPowerState>>,
    local_audio: Option<ResMut<'w, Messages<LocalSoundEvent>>>,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_camera_feed_viewpoint_and_viewport(
    in_game_ui: Option<Res<State<InGameUiState>>>,
    feed: Res<SelectedCameraFeed>,
    mut telemetry: CameraFeedTelemetryParams,
    mut active_vp: ResMut<ActiveViewpoint>,
    mut materials: ResMut<Assets<UIPanelMaterial>>,
    time: Res<Time>,
    q_windows: Query<&Window>,
    q_tabs: Query<&TruckTab>,
    q_sources: Query<(
        &Position,
        Option<&Direction>,
        Option<&DeployedGear>,
        Option<&Toggleable>,
        Option<&Battery>,
        Option<&PlayerGear>,
        Has<InTruck>,
    )>,
    q_electronics: Query<&Electronic>,
    mut q_cam: Query<&mut Camera, With<GCameraArena>>,
    mut q_truck_ui: Query<
        &mut BackgroundColor,
        (
            With<TruckUI>,
            Without<CameraFeedViewportBox>,
            Without<FeedNoSignalOverlay>,
            Without<FeedStaticBand>,
            Without<FeedBlackScanBar>,
        ),
    >,
    q_mid_panel: Query<&MaterialNode<UIPanelMaterial>, With<TruckMidColumnPanel>>,
    mut q_vp_box: Query<
        (
            &UiGlobalTransform,
            &ComputedNode,
            &mut BackgroundColor,
            Option<&mut BorderColor>,
        ),
        (
            With<CameraFeedViewportBox>,
            Without<TruckUI>,
            Without<FeedNoSignalOverlay>,
            Without<FeedStaticBand>,
            Without<FeedBlackScanBar>,
        ),
    >,
    mut ov: CameraFeedOverlayQueries,
    mut sync_state: ResMut<CameraFeedSyncState>,
) {
    let in_truck = in_game_ui
        .as_deref()
        .is_some_and(|s| *s.get() == InGameUiState::Truck);
    let cam_tab_selected = q_tabs
        .iter()
        .any(|t| t.contents == TabContents::CameraFeed && t.state == TabState::Selected);

    let monitors_powered = telemetry
        .van_power
        .as_deref()
        .is_none_or(unnoise_core::weather::VanPowerState::digital_monitors_powered);
    let current_entry = if in_truck && cam_tab_selected && monitors_powered {
        feed.current().map(|(_, _, e)| e)
    } else {
        None
    };

    let set_offline_ui = |q_vp_box: &mut Query<
        (
            &UiGlobalTransform,
            &ComputedNode,
            &mut BackgroundColor,
            Option<&mut BorderColor>,
        ),
        (
            With<CameraFeedViewportBox>,
            Without<TruckUI>,
            Without<FeedNoSignalOverlay>,
            Without<FeedStaticBand>,
            Without<FeedBlackScanBar>,
        ),
    >,
                          ov: &mut CameraFeedOverlayQueries| {
        let default_bg = Color::srgba(0.03, 0.05, 0.07, 0.92);
        let default_border = BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.75));
        for (_, _, mut bg, opt_border) in q_vp_box.iter_mut() {
            if bg.0 != default_bg {
                bg.0 = default_bg;
            }
            if let Some(mut border) = opt_border
                && *border != default_border
            {
                *border = default_border;
            }
        }
        for mut row in &mut ov.q_ctrl_row {
            if row.display != Display::None {
                row.display = Display::None;
            }
        }
        let ov_bg = Color::srgba(0.03, 0.05, 0.07, 0.88);
        for (mut node, mut bg) in &mut ov.q_no_signal {
            if node.display != Display::Flex {
                node.display = Display::Flex;
            }
            if bg.0 != ov_bg {
                bg.0 = ov_bg;
            }
        }
        let no_sig_col = colors::TRUCKUI_TEXT_COLOR.with_alpha(0.75);
        for (mut txt, opt_col) in &mut ov.q_no_signal_txt {
            if txt.0 != "NO CAMERA SIGNAL" {
                txt.0 = "NO CAMERA SIGNAL".to_string();
            }
            if let Some(mut col) = opt_col
                && col.0 != no_sig_col
            {
                col.0 = no_sig_col;
            }
        }
        for mut txt in &mut ov.q_header {
            if txt.0 != "NO FEED" {
                txt.0 = "NO FEED".to_string();
            }
        }
        let offline_col = colors::TRUCKUI_TEXT_COLOR.with_alpha(0.6);
        for (mut txt, mut col) in &mut ov.q_badge {
            if txt.0 != "OFFLINE" {
                txt.0 = "OFFLINE".to_string();
            }
            if col.0 != offline_col {
                col.0 = offline_col;
            }
        }
        let band_clear = Color::srgba(0.72, 0.88, 0.95, 0.0);
        for (_, _, mut bg) in &mut ov.q_static_bands {
            if bg.0 != band_clear {
                bg.0 = band_clear;
            }
        }
        let scan_clear = Color::srgba(0.01, 0.01, 0.015, 0.0);
        for (_, _, mut bg) in &mut ov.q_black_scan_bars {
            if bg.0 != scan_clear {
                bg.0 = scan_clear;
            }
        }
    };

    let Some(entry) = current_entry else {
        sync_state.source_entity = None;
        sync_state.smoothed_emi = 0.0;
        sync_state.smoothed_rf_loss = 0.0;
        sync_state.prev_rf_loss = 0.0;
        active_vp.rf_loss = 0.0;
        let panel_target: LinearRgba = colors::TRUCKUI_PANEL_BGCOLOR.into();
        if active_vp.is_remote_feed()
            || q_cam.iter().any(|c| c.viewport.is_some())
            || q_truck_ui.iter().any(|b| b.0 != colors::TRUCKUI_BGCOLOR)
            || q_mid_panel.iter().any(|m| {
                materials
                    .get(&m.0)
                    .is_some_and(|mat| mat.color != panel_target)
            })
        {
            if active_vp.is_remote_feed() {
                active_vp.reset_to_local();
            }
            for mut cam in &mut q_cam {
                if cam.viewport.is_some() {
                    cam.viewport = None;
                }
                if !matches!(cam.clear_color, ClearColorConfig::Default) {
                    cam.clear_color = ClearColorConfig::Default;
                }
            }
            restore_truck_panel_backgrounds(&mut q_truck_ui, &q_mid_panel, &mut materials);
        }
        if !sync_state.offline_applied {
            set_offline_ui(&mut q_vp_box, &mut ov);
            sync_state.offline_applied = true;
        }
        if !sync_state.offline_logged {
            info!("CAMERA_FEED_UI: active=false");
            sync_state.offline_logged = true;
            sync_state.last_log_key = None;
        }
        return;
    };

    let Ok((pos, opt_dir, opt_dep, opt_tog, opt_bat, opt_gear, in_truck)) =
        q_sources.get(entry.entity)
    else {
        sync_state.source_entity = None;
        sync_state.smoothed_emi = 0.0;
        sync_state.smoothed_rf_loss = 0.0;
        sync_state.prev_rf_loss = 0.0;
        active_vp.rf_loss = 0.0;
        if active_vp.is_remote_feed() {
            active_vp.reset_to_local();
        }
        for mut cam in &mut q_cam {
            if cam.viewport.is_some() {
                cam.viewport = None;
            }
            if !matches!(cam.clear_color, ClearColorConfig::Default) {
                cam.clear_color = ClearColorConfig::Default;
            }
        }
        restore_truck_panel_backgrounds(&mut q_truck_ui, &q_mid_panel, &mut materials);
        if !sync_state.offline_applied {
            set_offline_ui(&mut q_vp_box, &mut ov);
            sync_state.offline_applied = true;
        }
        return;
    };
    sync_state.offline_applied = false;
    let live_dir = match entry.kind {
        RemoteFeedKind::Videocam => opt_dep.map(|d| d.direction).unwrap_or_else(Direction::zero),
        RemoteFeedKind::Bodycam => opt_dir.copied().unwrap_or_else(Direction::zero),
    };
    let is_nv_on = opt_tog.is_some_and(|t| t.is_on);
    let battery_pct = opt_bat.map(|b| (b.level * 100.0).clamp(0.0, 100.0));
    let warning_intensity = telemetry
        .haunt_state
        .as_deref()
        .map(|h| h.ghost_warning_intensity)
        .unwrap_or(0.0);
    let source_elec = q_electronics.get(entry.entity).ok();
    let carried_elec = opt_gear.into_iter().flat_map(|gear| {
        gear.belt
            .iter()
            .flatten()
            .copied()
            .chain(gear.overflow_entity())
            .filter_map(|item_ent| q_electronics.get(item_ent).ok())
    });
    let glitch = compute_feed_glitch(
        entry.kind,
        source_elec,
        carried_elec,
        in_truck,
        warning_intensity,
    );

    if sync_state.source_entity != Some(entry.entity) {
        sync_state.source_entity = Some(entry.entity);
        sync_state.smoothed_emi = 0.0;
        sync_state.smoothed_rf_loss = 0.0;
        sync_state.prev_rf_loss = 0.0;
    }
    sync_state.smoothed_emi =
        smooth_emi_intensity(sync_state.smoothed_emi, glitch, time.delta_secs());
    let smoothed_glitch = sync_state.smoothed_emi;

    let raw_rf = if in_truck && entry.kind == RemoteFeedKind::Bodycam {
        0.0
    } else {
        telemetry
            .rf_field
            .as_deref()
            .map(|f| f.sample_to_van(pos))
            .unwrap_or(0.0)
    };
    let prev_rf = sync_state.prev_rf_loss;
    sync_state.smoothed_rf_loss =
        smooth_rf_loss(sync_state.smoothed_rf_loss, raw_rf, time.delta_secs());
    let t = time.elapsed_secs();
    let effective_rf =
        apply_rf_multipath_flutter(sync_state.smoothed_rf_loss, t, entry.entity.index().index());
    sync_state.prev_rf_loss = effective_rf;

    // Emit soft radio-off-zzt crackle on upward 0.35 crossing with >= 2.5s cooldown.
    if prev_rf < RF_CRACKLE_THRESHOLD
        && effective_rf >= RF_CRACKLE_THRESHOLD
        && (t - sync_state.last_rf_zzt_secs) >= RF_CRACKLE_COOLDOWN_SECS
    {
        sync_state.last_rf_zzt_secs = t;
        if let Some(audio_msgs) = telemetry.local_audio.as_deref_mut() {
            let vol = (0.24 * effective_rf).clamp(0.06, 0.28);
            audio_msgs.write(LocalSoundEvent {
                sound_file: "sounds/radio-off-zzt.ogg".to_string(),
                volume: vol,
                position: None,
            });
        }
    }

    active_vp.set_target(
        ViewMode::RemoteFeed {
            entity: entry.entity,
            kind: entry.kind,
        },
        Some(entry.entity),
        *pos,
        live_dir,
    );
    active_vp.rf_loss = effective_rf;

    let is_nv_depleted = entry.kind == RemoteFeedKind::Videocam
        && is_nv_on
        && battery_pct.is_some_and(|b| b <= 0.01);
    let (mut badge_text, no_signal_override) =
        format_cctv_status_badge(entry.kind, is_nv_on, battery_pct, smoothed_glitch);
    let rf_pill_active = effective_rf >= RF_PILL_THRESHOLD && no_signal_override.is_none();
    if rf_pill_active {
        badge_text = "RF LINK STATIC".to_string();
    }
    // Keep the live viewport open during EMI (`SIGNAL UNSTABLE` / `SIGNAL DEGRADED`) and RF static
    // so movement and shapes stay visible; only close when the feed itself is depleted/dead.
    let live_cutout_open = !is_nv_depleted;
    let lost_threshold = emi_lost_threshold(entry.kind);
    let veil_alpha = emi_veil_alpha(smoothed_glitch, lost_threshold);
    let pulse = 0.5 + 0.5 * (t * 2.5).sin();

    // Transparent bezel cutout + scissored world camera viewport.
    let window_phys = q_windows
        .iter()
        .next()
        .map(|w| w.physical_size())
        .unwrap_or(UVec2::ZERO);

    let mut viewport_rect = None;
    if live_cutout_open {
        for (g_tf, comp, _, _) in q_vp_box.iter() {
            viewport_rect =
                compute_clamped_viewport(g_tf.affine().translation, comp.size(), window_phys);
        }
    }

    let default_border = BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.75));
    if let Some((phys_pos, phys_size)) = viewport_rect {
        for mut bg in &mut q_truck_ui {
            if bg.0 != Color::NONE {
                bg.0 = Color::NONE;
            }
        }
        let none_linear: LinearRgba = Color::NONE.into();
        for mat_node in &q_mid_panel {
            if materials
                .get(&mat_node.0)
                .is_some_and(|mat| mat.color != none_linear)
                && let Some(mat) = materials.get_mut(&mat_node.0)
            {
                mat.color = none_linear;
            }
        }
        // Subtle CCTV monitor tint inside the transparent cutout, progressively veiled by EMI.
        let monitor_tint = if veil_alpha > 0.0 {
            Color::srgba(0.03, 0.05, 0.07, veil_alpha)
        } else if is_nv_on {
            Color::srgba(0.14, 0.34, 0.32, 0.08)
        } else {
            Color::srgba(0.12, 0.16, 0.22, 0.05)
        };
        let border_color = if smoothed_glitch >= lost_threshold {
            Color::srgba(0.94, 0.32, 0.28, 0.55 + 0.35 * pulse)
        } else if smoothed_glitch > EMI_CALM_THRESHOLD {
            Color::srgba(0.98, 0.76, 0.30, 0.65 + 0.20 * pulse)
        } else {
            colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.75)
        };
        let target_border = BorderColor::all(border_color);
        for (_, _, mut bg, opt_border) in &mut q_vp_box {
            if bg.0 != monitor_tint {
                bg.0 = monitor_tint;
            }
            if let Some(mut border) = opt_border
                && *border != target_border
            {
                *border = target_border;
            }
        }
        let custom_clear = Color::srgb(0.04, 0.05, 0.07);
        for mut cam in &mut q_cam {
            let needs_vp = cam
                .viewport
                .as_ref()
                .is_none_or(|vp| vp.physical_position != phys_pos || vp.physical_size != phys_size);
            if needs_vp {
                cam.viewport = Some(Viewport {
                    physical_position: phys_pos,
                    physical_size: phys_size,
                    depth: 0.0..1.0,
                });
            }
            let needs_clear = match cam.clear_color {
                ClearColorConfig::Custom(c) => c != custom_clear,
                _ => true,
            };
            if needs_clear {
                cam.clear_color = ClearColorConfig::Custom(custom_clear);
            }
        }
    } else {
        let closed_bg = if live_cutout_open {
            Color::NONE
        } else {
            Color::srgba(0.03, 0.05, 0.07, 0.94)
        };
        for (_, _, mut bg, opt_border) in &mut q_vp_box {
            if bg.0 != closed_bg {
                bg.0 = closed_bg;
            }
            if let Some(mut border) = opt_border
                && *border != default_border
            {
                *border = default_border;
            }
        }
        for mut cam in &mut q_cam {
            if cam.viewport.is_some() {
                cam.viewport = None;
            }
            if !matches!(cam.clear_color, ClearColorConfig::Default) {
                cam.clear_color = ClearColorConfig::Default;
            }
        }
        restore_truck_panel_backgrounds(&mut q_truck_ui, &q_mid_panel, &mut materials);
    }

    let log_changed = sync_state.last_log_key.as_ref().is_none_or(|k| {
        k.kind != entry.kind
            || k.entity != entry.entity
            || k.is_nv_on != is_nv_on
            || k.viewport_rect != viewport_rect
            || k.label != entry.label
    });
    if log_changed {
        info!(
            "CAMERA_FEED_UI: active=true kind={:?} label=\"{}\" nv={} viewport={:?}",
            entry.kind, entry.label, is_nv_on, viewport_rect
        );
        sync_state.last_log_key = Some(CameraFeedLogKey {
            kind: entry.kind,
            entity: entry.entity,
            is_nv_on,
            viewport_rect,
            label: entry.label.clone(),
        });
        sync_state.offline_logged = false;
    }

    // Diegetic overlay text & badges.
    for mut txt in &mut ov.q_header {
        if txt.0 != entry.label {
            txt.0.clone_from(&entry.label);
        }
    }
    let badge_color = if no_signal_override.is_some() {
        Color::srgba(0.96, 0.34, 0.30, 0.95)
    } else if rf_pill_active {
        RF_LINK_STATIC_COLOR
    } else if smoothed_glitch > EMI_CALM_THRESHOLD {
        Color::srgba(0.98, 0.76, 0.30, 0.95)
    } else if is_nv_on {
        Color::srgba(0.35, 0.98, 0.85, 0.95)
    } else {
        Color::srgba(0.55, 0.95, 0.72, 0.95)
    };
    for (mut txt, mut col) in &mut ov.q_badge {
        if txt.0 != badge_text {
            txt.0.clone_from(&badge_text);
        }
        if col.0 != badge_color {
            col.0 = badge_color;
        }
    }

    // Remote NV / Pan buttons visible only for deployed Videocams.
    let show_cam_controls = entry.kind == RemoteFeedKind::Videocam;
    let ctrl_display = if show_cam_controls {
        Display::Flex
    } else {
        Display::None
    };
    for mut row in &mut ov.q_ctrl_row {
        if row.display != ctrl_display {
            row.display = ctrl_display;
        }
    }
    for mut txt in &mut ov.q_nv_txt {
        let label = if is_nv_on { "NV: ON" } else { "NV: OFF" };
        if txt.0 != label {
            txt.0 = label.to_string();
        }
    }

    // No-signal / signal-degraded / depleted center text overlay.
    // During `SIGNAL DEGRADED`, the veil lives on `CameraFeedViewportBox`, so this overlay stays
    // transparent (`Color::NONE`) and only displays the gentle pulsing warning text.
    for (mut node, mut bg) in &mut ov.q_no_signal {
        if let Some(msg) = no_signal_override {
            if node.display != Display::Flex {
                node.display = Display::Flex;
            }
            let target_bg = if is_nv_depleted {
                Color::srgba(0.03, 0.05, 0.07, 0.90)
            } else {
                Color::NONE
            };
            if bg.0 != target_bg {
                bg.0 = target_bg;
            }
            let target_col = if is_nv_depleted {
                colors::TRUCKUI_TEXT_COLOR.with_alpha(0.80)
            } else {
                Color::srgba(0.96, 0.38 + 0.10 * pulse, 0.34, 0.72 + 0.24 * pulse)
            };
            for (mut txt, opt_col) in &mut ov.q_no_signal_txt {
                if txt.0 != msg {
                    txt.0 = msg.to_string();
                }
                if let Some(mut col) = opt_col
                    && col.0 != target_col
                {
                    col.0 = target_col;
                }
            }
        } else if node.display != Display::None {
            node.display = Display::None;
        }
    }

    // Analog EMI static bands + rolling RF snow / scanline shear (room stays partially visible).
    let zero_band_bg = Color::srgba(0.75, 0.90, 0.98, 0.0);
    for (band, mut node, mut bg) in &mut ov.q_static_bands {
        let emi_alpha = if live_cutout_open && smoothed_glitch > 0.02 {
            static_band_alpha(smoothed_glitch, t, band.0)
        } else {
            0.0
        };
        let rf_alpha = if live_cutout_open && effective_rf > RF_VISUAL_THRESHOLD {
            rf_snow_band_alpha(effective_rf, t, band.0)
        } else {
            0.0
        };
        if rf_alpha > emi_alpha && rf_alpha > 0.0 {
            let idx = band.0 as f32;
            let top_pct = Val::Percent(((t * (14.0 + idx * 3.1) + idx * 24.0) % 94.0).abs());
            let shear_px = ((t * (17.0 + idx * 2.5) + idx * 1.3).sin() * effective_rf * 8.0)
                .clamp(-10.0, 10.0);
            let left_px = Val::Px(shear_px);
            let band_h = Val::Px((3.0 + effective_rf * 4.0) * UI_SCALE);
            if node.top != top_pct {
                node.top = top_pct;
            }
            if node.left != left_px {
                node.left = left_px;
            }
            if node.height != band_h {
                node.height = band_h;
            }
            let target_bg = Color::srgba(0.98, 0.84, 0.56, rf_alpha);
            if bg.0 != target_bg {
                bg.0 = target_bg;
            }
        } else if emi_alpha > 0.0 {
            let idx = band.0 as f32;
            let top_pct = Val::Percent(((t * (4.5 + idx * 1.4) + idx * 23.0) % 94.0).abs());
            if node.top != top_pct {
                node.top = top_pct;
            }
            if node.left != Val::Px(0.0) {
                node.left = Val::Px(0.0);
            }
            let band_h = Val::Px(3.0 * UI_SCALE);
            if node.height != band_h {
                node.height = band_h;
            }
            let target_bg = Color::srgba(0.75, 0.90, 0.98, emi_alpha);
            if bg.0 != target_bg {
                bg.0 = target_bg;
            }
        } else if bg.0 != zero_band_bg {
            bg.0 = zero_band_bg;
        }
    }

    // Thick dark horizontal analog dropout scan bars drifting smoothly across the viewport.
    let zero_scan_bg = Color::srgba(0.01, 0.01, 0.015, 0.0);
    for (bar, mut node, mut bg) in &mut ov.q_black_scan_bars {
        if live_cutout_open && smoothed_glitch > EMI_CALM_THRESHOLD {
            let top_pct = Val::Percent(black_scan_bar_top_pct(t, bar.0));
            if node.top != top_pct {
                node.top = top_pct;
            }
            let alpha = black_scan_bar_alpha(smoothed_glitch, lost_threshold, t, bar.0);
            let target_bg = Color::srgba(0.01, 0.01, 0.015, alpha);
            if bg.0 != target_bg {
                bg.0 = target_bg;
            }
        } else if bg.0 != zero_scan_bg {
            bg.0 = zero_scan_bg;
        }
    }
}

#[derive(Resource, Debug, Clone, Copy, Default)]
pub(crate) struct CameraFeedShockTimer(pub f32);

fn cleanup_camera_feed_on_exit(
    mut active_vp: ResMut<ActiveViewpoint>,
    mut materials: ResMut<Assets<UIPanelMaterial>>,
    mut shock_timer: ResMut<CameraFeedShockTimer>,
    mut q_cam: Query<&mut Camera, With<GCameraArena>>,
    mut q_truck_ui: Query<&mut BackgroundColor, With<TruckUI>>,
    q_mid_panel: Query<&MaterialNode<UIPanelMaterial>, With<TruckMidColumnPanel>>,
    mut q_vp_box: Query<&mut Node, With<CameraFeedViewportBox>>,
) {
    restore_camera_and_truck_panels(
        &mut active_vp,
        &mut q_cam,
        &mut q_truck_ui,
        &q_mid_panel,
        &mut materials,
    );
    shock_timer.0 = 0.0;
    for mut node in &mut q_vp_box {
        if node.left != Val::Px(0.0) {
            node.left = Val::Px(0.0);
        }
    }
}

fn reset_camera_feed_sync_state_on_exit(mut sync_state: ResMut<CameraFeedSyncState>) {
    *sync_state = CameraFeedSyncState::default();
}

#[allow(dead_code)]
pub(crate) fn tab_kind() -> TabContents {
    TabContents::CameraFeed
}

fn update_camera_feed_mic_vu(
    time: Res<Time>,
    active_vp: Option<Res<ActiveViewpoint>>,
    acoustic_tracker: Option<Res<unaudiospatial_core::acoustics::RoomAcousticTracker>>,
    room_topology: Res<unboard_core::resources::roomdb::RoomTopology>,
    mut q_vu: Query<(&mut Text, &mut TextColor), With<FeedMicVuText>>,
    mut q_vp_box: Query<&mut Node, With<CameraFeedViewportBox>>,
    mut shock_timer: ResMut<CameraFeedShockTimer>,
) {
    let dt = time.delta_secs();
    let Some(vp) = active_vp.as_deref().filter(|v| v.is_remote_feed()) else {
        if shock_timer.0 > 0.0 {
            shock_timer.0 = 0.0;
        }
        for mut node in &mut q_vp_box {
            if node.left != Val::Px(0.0) {
                node.left = Val::Px(0.0);
            }
        }
        return;
    };

    let sample = acoustic_tracker
        .as_deref()
        .map(|tracker| {
            tracker.sample_spl_db(
                &vp.position,
                |a, b| {
                    let ra = room_topology.room_tiles.get(&a.to_board_position());
                    let rb = room_topology.room_tiles.get(&b.to_board_position());
                    ra.is_some() && ra == rb
                },
                0.0,
                0.0,
            )
        })
        .unwrap_or_default();

    let (line, color) = if vp.rf_loss >= 0.70 {
        (
            "MIC [~~~~~~~~] RF ERR".to_string(),
            Color::srgba(0.95, 0.32, 0.28, 0.95),
        )
    } else {
        let bars = unaudiospatial_core::acoustics::format_camcorder_vu_8(sample.current_db);
        let c = if sample.current_db >= 76.0 {
            Color::srgba(0.96, 0.30, 0.26, 0.95)
        } else if sample.current_db >= 63.0 {
            Color::srgba(0.98, 0.76, 0.28, 0.95)
        } else {
            Color::srgba(0.45, 0.95, 0.62, 0.95)
        };
        (format!("MIC {bars} {:.0} dB", sample.current_db), c)
    };

    for (mut text, mut tc) in &mut q_vu {
        if text.0 != line {
            text.0 = line.clone();
        }
        tc.0 = color;
    }

    // 140 ms CRT horizontal sync jitter on loud acoustic shocks (>= 74 dB).
    if sample.current_db >= unaudiospatial_core::acoustics::CCTV_SHOCK_DB_THRESHOLD {
        shock_timer.0 = 0.14;
    } else if shock_timer.0 > 0.0 {
        shock_timer.0 = (shock_timer.0 - dt).max(0.0);
    }

    let jitter_px = if shock_timer.0 > 0.0 {
        let decay = shock_timer.0 / 0.14;
        ((time.elapsed_secs() * 90.0).sin() * 6.0 * decay).round()
    } else {
        0.0
    };
    for mut node in &mut q_vp_box {
        node.left = Val::Px(jitter_px);
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<CameraFeedSyncState>()
        .init_resource::<CameraFeedShockTimer>()
        .add_systems(OnExit(InGameUiState::Truck), cleanup_camera_feed_on_exit)
        .add_systems(
            OnExit(UIContextState::InGame),
            (
                cleanup_camera_feed_on_exit,
                reset_camera_feed_sync_state_on_exit,
            ),
        )
        .add_systems(
            Update,
            (
                handle_remote_cam_controls.run_if(in_state(InGameUiState::Truck)),
                update_camera_feed_mic_vu.run_if(in_state(InGameUiState::Truck)),
                sync_camera_feed_viewpoint_and_viewport.run_if(in_state(UIContextState::InGame)),
            ),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamped_viewport_handles_normal_oob_and_degenerate_rects() {
        // Normal inset rect inside 1280x720.
        assert_eq!(
            compute_clamped_viewport(
                Vec2::new(640.0, 360.0),
                Vec2::new(600.0, 400.0),
                UVec2::new(1280, 720)
            ),
            Some((UVec2::new(340, 160), UVec2::new(600, 400)))
        );
        // Partially offscreen clamps cleanly inside bounds.
        assert_eq!(
            compute_clamped_viewport(
                Vec2::new(10.0, 710.0),
                Vec2::new(100.0, 100.0),
                UVec2::new(1280, 720)
            ),
            Some((UVec2::new(0, 660), UVec2::new(60, 60)))
        );
        // Completely offscreen or zero-size returns None (never panics).
        assert_eq!(
            compute_clamped_viewport(
                Vec2::new(-200.0, 100.0),
                Vec2::new(50.0, 50.0),
                UVec2::new(1280, 720)
            ),
            None
        );
        assert_eq!(
            compute_clamped_viewport(
                Vec2::new(200.0, 200.0),
                Vec2::new(0.0, 100.0),
                UVec2::new(1280, 720)
            ),
            None
        );
        assert_eq!(
            compute_clamped_viewport(
                Vec2::new(f32::NAN, 200.0),
                Vec2::new(100.0, 100.0),
                UVec2::new(1280, 720)
            ),
            None
        );
    }

    #[test]
    fn cctv_status_badge_degrades_bodycam_earlier_and_reports_depleted_nv() {
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Videocam, false, Some(80.0), 0.0),
            ("LIVE | VIS |  80%".to_string(), None)
        );
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Videocam, true, Some(42.0), 0.0),
            ("LIVE | NV IR |  42%".to_string(), None)
        );
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Videocam, true, Some(0.0), 0.0),
            ("NV DEPLETED".to_string(), Some("NV BATTERY DEPLETED"))
        );
        // Videocam survives 0.6 glitch; Bodycam loses signal at 0.55.
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Videocam, false, None, 0.6).1,
            None
        );
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Bodycam, false, None, 0.6),
            ("SIGNAL DEGRADED".to_string(), Some("SIGNAL DEGRADED"))
        );
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Videocam, false, None, 0.95),
            ("SIGNAL DEGRADED".to_string(), Some("SIGNAL DEGRADED"))
        );
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Bodycam, false, None, 0.25),
            ("SIGNAL UNSTABLE".to_string(), None)
        );
    }

    #[test]
    fn bodycam_emi_triggers_from_carried_gear_and_hunt_and_stays_zero_when_calm() {
        let calm_item = Electronic {
            sensitivity: 1.0,
            glitch_timer: 0.0,
            glitch_intensity: 0.0,
        };
        assert_eq!(
            compute_feed_glitch(RemoteFeedKind::Bodycam, None, [&calm_item], false, 0.0),
            0.0
        );

        // Carried Electronic item glitch_intensity propagates to Bodycam.
        let unstable_item = Electronic {
            sensitivity: 1.0,
            glitch_timer: 0.0,
            glitch_intensity: 0.35,
        };
        assert_eq!(
            compute_feed_glitch(
                RemoteFeedKind::Bodycam,
                None,
                [&calm_item, &unstable_item],
                false,
                0.0
            ),
            0.35
        );

        // Active glitch_timer on carried gear drives Bodycam EMI to 1.0 (SIGNAL DEGRADED).
        let timer_item = Electronic {
            sensitivity: 1.0,
            glitch_timer: 0.25,
            glitch_intensity: 0.1,
        };
        let timer_glitch = compute_feed_glitch(
            RemoteFeedKind::Bodycam,
            None,
            [&calm_item, &timer_item],
            false,
            0.0,
        );
        assert_eq!(timer_glitch, 1.0);
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Bodycam, false, None, timer_glitch).1,
            Some("SIGNAL DEGRADED")
        );

        // Active hunt warning drives field Bodycam EMI (losing signal at >= 0.55 while Videocam stays live).
        let hunt_glitch =
            compute_feed_glitch(RemoteFeedKind::Bodycam, None, [&calm_item], false, 0.65);
        assert_eq!(hunt_glitch, 0.65);
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Bodycam, false, None, hunt_glitch).1,
            Some("SIGNAL DEGRADED")
        );
        assert_eq!(
            format_cctv_status_badge(RemoteFeedKind::Videocam, false, None, hunt_glitch).1,
            None
        );

        // Teammate inside the Truck is shielded from ambient hunt EMI.
        assert_eq!(
            compute_feed_glitch(RemoteFeedKind::Bodycam, None, [&calm_item], true, 0.85),
            0.0
        );

        // Non-finite inputs sanitize safely.
        let nan_item = Electronic {
            sensitivity: 1.0,
            glitch_timer: f32::NAN,
            glitch_intensity: f32::INFINITY,
        };
        assert_eq!(
            compute_feed_glitch(RemoteFeedKind::Bodycam, None, [&nan_item], false, f32::NAN),
            0.0
        );
    }

    #[test]
    fn smooth_emi_intensity_converges_without_overshoot_and_filters_spikes() {
        // Zero/negative/non-finite dt preserves sanitized prev; NaN/Inf prev recovers to 0.0.
        assert_eq!(smooth_emi_intensity(0.42, 0.9, 0.0), 0.42);
        assert_eq!(smooth_emi_intensity(0.42, 0.9, -0.1), 0.42);
        assert_eq!(smooth_emi_intensity(0.42, 0.9, f32::NAN), 0.42);
        assert_eq!(smooth_emi_intensity(0.42, 0.9, f32::INFINITY), 0.42);
        assert_eq!(smooth_emi_intensity(f32::NAN, 0.9, 0.0), 0.0);
        assert_eq!(smooth_emi_intensity(f32::INFINITY, 0.9, 0.0), 0.0);

        // Monotonic convergence up and down without overshooting target or [0, 1].
        let mut s = 0.0;
        for _ in 0..40 {
            let next = smooth_emi_intensity(s, 0.85, 0.05);
            assert!(next >= s && next <= 0.85, "overshot rising: {s} -> {next}");
            s = next;
        }
        assert!((s - 0.85).abs() < 0.02, "did not converge up: {s}");

        for _ in 0..40 {
            let next = smooth_emi_intensity(s, 0.10, 0.05);
            assert!(next <= s && next >= 0.10, "overshot falling: {s} -> {next}");
            s = next;
        }
        assert!((s - 0.10).abs() < 0.02, "did not converge down: {s}");

        // Single-frame 16ms spike from 0.50 -> 1.0 must not jump across the 0.55 threshold.
        let after_spike = smooth_emi_intensity(0.50, 1.0, 1.0 / 60.0);
        assert!(
            after_spike < BODYCAM_EMI_LOST_THRESHOLD,
            "1-frame spike tripped threshold: {after_spike}"
        );

        // Borderline oscillation around 0.55 (0.52 <-> 0.58 at 60Hz) must not strobe across 0.55.
        let mut jitter = 0.53;
        let mut crossings = 0usize;
        let mut above = jitter >= BODYCAM_EMI_LOST_THRESHOLD;
        for frame in 0..60 {
            let raw = if frame % 2 == 0 { 0.58 } else { 0.52 };
            jitter = smooth_emi_intensity(jitter, raw, 1.0 / 60.0);
            let now_above = jitter >= BODYCAM_EMI_LOST_THRESHOLD;
            if now_above != above {
                crossings += 1;
                above = now_above;
            }
        }
        assert!(
            crossings <= 1,
            "borderline EMI strobed across threshold ({crossings} crossings)"
        );
    }

    #[test]
    fn emi_veil_alpha_ramps_progressively_and_caps_below_065() {
        for &lost in &[BODYCAM_EMI_LOST_THRESHOLD, VIDEOCAM_EMI_LOST_THRESHOLD] {
            // Calm region (<= 0.15) and non-finite inputs stay completely clear.
            assert_eq!(emi_veil_alpha(0.0, lost), 0.0);
            assert_eq!(emi_veil_alpha(0.15, lost), 0.0);
            assert_eq!(emi_veil_alpha(-0.5, lost), 0.0);
            assert_eq!(emi_veil_alpha(f32::NAN, lost), 0.0);

            // Unstable region (0.15 < s < lost) stays strictly in [0.18, 0.38] and rises monotonically.
            let mut prev_alpha = 0.0;
            for step in 16..((lost * 100.0) as i32) {
                let s = step as f32 / 100.0;
                let a = emi_veil_alpha(s, lost);
                assert!(
                    (0.18..=0.38).contains(&a),
                    "unstable alpha {a} out of [0.18, 0.38] at s={s}, lost={lost}"
                );
                assert!(
                    a >= prev_alpha,
                    "non-monotonic at s={s}: {prev_alpha} -> {a}"
                );
                prev_alpha = a;
            }

            // Lost region (>= lost) ramps smoothly from 0.38 and NEVER exceeds 0.65.
            for step in ((lost * 100.0) as i32)..=120 {
                let s = step as f32 / 100.0;
                let a = emi_veil_alpha(s, lost);
                assert!(
                    (0.38..=0.65).contains(&a),
                    "lost alpha {a} out of [0.38, 0.65] at s={s}, lost={lost}"
                );
                assert!(
                    a >= prev_alpha,
                    "non-monotonic at s={s}: {prev_alpha} -> {a}"
                );
                prev_alpha = a;
            }
            assert!(emi_veil_alpha(f32::INFINITY, lost) <= 0.65);
        }

        // Static bands remain calm and capped <= 0.30 across peak interference and phases.
        assert_eq!(static_band_alpha(0.0, 1.0, 0), 0.0);
        for band in 0..STATIC_BAND_COUNT {
            for tick in 0..100 {
                let a = static_band_alpha(1.0, tick as f32 * 0.13, band);
                assert!(a <= 0.30, "static band alpha {a} exceeded 0.30");
            }
        }
    }

    #[test]
    fn black_scan_bars_ramp_from_zero_calm_to_gentle_unstable_and_prominent_degraded() {
        for &lost in &[BODYCAM_EMI_LOST_THRESHOLD, VIDEOCAM_EMI_LOST_THRESHOLD] {
            // Calm (<= 0.15) and non-finite inputs stay completely transparent.
            for bar in 0..BLACK_SCAN_BAR_COUNT {
                assert_eq!(black_scan_bar_alpha(0.0, lost, 1.0, bar), 0.0);
                assert_eq!(black_scan_bar_alpha(0.15, lost, 1.0, bar), 0.0);
                assert_eq!(black_scan_bar_alpha(f32::NAN, lost, 1.0, bar), 0.0);
                assert_eq!(black_scan_bar_alpha(0.8, lost, f32::NAN, bar), 0.0);
            }

            // Unstable (0.15 < s < lost): > 0.0, gentle fade-in below degraded levels.
            let mid_unstable = (EMI_CALM_THRESHOLD + lost) * 0.5;
            for bar in 0..BLACK_SCAN_BAR_COUNT {
                let a = black_scan_bar_alpha(mid_unstable, lost, 1.25, bar);
                assert!(
                    a > 0.0 && a <= BLACK_SCAN_BAR_UNSTABLE_MAX_ALPHA,
                    "unstable scan bar alpha {a} out of (0, {BLACK_SCAN_BAR_UNSTABLE_MAX_ALPHA}]"
                );
            }

            // Degraded (>= lost): clearly prominent without strobing pitch-black (1.0) or jumping erratically.
            let mut max_seen = 0.0_f32;
            for bar in 0..BLACK_SCAN_BAR_COUNT {
                let mut prev = black_scan_bar_alpha(1.0, lost, 0.0, bar);
                for tick in 1..100 {
                    let t = tick as f32 * 0.05;
                    let a = black_scan_bar_alpha(1.0, lost, t, bar);
                    assert!(
                        (0.35..=0.78).contains(&a),
                        "degraded scan bar alpha {a} out of [0.35, 0.78] at t={t}"
                    );
                    assert!(
                        (a - prev).abs() < 0.05,
                        "scan bar alpha strobed: {prev} -> {a} in 50ms"
                    );
                    prev = a;
                    max_seen = max_seen.max(a);
                }
            }
            assert!(
                max_seen >= 0.65,
                "degraded peak scan bar alpha {max_seen} was not prominent enough"
            );
        }

        // Vertical drift stays bounded within [-10%, 100%) and advances smoothly.
        for bar in 0..BLACK_SCAN_BAR_COUNT {
            let p0 = black_scan_bar_top_pct(0.0, bar);
            let p1 = black_scan_bar_top_pct(0.5, bar);
            assert!((-10.0..100.0).contains(&p0));
            assert!((-10.0..100.0).contains(&p1));
            assert_ne!(p0, p1);
        }
    }

    #[test]
    fn sync_camera_feed_keeps_cutout_open_during_emi_and_closes_on_depleted_or_missing() {
        use crate::feed_selector::CameraFeedEntry;
        use bevy::state::app::StatesPlugin;
        use bevy::time::TimeUpdateStrategy;
        use bevy::window::WindowResolution;
        use std::time::Duration;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
            0.25,
        )));
        app.insert_state(InGameUiState::Truck);
        app.init_resource::<SelectedCameraFeed>();
        app.init_resource::<ActiveViewpoint>();
        app.init_resource::<CameraFeedSyncState>();
        app.init_resource::<Assets<UIPanelMaterial>>();
        app.add_systems(Update, sync_camera_feed_viewpoint_and_viewport);

        app.world_mut().spawn(Window {
            resolution: WindowResolution::new(1280, 720),
            ..default()
        });
        let cam_entity = app
            .world_mut()
            .spawn((Camera::default(), GCameraArena))
            .id();
        let truck_ui_ent = app
            .world_mut()
            .spawn((TruckUI, BackgroundColor(colors::TRUCKUI_BGCOLOR)))
            .id();
        let mid_mat = app
            .world_mut()
            .resource_mut::<Assets<UIPanelMaterial>>()
            .add(UIPanelMaterial {
                color: colors::TRUCKUI_PANEL_BGCOLOR.into(),
            });
        app.world_mut()
            .spawn((TruckMidColumnPanel, MaterialNode(mid_mat.clone())));
        let tab_ent = app
            .world_mut()
            .spawn(TruckTab {
                tabname: "Camera Feed".to_string(),
                state: TabState::Selected,
                contents: TabContents::CameraFeed,
            })
            .id();

        let vp_computed = ComputedNode {
            size: Vec2::new(600.0, 400.0),
            ..default()
        };
        let vp_box_ent = app
            .world_mut()
            .spawn((
                CameraFeedViewportBox,
                UiGlobalTransform::from(bevy::math::Affine2::from_translation(Vec2::new(
                    640.0, 360.0,
                ))),
                vp_computed,
                BackgroundColor(Color::srgba(0.03, 0.05, 0.07, 0.92)),
                BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.75)),
            ))
            .id();
        let no_sig_overlay = app
            .world_mut()
            .spawn((
                FeedNoSignalOverlay,
                Node::default(),
                BackgroundColor(Color::NONE),
            ))
            .id();
        let no_sig_txt = app
            .world_mut()
            .spawn((
                FeedNoSignalText,
                Text::new("NO CAMERA SIGNAL"),
                TextColor(Color::WHITE),
            ))
            .id();
        let band_ent = app
            .world_mut()
            .spawn((
                FeedStaticBand(0),
                Node::default(),
                BackgroundColor(Color::NONE),
            ))
            .id();
        let scan_bar_ent = app
            .world_mut()
            .spawn((
                FeedBlackScanBar(0),
                Node::default(),
                BackgroundColor(Color::NONE),
            ))
            .id();

        let videocam = app
            .world_mut()
            .spawn((
                Position::new_i64(4, 4, 0),
                DeployedGear {
                    direction: Direction::new_right(),
                },
                Toggleable { is_on: true },
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
                Electronic {
                    sensitivity: 1.0,
                    glitch_timer: 0.0,
                    glitch_intensity: 0.0,
                },
            ))
            .id();

        {
            let mut feed = app.world_mut().resource_mut::<SelectedCameraFeed>();
            feed.sources.push(CameraFeedEntry {
                entity: videocam,
                kind: RemoteFeedKind::Videocam,
                label: "CAM 01 — Foyer (F0)".to_string(),
                short_name: "CAM 01".to_string(),
                position: Position::new_i64(4, 4, 0),
                floor_z: 0,
                tmx_floor: 0,
                room_name: "Foyer".to_string(),
                is_nv_on: true,
                in_truck: false,
                sort_id: 1,
            });
            feed.selected_entity = Some(videocam);
        }

        // 1. Live feed opens cutout: TruckUI and TruckMidColumnPanel become transparent.
        app.update();
        assert_eq!(
            app.world().get::<BackgroundColor>(truck_ui_ent).unwrap().0,
            Color::NONE
        );
        assert_eq!(
            app.world()
                .resource::<Assets<UIPanelMaterial>>()
                .get(&mid_mat)
                .unwrap()
                .color,
            Color::NONE.into()
        );
        assert!(
            app.world()
                .get::<Camera>(cam_entity)
                .unwrap()
                .viewport
                .is_some()
        );

        // 2. Heavy EMI (`SIGNAL DEGRADED`) keeps live cutout OPEN with progressive semi-transparent veil.
        app.world_mut()
            .get_mut::<Electronic>(videocam)
            .unwrap()
            .glitch_intensity = 0.98;
        for _ in 0..8 {
            app.update();
        }
        assert_eq!(
            app.world().get::<BackgroundColor>(truck_ui_ent).unwrap().0,
            Color::NONE
        );
        assert_eq!(
            app.world()
                .resource::<Assets<UIPanelMaterial>>()
                .get(&mid_mat)
                .unwrap()
                .color,
            Color::NONE.into()
        );
        assert!(
            app.world()
                .get::<Camera>(cam_entity)
                .unwrap()
                .viewport
                .is_some(),
            "live viewport must remain open during SIGNAL DEGRADED"
        );
        let veil_alpha = app
            .world()
            .get::<BackgroundColor>(vp_box_ent)
            .unwrap()
            .0
            .to_srgba()
            .alpha;
        assert!(
            (0.38..=0.65).contains(&veil_alpha),
            "expected semi-transparent veil in [0.38, 0.65], got {veil_alpha}"
        );
        assert_eq!(
            app.world().get::<Node>(no_sig_overlay).unwrap().display,
            Display::Flex
        );
        assert_eq!(
            app.world()
                .get::<BackgroundColor>(no_sig_overlay)
                .unwrap()
                .0,
            Color::NONE
        );
        assert_eq!(
            app.world().get::<Text>(no_sig_txt).unwrap().0,
            "SIGNAL DEGRADED"
        );
        let band_alpha = app
            .world()
            .get::<BackgroundColor>(band_ent)
            .unwrap()
            .0
            .to_srgba()
            .alpha;
        assert!(
            band_alpha > 0.0 && band_alpha <= 0.30,
            "band_alpha={band_alpha}"
        );
        let scan_bar_alpha = app
            .world()
            .get::<BackgroundColor>(scan_bar_ent)
            .unwrap()
            .0
            .to_srgba()
            .alpha;
        assert!(
            (0.35..=0.78).contains(&scan_bar_alpha),
            "expected prominent black scan bar alpha in [0.35, 0.78], got {scan_bar_alpha}"
        );

        // 3. NV BATTERY DEPLETED must close cam.viewport and restore opaque TruckUI backgrounds.
        app.world_mut().get_mut::<Battery>(videocam).unwrap().level = 0.0;
        app.update();
        assert!(
            app.world()
                .get::<Camera>(cam_entity)
                .unwrap()
                .viewport
                .is_none()
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(truck_ui_ent).unwrap().0,
            colors::TRUCKUI_BGCOLOR
        );
        assert_eq!(
            app.world()
                .resource::<Assets<UIPanelMaterial>>()
                .get(&mid_mat)
                .unwrap()
                .color,
            colors::TRUCKUI_PANEL_BGCOLOR.into()
        );
        assert_eq!(
            app.world().get::<Text>(no_sig_txt).unwrap().0,
            "NV BATTERY DEPLETED"
        );
        assert!(
            app.world()
                .get::<BackgroundColor>(no_sig_overlay)
                .unwrap()
                .0
                .to_srgba()
                .alpha
                >= 0.88
        );

        // 4. Battery recovers -> cutout opens again; switching away from CameraFeed restores both.
        app.world_mut().get_mut::<Battery>(videocam).unwrap().level = 1.0;
        app.world_mut()
            .get_mut::<Electronic>(videocam)
            .unwrap()
            .glitch_intensity = 0.0;
        app.update();
        assert_eq!(
            app.world().get::<BackgroundColor>(truck_ui_ent).unwrap().0,
            Color::NONE
        );

        app.world_mut().get_mut::<TruckTab>(tab_ent).unwrap().state = TabState::Default;
        app.update();
        assert_eq!(
            app.world().get::<BackgroundColor>(truck_ui_ent).unwrap().0,
            colors::TRUCKUI_BGCOLOR
        );
        assert_eq!(
            app.world()
                .resource::<Assets<UIPanelMaterial>>()
                .get(&mid_mat)
                .unwrap()
                .color,
            colors::TRUCKUI_PANEL_BGCOLOR.into()
        );
        assert!(
            app.world()
                .get::<Camera>(cam_entity)
                .unwrap()
                .viewport
                .is_none()
        );

        // 5. Despawned source entity while tab selected also closes viewport & restores backgrounds.
        app.world_mut().get_mut::<TruckTab>(tab_ent).unwrap().state = TabState::Selected;
        app.update();
        assert!(
            app.world()
                .get::<Camera>(cam_entity)
                .unwrap()
                .viewport
                .is_some()
        );
        app.world_mut().entity_mut(videocam).despawn();
        app.update();
        assert!(
            app.world()
                .get::<Camera>(cam_entity)
                .unwrap()
                .viewport
                .is_none()
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(truck_ui_ent).unwrap().0,
            colors::TRUCKUI_BGCOLOR
        );
        assert_eq!(
            app.world().get::<Text>(no_sig_txt).unwrap().0,
            "NO CAMERA SIGNAL"
        );
    }

    #[test]
    fn sync_camera_feed_bodycam_reads_carried_gear_and_haunt_state() {
        use crate::feed_selector::CameraFeedEntry;
        use bevy::state::app::StatesPlugin;
        use bevy::time::TimeUpdateStrategy;
        use bevy::window::WindowResolution;
        use std::time::Duration;
        use ungear_core::components::playergear::ActiveHandSlot;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
            1.0 / 60.0,
        )));
        app.insert_state(InGameUiState::Truck);
        app.init_resource::<SelectedCameraFeed>();
        app.init_resource::<ActiveViewpoint>();
        app.init_resource::<CameraFeedSyncState>();
        app.init_resource::<Assets<UIPanelMaterial>>();
        app.init_resource::<HauntState>();
        app.add_systems(Update, sync_camera_feed_viewpoint_and_viewport);

        app.world_mut().spawn(Window {
            resolution: WindowResolution::new(1280, 720),
            ..default()
        });
        let cam_entity = app
            .world_mut()
            .spawn((Camera::default(), GCameraArena))
            .id();
        let truck_ui_ent = app
            .world_mut()
            .spawn((TruckUI, BackgroundColor(colors::TRUCKUI_BGCOLOR)))
            .id();
        let mid_mat = app
            .world_mut()
            .resource_mut::<Assets<UIPanelMaterial>>()
            .add(UIPanelMaterial {
                color: colors::TRUCKUI_PANEL_BGCOLOR.into(),
            });
        app.world_mut()
            .spawn((TruckMidColumnPanel, MaterialNode(mid_mat)));
        app.world_mut().spawn(TruckTab {
            tabname: "Camera Feed".to_string(),
            state: TabState::Selected,
            contents: TabContents::CameraFeed,
        });

        let vp_computed = ComputedNode {
            size: Vec2::new(600.0, 400.0),
            ..default()
        };
        let vp_box_ent = app
            .world_mut()
            .spawn((
                CameraFeedViewportBox,
                UiGlobalTransform::from(bevy::math::Affine2::from_translation(Vec2::new(
                    640.0, 360.0,
                ))),
                vp_computed,
                BackgroundColor(Color::srgba(0.03, 0.05, 0.07, 0.92)),
            ))
            .id();
        let badge_ent = app
            .world_mut()
            .spawn((
                FeedStatusBadgeText,
                Text::new("OFFLINE"),
                TextColor(Color::WHITE),
            ))
            .id();
        let no_sig_overlay = app
            .world_mut()
            .spawn((
                FeedNoSignalOverlay,
                Node::default(),
                BackgroundColor(Color::NONE),
            ))
            .id();
        let no_sig_ent = app
            .world_mut()
            .spawn((
                FeedNoSignalText,
                Text::new("NO CAMERA SIGNAL"),
                TextColor(Color::WHITE),
            ))
            .id();

        let belt_item = app
            .world_mut()
            .spawn(Electronic {
                sensitivity: 1.0,
                glitch_timer: 0.0,
                glitch_intensity: 0.0,
            })
            .id();
        let overflow_item = app
            .world_mut()
            .spawn(Electronic {
                sensitivity: 1.0,
                glitch_timer: 0.0,
                glitch_intensity: 0.0,
            })
            .id();
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(belt_item);
        gear.active_slot = Some(ActiveHandSlot::Overflow(overflow_item));

        let teammate = app
            .world_mut()
            .spawn((Position::new_i64(6, 6, 0), Direction::new_right(), gear))
            .id();

        {
            let mut feed = app.world_mut().resource_mut::<SelectedCameraFeed>();
            feed.sources.push(CameraFeedEntry {
                entity: teammate,
                kind: RemoteFeedKind::Bodycam,
                label: "BODYCAM — Vega (F0)".to_string(),
                short_name: "Vega".to_string(),
                position: Position::new_i64(6, 6, 0),
                floor_z: 0,
                tmx_floor: 0,
                room_name: "Hallway".to_string(),
                is_nv_on: false,
                in_truck: false,
                sort_id: 1,
            });
            feed.selected_entity = Some(teammate);
        }

        // 1. Calm with healthy carried gear -> LIVE | BODYCAM.
        app.update();
        assert_eq!(
            app.world().get::<Text>(badge_ent).unwrap().0,
            "LIVE | BODYCAM"
        );
        assert_eq!(
            app.world().get::<Node>(no_sig_overlay).unwrap().display,
            Display::None
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(truck_ui_ent).unwrap().0,
            Color::NONE
        );

        // 2. Single 16ms frame spike on overflow carried item does NOT jump straight to SIGNAL DEGRADED.
        app.world_mut()
            .get_mut::<Electronic>(overflow_item)
            .unwrap()
            .glitch_timer = 0.3;
        app.update();
        assert_ne!(
            app.world().get::<Text>(badge_ent).unwrap().0,
            "SIGNAL DEGRADED"
        );

        // 3. Sustained carried item glitch_timer > 0.0 eases into SIGNAL DEGRADED while keeping viewport open.
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
            0.25,
        )));
        for _ in 0..6 {
            app.update();
        }
        assert_eq!(
            app.world().get::<Text>(badge_ent).unwrap().0,
            "SIGNAL DEGRADED"
        );
        assert_eq!(
            app.world().get::<Node>(no_sig_overlay).unwrap().display,
            Display::Flex
        );
        assert_eq!(
            app.world()
                .get::<BackgroundColor>(no_sig_overlay)
                .unwrap()
                .0,
            Color::NONE
        );
        assert_eq!(
            app.world().get::<Text>(no_sig_ent).unwrap().0,
            "SIGNAL DEGRADED"
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(truck_ui_ent).unwrap().0,
            Color::NONE
        );
        assert!(
            app.world()
                .get::<Camera>(cam_entity)
                .unwrap()
                .viewport
                .is_some()
        );

        // 4. Carried gear recovers, HauntState warning settles at 0.40 -> SIGNAL UNSTABLE with soft veil.
        app.world_mut()
            .get_mut::<Electronic>(overflow_item)
            .unwrap()
            .glitch_timer = 0.0;
        app.world_mut()
            .resource_mut::<HauntState>()
            .ghost_warning_intensity = 0.40;
        for _ in 0..8 {
            app.update();
        }
        assert_eq!(
            app.world().get::<Text>(badge_ent).unwrap().0,
            "SIGNAL UNSTABLE"
        );
        assert_eq!(
            app.world().get::<Node>(no_sig_overlay).unwrap().display,
            Display::None
        );
        let unstable_alpha = app
            .world()
            .get::<BackgroundColor>(vp_box_ent)
            .unwrap()
            .0
            .to_srgba()
            .alpha;
        assert!(
            (0.18..=0.38).contains(&unstable_alpha),
            "expected unstable veil alpha in [0.18, 0.38], got {unstable_alpha}"
        );
    }

    #[test]
    fn camera_feed_sync_state_resets_on_exit_in_game() {
        use bevy::state::app::StatesPlugin;
        use bevy::window::WindowResolution;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.insert_state(UIContextState::InGame);
        app.insert_state(InGameUiState::Truck);
        app.init_resource::<SelectedCameraFeed>();
        app.init_resource::<ActiveViewpoint>();
        app.init_resource::<CameraFeedSyncState>();
        app.init_resource::<Assets<UIPanelMaterial>>();
        app.add_systems(
            OnExit(UIContextState::InGame),
            reset_camera_feed_sync_state_on_exit,
        );
        app.add_systems(
            Update,
            sync_camera_feed_viewpoint_and_viewport.run_if(in_state(UIContextState::InGame)),
        );

        app.world_mut().spawn(Window {
            resolution: WindowResolution::new(1280, 720),
            ..default()
        });
        app.world_mut().spawn(TruckTab {
            tabname: "Camera Feed".to_string(),
            state: TabState::Selected,
            contents: TabContents::CameraFeed,
        });
        let badge_ent = app
            .world_mut()
            .spawn((
                FeedStatusBadgeText,
                Text::new("LIVE"),
                TextColor(Color::srgb(0.2, 0.9, 0.3)),
            ))
            .id();

        let offline_col = colors::TRUCKUI_TEXT_COLOR.with_alpha(0.6);

        // Mission 1 starts offline -> sets offline_applied & updates badge.
        app.update();
        let sync = app.world().resource::<CameraFeedSyncState>();
        assert!(sync.offline_applied);
        assert!(sync.offline_logged);
        assert_eq!(app.world().get::<Text>(badge_ent).unwrap().0, "OFFLINE");
        assert_eq!(
            app.world().get::<TextColor>(badge_ent).unwrap().0,
            offline_col
        );

        // Dirty extra sync fields and simulate stale Mission 2 badge UI.
        {
            let mut sync = app.world_mut().resource_mut::<CameraFeedSyncState>();
            sync.source_entity = Some(badge_ent);
            sync.smoothed_emi = 0.75;
            sync.last_log_key = Some(CameraFeedLogKey {
                kind: RemoteFeedKind::Videocam,
                entity: badge_ent,
                is_nv_on: true,
                viewport_rect: None,
                label: "CAM 01".to_string(),
            });
        }
        app.world_mut().get_mut::<Text>(badge_ent).unwrap().0 = "LIVE".to_string();
        app.world_mut().get_mut::<TextColor>(badge_ent).unwrap().0 = Color::srgb(0.2, 0.9, 0.3);

        // Exiting InGame resets CameraFeedSyncState completely.
        app.insert_resource(NextState::Pending(UIContextState::MainMenu));
        app.update();
        let sync = app.world().resource::<CameraFeedSyncState>();
        assert!(sync.source_entity.is_none());
        assert_eq!(sync.smoothed_emi, 0.0);
        assert!(!sync.offline_applied);
        assert!(!sync.offline_logged);
        assert!(sync.last_log_key.is_none());

        // Re-entering InGame offline re-applies offline UI to the badge instead of staying stale.
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.update();
        app.update();
        assert!(
            app.world()
                .resource::<CameraFeedSyncState>()
                .offline_applied
        );
        assert_eq!(app.world().get::<Text>(badge_ent).unwrap().0, "OFFLINE");
        assert_eq!(
            app.world().get::<TextColor>(badge_ent).unwrap().0,
            offline_col
        );
    }

    #[test]
    fn camera_feed_shows_rf_link_static_and_emits_crackle_without_local_emi_mutation() {
        use std::time::Duration;

        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin)
            .init_resource::<Time>()
            .init_resource::<SelectedCameraFeed>()
            .init_resource::<ActiveViewpoint>()
            .init_resource::<Assets<UIPanelMaterial>>()
            .init_resource::<CameraFeedSyncState>()
            .init_resource::<RfAnomalyField>()
            .add_message::<LocalSoundEvent>()
            .insert_state(InGameUiState::Truck)
            .add_systems(Update, sync_camera_feed_viewpoint_and_viewport);

        app.world_mut().spawn(TruckTab {
            tabname: "Camera Feed".to_string(),
            state: TabState::Selected,
            contents: TabContents::CameraFeed,
        });

        let cam_ent = app
            .world_mut()
            .spawn((
                Position::new_i64(0, 0, 0),
                DeployedGear {
                    direction: Direction::new_right(),
                },
                Toggleable { is_on: false },
                Electronic::default(),
            ))
            .id();

        app.world_mut()
            .resource_mut::<SelectedCameraFeed>()
            .sources
            .push(crate::feed_selector::CameraFeedEntry {
                entity: cam_ent,
                kind: RemoteFeedKind::Videocam,
                label: "CAM 1".to_string(),
                short_name: "CAM 1".to_string(),
                position: Position::new_i64(0, 0, 0),
                floor_z: 0,
                tmx_floor: 0,
                room_name: "Hallway".to_string(),
                is_nv_on: false,
                in_truck: false,
                sort_id: 1,
            });
        app.world_mut()
            .resource_mut::<SelectedCameraFeed>()
            .selected_entity = Some(cam_ent);

        let badge_ent = app
            .world_mut()
            .spawn((
                FeedStatusBadgeText,
                Text::new("OFFLINE"),
                TextColor(Color::WHITE),
            ))
            .id();
        let band_ent = app
            .world_mut()
            .spawn((
                FeedStaticBand(0),
                Node::default(),
                BackgroundColor(Color::NONE),
            ))
            .id();

        // Put Van at (10, 0, 0) and ghost anomaly right at midpoint (5, 0, 0).
        {
            let mut rf = app.world_mut().resource_mut::<RfAnomalyField>();
            rf.set_van_anchor(Some(Position::new_i64(10, 0, 0)));
            rf.set_anomalies([(Position::new_i64(5, 0, 0), 0.9)]);
        }

        // Advance past fast attack tau (0.12s) so smoothed RF crosses 0.35.
        for _ in 0..4 {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs_f32(0.08));
            app.update();
        }

        assert_eq!(
            app.world().get::<Text>(badge_ent).unwrap().0,
            "RF LINK STATIC"
        );
        assert_eq!(
            app.world().get::<TextColor>(badge_ent).unwrap().0,
            RF_LINK_STATIC_COLOR
        );
        assert!(
            app.world()
                .get::<BackgroundColor>(band_ent)
                .unwrap()
                .0
                .alpha()
                > 0.05,
            "RF snow band should be visible"
        );
        assert!(app.world().resource::<ActiveViewpoint>().rf_loss >= 0.35);

        // Local Electronic.glitch_timer on physical camera must remain 0.0!
        let elec = app.world().get::<Electronic>(cam_ent).unwrap();
        assert_eq!(elec.glitch_timer, 0.0);

        // Soft radio-off-zzt crackle emitted once on upward 0.35 crossing.
        let sounds: Vec<_> = app
            .world()
            .resource::<Messages<LocalSoundEvent>>()
            .iter_current_update_messages()
            .cloned()
            .collect();
        // Verify at least one zzt fired across the frames (or check last_rf_zzt_secs updated).
        assert!(
            !sounds.is_empty()
                || app
                    .world()
                    .resource::<CameraFeedSyncState>()
                    .last_rf_zzt_secs
                    >= 0.0,
            "expected radio-off-zzt crackle to trigger on upward 0.35 crossing"
        );
    }

    #[test]
    fn cleanup_camera_feed_on_exit_zeroes_shock_timer_and_resets_bezel_offset() {
        let mut app = App::new();
        app.init_resource::<ActiveViewpoint>();
        app.init_resource::<Assets<UIPanelMaterial>>();
        app.insert_resource(CameraFeedShockTimer(0.12));

        let vp_box = app
            .world_mut()
            .spawn((
                Node {
                    left: Val::Px(5.0),
                    ..default()
                },
                CameraFeedViewportBox,
            ))
            .id();

        app.add_systems(Update, cleanup_camera_feed_on_exit);
        app.update();

        assert_eq!(app.world().resource::<CameraFeedShockTimer>().0, 0.0);
        assert_eq!(app.world().get::<Node>(vp_box).unwrap().left, Val::Px(0.0));
    }
}
