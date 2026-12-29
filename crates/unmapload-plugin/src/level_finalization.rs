//! # Level Finalization Module
//!
//! This module handles post-load processing for levels, including:
//! - Rebuilding collision data
//! - Computing usable area statistics for the level

use bevy::prelude::*;
use bevy_platform::collections::HashMap;
use unbehavior_core::behavior::Behavior;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::roomdb::RoomTopology;
use unboard_core::utils::rebuild_collision_data;
use unmission_core::events::LevelReadyEvent;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;

/// Logs the usable haunted area once the map is fully hydrated.
fn log_usable_area_on_level_ready(
    bcf: Res<BoardCollisionField>,
    mut ev: MessageReader<LevelReadyEvent>,
    room_topology: Res<RoomTopology>,
) {
    if ev.is_empty() {
        return;
    }

    let _ = ev.read().last();

    // --- Calculate Usable Haunted Area ---
    let mut total_usable_area_m2 = 0.0;
    let mut area_per_floor: HashMap<i64, f32> = HashMap::new();
    let mut rooms_per_floor: HashMap<i64, HashMap<String, f32>> = HashMap::new();
    let tile_area = BoardPosition::area_per_tile_m2();

    // Calculate usable area for each floor and room (excluding solid walls)
    for bpos in room_topology.room_tiles.keys() {
        if let Some(cf) = bcf.0.get(bpos.ndidx()) {
            // Exclude static walls (opaque and not dynamic)
            if cf.see_through || cf.is_dynamic {
                // Get the floor and increment its area
                let floor_area = area_per_floor.entry(bpos.z).or_insert(0.0);
                *floor_area += tile_area;

                // Add to room area calculation, organized by floor
                if let Some(room_name) = room_topology.room_tiles.get(bpos) {
                    let floor_rooms = rooms_per_floor.entry(bpos.z).or_default();
                    let room_area = floor_rooms.entry(room_name.clone()).or_insert(0.0);
                    *room_area += tile_area;
                }

                total_usable_area_m2 += tile_area;
            }
        } else {
            warn!(
                "Tile at {:?} found in RoomTopology but not in behavior_field.",
                bpos
            );
        }
    }

    // Log area statistics for each floor and its rooms
    trace!("--- Usable Haunted Area Calculation ---");
    let mut sorted_floors: Vec<_> = area_per_floor.keys().collect();
    sorted_floors.sort();

    for floor_z in sorted_floors {
        trace!("--- Floor {} ---", floor_z);

        // Print rooms for this floor
        if let Some(floor_rooms) = rooms_per_floor.get(floor_z) {
            let mut sorted_rooms: Vec<_> = floor_rooms.keys().collect();
            sorted_rooms.sort();

            for room_name in sorted_rooms {
                if let Some(area) = floor_rooms.get(room_name) {
                    trace!("  Room '{}': {:.2} m²", room_name, area);
                }
            }
        }

        // Print floor total
        if let Some(area) = area_per_floor.get(floor_z) {
            trace!("  Floor {} Total: {:.2} m²", floor_z, area);
        }
    }

    trace!("Grand Total Usable Area: {:.2} m²", total_usable_area_m2);
    trace!("--------------------------------------");
}

