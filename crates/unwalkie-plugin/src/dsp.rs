//! Real-time `firewheel` / `bevy_seedling` walkie-talkie radio DSP node.
//!
//! Faithfully reproduces the `alpha-latest` FM walkie-talkie signal chain in real time
//! from clean dry mono speech assets:
//! 1. Continuous open-PTT brown carrier noise (`200–3000 Hz`, ~`-58 dBFS` pre-filter,
//!    held open across inter-word and inter-sentence pauses up to `1.25 s` and closed
//!    with zero static leak when idle).
//! 2. Pre-clip 4-pole RBJ Butterworth high-pass (`600 + 700 Hz` in the field;
//!    `440 + 510 Hz` in the Van).
//! 3. Auto-leveling `5 ms` lookahead brickwall peak limiter (`limit = 0.063` -> `1.0`,
//!    matching FFmpeg `alimiter=limit=0.063` with `level=true`).
//! 4. Pre-saturator FM RF link breakup (`carrier_gate` voice fade + discriminator hash
//!    and crackle spikes when `interference > 0.0`).
//! 5. `4x` oversampled full-wave arctangent overdrive matching FFmpeg
//!    `asoftclip=type=atan:threshold=0.04:oversample=4` (`y = T * (2/pi) * atan(x / T)`),
//!    preserving nonlinear IMD lower-mid vocal warmth (`300–600 Hz`) with no post-clip HPF.
//! 6. 4-pole RBJ Butterworth speaker low-pass (`1800 + 1500 Hz` in the field;
//!    `2500 + 2100 Hz` in the Van).
//! 7. Real-time `4x`-decimated (`~12 kHz`) post-speaker FIR convolution with the embedded
//!    `reverb-clap-room-2.wav` housing/room impulse response (phase-coherent tail trim in
//!    the Van so zero comb filtering occurs, plus alpha's `~5 kHz` speaker rolloff).
//! 8. Final output auto-leveling `5 ms` lookahead brickwall peak limiter matching FFmpeg
//!    `alimiter=limit=0.063:level_out=0.9`, keeping Field and Van loudness balanced.

use core::f32::consts::{FRAC_1_SQRT_2, FRAC_2_PI, PI};
use std::sync::OnceLock;

use bevy::prelude::*;
use bevy_seedling::firewheel::StreamInfo;
use bevy_seedling::firewheel::channel_config::{ChannelConfig, NonZeroChannelCount};
use bevy_seedling::firewheel::core as firewheel_core;
use bevy_seedling::firewheel::diff::{Diff, Patch};
use bevy_seedling::firewheel::event::ProcEvents;
use bevy_seedling::firewheel::mask::SilenceMask;
use bevy_seedling::firewheel::node::{
    AudioNode, AudioNodeInfo, AudioNodeProcessor, ConstructProcessorContext, ProcBuffers,
    ProcExtra, ProcInfo, ProcStreamCtx, ProcessStatus,
};

const REVERB_CLAP_ROOM_WAV: &[u8] =
    include_bytes!("../../tools/text_to_speech/reverb-clap-room-2.wav");

const MAX_CHANNELS: usize = 2;
const IR_DECIM_TARGET_HZ: f32 = 12_000.0;
const IR_TAPS: usize = 4128;
const EARLY_IR_TAPS: usize = 96; // First ~8 ms direct speaker housing body at 12 kHz

const LIMITER_BUCKET_SIZE: usize = 32;
const LIMITER_NUM_BUCKETS: usize = 8;
const LIMITER_DELAY_LEN: usize = LIMITER_BUCKET_SIZE * LIMITER_NUM_BUCKETS; // 256 (~5.33 ms @ 48 kHz)

const PARAM_SMOOTH_TAU_SECS: f32 = 0.015;
const PTT_OPEN_TAU_SECS: f32 = 0.002;
const PTT_CLOSE_TAU_SECS: f32 = 0.006;
const PTT_HOLD_SECS: f32 = 1.25;
const PTT_TRIGGER_THRESHOLD: f32 = 1e-5;
const SILENT_ENV_FLOOR: f32 = 1e-5;
const OUTPUT_SAFETY_CLAMP: f32 = 0.92;

/// Pre-decimated `12 kHz` post-speaker impulse response table derived from
/// `reverb-clap-room-2.wav` (`48 kHz`), scaled by FFmpeg's `afir` `gtype=peak`
/// (`0.067821`) * `volume=20dB` (`10.0`) * `4.0` decimation integral compensation.
struct SpeakerIrTable {
    taps: [f32; IR_TAPS],
}

fn speaker_ir_table() -> &'static SpeakerIrTable {
    static TABLE: OnceLock<SpeakerIrTable> = OnceLock::new();
    TABLE.get_or_init(|| {
        let pcm_48k = parse_pcm16_mono_wav(REVERB_CLAP_ROOM_WAV);
        let mut lp_a = BiquadState::default();
        let mut lp_b = BiquadState::default();
        let (b0, b1, b2, a1, a2) = rbj_lowpass(5000.0, 48_000.0);
        // FFmpeg `afir` (gtype=peak on reverb-clap-room-2.wav => 0.067821) * `volume=20dB` (10.0)
        // * 4.0 decimation integral factor so 0..5 kHz passband gain matches 48 kHz convolution.
        let scale = 0.678_21 * 4.0;

        let mut taps = [0.0_f32; IR_TAPS];
        for (i, &s) in pcm_48k.iter().enumerate() {
            let x = (s as f32 / 32768.0) * scale;
            let y1 = lp_a.process(x, b0, b1, b2, a1, a2);
            let y2 = lp_b.process(y1, b0, b1, b2, a1, a2);
            if i % 4 == 0 {
                let tap_idx = i / 4;
                if tap_idx < IR_TAPS {
                    taps[tap_idx] = y2;
                }
            }
        }
        SpeakerIrTable { taps }
    })
}

fn parse_pcm16_mono_wav(bytes: &[u8]) -> Vec<i16> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return vec![32767];
    }
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let data_start = pos + 8;
        if chunk_id == b"data" {
            let data_end = data_start.saturating_add(chunk_len).min(bytes.len());
            let slice = &bytes[data_start..data_end];
            return slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| i16::from_le_bytes(c))
                .collect();
        }
        // RIFF chunks are word-aligned.
        pos = data_start + chunk_len + (chunk_len & 1);
    }
    vec![32767]
}

#[inline]
fn dot_product(a: &[f32], b: &[f32]) -> f32 {
    let len = a.len().min(b.len());
    let mut s0 = 0.0_f32;
    let mut s1 = 0.0_f32;
    let mut s2 = 0.0_f32;
    let mut s3 = 0.0_f32;
    let chunks = len / 4;
    for k in 0..chunks {
        let base = k * 4;
        s0 += a[base] * b[base];
        s1 += a[base + 1] * b[base + 1];
        s2 += a[base + 2] * b[base + 2];
        s3 += a[base + 3] * b[base + 3];
    }
    let mut rem = (s0 + s1) + (s2 + s3);
    for k in (chunks * 4)..len {
        rem += a[k] * b[k];
    }
    rem
}

