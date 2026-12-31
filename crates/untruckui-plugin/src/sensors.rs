use crate::assets::TruckUiAssets;
use crate::colors;
use crate::feed_selector::{MapSensorHoverHighlight, SelectedCameraFeed};
use bevy::prelude::*;
use unaudiospatial_core::acoustics::{ActiveAudioMonitor, RoomAcousticTracker, format_vu_bars_5};
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uncommon_app_core::utils::temperature::kelvin_to_celsius;
use ungear_core::components::core::{Electronic, ItemName, StatusAccentColor, StatusText};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::emfmeter::{EMFLevel, EMFMeter};
use ungearitems_core::components::geigercounter::GeigerCounter;
use ungearitems_core::components::motionsensor::MotionSensor;
use ungearitems_core::components::recorder::Recorder;
use ungearitems_core::components::thermometer::Thermometer;
use unghost_core::resources::rf_anomaly::{RfAnomalyField, apply_rf_multipath_flutter};
use uninput_core::states::InGameUiState;
use uninteraction_core::interaction::Toggleable;
use unmission_core::types::SimulationState;
use unplayer_core::components::{
    PlayerDisconnected, PlayerLeftMission, PlayerSpectating, PlayerSprite,
};
use unreplicon_core::identity::generate_deterministic_name;
use unspatial_core::position::Position;
use unspatial_core::viewpoint::{ActiveViewpoint, RemoteFeedKind, ViewMode};
use untruck_core::components::truck_tab::TruckTab;
use untruck_core::types::tab::{TabContents, TabState};

const TEXT_MARGIN: UiRect = UiRect::percent(2.0 * UI_SCALE, 0.0, 0.0, 0.0);
const REFRESH_INTERVAL_SECS: f32 = 0.25;
const EMPTY_SENSORS_LABEL: &str = "No active sensors deployed";

// Spec 01 permanent threshold accent colors.
pub(crate) const COLOR_FREEZING: Color = Color::srgb(0.45, 0.85, 1.0);
pub(crate) const COLOR_EMF5: Color = Color::srgb(1.0, 0.58, 0.15);
pub(crate) const COLOR_GEIGER_HIGH: Color = Color::srgb(1.0, 0.82, 0.20);
pub(crate) const COLOR_EVP_CAPTURED: Color = Color::srgb(0.35, 0.95, 0.50);
pub(crate) const COLOR_RF_STATIC: Color = Color::srgb(0.98, 0.74, 0.28);
pub(crate) const COLOR_MOTION_TRIP: Color = Color::srgb(0.30, 0.95, 0.85);

const RF_SENSOR_TAG_THRESHOLD: f32 = 0.30;
const RF_SENSOR_REDACT_THRESHOLD: f32 = 0.70;

const SENSOR_ROW_BG_NORMAL: Color = Color::srgba(0.05, 0.07, 0.09, 0.55);
const SENSOR_ROW_BG_HIGHLIGHT: Color = Color::srgba(0.14, 0.25, 0.32, 0.92);
const SENSOR_ROW_BORDER_HIGHLIGHT: Color = Color::srgb(0.55, 0.95, 1.0);

#[derive(Component, Debug)]
pub(crate) struct SensorsListContainer;

#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct SensorRowEntity(pub(crate) Entity);

#[derive(Component, Debug, Clone, Copy)]
struct SensorRowAccent(Color);

