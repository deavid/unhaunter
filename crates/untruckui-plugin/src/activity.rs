use crate::assets::TruckUiAssets;
use crate::colors;
use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uncommon_states_core::UIContextState;
use unfog_core::miasma::MiasmaGrid;
use ungear_core::components::core::Electronic;
use ungear_core::components::deployedgear::DeployedGear;
use ungearitems_core::components::emfmeter::{EMFLevel, EMFMeter};
use ungearitems_core::components::geigercounter::GeigerCounter;
use unghost_core::resources::haunt_state::HauntState;
use uninput_core::states::InGameUiState;
use uninteraction_core::interaction::Toggleable;
use unmission_core::resources::HauntingClearedState;
use unmission_core::types::SimulationState;
use unsoundfield_core::resources::SoundGrid;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;
use unthermal_core::resources::ThermalGrid;

const TEXT_MARGIN: UiRect = UiRect::percent(2.0 * UI_SCALE, 0.0, 0.0, 0.0);
const SAMPLE_INTERVAL_SECS: f32 = 0.25;
const TILE_SCAN_INTERVAL_SECS: f32 = 1.0;
const MAX_HISTORY_SAMPLES: usize = 240;
const GRAPH_WIDTH: usize = MAX_HISTORY_SAMPLES;
const GRAPH_HEIGHT: usize = 46;
const GRAPH_PAD_Y: f32 = 2.0;
/// Cap indoor tiles sampled per floor on huge maps so 1 Hz telemetry stays negligible.
const MAX_SAMPLED_TILES_PER_FLOOR: usize = 512;
const CALM_BASELINE_FLOOR: f32 = 0.04;
const CLEARED_BASELINE: f32 = 0.02;
const RAGE_FIR_TAPS: usize = 20;
const RAGE_FIR_SIGMA_TAPS: f32 = 4.0;
/// Covers `pre_warning_timer = 3.0s` (where rage drops while warning is still 0.0) plus margin.
const RAGE_PEAK_HOLD_SECS: f32 = 4.5;
const RAGE_DECAY_TAU_SECS: f32 = 3.5;
/// Positive-only linear lead gains:
/// - short 5s window (`3.0 * Δ5s` = 15s ahead projection for sudden spikes)
/// - long 15s window (`1.0 * Δ15s` = 15s ahead projection for sustained ramps)
const RAGE_PREDICTOR_GAIN: f32 = 3.0;
const RAGE_LONG_PREDICTOR_GAIN: f32 = 1.0;
const RAGE_LONG_LAG_TAPS: usize = 60; // 15.0s @ 4 Hz
/// 5s slope threshold over which the +45s lead fades smoothly from `0.0 -> 1.0`.
const RAGE_LONG_LEAD_FADE_DELTA: f32 = 0.02;
/// Exponential decay time constant when the combined rage lead falls (prevents vertical cliffs).
const RAGE_LEAD_DECAY_TAU_SECS: f32 = 2.0;
const WARNING_BOOST_FACTOR: f32 = 1.25;
const WARNING_SMOOTH_TAPS: usize = 4; // 1.0s @ 4 Hz
/// Upper bound for color overdrive (`red -> dark red -> dark purple`).
const MAX_ACTIVITY_OVERDRIVE: f32 = 2.0;
/// Soft-compresses unclamped composite activity into `0.0..=1.0` display height via
/// `(2/π) · atan(v²)` — keeps calm quiet without crushing stirring ripples, anchors `1.0`
/// at `0.50`, and lifts hunts (`1.5 -> 3.0`) smoothly into the top (`0.73 -> 0.93`).
pub(crate) fn compress_activity_height(v: f32) -> f32 {
    if !v.is_finite() || v <= 0.0 {
        return 0.0;
    }
    let v2 = v * v;
    ((2.0 / std::f32::consts::PI) * v2.atan()).clamp(0.0, 1.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ActivityStatus {
    ClearBaseline,
    #[default]
    Calm,
    Stirring,
    Agitated,
    SignalSaturatedEmi,
}

impl ActivityStatus {
    pub(crate) fn label(self) -> &'static str {
        match self {
            ActivityStatus::ClearBaseline => "CLEAR — BASELINE",
            ActivityStatus::Calm => "CALM",
            ActivityStatus::Stirring => "STIRRING",
            ActivityStatus::Agitated => "AGITATED",
            ActivityStatus::SignalSaturatedEmi => "SIGNAL SATURATED — EMI",
        }
    }

    pub(crate) fn color(self) -> Color {
        match self {
            ActivityStatus::ClearBaseline => Color::srgb(0.45, 0.90, 0.60),
            ActivityStatus::Calm => colors::TRUCKUI_TEXT_COLOR,
            ActivityStatus::Stirring => Color::srgb(0.95, 0.85, 0.35),
            ActivityStatus::Agitated => Color::srgb(1.0, 0.58, 0.15),
            ActivityStatus::SignalSaturatedEmi => Color::srgb(1.0, 0.25, 0.25),
        }
    }
}

pub(crate) fn classify_activity_status(
    is_cleared: bool,
    composite: f32,
    warning_intensity: f32,
) -> ActivityStatus {
    if is_cleared {
        ActivityStatus::ClearBaseline
    } else if warning_intensity >= 0.65 {
        ActivityStatus::SignalSaturatedEmi
    } else if composite >= 0.55 || warning_intensity >= 0.30 {
        ActivityStatus::Agitated
    } else if composite >= 0.22 {
        ActivityStatus::Stirring
    } else {
        ActivityStatus::Calm
    }
}

/// Computes the 90th-percentile disturbance value from non-empty indoor tile samples.
/// Robust against both single outlier pixels and large empty wings diluting an active zone.
pub(crate) fn percentile_90(samples: &mut [f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    for s in samples.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
        }
    }
    samples.sort_by(f32::total_cmp);
    let idx = ((samples.len() - 1) as f32 * 0.90).round() as usize;
    samples[idx.min(samples.len() - 1)].clamp(0.0, 1.0)
}

/// Computes a single tile's rate-of-change EMF disturbance proxy (`0.0..=1.0`).
/// Never uses static miasma pressure — only temporal deltas, flow velocity, thermal shift,
/// and acoustic burst energy.
pub(crate) fn tile_emf_disturbance(
    pressure_delta: f32,
    velocity_mag: f32,
    temp_delta: f32,
    sound_mag: f32,
) -> f32 {
    let clean_abs = |v: f32| if v.is_finite() { v.abs() } else { 0.0 };
    let dp_norm = ((clean_abs(pressure_delta) - 0.5).max(0.0) / 30.0).clamp(0.0, 1.0);
    let vel_norm = ((clean_abs(velocity_mag) - 0.08).max(0.0) / 2.5).clamp(0.0, 1.0);
    let dt_norm = ((clean_abs(temp_delta) - 0.05).max(0.0) / 1.5).clamp(0.0, 1.0);
    let sound_norm = ((clean_abs(sound_mag) - 0.05).max(0.0) / 3.0).clamp(0.0, 1.0);
    (0.35 * dp_norm + 0.30 * vel_norm + 0.20 * dt_norm + 0.15 * sound_norm).clamp(0.0, 1.0)
}

/// Blends per-floor p90 tile disturbance, smoothed floor sensor energy, and building-wide
/// hunt warning intensity into a calibrated `0.0..=1.0` floor activity level.
pub(crate) fn combine_floor_activity(
    is_cleared: bool,
    p90_disturbance: f32,
    sensor_ema: f32,
    warning_intensity: f32,
) -> f32 {
    if is_cleared {
        return CLEARED_BASELINE;
    }
    let clean = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let raw =
        clean(p90_disturbance) * 0.90 + clean(sensor_ema) * 0.45 + clean(warning_intensity) * 0.70;
    raw.clamp(CALM_BASELINE_FLOOR, 1.0)
}

