use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::visibility_data::VisibilityData;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;

/// A SystemParam to easily perform pathfinding in systems.
///
/// ## Note on VisibilityData
///
/// `VisibilityData` is a per-agent `Component` (not a global `Resource`), since different
/// agents (player, ghost) will have distinct visibility cones. This prevents it from being
/// included in the `Pathfinder` SystemParam directly. Callers must query their own agent's
/// `VisibilityData` and pass it explicitly to `find_path` or `find_path_to_interactive`.
#[derive(SystemParam)]
pub struct Pathfinder<'w> {
    pub board_topology: Res<'w, BoardTopology>,
    pub board_collision: Res<'w, BoardCollisionField>,
}

impl Pathfinder<'_> {
    /// Performs A* pathfinding from start to goal position.
    ///
    /// Returns a smoothed path if one exists, or an empty vector if no path is found.
    pub fn find_path(
        &self,
        start: Position,
        goal: Position,
        visibility_data: &VisibilityData,
    ) -> Vec<BoardPosition> {
        find_path(
            start,
            goal,
            &self.board_topology,
            &self.board_collision,
            visibility_data,
        )
    }

    /// Performs A* pathfinding from start to an interactive object's position.
    ///
    /// Unlike `find_path`, this treats the goal position as walkable even if it has collision,
    /// which is useful for pathfinding to interactive objects like closed doors.
    /// Returns a smoothed path if one exists, or an empty vector if no path is found.
    pub fn find_path_to_interactive(
        &self,
        start: Position,
        goal: Position,
        visibility_data: &VisibilityData,
    ) -> Vec<BoardPosition> {
        find_path_to_interactive(
            start,
            goal,
            &self.board_topology,
            &self.board_collision,
            visibility_data,
        )
    }
}

/// A* pathfinding node for the priority queue
#[derive(Debug, Clone, PartialEq, Eq)]
struct PathNode {
    position: BoardPosition,
    f_cost: i32, // g_cost + h_cost
    g_cost: i32, // Distance from start
    h_cost: i32, // Heuristic distance to goal
}

impl PathNode {
    fn new(position: BoardPosition, g_cost: i32, h_cost: i32) -> Self {
        Self {
            position,
            f_cost: g_cost + h_cost,
            g_cost,
            h_cost,
        }
    }
}

impl Ord for PathNode {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse ordering for min-heap behavior
        other
            .f_cost
            .cmp(&self.f_cost)
            .then_with(|| other.h_cost.cmp(&self.h_cost))
    }
}

impl PartialOrd for PathNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Calculates Manhattan distance heuristic between two board positions
fn heuristic(a: &BoardPosition, b: &BoardPosition) -> i32 {
    ((a.x - b.x).abs() + (a.y - b.y).abs()) as i32
}

/// Helper function to check if a board position is visible to the player
/// Note: This assumes visibility is a constraint for pathfinding.
pub fn is_visible(
    pos: &BoardPosition,
    board_topology: &BoardTopology,
    visibility_data: &VisibilityData,
) -> bool {
    if let Some(idx) = pos.ndidx_checked(board_topology.map_size)
        && let Some(visibility) = visibility_data.visibility_field.get(idx)
    {
        return *visibility > 0.0; // Assume visibility > 0 means visible
    }
    false // Out of bounds or no visibility data means not visible
}

/// Gets valid neighboring positions for pathfinding, optionally enforcing visibility.
pub fn get_neighbors_opt(
    pos: &BoardPosition,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    visibility_data: Option<&VisibilityData>,
) -> Vec<BoardPosition> {
    let mut neighbors = Vec::new();

    // Check 4-directional movement (up, down, left, right)
    let directions = [
        (0, -1), // Up
        (0, 1),  // Down
        (-1, 0), // Left
        (1, 0),  // Right
    ];

    for (dx, dy) in directions {
        let neighbor = BoardPosition {
            x: pos.x + dx,
            y: pos.y + dy,
            z: pos.z, // Stay on same floor for now
        };

        // Check if the neighbor is within bounds, walkable, and (optionally) visible
        if let Some(idx) = neighbor.ndidx_checked(board_topology.map_size)
            && let Some(collision_data) = board_collision.0.get(idx)
            && collision_data.player_free
            && visibility_data.is_none_or(|vis| is_visible(&neighbor, board_topology, vis))
        {
            neighbors.push(neighbor);
        }
    }

    neighbors
}