/// Configuration for [`WalkieRadioDspNode`].
#[derive(Debug, Component, Clone, PartialEq)]
pub(crate) struct WalkieRadioDspConfig {
    /// Channel count (1 = mono, 2 = stereo).
    pub channels: NonZeroChannelCount,
}

impl Default for WalkieRadioDspConfig {
    fn default() -> Self {
        Self {
            channels: NonZeroChannelCount::STEREO,
        }
    }
}

/// Real-time radio link DSP node attached to walkie voice playback.
#[derive(Diff, Patch, Debug, Clone, Component)]
pub(crate) struct WalkieRadioDspNode {
    /// `1.0` when local player has `InTruck` (Van base-station transceiver), `0.0` in the field.
    pub console_mix: f32,
    /// `0.0` (clear) .. `1.0` (severe Hunt EMI / RF chord loss / storm surge).
    pub interference: f32,
    /// Carrier squelch gate in `[0.0, 1.0]` (`1.0` = solid carrier, `0.0` = dropout).
    pub carrier_gate: f32,
}

impl Default for WalkieRadioDspNode {
    fn default() -> Self {
        Self {
            console_mix: 0.0,
            interference: 0.0,
            carrier_gate: 1.0,
        }
    }
}

impl WalkieRadioDspNode {
    /// Creates a new [`WalkieRadioDspNode`] with parameters clamped to `[0.0, 1.0]`.
    pub(crate) fn new(console_mix: f32, interference: f32, carrier_gate: f32) -> Self {
        Self {
            console_mix: clamp_unit(console_mix, 0.0),
            interference: clamp_unit(interference, 0.0),
            carrier_gate: clamp_unit(carrier_gate, 1.0),
        }
    }
}

#[inline]
fn clamp_unit(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn env_coeff(tau_secs: f32, sample_rate: f32) -> f32 {
    (1.0 - (-1.0 / (tau_secs * sample_rate)).exp()).clamp(0.0, 1.0)
}

#[derive(Debug, Clone, Copy, Default)]
struct BiquadState {
    z1: f32,
    z2: f32,
}

impl BiquadState {
    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn is_settled(&self) -> bool {
        self.z1.abs() < 1e-6 && self.z2.abs() < 1e-6
    }

    #[inline]
    fn process(&mut self, x: f32, b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) -> f32 {
        let y = b0 * x + self.z1;
        self.z1 = b1 * x - a1 * y + self.z2;
        self.z2 = b2 * x - a2 * y;
        y
    }
}

/// Zero-allocation O(1) `~5 ms` lookahead brickwall peak limiter matching FFmpeg's
/// `alimiter` with `level=true` (`attack = 5 ms`, `release = 50 ms`).
#[derive(Debug, Clone)]
struct LookaheadLimiter {
    delay_buf: [f32; LIMITER_DELAY_LEN],
    write_idx: usize,
    buckets: [f32; LIMITER_NUM_BUCKETS],
    cur_bucket: usize,
    in_bucket_count: usize,
    gain: f32,
    quiet_samples: usize,
}

impl Default for LookaheadLimiter {
    fn default() -> Self {
        Self {
            delay_buf: [0.0; LIMITER_DELAY_LEN],
            write_idx: 0,
            buckets: [0.0; LIMITER_NUM_BUCKETS],
            cur_bucket: 0,
            in_bucket_count: 0,
            gain: 1.0,
            quiet_samples: LIMITER_DELAY_LEN,
        }
    }
}

impl LookaheadLimiter {
    fn reset(&mut self) {
        self.delay_buf.fill(0.0);
        self.write_idx = 0;
        self.buckets.fill(0.0);
        self.cur_bucket = 0;
        self.in_bucket_count = 0;
        self.gain = 1.0;
        self.quiet_samples = LIMITER_DELAY_LEN;
    }

    #[inline]
    fn is_settled(&self) -> bool {
        self.quiet_samples >= LIMITER_DELAY_LEN
    }

    #[inline]
    fn process(
        &mut self,
        x: f32,
        limit: f32,
        level_out: f32,
        att_coeff: f32,
        rel_coeff: f32,
    ) -> f32 {
        let scaled = x * (level_out / limit);
        let delayed = self.delay_buf[self.write_idx];
        self.delay_buf[self.write_idx] = scaled;
        self.write_idx = (self.write_idx + 1) & (LIMITER_DELAY_LEN - 1);

        let ax = scaled.abs();
        if ax < 1e-6 && delayed.abs() < 1e-6 {
            self.quiet_samples = self.quiet_samples.saturating_add(1);
        } else {
            self.quiet_samples = 0;
        }

        if self.in_bucket_count == 0 || ax > self.buckets[self.cur_bucket] {
            self.buckets[self.cur_bucket] = ax;
        }
        self.in_bucket_count += 1;
        if self.in_bucket_count >= LIMITER_BUCKET_SIZE {
            self.in_bucket_count = 0;
            self.cur_bucket = (self.cur_bucket + 1) & (LIMITER_NUM_BUCKETS - 1);
        }

        let mut peak_ahead = delayed.abs();
        for &b in &self.buckets {
            if b > peak_ahead {
                peak_ahead = b;
            }
        }

        let target_g = if peak_ahead > level_out {
            level_out / peak_ahead
        } else {
            1.0
        };
        let coeff = if target_g < self.gain {
            att_coeff
        } else {
            rel_coeff
        };
        self.gain += (target_g - self.gain) * coeff;

        (delayed * self.gain).clamp(-level_out, level_out)
    }
}

#[inline]
fn rbj_highpass(fc: f32, sample_rate: f32) -> (f32, f32, f32, f32, f32) {
    let w0 = 2.0 * PI * fc / sample_rate;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * FRAC_1_SQRT_2);
    let a0_inv = 1.0 / (1.0 + alpha);
    let b0 = ((1.0 + cos_w0) * 0.5) * a0_inv;
    let b1 = -(1.0 + cos_w0) * a0_inv;
    let b2 = b0;
    let a1 = (-2.0 * cos_w0) * a0_inv;
    let a2 = (1.0 - alpha) * a0_inv;
    (b0, b1, b2, a1, a2)
}

#[inline]
fn rbj_lowpass(fc: f32, sample_rate: f32) -> (f32, f32, f32, f32, f32) {
    let w0 = 2.0 * PI * fc / sample_rate;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * FRAC_1_SQRT_2);
    let a0_inv = 1.0 / (1.0 + alpha);
    let b0 = ((1.0 - cos_w0) * 0.5) * a0_inv;
    let b1 = (1.0 - cos_w0) * a0_inv;
    let b2 = b0;
    let a1 = (-2.0 * cos_w0) * a0_inv;
    let a2 = (1.0 - alpha) * a0_inv;
    (b0, b1, b2, a1, a2)
}

impl AudioNode for WalkieRadioDspNode {
    type Configuration = WalkieRadioDspConfig;

