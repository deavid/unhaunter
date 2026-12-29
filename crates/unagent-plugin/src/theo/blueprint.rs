#![allow(dead_code)]
//! Pre-mission architectural blueprint & graph analysis for Theo v3.
//!
//! Represents strictly what a human investigator can read off the Van
//! floorplan monitor prior to entering the building:
//! - Room geometry (tiles, interior tiles, floor level, centroid, area)
//! - Static door connections (between rooms / exterior, **without** open/closed state)
//! - Static stair connections (between floors and rooms)
//! - Van-to-all-rooms transit centrality and natural transit spine
//! - Pure graph pathing, floor-grouped roam tours, halfway safe-room selection,
//!   and walkable floodfill queries
//!
//! Strictly forbidden here: dynamic door state, furniture, hiding spots,
//! breaker state, haunted objects, ghost breach, or ghost position.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashSet, VecDeque};

use bevy::prelude::*;
use unboard_core::resources::{board_topology::BoardCollisionField, roomdb::RoomTopology};
use unspatial_core::boardposition::BoardPosition;

/// Door traversal base hop penalty added to centroid distance.
const DOOR_HOP_COST: f32 = 1.0;
/// Base cost used for exterior-to-room door distance when one endpoint is `None`.
const EXTERIOR_DOOR_DIST: f32 = 1.0;
/// Extra cost for taking stairs so same-floor paths are preferred when comparable.
const STAIR_PENALTY_COST: f32 = 6.0;
/// Maximum number of top-centrality rooms retained in `transit_spine`.
const TRANSIT_SPINE_LIMIT: usize = 3;

const CARDINAL_OFFSETS: [(i64, i64); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// Static architectural summary of a single named room on the floorplan.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomNode {
    pub name: String,
    pub floor_z: i32,
    pub tiles: Vec<BoardPosition>,
    /// Tiles whose 4 cardinal neighbors `(±1, 0, z)` and `(0, ±1, z)` belong to the same room.
    pub interior_tiles: Vec<BoardPosition>,
    pub centroid: Vec2,
    pub area: usize,
    pub has_exterior_access: bool,
}

/// Static doorway edge between two rooms (or a room and the exterior `None`).
///
/// Intentionally omits `is_open` to preserve the fair-play blueprint contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoorEdge {
    pub id: u64,
    pub pos: BoardPosition,
    pub floor_z: i32,
    pub room_a: Option<String>,
    pub room_b: Option<String>,
}

/// Static stair edge linking an entry tile on `from_z` and a landing tile on `to_z`.
#[derive(Debug, Clone, PartialEq)]
pub struct StairEdge {
    pub id: u64,
    pub entry_pos: BoardPosition,
    pub landing_pos: BoardPosition,
    pub from_z: i32,
    pub to_z: i32,
    pub axis_dir: Vec2,
    pub room_a: Option<String>,
    pub room_b: Option<String>,
}

/// Lightweight static door input for pure blueprint construction without ECS queries.
#[derive(Debug, Clone, PartialEq)]
pub struct StaticDoorSpec {
    pub id: u64,
    pub pos: BoardPosition,
}

/// Lightweight static stair input for pure blueprint construction without ECS queries.
#[derive(Debug, Clone, PartialEq)]
pub struct StaticStairSpec {
    pub id: u64,
    pub entry_pos: BoardPosition,
    pub landing_pos: BoardPosition,
    pub axis_dir: Vec2,
}

/// Static open-archway edge linking two adjacent named rooms with no door entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPassageEdge {
    pub pos_a: BoardPosition,
    pub pos_b: BoardPosition,
    pub floor_z: i32,
    pub room_a: String,
    pub room_b: String,
}

/// Static open exterior archway connecting an unnamed exterior tile to a named room
/// with no door entity (e.g. `stage5a` Majestic Theatre front entrance).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExteriorPassageEdge {
    pub exterior_pos: BoardPosition,
    pub room_pos: BoardPosition,
    pub room: String,
    pub floor_z: i32,
}

/// One step along a room-level path produced by [`ArchitecturalBlueprint::shortest_room_path`].
#[derive(Debug, Clone, PartialEq)]
pub enum RoomPathStep {
    WalkThroughDoor {
        door: DoorEdge,
        dest_room: Option<String>,
        dest_floor: i32,
    },
    WalkOpenPassage {
        pos: BoardPosition,
        dest_room: String,
        dest_floor: i32,
    },
    WalkExteriorPassage {
        pos: BoardPosition,
        dest_room: Option<String>,
        dest_floor: i32,
    },
    TakeStair {
        stair: StairEdge,
        dest_room: Option<String>,
        dest_floor: i32,
    },
}

/// Pre-mission architectural floorplan & graph analysis resource.
#[derive(Resource, Clone, Debug, Default)]
pub struct ArchitecturalBlueprint {
    pub van_pos: Option<BoardPosition>,
    pub map_size: (usize, usize, usize),
    pub rooms: BTreeMap<String, RoomNode>,
    pub doors: Vec<DoorEdge>,
    pub open_passages: Vec<OpenPassageEdge>,
    pub exterior_passages: Vec<ExteriorPassageEdge>,
    pub stairs: Vec<StairEdge>,
    /// Van-to-all-rooms shortest-path betweenness centrality, normalized to `0.0..=1.0`.
    pub transit_centrality: BTreeMap<String, f32>,
    /// Top 2–3 highest-centrality rooms ordered by centrality desc, then name asc.
    pub transit_spine: Vec<String>,
}

/// Floor-scoped graph node so unnamed exterior/landing tiles on different floors never merge.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum GraphNode {
    Room(String),
    Unnamed(i32),
}

impl GraphNode {
    fn for_room(room: Option<&str>, floor_z: i32) -> Self {
        match room {
            Some(name) => Self::Room(name.to_string()),
            None => Self::Unnamed(floor_z),
        }
    }

    fn into_room_name(self) -> Option<String> {
        match self {
            Self::Room(name) => Some(name),
            Self::Unnamed(_) => None,
        }
    }
}

/// Internal graph edge used during Dijkstra shortest-path search.
#[derive(Clone)]
enum GraphEdge {
    Door {
        door: DoorEdge,
        neighbor: GraphNode,
        dest_floor: i32,
        cost: f32,
    },
    OpenPassage {
        pos: BoardPosition,
        neighbor: GraphNode,
        dest_floor: i32,
        cost: f32,
    },
    ExteriorPassage {
        pos: BoardPosition,
        neighbor: GraphNode,
        dest_floor: i32,
        cost: f32,
    },
    Stair {
        stair: StairEdge,
        neighbor: GraphNode,
        dest_floor: i32,
        cost: f32,
    },
}

impl ArchitecturalBlueprint {
    /// Builds a fair-play [`ArchitecturalBlueprint`] purely from static map topology
    /// and static door/stair placements.
    ///
    /// `collision` is inspected strictly for static passability (`player_free || is_dynamic`)
    /// when discovering open archways between adjacent named rooms; `interior_tiles`
    /// continues to be derived strictly from `room_topology` so furniture never leaks in.
    pub fn build_from_static_geometry(
        map_size: (usize, usize, usize),
        van_pos: Option<BoardPosition>,
        room_topology: &RoomTopology,
        collision: Option<&BoardCollisionField>,
        static_doors: &[StaticDoorSpec],
        static_stairs: &[StaticStairSpec],
    ) -> Self {
        let mut grouped_tiles: BTreeMap<String, Vec<BoardPosition>> = BTreeMap::new();
        for (pos, room_name) in &room_topology.room_tiles {
            grouped_tiles
                .entry(room_name.clone())
                .or_default()
                .push(pos.clone());
        }

        let mut rooms = BTreeMap::new();
        for (name, mut tiles) in grouped_tiles {
            tiles.sort_by_key(|p| (p.z, p.y, p.x));
            let area = tiles.len();
            let floor_z = mode_floor_z(&tiles);
            let centroid = compute_centroid(&tiles);
            let interior_tiles = tiles
                .iter()
                .filter(|tile| is_interior_tile(tile, &name, room_topology))
                .cloned()
                .collect();

            rooms.insert(
                name.clone(),
                RoomNode {
                    name,
                    floor_z,
                    tiles,
                    interior_tiles,
                    centroid,
                    area,
                    has_exterior_access: false,
                },
            );
        }

        let mut sorted_doors: Vec<&StaticDoorSpec> = static_doors.iter().collect();
        sorted_doors.sort_by_key(|d| (d.id, d.pos.z, d.pos.y, d.pos.x));

        let mut doors = Vec::new();
        for spec in sorted_doors {
            if let Some(edge) = build_door_edge(spec, room_topology) {
                match (&edge.room_a, &edge.room_b) {
                    (Some(r), None) | (None, Some(r)) => {
                        if let Some(room) = rooms.get_mut(r) {
                            room.has_exterior_access = true;
                        }
                    }
                    _ => {}
                }
                doors.push(edge);
            }
        }

        let mut sorted_stairs: Vec<&StaticStairSpec> = static_stairs.iter().collect();
        sorted_stairs.sort_by_key(|s| {
            (
                s.id,
                s.entry_pos.z,
                s.entry_pos.y,
                s.entry_pos.x,
                s.landing_pos.z,
            )
        });

        let stairs = sorted_stairs
            .into_iter()
            .map(|spec| build_stair_edge(spec, room_topology))
            .collect();

        let open_passages = build_open_passages_with_check(room_topology, &rooms, &|p| {
            collision.is_none_or(|bc| is_static_passable(bc, p))
        });

        let exterior_passages = if let Some(bc) = collision {
            build_exterior_passages_with_check(
                room_topology,
                &rooms,
                &doors,
                van_pos.as_ref(),
                &|p| is_static_passable(bc, p),
            )
        } else {
            Vec::new()
        };
        for ep in &exterior_passages {
            if let Some(room) = rooms.get_mut(&ep.room) {
                room.has_exterior_access = true;
            }
        }

        let mut bp = Self {
            van_pos,
            map_size,
            rooms,
            doors,
            open_passages,
            exterior_passages,
            stairs,
            transit_centrality: BTreeMap::new(),
            transit_spine: Vec::new(),
        };
        bp.compute_transit_centrality();
        bp
    }

    fn default_exterior_floor_z(&self) -> i32 {
        self.van_pos.as_ref().map(|p| p.z as i32).unwrap_or(0)
    }

    /// Computes shortest weighted room path from `from` (`None` = Van/exterior on default floor) to `to`.
    ///
    /// Returns `Some(Vec::new())` when `from == Some(to)` and `to` exists in `self.rooms`.
    /// Returns `None` if `to` (or a `Some` origin) is unknown or unreachable.
    pub fn shortest_room_path(&self, from: Option<&str>, to: &str) -> Option<Vec<RoomPathStep>> {
        self.shortest_room_path_from_floor(from, self.default_exterior_floor_z(), to)
    }

    /// Computes shortest weighted room path from a floor-scoped origin (`from`, `from_floor_z`)
    /// to named room `to`. Unnamed areas on different floors stay distinct so Dijkstra must
    /// traverse stairs instead of teleporting between floors.
    pub fn shortest_room_path_from_floor(
        &self,
        from: Option<&str>,
        from_floor_z: i32,
        to: &str,
    ) -> Option<Vec<RoomPathStep>> {
        if !self.rooms.contains_key(to) {
            return None;
        }
        if let Some(origin_room) = from {
            if !self.rooms.contains_key(origin_room) {
                return None;
            }
            if origin_room == to {
                return Some(Vec::new());
            }
        }

        let start = GraphNode::for_room(from, from_floor_z);
        let goal = GraphNode::Room(to.to_string());
        let (path, _cost) = self.dijkstra_graph_path(start, goal)?;
        Some(path)
    }

    /// Computes shortest weighted path from (`from`, `from_floor_z`) to an unnamed exterior/landing
    /// node on `exterior_floor_z` (e.g. descending stairs from an upper unnamed landing to Van floor).
    pub fn shortest_path_to_exterior_floor(
        &self,
        from: Option<&str>,
        from_floor_z: i32,
        exterior_floor_z: i32,
    ) -> Option<Vec<RoomPathStep>> {
        if from.is_none() && from_floor_z == exterior_floor_z {
            return Some(Vec::new());
        }
        if let Some(origin_room) = from
            && !self.rooms.contains_key(origin_room)
        {
            return None;
        }

        let start = GraphNode::for_room(from, from_floor_z);
        let goal = GraphNode::Unnamed(exterior_floor_z);
        let (path, _cost) = self.dijkstra_graph_path(start, goal)?;
        Some(path)
    }

    /// Returns the total weighted graph distance from `from` (`None` = Van/exterior) to `to`.
    pub fn room_graph_distance(&self, from: Option<&str>, to: &str) -> Option<f32> {
        if !self.rooms.contains_key(to) {
            return None;
        }
        if let Some(origin_room) = from {
            if !self.rooms.contains_key(origin_room) {
                return None;
            }
            if origin_room == to {
                return Some(0.0);
            }
        }

        let start = GraphNode::for_room(from, self.default_exterior_floor_z());
        let goal = GraphNode::Room(to.to_string());
        let (_path, cost) = self.dijkstra_graph_path(start, goal)?;
        Some(cost)
    }