/// Reconstructs the path from the came_from map
fn reconstruct_path(
    came_from: &HashMap<BoardPosition, BoardPosition>,
    start: BoardPosition,
    goal: BoardPosition,
) -> Vec<BoardPosition> {
    let mut path = Vec::new();
    let mut current = goal.clone();

    // Build path backwards from goal to start
    while current != start {
        path.push(current.clone());
        if let Some(parent) = came_from.get(&current) {
            current = parent.clone();
        } else {
            // Path reconstruction failed
            warn!("Path reconstruction failed at position {:?}", current);
            return Vec::new();
        }
    }

    // Add start position and reverse to get forward path
    path.push(start);
    path.reverse();
    path
}

/// Performs A* pathfinding from start to goal position, optionally enforcing `VisibilityData`.
/// When `visibility_data` is `Some`, behaves identically to [`find_path`]; when `None`,
/// still strictly enforces `board_collision.player_free` for coarse unseen-room legs.
pub fn find_path_with_optional_visibility(
    start: Position,
    goal: Position,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    visibility_data: Option<&VisibilityData>,
) -> Vec<BoardPosition> {
    let start_board = start.to_board_position();
    let goal_board = goal.to_board_position();

    // Early exit if start equals goal
    if start_board == goal_board {
        return vec![start_board];
    }

    // Check if start and goal positions are valid, walkable, and (optionally) visible
    if let Some(start_idx) = start_board.ndidx_checked(board_topology.map_size) {
        if let Some(start_collision) = board_collision.0.get(start_idx) {
            if !start_collision.player_free {
                warn!("Start position {:?} is not walkable", start_board);
                return Vec::new();
            }
            if visibility_data.is_some_and(|vis| !is_visible(&start_board, board_topology, vis)) {
                warn!("Start position {:?} is not visible", start_board);
                return Vec::new();
            }
        }
    } else {
        warn!("Start position {:?} is out of bounds", start_board);
        return Vec::new();
    }

    if let Some(goal_idx) = goal_board.ndidx_checked(board_topology.map_size) {
        if let Some(goal_collision) = board_collision.0.get(goal_idx) {
            if !goal_collision.player_free {
                warn!("Goal position {:?} is not walkable", goal_board);
                return Vec::new();
            }
            if visibility_data.is_some_and(|vis| !is_visible(&goal_board, board_topology, vis)) {
                warn!("Goal position {:?} is not visible", goal_board);
                return Vec::new();
            }
        }
    } else {
        warn!("Goal position {:?} is out of bounds", goal_board);
        return Vec::new();
    }

    // A* algorithm implementation
    let mut open_set = BinaryHeap::new();
    let mut closed_set = HashSet::new();
    let mut came_from = HashMap::new();
    let mut g_costs = HashMap::new();

    // Initialize with start position
    let start_h = heuristic(&start_board, &goal_board);
    open_set.push(PathNode::new(start_board.clone(), 0, start_h));
    g_costs.insert(start_board.clone(), 0);

    while let Some(current_node) = open_set.pop() {
        let current_pos = current_node.position.clone();

        // Check if we reached the goal
        if current_pos == goal_board {
            let raw_path = reconstruct_path(&came_from, start_board, goal_board);
            return smooth_path_opt(raw_path, board_topology, board_collision, visibility_data);
        }

        // Move current to closed set
        closed_set.insert(current_pos.clone());

        // Check all neighbors
        for neighbor in get_neighbors_opt(
            &current_pos,
            board_topology,
            board_collision,
            visibility_data,
        ) {
            if closed_set.contains(&neighbor) {
                continue;
            }

            let tentative_g = current_node.g_cost + 1; // Movement cost is always 1

            let neighbor_g = g_costs.get(&neighbor).copied().unwrap_or(i32::MAX);

            if tentative_g < neighbor_g {
                // Found a better path to this neighbor
                came_from.insert(neighbor.clone(), current_pos.clone());
                g_costs.insert(neighbor.clone(), tentative_g);

                let h_cost = heuristic(&neighbor, &goal_board);
                open_set.push(PathNode::new(neighbor, tentative_g, h_cost));
            }
        }
    }

    // No path found
    debug!("No path found from {:?} to {:?}", start_board, goal_board);
    Vec::new()
}

