//! Fair-play `WorldBelief` & contrast-analysis memory for Theo v3.
//!
//! Pure data structures and deterministic analysis helpers only — no Bevy systems
//! and zero omniscient ghost/map reads. Every fact enters `WorldBelief` solely
//! through fair player instruments, `VisibilityData`-gated world observation,
//! shared `GhostGuess` Journal state, or Squad Radio broadcasts.

use bevy::prelude::*;
use std::collections::{HashMap, HashSet};
use ungear_core::types::gear::kind::GearKind;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;
use unspatial_core::boardposition::BoardPosition;

/// Default staging order following the senior investigator playbook (Stage 2).
pub const STAGING_PLAYBOOK_ORDER: [GearKind; 6] = [
    GearKind::Thermometer,
    GearKind::EMFMeter,
    GearKind::GeigerCounter,
    GearKind::Recorder,
    GearKind::SpiritBox,
    GearKind::Videocam,
];

/// Minimum fraction of recent activity positions that must lie inside the
/// `depth = 12` walkable floodfill around the breach to consider the ghost contained.
pub const CONTAINMENT_ACTIVITY_RATIO: f32 = 0.75;

/// Minimum and maximum spacing (in tiles) between placed haunted objects (Stage 3).
pub const HAUNTED_OBJECT_MIN_SPACING: f32 = 3.0;
pub const HAUNTED_OBJECT_MAX_SPACING: f32 = 8.0;

/// Minimum distance from the breach center so objects aren't piled directly on top of it.
pub const HAUNTED_OBJECT_MIN_BREACH_DIST: f32 = 1.5;

/// Minimum sampled rooms before the mirrored upper-half cold-spot detector activates.
pub const COLD_SPOT_MIN_ROOMS: usize = 6;
/// Lower bound on mirrored upper-half temperature sigma (°C) so ultra-flat baselines
/// don't turn tiny sensor jitter into false cold-spot interrupts.
pub const COLD_SPOT_MIN_SIGMA: f32 = 0.35;
/// Cold-spot interrupt threshold in mirrored upper-half standard deviations below `p50`.
pub const COLD_SPOT_Z_THRESHOLD: f32 = 3.0;
/// Additional cooling (°C) required to re-check a cold-spot room that was already swept.
pub const COLD_SPOT_RECHECK_DROP_C: f32 = 1.5;

/// Maximum number of recent EMF >= 3 activity positions retained in memory.
pub const MAX_RECENT_ACTIVITY_POSITIONS: usize = 256;
/// Maximum age (seconds) of retained EMF activity positions.
pub const RECENT_ACTIVITY_WINDOW_SECS: f64 = 60.0;

/// Maximum radius around the breach center where a staged haunted object still herds well.
pub const HAUNTED_OBJECT_MAX_BREACH_DIST: f32 = 10.0;

/// Thermal drop rate (°C/s) below which the Thermometer's 4.17s lag buffer is still falling fast.
pub const FAST_TEMP_DROP_C_PER_SEC: f32 = -0.25;

/// Minimum breach soak duration (seconds) before soft-eliminating `FreezingTemp`
/// (accounts for the Thermometer's `4.17s` ring-buffer lag / `~10s` 90% settling time).
pub const FREEZING_SOFT_ELIMINATION_SOAK_SECS: f32 = 35.0;

/// Haunted object polarity discovered in-field (`UVTorch` -> `Attractive`, `RedTorch` -> `Repulsive`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HauntedPolarity {
    /// Attracts the ghost — haul inward (spaced `3–8` tiles apart near breach).
    Attractive,
    /// Repels the ghost — never haul inward; evict outward `> 12` tiles in an interior room.
    Repulsive,
    Unknown,
}

/// Fairly observed haunted object tracked in `WorldBelief`.
#[derive(Clone, Debug, PartialEq)]
pub struct HauntedObjectBelief {
    pub entity_bits: u64,
    pub pos: BoardPosition,
    pub exact_xy: Option<Vec2>,
    pub polarity: HauntedPolarity,
    pub relocated: bool,
}

/// A single timestamped instrument reading from a specific roam pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstrumentReading {
    pub value: f32,
    pub pos: Vec3,
    pub timestamp_secs: f64,
    pub roam_idx: u32,
}

/// Fairly observed state and instrument history for one named room.
#[derive(Default, Clone, Debug)]
pub struct RoomBelief {
    /// Latest Thermometer reading (°C), always overwritten on fresh resample.
    pub latest_temp_c: Option<InstrumentReading>,
    /// Latest EMF Meter reading (EMF level), always overwritten on fresh resample.
    pub latest_emf: Option<InstrumentReading>,
    /// Latest Geiger Counter reading (CPM), always overwritten on fresh resample.
    pub latest_cpm: Option<InstrumentReading>,

    pub roams_sampled: u32,
    pub last_sampled_roam: Option<u32>,
    pub last_sampled_secs: f64,

