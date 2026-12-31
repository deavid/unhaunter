//! Spec 21 v3 Lane 4: In-Van weather & shore/UPS header strip, `VanMonitorPowerDemand`
//! tracking, brownout AC-sag monitor degradation, and `Tier 3 — Van Dark` blackout overlay.
//!
//! Strict placement rule: weather & power glyphs appear ONLY inside the Mission Van UI
//! (never on the in-field horror HUD). All bars/badges use pure ASCII (zero tofu glyphs).

use bevy::prelude::*;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uninput_core::states::InGameUiState;
use unnoise_core::weather::{
    VanMonitorPowerDemand, VanPowerIconId, VanPowerMode, VanPowerState, VanUpsTier, WeatherIconId,
    WeatherState,
};
use unrender_std::weather_art::{VanPowerArtGlyph, WeatherArtGlyph, WeatherUiIcons};
use untruck_core::components::truck_tab::TruckTab;
use untruck_core::types::tab::{TabContents, TabState};

use crate::assets::TruckUiAssets;

pub(crate) const COLOR_ICON_NORMAL: Color = Color::srgb(0.78, 0.90, 0.98);
pub(crate) const COLOR_ICON_AMBER: Color = Color::srgb(1.0, 0.72, 0.22);
pub(crate) const COLOR_ICON_CRIMSON: Color = Color::srgb(0.96, 0.30, 0.30);

const VAN_DARK_OVERLAY_TEXT: &str = "VAN UPS BATTERY DEPLETED — AWAITING STREET UTILITY POWER";

#[derive(Component, Debug)]
pub(crate) struct VanWeatherIconNode;

#[derive(Component, Debug)]
pub(crate) struct VanWeatherLabelText;

#[derive(Component, Debug)]
pub(crate) struct VanPowerIconNode;

#[derive(Component, Debug)]
pub(crate) struct VanPowerLabelText;

/// Dark CRT overlay shown over digital Van monitors (`LocationMap`, `CameraFeed`, `Sensors`)
/// when `VanPowerState::tier == VanUpsTier::VanDark`. Physical `Journal`, `Loadout`,
/// `Exit Truck`, and `End Mission` remain 100% visible and interactive.
#[derive(Component, Debug)]
pub(crate) struct VanUpsDepletedOverlay;

/// Compact `[~AC SAG~]` / `[LOW UPS]` status tag shown on digital monitors during
/// `ShoreBrownout` or low UPS battery (smooth breathing alpha <= 0.5 Hz, zero strobe).
#[derive(Component, Debug)]
pub(crate) struct VanAcSagBadge;

#[derive(Component, Debug)]
pub(crate) struct VanAcSagBadgeText;

/// Rolling `60 Hz` dark hum bar / sferic glitch overlay over `CameraFeed`.
#[derive(Component, Debug)]
pub(crate) struct VanCameraHumBar;

/// Exposure sag dim veil over `CameraFeed` / digital monitors during brownout.
#[derive(Component, Debug)]
pub(crate) struct VanBrownoutDimVeil;

pub(crate) fn map_weather_icon(icon: WeatherIconId) -> WeatherArtGlyph {
    match icon {
        WeatherIconId::ClearMoon => WeatherArtGlyph::ClearMoon,
        WeatherIconId::PartlyCloudy => WeatherArtGlyph::PartlyCloudy,
        WeatherIconId::Overcast => WeatherArtGlyph::Overcast,
        WeatherIconId::WindSteady => WeatherArtGlyph::WindSteady,
        WeatherIconId::WindGusts => WeatherArtGlyph::WindGusts,
        WeatherIconId::Drizzle => WeatherArtGlyph::Drizzle,
        WeatherIconId::RainSteady => WeatherArtGlyph::RainSteady,
        WeatherIconId::RainPouring => WeatherArtGlyph::RainPouring,
        WeatherIconId::Thunderstorm => WeatherArtGlyph::Thunderstorm,
        WeatherIconId::SleetMix => WeatherArtGlyph::SleetMix,
        WeatherIconId::Snow => WeatherArtGlyph::Snow,
    }
}

