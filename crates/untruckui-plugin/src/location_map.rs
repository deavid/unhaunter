//! Part A: Truck `Location Map` tab.
//!
//! Renders a static, zero-spoiler architectural floorplan per TMX floor (`BoardTopology`,
//! `BoardCollisionField`, `RoomTopology`, `VanEntryPoint`, and static `Behavior` flags only —
//! never reading live door/breaker states or ghost positions) overlaid with live player transponders,
//! clustered deployed-gear pins, directional `Videocam` FOV cones, bidirectional `Sensors` hover
//! cross-highlighting, EMI transponder jank, and synchronized `1/N` feed picking.

use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::ui::ComputedNode;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use unbehavior_core::behavior::Behavior;
use unboard_core::components::spawning::VanEntryPoint;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uncommon_app_core::utils::temperature::kelvin_to_celsius;
use uncommon_states_core::UIContextState;
use ungear_core::components::core::{Electronic, ItemName};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::emfmeter::{EMFLevel, EMFMeter};
use ungearitems_core::components::geigercounter::GeigerCounter;
use ungearitems_core::components::motionsensor::MotionSensor;
use ungearitems_core::components::recorder::Recorder;
use ungearitems_core::components::thermometer::Thermometer;
use unghost_core::resources::haunt_state::HauntState;
use uninput_core::states::InGameUiState;
use uninteraction_core::interaction::Toggleable;
use unmission_core::types::SimulationState;
use unplayer_core::colors::player_color;
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};
use unreplicon_core::components::LobbyInfo;
use unreplicon_core::identity::generate_deterministic_name;
use unspatial_core::direction::Direction;
use unspatial_core::orientation::Orientation;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use untruck_core::types::tab::TabContents;

use crate::assets::TruckUiAssets;
use crate::colors;
use crate::feed_selector::{
    MapSensorHoverHighlight, PendingTruckTabSwitch, SelectedCameraFeed, format_tmx_floor_short,
    spawn_feed_switcher_controls,
};
use crate::sensors::{COLOR_EMF5, COLOR_EVP_CAPTURED, COLOR_FREEZING, COLOR_GEIGER_HIGH};

pub(crate) const TILE_PX: u32 = 14;
const MAX_TEX_DIM_PX: u32 = 1400;
const BBOX_MARGIN_TILES: i64 = 2;
const CLUSTER_RADIUS_TILES: f32 = 1.5;
const DOUBLE_CLICK_WINDOW_SECS: f64 = 0.45;
pub(crate) const EMI_STUTTER_PERIOD_SECS: f32 = 1.0 / 1.5;
pub(crate) const EMI_MAX_JITTER_TILES: f32 = 0.6;

// Surveillance schematic RGBA palette (*Aliens* APC / *El Orfanato* dark slate-teal).
const RGBA_BG: [u8; 4] = [10, 17, 24, 255]; // #0a1118
const RGBA_GRID_MINOR: [u8; 4] = [15, 26, 36, 255]; // #0f1a24
const RGBA_GRID_MAJOR: [u8; 4] = [20, 35, 48, 255]; // #142330
const RGBA_ROOM_FILL: [u8; 4] = [17, 29, 39, 255]; // #111d27
const RGBA_WALL_CORE: [u8; 4] = [13, 24, 34, 255]; // #0d1822
const RGBA_WALL_STROKE: [u8; 4] = [62, 143, 176, 255]; // #3e8fb0
const RGBA_DOOR_JAMB: [u8; 4] = [98, 182, 214, 255]; // #62b6d6
const RGBA_STAIR_DARK: [u8; 4] = [37, 79, 99, 255]; // #254f63
const RGBA_STAIR_LIGHT: [u8; 4] = [85, 168, 200, 255]; // #55a8c8
const RGBA_BREAKER: [u8; 4] = [138, 168, 184, 255]; // #8aa8b8
const RGBA_VAN_BORDER: [u8; 4] = [201, 138, 50, 255]; // #c98a32
const RGBA_VAN_ACCENT: [u8; 4] = [62, 143, 176, 255]; // #3e8fb0
const RGBA_VAN_FILL: [u8; 4] = [28, 34, 42, 255];

const COLOR_FRAME_BG: Color = Color::srgba(0.035, 0.059, 0.082, 0.98); // #090f15
const COLOR_PIN_BG: Color = Color::srgba(0.05, 0.09, 0.13, 0.94);
const COLOR_PIN_HOVER: Color = Color::srgb(0.55, 0.95, 1.0);
const COLOR_PIN_SELECTED: Color = Color::srgb(0.35, 0.98, 0.85);
const COLOR_EMI_UNSTABLE: Color = Color::srgb(1.0, 0.42, 0.30);

