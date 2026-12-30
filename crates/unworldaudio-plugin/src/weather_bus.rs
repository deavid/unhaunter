//! Unified `ExteriorMasterBus` 4-tap fixed-cutoff weather audio bus, pooled 3D binaural
//! door/window apertures, and strictly linear post-`atan` 3D azimuthal thunder.
//!
//! Architecture rules:
//! - **ZERO filter cutoff sweeps during gameplay:** all 4 taps in [`ExteriorWeatherBusNode`]
//!   use fixed biquad coefficients computed once from `sample_rate`; transitions smooth
//!   ONLY per-tap gains (`~85 ms` one-pole exponential smoothing).
//! - **Dedicated static `SamplerPool`s (`ExteriorWeatherPool`, `WeatherPortalPool`,
//!   `WeatherThunderPool`):** never attaches `DefaultPool` or `WorldAudioPool` alongside
//!   custom `SampleEffects` so `bevy_seedling::update_dynamic_pools` never bypasses DSP.

use core::f32::consts::{FRAC_1_SQRT_2, PI};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_persistent::Persistent;
use bevy_seedling::firewheel::StreamInfo;
use bevy_seedling::firewheel::channel_config::{ChannelConfig, ChannelCount};
use bevy_seedling::firewheel::core as firewheel_core;
use bevy_seedling::firewheel::diff::{Diff, Patch};
use bevy_seedling::firewheel::dsp::distance_attenuation::DistanceAttenuation;
use bevy_seedling::firewheel::event::ProcEvents;
use bevy_seedling::firewheel::mask::SilenceMask;
use bevy_seedling::firewheel::node::{
    AudioNode, AudioNodeInfo, AudioNodeProcessor, ConstructProcessorContext, EmptyConfig,
    ProcBuffers, ProcExtra, ProcInfo, ProcStreamCtx, ProcessStatus,
};
use bevy_seedling::nodes::itd::{ItdConfig, ItdNode};
use bevy_seedling::prelude::*;
use unaudiobg_core::mute::AmbientMuteController;
use unaudiospatial_core::acoustics::{AcousticTag, ActiveAudioMonitor, RoomAcousticTracker};
use unaudiospatial_core::components::{SpatialAudioDelayedDespawn, SpatialAudioInstance};
use unbehavior_core::behavior::{Behavior, MundaneThermalKind};
use unbehavior_core::state::TileState;
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::roomdb::RoomTopology;
use unboard_core::resources::weather_exposure::TileWeatherExposure;
use uncommon_states_core::UIContextState;
use unmission_core::events::LevelReadyEvent;
use unmission_core::resources::HauntingClearedState;
use unmission_core::types::SimulationState;
use unnoise_core::weather::{WeatherState, WeatherThunderArrival, smoothstep};
use unplayer_core::components::MainPlayer;
use unreplicon_core::resources::LocalPlayerRole;
use unsettings_core::audio::{AudioSettings, SoundOutput};
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;
use unspatial_core::viewpoint::ActiveViewpoint;
use untruck_core::components::in_truck::InTruck;

const MAX_CHANNELS: usize = 2;
const TAP_GAIN_SMOOTH_TAU_SECS: f32 = 0.085;
const SILENT_STATE_FLOOR: f32 = 1e-6;
const BUS_OUTPUT_CLAMP: f32 = 4.0;
/// 50% stereo-to-mono blend (mid/side width = 0.50 -> 75% self + 25% opposite channel)
/// so ambient/weather stems don't produce distracting hard L/R localization indoors.
const STEREO_CROSSFEED_MIX: f32 = 0.25;

const AMBIENT_CLEAN_BASE_TRIM: f32 = 1.24; // ~0.0 dB at default ambient mix so exterior night air balances cleanly with weather stems
const VAN_CABIN_TAP_GAIN: f32 = 0.56;
const ROOF_TOP_FLOOR_TAP_GAIN: f32 = 0.52;
const FLOOR_SLAB_ATTEN_8DB: f32 = 0.398; // -8 dB per upper floor slab
const DEEP_WALL_FLOOR_GROUND: f32 = 0.14;
const DEEP_WALL_FLOOR_BASEMENT: f32 = 0.05;
const HAUNTING_CLEARED_LIFT_2_5DB: f32 = 1.334; // +2.5 dB
const WINDOW_GLASS_MINUS_14DB: f32 = 0.20; // -14 dB

const OPEN_DOOR_PORTAL_LPF_HZ: f32 = 5200.0;
const CLOSED_WINDOW_PORTAL_LPF_HZ: f32 = 2300.0;
const MAX_APERTURE_DISTANCE: f32 = 18.0;
const NUM_APERTURE_SLOTS: usize = 2;
const THUNDER_SPAWN_RADIUS: f32 = 18.0;
const THUNDER_DESPAWN_SECS: f32 = 11.0;

const THUNDER_SOUNDS: [&str; 2] = [
    "third_party_cc0/sounds/weather_thunder_strike_1.ogg",
    "third_party_cc0/sounds/weather_thunder_strike_2.ogg",
];

// ---------------------------------------------------------------------------
// Shared Fixed-Coefficient Biquad Primitives (Zero Alloc, Zero Cutoff Sweeps)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BiquadCoeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BiquadState {
    z1: f32,
    z2: f32,
}

impl BiquadState {
    #[inline]
    pub(crate) fn is_settled(&self) -> bool {
        self.z1.abs() < SILENT_STATE_FLOOR && self.z2.abs() < SILENT_STATE_FLOOR
    }

    #[inline]
    pub(crate) fn process(&mut self, x: f32, c: BiquadCoeffs) -> f32 {
        let y = c.b0 * x + self.z1;
        let z1 = c.b1 * x - c.a1 * y + self.z2;
        let z2 = c.b2 * x - c.a2 * y;
        const DENORMAL_FLUSH: f32 = 1e-18;
        self.z1 = if z1.is_finite() && z1.abs() >= DENORMAL_FLUSH {
            z1
        } else {
            0.0
        };
        self.z2 = if z2.is_finite() && z2.abs() >= DENORMAL_FLUSH {
            z2
        } else {
            0.0
        };
        if y.is_finite() { y } else { 0.0 }
    }
}

#[inline]
pub(crate) fn sanitize_sample_rate(sample_rate: f32) -> f32 {
    if sample_rate.is_finite() && sample_rate >= 8000.0 {
        sample_rate
    } else {
        48_000.0
    }
}

#[inline]
pub(crate) fn one_pole_coeff(tau_secs: f32, sample_rate: f32) -> f32 {
    (1.0 - (-1.0 / (tau_secs * sample_rate)).exp()).clamp(0.0, 1.0)
}

#[inline]
pub(crate) fn rbj_highpass(fc: f32, sample_rate: f32) -> BiquadCoeffs {
    let clamped_fc = fc.clamp(10.0, sample_rate * 0.45);
    let w0 = 2.0 * PI * clamped_fc / sample_rate;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * FRAC_1_SQRT_2);
    let a0_inv = 1.0 / (1.0 + alpha);
    let b0 = ((1.0 + cos_w0) * 0.5) * a0_inv;
    let b1 = -(1.0 + cos_w0) * a0_inv;
    BiquadCoeffs {
        b0,
        b1,
        b2: b0,
        a1: (-2.0 * cos_w0) * a0_inv,
        a2: (1.0 - alpha) * a0_inv,
    }
}

#[inline]
pub(crate) fn rbj_lowpass(fc: f32, sample_rate: f32) -> BiquadCoeffs {
    let clamped_fc = fc.clamp(10.0, sample_rate * 0.45);
    let w0 = 2.0 * PI * clamped_fc / sample_rate;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * FRAC_1_SQRT_2);
    let a0_inv = 1.0 / (1.0 + alpha);
    let b0 = ((1.0 - cos_w0) * 0.5) * a0_inv;
    let b1 = (1.0 - cos_w0) * a0_inv;
    BiquadCoeffs {
        b0,
        b1,
        b2: b0,
        a1: (-2.0 * cos_w0) * a0_inv,
        a2: (1.0 - alpha) * a0_inv,
    }
}

#[inline]
pub(crate) fn rbj_peaking_eq(fc: f32, q: f32, db_gain: f32, sample_rate: f32) -> BiquadCoeffs {
    let clamped_fc = fc.clamp(10.0, sample_rate * 0.45);
    let a = 10.0_f32.powf(db_gain / 40.0);
    let w0 = 2.0 * PI * clamped_fc / sample_rate;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * q.max(0.1));
    let a0_inv = 1.0 / (1.0 + alpha / a);
    BiquadCoeffs {
        b0: (1.0 + alpha * a) * a0_inv,
        b1: (-2.0 * cos_w0) * a0_inv,
        b2: (1.0 - alpha * a) * a0_inv,
        a1: (-2.0 * cos_w0) * a0_inv,
        a2: (1.0 - alpha / a) * a0_inv,
    }
}

#[inline]
fn clamp_non_neg_finite(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { fallback }
}

// ---------------------------------------------------------------------------
// Firewheel Node & Pool Labels
// ---------------------------------------------------------------------------

/// Single shared stereo bus node summing all exterior weather stems through
/// 4 fixed-cutoff parallel structural filter taps.
#[derive(NodeLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ExteriorWeatherBus;

/// Dedicated static sampler pool for all looping exterior weather stems
/// (including `sounds/ambient-clean.ogg`), connected into [`ExteriorWeatherBus`].
#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ExteriorWeatherPool;

/// Dedicated static spatial sampler pool for the 2 pooled 3D binaural exterior apertures.
#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WeatherPortalPool;

/// Dedicated static spatial sampler pool for post-`atan` 3D azimuthal thunderclaps.
#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WeatherThunderPool;

/// Stereo 4-tap fixed-cutoff weather bus DSP node.
///
/// All biquad coefficients are computed once from `sample_rate` on construction /
/// `new_stream`; gameplay transitions smooth ONLY the 4 tap gains (`~85 ms` tau).
#[derive(Diff, Patch, Debug, Clone, Component)]
pub(crate) struct ExteriorWeatherBusNode {
    pub g_direct: f32,
    pub g_van: f32,
    pub g_roof: f32,
    pub g_deep: f32,
}

impl Default for ExteriorWeatherBusNode {
    fn default() -> Self {
        Self {
            g_direct: 1.0,
            g_van: 0.0,
            g_roof: 0.0,
            g_deep: 0.0,
        }
    }
}

impl AudioNode for ExteriorWeatherBusNode {
    type Configuration = EmptyConfig;

    fn info(&self, _configuration: &Self::Configuration) -> AudioNodeInfo {
        AudioNodeInfo::new()
            .debug_name("exterior_weather_bus")
            .channel_config(ChannelConfig {
                num_inputs: ChannelCount::STEREO,
                num_outputs: ChannelCount::STEREO,
            })
    }

    fn construct_processor(
        &self,
        _configuration: &Self::Configuration,
        cx: ConstructProcessorContext,
    ) -> impl AudioNodeProcessor {
        ExteriorWeatherBusProcessor::new(self.clone(), cx.stream_info.sample_rate.get() as f32)
    }
}

#[derive(Debug, Clone, Copy)]
struct FixedWeatherFilterCoeffs {
    // Tap_VanCabin: HPF 105 Hz + peaking +4.0 dB @ 380 Hz (Q=1.1) + 4-pole LPF 1050 Hz
    van_hp: BiquadCoeffs,
    van_pk: BiquadCoeffs,
    van_lp: BiquadCoeffs,
    // Tap_MidRoof: HPF 125 Hz + peaking +3.0 dB @ 310 Hz (Q=1.0) + 4-pole LPF 880 Hz
    roof_hp: BiquadCoeffs,
    roof_pk: BiquadCoeffs,
    roof_lp: BiquadCoeffs,
    // Tap_DeepWall: HPF 95 Hz + 4-pole LPF 360 Hz
    deep_hp: BiquadCoeffs,
    deep_lp: BiquadCoeffs,
}