/// Performs A* pathfinding from start to goal position
/// Returns a vector of BoardPositions representing the path, or empty vector if no path found
pub fn find_path(
    start: Position,
    goal: Position,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    visibility_data: &VisibilityData,
) -> Vec<BoardPosition> {
    find_path_with_optional_visibility(
        start,
        goal,
        board_topology,
        board_collision,
        Some(visibility_data),
    )
}

/// Performs A* pathfinding from start to goal position for interactive objects.
/// Unlike find_path, this function treats the goal position as walkable even if it has collision,
/// which is useful for pathfinding to interactive objects like closed doors.
/// Returns a vector of BoardPositions representing the path, or empty vector if no path found
pub fn find_path_to_interactive(
    start: Position,
    goal: Position,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    visibility_data: &VisibilityData,
) -> Vec<BoardPosition> {
    let start_board = start.to_board_position();
    let goal_board = goal.to_board_position();

    // Early exit if start equals goal
    if start_board == goal_board {
        return vec![start_board];
    }

    // Check if start position is valid, walkable, and visible
    if let Some(start_idx) = start_board.ndidx_checked(board_topology.map_size) {
        if let Some(start_collision) = board_collision.0.get(start_idx) {
            if !start_collision.player_free {
                warn!("Start position {:?} is not walkable", start_board);
                return Vec::new();
            }
            if !is_visible(&start_board, board_topology, visibility_data) {
                warn!("Start position {:?} is not visible", start_board);
                return Vec::new();
            }
        }
    } else {
        warn!("Start position {:?} is out of bounds", start_board);
        return Vec::new();
    }

    // Check if goal position is within bounds and visible (but don't check walkability - treat as walkable)
    if goal_board.ndidx_checked(board_topology.map_size).is_none() {
        warn!("Goal position {:?} is out of bounds", goal_board);
        return Vec::new();
    }
    if !is_visible(&goal_board, board_topology, visibility_data) {
        warn!("Goal position {:?} is not visible", goal_board);
        return Vec::new();
    }

    // A* algorithm implementation with special handling for goal position
    let mut open_set = BinaryHeap::new();
    let mut closed_set = HashSet::new();
    let mut came_from = HashMap::new();
    let mut g_costs = HashMap::new();

    // Initialize with start position
    let start_h = heuristic(&start_board, &goal_board);
    open_set.push(PathNode::new(start_board.clone(), 0, start_h));
    g_costs.insert(start_board.clone(), 0);

    while let Some(current_node) = open_set.pop() {
        let current_pos = current_node.position.clone();

        // Check if we reached the goal
        if current_pos == goal_board {
            let raw_path = reconstruct_path(&came_from, start_board, goal_board);
            return smooth_path(raw_path, board_topology, board_collision, visibility_data);
        }

        // Move current to closed set
        closed_set.insert(current_pos.clone());

        // Check all neighbors - use special function that treats goal as walkable
        for neighbor in get_neighbors_to_interactive(
            &current_pos,
            board_topology,
            board_collision,
            visibility_data,
            &goal_board,
        ) {
            if closed_set.contains(&neighbor) {
                continue;
            }

            let tentative_g = current_node.g_cost + 1; // Movement cost is always 1

            let neighbor_g = g_costs.get(&neighbor).copied().unwrap_or(i32::MAX);

            if tentative_g < neighbor_g {
                // Found a better path to this neighbor
                came_from.insert(neighbor.clone(), current_pos.clone());
                g_costs.insert(neighbor.clone(), tentative_g);

                let h_cost = heuristic(&neighbor, &goal_board);
                open_set.push(PathNode::new(neighbor, tentative_g, h_cost));
            }
        }
    }

    // No path found
    debug!("No path found from {:?} to {:?}", start_board, goal_board);
    Vec::new()
}