// ---------------------------------------------------------------------------
// 1. Pure Static Blueprint Data & Extractor
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct StaticRoomLabel {
    pub name: String,
    pub centroid_xy: (f32, f32),
    pub tile_count: usize,
    pub width_tiles: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticDoorMarker {
    pub x: i64,
    pub y: i64,
    /// `true` when the wall runs North-South (passage goes East-West),
    /// `false` when the wall runs East-West (passage goes North-South).
    pub vertical_wall: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StaticStairMarker {
    pub x: f32,
    pub y: f32,
    pub stair_offset: i32,
    /// ASCII-only destination label (`"^ F1"` or `"v B1"`).
    pub dest_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticStairTile {
    pub x: i64,
    pub y: i64,
    pub stair_offset: i32,
    pub horizontal_steps: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticBreakerMarker {
    pub x: i64,
    pub y: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StaticBlueprintFloor {
    pub z: i64,
    pub tmx_floor: i32,
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
    pub tile_px: u32,
    pub tex_w: u32,
    pub tex_h: u32,
    pub room_tiles: BTreeSet<(i64, i64)>,
    pub wall_tiles: BTreeSet<(i64, i64)>,
    pub rooms: Vec<StaticRoomLabel>,
    pub doors: Vec<StaticDoorMarker>,
    pub stair_tiles: Vec<StaticStairTile>,
    pub stairs: Vec<StaticStairMarker>,
    pub breakers: Vec<StaticBreakerMarker>,
    pub van_pos: Option<(f32, f32)>,
}

impl StaticBlueprintFloor {
    pub fn width_tiles(&self) -> u32 {
        (self.max_x - self.min_x + 1).max(1) as u32
    }

    pub fn height_tiles(&self) -> u32 {
        (self.max_y - self.min_y + 1).max(1) as u32
    }
}

#[derive(Resource, Debug, Default)]
pub(crate) struct StaticBlueprintData {
    pub(crate) map_path: String,
    pub(crate) floors_desc: Vec<i32>,
    pub(crate) floors: BTreeMap<i32, StaticBlueprintFloor>,
    pub(crate) textures: HashMap<i32, Handle<Image>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FloorOccupancy {
    pub(crate) players: usize,
    pub(crate) deployed_gear: usize,
}

/// Computes `(field_players, deployed_gear)` counts per TMX floor.
pub(crate) fn extract_static_floor_occupancy<P, G>(
    players: P,
    deployed_gear: G,
) -> BTreeMap<i32, FloorOccupancy>
where
    P: IntoIterator<Item = (i32, bool, bool)>,
    G: IntoIterator<Item = i32>,
{
    let mut out: BTreeMap<i32, FloorOccupancy> = BTreeMap::new();
    for (tmx_floor, is_in_truck, is_spectating) in players {
        if !is_in_truck && !is_spectating {
            out.entry(tmx_floor).or_default().players += 1;
        }
    }
    for tmx_floor in deployed_gear {
        out.entry(tmx_floor).or_default().deployed_gear += 1;
    }
    out
}

/// Pure static blueprint input item for a map behavior entity.
/// Strictly contains ONLY static geometric/class flags — never `behavior.state()`.
#[derive(Debug, Clone, Copy)]
pub struct StaticBehaviorInput {
    pub x: i64,
    pub y: i64,
    pub z: i64,
    pub is_door: bool,
    pub is_breaker: bool,
    pub is_wall: bool,
    pub stair_offset: i32,
    pub orientation: Orientation,
}

/// Returns the true 2×2 tile footprint of a stair anchor matching `adjust_elevation_on_stairs`:
/// - `XAxis`: `x in [sx, sx + 1]`, `y` extending in the direction of `stair_offset` (`+1` up, `-1` down).
/// - `YAxis`: `y in [sy - 1, sy]`, `x` extending opposite `stair_offset` (`-1` up, `+1` down).
/// - `None`/`Both`: single anchor tile `(sx, sy)`.
pub(crate) fn expand_stair_footprint(
    sx: i64,
    sy: i64,
    stair_offset: i32,
    orientation: Orientation,
) -> Vec<(i64, i64)> {
    match orientation {
        Orientation::XAxis => {
            let y_ext = if stair_offset > 0 { sy + 1 } else { sy - 1 };
            vec![(sx, sy), (sx + 1, sy), (sx, y_ext), (sx + 1, y_ext)]
        }
        Orientation::YAxis => {
            let x_ext = if stair_offset > 0 { sx - 1 } else { sx + 1 };
            vec![(sx, sy), (sx, sy - 1), (x_ext, sy), (x_ext, sy - 1)]
        }
        Orientation::None | Orientation::Both => vec![(sx, sy)],
    }
}

pub(crate) fn format_stair_dest_label(stair_offset: i32, dest_tmx_floor: i32) -> String {
    let prefix = if stair_offset > 0 { "^" } else { "v" };
    format!("{prefix} {}", format_tmx_floor_short(dest_tmx_floor))
}

/// Pure static blueprint extractor from static map topology, collision field, rooms, van entry,
/// and static behavior flags.
pub fn build_static_blueprint_floors(
    bt: &BoardTopology,
    bcf: &BoardCollisionField,
    room_topology: &RoomTopology,
    van_entries: &[(f32, f32, i64)],
    static_behaviors: &[StaticBehaviorInput],
) -> BTreeMap<i32, StaticBlueprintFloor> {
    let mut z_levels: BTreeSet<i64> = BTreeSet::new();
    for bp in room_topology.room_tiles.keys() {
        z_levels.insert(bp.z);
    }
    for &(_, _, vz) in van_entries {
        z_levels.insert(vz);
    }
    for &z_idx in bt.z_floor_map.keys() {
        z_levels.insert(z_idx as i64);
    }
    if z_levels.is_empty() && bt.map_size.2 > 0 {
        for z in 0..bt.map_size.2 {
            z_levels.insert(z as i64);
        }
    }

    let (dim_x, dim_y, dim_z) = bcf.0.dim();

    let mut door_coords_by_z: HashMap<i64, BTreeSet<(i64, i64)>> = HashMap::new();
    let mut breaker_coords_by_z: HashMap<i64, BTreeSet<(i64, i64)>> = HashMap::new();
    let mut wall_flag_by_z: HashMap<i64, BTreeSet<(i64, i64)>> = HashMap::new();
    let mut stair_offsets_by_z: HashMap<i64, BTreeMap<(i64, i64), i32>> = HashMap::new();
    let mut stair_orient_by_z: HashMap<i64, BTreeMap<(i64, i64), Orientation>> = HashMap::new();

    for sb in static_behaviors {
        if sb.is_wall {
            wall_flag_by_z.entry(sb.z).or_default().insert((sb.x, sb.y));
        }
    }

    let is_solid_wall_at = |x: i64, y: i64, z: i64| -> bool {
        if wall_flag_by_z.get(&z).is_some_and(|s| s.contains(&(x, y))) {
            return true;
        }
        if x >= 0
            && y >= 0
            && z >= 0
            && (x as usize) < dim_x
            && (y as usize) < dim_y
            && (z as usize) < dim_z
        {
            let c = &bcf.0[[x as usize, y as usize, z as usize]];
            return !c.ghost_free && c.stair_offset == 0;
        }
        false
    };

    // Pass 1: record doors, breakers, and all stair anchor tiles first so later
    // 2x2 expansions can never clobber an adjacent stair's anchor offset.
    for sb in static_behaviors {
        if sb.is_door {
            door_coords_by_z
                .entry(sb.z)
                .or_default()
                .insert((sb.x, sb.y));
        }
        if sb.is_breaker {
            breaker_coords_by_z
                .entry(sb.z)
                .or_default()
                .insert((sb.x, sb.y));
        }
        if sb.stair_offset != 0 {
            stair_offsets_by_z
                .entry(sb.z)
                .or_default()
                .insert((sb.x, sb.y), sb.stair_offset);
            stair_orient_by_z
                .entry(sb.z)
                .or_default()
                .insert((sb.x, sb.y), sb.orientation);
        }
    }

    // Pass 2: expand non-anchor 2x2 stair footprint tiles without overwriting anchors.
    for sb in static_behaviors {
        if sb.stair_offset != 0 {
            let offset_entry = stair_offsets_by_z.entry(sb.z).or_default();
            let orient_entry = stair_orient_by_z.entry(sb.z).or_default();
            for (tx, ty) in expand_stair_footprint(sb.x, sb.y, sb.stair_offset, sb.orientation) {
                let is_anchor = tx == sb.x && ty == sb.y;
                if !is_anchor && !is_solid_wall_at(tx, ty, sb.z) {
                    offset_entry.entry((tx, ty)).or_insert(sb.stair_offset);
                    orient_entry.entry((tx, ty)).or_insert(sb.orientation);
                }
            }
        }
    }

    // Also include stair offsets baked into BoardCollisionField.
    if dim_x > 0 && dim_y > 0 && dim_z > 0 {
        for z in 0..dim_z {
            let entry = stair_offsets_by_z.entry(z as i64).or_default();
            for x in 0..dim_x {
                for y in 0..dim_y {
                    let st = bcf.0[[x, y, z]].stair_offset;
                    if st != 0 {
                        entry.entry((x as i64, y as i64)).or_insert(st);
                    }
                }
            }
        }
    }

    let mut out: BTreeMap<i32, StaticBlueprintFloor> = BTreeMap::new();

    for z in z_levels {
        let tmx_floor = crate::activity::tmx_floor_for_z(&bt.floor_z_map, z);
        let doors_set = door_coords_by_z.get(&z);
        let stair_map = stair_offsets_by_z.get(&z);
        let wall_flag_set = wall_flag_by_z.get(&z);

        let is_non_room_wall = |x: i64, y: i64| -> bool {
            if doors_set.is_some_and(|s| s.contains(&(x, y))) {
                return false;
            }
            if stair_map.is_some_and(|s| s.contains_key(&(x, y))) {
                return false;
            }
            if wall_flag_set.is_some_and(|s| s.contains(&(x, y))) {
                return true;
            }
            if x >= 0
                && y >= 0
                && z >= 0
                && (x as usize) < dim_x
                && (y as usize) < dim_y
                && (z as usize) < dim_z
            {
                let c = &bcf.0[[x as usize, y as usize, z as usize]];
                return !c.ghost_free && c.stair_offset == 0;
            }
            false
        };

        // Collect room tiles & centroids.
        let mut room_tiles: BTreeSet<(i64, i64)> = BTreeSet::new();
        let mut room_acc: BTreeMap<String, (f64, f64, usize, i64, i64)> = BTreeMap::new();
        for (bp, name) in &room_topology.room_tiles {
            if bp.z != z {
                continue;
            }
            if is_non_room_wall(bp.x, bp.y) {
                continue;
            }
            room_tiles.insert((bp.x, bp.y));
            let acc = room_acc
                .entry(name.clone())
                .or_insert((0.0, 0.0, 0, bp.x, bp.x));
            acc.0 += bp.x as f64;
            acc.1 += bp.y as f64;
            acc.2 += 1;
            acc.3 = acc.3.min(bp.x);
            acc.4 = acc.4.max(bp.x);
        }

        // Van anchor on this floor (or on ground floor tmx_floor == 0 if van is nearby).
        let van_pos = van_entries
            .iter()
            .find(|&&(_, _, vz)| {
                let van_tmx = crate::activity::tmx_floor_for_z(&bt.floor_z_map, vz);
                vz == z
                    || (tmx_floor == 0 && van_tmx == 0)
                    || (tmx_floor == 0 && (vz - z).abs() <= 1)
            })
            .map(|&(vx, vy, _)| (vx, vy));

        // Skip floors with no rooms and no van anchor.
        if room_tiles.is_empty() && van_pos.is_none() {
            continue;
        }

        let rooms: Vec<StaticRoomLabel> = room_acc
            .into_iter()
            .map(|(name, (sx, sy, count, min_rx, max_rx))| StaticRoomLabel {
                name,
                centroid_xy: ((sx / count as f64) as f32, (sy / count as f64) as f32),
                tile_count: count,
                width_tiles: (max_rx - min_rx + 1).max(1) as u32,
            })
            .collect();

        // Find wall tiles bordering rooms (4- or 8-neighborhood).
        let mut wall_tiles: BTreeSet<(i64, i64)> = BTreeSet::new();
        for &(rx, ry) in &room_tiles {
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = rx + dx;
                    let ny = ry + dy;
                    if !room_tiles.contains(&(nx, ny)) && is_non_room_wall(nx, ny) {
                        wall_tiles.insert((nx, ny));
                    }
                }
            }
        }

        // Doors on this floor (within or near the rooms).
        let mut doors = Vec::new();
        if let Some(dset) = doors_set {
            for &(dx, dy) in dset {
                let touches_room =
                    (-1..=1).any(|ox| (-1..=1).any(|oy| room_tiles.contains(&(dx + ox, dy + oy))));
                if !touches_room && !room_tiles.is_empty() {
                    continue;
                }
                let wall_ns = is_non_room_wall(dx, dy - 1) || is_non_room_wall(dx, dy + 1);
                let wall_ew = is_non_room_wall(dx - 1, dy) || is_non_room_wall(dx + 1, dy);
                let room_ew =
                    room_tiles.contains(&(dx - 1, dy)) || room_tiles.contains(&(dx + 1, dy));
                let vertical_wall = if wall_ns && !wall_ew {
                    true
                } else if wall_ew && !wall_ns {
                    false
                } else {
                    room_ew
                };
                doors.push(StaticDoorMarker {
                    x: dx,
                    y: dy,
                    vertical_wall,
                });
            }
        }

        // Breakers on this floor.
        let mut breakers = Vec::new();
        if let Some(bset) = breaker_coords_by_z.get(&z) {
            for &(bx, by) in bset {
                breakers.push(StaticBreakerMarker { x: bx, y: by });
            }
        }

        // Stairs on this floor: group connected stair tiles with matching offset for clean labels.
        let mut stair_tiles = Vec::new();
        let mut stairs = Vec::new();
        if let Some(smap) = stair_map {
            let mut floor_stairs: BTreeMap<(i64, i64), i32> = BTreeMap::new();
            for (&(sx, sy), &offset) in smap {
                let touches_room =
                    (-1..=1).any(|ox| (-1..=1).any(|oy| room_tiles.contains(&(sx + ox, sy + oy))));
                if touches_room || room_tiles.is_empty() {
                    floor_stairs.insert((sx, sy), offset);
                }
            }

            let mut visited: BTreeSet<(i64, i64)> = BTreeSet::new();
            for (&start, &offset) in &floor_stairs {
                if !visited.insert(start) {
                    continue;
                }
                let mut queue = VecDeque::new();
                queue.push_back(start);
                let mut cluster = vec![start];
                while let Some((cx, cy)) = queue.pop_front() {
                    for (ox, oy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                        let nb = (cx + ox, cy + oy);
                        if floor_stairs.get(&nb) == Some(&offset) && visited.insert(nb) {
                            queue.push_back(nb);
                            cluster.push(nb);
                        }
                    }
                }
                let mut min_cx = i64::MAX;
                let mut max_cx = i64::MIN;
                let mut min_cy = i64::MAX;
                let mut max_cy = i64::MIN;
                let mut sum_x = 0.0_f32;
                let mut sum_y = 0.0_f32;
                for &(sx, sy) in &cluster {
                    min_cx = min_cx.min(sx);
                    max_cx = max_cx.max(sx);
                    min_cy = min_cy.min(sy);
                    max_cy = max_cy.max(sy);
                    sum_x += sx as f32;
                    sum_y += sy as f32;
                }
                let span_x = max_cx - min_cx;
                let span_y = max_cy - min_cy;
                let cluster_orient = stair_orient_by_z
                    .get(&z)
                    .and_then(|om| {
                        cluster
                            .iter()
                            .filter_map(|p| om.get(p).copied())
                            .find(|o| matches!(o, Orientation::XAxis | Orientation::YAxis))
                    })
                    .unwrap_or(Orientation::None);
                let horizontal_steps = match cluster_orient {
                    Orientation::XAxis => true,
                    Orientation::YAxis => false,
                    _ => span_y >= span_x,
                };
                for &(sx, sy) in &cluster {
                    stair_tiles.push(StaticStairTile {
                        x: sx,
                        y: sy,
                        stair_offset: offset,
                        horizontal_steps,
                    });
                }
                let dest_z = z + i64::from(offset);
                let dest_tmx = crate::activity::tmx_floor_for_z(&bt.floor_z_map, dest_z);
                stairs.push(StaticStairMarker {
                    x: sum_x / cluster.len() as f32,
                    y: sum_y / cluster.len() as f32,
                    stair_offset: offset,
                    dest_label: format_stair_dest_label(offset, dest_tmx),
                });
            }
        }

        // Compute tight bounding box across rooms, walls, doors, breakers, and van + margin.
        let mut min_x = i64::MAX;
        let mut min_y = i64::MAX;
        let mut max_x = i64::MIN;
        let mut max_y = i64::MIN;

        for &(x, y) in room_tiles.iter().chain(wall_tiles.iter()) {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        for d in &doors {
            min_x = min_x.min(d.x);
            min_y = min_y.min(d.y);
            max_x = max_x.max(d.x);
            max_y = max_y.max(d.y);
        }
        for b in &breakers {
            min_x = min_x.min(b.x);
            min_y = min_y.min(b.y);
            max_x = max_x.max(b.x);
            max_y = max_y.max(b.y);
        }
        if let Some((vx, vy)) = van_pos {
            let vxi = vx.round() as i64;
            let vyi = vy.round() as i64;
            min_x = min_x.min(vxi - 1);
            min_y = min_y.min(vyi - 1);
            max_x = max_x.max(vxi + 1);
            max_y = max_y.max(vyi + 1);
        }
        if min_x > max_x {
            min_x = 0;
            max_x = 8;
            min_y = 0;
            max_y = 8;
        }
        min_x -= BBOX_MARGIN_TILES;
        min_y -= BBOX_MARGIN_TILES;
        max_x += BBOX_MARGIN_TILES;
        max_y += BBOX_MARGIN_TILES;

        let width_tiles = (max_x - min_x + 1).max(1) as u32;
        let height_tiles = (max_y - min_y + 1).max(1) as u32;
        let max_tiles = width_tiles.max(height_tiles);
        let tile_px = if max_tiles * TILE_PX > MAX_TEX_DIM_PX {
            (MAX_TEX_DIM_PX / max_tiles).clamp(4, TILE_PX)
        } else {
            TILE_PX
        };
        let tex_w = width_tiles * tile_px;
        let tex_h = height_tiles * tile_px;

        out.insert(
            tmx_floor,
            StaticBlueprintFloor {
                z,
                tmx_floor,
                min_x,
                min_y,
                max_x,
                max_y,
                tile_px,
                tex_w,
                tex_h,
                room_tiles,
                wall_tiles,
                rooms,
                doors,
                stair_tiles,
                stairs,
                breakers,
                van_pos,
            },
        );
    }

    out
}

// ---------------------------------------------------------------------------
// 2. Pure Rasterized Blueprint RGBA Renderer
// ---------------------------------------------------------------------------

#[inline]
fn set_px(buf: &mut [u8], tex_w: u32, tex_h: u32, x: i32, y: i32, rgba: [u8; 4]) {
    if x < 0 || y < 0 || x >= tex_w as i32 || y >= tex_h as i32 {
        return;
    }
    let idx = ((y as u32 * tex_w + x as u32) * 4) as usize;
    buf[idx..idx + 4].copy_from_slice(&rgba);
}

fn fill_rect(
    buf: &mut [u8],
    tex_w: u32,
    tex_h: u32,
    x0: i32,
    y0: i32,
    w: i32,
    h: i32,
    rgba: [u8; 4],
) {
    for py in y0..(y0 + h) {
        for px in x0..(x0 + w) {
            set_px(buf, tex_w, tex_h, px, py, rgba);
        }
    }
}

fn stroke_rect(
    buf: &mut [u8],
    tex_w: u32,
    tex_h: u32,
    x0: i32,
    y0: i32,
    w: i32,
    h: i32,
    thickness: i32,
    rgba: [u8; 4],
) {
    if w <= 0 || h <= 0 || thickness <= 0 {
        return;
    }
    fill_rect(buf, tex_w, tex_h, x0, y0, w, thickness, rgba);
    fill_rect(
        buf,
        tex_w,
        tex_h,
        x0,
        y0 + h - thickness,
        w,
        thickness,
        rgba,
    );
    fill_rect(buf, tex_w, tex_h, x0, y0, thickness, h, rgba);
    fill_rect(
        buf,
        tex_w,
        tex_h,
        x0 + w - thickness,
        y0,
        thickness,
        h,
        rgba,
    );
}

fn draw_line(
    buf: &mut [u8],
    tex_w: u32,
    tex_h: u32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    rgba: [u8; 4],
) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
        let y = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
        set_px(buf, tex_w, tex_h, x, y, rgba);
    }
}

/// Renders one floor's static architectural blueprint into an RGBA8 byte buffer.
/// Pure function with zero Bevy world dependencies for fast, deterministic unit tests.
pub fn render_floor_blueprint_image(floor: &StaticBlueprintFloor) -> (u32, u32, Vec<u8>) {
    let w = floor.tex_w.max(1);
    let h = floor.tex_h.max(1);
    let tp = floor.tile_px.max(4) as i32;
    let mut buf = vec![0u8; (w * h * 4) as usize];

    // 1. Exterior background fill.
    for px in buf.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&RGBA_BG);
    }

    // 2. Subtle 1-tile minor grid & 5-tile major grid.
    let wt = floor.width_tiles() as i64;
    let ht = floor.height_tiles() as i64;
    for col in 0..wt {
        let wx = floor.min_x + col;
        let px_x = (col as i32) * tp;
        let col_color = if wx.rem_euclid(5) == 0 {
            RGBA_GRID_MAJOR
        } else {
            RGBA_GRID_MINOR
        };
        fill_rect(&mut buf, w, h, px_x, 0, 1, h as i32, col_color);
    }
    for row in 0..ht {
        let wy = floor.max_y - row;
        let px_y = (row as i32) * tp;
        let row_color = if wy.rem_euclid(5) == 0 {
            RGBA_GRID_MAJOR
        } else {
            RGBA_GRID_MINOR
        };
        fill_rect(&mut buf, w, h, 0, px_y, w as i32, 1, row_color);
    }

    let tile_origin = |tx: i64, ty: i64| -> (i32, i32) {
        let col = (tx - floor.min_x) as i32;
        let row = (floor.max_y - ty) as i32;
        (col * tp, row * tp)
    };

    let door_set: BTreeSet<(i64, i64)> = floor.doors.iter().map(|d| (d.x, d.y)).collect();

    // 3. Fill wall cores & interior rooms.
    for &(wx, wy) in &floor.wall_tiles {
        let (ox, oy) = tile_origin(wx, wy);
        fill_rect(&mut buf, w, h, ox, oy, tp, tp, RGBA_WALL_CORE);
    }
    for &(rx, ry) in &floor.room_tiles {
        let (ox, oy) = tile_origin(rx, ry);
        fill_rect(&mut buf, w, h, ox, oy, tp, tp, RGBA_ROOM_FILL);
    }
    // Keep doorway tiles open in room fill so walls never seal a doorway.
    for d in &floor.doors {
        let (ox, oy) = tile_origin(d.x, d.y);
        fill_rect(&mut buf, w, h, ox, oy, tp, tp, RGBA_ROOM_FILL);
    }

    // 4. Static stair step stripes.
    let stripe_w = (tp / 4).max(2);
    for st in &floor.stair_tiles {
        let (ox, oy) = tile_origin(st.x, st.y);
        fill_rect(&mut buf, w, h, ox, oy, tp, tp, RGBA_STAIR_DARK);
        if st.horizontal_steps {
            let mut y = oy + 1;
            while y < oy + tp - 1 {
                fill_rect(&mut buf, w, h, ox + 1, y, tp - 2, 1, RGBA_STAIR_LIGHT);
                y += stripe_w;
            }
        } else {
            let mut x = ox + 1;
            while x < ox + tp - 1 {
                fill_rect(&mut buf, w, h, x, oy + 1, 1, tp - 2, RGBA_STAIR_LIGHT);
                x += stripe_w;
            }
        }
    }

    // 5. Architectural walls: 2px #3e8fb0 edges between room and non-room (skipping doorway gaps).
    let wall_t = if tp >= 8 { 2 } else { 1 };
    for &(rx, ry) in &floor.room_tiles {
        if door_set.contains(&(rx, ry)) {
            continue;
        }
        let (ox, oy) = tile_origin(rx, ry);
        // North edge (+y)
        if !floor.room_tiles.contains(&(rx, ry + 1)) && !door_set.contains(&(rx, ry + 1)) {
            fill_rect(&mut buf, w, h, ox, oy, tp, wall_t, RGBA_WALL_STROKE);
        }
        // South edge (-y)
        if !floor.room_tiles.contains(&(rx, ry - 1)) && !door_set.contains(&(rx, ry - 1)) {
            fill_rect(
                &mut buf,
                w,
                h,
                ox,
                oy + tp - wall_t,
                tp,
                wall_t,
                RGBA_WALL_STROKE,
            );
        }
        // West edge (-x)
        if !floor.room_tiles.contains(&(rx - 1, ry)) && !door_set.contains(&(rx - 1, ry)) {
            fill_rect(&mut buf, w, h, ox, oy, wall_t, tp, RGBA_WALL_STROKE);
        }
        // East edge (+x)
        if !floor.room_tiles.contains(&(rx + 1, ry)) && !door_set.contains(&(rx + 1, ry)) {
            fill_rect(
                &mut buf,
                w,
                h,
                ox + tp - wall_t,
                oy,
                wall_t,
                tp,
                RGBA_WALL_STROKE,
            );
        }
    }

    // Also stroke edges of non-room wall tiles facing room tiles (handles double-sided interior walls).
    for &(wx, wy) in &floor.wall_tiles {
        let (ox, oy) = tile_origin(wx, wy);
        if floor.room_tiles.contains(&(wx, wy + 1)) {
            fill_rect(&mut buf, w, h, ox, oy, tp, wall_t, RGBA_WALL_STROKE);
        }
        if floor.room_tiles.contains(&(wx, wy - 1)) {
            fill_rect(
                &mut buf,
                w,
                h,
                ox,
                oy + tp - wall_t,
                tp,
                wall_t,
                RGBA_WALL_STROKE,
            );
        }
        if floor.room_tiles.contains(&(wx - 1, wy)) {
            fill_rect(&mut buf, w, h, ox, oy, wall_t, tp, RGBA_WALL_STROKE);
        }
        if floor.room_tiles.contains(&(wx + 1, wy)) {
            fill_rect(
                &mut buf,
                w,
                h,
                ox + tp - wall_t,
                oy,
                wall_t,
                tp,
                RGBA_WALL_STROKE,
            );
        }
    }

    // 6. Static doors: cut wall gap + crisp #62b6d6 jamb tick marks (ZERO open/closed state).
    let jamb_len = (tp / 3).max(3);
    for d in &floor.doors {
        let (ox, oy) = tile_origin(d.x, d.y);
        if d.vertical_wall {
            // Passage runs left-right; jambs sit on top and bottom borders.
            fill_rect(
                &mut buf,
                w,
                h,
                ox + tp / 2 - 1,
                oy,
                2,
                jamb_len,
                RGBA_DOOR_JAMB,
            );
            fill_rect(
                &mut buf,
                w,
                h,
                ox + tp / 2 - 1,
                oy + tp - jamb_len,
                2,
                jamb_len,
                RGBA_DOOR_JAMB,
            );
        } else {
            // Passage runs up-down; jambs sit on left and right borders.
            fill_rect(
                &mut buf,
                w,
                h,
                ox,
                oy + tp / 2 - 1,
                jamb_len,
                2,
                RGBA_DOOR_JAMB,
            );
            fill_rect(
                &mut buf,
                w,
                h,
                ox + tp - jamb_len,
                oy + tp / 2 - 1,
                jamb_len,
                2,
                RGBA_DOOR_JAMB,
            );
        }
    }

    // 7. Static breaker/fusebox: #8aa8b8 bordered box with diagonal bolt slash (ZERO ON/OFF state).
    for br in &floor.breakers {
        let (ox, oy) = tile_origin(br.x, br.y);
        let pad = 2.min(tp / 4);
        let bw = (tp - pad * 2).max(4);
        let bh = (tp - pad * 2).max(4);
        fill_rect(&mut buf, w, h, ox + pad, oy + pad, bw, bh, RGBA_WALL_CORE);
        stroke_rect(&mut buf, w, h, ox + pad, oy + pad, bw, bh, 1, RGBA_BREAKER);
        draw_line(
            &mut buf,
            w,
            h,
            ox + pad + 2,
            oy + pad + bh - 3,
            ox + pad + bw - 3,
            oy + pad + 2,
            RGBA_BREAKER,
        );
    }

    // 8. Van curb anchor silhouette on exterior at VanEntryPoint.
    if let Some((vx, vy)) = floor.van_pos {
        let cx = ((vx - (floor.min_x as f32 - 0.5)) * tp as f32).round() as i32;
        let cy = (((floor.max_y as f32 + 0.5) - vy) * tp as f32).round() as i32;
        let vw = (tp * 3).max(16);
        let vh = (tp * 2).max(12);
        let x0 = cx - vw / 2;
        let y0 = cy - vh / 2;
        fill_rect(&mut buf, w, h, x0, y0, vw, vh, RGBA_VAN_FILL);
        stroke_rect(&mut buf, w, h, x0, y0, vw, vh, 2, RGBA_VAN_BORDER);
        // Cab nose accent bar on the right side of the truck silhouette.
        let cab_w = (vw / 4).max(3);
        fill_rect(
            &mut buf,
            w,
            h,
            x0 + vw - cab_w - 2,
            y0 + 3,
            cab_w,
            vh - 6,
            RGBA_VAN_ACCENT,
        );
    }

    (w, h, buf)
}

// ---------------------------------------------------------------------------
// 3. Coordinate Mapping & Aspect-Ratio Letterboxing (Pure Math Helpers)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MapFitRect {
    pub(crate) left_px: f32,
    pub(crate) top_px: f32,
    pub(crate) width_px: f32,
    pub(crate) height_px: f32,
    pub(crate) scale_px_per_tile: f32,
}

