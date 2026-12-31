use bevy::prelude::*;
use std::f32::consts::TAU;
use unspatial_core::position::Position;

/// Floor-separation weighting factor along Z in 3D tile space.
pub const RF_FLOOR_WEIGHT: f32 = 3.5;
/// Minimum `Device <-> Van` chord length (tiles) for line-of-transmission interference.
pub const RF_MIN_SEGMENT_LEN: f32 = 3.0;
/// Lower projection parameter bound along the `Device -> Van` chord (excludes device origin).
pub const RF_T_MIN: f32 = 0.05;
/// Upper projection parameter bound along the `Device -> Van` chord (excludes van doorway).
pub const RF_T_MAX: f32 = 0.95;
/// Maximum perpendicular distance (tiles) from the RF chord where an anomaly induces static.
pub const RF_MAX_PERP_DIST: f32 = 2.6;

/// Fast attack smoothing time constant (seconds) for RF interference onset.
pub const RF_TAU_ATTACK_SECS: f32 = 0.12;
/// Crisp release smoothing time constant (seconds) for RF interference clearing.
pub const RF_TAU_RELEASE_SECS: f32 = 0.55;

/// Private anomaly descriptor — coordinates are NEVER exposed to UI crates.
#[derive(Debug, Clone, Copy)]
struct RfAnomalyNode {
    position: Position,
    agitation: f32,
}

/// Decoupled RF line-of-transmission anomaly field.
///
/// Tracks the parked Van receiver anchor (`VanEntryPoint` centroid) and active haunting
/// anomaly positions privately, exposing ONLY a scalar `0.0..=1.0` interference query
/// per `Device <-> Van` chord.
#[derive(Resource, Debug, Default, Clone)]
pub struct RfAnomalyField {
    van_anchor: Option<Position>,
    anomalies: Vec<RfAnomalyNode>,
}

impl RfAnomalyField {
    pub fn clear(&mut self) {
        self.van_anchor = None;
        self.anomalies.clear();
    }

    pub fn set_van_anchor(&mut self, anchor: Option<Position>) {
        self.van_anchor = anchor;
    }

    pub fn van_anchor(&self) -> Option<Position> {
        self.van_anchor
    }