pub(crate) fn map_power_icon(icon: VanPowerIconId) -> VanPowerArtGlyph {
    match icon {
        VanPowerIconId::ShorePowerOk => VanPowerArtGlyph::ShorePowerOk,
        VanPowerIconId::ShorePowerSag => VanPowerArtGlyph::ShorePowerSag,
        VanPowerIconId::UpsBattery4 => VanPowerArtGlyph::UpsBattery4,
        VanPowerIconId::UpsBattery3 => VanPowerArtGlyph::UpsBattery3,
        VanPowerIconId::UpsBattery2 => VanPowerArtGlyph::UpsBattery2,
        VanPowerIconId::UpsBattery1 => VanPowerArtGlyph::UpsBattery1,
        VanPowerIconId::UpsDepleted => VanPowerArtGlyph::UpsDepleted,
    }
}

pub(crate) fn weather_icon_tint(icon: WeatherIconId) -> Color {
    match icon {
        WeatherIconId::Thunderstorm => COLOR_ICON_CRIMSON,
        WeatherIconId::RainPouring | WeatherIconId::WindGusts | WeatherIconId::SleetMix => {
            COLOR_ICON_AMBER
        }
        _ => COLOR_ICON_NORMAL,
    }
}

pub(crate) fn power_icon_tint(power: &VanPowerState) -> Color {
    match power.mode {
        VanPowerMode::ShoreNormal => COLOR_ICON_NORMAL,
        VanPowerMode::ShoreBrownout => COLOR_ICON_AMBER,
        VanPowerMode::OnUpsBattery => match power.tier {
            VanUpsTier::FullBackup => COLOR_ICON_NORMAL,
            VanUpsTier::ChargerShed => COLOR_ICON_AMBER,
            VanUpsTier::CriticalReserve | VanUpsTier::VanDark => COLOR_ICON_CRIMSON,
        },
    }
}

pub(crate) fn format_van_weather_summary(weather: &WeatherState) -> String {
    format!(
        "{} · {:.0}°C · {}",
        weather.condition_label(),
        weather.ext_temp_c,
        weather.wind_tag()
    )
}

/// Formats the Van header power readout cleanly with zero ASCII art bars.
/// The stepped 4-bar battery glyph carries the visual charge level.
pub(crate) fn format_van_power_summary(power: &VanPowerState) -> String {
    match power.mode {
        VanPowerMode::ShoreNormal => {
            let pct = (power.ups_charge.clamp(0.0, 1.0) * 100.0).round() as u32;
            format!("Shore {pct}%")
        }
        VanPowerMode::ShoreBrownout => {
            let volt = (power.grid_voltage_factor.clamp(0.0, 1.0) * 100.0).round() as u32;
            format!("AC Brownout ({volt}% · Charger 25%)")
        }
        VanPowerMode::OnUpsBattery => {
            let pct = (power.ups_charge.clamp(0.0, 1.0) * 100.0).round() as u32;
            match power.tier {
                VanUpsTier::FullBackup => format!("Van UPS {pct}%"),
                VanUpsTier::ChargerShed => format!("Van UPS {pct}% (Charger Shed)"),
                VanUpsTier::CriticalReserve => format!("Van UPS {pct}% (UPS CRITICAL)"),
                VanUpsTier::VanDark => "Van UPS 0% (DEPLETED)".to_string(),
            }
        }
    }
}

/// Photosensitive-safe, `C1`-continuous voltage-sag swell envelope returning a brightness
/// multiplier in `[0.60, 1.0]`.
///
/// Dips smoothly over `~0.75s` down and `~0.75s` back up, spaced `4.5s` apart — zero
/// rapid strobe/single-frame flicker. Active during `ShoreBrownout` and low UPS battery
/// (`ChargerShed < 40%` and stronger in `CriticalReserve < 15%`).
pub(crate) fn compute_voltage_sag_brightness(elapsed_secs: f32, power: &VanPowerState) -> f32 {
    const CYCLE_SECS: f32 = 4.5;
    const DIP_WINDOW_SECS: f32 = 1.5;

    let dip_depth = match power.mode {
        VanPowerMode::ShoreNormal => 0.0,
        VanPowerMode::ShoreBrownout => {
            if power.signal_sag_intensity > 0.05 {
                (0.14 + 0.16 * power.signal_sag_intensity.clamp(0.0, 1.0)).clamp(0.0, 0.30)
            } else {
                0.0
            }
        }
        VanPowerMode::OnUpsBattery => match power.tier {
            VanUpsTier::FullBackup => 0.0,
            VanUpsTier::ChargerShed => 0.22,
            VanUpsTier::CriticalReserve => 0.36,
            VanUpsTier::VanDark => 0.0,
        },
    };

    if dip_depth <= 0.0 || !elapsed_secs.is_finite() {
        return 1.0;
    }

    let phase = elapsed_secs.rem_euclid(CYCLE_SECS);
    if phase >= DIP_WINDOW_SECS {
        return 1.0;
    }
    // Smooth cosine bell: 0.0 at edges, 1.0 at midpoint (0.75s), C1 derivative everywhere.
    let u = phase / DIP_WINDOW_SECS;
    let bell = 0.5 * (1.0 - (u * std::f32::consts::TAU).cos());
    (1.0 - dip_depth * bell).clamp(0.60, 1.0)
}