pub(crate) fn compute_fit_rect(
    container_w: f32,
    container_h: f32,
    tex_w: u32,
    tex_h: u32,
) -> MapFitRect {
    if container_w <= 0.0 || container_h <= 0.0 || tex_w == 0 || tex_h == 0 {
        return MapFitRect {
            left_px: 0.0,
            top_px: 0.0,
            width_px: 0.0,
            height_px: 0.0,
            scale_px_per_tile: 0.0,
        };
    }
    let tw = tex_w as f32;
    let th = tex_h as f32;
    let ratio = (container_w / tw).min(container_h / th);
    let width_px = tw * ratio;
    let height_px = th * ratio;
    MapFitRect {
        left_px: (container_w - width_px) * 0.5,
        top_px: (container_h - height_px) * 0.5,
        width_px,
        height_px,
        scale_px_per_tile: ratio * TILE_PX as f32,
    }
}

pub(crate) fn world_to_canvas(
    fit: &MapFitRect,
    floor: &StaticBlueprintFloor,
    world_x: f32,
    world_y: f32,
) -> (f32, f32) {
    let wt = floor.width_tiles().max(1) as f32;
    let scale = if fit.width_px > 0.0 {
        fit.width_px / wt
    } else {
        fit.scale_px_per_tile
    };
    let u_tiles = world_x - (floor.min_x as f32 - 0.5);
    let v_tiles = (floor.max_y as f32 + 0.5) - world_y;
    (fit.left_px + u_tiles * scale, fit.top_px + v_tiles * scale)
}

// ---------------------------------------------------------------------------
// 4. Clustering & EMI Transponder Jank (Pure Helpers)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GearPinInput {
    pub(crate) entity: Entity,
    pub(crate) kind: GearKind,
    pub(crate) badge: String,
    pub(crate) display_name: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) dir: Direction,
    pub(crate) is_on: bool,
    pub(crate) accent: Option<Color>,
    pub(crate) reading_short: String,
    pub(crate) unstable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GearPinCluster {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) items: Vec<GearPinInput>,
}

/// Clusters deployed gear items whose positions lie within `radius_tiles` of the cluster centroid.
pub(crate) fn cluster_gear_pins(items: &[GearPinInput], radius_tiles: f32) -> Vec<GearPinCluster> {
    let mut sorted: Vec<GearPinInput> = items.to_vec();
    sorted.sort_by_key(|item| item.entity.to_bits());

    let mut assigned = vec![false; sorted.len()];
    let mut clusters = Vec::new();
    let r2 = radius_tiles * radius_tiles;

    for i in 0..sorted.len() {
        if assigned[i] {
            continue;
        }
        assigned[i] = true;
        let mut members = vec![sorted[i].clone()];
        let mut sum_x = sorted[i].x;
        let mut sum_y = sorted[i].y;

        loop {
            let cx = sum_x / members.len() as f32;
            let cy = sum_y / members.len() as f32;
            let mut added = false;
            for j in (i + 1)..sorted.len() {
                if assigned[j] {
                    continue;
                }
                let dx = sorted[j].x - cx;
                let dy = sorted[j].y - cy;
                if dx * dx + dy * dy <= r2 {
                    assigned[j] = true;
                    sum_x += sorted[j].x;
                    sum_y += sorted[j].y;
                    members.push(sorted[j].clone());
                    added = true;
                }
            }
            if !added {
                break;
            }
        }

        let n = members.len() as f32;
        clusters.push(GearPinCluster {
            x: sum_x / n,
            y: sum_y / n,
            items: members,
        });
    }

    clusters
}

pub(crate) fn is_emi_unstable(glitch_intensity: f32, glitch_timer: f32) -> bool {
    glitch_intensity > 0.35 || glitch_timer > 0.0
}

/// Deterministic `±0.6` tile jitter updating on a `~1.5 Hz` stutter clock (`~0.667 s` per tick).
pub(crate) fn compute_emi_jank_offset(entity_bits: u64, elapsed_secs: f32) -> (f32, f32) {
    let tick = (elapsed_secs.max(0.0) / EMI_STUTTER_PERIOD_SECS).floor() as u64;
    let mut h1 = entity_bits ^ tick.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h1 = (h1 ^ (h1 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h1 = (h1 ^ (h1 >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h1 ^= h1 >> 31;

    let mut h2 = h1 ^ 0xD6E8_FEB8_6659_FD93;
    h2 = (h2 ^ (h2 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h2 = (h2 ^ (h2 >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h2 ^= h2 >> 31;

    let unit_x = ((h1 & 0xFFFF) as f32 / 65535.0) * 2.0 - 1.0;
    let unit_y = ((h2 & 0xFFFF) as f32 / 65535.0) * 2.0 - 1.0;
    (unit_x * EMI_MAX_JITTER_TILES, unit_y * EMI_MAX_JITTER_TILES)
}

fn gear_short_badge(kind: GearKind) -> &'static str {
    match kind {
        GearKind::Videocam => "CAM",
        GearKind::EMFMeter => "EMF",
        GearKind::Thermometer => "THM",
        GearKind::GeigerCounter => "GGR",
        GearKind::Recorder => "EVP",
        GearKind::SpiritBox => "SBX",
        GearKind::UVTorch => "UV",
        GearKind::RedTorch => "RED",
        GearKind::Flashlight => "FL",
        GearKind::Photocam => "PHO",
        GearKind::MotionSensor => "MOT",
        GearKind::IonMeter => "ION",
        GearKind::ThermalImager => "TIC",
        GearKind::Compass => "CMP",
        GearKind::EStaticMeter => "EST",
        GearKind::RepellentFlask => "REP",
        GearKind::QuartzStone => "QTZ",
        GearKind::Salt => "SLT",
        GearKind::SageBundle => "SAG",
        GearKind::None => "?",
    }
}

// ---------------------------------------------------------------------------
// 5. UI Components & State
// ---------------------------------------------------------------------------

#[derive(Component, Debug)]
pub(crate) struct LocationMapRoot;

#[derive(Component, Debug)]
struct LocationMapFloorBar;

#[derive(Component, Debug, Clone, Copy)]
struct LocationMapFloorButton(i32);

#[derive(Component, Debug)]
struct LocationMapCanvasFrame;

#[derive(Component, Debug)]
struct LocationMapBlueprintImage;

#[derive(Component, Debug)]
struct LocationMapStaticOverlay;

#[derive(Component, Debug)]
struct LocationMapDynamicOverlay;

#[derive(Component, Debug)]
struct LocationMapClusterPin {
    entities: Vec<Entity>,
    selectable_cam: Option<Entity>,
    has_tooltip: bool,
    base_ring_color: Color,
    is_selected: bool,
}

#[derive(Component, Debug)]
struct LocationMapClusterBadgeText;

#[derive(Component, Debug)]
struct LocationMapClusterTooltip;

#[derive(Component, Debug, Clone, Copy)]
struct LocationMapPlayerPin {
    entity: Entity,
    can_watch_bodycam: bool,
}

#[derive(Component, Debug)]
struct LocationMapReticle;

#[derive(Resource, Debug, Default)]
struct LocationMapUiState {
    active_floor: Option<i32>,
    user_pinned_floor: bool,
    last_synced_feed_entity: Option<Entity>,
    last_floor_bar_key: Vec<(i32, usize, usize, bool)>,
    last_static_overlay_key: Option<(i32, i32, i32, i32, i32)>,
    last_dynamic_key: Option<u64>,
    last_click: Option<(Entity, f64)>,
    last_logged_floor: Option<i32>,
    last_logged_caption: String,
}

pub(crate) fn setup_location_map_ui(p: &mut ChildSpawnerCommands, assets: &TruckUiAssets) {
    p.spawn((
        LocationMapRoot,
        Node {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            row_gap: Val::Px(6.0 * UI_SCALE),
            padding: UiRect::all(Val::Px(8.0 * UI_SCALE)),
            ..default()
        },
    ))
    .with_children(|root| {
        // 1. Top Floor Switcher Bar
        root.spawn((
            LocationMapFloorBar,
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0 * UI_SCALE),
                width: Val::Percent(100.0),
                min_height: Val::Px(28.0 * UI_SCALE),
                padding: UiRect::axes(Val::Px(6.0 * UI_SCALE), Val::Px(4.0 * UI_SCALE)),
                border: UiRect::all(Val::Px(1.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.08, 0.11, 0.95)),
            BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.35)),
        ))
        .with_children(|bar| {
            bar.spawn((
                Text::new("FLOOR: --"),
                TextFont {
                    font: assets.font_titillium_semibold.clone(),
                    font_size: 13.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(colors::TRUCKUI_TEXT_COLOR.with_alpha(0.75)),
            ));
        });

        // 2. Center Map Canvas Frame
        root.spawn((
            LocationMapCanvasFrame,
            Node {
                flex_grow: 1.0,
                width: Val::Percent(100.0),
                position_type: PositionType::Relative,
                overflow: Overflow::clip(),
                border: UiRect::all(Val::Px(1.0)),
                ..default()
            },
            BackgroundColor(COLOR_FRAME_BG),
            BorderColor::all(colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.45)),
        ))
        .with_children(|canvas| {
            canvas.spawn((
                LocationMapBlueprintImage,
                ImageNode::default(),
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    top: Val::Px(0.0),
                    width: Val::Px(0.0),
                    height: Val::Px(0.0),
                    ..default()
                },
            ));

            canvas.spawn((
                LocationMapStaticOverlay,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    top: Val::Px(0.0),
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
            ));

            canvas.spawn((
                LocationMapDynamicOverlay,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    top: Val::Px(0.0),
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
            ));
        });

        // 3. Bottom Shared Camera Switcher Bar
        root.spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0 * UI_SCALE),
                width: Val::Percent(100.0),
                padding: UiRect::axes(Val::Px(6.0 * UI_SCALE), Val::Px(4.0 * UI_SCALE)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.06, 0.09, 0.12, 0.95)),
        ))
        .with_children(|bar| {
            spawn_feed_switcher_controls(bar, assets, true);
        });
    });
}

