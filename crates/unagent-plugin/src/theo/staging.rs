//! Pure Stage 2 physical tool staging & Stage 3 haunted-object placement planner for Theo v3.
//!
//! Deterministic helpers only — no Bevy systems and zero omniscient reads.

use crate::theo::belief::{ToolStageStatus, WorldBelief};
use bevy::prelude::Vec2;
use std::collections::{HashMap, HashSet};
use ungear_core::types::gear::kind::GearKind;
use uninvestigation_core::evidence::Evidence;
use unspatial_core::boardposition::BoardPosition;

/// The 4 passive sensors deployed ON around a known breach so they keep gathering
/// evidence while Theo actively checks Freezing (`Thermometer`) + Orbs (`Videocam`).
pub const PASSIVE_BREACH_SENSORS: [GearKind; 4] = [
    GearKind::EMFMeter,
    GearKind::Recorder,
    GearKind::SpiritBox,
    GearKind::GeigerCounter,
];

/// Anti-cheese cap: never place more than 1 Quartz Stone near the breach.
pub const MAX_QUARTZ_STONES_NEAR_BREACH: usize = 1;

/// Returns `true` only when fewer than [`MAX_QUARTZ_STONES_NEAR_BREACH`] quartz stones are staged.
pub fn can_stage_quartz_near_breach(existing_quartz_count: usize) -> bool {
    existing_quartz_count < MAX_QUARTZ_STONES_NEAR_BREACH
}

/// Minimum distance (in tiles) from the breach center for staged haunted objects.
pub const HAUNTED_DROP_MIN_BREACH_DIST: f32 = 2.0;

/// Maximum distance (in tiles) from the breach center for staged haunted objects.
pub const HAUNTED_DROP_MAX_BREACH_DIST: f32 = 10.0;

/// Recommended Stage 2 staging action for a single tool on the breach.
#[derive(Clone, Debug, PartialEq)]
pub struct StagingPlan {
    pub tool: GearKind,
    pub dwell_secs: f32,
    pub drop_after: bool,
    pub requires_dark_room: bool,
}

impl StagingPlan {
    pub fn for_tool(tool: GearKind) -> Self {
        Self {
            tool,
            dwell_secs: staging_dwell_secs(tool),
            drop_after: should_drop_after_staging(tool),
            requires_dark_room: matches!(tool, GearKind::SpiritBox | GearKind::Videocam),
        }
    }
}

/// Dwell duration (seconds) before dropping or advancing from `kind` during Stage 2.
pub fn staging_dwell_secs(kind: GearKind) -> f32 {
    match kind {
        GearKind::Thermometer => 5.0,
        GearKind::EMFMeter => 1.5,
        GearKind::GeigerCounter => 1.5,
        GearKind::Recorder => 1.5,
        GearKind::SpiritBox => 3.0,
        GearKind::Videocam => 10.0,
        _ => 1.5,
    }
}

/// Returns `true` when `kind` should be physically dropped ON near the breach after staging.
/// All 4 passive sensors (`EMFMeter`, `Recorder`, `SpiritBox`, `GeigerCounter`) are dropped ON;
/// `Thermometer` and `Videocam` stay carried so Theo can check Freezing + Orbs actively.
pub fn should_drop_after_staging(kind: GearKind) -> bool {
    PASSIVE_BREACH_SENSORS.contains(&kind)
}

/// Selects the next passive breach sensor to deploy ON near the breach without looping
/// on already-staged tools, already-deployed floor gear, missing tools, or already
/// confirmed / ruled-out evidences.
pub fn plan_next_stage_tool(
    tool_stages: &HashMap<GearKind, ToolStageStatus>,
    available_tools: &[GearKind],
    carried_tools: &HashSet<GearKind>,
    deployed_breach_tools: &HashSet<GearKind>,
    confirmed_evidences: &HashSet<Evidence>,
    ruled_out_evidences: &HashSet<Evidence>,
) -> Option<StagingPlan> {
    for kind in PASSIVE_BREACH_SENSORS {
        if tool_stages.get(&kind).is_some_and(|s| s.is_done()) {
            continue;
        }
        if !available_tools.is_empty() && !available_tools.contains(&kind) {
            continue;
        }
        if deployed_breach_tools.contains(&kind) {
            continue;
        }
        if !carried_tools.contains(&kind) {
            continue;
        }
        if let Ok(ev) = Evidence::try_from(kind)
            && (confirmed_evidences.contains(&ev) || ruled_out_evidences.contains(&ev))
        {
            continue;
        }
        return Some(StagingPlan::for_tool(kind));
    }
    None
}