pub(crate) fn is_digital_monitor_tab(tab: &TabContents) -> bool {
    matches!(tab, TabContents::LocationMap | TabContents::CameraFeed)
}

/// Ensures `WeatherUiIcons` exists without regenerating if another plugin already created it.
pub(crate) fn ensure_weather_ui_icons(
    mut commands: Commands,
    existing: Option<Res<WeatherUiIcons>>,
    mut images: ResMut<Assets<Image>>,
) {
    if existing.is_none() {
        commands.insert_resource(WeatherUiIcons::create(&mut images));
    }
}

/// Spawns the compact single-line weather + shore/UPS header strip at the top of `TruckUI`.
pub(crate) fn setup_van_weather_power_header(
    p: &mut ChildSpawnerCommands,
    truck_ui_assets: &TruckUiAssets,
    weather_icons: Option<&WeatherUiIcons>,
    weather: Option<&WeatherState>,
    power: Option<&VanPowerState>,
) {
    let w_icon_enum = weather.map_or(WeatherIconId::ClearMoon, WeatherState::icon_id);
    let w_tint = weather_icon_tint(w_icon_enum);
    let w_text = weather.map_or_else(
        || "Clear & Crisp · 16°C · Calm".to_string(),
        format_van_weather_summary,
    );

    let default_power = VanPowerState::default();
    let p_ref = power.unwrap_or(&default_power);
    let p_icon_enum = p_ref.icon_id();
    let p_tint = power_icon_tint(p_ref);
    let p_text = format_van_power_summary(p_ref);

    p.spawn((
        Node {
            width: Val::Percent(100.0),
            height: Val::Px(28.0 * UI_SCALE),
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            padding: UiRect::axes(Val::Px(12.0 * UI_SCALE), Val::Px(2.0 * UI_SCALE)),
            margin: UiRect::bottom(Val::Px(4.0 * UI_SCALE)),
            border: UiRect::bottom(Val::Px(1.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.03, 0.05, 0.07, 0.94)),
        BorderColor::all(Color::srgba(0.24, 0.44, 0.56, 0.65)),
    ))
    .with_children(|hdr| {
        // Left: Weather glyph + condition/temp/wind summary
        hdr.spawn(Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(7.0 * UI_SCALE),
            ..default()
        })
        .with_children(|left| {
            let img_handle = weather_icons
                .map(|icons| icons.weather_handle(map_weather_icon(w_icon_enum)))
                .unwrap_or_default();
            left.spawn((
                VanWeatherIconNode,
                Node {
                    width: Val::Px(20.0 * UI_SCALE),
                    height: Val::Px(20.0 * UI_SCALE),
                    flex_shrink: 0.0,
                    ..default()
                },
                ImageNode {
                    image: img_handle,
                    color: w_tint,
                    ..default()
                },
            ));
            left.spawn((
                VanWeatherLabelText,
                Text::new(w_text),
                TextFont {
                    font: truck_ui_assets.font_titillium_semibold.clone(),
                    font_size: 14.0 * FONT_SCALE,
                    ..default()
                },
                TextLayout::new_with_no_wrap(),
                TextColor(w_tint),
            ));
        });

        // Right: Van Power glyph + Shore / Brownout / UPS readout
        hdr.spawn(Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(7.0 * UI_SCALE),
            ..default()
        })
        .with_children(|right| {
            let img_handle = weather_icons
                .map(|icons| icons.power_handle(map_power_icon(p_icon_enum)))
                .unwrap_or_default();
            right.spawn((
                VanPowerIconNode,
                Node {
                    width: Val::Px(20.0 * UI_SCALE),
                    height: Val::Px(20.0 * UI_SCALE),
                    flex_shrink: 0.0,
                    ..default()
                },
                ImageNode {
                    image: img_handle,
                    color: p_tint,
                    ..default()
                },
            ));
            right.spawn((
                VanPowerLabelText,
                Text::new(p_text),
                TextFont {
                    font: truck_ui_assets.font_titillium_semibold.clone(),
                    font_size: 14.0 * FONT_SCALE,
                    ..default()
                },
                TextLayout::new_with_no_wrap(),
                TextColor(p_tint),
            ));
        });
    });
}