    fn info(&self, config: &Self::Configuration) -> AudioNodeInfo {
        let clamped_count = if config.channels.get().get() > MAX_CHANNELS as u32 {
            NonZeroChannelCount::STEREO
        } else {
            config.channels
        };
        AudioNodeInfo::new()
            .debug_name("walkie_radio_dsp")
            .channel_config(ChannelConfig {
                num_inputs: clamped_count.get(),
                num_outputs: clamped_count.get(),
            })
    }

    fn construct_processor(
        &self,
        config: &Self::Configuration,
        cx: ConstructProcessorContext,
    ) -> impl AudioNodeProcessor {
        WalkieRadioDspProcessor::new(
            self.clone(),
            cx.stream_info.sample_rate.get() as f32,
            config.channels.get().get() as usize,
        )
    }
}

/// Zero-allocation realtime processor for [`WalkieRadioDspNode`].
pub(crate) struct WalkieRadioDspProcessor {
    params: WalkieRadioDspNode,
    sample_rate: f32,
    channel_count: usize,
    ir_table: &'static SpeakerIrTable,

    smoothed_console_mix: f32,
    smoothed_interference: f32,
    smoothed_carrier_gate: f32,

    ptt_hold_samples: usize,
    ptt_env: f32,

    // Brown PTT carrier noise & FM discriminator static generators
    rng_state: u64,
    brown_int: f32,
    bn_hp: BiquadState,
    bn_lp: BiquadState,
    fm_hp: BiquadState,
    fm_lp: BiquadState,
    crackle_env: f32,

    // Pre-clip 4-pole High-Pass
    hp1: BiquadState,
    hp2: BiquadState,
    hp1_fc_cached: f32,
    hp2_fc_cached: f32,
    hp1_coeffs: (f32, f32, f32, f32, f32),
    hp2_coeffs: (f32, f32, f32, f32, f32),

    // Stage 3: Pre-clip auto-leveling lookahead limiter (`alimiter=limit=0.063`)
    lim1: LookaheadLimiter,

    // Stage 4: 4x oversampling anti-imaging / anti-aliasing filters for full-wave `atan`
    os_up1: BiquadState,
    os_up2: BiquadState,
    os_dn1: BiquadState,
    os_dn2: BiquadState,

    // Stage 5: 4-pole Speaker Low-Pass
    lp1: BiquadState,
    lp2: BiquadState,
    lp1_fc_cached: f32,
    lp2_fc_cached: f32,
    lp1_coeffs: (f32, f32, f32, f32, f32),
    lp2_coeffs: (f32, f32, f32, f32, f32),
    coeffs_sr_cached: f32,

    // Stage 6: Decimated (~12 kHz) post-speaker `reverb-clap-room-2.wav` FIR convolver
    ir_decim_factor: usize,
    ir_dec_lp: BiquadState,
    ir_rec_lp1: BiquadState,
    ir_rec_lp2: BiquadState,
    ir_ring: Box<[f32; IR_TAPS * 2]>,
    ir_pos: usize,
    ir_dec_phase: usize,
    prev_ir_y: f32,
    curr_ir_y: f32,
    ir_quiet_steps: usize,

    // Stage 7: Final output auto-leveling lookahead limiter (`alimiter=limit=0.063:level_out=0.9`)
    lim2: LookaheadLimiter,
    // Stage 8: Final 1-pole 2 kHz warmth low-pass to tame harsh upper-mid/treble frequencies
    final_lp_state: f32,
}

impl WalkieRadioDspProcessor {
    /// Constructs a new processor with fixed-size state and no runtime audio-thread allocations.
    pub(crate) fn new(params: WalkieRadioDspNode, sample_rate: f32, channel_count: usize) -> Self {
        let clean_sr = if sample_rate.is_finite() && sample_rate >= 8000.0 {
            sample_rate
        } else {
            48_000.0
        };
        let ir_decim_factor = ((clean_sr / IR_DECIM_TARGET_HZ).round() as usize).clamp(1, 8);
        let smoothed_console_mix = clamp_unit(params.console_mix, 0.0);
        let smoothed_interference = clamp_unit(params.interference, 0.0);
        let smoothed_carrier_gate = clamp_unit(params.carrier_gate, 1.0);
        Self {
            params,
            sample_rate: clean_sr,
            channel_count: channel_count.clamp(1, MAX_CHANNELS),
            ir_table: speaker_ir_table(),
            smoothed_console_mix,
            smoothed_interference,
            smoothed_carrier_gate,
            ptt_hold_samples: 0,
            ptt_env: 0.0,
            rng_state: 0x9E37_79B9_7F4A_7C15,
            brown_int: 0.0,
            bn_hp: BiquadState::default(),
            bn_lp: BiquadState::default(),
            fm_hp: BiquadState::default(),
            fm_lp: BiquadState::default(),
            crackle_env: 0.0,
            hp1: BiquadState::default(),
            hp2: BiquadState::default(),
            hp1_fc_cached: -1.0,
            hp2_fc_cached: -1.0,
            hp1_coeffs: (1.0, 0.0, 0.0, 0.0, 0.0),
            hp2_coeffs: (1.0, 0.0, 0.0, 0.0, 0.0),
            lim1: LookaheadLimiter::default(),
            os_up1: BiquadState::default(),
            os_up2: BiquadState::default(),
            os_dn1: BiquadState::default(),
            os_dn2: BiquadState::default(),
            lp1: BiquadState::default(),
            lp2: BiquadState::default(),
            lp1_fc_cached: -1.0,
            lp2_fc_cached: -1.0,
            lp1_coeffs: (1.0, 0.0, 0.0, 0.0, 0.0),
            lp2_coeffs: (1.0, 0.0, 0.0, 0.0, 0.0),
            coeffs_sr_cached: -1.0,
            ir_decim_factor,
            ir_dec_lp: BiquadState::default(),
            ir_rec_lp1: BiquadState::default(),
            ir_rec_lp2: BiquadState::default(),
            ir_ring: Box::new([0.0; IR_TAPS * 2]),
            ir_pos: IR_TAPS - 1,
            ir_dec_phase: 0,
            prev_ir_y: 0.0,
            curr_ir_y: 0.0,
            ir_quiet_steps: IR_TAPS,
            lim2: LookaheadLimiter::default(),
            final_lp_state: 0.0,
        }
    }

    /// Updates target parameters directly (primarily for unit tests).
    #[cfg(test)]
    pub(crate) fn set_params(&mut self, console_mix: f32, interference: f32, carrier_gate: f32) {
        self.params.console_mix = clamp_unit(console_mix, 0.0);
        self.params.interference = clamp_unit(interference, 0.0);
        self.params.carrier_gate = clamp_unit(carrier_gate, 1.0);
    }