fn reset_location_map_state(
    mut blueprint: ResMut<StaticBlueprintData>,
    mut ui_state: ResMut<LocationMapUiState>,
) {
    *blueprint = StaticBlueprintData::default();
    *ui_state = LocationMapUiState::default();
}

fn mark_location_map_dirty_on_truck_enter(mut ui_state: ResMut<LocationMapUiState>) {
    ui_state.last_floor_bar_key.clear();
    ui_state.last_static_overlay_key = None;
    ui_state.last_dynamic_key = None;
}

/// Builds static floor blueprints and RGBA textures once per loaded level.
/// Reads ONLY static topology/behavior flags (`is_door`, `is_breaker`, `stair_offset`, `is_wall`).
#[allow(clippy::too_many_arguments)]
fn ensure_static_blueprints_built(
    bt: Option<Res<BoardTopology>>,
    bcf: Option<Res<BoardCollisionField>>,
    room_topology: Option<Res<RoomTopology>>,
    mut blueprint: ResMut<StaticBlueprintData>,
    mut images: ResMut<Assets<Image>>,
    q_van: Query<&Position, With<VanEntryPoint>>,
    q_behaviors: Query<(&Position, &Behavior)>,
) {
    let (Some(bt), Some(bcf), Some(room_topology)) = (bt, bcf, room_topology) else {
        return;
    };
    if bt.map_size == (0, 0, 0) || room_topology.room_tiles.is_empty() {
        return;
    }
    if !blueprint.floors.is_empty() && blueprint.map_path == bt.map_path {
        return;
    }

    let van_entries: Vec<(f32, f32, i64)> = q_van
        .iter()
        .map(|p| (p.x, p.y, p.to_board_position().z))
        .collect();

    let static_behaviors: Vec<StaticBehaviorInput> = q_behaviors
        .iter()
        .filter(|(_, b)| {
            b.p.is_door || b.p.is_breaker || b.p.is_wall || b.p.movement.stair_offset != 0
        })
        .map(|(p, b)| {
            let bp = p.to_board_position();
            StaticBehaviorInput {
                x: bp.x,
                y: bp.y,
                z: bp.z,
                is_door: b.p.is_door,
                is_breaker: b.p.is_breaker,
                is_wall: b.p.is_wall,
                stair_offset: b.p.movement.stair_offset,
                orientation: b.orientation(),
            }
        })
        .collect();

    let floors =
        build_static_blueprint_floors(&bt, &bcf, &room_topology, &van_entries, &static_behaviors);
    if floors.is_empty() {
        return;
    }

    let mut textures = HashMap::new();
    for (&tmx_floor, floor) in &floors {
        let (w, h, rgba) = render_floor_blueprint_image(floor);
        let mut img = Image::new(
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            rgba,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
        );
        img.sampler = ImageSampler::nearest();
        textures.insert(tmx_floor, images.add(img));
    }

    let mut floors_desc: Vec<i32> = floors.keys().copied().collect();
    floors_desc.sort_by(|a, b| b.cmp(a));

    info!(
        "LOCATION_MAP_BLUEPRINT_READY: map='{}' floors={:?}",
        bt.map_path, floors_desc
    );

    blueprint.map_path = bt.map_path.clone();
    blueprint.floors_desc = floors_desc;
    blueprint.floors = floors;
    blueprint.textures = textures;
}

fn compute_occupancy_by_floor(
    bt: Option<&BoardTopology>,
    q_players: &Query<(
        Entity,
        &PlayerSprite,
        &Position,
        &Direction,
        Has<MainPlayer>,
        Has<InTruck>,
        Has<PlayerSpectating>,
    )>,
    q_gear: &Query<(
        Entity,
        &GearKind,
        &Position,
        Option<&DeployedGear>,
        Option<&Toggleable>,
        Option<&ItemName>,
        Option<&Electronic>,
        Option<&Thermometer>,
        Option<&EMFMeter>,
        Option<&GeigerCounter>,
        Option<&Recorder>,
        Option<&MotionSensor>,
    )>,
) -> BTreeMap<i32, FloorOccupancy> {
    let tmx_for_pos = |pos: &Position| -> i32 {
        let bz = pos.to_board_position().z;
        bt.map(|b| crate::activity::tmx_floor_for_z(&b.floor_z_map, bz))
            .unwrap_or(bz as i32)
    };

    let player_iter = q_players
        .iter()
        .map(|(_, _, pos, _, _, in_truck, spectating)| (tmx_for_pos(pos), in_truck, spectating));
    let gear_iter = q_gear
        .iter()
        .filter(|(_, _, _, dep, ..)| dep.is_some())
        .map(|(_, _, pos, ..)| tmx_for_pos(pos));

    extract_static_floor_occupancy(player_iter, gear_iter)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_floor_selection_and_bar(
    mut commands: Commands,
    assets: Res<TruckUiAssets>,
    blueprint: Res<StaticBlueprintData>,
    feed: Res<SelectedCameraFeed>,
    bt: Option<Res<BoardTopology>>,
    mut ui_state: ResMut<LocationMapUiState>,
    q_bar: Query<Entity, With<LocationMapFloorBar>>,
    mut q_floor_btns: Query<(&Interaction, &LocationMapFloorButton), Changed<Interaction>>,
    q_players: Query<(
        Entity,
        &PlayerSprite,
        &Position,
        &Direction,
        Has<MainPlayer>,
        Has<InTruck>,
        Has<PlayerSpectating>,
    )>,
    q_gear: Query<(
        Entity,
        &GearKind,
        &Position,
        Option<&DeployedGear>,
        Option<&Toggleable>,
        Option<&ItemName>,
        Option<&Electronic>,
        Option<&Thermometer>,
        Option<&EMFMeter>,
        Option<&GeigerCounter>,
        Option<&Recorder>,
        Option<&MotionSensor>,
    )>,
) {
    if blueprint.floors_desc.is_empty() {
        return;
    }

    let occupancy = compute_occupancy_by_floor(bt.as_deref(), &q_players, &q_gear);

    // Handle direct floor button clicks.
    for (interaction, btn) in &mut q_floor_btns {
        if *interaction == Interaction::Pressed && blueprint.floors.contains_key(&btn.0) {
            ui_state.active_floor = Some(btn.0);
            ui_state.user_pinned_floor = true;
            ui_state.last_static_overlay_key = None;
            ui_state.last_dynamic_key = None;
        }
    }

    // Auto-switch displayed floor whenever SelectedCameraFeed changes to another floor.
    if feed.selected_entity != ui_state.last_synced_feed_entity {
        ui_state.last_synced_feed_entity = feed.selected_entity;
        if let Some((_, _, entry)) = feed.current()
            && blueprint.floors.contains_key(&entry.tmx_floor)
        {
            ui_state.active_floor = Some(entry.tmx_floor);
            ui_state.user_pinned_floor = false;
            ui_state.last_static_overlay_key = None;
            ui_state.last_dynamic_key = None;
        }
    }

    // Choose initial default floor if unset or no longer valid.
    if ui_state
        .active_floor
        .is_none_or(|f| !blueprint.floors.contains_key(&f))
    {
        let best_floor = blueprint
            .floors_desc
            .iter()
            .copied()
            .max_by_key(|f| {
                let occ = occupancy.get(f).copied().unwrap_or_default();
                (occ.players, occ.deployed_gear, i32::from(*f == 0), -*f)
            })
            .unwrap_or(blueprint.floors_desc[0]);
        ui_state.active_floor = Some(best_floor);
        ui_state.last_static_overlay_key = None;
        ui_state.last_dynamic_key = None;
    }

    let active_floor = ui_state.active_floor.unwrap();
    let caption = feed.formatted_caption();
    if ui_state.last_logged_floor != Some(active_floor) || ui_state.last_logged_caption != caption {
        let occ = occupancy.get(&active_floor).copied().unwrap_or_default();
        info!(
            "LOCATION_MAP_FEED_SYNC: floor={} players={} gear={} caption='{}'",
            format_tmx_floor_short(active_floor),
            occ.players,
            occ.deployed_gear,
            caption
        );
        ui_state.last_logged_floor = Some(active_floor);
        ui_state.last_logged_caption = caption;
    }

    let key: Vec<(i32, usize, usize, bool)> = blueprint
        .floors_desc
        .iter()
        .map(|&f| {
            let occ = occupancy.get(&f).copied().unwrap_or_default();
            (f, occ.players, occ.deployed_gear, f == active_floor)
        })
        .collect();

    if ui_state.last_floor_bar_key == key {
        return;
    }
    ui_state.last_floor_bar_key = key.clone();

    let Ok(bar_entity) = q_bar.single() else {
        return;
    };

    commands.entity(bar_entity).despawn_children();
    commands.entity(bar_entity).with_children(|bar| {
        bar.spawn((
            Text::new("FLOOR:"),
            TextFont {
                font: assets.font_titillium_semibold.clone(),
                font_size: 13.0 * FONT_SCALE,
                ..default()
            },
            TextColor(colors::TRUCKUI_TEXT_COLOR.with_alpha(0.75)),
            Node {
                margin: UiRect::right(Val::Px(4.0 * UI_SCALE)),
                ..default()
            },
        ));

        for (floor, players, gear, is_active) in key {
            let label = format!("{}  {}P {}G", format_tmx_floor_short(floor), players, gear);
            bar.spawn((
                Button,
                LocationMapFloorButton(floor),
                Interaction::None,
                Node {
                    padding: UiRect::axes(Val::Px(8.0 * UI_SCALE), Val::Px(3.0 * UI_SCALE)),
                    border: UiRect::all(Val::Px(if is_active { 1.5 } else { 1.0 })),
                    border_radius: BorderRadius::all(Val::Px(3.0 * UI_SCALE)),
                    ..default()
                },
                BackgroundColor(if is_active {
                    Color::srgba(0.11, 0.25, 0.32, 0.98)
                } else {
                    Color::srgba(0.07, 0.11, 0.15, 0.90)
                }),
                BorderColor::all(if is_active {
                    Color::srgb(0.35, 0.90, 0.98)
                } else {
                    colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.4)
                }),
            ))
            .with_children(|b| {
                b.spawn((
                    Text::new(label),
                    TextFont {
                        font: assets.font_titillium_semibold.clone(),
                        font_size: 13.0 * FONT_SCALE,
                        ..default()
                    },
                    TextColor(if is_active {
                        Color::srgb(0.75, 0.97, 1.0)
                    } else {
                        colors::TRUCKUI_TEXT_COLOR.with_alpha(0.8)
                    }),
                ));
            });
        }
    });
}

pub(crate) fn compact_player_tag(full: &str) -> String {
    full.split([' ', '.'])
        .rfind(|s| !s.is_empty())
        .unwrap_or(full)
        .to_string()
}

pub(crate) fn room_label_font_size(width_tiles: u32) -> f32 {
    let base = 10.5_f32;
    let scaled = if width_tiles <= 2 { base * 0.78 } else { base };
    scaled.clamp(7.5, 11.0)
}

fn spawn_canvas_text_at(
    parent: &mut ChildSpawnerCommands,
    assets: &TruckUiAssets,
    text: &str,
    font_size: f32,
    color: Color,
    cx: f32,
    cy: f32,
    bg: Option<Color>,
) {
    let approx_w = (text.len() as f32 * font_size * 0.56).max(20.0);
    let mut node_cmds = parent.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px((cx - approx_w * 0.5).max(2.0)),
            top: Val::Px((cy - font_size * 0.6).max(2.0)),
            padding: UiRect::axes(Val::Px(3.0), Val::Px(1.0)),
            ..default()
        },
        Pickable::IGNORE,
    ));
    if let Some(bg_col) = bg {
        node_cmds.insert(BackgroundColor(bg_col));
    }
    node_cmds.with_children(|n| {
        n.spawn((
            Text::new(text),
            TextFont {
                font: assets.font_titillium_regular.clone(),
                font_size: font_size * FONT_SCALE,
                ..default()
            },
            TextColor(color),
            TextLayout::new_with_no_wrap(),
            Pickable::IGNORE,
        ));
    });
}

fn gear_threshold_accent(
    thermometer: Option<&Thermometer>,
    emf: Option<&EMFMeter>,
    geiger: Option<&GeigerCounter>,
    recorder: Option<&Recorder>,
    is_on: bool,
) -> Option<(Color, String)> {
    if !is_on {
        return None;
    }
    if let Some(t) = thermometer {
        let c = kelvin_to_celsius(t.temp);
        let accent = if c < 0.0 { Some(COLOR_FREEZING) } else { None };
        return accent.map(|col| (col, format!("{c:.1}C")));
    }
    if let Some(m) = emf {
        if m.emf_level == EMFLevel::EMF5 {
            return Some((COLOR_EMF5, "EMF5".to_string()));
        }
        return None;
    }
    if let Some(g) = geiger {
        if g.sound_display >= 500.0 {
            return Some((COLOR_GEIGER_HIGH, format!("{:.0}CPM", g.sound_display)));
        }
        return None;
    }
    if let Some(r) = recorder
        && r.evp_recorded_count > 0
    {
        return Some((COLOR_EVP_CAPTURED, format!("EVP x{}", r.evp_recorded_count)));
    }
    None
}