/// Assigns interior room names to indoor staircase tiles (`stair_offset != 0`) that are
/// missing from `RoomTopology.room_tiles` (preventing players from treating indoor stairs as
/// "outside"). Genuine exterior/outdoor stairs without interior same-floor neighbors remain `None`.
pub(crate) fn assign_indoor_stair_room_tiles(
    map_size: (usize, usize, usize),
    bcf: &BoardCollisionField,
    room_topology: &mut RoomTopology,
) -> usize {
    let (mx, my, mz) = map_size;
    if mx == 0 || my == 0 || mz == 0 {
        return 0;
    }

    let initial_rooms = room_topology.room_tiles.clone();
    let mut unassigned_stairs: Vec<(BoardPosition, i32)> = Vec::new();
    for z in 0..mz {
        for y in 0..my {
            for x in 0..mx {
                let bpos = BoardPosition {
                    x: x as i64,
                    y: y as i64,
                    z: z as i64,
                };
                if initial_rooms.contains_key(&bpos) {
                    continue;
                }
                if let Some(cf) = bcf.0.get(bpos.ndidx())
                    && cf.stair_offset != 0
                {
                    unassigned_stairs.push((bpos, cf.stair_offset));
                }
            }
        }
    }

    if unassigned_stairs.is_empty() {
        return 0;
    }

    let pick_majority_room = |bpos: BoardPosition, map: &HashMap<BoardPosition, String>| {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let npos = BoardPosition {
                x: bpos.x + dx,
                y: bpos.y + dy,
                z: bpos.z,
            };
            if let Some(name) = map.get(&npos) {
                *counts.entry(name.as_str()).or_insert(0) += 1;
            }
        }
        let mut best: Option<(&str, usize)> = None;
        for (name, count) in counts {
            match best {
                None => best = Some((name, count)),
                Some((bname, bcount)) => {
                    if count > bcount || (count == bcount && name < bname) {
                        best = Some((name, count));
                    }
                }
            }
        }
        best.map(|(n, _)| n.to_string())
    };

    let mut assigned: HashMap<BoardPosition, (String, i32)> = HashMap::new();
    let mut remaining: Vec<(BoardPosition, i32)> = Vec::new();

    for (bpos, offset) in unassigned_stairs {
        let left = initial_rooms.contains_key(&BoardPosition {
            x: bpos.x - 1,
            y: bpos.y,
            z: bpos.z,
        });
        let right = initial_rooms.contains_key(&BoardPosition {
            x: bpos.x + 1,
            y: bpos.y,
            z: bpos.z,
        });
        let down = initial_rooms.contains_key(&BoardPosition {
            x: bpos.x,
            y: bpos.y - 1,
            z: bpos.z,
        });
        let up = initial_rooms.contains_key(&BoardPosition {
            x: bpos.x,
            y: bpos.y + 1,
            z: bpos.z,
        });
        let neighbor_count =
            usize::from(left) + usize::from(right) + usize::from(down) + usize::from(up);
        let has_opposite = (left && right) || (down && up);

        let dest_z = bpos.z + offset as i64;
        let has_dest_room = dest_z >= 0
            && dest_z < mz as i64
            && (-1..=1).any(|dy| {
                (-1..=1).any(|dx| {
                    initial_rooms.contains_key(&BoardPosition {
                        x: bpos.x + dx,
                        y: bpos.y + dy,
                        z: dest_z,
                    })
                })
            });

        if neighbor_count >= 1
            && (has_opposite || neighbor_count >= 2 || has_dest_room)
            && let Some(room) = pick_majority_room(bpos.clone(), &initial_rooms)
        {
            assigned.insert(bpos, (room, offset));
            continue;
        }
        remaining.push((bpos, offset));
    }

    // Propagate inside the same connected indoor stair footprint (e.g. inner tiles of a 2x3 stair)
    // without touching exterior stair components that failed the initial seed check.
    for _ in 0..3 {
        let mut next_remaining = Vec::new();
        let mut progressed = false;
        for (bpos, offset) in remaining {
            let mut found: Option<String> = None;
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                let npos = BoardPosition {
                    x: bpos.x + dx,
                    y: bpos.y + dy,
                    z: bpos.z,
                };
                if let Some((room, noff)) = assigned.get(&npos)
                    && *noff == offset
                {
                    found = Some(room.clone());
                    break;
                }
            }
            if let Some(room) = found {
                assigned.insert(bpos, (room, offset));
                progressed = true;
            } else {
                next_remaining.push((bpos, offset));
            }
        }
        remaining = next_remaining;
        if !progressed || remaining.is_empty() {
            break;
        }
    }

    let count = assigned.len();
    for (bpos, (room, _)) in assigned {
        room_topology.room_tiles.insert(bpos, room);
    }
    count
}

/// Rebuilds collision data after the level is fully loaded.
fn rebuild_collision_on_level_ready(
    bf: Res<BoardTopology>,
    mut bcf: ResMut<BoardCollisionField>,
    mut room_topology: ResMut<RoomTopology>,
    qt: Query<(Entity, &Position, &Behavior)>,
) {
    // Ensure the collision field is up to date first
    rebuild_collision_data(&bf, &mut bcf, &qt);
    let assigned = assign_indoor_stair_room_tiles(bf.map_size, &bcf, &mut room_topology);
    if assigned > 0 {
        debug!("Assigned {} indoor stair tile(s) to RoomTopology", assigned);
    }

    // Log completion
    debug!("Map collision data rebuilt");
}