    /// Number of unique graph neighbors (named rooms + exterior floor node) touching `room`.
    pub fn room_degree(&self, room: &str) -> usize {
        if !self.rooms.contains_key(room) {
            return 0;
        }
        let target = GraphNode::Room(room.to_string());
        let mut neighbors: BTreeSet<GraphNode> = BTreeSet::new();

        for d in &self.doors {
            let a = GraphNode::for_room(d.room_a.as_deref(), d.floor_z);
            let b = GraphNode::for_room(d.room_b.as_deref(), d.floor_z);
            if a == target && b != target {
                neighbors.insert(b);
            } else if b == target && a != target {
                neighbors.insert(a);
            }
        }
        for op in &self.open_passages {
            let a = GraphNode::Room(op.room_a.clone());
            let b = GraphNode::Room(op.room_b.clone());
            if a == target && b != target {
                neighbors.insert(b);
            } else if b == target && a != target {
                neighbors.insert(a);
            }
        }
        for ep in &self.exterior_passages {
            if ep.room == room {
                neighbors.insert(GraphNode::Unnamed(ep.floor_z));
            }
        }
        for s in &self.stairs {
            let a = GraphNode::for_room(s.room_a.as_deref(), s.from_z);
            let b = GraphNode::for_room(s.room_b.as_deref(), s.to_z);
            if a == target && b != target {
                neighbors.insert(b);
            } else if b == target && a != target {
                neighbors.insert(a);
            }
        }

        neighbors.len()
    }

    /// Pass 1 spine rooms (common-area corridor hubs):
    /// - On large floors (`> 8` rooms) with positive centrality, selects high-centrality
    ///   `degree >= 3` hubs plus a greedy dominating-set pass so interconnected degree-2
    ///   side rooms stay out of Pass 1 while keeping `>= 75%` 1-hop coverage.
    /// - Falls back to `degree >= 2` connectors (or largest room on isolated floors) when
    ///   centrality hasn't been computed or on small floors (`<= 8` rooms).
    pub fn spine_rooms(&self) -> Vec<String> {
        const HUB_CENTRALITY_RATIO: f32 = 0.35;
        const SPINE_COVERAGE_TARGET: f32 = 0.75;
        const MAX_SPINE_ROOMS_PER_FLOOR: usize = 10;

        let mut adj_same_floor: BTreeMap<String, BTreeSet<String>> = self
            .rooms
            .keys()
            .map(|k| (k.clone(), BTreeSet::new()))
            .collect();
        let mut add_edge = |a: &str, b: &str| {
            if a == b {
                return;
            }
            if let (Some(ra), Some(rb)) = (self.rooms.get(a), self.rooms.get(b))
                && ra.floor_z == rb.floor_z
            {
                adj_same_floor
                    .entry(a.to_string())
                    .or_default()
                    .insert(b.to_string());
                adj_same_floor
                    .entry(b.to_string())
                    .or_default()
                    .insert(a.to_string());
            }
        };
        for d in &self.doors {
            if let (Some(a), Some(b)) = (d.room_a.as_deref(), d.room_b.as_deref()) {
                add_edge(a, b);
            }
        }
        for op in &self.open_passages {
            add_edge(&op.room_a, &op.room_b);
        }

        let mut by_floor: BTreeMap<i32, Vec<(String, usize, usize, f32)>> = BTreeMap::new();
        for (name, node) in &self.rooms {
            let cent = self.transit_centrality.get(name).copied().unwrap_or(0.0);
            by_floor.entry(node.floor_z).or_default().push((
                name.clone(),
                self.room_degree(name),
                node.area,
                cent,
            ));
        }

        let mut spine = Vec::new();
        for (_floor_z, mut rooms) in by_floor {
            let max_cent = rooms.iter().map(|r| r.3).fold(0.0_f32, f32::max);
            if max_cent > 0.0 && rooms.len() > 8 {
                let floor_total = rooms.len();
                rooms.sort_by(|a, b| {
                    b.3.total_cmp(&a.3)
                        .then_with(|| b.1.cmp(&a.1))
                        .then_with(|| a.0.cmp(&b.0))
                });

                let mut selected: Vec<String> = Vec::new();
                let mut selected_set: HashSet<String> = HashSet::new();
                let mut covered: HashSet<String> = HashSet::new();

                let mark_covered = |room: &str, covered: &mut HashSet<String>| {
                    covered.insert(room.to_string());
                    if let Some(nbrs) = adj_same_floor.get(room) {
                        for n in nbrs {
                            covered.insert(n.clone());
                        }
                    }
                };
                let count_new = |room: &str, covered: &HashSet<String>| -> usize {
                    let mut c = usize::from(!covered.contains(room));
                    if let Some(nbrs) = adj_same_floor.get(room) {
                        for n in nbrs {
                            if !covered.contains(n) {
                                c += 1;
                            }
                        }
                    }
                    c
                };

                // Phase 1: high-centrality hubs with degree >= 3 (corridors & main entrances).
                let hub_threshold = max_cent * HUB_CENTRALITY_RATIO;
                for (name, deg, _area, cent) in &rooms {
                    if selected.len() >= MAX_SPINE_ROOMS_PER_FLOOR {
                        break;
                    }
                    if *deg >= 3 && *cent >= hub_threshold && selected_set.insert(name.clone()) {
                        selected.push(name.clone());
                        mark_covered(name, &mut covered);
                    }
                }

                // Phase 2: greedy 1-hop dominating-set cover over degree >= 3 hubs.
                // Picks hubs adding >= 2 newly uncovered rooms (or >= 1 while below 75% target)
                // so secondary perimeter corridors stay in while redundant side rooms stay out.
                while selected.len() < MAX_SPINE_ROOMS_PER_FLOOR {
                    let coverage = covered.len() as f32 / floor_total as f32;
                    let min_new = if coverage < SPINE_COVERAGE_TARGET {
                        1
                    } else {
                        2
                    };
                    let best = rooms
                        .iter()
                        .filter(|(name, deg, _, _)| *deg >= 3 && !selected_set.contains(name))
                        .filter_map(|(name, deg, _, cent)| {
                            let new_cov = count_new(name, &covered);
                            if new_cov < min_new {
                                return None;
                            }
                            let norm_cent = *cent / max_cent;
                            let score = new_cov as f32 * (1.0 + 2.0 * norm_cent);
                            Some((name, new_cov, *deg, *cent, score))
                        })
                        .max_by(|a, b| {
                            a.4.total_cmp(&b.4)
                                .then_with(|| a.1.cmp(&b.1))
                                .then_with(|| a.2.cmp(&b.2))
                                .then_with(|| a.3.total_cmp(&b.3))
                                .then_with(|| b.0.cmp(a.0))
                        });
                    let Some((name, _, _, _, _)) = best else {
                        break;
                    };
                    selected_set.insert(name.clone());
                    selected.push(name.clone());
                    mark_covered(name, &mut covered);
                }

                // Phase 3: fallback for deg-2-only ring/chain floors with no deg >= 3 hubs
                // or still under target coverage after exhausting all deg >= 3 hubs.
                while selected.len() < MAX_SPINE_ROOMS_PER_FLOOR
                    && (selected.is_empty()
                        || (covered.len() as f32 / floor_total as f32) < SPINE_COVERAGE_TARGET)
                {
                    let best = rooms
                        .iter()
                        .filter(|(name, deg, _, _)| *deg >= 2 && !selected_set.contains(name))
                        .filter_map(|(name, deg, _, cent)| {
                            let new_cov = count_new(name, &covered);
                            if !selected.is_empty() && new_cov == 0 {
                                return None;
                            }
                            let norm_cent = *cent / max_cent;
                            let score = (new_cov.max(1) as f32) * (1.0 + 2.0 * norm_cent);
                            Some((name, new_cov, *deg, *cent, score))
                        })
                        .max_by(|a, b| {
                            a.4.total_cmp(&b.4)
                                .then_with(|| a.1.cmp(&b.1))
                                .then_with(|| a.3.total_cmp(&b.3))
                                .then_with(|| b.0.cmp(a.0))
                        });
                    let Some((name, _, _, _, _)) = best else {
                        break;
                    };
                    selected_set.insert(name.clone());
                    selected.push(name.clone());
                    mark_covered(name, &mut covered);
                }

                if !selected.is_empty() {
                    spine.extend(selected);
                    continue;
                }
            }
            let connectors: Vec<String> = rooms
                .iter()
                .filter(|(_, deg, _, _)| *deg >= 2)
                .map(|(name, _, _, _)| name.clone())
                .collect();
            if !connectors.is_empty() {
                spine.extend(connectors);
            } else {
                rooms.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
                if let Some((largest, _, _, _)) = rooms.first() {
                    spine.push(largest.clone());
                }
            }
        }
        spine
    }

    /// Plans a smooth floor-grouped Pass 1 circuit across [`Self::spine_rooms`].
    pub fn plan_spine_circuit(&self, start: Option<&str>) -> Vec<String> {
        let spine = self.spine_rooms();
        self.plan_roam_tour(start, &spine)
    }

    /// Plans a smooth floor-grouped Pass 1 circuit starting from `start_pos`.
    pub fn plan_spine_circuit_from(
        &self,
        start: Option<&str>,
        start_pos: Option<BoardPosition>,
    ) -> Vec<String> {
        let spine = self.spine_rooms();
        self.plan_roam_tour_from(start, start_pos, &spine)
    }

    /// Generates an ordered loop of doorway-adjacent walkable waypoints inside a large room
    /// (`area >= 24`) so Theo sweeps past outer wings and doorways instead of only the centroid.
    /// Returns an empty `Vec` for small rooms.
    pub fn room_doorway_waypoints(&self, room: &str) -> Vec<BoardPosition> {
        self.room_doorway_waypoints_from(room, None)
    }

    /// Generates doorway-adjacent waypoints inside a large room (`area >= 24`),
    /// sorted monotonically end-to-end along the major axis on elongated corridors
    /// (0 reversals) and starting from the endpoint closest to `entry_pos`.
    pub fn room_doorway_waypoints_from(
        &self,
        room: &str,
        entry_pos: Option<BoardPosition>,
    ) -> Vec<BoardPosition> {
        const LARGE_ROOM_MIN_AREA: usize = 24;
        const MIN_WAYPOINT_SPACING: f32 = 3.0;

        let Some(node) = self.rooms.get(room) else {
            return Vec::new();
        };
        if node.area < LARGE_ROOM_MIN_AREA || node.tiles.is_empty() {
            return Vec::new();
        }

        let (mut min_x, mut max_x, mut min_y, mut max_y) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
        for t in &node.tiles {
            min_x = min_x.min(t.x);
            max_x = max_x.max(t.x);
            min_y = min_y.min(t.y);
            max_y = max_y.max(t.y);
        }
        let dx_span = max_x.saturating_sub(min_x);
        let dy_span = max_y.saturating_sub(min_y);
        let is_elongated = dx_span.saturating_mul(2) >= dy_span.saturating_mul(3)
            || dy_span.saturating_mul(2) >= dx_span.saturating_mul(3);
        let horizontal_major = dx_span >= dy_span;

        let mut portal_positions: Vec<BoardPosition> = Vec::new();
        for d in &self.doors {
            if d.room_a.as_deref() == Some(room) || d.room_b.as_deref() == Some(room) {
                portal_positions.push(d.pos.clone());
            }
        }
        for op in &self.open_passages {
            if op.room_a == room {
                portal_positions.push(op.pos_a.clone());
            } else if op.room_b == room {
                portal_positions.push(op.pos_b.clone());
            }
        }
        for ep in &self.exterior_passages {
            if ep.room == room {
                portal_positions.push(ep.room_pos.clone());
            }
        }
        for s in &self.stairs {
            if s.room_a.as_deref() == Some(room) {
                portal_positions.push(s.entry_pos.clone());
            } else if s.room_b.as_deref() == Some(room) {
                portal_positions.push(s.landing_pos.clone());
            }
        }

        // Sort portals deterministically along the major axis before deduplicating so
        // extreme endpoint doorways are always preserved over earlier-inserted mid-corridor doors.
        if is_elongated {
            portal_positions.sort_by_key(|p| {
                if horizontal_major {
                    (p.x, p.y, p.z)
                } else {
                    (p.y, p.x, p.z)
                }
            });
        } else {
            portal_positions.sort_by_key(|p| (p.y, p.x, p.z));
        }

        let candidates = if !node.interior_tiles.is_empty() {
            &node.interior_tiles
        } else {
            &node.tiles
        };

        let mut waypoints: Vec<BoardPosition> = Vec::new();
        for portal in portal_positions {
            let px = portal.x as f32;
            let py = portal.y as f32;
            let nearest = candidates.iter().min_by(|a, b| {
                let da = (a.x as f32 - px).powi(2) + (a.y as f32 - py).powi(2);
                let db = (b.x as f32 - px).powi(2) + (b.y as f32 - py).powi(2);
                da.total_cmp(&db)
            });
            if let Some(tile) = nearest {
                let tx = tile.x as f32;
                let ty = tile.y as f32;
                let far_enough = waypoints.iter().all(|w| {
                    ((w.x as f32 - tx).powi(2) + (w.y as f32 - ty).powi(2)).sqrt()
                        >= MIN_WAYPOINT_SPACING
                });
                if far_enough {
                    waypoints.push(tile.clone());
                }
            }
        }

        if waypoints.len() <= 1 {
            return Vec::new();
        }

        if is_elongated {
            waypoints.sort_by_key(|p| {
                if horizontal_major {
                    (p.x, p.y, p.z)
                } else {
                    (p.y, p.x, p.z)
                }
            });
            if let Some(entry) = entry_pos.as_ref() {
                let ex = entry.x as f32;
                let ey = entry.y as f32;
                let first = &waypoints[0];
                let last = &waypoints[waypoints.len() - 1];
                let d_first = (first.x as f32 - ex).powi(2) + (first.y as f32 - ey).powi(2);
                let d_last = (last.x as f32 - ex).powi(2) + (last.y as f32 - ey).powi(2);
                if d_last < d_first {
                    waypoints.reverse();
                }
            }
            return waypoints;
        }

        // Roughly square / wide room: start from the waypoint closest to `entry_pos`
        // and build a smooth nearest-neighbor perimeter loop.
        let start_idx = entry_pos
            .as_ref()
            .and_then(|entry| {
                let ex = entry.x as f32;
                let ey = entry.y as f32;
                waypoints
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| {
                        let da = (a.x as f32 - ex).powi(2) + (a.y as f32 - ey).powi(2);
                        let db = (b.x as f32 - ex).powi(2) + (b.y as f32 - ey).powi(2);
                        da.total_cmp(&db)
                    })
                    .map(|(i, _)| i)
            })
            .unwrap_or(0);
        let mut ordered = vec![waypoints.remove(start_idx)];
        while !waypoints.is_empty() {
            let last = ordered.last().unwrap();
            let lx = last.x as f32;
            let ly = last.y as f32;
            let next_idx = waypoints
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    let da = (a.x as f32 - lx).powi(2) + (a.y as f32 - ly).powi(2);
                    let db = (b.x as f32 - lx).powi(2) + (b.y as f32 - ly).powi(2);
                    da.total_cmp(&db)
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            ordered.push(waypoints.remove(next_idx));
        }