/// Gets valid neighboring positions for pathfinding to interactive objects.
/// Treats the goal position as walkable even if it has collision.
fn get_neighbors_to_interactive(
    pos: &BoardPosition,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    visibility_data: &VisibilityData,
    goal: &BoardPosition,
) -> Vec<BoardPosition> {
    let mut neighbors = Vec::new();

    // Check 4-directional movement (up, down, left, right)
    let directions = [
        (0, -1), // Up
        (0, 1),  // Down
        (-1, 0), // Left
        (1, 0),  // Right
    ];

    for (dx, dy) in directions {
        let neighbor = BoardPosition {
            x: pos.x + dx,
            y: pos.y + dy,
            z: pos.z, // Stay on same floor for now
        };

        // Check if the neighbor is within bounds
        if let Some(idx) = neighbor.ndidx_checked(board_topology.map_size) {
            // If this is the goal position, always treat it as walkable (but still check visibility)
            if neighbor == *goal {
                if is_visible(&neighbor, board_topology, visibility_data) {
                    neighbors.push(neighbor);
                }
            } else if let Some(collision_data) = board_collision.0.get(idx) {
                // For non-goal positions, check walkability and visibility normally
                if collision_data.player_free
                    && is_visible(&neighbor, board_topology, visibility_data)
                {
                    neighbors.push(neighbor);
                }
            }
        }
    }

    neighbors
}

/// Smooths a path by removing unnecessary waypoints using line-of-sight checks
/// against a caller-supplied walkability predicate.
pub fn smooth_path_with_fn(
    path: Vec<BoardPosition>,
    passable_fn: &dyn Fn(BoardPosition) -> bool,
) -> Vec<BoardPosition> {
    if path.len() <= 2 {
        return path; // Can't smooth paths with 2 or fewer points
    }

    let mut smoothed = vec![path[0].clone()]; // Always keep start position
    let mut current_index = 0;

    while current_index < path.len() - 1 {
        // Find the furthest point we can see from current position
        let mut furthest_visible = current_index + 1;

        for i in (current_index + 2)..path.len() {
            if has_line_of_sight_with_fn(&path[current_index], &path[i], passable_fn) {
                furthest_visible = i;
            } else {
                break; // Can't see further, stop here
            }
        }

        smoothed.push(path[furthest_visible].clone());
        current_index = furthest_visible;
    }

    smoothed
}

/// Smooths a path by removing unnecessary waypoints using line-of-sight checks,
/// optionally enforcing `VisibilityData`.
pub fn smooth_path_opt(
    path: Vec<BoardPosition>,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    visibility_data: Option<&VisibilityData>,
) -> Vec<BoardPosition> {
    let passable = |pos: BoardPosition| match visibility_data {
        Some(vis) => is_walkable_and_visible(&pos, board_topology, board_collision, vis),
        None => is_walkable(&pos, board_topology, board_collision),
    };
    smooth_path_with_fn(path, &passable)
}

/// Smooths a path by removing unnecessary waypoints using line-of-sight checks.
/// This creates more natural-looking paths that move diagonally when possible
/// while still avoiding collisions and invisible areas.
fn smooth_path(
    path: Vec<BoardPosition>,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    visibility_data: &VisibilityData,
) -> Vec<BoardPosition> {
    smooth_path_opt(path, board_topology, board_collision, Some(visibility_data))
}

