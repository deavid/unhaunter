use crate::resources::board_topology::{BoardCollisionField, BoardEntityField, BoardTopology};
use crate::resources::roomdb::RoomTopology;
use bevy::prelude::*;
use bevy_platform::collections::HashMap;
use ndarray::Array3;
use std::collections::VecDeque;
use unspatial_core::boardposition::BoardPosition;

/// Sentinel depth assigned to completely sealed interior tiles unreachable from exterior air.
pub const SEALED_INTERIOR_DEPTH: f32 = 32.0;

/// Precomputed 3D structural exposure grid baked once per map on `LevelReadyEvent`.
///
/// Consumed read-only by Lane 2 (3D rain/snow/splashes & window-spill lightning) and
/// Lane 3 (4-tap exterior weather audio bus & binaural door/window portals).
#[derive(Resource, Debug, Clone)]
pub struct TileWeatherExposure {
    pub map_size: (usize, usize, usize),
    pub open_sky: Array3<bool>,
    pub floors_above: Array3<u8>,
    pub interior_bfs_depth: Array3<f32>,
    /// Cached `(x, y)` coordinates with `open_sky == true`, keyed by `z as i32` plane index
    /// for O(1) precipitation spawn lookup in Lane 2.
    pub open_sky_tiles_by_floor: HashMap<i32, Vec<(i32, i32)>>,
    /// Exterior windows with outward-facing unit XY normal `(nx, ny)` pointing into exterior air.
    pub exterior_windows: Vec<(BoardPosition, Vec2)>,
}

impl Default for TileWeatherExposure {
    fn default() -> Self {
        Self {
            map_size: (0, 0, 0),
            open_sky: Array3::default((0, 0, 0)),
            floors_above: Array3::default((0, 0, 0)),
            interior_bfs_depth: Array3::default((0, 0, 0)),
            open_sky_tiles_by_floor: HashMap::new(),
            exterior_windows: Vec::new(),
        }
    }
}

impl TileWeatherExposure {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Returns `true` if `(x, y, z)` is walkable open sky with no upper structure or room margin.
    #[inline]
    pub fn is_open_sky(&self, x: i32, y: i32, z: i32) -> bool {
        let Some(idx) = self.checked_idx(x, y, z) else {
            return false;
        };
        self.open_sky[idx]
    }

    /// Returns the number of occupied upper floor levels above `(x, y, z)` (including `+2` basement penalty).
    #[inline]
    pub fn floors_above_at(&self, x: i32, y: i32, z: i32) -> u8 {
        let Some(idx) = self.checked_idx(x, y, z) else {
            return 0;
        };
        self.floors_above[idx]
    }

    /// Returns the shortest walkable/doorway BFS step distance from exterior air or `ExteriorDraftWindow`.
    #[inline]
    pub fn interior_depth_at(&self, x: i32, y: i32, z: i32) -> f32 {
        let Some(idx) = self.checked_idx(x, y, z) else {
            return 0.0;
        };
        self.interior_bfs_depth[idx]
    }

    #[inline]
    fn checked_idx(&self, x: i32, y: i32, z: i32) -> Option<(usize, usize, usize)> {
        if x < 0
            || y < 0
            || z < 0
            || x >= self.map_size.0 as i32
            || y >= self.map_size.1 as i32
            || z >= self.map_size.2 as i32
        {
            return None;
        }
        Some((x as usize, y as usize, z as usize))
    }