    pub min_temp_seen_c: Option<f32>,
    pub max_emf_seen: Option<f32>,
    pub max_cpm_seen: Option<f32>,
    /// Rate of temperature change (°C/s) computed across consecutive samples (`dt > 0.05s`).
    pub last_temp_dt_per_sec: Option<f32>,
    pub glitch_seen_secs: Option<f64>,

    /// In-field discovered hiding spots and light switches (`(entity_bits, pos, is_on)`).
    pub hiding_spots: Vec<Vec3>,
    pub switch_positions: Vec<(u64, Vec3, Option<bool>)>,
    /// Suppresses turning lights ON in this room until this mission timestamp.
    pub light_suppressed_until_secs: f64,
    /// True once any non-orb evidence (freezing, EMF5, CPM500, Spirit Box, EVP, UV, RL)
    /// has been observed in this room.
    pub non_orb_evidence_seen: bool,
}

impl RoomBelief {
    fn mark_sampled(&mut self, roam_idx: u32, now_secs: f64) {
        if self.last_sampled_roam != Some(roam_idx) {
            self.roams_sampled = self.roams_sampled.saturating_add(1);
            self.last_sampled_roam = Some(roam_idx);
        }
        self.last_sampled_secs = now_secs;
    }

    pub fn is_light_suppressed(&self, now_secs: f64) -> bool {
        now_secs < self.light_suppressed_until_secs
    }
}

/// Fairly observed state for a door entity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoorBelief {
    pub entity_bits: u64,
    pub is_open: Option<bool>,
    pub last_seen_secs: f64,
}

/// Lifecycle state for staging a single investigation tool on the breach (Stage 2).
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolStageStatus {
    #[default]
    Pending,
    InProgress,
    Staged,
    CompletedNegative,
    CompletedPositive,
    Skipped,
}

impl ToolStageStatus {
    pub fn is_done(self) -> bool {
        matches!(
            self,
            Self::Staged | Self::CompletedNegative | Self::CompletedPositive | Self::Skipped
        )
    }
}

/// Median ambient readings computed across sampled rooms for contrast analysis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BaselineStats {
    pub ambient_temp_c: f32,
    pub ambient_emf: f32,
    pub ambient_cpm: f32,
    pub sample_count: usize,
}

/// Two-way shared Journal belief tracking that never tugs-of-war on teammate unmarks.
#[derive(Default, Clone, Debug)]
pub struct JournalBelief {
    pub self_confirmed: HashSet<Evidence>,
    pub teammate_confirmed: HashSet<Evidence>,
    pub ruled_out: HashSet<Evidence>,
    /// Evidences Theo has already attempted to mark out / sync into the Journal.
    pub written_out: HashSet<Evidence>,
    /// Difficulty-scoped allowed ghost pool (empty defaults to all `GhostType`s).
    pub allowed_ghosts: Vec<GhostType>,
    /// Tools available in the Van for the active difficulty.
    pub available_tools: Vec<GearKind>,
}

impl JournalBelief {
    /// Constructs a difficulty-scoped `JournalBelief` (e.g., 2 ghosts on `TutorialChapter1`).
    pub fn for_difficulty(allowed_ghosts: Vec<GhostType>, available_tools: Vec<GearKind>) -> Self {
        Self {
            allowed_ghosts,
            available_tools,
            ..Default::default()
        }
    }

    /// Returns all candidate ghosts compatible with `active_confirmed()` and `ruled_out`,
    /// scoped to `allowed_ghosts` (or all 44 `GhostType`s if `allowed_ghosts` is empty).
    pub fn compatible_ghosts(&self) -> Vec<GhostType> {
        let confirmed = self.active_confirmed();
        let pool: Vec<GhostType> = if self.allowed_ghosts.is_empty() {
            GhostType::all().collect()
        } else {
            self.allowed_ghosts.clone()
        };
        pool.into_iter()
            .filter(|ghost| {
                let evs = ghost.evidences();
                confirmed.iter().all(|e| evs.contains(e))
                    && self.ruled_out.iter().all(|e| !evs.contains(e))
            })
            .collect()
    }

    /// Returns the active confirmed evidence set (`(self ∪ teammate) \ ruled_out`).
    pub fn active_confirmed(&self) -> HashSet<Evidence> {
        self.self_confirmed
            .union(&self.teammate_confirmed)
            .copied()
            .filter(|ev| !self.ruled_out.contains(ev))
            .collect()
    }

    /// Synchronizes local Journal beliefs from the replicated shared `GhostGuess`.
    ///
    /// - Evidences removed from `found` by a teammate are dropped from `teammate_confirmed`
    ///   and `self_confirmed` (never re-added to `self_confirmed`!).
    /// - Newly discovered evidences in `found` that Theo didn't confirm are tracked under
    ///   `teammate_confirmed`.
    /// - `ruled_out` mirrors `missing` verbatim.
    pub fn sync_from_shared_journal(
        &mut self,
        found: &HashSet<Evidence>,
        missing: &HashSet<Evidence>,
    ) {
        // Respect teammate unmarks: never hold onto or re-assert an evidence removed from `found`.
        self.self_confirmed.retain(|ev| found.contains(ev));
        self.teammate_confirmed.retain(|ev| found.contains(ev));

        // Track evidences marked by teammates (not originating from self).
        for &ev in found {
            if !self.self_confirmed.contains(&ev) {
                self.teammate_confirmed.insert(ev);
            }
        }

        // Mirror ruled-out evidences from the shared Journal.
        self.ruled_out = missing.iter().copied().collect();
    }