/// Chooses where to stage the Spirit Box:
/// - `breach_room` if `breach_lux <= dark_threshold`.
/// - Otherwise the darkest adjacent room with `lux <= dark_threshold`.
/// - `None` if neither the breach nor any adjacent room is dark enough.
pub fn pick_dark_room_for_spirit_box(
    breach_room: &str,
    breach_lux: f32,
    dark_threshold: f32,
    adjacent_rooms: &[(String, f32)],
) -> Option<String> {
    if breach_lux.is_finite() && breach_lux <= dark_threshold {
        return Some(breach_room.to_string());
    }
    adjacent_rooms
        .iter()
        .filter(|(_, lux)| lux.is_finite() && *lux <= dark_threshold)
        .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
        .map(|(name, _)| name.clone())
}

/// Picks a walkable drop tile in a `0.7..=1.8` tile ring around `breach_tile`
/// (avoiding the `0.5`-tile floor-drop obstruction), falling back to `(1.8..=4.0]`
/// tiles if the tight ring is full or obstructed so all 4 passive sensors deploy
/// within `1–4` tiles without stacking invisibly on one pixel.
pub fn compute_stage_drop_tile(
    breach_tile: BoardPosition,
    already_staged: &[BoardPosition],
    walkable_fn: impl Fn(BoardPosition) -> bool,
) -> Option<BoardPosition> {
    let breach_xy = Vec2::new(breach_tile.x as f32, breach_tile.y as f32);
    let mut inner_ring: Vec<(f32, BoardPosition)> = Vec::new();
    let mut outer_ring: Vec<(f32, BoardPosition)> = Vec::new();
    for dy in -4_i64..=4 {
        for dx in -4_i64..=4 {
            let cand = BoardPosition {
                x: breach_tile.x + dx,
                y: breach_tile.y + dy,
                z: breach_tile.z,
            };
            let dist = Vec2::new(cand.x as f32, cand.y as f32).distance(breach_xy);
            if !(0.7..=4.0).contains(&dist) {
                continue;
            }
            if already_staged.contains(&cand) || !walkable_fn(cand.clone()) {
                continue;
            }
            if dist <= 1.8 {
                inner_ring.push((dist, cand));
            } else {
                outer_ring.push((dist, cand));
            }
        }
    }
    let cmp = |a: &(f32, BoardPosition), b: &(f32, BoardPosition)| {
        a.0.total_cmp(&b.0)
            .then_with(|| a.1.x.cmp(&b.1.x))
            .then_with(|| a.1.y.cmp(&b.1.y))
    };
    if !inner_ring.is_empty() {
        inner_ring.sort_by(cmp);
        return inner_ring.into_iter().next().map(|(_, p)| p);
    }
    outer_ring.sort_by(cmp);
    outer_ring.into_iter().next().map(|(_, p)| p)
}

/// Minimum distance (in tiles) away from the breach for evicting a `Repulsive` haunted object.
pub const REPULSIVE_EVICTION_MIN_BREACH_DIST: f32 = 12.0;

/// Selects an interior candidate tile **`> 12.0` tiles** away from `breach_pos`
/// to evict a `RedTorch`-revealed `Repulsive` haunted object (prefers farthest valid tile).
pub fn pick_repulsive_eviction_spot(
    breach_pos: BoardPosition,
    candidates: &[BoardPosition],
) -> Option<BoardPosition> {
    let breach_xy = Vec2::new(breach_pos.x as f32, breach_pos.y as f32);
    candidates
        .iter()
        .filter_map(|cand| {
            let dist = Vec2::new(cand.x as f32, cand.y as f32).distance(breach_xy);
            if dist > REPULSIVE_EVICTION_MIN_BREACH_DIST {
                Some((dist, cand.clone()))
            } else {
                None
            }
        })
        .max_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| a.1.x.cmp(&b.1.x))
                .then_with(|| a.1.y.cmp(&b.1.y))
        })
        .map(|(_, p)| p)
}