fn hash_u64_pair(acc: &mut u64, val: u64) {
    *acc = acc.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ val;
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_map_canvas_and_overlays(
    mut commands: Commands,
    time: Res<Time>,
    assets: Res<TruckUiAssets>,
    blueprint: Res<StaticBlueprintData>,
    feed: Res<SelectedCameraFeed>,
    hover_state: Res<MapSensorHoverHighlight>,
    bt: Option<Res<BoardTopology>>,
    haunt_state: Option<Res<HauntState>>,
    q_lobby: Query<&LobbyInfo>,
    mut ui_state: ResMut<LocationMapUiState>,
    q_frame: Query<&ComputedNode, With<LocationMapCanvasFrame>>,
    mut q_img: Query<(&mut ImageNode, &mut Node), With<LocationMapBlueprintImage>>,
    q_static_overlay: Query<Entity, With<LocationMapStaticOverlay>>,
    q_dynamic_overlay: Query<Entity, With<LocationMapDynamicOverlay>>,
    q_players: Query<(
        Entity,
        &PlayerSprite,
        &Position,
        &Direction,
        Has<MainPlayer>,
        Has<InTruck>,
        Has<PlayerSpectating>,
    )>,
    q_gear: Query<(
        Entity,
        &GearKind,
        &Position,
        Option<&DeployedGear>,
        Option<&Toggleable>,
        Option<&ItemName>,
        Option<&Electronic>,
        Option<&Thermometer>,
        Option<&EMFMeter>,
        Option<&GeigerCounter>,
        Option<&Recorder>,
        Option<&MotionSensor>,
    )>,
) {
    let Some(active_floor) = ui_state.active_floor else {
        return;
    };
    let Some(floor) = blueprint.floors.get(&active_floor) else {
        return;
    };
    let Some(tex_handle) = blueprint.textures.get(&active_floor) else {
        return;
    };
    let Ok(frame_computed) = q_frame.single() else {
        return;
    };

    let logical_size = frame_computed.size() * frame_computed.inverse_scale_factor();
    if logical_size.x < 16.0 || logical_size.y < 16.0 {
        return;
    }

    let fit = compute_fit_rect(logical_size.x, logical_size.y, floor.tex_w, floor.tex_h);

    if let Ok((mut img_node, mut img_style)) = q_img.single_mut() {
        if img_node.image != *tex_handle {
            img_node.image = tex_handle.clone();
        }
        img_style.left = Val::Px(fit.left_px);
        img_style.top = Val::Px(fit.top_px);
        img_style.width = Val::Px(fit.width_px);
        img_style.height = Val::Px(fit.height_px);
    }

    // 1. Rebuild static room/stair/breaker/van labels only when floor or fit rect changes.
    let static_key = (
        active_floor,
        fit.left_px.round() as i32,
        fit.top_px.round() as i32,
        fit.width_px.round() as i32,
        fit.height_px.round() as i32,
    );
    if ui_state.last_static_overlay_key != Some(static_key)
        && let Ok(static_ent) = q_static_overlay.single()
    {
        ui_state.last_static_overlay_key = Some(static_key);
        commands.entity(static_ent).despawn_children();
        commands.entity(static_ent).with_children(|layer| {
            let min_x_px = fit.left_px + 22.0;
            let max_x_px = (fit.left_px + fit.width_px - 22.0).max(min_x_px);
            let min_y_px = fit.top_px + 10.0;
            let max_y_px = (fit.top_px + fit.height_px - 10.0).max(min_y_px);

            for room in &floor.rooms {
                let (cx, cy) = world_to_canvas(&fit, floor, room.centroid_xy.0, room.centroid_xy.1);
                spawn_canvas_text_at(
                    layer,
                    &assets,
                    &room.name.to_uppercase(),
                    room_label_font_size(room.width_tiles),
                    colors::TRUCKUI_TEXT_COLOR.with_alpha(0.65),
                    cx.clamp(min_x_px, max_x_px),
                    cy.clamp(min_y_px, max_y_px),
                    None,
                );
            }

            for stair in &floor.stairs {
                let (cx, cy) = world_to_canvas(&fit, floor, stair.x, stair.y);
                spawn_canvas_text_at(
                    layer,
                    &assets,
                    &stair.dest_label,
                    10.5,
                    Color::srgb(0.55, 0.90, 1.0),
                    cx.clamp(min_x_px, max_x_px),
                    cy.clamp(min_y_px, max_y_px),
                    Some(Color::srgba(0.05, 0.11, 0.16, 0.85)),
                );
            }

            for br in &floor.breakers {
                let (cx, cy) = world_to_canvas(&fit, floor, br.x as f32, br.y as f32);
                spawn_canvas_text_at(
                    layer,
                    &assets,
                    "PWR",
                    9.5,
                    Color::srgb(0.75, 0.88, 0.94),
                    cx.clamp(min_x_px, max_x_px),
                    (cy - 10.0).clamp(min_y_px, max_y_px),
                    Some(Color::srgba(0.06, 0.10, 0.14, 0.88)),
                );
            }

            if let Some((vx, vy)) = floor.van_pos {
                let (cx, cy) = world_to_canvas(&fit, floor, vx, vy);
                spawn_canvas_text_at(
                    layer,
                    &assets,
                    "[ VAN / STREET ]",
                    11.0,
                    Color::srgb(0.92, 0.72, 0.36),
                    cx.clamp(
                        fit.left_px + 54.0,
                        (fit.left_px + fit.width_px - 54.0).max(fit.left_px + 54.0),
                    ),
                    (cy + 22.0).clamp(min_y_px, max_y_px),
                    Some(Color::srgba(0.08, 0.10, 0.13, 0.92)),
                );
            }
        });
    }

    // 2. Collect dynamic gear and player items on `active_floor`.
    let elapsed = time.elapsed_secs();
    let stutter_tick = (elapsed / EMI_STUTTER_PERIOD_SECS).floor() as u64;
    let warning_intensity = haunt_state
        .as_deref()
        .map(|h| h.ghost_warning_intensity)
        .unwrap_or(0.0);
    let lobby_info = q_lobby.single().ok();

    let tmx_for_pos = |pos: &Position| -> i32 {
        let bz = pos.to_board_position().z;
        bt.as_deref()
            .map(|b| crate::activity::tmx_floor_for_z(&b.floor_z_map, bz))
            .unwrap_or(bz as i32)
    };

    struct MotionBeamOverlay {
        x: f32,
        y: f32,
        dir: [f32; 2],
        beam_len: f32,
        trip_pulse_t: Option<f32>, // 0.0..=1.0 over 3.0s after trip
    }
    let _now_secs = time.elapsed_secs_f64();
    let mut motion_beams: Vec<MotionBeamOverlay> = Vec::new();
    let mut gear_inputs = Vec::new();
    for (entity, kind, pos, deployed, tog, item_name, electronic, therm, emf, geiger, rec, ms) in
        &q_gear
    {
        let Some(dep) = deployed else {
            continue;
        };
        if tmx_for_pos(pos) != active_floor {
            continue;
        }
        let is_on = tog.is_some_and(|t| t.is_on);
        let elec_unstable =
            electronic.is_some_and(|e| is_emi_unstable(e.glitch_intensity, e.glitch_timer));
        let unstable = elec_unstable || (electronic.is_some() && warning_intensity > 0.55);
        let (jx, jy) = if unstable {
            compute_emi_jank_offset(entity.to_bits(), elapsed)
        } else {
            (0.0, 0.0)
        };
        let mut threshold = gear_threshold_accent(therm, emf, geiger, rec, is_on);
        if is_on && let Some(motion) = ms {
            let trip_pulse_t = motion.secs_since_trip.and_then(|dt| {
                if (0.0..=3.0).contains(&dt) {
                    Some(dt / 3.0)
                } else {
                    None
                }
            });
            if trip_pulse_t.is_some() {
                threshold = Some((crate::sensors::COLOR_MOTION_TRIP, "MOTION!".to_string()));
            }
            if !unstable && motion.effective_beam_len > 0.05 {
                motion_beams.push(MotionBeamOverlay {
                    x: pos.x + jx,
                    y: pos.y + jy,
                    dir: motion.beam_dir,
                    beam_len: motion.effective_beam_len,
                    trip_pulse_t,
                });
            }
        }
        let accent = threshold.as_ref().map(|(c, _)| *c);
        let reading_short = threshold.map(|(_, s)| s).unwrap_or_default();
        let display_name = feed
            .sources
            .iter()
            .find(|s| s.entity == entity)
            .map(|s| s.short_name.clone())
            .unwrap_or_else(|| {
                item_name
                    .map(|n| n.0.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| gear_short_badge(*kind).to_string())
            });

        gear_inputs.push(GearPinInput {
            entity,
            kind: *kind,
            badge: gear_short_badge(*kind).to_string(),
            display_name,
            x: pos.x + jx,
            y: pos.y + jy,
            dir: dep.direction,
            is_on,
            accent,
            reading_short,
            unstable,
        });
    }

    let clusters = cluster_gear_pins(&gear_inputs, CLUSTER_RADIUS_TILES);

    struct PlayerPinData {
        entity: Entity,
        short_name: String,
        color: Color,
        x: f32,
        y: f32,
        dir: Direction,
        is_main: bool,
        in_truck: bool,
        spectating: bool,
        unstable: bool,
    }
    let mut players_on_floor = Vec::new();
    for (entity, ps, pos, dir, is_main, in_truck, spectating) in &q_players {
        if tmx_for_pos(pos) != active_floor {
            continue;
        }
        let tint_idx = lobby_info
            .and_then(|li| li.players.iter().find(|p| p.player_uuid == ps.id))
            .map(|p| p.tint_color_index as usize)
            .unwrap_or(0);
        let unstable = !in_truck && !spectating && warning_intensity > 0.35;
        let (jx, jy) = if unstable {
            compute_emi_jank_offset(entity.to_bits(), elapsed)
        } else {
            (0.0, 0.0)
        };
        let full_name = generate_deterministic_name(ps.id);
        let short_name = compact_player_tag(&full_name);
        players_on_floor.push(PlayerPinData {
            entity,
            short_name,
            color: player_color(tint_idx),
            x: pos.x + jx,
            y: pos.y + jy,
            dir: *dir,
            is_main,
            in_truck,
            spectating,
            unstable,
        });
    }
    players_on_floor.sort_by_key(|p| p.entity.to_bits());

    // Fingerprint dynamic overlay state so we avoid despawning pins on idle frames (keeping hover/click solid).
    let mut dyn_key: u64 = 0x517C_C1B7_2722_0A95;
    hash_u64_pair(&mut dyn_key, active_floor as u64);
    hash_u64_pair(&mut dyn_key, fit.left_px.round() as u64);
    hash_u64_pair(&mut dyn_key, fit.top_px.round() as u64);
    hash_u64_pair(&mut dyn_key, fit.width_px.round() as u64);
    hash_u64_pair(&mut dyn_key, stutter_tick);
    hash_u64_pair(
        &mut dyn_key,
        feed.selected_entity.map(|e| e.to_bits()).unwrap_or(0),
    );
    for c in &clusters {
        hash_u64_pair(&mut dyn_key, c.items.len() as u64);
        hash_u64_pair(&mut dyn_key, (c.x * 4.0).round() as i64 as u64);
        hash_u64_pair(&mut dyn_key, (c.y * 4.0).round() as i64 as u64);
        for it in &c.items {
            hash_u64_pair(&mut dyn_key, it.entity.to_bits());
            hash_u64_pair(&mut dyn_key, u64::from(it.is_on));
            hash_u64_pair(&mut dyn_key, u64::from(it.unstable));
            hash_u64_pair(&mut dyn_key, (it.dir.dx * 8.0).round() as i64 as u64);
            hash_u64_pair(&mut dyn_key, (it.dir.dy * 8.0).round() as i64 as u64);
            hash_u64_pair(&mut dyn_key, u64::from(it.accent.is_some()));
        }
    }
    for p in &players_on_floor {
        hash_u64_pair(&mut dyn_key, p.entity.to_bits());
        hash_u64_pair(&mut dyn_key, (p.x * 4.0).round() as i64 as u64);
        hash_u64_pair(&mut dyn_key, (p.y * 4.0).round() as i64 as u64);
        hash_u64_pair(&mut dyn_key, (p.dir.dx * 8.0).round() as i64 as u64);
        hash_u64_pair(&mut dyn_key, (p.dir.dy * 8.0).round() as i64 as u64);
        hash_u64_pair(&mut dyn_key, u64::from(p.in_truck));
        hash_u64_pair(&mut dyn_key, u64::from(p.spectating));
        hash_u64_pair(&mut dyn_key, u64::from(p.unstable));
    }

    for mb in &motion_beams {
        hash_u64_pair(&mut dyn_key, (mb.beam_len * 4.0).round() as u64);
        hash_u64_pair(
            &mut dyn_key,
            mb.trip_pulse_t
                .map(|t| (t * 15.0).round() as u64 + 1)
                .unwrap_or(0),
        );
    }

    if ui_state.last_dynamic_key == Some(dyn_key) {
        return;
    }
    ui_state.last_dynamic_key = Some(dyn_key);

    let Ok(dyn_ent) = q_dynamic_overlay.single() else {
        return;
    };
    let selected_entity = feed.selected_entity;
    let hovered_entity = hover_state.hovered_entity;

    commands.entity(dyn_ent).despawn_children();
    commands.entity(dyn_ent).with_children(|layer| {
        // A. Videocam directional FOV cones (subtle wedge bars; emphasized when selected).
        for g in &gear_inputs {
            if g.kind != GearKind::Videocam {
                continue;
            }
            let (cx, cy) = world_to_canvas(&fit, floor, g.x, g.y);
            let is_sel = selected_entity == Some(g.entity);
            let base_angle = f32::atan2(-g.dir.dy, g.dir.dx);
            let cone_len =
                (fit.scale_px_per_tile * if is_sel { 3.2 } else { 2.3 }).clamp(18.0, 56.0);
            let cone_alpha = if is_sel { 0.34 } else { 0.16 };
            let cone_color = if g.is_on {
                Color::srgba(0.25, 0.95, 0.65, cone_alpha)
            } else {
                Color::srgba(0.35, 0.85, 0.95, cone_alpha)
            };

            for spread in [-0.28_f32, 0.0, 0.28] {
                let ang = base_angle + spread;
                let ray_len = cone_len * if spread == 0.0 { 1.0 } else { 0.92 };
                let mid_x = cx + ang.cos() * (ray_len * 0.5);
                let mid_y = cy + ang.sin() * (ray_len * 0.5);
                let thickness = if spread == 0.0 { 3.0 } else { 2.0 };
                layer.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(mid_x - ray_len * 0.5),
                        top: Val::Px(mid_y - thickness * 0.5),
                        width: Val::Px(ray_len),
                        height: Val::Px(thickness),
                        ..default()
                    },
                    UiTransform::from_rotation(Rot2::radians(ang)),
                    BackgroundColor(cone_color),
                    Pickable::IGNORE,
                ));
            }
        }

        // A2. MotionSensor dashed cyan IR laser lines + 3.0s expanding trip pulse ring.
        for mb in &motion_beams {
            let (cx, cy) = world_to_canvas(&fit, floor, mb.x, mb.y);
            let ang = f32::atan2(-mb.dir[1], mb.dir[0]);
            let total_px = (mb.beam_len * fit.scale_px_per_tile).max(6.0);
            let dash_px = 6.0_f32;
            let gap_px = 4.0_f32;
            let step_px = dash_px + gap_px;
            let laser_color = if let Some(t) = mb.trip_pulse_t {
                let flash = 1.0 - t * 0.5;
                Color::srgba(0.35, 0.98, 0.72, 0.85 * flash)
            } else {
                Color::srgba(0.30, 0.90, 0.95, 0.55)
            };

            let mut d = 4.0_f32;
            while d < total_px {
                let seg_len = dash_px.min(total_px - d);
                let mid_d = d + seg_len * 0.5;
                let mx = cx + ang.cos() * mid_d;
                let my = cy + ang.sin() * mid_d;
                layer.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(mx - seg_len * 0.5),
                        top: Val::Px(my - 1.0),
                        width: Val::Px(seg_len),
                        height: Val::Px(2.0),
                        ..default()
                    },
                    UiTransform::from_rotation(Rot2::radians(ang)),
                    BackgroundColor(laser_color),
                    Pickable::IGNORE,
                ));
                d += step_px;
            }

            if let Some(t) = mb.trip_pulse_t {
                let ring_dia = 18.0 + t * 28.0;
                let ring_alpha = (1.0 - t).clamp(0.0, 1.0) * 0.9;
                layer.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(cx - ring_dia * 0.5),
                        top: Val::Px(cy - ring_dia * 0.5),
                        width: Val::Px(ring_dia),
                        height: Val::Px(ring_dia),
                        border: UiRect::all(Val::Px(2.0)),
                        border_radius: BorderRadius::all(Val::Percent(50.0)),
                        ..default()
                    },
                    BorderColor::all(Color::srgba(0.98, 0.82, 0.28, ring_alpha)),
                    BackgroundColor(Color::NONE),
                    Pickable::IGNORE,
                ));
            }
        }

        // B. Clustered Deployed Gear Pins.
        for cluster in &clusters {
            let (cx, cy) = world_to_canvas(&fit, floor, cluster.x, cluster.y);
            let entities: Vec<Entity> = cluster.items.iter().map(|i| i.entity).collect();
            let selectable_cam = cluster
                .items
                .iter()
                .find(|i| i.kind == GearKind::Videocam)
                .map(|i| i.entity);
            let is_selected = selected_entity.is_some_and(|s| entities.contains(&s));
            let is_hovered = hovered_entity.is_some_and(|h| entities.contains(&h));
            let any_unstable = cluster.items.iter().any(|i| i.unstable);

            let base_ring_color = if is_selected {
                COLOR_PIN_SELECTED
            } else if let Some(acc) = cluster.items.iter().find_map(|i| i.accent) {
                acc
            } else if selectable_cam.is_some() {
                Color::srgb(0.38, 0.86, 0.95)
            } else {
                colors::TRUCKUI_ACCENT_COLOR.with_alpha(0.85)
            };
            let ring_color = if is_hovered {
                COLOR_PIN_HOVER
            } else {
                base_ring_color
            };

            let badge_text = if cluster.items.len() == 1 {
                cluster.items[0].badge.clone()
            } else {
                format!("+{}", cluster.items.len())
            };
            let badge_w = if cluster.items.len() == 1 { 32.0 } else { 26.0 };
            let badge_h = 18.0;
            let has_tooltip = cluster.items.len() > 1;

            layer
                .spawn((
                    Button,
                    LocationMapClusterPin {
                        entities,
                        selectable_cam,
                        has_tooltip,
                        base_ring_color,
                        is_selected,
                    },
                    Interaction::None,
                    Pickable::default(),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(cx - badge_w * 0.5),
                        top: Val::Px(cy - badge_h * 0.5),
                        min_width: Val::Px(badge_w),
                        height: Val::Px(badge_h),
                        padding: UiRect::axes(Val::Px(3.0), Val::Px(1.0)),
                        border: UiRect::all(Val::Px(if is_selected { 2.0 } else { 1.5 })),
                        border_radius: BorderRadius::all(Val::Px(3.0)),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        ..default()
                    },
                    BackgroundColor(COLOR_PIN_BG),
                    BorderColor::all(ring_color),
                ))
                .with_children(|pin| {
                    pin.spawn((
                        LocationMapClusterBadgeText,
                        Text::new(badge_text),
                        TextFont {
                            font: assets.font_titillium_semibold.clone(),
                            font_size: 10.5 * FONT_SCALE,
                            ..default()
                        },
                        TextColor(ring_color),
                        Pickable::IGNORE,
                    ));

                    if is_selected {
                        pin.spawn((
                            LocationMapReticle,
                            Node {
                                position_type: PositionType::Absolute,
                                left: Val::Px(-5.0),
                                top: Val::Px(-5.0),
                                right: Val::Px(-5.0),
                                bottom: Val::Px(-5.0),
                                border: UiRect::all(Val::Px(1.5)),
                                border_radius: BorderRadius::all(Val::Px(4.0)),
                                ..default()
                            },
                            BorderColor::all(COLOR_PIN_SELECTED),
                            Pickable::IGNORE,
                        ));
                    }

                    if any_unstable {
                        pin.spawn((
                            Text::new("SIGNAL UNSTABLE"),
                            TextFont {
                                font: assets.font_titillium_semibold.clone(),
                                font_size: 8.5 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(COLOR_EMI_UNSTABLE),
                            TextLayout::new_with_no_wrap(),
                            Node {
                                position_type: PositionType::Absolute,
                                top: Val::Px(badge_h + 2.0),
                                left: Val::Px(-22.0),
                                ..default()
                            },
                            Pickable::IGNORE,
                        ));
                    }

                    if has_tooltip {
                        pin.spawn((
                            LocationMapClusterTooltip,
                            Node {
                                display: Display::None,
                                position_type: PositionType::Absolute,
                                left: Val::Px(badge_w + 4.0),
                                top: Val::Px(-2.0),
                                flex_direction: FlexDirection::Column,
                                padding: UiRect::axes(Val::Px(5.0), Val::Px(3.0)),
                                border: UiRect::all(Val::Px(1.0)),
                                row_gap: Val::Px(1.0),
                                ..default()
                            },
                            BackgroundColor(Color::srgba(0.04, 0.07, 0.10, 0.98)),
                            BorderColor::all(COLOR_PIN_HOVER),
                            ZIndex(30),
                            Pickable::IGNORE,
                        ))
                        .with_children(|tip| {
                            for it in &cluster.items {
                                let line = if it.reading_short.is_empty() {
                                    it.display_name.clone()
                                } else {
                                    format!("{}: {}", it.display_name, it.reading_short)
                                };
                                tip.spawn((
                                    Text::new(line),
                                    TextFont {
                                        font: assets.font_titillium_regular.clone(),
                                        font_size: 10.0 * FONT_SCALE,
                                        ..default()
                                    },
                                    TextColor(it.accent.unwrap_or(colors::TRUCKUI_TEXT_COLOR)),
                                    Pickable::IGNORE,
                                ));
                            }
                        });
                    }
                });
        }

        // C. Player Transponder Pins.
        for p in &players_on_floor {
            let (cx, cy) = world_to_canvas(&fit, floor, p.x, p.y);
            let is_selected = selected_entity == Some(p.entity);
            let can_watch = !p.is_main && !p.spectating;
            let dot_color = if p.spectating {
                Color::srgba(0.16, 0.05, 0.05, 0.92)
            } else if p.in_truck {
                p.color.with_alpha(0.75)
            } else {
                p.color
            };
            let border_color = if is_selected {
                COLOR_PIN_SELECTED
            } else if p.spectating {
                Color::srgba(0.98, 0.42, 0.42, 0.95)
            } else {
                Color::srgba(0.95, 0.98, 1.0, 0.9)
            };
            let angle = f32::atan2(-p.dir.dy, p.dir.dx);

            layer
                .spawn((
                    Button,
                    LocationMapPlayerPin {
                        entity: p.entity,
                        can_watch_bodycam: can_watch,
                    },
                    Interaction::None,
                    Pickable::default(),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(cx - 8.0),
                        top: Val::Px(cy - 8.0),
                        width: Val::Px(16.0),
                        height: Val::Px(16.0),
                        border: UiRect::all(Val::Px(if is_selected { 2.0 } else { 1.5 })),
                        border_radius: BorderRadius::all(Val::Px(8.0)),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        ..default()
                    },
                    BackgroundColor(dot_color),
                    BorderColor::all(border_color),
                ))
                .with_children(|pin| {
                    // Live facing arrow/chevron aligned with Direction
                    if !p.spectating {
                        pin.spawn((
                            Text::new(">"),
                            TextFont {
                                font: assets.font_titillium_semibold.clone(),
                                font_size: 11.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(Color::srgb(0.04, 0.07, 0.10)),
                            UiTransform::from_rotation(Rot2::radians(angle)),
                            Pickable::IGNORE,
                        ));
                    } else {
                        pin.spawn((
                            Text::new("X"),
                            TextFont {
                                font: assets.font_titillium_semibold.clone(),
                                font_size: 12.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(Color::srgba(0.98, 0.42, 0.42, 0.98)),
                            Pickable::IGNORE,
                        ));
                    }

                    if is_selected {
                        pin.spawn((
                            LocationMapReticle,
                            Node {
                                position_type: PositionType::Absolute,
                                left: Val::Px(-4.0),
                                top: Val::Px(-4.0),
                                right: Val::Px(-4.0),
                                bottom: Val::Px(-4.0),
                                border: UiRect::all(Val::Px(1.5)),
                                border_radius: BorderRadius::all(Val::Px(12.0)),
                                ..default()
                            },
                            BorderColor::all(COLOR_PIN_SELECTED),
                            Pickable::IGNORE,
                        ));
                    }

                    let tag = if p.spectating {
                        format!("{} [DOWN]", p.short_name)
                    } else if p.in_truck {
                        format!("{} (VAN)", p.short_name)
                    } else {
                        p.short_name.clone()
                    };
                    let approx_tag_w = (tag.len() as f32 * 10.0 * 0.56).max(20.0) + 6.0 * UI_SCALE;
                    pin.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            bottom: Val::Px(24.0),
                            left: Val::Px(8.0 - approx_tag_w * 0.5),
                            padding: UiRect::axes(Val::Px(3.0 * UI_SCALE), Val::Px(1.0 * UI_SCALE)),
                            border_radius: BorderRadius::all(Val::Px(2.0 * UI_SCALE)),
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.031, 0.051, 0.075, 0.85)),
                        Pickable::IGNORE,
                    ))
                    .with_children(|pill| {
                        pill.spawn((
                            Text::new(tag),
                            TextFont {
                                font: assets.font_titillium_semibold.clone(),
                                font_size: 10.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(if p.spectating {
                                colors::TRUCKUI_TEXT_COLOR.with_alpha(0.5)
                            } else {
                                Color::srgb(0.92, 0.97, 1.0)
                            }),
                            TextLayout::new_with_no_wrap(),
                            Pickable::IGNORE,
                        ));
                    });

                    if p.unstable {
                        pin.spawn((
                            Text::new("SIGNAL UNSTABLE"),
                            TextFont {
                                font: assets.font_titillium_semibold.clone(),
                                font_size: 8.5 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(COLOR_EMI_UNSTABLE),
                            TextLayout::new_with_no_wrap(),
                            Node {
                                position_type: PositionType::Absolute,
                                top: Val::Px(18.0),
                                left: Val::Px(-28.0),
                                ..default()
                            },
                            Pickable::IGNORE,
                        ));
                    }
                });
        }
    });
}