    pub fn clear(&mut self) {
        self.self_confirmed.clear();
        self.teammate_confirmed.clear();
        self.ruled_out.clear();
        self.written_out.clear();
    }
}

/// Time-bounded soft hints received over Squad Radio.
#[derive(Default, Clone, Debug)]
pub struct RadioHints {
    /// Room name → mission timestamp until which lights should stay off.
    pub lights_off_rooms: HashMap<String, f64>,
    /// Teammate-reported breach room (with optional expiry or confidence).
    pub radio_breach_room: Option<String>,
    /// Teammate help request `(room_name, expires_at_secs)`.
    pub radio_help_room: Option<(String, f64)>,
    pub hunt_warning_until_secs: f64,
    pub regroup_requested: bool,
}

impl RadioHints {
    pub fn is_lights_off_requested(&self, room: &str, now_secs: f64) -> bool {
        self.lights_off_rooms
            .get(room)
            .is_some_and(|&until| now_secs < until)
    }

    pub fn active_help_room(&self, now_secs: f64) -> Option<&str> {
        self.radio_help_room
            .as_ref()
            .filter(|(_, until)| now_secs < *until)
            .map(|(room, _)| room.as_str())
    }

    pub fn is_hunt_warning_active(&self, now_secs: f64) -> bool {
        now_secs < self.hunt_warning_until_secs
    }

    pub fn clear(&mut self) {
        self.lights_off_rooms.clear();
        self.radio_breach_room = None;
        self.radio_help_room = None;
        self.hunt_warning_until_secs = 0.0;
        self.regroup_requested = false;
    }
}

/// Pure fair-play belief state maintained by Theo v3 across a mission.
#[derive(Resource, Default, Clone, Debug)]
pub struct WorldBelief {
    pub rooms: HashMap<String, RoomBelief>,
    pub doors: HashMap<u64, DoorBelief>,
    pub tool_stages: HashMap<GearKind, ToolStageStatus>,
    /// Sustained clear LoS sighting of the GhostBreach room `(room, world_pos, timestamp_secs)`.
    pub sighted_breach_room: Option<(String, Vec3, f64)>,
    pub current_roam: u32,
    pub journal: JournalBelief,
    pub radio: RadioHints,
    pub recent_activity_positions: Vec<(BoardPosition, f64)>,
    pub placed_haunted_objects: Vec<Vec2>,
    pub haunted_objects: Vec<HauntedObjectBelief>,
    /// Cold-spot rooms already checked at the recorded `min_temp_seen_c` (°C).
    pub cold_spot_checked_temp: HashMap<String, f32>,
}

impl WorldBelief {
    pub fn reset(&mut self) {
        self.rooms.clear();
        self.doors.clear();
        self.tool_stages.clear();
        self.sighted_breach_room = None;
        self.current_roam = 0;
        self.journal.clear();
        self.radio.clear();
        self.recent_activity_positions.clear();
        self.placed_haunted_objects.clear();
        self.haunted_objects.clear();
        self.cold_spot_checked_temp.clear();
    }

    /// Records a fresh Thermometer reading (°C) for `room`, overwriting `latest_temp_c`
    /// and updating `last_temp_dt_per_sec` when `dt > 0.05s`.
    pub fn record_temp_sample(
        &mut self,
        room: &str,
        temp_c: f32,
        pos: Vec3,
        now_secs: f64,
        roam_idx: u32,
    ) {
        if !temp_c.is_finite() {
            return;
        }
        let entry = self.rooms.entry(room.to_string()).or_default();
        if let Some(prev) = entry.latest_temp_c {
            let dt = now_secs - prev.timestamp_secs;
            if dt > 0.05 {
                entry.last_temp_dt_per_sec = Some((temp_c - prev.value) / dt as f32);
            }
        }
        entry.latest_temp_c = Some(InstrumentReading {
            value: temp_c,
            pos,
            timestamp_secs: now_secs,
            roam_idx,
        });
        entry.min_temp_seen_c = Some(match entry.min_temp_seen_c {
            Some(prev) => prev.min(temp_c),
            None => temp_c,
        });
        entry.mark_sampled(roam_idx, now_secs);
    }

    /// Returns `true` when the latest Thermometer reading in `room` is dropping rapidly
    /// (`dT/dt < -0.25°C/s`), signaling Theo to pause ~2.5–3.5s for the lag buffer to settle.
    pub fn is_temp_falling_fast(&self, room: &str) -> bool {
        self.rooms
            .get(room)
            .and_then(|r| r.last_temp_dt_per_sec)
            .is_some_and(|rate| rate < FAST_TEMP_DROP_C_PER_SEC)
    }