    /// Bakes `open_sky`, `floors_above`, `interior_bfs_depth`, `open_sky_tiles_by_floor`,
    /// and `exterior_windows` in `< 0.3 ms` for typical maps.
    ///
    /// When `structural_cover` is provided, only tiles marked `true` (actual floor/wall/door
    /// structure) count as overhead roof cover at `z_above`, ignoring dynamic entities like
    /// players, ghosts, or outdoor lamps.
    pub fn bake(
        &mut self,
        bf: &BoardTopology,
        bcf: &BoardCollisionField,
        bef: &BoardEntityField,
        room_topology: &RoomTopology,
        exterior_windows: Vec<(BoardPosition, Vec2)>,
        structural_cover: Option<&Array3<bool>>,
    ) {
        self.reset();
        let (mx, my, mz) = bf.map_size;
        if mx == 0
            || my == 0
            || mz == 0
            || bcf.0.dim() != (mx, my, mz)
            || bef.0.dim() != (mx, my, mz)
        {
            return;
        }

        self.map_size = (mx, my, mz);
        self.open_sky = Array3::from_elem((mx, my, mz), false);
        self.floors_above = Array3::from_elem((mx, my, mz), 0);
        self.interior_bfs_depth = Array3::from_elem((mx, my, mz), SEALED_INTERIOR_DEPTH);
        self.exterior_windows = exterior_windows;

        // 1. Bake open_sky, floors_above, and open_sky_tiles_by_floor.
        for z in 0..mz {
            let is_basement = bf.z_floor_map.get(&z).copied().unwrap_or(z as i32) < 0;
            let mut floor_open_tiles = Vec::new();

            for y in 0..my {
                for x in 0..mx {
                    let mut above_count: u8 = 0;
                    for z_above in (z + 1)..mz {
                        let bpos_above = BoardPosition {
                            x: x as i64,
                            y: y as i64,
                            z: z_above as i64,
                        };
                        let has_upper_entity = if let Some(cover) = structural_cover {
                            cover.get((x, y, z_above)).copied().unwrap_or(false)
                        } else {
                            !bef.0[(x, y, z_above)].is_empty()
                        };
                        let has_upper_room = room_topology.room_tiles.contains_key(&bpos_above);
                        if has_upper_entity || has_upper_room {
                            above_count = above_count.saturating_add(1);
                        }
                    }

                    let effective_floors_above = if is_basement {
                        above_count.saturating_add(2)
                    } else {
                        above_count
                    };
                    self.floors_above[(x, y, z)] = effective_floors_above;

                    if !bcf.0[(x, y, z)].player_free || above_count > 0 {
                        continue;
                    }

                    // 1-tile Chebyshev margin around any room tile (eaves & threshold shelter).
                    // TODO: RoomDef("Garden") remains excluded from rain for now
                    let mut near_room = false;
                    'margin: for dy in -1_i64..=1 {
                        for dx in -1_i64..=1 {
                            let nx = x as i64 + dx;
                            let ny = y as i64 + dy;
                            if nx < 0 || ny < 0 || nx >= mx as i64 || ny >= my as i64 {
                                continue;
                            }
                            let nb = BoardPosition {
                                x: nx,
                                y: ny,
                                z: z as i64,
                            };
                            if room_topology.room_tiles.contains_key(&nb) {
                                near_room = true;
                                break 'margin;
                            }
                        }
                    }

                    if !near_room {
                        self.open_sky[(x, y, z)] = true;
                        floor_open_tiles.push((x as i32, y as i32));
                    }
                }
            }

            if !floor_open_tiles.is_empty() {
                self.open_sky_tiles_by_floor
                    .insert(z as i32, floor_open_tiles);
            }
        }

        // 2. Multi-source BFS for interior_bfs_depth starting from exterior !room_tiles and ExteriorDraftWindow tiles.
        let mut queue: VecDeque<(usize, usize, usize)> = VecDeque::new();

        for z in 0..mz {
            for y in 0..my {
                for x in 0..mx {
                    let cf = &bcf.0[(x, y, z)];
                    if !(cf.player_free || cf.see_through) {
                        continue;
                    }
                    let bpos = BoardPosition {
                        x: x as i64,
                        y: y as i64,
                        z: z as i64,
                    };
                    if !room_topology.room_tiles.contains_key(&bpos) {
                        self.interior_bfs_depth[(x, y, z)] = 0.0;
                        queue.push_back((x, y, z));
                    }
                }
            }
        }

        for (wpos, _) in &self.exterior_windows {
            if let Some(idx) = wpos.ndidx_checked((mx, my, mz))
                && self.interior_bfs_depth[idx] > 0.0
            {
                self.interior_bfs_depth[idx] = 0.0;
                queue.push_back(idx);
            }
        }