/// Handles hover cross-highlight, cluster tooltips, pin picking, double-click to watch feed,
/// and subtle reticle pulse without rebuilding UI nodes.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_map_pin_interactions(
    time: Res<Time>,
    mut feed: ResMut<SelectedCameraFeed>,
    mut tab_switch: ResMut<PendingTruckTabSwitch>,
    mut hover_state: ResMut<MapSensorHoverHighlight>,
    mut ui_state: ResMut<LocationMapUiState>,
    mut prev_map_hovered: Local<Option<Entity>>,
    mut q_clusters: Query<(
        Ref<Interaction>,
        &LocationMapClusterPin,
        &Children,
        &mut BorderColor,
        &mut Node,
    )>,
    q_players: Query<(Ref<Interaction>, &LocationMapPlayerPin)>,
    mut q_badge_texts: Query<
        &mut TextColor,
        (
            With<LocationMapClusterBadgeText>,
            Without<LocationMapClusterPin>,
        ),
    >,
    mut q_tooltips: Query<
        &mut Node,
        (
            With<LocationMapClusterTooltip>,
            Without<LocationMapClusterPin>,
        ),
    >,
    mut q_reticles: Query<
        &mut BorderColor,
        (With<LocationMapReticle>, Without<LocationMapClusterPin>),
    >,
) {
    let now = time.elapsed_secs_f64();

    // Pulse selected reticle alpha smoothly.
    let pulse = 0.55 + 0.45 * (time.elapsed_secs() * 5.0).sin().abs();
    for mut border in &mut q_reticles {
        *border = BorderColor::all(COLOR_PIN_SELECTED.with_alpha(pulse));
    }

    let mut hovered_from_map: Option<Entity> = None;

    for (interaction, pin, children, _, _) in &q_clusters {
        let is_hov = matches!(*interaction, Interaction::Hovered | Interaction::Pressed);
        if is_hov && hovered_from_map.is_none() {
            hovered_from_map = pin.entities.first().copied();
        }
        if pin.has_tooltip {
            for &child in children {
                if let Ok(mut tip_node) = q_tooltips.get_mut(child) {
                    let want = if is_hov { Display::Flex } else { Display::None };
                    if tip_node.display != want {
                        tip_node.display = want;
                    }
                }
            }
        }
        if interaction.is_changed()
            && *interaction == Interaction::Pressed
            && let Some(cam_ent) = pin.selectable_cam
        {
            feed.select_entity(cam_ent);
            let is_double = ui_state
                .last_click
                .is_some_and(|(e, t)| e == cam_ent && (now - t) <= DOUBLE_CLICK_WINDOW_SECS);
            if is_double {
                tab_switch.0 = Some(TabContents::CameraFeed);
                ui_state.last_click = None;
            } else {
                ui_state.last_click = Some((cam_ent, now));
            }
        }
    }

    for (interaction, pin) in &q_players {
        if interaction.is_changed() && *interaction == Interaction::Pressed && pin.can_watch_bodycam
        {
            feed.select_entity(pin.entity);
            let is_double = ui_state
                .last_click
                .is_some_and(|(e, t)| e == pin.entity && (now - t) <= DOUBLE_CLICK_WINDOW_SECS);
            if is_double {
                tab_switch.0 = Some(TabContents::CameraFeed);
                ui_state.last_click = None;
            } else {
                ui_state.last_click = Some((pin.entity, now));
            }
        }
    }

    if let Some(ent) = hovered_from_map {
        if hover_state.hovered_entity != Some(ent) {
            hover_state.hovered_entity = Some(ent);
        }
        *prev_map_hovered = Some(ent);
    } else if let Some(prev) = *prev_map_hovered {
        if hover_state.hovered_entity == Some(prev) {
            hover_state.hovered_entity = None;
        }
        *prev_map_hovered = None;
    }

    // Apply hover highlight in-place (works for both left-panel Sensors hover and map pin hover
    // without rebuilding overlay nodes).
    let hovered_entity = hover_state.hovered_entity;
    for (_, pin, children, mut border, mut node) in &mut q_clusters {
        let is_hovered = hovered_entity.is_some_and(|h| pin.entities.contains(&h));
        let ring_color = if is_hovered {
            COLOR_PIN_HOVER
        } else {
            pin.base_ring_color
        };
        *border = BorderColor::all(ring_color);
        // Keep border thickness tied only to selection (not hover) so layout doesn't shift
        // under the cursor and oscillate Interaction::Hovered <-> Interaction::None every frame.
        let want_border = UiRect::all(Val::Px(if pin.is_selected { 2.0 } else { 1.5 }));
        if node.border != want_border {
            node.border = want_border;
        }
        for &child in children {
            if let Ok(mut text_color) = q_badge_texts.get_mut(child)
                && text_color.0 != ring_color
            {
                text_color.0 = ring_color;
            }
        }
    }
}