    /// Returns `true` when `room`'s latest readings are meaningfully anomalous
    /// (temp dropping `>= 1.5°C` below ambient, `< 10°C`, fast drop, or EMF spike),
    /// signaling Theo to slow from sprint to walk so instruments settle cleanly.
    pub fn is_room_reading_interesting(&self, room: &str) -> bool {
        let Some(rb) = self.rooms.get(room) else {
            return false;
        };
        let baseline = self.compute_baseline();
        if let Some(temp) = rb.latest_temp_c {
            let ambient = baseline.as_ref().map_or(15.0, |b| b.ambient_temp_c);
            if ambient - temp.value >= 1.5 || temp.value < 10.0 {
                return true;
            }
        }
        if rb.last_temp_dt_per_sec.is_some_and(|dt| dt <= -0.15) {
            return true;
        }
        if let Some(emf) = rb.latest_emf {
            let ambient = baseline.as_ref().map_or(0.0, |b| b.ambient_emf);
            if emf.value >= 2.5 || emf.value - ambient >= 1.5 {
                return true;
            }
        }
        false
    }

    /// Returns `true` only after soaking the breach long enough (`>= 35s`) to soft-eliminate
    /// `FreezingTemp` despite the Thermometer's `4.17s` ring-buffer lag.
    pub fn can_soft_eliminate_freezing(soak_secs: f32) -> bool {
        soak_secs.is_finite() && soak_secs >= FREEZING_SOFT_ELIMINATION_SOAK_SECS
    }

    /// Records a fresh EMF reading for `room`, overwriting `latest_emf`.
    pub fn record_emf_sample(
        &mut self,
        room: &str,
        emf: f32,
        pos: Vec3,
        now_secs: f64,
        roam_idx: u32,
    ) {
        if !emf.is_finite() {
            return;
        }
        let entry = self.rooms.entry(room.to_string()).or_default();
        entry.latest_emf = Some(InstrumentReading {
            value: emf,
            pos,
            timestamp_secs: now_secs,
            roam_idx,
        });
        entry.max_emf_seen = Some(match entry.max_emf_seen {
            Some(prev) => prev.max(emf),
            None => emf,
        });
        entry.mark_sampled(roam_idx, now_secs);
    }

    /// Records a fresh Geiger Counter CPM reading for `room`, overwriting `latest_cpm`.
    pub fn record_cpm_sample(
        &mut self,
        room: &str,
        cpm: f32,
        pos: Vec3,
        now_secs: f64,
        roam_idx: u32,
    ) {
        if !cpm.is_finite() {
            return;
        }
        let entry = self.rooms.entry(room.to_string()).or_default();
        entry.latest_cpm = Some(InstrumentReading {
            value: cpm,
            pos,
            timestamp_secs: now_secs,
            roam_idx,
        });
        entry.max_cpm_seen = Some(match entry.max_cpm_seen {
            Some(prev) => prev.max(cpm),
            None => cpm,
        });
        entry.mark_sampled(roam_idx, now_secs);
    }

    /// Returns the next tool to stage on the breach following David's playbook order.
    pub fn next_unstaged_tool(&self) -> Option<GearKind> {
        STAGING_PLAYBOOK_ORDER.into_iter().find(|kind| {
            !self
                .tool_stages
                .get(kind)
                .copied()
                .unwrap_or(ToolStageStatus::Pending)
                .is_done()
        })
    }

    pub fn set_tool_stage(&mut self, kind: GearKind, status: ToolStageStatus) {
        self.tool_stages.insert(kind, status);
    }

    /// Computes median ambient baseline stats across all sampled rooms (robust to outliers).
    pub fn compute_baseline(&self) -> Option<BaselineStats> {
        let mut temps: Vec<f32> = self
            .rooms
            .values()
            .filter_map(|r| r.latest_temp_c.map(|s| s.value))
            .collect();
        let mut emfs: Vec<f32> = self
            .rooms
            .values()
            .filter_map(|r| r.latest_emf.map(|s| s.value))
            .collect();
        let mut cpms: Vec<f32> = self
            .rooms
            .values()
            .filter_map(|r| r.latest_cpm.map(|s| s.value))
            .collect();

        let sample_count = temps.len().max(emfs.len()).max(cpms.len());
        if sample_count == 0 {
            return None;
        }

        Some(BaselineStats {
            ambient_temp_c: median(&mut temps).unwrap_or(15.0),
            ambient_emf: median(&mut emfs).unwrap_or(0.0),
            ambient_cpm: median(&mut cpms).unwrap_or(0.0),
            sample_count,
        })
    }