/// Spawns the `Tier 3 — Van Dark` blackout CRT overlay plus optional `[~AC SAG~]` badge
/// and rolling hum bar inside a digital monitor container.
pub(crate) fn spawn_digital_monitor_power_overlays(
    p: &mut ChildSpawnerCommands,
    truck_ui_assets: &TruckUiAssets,
    include_hum_bar: bool,
) {
    // Brownout dim veil (sits behind text/controls, alpha = 0 when ShoreNormal).
    p.spawn((
        VanBrownoutDimVeil,
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(0.0),
            right: Val::Px(0.0),
            top: Val::Px(0.0),
            bottom: Val::Px(0.0),
            display: Display::None,
            ..default()
        },
        ZIndex(30),
        Pickable::IGNORE,
        BackgroundColor(Color::srgba(0.02, 0.02, 0.03, 0.0)),
    ));

    if include_hum_bar {
        p.spawn((
            VanCameraHumBar,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                top: Val::Percent(0.0),
                height: Val::Percent(14.0),
                display: Display::None,
                ..default()
            },
            ZIndex(31),
            Pickable::IGNORE,
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.0)),
        ));
    }

    // Compact amber voltage-sag / low-UPS status tag (slow smooth breathing alpha, never strobing).
    p.spawn((
        VanAcSagBadge,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(6.0 * UI_SCALE),
            right: Val::Px(8.0 * UI_SCALE),
            padding: UiRect::axes(Val::Px(6.0 * UI_SCALE), Val::Px(2.0 * UI_SCALE)),
            border: UiRect::all(Val::Px(1.0)),
            display: Display::None,
            ..default()
        },
        ZIndex(32),
        Pickable::IGNORE,
        BackgroundColor(Color::srgba(0.10, 0.06, 0.01, 0.88)),
        BorderColor::all(COLOR_ICON_AMBER),
    ))
    .with_children(|badge| {
        badge.spawn((
            VanAcSagBadgeText,
            Text::new("[~AC SAG~]"),
            TextFont {
                font: truck_ui_assets.font_titillium_semibold.clone(),
                font_size: 12.0 * FONT_SCALE,
                ..default()
            },
            TextLayout::new_with_no_wrap(),
            TextColor(COLOR_ICON_AMBER),
        ));
    });

    // Tier 3 — Van Dark full monitor blackout overlay.
    p.spawn((
        VanUpsDepletedOverlay,
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(0.0),
            right: Val::Px(0.0),
            top: Val::Px(0.0),
            bottom: Val::Px(0.0),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            padding: UiRect::all(Val::Px(16.0 * UI_SCALE)),
            display: Display::None,
            ..default()
        },
        ZIndex(40),
        BackgroundColor(Color::srgba(0.01, 0.015, 0.02, 0.98)),
    ))
    .with_children(|ov| {
        ov.spawn((
            Text::new(VAN_DARK_OVERLAY_TEXT),
            TextFont {
                font: truck_ui_assets.font_titillium_semibold.clone(),
                font_size: 17.0 * FONT_SCALE,
                ..default()
            },
            TextLayout::new_with_justify(Justify::Center),
            TextColor(COLOR_ICON_CRIMSON),
        ));
    });
}