#[allow(dead_code)]
pub(crate) fn tab_kind() -> TabContents {
    TabContents::LocationMap
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<StaticBlueprintData>()
        .init_resource::<LocationMapUiState>()
        .add_systems(OnExit(UIContextState::InGame), reset_location_map_state)
        .add_systems(
            OnEnter(InGameUiState::Truck),
            mark_location_map_dirty_on_truck_enter,
        )
        .add_systems(
            Update,
            (
                ensure_static_blueprints_built,
                update_floor_selection_and_bar,
                update_map_canvas_and_overlays,
                handle_map_pin_interactions,
            )
                .chain()
                .run_if(in_state(InGameUiState::Truck))
                .run_if(in_state(SimulationState::Ready)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use unspatial_core::boardposition::BoardPosition;

    fn test_board_topology() -> BoardTopology {
        let mut bt = BoardTopology::from_world(&mut World::new());
        bt.map_size = (24, 24, 2);
        bt.floor_z_map.insert(-1, 0);
        bt.floor_z_map.insert(0, 1);
        bt.z_floor_map.insert(0, -1);
        bt.z_floor_map.insert(1, 0);
        bt.map_path = "test_map.tmx".to_string();
        bt
    }

    #[test]
    fn static_blueprint_excludes_live_spoilers_and_renders_rgba() {
        let bt = test_board_topology();
        let bcf = BoardCollisionField::default();
        let mut rt = RoomTopology::default();

        // Build a 6x6 Foyer room on z=1 (TMX F0).
        for x in 6..=11 {
            for y in 6..=11 {
                rt.room_tiles
                    .insert(BoardPosition { x, y, z: 1 }, "Foyer".to_string());
            }
        }

        let mut behaviors = vec![
            StaticBehaviorInput {
                x: 8,
                y: 5,
                z: 1,
                is_door: true,
                is_breaker: false,
                is_wall: false,
                stair_offset: 0,
                orientation: Orientation::None,
            },
            StaticBehaviorInput {
                x: 6,
                y: 11,
                z: 1,
                is_door: false,
                is_breaker: true,
                is_wall: false,
                stair_offset: 0,
                orientation: Orientation::None,
            },
            StaticBehaviorInput {
                x: 10,
                y: 10,
                z: 1,
                is_door: false,
                is_breaker: false,
                is_wall: false,
                stair_offset: -1,
                orientation: Orientation::XAxis,
            },
        ];
        // Surround with wall tiles except door at (8, 5).
        for x in 5..=12 {
            for y in [5_i64, 12] {
                if !(x == 8 && y == 5) {
                    behaviors.push(StaticBehaviorInput {
                        x,
                        y,
                        z: 1,
                        is_door: false,
                        is_breaker: false,
                        is_wall: true,
                        stair_offset: 0,
                        orientation: Orientation::None,
                    });
                }
            }
        }

        let floors = build_static_blueprint_floors(&bt, &bcf, &rt, &[(8.0, 2.0, 1)], &behaviors);
        let f0 = floors.get(&0).expect("ground floor F0 should exist");
        assert_eq!(f0.doors.len(), 1);
        assert_eq!(f0.breakers.len(), 1);
        assert_eq!(f0.stairs.len(), 1);
        assert_eq!(f0.stairs[0].dest_label, "v B1");
        assert_eq!(f0.van_pos, Some((8.0, 2.0)));
    }

    #[test]
    fn stair_2x2_footprint_expands_for_xaxis_and_yaxis_without_overwriting_walls() {
        let mut bt = BoardTopology {
            map_size: (20, 20, 2),
            origin: (0, 0, 0),
            ambient_temp: 293.15,
            floor_z_map: Default::default(),
            z_floor_map: Default::default(),
            floor_mapping: unboard_core::types::floor::FloorLevelMapping {
                floor_to_z: Default::default(),
                z_to_floor: Default::default(),
                floor_display_names: Default::default(),
                ghost_attracting_objects: Default::default(),
                ghost_repelling_objects: Default::default(),
            },
            map_path: "test.tmx".to_string(),
            level_ready_time: 0.0,
            mission_reward_base: 0,
            required_deposit: 0,
        };
        bt.floor_z_map.insert(0, 0);
        bt.floor_z_map.insert(1, 1);
        bt.z_floor_map.insert(0, 0);
        bt.z_floor_map.insert(1, 1);

        let bcf = BoardCollisionField::default();
        let mut rt = RoomTopology::default();
        for x in 1..=18 {
            for y in 1..=18 {
                rt.room_tiles
                    .insert(BoardPosition { x, y, z: 0 }, "Hall".to_string());
            }
        }

        let behaviors = vec![
            // XAxis stair going up: expands to {(4,4), (5,4), (4,5), (5,5)}, wall blocks (5,5).
            StaticBehaviorInput {
                x: 4,
                y: 4,
                z: 0,
                is_door: false,
                is_breaker: false,
                is_wall: false,
                stair_offset: 1,
                orientation: Orientation::XAxis,
            },
            StaticBehaviorInput {
                x: 5,
                y: 5,
                z: 0,
                is_door: false,
                is_breaker: false,
                is_wall: true,
                stair_offset: 0,
                orientation: Orientation::None,
            },
            // YAxis stair going down: expands to {(12,12), (12,11), (13,12), (13,11)}.
            StaticBehaviorInput {
                x: 12,
                y: 12,
                z: 0,
                is_door: false,
                is_breaker: false,
                is_wall: false,
                stair_offset: -1,
                orientation: Orientation::YAxis,
            },
        ];

        let floors = build_static_blueprint_floors(&bt, &bcf, &rt, &[], &behaviors);
        let f0 = floors.get(&0).expect("F0 should exist");
        let coords: BTreeSet<(i64, i64)> = f0.stair_tiles.iter().map(|t| (t.x, t.y)).collect();
        // XAxis: 3 tiles (wall at (5,5) preserved)
        assert!(coords.contains(&(4, 4)));
        assert!(coords.contains(&(5, 4)));
        assert!(coords.contains(&(4, 5)));
        assert!(!coords.contains(&(5, 5)));
        assert!(f0.wall_tiles.contains(&(5, 5)));
        // YAxis: full 2x2 footprint with vertical steps
        for p in [(12, 12), (12, 11), (13, 12), (13, 11)] {
            assert!(coords.contains(&p), "missing YAxis stair tile {p:?}");
        }
        let yaxis_tile = f0
            .stair_tiles
            .iter()
            .find(|t| (t.x, t.y) == (12, 12))
            .unwrap();
        assert!(!yaxis_tile.horizontal_steps);
        let xaxis_tile = f0
            .stair_tiles
            .iter()
            .find(|t| (t.x, t.y) == (4, 4))
            .unwrap();
        assert!(xaxis_tile.horizontal_steps);
    }

    #[test]
    fn adjacent_2x2_stairs_two_tiles_apart_merge_into_single_label() {
        let mut bt = BoardTopology {
            map_size: (20, 20, 2),
            origin: (0, 0, 0),
            ambient_temp: 293.15,
            floor_z_map: Default::default(),
            z_floor_map: Default::default(),
            floor_mapping: unboard_core::types::floor::FloorLevelMapping {
                floor_to_z: Default::default(),
                z_to_floor: Default::default(),
                floor_display_names: Default::default(),
                ghost_attracting_objects: Default::default(),
                ghost_repelling_objects: Default::default(),
            },
            map_path: "theatre.tmx".to_string(),
            level_ready_time: 0.0,
            mission_reward_base: 0,
            required_deposit: 0,
        };
        bt.floor_z_map.insert(0, 0);
        bt.floor_z_map.insert(1, 1);
        bt.z_floor_map.insert(0, 0);
        bt.z_floor_map.insert(1, 1);

        let bcf = BoardCollisionField::default();
        let mut rt = RoomTopology::default();
        for x in 1..=18 {
            for y in 1..=18 {
                rt.room_tiles
                    .insert(BoardPosition { x, y, z: 0 }, "Lobby".to_string());
            }
        }

        // Two XAxis stairs placed 2 tiles apart (like the Majestic Theatre grand staircase).
        let behaviors = vec![
            StaticBehaviorInput {
                x: 6,
                y: 8,
                z: 0,
                is_door: false,
                is_breaker: false,
                is_wall: false,
                stair_offset: 1,
                orientation: Orientation::XAxis,
            },
            StaticBehaviorInput {
                x: 8,
                y: 8,
                z: 0,
                is_door: false,
                is_breaker: false,
                is_wall: false,
                stair_offset: 1,
                orientation: Orientation::XAxis,
            },
        ];

        let floors = build_static_blueprint_floors(&bt, &bcf, &rt, &[], &behaviors);
        let f0 = floors.get(&0).expect("F0 should exist");
        assert_eq!(f0.stair_tiles.len(), 8);
        assert_eq!(f0.stairs.len(), 1);
        assert_eq!(f0.stairs[0].dest_label, "^ F1");
        assert!((f0.stairs[0].x - 7.5).abs() < 1e-4);
        assert!((f0.stairs[0].y - 8.5).abs() < 1e-4);
    }

    #[test]
    fn static_blueprint_renders_rgba_after_stair_expansion() {
        let mut bt = BoardTopology {
            map_size: (20, 20, 3),
            origin: (0, 0, 0),
            ambient_temp: 293.15,
            floor_z_map: Default::default(),
            z_floor_map: Default::default(),
            floor_mapping: unboard_core::types::floor::FloorLevelMapping {
                floor_to_z: Default::default(),
                z_to_floor: Default::default(),
                floor_display_names: Default::default(),
                ghost_attracting_objects: Default::default(),
                ghost_repelling_objects: Default::default(),
            },
            map_path: "test.tmx".to_string(),
            level_ready_time: 0.0,
            mission_reward_base: 0,
            required_deposit: 0,
        };
        bt.floor_z_map.insert(-1, 0);
        bt.floor_z_map.insert(0, 1);
        bt.floor_z_map.insert(1, 2);
        bt.z_floor_map.insert(0, -1);
        bt.z_floor_map.insert(1, 0);
        bt.z_floor_map.insert(2, 1);

        let bcf = BoardCollisionField::default();
        let mut rt = RoomTopology::default();
        for x in 6..=11 {
            for y in 6..=11 {
                rt.room_tiles
                    .insert(BoardPosition { x, y, z: 1 }, "Kitchen".to_string());
            }
        }
        let behaviors = vec![
            StaticBehaviorInput {
                x: 8,
                y: 5,
                z: 1,
                is_door: true,
                is_breaker: false,
                is_wall: false,
                stair_offset: 0,
                orientation: Orientation::None,
            },
            StaticBehaviorInput {
                x: 6,
                y: 11,
                z: 1,
                is_door: false,
                is_breaker: true,
                is_wall: false,
                stair_offset: 0,
                orientation: Orientation::None,
            },
            StaticBehaviorInput {
                x: 10,
                y: 10,
                z: 1,
                is_door: false,
                is_breaker: false,
                is_wall: false,
                stair_offset: -1,
                orientation: Orientation::XAxis,
            },
        ];
        let mut all_behaviors = behaviors;
        for x in 5..=12 {
            for y in [5_i64, 12] {
                if !(x == 8 && y == 5) {
                    all_behaviors.push(StaticBehaviorInput {
                        x,
                        y,
                        z: 1,
                        is_door: false,
                        is_breaker: false,
                        is_wall: true,
                        stair_offset: 0,
                        orientation: Orientation::None,
                    });
                }
            }
        }
        let floors =
            build_static_blueprint_floors(&bt, &bcf, &rt, &[(8.0, 2.0, 1)], &all_behaviors);
        let f0 = floors.get(&0).expect("ground floor F0 should exist");
        assert_eq!(f0.rooms.len(), 1);
        assert_eq!(f0.rooms[0].width_tiles, 6);

        let (w, h, rgba) = render_floor_blueprint_image(f0);
        assert_eq!(w, f0.width_tiles() * f0.tile_px);
        assert_eq!(h, f0.height_tiles() * f0.tile_px);
        assert_eq!(rgba.len(), (w * h * 4) as usize);

        let has_color = |target: [u8; 4]| rgba.as_chunks::<4>().0.contains(&target);
        assert!(has_color(RGBA_ROOM_FILL), "missing room fill pixels");
        assert!(has_color(RGBA_WALL_STROKE), "missing wall stroke pixels");
        assert!(has_color(RGBA_DOOR_JAMB), "missing static door jamb pixels");
        assert!(has_color(RGBA_BREAKER), "missing static breaker pixels");
        assert!(has_color(RGBA_VAN_BORDER), "missing van curb pixels");
        assert!(has_color(RGBA_STAIR_LIGHT), "missing stair stripe pixels");
    }

    #[test]
    fn compute_fit_rect_and_world_to_canvas_preserve_aspect_ratio() {
        // Wide container: 800x400 holding square 280x280 texture -> centered horizontally.
        let fit_wide = compute_fit_rect(800.0, 400.0, 280, 280);
        assert!((fit_wide.width_px - 400.0).abs() < 1e-3);
        assert!((fit_wide.height_px - 400.0).abs() < 1e-3);
        assert!((fit_wide.left_px - 200.0).abs() < 1e-3);
        assert!((fit_wide.top_px - 0.0).abs() < 1e-3);

        // Tall container: 400x800 holding 280x140 (2:1) texture -> centered vertically.
        let fit_tall = compute_fit_rect(400.0, 800.0, 280, 140);
        assert!((fit_tall.width_px - 400.0).abs() < 1e-3);
        assert!((fit_tall.height_px - 200.0).abs() < 1e-3);
        assert!((fit_tall.left_px - 0.0).abs() < 1e-3);
        assert!((fit_tall.top_px - 300.0).abs() < 1e-3);

        let floor = StaticBlueprintFloor {
            z: 0,
            tmx_floor: 0,
            min_x: 0,
            min_y: 0,
            max_x: 19,
            max_y: 9,
            tile_px: TILE_PX,
            tex_w: 280,
            tex_h: 140,
            room_tiles: BTreeSet::new(),
            wall_tiles: BTreeSet::new(),
            rooms: Vec::new(),
            doors: Vec::new(),
            stair_tiles: Vec::new(),
            stairs: Vec::new(),
            breakers: Vec::new(),
            van_pos: None,
        };

        let (px_min, py_max) = world_to_canvas(&fit_tall, &floor, -0.5, -0.5);
        let (px_max, py_min) = world_to_canvas(&fit_tall, &floor, 19.5, 9.5);
        assert!((px_min - fit_tall.left_px).abs() < 1e-3);
        assert!((px_max - (fit_tall.left_px + fit_tall.width_px)).abs() < 1e-3);
        assert!((py_min - fit_tall.top_px).abs() < 1e-3);
        assert!((py_max - (fit_tall.top_px + fit_tall.height_px)).abs() < 1e-3);
    }

    #[test]
    fn cluster_gear_pins_groups_within_1_5_tiles() {
        let mk = |bits: u64, x: f32, y: f32| GearPinInput {
            entity: Entity::from_bits(bits),
            kind: GearKind::EMFMeter,
            badge: "EMF".to_string(),
            display_name: "EMF".to_string(),
            x,
            y,
            dir: Direction::new_right(),
            is_on: true,
            accent: None,
            reading_short: String::new(),
            unstable: false,
        };
        let items = vec![mk(1, 5.0, 5.0), mk(2, 6.0, 5.5), mk(3, 8.0, 5.0)];
        let clusters = cluster_gear_pins(&items, CLUSTER_RADIUS_TILES);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].items.len(), 2);
        assert_eq!(clusters[1].items.len(), 1);
        assert_eq!(clusters[1].items[0].entity, Entity::from_bits(3));
    }

    #[test]
    fn floor_occupancy_counts_players_and_deployed_gear() {
        let players = vec![
            (0, false, false), // F0 field player
            (0, true, false),  // F0 in truck (excluded)
            (1, false, true),  // F1 spectating (excluded)
            (1, false, false), // F1 field player
            (1, false, false), // F1 field player
        ];
        let gear = vec![0, 0, -1, 1];
        let occ = extract_static_floor_occupancy(players, gear);
        assert_eq!(
            occ.get(&0).copied(),
            Some(FloorOccupancy {
                players: 1,
                deployed_gear: 2
            })
        );
        assert_eq!(
            occ.get(&1).copied(),
            Some(FloorOccupancy {
                players: 2,
                deployed_gear: 1
            })
        );
        assert_eq!(
            occ.get(&-1).copied(),
            Some(FloorOccupancy {
                players: 0,
                deployed_gear: 1
            })
        );
    }

    #[test]
    fn emi_jank_jitter_is_bounded_and_stutters_at_1_5_hz() {
        let ent = 0xDEAD_BEEF_1234_5678_u64;
        let p0 = compute_emi_jank_offset(ent, 0.10);
        let p1 = compute_emi_jank_offset(ent, 0.55);
        assert_eq!(
            p0, p1,
            "offset must hold steady within a ~0.667s stutter tick"
        );

        let mut changed = false;
        for step in 0..10 {
            let t = step as f32 * 0.70;
            let (dx, dy) = compute_emi_jank_offset(ent, t);
            assert!(
                dx.abs() <= EMI_MAX_JITTER_TILES + 1e-6 && dy.abs() <= EMI_MAX_JITTER_TILES + 1e-6,
                "jitter ({dx}, {dy}) exceeded +/-{EMI_MAX_JITTER_TILES}"
            );
            if (dx, dy) != p0 {
                changed = true;
            }
        }
        assert!(changed, "jitter must step across 1.5 Hz ticks");
    }

    #[test]
    fn compact_player_tag_handles_spaces_and_dots() {
        assert_eq!(compact_player_tag("R.H.Becky-Chol"), "Becky-Chol");
        assert_eq!(compact_player_tag("Lt. Ellen Ripley"), "Ripley");
        assert_eq!(compact_player_tag("Vega."), "Vega");
        assert_eq!(compact_player_tag("Solo"), "Solo");
    }

    #[test]
    fn narrow_room_label_font_size_scales_down_when_width_le_2() {
        assert!((room_label_font_size(1) - 10.5 * 0.78).abs() < 1e-4);
        assert!((room_label_font_size(2) - 10.5 * 0.78).abs() < 1e-4);
        assert!((room_label_font_size(3) - 10.5).abs() < 1e-4);
    }

    #[test]
    fn held_pin_press_registers_single_click_and_separate_clicks_trigger_double_click() {
        use crate::feed_selector::CameraFeedEntry;
        use unspatial_core::viewpoint::RemoteFeedKind;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<SelectedCameraFeed>();
        app.init_resource::<PendingTruckTabSwitch>();
        app.init_resource::<MapSensorHoverHighlight>();
        app.init_resource::<LocationMapUiState>();
        app.add_systems(Update, handle_map_pin_interactions);

        let cam_ent = app.world_mut().spawn_empty().id();
        let teammate_ent = app.world_mut().spawn_empty().id();
        {
            let mut feed = app.world_mut().resource_mut::<SelectedCameraFeed>();
            feed.sources = vec![
                CameraFeedEntry {
                    entity: cam_ent,
                    kind: RemoteFeedKind::Videocam,
                    label: "CAM 01".to_string(),
                    short_name: "CAM 01".to_string(),
                    position: Position::new_i64(1, 1, 0),
                    floor_z: 0,
                    tmx_floor: 0,
                    room_name: "Foyer".to_string(),
                    is_nv_on: false,
                    in_truck: false,
                    sort_id: 1,
                },
                CameraFeedEntry {
                    entity: teammate_ent,
                    kind: RemoteFeedKind::Bodycam,
                    label: "BODYCAM — Vega".to_string(),
                    short_name: "Vega".to_string(),
                    position: Position::new_i64(2, 2, 0),
                    floor_z: 0,
                    tmx_floor: 0,
                    room_name: "Foyer".to_string(),
                    is_nv_on: false,
                    in_truck: false,
                    sort_id: 2,
                },
            ];
            feed.selected_entity = None;
        }

        let tooltip_ent = app
            .world_mut()
            .spawn((
                LocationMapClusterTooltip,
                Node {
                    display: Display::None,
                    ..default()
                },
            ))
            .id();
        let cluster_pin = app
            .world_mut()
            .spawn((
                Interaction::None,
                LocationMapClusterPin {
                    entities: vec![cam_ent],
                    selectable_cam: Some(cam_ent),
                    base_ring_color: COLOR_PIN_HOVER,
                    is_selected: false,
                    has_tooltip: true,
                },
                BorderColor::all(COLOR_PIN_HOVER),
                Node::default(),
            ))
            .add_child(tooltip_ent)
            .id();

        let player_pin = app
            .world_mut()
            .spawn((
                Interaction::None,
                LocationMapPlayerPin {
                    entity: teammate_ent,
                    can_watch_bodycam: true,
                },
            ))
            .id();

        // Advance past initial frame so Interaction::None change flag clears.
        app.update();

        // 1. Cluster pin: hold Interaction::Pressed for 2 consecutive frames -> single click only!
        *app.world_mut().get_mut::<Interaction>(cluster_pin).unwrap() = Interaction::Pressed;
        app.update();
        assert_eq!(
            app.world().resource::<SelectedCameraFeed>().selected_entity,
            Some(cam_ent)
        );
        assert_eq!(app.world().resource::<PendingTruckTabSwitch>().0, None);
        assert_eq!(
            app.world().get::<Node>(tooltip_ent).unwrap().display,
            Display::Flex
        );

        // Frame 2 still held Pressed (no mutation) -> must NOT double-click, hover stays active.
        app.update();
        assert_eq!(app.world().resource::<PendingTruckTabSwitch>().0, None);
        assert_eq!(
            app.world().get::<Node>(tooltip_ent).unwrap().display,
            Display::Flex
        );

        // Release to Hovered, then press again -> separate double-click switches to CameraFeed!
        *app.world_mut().get_mut::<Interaction>(cluster_pin).unwrap() = Interaction::Hovered;
        app.update();
        *app.world_mut().get_mut::<Interaction>(cluster_pin).unwrap() = Interaction::Pressed;
        app.update();
        assert_eq!(
            app.world().resource::<PendingTruckTabSwitch>().0,
            Some(TabContents::CameraFeed)
        );

        // Reset tab switch and pin state, then verify the same behavior for player pins.
        app.world_mut().resource_mut::<PendingTruckTabSwitch>().0 = None;
        *app.world_mut().get_mut::<Interaction>(cluster_pin).unwrap() = Interaction::None;
        app.update();

        *app.world_mut().get_mut::<Interaction>(player_pin).unwrap() = Interaction::Pressed;
        app.update();
        assert_eq!(
            app.world().resource::<SelectedCameraFeed>().selected_entity,
            Some(teammate_ent)
        );
        assert_eq!(app.world().resource::<PendingTruckTabSwitch>().0, None);

        // Held second frame on player pin must NOT trigger tab switch.
        app.update();
        assert_eq!(app.world().resource::<PendingTruckTabSwitch>().0, None);

        // Release to Hovered, then second press triggers tab switch.
        *app.world_mut().get_mut::<Interaction>(player_pin).unwrap() = Interaction::Hovered;
        app.update();
        *app.world_mut().get_mut::<Interaction>(player_pin).unwrap() = Interaction::Pressed;
        app.update();
        assert_eq!(
            app.world().resource::<PendingTruckTabSwitch>().0,
            Some(TabContents::CameraFeed)
        );
    }

    #[test]
    fn hovered_unselected_cluster_pin_spawns_and_stays_at_1_5px_border() {
        use bevy::state::app::StatesPlugin;
        use bevy::window::WindowResolution;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.insert_resource(TruckUiAssets {
            font_londrina_light: Handle::default(),
            font_chakra_light: Handle::default(),
            font_titillium_regular: Handle::default(),
            font_titillium_semibold: Handle::default(),
            font_victor_semibold: Handle::default(),
        });
        app.init_resource::<SelectedCameraFeed>();
        app.init_resource::<PendingTruckTabSwitch>();
        app.init_resource::<MapSensorHoverHighlight>();
        app.init_resource::<LocationMapUiState>();
        app.init_resource::<RoomTopology>();
        app.init_resource::<Assets<Image>>();
        app.init_resource::<BoardTopology>();

        let mut bt = test_board_topology();
        bt.map_size = (12, 12, 2);
        let bcf = BoardCollisionField::default();
        let mut rt = RoomTopology::default();
        rt.room_tiles
            .insert(BoardPosition { x: 4, y: 4, z: 1 }, "Foyer".to_string());
        let floors = build_static_blueprint_floors(&bt, &bcf, &rt, &[], &[]);
        assert!(floors.contains_key(&0), "floor 0 should exist");
        app.insert_resource(bt);
        let mut textures = HashMap::new();
        textures.insert(0, Handle::default());
        app.insert_resource(StaticBlueprintData {
            map_path: "test_map.tmx".to_string(),
            floors_desc: vec![0],
            floors,
            textures,
        });
        app.insert_resource(LocationMapUiState {
            active_floor: Some(0),
            ..default()
        });
        app.add_systems(
            Update,
            (update_map_canvas_and_overlays, handle_map_pin_interactions).chain(),
        );

        app.world_mut().spawn(Window {
            resolution: WindowResolution::new(1280, 720),
            ..default()
        });
        app.world_mut().spawn((
            LocationMapCanvasFrame,
            ComputedNode {
                size: Vec2::new(400.0, 400.0),
                inverse_scale_factor: 1.0,
                ..default()
            },
        ));
        let overlay = app.world_mut().spawn(LocationMapDynamicOverlay).id();
        let sensor = app
            .world_mut()
            .spawn((
                DeployedGear {
                    direction: Direction::new_right(),
                },
                Position::new_i64(4, 4, 1),
                Toggleable { is_on: true },
                GearKind::EMFMeter,
            ))
            .id();

        // Pre-hover the unselected sensor before the cluster pin spawns.
        app.world_mut()
            .resource_mut::<MapSensorHoverHighlight>()
            .hovered_entity = Some(sensor);

        app.update();

        let children = app
            .world()
            .get::<Children>(overlay)
            .expect("overlay children");
        let pin = children
            .iter()
            .find(|&c| app.world().get::<LocationMapClusterPin>(c).is_some())
            .expect("cluster pin spawned");
        assert!(
            !app.world()
                .get::<LocationMapClusterPin>(pin)
                .unwrap()
                .is_selected
        );
        assert_eq!(
            app.world().get::<Node>(pin).unwrap().border,
            UiRect::all(Val::Px(1.5)),
            "hovered unselected cluster pin must spawn at 1.5px"
        );

        // Subsequent frame with active hover must keep border at 1.5px.
        app.update();
        assert_eq!(
            app.world().get::<Node>(pin).unwrap().border,
            UiRect::all(Val::Px(1.5)),
            "hovered unselected cluster pin must stay at 1.5px"
        );
    }

    #[test]
    fn adjacent_up_and_down_stair_anchors_never_clobber_each_other() {
        let bt = test_board_topology();
        let mut rt = RoomTopology::default();
        for x in 0..8 {
            for y in 0..8 {
                rt.room_tiles
                    .insert(BoardPosition { x, y, z: 1 }, "Hall".to_string());
            }
        }
        let bcf = BoardCollisionField::default();

        let up = StaticBehaviorInput {
            x: 3,
            y: 3,
            z: 1,
            is_door: false,
            is_breaker: false,
            is_wall: false,
            stair_offset: 1,
            orientation: Orientation::XAxis,
        };
        let down = StaticBehaviorInput {
            x: 4,
            y: 3,
            z: 1,
            is_door: false,
            is_breaker: false,
            is_wall: false,
            stair_offset: -1,
            orientation: Orientation::XAxis,
        };

        for order in [[up, down], [down, up]] {
            let floors = build_static_blueprint_floors(&bt, &bcf, &rt, &[], &order);
            let f0 = floors.get(&0).expect("floor 0");
            assert_eq!(
                f0.stair_tiles
                    .iter()
                    .find(|t| t.x == 3 && t.y == 3)
                    .map(|t| t.stair_offset),
                Some(1),
                "up stair anchor must stay +1"
            );
            assert_eq!(
                f0.stair_tiles
                    .iter()
                    .find(|t| t.x == 4 && t.y == 3)
                    .map(|t| t.stair_offset),
                Some(-1),
                "down stair anchor must stay -1"
            );
        }
    }
}