/// Returns `true` when Stage 3 haunted-object herding should run.
pub fn should_run_haunted_herding(
    is_large_map: bool,
    ghost_contained: bool,
    already_herded: bool,
) -> bool {
    is_large_map && !ghost_contained && !already_herded
}

/// Selects a walkable breach-floor tile for dropping a hauled haunted object (Stage 3):
/// - Within `2.0..=10.0` tiles of `breach_pos` (near the breach, not piled on top of it).
/// - Spaced `3.0..=8.0` tiles apart from every already-placed haunted object (reusing
///   `WorldBelief::should_space_haunted_object`).
/// - Prefers tiles inside `floodfill_tiles` (`depth = 12` walkable containment zone),
///   falling back to any valid walkable tile meeting spacing if the floodfill is empty/tight.
pub fn pick_haunted_drop_spot(
    breach_pos: BoardPosition,
    existing_placed: &[BoardPosition],
    floodfill_tiles: &HashSet<BoardPosition>,
    walkable_fn: impl Fn(BoardPosition) -> bool,
) -> Option<BoardPosition> {
    let breach_xy = Vec2::new(breach_pos.x as f32, breach_pos.y as f32);
    let existing_xy: Vec<Vec2> = existing_placed
        .iter()
        .map(|p| Vec2::new(p.x as f32, p.y as f32))
        .collect();

    let radius = HAUNTED_DROP_MAX_BREACH_DIST.ceil() as i64;
    let mut in_zone: Vec<(f32, BoardPosition)> = Vec::new();
    let mut fallback: Vec<(f32, BoardPosition)> = Vec::new();

    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let cand = BoardPosition {
                x: breach_pos.x + dx,
                y: breach_pos.y + dy,
                z: breach_pos.z,
            };
            let cand_xy = Vec2::new(cand.x as f32, cand.y as f32);
            let breach_dist = cand_xy.distance(breach_xy);
            if !(HAUNTED_DROP_MIN_BREACH_DIST..=HAUNTED_DROP_MAX_BREACH_DIST)
                .contains(&breach_dist)
            {
                continue;
            }
            if !WorldBelief::should_space_haunted_object(cand_xy, &existing_xy, breach_xy) {
                continue;
            }
            if !walkable_fn(cand.clone()) {
                continue;
            }
            if floodfill_tiles.contains(&cand) {
                in_zone.push((breach_dist, cand));
            } else {
                fallback.push((breach_dist, cand));
            }
        }
    }

    let cmp = |a: &(f32, BoardPosition), b: &(f32, BoardPosition)| {
        a.0.total_cmp(&b.0)
            .then_with(|| a.1.x.cmp(&b.1.x))
            .then_with(|| a.1.y.cmp(&b.1.y))
    };

    if !in_zone.is_empty() {
        in_zone.sort_by(cmp);
        return in_zone.into_iter().next().map(|(_, p)| p);
    }
    fallback.sort_by(cmp);
    fallback.into_iter().next().map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_dwell_and_drop_match_playbook() {
        assert_eq!(staging_dwell_secs(GearKind::Thermometer), 5.0);
        assert_eq!(staging_dwell_secs(GearKind::EMFMeter), 1.5);
        assert_eq!(staging_dwell_secs(GearKind::GeigerCounter), 1.5);
        assert_eq!(staging_dwell_secs(GearKind::Recorder), 1.5);
        assert_eq!(staging_dwell_secs(GearKind::SpiritBox), 3.0);
        assert_eq!(staging_dwell_secs(GearKind::Videocam), 10.0);

        assert!(!should_drop_after_staging(GearKind::Thermometer));
        assert!(should_drop_after_staging(GearKind::EMFMeter));
        assert!(should_drop_after_staging(GearKind::GeigerCounter));
        assert!(should_drop_after_staging(GearKind::Recorder));
        assert!(should_drop_after_staging(GearKind::SpiritBox));
        assert!(!should_drop_after_staging(GearKind::Videocam));

        let cam_plan = StagingPlan::for_tool(GearKind::Videocam);
        assert!(!cam_plan.drop_after);
        assert!(cam_plan.requires_dark_room);
    }

    #[test]
    fn passive_four_tool_array_plans_cleanly_without_looping_on_staged_or_confirmed() {
        let mut stages: HashMap<GearKind, ToolStageStatus> = HashMap::new();
        let carried: HashSet<GearKind> = [
            GearKind::Thermometer,
            GearKind::EMFMeter,
            GearKind::Recorder,
            GearKind::SpiritBox,
            GearKind::GeigerCounter,
            GearKind::Videocam,
        ]
        .into_iter()
        .collect();
        let deployed: HashSet<GearKind> = HashSet::new();
        let confirmed: HashSet<Evidence> = HashSet::new();
        let ruled_out: HashSet<Evidence> = HashSet::new();

        // Stages all 4 passive sensors in order, each marked drop_after=true, never Thermometer/Videocam.
        let mut planned = Vec::new();
        while let Some(plan) = plan_next_stage_tool(
            &stages,
            &[],
            &carried,
            &deployed,
            &confirmed,
            &ruled_out,
        ) {
            assert!(plan.drop_after);
            assert_eq!(plan.requires_dark_room, plan.tool == GearKind::SpiritBox);
            planned.push(plan.tool);
            stages.insert(plan.tool, ToolStageStatus::Staged);
        }
        assert_eq!(
            planned,
            vec![
                GearKind::EMFMeter,
                GearKind::Recorder,
                GearKind::SpiritBox,
                GearKind::GeigerCounter,
            ]
        );

        // Once all 4 are staged, no further staging loop occurs.
        assert_eq!(
            plan_next_stage_tool(&stages, &[], &carried, &deployed, &confirmed, &ruled_out),
            None
        );

        // Already-deployed floor tools, already-confirmed, and ruled-out evidences are skipped.
        let fresh_stages = HashMap::new();
        let deployed_some: HashSet<GearKind> = [GearKind::EMFMeter].into_iter().collect();
        let confirmed_some: HashSet<Evidence> = [Evidence::EVPRecording].into_iter().collect();
        let ruled_out_some: HashSet<Evidence> = [Evidence::CPM500].into_iter().collect();
        let next = plan_next_stage_tool(
            &fresh_stages,
            &[],
            &carried,
            &deployed_some,
            &confirmed_some,
            &ruled_out_some,
        )
        .expect("only SpiritBox remains unstaged");
        assert_eq!(next.tool, GearKind::SpiritBox);
        assert!(next.requires_dark_room);

        // After SpiritBox is also staged, nothing else blocks.
        let mut done_stages = HashMap::new();
        done_stages.insert(GearKind::SpiritBox, ToolStageStatus::Staged);
        assert_eq!(
            plan_next_stage_tool(
                &done_stages,
                &[],
                &carried,
                &deployed_some,
                &confirmed_some,
                &ruled_out_some
            ),
            None
        );
    }

    #[test]
    fn compute_stage_drop_tile_expands_to_4_tiles_when_inner_ring_is_full() {
        let breach = BoardPosition { x: 10, y: 10, z: 0 };
        let breach_xy = Vec2::new(10.0, 10.0);
        let mut staged = Vec::new();
        // Occupy all 8 tiles in 0.7..=1.8 ring, then ask for 4 more tiles -> lands in (1.8..=4.0].
        for _ in 0..12 {
            let tile = compute_stage_drop_tile(breach.clone(), &staged, |_| true)
                .expect("expected walkable tile within 1..=4 tiles");
            let dist = Vec2::new(tile.x as f32, tile.y as f32).distance(breach_xy);
            assert!((0.7..=4.0).contains(&dist), "dist={dist}");
            assert!(!staged.contains(&tile));
            staged.push(tile);
        }
    }

    #[test]
    fn pick_dark_room_for_spirit_box_selects_darkest_qualifying_room() {
        // Breach is already dark enough.
        assert_eq!(
            pick_dark_room_for_spirit_box("Kitchen", 0.3, 0.7, &[("Hall".into(), 0.1)]),
            Some("Kitchen".into())
        );
        // Breach too bright -> pick darkest qualifying adjacent room.
        assert_eq!(
            pick_dark_room_for_spirit_box(
                "Kitchen",
                1.8,
                0.7,
                &[
                    ("Hall".into(), 0.6),
                    ("Pantry".into(), 0.15),
                    ("Living".into(), 1.2),
                ]
            ),
            Some("Pantry".into())
        );
        // No room dark enough -> None.
        assert_eq!(
            pick_dark_room_for_spirit_box(
                "Kitchen",
                1.8,
                0.7,
                &[("Hall".into(), 0.9), ("Living".into(), 1.2)]
            ),
            None
        );
    }

    #[test]
    fn compute_stage_drop_tile_avoids_stacking_tools() {
        let breach = BoardPosition { x: 10, y: 10, z: 0 };
        let mut staged: Vec<BoardPosition> = Vec::new();
        for _ in 0..4 {
            let tile = compute_stage_drop_tile(breach.clone(), &staged, |_| true)
                .expect("expected free adjacent drop tile");
            assert!(!staged.contains(&tile));
            let manhattan = (tile.x - breach.x).abs() + (tile.y - breach.y).abs();
            assert!((1..=2).contains(&manhattan));
            staged.push(tile);
        }
    }

    #[test]
    fn pick_haunted_drop_spot_spaces_second_and_third_objects() {
        let breach = BoardPosition { x: 20, y: 20, z: 0 };
        let floodfill: HashSet<BoardPosition> = (10..=30)
            .flat_map(|y| (10..=30).map(move |x| BoardPosition { x, y, z: 0 }))
            .collect();

        let mut placed: Vec<BoardPosition> = Vec::new();
        for _ in 0..3 {
            let spot = pick_haunted_drop_spot(breach.clone(), &placed, &floodfill, |_| true)
                .expect("expected valid haunted object drop spot");
            let spot_xy = Vec2::new(spot.x as f32, spot.y as f32);
            let breach_dist = spot_xy.distance(Vec2::new(breach.x as f32, breach.y as f32));
            assert!((2.0..=10.0).contains(&breach_dist));
            for prev in &placed {
                let d = spot_xy.distance(Vec2::new(prev.x as f32, prev.y as f32));
                assert!((3.0..=8.0).contains(&d), "expected 3..=8 spacing, got {d}");
            }
            placed.push(spot);
        }

        assert!(should_run_haunted_herding(true, false, false));
        assert!(!should_run_haunted_herding(false, false, false));
        assert!(!should_run_haunted_herding(true, true, false));
        assert!(!should_run_haunted_herding(true, false, true));

        assert!(can_stage_quartz_near_breach(0));
        assert!(!can_stage_quartz_near_breach(1));
        assert!(!can_stage_quartz_near_breach(2));
    }

    #[test]
    fn compute_stage_drop_tile_stays_in_0_7_to_1_8_ring() {
        let breach = BoardPosition { x: 10, y: 10, z: 0 };
        let breach_xy = Vec2::new(10.0, 10.0);
        let mut staged = Vec::new();
        for _ in 0..8 {
            let tile = compute_stage_drop_tile(breach.clone(), &staged, |_| true)
                .expect("expected 8 tiles in 0.7..=1.8 ring");
            let dist = Vec2::new(tile.x as f32, tile.y as f32).distance(breach_xy);
            assert!((0.7..=1.8).contains(&dist), "dist={dist}");
            assert!(!staged.contains(&tile));
            staged.push(tile);
        }
    }

    #[test]
    fn pick_repulsive_eviction_spot_requires_over_12_tiles() {
        let breach = BoardPosition { x: 10, y: 10, z: 0 };
        let too_close = vec![
            BoardPosition { x: 18, y: 10, z: 0 },
            BoardPosition { x: 22, y: 10, z: 0 }, // exactly 12.0 -> rejected
        ];
        assert_eq!(pick_repulsive_eviction_spot(breach.clone(), &too_close), None);

        let mixed = vec![
            BoardPosition { x: 15, y: 10, z: 0 },
            BoardPosition { x: 23, y: 10, z: 0 }, // 13.0 -> valid
            BoardPosition { x: 28, y: 10, z: 0 }, // 18.0 -> farthest valid
        ];
        assert_eq!(
            pick_repulsive_eviction_spot(breach, &mixed),
            Some(BoardPosition { x: 28, y: 10, z: 0 })
        );
    }
}