/// Updates `VanMonitorPowerDemand` based on whether the player is in the Van looking at a
/// digital monitor tab (`LocationMap`, `CameraFeed`, or `Sensors`).
pub(crate) fn update_van_monitor_power_demand(
    ui_state: Res<State<InGameUiState>>,
    q_tabs: Query<&TruckTab>,
    mut demand: Option<ResMut<VanMonitorPowerDemand>>,
) {
    let Some(ref mut demand) = demand else {
        return;
    };
    let in_truck = *ui_state.get() == InGameUiState::Truck;
    let active_digital = in_truck
        && q_tabs
            .iter()
            .any(|t| t.state == TabState::Selected && is_digital_monitor_tab(&t.contents));
    if demand.digital_monitor_active != active_digital {
        demand.digital_monitor_active = active_digital;
    }
}

/// Updates the single-line Van weather & power header icons, tints, and pure-ASCII readouts.
#[allow(clippy::type_complexity)]
pub(crate) fn update_van_weather_power_header(
    weather: Option<Res<WeatherState>>,
    power: Option<Res<VanPowerState>>,
    icons: Option<Res<WeatherUiIcons>>,
    mut q_w_icon: Query<&mut ImageNode, (With<VanWeatherIconNode>, Without<VanPowerIconNode>)>,
    mut q_w_text: Query<
        (&mut Text, &mut TextColor),
        (With<VanWeatherLabelText>, Without<VanPowerLabelText>),
    >,
    mut q_p_icon: Query<&mut ImageNode, (With<VanPowerIconNode>, Without<VanWeatherIconNode>)>,
    mut q_p_text: Query<
        (&mut Text, &mut TextColor),
        (With<VanPowerLabelText>, Without<VanWeatherLabelText>),
    >,
) {
    if let Some(weather) = weather.as_deref() {
        let icon_id = weather.icon_id();
        let tint = weather_icon_tint(icon_id);
        let summary = format_van_weather_summary(weather);
        for mut img in &mut q_w_icon {
            if let Some(icons) = icons.as_deref() {
                let target = icons.weather_handle(map_weather_icon(icon_id));
                if img.image != target {
                    img.image = target;
                }
            }
            img.color = tint;
        }
        for (mut txt, mut col) in &mut q_w_text {
            if txt.0 != summary {
                txt.0 = summary.clone();
            }
            col.0 = tint;
        }
    }

    if let Some(power) = power.as_deref() {
        let icon_id = power.icon_id();
        let tint = power_icon_tint(power);
        let summary = format_van_power_summary(power);
        for mut img in &mut q_p_icon {
            if let Some(icons) = icons.as_deref() {
                let target = icons.power_handle(map_power_icon(icon_id));
                if img.image != target {
                    img.image = target;
                }
            }
            img.color = tint;
        }
        for (mut txt, mut col) in &mut q_p_text {
            if txt.0 != summary {
                txt.0 = summary.clone();
            }
            col.0 = tint;
        }
    }
}