pub(crate) fn app_setup(app: &mut App) {
    use unmission_core::events::LevelReadyEvent;

    app.add_systems(
        Update,
        (
            rebuild_collision_on_level_ready,
            log_usable_area_on_level_ready,
        )
            .chain()
            .run_if(bevy::prelude::on_message::<LevelReadyEvent>),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array3;
    use unboard_core::types::fielddata::CollisionFieldData;

    fn make_bcf(size: (usize, usize, usize)) -> BoardCollisionField {
        BoardCollisionField(Array3::from_elem(size, CollisionFieldData::default()))
    }

    #[test]
    fn indoor_stair_tiles_receive_adjacent_room_assignment() {
        let size = (6, 6, 2);
        let mut bcf = make_bcf(size);
        let mut rt = RoomTopology::default();

        // Floor 0 Foyer surrounding stair foot at (2..=3, 2)
        for (x, y) in [(1, 2), (4, 2), (2, 1), (3, 1)] {
            rt.room_tiles
                .insert(BoardPosition { x, y, z: 0 }, "Foyer".into());
        }
        // Floor 1 Hallway landing at (2, 2, 1)
        rt.room_tiles
            .insert(BoardPosition { x: 2, y: 2, z: 1 }, "Hallway".into());

        // Stair tiles missing RoomDef
        bcf.0[(2, 2, 0)].stair_offset = 1;
        bcf.0[(3, 2, 0)].stair_offset = 1;

        let count = assign_indoor_stair_room_tiles(size, &bcf, &mut rt);
        assert_eq!(count, 2);
        assert_eq!(
            rt.room_tiles
                .get(&BoardPosition { x: 2, y: 2, z: 0 })
                .map(String::as_str),
            Some("Foyer")
        );
        assert_eq!(
            rt.room_tiles
                .get(&BoardPosition { x: 3, y: 2, z: 0 })
                .map(String::as_str),
            Some("Foyer")
        );
    }

    #[test]
    fn exterior_outdoor_stairs_remain_unassigned() {
        let size = (8, 8, 2);
        let mut bcf = make_bcf(size);
        let mut rt = RoomTopology::default();

        // Upper room far from ground outdoor stair
        rt.room_tiles
            .insert(BoardPosition { x: 3, y: 3, z: 1 }, "Apartment".into());
        // Ground-floor exterior stair with zero same-floor interior room neighbors
        bcf.0[(2, 3, 0)].stair_offset = 1;
        bcf.0[(3, 3, 0)].stair_offset = 1;

        let count = assign_indoor_stair_room_tiles(size, &bcf, &mut rt);
        assert_eq!(count, 0);
        assert!(
            !rt.room_tiles
                .contains_key(&BoardPosition { x: 2, y: 3, z: 0 })
        );
        assert!(
            !rt.room_tiles
                .contains_key(&BoardPosition { x: 3, y: 3, z: 0 })
        );
    }

    #[test]
    fn already_assigned_stair_tile_keeps_its_room() {
        let size = (5, 5, 2);
        let mut bcf = make_bcf(size);
        let mut rt = RoomTopology::default();

        bcf.0[(2, 2, 0)].stair_offset = 1;
        rt.room_tiles
            .insert(BoardPosition { x: 2, y: 2, z: 0 }, "Stairwell".into());
        rt.room_tiles
            .insert(BoardPosition { x: 1, y: 2, z: 0 }, "Foyer".into());
        rt.room_tiles
            .insert(BoardPosition { x: 3, y: 2, z: 0 }, "Foyer".into());

        let count = assign_indoor_stair_room_tiles(size, &bcf, &mut rt);
        assert_eq!(count, 0);
        assert_eq!(
            rt.room_tiles
                .get(&BoardPosition { x: 2, y: 2, z: 0 })
                .map(String::as_str),
            Some("Stairwell")
        );
    }
}