/// Checks if there's a clear line of sight between two board positions on the same floor
/// with a 1-tile (`3x3`) clearance halo around every intermediate tile so a physical collider
/// can take smooth diagonal shortcuts across open rooms without clipping walls, furniture,
/// or doorframes.
pub fn has_cleared_line_of_sight_with_fn(
    from: &BoardPosition,
    to: &BoardPosition,
    passable_fn: &dyn Fn(BoardPosition) -> bool,
) -> bool {
    if from.z != to.z {
        return false;
    }
    if from == to {
        return true;
    }

    let (Some(dx_i), Some(dy_i)) = (to.x.checked_sub(from.x), to.y.checked_sub(from.y)) else {
        return false;
    };
    let (Some(adx), Some(ady)) = (dx_i.checked_abs(), dy_i.checked_abs()) else {
        return false;
    };

    if !has_line_of_sight_with_fn(from, to, passable_fn) {
        return false;
    }

    let check_halo = |center: &BoardPosition| -> bool {
        for ox in -1..=1 {
            for oy in -1..=1 {
                let (Some(x), Some(y)) = (center.x.checked_add(ox), center.y.checked_add(oy))
                else {
                    return false;
                };
                if !passable_fn(BoardPosition { x, y, z: from.z }) {
                    return false;
                }
            }
        }
        true
    };

    // 1-tile adjacent diagonal steps skip intermediate sample points below, so check the
    // 3x3 clearance halo around `to` explicitly (cardinal corners are already checked above).
    if adx == 1 && ady == 1 {
        return check_halo(to);
    }

    let dx = dx_i as f64;
    let dy = dy_i as f64;
    let distance = (dx * dx + dy * dy).sqrt();
    let raw_samples = (distance * 2.0).ceil();
    if !raw_samples.is_finite() || raw_samples > i32::MAX as f64 {
        return false;
    }
    let sample_count = raw_samples as i32;

    for i in 1..sample_count {
        let t = i as f64 / sample_count as f64;
        let sample_pos = BoardPosition {
            x: (from.x as f64 + dx * t).round() as i64,
            y: (from.y as f64 + dy * t).round() as i64,
            z: from.z,
        };
        if sample_pos == *from || sample_pos == *to {
            continue;
        }
        if !check_halo(&sample_pos) {
            return false;
        }
    }

    true
}

/// Checks if there's a clear line of sight between two board positions by sampling every
/// `0.5` tiles along the segment against `passable_fn`.
pub fn has_line_of_sight_with_fn(
    from: &BoardPosition,
    to: &BoardPosition,
    passable_fn: &dyn Fn(BoardPosition) -> bool,
) -> bool {
    // If positions are the same, there's always line of sight
    if from == to {
        return true;
    }

    // Reject coordinate deltas that would overflow i64 arithmetic.
    let (Some(dx_i), Some(dy_i)) = (to.x.checked_sub(from.x), to.y.checked_sub(from.y)) else {
        return false;
    };
    let (Some(dx), Some(dy)) = (dx_i.checked_abs(), dy_i.checked_abs()) else {
        return false;
    };

    // If positions are adjacent (Manhattan distance 1) or diagonal, enforce orthogonal corner clearance
    // so a physical collider never clips a doorway/wall corner on a diagonal step.
    if dx <= 1 && dy <= 1 && dx + dy <= 2 {
        if !passable_fn(to.clone()) {
            return false;
        }
        if dx == 1 && dy == 1 {
            let corner_x = BoardPosition {
                x: to.x,
                y: from.y,
                z: from.z,
            };
            let corner_y = BoardPosition {
                x: from.x,
                y: to.y,
                z: from.z,
            };
            return passable_fn(corner_x) && passable_fn(corner_y);
        }
        return true;
    }

    // For longer distances, sample points along the line and enforce orthogonal corner clearance
    // whenever consecutive rounded tiles step diagonally.
    let dx_f = dx_i as f64;
    let dy_f = dy_i as f64;
    let distance = (dx_f * dx_f + dy_f * dy_f).sqrt();
    let raw_samples = (distance * 2.0).ceil();
    if !raw_samples.is_finite() || raw_samples > i32::MAX as f64 {
        return false;
    }

    // Sample every 0.5 units along the line
    let sample_count = raw_samples as i32;
    let mut prev = from.clone();

    for i in 1..=sample_count {
        let t = i as f64 / sample_count as f64;
        let sample_pos = if i == sample_count {
            to.clone()
        } else {
            BoardPosition {
                x: (from.x as f64 + dx_f * t).round() as i64,
                y: (from.y as f64 + dy_f * t).round() as i64,
                z: from.z,
            }
        };

        if !passable_fn(sample_pos.clone()) {
            return false;
        }
        if sample_pos.x != prev.x && sample_pos.y != prev.y {
            let corner_x = BoardPosition {
                x: sample_pos.x,
                y: prev.y,
                z: from.z,
            };
            let corner_y = BoardPosition {
                x: prev.x,
                y: sample_pos.y,
                z: from.z,
            };
            if !passable_fn(corner_x) || !passable_fn(corner_y) {
                return false;
            }
        }
        prev = sample_pos;
    }

    true
}