#[derive(Resource, Debug, Default)]
struct SensorsUiThrottle {
    accum: f32,
    force_refresh: bool,
    last_bodycam_target: Option<(Entity, String)>,
    last_listening_entity: Option<Entity>,
    last_belt_rows: Vec<(u8, Entity, String, String, [u8; 4])>,
    last_rows: Vec<(Entity, String, String, String, [u8; 4])>,
    last_identities: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
struct BeltSensorRow {
    slot_index: u8,
    entity: Entity,
    tool_name: String,
    reading: String,
    accent: Color,
}

#[derive(Debug, Clone)]
struct SensorRow {
    entity: Entity,
    floor: i64,
    tool_name: String,
    location_label: String,
    reading: String,
    accent: Color,
    entity_index: u32,
}

fn color_key(c: Color) -> [u8; 4] {
    let s = c.to_srgba();
    [
        (s.red * 255.0).round() as u8,
        (s.green * 255.0).round() as u8,
        (s.blue * 255.0).round() as u8,
        (s.alpha * 255.0).round() as u8,
    ]
}

fn resolve_location_label(
    pos: &Position,
    room_topology: &RoomTopology,
    board_topology: Option<&BoardTopology>,
) -> (i64, String) {
    let bpos = pos.to_board_position();
    let tmx_floor = board_topology
        .map(|bt| crate::activity::tmx_floor_for_z(&bt.floor_z_map, bpos.z))
        .unwrap_or(bpos.z as i32) as i64;
    let label = if let Some(room) = room_topology.room_tiles.get(&bpos) {
        format!("{room} (F{tmx_floor})")
    } else if tmx_floor != 0 {
        format!("Floor {tmx_floor}")
    } else {
        "Exterior".to_string()
    };
    (tmx_floor, label)
}

fn compact_status_fallback(status_text: Option<&StatusText>) -> String {
    let Some(st) = status_text else {
        return "ACTIVE".to_string();
    };
    let trimmed = st.0.trim();
    if trimmed.is_empty() {
        return "ACTIVE".to_string();
    }
    let mut lines = trimmed.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("");
    if let Some(rest) = lines.next() {
        let joined = std::iter::once(rest)
            .chain(lines)
            .collect::<Vec<_>>()
            .join(" ");
        if !joined.is_empty() {
            return joined;
        }
    }
    if first.is_empty() || first.ends_with(": ON") || first.ends_with(":  ON") {
        "ACTIVE".to_string()
    } else {
        first.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
fn format_sensor_reading(
    thermometer: Option<&Thermometer>,
    emf: Option<&EMFMeter>,
    geiger: Option<&GeigerCounter>,
    recorder: Option<&Recorder>,
    motion_sensor: Option<&MotionSensor>,
    _now_secs: f64,
    electronic: Option<&Electronic>,
    status_text: Option<&StatusText>,
) -> (String, Color) {
    let glitching = electronic.is_some_and(|e| e.glitch_timer > 0.0);
    let normal = colors::TRUCKUI_TEXT_COLOR;

    if let Some(t) = thermometer {
        if glitching {
            return ("UNSTABLE / EMI".to_string(), normal);
        }
        let temp_c = kelvin_to_celsius(t.temp);
        let color = if temp_c < 0.0 { COLOR_FREEZING } else { normal };
        return (format!("{temp_c:.1}°C"), color);
    }
    if let Some(m) = emf {
        if glitching {
            return ("EMI FAULT".to_string(), normal);
        }
        if m.emf_level == EMFLevel::EMF5 {
            return (format!("EMF 5 ({:.1}mG)", m.emf), COLOR_EMF5);
        }
        if m.emf_level != EMFLevel::None {
            return (
                format!("{} ({:.1}mG)", m.emf_level.to_status(), m.emf),
                normal,
            );
        }
        return (format!("{:.1}mG", m.emf), normal);
    }
    if let Some(g) = geiger {
        if glitching {
            return ("EMI FAULT".to_string(), normal);
        }
        let color = if g.sound_display >= 500.0 {
            COLOR_GEIGER_HIGH
        } else {
            normal
        };
        return (format!("{:.0} CPM", g.sound_display), color);
    }
    if let Some(r) = recorder {
        if r.evp_recorded_count > 0 {
            return (
                format!("EVP CAPTURED (x{})", r.evp_recorded_count),
                COLOR_EVP_CAPTURED,
            );
        }
        if glitching {
            return ("EMI FAULT".to_string(), normal);
        }
        return ("[ARMED - REC]".to_string(), normal);
    }
    if let Some(ms) = motion_sensor {
        if glitching {
            return ("BEAM ERR / EMI".to_string(), normal);
        }
        if let Some(secs_since_trip) = ms.secs_since_trip {
            let elapsed = secs_since_trip.max(0.0);
            if elapsed <= 5.0 {
                return (format!("MOTION! ({elapsed:.0}s ago)"), COLOR_MOTION_TRIP);
            }
            return (format!("ARMED (last {elapsed:.0}s)"), normal);
        }
        return ("ARMED — CLEAR".to_string(), normal);
    }
    (compact_status_fallback(status_text), normal)
}

/// Applies Spec 16 RF line-of-transmission interference receipt (`[~RF~]` tag, amber tint,
/// and 1–2 char peak redaction at `>= 0.70`) to a transmitted sensor reading.
/// Only active when local `electronic.glitch_timer <= 0.0` (never conflated with local EMI).
fn apply_rf_sensor_receipt(
    reading: String,
    accent: Color,
    rf_loss: f32,
    local_glitching: bool,
    time_secs: f32,
    entity_seed: u32,
) -> (String, Color) {
    if local_glitching
        || !rf_loss.is_finite()
        || rf_loss < RF_SENSOR_TAG_THRESHOLD
        || reading == "OFF"
    {
        return (reading, accent);
    }

    let mut out = reading;
    if rf_loss >= RF_SENSOR_REDACT_THRESHOLD {
        let mut chars: Vec<char> = out.chars().collect();
        let candidate_indices: Vec<usize> = chars
            .iter()
            .enumerate()
            .filter(|(_, c)| c.is_ascii_alphanumeric())
            .map(|(i, _)| i)
            .collect();
        if !candidate_indices.is_empty() {
            let phase = ((time_secs * 4.0) as u32).wrapping_add(entity_seed);
            let redact_count = if candidate_indices.len() >= 4 && rf_loss >= 0.85 {
                2
            } else {
                1
            };
            for step in 0..redact_count {
                let pick = ((phase as usize).wrapping_add(step * 3).wrapping_mul(5))
                    % candidate_indices.len();
                chars[candidate_indices[pick]] = '~';
            }
            out = chars.into_iter().collect();
        }
    }

    let tagged = format!("{out} [~RF~]");
    let rf_accent = if accent == colors::TRUCKUI_TEXT_COLOR {
        COLOR_RF_STATIC
    } else {
        accent
    };
    (tagged, rf_accent)
}

pub(crate) fn setup_sensors_ui(p: &mut ChildSpawnerCommands, handles: &TruckUiAssets) {
    let title = (
        Text::new("Sensors"),
        TextFont {
            font: handles.font_londrina_light.clone(),
            font_size: 35.0 * FONT_SCALE,
            ..default()
        },
        TextColor(colors::TRUCKUI_ACCENT_COLOR),
        Node {
            height: Val::Px(40.0 * UI_SCALE),
            ..default()
        },
    );
    p.spawn(title);

    // Divider
    p.spawn(Node {
        border: UiRect::top(Val::Px(2.0 * UI_SCALE)),
        height: Val::Px(0.0),
        ..default()
    })
    .insert(BorderColor::all(colors::TRUCKUI_ACCENT_COLOR));

    p.spawn((
        Node {
            margin: UiRect {
                top: Val::Px(8.0 * UI_SCALE),
                right: Val::Px(6.0 * UI_SCALE),
                ..TEXT_MARGIN
            },
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(6.0 * UI_SCALE),
            width: Val::Percent(100.0),
            min_width: Val::Px(0.0),
            flex_grow: 1.0,
            overflow: Overflow::clip(),
            ..default()
        },
        SensorsListContainer,
    ))
    .with_children(|list| {
        list.spawn((
            Text::new(EMPTY_SENSORS_LABEL),
            TextFont {
                font: handles.font_chakra_light.clone(),
                font_size: 18.0 * FONT_SCALE,
                ..default()
            },
            TextColor(colors::TRUCKUI_TEXT_COLOR),
        ));
    });
}

fn reset_sensors_throttle(mut throttle: ResMut<SensorsUiThrottle>) {
    throttle.accum = REFRESH_INTERVAL_SECS;
    throttle.force_refresh = true;
    throttle.last_bodycam_target = None;
    throttle.last_listening_entity = None;
    throttle.last_belt_rows.clear();
    throttle.last_rows.clear();
    throttle.last_identities.clear();
}

fn short_player_display_name(full_name: &str) -> String {
    full_name
        .split_whitespace()
        .last()
        .unwrap_or(full_name)
        .to_string()
}

fn resolve_active_bodycam_entity(
    active_vp: Option<&ActiveViewpoint>,
    feed: Option<&SelectedCameraFeed>,
    q_tabs: &Query<&TruckTab>,
) -> Option<Entity> {
    if !q_tabs.is_empty() {
        let feed_tab_selected = q_tabs.iter().any(|t| {
            matches!(
                t.contents,
                TabContents::CameraFeed | TabContents::LocationMap
            ) && t.state == TabState::Selected
        });
        if !feed_tab_selected {
            return None;
        }
        if let Some(f) = feed {
            return match f.current() {
                Some((_, _, entry)) if entry.kind == RemoteFeedKind::Bodycam => Some(entry.entity),
                _ => None,
            };
        }
    }
    match active_vp.map(|vp| vp.mode) {
        Some(ViewMode::RemoteFeed {
            entity,
            kind: RemoteFeedKind::Bodycam,
        }) => Some(entity),
        _ => None,
    }
}

fn resolve_bodycam_name(
    entity: Entity,
    feed: Option<&SelectedCameraFeed>,
    q_players: &Query<
        (
            &PlayerGear,
            Option<&PlayerSprite>,
            Option<&Position>,
            Has<untruck_core::components::in_truck::InTruck>,
        ),
        (
            Without<PlayerSpectating>,
            Without<PlayerDisconnected>,
            Without<PlayerLeftMission>,
        ),
    >,
) -> String {
    if let Some(entry) = feed.and_then(|f| f.sources.iter().find(|e| e.entity == entity))
        && !entry.short_name.is_empty()
    {
        return entry.short_name.clone();
    }
    if let Ok((_, Some(ps), _, _)) = q_players.get(entity) {
        let full = generate_deterministic_name(ps.id);
        let short = short_player_display_name(&full);
        if !short.is_empty() {
            return short;
        }
    }
    "Teammate".to_string()
}

fn resolve_tool_name(
    item_name: Option<&ItemName>,
    gear_kind: Option<&GearKind>,
    is_recorder: bool,
    fallback: &str,
) -> String {
    if is_recorder || gear_kind == Some(&GearKind::Recorder) {
        "EVP Recorder".to_string()
    } else {
        item_name
            .map(|n| n.0.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| gear_kind.map(|k| format!("{k:?}")))
            .unwrap_or_else(|| fallback.to_string())
    }
}

#[allow(clippy::too_many_arguments)]
fn format_belt_item_reading(
    toggleable: Option<&Toggleable>,
    thermometer: Option<&Thermometer>,
    emf: Option<&EMFMeter>,
    geiger: Option<&GeigerCounter>,
    recorder: Option<&Recorder>,
    motion_sensor: Option<&MotionSensor>,
    now_secs: f64,
    electronic: Option<&Electronic>,
    status_text: Option<&StatusText>,
    status_accent: Option<&StatusAccentColor>,
) -> (String, Color) {
    if toggleable.is_some_and(|t| !t.is_on) {
        return (
            "OFF".to_string(),
            colors::TRUCKUI_TEXT_COLOR.with_alpha(0.55),
        );
    }
    let (reading, default_accent) = format_sensor_reading(
        thermometer,
        emf,
        geiger,
        recorder,
        motion_sensor,
        now_secs,
        electronic,
        status_text,
    );
    let accent = if default_accent != colors::TRUCKUI_TEXT_COLOR {
        default_accent
    } else {
        status_accent.and_then(|c| c.0).unwrap_or(default_accent)
    };
    (reading, accent)
}

fn spawn_section_header(
    list: &mut ChildSpawnerCommands,
    handles: &TruckUiAssets,
    label: &str,
    top_margin: f32,
) {
    list.spawn((
        Text::new(label),
        TextLayout::new_with_no_wrap(),
        TextFont {
            font: handles.font_titillium_semibold.clone(),
            font_size: 13.0 * FONT_SCALE,
            ..default()
        },
        TextColor(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.85)),
        Node {
            margin: UiRect::top(Val::Px(top_margin * UI_SCALE)),
            ..default()
        },
    ));
}

fn spawn_sensor_row(
    list: &mut ChildSpawnerCommands,
    handles: &TruckUiAssets,
    entity: Entity,
    title: String,
    reading: &str,
    accent: Color,
    highlighted: bool,
) {
    list.spawn((
        SensorRowEntity(entity),
        SensorRowAccent(accent),
        Interaction::None,
        Pickable::default(),
        Node {
            flex_direction: FlexDirection::Column,
            padding: UiRect::axes(Val::Px(4.0 * UI_SCALE), Val::Px(2.0 * UI_SCALE)),
            border: UiRect::left(Val::Px(3.0 * UI_SCALE)),
            width: Val::Percent(100.0),
            min_width: Val::Px(0.0),
            overflow: Overflow::clip(),
            ..default()
        },
        BorderColor::all(if highlighted {
            SENSOR_ROW_BORDER_HIGHLIGHT
        } else {
            accent
        }),
        BackgroundColor(if highlighted {
            SENSOR_ROW_BG_HIGHLIGHT
        } else {
            SENSOR_ROW_BG_NORMAL
        }),
    ))
    .with_children(|item| {
        item.spawn((
            Text::new(title),
            TextLayout::new_with_no_wrap(),
            TextFont {
                font: handles.font_chakra_light.clone(),
                font_size: 15.0 * FONT_SCALE,
                ..default()
            },
            TextColor(colors::TRUCKUI_ACCENT3_COLOR),
        ));
        item.spawn((
            Text::new(reading),
            TextLayout::new_with_no_wrap(),
            TextFont {
                font: handles.font_victor_semibold.clone(),
                font_size: 14.5 * FONT_SCALE,
                ..default()
            },
            TextColor(accent),
        ));
    });
}

/// Clickable `[ Listen ]` / `[* Listening]` toggle button on a deployed `ON` `Recorder` row.
#[derive(Component, Debug, Clone, Copy)]
struct SensorListenButton(Entity);

fn spawn_listen_button(
    parent: &mut ChildSpawnerCommands,
    handles: &TruckUiAssets,
    recorder_entity: Entity,
    listening: bool,
) {
    let (label, color, bg_color) = if listening {
        (
            "[* Listening]",
            Color::srgb(0.45, 0.98, 0.62),
            Color::srgba(0.06, 0.20, 0.12, 0.92),
        )
    } else {
        (
            "[ Listen ]",
            Color::srgb(0.80, 0.90, 0.96),
            Color::srgba(0.10, 0.16, 0.22, 0.92),
        )
    };
    parent
        .spawn((
            SensorListenButton(recorder_entity),
            Button,
            Node {
                padding: UiRect::axes(Val::Px(6.0 * UI_SCALE), Val::Px(1.0 * UI_SCALE)),
                margin: UiRect::top(Val::Px(2.0 * UI_SCALE)),
                border: UiRect::all(Val::Px(1.0)),
                align_self: AlignSelf::FlexStart,
                ..default()
            },
            BackgroundColor(bg_color),
            BorderColor::all(color.with_alpha(0.88)),
        ))
        .with_children(|btn| {
            btn.spawn((
                Text::new(label),
                TextLayout::new_with_no_wrap(),
                TextFont {
                    font: handles.font_chakra_light.clone(),
                    font_size: 13.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(color),
            ));
        });
}

#[derive(bevy::ecs::system::SystemParam)]
struct SensorTelemetryParams<'w> {
    rf_field: Option<Res<'w, RfAnomalyField>>,
    acoustic_tracker: Option<ResMut<'w, RoomAcousticTracker>>,
    audio_monitor: Option<Res<'w, ActiveAudioMonitor>>,
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn update_sensors_ui(
    mut commands: Commands,
    time: Res<Time>,
    handles: Res<TruckUiAssets>,
    hover_state: Res<MapSensorHoverHighlight>,
    room_topology: Res<RoomTopology>,
    board_topology: Option<Res<BoardTopology>>,
    active_vp: Option<Res<ActiveViewpoint>>,
    feed: Option<Res<SelectedCameraFeed>>,
    mut telemetry: SensorTelemetryParams,
    mut throttle: ResMut<SensorsUiThrottle>,
    q_container: Query<Entity, With<SensorsListContainer>>,
    q_tabs: Query<&TruckTab>,
    q_players: Query<
        (
            &PlayerGear,
            Option<&PlayerSprite>,
            Option<&Position>,
            Has<untruck_core::components::in_truck::InTruck>,
        ),
        (
            Without<PlayerSpectating>,
            Without<PlayerDisconnected>,
            Without<PlayerLeftMission>,
        ),
    >,
    q_belt_items: Query<(
        Option<&Toggleable>,
        Option<&ItemName>,
        Option<&StatusText>,
        Option<&StatusAccentColor>,
        Option<&GearKind>,
        Option<&Thermometer>,
        Option<&EMFMeter>,
        Option<&GeigerCounter>,
        Option<&Recorder>,
        Option<&MotionSensor>,
        Option<&Electronic>,
    )>,
    q_deployed: Query<
        (
            Entity,
            &Position,
            &Toggleable,
            Option<&ItemName>,
            Option<&StatusText>,
            Option<&GearKind>,
            Option<&Thermometer>,
            Option<&EMFMeter>,
            Option<&GeigerCounter>,
            Option<&Recorder>,
            Option<&MotionSensor>,
            Option<&Electronic>,
        ),
        With<DeployedGear>,
    >,
) {
    let bodycam_target =
        resolve_active_bodycam_entity(active_vp.as_deref(), feed.as_deref(), &q_tabs)
            .filter(|entity| q_players.contains(*entity))
            .map(|entity| {
                let short_name = resolve_bodycam_name(entity, feed.as_deref(), &q_players);
                (entity, short_name)
            });

    if throttle.last_bodycam_target != bodycam_target {
        throttle.force_refresh = true;
    }

    throttle.accum += time.delta_secs();
    if !throttle.force_refresh && throttle.accum < REFRESH_INTERVAL_SECS {
        return;
    }
    throttle.accum = 0.0;
    throttle.force_refresh = false;

    let Ok(container_entity) = q_container.single() else {
        return;
    };

    let elapsed_secs = time.elapsed_secs();
    let now_secs = time.elapsed_secs_f64();
    let mut belt_rows: Vec<BeltSensorRow> = Vec::new();
    if let Some((teammate_entity, _)) = &bodycam_target
        && let Ok((player_gear, _, player_pos, in_truck)) = q_players.get(*teammate_entity)
    {
        let belt_raw_rf = if in_truck {
            0.0
        } else {
            player_pos
                .and_then(|p| telemetry.rf_field.as_deref().map(|f| f.sample_to_van(p)))
                .unwrap_or(0.0)
        };
        for (slot_idx, slot_opt) in player_gear.belt.iter().enumerate() {
            let Some(item_entity) = *slot_opt else {
                continue;
            };
            let Ok((
                toggleable,
                item_name,
                status_text,
                status_accent,
                gear_kind,
                thermometer,
                emf,
                geiger,
                recorder,
                motion_sensor,
                electronic,
            )) = q_belt_items.get(item_entity)
            else {
                continue;
            };
            let tool_name = resolve_tool_name(item_name, gear_kind, recorder.is_some(), "Gear");
            let (base_reading, base_accent) = format_belt_item_reading(
                toggleable,
                thermometer,
                emf,
                geiger,
                recorder,
                motion_sensor,
                now_secs,
                electronic,
                status_text,
                status_accent,
            );
            let local_glitching = electronic.is_some_and(|e| e.glitch_timer > 0.0);
            let rf_loss = if electronic.is_some() {
                apply_rf_multipath_flutter(belt_raw_rf, elapsed_secs, item_entity.index().index())
            } else {
                0.0
            };
            let (reading, accent) = apply_rf_sensor_receipt(
                base_reading,
                base_accent,
                rf_loss,
                local_glitching,
                elapsed_secs,
                item_entity.index().index(),
            );
            belt_rows.push(BeltSensorRow {
                slot_index: slot_idx as u8,
                entity: item_entity,
                tool_name,
                reading,
                accent,
            });
        }
    }

    let deployed_total = q_deployed.iter().count();
    let mut rows: Vec<SensorRow> = q_deployed
        .iter()
        .filter(|(_, _, toggle, ..)| toggle.is_on)
        .map(
            |(
                entity,
                pos,
                _,
                item_name,
                status_text,
                gear_kind,
                thermometer,
                emf,
                geiger,
                recorder,
                motion_sensor,
                electronic,
            )| {
                let tool_name =
                    resolve_tool_name(item_name, gear_kind, recorder.is_some(), "Sensor");
                let (floor, location_label) =
                    resolve_location_label(pos, &room_topology, board_topology.as_deref());
                let (base_reading, base_accent) = if let Some(r) = recorder
                    && electronic.is_none_or(|e| e.glitch_timer <= 0.0)
                    && let Some(tracker) = telemetry.acoustic_tracker.as_deref_mut()
                {
                    let (sample, hold) = tracker.sample_with_peak_hold(
                        entity,
                        pos,
                        |a, b| {
                            let ra = room_topology.room_tiles.get(&a.to_board_position());
                            let rb = room_topology.room_tiles.get(&b.to_board_position());
                            ra.is_some() && ra == rb
                        },
                        0.0,
                        0.0,
                    );
                    let bars = format_vu_bars_5(sample.current_db);
                    if r.evp_recorded_count > 0 {
                        (
                            format!(
                                "{bars} {:.0} dB · [EVP x{}]",
                                sample.current_db, r.evp_recorded_count
                            ),
                            COLOR_EVP_CAPTURED,
                        )
                    } else {
                        let color = if hold.peak_db >= 72.0 {
                            Color::srgb(0.98, 0.76, 0.25)
                        } else {
                            colors::TRUCKUI_TEXT_COLOR
                        };
                        (
                            format!(
                                "{bars} {:.0} dB (pk {:.0} {})",
                                sample.current_db,
                                hold.peak_db,
                                hold.peak_tag.short_label()
                            ),
                            color,
                        )
                    }
                } else {
                    format_sensor_reading(
                        thermometer,
                        emf,
                        geiger,
                        recorder,
                        motion_sensor,
                        now_secs,
                        electronic,
                        status_text,
                    )
                };
                let local_glitching = electronic.is_some_and(|e| e.glitch_timer > 0.0);
                let raw_rf = if electronic.is_some() {
                    telemetry
                        .rf_field
                        .as_deref()
                        .map(|f| f.sample_to_van(pos))
                        .unwrap_or(0.0)
                } else {
                    0.0
                };
                let rf_loss =
                    apply_rf_multipath_flutter(raw_rf, elapsed_secs, entity.index().index());
                let (reading, accent) = apply_rf_sensor_receipt(
                    base_reading,
                    base_accent,
                    rf_loss,
                    local_glitching,
                    elapsed_secs,
                    entity.index().index(),
                );
                SensorRow {
                    entity,
                    floor,
                    tool_name,
                    location_label,
                    reading,
                    accent,
                    entity_index: entity.index().index(),
                }
            },
        )
        .collect();

    rows.sort_by(|a, b| {
        a.floor
            .cmp(&b.floor)
            .then_with(|| a.location_label.cmp(&b.location_label))
            .then_with(|| a.tool_name.cmp(&b.tool_name))
            .then_with(|| a.entity_index.cmp(&b.entity_index))
    });

    let identities: Vec<(String, String)> = rows
        .iter()
        .map(|r| (r.tool_name.clone(), r.location_label.clone()))
        .collect();
    if throttle.last_identities != identities {
        info!(
            "VAN_SENSORS_UI: count={} deployed_total={} items={:?}",
            identities.len(),
            deployed_total,
            identities
        );
        throttle.last_identities = identities;
    }

    let belt_snapshot: Vec<(u8, Entity, String, String, [u8; 4])> = belt_rows
        .iter()
        .map(|r| {
            (
                r.slot_index,
                r.entity,
                r.tool_name.clone(),
                r.reading.clone(),
                color_key(r.accent),
            )
        })
        .collect();
    let snapshot: Vec<(Entity, String, String, String, [u8; 4])> = rows
        .iter()
        .map(|r| {
            (
                r.entity,
                r.tool_name.clone(),
                r.location_label.clone(),
                r.reading.clone(),
                color_key(r.accent),
            )
        })
        .collect();
    let listening_entity = telemetry
        .audio_monitor
        .as_deref()
        .and_then(|m| m.target_recorder);
    if throttle.last_bodycam_target == bodycam_target
        && throttle.last_listening_entity == listening_entity
        && throttle.last_belt_rows == belt_snapshot
        && throttle.last_rows == snapshot
    {
        return;
    }
    throttle.last_bodycam_target = bodycam_target.clone();
    throttle.last_listening_entity = listening_entity;
    throttle.last_belt_rows = belt_snapshot;
    throttle.last_rows = snapshot;

    commands.entity(container_entity).despawn_children();
    commands.entity(container_entity).with_children(|list| {
        if belt_rows.is_empty() && rows.is_empty() {
            list.spawn((
                Text::new(EMPTY_SENSORS_LABEL),
                TextFont {
                    font: handles.font_chakra_light.clone(),
                    font_size: 18.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(colors::TRUCKUI_TEXT_COLOR),
            ));
            return;
        }

        if let Some((_, short_name)) = &bodycam_target
            && !belt_rows.is_empty()
        {
            spawn_section_header(list, &handles, &format!("BODYCAM — {short_name}"), 0.0);
            for row in &belt_rows {
                let highlighted = hover_state.hovered_entity == Some(row.entity);
                spawn_sensor_row(
                    list,
                    &handles,
                    row.entity,
                    format!("[{}] {}", row.slot_index + 1, row.tool_name),
                    &row.reading,
                    row.accent,
                    highlighted,
                );
            }
            if !rows.is_empty() {
                spawn_section_header(list, &handles, "FLOOR SENSORS", 4.0);
            }
        }

        let listening_entity = telemetry
            .audio_monitor
            .as_deref()
            .and_then(|m| m.target_recorder);
        for row in &rows {
            let highlighted = hover_state.hovered_entity == Some(row.entity);
            spawn_sensor_row(
                list,
                &handles,
                row.entity,
                format!("{} — {}", row.tool_name, row.location_label),
                &row.reading,
                row.accent,
                highlighted,
            );
            if q_deployed
                .get(row.entity)
                .is_ok_and(|(_, _, _, _, _, _, _, _, _, rec, _, _)| rec.is_some())
            {
                spawn_listen_button(
                    list,
                    &handles,
                    row.entity,
                    listening_entity == Some(row.entity),
                );
            }
        }
    });
}

fn sync_sensors_hover_highlight(
    mut hover_state: ResMut<MapSensorHoverHighlight>,
    mut prev_row_hovered: Local<Option<Entity>>,
    mut q_rows: Query<(
        &SensorRowEntity,
        &SensorRowAccent,
        &Interaction,
        &mut BackgroundColor,
        &mut BorderColor,
    )>,
) {
    let mut currently_hovered: Option<Entity> = None;
    for (row_ent, _, interaction, _, _) in &q_rows {
        if matches!(*interaction, Interaction::Hovered | Interaction::Pressed) {
            currently_hovered = Some(row_ent.0);
            break;
        }
    }

    if let Some(ent) = currently_hovered {
        if hover_state.hovered_entity != Some(ent) {
            hover_state.hovered_entity = Some(ent);
        }
        *prev_row_hovered = Some(ent);
    } else if let Some(prev) = *prev_row_hovered {
        if hover_state.hovered_entity == Some(prev) {
            hover_state.hovered_entity = None;
        }
        *prev_row_hovered = None;
    }

    for (row_ent, row_accent, interaction, mut bg, mut border) in &mut q_rows {
        let highlighted = hover_state.hovered_entity == Some(row_ent.0)
            || matches!(*interaction, Interaction::Hovered | Interaction::Pressed);
        let target_bg = if highlighted {
            SENSOR_ROW_BG_HIGHLIGHT
        } else {
            SENSOR_ROW_BG_NORMAL
        };
        let target_border = if highlighted {
            SENSOR_ROW_BORDER_HIGHLIGHT
        } else {
            row_accent.0
        };
        if bg.0 != target_bg {
            bg.0 = target_bg;
        }
        let expected_border = BorderColor::all(target_border);
        if *border != expected_border {
            *border = expected_border;
        }
    }
}

fn handle_sensor_listen_buttons(
    mut monitor: Option<ResMut<ActiveAudioMonitor>>,
    mut throttle: ResMut<SensorsUiThrottle>,
    rf_field: Option<Res<RfAnomalyField>>,
    active_vp: Option<Res<ActiveViewpoint>>,
    q_btns: Query<(&Interaction, &SensorListenButton), Changed<Interaction>>,
    q_recorders: Query<
        (&Position, &Toggleable, Option<&DeployedGear>),
        (With<Recorder>, With<DeployedGear>),
    >,
) {
    let Some(monitor) = monitor.as_deref_mut() else {
        return;
    };

    // Clear and reject clicks while on Camera Feed (CCTV ActiveViewpoint owns remote audio).
    if active_vp.as_deref().is_some_and(|v| v.is_remote_feed()) {
        if monitor.is_active() {
            monitor.clear();
            throttle.force_refresh = true;
        }
        return;
    }

    for (interaction, btn) in &q_btns {
        if *interaction != Interaction::Pressed {
            continue;
        }
        if monitor.target_recorder == Some(btn.0) {
            monitor.clear();
        } else if let Ok((pos, toggle, deployed)) = q_recorders.get(btn.0)
            && toggle.is_on
        {
            monitor.target_recorder = Some(btn.0);
            monitor.position = *pos;
            monitor.direction = deployed
                .map(|d| d.direction)
                .unwrap_or_else(unspatial_core::direction::Direction::new_right);
            monitor.rf_loss = rf_field
                .as_deref()
                .map(|f| f.sample_to_van(pos))
                .unwrap_or(0.0);
        }
        throttle.force_refresh = true;
    }

    // Keep pose/RF synced or auto-clear if recorder was turned off or picked up.
    if let Some(target) = monitor.target_recorder {
        if let Ok((pos, toggle, deployed)) = q_recorders.get(target)
            && toggle.is_on
        {
            monitor.position = *pos;
            if let Some(d) = deployed {
                monitor.direction = d.direction;
            }
            monitor.rf_loss = rf_field
                .as_deref()
                .map(|f| f.sample_to_van(pos))
                .unwrap_or(0.0);
        } else {
            monitor.clear();
            throttle.force_refresh = true;
        }
    }
}

fn clear_audio_monitor_on_truck_exit(mut monitor: Option<ResMut<ActiveAudioMonitor>>) {
    if let Some(m) = monitor.as_deref_mut() {
        m.clear();
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<SensorsUiThrottle>()
        .add_systems(OnEnter(InGameUiState::Truck), reset_sensors_throttle)
        .add_systems(
            OnExit(InGameUiState::Truck),
            clear_audio_monitor_on_truck_exit,
        )
        .add_systems(
            Update,
            (
                handle_sensor_listen_buttons,
                update_sensors_ui,
                sync_sensors_hover_highlight,
            )
                .chain()
                .after(crate::feed_selector::refresh_camera_feed_sources)
                .run_if(in_state(InGameUiState::Truck))
                .run_if(in_state(SimulationState::Ready)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorder_formats_evp_captured_clearly() {
        let rec = Recorder {
            evp_recorded_count: 2,
            ..Default::default()
        };
        let (text, color) =
            format_sensor_reading(None, None, None, Some(&rec), None, 0.0, None, None);
        assert_eq!(text, "EVP CAPTURED (x2)");
        assert_eq!(color, COLOR_EVP_CAPTURED);
    }

    #[test]
    fn motion_sensor_formats_tripped_armed_and_emi_states() {
        let mut ms = MotionSensor::default();
        let (clear_text, _) =
            format_sensor_reading(None, None, None, None, Some(&ms), 10.0, None, None);
        assert_eq!(clear_text, "ARMED — CLEAR");

        ms.secs_since_trip = Some(2.0);
        let (trip_text, trip_color) =
            format_sensor_reading(None, None, None, None, Some(&ms), 10.0, None, None);
        assert_eq!(trip_text, "MOTION! (2s ago)");
        assert_eq!(trip_color, COLOR_MOTION_TRIP);

        ms.secs_since_trip = Some(12.0);
        let (old_text, _) =
            format_sensor_reading(None, None, None, None, Some(&ms), 20.0, None, None);
        assert_eq!(old_text, "ARMED (last 12s)");

        let emi = Electronic {
            glitch_timer: 0.4,
            ..Default::default()
        };
        let (emi_text, _) =
            format_sensor_reading(None, None, None, None, Some(&ms), 10.0, Some(&emi), None);
        assert_eq!(emi_text, "BEAM ERR / EMI");
    }

    #[test]
    fn hover_sync_reflects_map_and_row_without_clobbering() {
        let mut app = App::new();
        app.init_resource::<MapSensorHoverHighlight>();
        app.add_systems(Update, sync_sensors_hover_highlight);

        let sensor_a = app.world_mut().spawn_empty().id();
        let sensor_b = app.world_mut().spawn_empty().id();

        let row_a = app
            .world_mut()
            .spawn((
                SensorRowEntity(sensor_a),
                SensorRowAccent(COLOR_EMF5),
                Interaction::None,
                BackgroundColor(SENSOR_ROW_BG_NORMAL),
                BorderColor::all(COLOR_EMF5),
            ))
            .id();
        let row_b = app
            .world_mut()
            .spawn((
                SensorRowEntity(sensor_b),
                SensorRowAccent(COLOR_FREEZING),
                Interaction::None,
                BackgroundColor(SENSOR_ROW_BG_NORMAL),
                BorderColor::all(COLOR_FREEZING),
            ))
            .id();

        // 1. Hovering from Location Map highlights row_b without row_a clobbering it.
        app.world_mut()
            .resource_mut::<MapSensorHoverHighlight>()
            .hovered_entity = Some(sensor_b);
        app.update();
        assert_eq!(
            app.world().get::<BackgroundColor>(row_b).unwrap().0,
            SENSOR_ROW_BG_HIGHLIGHT
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(row_a).unwrap().0,
            SENSOR_ROW_BG_NORMAL
        );

        // 2. Hovering row_a updates shared MapSensorHoverHighlight to sensor_a.
        *app.world_mut().get_mut::<Interaction>(row_a).unwrap() = Interaction::Hovered;
        app.update();
        assert_eq!(
            app.world()
                .resource::<MapSensorHoverHighlight>()
                .hovered_entity,
            Some(sensor_a)
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(row_a).unwrap().0,
            SENSOR_ROW_BG_HIGHLIGHT
        );

        // 3. Leaving row_a clears MapSensorHoverHighlight when it still owns the hover.
        *app.world_mut().get_mut::<Interaction>(row_a).unwrap() = Interaction::None;
        app.update();
        assert_eq!(
            app.world()
                .resource::<MapSensorHoverHighlight>()
                .hovered_entity,
            None
        );
    }

    #[test]
    fn replaced_sensor_with_identical_reading_rebinds_row_entity() {
        use std::time::Duration;

        let mut app = App::new();
        app.init_resource::<Time>();
        app.insert_resource(TruckUiAssets {
            font_londrina_light: Handle::default(),
            font_chakra_light: Handle::default(),
            font_titillium_regular: Handle::default(),
            font_titillium_semibold: Handle::default(),
            font_victor_semibold: Handle::default(),
        });
        app.init_resource::<MapSensorHoverHighlight>();
        app.init_resource::<RoomTopology>();
        app.insert_resource(SensorsUiThrottle {
            accum: REFRESH_INTERVAL_SECS,
            force_refresh: true,
            ..default()
        });
        app.add_systems(Update, update_sensors_ui);

        app.world_mut().spawn(SensorsListContainer);

        let sensor_a = app
            .world_mut()
            .spawn((
                DeployedGear {
                    direction: unspatial_core::direction::Direction::new_right(),
                },
                Position::new_i64(2, 3, 0),
                Toggleable { is_on: true },
                ItemName::new("EMF Meter"),
                EMFMeter::default(),
            ))
            .id();

        app.update();
        let bound_a: Vec<Entity> = app
            .world_mut()
            .query::<&SensorRowEntity>()
            .iter(app.world())
            .map(|r| r.0)
            .collect();
        assert_eq!(bound_a, vec![sensor_a]);

        // Replace sensor_a with sensor_b having identical tool name, location, reading, and accent.
        app.world_mut().despawn(sensor_a);
        let sensor_b = app
            .world_mut()
            .spawn((
                DeployedGear {
                    direction: unspatial_core::direction::Direction::new_right(),
                },
                Position::new_i64(2, 3, 0),
                Toggleable { is_on: true },
                ItemName::new("EMF Meter"),
                EMFMeter::default(),
            ))
            .id();

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(REFRESH_INTERVAL_SECS + 0.05));
        app.update();

        let bound_b: Vec<Entity> = app
            .world_mut()
            .query::<&SensorRowEntity>()
            .iter(app.world())
            .map(|r| r.0)
            .collect();
        assert_eq!(bound_b, vec![sensor_b]);
    }

    fn setup_sensors_test_app() -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.insert_resource(TruckUiAssets {
            font_londrina_light: Handle::default(),
            font_chakra_light: Handle::default(),
            font_titillium_regular: Handle::default(),
            font_titillium_semibold: Handle::default(),
            font_victor_semibold: Handle::default(),
        });
        app.init_resource::<MapSensorHoverHighlight>();
        app.init_resource::<RoomTopology>();
        app.init_resource::<ActiveViewpoint>();
        app.init_resource::<SelectedCameraFeed>();
        app.insert_resource(SensorsUiThrottle {
            accum: REFRESH_INTERVAL_SECS,
            force_refresh: true,
            ..default()
        });
        app.add_systems(Update, update_sensors_ui);
        let container = app.world_mut().spawn(SensorsListContainer).id();
        (app, container)
    }

    fn collect_sensor_panel_snapshot(
        world: &World,
        container: Entity,
    ) -> (Vec<String>, Vec<Entity>) {
        let mut texts = Vec::new();
        let mut row_entities = Vec::new();
        let Some(children) = world.get::<Children>(container) else {
            return (texts, row_entities);
        };
        for child in children.iter() {
            if let Some(txt) = world.get::<Text>(child) {
                texts.push(txt.0.clone());
            }
            if let Some(row_ent) = world.get::<SensorRowEntity>(child) {
                row_entities.push(row_ent.0);
                if let Some(row_children) = world.get::<Children>(child) {
                    for rc in row_children.iter() {
                        if let Some(txt) = world.get::<Text>(rc) {
                            texts.push(txt.0.clone());
                        }
                    }
                }
            }
        }
        (texts, row_entities)
    }

    fn make_bodycam_entry(
        entity: Entity,
        short_name: &str,
        sort_id: u64,
    ) -> crate::feed_selector::CameraFeedEntry {
        crate::feed_selector::CameraFeedEntry {
            entity,
            kind: RemoteFeedKind::Bodycam,
            label: format!("BODYCAM — {short_name} (F0)"),
            short_name: short_name.to_string(),
            position: Position::new_i64(0, 0, 0),
            floor_z: 0,
            tmx_floor: 0,
            room_name: "Hallway".to_string(),
            is_nv_on: false,
            in_truck: false,
            sort_id,
        }
    }

    #[test]
    fn bodycam_shows_only_four_belt_items_above_floor_sensors_excluding_backpack_and_overflow() {
        use ungear_core::components::playergear::ActiveHandSlot;

        let (mut app, container) = setup_sensors_test_app();

        let belt_0 = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("Thermometer"),
                Thermometer {
                    temp: 269.95, // -3.2 C
                    ..default()
                },
            ))
            .id();
        let belt_1 = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("EMF Meter"),
                EMFMeter {
                    emf: 21.4,
                    emf_level: EMFLevel::EMF5,
                    ..default()
                },
            ))
            .id();
        let belt_2 = app
            .world_mut()
            .spawn((
                Toggleable { is_on: false },
                ItemName::new("Geiger Counter"),
                GeigerCounter {
                    sound_display: 650.0,
                    ..default()
                },
            ))
            .id();
        let belt_3 = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("Flashlight"),
                StatusText("Flashlight: ON\nBattery: 88%".to_string()),
            ))
            .id();
        let backpack_item = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("Recorder"),
                Recorder {
                    evp_recorded_count: 3,
                    ..default()
                },
            ))
            .id();
        let overflow_item = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("Spirit Box"),
                StatusText("Spirit Box: ON\nScanning..".to_string()),
            ))
            .id();

        let mut gear = PlayerGear {
            belt: [Some(belt_0), Some(belt_1), Some(belt_2), Some(belt_3)],
            active_slot: Some(ActiveHandSlot::Overflow(overflow_item)),
            ..default()
        };
        gear.backpack[0] = Some(backpack_item);
        gear.sync_legacy_mirrors();

        let teammate = app.world_mut().spawn(gear).id();

        let floor_sensor = app
            .world_mut()
            .spawn((
                DeployedGear {
                    direction: unspatial_core::direction::Direction::new_right(),
                },
                Position::new_i64(2, 3, 0),
                Toggleable { is_on: true },
                ItemName::new("Geiger Counter"),
                GeigerCounter {
                    sound_display: 520.0,
                    ..default()
                },
            ))
            .id();

        app.world_mut().spawn(TruckTab {
            tabname: "Camera Feed".to_string(),
            state: TabState::Selected,
            contents: TabContents::CameraFeed,
        });

        {
            let mut feed = app.world_mut().resource_mut::<SelectedCameraFeed>();
            feed.sources.push(make_bodycam_entry(teammate, "Alice", 1));
            feed.selected_entity = Some(teammate);
        }
        app.world_mut()
            .resource_mut::<ActiveViewpoint>()
            .set_target(
                ViewMode::RemoteFeed {
                    entity: teammate,
                    kind: RemoteFeedKind::Bodycam,
                },
                Some(teammate),
                Position::new_i64(0, 0, 0),
                unspatial_core::direction::Direction::zero(),
            );

        app.update();

        let (texts, row_entities) = collect_sensor_panel_snapshot(app.world(), container);
        assert_eq!(
            row_entities,
            vec![belt_0, belt_1, belt_2, belt_3, floor_sensor]
        );
        assert!(!row_entities.contains(&backpack_item));
        assert!(!row_entities.contains(&overflow_item));
        assert_eq!(texts[0], "BODYCAM — Alice");
        assert_eq!(texts[1], "[1] Thermometer");
        assert_eq!(texts[2], "-3.2°C");
        assert_eq!(texts[3], "[2] EMF Meter");
        assert_eq!(texts[4], "EMF 5 (21.4mG)");
        assert_eq!(texts[5], "[3] Geiger Counter");
        assert_eq!(texts[6], "OFF");
        assert_eq!(texts[7], "[4] Flashlight");
        assert_eq!(texts[8], "Battery: 88%");
        assert_eq!(texts[9], "FLOOR SENSORS");
        assert_eq!(texts[10], "Geiger Counter — Exterior");
        assert_eq!(texts[11], "520 CPM");
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("EVP") || t.contains("Spirit Box"))
        );
    }

    #[test]
    fn videocam_or_non_camerafeed_tab_shows_only_deployed_floor_sensors() {
        use std::time::Duration;

        let (mut app, container) = setup_sensors_test_app();

        let belt_0 = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("EMF Meter"),
                EMFMeter::default(),
            ))
            .id();
        let teammate = app
            .world_mut()
            .spawn(PlayerGear {
                belt: [Some(belt_0), None, None, None],
                ..default()
            })
            .id();
        let videocam = app
            .world_mut()
            .spawn((
                DeployedGear {
                    direction: unspatial_core::direction::Direction::new_right(),
                },
                Position::new_i64(5, 5, 0),
                Toggleable { is_on: false },
                GearKind::Videocam,
            ))
            .id();
        let floor_sensor = app
            .world_mut()
            .spawn((
                DeployedGear {
                    direction: unspatial_core::direction::Direction::new_right(),
                },
                Position::new_i64(2, 3, 0),
                Toggleable { is_on: true },
                ItemName::new("EMF Meter"),
                EMFMeter::default(),
            ))
            .id();

        let cam_tab = app
            .world_mut()
            .spawn(TruckTab {
                tabname: "Camera Feed".to_string(),
                state: TabState::Selected,
                contents: TabContents::CameraFeed,
            })
            .id();
        let map_tab = app
            .world_mut()
            .spawn(TruckTab {
                tabname: "Location Map".to_string(),
                state: TabState::Default,
                contents: TabContents::LocationMap,
            })
            .id();

        // 1. Videocam selected on Camera Feed tab -> only floor sensor shown.
        {
            let mut feed = app.world_mut().resource_mut::<SelectedCameraFeed>();
            feed.sources.push(crate::feed_selector::CameraFeedEntry {
                entity: videocam,
                kind: RemoteFeedKind::Videocam,
                label: "CAM 01 — Exterior (F0)".to_string(),
                short_name: "CAM 01".to_string(),
                position: Position::new_i64(5, 5, 0),
                floor_z: 0,
                tmx_floor: 0,
                room_name: "Exterior".to_string(),
                is_nv_on: true,
                in_truck: false,
                sort_id: 1,
            });
            feed.sources.push(make_bodycam_entry(teammate, "Bob", 2));
            feed.selected_entity = Some(videocam);
        }
        app.world_mut()
            .resource_mut::<ActiveViewpoint>()
            .set_target(
                ViewMode::RemoteFeed {
                    entity: videocam,
                    kind: RemoteFeedKind::Videocam,
                },
                Some(videocam),
                Position::new_i64(5, 5, 0),
                unspatial_core::direction::Direction::new_right(),
            );

        app.update();
        let (texts, row_entities) = collect_sensor_panel_snapshot(app.world(), container);
        assert_eq!(row_entities, vec![floor_sensor]);
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("BODYCAM") || t.contains("FLOOR SENSORS"))
        );

        // 2. Switch to Bodycam while Camera Feed tab is active -> belt appears immediately.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.01));
        app.world_mut()
            .resource_mut::<SelectedCameraFeed>()
            .selected_entity = Some(teammate);
        app.world_mut()
            .resource_mut::<ActiveViewpoint>()
            .set_target(
                ViewMode::RemoteFeed {
                    entity: teammate,
                    kind: RemoteFeedKind::Bodycam,
                },
                Some(teammate),
                Position::new_i64(0, 0, 0),
                unspatial_core::direction::Direction::zero(),
            );

        app.update();
        let (_, row_entities) = collect_sensor_panel_snapshot(app.world(), container);
        assert_eq!(row_entities, vec![belt_0, floor_sensor]);

        // 3. Location Map tab shares the feed selector bar -> belt rows stay visible.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.01));
        app.world_mut().get_mut::<TruckTab>(cam_tab).unwrap().state = TabState::Default;
        app.world_mut().get_mut::<TruckTab>(map_tab).unwrap().state = TabState::Selected;

        app.update();
        let (_, row_entities) = collect_sensor_panel_snapshot(app.world(), container);
        assert_eq!(row_entities, vec![belt_0, floor_sensor]);

        // 4. Leave Camera Feed / Location Map (e.g. Loadout) -> belt rows vanish immediately.
        let loadout_tab = app
            .world_mut()
            .spawn(TruckTab {
                tabname: "Loadout".to_string(),
                state: TabState::Selected,
                contents: TabContents::Loadout,
            })
            .id();
        app.world_mut().get_mut::<TruckTab>(map_tab).unwrap().state = TabState::Default;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.01));
        let _ = loadout_tab;

        app.update();
        let (texts, row_entities) = collect_sensor_panel_snapshot(app.world(), container);
        assert_eq!(row_entities, vec![floor_sensor]);
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("BODYCAM") || t.contains("FLOOR SENSORS"))
        );
    }

    #[test]
    fn switching_teammate_bodycams_refreshes_immediately_without_stale_rows() {
        use std::time::Duration;

        let (mut app, container) = setup_sensors_test_app();

        let a_belt_0 = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("Thermometer"),
                Thermometer {
                    temp: 283.15, // 10.0 C
                    ..default()
                },
            ))
            .id();
        let teammate_a = app
            .world_mut()
            .spawn(PlayerGear {
                belt: [Some(a_belt_0), None, None, None],
                ..default()
            })
            .id();

        let b_belt_0 = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("Thermometer"),
                Thermometer {
                    temp: 283.15, // identical 10.0 C reading to ensure entity cache key triggers!
                    ..default()
                },
            ))
            .id();
        let teammate_b = app
            .world_mut()
            .spawn(PlayerGear {
                belt: [Some(b_belt_0), None, None, None],
                ..default()
            })
            .id();

        app.world_mut().spawn(TruckTab {
            tabname: "Camera Feed".to_string(),
            state: TabState::Selected,
            contents: TabContents::CameraFeed,
        });

        {
            let mut feed = app.world_mut().resource_mut::<SelectedCameraFeed>();
            feed.sources
                .push(make_bodycam_entry(teammate_a, "Alice", 1));
            feed.sources.push(make_bodycam_entry(teammate_b, "Bob", 2));
            feed.selected_entity = Some(teammate_a);
        }
        app.world_mut()
            .resource_mut::<ActiveViewpoint>()
            .set_target(
                ViewMode::RemoteFeed {
                    entity: teammate_a,
                    kind: RemoteFeedKind::Bodycam,
                },
                Some(teammate_a),
                Position::new_i64(0, 0, 0),
                unspatial_core::direction::Direction::zero(),
            );

        app.update();
        let (texts_a, rows_a) = collect_sensor_panel_snapshot(app.world(), container);
        assert_eq!(rows_a, vec![a_belt_0]);
        assert_eq!(texts_a[0], "BODYCAM — Alice");

        // Switch immediately to Teammate B within 0.01s (< REFRESH_INTERVAL_SECS).
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.01));
        app.world_mut()
            .resource_mut::<SelectedCameraFeed>()
            .selected_entity = Some(teammate_b);
        app.world_mut()
            .resource_mut::<ActiveViewpoint>()
            .set_target(
                ViewMode::RemoteFeed {
                    entity: teammate_b,
                    kind: RemoteFeedKind::Bodycam,
                },
                Some(teammate_b),
                Position::new_i64(0, 0, 0),
                unspatial_core::direction::Direction::zero(),
            );

        app.update();
        let (texts_b, rows_b) = collect_sensor_panel_snapshot(app.world(), container);
        assert_eq!(rows_b, vec![b_belt_0]);
        assert_eq!(texts_b[0], "BODYCAM — Bob");
        assert!(!texts_b.iter().any(|t| t.contains("Alice")));

        // Switch immediately back to Teammate A within 0.01s.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(0.01));
        app.world_mut()
            .resource_mut::<SelectedCameraFeed>()
            .selected_entity = Some(teammate_a);
        app.world_mut()
            .resource_mut::<ActiveViewpoint>()
            .set_target(
                ViewMode::RemoteFeed {
                    entity: teammate_a,
                    kind: RemoteFeedKind::Bodycam,
                },
                Some(teammate_a),
                Position::new_i64(0, 0, 0),
                unspatial_core::direction::Direction::zero(),
            );

        app.update();
        let (texts_a2, rows_a2) = collect_sensor_panel_snapshot(app.world(), container);
        assert_eq!(rows_a2, vec![a_belt_0]);
        assert_eq!(texts_a2[0], "BODYCAM — Alice");
        assert!(!texts_a2.iter().any(|t| t.contains("Bob")));
    }

    #[test]
    fn empty_feed_sources_and_disconnected_or_spectating_players_are_filtered() {
        use std::time::Duration;

        let (mut app, container) = setup_sensors_test_app();
        app.add_systems(
            Update,
            crate::feed_selector::refresh_camera_feed_sources.before(update_sensors_ui),
        );

        let belt_spec = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("Thermometer"),
                Thermometer::default(),
            ))
            .id();
        let belt_disc = app
            .world_mut()
            .spawn((
                Toggleable { is_on: true },
                ItemName::new("EMF Meter"),
                EMFMeter::default(),
            ))
            .id();

        let spectating_player = app
            .world_mut()
            .spawn((
                PlayerSprite {
                    id: uuid::Uuid::from_u128(1),
                    ..default()
                },
                Position::new_i64(1, 1, 0),
                PlayerGear {
                    belt: [Some(belt_spec), None, None, None],
                    ..default()
                },
                PlayerSpectating,
            ))
            .id();
        let disconnected_player = app
            .world_mut()
            .spawn((
                PlayerSprite {
                    id: uuid::Uuid::from_u128(2),
                    ..default()
                },
                Position::new_i64(2, 2, 0),
                PlayerGear {
                    belt: [Some(belt_disc), None, None, None],
                    ..default()
                },
                PlayerDisconnected,
            ))
            .id();

        app.world_mut().spawn(TruckTab {
            tabname: "Camera Feed".to_string(),
            state: TabState::Selected,
            contents: TabContents::CameraFeed,
        });

        // Stale ActiveViewpoint pointing at disconnected_player while feed.sources is empty.
        app.world_mut()
            .resource_mut::<ActiveViewpoint>()
            .set_target(
                ViewMode::RemoteFeed {
                    entity: disconnected_player,
                    kind: RemoteFeedKind::Bodycam,
                },
                Some(disconnected_player),
                Position::new_i64(2, 2, 0),
                unspatial_core::direction::Direction::zero(),
            );

        app.update();
        assert!(
            app.world()
                .resource::<SelectedCameraFeed>()
                .sources
                .is_empty(),
            "spectating and disconnected players must be excluded from SelectedCameraFeed"
        );
        let (texts, rows) = collect_sensor_panel_snapshot(app.world(), container);
        assert!(rows.is_empty());
        assert!(!texts.iter().any(|t| t.contains("BODYCAM")));

        // Even if SelectedCameraFeed manually contains spectating/disconnected entries,
        // sensors.rs excludes both from bodycam_target.
        {
            let mut feed = app.world_mut().resource_mut::<SelectedCameraFeed>();
            feed.sources
                .push(make_bodycam_entry(spectating_player, "Spec", 1));
            feed.selected_entity = Some(spectating_player);
        }
        // Directly verify resolve_active_bodycam_entity doesn't fall through when feed.sources is empty.
        use bevy::ecs::system::RunSystemOnce;
        let stale_vp = app.world().resource::<ActiveViewpoint>().clone();
        let mut tab_world = World::new();
        tab_world.spawn(TruckTab {
            tabname: "Camera Feed".to_string(),
            state: TabState::Selected,
            contents: TabContents::CameraFeed,
        });
        let resolved = tab_world
            .run_system_once(move |q_tabs: Query<&TruckTab>| {
                let empty_feed = SelectedCameraFeed::default();
                resolve_active_bodycam_entity(Some(&stale_vp), Some(&empty_feed), &q_tabs)
            })
            .unwrap();
        assert_eq!(resolved, None);

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(REFRESH_INTERVAL_SECS + 0.05));
        app.update();
        let (texts_after, rows_after) = collect_sensor_panel_snapshot(app.world(), container);
        assert!(rows_after.is_empty());
        assert!(!texts_after.iter().any(|t| t.contains("BODYCAM")));
    }

    #[test]
    fn rf_sensor_receipt_tags_amber_and_redacts_at_peak_without_masking_local_emi() {
        let normal = colors::TRUCKUI_TEXT_COLOR;

        // Below 0.30: untouched.
        let (r_low, c_low) =
            apply_rf_sensor_receipt("14.2°C".to_string(), normal, 0.25, false, 1.0, 7);
        assert_eq!(r_low, "14.2°C");
        assert_eq!(c_low, normal);

        // At 0.45: appends [~RF~] and tints radio-amber, no redaction yet.
        let (r_mid, c_mid) =
            apply_rf_sensor_receipt("14.2°C".to_string(), normal, 0.45, false, 1.0, 7);
        assert_eq!(r_mid, "14.2°C [~RF~]");
        assert_eq!(c_mid, COLOR_RF_STATIC);

        // At 0.85: redacts 1–2 chars with '~' and appends [~RF~].
        let (r_high, c_high) =
            apply_rf_sensor_receipt("14.2°C".to_string(), normal, 0.85, false, 1.0, 7);
        assert!(r_high.ends_with(" [~RF~]"), "got {r_high}");
        assert!(r_high.starts_with(|_| true) && r_high.matches('~').count() >= 3); // 2 in [~RF~] + >=1 redacted
        assert_eq!(c_high, COLOR_RF_STATIC);

        // Local EMI active (glitch_timer > 0.0): RF receipt does not override local EMI fault.
        let (r_emi, c_emi) =
            apply_rf_sensor_receipt("EMI FAULT".to_string(), normal, 0.90, true, 1.0, 7);
        assert_eq!(r_emi, "EMI FAULT");
        assert_eq!(c_emi, normal);
    }

    #[test]
    fn sensors_ui_refreshes_when_listening_entity_changes_with_identical_readings() {
        let (mut app, _container) = setup_sensors_test_app();
        app.init_resource::<ActiveAudioMonitor>();

        let rec = app
            .world_mut()
            .spawn((
                DeployedGear {
                    direction: unspatial_core::direction::Direction::new_right(),
                },
                Position::new_i64(2, 2, 0),
                Toggleable { is_on: true },
                GearKind::Recorder,
                Recorder::default(),
            ))
            .id();

        app.world_mut()
            .resource_mut::<SensorsUiThrottle>()
            .force_refresh = true;
        app.update();

        let btn_texts = |world: &mut World| -> Vec<String> {
            let mut q_b = world.query_filtered::<&Children, With<SensorListenButton>>();
            q_b.iter(world)
                .flat_map(|c| c.iter())
                .filter_map(|child| world.get::<Text>(child).map(|t| t.0.clone()))
                .collect()
        };
        let texts_before = btn_texts(app.world_mut());
        assert!(
            texts_before.iter().any(|t| t.contains("[ Listen ]")),
            "expected [ Listen ] initially, got {texts_before:?}"
        );

        // Toggle ActiveAudioMonitor to listen to `rec` with identical readings and force_refresh.
        app.world_mut()
            .resource_mut::<ActiveAudioMonitor>()
            .target_recorder = Some(rec);
        app.world_mut()
            .resource_mut::<SensorsUiThrottle>()
            .force_refresh = true;
        app.update();

        let texts_after = btn_texts(app.world_mut());
        assert!(
            texts_after.iter().any(|t| t.contains("[* Listening]")),
            "expected [* Listening] after toggle even with identical readings, got {texts_after:?}"
        );
    }
}