        while let Some((cx, cy, cz)) = queue.pop_front() {
            let next_depth = self.interior_bfs_depth[(cx, cy, cz)] + 1.0;

            for (dx, dy) in [(-1_i64, 0), (1, 0), (0, -1), (0, 1)] {
                let nx = cx as i64 + dx;
                let ny = cy as i64 + dy;
                if nx < 0 || ny < 0 || nx >= mx as i64 || ny >= my as i64 {
                    continue;
                }
                let nidx = (nx as usize, ny as usize, cz);
                let cf = &bcf.0[nidx];
                if !(cf.player_free || cf.see_through || cf.is_dynamic) {
                    continue;
                }
                if next_depth < self.interior_bfs_depth[nidx] {
                    self.interior_bfs_depth[nidx] = next_depth;
                    queue.push_back(nidx);
                }
            }

            let stair_offset = bcf.0[(cx, cy, cz)].stair_offset;
            if stair_offset != 0 {
                let nz = cz as i64 + stair_offset as i64;
                if nz >= 0 && nz < mz as i64 {
                    let nidx = (cx, cy, nz as usize);
                    let cf = &bcf.0[nidx];
                    if (cf.player_free || cf.see_through || cf.is_dynamic)
                        && next_depth < self.interior_bfs_depth[nidx]
                    {
                        self.interior_bfs_depth[nidx] = next_depth;
                        queue.push_back(nidx);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::fielddata::CollisionFieldData;

    #[test]
    fn bake_computes_open_sky_chebyshev_margin_floors_above_and_bfs_depth() {
        let map_size = (8, 8, 3); // z=0 basement, z=1 ground, z=2 roof/upper
        let mut bf = BoardTopology {
            map_size,
            origin: (0, 0, 0),
            ambient_temp: 288.15,
            floor_z_map: Default::default(),
            z_floor_map: Default::default(),
            floor_mapping: crate::types::floor::FloorLevelMapping {
                floor_to_z: Default::default(),
                z_to_floor: Default::default(),
                floor_display_names: Default::default(),
                ghost_attracting_objects: Default::default(),
                ghost_repelling_objects: Default::default(),
            },
            map_path: "maps/test.tmx".to_string(),
            level_ready_time: 0.0,
            mission_reward_base: 0,
            required_deposit: 0,
        };
        bf.z_floor_map.insert(0, -1);
        bf.z_floor_map.insert(1, 0);
        bf.z_floor_map.insert(2, 1);

        let mut bcf =
            BoardCollisionField(Array3::from_elem(map_size, CollisionFieldData::default()));
        let mut bef = BoardEntityField(Array3::default(map_size));
        let mut rooms = RoomTopology::default();

        // Ground floor (z=1): walkable everywhere, house room at x=3..=6, y=3..=6.
        for y in 0..8 {
            for x in 0..8 {
                bcf.0[(x, y, 1)].player_free = true;
                bcf.0[(x, y, 1)].see_through = true;
            }
        }
        // Solid walls on perimeter of house (x=3..=6, y=3..=6) except window at (4, 3, 1).
        for y in 3..=6 {
            for x in 3..=6 {
                let is_perimeter = x == 3 || x == 6 || y == 3 || y == 6;
                if is_perimeter && !(x == 4 && y == 3) {
                    bcf.0[(x, y, 1)].player_free = false;
                    bcf.0[(x, y, 1)].see_through = false;
                }
                rooms.room_tiles.insert(
                    BoardPosition {
                        x: x as i64,
                        y: y as i64,
                        z: 1,
                    },
                    "LivingRoom".to_string(),
                );
            }
        }
        // Upper story covers only (5..=6, 5..=6, z=2)
        for y in 5..=6 {
            for x in 5..=6 {
                rooms.room_tiles.insert(
                    BoardPosition {
                        x: x as i64,
                        y: y as i64,
                        z: 2,
                    },
                    "Upstairs".to_string(),
                );
                bef.0[(x, y, 2)].push(Entity::from_bits(100));
            }
        }
        // Basement walkable at (4, 4, 0)
        bcf.0[(4, 4, 0)].player_free = true;
        bcf.0[(4, 4, 0)].see_through = true;
        rooms
            .room_tiles
            .insert(BoardPosition { x: 4, y: 4, z: 0 }, "Basement".to_string());

        let windows = vec![(BoardPosition { x: 4, y: 3, z: 1 }, Vec2::new(0.0, -1.0))];
        let mut exposure = TileWeatherExposure::default();
        exposure.bake(&bf, &bcf, &bef, &rooms, windows, None);

        // Far exterior yard tile (0, 0, 1) is open_sky.
        assert!(exposure.is_open_sky(0, 0, 1));
        assert_eq!(exposure.interior_depth_at(0, 0, 1), 0.0);

        // 1-tile Chebyshev margin around room (2, 2, 1) is sheltered (not open_sky).
        assert!(!exposure.is_open_sky(2, 2, 1));

        // Indoor ground floor under open sky (4, 4, 1) has floors_above == 0.
        assert!(!exposure.is_open_sky(4, 4, 1));
        assert_eq!(exposure.floors_above_at(4, 4, 1), 0);

        // Indoor ground floor under 2nd story (5, 5, 1) has floors_above == 1.
        assert_eq!(exposure.floors_above_at(5, 5, 1), 1);

        // Basement tile (4, 4, 0) under z=1 room gets +2 basement penalty -> >= 3.
        assert!(exposure.floors_above_at(4, 4, 0) >= 3);

        // BFS depth increases cleanly inward from exterior/window.
        assert_eq!(exposure.interior_depth_at(4, 3, 1), 0.0); // window
        assert_eq!(exposure.interior_depth_at(4, 4, 1), 1.0); // 1 step inside window
        assert_eq!(exposure.interior_depth_at(5, 5, 1), 3.0); // deeper inside room

        // Cached floor map contains (0, 0) on z=1 and does not contain (2, 2).
        let floor_tiles = exposure.open_sky_tiles_by_floor.get(&1).unwrap();
        assert!(floor_tiles.contains(&(0, 0)));
        assert!(!floor_tiles.contains(&(2, 2)));
    }

    #[test]
    fn non_structural_entity_above_does_not_block_open_sky_when_structural_cover_provided() {
        let map_size = (6, 6, 2);
        let bf = BoardTopology {
            map_size,
            origin: (0, 0, 0),
            ambient_temp: 288.15,
            floor_z_map: Default::default(),
            z_floor_map: Default::default(),
            floor_mapping: crate::types::floor::FloorLevelMapping {
                floor_to_z: Default::default(),
                z_to_floor: Default::default(),
                floor_display_names: Default::default(),
                ghost_attracting_objects: Default::default(),
                ghost_repelling_objects: Default::default(),
            },
            map_path: "maps/test.tmx".to_string(),
            level_ready_time: 0.0,
            mission_reward_base: 0,
            required_deposit: 0,
        };
        let mut bcf =
            BoardCollisionField(Array3::from_elem(map_size, CollisionFieldData::default()));
        bcf.0[(2, 2, 0)].player_free = true;
        let mut bef = BoardEntityField(Array3::default(map_size));
        // Place a non-structural entity (e.g. player/ghost/lamp) at (2, 2, 1).
        bef.0[(2, 2, 1)].push(Entity::from_bits(77));
        let rooms = RoomTopology::default();
        let structural_cover = Array3::from_elem(map_size, false);

        let mut exposure = TileWeatherExposure::default();
        exposure.bake(&bf, &bcf, &bef, &rooms, Vec::new(), Some(&structural_cover));
        assert!(
            exposure.is_open_sky(2, 2, 0),
            "dynamic/non-roof entity at z_above must not shelter exterior tile"
        );
        assert_eq!(exposure.floors_above_at(2, 2, 0), 0);
    }
}
