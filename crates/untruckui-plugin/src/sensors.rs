use crate::assets::TruckUiAssets;
use crate::colors;
use bevy::prelude::*;
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uncommon_app_core::utils::temperature::kelvin_to_celsius;
use ungear_core::components::core::{Electronic, ItemName, StatusText};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::emfmeter::{EMFLevel, EMFMeter};
use ungearitems_core::components::geigercounter::GeigerCounter;
use ungearitems_core::components::recorder::Recorder;
use ungearitems_core::components::thermometer::Thermometer;
use uninput_core::states::InGameUiState;
use uninteraction_core::interaction::Toggleable;
use unmission_core::types::SimulationState;
use unspatial_core::position::Position;

const TEXT_MARGIN: UiRect = UiRect::percent(2.0 * UI_SCALE, 0.0, 0.0, 0.0);
const REFRESH_INTERVAL_SECS: f32 = 0.25;
const EMPTY_SENSORS_LABEL: &str = "No active sensors deployed";

// Spec 01 permanent threshold accent colors.
const COLOR_FREEZING: Color = Color::srgb(0.45, 0.85, 1.0);
const COLOR_EMF5: Color = Color::srgb(1.0, 0.58, 0.15);
const COLOR_GEIGER_HIGH: Color = Color::srgb(1.0, 0.82, 0.20);
const COLOR_EVP_CAPTURED: Color = Color::srgb(0.35, 0.95, 0.50);

#[derive(Component, Debug)]
pub(crate) struct SensorsListContainer;

#[derive(Resource, Debug, Default)]
struct SensorsUiThrottle {
    accum: f32,
    force_refresh: bool,
    last_rows: Vec<(String, String, String, [u8; 4])>,
    last_identities: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
struct SensorRow {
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
        let joined = std::iter::once(rest).chain(lines).collect::<Vec<_>>().join(" ");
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
    (compact_status_fallback(status_text), normal)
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
            flex_grow: 1.0,
            overflow: Overflow::clip_y(),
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
    throttle.last_rows.clear();
    throttle.last_identities.clear();
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn update_sensors_ui(
    mut commands: Commands,
    time: Res<Time>,
    handles: Res<TruckUiAssets>,
    room_topology: Res<RoomTopology>,
    board_topology: Option<Res<BoardTopology>>,
    mut throttle: ResMut<SensorsUiThrottle>,
    q_container: Query<Entity, With<SensorsListContainer>>,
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
            Option<&Electronic>,
        ),
        With<DeployedGear>,
    >,
) {
    throttle.accum += time.delta_secs();
    if !throttle.force_refresh && throttle.accum < REFRESH_INTERVAL_SECS {
        return;
    }
    throttle.accum = 0.0;
    throttle.force_refresh = false;

    let Ok(container_entity) = q_container.single() else {
        return;
    };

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
                electronic,
            )| {
                let tool_name = if recorder.is_some() || gear_kind == Some(&GearKind::Recorder) {
                    "EVP Recorder".to_string()
                } else {
                    item_name
                        .map(|n| n.0.clone())
                        .filter(|s| !s.is_empty())
                        .or_else(|| gear_kind.map(|k| format!("{k:?}")))
                        .unwrap_or_else(|| "Sensor".to_string())
                };
                let (floor, location_label) =
                    resolve_location_label(pos, &room_topology, board_topology.as_deref());
                let (reading, accent) = format_sensor_reading(
                    thermometer,
                    emf,
                    geiger,
                    recorder,
                    electronic,
                    status_text,
                );
                SensorRow {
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

    let snapshot: Vec<(String, String, String, [u8; 4])> = rows
        .iter()
        .map(|r| {
            (
                r.tool_name.clone(),
                r.location_label.clone(),
                r.reading.clone(),
                color_key(r.accent),
            )
        })
        .collect();
    if throttle.last_rows == snapshot {
        return;
    }
    throttle.last_rows = snapshot;

    commands.entity(container_entity).despawn_children();
    commands.entity(container_entity).with_children(|list| {
        if rows.is_empty() {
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

        for row in &rows {
            list.spawn((
                Node {
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::axes(Val::Px(4.0 * UI_SCALE), Val::Px(2.0 * UI_SCALE)),
                    border: UiRect::left(Val::Px(3.0 * UI_SCALE)),
                    ..default()
                },
                BorderColor::all(row.accent),
                BackgroundColor(Color::srgba(0.05, 0.07, 0.09, 0.55)),
            ))
            .with_children(|item| {
                item.spawn((
                    Text::new(format!("{} — {}", row.tool_name, row.location_label)),
                    TextFont {
                        font: handles.font_chakra_light.clone(),
                        font_size: 15.0 * FONT_SCALE,
                        ..default()
                    },
                    TextColor(colors::TRUCKUI_ACCENT3_COLOR),
                ));
                item.spawn((
                    Text::new(&row.reading),
                    TextFont {
                        font: handles.font_chakra_light.clone(),
                        font_size: 16.0 * FONT_SCALE,
                        ..default()
                    },
                    TextColor(row.accent),
                ));
            });
        }
    });
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<SensorsUiThrottle>()
        .add_systems(OnEnter(InGameUiState::Truck), reset_sensors_throttle)
        .add_systems(
            Update,
            update_sensors_ui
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
        let (text, color) = format_sensor_reading(None, None, None, Some(&rec), None, None);
        assert_eq!(text, "EVP CAPTURED (x2)");
        assert_eq!(color, COLOR_EVP_CAPTURED);
    }
}