    pub fn set_anomalies(&mut self, sources: impl IntoIterator<Item = (Position, f32)>) {
        self.anomalies.clear();
        for (position, agitation) in sources {
            if position.is_finite() {
                let clean_agitation = if agitation.is_finite() {
                    agitation.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                self.anomalies.push(RfAnomalyNode {
                    position,
                    agitation: clean_agitation,
                });
            }
        }
    }

    /// Computes instantaneous `[0.0, 1.0]` RF line-of-transmission interference along
    /// the straight-line chord between `device_pos` and `van_pos`.
    pub fn rf_path_interference(&self, device_pos: &Position, van_pos: &Position) -> f32 {
        let mut max_loss = 0.0_f32;
        for node in &self.anomalies {
            let loss = rf_chord_interference(device_pos, van_pos, &node.position, node.agitation);
            max_loss = max_loss.max(loss);
        }
        max_loss.clamp(0.0, 1.0)
    }

    /// Convenience wrapper sampling RF interference from `device_pos` to the cached Van anchor.
    /// Returns `0.0` if no `VanEntryPoint` anchor is cached yet.
    pub fn sample_to_van(&self, device_pos: &Position) -> f32 {
        let Some(van_pos) = self.van_anchor else {
            return 0.0;
        };
        self.rf_path_interference(device_pos, &van_pos)
    }
}

/// Pure 3D chord geometry calculation for RF line-of-transmission interference.
///
/// Weights floor separation by [`RF_FLOOR_WEIGHT`] (`dz * 3.5`), activates only for
/// projection `t in [0.05, 0.95]` on segments of length `>= 3.0` tiles, and attenuates
/// smoothly to `0.0` at `d_perp >= 2.6` tiles.
pub fn rf_chord_interference(
    device_pos: &Position,
    van_pos: &Position,
    anomaly_pos: &Position,
    agitation: f32,
) -> f32 {
    if !device_pos.is_finite() || !van_pos.is_finite() || !anomaly_pos.is_finite() {
        return 0.0;
    }

    let a = Vec3::new(device_pos.x, device_pos.y, device_pos.z * RF_FLOOR_WEIGHT);
    let b = Vec3::new(van_pos.x, van_pos.y, van_pos.z * RF_FLOOR_WEIGHT);
    let p = Vec3::new(
        anomaly_pos.x,
        anomaly_pos.y,
        anomaly_pos.z * RF_FLOOR_WEIGHT,
    );

    let ab = b - a;
    let seg_len_sq = ab.length_squared();
    if !seg_len_sq.is_finite() || seg_len_sq < RF_MIN_SEGMENT_LEN * RF_MIN_SEGMENT_LEN {
        return 0.0;
    }

    let t = (p - a).dot(ab) / seg_len_sq;
    if !t.is_finite() || !(RF_T_MIN..=RF_T_MAX).contains(&t) {
        return 0.0;
    }

    let closest = a + ab * t;
    let d_perp = (p - closest).length();
    if !d_perp.is_finite() || d_perp >= RF_MAX_PERP_DIST {
        return 0.0;
    }

    let agit = if agitation.is_finite() {
        agitation.clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((1.0 - d_perp / RF_MAX_PERP_DIST).powf(1.5) * (0.55 + 0.45 * agit)).clamp(0.0, 1.0)
}

/// Asymmetric attack/release smoother (`tau_attack = 0.12s`, `tau_release = 0.55s`)
/// for realistic analog RF swell-and-clear.
pub fn smooth_rf_loss(prev: f32, target: f32, dt: f32) -> f32 {
    let clean_prev = if prev.is_finite() {
        prev.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let clean_target = if target.is_finite() {
        target.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if !dt.is_finite() || dt <= 0.0 {
        return clean_prev;
    }
    let tau = if clean_target > clean_prev {
        RF_TAU_ATTACK_SECS
    } else {
        RF_TAU_RELEASE_SECS
    };
    let alpha = (1.0 - (-dt / tau).exp()).clamp(0.0, 1.0);
    (clean_prev + (clean_target - clean_prev) * alpha).clamp(0.0, 1.0)
}

/// Applies deterministic `7–11 Hz` multipath flutter modulation to a smoothed RF loss value.
pub fn apply_rf_multipath_flutter(smoothed: f32, time_secs: f32, seed: u32) -> f32 {
    if !smoothed.is_finite() || smoothed <= 0.001 {
        return 0.0;
    }
    let s = smoothed.clamp(0.0, 1.0);
    let t = if time_secs.is_finite() {
        time_secs
    } else {
        0.0
    };
    let f1 = 7.0 + ((seed % 5) as f32) * 0.9; // 7.0 ..= 10.6 Hz
    let f2 = 10.8 - ((seed.wrapping_mul(3) % 4) as f32) * 0.7; // 8.7 ..= 10.8 Hz
    let phase = (seed as f32) * 0.73;
    let wave = 0.5 * (t * f1 * TAU + phase).sin() + 0.5 * (t * f2 * TAU + phase * 1.9).cos();
    (s * (1.0 + 0.12 * wave)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midpoint_crossing_produces_peak_rf_loss() {
        let device = Position::new_i64(0, 0, 0);
        let van = Position::new_i64(10, 0, 0);
        let midpoint = Position::new_i64(5, 0, 0);

        let calm = rf_chord_interference(&device, &van, &midpoint, 0.0);
        let agitated = rf_chord_interference(&device, &van, &midpoint, 1.0);
        assert!(
            (calm - 0.55).abs() < 1e-4,
            "expected 0.55 calm peak, got {calm}"
        );
        assert!(
            (agitated - 1.0).abs() < 1e-4,
            "expected 1.0 agitated peak, got {agitated}"
        );

        // Partial perpendicular offset within < 2.6 tiles still registers, tapering smoothly.
        let offset = Position {
            x: 5.0,
            y: 1.3,
            z: 0.0,
            visual_priority: 0.0,
        };
        let half = rf_chord_interference(&device, &van, &offset, 1.0);
        assert!(
            half > 0.25 && half < 0.50,
            "expected mid-range loss, got {half}"
        );
    }

    #[test]
    fn off_axis_behind_camera_and_short_chord_produce_zero() {
        let device = Position::new_i64(0, 0, 0);
        let van = Position::new_i64(10, 0, 0);

        // 5.0 tiles off-axis
        let off_axis = Position::new_i64(5, 5, 0);
        assert_eq!(rf_chord_interference(&device, &van, &off_axis, 1.0), 0.0);

        // Behind camera (t < 0.0)
        let behind = Position::new_i64(-2, 0, 0);
        assert_eq!(rf_chord_interference(&device, &van, &behind, 1.0), 0.0);

        // Past van (t > 1.0)
        let past_van = Position::new_i64(12, 0, 0);
        assert_eq!(rf_chord_interference(&device, &van, &past_van, 1.0), 0.0);

        // Short segment (< 3.0 tiles)
        let near_van = Position::new_i64(2, 0, 0);
        let mid_short = Position::new_i64(1, 0, 0);
        assert_eq!(
            rf_chord_interference(&device, &near_van, &mid_short, 1.0),
            0.0
        );
    }

    #[test]
    fn dz_floor_separation_attenuates_cleanly() {
        let device = Position::new_i64(0, 0, 0);
        let van = Position::new_i64(10, 0, 0);

        // Same floor: peak 1.0
        let same_floor = Position::new_i64(5, 0, 0);
        assert!((rf_chord_interference(&device, &van, &same_floor, 1.0) - 1.0).abs() < 1e-4);

        // One floor above (dz = 1 -> weighted 3.5 >= 2.6): 0.0
        let upper_floor = Position::new_i64(5, 0, 1);
        assert_eq!(rf_chord_interference(&device, &van, &upper_floor, 1.0), 0.0);

        // Diagonal chord from basement (z=0) to upper floor (z=2): ghost on intermediate floor (z=1) at midpoint hits!
        let basement_cam = Position::new_i64(0, 0, 0);
        let upper_van = Position::new_i64(10, 0, 2);
        let mid_floor_ghost = Position::new_i64(5, 0, 1);
        assert!(
            (rf_chord_interference(&basement_cam, &upper_van, &mid_floor_ghost, 1.0) - 1.0).abs()
                < 1e-4
        );
    }

    #[test]
    fn asymmetric_attack_is_faster_than_release() {
        let attack = smooth_rf_loss(0.0, 1.0, 0.12);
        let release_drop = 1.0 - smooth_rf_loss(1.0, 0.0, 0.12);
        assert!(
            attack > release_drop * 2.0,
            "attack ({attack}) should be markedly faster than release drop ({release_drop})"
        );
    }
}