impl FixedWeatherFilterCoeffs {
    fn from_sample_rate(sample_rate: f32) -> Self {
        let sr = sanitize_sample_rate(sample_rate);
        Self {
            van_hp: rbj_highpass(105.0, sr),
            van_pk: rbj_peaking_eq(380.0, 1.1, 4.0, sr),
            van_lp: rbj_lowpass(1050.0, sr),
            roof_hp: rbj_highpass(125.0, sr),
            roof_pk: rbj_peaking_eq(310.0, 1.0, 3.0, sr),
            roof_lp: rbj_lowpass(880.0, sr),
            deep_hp: rbj_highpass(95.0, sr),
            deep_lp: rbj_lowpass(360.0, sr),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct ChannelTapState {
    van_hp: BiquadState,
    van_pk: BiquadState,
    van_lp1: BiquadState,
    van_lp2: BiquadState,

    roof_hp: BiquadState,
    roof_pk: BiquadState,
    roof_lp1: BiquadState,
    roof_lp2: BiquadState,

    deep_hp: BiquadState,
    deep_lp1: BiquadState,
    deep_lp2: BiquadState,
}

impl ChannelTapState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    #[inline]
    fn is_settled(&self) -> bool {
        self.van_hp.is_settled()
            && self.van_pk.is_settled()
            && self.van_lp1.is_settled()
            && self.van_lp2.is_settled()
            && self.roof_hp.is_settled()
            && self.roof_pk.is_settled()
            && self.roof_lp1.is_settled()
            && self.roof_lp2.is_settled()
            && self.deep_hp.is_settled()
            && self.deep_lp1.is_settled()
            && self.deep_lp2.is_settled()
    }

    #[inline]
    fn process_van(&mut self, x: f32, c: &FixedWeatherFilterCoeffs) -> f32 {
        let hp = self.van_hp.process(x, c.van_hp);
        let pk = self.van_pk.process(hp, c.van_pk);
        let lp1 = self.van_lp1.process(pk, c.van_lp);
        self.van_lp2.process(lp1, c.van_lp)
    }

    #[inline]
    fn process_roof(&mut self, x: f32, c: &FixedWeatherFilterCoeffs) -> f32 {
        let hp = self.roof_hp.process(x, c.roof_hp);
        let pk = self.roof_pk.process(hp, c.roof_pk);
        let lp1 = self.roof_lp1.process(pk, c.roof_lp);
        self.roof_lp2.process(lp1, c.roof_lp)
    }

    #[inline]
    fn process_deep(&mut self, x: f32, c: &FixedWeatherFilterCoeffs) -> f32 {
        let hp = self.deep_hp.process(x, c.deep_hp);
        let lp1 = self.deep_lp1.process(hp, c.deep_lp);
        self.deep_lp2.process(lp1, c.deep_lp)
    }
}

/// Zero-allocation realtime processor for [`ExteriorWeatherBusNode`].
pub(crate) struct ExteriorWeatherBusProcessor {
    params: ExteriorWeatherBusNode,
    sample_rate: f32,
    coeffs: FixedWeatherFilterCoeffs,
    smooth_alpha: f32,
    smoothed_direct: f32,
    smoothed_van: f32,
    smoothed_roof: f32,
    smoothed_deep: f32,
    channels: [ChannelTapState; MAX_CHANNELS],
}

impl ExteriorWeatherBusProcessor {
    pub(crate) fn new(params: ExteriorWeatherBusNode, sample_rate: f32) -> Self {
        let sr = sanitize_sample_rate(sample_rate);
        let g_direct = clamp_non_neg_finite(params.g_direct, 1.0);
        let g_van = clamp_non_neg_finite(params.g_van, 0.0);
        let g_roof = clamp_non_neg_finite(params.g_roof, 0.0);
        let g_deep = clamp_non_neg_finite(params.g_deep, 0.0);
        Self {
            params,
            sample_rate: sr,
            coeffs: FixedWeatherFilterCoeffs::from_sample_rate(sr),
            smooth_alpha: one_pole_coeff(TAP_GAIN_SMOOTH_TAU_SECS, sr),
            smoothed_direct: g_direct,
            smoothed_van: g_van,
            smoothed_roof: g_roof,
            smoothed_deep: g_deep,
            channels: [ChannelTapState::default(); MAX_CHANNELS],
        }
    }

    #[cfg(test)]
    pub(crate) fn set_tap_gains(&mut self, gains: WeatherBusTapGains) {
        self.params.g_direct = clamp_non_neg_finite(gains.g_direct, 0.0);
        self.params.g_van = clamp_non_neg_finite(gains.g_van, 0.0);
        self.params.g_roof = clamp_non_neg_finite(gains.g_roof, 0.0);
        self.params.g_deep = clamp_non_neg_finite(gains.g_deep, 0.0);
    }

    #[inline]
    fn is_settled(&self) -> bool {
        self.channels.iter().all(ChannelTapState::is_settled)
    }

    #[cfg(test)]
    pub(crate) fn process_frames(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
    ) -> ProcessStatus {
        self.process_inner(SilenceMask::NONE_SILENT, inputs, outputs, frames)
    }

    pub(crate) fn process_inner(
        &mut self,
        in_silence_mask: SilenceMask,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
    ) -> ProcessStatus {
        let num_channels = inputs.len().min(outputs.len()).min(MAX_CHANNELS);
        if num_channels == 0 || frames == 0 {
            return ProcessStatus::ClearAllOutputs;
        }

        let all_silent = (0..num_channels).all(|ch| in_silence_mask.is_channel_silent(ch));
        let target_direct = clamp_non_neg_finite(self.params.g_direct, 0.0);
        let target_van = clamp_non_neg_finite(self.params.g_van, 0.0);
        let target_roof = clamp_non_neg_finite(self.params.g_roof, 0.0);
        let target_deep = clamp_non_neg_finite(self.params.g_deep, 0.0);

        if all_silent && self.is_settled() {
            // Converge gain smoothers quietly without allocating or processing filters.
            let block_decay = (1.0 - self.smooth_alpha).powi(frames as i32);
            self.smoothed_direct =
                target_direct + (self.smoothed_direct - target_direct) * block_decay;
            self.smoothed_van = target_van + (self.smoothed_van - target_van) * block_decay;
            self.smoothed_roof = target_roof + (self.smoothed_roof - target_roof) * block_decay;
            self.smoothed_deep = target_deep + (self.smoothed_deep - target_deep) * block_decay;
            for out_ch in outputs[..num_channels].iter_mut() {
                out_ch[..frames].fill(0.0);
            }
            return ProcessStatus::ClearAllOutputs;
        }

        let mut max_abs_out = 0.0_f32;
        let alpha = self.smooth_alpha;

        for s in 0..frames {
            self.smoothed_direct += (target_direct - self.smoothed_direct) * alpha;
            self.smoothed_van += (target_van - self.smoothed_van) * alpha;
            self.smoothed_roof += (target_roof - self.smoothed_roof) * alpha;
            self.smoothed_deep += (target_deep - self.smoothed_deep) * alpha;

            for ch in 0..num_channels {
                let x = if in_silence_mask.is_channel_silent(ch) {
                    0.0
                } else {
                    let raw = inputs[ch][s];
                    if raw.is_finite() { raw } else { 0.0 }
                };

                let st = &mut self.channels[ch];
                let y_van = st.process_van(x, &self.coeffs);
                let y_roof = st.process_roof(x, &self.coeffs);
                let y_deep = st.process_deep(x, &self.coeffs);

                let sum = self.smoothed_direct * x
                    + self.smoothed_van * y_van
                    + self.smoothed_roof * y_roof
                    + self.smoothed_deep * y_deep;

                let clean = if sum.is_finite() {
                    sum.clamp(-BUS_OUTPUT_CLAMP, BUS_OUTPUT_CLAMP)
                } else {
                    0.0
                };
                max_abs_out = max_abs_out.max(clean.abs());
                outputs[ch][s] = clean;
            }

            if num_channels == 2 {
                let l = outputs[0][s];
                let r = outputs[1][s];
                let keep = 1.0 - STEREO_CROSSFEED_MIX;
                outputs[0][s] = keep * l + STEREO_CROSSFEED_MIX * r;
                outputs[1][s] = keep * r + STEREO_CROSSFEED_MIX * l;
            }
        }

        if all_silent && self.is_settled() && max_abs_out < SILENT_STATE_FLOOR {
            for out_ch in outputs[..num_channels].iter_mut() {
                out_ch[..frames].fill(0.0);
            }
            return ProcessStatus::ClearAllOutputs;
        }

        ProcessStatus::OutputsModified
    }
}

impl AudioNodeProcessor for ExteriorWeatherBusProcessor {
    fn process(
        &mut self,
        proc_info: &ProcInfo,
        ProcBuffers { inputs, outputs }: ProcBuffers,
        events: &mut ProcEvents,
        _extra: &mut ProcExtra,
    ) -> ProcessStatus {
        for patch in events.drain_patches::<ExteriorWeatherBusNode>() {
            self.params.apply(patch);
        }
        self.process_inner(proc_info.in_silence_mask, inputs, outputs, proc_info.frames)
    }

    fn new_stream(&mut self, stream_info: &StreamInfo, _context: &mut ProcStreamCtx) {
        let sr = sanitize_sample_rate(stream_info.sample_rate.get() as f32);
        self.sample_rate = sr;
        self.coeffs = FixedWeatherFilterCoeffs::from_sample_rate(sr);
        self.smooth_alpha = one_pole_coeff(TAP_GAIN_SMOOTH_TAU_SECS, sr);
        for ch in &mut self.channels {
            ch.reset();
        }
    }
}

// ---------------------------------------------------------------------------
// Pure Acoustic Mapping Functions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct WeatherBusTapGains {
    pub g_direct: f32,
    pub g_van: f32,
    pub g_roof: f32,
    pub g_deep: f32,
}

/// Computes the 4 fixed-cutoff parallel tap gains for the current listener context.
pub(crate) fn compute_weather_bus_tap_gains(
    indoors: bool,
    in_truck: bool,
    floors_above: u8,
    interior_bfs_depth: f32,
    is_basement: bool,
    haunting_cleared: bool,
) -> WeatherBusTapGains {
    if in_truck {
        return WeatherBusTapGains {
            g_direct: 0.0,
            g_van: VAN_CABIN_TAP_GAIN,
            g_roof: 0.0,
            g_deep: 0.0,
        };
    }
    if !indoors {
        return WeatherBusTapGains {
            g_direct: 1.0,
            g_van: 0.0,
            g_roof: 0.0,
            g_deep: 0.0,
        };
    }

    let slab_atten = FLOOR_SLAB_ATTEN_8DB.powi(i32::from(floors_above));
    let mut g_roof = ROOF_TOP_FLOOR_TAP_GAIN * slab_atten;

    let floor_min = if is_basement {
        DEEP_WALL_FLOOR_BASEMENT
    } else {
        DEEP_WALL_FLOOR_GROUND
    };
    let clean_depth = if interior_bfs_depth.is_finite() {
        interior_bfs_depth.max(0.0)
    } else {
        0.0
    };
    let depth_atten = (-0.22 * clean_depth).exp();
    let mut g_deep = floor_min + (0.38 - floor_min) * depth_atten * slab_atten;

    if haunting_cleared {
        g_roof *= HAUNTING_CLEARED_LIFT_2_5DB;
        g_deep *= HAUNTING_CLEARED_LIFT_2_5DB;
    }

    WeatherBusTapGains {
        g_direct: 0.0,
        g_van: 0.0,
        g_roof,
        g_deep,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum WeatherStemKind {
    AmbientClean,
    WindSteady,
    WindGust,
    StormWindWet,
    RainGroundDropsMono,
    RainSteady,
    RainRunoffImpacts,
    RainHeavyYard,
    RainWindowGlass,
}

impl WeatherStemKind {
    pub(crate) const ALL: [Self; 9] = [
        Self::AmbientClean,
        Self::WindSteady,
        Self::WindGust,
        Self::StormWindWet,
        Self::RainGroundDropsMono,
        Self::RainSteady,
        Self::RainRunoffImpacts,
        Self::RainHeavyYard,
        Self::RainWindowGlass,
    ];

    pub(crate) fn asset_path(self) -> &'static str {
        match self {
            Self::AmbientClean => "sounds/ambient-clean.ogg",
            Self::WindSteady => "third_party_cc0/sounds/weather_wind_steady_loop.ogg",
            Self::WindGust => "third_party_cc0/sounds/weather_wind_gust_loop.ogg",
            Self::StormWindWet => "third_party_cc0/sounds/weather_storm_wind_wet_loop.ogg",
            Self::RainGroundDropsMono => {
                "third_party_cc0/sounds/weather_rain_ground_drops_mono_loop.ogg"
            }
            Self::RainSteady => "third_party_cc0/sounds/weather_rain_steady_loop.ogg",
            Self::RainRunoffImpacts => {
                "third_party_cc0/sounds/weather_rain_runoff_impacts_loop.ogg"
            }
            Self::RainHeavyYard => "third_party_cc0/sounds/weather_rain_heavy_yard_loop.ogg",
            Self::RainWindowGlass => "third_party_cc0/sounds/weather_rain_window_glass_loop.ogg",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct WeatherStemGains {
    pub ambient_clean: f32,
    pub wind_steady: f32,
    pub wind_gust: f32,
    pub storm_wind_wet: f32,
    pub rain_ground_drops_mono: f32,
    pub rain_steady: f32,
    pub rain_runoff_impacts: f32,
    pub rain_heavy_yard: f32,
    pub rain_window_glass: f32,
}

impl WeatherStemGains {
    pub(crate) fn get(self, kind: WeatherStemKind) -> f32 {
        match kind {
            WeatherStemKind::AmbientClean => self.ambient_clean,
            WeatherStemKind::WindSteady => self.wind_steady,
            WeatherStemKind::WindGust => self.wind_gust,
            WeatherStemKind::StormWindWet => self.storm_wind_wet,
            WeatherStemKind::RainGroundDropsMono => self.rain_ground_drops_mono,
            WeatherStemKind::RainSteady => self.rain_steady,
            WeatherStemKind::RainRunoffImpacts => self.rain_runoff_impacts,
            WeatherStemKind::RainHeavyYard => self.rain_heavy_yard,
            WeatherStemKind::RainWindowGlass => self.rain_window_glass,
        }
    }
}

/// Computes continuous stem gains adhering to Dublin Drizzle, Silent Light-Breeze,
/// snow attenuation, and `InTruck` glass patter rules.
pub(crate) fn compute_weather_stem_gains(
    weather: &WeatherState,
    in_truck: bool,
    master_ambient_mute_scale: f32,
) -> WeatherStemGains {
    let precip = weather.precip_rate.clamp(0.0, 1.0);
    let snow = weather.snow_fraction.clamp(0.0, 1.0);
    let liquid = (1.0 - snow).clamp(0.0, 1.0);
    let wetness = weather.surface_wetness.clamp(0.0, 1.0);
    let wind_base = weather.wind_base.clamp(0.0, 1.0);
    let gust = weather.live_gust_surge.clamp(0.0, 1.0);
    let wind_eff = weather.wind_effective();
    let duck = weather.thunder_bed_duck.clamp(0.0, 1.0);
    let scale = master_ambient_mute_scale.max(0.0) * duck;

    // 1. Ambient-clean (-6.5 dB base trim * 0.473), ducked smoothly by liquid rainfall:
    //    1.0 -> 0.30 across precip 0.20..0.65, down to 0.12 across 0.65..1.00.
    let duck_precip = precip * liquid;
    let ambient_duck = if duck_precip <= 0.20 {
        1.0
    } else if duck_precip <= 0.65 {
        1.0 - 0.70 * smoothstep(0.20, 0.65, duck_precip)
    } else {
        0.30 - 0.18 * smoothstep(0.65, 1.00, duck_precip)
    };
    let ambient_clean = AMBIENT_CLEAN_BASE_TRIM * ambient_duck * scale;

    // 2. Wind layers (light breeze < 0.35 is strictly silent 0.0).
    let (wind_steady, wind_gust) = if wind_eff < 0.35 {
        (0.0, 0.0)
    } else {
        let eff_gate = smoothstep(0.35, 0.52, wind_eff);
        let ws = eff_gate * (0.14 + 0.72 * smoothstep(0.25, 0.95, wind_base));
        let wg = eff_gate * smoothstep(0.05, 0.85, gust) * 0.85;
        (ws * scale, wg * scale)
    };

    let storm_wind_wet = if precip > 0.25 && wind_eff > 0.40 {
        smoothstep(0.25, 0.65, precip)
            * smoothstep(0.40, 0.75, wind_eff)
            * (1.0 - 0.55 * snow)
            * 0.75
            * scale
    } else {
        0.0
    };

    // 3. Liquid precipitation layers (* (1.0 - snow_fraction)).
    let drizzle_or_rain_drops = if precip < 0.12 {
        0.0
    } else if precip <= 0.20 {
        0.12 + 0.10 * ((precip - 0.12) / 0.08)
    } else {
        0.22 + 0.38 * smoothstep(0.20, 0.65, precip)
    };
    let post_rain_drip = if wetness > 0.15 {
        0.16 * smoothstep(0.15, 0.80, wetness)
    } else {
        0.0
    };
    let rain_ground_drops_mono = drizzle_or_rain_drops.max(post_rain_drip) * liquid * scale;

    let rain_steady_curve = if precip < 0.20 {
        0.0
    } else {
        smoothstep(0.20, 0.65, precip) * liquid
    };
    let rain_steady = rain_steady_curve * 0.85 * scale;
    let rain_runoff_impacts = rain_steady_curve * 0.42 * scale;

    let rain_heavy_yard = if precip < 0.65 {
        0.0
    } else {
        smoothstep(0.65, 1.00, precip) * 0.90 * liquid * scale
    };

    let rain_window_glass = if in_truck && precip >= 0.12 && liquid > 0.0 {
        WINDOW_GLASS_MINUS_14DB * smoothstep(0.12, 0.50, precip) * liquid * scale
    } else {
        0.0
    };

    WeatherStemGains {
        ambient_clean,
        wind_steady,
        wind_gust,
        storm_wind_wet,
        rain_ground_drops_mono,
        rain_steady,
        rain_runoff_impacts,
        rain_heavy_yard,
        rain_window_glass,
    }
}

/// Computes strictly linear post-`atan` `muffle_cutoff_cap_hz` for 3D azimuthal thunder.
pub(crate) fn compute_thunder_muffle_cap_hz(
    distance_km: f32,
    predictive: bool,
    indoors: bool,
    in_truck: bool,
    floors_above: u8,
    interior_bfs_depth: f32,
    is_basement: bool,
) -> f32 {
    let dist = if distance_km.is_finite() {
        distance_km.clamp(0.15, 6.0)
    } else {
        2.0
    };

    if in_truck {
        let t = ((dist - 0.3) / 3.0).clamp(0.0, 1.0);
        return (900.0 - 480.0 * t).clamp(420.0, 900.0);
    }

    if !indoors {
        if predictive || dist > 2.0 {
            let t = ((dist - 2.0) / 2.2).clamp(0.0, 1.0);
            return (950.0 - 410.0 * t).clamp(540.0, 950.0);
        }
        if dist < 0.8 {
            return 14_000.0;
        }
        let u = ((dist - 0.8) / 1.2).clamp(0.0, 1.0);
        return 14_000.0 * (950.0_f32 / 14_000.0_f32).powf(u);
    }

    // Indoors: top floor 650 Hz -> deep indoor / basement 200 Hz.
    if is_basement || floors_above >= 2 {
        return 200.0;
    }
    let clean_depth = if interior_bfs_depth.is_finite() {
        interior_bfs_depth.max(0.0)
    } else {
        0.0
    };
    let isolation = (f32::from(floors_above) * 0.55 + (clean_depth / 5.0) * 0.65).clamp(0.0, 1.0);
    let structural_cap = 650.0 - 450.0 * isolation;
    let dist_scale = if predictive || dist > 2.0 { 0.72 } else { 1.0 };
    (structural_cap * dist_scale).clamp(200.0, 650.0)
}

// ---------------------------------------------------------------------------
// Active Audio Listener & Binaural Spatial Helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub(crate) struct ResolvedAudioListener {
    pub pos: Position,
    pub dir: Direction,
    pub in_truck: bool,
    pub remote_gain: f32,
    pub remote_cap_hz: Option<f32>,
}

/// Resolves the active audio listener with precedence:
/// 1. `ActiveViewpoint` (`is_remote_feed()`, CCTV `Camera Feed`)
/// 2. `ActiveAudioMonitor` (`is_active()`, deployed `Recorder` `[Listen]`)
/// 3. Local `MainPlayer`
pub(crate) fn resolve_world_audio_listener(
    active_vp: Option<&ActiveViewpoint>,
    audio_monitor: Option<&ActiveAudioMonitor>,
    q_player: &Query<(&Position, &Direction, Has<InTruck>), With<MainPlayer>>,
) -> Option<ResolvedAudioListener> {
    if let Some(vp) = active_vp.filter(|v| v.is_remote_feed()) {
        let rf = if vp.rf_loss.is_finite() {
            vp.rf_loss.clamp(0.0, 1.0)
        } else {
            0.0
        };
        return Some(ResolvedAudioListener {
            pos: vp.position,
            dir: vp.direction,
            in_truck: false,
            remote_gain: 0.65 * (1.0 - 0.35 * rf),
            remote_cap_hz: Some(1800.0 - 650.0 * rf),
        });
    }
    if let Some(mon) = audio_monitor.filter(|m| m.is_active()) {
        let rf = if mon.rf_loss.is_finite() {
            mon.rf_loss.clamp(0.0, 1.0)
        } else {
            0.0
        };
        return Some(ResolvedAudioListener {
            pos: mon.position,
            dir: mon.direction,
            in_truck: false,
            remote_gain: 0.78 * (1.0 - 0.35 * rf),
            remote_cap_hz: Some(2200.0 - 750.0 * rf),
        });
    }
    let (pos, dir, in_truck) = q_player.single().ok()?;
    Some(ResolvedAudioListener {
        pos: *pos,
        dir: *dir,
        in_truck,
        remote_gain: 1.0,
        remote_cap_hz: None,
    })
}

#[derive(Debug, Clone, Copy)]
struct BinauralSpatialParams {
    offset: bevy_seedling::firewheel::vector::Vec3,
    direction: Vec3,
    muffle_cutoff_hz: f32,
    panning_threshold: f32,
}

fn compute_binaural_spatial_params(
    listener_pos: &Position,
    listener_dir: &Direction,
    source_pos: &Position,
    is_mono: bool,
    muffle_cap_hz: Option<f32>,
) -> BinauralSpatialParams {
    let aim = Vec2::new(listener_dir.dx, listener_dir.dy);
    let fwd = aim.normalize_or_zero();
    let fwd = if fwd == Vec2::ZERO { Vec2::Y } else { fwd };
    let right = Vec2::new(fwd.y, -fwd.x);

    let dist = listener_pos.distance_zf(source_pos, 12.5);
    let delta = source_pos.delta(*listener_pos);

    let damp_lr = (dist / 2.0).clamp(0.0, 1.0);
    let damp_fb = (dist / 0.25).clamp(0.0, 1.0);

    let local_x = (delta.dx * right.x + delta.dy * right.y) * damp_lr;
    let local_y = (delta.dx * fwd.x + delta.dy * fwd.y) * damp_fb;
    let local_z = delta.dz * 12.5 * damp_lr + 0.5;

    let length_2 = (local_x * local_x + local_y * local_y + local_z * local_z).max(1e-7);
    let length = length_2.sqrt();
    let far_enough = (length_2 / 4.0).tanh();
    let direction = Vec3::new(
        (local_x / length * far_enough).powi(3),
        local_y / length,
        local_z / length,
    )
    .normalize_or_zero();

    let dist_ratio = (dist / 100.0).clamp(0.0, 1.0);
    let base_muffle_hz = (9.9034_f32 - (5.9914_f32 * dist_ratio)).exp();
    let inv_behind = if direction.y < 0.0 {
        let behind = -direction.y;
        (behind * behind) / 800.0
    } else {
        0.0
    };
    let inv_floor = if delta.dz.abs() > 0.8 {
        let z_factor = ((delta.dz.abs() - 0.8) / 0.7).clamp(0.0, 1.0);
        z_factor / 400.0
    } else {
        0.0
    };

    let spatial_muffle =
        (1.0 / ((1.0 / base_muffle_hz) + inv_behind + inv_floor)).clamp(20.0, 20_480.0);
    let muffle_cutoff_hz = match muffle_cap_hz {
        Some(cap) => spatial_muffle.min(cap).clamp(20.0, 20_480.0),
        None => spatial_muffle,
    };

    let offset = if is_mono {
        bevy_seedling::firewheel::vector::Vec3::new(0.0, 0.0, 0.0)
    } else {
        bevy_seedling::firewheel::vector::Vec3::new(local_x, local_y, local_z)
    };

    BinauralSpatialParams {
        offset,
        direction,
        muffle_cutoff_hz,
        panning_threshold: 0.3 * far_enough,
    }
}

#[inline]
pub(crate) fn is_basement_tile(
    board_topology: Option<&BoardTopology>,
    bpos: &BoardPosition,
) -> bool {
    if bpos.z < 0 {
        return true;
    }
    board_topology
        .and_then(|bt| bt.z_floor_map.get(&(bpos.z as usize)).copied())
        .is_some_and(|tiled_floor| tiled_floor < 0)
}

#[inline]
pub(crate) fn is_exterior_door_position(
    bpos: &BoardPosition,
    room_topology: &RoomTopology,
) -> bool {
    let self_in = room_topology.room_tiles.contains_key(bpos);
    let mut any_in = self_in;
    let mut any_out = !self_in;
    for (dx, dy) in [(-1_i64, 0), (1, 0), (0, -1), (0, 1)] {
        let nb = BoardPosition {
            x: bpos.x + dx,
            y: bpos.y + dy,
            z: bpos.z,
        };
        if room_topology.room_tiles.contains_key(&nb) {
            any_in = true;
        } else {
            any_out = true;
        }
    }
    any_in && any_out
}

// ---------------------------------------------------------------------------
// ECS Components, Resources, and Pooled Aperture Selection
// ---------------------------------------------------------------------------

#[derive(Component, Debug, Clone, Copy)]
struct ExteriorWeatherStem {
    kind: WeatherStemKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApertureStemKind {
    RainSteady,
    RainGroundDropsMono,
    WindGust,
    RainWindowGlass,
}

impl ApertureStemKind {
    const ALL: [Self; 4] = [
        Self::RainSteady,
        Self::RainGroundDropsMono,
        Self::WindGust,
        Self::RainWindowGlass,
    ];

    fn asset_path(self) -> &'static str {
        match self {
            Self::RainSteady => WeatherStemKind::RainSteady.asset_path(),
            Self::RainGroundDropsMono => WeatherStemKind::RainGroundDropsMono.asset_path(),
            Self::WindGust => WeatherStemKind::WindGust.asset_path(),
            Self::RainWindowGlass => WeatherStemKind::RainWindowGlass.asset_path(),
        }
    }
}

#[derive(Component, Debug, Clone, Copy)]
struct WeatherApertureEmitter {
    slot: usize,
    stem: ApertureStemKind,
}

#[derive(Component, Debug)]
struct WeatherThunderAudio;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApertureKind {
    OpenExteriorDoor,
    ClosedExteriorWindow,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SelectedAperture {
    pub kind: ApertureKind,
    pub position: Position,
    pub weight: f32,
}

/// Ranks and returns up to 2 highest-weight nearby exterior apertures relative to `listener_pos`.
pub(crate) fn select_top_exterior_apertures(
    listener_pos: &Position,
    open_doors: &[Position],
    closed_windows: &[Position],
) -> [Option<SelectedAperture>; NUM_APERTURE_SLOTS] {
    let mut best: [Option<SelectedAperture>; NUM_APERTURE_SLOTS] = [None, None];

    let mut consider = |kind: ApertureKind, pos: Position| {
        let dist = listener_pos.distance_zf(&pos, 6.0);
        if !dist.is_finite() || dist > MAX_APERTURE_DISTANCE {
            return;
        }
        let kind_bias = match kind {
            ApertureKind::OpenExteriorDoor => 1.6,
            ApertureKind::ClosedExteriorWindow => 1.0,
        };
        let weight = kind_bias / (1.0 + dist);
        let cand = SelectedAperture {
            kind,
            position: pos,
            weight,
        };
        if best[0].is_none_or(|b0| weight > b0.weight) {
            best[1] = best[0];
            best[0] = Some(cand);
        } else if best[1].is_none_or(|b1| weight > b1.weight) {
            best[1] = Some(cand);
        }
    };

    for &pos in open_doors {
        consider(ApertureKind::OpenExteriorDoor, pos);
    }
    for &pos in closed_windows {
        consider(ApertureKind::ClosedExteriorWindow, pos);
    }

    best
}

#[derive(Resource, Debug, Default)]
struct WeatherAudioState {
    stems_spawned: bool,
    portals_spawned: bool,
    apertures_cached: bool,
    cached_exterior_doors: Vec<(Entity, Position)>,
    cached_exterior_windows: Vec<Position>,
    prev_slot_kinds: [Option<ApertureKind>; NUM_APERTURE_SLOTS],
    thunder_toggle: usize,
}

impl WeatherAudioState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn populate_apertures(
        &mut self,
        room_topology: &RoomTopology,
        q_behavior: &Query<(Entity, &Behavior, &Position)>,
    ) {
        self.cached_exterior_doors.clear();
        self.cached_exterior_windows.clear();
        for (entity, b, pos) in q_behavior.iter() {
            if b.p.is_door && is_exterior_door_position(&pos.to_board_position(), room_topology) {
                self.cached_exterior_doors.push((entity, *pos));
            }
            if b.p.mundane_thermal_kind == MundaneThermalKind::ExteriorDraftWindow {
                self.cached_exterior_windows.push(*pos);
            }
        }
        self.apertures_cached = true;
    }
}

fn create_weather_audio_pools(mut commands: Commands) {
    commands
        .spawn((ExteriorWeatherBusNode::default(), ExteriorWeatherBus))
        .connect(MainBus);

    commands
        .spawn((
            SamplerPool(ExteriorWeatherPool),
            PoolSize(10..=16),
            sample_effects![VolumeNode {
                volume: Volume::Decibels(-120.0),
                ..default()
            }],
        ))
        .connect(ExteriorWeatherBus);

    commands
        .spawn((
            SamplerPool(WeatherPortalPool),
            PoolSize(8..=16),
            sample_effects![
                VolumeNode {
                    volume: Volume::Decibels(-120.0),
                    ..default()
                },
                SpatialBasicNode::default(),
                (
                    ItdNode::default(),
                    ItdConfig {
                        inter_ear_distance: 0.11,
                        ..default()
                    }
                ),
            ],
        ))
        .connect(MainBus);

    commands
        .spawn((
            SamplerPool(WeatherThunderPool),
            PoolSize(4..=8),
            sample_effects![
                VolumeNode::default(),
                SpatialBasicNode::default(),
                (
                    ItdNode::default(),
                    ItdConfig {
                        inter_ear_distance: 0.11,
                        ..default()
                    }
                ),
            ],
        ))
        .connect(SoundEffectsBus);
}

fn populate_weather_aperture_cache(
    mut state: ResMut<WeatherAudioState>,
    room_topology: Res<RoomTopology>,
    q_behavior: Query<(Entity, &Behavior, &Position)>,
) {
    state.populate_apertures(&room_topology, &q_behavior);
}

/// Deterministic distinct playback start offset (in seconds, `< 30 s` so well within
/// the shortest 37 s weather stem loop) for bus (`group = 0`) and portal slots (`1, 2`),
/// preventing phase-locked comb filtering across shared stems.
pub(crate) fn stem_start_offset_secs(channel_group: usize, stem_index: usize) -> f64 {
    match channel_group {
        0 => (stem_index as f64) * 0.73,
        1 => 11.3 + (stem_index as f64) * 1.73,
        _ => 23.7 + ((channel_group - 2) as f64) * 5.3 + (stem_index as f64) * 1.91,
    }
}

fn ensure_weather_audio_entities(
    commands: &mut Commands,
    asset_server: &AssetServer,
    state: &mut WeatherAudioState,
) {
    if !state.stems_spawned {
        for (idx, kind) in WeatherStemKind::ALL.iter().copied().enumerate() {
            let start_offset = stem_start_offset_secs(0, idx);
            commands.spawn((
                SamplePlayer::new(asset_server.load(kind.asset_path())).looping(),
                PlaybackSettings::default().with_play_from(PlayFrom::Seconds(start_offset)),
                sample_effects![VolumeNode {
                    volume: Volume::Linear(0.0),
                    smooth_seconds: 0.05,
                    ..default()
                }],
                ExteriorWeatherStem { kind },
                ExteriorWeatherPool,
            ));
        }
        state.stems_spawned = true;
    }

    if !state.portals_spawned {
        for slot in 0..NUM_APERTURE_SLOTS {
            for (idx, stem) in ApertureStemKind::ALL.iter().copied().enumerate() {
                let start_offset = stem_start_offset_secs(slot + 1, idx);
                commands.spawn((
                    SamplePlayer::new(asset_server.load(stem.asset_path())).looping(),
                    PlaybackSettings::default().with_play_from(PlayFrom::Seconds(start_offset)),
                    sample_effects![
                        VolumeNode {
                            volume: Volume::Linear(0.0),
                            smooth_seconds: 0.02,
                            ..default()
                        },
                        SpatialBasicNode::default(),
                        (
                            ItdNode::default(),
                            ItdConfig {
                                inter_ear_distance: 0.11,
                                ..default()
                            }
                        ),
                    ],
                    WeatherApertureEmitter { slot, stem },
                    WeatherPortalPool,
                ));
            }
        }
        state.portals_spawned = true;
    }
}

#[derive(SystemParam)]
struct WeatherListenerContext<'w, 's> {
    weather: Option<Res<'w, WeatherState>>,
    exposure: Option<Res<'w, TileWeatherExposure>>,
    board_topology: Option<Res<'w, BoardTopology>>,
    room_topology: Res<'w, RoomTopology>,
    haunting_cleared: Option<Res<'w, HauntingClearedState>>,
    ambient_mute: Option<Res<'w, AmbientMuteController>>,
    audio_settings: Res<'w, Persistent<AudioSettings>>,
    active_vp: Option<Res<'w, ActiveViewpoint>>,
    audio_monitor: Option<Res<'w, ActiveAudioMonitor>>,
    q_player:
        Query<'w, 's, (&'static Position, &'static Direction, Has<InTruck>), With<MainPlayer>>,
}

#[derive(SystemParam)]
struct WeatherAudioQueries<'w, 's> {
    q_behavior: Query<'w, 's, (Entity, &'static Behavior, &'static Position)>,
    q_bus: Query<'w, 's, &'static mut ExteriorWeatherBusNode>,
    q_stems: Query<'w, 's, (&'static ExteriorWeatherStem, &'static SampleEffects)>,
    q_portals: Query<'w, 's, (&'static WeatherApertureEmitter, &'static SampleEffects)>,
    q_volume: Query<'w, 's, &'static mut VolumeNode>,
    q_basic: Query<'w, 's, &'static mut SpatialBasicNode>,
    q_itd: Query<'w, 's, &'static mut ItdNode>,
}

fn update_weather_bus_and_portals(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut state: ResMut<WeatherAudioState>,
    ctx: WeatherListenerContext,
    mut aq: WeatherAudioQueries,
    debug_meters: Option<ResMut<crate::debug_mixer_hud::WeatherAudioDebugMeters>>,
) {
    ensure_weather_audio_entities(&mut commands, &asset_server, &mut state);

    if !state.apertures_cached && !ctx.room_topology.room_tiles.is_empty() {
        state.populate_apertures(&ctx.room_topology, &aq.q_behavior);
    }

    let Some(listener) = resolve_world_audio_listener(
        ctx.active_vp.as_deref(),
        ctx.audio_monitor.as_deref(),
        &ctx.q_player,
    ) else {
        return;
    };

    let bpos = listener.pos.to_board_position();
    let indoors = ctx.room_topology.room_tiles.contains_key(&bpos);
    let floors_above = ctx.exposure.as_deref().map_or(0, |ex| {
        ex.floors_above_at(bpos.x as i32, bpos.y as i32, bpos.z as i32)
    });
    let interior_depth = ctx.exposure.as_deref().map_or(0.0, |ex| {
        ex.interior_depth_at(bpos.x as i32, bpos.y as i32, bpos.z as i32)
    });
    let is_basement = is_basement_tile(ctx.board_topology.as_deref(), &bpos);
    let cleared = ctx.haunting_cleared.as_deref().is_some_and(|h| h.cleared);

    let tap_gains = compute_weather_bus_tap_gains(
        indoors,
        listener.in_truck,
        floors_above,
        interior_depth,
        is_basement,
        cleared,
    );

    for mut bus in aq.q_bus.iter_mut() {
        bus.g_direct = tap_gains.g_direct;
        bus.g_van = tap_gains.g_van;
        bus.g_roof = tap_gains.g_roof;
        bus.g_deep = tap_gains.g_deep;
    }

    let mute_mult = ctx
        .ambient_mute
        .as_deref()
        .map_or(1.0, AmbientMuteController::current_multiplier);
    let master_ambient_scale = ctx.audio_settings.volume_ambient.as_f32()
        * ctx.audio_settings.volume_master.as_f32()
        * listener.remote_gain
        * mute_mult;

    let default_weather;
    let weather_ref = match ctx.weather.as_deref() {
        Some(w) => w,
        None => {
            default_weather = WeatherState::default();
            &default_weather
        }
    };

    let stem_gains =
        compute_weather_stem_gains(weather_ref, listener.in_truck, master_ambient_scale);

    for (stem, effects) in aq.q_stems.iter() {
        if let Ok(mut vol) = aq.q_volume.get_effect_mut(effects) {
            vol.volume = Volume::Linear(stem_gains.get(stem.kind).clamp(0.0, 4.0));
        }
    }

    let mut portal_door_peak = 0.0_f32;
    let mut portal_window_peak = 0.0_f32;

    // 2 Pooled 3D Binaural Exterior Apertures
    let mut open_doors = Vec::with_capacity(state.cached_exterior_doors.len());
    for &(entity, pos) in &state.cached_exterior_doors {
        if aq
            .q_behavior
            .get(entity)
            .is_ok_and(|(_, b, _)| b.state() == TileState::Open)
        {
            open_doors.push(pos);
        }
    }

    let selected = if indoors && !listener.in_truck {
        select_top_exterior_apertures(&listener.pos, &open_doors, &state.cached_exterior_windows)
    } else {
        [None, None]
    };

    let is_mono = ctx.audio_settings.sound_output == SoundOutput::Mono;
    let liquid_rain = (1.0 - weather_ref.snow_fraction.clamp(0.0, 1.0))
        * smoothstep(0.12, 0.55, weather_ref.precip_rate.clamp(0.0, 1.0));
    let raw_stem_gains = compute_weather_stem_gains(weather_ref, false, 1.0);

    let mut slot_dropped_door = [false; NUM_APERTURE_SLOTS];
    for (slot_idx, slot_opt) in selected.iter().enumerate() {
        let prev_kind = state.prev_slot_kinds[slot_idx];
        let new_kind = slot_opt.map(|s| s.kind);
        state.prev_slot_kinds[slot_idx] = new_kind;
        slot_dropped_door[slot_idx] =
            prev_kind == Some(ApertureKind::OpenExteriorDoor) && new_kind != prev_kind;
    }

    for (emitter, effects) in aq.q_portals.iter() {
        let Some(slot_info) = selected.get(emitter.slot).and_then(|s| *s) else {
            if let Ok(mut vol) = aq.q_volume.get_effect_mut(effects) {
                vol.smooth_seconds = 0.002;
                vol.volume = Volume::Linear(0.0);
            }
            continue;
        };

        let (base_cap_hz, portal_weight) = match slot_info.kind {
            ApertureKind::OpenExteriorDoor => (OPEN_DOOR_PORTAL_LPF_HZ, 0.85),
            ApertureKind::ClosedExteriorWindow => (CLOSED_WINDOW_PORTAL_LPF_HZ, 0.55),
        };
        let eff_cap_hz = match listener.remote_cap_hz {
            Some(rcap) => Some(base_cap_hz.min(rcap)),
            None => Some(base_cap_hz),
        };
        let spatial = compute_binaural_spatial_params(
            &listener.pos,
            &listener.dir,
            &slot_info.position,
            is_mono,
            eff_cap_hz,
        );

        let stem_gain = match emitter.stem {
            ApertureStemKind::RainSteady => {
                (raw_stem_gains.rain_steady + 0.5 * raw_stem_gains.rain_heavy_yard).min(1.0)
            }
            ApertureStemKind::RainGroundDropsMono => raw_stem_gains.rain_ground_drops_mono,
            ApertureStemKind::WindGust => {
                (raw_stem_gains.wind_gust + 0.45 * raw_stem_gains.wind_steady).min(1.0)
            }
            ApertureStemKind::RainWindowGlass => match slot_info.kind {
                ApertureKind::ClosedExteriorWindow => WINDOW_GLASS_MINUS_14DB * liquid_rain,
                ApertureKind::OpenExteriorDoor => 0.0,
            },
        };
        let target_vol = (stem_gain * portal_weight * master_ambient_scale).clamp(0.0, 2.0);
        match slot_info.kind {
            ApertureKind::OpenExteriorDoor => portal_door_peak = portal_door_peak.max(target_vol),
            ApertureKind::ClosedExteriorWindow => {
                portal_window_peak = portal_window_peak.max(target_vol)
            }
        }
        let instant_drop = slot_dropped_door[emitter.slot] || target_vol <= 1e-4;

        if let Ok(mut vol) = aq.q_volume.get_effect_mut(effects) {
            vol.smooth_seconds = if instant_drop { 0.002 } else { 0.025 };
            vol.volume = Volume::Linear(target_vol);
        }
        if let Ok(mut basic) = aq.q_basic.get_effect_mut(effects) {
            basic.offset = spatial.offset;
            basic.muffle_cutoff_hz = spatial.muffle_cutoff_hz;
            basic.panning_threshold = spatial.panning_threshold;
            basic.smooth_seconds = if instant_drop { 0.002 } else { 0.02 };
        }
        if let Ok(mut itd) = aq.q_itd.get_effect_mut(effects) {
            itd.direction = spatial.direction;
        }
    }

    if let Some(mut meters) = debug_meters {
        meters.ambient_clean = stem_gains.ambient_clean;
        meters.wind_steady = stem_gains.wind_steady;
        meters.wind_gust = stem_gains.wind_gust;
        meters.storm_wind_wet = stem_gains.storm_wind_wet;
        meters.rain_drops_mono = stem_gains.rain_ground_drops_mono;
        meters.rain_steady = stem_gains.rain_steady;
        meters.rain_runoff = stem_gains.rain_runoff_impacts;
        meters.rain_heavy_yard = stem_gains.rain_heavy_yard;
        meters.rain_window_glass = stem_gains.rain_window_glass;
        meters.tap_direct = tap_gains.g_direct;
        meters.tap_van_cabin = tap_gains.g_van;
        meters.tap_mid_roof = tap_gains.g_roof;
        meters.tap_deep_wall = tap_gains.g_deep;
        meters.portal_open_door = portal_door_peak;
        meters.portal_window = portal_window_peak;
    }
}

#[allow(clippy::too_many_arguments)]
fn consume_weather_thunder(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut thunder_events: MessageReader<WeatherThunderArrival>,
    mut state: ResMut<WeatherAudioState>,
    exposure: Option<Res<TileWeatherExposure>>,
    board_topology: Option<Res<BoardTopology>>,
    room_topology: Res<RoomTopology>,
    mut acoustic_tracker: Option<ResMut<RoomAcousticTracker>>,
    audio_settings: Res<Persistent<AudioSettings>>,
    time: Res<Time>,
    active_vp: Option<Res<ActiveViewpoint>>,
    audio_monitor: Option<Res<ActiveAudioMonitor>>,
    q_player: Query<(&Position, &Direction, Has<InTruck>), With<MainPlayer>>,
) {
    let Some(listener) =
        resolve_world_audio_listener(active_vp.as_deref(), audio_monitor.as_deref(), &q_player)
    else {
        // Drain unread messages if listener is not yet ready so they don't pile up.
        for _ in thunder_events.read() {}
        return;
    };

    let bpos = listener.pos.to_board_position();
    let indoors = room_topology.room_tiles.contains_key(&bpos);
    let floors_above = exposure.as_deref().map_or(0, |ex| {
        ex.floors_above_at(bpos.x as i32, bpos.y as i32, bpos.z as i32)
    });
    let interior_depth = exposure.as_deref().map_or(0.0, |ex| {
        ex.interior_depth_at(bpos.x as i32, bpos.y as i32, bpos.z as i32)
    });
    let is_basement = is_basement_tile(board_topology.as_deref(), &bpos);
    let is_mono = audio_settings.sound_output == SoundOutput::Mono;
    let now = time.elapsed_secs();
    let cur_frame = (now * 60.0) as u32;

    for arrival in thunder_events.read() {
        let sound_file = THUNDER_SOUNDS[state.thunder_toggle % THUNDER_SOUNDS.len()];
        state.thunder_toggle = state.thunder_toggle.wrapping_add(1);

        let dir_x = arrival.azimuth_rad.cos();
        let dir_y = arrival.azimuth_rad.sin();
        let thunder_pos = Position {
            x: listener.pos.x + dir_x * THUNDER_SPAWN_RADIUS,
            y: listener.pos.y + dir_y * THUNDER_SPAWN_RADIUS,
            z: listener.pos.z,
            visual_priority: 0.0,
        };

        let structural_cap_hz = compute_thunder_muffle_cap_hz(
            arrival.distance_km,
            arrival.predictive,
            indoors,
            listener.in_truck,
            floors_above,
            interior_depth,
            is_basement,
        );
        let eff_cap_hz = match listener.remote_cap_hz {
            Some(rcap) => structural_cap_hz.min(rcap),
            None => structural_cap_hz,
        };

        let dist_gain = if arrival.predictive {
            0.38
        } else {
            (1.0 / (1.0 + 0.45 * arrival.distance_km.max(0.15))).clamp(0.22, 1.0)
        };
        let base_vol = dist_gain
            * audio_settings.volume_effects.as_f32()
            * audio_settings.volume_master.as_f32()
            * listener.remote_gain;
        let dry_vol = base_vol.clamp(0.0, 1.0);
        // Close strikes stay crisp & dry-dominant; distant/predictive strikes swell the tail.
        let rev_ratio = if arrival.predictive {
            0.85
        } else {
            let t = ((arrival.distance_km.clamp(0.15, 3.0) - 0.15) / 2.85).clamp(0.0, 1.0);
            0.45 + 0.40 * t
        };
        let rev_vol = (base_vol * rev_ratio).clamp(0.0, 1.0);

        let spatial = compute_binaural_spatial_params(
            &listener.pos,
            &listener.dir,
            &thunder_pos,
            is_mono,
            Some(eff_cap_hz),
        );

        // Distance attenuation is already baked into `dist_gain` above; disable
        // `SpatialBasicNode` inverse-distance falloff at `THUNDER_SPAWN_RADIUS` (18 tiles)
        // so dry thunder isn't double-attenuated by -11.1 dB.
        let no_spatial_dist_atten = DistanceAttenuation {
            distance_gain_factor: 0.0,
            ..default()
        };

        commands.spawn((
            WeatherThunderAudio,
            SpatialAudioInstance {
                sound_file: sound_file.to_string(),
                is_reverb: false,
                initial_volume: dry_vol,
                spawn_time: now,
                spawn_frame: cur_frame,
                position: Some(thunder_pos),
                muffle_cutoff_cap_hz: Some(eff_cap_hz),
            },
            SpatialAudioDelayedDespawn::new(THUNDER_DESPAWN_SECS),
            SamplePlayer::new(asset_server.load(sound_file)),
            sample_effects![
                VolumeNode {
                    volume: Volume::Linear(dry_vol),
                    smooth_seconds: 0.001,
                    ..default()
                },
                SpatialBasicNode {
                    offset: spatial.offset,
                    muffle_cutoff_hz: spatial.muffle_cutoff_hz,
                    distance_attenuation: no_spatial_dist_atten,
                    smooth_seconds: 0.001,
                    downmix: false,
                    panning_threshold: spatial.panning_threshold,
                    ..default()
                },
                (
                    ItdNode {
                        direction: spatial.direction,
                    },
                    ItdConfig {
                        inter_ear_distance: 0.11,
                        ..default()
                    }
                ),
            ],
            WeatherThunderPool,
        ));

        if rev_vol > 0.001 {
            let reverb_file = sound_file.replace("sounds/", "reverbs/");
            commands.spawn((
                WeatherThunderAudio,
                SpatialAudioInstance {
                    sound_file: reverb_file.clone(),
                    is_reverb: true,
                    initial_volume: rev_vol,
                    spawn_time: now,
                    spawn_frame: cur_frame,
                    position: Some(thunder_pos),
                    muffle_cutoff_cap_hz: Some(eff_cap_hz),
                },
                SpatialAudioDelayedDespawn::new(THUNDER_DESPAWN_SECS),
                SamplePlayer::new(asset_server.load(reverb_file)),
                sample_effects![
                    VolumeNode {
                        volume: Volume::Linear(rev_vol),
                        smooth_seconds: 0.001,
                        ..default()
                    },
                    SpatialBasicNode {
                        offset: spatial.offset,
                        muffle_cutoff_hz: spatial.muffle_cutoff_hz,
                        distance_attenuation: no_spatial_dist_atten,
                        smooth_seconds: 0.001,
                        downmix: false,
                        panning_threshold: spatial.panning_threshold,
                        ..default()
                    },
                    (
                        ItdNode {
                            direction: spatial.direction,
                        },
                        ItdConfig {
                            inter_ear_distance: 0.11,
                            ..default()
                        }
                    ),
                ],
                WeatherThunderPool,
            ));
        }

        // Inject RoomAcousticTracker::push_impulse on exterior-window rooms so Spec 20
        // Recorder VU & CCTV MIC react to nearby thunder.
        if let (Some(tracker), Some(ex)) = (acoustic_tracker.as_deref_mut(), exposure.as_deref()) {
            let prox = if arrival.predictive {
                0.22
            } else {
                (1.0 - arrival.distance_km / 2.8).clamp(0.0, 1.0)
            };
            if prox > 0.05 {
                let strike_dir = Vec2::new(dir_x, dir_y);
                inject_thunder_window_room_impulses(
                    tracker,
                    &ex.exterior_windows,
                    &room_topology,
                    strike_dir,
                    prox,
                );
            }
        }
    }
}

pub(crate) fn inject_thunder_window_room_impulses(
    tracker: &mut RoomAcousticTracker,
    exterior_windows: &[(BoardPosition, Vec2)],
    room_topology: &RoomTopology,
    strike_dir: Vec2,
    proximity: f32,
) {
    let mut emitted_rooms: Vec<&str> = Vec::with_capacity(16);
    for (wpos, outward_normal) in exterior_windows {
        let room_name = room_topology
            .room_tiles
            .get(wpos)
            .map(String::as_str)
            .or_else(|| {
                [(-1_i64, 0), (1, 0), (0, -1), (0, 1)]
                    .into_iter()
                    .find_map(|(dx, dy)| {
                        room_topology
                            .room_tiles
                            .get(&BoardPosition {
                                x: wpos.x + dx,
                                y: wpos.y + dy,
                                z: wpos.z,
                            })
                            .map(String::as_str)
                    })
            });
        if let Some(name) = room_name {
            if emitted_rooms.contains(&name) {
                continue;
            }
            if emitted_rooms.len() >= 16 {
                break;
            }
            emitted_rooms.push(name);
        }
        let facing = (outward_normal.dot(strike_dir) * 0.25 + 0.85).clamp(0.60, 1.10);
        let boost = (54.0 * proximity * facing).clamp(1.0, 62.0);
        tracker.push_impulse(
            Position::new_i64(wpos.x, wpos.y, wpos.z),
            boost,
            AcousticTag::Impact,
            0.65,
        );
    }
}

fn cleanup_weather_audio(
    mut commands: Commands,
    mut state: ResMut<WeatherAudioState>,
    q_stems: Query<(Entity, Option<&SampleEffects>), With<ExteriorWeatherStem>>,
    q_portals: Query<(Entity, Option<&SampleEffects>), With<WeatherApertureEmitter>>,
    q_thunder: Query<(Entity, Option<&SampleEffects>), With<WeatherThunderAudio>>,
    mut q_volume: Query<&mut VolumeNode>,
) {
    for (entity, effects) in q_stems
        .iter()
        .chain(q_portals.iter())
        .chain(q_thunder.iter())
    {
        if let Some(fx) = effects
            && let Ok(mut vol) = q_volume.get_effect_mut(fx)
        {
            vol.volume = Volume::Decibels(-120.0);
        }
        commands.entity(entity).despawn();
    }
    state.reset();
}

pub(crate) fn app_setup(app: &mut App) {
    app.register_node::<ExteriorWeatherBusNode>()
        .init_resource::<WeatherAudioState>()
        .add_systems(Startup, create_weather_audio_pools)
        .add_systems(OnExit(UIContextState::InGame), cleanup_weather_audio)
        .add_systems(OnEnter(SimulationState::TearingDown), cleanup_weather_audio)
        .add_systems(
            Update,
            populate_weather_aperture_cache
                .run_if(on_message::<LevelReadyEvent>)
                .run_if(resource_exists::<LocalPlayerRole>),
        )
        .add_systems(
            Update,
            (update_weather_bus_and_portals, consume_weather_thunder)
                .run_if(in_state(UIContextState::InGame))
                .run_if(in_state(SimulationState::Ready))
                .run_if(resource_exists::<LocalPlayerRole>),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        let sum_sq: f32 = samples.iter().map(|&x| x * x).sum();
        (sum_sq / samples.len().max(1) as f32).sqrt()
    }

    fn process_bus_sine(
        gains: WeatherBusTapGains,
        freq_hz: f32,
        amp: f32,
        sample_rate: f32,
        frames: usize,
    ) -> Vec<f32> {
        let input: Vec<f32> = (0..frames)
            .map(|i| amp * (2.0 * PI * freq_hz * (i as f32) / sample_rate).sin())
            .collect();
        let mut proc = ExteriorWeatherBusProcessor::new(
            ExteriorWeatherBusNode {
                g_direct: gains.g_direct,
                g_van: gains.g_van,
                g_roof: gains.g_roof,
                g_deep: gains.g_deep,
            },
            sample_rate,
        );
        let mut out_l = vec![0.0_f32; frames];
        let mut out_r = vec![0.0_f32; frames];
        let in_slices = [input.as_slice(), input.as_slice()];
        let mut out_slices = [out_l.as_mut_slice(), out_r.as_mut_slice()];
        proc.process_frames(&in_slices, &mut out_slices, frames);
        out_l
    }

    #[test]
    fn bus_biquads_stay_finite_and_stable_across_sample_rates_and_tap_switches() {
        for sr in [44_100.0_f32, 48_000.0_f32, 96_000.0_f32] {
            let mut proc = ExteriorWeatherBusProcessor::new(ExteriorWeatherBusNode::default(), sr);
            let mut in_l = vec![0.0_f32; 512];
            let mut in_r = vec![0.0_f32; 512];
            let mut out_l = vec![0.0_f32; 512];
            let mut out_r = vec![0.0_f32; 512];

            for block in 0..40 {
                let gains = match block % 4 {
                    0 => WeatherBusTapGains {
                        g_direct: 1.0,
                        g_van: 0.0,
                        g_roof: 0.0,
                        g_deep: 0.0,
                    },
                    1 => WeatherBusTapGains {
                        g_direct: 0.0,
                        g_van: 0.56,
                        g_roof: 0.0,
                        g_deep: 0.0,
                    },
                    2 => WeatherBusTapGains {
                        g_direct: 0.0,
                        g_van: 0.0,
                        g_roof: 0.52,
                        g_deep: 0.28,
                    },
                    _ => WeatherBusTapGains {
                        g_direct: 0.0,
                        g_van: 0.0,
                        g_roof: 0.08,
                        g_deep: 0.14,
                    },
                };
                proc.set_tap_gains(gains);
                for i in 0..512 {
                    if block == 5 && i == 10 {
                        in_l[i] = f32::NAN;
                        in_r[i] = f32::INFINITY;
                    } else {
                        let t = (block * 512 + i) as f32 / sr;
                        let sig = 0.6 * (2.0 * PI * 320.0 * t).sin()
                            + 0.4 * (2.0 * PI * 2400.0 * t).sin();
                        in_l[i] = sig;
                        in_r[i] = sig;
                    }
                }
                let status = proc.process_frames(
                    &[in_l.as_slice(), in_r.as_slice()],
                    &mut [out_l.as_mut_slice(), out_r.as_mut_slice()],
                    512,
                );
                assert!(matches!(status, ProcessStatus::OutputsModified));
                for (&yl, &yr) in out_l.iter().zip(out_r.iter()) {
                    assert!(
                        yl.is_finite() && yr.is_finite(),
                        "non-finite output at sr={sr}"
                    );
                    assert!(yl.abs() <= BUS_OUTPUT_CLAMP && yr.abs() <= BUS_OUTPUT_CLAMP);
                }
            }
        }
    }

    #[test]
    fn bus_silence_mask_passthrough_clears_outputs_when_silent() {
        let mut proc = ExteriorWeatherBusProcessor::new(
            ExteriorWeatherBusNode {
                g_direct: 0.0,
                g_van: 0.56,
                g_roof: 0.52,
                g_deep: 0.22,
            },
            48_000.0,
        );
        let in_l = [123.0_f32; 256];
        let in_r = [f32::NAN; 256];
        let mut out_l = [0.75_f32; 256];
        let mut out_r = [-0.75_f32; 256];

        let mut silent_mask = SilenceMask::NONE_SILENT;
        silent_mask.set_channel(0, true);
        silent_mask.set_channel(1, true);

        let status = proc.process_inner(
            silent_mask,
            &[&in_l, &in_r],
            &mut [&mut out_l, &mut out_r],
            256,
        );
        assert!(matches!(status, ProcessStatus::ClearAllOutputs));
        assert!(out_l.iter().all(|&x| x == 0.0));
        assert!(out_r.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn fixed_taps_match_expected_spectral_shapes() {
        let sr = 48_000.0;
        let frames = 24_000;
        let settle = 6_000;

        // Tap_Direct passes 4000 Hz flat.
        let direct_hi = process_bus_sine(
            WeatherBusTapGains {
                g_direct: 1.0,
                ..Default::default()
            },
            4000.0,
            0.5,
            sr,
            frames,
        );
        assert!((rms(&direct_hi[settle..]) - (0.5 / 2.0_f32.sqrt())).abs() < 0.02);

        // Tap_VanCabin boosts 380 Hz and strongly attenuates >1050 Hz (e.g. 4000 Hz) & sub-105 Hz.
        let van_gains = WeatherBusTapGains {
            g_van: 1.0,
            ..Default::default()
        };
        let van_380 = rms(&process_bus_sine(van_gains, 380.0, 0.5, sr, frames)[settle..]);
        let van_4k = rms(&process_bus_sine(van_gains, 4000.0, 0.5, sr, frames)[settle..]);
        let van_40 = rms(&process_bus_sine(van_gains, 40.0, 0.5, sr, frames)[settle..]);
        assert!(
            van_380 > 0.45,
            "expected +4 dB resonant boost at 380 Hz: {van_380}"
        );
        assert!(
            van_4k < van_380 * 0.02,
            "expected 4-pole LPF rolloff at 4 kHz: {van_4k}"
        );
        assert!(
            van_40 < van_380 * 0.25,
            "expected 105 Hz HPF rolloff at 40 Hz: {van_40}"
        );

        // Tap_MidRoof boosts 310 Hz and rolls off >880 Hz (e.g. 3000 Hz).
        let roof_gains = WeatherBusTapGains {
            g_roof: 1.0,
            ..Default::default()
        };
        let roof_310 = rms(&process_bus_sine(roof_gains, 310.0, 0.5, sr, frames)[settle..]);
        let roof_3k = rms(&process_bus_sine(roof_gains, 3000.0, 0.5, sr, frames)[settle..]);
        assert!(
            roof_310 > 0.40,
            "expected +3 dB boost at 310 Hz: {roof_310}"
        );
        assert!(
            roof_3k < roof_310 * 0.02,
            "expected 4-pole LPF rolloff at 3 kHz: {roof_3k}"
        );

        // Tap_DeepWall keeps 200 Hz warm and kills 1500 Hz (>360 Hz 4-pole LPF).
        let deep_gains = WeatherBusTapGains {
            g_deep: 1.0,
            ..Default::default()
        };
        let deep_200 = rms(&process_bus_sine(deep_gains, 200.0, 0.5, sr, frames)[settle..]);
        let deep_1500 = rms(&process_bus_sine(deep_gains, 1500.0, 0.5, sr, frames)[settle..]);
        assert!(deep_200 > 0.28);
        assert!(
            deep_1500 < deep_200 * 0.015,
            "expected 4-pole 360 Hz rolloff at 1500 Hz: {deep_1500}"
        );
    }

    #[test]
    fn tap_gains_enforce_van_roof_8db_per_floor_and_deep_wall_asymptotic_floors() {
        let outdoors = compute_weather_bus_tap_gains(false, false, 0, 0.0, false, false);
        assert_eq!(outdoors.g_direct, 1.0);
        assert_eq!(outdoors.g_van, 0.0);
        assert_eq!(outdoors.g_roof, 0.0);
        assert_eq!(outdoors.g_deep, 0.0);

        let truck = compute_weather_bus_tap_gains(false, true, 0, 0.0, false, false);
        assert_eq!(truck.g_direct, 0.0);
        assert!((truck.g_van - 0.56).abs() < 1e-6);
        assert_eq!(truck.g_roof, 0.0);
        assert_eq!(truck.g_deep, 0.0);

        let top_floor = compute_weather_bus_tap_gains(true, false, 0, 1.0, false, false);
        let under_one = compute_weather_bus_tap_gains(true, false, 1, 1.0, false, false);
        let under_two = compute_weather_bus_tap_gains(true, false, 2, 1.0, false, false);
        assert!((top_floor.g_roof - 0.52).abs() < 1e-6);
        assert!((under_one.g_roof - 0.52 * 0.398).abs() < 1e-5);
        assert!((under_two.g_roof - 0.52 * 0.398 * 0.398).abs() < 1e-5);

        // Ground floor g_deep NEVER drops below 0.14 even at extreme depth & upper slabs.
        let deep_ground = compute_weather_bus_tap_gains(true, false, 4, 32.0, false, false);
        assert!(
            deep_ground.g_deep >= 0.14,
            "ground g_deep={}",
            deep_ground.g_deep
        );
        assert!(top_floor.g_deep > under_one.g_deep);

        // Basement g_deep NEVER drops below 0.05 even at extreme depth & upper slabs.
        let deep_basement = compute_weather_bus_tap_gains(true, false, 6, 32.0, true, false);
        assert!(
            deep_basement.g_deep >= 0.05,
            "basement g_deep={}",
            deep_basement.g_deep
        );

        // HauntingClearedState exhale lifts indoor g_roof & g_deep by +2.5 dB (* 1.334).
        let cleared = compute_weather_bus_tap_gains(true, false, 0, 1.0, false, true);
        assert!((cleared.g_roof - top_floor.g_roof * 1.334).abs() < 1e-5);
        assert!((cleared.g_deep - top_floor.g_deep * 1.334).abs() < 1e-5);
    }

    #[test]
    fn stem_gains_enforce_silent_breeze_dublin_drizzle_snow_and_truck_glass() {
        let mut ws = WeatherState::default();

        // 1. Light breeze (< 0.35) is completely silent; ambient-clean keeps -6.5 dB trim.
        ws.precip_rate = 0.0;
        ws.surface_wetness = 0.0;
        ws.snow_fraction = 0.0;
        ws.wind_base = 0.28;
        ws.live_gust_surge = 0.10; // wind_eff = 0.335 < 0.35
        ws.thunder_bed_duck = 1.0;
        let g = compute_weather_stem_gains(&ws, false, 1.0);
        assert_eq!(g.wind_steady, 0.0);
        assert_eq!(g.wind_gust, 0.0);
        assert_eq!(g.storm_wind_wet, 0.0);
        assert_eq!(g.rain_steady, 0.0);
        assert_eq!(g.rain_ground_drops_mono, 0.0);
        assert!((g.ambient_clean - AMBIENT_CLEAN_BASE_TRIM).abs() < 1e-5);

        // 2. Visual-first Dublin drizzle (precip 0.16 < 0.20): rain_steady == 0.0,
        //    while ground drops sit in 0.12..=0.22.
        ws.precip_rate = 0.16;
        let drizzle = compute_weather_stem_gains(&ws, false, 1.0);
        assert_eq!(drizzle.rain_steady, 0.0);
        assert_eq!(drizzle.rain_runoff_impacts, 0.0);
        assert_eq!(drizzle.rain_heavy_yard, 0.0);
        assert!(
            (0.12..=0.22).contains(&drizzle.rain_ground_drops_mono),
            "drizzle drops={}",
            drizzle.rain_ground_drops_mono
        );

        // 3. Post-rain wetness > 0.15 lingers softly even when precip_rate == 0.0.
        ws.precip_rate = 0.0;
        ws.surface_wetness = 0.55;
        let post_rain = compute_weather_stem_gains(&ws, false, 1.0);
        assert!(post_rain.rain_ground_drops_mono > 0.0);
        assert_eq!(post_rain.rain_steady, 0.0);

        // 4. Steady & Heavy rain + ducking of ambient-clean + InTruck glass (-14 dB).
        ws.precip_rate = 0.65;
        ws.wind_base = 0.60;
        ws.live_gust_surge = 0.50;
        let steady = compute_weather_stem_gains(&ws, true, 1.0);
        assert!(steady.rain_steady > 0.7);
        assert!((steady.rain_runoff_impacts - steady.rain_steady * (0.42 / 0.85)).abs() < 1e-4);
        assert_eq!(steady.rain_heavy_yard, 0.0);
        assert!((steady.ambient_clean - AMBIENT_CLEAN_BASE_TRIM * 0.30).abs() < 1e-4);
        assert!((steady.rain_window_glass - 0.20).abs() < 1e-4);
        assert!(steady.wind_steady > 0.0 && steady.wind_gust > 0.0 && steady.storm_wind_wet > 0.0);

        ws.precip_rate = 1.0;
        let heavy = compute_weather_stem_gains(&ws, false, 1.0);
        assert!(heavy.rain_heavy_yard > 0.8);
        assert!((heavy.ambient_clean - AMBIENT_CLEAN_BASE_TRIM * 0.12).abs() < 1e-4);
        assert_eq!(heavy.rain_window_glass, 0.0);

        // 5. Snow attenuation (snow_fraction == 1.0) zeros all liquid rain stems.
        ws.snow_fraction = 1.0;
        let snow = compute_weather_stem_gains(&ws, true, 1.0);
        assert_eq!(snow.rain_ground_drops_mono, 0.0);
        assert_eq!(snow.rain_steady, 0.0);
        assert_eq!(snow.rain_runoff_impacts, 0.0);
        assert_eq!(snow.rain_heavy_yard, 0.0);
        assert_eq!(snow.rain_window_glass, 0.0);
    }

    #[test]
    fn thunder_muffle_caps_and_aperture_selection_behave_accurately() {
        assert_eq!(
            compute_thunder_muffle_cap_hz(0.4, false, false, false, 0, 0.0, false),
            14_000.0
        );
        let far_out = compute_thunder_muffle_cap_hz(3.2, true, false, false, 0, 0.0, false);
        assert!((540.0..=950.0).contains(&far_out), "far_out={far_out}");
        assert_eq!(
            compute_thunder_muffle_cap_hz(0.4, false, true, false, 0, 0.0, false),
            650.0
        );
        assert_eq!(
            compute_thunder_muffle_cap_hz(0.4, false, true, false, 2, 6.0, true),
            200.0
        );

        let listener = Position::new_i64(5, 5, 0);
        let door = Position::new_i64(7, 5, 0);
        let win = Position::new_i64(5, 8, 0);
        let both = select_top_exterior_apertures(&listener, &[door], &[win]);
        assert_eq!(both[0].unwrap().kind, ApertureKind::OpenExteriorDoor);
        assert_eq!(both[1].unwrap().kind, ApertureKind::ClosedExteriorWindow);

        // Shutting the door drops it immediately from selection.
        let shut = select_top_exterior_apertures(&listener, &[], &[win]);
        assert_eq!(shut[0].unwrap().kind, ApertureKind::ClosedExteriorWindow);
        assert!(shut[1].is_none());
    }

    #[test]
    fn ecs_weather_bus_portals_thunder_and_cleanup_work_end_to_end() {
        let tmp_path = std::env::temp_dir().join(format!(
            "unworldaudio_weather_ecs_test_{}.ron",
            std::process::id()
        ));
        let persistent_audio = Persistent::<AudioSettings>::builder()
            .name("test_weather_audio")
            .format(bevy_persistent::StorageFormat::RonPrettyWithStructNames)
            .path(&tmp_path)
            .default(AudioSettings::default())
            .build()
            .expect("build persistent audio settings");

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_asset::<AudioSample>();
        app.insert_resource(persistent_audio);
        app.init_resource::<WeatherAudioState>();
        app.init_resource::<RoomTopology>();
        app.init_resource::<TileWeatherExposure>();
        app.init_resource::<RoomAcousticTracker>();
        app.init_resource::<HauntingClearedState>();

        let mut ws = WeatherState::default();
        ws.precip_rate = 0.70;
        ws.wind_base = 0.60;
        ws.snow_fraction = 0.0;
        app.insert_resource(ws);
        app.add_message::<WeatherThunderArrival>();
        app.add_systems(
            Update,
            (update_weather_bus_and_portals, consume_weather_thunder),
        );

        // Build simple indoor room at (4..=6, 4..=6, 0) with open exterior door at (4, 5, 0).
        {
            let mut rooms = app.world_mut().resource_mut::<RoomTopology>();
            for y in 4..=6 {
                for x in 4..=6 {
                    rooms
                        .room_tiles
                        .insert(BoardPosition { x, y, z: 0 }, "Foyer".to_string());
                }
            }
        }
        {
            let mut ex = app.world_mut().resource_mut::<TileWeatherExposure>();
            ex.exterior_windows
                .push((BoardPosition { x: 5, y: 4, z: 0 }, Vec2::new(0.0, -1.0)));
        }

        // Spawn single ExteriorWeatherBusNode + player indoors + open exterior door.
        app.world_mut()
            .spawn((ExteriorWeatherBusNode::default(), ExteriorWeatherBus));
        app.world_mut().spawn((
            MainPlayer,
            Position::new_i64(5, 5, 0),
            Direction::new_right(),
        ));
        let mut open_door_beh =
            Behavior::from_config(unbehavior_core::behavior::SpriteConfig::from_class_str(
                Some("Door"),
                "test".to_string(),
                1,
                Default::default(),
            ));
        open_door_beh.set_state(TileState::Open);
        let door_ent = app
            .world_mut()
            .spawn((open_door_beh, Position::new_i64(4, 5, 0)))
            .id();

        app.world_mut().write_message(WeatherThunderArrival {
            distance_km: 0.4,
            azimuth_rad: 0.0,
            predictive: false,
        });
        app.world_mut().write_message(WeatherThunderArrival {
            distance_km: 0.6,
            azimuth_rad: 1.5,
            predictive: false,
        });

        app.update();
        // Second update lets deferred Commands-spawned stems/portals enter queries and update volumes.
        app.update();

        // Verify 9 exterior stems spawned in ExteriorWeatherPool (zero DefaultPool).
        let stems_count = app
            .world_mut()
            .query::<(&ExteriorWeatherStem, &ExteriorWeatherPool)>()
            .iter(app.world())
            .count();
        assert_eq!(stems_count, 9);
        let default_pool_on_stems = app
            .world_mut()
            .query_filtered::<Entity, (With<ExteriorWeatherStem>, With<DefaultPool>)>()
            .iter(app.world())
            .count();
        assert_eq!(default_pool_on_stems, 0);

        // Verify bus node updated to indoor tap gains (g_direct == 0.0, g_roof > 0, g_deep >= 0.14).
        let bus = app
            .world_mut()
            .query::<&ExteriorWeatherBusNode>()
            .single(app.world())
            .expect("single ExteriorWeatherBusNode");
        assert_eq!(bus.g_direct, 0.0);
        assert!(bus.g_roof > 0.4);
        assert!(bus.g_deep >= 0.14);

        // Verify 2 thunder strikes alternated between strike 1 and strike 2 and pushed acoustic impulses.
        let mut thunder_files: Vec<String> = app
            .world_mut()
            .query_filtered::<&SpatialAudioInstance, With<WeatherThunderAudio>>()
            .iter(app.world())
            .filter(|inst| !inst.is_reverb)
            .map(|inst| inst.sound_file.clone())
            .collect();
        thunder_files.sort();
        assert_eq!(
            thunder_files,
            vec![
                "third_party_cc0/sounds/weather_thunder_strike_1.ogg".to_string(),
                "third_party_cc0/sounds/weather_thunder_strike_2.ogg".to_string(),
            ]
        );
        assert!(
            !app.world()
                .resource::<RoomAcousticTracker>()
                .impulses
                .is_empty()
        );

        // Verify open exterior door portal is active at <= 5200 Hz, then closing it drops volume to 0.0.
        let active_door_portals = app
            .world_mut()
            .query::<(&WeatherApertureEmitter, &SampleEffects)>()
            .iter(app.world())
            .filter(|(em, fx)| {
                em.slot == 0
                    && em.stem == ApertureStemKind::RainSteady
                    && fx
                        .iter()
                        .find_map(|e| app.world().get::<VolumeNode>(e))
                        .is_some_and(|v| v.volume.linear() > 0.01)
                    && fx
                        .iter()
                        .find_map(|e| app.world().get::<SpatialBasicNode>(e))
                        .is_some_and(|b| b.muffle_cutoff_hz <= OPEN_DOOR_PORTAL_LPF_HZ)
            })
            .count();
        assert_eq!(active_door_portals, 1);

        // Close the exterior door -> slot 0 portal immediately drops to 0.0.
        app.world_mut()
            .get_mut::<Behavior>(door_ent)
            .unwrap()
            .set_state(TileState::Closed);
        app.update();
        let active_door_portals_after_close = app
            .world_mut()
            .query::<(&WeatherApertureEmitter, &SampleEffects)>()
            .iter(app.world())
            .filter(|(em, fx)| {
                em.slot == 0
                    && em.stem == ApertureStemKind::RainSteady
                    && fx
                        .iter()
                        .find_map(|e| app.world().get::<VolumeNode>(e))
                        .is_some_and(|v| v.volume.linear() > 0.01)
            })
            .count();
        assert_eq!(active_door_portals_after_close, 0);

        // Run cleanup_weather_audio -> zero stems, portals, or thunder entities remain.
        let mut cleanup_app = App::new();
        cleanup_app.add_plugins(MinimalPlugins);
        cleanup_app.init_resource::<WeatherAudioState>();
        cleanup_app.world_mut().spawn(ExteriorWeatherStem {
            kind: WeatherStemKind::AmbientClean,
        });
        cleanup_app.world_mut().spawn(WeatherApertureEmitter {
            slot: 0,
            stem: ApertureStemKind::RainSteady,
        });
        cleanup_app.world_mut().spawn(WeatherThunderAudio);
        cleanup_app.add_systems(Update, cleanup_weather_audio);
        cleanup_app.update();
        assert_eq!(
            cleanup_app
                .world_mut()
                .query::<&ExteriorWeatherStem>()
                .iter(cleanup_app.world())
                .count(),
            0
        );
        assert_eq!(
            cleanup_app
                .world_mut()
                .query::<&WeatherApertureEmitter>()
                .iter(cleanup_app.world())
                .count(),
            0
        );
        assert_eq!(
            cleanup_app
                .world_mut()
                .query::<&WeatherThunderAudio>()
                .iter(cleanup_app.world())
                .count(),
            0
        );

        let _ = std::fs::remove_file(tmp_path);
    }

    #[test]
    fn shared_weather_stems_have_distinct_start_offsets_across_bus_and_portal_slots() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_asset::<AudioSample>();
        app.init_resource::<WeatherAudioState>();
        app.add_systems(
            Update,
            |mut commands: Commands,
             asset_server: Res<AssetServer>,
             mut state: ResMut<WeatherAudioState>| {
                ensure_weather_audio_entities(&mut commands, &asset_server, &mut state);
            },
        );
        app.update();

        // Collect PlayFrom::Seconds offsets by asset path across bus, portal slot 0, and portal slot 1.
        let mut bus_offsets = std::collections::HashMap::new();
        for (stem, ps) in app
            .world_mut()
            .query::<(&ExteriorWeatherStem, &PlaybackSettings)>()
            .iter(app.world())
        {
            let PlayFrom::Seconds(sec) = ps.play_from else {
                panic!("expected PlayFrom::Seconds on bus stem {:?}", stem.kind);
            };
            assert!((0.0..37.0).contains(&sec), "offset {sec} out of range");
            bus_offsets.insert(stem.kind.asset_path(), sec);
        }

        let mut slot0_offsets = std::collections::HashMap::new();
        let mut slot1_offsets = std::collections::HashMap::new();
        for (em, ps) in app
            .world_mut()
            .query::<(&WeatherApertureEmitter, &PlaybackSettings)>()
            .iter(app.world())
        {
            let PlayFrom::Seconds(sec) = ps.play_from else {
                panic!("expected PlayFrom::Seconds on portal {:?}", em);
            };
            assert!((0.0..37.0).contains(&sec), "offset {sec} out of range");
            match em.slot {
                0 => {
                    slot0_offsets.insert(em.stem.asset_path(), sec);
                }
                1 => {
                    slot1_offsets.insert(em.stem.asset_path(), sec);
                }
                other => panic!("unexpected slot {other}"),
            }
        }

        assert_eq!(slot0_offsets.len(), 4);
        assert_eq!(slot1_offsets.len(), 4);
        for (path, s0) in &slot0_offsets {
            let sb = bus_offsets[path];
            let s1 = slot1_offsets[path];
            assert!(
                (s0 - sb).abs() >= 5.0,
                "slot 0 ({s0}) too close to bus ({sb}) for {path}"
            );
            assert!(
                (s1 - sb).abs() >= 5.0,
                "slot 1 ({s1}) too close to bus ({sb}) for {path}"
            );
            assert!(
                (s1 - s0).abs() >= 5.0,
                "slot 1 ({s1}) too close to slot 0 ({s0}) for {path}"
            );
        }
    }

    #[test]
    fn biquad_state_flushes_denormals_and_thunder_disables_spatial_distance_attenuation() {
        // M-8: BiquadState flushes subnormals on zero input to exact 0.0.
        let mut st = BiquadState {
            z1: 1e-25,
            z2: -1e-25,
        };
        let lp = rbj_lowpass(360.0, 48_000.0);
        let y = st.process(0.0, lp);
        assert!(y.is_finite());
        assert_eq!(st.z1, 0.0);
        assert_eq!(st.z2, 0.0);

        // M-9: Close thunder strike disables SpatialBasicNode distance attenuation on both dry & reverb
        // and keeps dry volume strictly greater than reverb volume.
        let tmp_path = std::env::temp_dir().join(format!(
            "unworldaudio_m9_thunder_test_{}.ron",
            std::process::id()
        ));
        let persistent_audio = Persistent::<AudioSettings>::builder()
            .name("test_m9_thunder")
            .format(bevy_persistent::StorageFormat::RonPrettyWithStructNames)
            .path(&tmp_path)
            .default(AudioSettings::default())
            .build()
            .expect("build persistent audio settings");

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_asset::<AudioSample>();
        app.insert_resource(persistent_audio);
        app.init_resource::<WeatherAudioState>();
        app.init_resource::<RoomTopology>();
        app.init_resource::<TileWeatherExposure>();
        app.add_message::<WeatherThunderArrival>();
        app.add_systems(Update, consume_weather_thunder);

        app.world_mut().spawn((
            MainPlayer,
            Position::new_i64(0, 0, 0),
            Direction::new_right(),
        ));
        app.world_mut().write_message(WeatherThunderArrival {
            distance_km: 0.25,
            azimuth_rad: 0.5,
            predictive: false,
        });
        app.update();

        let mut dry_vol = None;
        let mut rev_vol = None;
        for (inst, fx) in app
            .world_mut()
            .query_filtered::<(&SpatialAudioInstance, &SampleEffects), With<WeatherThunderAudio>>()
            .iter(app.world())
        {
            let basic = fx
                .iter()
                .find_map(|e| app.world().get::<SpatialBasicNode>(e))
                .expect("SpatialBasicNode present");
            assert!(
                basic.distance_attenuation.distance_gain_factor <= 1e-5,
                "thunder must disable SpatialBasicNode distance attenuation (got {})",
                basic.distance_attenuation.distance_gain_factor
            );
            if inst.is_reverb {
                rev_vol = Some(inst.initial_volume);
            } else {
                dry_vol = Some(inst.initial_volume);
            }
        }
        let dry = dry_vol.expect("dry thunder spawned");
        let rev = rev_vol.expect("reverb thunder spawned");
        assert!(
            dry > rev,
            "close dry thunder ({dry}) must exceed reverb ({rev})"
        );
        let _ = std::fs::remove_file(tmp_path);
    }
}