    /// Scores how anomalous `room`'s latest readings are relative to `baseline`.
    pub fn room_anomaly_score(&self, room: &str, baseline: &BaselineStats) -> f32 {
        let Some(rb) = self.rooms.get(room) else {
            return 0.0;
        };

        let mut score = 0.0_f32;

        if let Some(temp) = rb.latest_temp_c {
            let drop = (baseline.ambient_temp_c - temp.value).max(0.0);
            score += drop * 1.5;
            if drop >= 2.0 {
                score += 6.0;
            }
            if temp.value < 9.0 {
                score += 8.0 + (9.0 - temp.value) * 1.5;
            }
        }

        if let Some(emf) = rb.latest_emf {
            let excess = (emf.value - baseline.ambient_emf).max(0.0);
            score += excess * 2.5;
            if emf.value >= 4.0 {
                score += 8.0 + (emf.value - 4.0) * 4.0;
            }
        }

        if let Some(cpm) = rb.latest_cpm {
            let excess = (cpm.value - baseline.ambient_cpm).max(0.0);
            score += excess * 0.015;
            if cpm.value >= 400.0 {
                score += 8.0 + (cpm.value - 400.0) * 0.03;
            }
        }

        if rb.glitch_seen_secs.is_some() {
            score += 4.0;
        }
        if rb.non_orb_evidence_seen {
            score += 10.0;
        }

        score
    }

    /// Computes `(p50_temp_c, sigma_upper_mirrored, room_count)` using the upper half
    /// (`temp >= p50`) mirrored around the median `p50` so cold breach rooms never poison
    /// the ambient baseline or artificially inflate sigma.
    pub fn cold_spot_baseline_sigma(&self) -> Option<(f32, f32, usize)> {
        let mut temps: Vec<f32> = self
            .rooms
            .values()
            .filter_map(|rb| rb.min_temp_seen_c)
            .filter(|t| t.is_finite())
            .collect();
        if temps.len() < COLD_SPOT_MIN_ROOMS {
            return None;
        }
        let p50 = median(&mut temps)?;
        let mut sq_sum = 0.0_f32;
        let mut upper_count = 0_usize;
        for &t in &temps {
            if t >= p50 {
                let d = t - p50;
                sq_sum += d * d;
                upper_count += 1;
            }
        }
        let raw_sigma = if upper_count > 0 {
            (sq_sum / upper_count as f32).sqrt()
        } else {
            0.0
        };
        Some((p50, raw_sigma.max(COLD_SPOT_MIN_SIGMA), temps.len()))
    }

    /// Returns how many mirrored upper-half sigmas below `p50` `room`'s coldest reading is.
    pub fn room_cold_sigma(&self, room: &str) -> Option<f32> {
        let (p50, sigma, _) = self.cold_spot_baseline_sigma()?;
        let t = self.rooms.get(room)?.min_temp_seen_c?;
        if !t.is_finite() {
            return None;
        }
        Some((p50 - t) / sigma)
    }

    /// Returns the coldest room tripping `>= COLD_SPOT_Z_THRESHOLD` that hasn't already
    /// been checked at roughly this temperature (re-trips if it drops another `1.5°C`).
    pub fn coldest_unhandled_cold_spot(&self) -> Option<(String, f32, f32)> {
        let (p50, sigma, _) = self.cold_spot_baseline_sigma()?;
        let mut best: Option<(String, f32, f32)> = None;
        for (name, rb) in &self.rooms {
            let Some(t) = rb.min_temp_seen_c else {
                continue;
            };
            if !t.is_finite() {
                continue;
            }
            let z = (p50 - t) / sigma;
            if z < COLD_SPOT_Z_THRESHOLD {
                continue;
            }
            if let Some(&checked_t) = self.cold_spot_checked_temp.get(name)
                && t > checked_t - COLD_SPOT_RECHECK_DROP_C
            {
                continue;
            }
            let replace = match &best {
                None => true,
                Some((best_name, best_t, _)) => {
                    t < *best_t || ((t - *best_t).abs() < 1e-4 && name < best_name)
                }
            };
            if replace {
                best = Some((name.clone(), t, z));
            }
        }
        best
    }

    /// Marks `room` as cold-checked at its current coldest temperature so we don't loop
    /// on the same cold hallway unless it cools meaningfully further.
    pub fn mark_cold_spot_checked(&mut self, room: &str) {
        if let Some(t) = self
            .rooms
            .get(room)
            .and_then(|rb| rb.min_temp_seen_c)
            .filter(|v| v.is_finite())
        {
            self.cold_spot_checked_temp.insert(room.to_string(), t);
        }
    }

    /// Records a fair EMF >= 3 activity position, pruning stale entries (> 60s)
    /// and capping length at [`MAX_RECENT_ACTIVITY_POSITIONS`].
    pub fn record_activity_position(&mut self, pos: BoardPosition, now_secs: f64) {
        self.recent_activity_positions
            .retain(|&(_, ts)| now_secs - ts <= RECENT_ACTIVITY_WINDOW_SECS);
        self.recent_activity_positions.push((pos, now_secs));
        if self.recent_activity_positions.len() > MAX_RECENT_ACTIVITY_POSITIONS {
            let excess = self.recent_activity_positions.len() - MAX_RECENT_ACTIVITY_POSITIONS;
            self.recent_activity_positions.drain(0..excess);
        }
    }