/// Applies a symmetric 20-tap normalized Gaussian FIR filter (`sigma = 4.0` taps = `1.0s` at 4 Hz,
/// spanning a 5.0s window) to chronological samples (oldest at index 0, newest at last index).
pub(crate) fn gaussian_fir_20(samples: &[f32; RAGE_FIR_TAPS]) -> f32 {
    let center = (RAGE_FIR_TAPS - 1) as f32 * 0.5;
    let inv_2_sigma2 = 1.0 / (2.0 * RAGE_FIR_SIGMA_TAPS * RAGE_FIR_SIGMA_TAPS);
    let mut weighted_sum = 0.0_f32;
    let mut weight_total = 0.0_f32;
    for (i, &s) in samples.iter().enumerate() {
        let d = i as f32 - center;
        let w = (-d * d * inv_2_sigma2).exp();
        let clean = if s.is_finite() {
            s.clamp(0.0, 1.0)
        } else {
            0.0
        };
        weighted_sum += clean * w;
        weight_total += w;
    }
    if weight_total > 0.0 {
        (weighted_sum / weight_total).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Blends building-wide floor EMF activity, hunt warning intensity, and filtered scalar ghost
/// rage ratio (`0.0..=1.0`, anti-spoiler: no coordinates or ghost type) into the composite trace.
pub(crate) fn combine_composite_activity(
    is_cleared: bool,
    max_floor_activity: f32,
    warning_intensity: f32,
    ghost_rage_ratio: f32,
) -> f32 {
    if is_cleared {
        return CLEARED_BASELINE;
    }
    let clean_warning = if warning_intensity.is_finite() {
        warning_intensity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let boosted_warning = clean_warning * WARNING_BOOST_FACTOR;
    let clean_rage = if ghost_rage_ratio.is_finite() {
        ghost_rage_ratio.max(0.0)
    } else {
        0.0
    };
    let clean_floor = if max_floor_activity.is_finite() {
        max_floor_activity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    // No reserved ceiling: rage fills the full 0..=1.0 range (and leads past 1.0), while active
    // EMF and hunt warning stack further above (height uses tanh compression; color shifts
    // red -> dark red -> dark purple above 1.0).
    let active_floor_boost = (clean_floor - 0.15).max(0.0) * 0.55;
    (clean_rage + boosted_warning + active_floor_boost)
        .max(clean_floor)
        .max(CALM_BASELINE_FLOOR)
}

/// Computes `(clean_current, total_lead)` for the joined `+15s` (5s lookback) and `+45s`
/// (15s lookback) positive-only rage leads.
///
/// The long-window `+45s` term fades smoothly to `0.0` as the short 5s delta falls from
/// [`RAGE_LONG_LEAD_FADE_DELTA`] down to `0.0` (no hard step cliff on zero-crossing and no
/// post-hunt phantom bounce).
fn compute_rage_lead_terms(
    current: f32,
    prev_5s: Option<f32>,
    prev_15s: Option<f32>,
) -> (f32, f32) {
    let clean_curr = if current.is_finite() {
        current.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let delta_5s = prev_5s
        .filter(|v| v.is_finite())
        .map(|p| clean_curr - p.clamp(0.0, 1.0));
    let lead_15s = delta_5s.map_or(0.0, |d| (d * RAGE_PREDICTOR_GAIN).max(0.0));
    // Smoothly fade out the stale 15s valley projection as the 5s trend flattens toward 0.0,
    // avoiding both post-hunt phantom bounces and vertical cliffs at delta_5s == 0.
    let long_gate = delta_5s.map_or(1.0, |d| (d / RAGE_LONG_LEAD_FADE_DELTA).clamp(0.0, 1.0));
    let raw_lead_long = prev_15s.filter(|v| v.is_finite()).map_or(0.0, |p| {
        ((clean_curr - p.clamp(0.0, 1.0)) * RAGE_LONG_PREDICTOR_GAIN).max(0.0)
    });
    let lead_long = raw_lead_long * long_gate;
    (clean_curr, lead_15s + lead_long)
}

/// Projects the smoothed rage envelope ahead using joined positive-only linear leads:
/// - short lead: `3.0 * (current - prev_5s)` (+15s projection for sudden spikes)
/// - long lead: `3.0 * (current - prev_15s)` (+45s projection for sustained ramps)
///
/// Returns `(height_val, color_val)` where height includes the `+15s + +45s` lead and
/// `color_val` uses `0x` lead (strictly the real smoothed rage envelope).
#[cfg(test)]
pub(crate) fn predict_rage_lead_pair(
    current: f32,
    prev_5s: Option<f32>,
    prev_15s: Option<f32>,
) -> (f32, f32) {
    let (clean_curr, total_lead) = compute_rage_lead_terms(current, prev_5s, prev_15s);
    (
        (clean_curr + total_lead).max(0.0),
        clean_curr.clamp(0.0, 1.0),
    )
}

#[cfg(test)]
pub(crate) fn predict_rage_lead(current: f32, prev_5s: Option<f32>, prev_15s: Option<f32>) -> f32 {
    predict_rage_lead_pair(current, prev_5s, prev_15s).0
}

/// Convenience wrapper for the 15s short-window lead only.
#[cfg(test)]
pub(crate) fn predict_rage_15s(current: f32, prev_5s: Option<f32>) -> f32 {
    predict_rage_lead(current, prev_5s, None)
}

#[derive(Debug, Default)]
pub(crate) struct ActivitySampleAccum {
    sample_accum: f32,
    tile_scan_accum: f32,
    frame_peak_warning: f32,
    last_reset_gen: u64,
}

impl ActivitySampleAccum {
    pub(crate) fn accumulate_frame_warning(&mut self, warning_intensity: f32) {
        if warning_intensity.is_finite() {
            self.frame_peak_warning = self
                .frame_peak_warning
                .max(warning_intensity.clamp(0.0, 1.0));
        }
    }

    pub(crate) fn take_bucket_peak_warning(&mut self) -> f32 {
        let peak = self.frame_peak_warning.clamp(0.0, 1.0);
        self.frame_peak_warning = 0.0;
        peak
    }

    fn reset(&mut self, reset_gen: u64) {
        *self = Self {
            last_reset_gen: reset_gen,
            ..Self::default()
        };
    }
}

#[derive(Debug, Default)]
struct ActivityUiRenderState {
    last_rendered_revision: Option<u64>,
    last_floor_dirty_gen: u64,
    last_floors_rendered: Vec<(i64, u32)>,
}

#[derive(Resource, Debug, Default)]
pub(crate) struct VanActivityHistory {
    pub(crate) samples: VecDeque<f32>,
    pub(crate) color_samples: VecDeque<f32>,
    pub(crate) floor_levels: Vec<(i64, f32)>,
    pub(crate) status: ActivityStatus,
    pub(crate) revision: u64,
    floor_dirty_gen: u64,
    reset_gen: u64,
    cached_max_floor_activity: f32,
    last_logged_status: Option<(ActivityStatus, usize)>,
    prev_pressure: HashMap<BoardPosition, f32>,
    prev_temp: HashMap<BoardPosition, f32>,
    floor_sensor_ema: HashMap<i64, f32>,
    floor_level_ema: HashMap<i64, f32>,
    rage_ring: [f32; RAGE_FIR_TAPS],
    rage_ring_idx: usize,
    rage_envelope_history: VecDeque<f32>,
    held_rage: f32,
    rage_hold_timer: f32,
    smoothed_total_lead: f32,
    warning_ring: [f32; WARNING_SMOOTH_TAPS],
    warning_ring_idx: usize,
}

impl VanActivityHistory {
    fn push_sample_with_color(&mut self, value: f32, color_value: f32) {
        self.samples.push_back(if value.is_finite() {
            value.max(0.0)
        } else {
            0.0
        });
        let clean_color = if color_value.is_finite() {
            color_value.clamp(0.0, MAX_ACTIVITY_OVERDRIVE)
        } else {
            0.0
        };
        self.color_samples.push_back(clean_color);
        while self.samples.len() > MAX_HISTORY_SAMPLES {
            self.samples.pop_front();
        }
        while self.color_samples.len() > MAX_HISTORY_SAMPLES {
            self.color_samples.pop_front();
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn push_and_filter_warning(&mut self, sample: f32) -> f32 {
        let clean = if sample.is_finite() {
            sample.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.warning_ring[self.warning_ring_idx] = clean;
        self.warning_ring_idx = (self.warning_ring_idx + 1) % WARNING_SMOOTH_TAPS;
        let sum: f32 = self.warning_ring.iter().sum();
        (sum / WARNING_SMOOTH_TAPS as f32).clamp(0.0, 1.0)
    }

    #[cfg(test)]
    fn push_sample(&mut self, value: f32) {
        self.push_sample_with_color(value, value);
    }

    pub(crate) fn push_and_filter_rage_pair(&mut self, sample: f32, dt: f32) -> (f32, f32) {
        let clean = if sample.is_finite() {
            sample.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let clean_dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };

        self.rage_ring[self.rage_ring_idx] = clean;
        self.rage_ring_idx = (self.rage_ring_idx + 1) % RAGE_FIR_TAPS;

        let mut ordered = [0.0_f32; RAGE_FIR_TAPS];
        for (i, slot) in ordered.iter_mut().enumerate() {
            *slot = self.rage_ring[(self.rage_ring_idx + i) % RAGE_FIR_TAPS];
        }
        let filtered = gaussian_fir_20(&ordered);

        // Analog peak-hold envelope: rise smoothly with the 5s Gaussian curve, hold steady
        // across the ghost's 3s pre-warning silence so the trace doesn't dip yellow before red,
        // then decay smoothly once the hold expires.
        if filtered >= self.held_rage {
            self.held_rage = filtered;
            self.rage_hold_timer = RAGE_PEAK_HOLD_SECS;
        } else if self.rage_hold_timer > 0.0 {
            self.rage_hold_timer = (self.rage_hold_timer - clean_dt).max(0.0);
        } else {
            let decay = (-clean_dt / RAGE_DECAY_TAU_SECS).exp();
            self.held_rage = filtered + (self.held_rage - filtered) * decay;
        }
        let current_envelope = self.held_rage.clamp(0.0, 1.0);
        let len = self.rage_envelope_history.len();
        let prev_5s =
            (len >= RAGE_FIR_TAPS).then(|| self.rage_envelope_history[len - RAGE_FIR_TAPS]);
        let prev_15s = (len >= RAGE_LONG_LAG_TAPS)
            .then(|| self.rage_envelope_history[len - RAGE_LONG_LAG_TAPS]);
        self.rage_envelope_history.push_back(current_envelope);
        while self.rage_envelope_history.len() > RAGE_LONG_LAG_TAPS {
            self.rage_envelope_history.pop_front();
        }

        let (clean_curr, raw_total_lead) =
            compute_rage_lead_terms(current_envelope, prev_5s, prev_15s);
        if raw_total_lead >= self.smoothed_total_lead {
            self.smoothed_total_lead = raw_total_lead;
        } else {
            let decay = (-clean_dt / RAGE_LEAD_DECAY_TAU_SECS).exp();
            self.smoothed_total_lead =
                raw_total_lead + (self.smoothed_total_lead - raw_total_lead) * decay;
        }
        (
            (clean_curr + self.smoothed_total_lead).max(0.0),
            clean_curr.clamp(0.0, 1.0),
        )
    }

    #[cfg(test)]
    pub(crate) fn push_and_filter_rage(&mut self, sample: f32, dt: f32) -> f32 {
        self.push_and_filter_rage_pair(sample, dt).0
    }

    fn reset(&mut self) {
        let next_rev = self.revision.wrapping_add(1);
        let next_dirty = self.floor_dirty_gen.wrapping_add(1);
        let next_reset = self.reset_gen.wrapping_add(1);
        *self = Self {
            revision: next_rev,
            floor_dirty_gen: next_dirty,
            reset_gen: next_reset,
            ..Self::default()
        };
    }
}

#[derive(Component, Debug)]
struct ActivityStatusText;

#[derive(Component, Debug)]
struct ActivityGraphImage(Handle<Image>);

#[derive(Component, Debug)]
struct ActivityFloorsContainer;

fn sample_bar_color(v: f32, is_cleared: bool) -> Color {
    if is_cleared {
        Color::srgb(0.35, 0.80, 0.50)
    } else if v >= 0.70 {
        Color::srgb(1.0, 0.28, 0.25)
    } else if v >= 0.45 {
        Color::srgb(1.0, 0.60, 0.18)
    } else if v >= 0.22 {
        Color::srgb(0.95, 0.85, 0.35)
    } else {
        colors::TRUCKUI_ACCENT_COLOR
    }
}

fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let k = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * k,
        a[1] + (b[1] - a[1]) * k,
        a[2] + (b[2] - a[2]) * k,
    ]
}

fn sample_graph_rgb_f32(v: f32, is_cleared: bool) -> [f32; 3] {
    if is_cleared {
        return [0.35, 0.80, 0.50];
    }
    let accent = colors::TRUCKUI_ACCENT_COLOR.to_srgba();
    let calm = [accent.red, accent.green, accent.blue];
    let yellow = [0.95, 0.85, 0.35];
    let orange = [1.00, 0.60, 0.18];
    let red = [1.00, 0.28, 0.25];
    let dark_red = [0.65, 0.07, 0.10];
    let dark_purple = [0.44, 0.09, 0.58];
    let x = if v.is_finite() {
        v.clamp(0.0, MAX_ACTIVITY_OVERDRIVE)
    } else {
        0.0
    };
    if x < 0.22 {
        lerp_rgb(calm, yellow, x / 0.22)
    } else if x < 0.45 {
        lerp_rgb(yellow, orange, (x - 0.22) / (0.45 - 0.22))
    } else if x < 0.80 {
        lerp_rgb(orange, red, (x - 0.45) / (0.80 - 0.45))
    } else if x <= 1.0 {
        red
    } else if x < 1.40 {
        lerp_rgb(red, dark_red, (x - 1.0) / 0.40)
    } else {
        lerp_rgb(dark_red, dark_purple, (x - 1.40) / 0.60)
    }
}

fn value_to_graph_y(v: f32) -> f32 {
    let clean = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let max_y = (GRAPH_HEIGHT as f32) - 1.0 - GRAPH_PAD_Y;
    let usable_h = (max_y - GRAPH_PAD_Y).max(1.0);
    max_y - clean * usable_h
}

fn blend_rgba(dst: &mut [u8], src_rgb: [f32; 3], src_a: f32) {
    let a = src_a.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let inv_a = 1.0 - a;
    let dst_r = dst[0] as f32 / 255.0;
    let dst_g = dst[1] as f32 / 255.0;
    let dst_b = dst[2] as f32 / 255.0;
    let dst_a = dst[3] as f32 / 255.0;

    let out_a = a + dst_a * inv_a;
    if out_a <= 1e-6 {
        return;
    }
    let out_r = (src_rgb[0] * a + dst_r * dst_a * inv_a) / out_a;
    let out_g = (src_rgb[1] * a + dst_g * dst_a * inv_a) / out_a;
    let out_b = (src_rgb[2] * a + dst_b * dst_a * inv_a) / out_a;

    dst[0] = (out_r.clamp(0.0, 1.0) * 255.0).round() as u8;
    dst[1] = (out_g.clamp(0.0, 1.0) * 255.0).round() as u8;
    dst[2] = (out_b.clamp(0.0, 1.0) * 255.0).round() as u8;
    dst[3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
}

/// Rasterizes the rolling 60s 4 Hz activity buffer directly into a `GRAPH_WIDTH x GRAPH_HEIGHT`
/// RGBA image with 1 pixel column per sample (no bucketing, no flexbox seams).
#[cfg(test)]
pub(crate) fn render_activity_graph(samples: &VecDeque<f32>, is_cleared: bool, out: &mut [u8]) {
    render_activity_graph_with_colors(samples, samples, is_cleared, out);
}

/// Same as [`render_activity_graph`], coloring each column from `color_samples` so color can
/// lead curve height (2x lead gain on rage).
pub(crate) fn render_activity_graph_with_colors(
    samples: &VecDeque<f32>,
    color_samples: &VecDeque<f32>,
    is_cleared: bool,
    out: &mut [u8],
) {
    debug_assert_eq!(out.len(), GRAPH_WIDTH * GRAPH_HEIGHT * 4);
    if out.len() != GRAPH_WIDTH * GRAPH_HEIGHT * 4 {
        return;
    }

    // Clear to dark translucent panel backing matching the old sparkline track.
    for px in out.as_chunks_mut::<4>().0 {
        *px = [8, 13, 18, 204];
    }

    // Subtle horizontal threshold guide lines at 25%, 50%, 75%.
    let grid_rgb = [0.35, 0.59, 0.69];
    for level in [0.25_f32, 0.50, 0.75] {
        let gy = value_to_graph_y(level).round() as usize;
        if gy < GRAPH_HEIGHT {
            for x in 0..GRAPH_WIDTH {
                let idx = (gy * GRAPH_WIDTH + x) * 4;
                blend_rgba(&mut out[idx..idx + 4], grid_rgb, 0.14);
            }
        }
    }

    let total = samples.len();
    if total == 0 {
        return;
    }
    let skip = total.saturating_sub(GRAPH_WIDTH);
    let visible = total - skip;
    let offset_x = GRAPH_WIDTH.saturating_sub(visible);

    for i in 0..visible {
        let v_curr = samples[skip + i];
        let h_curr = compress_activity_height(v_curr);
        let y_curr = value_to_graph_y(h_curr);
        let y_prev = if i > 0 {
            value_to_graph_y(compress_activity_height(samples[skip + i - 1]))
        } else {
            y_curr
        };

        let seg_min = y_prev.min(y_curr);
        let seg_max = y_prev.max(y_curr);
        let raw_c_curr = color_samples.get(skip + i).copied().unwrap_or(v_curr);
        let c_curr = if raw_c_curr.is_finite() {
            raw_c_curr.clamp(0.0, MAX_ACTIVITY_OVERDRIVE)
        } else {
            0.0
        };
        let base_rgb = sample_graph_rgb_f32(c_curr, is_cleared);
        let stroke_rgb = if c_curr > 1.0 {
            lerp_rgb(base_rgb, [1.0, 0.78, 1.0], 0.32)
        } else {
            lerp_rgb(base_rgb, [1.0, 1.0, 1.0], 0.22)
        };
        let bottom_y = (GRAPH_HEIGHT - 1) as f32;
        let fill_span = (bottom_y - y_curr).max(1.0);
        let x = offset_x + i;

        for y in 0..GRAPH_HEIGHT {
            let yf = y as f32;
            let idx = (y * GRAPH_WIDTH + x) * 4;
            let px = &mut out[idx..idx + 4];

            // Soft area fill below the trace line, brighter near the line.
            if yf >= y_curr {
                let depth_t = ((bottom_y - yf) / fill_span).clamp(0.0, 1.0);
                blend_rgba(px, base_rgb, 0.10 + 0.32 * depth_t);
            }

            // Continuous AA stroke connecting (x - 1, y_prev) to (x, y_curr).
            let dy = if yf < seg_min {
                seg_min - yf
            } else if yf > seg_max {
                yf - seg_max
            } else {
                0.0
            };
            if dy < 1.55 {
                let coverage = (1.0 - ((dy - 0.65).max(0.0) / 0.90)).clamp(0.0, 1.0);
                blend_rgba(px, stroke_rgb, coverage * 0.96);
            }
        }
    }
}

/// Samples building-wide roof antenna telemetry at ~1 Hz using per-floor p90 EMF disturbance.
///
/// Anti-spoiler rule: NEVER reads ghost entities, positions,
/// `HauntState.ghost_warning_position`, `HauntState.breach_pos`, or `Evidence::EMFLevel5`.
#[allow(clippy::too_many_arguments)]
fn sample_van_activity(
    time: Res<Time>,
    mut history: ResMut<VanActivityHistory>,
    mut accum: Local<ActivitySampleAccum>,
    room_topology: Res<RoomTopology>,
    miasma: Option<Res<MiasmaGrid>>,
    thermal: Option<Res<ThermalGrid>>,
    sound_grid: Option<Res<SoundGrid>>,
    haunt_state: Option<Res<HauntState>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    q_sensors: Query<
        (
            &Position,
            &Toggleable,
            Option<&Electronic>,
            Option<&EMFMeter>,
            Option<&GeigerCounter>,
        ),
        With<DeployedGear>,
    >,
) {
    if accum.last_reset_gen != history.reset_gen {
        accum.reset(history.reset_gen);
    }

    let is_cleared = haunting_cleared.as_deref().is_some_and(|s| s.cleared);
    let instant_warning = if is_cleared {
        0.0
    } else {
        haunt_state
            .as_deref()
            .map(|hs| hs.ghost_warning_intensity)
            .unwrap_or(0.0)
    };
    accum.accumulate_frame_warning(instant_warning);

    let raw_dt = time.delta_secs();
    let dt = if raw_dt.is_finite() {
        raw_dt.max(0.0)
    } else {
        0.0
    };
    accum.sample_accum += dt;
    accum.tile_scan_accum += dt;
    let first_sample = history.samples.is_empty();
    if !first_sample && accum.sample_accum < SAMPLE_INTERVAL_SECS {
        return;
    }
    let sample_dt = if first_sample {
        SAMPLE_INTERVAL_SECS
    } else {
        accum.sample_accum.min(SAMPLE_INTERVAL_SECS * 4.0)
    };
    accum.sample_accum =
        (accum.sample_accum - SAMPLE_INTERVAL_SECS).clamp(0.0, SAMPLE_INTERVAL_SECS);

    let raw_peak_warning = accum.take_bucket_peak_warning();
    let peak_warning = if is_cleared { 0.0 } else { raw_peak_warning };
    let smoothed_warning = history.push_and_filter_warning(peak_warning);
    let raw_rage_ratio = if is_cleared {
        0.0
    } else {
        haunt_state
            .as_deref()
            .map(|hs| {
                if hs.ghost_rage_ratio.is_finite() {
                    hs.ghost_rage_ratio.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .unwrap_or(0.0)
    };
    let (filtered_rage_ratio, color_rage_ratio) =
        history.push_and_filter_rage_pair(raw_rage_ratio, sample_dt);

    // Run heavy per-floor indoor tile p90 scans at 1 Hz; reuse cached floor levels on 4 Hz sub-ticks.
    let should_scan_tiles = first_sample
        || history.floor_levels.is_empty()
        || accum.tile_scan_accum >= TILE_SCAN_INTERVAL_SECS;
    if should_scan_tiles {
        accum.tile_scan_accum = 0.0;

        // Group indoor room tiles by floor (`z`).
        let mut tiles_by_floor: BTreeMap<i64, Vec<BoardPosition>> = BTreeMap::new();
        for bp in room_topology.room_tiles.keys() {
            tiles_by_floor.entry(bp.z).or_default().push(bp.clone());
        }

        let mut floors: BTreeSet<i64> = tiles_by_floor.keys().copied().collect();
        if floors.is_empty()
            && let Some(mg) = miasma.as_ref()
        {
            for z in 0..mg.pressure_field.dim().2 {
                floors.insert(z as i64);
            }
        }
        if floors.is_empty() {
            floors.insert(0);
        }

        let mut floor_levels = Vec::with_capacity(floors.len());
        let mut max_floor_activity: f32 = 0.0;

        let mg_ref = miasma.as_deref();
        let tg_ref = thermal.as_deref();
        let sg_ref = sound_grid.as_deref();

        for z in floors {
            if is_cleared {
                history.floor_sensor_ema.insert(z, 0.0);
                history.floor_level_ema.insert(z, CLEARED_BASELINE);
                floor_levels.push((z, CLEARED_BASELINE));
                continue;
            }

            // Compute per-tile rate-of-change disturbance proxy over indoor room tiles on floor `z`.
            let mut tile_scores = Vec::new();
            if let Some(tiles) = tiles_by_floor.get(&z) {
                let stride = (tiles.len() / MAX_SAMPLED_TILES_PER_FLOOR).max(1);
                for bp in tiles.iter().step_by(stride) {
                    let (dp, vel) = if let Some(mg) = mg_ref {
                        let (dx, dy, dz) = mg.pressure_field.dim();
                        if bp.x >= 0
                            && bp.y >= 0
                            && bp.z >= 0
                            && (bp.x as usize) < dx
                            && (bp.y as usize) < dy
                            && (bp.z as usize) < dz
                        {
                            let idx = [bp.x as usize, bp.y as usize, bp.z as usize];
                            let p = mg.pressure_field[idx];
                            let dp = if p.is_finite() {
                                let prev_p = history.prev_pressure.insert(bp.clone(), p);
                                prev_p
                                    .filter(|old| old.is_finite())
                                    .map(|old| (p - old).abs())
                                    .unwrap_or(0.0)
                            } else {
                                0.0
                            };
                            let v_dim = mg.velocity_field.dim();
                            let vel = if (bp.x as usize) < v_dim.0
                                && (bp.y as usize) < v_dim.1
                                && (bp.z as usize) < v_dim.2
                            {
                                let len = mg.velocity_field[idx].length();
                                if len.is_finite() { len } else { 0.0 }
                            } else {
                                0.0
                            };
                            (dp, vel)
                        } else {
                            (0.0, 0.0)
                        }
                    } else {
                        (0.0, 0.0)
                    };

                    let dt_temp = if let Some(tg) = tg_ref {
                        let (dx, dy, dz) = tg.temperature_field.dim();
                        if bp.x >= 0
                            && bp.y >= 0
                            && bp.z >= 0
                            && (bp.x as usize) < dx
                            && (bp.y as usize) < dy
                            && (bp.z as usize) < dz
                        {
                            let idx = [bp.x as usize, bp.y as usize, bp.z as usize];
                            let t = tg.temperature_field[idx];
                            if t.is_finite() {
                                let prev_t = history.prev_temp.insert(bp.clone(), t);
                                prev_t
                                    .filter(|old| old.is_finite())
                                    .map(|old| (t - old).abs())
                                    .unwrap_or(0.0)
                            } else {
                                0.0
                            }
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    };

                    let sound_mag = sg_ref
                        .and_then(|sg| sg.sound_field.get(bp))
                        .map(|vecs| {
                            vecs.iter()
                                .map(|v| v.length())
                                .filter(|len| len.is_finite())
                                .fold(0.0_f32, f32::max)
                        })
                        .unwrap_or(0.0);

                    tile_scores.push(tile_emf_disturbance(dp, vel, dt_temp, sound_mag));
                }
            }

            let p90 = percentile_90(&mut tile_scores);

            // Deployed active sensor disturbance aggregated & smoothed per floor (no raw .max pegging).
            let mut raw_sensor_sum = 0.0_f32;
            let mut active_sensor_count = 0usize;
            for (pos, toggle, electronic, emf, geiger) in q_sensors.iter() {
                if !toggle.is_on || pos.to_board_position().z != z {
                    continue;
                }
                let mut reading = 0.0_f32;
                if electronic.is_some_and(|e| e.glitch_timer > 0.0) {
                    reading = reading.max(0.55);
                }
                if let Some(m) = emf {
                    let level_boost = match m.emf_level {
                        EMFLevel::EMF5 => 0.70,
                        EMFLevel::EMF4 => 0.45,
                        EMFLevel::EMF3 => 0.25,
                        EMFLevel::EMF2 => 0.12,
                        EMFLevel::None => 0.0,
                    };
                    reading = reading.max(level_boost);
                }
                if let Some(g) = geiger
                    && g.sound_display.is_finite()
                    && g.sound_display >= 500.0
                {
                    reading = reading.max(0.60);
                }
                raw_sensor_sum += reading;
                active_sensor_count += 1;
            }
            let raw_sensor = if active_sensor_count > 0 {
                (raw_sensor_sum / active_sensor_count as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let prev_sensor_ema = history
                .floor_sensor_ema
                .get(&z)
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(0.0);
            let sensor_ema = (prev_sensor_ema * 0.55 + raw_sensor * 0.45).clamp(0.0, 1.0);
            history.floor_sensor_ema.insert(z, sensor_ema);

            let target_level = combine_floor_activity(false, p90, sensor_ema, peak_warning);
            let prev_level = history
                .floor_level_ema
                .get(&z)
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(target_level);
            let level = (prev_level * 0.35 + target_level * 0.65).clamp(CALM_BASELINE_FLOOR, 1.0);
            history.floor_level_ema.insert(z, level);

            max_floor_activity = max_floor_activity.max(level);
            floor_levels.push((z, level));
        }

        history.cached_max_floor_activity = max_floor_activity;
        history.floor_levels = floor_levels;
    }

    let max_floor_activity = if is_cleared {
        CLEARED_BASELINE
    } else {
        history.cached_max_floor_activity
    };
    // Feed cleared zeros through the existing rage/warning decay filters (is_cleared = false here)
    // so expelling the ghost glides smoothly down into the flat green baseline instead of
    // snapping down in a vertical cliff.
    let composite = combine_composite_activity(
        false,
        max_floor_activity,
        smoothed_warning,
        filtered_rage_ratio,
    );

    let color_composite = combine_composite_activity(
        false,
        max_floor_activity,
        smoothed_warning,
        color_rage_ratio,
    );

    history.status = classify_activity_status(is_cleared, composite, peak_warning);
    history.push_sample_with_color(composite, color_composite);

    let status_key = (history.status, history.floor_levels.len());
    if history.last_logged_status != Some(status_key) {
        info!(
            "VAN_ACTIVITY_UI: status={:?} label='{}' composite={:.3} peak_warning={:.3} raw_rage={:.3} filtered_rage={:.3} floors={:?}",
            history.status,
            history.status.label(),
            composite,
            peak_warning,
            raw_rage_ratio,
            filtered_rage_ratio,
            history.floor_levels
        );
        history.last_logged_status = Some(status_key);
    } else {
        trace!(
            "VAN_ACTIVITY_UI: status={:?} label='{}' composite={:.3} peak_warning={:.3} raw_rage={:.3} filtered_rage={:.3} floors={:?}",
            history.status,
            history.status.label(),
            composite,
            peak_warning,
            raw_rage_ratio,
            filtered_rage_ratio,
            history.floor_levels
        );
    }
}

fn reset_van_activity(mut history: ResMut<VanActivityHistory>) {
    history.reset();
}

fn mark_activity_dirty_on_truck_enter(mut history: ResMut<VanActivityHistory>) {
    history.floor_dirty_gen = history.floor_dirty_gen.wrapping_add(1);
    history.revision = history.revision.wrapping_add(1);
}

pub(crate) fn setup_activity_ui(
    p: &mut ChildSpawnerCommands,
    handles: &TruckUiAssets,
    images: &mut Assets<Image>,
) {
    let mut initial_rgba = vec![0_u8; GRAPH_WIDTH * GRAPH_HEIGHT * 4];
    render_activity_graph_with_colors(&VecDeque::new(), &VecDeque::new(), false, &mut initial_rgba);
    let mut graph_img = Image::new(
        Extent3d {
            width: GRAPH_WIDTH as u32,
            height: GRAPH_HEIGHT as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        initial_rgba,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    graph_img.sampler = ImageSampler::linear();
    let graph_handle = images.add(graph_img);

    p.spawn((
        Text::new("Activity"),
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
    ));

    // Divider
    p.spawn(Node {
        border: UiRect::top(Val::Px(2.0 * UI_SCALE)),
        height: Val::Px(0.0),
        ..default()
    })
    .insert(BorderColor::all(colors::TRUCKUI_ACCENT_COLOR));

    // Status header
    p.spawn((
        Text::new(ActivityStatus::Calm.label()),
        TextFont {
            font: handles.font_chakra_light.clone(),
            font_size: 18.0 * FONT_SCALE,
            ..default()
        },
        TextColor(ActivityStatus::Calm.color()),
        Node {
            margin: UiRect {
                top: Val::Px(6.0 * UI_SCALE),
                ..TEXT_MARGIN
            },
            ..default()
        },
        ActivityStatusText,
    ));

    // 60s rolling continuous trace graph (240 samples @ 4 Hz, 1 px column per sample).
    p.spawn((
        Node {
            margin: UiRect {
                top: Val::Px(6.0 * UI_SCALE),
                right: Val::Px(6.0 * UI_SCALE),
                ..TEXT_MARGIN
            },
            height: Val::Px((GRAPH_HEIGHT as f32 * UI_SCALE).round()),
            border: UiRect::all(Val::Px(1.0)),
            overflow: Overflow::clip(),
            ..default()
        },
        BorderColor::all(colors::TRUCKUI_ACCENT2_COLOR),
        BackgroundColor(Color::srgba(0.03, 0.05, 0.07, 0.8)),
    ))
    .with_children(|track| {
        track.spawn((
            ImageNode::new(graph_handle.clone()),
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                ..default()
            },
            ActivityGraphImage(graph_handle),
        ));
    });

    // Caption
    p.spawn((
        Text::new("60s Roof Antenna (4 Hz EMF + Rage)"),
        TextFont {
            font: handles.font_chakra_light.clone(),
            font_size: 12.0 * FONT_SCALE,
            ..default()
        },
        TextColor(colors::TRUCKUI_TEXT_COLOR.with_alpha(0.65)),
        Node {
            margin: TEXT_MARGIN,
            ..default()
        },
    ));

    // Per-floor coarse bars
    p.spawn((
        Node {
            margin: UiRect {
                top: Val::Px(8.0 * UI_SCALE),
                right: Val::Px(6.0 * UI_SCALE),
                ..TEXT_MARGIN
            },
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(5.0 * UI_SCALE),
            flex_grow: 1.0,
            ..default()
        },
        ActivityFloorsContainer,
    ));
}

pub(crate) fn tmx_floor_for_z(
    floor_z_map: &bevy::platform::collections::HashMap<i32, usize>,
    z: i64,
) -> i32 {
    if let Ok(z_usize) = usize::try_from(z)
        && let Some((&tmx_floor, _)) = floor_z_map
            .iter()
            .find(|&(_, &mapped_z)| mapped_z == z_usize)
    {
        return tmx_floor;
    }
    z as i32
}

#[allow(clippy::too_many_arguments)]
fn update_activity_ui(
    mut commands: Commands,
    handles: Res<TruckUiAssets>,
    board_topology: Option<Res<BoardTopology>>,
    history: Res<VanActivityHistory>,
    mut ui_state: Local<ActivityUiRenderState>,
    mut images: ResMut<Assets<Image>>,
    mut q_status: Query<(&mut Text, &mut TextColor), With<ActivityStatusText>>,
    q_graph: Query<&ActivityGraphImage>,
    q_floors: Query<Entity, With<ActivityFloorsContainer>>,
) {
    if ui_state.last_rendered_revision == Some(history.revision) {
        return;
    }
    ui_state.last_rendered_revision = Some(history.revision);
    if ui_state.last_floor_dirty_gen != history.floor_dirty_gen {
        ui_state.last_floor_dirty_gen = history.floor_dirty_gen;
        ui_state.last_floors_rendered.clear();
    }

    let is_cleared = history.status == ActivityStatus::ClearBaseline;

    if let Ok((mut text, mut color)) = q_status.single_mut() {
        let label = history.status.label();
        if text.0 != label {
            text.0 = label.to_string();
        }
        let target_color = history.status.color();
        if color.0 != target_color {
            color.0 = target_color;
        }
    }

    // Redraw the full-resolution 240x46 continuous trace graph (1 px column per sample).
    for graph in q_graph.iter() {
        if let Some(image) = images.get_mut(&graph.0)
            && let Some(data) = image.data.as_mut()
        {
            render_activity_graph_with_colors(
                &history.samples,
                &history.color_samples,
                is_cleared,
                data,
            );
        }
    }

    let mut floors_quantized: Vec<(i64, u32)> = history
        .floor_levels
        .iter()
        .map(|&(z, v)| {
            let tmx_floor = board_topology
                .as_deref()
                .map(|bt| tmx_floor_for_z(&bt.floor_z_map, z))
                .unwrap_or(z as i32) as i64;
            let pct = if v.is_finite() {
                (v * 100.0).round() as u32
            } else {
                0
            };
            (tmx_floor, pct)
        })
        .collect();
    // Display highest physical floor at the top, descending to basement floors at the bottom.
    floors_quantized.sort_by_key(|a| std::cmp::Reverse(a.0));
    if ui_state.last_floors_rendered == floors_quantized {
        return;
    }
    ui_state.last_floors_rendered = floors_quantized.clone();

    if let Ok(container) = q_floors.single() {
        commands.entity(container).despawn_children();
        commands.entity(container).with_children(|col| {
            for (tmx_floor, pct) in &floors_quantized {
                let pct_f = (*pct).clamp(2, 100) as f32;
                let fill_color = sample_bar_color(pct_f / 100.0, is_cleared);
                col.spawn(Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(2.0 * UI_SCALE),
                    ..default()
                })
                .with_children(|row| {
                    row.spawn((
                        Text::new(format!("Floor {} — {}%", tmx_floor, pct)),
                        TextFont {
                            font: handles.font_chakra_light.clone(),
                            font_size: 14.0 * FONT_SCALE,
                            ..default()
                        },
                        TextColor(colors::TRUCKUI_TEXT_COLOR),
                    ));
                    row.spawn((
                        Node {
                            width: Val::Percent(100.0),
                            height: Val::Px(8.0 * UI_SCALE),
                            border: UiRect::all(Val::Px(1.0)),
                            ..default()
                        },
                        BorderColor::all(colors::TRUCKUI_ACCENT2_COLOR),
                        BackgroundColor(Color::srgba(0.03, 0.05, 0.07, 0.8)),
                    ))
                    .with_children(|track| {
                        track.spawn((
                            Node {
                                width: Val::Percent(pct_f),
                                height: Val::Percent(100.0),
                                ..default()
                            },
                            BackgroundColor(fill_color),
                        ));
                    });
                });
            }
        });
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<VanActivityHistory>()
        .add_systems(OnExit(UIContextState::InGame), reset_van_activity)
        .add_systems(
            OnEnter(InGameUiState::Truck),
            mark_activity_dirty_on_truck_enter,
        )
        .add_systems(
            Update,
            sample_van_activity.run_if(in_state(SimulationState::Ready)),
        )
        .add_systems(
            Update,
            update_activity_ui
                .run_if(in_state(InGameUiState::Truck))
                .run_if(in_state(SimulationState::Ready)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_activity_thresholds() {
        assert_eq!(
            classify_activity_status(true, 0.9, 1.0),
            ActivityStatus::ClearBaseline
        );
        assert_eq!(
            classify_activity_status(false, 0.2, 0.7),
            ActivityStatus::SignalSaturatedEmi
        );
        assert_eq!(
            classify_activity_status(false, 0.6, 0.1),
            ActivityStatus::Agitated
        );
        assert_eq!(
            classify_activity_status(false, 0.3, 0.0),
            ActivityStatus::Stirring
        );
        assert_eq!(
            classify_activity_status(false, 0.1, 0.0),
            ActivityStatus::Calm
        );
    }

    #[test]
    fn percentile_90_handles_empty_outliers_and_clusters() {
        assert_eq!(percentile_90(&mut []), 0.0);
        assert!((percentile_90(&mut [0.42]) - 0.42).abs() < 1e-6);

        // One hot outlier on a quiet 20-tile floor does NOT peg p90.
        let mut quiet_with_outlier = vec![0.0; 19];
        quiet_with_outlier.push(1.0);
        assert!(percentile_90(&mut quiet_with_outlier) <= 0.05);

        // Active wing covering 20% of tiles pushes p90 clearly up.
        let mut active_wing = vec![0.05; 16];
        active_wing.extend_from_slice(&[0.62, 0.65, 0.68, 0.72]);
        assert!(percentile_90(&mut active_wing) >= 0.60);
    }

    #[test]
    fn tile_emf_disturbance_ignores_static_pressure_and_tracks_deltas() {
        let calm = tile_emf_disturbance(0.0, 0.0, 0.01, 0.0);
        assert!(calm <= 0.05);

        let spike = tile_emf_disturbance(25.0, 1.8, 1.2, 2.0);
        assert!(spike >= 0.55);
    }

    #[test]
    fn four_step_antenna_journey_contract() {
        // Step 1: Calm arrival
        let calm_level = combine_floor_activity(false, 0.06, 0.0, 0.0);
        assert!(calm_level <= 0.25);
        assert_eq!(
            classify_activity_status(false, calm_level, 0.0),
            ActivityStatus::Calm
        );

        // Step 2: Multi-floor contrast (neither pegged >= 0.95 outside hunt)
        let empty_floor = combine_floor_activity(false, 0.03, 0.0, 0.0);
        let active_floor = combine_floor_activity(false, 0.55, 0.15, 0.0);
        assert!(active_floor - empty_floor >= 0.15);
        assert!(active_floor < 0.95 && empty_floor < 0.95);

        // Step 3: Spike under hunt warning & retreat decay
        let spike = combine_floor_activity(false, 0.60, 0.20, 0.75);
        assert_eq!(
            classify_activity_status(false, spike, 0.75),
            ActivityStatus::SignalSaturatedEmi
        );
        let retreated = combine_floor_activity(false, 0.12, 0.05, 0.0);
        assert!(spike - retreated >= 0.20);

        // Step 4: Cleared baseline
        let cleared = combine_floor_activity(true, 0.80, 0.50, 0.90);
        assert!(cleared <= 0.05);
        assert_eq!(
            classify_activity_status(true, cleared, 0.0),
            ActivityStatus::ClearBaseline
        );
    }

    #[test]
    fn history_caps_at_240_samples_for_60s_at_4hz() {
        let mut h = VanActivityHistory::default();
        for i in 0..265 {
            h.push_sample(i as f32 / 300.0);
        }
        assert_eq!(h.samples.len(), MAX_HISTORY_SAMPLES);
        assert!((*h.samples.front().unwrap() - (25.0 / 300.0)).abs() < 1e-5);
        assert!((*h.samples.back().unwrap() - (264.0 / 300.0)).abs() < 1e-5);
    }

    #[test]
    fn tmx_floor_mapping_inverts_and_sorts_highest_first() {
        let mut map = bevy::platform::collections::HashMap::new();
        map.insert(-1, 0);
        map.insert(0, 1);
        map.insert(1, 2);

        let mut display_floors: Vec<i32> = [0_i64, 1, 2]
            .into_iter()
            .map(|z| tmx_floor_for_z(&map, z))
            .collect();
        display_floors.sort_by(|a, b| b.cmp(a));
        assert_eq!(display_floors, vec![1, 0, -1]);
    }

    #[test]
    fn composite_activity_blends_emf_and_ghost_rage_safely() {
        // Calm arrival: stays well below 25% and reads Calm.
        let calm = combine_composite_activity(false, 0.08, 0.0, 0.20);
        assert!(calm <= 0.25, "calm composite should be <= 0.25, got {calm}");
        assert_eq!(
            classify_activity_status(false, calm, 0.0),
            ActivityStatus::Calm
        );

        // Rising pre-hunt rage: lifts trace into Agitated before a hunt erupts.
        let pre_hunt = combine_composite_activity(false, 0.10, 0.0, 0.90);
        assert!(
            pre_hunt >= 0.55,
            "pre-hunt rage composite should be >= 0.55, got {pre_hunt}"
        );
        assert_eq!(
            classify_activity_status(false, pre_hunt, 0.0),
            ActivityStatus::Agitated
        );

        // Hunt warning saturates EMI status.
        let hunt_warn = combine_composite_activity(false, 0.10, 0.80, 0.0);
        assert_eq!(
            classify_activity_status(false, hunt_warn, 0.80),
            ActivityStatus::SignalSaturatedEmi
        );

        // Cleared haunting drops strictly to CLEARED_BASELINE even with stale rage_ratio.
        let cleared = combine_composite_activity(true, 0.85, 0.90, 1.0);
        assert!((cleared - CLEARED_BASELINE).abs() < 1e-6);
        assert_eq!(
            classify_activity_status(true, cleared, 0.0),
            ActivityStatus::ClearBaseline
        );
    }

    #[test]
    fn rage_predictor_leads_positive_slope_and_ignores_negative_undershoot() {
        // Warmup (no 5s baseline yet) returns raw envelope unchanged.
        assert!((predict_rage_15s(0.35, None) - 0.35).abs() < 1e-6);

        // Rising +0.15 over 5s projects +0.45 ahead (15s linear lead = 3x).
        assert!((predict_rage_15s(0.35, Some(0.20)) - 0.80).abs() < 1e-5);

        // Steep spikes stay completely unclamped before `(2/π) · atan(v)` compresses height.
        assert!((predict_rage_15s(0.60, Some(0.20)) - 1.80).abs() < 1e-5);
        assert!((predict_rage_15s(0.95, Some(0.0)) - 3.80).abs() < 1e-5);

        // Falling slope NEVER undershoots below the actual smoothed envelope.
        assert!((predict_rage_15s(0.45, Some(0.60)) - 0.45).abs() < 1e-6);

        // Non-finite inputs stay safe.
        assert!((predict_rage_15s(f32::NAN, Some(0.20)) - 0.0).abs() < 1e-6);
        assert!((predict_rage_15s(0.30, Some(f32::INFINITY)) - 0.30).abs() < 1e-6);

        // Joined short (k=3, 5s lookback) and long (k=1, 15s lookback) via addition:
        // Slow sustained ramp (+0.05 over 5s -> +0.15, +0.15 over 15s -> +0.15) => 0.35 + 0.30 = 0.65.
        assert!((predict_rage_lead(0.35, Some(0.30), Some(0.20)) - 0.65).abs() < 1e-5);
        // Sudden burst (+0.15 over 5s -> +0.45, +0.10 over 15s -> +0.10) => 0.35 + 0.55 = 0.90.
        assert!((predict_rage_lead(0.35, Some(0.20), Some(0.25)) - 0.90).abs() < 1e-5);

        // Color uses 0x lead (real smoothed envelope only), while height carries the lead:
        // +0.05 over 5s (+0.15) + +0.05 over 15s (+0.05) => total_lead = 0.20
        // height = 0.25 + 0.20 = 0.45, color = 0.25.
        let (h, c) = predict_rage_lead_pair(0.25, Some(0.20), Some(0.20));
        assert!((h - 0.45).abs() < 1e-5, "expected height 0.45, got {h}");
        assert!(
            (c - 0.25).abs() < 1e-5,
            "expected 0x-lead color 0.25, got {c}"
        );
        // Flat or falling -> color matches height cleanly.
        let (hf, cf) = predict_rage_lead_pair(0.35, Some(0.40), Some(0.10));
        assert!((hf - 0.35).abs() < 1e-6 && (cf - 0.35).abs() < 1e-6);
        // Falling on short 5s window suppresses stale 15s valley bounce (no post-hunt phantom spike).
        assert!((predict_rage_lead(0.50, Some(0.60), Some(0.10)) - 0.50).abs() < 1e-6);
        // Falling on both windows -> zero negative undershoot.
        assert!((predict_rage_lead(0.35, Some(0.45), Some(0.60)) - 0.35).abs() < 1e-6);
        // Warmup before 15s still uses the 15s short lead cleanly.
        assert!((predict_rage_lead(0.35, Some(0.25), None) - 0.65).abs() < 1e-5);
        // Smooth fade around delta_5s == 0 (no vertical step cliff on zero-crossing):
        // delta_5s = 0.01 -> gate = 0.50 -> lead_long = 0.5 * 1.0 * (0.35 - 0.15) = 0.10
        // height = 0.35 + 0.03 + 0.10 = 0.48
        let mid_fade = predict_rage_lead(0.35, Some(0.34), Some(0.15));
        assert!(
            (mid_fade - 0.48).abs() < 1e-5,
            "expected half-faded lead 0.48, got {mid_fade}"
        );
        let near_zero = predict_rage_lead(0.35, Some(0.3499), Some(0.15));
        let just_below = predict_rage_lead(0.35, Some(0.3501), Some(0.15));
        assert!(
            (near_zero - just_below).abs() < 0.01,
            "zero-crossing must stay continuous: {near_zero} vs {just_below}"
        );
    }

    #[test]
    fn lead_decay_and_sample_storage_preserve_smooth_overdrive() {
        // Storage must preserve values > 1.0 so tanh height compression isn't pre-clipped at 1.0.
        let mut h = VanActivityHistory::default();
        h.push_sample_with_color(1.8, 2.0);
        assert!((*h.samples.back().unwrap() - 1.8).abs() < 1e-6);

        // Ramp steadily for 25s (100 ticks) then drop to 0.0; consecutive 0.25s drops must stay
        // smooth (no single-tick cliff > 0.25 in height).
        let mut h2 = VanActivityHistory::default();
        let mut series = Vec::new();
        for i in 0..100 {
            let r = (i as f32 / 100.0).clamp(0.0, 0.55);
            series.push(h2.push_and_filter_rage(r, SAMPLE_INTERVAL_SECS));
        }
        for _ in 0..60 {
            series.push(h2.push_and_filter_rage(0.0, SAMPLE_INTERVAL_SECS));
        }
        let max_drop = series
            .windows(2)
            .map(|w| w[0] - w[1])
            .fold(0.0_f32, f32::max);
        assert!(
            max_drop < 0.25,
            "expected smooth turnaround without vertical cliff, max single-tick drop={max_drop:.3}"
        );
        assert!(*series.last().unwrap() < 0.15);
    }

    #[test]
    fn rage_envelope_holds_peak_across_pre_warning_silence_then_decays() {
        assert!((gaussian_fir_20(&[0.0; RAGE_FIR_TAPS]) - 0.0).abs() < 1e-6);
        assert!((gaussian_fir_20(&[1.0; RAGE_FIR_TAPS]) - 1.0).abs() < 1e-6);
        let mut dirty = [1.0; RAGE_FIR_TAPS];
        dirty[0] = f32::NAN;
        dirty[1] = f32::INFINITY;
        dirty[2] = -0.5;
        let dirty_out = gaussian_fir_20(&dirty);
        assert!(dirty_out.is_finite() && (0.90..=1.0).contains(&dirty_out));

        let mut h = VanActivityHistory::default();

        // Build rage steadily to 1.0 over 5s (20 samples @ 4 Hz).
        let step_up: Vec<f32> = (0..RAGE_FIR_TAPS)
            .map(|_| h.push_and_filter_rage(1.0, SAMPLE_INTERVAL_SECS))
            .collect();
        assert!(step_up.windows(2).all(|w| w[0] <= w[1]));
        assert!(
            *step_up.last().unwrap() >= 0.99,
            "expected saturation near 1.0, got {}",
            step_up.last().unwrap()
        );

        // Simulate trigger_hunt_start slamming rage to 0.0 while pre_warning_timer = 3.0s
        // keeps warning_intensity at 0.0. Hold must prevent any yellow dip across all 12 ticks!
        let mut last_held = 1.0_f32;
        for tick in 0..12 {
            let held = h.push_and_filter_rage(0.0, SAMPLE_INTERVAL_SECS);
            assert!(
                held >= 0.95,
                "tick {tick} ({:.2}s) dipped prematurely to {held}",
                (tick + 1) as f32 * SAMPLE_INTERVAL_SECS
            );
            last_held = held;
        }

        // After the 4.5s peak hold expires, rage must decay smoothly downward toward 0.0.
        let mut prev = last_held;
        for _ in 0..60 {
            let v = h.push_and_filter_rage(0.0, SAMPLE_INTERVAL_SECS);
            assert!(v <= prev + 1e-6, "non-monotonic decay: {v} > {prev}");
            prev = v;
        }
        assert!(
            prev < 0.05,
            "expected rage envelope to settle below 0.05 after decay, got {prev}"
        );

        // Mission reset wipes ring and hold state cleanly.
        assert!(h.push_and_filter_rage(1.0, SAMPLE_INTERVAL_SECS) > 0.0);
        h.reset();
        assert!((h.push_and_filter_rage(0.0, SAMPLE_INTERVAL_SECS) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn render_activity_graph_is_right_aligned_and_connects_steep_jumps() {
        let mut samples = VecDeque::new();
        samples.push_back(0.10);
        samples.push_back(0.95);
        samples.push_back(0.55);

        let mut rgba = vec![0_u8; GRAPH_WIDTH * GRAPH_HEIGHT * 4];
        render_activity_graph(&samples, false, &mut rgba);

        // Leftmost unpopulated column remains pure background away from horizontal guide lines.
        let bg = [8_u8, 13, 18, 204];
        let y_clear = 5_usize;
        assert_eq!(
            &rgba[(y_clear * GRAPH_WIDTH) * 4..(y_clear * GRAPH_WIDTH) * 4 + 4],
            &bg
        );

        // Jump column (x = GRAPH_WIDTH - 2: 0.10 -> 0.95) must have zero background holes along the segment.
        let x_jump = GRAPH_WIDTH - 2;
        let y_top = value_to_graph_y(compress_activity_height(0.95)).ceil() as usize;
        let y_bot = value_to_graph_y(compress_activity_height(0.10)).floor() as usize;
        for y in y_top..=y_bot {
            let idx = (y * GRAPH_WIDTH + x_jump) * 4;
            assert_ne!(
                &rgba[idx..idx + 4],
                &bg,
                "gap found on steep jump segment at y={y}"
            );
        }

        // Rightmost column shows the orange/amber peak (~0.55) warmer than the calm teal baseline.
        let x_last = GRAPH_WIDTH - 1;
        let y_last = value_to_graph_y(compress_activity_height(0.55)).round() as usize;
        let px =
            &rgba[(y_last * GRAPH_WIDTH + x_last) * 4..(y_last * GRAPH_WIDTH + x_last) * 4 + 4];
        assert!(
            px[0] > px[2],
            "expected warm orange/yellow stroke at v=0.55, got rgba={px:?}"
        );
    }

    #[test]
    fn atan_squared_height_compression_gives_balanced_headroom() {
        assert!((compress_activity_height(0.0) - 0.0).abs() < 1e-6);
        assert!((compress_activity_height(-0.5) - 0.0).abs() < 1e-6);
        assert!((compress_activity_height(f32::NAN) - 0.0).abs() < 1e-6);

        let h_calm = compress_activity_height(0.04);
        let h_mid = compress_activity_height(0.50);
        let h_full = compress_activity_height(1.0);
        let h_lead = compress_activity_height(1.5);
        let h_over = compress_activity_height(2.0);
        let h_max = compress_activity_height(3.0);

        assert!(h_calm <= 0.01, "calm should sit near floor, got {h_calm}");
        assert!(
            (h_mid - 0.156).abs() < 0.005,
            "x=0.50 expected ~0.156, got {h_mid}"
        );
        assert!(
            (h_full - 0.50).abs() < 0.001,
            "x=1.0 expected 0.50, got {h_full}"
        );
        assert!(h_lead >= 0.73 && h_over >= 0.84 && (0.92..1.0).contains(&h_max));
    }

    #[test]
    fn peak_hold_captures_sin_squared_trough_and_resets_between_buckets() {
        let mut h = ActivitySampleAccum::default();

        // Simulate sin²(2πt) crossing a 0.0 trough inside one 1s bucket, plus a NaN frame.
        h.accumulate_frame_warning(0.90);
        h.accumulate_frame_warning(0.0);
        h.accumulate_frame_warning(f32::NAN);
        h.accumulate_frame_warning(0.85);
        h.accumulate_frame_warning(0.0);

        let bucket_1 = h.take_bucket_peak_warning();
        assert!(
            (bucket_1 - 0.90).abs() < 1e-6,
            "expected bucket peak 0.90 without trough gap, got {bucket_1}"
        );

        // Next bucket starts at 0.0 and does not retain previous bucket's peak.
        h.accumulate_frame_warning(0.0);
        h.accumulate_frame_warning(0.05);
        let bucket_2 = h.take_bucket_peak_warning();
        assert!(
            (bucket_2 - 0.05).abs() < 1e-6,
            "expected reset bucket peak 0.05, got {bucket_2}"
        );

        // Reset clears pending frame peak.
        h.accumulate_frame_warning(0.80);
        h.reset(1);
        assert!((h.take_bucket_peak_warning() - 0.0).abs() < 1e-6);
    }

    #[test]
    fn boosted_warning_drives_composite_into_red_band_without_synthetic_jitter() {
        // 0.60 peak warning pushes composite into the >= 0.70 red sparkline band.
        let red_band = combine_composite_activity(false, CALM_BASELINE_FLOOR, 0.60, 0.0);
        assert!(
            red_band >= 0.70,
            "0.60 warning should drive composite >= 0.70, got {red_band}"
        );

        // 0.40 peak warning pushes composite into the >= 0.45 agitated/orange band.
        let agitated_band = combine_composite_activity(false, CALM_BASELINE_FLOOR, 0.40, 0.0);
        assert!(
            agitated_band >= 0.45,
            "0.40 warning should drive composite >= 0.45, got {agitated_band}"
        );

        // High warning overdrives past 1.0 (for dark red / dark purple coloring) with zero jitter.
        let sat_a = combine_composite_activity(false, CALM_BASELINE_FLOOR, 0.85, 0.0);
        let sat_b = combine_composite_activity(false, CALM_BASELINE_FLOOR, 0.85, 0.0);
        assert!(
            sat_a > 1.0,
            "expected overdrive > 1.0 at 0.85 warning, got {sat_a}"
        );
        assert_eq!(sat_a.to_bits(), sat_b.to_bits());

        // Overdrive color ramp shifts bright red -> dark red -> dark purple above 1.0.
        let c_red = sample_graph_rgb_f32(1.0, false);
        let c_dark_red = sample_graph_rgb_f32(1.4, false);
        let c_dark_purple = sample_graph_rgb_f32(2.0, false);
        assert!(c_dark_red[0] < c_red[0] && c_dark_red[0] > c_dark_red[2]);
        assert!(c_dark_purple[2] > c_dark_red[2] && c_dark_purple[2] > c_dark_purple[1]);

        // 1s warning smoothing prevents square single-bucket notches.
        let mut h = VanActivityHistory::default();
        let w1 = h.push_and_filter_warning(1.0);
        let w2 = h.push_and_filter_warning(1.0);
        let w_drop = h.push_and_filter_warning(0.0);
        assert!((w1 - 0.25).abs() < 1e-6);
        assert!((w2 - 0.50).abs() < 1e-6);
        assert!((w_drop - 0.50).abs() < 1e-6);
    }

    #[test]
    fn non_sample_frames_do_not_bump_revision_or_mutate_graph_image() {
        use bevy::time::TimeUpdateStrategy;
        use std::time::Duration;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
            0.05,
        )));
        app.insert_resource(TruckUiAssets {
            font_londrina_light: Handle::default(),
            font_chakra_light: Handle::default(),
            font_titillium_regular: Handle::default(),
            font_titillium_semibold: Handle::default(),
            font_victor_semibold: Handle::default(),
        });
        app.init_resource::<VanActivityHistory>();
        app.init_resource::<RoomTopology>();
        app.init_resource::<Assets<Image>>();
        app.add_systems(Update, (sample_van_activity, update_activity_ui).chain());

        let img = Image::new(
            Extent3d {
                width: GRAPH_WIDTH as u32,
                height: GRAPH_HEIGHT as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            vec![0_u8; GRAPH_WIDTH * GRAPH_HEIGHT * 4],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
        );
        let img_handle = app.world_mut().resource_mut::<Assets<Image>>().add(img);
        app.world_mut().spawn(ActivityGraphImage(img_handle));
        app.world_mut().spawn(ActivityFloorsContainer);

        // First update takes initial sample and draws once.
        app.update();
        let rev_after_first = app.world().resource::<VanActivityHistory>().revision;
        assert_eq!(rev_after_first, 1);
        let img_tick_after_first = app
            .world()
            .get_resource_ref::<Assets<Image>>()
            .unwrap()
            .last_changed();

        // Three non-sample frames (3 * 0.05s = 0.15s < 0.25s): no revision bump, no image write.
        for _ in 0..3 {
            app.update();
            assert_eq!(
                app.world().resource::<VanActivityHistory>().revision,
                rev_after_first
            );
            assert_eq!(
                app.world()
                    .get_resource_ref::<Assets<Image>>()
                    .unwrap()
                    .last_changed(),
                img_tick_after_first,
                "non-sample frame must not mutate graph Image asset"
            );
        }

        // Next 2 frames cross 0.25s -> revision increments once and image updates once.
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<VanActivityHistory>().revision,
            rev_after_first + 1
        );
        assert_ne!(
            app.world()
                .get_resource_ref::<Assets<Image>>()
                .unwrap()
                .last_changed(),
            img_tick_after_first,
            "sample frame must update graph Image asset"
        );
    }

    #[test]
    fn nan_color_value_and_grid_inputs_never_poison_samples_or_emas() {
        use bevy::time::TimeUpdateStrategy;
        use std::time::Duration;

        // Direct helper sanitization.
        assert_eq!(
            tile_emf_disturbance(f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN),
            0.0
        );
        assert!(percentile_90(&mut [f32::NAN, 0.4, f32::INFINITY]).is_finite());
        let floor_nan = combine_floor_activity(false, f32::NAN, f32::NAN, f32::NAN);
        assert!(floor_nan.is_finite() && floor_nan >= CALM_BASELINE_FLOOR);

        // Direct push_sample_with_color sanitization.
        let mut h = VanActivityHistory::default();
        h.push_sample_with_color(f32::NAN, f32::NAN);
        h.push_sample_with_color(f32::INFINITY, f32::NEG_INFINITY);
        assert!(h.samples.iter().all(|v| v.is_finite()));
        assert!(h.color_samples.iter().all(|v| v.is_finite()));

        // Full ECS tick with NaN SoundGrid, NaN haunt inputs, and NaN sensor reading.
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
            0.30,
        )));
        app.init_resource::<VanActivityHistory>();

        let mut rt = RoomTopology::default();
        let bp = BoardPosition { x: 0, y: 0, z: 0 };
        rt.room_tiles.insert(bp.clone(), "Kitchen".to_string());
        app.insert_resource(rt);

        let mut sg = SoundGrid::default();
        sg.sound_field
            .insert(bp.clone(), vec![Vec2::splat(f32::NAN)]);
        app.insert_resource(sg);

        app.insert_resource(HauntState {
            ghost_warning_intensity: f32::NAN,
            ghost_rage_ratio: f32::NAN,
            ..default()
        });

        app.world_mut().spawn((
            DeployedGear {
                direction: unspatial_core::direction::Direction::new_right(),
            },
            Position::new_i64(0, 0, 0),
            Toggleable { is_on: true },
            GeigerCounter {
                sound_display: f32::NAN,
                ..default()
            },
        ));

        app.add_systems(Update, sample_van_activity);
        app.update();
        app.update();

        let hist = app.world().resource::<VanActivityHistory>();
        assert!(hist.samples.iter().all(|v| v.is_finite()));
        assert!(hist.color_samples.iter().all(|v| v.is_finite()));
        assert!(hist.floor_sensor_ema.values().all(|v| v.is_finite()));
        assert!(hist.floor_level_ema.values().all(|v| v.is_finite()));
        assert!(hist.floor_levels.iter().all(|(_, v)| v.is_finite()));
        assert!(!hist.prev_pressure.values().any(|v| !v.is_finite()));
        assert!(!hist.prev_temp.values().any(|v| !v.is_finite()));
    }
}