    fn reset_dsp_state(&mut self) {
        self.ptt_hold_samples = 0;
        self.ptt_env = 0.0;
        self.brown_int = 0.0;
        self.bn_hp.reset();
        self.bn_lp.reset();
        self.fm_hp.reset();
        self.fm_lp.reset();
        self.crackle_env = 0.0;
        self.hp1.reset();
        self.hp2.reset();
        self.lim1.reset();
        self.os_up1.reset();
        self.os_up2.reset();
        self.os_dn1.reset();
        self.os_dn2.reset();
        self.lp1.reset();
        self.lp2.reset();
        self.ir_dec_lp.reset();
        self.ir_rec_lp1.reset();
        self.ir_rec_lp2.reset();
        self.ir_ring.fill(0.0);
        self.ir_pos = IR_TAPS - 1;
        self.ir_dec_phase = 0;
        self.prev_ir_y = 0.0;
        self.curr_ir_y = 0.0;
        self.ir_quiet_steps = IR_TAPS;
        self.lim2.reset();
        self.final_lp_state = 0.0;
    }

    #[inline]
    fn next_white(&mut self) -> f32 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        ((x >> 40) as f32) * (2.0 / ((1u64 << 24) as f32)) - 1.0
    }

    #[inline]
    fn is_pipeline_settled(&self) -> bool {
        self.ptt_hold_samples == 0
            && self.ptt_env < SILENT_ENV_FLOOR
            && self.hp1.is_settled()
            && self.hp2.is_settled()
            && self.lim1.is_settled()
            && self.lp1.is_settled()
            && self.lp2.is_settled()
            && self.ir_quiet_steps >= IR_TAPS
            && self.ir_rec_lp1.is_settled()
            && self.ir_rec_lp2.is_settled()
            && self.lim2.is_settled()
    }

    /// Processes a single stereo/mono frame slice in-place without allocating.
    #[cfg(test)]
    pub(crate) fn process_frames(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
    ) {
        self.process_inner(SilenceMask::NONE_SILENT, inputs, outputs, frames);
    }

    fn process_inner(
        &mut self,
        in_silence_mask: SilenceMask,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
    ) -> ProcessStatus {
        let num_channels = self
            .channel_count
            .min(inputs.len())
            .min(outputs.len())
            .min(MAX_CHANNELS);
        if num_channels == 0 || frames == 0 {
            return ProcessStatus::ClearAllOutputs;
        }

        let all_silent_mask =
            (0..num_channels).all(|ch_idx| in_silence_mask.is_channel_silent(ch_idx));
        if all_silent_mask {
            // Sampler finished or is idle: drop PTT carrier hold immediately so the node
            // de-clicks to exact silence and settles without static leak.
            self.ptt_hold_samples = 0;
            if self.is_pipeline_settled() {
                for out_ch in outputs[..num_channels].iter_mut() {
                    out_ch[..frames].fill(0.0);
                }
                return ProcessStatus::ClearAllOutputs;
            }
        }

        let target_c = clamp_unit(self.params.console_mix, 0.0);
        let target_i = clamp_unit(self.params.interference, 0.0);
        let target_g = clamp_unit(self.params.carrier_gate, 1.0);

        let sr = self.sample_rate;
        let nyquist_cap = sr * 0.45;
        let smooth_alpha = env_coeff(PARAM_SMOOTH_TAU_SECS, sr);
        let ptt_att = env_coeff(PTT_OPEN_TAU_SECS, sr);
        let ptt_rel = env_coeff(PTT_CLOSE_TAU_SECS, sr);
        let lim_att = (1.0 - (-2.2 / (0.005 * sr).max(1.0)).exp()).clamp(0.0, 1.0);
        let lim_rel = env_coeff(0.050, sr);
        let ptt_hold_reload = (PTT_HOLD_SECS * sr) as usize;

        // Constant auxiliary filter coefficients for this sample rate
        let (bn_hp_b0, bn_hp_b1, bn_hp_b2, bn_hp_a1, bn_hp_a2) =
            rbj_highpass(200.0_f32.min(nyquist_cap * 0.5), sr);
        let (bn_lp_b0, bn_lp_b1, bn_lp_b2, bn_lp_a1, bn_lp_a2) =
            rbj_lowpass(3000.0_f32.min(nyquist_cap), sr);
        let (fm_hp_b0, fm_hp_b1, fm_hp_b2, fm_hp_a1, fm_hp_a2) =
            rbj_highpass(450.0_f32.min(nyquist_cap * 0.6), sr);
        let (fm_lp_b0, fm_lp_b1, fm_lp_b2, fm_lp_a1, fm_lp_a2) =
            rbj_lowpass(3200.0_f32.min(nyquist_cap), sr);

        let os_sr = sr * 4.0;
        let os_fc = (sr * 0.42).min(20_000.0);
        let (os_b0, os_b1, os_b2, os_a1, os_a2) = rbj_lowpass(os_fc, os_sr);

        let ir_cutoff = ((sr / (self.ir_decim_factor as f32)) * 0.42)
            .min(5000.0)
            .min(nyquist_cap);
        let (ir_b0, ir_b1, ir_b2, ir_a1, ir_a2) = rbj_lowpass(ir_cutoff, sr);
        let inv_decim = 1.0 / (self.ir_decim_factor as f32);
        let final_lp_alpha = 1.0 - (-std::f32::consts::TAU * 2000.0 / sr).exp();
        if (sr - self.coeffs_sr_cached).abs() > 1e-3 {
            self.hp1_fc_cached = -1.0;
            self.hp2_fc_cached = -1.0;
            self.lp1_fc_cached = -1.0;
            self.lp2_fc_cached = -1.0;
            self.coeffs_sr_cached = sr;
        }

        let mut max_abs_out = 0.0_f32;

        for s in 0..frames {
            self.smoothed_console_mix += (target_c - self.smoothed_console_mix) * smooth_alpha;
            self.smoothed_interference += (target_i - self.smoothed_interference) * smooth_alpha;
            self.smoothed_carrier_gate += (target_g - self.smoothed_carrier_gate) * smooth_alpha;

            let c = self.smoothed_console_mix.clamp(0.0, 1.0);
            let i = self.smoothed_interference.clamp(0.0, 1.0);
            let g = self.smoothed_carrier_gate.clamp(0.0, 1.0);

            // Sum active input channels to a coherent mono transceiver signal.
            let mut mono_sum = 0.0_f32;
            let mut active_chs = 0usize;
            let mut frame_peak = 0.0_f32;
            if !all_silent_mask {
                for (ch_idx, in_ch) in inputs[..num_channels].iter().enumerate() {
                    if !in_silence_mask.is_channel_silent(ch_idx) {
                        let raw = in_ch[s];
                        let clean = if raw.is_finite() { raw } else { 0.0 };
                        mono_sum += clean;
                        active_chs += 1;
                        frame_peak = frame_peak.max(clean.abs());
                    }
                }
            }
            let mono_in = if active_chs > 0 {
                mono_sum / (active_chs as f32)
            } else {
                0.0
            };

            // PTT carrier latch: stays open across all word/sentence pauses up to 1.25 s,
            // while remaining 0.0 on pure-zero/idle buffers so zero static ever leaks.
            if frame_peak > PTT_TRIGGER_THRESHOLD {
                self.ptt_hold_samples = ptt_hold_reload;
            } else if self.ptt_hold_samples > 0 {
                self.ptt_hold_samples -= 1;
            }

            let ptt_target = if self.ptt_hold_samples > 0 { 1.0 } else { 0.0 };
            let ptt_coeff = if ptt_target > self.ptt_env {
                ptt_att
            } else {
                ptt_rel
            };
            self.ptt_env += (ptt_target - self.ptt_env) * ptt_coeff;

            if self.ptt_env < SILENT_ENV_FLOOR && mono_in == 0.0 && self.is_pipeline_settled() {
                for out_ch in outputs[..num_channels].iter_mut() {
                    out_ch[s] = 0.0;
                }
                continue;
            }

            // Stage 1: Open-PTT brown carrier noise (`200–3000 Hz`, ~`-58 dBFS` matching alpha `amix 100:1`).
            let carrier_brown = if self.ptt_env > SILENT_ENV_FLOOR {
                let w1 = self.next_white();
                self.brown_int = (0.995 * self.brown_int + w1 * 0.042).clamp(-1.0, 1.0);
                let bhp = self.bn_hp.process(
                    self.brown_int,
                    bn_hp_b0,
                    bn_hp_b1,
                    bn_hp_b2,
                    bn_hp_a1,
                    bn_hp_a2,
                );
                let blp = self
                    .bn_lp
                    .process(bhp, bn_lp_b0, bn_lp_b1, bn_lp_b2, bn_lp_a1, bn_lp_a2);
                blp * lerp(0.0030, 0.0015, c) * self.ptt_env
            } else {
                0.0
            };

            let x = mono_in * (100.0 / 101.0) + carrier_brown;

            // Stage 2: Pre-clip 4-pole RBJ Butterworth High-Pass (`600 + 700 Hz` field; `440 + 510 Hz` Van).
            let hp1_fc = lerp(lerp(600.0, 740.0, i), 440.0, c).clamp(20.0, nyquist_cap - 100.0);
            let hp2_fc = lerp(lerp(700.0, 840.0, i), 510.0, c).clamp(20.0, nyquist_cap - 100.0);
            if (hp1_fc - self.hp1_fc_cached).abs() > 0.05 {
                self.hp1_fc_cached = hp1_fc;
                self.hp1_coeffs = rbj_highpass(hp1_fc, sr);
            }
            if (hp2_fc - self.hp2_fc_cached).abs() > 0.05 {
                self.hp2_fc_cached = hp2_fc;
                self.hp2_coeffs = rbj_highpass(hp2_fc, sr);
            }
            let (hp1_b0, hp1_b1, hp1_b2, hp1_a1, hp1_a2) = self.hp1_coeffs;
            let (hp2_b0, hp2_b1, hp2_b2, hp2_a1, hp2_a2) = self.hp2_coeffs;

            let y_hp1 = self.hp1.process(x, hp1_b0, hp1_b1, hp1_b2, hp1_a1, hp1_a2);
            let y_hp = self
                .hp2
                .process(y_hp1, hp2_b0, hp2_b1, hp2_b2, hp2_a1, hp2_a2);

            // Stage 3: Auto-leveling `5 ms` lookahead peak limiter (`alimiter=limit=0.063`, `level=true` -> 1.0).
            let lim1_thresh = lerp(0.063, 0.088, c);
            let y_lim1 = self.lim1.process(y_hp, lim1_thresh, 1.0, lim_att, lim_rel);

            // Stage 3b: Pre-saturator FM RF link breakup (active across pauses while PTT is open).
            let y_rf = if self.ptt_env > SILENT_ENV_FLOOR && (i > 0.001 || g < 0.999) {
                let w2 = self.next_white();
                let spike = if w2.abs() > (0.994 - 0.030 * i) {
                    1.0
                } else {
                    0.0
                };
                let crackle_target = spike * i;
                let crackle_coeff = if crackle_target > self.crackle_env {
                    0.25
                } else {
                    0.004
                };
                self.crackle_env += (crackle_target - self.crackle_env) * crackle_coeff;

                let fhp = self
                    .fm_hp
                    .process(w2, fm_hp_b0, fm_hp_b1, fm_hp_b2, fm_hp_a1, fm_hp_a2);
                let fm_hash = self
                    .fm_lp
                    .process(fhp, fm_lp_b0, fm_lp_b1, fm_lp_b2, fm_lp_a1, fm_lp_a2);

                let dropout = 1.0 - g;
                // Scaled so post-lim2 static bed sits ~10-12 dB below full speech (~0.06-0.08 RMS)
                // while crackle spikes still crunch into `atan` saturation.
                let noise_drive =
                    (0.008 * i + 0.016 * dropout * (0.35 + 0.65 * i) + 0.048 * self.crackle_env)
                        * self.ptt_env;
                y_lim1 * g + fm_hash * noise_drive
            } else {
                y_lim1 * g
            };

            // Stage 4: 4x oversampled FFmpeg full-wave `atan` saturator (`T * (2/pi) * atan(u / T)`).
            // No post-clip high-pass is applied so IMD regenerates warm 300-600 Hz vocal body like alpha.
            let atan_t = lerp(lerp(0.085, 0.055, i), 0.125, c).max(0.01);
            let atan_gain = lerp(1.42, 0.96, c);
            let mut y_sat = 0.0_f32;
            for sub in 0..4 {
                let u_in = if sub == 0 { y_rf * 4.0 } else { 0.0 };
                let u1 = self.os_up1.process(u_in, os_b0, os_b1, os_b2, os_a1, os_a2);
                let u2 = self.os_up2.process(u1, os_b0, os_b1, os_b2, os_a1, os_a2);
                let clipped = atan_t * FRAC_2_PI * (u2 / atan_t).atan() * atan_gain;
                let d1 = self
                    .os_dn1
                    .process(clipped, os_b0, os_b1, os_b2, os_a1, os_a2);
                let d2 = self.os_dn2.process(d1, os_b0, os_b1, os_b2, os_a1, os_a2);
                if sub == 3 {
                    y_sat = d2;
                }
            }

            // Stage 5: 4-pole RBJ Butterworth Speaker Low-Pass (`1800 + 1500 Hz` field; `2500 + 2100 Hz` Van).
            let lp1_fc = lerp(lerp(1800.0, 1380.0, i), 2500.0, c)
                .clamp(hp2_fc.max(hp1_fc) + 80.0, nyquist_cap);
            let lp2_fc = lerp(lerp(1500.0, 1180.0, i), 2100.0, c)
                .clamp(hp2_fc.max(hp1_fc) + 80.0, nyquist_cap);
            if (lp1_fc - self.lp1_fc_cached).abs() > 0.05 {
                self.lp1_fc_cached = lp1_fc;
                self.lp1_coeffs = rbj_lowpass(lp1_fc, sr);
            }
            if (lp2_fc - self.lp2_fc_cached).abs() > 0.05 {
                self.lp2_fc_cached = lp2_fc;
                self.lp2_coeffs = rbj_lowpass(lp2_fc, sr);
            }
            let (lp1_b0, lp1_b1, lp1_b2, lp1_a1, lp1_a2) = self.lp1_coeffs;
            let (lp2_b0, lp2_b1, lp2_b2, lp2_a1, lp2_a2) = self.lp2_coeffs;

            let y_lp1 = self
                .lp1
                .process(y_sat, lp1_b0, lp1_b1, lp1_b2, lp1_a1, lp1_a2);
            let y_lp = self
                .lp2
                .process(y_lp1, lp2_b0, lp2_b1, lp2_b2, lp2_a1, lp2_a2);

            // Stage 6: Real-time decimated (~12 kHz) post-speaker `reverb-clap-room-2.wav` FIR convolution.
            // Van mode (`c = 1.0`) trims the late room tail while keeping the direct 8 ms console body
            // inside the exact same FIR delay line so zero comb-filtering occurs.
            let y_pre_ir = self
                .ir_dec_lp
                .process(y_lp, ir_b0, ir_b1, ir_b2, ir_a1, ir_a2);
            if self.ir_dec_phase == 0 {
                if y_pre_ir.abs() < 1e-6 {
                    self.ir_quiet_steps = self.ir_quiet_steps.saturating_add(1);
                } else {
                    self.ir_quiet_steps = 0;
                }

                let pos = self.ir_pos;
                self.ir_ring[pos] = y_pre_ir;
                self.ir_ring[pos + IR_TAPS] = y_pre_ir;

                let convolved = if self.ir_quiet_steps >= IR_TAPS {
                    0.0
                } else {
                    let window = &self.ir_ring[pos..pos + IR_TAPS];
                    let early = dot_product(
                        &self.ir_table.taps[..EARLY_IR_TAPS],
                        &window[..EARLY_IR_TAPS],
                    );
                    let tail = dot_product(
                        &self.ir_table.taps[EARLY_IR_TAPS..],
                        &window[EARLY_IR_TAPS..],
                    );
                    early + lerp(0.50, 0.35, c) * tail
                };

                self.ir_pos = if pos > 0 { pos - 1 } else { IR_TAPS - 1 };
                self.prev_ir_y = self.curr_ir_y;
                self.curr_ir_y = convolved;
            }
            let frac = ((self.ir_dec_phase + 1) as f32) * inv_decim;
            let interp = self.prev_ir_y + (self.curr_ir_y - self.prev_ir_y) * frac;
            self.ir_dec_phase += 1;
            if self.ir_dec_phase >= self.ir_decim_factor {
                self.ir_dec_phase = 0;
            }
            let y_ir1 = self
                .ir_rec_lp1
                .process(interp, ir_b0, ir_b1, ir_b2, ir_a1, ir_a2);
            let y_ir = self
                .ir_rec_lp2
                .process(y_ir1, ir_b0, ir_b1, ir_b2, ir_a1, ir_a2);

            // Stage 7: Final output auto-leveling lookahead brickwall limiter (`alimiter=limit=0.063:level_out=0.9`),
            // trimmed so Field (`c = 0.0`) and Van (`c = 1.0`) match alpha-latest's `-14.5 dBFS` RMS equally.
            let lim2_thresh = lerp(0.063, 0.075, c);
            // -5 dB trim (`* 0.5623`) so Emma sits comfortably over the quieter atmosphere.
            let out_trim = lerp(0.98, 0.90, c) * 0.5623 * self.ptt_env.clamp(0.0, 1.0);
            let y_lim = self.lim2.process(y_ir, lim2_thresh, 0.90, lim_att, lim_rel) * out_trim;

            // Stage 8: Gentle 1-pole 2 kHz low-pass to roll off harsh upper frequencies.
            let y_in = if y_lim.is_finite() { y_lim } else { 0.0 };
            self.final_lp_state += final_lp_alpha * (y_in - self.final_lp_state);
            if self.final_lp_state.abs() < 1e-18 {
                self.final_lp_state = 0.0;
            }
            let y_final = self.final_lp_state;

            let clamped = if y_final.is_finite() {
                y_final.clamp(-OUTPUT_SAFETY_CLAMP, OUTPUT_SAFETY_CLAMP)
            } else {
                0.0
            };
            max_abs_out = max_abs_out.max(clamped.abs());
            for out_ch in outputs[..num_channels].iter_mut() {
                out_ch[s] = clamped;
            }
        }

        if all_silent_mask && self.is_pipeline_settled() && max_abs_out < 1e-6 {
            for out_ch in outputs[..num_channels].iter_mut() {
                out_ch[..frames].fill(0.0);
            }
            return ProcessStatus::ClearAllOutputs;
        }

        ProcessStatus::OutputsModified
    }
}