    /// Returns the top 20th percentile of anomalous sampled rooms (at least 1 if any
    /// rooms are sampled), ordered highest anomaly score first.
    pub fn top_20_percent_anomalous_rooms(&self) -> Vec<String> {
        let Some(baseline) = self.compute_baseline() else {
            return Vec::new();
        };

        let mut scored: Vec<(String, f32)> = self
            .rooms
            .iter()
            .filter(|(_, rb)| {
                rb.latest_temp_c.is_some()
                    || rb.latest_emf.is_some()
                    || rb.latest_cpm.is_some()
                    || rb.glitch_seen_secs.is_some()
                    || rb.non_orb_evidence_seen
            })
            .map(|(name, _)| (name.clone(), self.room_anomaly_score(name, &baseline)))
            .collect();

        if scored.is_empty() {
            return Vec::new();
        }

        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let keep = ((scored.len() as f32) * 0.20).ceil().max(1.0) as usize;
        scored
            .into_iter()
            .take(keep)
            .map(|(name, _)| name)
            .collect()
    }

    /// Returns the best current breach room candidate and its confidence/anomaly score:
    /// 1. Sustained LoS `sighted_breach_room` (highest priority).
    /// 2. Teammate `radio_breach_room`.
    /// 3. Highest-contrast room once baseline coverage has `>= 2` sampled rooms.
    pub fn best_breach_candidate(&self) -> Option<(String, f32)> {
        if let Some((room, _, _)) = &self.sighted_breach_room {
            return Some((room.clone(), 1000.0));
        }
        if let Some(room) = &self.radio.radio_breach_room {
            return Some((room.clone(), 500.0));
        }
        let baseline = self.compute_baseline()?;
        if baseline.sample_count < 2 {
            return None;
        }
        self.top_20_percent_anomalous_rooms()
            .into_iter()
            .next()
            .map(|room| {
                let score = self.room_anomaly_score(&room, &baseline);
                (room, score)
            })
    }

    /// Returns `true` when `>= 75%` of recent breach-floor activity positions fall
    /// inside the `depth = 12` walkable floodfill around the breach (skip hauling
    /// haunted objects when already contained).
    pub fn is_ghost_contained(
        &self,
        breach_floor_activity_positions: &[BoardPosition],
        floodfill_tiles: &HashSet<BoardPosition>,
    ) -> bool {
        if breach_floor_activity_positions.is_empty() || floodfill_tiles.is_empty() {
            return false;
        }
        let inside = breach_floor_activity_positions
            .iter()
            .filter(|pos| floodfill_tiles.contains(pos))
            .count();
        (inside as f32 / breach_floor_activity_positions.len() as f32) >= CONTAINMENT_ACTIVITY_RATIO
    }

    /// Checks David's haunted-object spacing rule: near the breach (not piled right
    /// on top of it), and spaced 3–8 tiles apart from other placed haunted objects.
    pub fn should_space_haunted_object(candidate: Vec2, existing: &[Vec2], breach: Vec2) -> bool {
        let breach_dist = candidate.distance(breach);
        if !(HAUNTED_OBJECT_MIN_BREACH_DIST..=HAUNTED_OBJECT_MAX_BREACH_DIST).contains(&breach_dist)
        {
            return false;
        }
        if existing.is_empty() {
            return true;
        }
        let min_existing = existing
            .iter()
            .map(|pos| candidate.distance(*pos))
            .fold(f32::INFINITY, f32::min);
        (HAUNTED_OBJECT_MIN_SPACING..=HAUNTED_OBJECT_MAX_SPACING).contains(&min_existing)
    }
}