/// Helper function to check if a board position is walkable
fn is_walkable(
    pos: &BoardPosition,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
) -> bool {
    if let Some(idx) = pos.ndidx_checked(board_topology.map_size)
        && let Some(collision_data) = board_collision.0.get(idx)
    {
        return collision_data.player_free;
    }
    false
}

/// Helper function to check if a board position is both walkable and visible
fn is_walkable_and_visible(
    pos: &BoardPosition,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    visibility_data: &VisibilityData,
) -> bool {
    is_walkable(pos, board_topology, board_collision)
        && is_visible(pos, board_topology, visibility_data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_cleared_line_of_sight_allows_open_room_diagonal_and_blocks_near_wall() {
        let bp = |x, y| BoardPosition { x, y, z: 0 };

        // Wide open room: diagonal (2,2) -> (8,6) passes cleanly.
        assert!(has_cleared_line_of_sight_with_fn(
            &bp(2, 2),
            &bp(8, 6),
            &|_| true
        ));

        // Obstacle 1 tile from the diagonal path blocks cleared diagonal cut.
        let near_wall = |p: BoardPosition| !(p.x == 5 && p.y == 3);
        assert!(!has_cleared_line_of_sight_with_fn(
            &bp(2, 2),
            &bp(8, 6),
            &near_wall
        ));

        // Obstacle far away (2+ tiles off the line) still allows diagonal shortcut.
        let far_wall = |p: BoardPosition| !(p.x == 5 && p.y == 1);
        assert!(has_cleared_line_of_sight_with_fn(
            &bp(2, 2),
            &bp(8, 6),
            &far_wall
        ));

        // Different floors never pass.
        assert!(!has_cleared_line_of_sight_with_fn(
            &BoardPosition { x: 2, y: 2, z: 0 },
            &BoardPosition { x: 8, y: 6, z: 1 },
            &|_| true
        ));
    }

    #[test]
    fn has_cleared_line_of_sight_checks_adjacent_diagonal_halo_and_extreme_coords() {
        let bp = |x, y| BoardPosition { x, y, z: 0 };

        // 1-tile diagonal (0,0) -> (1,1) checks the 3x3 clearance halo around (1,1).
        assert!(has_cleared_line_of_sight_with_fn(
            &bp(0, 0),
            &bp(1, 1),
            &|_| true
        ));
        let obstacle_beside_target = |p: BoardPosition| !(p.x == 2 && p.y == 1);
        assert!(!has_cleared_line_of_sight_with_fn(
            &bp(0, 0),
            &bp(1, 1),
            &obstacle_beside_target,
        ));

        // Extreme coordinates must not overflow/panic and must return false cleanly.
        assert!(!has_cleared_line_of_sight_with_fn(
            &bp(i64::MIN, 0),
            &bp(i64::MAX, 0),
            &|_| true,
        ));
        assert!(!has_cleared_line_of_sight_with_fn(
            &bp(i64::MAX - 1, 0),
            &bp(i64::MAX, 1),
            &|_| true,
        ));
    }

    #[test]
    fn has_line_of_sight_with_fn_rejects_diagonal_corner_clip() {
        // Wall at (25, 28) blocks diagonal shortcut (24, 28) -> (25, 27) and (24, 28) -> (26, 26).
        let wall = BoardPosition { x: 25, y: 28, z: 0 };
        let passable = |p: BoardPosition| p != wall;
        assert!(!has_line_of_sight_with_fn(
            &BoardPosition { x: 24, y: 28, z: 0 },
            &BoardPosition { x: 25, y: 27, z: 0 },
            &passable,
        ));
        assert!(!has_line_of_sight_with_fn(
            &BoardPosition { x: 24, y: 28, z: 0 },
            &BoardPosition { x: 26, y: 26, z: 0 },
            &passable,
        ));
        // Clear open space allows the same diagonal.
        assert!(has_line_of_sight_with_fn(
            &BoardPosition { x: 24, y: 28, z: 0 },
            &BoardPosition { x: 25, y: 27, z: 0 },
            &|_| true,
        ));
    }
}
