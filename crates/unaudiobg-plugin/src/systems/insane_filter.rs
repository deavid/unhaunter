use bevy::prelude::*;
use bevy_seedling::firewheel as firewheel_core;
use bevy_seedling::firewheel::{
    channel_config::{ChannelConfig, ChannelCount},
    diff::{Diff, Patch},
    event::ProcEvents,
    mask::SilenceMask,
    node::{
        AudioNode, AudioNodeInfo, AudioNodeProcessor, ConstructProcessorContext, EmptyConfig,
        ProcBuffers, ProcExtra, ProcInfo, ProcStreamCtx, ProcessStatus,
    },
};

const MAX_CHANNELS: usize = 2;
/// 1-pole low-pass cutoff for the subliminal low-sanity lead-in rumble.
const INSANE_LPF_HZ: f32 = 100.0;
const GAIN_SMOOTH_TAU_SECS: f32 = 0.12;
const DENORMAL_FLUSH_THRESHOLD: f32 = 1e-18;

#[inline]
fn sanitize_unit_gain(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn sanitize_sample_rate(sample_rate: f32) -> f32 {
    if sample_rate.is_finite() && sample_rate >= 8_000.0 {
        sample_rate
    } else {
        48_000.0
    }
}

#[inline]
fn flush_denormal(v: f32) -> f32 {
    if v.is_finite() && v.abs() >= DENORMAL_FLUSH_THRESHOLD {
        v
    } else {
        0.0
    }
}

/// Firewheel DSP node that blends a 1-pole 100 Hz low-passed version of `BG Insane`
/// with the full-band dry signal so low-sanity dread creeps in subtly before the
/// full-band track becomes audible.
#[derive(Diff, Patch, Debug, Clone, Copy, PartialEq, Component)]
pub(crate) struct InsaneLowpassNode {
    /// Gain of the 1-pole 100 Hz low-pass branch (`0.0..=1.0`).
    pub lowpass_gain: f32,
    /// Gain of the full-band dry branch (`0.0..=1.0`).
    pub dry_gain: f32,
}

impl Default for InsaneLowpassNode {
    fn default() -> Self {
        Self {
            lowpass_gain: 0.0,
            dry_gain: 0.0,
        }
    }
}

impl AudioNode for InsaneLowpassNode {
    type Configuration = EmptyConfig;

    fn info(&self, _configuration: &Self::Configuration) -> AudioNodeInfo {
        AudioNodeInfo::new()
            .debug_name("insane_lowpass")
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
        let sr = cx.stream_info.sample_rate.get() as f32;
        InsaneLowpassProcessor::new(*self, sr)
    }
}

struct InsaneLowpassProcessor {
    params: InsaneLowpassNode,
    lp_alpha: f32,
    gain_alpha: f32,
    smoothed_lp: f32,
    smoothed_dry: f32,
    lp_state: [f32; MAX_CHANNELS],
}

impl InsaneLowpassProcessor {
    fn new(params: InsaneLowpassNode, sample_rate: f32) -> Self {
        let sr = sanitize_sample_rate(sample_rate);
        let lp_alpha = 1.0 - (-std::f32::consts::TAU * INSANE_LPF_HZ / sr).exp();
        let gain_alpha = 1.0 - (-1.0 / (GAIN_SMOOTH_TAU_SECS * sr)).exp();
        Self {
            params,
            lp_alpha,
            gain_alpha,
            smoothed_lp: sanitize_unit_gain(params.lowpass_gain),
            smoothed_dry: sanitize_unit_gain(params.dry_gain),
            lp_state: [0.0; MAX_CHANNELS],
        }
    }

    fn process_inner(
        &mut self,
        in_silence_mask: SilenceMask,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
    ) -> ProcessStatus {
        let target_lp = sanitize_unit_gain(self.params.lowpass_gain);
        let target_dry = sanitize_unit_gain(self.params.dry_gain);
        self.smoothed_lp = flush_denormal(sanitize_unit_gain(self.smoothed_lp));
        self.smoothed_dry = flush_denormal(sanitize_unit_gain(self.smoothed_dry));

        let num_channels = inputs.len().min(outputs.len()).min(MAX_CHANNELS);
        if num_channels == 0 || frames == 0 {
            return ProcessStatus::Bypass;
        }

        let all_silent = (0..num_channels).all(|ch| in_silence_mask.is_channel_silent(ch));
        if all_silent
            && target_lp < 1e-5
            && target_dry < 1e-5
            && self.smoothed_lp < 1e-5
            && self.smoothed_dry < 1e-5
        {
            self.smoothed_lp = target_lp;
            self.smoothed_dry = target_dry;
            self.lp_state = [0.0; MAX_CHANNELS];
            for out_ch in outputs[..num_channels].iter_mut() {
                out_ch[..frames].fill(0.0);
            }
            return ProcessStatus::ClearAllOutputs;
        }

        let mut max_abs_out = 0.0_f32;
        for s in 0..frames {
            self.smoothed_lp =
                flush_denormal(self.smoothed_lp + self.gain_alpha * (target_lp - self.smoothed_lp));
            self.smoothed_dry = flush_denormal(
                self.smoothed_dry + self.gain_alpha * (target_dry - self.smoothed_dry),
            );

            for ch in 0..num_channels {
                let x = if in_silence_mask.is_channel_silent(ch) {
                    0.0
                } else {
                    let raw = inputs[ch][s];
                    if raw.is_finite() { raw } else { 0.0 }
                };

                let next_lp = self.lp_state[ch] + self.lp_alpha * (x - self.lp_state[ch]);
                self.lp_state[ch] = flush_denormal(next_lp);
                let y = self.lp_state[ch] * self.smoothed_lp + x * self.smoothed_dry;
                let clean = if y.is_finite() { y } else { 0.0 };
                max_abs_out = max_abs_out.max(clean.abs());
                outputs[ch][s] = clean;
            }
        }

        if all_silent && self.lp_state.iter().all(|&s| s == 0.0) && max_abs_out < 1e-6 {
            for out_ch in outputs[..num_channels].iter_mut() {
                out_ch[..frames].fill(0.0);
            }
            return ProcessStatus::ClearAllOutputs;
        }

        ProcessStatus::OutputsModified
    }
}

impl AudioNodeProcessor for InsaneLowpassProcessor {
    fn process(
        &mut self,
        info: &ProcInfo,
        ProcBuffers { inputs, outputs }: ProcBuffers,
        events: &mut ProcEvents,
        _extra: &mut ProcExtra,
    ) -> ProcessStatus {
        for patch in events.drain_patches::<InsaneLowpassNode>() {
            self.params.apply(patch);
        }
        self.process_inner(info.in_silence_mask, inputs, outputs, info.frames)
    }

    fn new_stream(
        &mut self,
        stream_info: &bevy_seedling::firewheel::StreamInfo,
        _context: &mut ProcStreamCtx,
    ) {
        let sr = sanitize_sample_rate(stream_info.sample_rate.get() as f32);
        self.lp_alpha = 1.0 - (-std::f32::consts::TAU * INSANE_LPF_HZ / sr).exp();
        self.gain_alpha = 1.0 - (-1.0 / (GAIN_SMOOTH_TAU_SECS * sr)).exp();
        self.lp_state = [0.0; MAX_CHANNELS];
    }
}

/// Computes `(lowpass_gain, dry_gain)` for `BG Insane` from `sanity_ratio` (`0.0..=1.0`).
/// - `lowpass_gain` (100 Hz 1-pole LPF) creeps in first starting at `75%` sanity.
/// - `dry_gain` (full-band) stays silent until `45%` sanity, then fades in smoothly.
pub(crate) fn insane_filter_gains(sanity_ratio: f32, is_spectating: bool) -> (f32, f32) {
    if is_spectating {
        return (0.0, 0.0);
    }
    let s = sanity_ratio.clamp(0.0, 1.0);
    let lp = if s < 0.75 {
        ((0.75 - s) / 0.40).clamp(0.0, 1.0).powf(1.2)
    } else {
        0.0
    };
    let dry = if s < 0.45 {
        ((0.45 - s) / 0.45).clamp(0.0, 1.0).powf(1.3)
    } else {
        0.0
    };
    (lp, dry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insane_lowpass_enters_before_full_band() {
        assert_eq!(insane_filter_gains(0.85, false), (0.0, 0.0));
        let (lp_60, dry_60) = insane_filter_gains(0.60, false);
        assert!(
            lp_60 > 0.15,
            "100 Hz LP should already be audible at 60% sanity"
        );
        assert_eq!(
            dry_60, 0.0,
            "full-band should still be silent at 60% sanity"
        );

        let (lp_20, dry_20) = insane_filter_gains(0.20, false);
        assert!(lp_20 > 0.9);
        assert!(dry_20 > 0.4);
        assert_eq!(insane_filter_gains(0.10, true), (0.0, 0.0));
    }

    #[test]
    fn insane_lowpass_prevents_nan_latch_and_flushes_denormals() {
        let mut proc = InsaneLowpassProcessor::new(
            InsaneLowpassNode {
                lowpass_gain: f32::NAN,
                dry_gain: f32::INFINITY,
            },
            f32::NAN,
        );
        assert_eq!(proc.smoothed_lp, 0.0);
        assert_eq!(proc.smoothed_dry, 0.0);

        // Feed NaN/Inf gains and NaN/Inf audio samples -> outputs must remain finite,
        // and internal state must never latch NaN.
        proc.params.lowpass_gain = f32::NAN;
        proc.params.dry_gain = f32::NEG_INFINITY;
        let in_l = [f32::NAN, 0.5, f32::INFINITY, -0.5];
        let in_r = [0.25, f32::NEG_INFINITY, f32::NAN, 0.1];
        let mut out_l = [0.0_f32; 4];
        let mut out_r = [0.0_f32; 4];
        let status = proc.process_inner(
            SilenceMask::NONE_SILENT,
            &[&in_l, &in_r],
            &mut [&mut out_l, &mut out_r],
            4,
        );
        assert!(matches!(status, ProcessStatus::OutputsModified));
        assert!(out_l.iter().chain(out_r.iter()).all(|x| x.is_finite()));
        assert!(proc.smoothed_lp.is_finite() && proc.smoothed_dry.is_finite());
        assert!(proc.lp_state.iter().all(|s| s.is_finite()));

        // Recover immediately when valid gains return (tau = 0.12s -> 2400 samples = 50ms).
        proc.params.lowpass_gain = 1.0;
        proc.params.dry_gain = 1.0;
        let valid_in = [0.5_f32; 2400];
        let mut valid_out_l = [0.0_f32; 2400];
        let mut valid_out_r = [0.0_f32; 2400];
        proc.process_inner(
            SilenceMask::NONE_SILENT,
            &[&valid_in, &valid_in],
            &mut [&mut valid_out_l, &mut valid_out_r],
            2400,
        );
        assert!(valid_out_l.iter().all(|x| x.is_finite()));
        assert!(valid_out_l[2399] > 0.15);

        // Denormal flush: subnormal / tiny inputs decay to exact 0.0 (never subnormal).
        proc.lp_state = [1e-30, -1e-30];
        let zeros = [0.0_f32; 16];
        let mut z_out_l = [0.0_f32; 16];
        let mut z_out_r = [0.0_f32; 16];
        proc.process_inner(
            SilenceMask::NONE_SILENT,
            &[&zeros, &zeros],
            &mut [&mut z_out_l, &mut z_out_r],
            16,
        );
        assert_eq!(proc.lp_state, [0.0, 0.0]);

        // Silent-mask fast path clears lp_state and outputs.
        proc.params.lowpass_gain = 0.0;
        proc.params.dry_gain = 0.0;
        proc.smoothed_lp = 0.0;
        proc.smoothed_dry = 0.0;
        proc.lp_state = [0.25, -0.25];
        let mut silent_mask = SilenceMask::NONE_SILENT;
        silent_mask.set_channel(0, true);
        silent_mask.set_channel(1, true);
        let status = proc.process_inner(
            silent_mask,
            &[&zeros, &zeros],
            &mut [&mut z_out_l, &mut z_out_r],
            16,
        );
        assert!(matches!(status, ProcessStatus::ClearAllOutputs));
        assert_eq!(proc.lp_state, [0.0, 0.0]);
    }
}