fn median(values: &mut [f32]) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        Some((values[mid - 1] + values[mid]) * 0.5)
    } else {
        Some(values[mid])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_baseline_uses_median_resisting_cold_outlier() {
        let mut belief = WorldBelief::default();
        for (i, room) in ["Hall", "Kitchen", "Living", "Bedroom", "Bath"]
            .into_iter()
            .enumerate()
        {
            let temp = if i == 0 { 1.0 } else { 15.0 };
            belief.record_temp_sample(room, temp, Vec3::ZERO, 10.0, 1);
            belief.record_emf_sample(room, if i == 0 { 5.0 } else { 1.0 }, Vec3::ZERO, 10.0, 1);
        }

        let baseline = belief.compute_baseline().expect("baseline expected");
        assert_eq!(baseline.sample_count, 5);
        assert!((baseline.ambient_temp_c - 15.0).abs() < 1e-4);
        assert!((baseline.ambient_emf - 1.0).abs() < 1e-4);
    }

    #[test]
    fn record_temp_sample_overwrites_old_reading_on_resample() {
        let mut belief = WorldBelief::default();
        belief.record_temp_sample("Kitchen", 6.0, Vec3::new(1.0, 2.0, 0.0), 5.0, 1);
        belief.record_temp_sample("Kitchen", 14.5, Vec3::new(2.0, 3.0, 0.0), 40.0, 2);

        let room = belief.rooms.get("Kitchen").expect("room present");
        let latest = room.latest_temp_c.expect("latest reading present");
        assert_eq!(latest.roam_idx, 2);
        assert!((latest.value - 14.5).abs() < 1e-4);
        assert!((room.min_temp_seen_c.unwrap() - 6.0).abs() < 1e-4);
        assert_eq!(room.roams_sampled, 2);
    }

    #[test]
    fn mirrored_p50_cold_spot_catches_university_spill_and_resists_normal_noise() {
        let mut b = WorldBelief::default();
        // Real 8-room University spine readings at t=119s from coop_univ_exp3.
        let spine = [
            ("Teen Bedroom", 5.6),
            ("Mechanical Room", 6.6),
            ("Servant Bedroom", 7.5),
            ("Home theater", 8.5),
            ("Hallway", 8.6),
            ("Nursery", 8.9),
            ("Spare room", 9.6),
            ("Garage", 10.1),
        ];
        for (i, (room, temp)) in spine.iter().enumerate() {
            b.record_temp_sample(room, *temp, Vec3::ZERO, i as f64, 1);
        }
        let (p50, sigma, count) = b.cold_spot_baseline_sigma().expect("8 rooms >= 6");
        assert_eq!(count, 8);
        assert!(p50 > 8.4 && p50 < 8.8, "expected median ~8.6, got {p50}");
        assert!(
            sigma > 0.7 && sigma < 1.1,
            "expected sigma ~0.9, got {sigma}"
        );

        let (room, temp, z) = b
            .coldest_unhandled_cold_spot()
            .expect("Teen Bedroom should trip >= 3.0 sigma");
        assert_eq!(room, "Teen Bedroom");
        assert!((temp - 5.6).abs() < 1e-4);
        assert!(z >= COLD_SPOT_Z_THRESHOLD, "expected >= 3.0σ, got {z}");

        // Once checked, Teen Bedroom does not re-trip until it cools another >= 1.5°C.
        b.mark_cold_spot_checked("Teen Bedroom");
        assert!(b.coldest_unhandled_cold_spot().is_none());
        b.record_temp_sample("Teen Bedroom", 5.0, Vec3::ZERO, 20.0, 1);
        assert!(b.coldest_unhandled_cold_spot().is_none());
        b.record_temp_sample("Teen Bedroom", 4.0, Vec3::ZERO, 25.0, 1);
        assert_eq!(
            b.coldest_unhandled_cold_spot().map(|(r, _, _)| r),
            Some("Teen Bedroom".to_string())
        );

        // Normal flat baseline with no breach produces zero false positives.
        let mut flat = WorldBelief::default();
        for (i, temp) in [8.5, 8.6, 8.7, 8.8, 8.9, 9.0, 9.1, 9.2].iter().enumerate() {
            flat.record_temp_sample(&format!("R{i}"), *temp, Vec3::ZERO, i as f64, 1);
        }
        assert!(flat.coldest_unhandled_cold_spot().is_none());
    }

    #[test]
    fn top_20_percent_anomalous_rooms_picks_coldest_and_highest_emf() {
        let mut belief = WorldBelief::default();
        for i in 0..10 {
            let name = format!("Room{i}");
            let (temp, emf) = match i {
                3 => (4.0, 2.0),  // Coldest anomaly
                7 => (14.5, 5.0), // Highest EMF anomaly
                _ => (15.0, 1.0), // Boring ambient baseline
            };
            belief.record_temp_sample(&name, temp, Vec3::ZERO, 20.0, 1);
            belief.record_emf_sample(&name, emf, Vec3::ZERO, 20.0, 1);
        }

        let top = belief.top_20_percent_anomalous_rooms();
        assert_eq!(top.len(), 2);
        assert!(top.contains(&"Room3".to_string()));
        assert!(top.contains(&"Room7".to_string()));
    }

    #[test]
    fn is_ghost_contained_checks_75_percent_threshold() {
        let belief = WorldBelief::default();
        let floodfill: HashSet<BoardPosition> =
            (0..5).map(|x| BoardPosition { x, y: 0, z: 0 }).collect();

        let clustered = vec![
            BoardPosition { x: 0, y: 0, z: 0 },
            BoardPosition { x: 1, y: 0, z: 0 },
            BoardPosition { x: 2, y: 0, z: 0 },
            BoardPosition { x: 9, y: 9, z: 0 },
        ];
        assert!(belief.is_ghost_contained(&clustered, &floodfill));

        let scattered = vec![
            BoardPosition { x: 0, y: 0, z: 0 },
            BoardPosition { x: 1, y: 0, z: 0 },
            BoardPosition { x: 8, y: 8, z: 0 },
            BoardPosition { x: 9, y: 9, z: 0 },
        ];
        assert!(!belief.is_ghost_contained(&scattered, &floodfill));
    }

    #[test]
    fn should_space_haunted_object_enforces_3_to_8_tile_spacing() {
        let breach = Vec2::new(10.0, 10.0);
        // Too close to breach (piled on top).
        assert!(!WorldBelief::should_space_haunted_object(
            Vec2::new(10.5, 10.0),
            &[],
            breach
        ));
        // Good first object near breach.
        let first = Vec2::new(13.0, 10.0);
        assert!(WorldBelief::should_space_haunted_object(first, &[], breach));
        // Too close to existing object (< 3 tiles).
        assert!(!WorldBelief::should_space_haunted_object(
            Vec2::new(14.5, 10.0),
            &[first],
            breach
        ));
        // Good spacing (5 tiles from first, ~4.2 from breach).
        assert!(WorldBelief::should_space_haunted_object(
            Vec2::new(13.0, 14.0),
            &[first],
            breach
        ));
        // Too far from existing object (> 8 tiles).
        assert!(!WorldBelief::should_space_haunted_object(
            Vec2::new(13.0, 19.0),
            &[first],
            breach
        ));
    }

    #[test]
    fn sync_from_shared_journal_never_tugs_of_war_on_teammate_unmark() {
        let mut journal = JournalBelief::default();
        journal.self_confirmed.insert(Evidence::FreezingTemp);
        journal.written_out.insert(Evidence::FreezingTemp);

        // Teammate unmarks FreezingTemp and marks EMFLevel5.
        let found: HashSet<Evidence> = [Evidence::EMFLevel5].into_iter().collect();
        let missing: HashSet<Evidence> = [Evidence::SpiritBox].into_iter().collect();
        journal.sync_from_shared_journal(&found, &missing);

        assert!(!journal.self_confirmed.contains(&Evidence::FreezingTemp));
        assert!(journal.teammate_confirmed.contains(&Evidence::EMFLevel5));
        assert!(journal.ruled_out.contains(&Evidence::SpiritBox));
        assert_eq!(
            journal.active_confirmed(),
            [Evidence::EMFLevel5].into_iter().collect()
        );
    }

    #[test]
    fn next_unstaged_tool_follows_exact_playbook_order() {
        let mut belief = WorldBelief::default();
        for expected in [
            GearKind::Thermometer,
            GearKind::EMFMeter,
            GearKind::GeigerCounter,
            GearKind::Recorder,
            GearKind::SpiritBox,
            GearKind::Videocam,
        ] {
            assert_eq!(belief.next_unstaged_tool(), Some(expected));
            belief.set_tool_stage(expected, ToolStageStatus::Staged);
        }
        assert_eq!(belief.next_unstaged_tool(), None);
    }

    #[test]
    fn difficulty_scoped_journal_filters_compatible_ghosts() {
        let two_ghosts = vec![GhostType::BrownLady, GhostType::LadyInWhite];
        let mut journal = JournalBelief::for_difficulty(
            two_ghosts.clone(),
            vec![GearKind::Thermometer, GearKind::EMFMeter],
        );
        assert_eq!(journal.compatible_ghosts(), two_ghosts);

        let unique_ev = two_ghosts[0]
            .evidences()
            .into_iter()
            .find(|ev| !two_ghosts[1].evidences().contains(ev))
            .expect("expected distinguishing evidence");
        journal.self_confirmed.insert(unique_ev);
        assert_eq!(journal.compatible_ghosts(), vec![two_ghosts[0]]);
    }

    #[test]
    fn thermal_lag_dt_dt_and_soft_elimination_soak() {
        let mut belief = WorldBelief::default();
        belief.record_temp_sample("Hall", 14.0, Vec3::ZERO, 10.0, 1);
        assert!(!belief.is_temp_falling_fast("Hall"));

        // Dropping 2.0°C in 2.0s -> -1.0°C/s (fast drop!).
        belief.record_temp_sample("Hall", 12.0, Vec3::ZERO, 12.0, 1);
        assert!(belief.is_temp_falling_fast("Hall"));

        // Stabilizing -> no longer falling fast.
        belief.record_temp_sample("Hall", 11.9, Vec3::ZERO, 14.0, 1);
        assert!(!belief.is_temp_falling_fast("Hall"));

        assert!(!WorldBelief::can_soft_eliminate_freezing(5.0));
        assert!(!WorldBelief::can_soft_eliminate_freezing(34.9));
        assert!(WorldBelief::can_soft_eliminate_freezing(35.0));
    }

    #[test]
    fn recent_activity_positions_prunes_stale_and_caps_len() {
        let mut belief = WorldBelief::default();
        belief.record_activity_position(BoardPosition { x: 1, y: 1, z: 0 }, 0.0);
        belief.record_activity_position(BoardPosition { x: 2, y: 2, z: 0 }, 65.0);
        assert_eq!(belief.recent_activity_positions.len(), 1);
        assert_eq!(belief.recent_activity_positions[0].0.x, 2);

        for i in 0..(MAX_RECENT_ACTIVITY_POSITIONS + 40) {
            belief.record_activity_position(
                BoardPosition {
                    x: i as i64,
                    y: 0,
                    z: 0,
                },
                70.0 + i as f64 * 0.01,
            );
        }
        assert_eq!(
            belief.recent_activity_positions.len(),
            MAX_RECENT_ACTIVITY_POSITIONS
        );
        assert_eq!(
            belief.recent_activity_positions.last().map(|(p, _)| p.x),
            Some((MAX_RECENT_ACTIVITY_POSITIONS + 39) as i64)
        );
    }
}