/// Drives photosensitive-safe slow voltage-sag swell dimming across all 4 digital monitors
/// (`Activity`, `Sensors`, `Location Map`, `Camera Feed`), smooth breathing `[~AC SAG~]` /
/// `[LOW UPS]` status badge, slow analog hum bar over `CameraFeed`, and `Tier 3 — Van Dark`
/// blackout overlay.
#[allow(clippy::type_complexity)]
pub(crate) fn update_van_brownout_and_blackout_overlays(
    time: Res<Time>,
    weather: Option<Res<WeatherState>>,
    power: Option<Res<VanPowerState>>,
    mut q_depleted: Query<
        &mut Node,
        (
            With<VanUpsDepletedOverlay>,
            Without<VanAcSagBadge>,
            Without<VanCameraHumBar>,
            Without<VanBrownoutDimVeil>,
        ),
    >,
    mut q_sag_badge: Query<
        (&mut Node, &mut BackgroundColor, &mut BorderColor),
        (
            With<VanAcSagBadge>,
            Without<VanUpsDepletedOverlay>,
            Without<VanCameraHumBar>,
            Without<VanBrownoutDimVeil>,
        ),
    >,
    mut q_sag_text: Query<(&mut Text, &mut TextColor), With<VanAcSagBadgeText>>,
    mut q_dim: Query<
        (&mut Node, &mut BackgroundColor),
        (
            With<VanBrownoutDimVeil>,
            Without<VanUpsDepletedOverlay>,
            Without<VanAcSagBadge>,
            Without<VanCameraHumBar>,
        ),
    >,
    mut q_hum: Query<
        (&mut Node, &mut BackgroundColor),
        (
            With<VanCameraHumBar>,
            Without<VanUpsDepletedOverlay>,
            Without<VanAcSagBadge>,
            Without<VanBrownoutDimVeil>,
        ),
    >,
) {
    let elapsed = time.elapsed_secs();
    let sferic = weather.as_deref().map_or(0.0, |w| w.sferic_pulse);
    let (is_van_dark, sag_intensity, badge_label, badge_color, brightness) = match power.as_deref()
    {
        Some(p) => {
            let dark = !p.digital_monitors_powered() || p.tier == VanUpsTier::VanDark;
            let sag = if p.mode == VanPowerMode::ShoreBrownout {
                p.signal_sag_intensity
            } else {
                0.0
            };
            let (label, col) = if dark {
                (None, COLOR_ICON_CRIMSON)
            } else if p.mode == VanPowerMode::ShoreBrownout && sag > 0.05 {
                (Some("[~AC SAG~]"), COLOR_ICON_AMBER)
            } else if p.mode == VanPowerMode::OnUpsBattery && p.tier == VanUpsTier::CriticalReserve
            {
                (Some("[UPS CRITICAL]"), COLOR_ICON_CRIMSON)
            } else if p.mode == VanPowerMode::OnUpsBattery && p.tier == VanUpsTier::ChargerShed {
                (Some("[LOW UPS]"), COLOR_ICON_AMBER)
            } else {
                (None, COLOR_ICON_AMBER)
            };
            let bright = if dark {
                1.0
            } else {
                compute_voltage_sag_brightness(elapsed, p)
            };
            (dark, sag, label, col, bright)
        }
        None => (false, 0.0, None, COLOR_ICON_AMBER, 1.0),
    };

    let depleted_disp = if is_van_dark {
        Display::Flex
    } else {
        Display::None
    };
    for mut node in &mut q_depleted {
        if node.display != depleted_disp {
            node.display = depleted_disp;
        }
    }

    // Slow, smooth breathing alpha (<= 0.45 Hz) — never rapid step blinking.
    let breathe = 0.72 + 0.28 * (elapsed * std::f32::consts::TAU * 0.40).sin();
    let sag_disp = if badge_label.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    for (mut node, mut bg, mut border) in &mut q_sag_badge {
        if node.display != sag_disp {
            node.display = sag_disp;
        }
        if badge_label.is_some() {
            bg.0 = Color::srgba(0.10, 0.06, 0.01, 0.88 * breathe);
            *border = BorderColor::all(badge_color.with_alpha(breathe));
        }
    }
    if let Some(label) = badge_label {
        for (mut txt, mut col) in &mut q_sag_text {
            if txt.0 != label {
                txt.0 = label.to_string();
            }
            col.0 = badge_color.with_alpha(breathe);
        }
    }

    // Smooth C1 dim veil across all 4 digital monitors (Activity, Sensors, LocationMap, CameraFeed).
    let sferic_dim = (0.08 * sferic).clamp(0.0, 0.08);
    let dim_alpha = ((1.0 - brightness) + sferic_dim).clamp(0.0, 0.40);
    let show_dim = !is_van_dark && dim_alpha > 0.005;
    for (mut node, mut bg) in &mut q_dim {
        let disp = if show_dim {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != disp {
            node.display = disp;
        }
        bg.0 = Color::srgba(0.01, 0.015, 0.02, dim_alpha);
    }

    // Slow, gentle rolling analog hum bar on CameraFeed (no rapid strobe/high-freq jitter).
    let show_hum = !is_van_dark && (sag_intensity > 0.05 || brightness < 0.99 || sferic > 0.05);
    for (mut node, mut bg) in &mut q_hum {
        let disp = if show_hum {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != disp {
            node.display = disp;
        }
        if show_hum {
            let top_pct = (elapsed * 16.0).rem_euclid(114.0) - 14.0;
            let drift_px = (elapsed * std::f32::consts::TAU * 0.55).sin() * 1.0 * sag_intensity;
            node.top = Val::Percent(top_pct);
            node.left = Val::Px(drift_px);
            let alpha = (0.10 + 0.16 * (1.0 - brightness) + 0.12 * sag_intensity + 0.14 * sferic)
                .clamp(0.0, 0.30);
            bg.0 = Color::srgba(0.0, 0.0, 0.0, alpha);
        }
    }
}

fn reset_van_monitor_power_demand_on_exit(mut demand: Option<ResMut<VanMonitorPowerDemand>>) {
    if let Some(ref mut demand) = demand {
        demand.digital_monitor_active = false;
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Startup, ensure_weather_ui_icons)
        .add_systems(
            OnExit(InGameUiState::Truck),
            reset_van_monitor_power_demand_on_exit,
        )
        .add_systems(
            Update,
            (
                update_van_monitor_power_demand,
                update_van_weather_power_header,
                update_van_brownout_and_blackout_overlays,
            )
                .run_if(in_state(InGameUiState::Truck)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::state::app::StatesPlugin;
    use undifficulty_core::difficulty::Difficulty;

    #[test]
    fn stepped_power_icons_map_one_to_one() {
        assert_eq!(
            map_power_icon(VanPowerIconId::ShorePowerOk),
            VanPowerArtGlyph::ShorePowerOk
        );
        assert_eq!(
            map_power_icon(VanPowerIconId::ShorePowerSag),
            VanPowerArtGlyph::ShorePowerSag
        );
        assert_eq!(
            map_power_icon(VanPowerIconId::UpsBattery4),
            VanPowerArtGlyph::UpsBattery4
        );
        assert_eq!(
            map_power_icon(VanPowerIconId::UpsBattery3),
            VanPowerArtGlyph::UpsBattery3
        );
        assert_eq!(
            map_power_icon(VanPowerIconId::UpsBattery2),
            VanPowerArtGlyph::UpsBattery2
        );
        assert_eq!(
            map_power_icon(VanPowerIconId::UpsBattery1),
            VanPowerArtGlyph::UpsBattery1
        );
        assert_eq!(
            map_power_icon(VanPowerIconId::UpsDepleted),
            VanPowerArtGlyph::UpsDepleted
        );
    }

    #[test]
    fn power_summary_has_no_ascii_art_bars() {
        let mut p = VanPowerState::default();
        assert_eq!(format_van_power_summary(&p), "Shore 100%");

        p.mode = VanPowerMode::ShoreBrownout;
        p.grid_voltage_factor = 0.52;
        assert_eq!(
            format_van_power_summary(&p),
            "AC Brownout (52% · Charger 25%)"
        );

        p.mode = VanPowerMode::OnUpsBattery;
        p.ups_charge = 0.72;
        p.tier = VanUpsTier::FullBackup;
        let full = format_van_power_summary(&p);
        assert_eq!(full, "Van UPS 72%");
        assert!(!full.contains("[#") && !full.contains("[-"));

        p.ups_charge = 0.34;
        p.tier = VanUpsTier::ChargerShed;
        let shed = format_van_power_summary(&p);
        assert_eq!(shed, "Van UPS 34% (Charger Shed)");
        assert!(!shed.contains("[#") && !shed.contains("[-"));

        p.ups_charge = 0.11;
        p.tier = VanUpsTier::CriticalReserve;
        let crit = format_van_power_summary(&p);
        assert_eq!(crit, "Van UPS 11% (UPS CRITICAL)");
        assert!(!crit.contains("[#") && !crit.contains("[-"));

        p.ups_charge = 0.0;
        p.tier = VanUpsTier::VanDark;
        let dead = format_van_power_summary(&p);
        assert_eq!(dead, "Van UPS 0% (DEPLETED)");
        assert!(!dead.contains("[#") && !dead.contains("[-"));
    }

    #[test]
    fn voltage_sag_swell_is_smooth_bounded_and_photosensitive_safe() {
        let normal = VanPowerState::default();
        assert_eq!(compute_voltage_sag_brightness(0.75, &normal), 1.0);

        let brownout = VanPowerState {
            mode: VanPowerMode::ShoreBrownout,
            grid_voltage_factor: 0.50,
            signal_sag_intensity: 0.50,
            ..Default::default()
        };
        let low_ups = VanPowerState {
            mode: VanPowerMode::OnUpsBattery,
            ups_charge: 0.30,
            tier: VanUpsTier::ChargerShed,
            ..Default::default()
        };
        let crit_ups = VanPowerState {
            mode: VanPowerMode::OnUpsBattery,
            ups_charge: 0.10,
            tier: VanUpsTier::CriticalReserve,
            ..Default::default()
        };

        for state in [&brownout, &low_ups, &crit_ups] {
            let mut min_b = 1.0_f32;
            let mut max_step = 0.0_f32;
            let dt = 1.0 / 60.0;
            let mut prev = compute_voltage_sag_brightness(0.0, state);
            for i in 1..600 {
                let b = compute_voltage_sag_brightness(i as f32 * dt, state);
                assert!((0.60..=1.0).contains(&b), "brightness out of bounds: {b}");
                min_b = min_b.min(b);
                max_step = max_step.max((b - prev).abs());
                prev = b;
            }
            assert!(min_b < 0.90, "expected visible sag swell, min_b={min_b}");
            assert!(
                max_step < 0.02,
                "sag swell changed too fast per 60Hz frame (strobe risk): {max_step}"
            );
        }
        assert!(
            compute_voltage_sag_brightness(0.75, &crit_ups)
                < compute_voltage_sag_brightness(0.75, &low_ups),
            "CriticalReserve should dip deeper than ChargerShed"
        );
    }

    #[test]
    fn monitor_power_demand_tracks_only_digital_tabs() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.insert_state(InGameUiState::Truck);
        app.init_resource::<VanMonitorPowerDemand>();
        app.add_systems(Update, update_van_monitor_power_demand);

        let tab_entity = app
            .world_mut()
            .spawn(TruckTab {
                tabname: "Journal".into(),
                state: TabState::Selected,
                contents: TabContents::Journal,
            })
            .id();
        app.update();
        assert!(
            !app.world()
                .resource::<VanMonitorPowerDemand>()
                .digital_monitor_active
        );

        app.world_mut()
            .get_mut::<TruckTab>(tab_entity)
            .unwrap()
            .contents = TabContents::Loadout;
        app.update();
        assert!(
            !app.world()
                .resource::<VanMonitorPowerDemand>()
                .digital_monitor_active
        );

        for digital in [TabContents::LocationMap, TabContents::CameraFeed] {
            app.world_mut()
                .get_mut::<TruckTab>(tab_entity)
                .unwrap()
                .contents = digital;
            app.update();
            assert!(
                app.world()
                    .resource::<VanMonitorPowerDemand>()
                    .digital_monitor_active
            );
        }

        // H-6: exiting Truck from a digital monitor tab resets demand to false.
        app.add_systems(
            OnExit(InGameUiState::Truck),
            reset_van_monitor_power_demand_on_exit,
        );
        app.world_mut()
            .resource_mut::<NextState<InGameUiState>>()
            .set(InGameUiState::Running);
        app.update();
        assert!(
            !app.world()
                .resource::<VanMonitorPowerDemand>()
                .digital_monitor_active
        );
    }

    #[test]
    fn van_dark_overlay_toggles_cleanly() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(WeatherState::from_contract(
            "maps/test.tmx",
            42,
            Difficulty::StandardChallenge,
        ));
        let power = VanPowerState {
            mode: VanPowerMode::OnUpsBattery,
            ups_charge: 0.0,
            tier: VanUpsTier::VanDark,
            ..Default::default()
        };
        app.insert_resource(power);
        app.add_systems(Update, update_van_brownout_and_blackout_overlays);

        let ov = app
            .world_mut()
            .spawn((
                VanUpsDepletedOverlay,
                Node {
                    display: Display::None,
                    ..default()
                },
            ))
            .id();
        app.update();
        assert_eq!(app.world().get::<Node>(ov).unwrap().display, Display::Flex);

        let mut p = app.world_mut().resource_mut::<VanPowerState>();
        p.mode = VanPowerMode::ShoreNormal;
        p.ups_charge = 0.80;
        p.tier = VanUpsTier::FullBackup;
        app.update();
        assert_eq!(app.world().get::<Node>(ov).unwrap().display, Display::None);
    }
}