        ordered
    }

    /// Generates up to 4 well-spaced walkable interior tiles (centroid + furthest corners)
    /// to visually sweep a room's full interior when searching for an unsighted breach.
    pub fn room_interior_sweep_points(&self, room: &str) -> Vec<BoardPosition> {
        const MIN_SWEEP_SPACING: f32 = 4.0;
        const MAX_SWEEP_POINTS: usize = 4;

        let Some(node) = self.rooms.get(room) else {
            return Vec::new();
        };
        let candidates = if !node.interior_tiles.is_empty() {
            &node.interior_tiles
        } else {
            &node.tiles
        };
        if candidates.is_empty() {
            return Vec::new();
        }

        let mut points: Vec<BoardPosition> = Vec::new();
        if let Some(center) = candidates.iter().min_by(|a, b| {
            let da =
                (a.x as f32 - node.centroid.x).powi(2) + (a.y as f32 - node.centroid.y).powi(2);
            let db =
                (b.x as f32 - node.centroid.x).powi(2) + (b.y as f32 - node.centroid.y).powi(2);
            da.total_cmp(&db)
        }) {
            points.push(center.clone());
        }

        while points.len() < MAX_SWEEP_POINTS {
            let next = candidates
                .iter()
                .filter_map(|c| {
                    let min_d = points
                        .iter()
                        .map(|p| {
                            ((c.x as f32 - p.x as f32).powi(2) + (c.y as f32 - p.y as f32).powi(2))
                                .sqrt()
                        })
                        .fold(f32::INFINITY, f32::min);
                    (min_d >= MIN_SWEEP_SPACING).then_some((c, min_d))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1));
            let Some((tile, _)) = next else {
                break;
            };
            points.push(tile.clone());
        }

        points
    }

    /// Selects roam waypoints for `room`: doorway-adjacent circuit on large multi-door spine
    /// rooms (`degree >= 2` with `>= 2` doorway waypoints), or interior sweep points on leaf
    /// rooms / single-door rooms so Theo walks inside to visually spot the breach.
    pub fn room_roam_waypoints(&self, room: &str) -> Vec<BoardPosition> {
        self.room_roam_waypoints_from(room, None)
    }

    /// Selects roam waypoints for `room`, orienting elongated corridor sweeps from the
    /// endpoint closest to `entry_pos`.
    pub fn room_roam_waypoints_from(
        &self,
        room: &str,
        entry_pos: Option<BoardPosition>,
    ) -> Vec<BoardPosition> {
        if self.room_degree(room) >= 2 {
            let door_wps = self.room_doorway_waypoints_from(room, entry_pos);
            if door_wps.len() >= 2 {
                return door_wps;
            }
        }
        self.room_interior_sweep_points(room)
    }

    /// Pass 2 drill-down: returns degree-1 leaf rooms adjacent to the given ranked hot spine rooms,
    /// preserving spine-ranking order and deduplicating.
    pub fn adjacent_leaf_rooms(&self, hot_spine_rooms: &[String]) -> Vec<String> {
        let spine_set: HashSet<String> = self.spine_rooms().into_iter().collect();
        let mut seen: HashSet<String> = HashSet::new();
        let mut leaves: Vec<String> = Vec::new();

        for spine in hot_spine_rooms {
            let mut neighbors: Vec<String> = Vec::new();
            for d in &self.doors {
                if d.room_a.as_deref() == Some(spine.as_str())
                    && let Some(b) = &d.room_b
                {
                    neighbors.push(b.clone());
                } else if d.room_b.as_deref() == Some(spine.as_str())
                    && let Some(a) = &d.room_a
                {
                    neighbors.push(a.clone());
                }
            }
            for op in &self.open_passages {
                if op.room_a == *spine {
                    neighbors.push(op.room_b.clone());
                } else if op.room_b == *spine {
                    neighbors.push(op.room_a.clone());
                }
            }
            neighbors.sort();
            for n in neighbors {
                if (self.room_degree(&n) == 1 || !spine_set.contains(&n)) && seen.insert(n.clone())
                {
                    leaves.push(n);
                }
            }
        }

        leaves
    }

    /// Plans a deterministic, floor-grouped greedy nearest-neighbor tour over `target_rooms`.
    ///
    /// Deduplicates `target_rooms`, filters out unknown rooms, and visits all remaining
    /// targets on the current floor before switching floors to minimize stair backtracking.
    pub fn plan_roam_tour(&self, start: Option<&str>, target_rooms: &[String]) -> Vec<String> {
        self.plan_roam_tour_from(start, None, target_rooms)
    }

    /// Plans a floor-grouped roam tour chaining consecutive rooms using actual exit/entry
    /// portal positions (instead of far-away room centroids) starting from `start_pos`.
    pub fn plan_roam_tour_from(
        &self,
        start: Option<&str>,
        start_pos: Option<BoardPosition>,
        target_rooms: &[String],
    ) -> Vec<String> {
        struct DirectedPortal {
            src_pos: Vec2,
            dest_node: GraphNode,
            dest_pos: Vec2,
            extra_cost: f32,
        }

        let mut remaining: BTreeSet<String> = target_rooms
            .iter()
            .filter(|name| self.rooms.contains_key(name.as_str()))
            .cloned()
            .collect();
        if remaining.len() <= 1 {
            return remaining.into_iter().collect();
        }

        let mut portals: Vec<DirectedPortal> = Vec::new();
        let mut portals_by_src: BTreeMap<GraphNode, Vec<usize>> = BTreeMap::new();
        let mut push_pair = |a: GraphNode, pos_a: Vec2, b: GraphNode, pos_b: Vec2, extra: f32| {
            if a == b {
                return;
            }
            let idx_ab = portals.len();
            portals.push(DirectedPortal {
                src_pos: pos_a,
                dest_node: b.clone(),
                dest_pos: pos_b,
                extra_cost: extra,
            });
            portals_by_src.entry(a.clone()).or_default().push(idx_ab);

            let idx_ba = portals.len();
            portals.push(DirectedPortal {
                src_pos: pos_b,
                dest_node: a,
                dest_pos: pos_a,
                extra_cost: extra,
            });
            portals_by_src.entry(b).or_default().push(idx_ba);
        };

        for d in &self.doors {
            let p = Vec2::new(d.pos.x as f32, d.pos.y as f32);
            let a = GraphNode::for_room(d.room_a.as_deref(), d.floor_z);
            let b = GraphNode::for_room(d.room_b.as_deref(), d.floor_z);
            push_pair(a, p, b, p, DOOR_HOP_COST);
        }
        for op in &self.open_passages {
            let pa = Vec2::new(op.pos_a.x as f32, op.pos_a.y as f32);
            let pb = Vec2::new(op.pos_b.x as f32, op.pos_b.y as f32);
            push_pair(
                GraphNode::Room(op.room_a.clone()),
                pa,
                GraphNode::Room(op.room_b.clone()),
                pb,
                0.0,
            );
        }
        for ep in &self.exterior_passages {
            let pe = Vec2::new(ep.exterior_pos.x as f32, ep.exterior_pos.y as f32);
            let pr = Vec2::new(ep.room_pos.x as f32, ep.room_pos.y as f32);
            push_pair(
                GraphNode::Unnamed(ep.floor_z),
                pe,
                GraphNode::Room(ep.room.clone()),
                pr,
                0.0,
            );
        }
        for s in &self.stairs {
            let pa = Vec2::new(s.entry_pos.x as f32, s.entry_pos.y as f32);
            let pb = Vec2::new(s.landing_pos.x as f32, s.landing_pos.y as f32);
            let a = GraphNode::for_room(s.room_a.as_deref(), s.from_z);
            let b = GraphNode::for_room(s.room_b.as_deref(), s.to_z);
            push_pair(a, pa, b, pb, STAIR_PENALTY_COST);
        }

        let mut tour = Vec::with_capacity(remaining.len());
        let mut current: Option<String> = start
            .filter(|name| self.rooms.contains_key(*name))
            .map(str::to_string);
        let mut current_floor: Option<i32> = current
            .as_deref()
            .and_then(|name| self.rooms.get(name))
            .map(|room| room.floor_z)
            .or_else(|| start_pos.as_ref().map(|p| p.z as i32))
            .or_else(|| self.van_pos.as_ref().map(|p| p.z as i32));
        let mut current_pos: Option<Vec2> = start_pos
            .as_ref()
            .map(|p| Vec2::new(p.x as f32, p.y as f32))
            .or_else(|| {
                current
                    .as_deref()
                    .and_then(|name| self.rooms.get(name))
                    .map(|r| r.centroid)
            })
            .or_else(|| {
                self.van_pos
                    .as_ref()
                    .map(|p| Vec2::new(p.x as f32, p.y as f32))
            });

        while !remaining.is_empty() {
            let same_floor_exists = current_floor.is_some_and(|fz| {
                remaining
                    .iter()
                    .any(|name| self.rooms.get(name).is_some_and(|r| r.floor_z == fz))
            });

            // Portal-to-portal Dijkstra from (current_node, current_pos) to find true walking
            // distance and entry portal for every reachable room.
            let mut best_entry: BTreeMap<String, (f32, Vec2)> = BTreeMap::new();
            if let Some(cur_xy) = current_pos {
                let start_node = GraphNode::for_room(
                    current.as_deref(),
                    current_floor.unwrap_or_else(|| self.default_exterior_floor_z()),
                );
                if let Some(cur_name) = current.as_deref()
                    && remaining.contains(cur_name)
                {
                    best_entry.insert(cur_name.to_string(), (0.0, cur_xy));
                }

                let mut dist_millis: Vec<u64> = vec![u64::MAX; portals.len()];
                let mut dist_f32: Vec<f32> = vec![f32::INFINITY; portals.len()];
                let mut heap: BinaryHeap<Reverse<(u64, usize)>> = BinaryHeap::new();

                if let Some(out_idxs) = portals_by_src.get(&start_node) {
                    for &pidx in out_idxs {
                        let p = &portals[pidx];
                        let cost = cur_xy.distance(p.src_pos) + p.extra_cost;
                        let millis = (cost * 1000.0).round() as u64;
                        if millis < dist_millis[pidx] {
                            dist_millis[pidx] = millis;
                            dist_f32[pidx] = cost;
                            heap.push(Reverse((millis, pidx)));
                        }
                    }
                }

                while let Some(Reverse((cur_millis, pidx))) = heap.pop() {
                    if cur_millis > dist_millis[pidx] {
                        continue;
                    }
                    let cur_cost = dist_f32[pidx];
                    let p = &portals[pidx];
                    if let GraphNode::Room(ref rname) = p.dest_node {
                        best_entry
                            .entry(rname.clone())
                            .or_insert((cur_cost, p.dest_pos));
                    }
                    if let Some(next_idxs) = portals_by_src.get(&p.dest_node) {
                        for &nidx in next_idxs {
                            let np = &portals[nidx];
                            let next_cost =
                                cur_cost + p.dest_pos.distance(np.src_pos) + np.extra_cost;
                            let next_millis = (next_cost * 1000.0).round() as u64;
                            if next_millis < dist_millis[nidx] {
                                dist_millis[nidx] = next_millis;
                                dist_f32[nidx] = next_cost;
                                heap.push(Reverse((next_millis, nidx)));
                            }
                        }
                    }
                }
            }

            let best = remaining
                .iter()
                .filter(|name| {
                    if !same_floor_exists {
                        return true;
                    }
                    self.rooms.get(name.as_str()).map(|r| r.floor_z) == current_floor
                })
                .min_by(|a, b| {
                    let da = best_entry
                        .get(a.as_str())
                        .map(|(d, _)| *d)
                        .or_else(|| self.room_graph_distance(current.as_deref(), a))
                        .unwrap_or(f32::INFINITY);
                    let db = best_entry
                        .get(b.as_str())
                        .map(|(d, _)| *d)
                        .or_else(|| self.room_graph_distance(current.as_deref(), b))
                        .unwrap_or(f32::INFINITY);
                    da.total_cmp(&db).then_with(|| a.cmp(b))
                })
                .cloned();

            let Some(next_room) = best else {
                break;
            };

            let next_floor = self
                .rooms
                .get(&next_room)
                .map(|r| r.floor_z)
                .or(current_floor);
            let entry_pos = best_entry.get(&next_room).map(|(_, pos)| *pos);
            let exit_pos = {
                let entry_bp = entry_pos.map(|p| BoardPosition {
                    x: p.x.round() as i64,
                    y: p.y.round() as i64,
                    z: i64::from(next_floor.unwrap_or(0)),
                });
                let wps = self.room_doorway_waypoints_from(&next_room, entry_bp);
                if let Some(last) = wps.last() {
                    Some(Vec2::new(last.x as f32, last.y as f32))
                } else {
                    entry_pos.or_else(|| self.rooms.get(&next_room).map(|r| r.centroid))
                }
            };

            remaining.remove(&next_room);
            current_floor = next_floor;
            current_pos = exit_pos;
            current = Some(next_room.clone());
            tour.push(next_room);
        }

        tour
    }

    /// Selects a non-breach safe room near the Van <-> Breach midpoint along the transit spine.
    ///
    /// If at least one reachable non-breach room is in `preferred_with_hiding`, selection is
    /// restricted to those rooms; otherwise all non-breach rooms are considered.
    pub fn pick_halfway_safe_room(
        &self,
        breach_room: &str,
        preferred_with_hiding: &HashSet<String>,
    ) -> Option<String> {
        let non_breach: Vec<&String> = self
            .rooms
            .keys()
            .filter(|name| name.as_str() != breach_room)
            .collect();

        if non_breach.is_empty() {
            return None;
        }

        let preferred: Vec<&String> = non_breach
            .iter()
            .copied()
            .filter(|name| preferred_with_hiding.contains(name.as_str()))
            .collect();

        let candidates = if preferred.is_empty() {
            non_breach
        } else {
            preferred
        };

        let total_dist = self.room_graph_distance(None, breach_room);

        let best = candidates.into_iter().min_by(|a, b| {
            let sa = self.score_halfway_candidate(a, breach_room, total_dist);
            let sb = self.score_halfway_candidate(b, breach_room, total_dist);
            sa.total_cmp(&sb).then_with(|| a.cmp(b))
        });

        best.cloned()
    }

    /// Runs a same-floor 4-cardinal BFS from `origin` up to `max_depth` Manhattan steps,
    /// skipping out-of-bounds tiles and tiles where `!walkable_fn(next)`.
    pub fn floodfill_walkable(
        &self,
        origin: BoardPosition,
        max_depth: usize,
        walkable_fn: impl Fn(BoardPosition) -> bool,
    ) -> HashSet<BoardPosition> {
        let mut visited = HashSet::new();
        if !origin.is_valid(self.map_size) {
            return visited;
        }

        let mut queue = VecDeque::new();
        visited.insert(origin.clone());
        queue.push_back((origin, 0usize));

        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            for (dx, dy) in CARDINAL_OFFSETS {
                let next = BoardPosition {
                    x: cur.x + dx,
                    y: cur.y + dy,
                    z: cur.z,
                };
                if !next.is_valid(self.map_size)
                    || visited.contains(&next)
                    || !walkable_fn(next.clone())
                {
                    continue;
                }
                visited.insert(next.clone());
                queue.push_back((next, depth + 1));
            }
        }

        visited
    }

    /// Returns the interior tile in `room` closest (Euclidean squared) to `near`,
    /// falling back to any tile in `room.tiles` if `interior_tiles` is empty.
    pub fn nearest_interior_tile(&self, room: &str, near: Vec2) -> Option<BoardPosition> {
        let node = self.rooms.get(room)?;
        let pool = if node.interior_tiles.is_empty() {
            &node.tiles
        } else {
            &node.interior_tiles
        };

        pool.iter()
            .min_by(|a, b| {
                let da = dist_sq_to_vec2(a, near);
                let db = dist_sq_to_vec2(b, near);
                da.total_cmp(&db)
                    .then_with(|| (a.z, a.y, a.x).cmp(&(b.z, b.y, b.x)))
            })
            .cloned()
    }

    fn compute_transit_centrality(&mut self) {
        // Weight Van -> room paths heavier than room -> room pairs so entrance corridors
        // and the main spine stay strongly highlighted while side rooms stay near zero.
        const VAN_PATH_WEIGHT: f64 = 3.0;

        let mut counts: BTreeMap<String, f64> =
            self.rooms.keys().map(|k| (k.clone(), 0.0)).collect();

        let room_names: Vec<String> = self.rooms.keys().cloned().collect();
        let mut van_paths: Vec<Vec<RoomPathStep>> = Vec::with_capacity(room_names.len());
        for target in &room_names {
            if let Some(path) = self.shortest_room_path(None, target) {
                van_paths.push(path);
            }
        }

        // 1. Van -> all rooms (strictly intermediate rooms, weighted by VAN_PATH_WEIGHT).
        for path in &van_paths {
            if path.len() <= 1 {
                continue;
            }
            for step in &path[..path.len() - 1] {
                if let Some(room_name) = step_dest_room(step)
                    && let Some(c) = counts.get_mut(room_name)
                {
                    *c += VAN_PATH_WEIGHT;
                }
            }
        }

        // 2. All-pairs room -> room Brandes betweenness centrality (splits credit equally
        // across tied shortest paths so alphabetical order never biases side rooms over hubs).
        let mut adj: BTreeMap<String, BTreeSet<String>> = self
            .rooms
            .keys()
            .map(|k| (k.clone(), BTreeSet::new()))
            .collect();
        for d in &self.doors {
            if let (Some(a), Some(b)) = (d.room_a.as_ref(), d.room_b.as_ref())
                && a != b
                && self.rooms.contains_key(a)
                && self.rooms.contains_key(b)
            {
                adj.entry(a.clone()).or_default().insert(b.clone());
                adj.entry(b.clone()).or_default().insert(a.clone());
            }
        }
        for op in &self.open_passages {
            if op.room_a != op.room_b
                && self.rooms.contains_key(&op.room_a)
                && self.rooms.contains_key(&op.room_b)
            {
                adj.entry(op.room_a.clone())
                    .or_default()
                    .insert(op.room_b.clone());
                adj.entry(op.room_b.clone())
                    .or_default()
                    .insert(op.room_a.clone());
            }
        }
        for s in &self.stairs {
            if let (Some(a), Some(b)) = (s.room_a.as_ref(), s.room_b.as_ref())
                && a != b
                && self.rooms.contains_key(a)
                && self.rooms.contains_key(b)
            {
                adj.entry(a.clone()).or_default().insert(b.clone());
                adj.entry(b.clone()).or_default().insert(a.clone());
            }
        }

        let n = room_names.len();
        let name_to_idx: BTreeMap<&str, usize> = room_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.as_str(), i))
            .collect();
        let adj_idx: Vec<Vec<usize>> = room_names
            .iter()
            .map(|name| {
                adj.get(name)
                    .map(|nbrs| {
                        nbrs.iter()
                            .filter_map(|nb| name_to_idx.get(nb.as_str()).copied())
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .collect();

        let mut brandes = vec![0.0_f64; n];
        let mut stack: Vec<usize> = Vec::with_capacity(n);
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut sigma = vec![0.0_f64; n];
        let mut dist = vec![-1_i32; n];
        let mut delta = vec![0.0_f64; n];
        let mut queue: VecDeque<usize> = VecDeque::with_capacity(n);

        for s in 0..n {
            stack.clear();
            for p in &mut preds {
                p.clear();
            }
            sigma.fill(0.0);
            dist.fill(-1);
            delta.fill(0.0);
            queue.clear();

            sigma[s] = 1.0;
            dist[s] = 0;
            queue.push_back(s);

            while let Some(v) = queue.pop_front() {
                stack.push(v);
                let dv = dist[v];
                for &w in &adj_idx[v] {
                    if dist[w] < 0 {
                        dist[w] = dv + 1;
                        queue.push_back(w);
                    }
                    if dist[w] == dv + 1 {
                        sigma[w] += sigma[v];
                        preds[w].push(v);
                    }
                }
            }

            while let Some(w) = stack.pop() {
                if sigma[w] > 0.0 {
                    let coeff = (1.0 + delta[w]) / sigma[w];
                    for &v in &preds[w] {
                        delta[v] += sigma[v] * coeff;
                    }
                }
                if w != s {
                    brandes[w] += delta[w];
                }
            }
        }

        for (i, name) in room_names.iter().enumerate() {
            if let Some(c) = counts.get_mut(name) {
                *c += brandes[i];
            }
        }

        // Fallback for single-hop maps where every path has 0 intermediate rooms.
        if counts.values().all(|&c| c == 0.0) {
            for path in &van_paths {
                for step in path {
                    if let Some(room_name) = step_dest_room(step)
                        && let Some(c) = counts.get_mut(room_name)
                    {
                        *c += 1.0;
                    }
                }
            }
        }

        let max_count = counts.values().copied().fold(0.0_f64, f64::max);
        let mut centrality = BTreeMap::new();
        for (name, count) in counts {
            let norm = if max_count > 0.0 {
                (count / max_count) as f32
            } else {
                0.0
            };
            centrality.insert(name, norm);
        }

        let mut ranked: Vec<(String, f32)> = centrality
            .iter()
            .filter(|(_, score)| **score > 0.0)
            .map(|(name, score)| (name.clone(), *score))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(TRANSIT_SPINE_LIMIT);

        self.transit_centrality = centrality;
        self.transit_spine = ranked.into_iter().map(|(name, _)| name).collect();
    }

    fn score_halfway_candidate(
        &self,
        candidate: &str,
        breach_room: &str,
        total_dist: Option<f32>,
    ) -> f32 {
        let Some(d_van) = self.room_graph_distance(None, candidate) else {
            return f32::INFINITY;
        };
        let Some(d_breach) = self.room_graph_distance(Some(candidate), breach_room) else {
            return f32::INFINITY;
        };

        let midpoint_diff = (d_van - d_breach).abs();
        let detour = total_dist
            .map(|t| (d_van + d_breach - t).max(0.0))
            .unwrap_or(0.0);
        let centrality = self
            .transit_centrality
            .get(candidate)
            .copied()
            .unwrap_or(0.0);
        let spine_bonus = if self.transit_spine.iter().any(|s| s == candidate) {
            2.0
        } else {
            0.0
        };

        midpoint_diff + 1.5 * detour - 4.0 * centrality - spine_bonus
    }

    fn build_adjacency(&self) -> BTreeMap<GraphNode, Vec<GraphEdge>> {
        let mut adj: BTreeMap<GraphNode, Vec<GraphEdge>> = BTreeMap::new();
        adj.entry(GraphNode::Unnamed(self.default_exterior_floor_z()))
            .or_default();
        for name in self.rooms.keys() {
            adj.entry(GraphNode::Room(name.clone())).or_default();
        }

        for door in &self.doors {
            let node_a = GraphNode::for_room(door.room_a.as_deref(), door.floor_z);
            let node_b = GraphNode::for_room(door.room_b.as_deref(), door.floor_z);
            if node_a == node_b {
                continue;
            }
            let cost = self.door_edge_cost(door);
            let floor_b = door
                .room_b
                .as_ref()
                .and_then(|r| self.rooms.get(r))
                .map(|r| r.floor_z)
                .unwrap_or(door.floor_z);
            let floor_a = door
                .room_a
                .as_ref()
                .and_then(|r| self.rooms.get(r))
                .map(|r| r.floor_z)
                .unwrap_or(door.floor_z);

            adj.entry(node_a.clone())
                .or_default()
                .push(GraphEdge::Door {
                    door: door.clone(),
                    neighbor: node_b.clone(),
                    dest_floor: floor_b,
                    cost,
                });
            adj.entry(node_b).or_default().push(GraphEdge::Door {
                door: door.clone(),
                neighbor: node_a,
                dest_floor: floor_a,
                cost,
            });
        }

        for passage in &self.open_passages {
            let cost = match (
                self.rooms.get(&passage.room_a),
                self.rooms.get(&passage.room_b),
            ) {
                (Some(ra), Some(rb)) => ra.centroid.distance(rb.centroid),
                _ => EXTERIOR_DOOR_DIST,
            };
            let node_a = GraphNode::Room(passage.room_a.clone());
            let node_b = GraphNode::Room(passage.room_b.clone());
            adj.entry(node_a.clone())
                .or_default()
                .push(GraphEdge::OpenPassage {
                    pos: passage.pos_b.clone(),
                    neighbor: node_b.clone(),
                    dest_floor: passage.floor_z,
                    cost,
                });
            adj.entry(node_b).or_default().push(GraphEdge::OpenPassage {
                pos: passage.pos_a.clone(),
                neighbor: node_a,
                dest_floor: passage.floor_z,
                cost,
            });
        }

        for ep in &self.exterior_passages {
            let ext_node = GraphNode::Unnamed(ep.floor_z);
            let room_node = GraphNode::Room(ep.room.clone());
            adj.entry(ext_node.clone())
                .or_default()
                .push(GraphEdge::ExteriorPassage {
                    pos: ep.room_pos.clone(),
                    neighbor: room_node.clone(),
                    dest_floor: ep.floor_z,
                    cost: EXTERIOR_DOOR_DIST,
                });
            adj.entry(room_node)
                .or_default()
                .push(GraphEdge::ExteriorPassage {
                    pos: ep.exterior_pos.clone(),
                    neighbor: ext_node,
                    dest_floor: ep.floor_z,
                    cost: EXTERIOR_DOOR_DIST,
                });
        }

        for stair in &self.stairs {
            let cost = stair.entry_pos.distance(&stair.landing_pos) + STAIR_PENALTY_COST;
            let node_a = GraphNode::for_room(stair.room_a.as_deref(), stair.from_z);
            let node_b = GraphNode::for_room(stair.room_b.as_deref(), stair.to_z);
            adj.entry(node_a.clone())
                .or_default()
                .push(GraphEdge::Stair {
                    stair: stair.clone(),
                    neighbor: node_b.clone(),
                    dest_floor: stair.to_z,
                    cost,
                });
            adj.entry(node_b).or_default().push(GraphEdge::Stair {
                stair: stair.clone(),
                neighbor: node_a,
                dest_floor: stair.from_z,
                cost,
            });
        }

        adj
    }

    fn door_edge_cost(&self, door: &DoorEdge) -> f32 {
        let base_dist = match (&door.room_a, &door.room_b) {
            (Some(a), Some(b)) => {
                if let (Some(ra), Some(rb)) = (self.rooms.get(a), self.rooms.get(b)) {
                    ra.centroid.distance(rb.centroid)
                } else {
                    EXTERIOR_DOOR_DIST
                }
            }
            _ => EXTERIOR_DOOR_DIST,
        };
        base_dist + DOOR_HOP_COST
    }

    fn dijkstra_graph_path(
        &self,
        start_node: GraphNode,
        goal_node: GraphNode,
    ) -> Option<(Vec<RoomPathStep>, f32)> {
        let adj = self.build_adjacency();

        let mut dist_millis: BTreeMap<GraphNode, u64> = BTreeMap::new();
        let mut dist_f32: BTreeMap<GraphNode, f32> = BTreeMap::new();
        let mut prev: BTreeMap<GraphNode, (GraphNode, RoomPathStep)> = BTreeMap::new();
        let mut heap: BinaryHeap<Reverse<(u64, GraphNode)>> = BinaryHeap::new();

        dist_millis.insert(start_node.clone(), 0);
        dist_f32.insert(start_node.clone(), 0.0);
        heap.push(Reverse((0, start_node.clone())));

        while let Some(Reverse((cur_millis, cur_node))) = heap.pop() {
            if cur_millis > *dist_millis.get(&cur_node).unwrap_or(&u64::MAX) {
                continue;
            }
            if cur_node == goal_node {
                break;
            }

            let cur_f32 = dist_f32[&cur_node];
            let Some(edges) = adj.get(&cur_node) else {
                continue;
            };

            for edge in edges {
                let (neighbor, step, edge_cost) = match edge {
                    GraphEdge::Door {
                        door,
                        neighbor,
                        dest_floor,
                        cost,
                    } => (
                        neighbor.clone(),
                        RoomPathStep::WalkThroughDoor {
                            door: door.clone(),
                            dest_room: neighbor.clone().into_room_name(),
                            dest_floor: *dest_floor,
                        },
                        *cost,
                    ),
                    GraphEdge::OpenPassage {
                        pos,
                        neighbor,
                        dest_floor,
                        cost,
                    } => (
                        neighbor.clone(),
                        RoomPathStep::WalkOpenPassage {
                            pos: pos.clone(),
                            dest_room: neighbor.clone().into_room_name().unwrap_or_default(),
                            dest_floor: *dest_floor,
                        },
                        *cost,
                    ),
                    GraphEdge::ExteriorPassage {
                        pos,
                        neighbor,
                        dest_floor,
                        cost,
                    } => (
                        neighbor.clone(),
                        RoomPathStep::WalkExteriorPassage {
                            pos: pos.clone(),
                            dest_room: neighbor.clone().into_room_name(),
                            dest_floor: *dest_floor,
                        },
                        *cost,
                    ),
                    GraphEdge::Stair {
                        stair,
                        neighbor,
                        dest_floor,
                        cost,
                    } => (
                        neighbor.clone(),
                        RoomPathStep::TakeStair {
                            stair: stair.clone(),
                            dest_room: neighbor.clone().into_room_name(),
                            dest_floor: *dest_floor,
                        },
                        *cost,
                    ),
                };

                let next_f32 = cur_f32 + edge_cost;
                let next_millis = (next_f32 * 1000.0).round() as u64;
                let best_millis = *dist_millis.get(&neighbor).unwrap_or(&u64::MAX);

                if next_millis < best_millis {
                    dist_millis.insert(neighbor.clone(), next_millis);
                    dist_f32.insert(neighbor.clone(), next_f32);
                    prev.insert(neighbor.clone(), (cur_node.clone(), step));
                    heap.push(Reverse((next_millis, neighbor)));
                }
            }
        }

        let total_cost = *dist_f32.get(&goal_node)?;
        let mut steps = Vec::new();
        let mut cursor = goal_node;
        while cursor != start_node {
            let (parent, step) = prev.get(&cursor)?.clone();
            steps.push(step);
            cursor = parent;
        }
        steps.reverse();
        Some((steps, total_cost))
    }
}

fn step_dest_room(step: &RoomPathStep) -> Option<&str> {
    match step {
        RoomPathStep::WalkThroughDoor { dest_room, .. }
        | RoomPathStep::WalkExteriorPassage { dest_room, .. }
        | RoomPathStep::TakeStair { dest_room, .. } => dest_room.as_deref(),
        RoomPathStep::WalkOpenPassage { dest_room, .. } => Some(dest_room.as_str()),
    }
}

fn dist_sq_to_vec2(pos: &BoardPosition, near: Vec2) -> f32 {
    let dx = pos.x as f32 - near.x;
    let dy = pos.y as f32 - near.y;
    dx * dx + dy * dy
}

fn mode_floor_z(tiles: &[BoardPosition]) -> i32 {
    let mut counts: BTreeMap<i32, usize> = BTreeMap::new();
    for tile in tiles {
        *counts.entry(tile.z as i32).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by(|(za, ca), (zb, cb)| ca.cmp(cb).then_with(|| zb.cmp(za)))
        .map(|(z, _)| z)
        .unwrap_or(0)
}

fn compute_centroid(tiles: &[BoardPosition]) -> Vec2 {
    if tiles.is_empty() {
        return Vec2::ZERO;
    }
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    for tile in tiles {
        sum_x += tile.x as f64;
        sum_y += tile.y as f64;
    }
    let n = tiles.len() as f64;
    Vec2::new((sum_x / n) as f32, (sum_y / n) as f32)
}

fn is_interior_tile(tile: &BoardPosition, room_name: &str, room_topology: &RoomTopology) -> bool {
    CARDINAL_OFFSETS.iter().all(|(dx, dy)| {
        let neighbor = BoardPosition {
            x: tile.x + dx,
            y: tile.y + dy,
            z: tile.z,
        };
        room_topology
            .room_tiles
            .get(&neighbor)
            .is_some_and(|r| r == room_name)
    })
}

fn build_door_edge(spec: &StaticDoorSpec, room_topology: &RoomTopology) -> Option<DoorEdge> {
    // Inspect opposite pairs first so a door embedded in a 1-tile wall cleanly resolves
    // the two rooms across the doorway rather than the flanking wall tiles (`None`).
    let left = neighbor_room(&spec.pos, -1, 0, room_topology);
    let right = neighbor_room(&spec.pos, 1, 0, room_topology);
    let top = neighbor_room(&spec.pos, 0, -1, room_topology);
    let bottom = neighbor_room(&spec.pos, 0, 1, room_topology);

    let (room_a, room_b) = if let (Some(a), Some(b)) = (&left, &right)
        && a != b
    {
        canonical_pair(Some(a.clone()), Some(b.clone()))
    } else if let (Some(a), Some(b)) = (&top, &bottom)
        && a != b
    {
        canonical_pair(Some(a.clone()), Some(b.clone()))
    } else {
        let mut named = BTreeSet::new();
        let mut has_none_neighbor = false;
        for nb in [left, right, top, bottom] {
            match nb {
                Some(r) => {
                    named.insert(r);
                }
                None => has_none_neighbor = true,
            }
        }
        if let Some(self_room) = room_topology.room_tiles.get(&spec.pos) {
            named.insert(self_room.clone());
        }

        let mut iter = named.into_iter();
        match (iter.next(), iter.next()) {
            (Some(a), Some(b)) => (Some(a), Some(b)),
            (Some(a), None) if has_none_neighbor => (Some(a), None),
            (Some(a), None) => (Some(a.clone()), Some(a)),
            (None, _) => (None, None),
        }
    };

    Some(DoorEdge {
        id: spec.id,
        pos: spec.pos.clone(),
        floor_z: spec.pos.z as i32,
        room_a,
        room_b,
    })
}

fn canonical_pair(a: Option<String>, b: Option<String>) -> (Option<String>, Option<String>) {
    match (a, b) {
        (Some(x), Some(y)) => {
            if x <= y {
                (Some(x), Some(y))
            } else {
                (Some(y), Some(x))
            }
        }
        (Some(x), None) | (None, Some(x)) => (Some(x), None),
        (None, None) => (None, None),
    }
}

fn neighbor_room(
    pos: &BoardPosition,
    dx: i64,
    dy: i64,
    room_topology: &RoomTopology,
) -> Option<String> {
    let nb = BoardPosition {
        x: pos.x + dx,
        y: pos.y + dy,
        z: pos.z,
    };
    room_topology.room_tiles.get(&nb).cloned()
}

fn is_static_passable(collision: &BoardCollisionField, pos: &BoardPosition) -> bool {
    let dim = collision.0.dim();
    let Some(idx) = pos.ndidx_checked(dim) else {
        return false;
    };
    collision
        .0
        .get(idx)
        .is_some_and(|c| c.player_free || c.is_dynamic)
}

fn build_open_passages_with_check(
    room_topology: &RoomTopology,
    rooms: &BTreeMap<String, RoomNode>,
    is_passable: &dyn Fn(&BoardPosition) -> bool,
) -> Vec<OpenPassageEdge> {
    let mut best_by_pair: BTreeMap<(String, String), (f32, OpenPassageEdge)> = BTreeMap::new();

    for (pos_a, room_a) in &room_topology.room_tiles {
        for &(dx, dy) in &[(1_i64, 0_i64), (0, 1)] {
            let pos_b = BoardPosition {
                x: pos_a.x + dx,
                y: pos_a.y + dy,
                z: pos_a.z,
            };
            let Some(room_b) = room_topology.room_tiles.get(&pos_b) else {
                continue;
            };
            if room_a == room_b {
                continue;
            }
            if !is_passable(pos_a) || !is_passable(&pos_b) {
                continue;
            }

            let (ra_name, pa, rb_name, pb) = if room_a < room_b {
                (room_a.clone(), pos_a.clone(), room_b.clone(), pos_b)
            } else {
                (room_b.clone(), pos_b, room_a.clone(), pos_a.clone())
            };
            let key = (ra_name.clone(), rb_name.clone());
            let score = match (rooms.get(&ra_name), rooms.get(&rb_name)) {
                (Some(ra), Some(rb)) => {
                    let mid = (ra.centroid + rb.centroid) * 0.5;
                    let cross = Vec2::new((pa.x + pb.x) as f32 * 0.5, (pa.y + pb.y) as f32 * 0.5);
                    cross.distance_squared(mid)
                }
                _ => 0.0,
            };
            let edge = OpenPassageEdge {
                pos_a: pa,
                pos_b: pb,
                floor_z: pos_a.z as i32,
                room_a: ra_name,
                room_b: rb_name,
            };
            let replace = match best_by_pair.get(&key) {
                None => true,
                Some((best_score, best_edge)) => {
                    score < *best_score - 1e-4
                        || ((score - *best_score).abs() <= 1e-4
                            && (edge.floor_z, edge.pos_a.y, edge.pos_a.x)
                                < (best_edge.floor_z, best_edge.pos_a.y, best_edge.pos_a.x))
                }
            };
            if replace {
                best_by_pair.insert(key, (score, edge));
            }
        }
    }

    best_by_pair.into_values().map(|(_, e)| e).collect()
}

fn build_exterior_passages_with_check(
    room_topology: &RoomTopology,
    rooms: &BTreeMap<String, RoomNode>,
    doors: &[DoorEdge],
    van_pos: Option<&BoardPosition>,
    is_passable: &dyn Fn(&BoardPosition) -> bool,
) -> Vec<ExteriorPassageEdge> {
    let door_tiles: BTreeSet<(i64, i64, i64)> =
        doors.iter().map(|d| (d.pos.x, d.pos.y, d.pos.z)).collect();
    let mut best_by_room_floor: BTreeMap<(String, i32), (f32, ExteriorPassageEdge)> =
        BTreeMap::new();

    for (room_pos, room_name) in &room_topology.room_tiles {
        if door_tiles.contains(&(room_pos.x, room_pos.y, room_pos.z)) || !is_passable(room_pos) {
            continue;
        }
        let floor_z = room_pos.z as i32;
        for &(dx, dy) in &CARDINAL_OFFSETS {
            let ext_pos = BoardPosition {
                x: room_pos.x + dx,
                y: room_pos.y + dy,
                z: room_pos.z,
            };
            if room_topology.room_tiles.contains_key(&ext_pos)
                || door_tiles.contains(&(ext_pos.x, ext_pos.y, ext_pos.z))
                || !is_passable(&ext_pos)
            {
                continue;
            }
            let score = if let Some(vp) = van_pos {
                let vx = ext_pos.x as f32 - vp.x as f32;
                let vy = ext_pos.y as f32 - vp.y as f32;
                vx * vx + vy * vy
            } else if let Some(rn) = rooms.get(room_name) {
                dist_sq_to_vec2(&ext_pos, rn.centroid)
            } else {
                0.0
            };
            let edge = ExteriorPassageEdge {
                exterior_pos: ext_pos,
                room_pos: room_pos.clone(),
                room: room_name.clone(),
                floor_z,
            };
            let key = (room_name.clone(), floor_z);
            let replace = match best_by_room_floor.get(&key) {
                None => true,
                Some((best_score, best_edge)) => {
                    score < *best_score - 1e-4
                        || ((score - *best_score).abs() <= 1e-4
                            && (
                                edge.exterior_pos.z,
                                edge.exterior_pos.y,
                                edge.exterior_pos.x,
                            ) < (
                                best_edge.exterior_pos.z,
                                best_edge.exterior_pos.y,
                                best_edge.exterior_pos.x,
                            ))
                }
            };
            if replace {
                best_by_room_floor.insert(key, (score, edge));
            }
        }
    }

    best_by_room_floor.into_values().map(|(_, e)| e).collect()
}

fn build_stair_edge(spec: &StaticStairSpec, room_topology: &RoomTopology) -> StairEdge {
    let room_a = resolve_room_at_or_cardinal(&spec.entry_pos, room_topology);
    let room_b = resolve_room_at_or_cardinal(&spec.landing_pos, room_topology);
    StairEdge {
        id: spec.id,
        entry_pos: spec.entry_pos.clone(),
        landing_pos: spec.landing_pos.clone(),
        from_z: spec.entry_pos.z as i32,
        to_z: spec.landing_pos.z as i32,
        axis_dir: spec.axis_dir,
        room_a,
        room_b,
    }
}

fn resolve_room_at_or_cardinal(
    pos: &BoardPosition,
    room_topology: &RoomTopology,
) -> Option<String> {
    if let Some(exact) = room_topology.room_tiles.get(pos) {
        return Some(exact.clone());
    }
    CARDINAL_OFFSETS
        .iter()
        .filter_map(|(dx, dy)| neighbor_room(pos, *dx, *dy, room_topology))
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint_room(
        topo: &mut RoomTopology,
        name: &str,
        x_range: std::ops::RangeInclusive<i64>,
        y_range: std::ops::RangeInclusive<i64>,
        z: i64,
    ) {
        for x in x_range {
            for y in y_range.clone() {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z }, name.to_string());
            }
        }
    }

    /// Synthetic 2-floor house:
    /// Floor 0 (z = 0):
    /// - Foyer: x=2..=5, y=2..=5 (exterior door at x=1, y=3)
    /// - Hallway: x=7..=12, y=2..=5 (door to Foyer at x=6, y=3)
    /// - Kitchen: x=7..=10, y=7..=10 (door to Hallway at x=8, y=6)
    /// - Living: x=14..=17, y=2..=5 (door to Hallway at x=13, y=3)
    ///
    /// Floor 1 (z = 1):
    /// - Upper Hallway: x=7..=12, y=2..=5 (stair from Hallway (10,4,0) -> (10,4,1))
    /// - Bedroom: x=14..=17, y=2..=5 (door to Upper Hallway at x=13, y=3)
    /// - Bathroom: x=7..=10, y=7..=10 (door to Upper Hallway at x=8, y=6)
    fn build_two_floor_house() -> ArchitecturalBlueprint {
        let mut topo = RoomTopology::default();
        paint_room(&mut topo, "Foyer", 2..=5, 2..=5, 0);
        paint_room(&mut topo, "Hallway", 7..=12, 2..=5, 0);
        paint_room(&mut topo, "Kitchen", 7..=10, 7..=10, 0);
        paint_room(&mut topo, "Living", 14..=17, 2..=5, 0);

        paint_room(&mut topo, "Upper Hallway", 7..=12, 2..=5, 1);
        paint_room(&mut topo, "Bedroom", 14..=17, 2..=5, 1);
        paint_room(&mut topo, "Bathroom", 7..=10, 7..=10, 1);

        let doors = vec![
            StaticDoorSpec {
                id: 1,
                pos: BoardPosition { x: 1, y: 3, z: 0 },
            },
            StaticDoorSpec {
                id: 2,
                pos: BoardPosition { x: 6, y: 3, z: 0 },
            },
            StaticDoorSpec {
                id: 3,
                pos: BoardPosition { x: 8, y: 6, z: 0 },
            },
            StaticDoorSpec {
                id: 4,
                pos: BoardPosition { x: 13, y: 3, z: 0 },
            },
            StaticDoorSpec {
                id: 5,
                pos: BoardPosition { x: 13, y: 3, z: 1 },
            },
            StaticDoorSpec {
                id: 6,
                pos: BoardPosition { x: 8, y: 6, z: 1 },
            },
        ];

        let stairs = vec![StaticStairSpec {
            id: 100,
            entry_pos: BoardPosition { x: 10, y: 4, z: 0 },
            landing_pos: BoardPosition { x: 10, y: 4, z: 1 },
            axis_dir: Vec2::new(1.0, 0.0),
        }];

        ArchitecturalBlueprint::build_from_static_geometry(
            (24, 16, 2),
            Some(BoardPosition { x: 0, y: 3, z: 0 }),
            &topo,
            None,
            &doors,
            &stairs,
        )
    }

    #[test]
    fn transit_centrality_ranks_foyer_and_hallway_in_spine() {
        let bp = build_two_floor_house();

        assert_eq!(
            bp.transit_spine,
            vec![
                "Hallway".to_string(),
                "Upper Hallway".to_string(),
                "Foyer".to_string(),
            ]
        );
        assert!((bp.transit_centrality["Hallway"] - 1.0).abs() < f32::EPSILON);
        assert!(bp.transit_centrality["Hallway"] > bp.transit_centrality["Upper Hallway"]);
        assert!(bp.transit_centrality["Upper Hallway"] > bp.transit_centrality["Foyer"]);
        assert!(bp.transit_centrality["Foyer"] > bp.transit_centrality["Kitchen"]);
        assert_eq!(bp.transit_centrality["Kitchen"], 0.0);
        assert_eq!(bp.transit_centrality["Living"], 0.0);
        assert_eq!(bp.transit_centrality["Bedroom"], 0.0);
        assert_eq!(bp.transit_centrality["Bathroom"], 0.0);
    }

    #[test]
    fn shortest_room_path_routes_van_to_bedroom_via_stair() {
        let bp = build_two_floor_house();
        let path = bp
            .shortest_room_path(None, "Bedroom")
            .expect("Bedroom should be reachable from Van");

        assert_eq!(path.len(), 4);
        assert!(matches!(
            &path[0],
            RoomPathStep::WalkThroughDoor { dest_room: Some(r), dest_floor: 0, .. } if r == "Foyer"
        ));
        assert!(matches!(
            &path[1],
            RoomPathStep::WalkThroughDoor { dest_room: Some(r), dest_floor: 0, .. } if r == "Hallway"
        ));
        assert!(matches!(
            &path[2],
            RoomPathStep::TakeStair { dest_room: Some(r), dest_floor: 1, .. } if r == "Upper Hallway"
        ));
        assert!(matches!(
            &path[3],
            RoomPathStep::WalkThroughDoor { dest_room: Some(r), dest_floor: 1, .. } if r == "Bedroom"
        ));

        assert_eq!(
            bp.room_graph_distance(Some("Bedroom"), "Bedroom"),
            Some(0.0)
        );
        assert!(bp.shortest_room_path(None, "Nonexistent").is_none());
    }

    #[test]
    fn plan_roam_tour_groups_by_floor_without_stair_backtracking() {
        let bp = build_two_floor_house();
        let mixed_targets = vec![
            "Bedroom".to_string(),
            "Kitchen".to_string(),
            "Bathroom".to_string(),
            "Living".to_string(),
            "Foyer".to_string(),
            "Kitchen".to_string(), // duplicate should be deduplicated
            "Upper Hallway".to_string(),
            "UnknownRoom".to_string(),
        ];

        let tour = bp.plan_roam_tour(None, &mixed_targets);
        assert_eq!(tour.len(), 6);

        let visited: HashSet<&String> = tour.iter().collect();
        assert_eq!(visited.len(), 6);
        assert!(!visited.contains(&"UnknownRoom".to_string()));

        let floors: Vec<i32> = tour.iter().map(|r| bp.rooms[r].floor_z).collect();
        let transitions = floors.windows(2).filter(|w| w[0] != w[1]).count();
        assert_eq!(
            transitions, 1,
            "expected at most 1 floor transition, got tour={tour:?} floors={floors:?}"
        );
        assert_eq!(floors[0], 0);
        assert_eq!(floors[5], 1);
    }

    #[test]
    fn pick_halfway_safe_room_picks_midpoint_and_prefers_hiding_spots() {
        let bp = build_two_floor_house();

        let no_hiding = HashSet::new();
        let best_overall = bp
            .pick_halfway_safe_room("Bedroom", &no_hiding)
            .expect("should pick a non-breach room");
        assert_ne!(best_overall, "Bedroom");
        assert_eq!(best_overall, "Hallway");

        let mut hiding = HashSet::new();
        hiding.insert("Living".to_string());
        hiding.insert("Bedroom".to_string()); // must still never pick breach room
        let best_hiding = bp
            .pick_halfway_safe_room("Bedroom", &hiding)
            .expect("should pick a preferred room with hiding spot");
        assert_eq!(best_hiding, "Living");
    }

    #[test]
    fn floodfill_walkable_respects_walls_and_max_depth() {
        let bp = build_two_floor_house();
        let origin = BoardPosition { x: 2, y: 3, z: 0 };

        // Vertical wall along x = 6 blocks traversal into x >= 6.
        let reached = bp.floodfill_walkable(origin.clone(), 12, |pos| pos.x != 6);

        assert!(reached.contains(&origin));
        assert!(!reached.iter().any(|p| p.x >= 6));
        assert!(
            reached
                .iter()
                .all(|p| p.z == 0 && p.distance_taxicab(&origin) <= 12)
        );
        assert!(reached.contains(&BoardPosition { x: 5, y: 3, z: 0 }));
        assert!(reached.contains(&BoardPosition { x: 0, y: 0, z: 0 }));
        // (0, 13, 0) is Manhattan distance |2-0| + |3-13| = 12, should be reached.
        assert!(reached.contains(&BoardPosition { x: 0, y: 13, z: 0 }));
        // (0, 14, 0) is Manhattan distance 13 > 12, must NOT be reached.
        assert!(!reached.contains(&BoardPosition { x: 0, y: 14, z: 0 }));
    }

    #[test]
    fn nearest_interior_tile_prefers_interior_and_falls_back_to_any_tile() {
        let mut topo = RoomTopology::default();
        // 3x3 room "Study": only (5, 5, 0) is an interior tile.
        paint_room(&mut topo, "Study", 4..=6, 4..=6, 0);
        // 1x2 narrow room "Closet": has zero interior tiles.
        paint_room(&mut topo, "Closet", 10..=10, 4..=5, 0);

        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (16, 16, 1),
            None,
            &topo,
            None,
            &[],
            &[],
        );

        assert_eq!(
            bp.rooms["Study"].interior_tiles,
            vec![BoardPosition { x: 5, y: 5, z: 0 }]
        );
        assert!(bp.rooms["Closet"].interior_tiles.is_empty());

        // Even when `near` is right next to boundary tile (4, 4), Study picks interior (5, 5).
        assert_eq!(
            bp.nearest_interior_tile("Study", Vec2::new(4.0, 4.0)),
            Some(BoardPosition { x: 5, y: 5, z: 0 })
        );
        // Closet has no interior tiles, so it falls back to nearest tile in `tiles`.
        assert_eq!(
            bp.nearest_interior_tile("Closet", Vec2::new(10.0, 5.1)),
            Some(BoardPosition { x: 10, y: 5, z: 0 })
        );
        assert_eq!(bp.nearest_interior_tile("Missing", Vec2::ZERO), None);
    }

    #[test]
    fn door_edge_has_no_dynamic_state_and_detects_exterior_access() {
        let bp = build_two_floor_house();

        assert!(bp.rooms["Foyer"].has_exterior_access);
        assert!(!bp.rooms["Hallway"].has_exterior_access);
        assert!(!bp.rooms["Kitchen"].has_exterior_access);
        assert!(!bp.rooms["Bedroom"].has_exterior_access);

        let exterior_door = bp
            .doors
            .iter()
            .find(|d| d.id == 1)
            .expect("door 1 should exist");
        assert_eq!(exterior_door.room_a.as_deref(), Some("Foyer"));
        assert_eq!(exterior_door.room_b, None);
        assert_eq!(exterior_door.floor_z, 0);
    }

    #[test]
    fn stage1b_style_none_none_door_is_retained_in_blueprint_doors() {
        let mut topo = RoomTopology::default();
        for x in 2..=5 {
            for y in 2..=5 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 1 }, "Living Room".to_string());
            }
        }
        let doors = vec![StaticDoorSpec {
            id: 42,
            pos: BoardPosition { x: 4, y: 1, z: 0 },
        }];
        let stairs = vec![StaticStairSpec {
            id: 99,
            entry_pos: BoardPosition { x: 4, y: 2, z: 0 },
            landing_pos: BoardPosition { x: 4, y: 4, z: 1 },
            axis_dir: Vec2::Y,
        }];
        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (10, 10, 2),
            Some(BoardPosition { x: 4, y: 0, z: 0 }),
            &topo,
            None,
            &doors,
            &stairs,
        );
        let kept = bp
            .doors
            .iter()
            .find(|d| d.id == 42)
            .expect("(None, None) portal door must be retained");
        assert_eq!(kept.room_a, None);
        assert_eq!(kept.room_b, None);
        assert_eq!(kept.floor_z, 0);
        assert!(bp.shortest_room_path(None, "Living Room").is_some());
    }

    #[test]
    fn open_archway_connects_two_floor_house_and_skips_static_walls() {
        let map_size = (12, 10, 2);
        let mut topo = RoomTopology::default();
        for x in 1..=3 {
            for y in 1..=3 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 0 }, "Foyer".to_string());
            }
        }
        for x in 4..=6 {
            for y in 1..=3 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 0 }, "Room A1".to_string());
            }
        }
        // Kitchen shares a border with Room A1 across a static wall -> must NOT get an archway edge.
        for x in 7..=9 {
            for y in 1..=3 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 0 }, "Kitchen".to_string());
            }
        }
        for x in 4..=6 {
            for y in 1..=3 {
                topo.room_tiles
                    .insert(BoardPosition { x, y, z: 1 }, "Corridor".to_string());
            }
        }

        let doors = vec![StaticDoorSpec {
            id: 1,
            pos: BoardPosition { x: 2, y: 0, z: 0 },
        }];
        let stairs = vec![StaticStairSpec {
            id: 2,
            entry_pos: BoardPosition { x: 5, y: 2, z: 0 },
            landing_pos: BoardPosition { x: 5, y: 2, z: 1 },
            axis_dir: Vec2::Y,
        }];
        let mut bp = ArchitecturalBlueprint::build_from_static_geometry(
            map_size,
            Some(BoardPosition { x: 2, y: 0, z: 0 }),
            &topo,
            None,
            &doors,
            &stairs,
        );
        // Recompute open passages with a static wall along x=6 (blocking Room A1 <-> Kitchen).
        bp.open_passages =
            build_open_passages_with_check(&topo, &bp.rooms, &|p| !(p.z == 0 && p.x == 6));
        bp.compute_transit_centrality();

        let path = bp
            .shortest_room_path(None, "Corridor")
            .expect("should reach Corridor via open archway + stair");
        assert!(path.iter().any(|s| matches!(
            s,
            RoomPathStep::WalkOpenPassage { dest_room, .. } if dest_room == "Room A1"
        )));
        assert!(
            bp.shortest_room_path(None, "Kitchen").is_none(),
            "static wall must block open passage"
        );
        let tour = bp.plan_roam_tour(
            None,
            &[
                "Foyer".to_string(),
                "Room A1".to_string(),
                "Corridor".to_string(),
            ],
        );
        assert_eq!(tour.len(), 3);
    }

    #[test]
    fn blueprint_unnamed_nodes_are_floor_scoped_for_apartment_4a() {
        let mut topo = RoomTopology::default();
        paint_room(&mut topo, "Living Room", 26..=32, 34..=38, 1);

        let doors = vec![
            StaticDoorSpec {
                id: 1,
                pos: BoardPosition { x: 30, y: 22, z: 0 },
            },
            StaticDoorSpec {
                id: 2,
                pos: BoardPosition { x: 30, y: 34, z: 1 },
            },
        ];
        let stairs = vec![StaticStairSpec {
            id: 3,
            entry_pos: BoardPosition { x: 30, y: 28, z: 0 },
            landing_pos: BoardPosition { x: 30, y: 32, z: 1 },
            axis_dir: Vec2::Y,
        }];
        let bp = ArchitecturalBlueprint::build_from_static_geometry(
            (48, 48, 2),
            Some(BoardPosition { x: 32, y: 13, z: 0 }),
            &topo,
            None,
            &doors,
            &stairs,
        );

        let path_up = bp
            .shortest_room_path_from_floor(None, 0, "Living Room")
            .expect("must route from z=0 exterior to 2F Living Room via stairs");
        assert!(
            path_up.len() >= 2,
            "must not teleport from z=0 directly to 2F door: {path_up:?}"
        );
        assert!(
            matches!(path_up[0], RoomPathStep::TakeStair { dest_floor: 1, .. }),
            "first step must climb stair to z=1, got {path_up:?}"
        );
        assert!(
            matches!(
                path_up[1],
                RoomPathStep::WalkThroughDoor {
                    ref dest_room,
                    dest_floor: 1,
                    ..
                } if dest_room.as_deref() == Some("Living Room")
            ),
            "second step must enter Living Room door on z=1, got {path_up:?}"
        );

        let path_down = bp
            .shortest_path_to_exterior_floor(Some("Living Room"), 1, 0)
            .expect("must route down from 2F Living Room to z=0 exterior");
        assert!(
            path_down.len() >= 2,
            "exit path must go through 2F door then stairs: {path_down:?}"
        );
        assert!(
            matches!(
                path_down[0],
                RoomPathStep::WalkThroughDoor {
                    dest_room: None,
                    dest_floor: 1,
                    ..
                }
            ),
            "first exit step must cross 2F door to unnamed landing, got {path_down:?}"
        );
        assert!(
            matches!(path_down[1], RoomPathStep::TakeStair { dest_floor: 0, .. }),
            "second exit step must descend stair to z=0, got {path_down:?}"
        );
    }

    #[test]
    fn exterior_open_archway_routes_05a_without_door_entity() {
        let mut topo = RoomTopology::default();
        paint_room(&mut topo, "Foyer", 26..=31, 26..=30, 0);
        let doors = vec![];
        let stairs = vec![];
        let van_pos = BoardPosition { x: 34, y: 32, z: 0 };
        let mut bp = ArchitecturalBlueprint::build_from_static_geometry(
            (48, 48, 1),
            Some(van_pos.clone()),
            &topo,
            None,
            &doors,
            &stairs,
        );
        // Without collision data, no phantom exterior passages are invented.
        assert!(bp.exterior_passages.is_empty());

        // Allow only the open east archway at (31, 28, 0) <-> (32, 28, 0).
        bp.exterior_passages =
            build_exterior_passages_with_check(&topo, &bp.rooms, &bp.doors, Some(&van_pos), &|p| {
                p.z == 0 && ((p.x == 31 && p.y == 28) || (p.x == 32 && p.y == 28))
            });
        assert_eq!(bp.exterior_passages.len(), 1);
        let ep = &bp.exterior_passages[0];
        assert_eq!(ep.room_pos, BoardPosition { x: 31, y: 28, z: 0 });
        assert_eq!(ep.exterior_pos, BoardPosition { x: 32, y: 28, z: 0 });

        let path = bp
            .shortest_room_path_from_floor(None, 0, "Foyer")
            .expect("must enter Foyer via open exterior archway");
        assert!(matches!(
            path.as_slice(),
            [RoomPathStep::WalkExteriorPassage {
                dest_room: Some(r),
                dest_floor: 0,
                ..
            }] if r == "Foyer"
        ));
    }

    #[test]
    fn spine_rooms_exclude_leaf_rooms_and_fall_back_on_tiny_floor() {
        let mut bp = ArchitecturalBlueprint::default();
        for (name, x, y, z, area) in [
            ("Foyer", 0, 0, 0, 12),
            ("Hallway", 4, 0, 0, 30),
            ("Bath", 4, 4, 0, 6),
            ("Closet", 8, 0, 0, 4),
            ("TinyShed", 20, 0, 1, 9),
        ] {
            bp.rooms.insert(
                name.to_string(),
                RoomNode {
                    name: name.to_string(),
                    floor_z: z,
                    tiles: vec![BoardPosition {
                        x,
                        y,
                        z: i64::from(z),
                    }],
                    interior_tiles: vec![BoardPosition {
                        x,
                        y,
                        z: i64::from(z),
                    }],
                    centroid: Vec2::new(x as f32, y as f32),
                    area,
                    has_exterior_access: name == "Foyer",
                },
            );
        }
        bp.doors.push(DoorEdge {
            id: 1,
            pos: BoardPosition { x: -1, y: 0, z: 0 },
            floor_z: 0,
            room_a: None,
            room_b: Some("Foyer".into()),
        });
        bp.doors.push(DoorEdge {
            id: 2,
            pos: BoardPosition { x: 2, y: 0, z: 0 },
            floor_z: 0,
            room_a: Some("Foyer".into()),
            room_b: Some("Hallway".into()),
        });
        bp.doors.push(DoorEdge {
            id: 3,
            pos: BoardPosition { x: 4, y: 2, z: 0 },
            floor_z: 0,
            room_a: Some("Hallway".into()),
            room_b: Some("Bath".into()),
        });
        bp.doors.push(DoorEdge {
            id: 4,
            pos: BoardPosition { x: 6, y: 0, z: 0 },
            floor_z: 0,
            room_a: Some("Hallway".into()),
            room_b: Some("Closet".into()),
        });

        let spine = bp.spine_rooms();
        assert!(spine.contains(&"Hallway".to_string()));
        assert!(spine.contains(&"Foyer".to_string()));
        assert!(
            !spine.contains(&"Bath".to_string()),
            "degree-1 Bath must be excluded from spine"
        );
        assert!(
            !spine.contains(&"Closet".to_string()),
            "degree-1 Closet must be excluded from spine"
        );
        assert!(
            spine.contains(&"TinyShed".to_string()),
            "isolated floor must fall back to largest room"
        );

        let leaves = bp.adjacent_leaf_rooms(&["Hallway".to_string()]);
        assert_eq!(leaves, vec!["Bath", "Closet"]);
    }

    #[test]
    fn all_pairs_centrality_excludes_interconnected_degree2_side_rooms_from_spine() {
        let mut bp = ArchitecturalBlueprint::default();
        let mk_room = |name: &str| RoomNode {
            name: name.to_string(),
            floor_z: 0,
            area: 20,
            centroid: Vec2::ZERO,
            tiles: Vec::new(),
            interior_tiles: Vec::new(),
            has_exterior_access: false,
        };

        // Main spine corridor hubs connected in sequence (like University main loop segments).
        for hub in ["Foyer", "CorridorEast", "CorridorNorth", "CorridorWest"] {
            bp.rooms.insert(hub.into(), mk_room(hub));
        }
        // 8 interconnected degree-2 side rooms paired off the east/west corridors.
        let side_rooms = ["A1", "A2", "A3", "A4", "B1", "B2", "B3", "B4"];
        for sr in side_rooms {
            bp.rooms.insert(sr.into(), mk_room(sr));
        }

        let mut next_id = 1_u64;
        let mut link = |a: Option<&str>, b: &str| {
            bp.doors.push(DoorEdge {
                id: next_id,
                pos: BoardPosition {
                    x: next_id as i64,
                    y: 0,
                    z: 0,
                },
                floor_z: 0,
                room_a: a.map(str::to_string),
                room_b: Some(b.to_string()),
            });
            next_id += 1;
        };

        link(None, "Foyer");
        link(Some("Foyer"), "CorridorEast");
        link(Some("CorridorEast"), "CorridorNorth");
        link(Some("CorridorNorth"), "CorridorWest");
        link(Some("CorridorWest"), "Foyer");

        // Side rooms connect to their corridor AND to each other (degree >= 2!).
        for sr in ["A1", "A2", "A3", "A4"] {
            link(Some("CorridorEast"), sr);
        }
        link(Some("A1"), "A2");
        link(Some("A3"), "A4");
        for sr in ["B1", "B2", "B3", "B4"] {
            link(Some("CorridorWest"), sr);
        }
        link(Some("B1"), "B2");
        link(Some("B3"), "B4");

        bp.compute_transit_centrality();

        let spine = bp.spine_rooms();
        assert!(spine.contains(&"Foyer".to_string()));
        assert!(spine.contains(&"CorridorEast".to_string()));
        assert!(spine.contains(&"CorridorWest".to_string()));
        for sr in side_rooms {
            assert!(
                !spine.contains(&sr.to_string()),
                "degree-2 side room {sr} must NOT bloat Pass 1 spine (got {spine:?})"
            );
        }

        // Pass 2 drill-down from a hot corridor DOES include its adjacent degree-2 side rooms
        // (and any non-spine neighbor like CorridorNorth so nothing is ever orphaned).
        let east_drill = bp.adjacent_leaf_rooms(&["CorridorEast".to_string()]);
        for sr in ["A1", "A2", "A3", "A4"] {
            assert!(
                east_drill.contains(&sr.to_string()),
                "expected {sr} in Pass 2 drill-down, got {east_drill:?}"
            );
        }
        assert!(
            east_drill.contains(&"CorridorNorth".to_string())
                || spine.contains(&"CorridorNorth".to_string()),
            "CorridorNorth must be covered in either Pass 1 spine or Pass 2 drill-down"
        );
    }

    #[test]
    fn large_spine_room_generates_doorway_adjacent_waypoints() {
        let mut bp = ArchitecturalBlueprint::default();
        let mut tiles = Vec::new();
        for x in 0..8 {
            for y in 0..4 {
                tiles.push(BoardPosition { x, y, z: 0 });
            }
        }
        bp.rooms.insert(
            "GrandHall".into(),
            RoomNode {
                name: "GrandHall".into(),
                floor_z: 0,
                interior_tiles: tiles.clone(),
                tiles,
                centroid: Vec2::new(3.5, 1.5),
                area: 32,
                has_exterior_access: false,
            },
        );
        bp.doors.push(DoorEdge {
            id: 1,
            pos: BoardPosition { x: 0, y: 1, z: 0 },
            floor_z: 0,
            room_a: Some("GrandHall".into()),
            room_b: Some("West".into()),
        });
        bp.doors.push(DoorEdge {
            id: 2,
            pos: BoardPosition { x: 7, y: 2, z: 0 },
            floor_z: 0,
            room_a: Some("GrandHall".into()),
            room_b: Some("East".into()),
        });

        let waypoints = bp.room_doorway_waypoints("GrandHall");
        assert_eq!(
            waypoints.len(),
            2,
            "expected 2 doorway-adjacent waypoints for GrandHall"
        );
        let dist = Vec2::new(waypoints[0].x as f32, waypoints[0].y as f32)
            .distance(Vec2::new(waypoints[1].x as f32, waypoints[1].y as f32));
        assert!(dist >= 3.0);
    }

    #[test]
    fn university_style_spine_sweep_behavioral_properties() {
        let mut topo = RoomTopology::default();
        // Long vertical east/west corridors (80 tiles tall) + horizontal top/bottom corridors
        // + central Spare room + entrance Room A1.
        paint_room(&mut topo, "Hallway", 18..=21, 10..=89, 0);
        paint_room(&mut topo, "Teen Bedroom", 78..=81, 10..=89, 0);
        paint_room(&mut topo, "Servant Bedroom", 22..=49, 86..=89, 0);
        paint_room(&mut topo, "Mechanical Room", 50..=77, 86..=89, 0);
        paint_room(&mut topo, "Nursery", 22..=49, 10..=13, 0);
        paint_room(&mut topo, "Garage", 50..=77, 10..=13, 0);
        paint_room(&mut topo, "Room A1", 46..=53, 4..=9, 0);
        paint_room(&mut topo, "Spare room", 42..=57, 46..=53, 0);

        // West wing interconnected degree-2 side rooms (outside Hallway).
        let west_sides = [
            ("A2", 14..=21),
            ("A3", 23..=30),
            ("A4", 32..=39),
            ("A5", 41..=48),
            ("A6", 50..=57),
            ("A7", 59..=66),
            ("A8", 68..=75),
            ("A9", 77..=85),
        ];
        for (name, ys) in &west_sides {
            paint_room(&mut topo, name, 8..=16, ys.clone(), 0);
        }

        // East wing interconnected degree-2 side rooms (outside Teen Bedroom).
        let east_sides = [
            ("B2", 14..=21),
            ("B3", 23..=30),
            ("B4", 32..=39),
            ("B5", 41..=48),
            ("B6", 50..=57),
            ("B7", 59..=66),
            ("B8", 68..=75),
            ("B9", 77..=85),
        ];
        for (name, ys) in &east_sides {
            paint_room(&mut topo, name, 83..=91, ys.clone(), 0);
        }

        // Inner wing interconnected degree-2 side rooms (inside the ring).
        let inner_sides = [
            ("C1", 24..=32, 20..=28),
            ("C2", 24..=32, 30..=38),
            ("C3", 24..=32, 42..=50),
            ("C4", 34..=40, 42..=50),
            ("C5", 24..=32, 15..=19),
            ("Pantry", 24..=32, 56..=64),
            ("C6", 67..=75, 20..=28),
            ("C7", 67..=75, 30..=38),
            ("C8", 67..=75, 42..=50),
            ("C9", 59..=65, 42..=50),
            ("Family Room", 67..=75, 15..=19),
        ];
        for (name, xs, ys) in &inner_sides {
            paint_room(&mut topo, name, xs.clone(), ys.clone(), 0);
        }

        // Build blueprint geometry first, then attach exact static doors (note: intentionally
        // insert middle-of-corridor doors BEFORE endpoint doors to catch remove(0) bugs!).
        let van_pos = BoardPosition { x: 50, y: 1, z: 0 };
        let mut bp = ArchitecturalBlueprint::build_from_static_geometry(
            (100, 100, 1),
            Some(van_pos.clone()),
            &topo,
            None,
            &[],
            &[],
        );

        let mut next_id = 1_u64;
        let mut add_door = |a: Option<&str>, b: &str, x: i64, y: i64| {
            bp.doors.push(DoorEdge {
                id: next_id,
                pos: BoardPosition { x, y, z: 0 },
                floor_z: 0,
                room_a: a.map(str::to_string),
                room_b: Some(b.to_string()),
            });
            next_id += 1;
        };

        // Intentionally insert mid-corridor side-room doors FIRST to stress waypoint ordering.
        for (name, ys) in &west_sides {
            add_door(Some("Hallway"), name, 17, (*ys.start() + *ys.end()) / 2);
        }
        // Interconnect west pairs + corner shortcut A8 <-> A9 <-> Servant Bedroom.
        add_door(Some("A2"), "A3", 12, 22);
        add_door(Some("A4"), "A5", 12, 40);
        add_door(Some("A6"), "A7", 12, 58);
        add_door(Some("A8"), "A9", 12, 76);
        add_door(Some("A9"), "Servant Bedroom", 20, 86);

        for (name, ys) in &east_sides {
            add_door(
                Some("Teen Bedroom"),
                name,
                82,
                (*ys.start() + *ys.end()) / 2,
            );
        }
        // Interconnect east pairs + corner shortcut B8 <-> B9 <-> Mechanical Room.
        add_door(Some("B2"), "B3", 87, 22);
        add_door(Some("B4"), "B5", 87, 40);
        add_door(Some("B6"), "B7", 87, 58);
        add_door(Some("B8"), "B9", 87, 76);
        add_door(Some("B9"), "Mechanical Room", 79, 86);

        // Inner wing doors + inner shortcuts through C3-C4 and C8-C9 to Spare room,
        // plus corner shortcuts C5 <-> Pantry <-> Hallway and Family Room <-> Garage.
        add_door(Some("Hallway"), "C1", 22, 24);
        add_door(Some("Hallway"), "C2", 22, 34);
        add_door(Some("C1"), "C2", 28, 29);
        add_door(Some("Hallway"), "C3", 22, 46);
        add_door(Some("C3"), "C4", 33, 46);
        add_door(Some("C4"), "Spare room", 41, 46);
        add_door(Some("Nursery"), "C5", 28, 14);
        add_door(Some("C5"), "Pantry", 28, 20);
        add_door(Some("Pantry"), "Hallway", 22, 60);

        add_door(Some("Teen Bedroom"), "C6", 77, 24);
        add_door(Some("Teen Bedroom"), "C7", 77, 34);
        add_door(Some("C6"), "C7", 71, 29);
        add_door(Some("Teen Bedroom"), "C8", 77, 46);
        add_door(Some("C8"), "C9", 66, 46);
        add_door(Some("C9"), "Spare room", 58, 46);
        add_door(Some("Garage"), "Family Room", 71, 14);
        add_door(Some("Family Room"), "Teen Bedroom", 77, 17);

        // Main spine ring doors (inserted AFTER side doors to ensure entity order can't help).
        add_door(None, "Room A1", 50, 3);
        add_door(Some("Room A1"), "Nursery", 48, 10);
        add_door(Some("Room A1"), "Garage", 52, 10);
        add_door(Some("Nursery"), "Garage", 50, 12);
        add_door(Some("Nursery"), "Hallway", 22, 12);
        add_door(Some("Garage"), "Teen Bedroom", 77, 12);
        add_door(Some("Hallway"), "Servant Bedroom", 22, 87);
        add_door(Some("Servant Bedroom"), "Mechanical Room", 50, 87);
        add_door(Some("Mechanical Room"), "Teen Bedroom", 77, 87);
        add_door(Some("Hallway"), "Spare room", 31, 50);
        add_door(Some("Spare room"), "Teen Bedroom", 68, 50);

        bp.compute_transit_centrality();

        let spine = bp.spine_rooms();
        let mut ranked: Vec<(String, f32, usize)> = bp
            .rooms
            .keys()
            .map(|n| {
                (
                    n.clone(),
                    bp.transit_centrality.get(n).copied().unwrap_or(0.0),
                    bp.room_degree(n),
                )
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        eprintln!("UNIV spine={spine:?}");
        eprintln!("UNIV top15={:?}", &ranked[..ranked.len().min(15)]);

        let side_room_names: HashSet<String> = west_sides
            .iter()
            .map(|(n, _)| (*n).to_string())
            .chain(east_sides.iter().map(|(n, _)| (*n).to_string()))
            .chain(inner_sides.iter().map(|(n, _, _)| (*n).to_string()))
            .collect();

        // 1. Zero side-room stops in spine_rooms().
        let leaked_side_rooms: Vec<&String> = spine
            .iter()
            .filter(|r| side_room_names.contains(*r))
            .collect();
        assert!(
            leaked_side_rooms.is_empty(),
            "side rooms leaked into spine_rooms(): {leaked_side_rooms:?} (full spine={spine:?})"
        );

        // Verify side rooms remain reachable in adjacent_leaf_rooms() for Pass 2 drill-down.
        let drill = bp.adjacent_leaf_rooms(&spine);
        let drill_set: HashSet<&String> = drill.iter().collect();
        assert!(
            drill_set.contains(&"A8".to_string())
                && drill_set.contains(&"B9".to_string())
                && drill_set.contains(&"C5".to_string())
                && drill_set.contains(&"C7".to_string())
                && drill_set.contains(&"Pantry".to_string())
                && drill_set.contains(&"Family Room".to_string()),
            "side rooms must remain available in adjacent_leaf_rooms() for Pass 2: {drill:?}"
        );

        // 2. Coverage: >= 75% of all rooms on the floor are in or 1-hop adjacent to spine sweep.
        let mut covered: HashSet<String> = spine.iter().cloned().collect();
        for leaf in &drill {
            covered.insert(leaf.clone());
        }
        let coverage = covered.len() as f32 / bp.rooms.len() as f32;
        assert!(
            coverage >= 0.75,
            "spine 1-hop coverage {:.1}% < 75% ({}/{})",
            coverage * 100.0,
            covered.len(),
            bp.rooms.len()
        );

        // 3. No corridor reversals / yo-yo & starts at endpoint nearest entry_pos.
        let count_reversals = |wps: &[BoardPosition], vertical: bool| -> usize {
            let coords: Vec<i64> = wps
                .iter()
                .map(|p| if vertical { p.y } else { p.x })
                .collect();
            let mut dir = 0i64;
            let mut reversals = 0usize;
            for pair in coords.windows(2) {
                let d = (pair[1] - pair[0]).signum();
                if d == 0 {
                    continue;
                }
                if dir != 0 && d != dir {
                    reversals += 1;
                }
                dir = d;
            }
            reversals
        };

        let south_entry = BoardPosition { x: 20, y: 11, z: 0 };
        let north_entry = BoardPosition { x: 20, y: 88, z: 0 };
        let wps_south = bp.room_doorway_waypoints_from("Hallway", Some(south_entry.clone()));
        let wps_north = bp.room_doorway_waypoints_from("Hallway", Some(north_entry.clone()));
        assert!(
            wps_south.len() >= 4,
            "Hallway should have multiple doorway waypoints"
        );
        let rev_south = count_reversals(&wps_south, true);
        let rev_north = count_reversals(&wps_north, true);
        assert_eq!(rev_south, 0, "Hallway south sweep reversed: {wps_south:?}");
        assert_eq!(rev_north, 0, "Hallway north sweep reversed: {wps_north:?}");
        assert!(
            wps_south.first().unwrap().y < wps_south.last().unwrap().y,
            "south entry must start at south end: {wps_south:?}"
        );
        assert!(
            wps_north.first().unwrap().y > wps_north.last().unwrap().y,
            "north entry must start at north end: {wps_north:?}"
        );

        // 4. Efficiency: total polyline travel distance <= 1.6 * floor_bounding_perimeter.
        let entry_pos = BoardPosition { x: 50, y: 5, z: 0 };
        let tour = bp.plan_spine_circuit_from(Some("Room A1"), Some(entry_pos.clone()));
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
        for node in bp.rooms.values() {
            for t in &node.tiles {
                min_x = min_x.min(t.x);
                max_x = max_x.max(t.x);
                min_y = min_y.min(t.y);
                max_y = max_y.max(t.y);
            }
        }
        let floor_perimeter = 2.0 * ((max_x - min_x) as f32 + (max_y - min_y) as f32);

        let mut cursor = Vec2::new(entry_pos.x as f32, entry_pos.y as f32);
        let mut total_dist = 0.0_f32;
        for room in &tour {
            let cur_bp = BoardPosition {
                x: cursor.x.round() as i64,
                y: cursor.y.round() as i64,
                z: 0,
            };
            let wps = bp.room_doorway_waypoints_from(room, Some(cur_bp));
            if wps.is_empty() {
                let c = bp.rooms[room].centroid;
                total_dist += cursor.distance(c);
                cursor = c;
            } else {
                for wp in wps {
                    let p = Vec2::new(wp.x as f32, wp.y as f32);
                    total_dist += cursor.distance(p);
                    cursor = p;
                }
            }
        }
        let ratio = total_dist / floor_perimeter;
        eprintln!(
            "UNIV metrics: coverage={:.1}% tour={tour:?} dist={total_dist:.1} perim={floor_perimeter:.1} ratio={ratio:.2}x rev_south={rev_south} rev_north={rev_north}",
            coverage * 100.0
        );
        assert!(
            ratio <= 1.6,
            "total spine polyline distance {total_dist:.1} exceeds 1.6 * perimeter {floor_perimeter:.1} (ratio={ratio:.2}x, tour={tour:?})"
        );
    }

    #[test]
    fn plan_roam_tour_from_chains_using_exit_position_not_corridor_centroid() {
        let mut topo = RoomTopology::default();
        // 80-tile vertical corridor: centroid is at y=50, south exit is at y=11.
        paint_room(&mut topo, "Hallway", 10..=13, 10..=89, 0);
        // South corridor extends far east so its centroid (x=45, y=11) is far from Hallway's centroid (x=11.5, y=50),
        // even though its doorway is right at the south end of Hallway (14, 11).
        paint_room(&mut topo, "SouthWing", 14..=76, 10..=13, 0);
        // Mid room sits closer to Hallway's centroid (distance ~10) than SouthWing's centroid (~51),
        // even though from y=11 it is 39 tiles back up the hallway!
        paint_room(&mut topo, "MidRoom", 14..=22, 48..=54, 0);

        let mut bp = ArchitecturalBlueprint::build_from_static_geometry(
            (80, 100, 1),
            Some(BoardPosition { x: 11, y: 8, z: 0 }),
            &topo,
            None,
            &[],
            &[],
        );
        bp.doors.push(DoorEdge {
            id: 1,
            pos: BoardPosition { x: 14, y: 11, z: 0 },
            floor_z: 0,
            room_a: Some("Hallway".into()),
            room_b: Some("SouthWing".into()),
        });
        bp.doors.push(DoorEdge {
            id: 2,
            pos: BoardPosition { x: 14, y: 50, z: 0 },
            floor_z: 0,
            room_a: Some("Hallway".into()),
            room_b: Some("MidRoom".into()),
        });

        let targets = vec!["MidRoom".to_string(), "SouthWing".to_string()];
        let tour = bp.plan_roam_tour_from(
            Some("Hallway"),
            Some(BoardPosition { x: 11, y: 11, z: 0 }),
            &targets,
        );
        assert_eq!(
            tour,
            vec!["SouthWing", "MidRoom"],
            "exiting Hallway at y=11 must visit adjacent SouthWing before backtracking to MidRoom at y=50"
        );
    }
}