impl AudioNodeProcessor for WalkieRadioDspProcessor {
    fn process(
        &mut self,
        proc_info: &ProcInfo,
        ProcBuffers { inputs, outputs }: ProcBuffers,
        events: &mut ProcEvents,
        _extra: &mut ProcExtra,
    ) -> ProcessStatus {
        for patch in events.drain_patches::<WalkieRadioDspNode>() {
            self.params.apply(patch);
        }
        self.params.console_mix = clamp_unit(self.params.console_mix, 0.0);
        self.params.interference = clamp_unit(self.params.interference, 0.0);
        self.params.carrier_gate = clamp_unit(self.params.carrier_gate, 1.0);

        self.process_inner(proc_info.in_silence_mask, inputs, outputs, proc_info.frames)
    }

    fn new_stream(&mut self, stream_info: &StreamInfo, _context: &mut ProcStreamCtx) {
        let sr = stream_info.sample_rate.get() as f32;
        if sr.is_finite() && sr >= 8000.0 {
            self.sample_rate = sr;
            self.ir_decim_factor = ((sr / IR_DECIM_TARGET_HZ).round() as usize).clamp(1, 8);
        }
        self.reset_dsp_state();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        let sum_sq: f32 = samples.iter().map(|&x| x * x).sum();
        (sum_sq / samples.len().max(1) as f32).sqrt()
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0_f32, |acc, &x| acc.max(x.abs()))
    }

    fn crest_factor_db(samples: &[f32]) -> f32 {
        let r = rms(samples).max(1e-9);
        let p = peak(samples).max(1e-9);
        20.0 * (p / r).log10()
    }

    fn process_signal(
        console_mix: f32,
        interference: f32,
        carrier_gate: f32,
        input: &[f32],
        sample_rate: f32,
    ) -> Vec<f32> {
        let frames = input.len();
        let mut proc = WalkieRadioDspProcessor::new(
            WalkieRadioDspNode::new(console_mix, interference, carrier_gate),
            sample_rate,
            2,
        );
        let mut out_l = vec![0.0_f32; frames];
        let mut out_r = vec![0.0_f32; frames];
        let in_slices = [input, input];
        let mut out_slices = [out_l.as_mut_slice(), out_r.as_mut_slice()];
        proc.process_frames(&in_slices, &mut out_slices, frames);
        out_l
    }

    fn process_sine(
        console_mix: f32,
        interference: f32,
        carrier_gate: f32,
        freq_hz: f32,
        amp: f32,
        sample_rate: f32,
        frames: usize,
    ) -> Vec<f32> {
        let input: Vec<f32> = (0..frames)
            .map(|i| amp * (2.0 * PI * freq_hz * (i as f32) / sample_rate).sin())
            .collect();
        process_signal(console_mix, interference, carrier_gate, &input, sample_rate)
    }

    #[test]
    fn embedded_reverb_clap_room_ir_loads_valid_impulse() {
        let ir = speaker_ir_table();
        let max_tap = ir.taps.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
        assert!(
            max_tap > 0.25 && max_tap < 1.0,
            "expected normalized non-empty 12 kHz IR peak in (0.25, 1.0), got {max_tap}"
        );
        let tail_energy: f32 = ir.taps[EARLY_IR_TAPS..].iter().map(|&v| v * v).sum();
        assert!(
            tail_energy > 1e-4,
            "expected audible post-speaker reflection tail in IR, got {tail_energy}"
        );
    }

    #[test]
    fn dsp_outputs_stay_finite_and_clamped_across_extreme_sweeps() {
        for sample_rate in [44_100.0_f32, 48_000.0_f32] {
            let frames = 48_000;
            let mut proc = WalkieRadioDspProcessor::new(
                WalkieRadioDspNode::new(0.0, 0.0, 1.0),
                sample_rate,
                2,
            );
            let mut in_l = vec![0.0_f32; 512];
            let mut in_r = vec![0.0_f32; 512];
            let mut out_l = vec![0.0_f32; 512];
            let mut out_r = vec![0.0_f32; 512];

            let blocks = frames / 512;
            for b in 0..blocks {
                let phase = (b as f32) / (blocks as f32);
                let c = if b % 2 == 0 { phase } else { 1.0 - phase };
                let i = (phase * 1.5).min(1.0);
                let g = if b % 5 == 0 { 0.0 } else { 1.0 - 0.5 * phase };
                proc.set_params(c, i, g);

                for k in 0..512 {
                    let t = ((b * 512 + k) as f32) / sample_rate;
                    let sig = 1.8 * (2.0 * PI * 900.0 * t).sin();
                    in_l[k] = sig;
                    in_r[k] = sig;
                }
                let in_slices = [in_l.as_slice(), in_r.as_slice()];
                let mut out_slices = [out_l.as_mut_slice(), out_r.as_mut_slice()];
                proc.process_frames(&in_slices, &mut out_slices, 512);

                for (&yl, &yr) in out_l.iter().zip(out_r.iter()) {
                    assert!(yl.is_finite() && yr.is_finite(), "non-finite output");
                    assert!(
                        yl.abs() <= OUTPUT_SAFETY_CLAMP && yr.abs() <= OUTPUT_SAFETY_CLAMP,
                        "output exceeded clamp: {yl}, {yr}"
                    );
                    assert_eq!(yl, yr, "expected coherent centered mono-to-stereo output");
                }
            }
        }
    }

    fn goertzel_power(samples: &[f32], freq_hz: f32, sample_rate: f32) -> f32 {
        let win_len = 1024.min(samples.len());
        if win_len == 0 {
            return 0.0;
        }
        let hop = (win_len / 2).max(1);
        let omega = 2.0 * PI * freq_hz / sample_rate;
        let c = 2.0 * (omega as f64).cos();
        let mut total_power = 0.0_f64;
        let mut windows = 0usize;
        let mut start = 0usize;
        while start + win_len <= samples.len() {
            let mut s1 = 0.0_f64;
            let mut s2 = 0.0_f64;
            for (i, &x) in samples[start..start + win_len].iter().enumerate() {
                let hann = 0.5 - 0.5 * (2.0 * PI * i as f32 / win_len as f32).cos();
                let s0 = (x * hann) as f64 + c * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = s1 * s1 + s2 * s2 - c * s1 * s2;
            total_power += (power / (win_len as f64 * win_len as f64)).max(0.0);
            windows += 1;
            start += hop;
        }
        if windows == 0 {
            0.0
        } else {
            (total_power / windows as f64) as f32
        }
    }

    fn avg_band_power(samples: &[f32], freqs: &[f32], sample_rate: f32) -> f32 {
        freqs
            .iter()
            .map(|&f| goertzel_power(samples, f, sample_rate))
            .sum::<f32>()
            / freqs.len() as f32
    }

    /// Multi-harmonic synthetic female speech signal (`f0 = 210 Hz` + formants) to test
    /// alpha-faithful IMD warmth regeneration, saturation harmonics, and speaker rolloff.
    fn synthetic_female_speech(frames: usize, sr: f32) -> Vec<f32> {
        (0..frames)
            .map(|idx| {
                let t = idx as f32 / sr;
                let env = 0.15 + 0.70 * ((2.0 * PI * 3.2 * t).sin() * 0.5 + 0.5).powi(2);
                let f0 = 210.0;
                let wave = 0.55 * (2.0 * PI * f0 * t).sin()
                    + 0.45 * (2.0 * PI * (2.0 * f0) * t).sin()
                    + 0.35 * (2.0 * PI * (3.0 * f0) * t).sin()
                    + 0.30 * (2.0 * PI * (4.0 * f0) * t).sin()
                    + 0.25 * (2.0 * PI * (5.0 * f0) * t).sin()
                    + 0.20 * (2.0 * PI * (6.0 * f0) * t).sin();
                env * wave * 0.35
            })
            .collect()
    }

    #[test]
    fn field_mode_preserves_alpha_imd_warmth_and_enforces_speaker_high_rolloff() {
        let sr = 48_000.0;
        let frames = 48_000;
        let settle = 6_000;

        let input = synthetic_female_speech(frames, sr);
        let out = process_signal(0.0, 0.0, 1.0, &input, sr);
        let tail = &out[settle..];

        let mid_pwr = avg_band_power(tail, &[800.0, 950.0, 1100.0, 1250.0, 1400.0], sr);
        let f1_warm_pwr = avg_band_power(tail, &[350.0, 420.0, 500.0, 580.0], sr);
        let sub_150_pwr = avg_band_power(tail, &[60.0, 90.0, 120.0], sr);
        let high_pwr = avg_band_power(tail, &[3200.0, 4000.0, 5000.0, 6500.0], sr);

        let f1_db = 10.0 * (f1_warm_pwr / mid_pwr.max(1e-12)).max(1e-12).log10();
        let sub_db = 10.0 * (sub_150_pwr / mid_pwr.max(1e-12)).max(1e-12).log10();
        let high_db = 10.0 * (high_pwr / mid_pwr.max(1e-12)).max(1e-12).log10();

        // Unlike the old 8-pole post-clip HPF bug (-17 dB+), alpha-faithful IMD + speaker IR
        // keeps 350-580 Hz F1 body audible within -8..+8 dB of the radio core.
        assert!(
            f1_db >= -8.0,
            "expected warm 350-580 Hz vocal body (>= -8 dB vs midband), got {f1_db:.2} dB"
        );
        assert!(
            sub_db <= -14.0,
            "expected sub-150 Hz rumble attenuated (<= -14 dB vs midband), got {sub_db:.2} dB"
        );
        assert!(
            high_db <= -20.0,
            "expected >3.2 kHz speaker rolloff (<= -20 dB vs midband), got {high_db:.2} dB"
        );
    }

    #[test]
    fn full_wave_atan_generates_strong_odd_harmonics_unlike_linear_passthrough() {
        let sr = 48_000.0;
        let frames = 24_000;
        let settle = 6_000;
        // 750 Hz tone sits squarely in passband; 3rd harmonic (2250 Hz) must be strongly generated.
        let out = process_sine(0.0, 0.0, 1.0, 750.0, 0.35, sr, frames);
        let tail = &out[settle..];

        let h1 = goertzel_power(tail, 750.0, sr);
        let h3 = goertzel_power(tail, 2250.0, sr);
        let h3_rel_db = 10.0 * (h3 / h1.max(1e-12)).max(1e-12).log10();

        assert!(
            h3_rel_db >= -28.0,
            "expected strong 3rd-harmonic FM overdrive crunch (>= -28 dB even after speaker + 2 kHz LPF), got {h3_rel_db:.2} dB"
        );
    }

    #[test]
    fn van_base_station_is_warmer_and_level_matched_with_field() {
        let sr = 48_000.0;
        let frames = 48_000;
        let settle = 6_000;

        let input = synthetic_female_speech(frames, sr);
        let field_out = process_signal(0.0, 0.0, 1.0, &input, sr);
        let van_out = process_signal(1.0, 0.0, 1.0, &input, sr);
        let field_tail = &field_out[settle..];
        let van_tail = &van_out[settle..];

        let field_rms = rms(field_tail);
        let van_rms = rms(van_tail);
        let loudness_diff_db = (20.0 * (van_rms / field_rms.max(1e-9)).log10()).abs();
        assert!(
            loudness_diff_db <= 2.5,
            "expected Van and Field RMS matched within 2.5 dB (no volume jump entering truck), got {loudness_diff_db:.2} dB (field={field_rms:.4}, van={van_rms:.4})"
        );

        let van_hi = avg_band_power(van_tail, &[2000.0, 2350.0, 2700.0], sr);
        let field_hi = avg_band_power(field_tail, &[2000.0, 2350.0, 2700.0], sr);
        let hi_gain_db = 10.0 * (van_hi / field_hi.max(1e-12)).log10();
        assert!(
            hi_gain_db >= 3.0,
            "expected Van console wider upper-mid clarity (+>=3 dB at 2-2.7 kHz), got {hi_gain_db:.2} dB"
        );
    }

    #[test]
    fn ptt_carrier_stays_open_with_audible_hiss_across_inter_sentence_pause() {
        let sr = 48_000.0;
        let speech_frames = 12_000; // 0.25 s speech burst
        let pause_frames = 24_000; // 0.50 s inter-sentence silence (< 1.25 s PTT hold)
        let mut input = vec![0.0_f32; speech_frames + pause_frames];
        for (i, sample) in input[..speech_frames].iter_mut().enumerate() {
            *sample = 0.4 * (2.0 * PI * 950.0 * (i as f32) / sr).sin();
        }

        let out = process_signal(0.0, 0.0, 1.0, &input, sr);
        // Measure steady pause window after IR tail (0.35 s = 16,800 samples) has mostly decayed:
        // open-PTT brown carrier hiss (~-33 dBFS = ~0.022 RMS) must still be alive, never 0.0!
        let pause_window = &out[speech_frames + 17_000..speech_frames + 23_500];
        let pause_rms = rms(pause_window);
        let pause_db = 20.0 * pause_rms.max(1e-9).log10();

        assert!(
            (-48.0..=-24.0).contains(&pause_db),
            "expected continuous open-PTT FM carrier static floor in [-48, -24] dBFS during pause, got {pause_db:.2} dBFS (rms={pause_rms:.5})"
        );
    }

    #[test]
    fn dual_limiters_and_atan_compress_speech_like_crest_factor() {
        let sr = 48_000.0;
        let frames = 48_000;
        let settle = 6_000;

        let input: Vec<f32> = (0..frames)
            .map(|i| {
                let t = i as f32 / sr;
                let syllable = ((2.0 * PI * 3.5 * t).sin() * 0.5 + 0.5).powi(4);
                let amp = 0.02 + 0.78 * syllable;
                amp * (2.0 * PI * 1050.0 * t).sin()
            })
            .collect();

        let in_crest = crest_factor_db(&input[settle..]);
        let field_out = process_signal(0.0, 0.0, 1.0, &input, sr);
        let out_crest = crest_factor_db(&field_out[settle..]);

        assert!(
            out_crest + 2.5 < in_crest && out_crest <= 11.5,
            "expected tight radio crest compression vs input: in={in_crest:.2} dB, out={out_crest:.2} dB"
        );
    }

    #[test]
    fn carrier_gate_zero_mutes_voice_while_preserving_static_bed() {
        let sr = 48_000.0;
        let frames = 16_000;
        let voice_on = process_sine(0.0, 0.5, 1.0, 1100.0, 0.4, sr, frames);
        let voice_gated = process_sine(0.0, 0.5, 0.0, 1100.0, 0.4, sr, frames);

        let on_rms = rms(&voice_on[4000..]);
        let gated_rms = rms(&voice_gated[4000..]);
        assert!(
            on_rms > gated_rms * 2.0,
            "expected gated dropout to be >= 6 dB quieter than active voice: on={on_rms:.4}, gated={gated_rms:.4}"
        );
        assert!(
            gated_rms > 0.01,
            "expected audible FM static bed (> 0.01 RMS) during carrier dropout, got {gated_rms:.5}"
        );
    }

    #[test]
    fn silent_frames_return_clear_all_outputs_with_zero_static_leak() {
        let node = WalkieRadioDspNode::new(0.0, 1.0, 1.0);
        let mut proc = WalkieRadioDspProcessor::new(node, 48_000.0, 2);

        // Stale non-zero/NaN garbage in silent input buffers must be ignored and yield exact 0.0.
        let in_l = [999.0_f32; 256];
        let in_r = [f32::NAN; 256];
        let mut out_l = [0.5_f32; 256];
        let mut out_r = [-0.5_f32; 256];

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
        assert!(out_l.iter().all(|&s| s == 0.0));
        assert!(out_r.iter().all(|&s| s == 0.0));

        // Zero-filled non-masked input must also never latch PTT open (zero static leak).
        let zeros = vec![0.0_f32; 4096];
        let out_zero = process_signal(0.0, 1.0, 1.0, &zeros, 48_000.0);
        assert!(
            out_zero.iter().all(|&s| s == 0.0),
            "expected zero static leak on zero input"
        );
    }
}
