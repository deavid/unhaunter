//! Shared `< 1.0`-radius floor drop-position solver used by both the server
//! authority handlers (`ungear-plugin`) and client-side optimistic checks
//! (`uninventory-plugin`).

use unspatial_core::position::Position;

/// Minimum clearance between a dropped floor item and any existing `FloorItemCollidable`.
pub const FLOOR_ITEM_CLEARANCE: f32 = 0.5;

/// Maximum Euclidean offset from `player_pos` when searching for a fallback drop spot.
/// Strictly `< 1.0` so the player can always reach/grab the displaced item from where they stand.
pub const MAX_DROP_OFFSET_EXCLUSIVE: f32 = 1.0;

/// Ordered concentric ring offsets strictly inside `< 1.0` Euclidean distance (same floor `z`).
/// Radii: `0.55` (8 directions) and `0.85` (8 directions, rotated by 22.5°).
const FALLBACK_OFFSETS: &[(f32, f32)] = &[
    // Ring 1: radius 0.55
    (0.55, 0.0),
    (-0.55, 0.0),
    (0.0, 0.55),
    (0.0, -0.55),
    (0.3889, 0.3889),
    (-0.3889, 0.3889),
    (0.3889, -0.3889),
    (-0.3889, -0.3889),
    // Ring 2: radius ~0.86 (rotated half-step)
    (0.795, 0.330),
    (-0.795, 0.330),
    (0.795, -0.330),
    (-0.795, -0.330),
    (0.330, 0.795),
    (-0.330, 0.795),
    (0.330, -0.795),
    (-0.330, -0.795),
];

/// Returns `true` if `candidate` is a valid drop spot (free tile and clear of floor items).
pub fn is_drop_spot_valid(
    candidate: &Position,
    is_tile_free: impl Fn(&Position) -> bool,
    floor_items: &[Position],
) -> bool {
    if !is_tile_free(candidate) {
        return false;
    }
    !floor_items
        .iter()
        .any(|pos| pos.distance(candidate) < FLOOR_ITEM_CLEARANCE)
}

/// Finds a valid same-floor (`z`) drop position for an item near `origin`.
///
/// 1. Tries `origin` first.
/// 2. If blocked, searches concentric rings strictly within distance `< 1.0`.
/// 3. Returns `None` if no valid spot exists within `< 1.0` (caller must deny the move).
pub fn find_drop_position(
    origin: &Position,
    is_tile_free: impl Fn(&Position) -> bool,
    floor_items: &[Position],
) -> Option<Position> {
    if is_drop_spot_valid(origin, &is_tile_free, floor_items) {
        return Some(*origin);
    }

    for &(dx, dy) in FALLBACK_OFFSETS {
        let candidate = Position {
            x: origin.x + dx,
            y: origin.y + dy,
            z: origin.z,
            visual_priority: origin.visual_priority,
        };
        if candidate.distance(origin) >= MAX_DROP_OFFSET_EXCLUSIVE {
            continue;
        }
        if is_drop_spot_valid(&candidate, &is_tile_free, floor_items) {
            return Some(candidate);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(x: f32, y: f32, z: f32) -> Position {
        Position {
            x,
            y,
            z,
            visual_priority: 0.0,
        }
    }

    #[test]
    fn prefers_origin_when_free_and_unobstructed() {
        let origin = pos(3.0, 4.0, 1.0);
        let result = find_drop_position(&origin, |_| true, &[pos(5.0, 4.0, 1.0)]);
        assert_eq!(result, Some(origin));
    }

    #[test]
    fn falls_back_within_unit_radius_when_origin_blocked_by_item() {
        let origin = pos(3.0, 4.0, 1.0);
        let result = find_drop_position(&origin, |_| true, &[origin])
            .expect("should find nearby valid spot");
        let dist = result.distance(&origin);
        assert!(
            (FLOOR_ITEM_CLEARANCE..MAX_DROP_OFFSET_EXCLUSIVE).contains(&dist),
            "unexpected fallback distance: {dist}"
        );
        assert_eq!(result.z, origin.z);
    }

    #[test]
    fn denies_when_all_tiles_blocked() {
        let origin = pos(3.0, 4.0, 1.0);
        assert_eq!(find_drop_position(&origin, |_| false, &[]), None);
    }

    #[test]
    fn denies_when_neighborhood_cluttered_with_floor_items() {
        let origin = pos(3.0, 4.0, 0.0);
        let mut clutter = vec![origin];
        for &(dx, dy) in FALLBACK_OFFSETS {
            clutter.push(pos(origin.x + dx, origin.y + dy, 0.0));
        }
        assert_eq!(find_drop_position(&origin, |_| true, &clutter), None);
    }
}
