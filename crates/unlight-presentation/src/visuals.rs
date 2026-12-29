use bevy::color::palettes::css;
use bevy::prelude::*;
use rand::Rng;
use rand::RngExt;
use unboard_core::resources::board_topology::BoardTopology;
use undifficulty_core::difficulty_settings::DifficultySettings;
use unfog_core::components::MiasmaSprite;
use unfog_core::miasma::MiasmaGrid;
use unfog_core::resources::MiasmaConfig;
use unghost_core::components::presentation::spectral::SpectralClarity;
use unlight_core::color_utils::lerp_color;
use unlight_core::spectral::SpectralInfluence;
use unlight_core::types::light::LightData;
use unrender_std::components::visuals::{AlphaModulator, Emissive, Ethereal};
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;

pub(crate) fn update_spectral_influence(
    si: &mut SpectralInfluence,
    light_data: &LightData,
    dt: f32,
) {
    let update_charge = |target: f32, current: &mut f32| {
        let delta = target - *current;
        let tau = if delta > 0.0 { 1.0 } else { 0.25 };
        let alpha = 1.0 - (-dt / tau).exp();
        *current += delta * alpha;
    };
    update_charge(light_data.ultraviolet, &mut si.uv_charge);
    update_charge(light_data.red, &mut si.red_charge);
    update_charge(light_data.infrared, &mut si.ir_charge);
}

pub(crate) fn apply_uv_visuals(
    si: &SpectralInfluence,
    ld: &LightData,
    visibility_at_pos: f32,
    opacity: &mut f32,
    dst_color: &mut Color,
) {
    if !si.is_uv_sensitive() {
        return;
    }

    let uv_visibility = (ld.ultraviolet * si.uv_intensity * visibility_at_pos).clamp(0.0, 1.0);
    *opacity = opacity.max(uv_visibility);

    let color_shift = (uv_visibility * si.uv_color_shift).clamp(0.0, 1.0);
    if color_shift > 0.0 {
        *dst_color = lerp_color(*dst_color, css::MEDIUM_SLATE_BLUE.into(), color_shift);
    }
}

pub(crate) fn apply_ir_visuals(
    si: &SpectralInfluence,
    ld_abs: &LightData,
    visibility_at_pos: f32,
    opacity: &mut f32,
) {
    if !si.is_ir_sensitive() {
        return;
    }

    let infrared = ld_abs.infrared * si.ir_intensity;
    if let Some(threshold) = si.ir_threshold {
        let total_light = ld_abs.visible + ld_abs.red + ld_abs.ultraviolet + infrared + 0.1;
        let ir_ratio = infrared / total_light;
        if ir_ratio > threshold && infrared > 0.1 && ld_abs.visible < 0.5 {
            let threshold_ratio =
                ((ir_ratio - threshold) / (1.0 - threshold).max(0.001)).clamp(0.0, 1.0);
            *opacity = ((threshold_ratio * 2.0 - 1.0).max(0.0)).powi(2)
                * infrared.sqrt()
                * visibility_at_pos;
            *opacity = opacity.clamp(0.0, 1.0);
        } else {
            *opacity = 0.0;
        }
    } else {
        *opacity = opacity.max((infrared.sqrt() * visibility_at_pos).clamp(0.0, 1.0));
    }
}

pub(crate) fn apply_miasma_pressure(
    pos: &Position,
    miasma: &MiasmaGrid,
    bf: &BoardTopology,
    opacity: &mut f32,
) {
    let mut total_pressure = 0.0_f32;
    let bpos_m = pos.to_board_position();
    for npos in bpos_m.iter_xy_neighbors(1, bf.map_size) {
        total_pressure += miasma.pressure_field[npos.ndidx()];
    }
    total_pressure /= 10.0;
    *opacity *= (1.0_f32 - total_pressure).clamp(0.0_f32, 1.0_f32);
}

pub(crate) fn apply_alpha_modulator_visuals(am: &AlphaModulator, elapsed: f32, opacity: &mut f32) {
    *opacity *= (am.frequency * elapsed).sin() * am.amplitude + (1.0 - am.amplitude);
}

/// Hand-tuned visual curve parameters for [`apply_ethereal_visuals`].
///
/// FEEL-INVARIANT: Defaults preserve the exact legacy tuning constants and IEEE-754 operation order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EtherealTuning {
    pub osc1_freq: f32,
    pub osc1_amp: f32,
    pub osc1_bias: f32,
    pub osc1_opacity_cap_offset: f32,
    pub osc2_freq: f32,
    pub osc2_amp: f32,
    pub osc2_bias: f32,
    pub osc2_luma_divisor: f32,
    pub warp_divisor: f32,
    pub uv_clarity_gain: f32,
    pub rl_clarity_gain: f32,
    pub rl_vis_cap: f32,
    pub rl_strength_cap: f32,
    pub infra_vis_gain: f32,
    pub visible_blend_gain: f32,
    pub infrared_blend_gain: f32,
    pub blend_min: f32,
    pub blend_max: f32,
    pub spectral_vis_base: f32,
    pub spectral_uv_gain: f32,
    pub spectral_red_gain: f32,
    pub spectral_ir_gain: f32,
    pub spectral_vis_min_scale: f32,
    pub spectral_vis_max: f32,
    pub clarity_red_alpha_gain: f32,
    pub hit_luma_penalty: f32,
    pub miss_red_divisor: f32,
    pub miss_green_divisor: f32,
    pub rl_ink_rgb: [f32; 3],
    pub rl_opacity_base: f32,
    pub rl_opacity_gain: f32,
    pub hunt_pulse_freq: f32,
    pub hunt_pulse_amp: f32,
    pub hunt_pulse_bias: f32,
    pub hunt_threat_intensity: f32,
    pub hunt_min_intensity: f32,
    pub hunt_pulse_gain: f32,
    pub hunt_red_min: f32,
    pub hunt_gb_attenuation: f32,
    pub hunt_min_opacity: f32,
    pub infra_luma_divisor: f32,
}

impl EtherealTuning {
    pub(crate) const DEFAULT: Self = Self {
        osc1_freq: 1.0,
        osc1_amp: 0.25,
        osc1_bias: 0.75,
        osc1_opacity_cap_offset: 0.2,
        osc2_freq: 1.15,
        osc2_amp: 0.5,
        osc2_bias: 0.5,
        osc2_luma_divisor: 2.0,
        warp_divisor: 5.0,
        uv_clarity_gain: 13.0,
        rl_clarity_gain: 52.0,
        rl_vis_cap: 1.5,
        rl_strength_cap: 1.0,
        infra_vis_gain: 1.1,
        visible_blend_gain: 0.5,
        infrared_blend_gain: 4.0,
        blend_min: 0.001,
        blend_max: 0.999,
        spectral_vis_base: 0.5,
        spectral_uv_gain: 2.0,
        spectral_red_gain: 10.0,
        spectral_ir_gain: 2.0,
        spectral_vis_min_scale: 0.1,
        spectral_vis_max: 1.0,
        clarity_red_alpha_gain: 2.0,
        hit_luma_penalty: 3.0,
        miss_red_divisor: 2.0,
        miss_green_divisor: 2.5,
        rl_ink_rgb: [0.02, 0.01, 0.02],
        rl_opacity_base: 0.88,
        rl_opacity_gain: 0.08,
        hunt_pulse_freq: 8.0,
        hunt_pulse_amp: 0.5,
        hunt_pulse_bias: 0.5,
        hunt_threat_intensity: 1.0,
        hunt_min_intensity: 0.5,
        hunt_pulse_gain: 0.2,
        hunt_red_min: 1.0,
        hunt_gb_attenuation: 0.2,
        hunt_min_opacity: 0.9,
        infra_luma_divisor: 2.0,
    };
}

impl Default for EtherealTuning {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Hand-tuned visual curve parameters for [`apply_ecto_visuals`].
///
/// FEEL-INVARIANT: Defaults preserve the exact legacy tuning constants and IEEE-754 operation order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EctoTuning {
    pub uv_cbrt_divisor: f32,
    pub infrared_penalty_gain: f32,
    pub vis_base_divisor: f32,
    pub luma_divisor: f32,
    pub e_nv_opacity_divisor: f32,
    pub opacity_max: f32,
    pub breach_osc_freq: f32,
    pub breach_osc_scale: f32,
    pub breach_osc_bias: f32,
    pub breach_osc_amp: f32,
    pub breach_osc_offset: f32,
    pub luma_max: f32,
    pub uv_green_offset: f32,
    pub uv_green_jitter_divisor: f32,
    pub uv_red_gain: f32,
    pub uv_red_offset: f32,
    pub uv_red_jitter_divisor: f32,
}

impl EctoTuning {
    pub(crate) const DEFAULT: Self = Self {
        uv_cbrt_divisor: 10.0,
        infrared_penalty_gain: 3.0,
        vis_base_divisor: 7.0,
        luma_divisor: 2.0,
        e_nv_opacity_divisor: 4.0,
        opacity_max: 0.9,
        breach_osc_freq: 0.92,
        breach_osc_scale: 10.0,
        breach_osc_bias: 8.0,
        breach_osc_amp: 0.5,
        breach_osc_offset: 0.5,
        luma_max: 0.99,
        uv_green_offset: 1.3,
        uv_green_jitter_divisor: 14.0,
        uv_red_gain: 1.2,
        uv_red_offset: 1.4,
        uv_red_jitter_divisor: 24.0,
    };
}

impl Default for EctoTuning {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Hand-tuned visual curve parameters for [`apply_miasma_cloud_visuals`].
///
/// FEEL-INVARIANT: Defaults preserve the exact legacy tuning constants and IEEE-754 operation order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MiasmaCloudTuning {
    pub neighbor_distance_eps: f32,
    pub light_atan_divisor: f32,
    pub light_atan_bias: f32,
    pub quality_min: f32,
    pub quality_compensation_gain: f32,
    pub color_sqrt_luma_gain: f32,
    pub color_luma_floor: f32,
    pub miasma_vis_max: f32,
    pub opacity_sqrt_luma_gain: f32,
    pub opacity_luma_bias: f32,
}

impl MiasmaCloudTuning {
    pub(crate) const DEFAULT: Self = Self {
        neighbor_distance_eps: 0.1,
        light_atan_divisor: 1.1,
        light_atan_bias: 0.4,
        quality_min: 0.1,
        quality_compensation_gain: 0.35,
        color_sqrt_luma_gain: 0.9,
        color_luma_floor: 0.01,
        miasma_vis_max: 0.8,
        opacity_sqrt_luma_gain: 0.8,
        opacity_luma_bias: 0.2,
    };
}

impl Default for MiasmaCloudTuning {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Hand-tuned temporal alpha ramp parameters for [`step_alpha_clamped`].
///
/// FEEL-INVARIANT: Defaults preserve the exact legacy tuning constants and IEEE-754 operation order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AlphaRampTuning {
    pub snap_delta: f32,
}

impl AlphaRampTuning {
    pub(crate) const DEFAULT: Self = Self { snap_delta: 0.01 };
}

impl Default for AlphaRampTuning {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[inline]
fn ethereal_oscillation(elapsed: f32, evidence_visibility: f32, t: &EtherealTuning) -> (f32, f32) {
    // FEEL-INVARIANT: Slightly detuned sin/cos frequencies (1.0 vs 1.15) keep ghost shimmer
    // organic instead of locking into a predictable strobe rhythm.
    let osc1 = (elapsed * t.osc1_freq * evidence_visibility).sin() * t.osc1_amp + t.osc1_bias;
    let osc2 = (elapsed * t.osc2_freq * evidence_visibility).cos() * t.osc2_amp + t.osc2_bias;
    (osc1, osc2)
}

#[inline]
fn ethereal_spectral_terms(
    ld: &LightData,
    clarity: &SpectralClarity,
    evidence_visibility: f32,
    t: &EtherealTuning,
) -> (f32, f32, f32, f32) {
    // FEEL-INVARIANT: UV and Red Torch gains are intentionally steep and capped asymmetrically
    // (rl_vis_cap=1.5 vs rl_strength_cap=1.0) so brief torch sweeps pop spectral evidence quickly.
    let e_uv = ld.ultraviolet * t.uv_clarity_gain * clarity.uv.max(0.0);
    let e_rl_raw = (ld.red * t.rl_clarity_gain * clarity.rl.max(0.0)).clamp(0.0, t.rl_vis_cap);
    let rl_strength =
        (ld.red * t.rl_clarity_gain * clarity.rl.max(0.0)).clamp(0.0, t.rl_strength_cap);
    let e_infra = (ld.infrared * t.infra_vis_gain * evidence_visibility).sqrt();
    (e_uv, e_rl_raw, rl_strength, e_infra)
}

#[inline]
fn apply_rl_darkroom_silhouette(
    final_color: Srgba,
    opacity: &mut f32,
    rl_strength: f32,
    t: &EtherealTuning,
) -> Srgba {
    // FEEL-INVARIANT: Darkroom ink-black silhouette for RLPresence ghosts under Red Torch,
    // holding opacity near 0.88–0.96 so the dark outline reads clearly against red-lit walls.
    let [ink_r, ink_g, ink_b] = t.rl_ink_rgb;
    let blended = final_color
        .with_red(final_color.red * (1.0 - rl_strength) + ink_r * rl_strength)
        .with_green(final_color.green * (1.0 - rl_strength) + ink_g * rl_strength)
        .with_blue(final_color.blue * (1.0 - rl_strength) + ink_b * rl_strength);
    let target_opacity = t.rl_opacity_base + t.rl_opacity_gain * rl_strength;
    *opacity = opacity.max(target_opacity * rl_strength);
    blended
}

#[inline]
fn apply_hunt_warning_override(
    final_color: Srgba,
    opacity: &mut f32,
    ethereal: &Ethereal,
    elapsed: f32,
    t: &EtherealTuning,
) -> Srgba {
    // FEEL-INVARIANT: Hunt/warning states override spectral silhouettes with an aggressive red
    // pulse (8 rad/s) and crushed G/B channels so danger always dominates readability.
    let pulse = (elapsed * t.hunt_pulse_freq).sin() * t.hunt_pulse_amp + t.hunt_pulse_bias;
    let base_intensity = if ethereal.threat_active {
        t.hunt_threat_intensity
    } else {
        ethereal.warning_intensity
    };
    let intensity = base_intensity.max(t.hunt_min_intensity) + pulse * t.hunt_pulse_gain;

    let mut out = final_color.with_red((final_color.red + intensity).max(t.hunt_red_min));
    out = out.with_green(out.green * t.hunt_gb_attenuation);
    out = out.with_blue(out.blue * t.hunt_gb_attenuation);
    *opacity = opacity.max(t.hunt_min_opacity);
    out
}

pub(crate) fn apply_ethereal_visuals<D: DifficultySettings>(
    ethereal: &Ethereal,
    spectral_clarity: Option<&SpectralClarity>,
    ld: &LightData,
    difficulty: &D,
    elapsed: f32,
    opacity: &mut f32,
    dst_color: &mut Color,
) {
    let t = &EtherealTuning::DEFAULT;
    let orig_opacity = *opacity;
    let ev = difficulty.evidence_visibility();

    // Make the ghost oscilate to increase visibility:
    let (osc1, osc2) = ethereal_oscillation(elapsed, ev, t);
    *opacity =
        opacity.min(osc1 + t.osc1_opacity_cap_offset) / (1.0 + ethereal.warp / t.warp_divisor) * ev;
    let l = (dst_color.luminance() + osc2) / t.osc2_luma_divisor;
    *dst_color = dst_color.with_luminance(l);
    let r = dst_color.to_srgba().red;
    let g = dst_color.to_srgba().green;
    let clarity = spectral_clarity.cloned().unwrap_or_default();
    let (e_uv, e_rl_raw, rl_strength, e_infra) = ethereal_spectral_terms(ld, &clarity, ev, t);
    // FEEL-INVARIANT: Blend factor `f` keeps a [0.001, 0.999] floor/ceiling so neither raw
    // opacity nor modulated shimmer completely vanishes in dark or bright rooms.
    let f = (ld.visible * ev * t.visible_blend_gain + ld.infrared * t.infrared_blend_gain)
        .clamp(t.blend_min, t.blend_max);
    *opacity = *opacity * f + orig_opacity * (1.0 - f);
    let spectral_visibility = (t.spectral_vis_base
        + e_uv
        + e_rl_raw
        + ld.ultraviolet * t.spectral_uv_gain
        + ld.red * t.spectral_red_gain
        + ld.infrared * t.spectral_ir_gain)
        .clamp(ev * t.spectral_vis_min_scale, t.spectral_vis_max);
    *opacity *=
        spectral_visibility * (clarity.alpha + ld.red * t.clarity_red_alpha_gain).clamp(0.0, 1.0);
    let srgba = dst_color
        .with_luminance(
            (l * ld.visible - ld.infrared - ethereal.hit_delta * t.hit_luma_penalty)
                .clamp(0.0, 1.0),
        )
        .to_srgba();

    // FEEL-INVARIANT: Cube-root on hit/miss delta gives an immediate punchy flash on small
    // repellent interactions without blowing out sustained exposure.
    let k_hit = (ethereal.hit_delta + ethereal.miss_delta)
        .clamp(0.0, 1.0)
        .cbrt();
    *opacity = *opacity * (1.0 - k_hit) + orig_opacity.cbrt() * k_hit;

    let mut final_color = srgba
        .with_red(r * ld.visible + ethereal.miss_delta / t.miss_red_divisor)
        .with_green(g * ld.visible + e_uv + ethereal.miss_delta / t.miss_green_divisor)
        .with_blue(srgba.blue);

    if rl_strength > 0.0 && !(ethereal.warning_active || ethereal.threat_active) {
        final_color = apply_rl_darkroom_silhouette(final_color, opacity, rl_strength, t);
    }

    if ethereal.warning_active || ethereal.threat_active {
        final_color = apply_hunt_warning_override(final_color, opacity, ethereal, elapsed, t);
    }
    *dst_color = final_color.into();
    let target_luma = (dst_color.luminance() - e_infra / t.infra_luma_divisor).clamp(0.0, 1.0);
    *dst_color = if target_luma <= 0.0 || dst_color.luminance() <= 0.0 {
        Color::srgba(0.0, 0.0, 0.0, final_color.alpha)
    } else {
        dst_color.with_luminance(target_luma)
    };
}

#[inline]
fn ecto_night_vision_drive(ld: &LightData, evidence_visibility: f32, t: &EctoTuning) -> f32 {
    // FEEL-INVARIANT: Combines cbrt(UV) sensitivity with cubic visible-vs-IR contrast so breaches
    // shimmer faintly under UV while washing out under strong infrared night-vision.
    ld.ultraviolet.cbrt() / t.uv_cbrt_divisor * evidence_visibility
        - ld.infrared * t.infrared_penalty_gain
        + (evidence_visibility / t.vis_base_divisor + ld.visible * evidence_visibility
            - ld.infrared)
            .powi(3)
}

#[inline]
fn ecto_breach_oscillation(elapsed: f32, t: &EctoTuning) -> f32 {
    // FEEL-INVARIANT: Biased tanh(10*sin + 8) produces a long "open" plateau with brief sharp
    // dips, making breaches linger visibly before flickering.
    ((elapsed * t.breach_osc_freq).sin() * t.breach_osc_scale + t.breach_osc_bias).tanh()
        * t.breach_osc_amp
        + t.breach_osc_offset
}

pub(crate) fn apply_ecto_visuals<D: DifficultySettings>(
    ld: &LightData,
    difficulty: &D,
    elapsed: f32,
    opacity: &mut f32,
    dst_color: &mut Color,
    visibility_at_pos: f32,
    mut rng: impl Rng,
) {
    let t = &EctoTuning::DEFAULT;
    let ev = difficulty.evidence_visibility();
    let e_nv = ecto_night_vision_drive(ld, ev, t);
    *opacity *= ((dst_color.luminance() / t.luma_divisor) + e_nv / t.e_nv_opacity_divisor)
        .clamp(0.0, t.opacity_max);
    // FEEL-INVARIANT: Cube-root lifts low-opacity breach edges to remain legible in dark corners.
    *opacity = opacity.min(visibility_at_pos).cbrt();
    let l = dst_color.luminance();
    let rnd_f = rng.random_range(-1.0..1.0_f32).powi(3);
    // Make the breach oscilate to increase visibility:
    let osc1 = ecto_breach_oscillation(elapsed, t);

    *dst_color = dst_color
        .with_luminance(((l * (ld.visible - ld.infrared) + e_nv) * osc1).clamp(0.0, t.luma_max));
    let lin_dst_color = dst_color.to_linear();

    *dst_color = lin_dst_color
        .with_green(
            lin_dst_color.green
                + ld.ultraviolet
                    * ev
                    * (t.uv_green_offset - osc1 + rnd_f / t.uv_green_jitter_divisor),
        )
        .with_red(
            lin_dst_color.red
                + ld.ultraviolet
                    * ev
                    * t.uv_red_gain
                    * (t.uv_red_offset - osc1 + rnd_f / t.uv_red_jitter_divisor),
        )
        .into();
}

#[inline]
fn sample_weighted_miasma_pressure(pos: &Position, miasma: &MiasmaGrid, distance_eps: f32) -> f32 {
    let bpos = pos.to_board_position();
    let mut total_pressure = 0.0;
    let mut total_weight = 0.0;

    for dx in -1..=1 {
        for dy in -1..=1 {
            let neighbor_pos = BoardPosition {
                x: bpos.x + dx,
                y: bpos.y + dy,
                z: bpos.z,
            };

            if let Some(neighbor_pressure) = miasma.pressure_field.get(neighbor_pos.ndidx()) {
                let neighbor_center = neighbor_pos.to_position_center();
                let distance = pos.distance(&neighbor_center);
                let weight = (distance + distance_eps).recip();

                total_pressure += neighbor_pressure * weight;
                total_weight += weight;
            }
        }
    }

    if total_weight > 0.0 {
        total_pressure / total_weight
    } else {
        0.0
    }
}

#[inline]
fn miasma_cloud_visibility(
    average_pressure: f32,
    visibility_factor: f32,
    life: f32,
    light_magnitude: f32,
    quality_factor: f32,
    t: &MiasmaCloudTuning,
) -> f32 {
    // FEEL-INVARIANT: sqrt(pressure) brings low miasma buildup into sight early, atan(light)
    // softly blooms fog under flashlights without blowing out, and low quality_factor slightly
    // boosts per-sprite opacity to compensate for fewer spawned particles.
    average_pressure.max(0.0).sqrt()
        * visibility_factor
        * life.clamp(0.0, 1.0)
        * (light_magnitude.atan() / t.light_atan_divisor + t.light_atan_bias)
        * (1.0 + (1.0 - quality_factor.clamp(t.quality_min, 1.0)) * t.quality_compensation_gain)
}

pub(crate) fn apply_miasma_cloud_visuals(
    miasma_sprite: &MiasmaSprite,
    pos: &Position,
    ld: &LightData,
    miasma: &MiasmaGrid,
    miasma_config: &MiasmaConfig,
    quality_factor: f32,
    dst_color: &mut Color,
    opacity: &mut f32,
) {
    let t = &MiasmaCloudTuning::DEFAULT;
    let average_pressure = sample_weighted_miasma_pressure(pos, miasma, t.neighbor_distance_eps);

    let miasma_visibility = miasma_cloud_visibility(
        average_pressure,
        miasma_config.miasma_visibility_factor,
        miasma_sprite.life,
        ld.magnitude(),
        quality_factor,
        t,
    );

    // FEEL-INVARIANT: sqrt(luminance) * 0.9 + 0.01 keeps fog sprites subtly visible in dim rooms
    // without crushing shadows or clipping highlights.
    *dst_color = dst_color.with_luminance(
        (dst_color.luminance().sqrt() * t.color_sqrt_luma_gain + t.color_luma_floor)
            .clamp(0.0, 1.0),
    );
    *opacity = opacity.max(0.0);
    *opacity *= miasma_visibility.clamp(0.0, t.miasma_vis_max)
        * miasma_sprite.visibility
        * (dst_color.luminance().sqrt() * t.opacity_sqrt_luma_gain + t.opacity_luma_bias);
}

#[inline]
fn step_alpha_clamped_with(
    opacity: f32,
    prev_a: f32,
    smooth_a: f32,
    map_alpha: f32,
    t: &AlphaRampTuning,
) -> f32 {
    // FEEL-INVARIANT: Fixed-step snap/nudge (`snap_delta = 0.01`) eliminates asymptotic IIR tail
    // crawl so tiles settle crisply onto target alpha without lingering at 0.005 off.
    let f_a = 1.0 / (1.0 + smooth_a);

    let next_a = opacity * f_a + prev_a * (1.0 - f_a);
    let new_a = if (next_a - opacity).abs() < t.snap_delta {
        opacity
    } else {
        next_a - t.snap_delta * (next_a - opacity).signum()
    };

    (new_a * map_alpha).clamp(0.0, 1.0)
}

pub(crate) fn step_alpha_clamped(
    opacity: f32,
    prev_a: f32,
    smooth_a: f32,
    _is_special: bool,
    map_alpha: f32,
) -> f32 {
    step_alpha_clamped_with(
        opacity,
        prev_a,
        smooth_a,
        map_alpha,
        &AlphaRampTuning::DEFAULT,
    )
}

pub(crate) fn apply_emissive_visuals(
    emissive: &Emissive,
    ld_abs: &LightData,
    elapsed: f32,
    visibility: f32,
    dst_color: &mut Color,
) {
    let mut boost = emissive.intensity;
    if emissive.pulse_speed > 0.0 {
        boost *= (elapsed * emissive.pulse_speed).sin() * 0.15 + 0.85;
    }
    // Phosphorescence/Fluorescence: Stimulus in, light out.
    boost += ld_abs.magnitude() * emissive.light_reactivity;

    // Apply visibility to the final boost.
    // If we can't see the tile, we can't see its emission.
    boost *= visibility;

    let mut dcl = dst_color.to_linear();
    let ecl = emissive.color.to_linear();

    dcl.red += ecl.red * boost;
    dcl.green += ecl.green * boost;
    dcl.blue += ecl.blue * boost;

    *dst_color = dcl.into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use undifficulty_core::difficulty::Difficulty;

    fn red_torch_light(red: f32) -> LightData {
        LightData {
            red,
            ..Default::default()
        }
    }

    #[test]
    fn non_rl_ghost_under_red_torch_keeps_misty_visibility_without_ink_boost() {
        let ethereal = Ethereal::default();
        let clarity = SpectralClarity {
            alpha: 0.2,
            rl: 0.0,
            ..Default::default()
        };
        let mut opacity = 0.5;
        let mut color = Color::srgba(0.8, 0.8, 0.8, 1.0);

        apply_ethereal_visuals(
            &ethereal,
            Some(&clarity),
            &red_torch_light(0.1),
            &Difficulty::StandardChallenge,
            1.0,
            &mut opacity,
            &mut color,
        );

        assert!(opacity > 0.0 && opacity < 0.85, "got opacity={opacity}");
    }

    #[test]
    fn rl_ghost_under_red_torch_blends_to_ink_black_with_high_opacity() {
        let ethereal = Ethereal::default();
        let clarity = SpectralClarity {
            alpha: 0.2,
            rl: 1.0,
            ..Default::default()
        };
        let mut opacity = 0.3;
        let mut color = Color::srgba(0.8, 0.8, 0.8, 1.0);

        apply_ethereal_visuals(
            &ethereal,
            Some(&clarity),
            &red_torch_light(0.1),
            &Difficulty::StandardChallenge,
            1.0,
            &mut opacity,
            &mut color,
        );

        let srgba = color.to_srgba();
        assert!(
            srgba.red <= 0.05,
            "expected ink-black red, got {}",
            srgba.red
        );
        assert!(
            srgba.green <= 0.05,
            "expected ink-black green, got {}",
            srgba.green
        );
        assert!(
            srgba.blue <= 0.05,
            "expected ink-black blue, got {}",
            srgba.blue
        );
        assert!((0.88..=0.96).contains(&opacity), "got opacity={opacity}");
    }

    #[test]
    fn hunt_warning_override_stays_bright_red_even_with_rl_clarity() {
        let ethereal = Ethereal {
            threat_active: true,
            ..Default::default()
        };
        let clarity = SpectralClarity {
            alpha: 0.2,
            rl: 1.0,
            ..Default::default()
        };
        let mut opacity = 0.2;
        let mut color = Color::srgba(0.5, 0.5, 0.5, 1.0);

        apply_ethereal_visuals(
            &ethereal,
            Some(&clarity),
            &red_torch_light(0.1),
            &Difficulty::StandardChallenge,
            1.0,
            &mut opacity,
            &mut color,
        );

        let srgba = color.to_srgba();
        assert!(
            srgba.red > 0.6 && srgba.red > srgba.green * 3.0 && srgba.red > srgba.blue * 3.0,
            "expected bright red hunt override, got {:?}",
            srgba
        );
        assert!(opacity >= 0.9, "got opacity={opacity}");
    }

    use ndarray::Array3;
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    fn assert_close(label: &str, actual: f32, expected: f32) {
        let diff = (actual - expected).abs();
        assert!(
            diff <= 1e-6,
            "{label}: expected {expected:.9}, got {actual:.9} (diff={diff:.9})"
        );
    }

    fn assert_color_srgba_close(label: &str, color: Color, expected: [f32; 4]) {
        let s = color.to_srgba();
        assert_close(&format!("{label}.r"), s.red, expected[0]);
        assert_close(&format!("{label}.g"), s.green, expected[1]);
        assert_close(&format!("{label}.b"), s.blue, expected[2]);
        assert_close(&format!("{label}.a"), s.alpha, expected[3]);
    }

    fn make_miasma_sprite(life: f32, visibility: f32) -> MiasmaSprite {
        MiasmaSprite {
            base_position: Position::default(),
            radius: 0.5,
            angular_speed: 1.0,
            phase: 0.0,
            noise_offset_x: 0.0,
            noise_offset_y: 0.0,
            visibility,
            time_alive: 1.0,
            despawn: false,
            life,
            vel_speed: 1.0,
            direction: Vec2::ZERO,
            base_scale: 1.0,
            agitation: 0.0,
        }
    }

    #[test]
    fn golden_update_spectral_influence_charge_decay_and_saturation() {
        let mut si = SpectralInfluence {
            uv_charge: 0.1,
            red_charge: 0.8,
            ir_charge: 0.5,
            ..Default::default()
        };
        let ld = LightData {
            visible: 0.3,
            red: 0.1,
            infrared: 0.5,
            ultraviolet: 0.9,
        };
        update_spectral_influence(&mut si, &ld, 0.25);
        assert_close("uv_charge", si.uv_charge, 0.276_959_36);
        assert_close("red_charge", si.red_charge, 0.357_515_63);
        assert_close("ir_charge", si.ir_charge, 0.5);

        // Large dt saturation check
        update_spectral_influence(&mut si, &ld, 10.0);
        assert_close("uv_sat", si.uv_charge, 0.899_971_66);
        assert_close("red_sat", si.red_charge, 0.099_999_994);
        assert_close("ir_sat", si.ir_charge, 0.5);
    }

    #[test]
    fn golden_apply_ir_visuals_dark_threshold_suppressed_and_saturated() {
        let insensitive = SpectralInfluence::default();
        let mut op = 0.42;
        apply_ir_visuals(
            &insensitive,
            &LightData {
                infrared: 1.0,
                ..Default::default()
            },
            0.8,
            &mut op,
        );
        assert_close("ir_insensitive", op, 0.42);

        // Thresholded active in darkroom (visible < 0.5, ir > 0.1, ir_ratio > threshold)
        let si_thresh = SpectralInfluence::default().with_infrared(1.5, Some(0.4));
        let mut op_active = 0.2;
        apply_ir_visuals(
            &si_thresh,
            &LightData {
                visible: 0.2,
                red: 0.05,
                infrared: 0.8,
                ultraviolet: 0.0,
            },
            0.9,
            &mut op_active,
        );
        assert_close("ir_thresh_active", op_active, 0.060_300_723);

        // Suppressed by visible >= 0.5
        let mut op_vis_suppressed = 0.75;
        apply_ir_visuals(
            &si_thresh,
            &LightData {
                visible: 0.5,
                infrared: 0.8,
                ..Default::default()
            },
            0.9,
            &mut op_vis_suppressed,
        );
        assert_close("ir_vis_suppressed", op_vis_suppressed, 0.0);

        // Below ratio threshold
        let mut op_below_ratio = 0.75;
        apply_ir_visuals(
            &si_thresh,
            &LightData {
                visible: 0.3,
                red: 2.0,
                infrared: 0.3,
                ultraviolet: 0.0,
            },
            0.9,
            &mut op_below_ratio,
        );
        assert_close("ir_below_ratio", op_below_ratio, 0.0);

        // Unthresholded saturation clamp to 1.0
        let si_unthresh = SpectralInfluence::default().with_infrared(2.0, None);
        let mut op_sat = 0.2;
        apply_ir_visuals(
            &si_unthresh,
            &LightData {
                infrared: 4.0,
                ..Default::default()
            },
            1.0,
            &mut op_sat,
        );
        assert_close("ir_unthresh_sat", op_sat, 1.0);
    }

    #[test]
    fn golden_apply_ethereal_visuals_all_regimes() {
        // 1. Dark
        let eth_dark = Ethereal::default();
        let clarity_dark = SpectralClarity {
            uv: 0.5,
            rl: 0.5,
            alpha: 0.7,
        };
        let mut op_dark = 0.6;
        let mut col_dark = Color::srgba(0.6, 0.7, 0.8, 1.0);
        apply_ethereal_visuals(
            &eth_dark,
            Some(&clarity_dark),
            &LightData::default(),
            &Difficulty::StandardChallenge,
            1.25,
            &mut op_dark,
            &mut col_dark,
        );
        assert_close("eth_dark.opacity", op_dark, 0.210_000_01);
        let dark_srgba = col_dark.to_srgba();
        // Pure black must stay finite black instead of dividing 0/0 -> NaN in Bevy's with_luminance.
        assert_eq!(dark_srgba.red, 0.0);
        assert_eq!(dark_srgba.green, 0.0);
        assert_eq!(dark_srgba.blue, 0.0);
        assert_close("eth_dark.color.a", dark_srgba.alpha, 1.0);

        // 1b. Dim darkroom (non-zero visible floor avoids 0/0 luminance division)
        let mut op_dim = 0.6;
        let mut col_dim = Color::srgba(0.6, 0.7, 0.8, 1.0);
        apply_ethereal_visuals(
            &eth_dark,
            Some(&clarity_dark),
            &LightData {
                visible: 0.005,
                ..Default::default()
            },
            &Difficulty::StandardChallenge,
            1.25,
            &mut op_dim,
            &mut col_dim,
        );
        assert_close("eth_dim.opacity", op_dim, 0.210_000_01);
        assert_color_srgba_close(
            "eth_dim.color",
            col_dim,
            [0.000_167_633, 0.000_196_475, 0.000_270_142, 1.0],
        );

        // 2. UV
        let eth_uv = Ethereal {
            warp: 1.5,
            hit_delta: 0.1,
            miss_delta: 0.2,
            ..Default::default()
        };
        let clarity_uv = SpectralClarity {
            uv: 0.9,
            rl: 0.0,
            alpha: 0.8,
        };
        let mut op_uv = 0.75;
        let mut col_uv = Color::srgba(0.4, 0.5, 0.6, 1.0);
        apply_ethereal_visuals(
            &eth_uv,
            Some(&clarity_uv),
            &LightData {
                visible: 0.05,
                ultraviolet: 0.8,
                ..Default::default()
            },
            &Difficulty::StandardChallenge,
            2.1,
            &mut op_uv,
            &mut col_uv,
        );
        assert_close("eth_uv.opacity", op_uv, 0.805_416_1);
        assert_color_srgba_close(
            "eth_uv.color",
            col_uv,
            [0.001_021_516, 0.999_999_94, 0.0, 1.0],
        );

        // 3. RL darkroom
        let eth_rl = Ethereal::default();
        let clarity_rl = SpectralClarity {
            uv: 0.0,
            rl: 0.85,
            alpha: 0.3,
        };
        let mut op_rl = 0.25;
        let mut col_rl = Color::srgba(0.8, 0.8, 0.8, 1.0);
        apply_ethereal_visuals(
            &eth_rl,
            Some(&clarity_rl),
            &LightData {
                visible: 0.02,
                red: 0.12,
                ..Default::default()
            },
            &Difficulty::StandardChallenge,
            0.75,
            &mut op_rl,
            &mut col_rl,
        );
        assert_close("eth_rl.opacity", op_rl, 0.96);
        assert_color_srgba_close(
            "eth_rl.color",
            col_rl,
            [0.001_547_988, 0.000_773_994, 0.001_547_988, 1.0],
        );

        // 4. Hunt warning override (takes precedence over RL)
        let eth_warn = Ethereal {
            warning_active: true,
            warning_intensity: 0.35,
            ..Default::default()
        };
        let clarity_hunt = SpectralClarity {
            rl: 1.0,
            alpha: 0.2,
            ..Default::default()
        };
        let mut op_warn = 0.2;
        let mut col_warn = Color::srgba(0.5, 0.5, 0.5, 1.0);
        apply_ethereal_visuals(
            &eth_warn,
            Some(&clarity_hunt),
            &LightData {
                red: 0.1,
                ..Default::default()
            },
            &Difficulty::StandardChallenge,
            0.6,
            &mut op_warn,
            &mut col_warn,
        );
        assert_close("eth_warn.opacity", op_warn, 0.9);
        assert_color_srgba_close("eth_warn.color", col_warn, [0.455_114_96, 0.0, 0.0, 1.0]);

        // 5. Hunt threat override
        let eth_threat = Ethereal {
            threat_active: true,
            ..Default::default()
        };
        let mut op_threat = 0.35;
        let mut col_threat = Color::srgba(0.4, 0.6, 0.5, 1.0);
        apply_ethereal_visuals(
            &eth_threat,
            Some(&clarity_hunt),
            &LightData {
                visible: 0.3,
                red: 0.2,
                infrared: 0.1,
                ..Default::default()
            },
            &Difficulty::StandardChallenge,
            0.4,
            &mut op_threat,
            &mut col_threat,
        );
        assert_close("eth_threat.opacity", op_threat, 0.9);
        assert_color_srgba_close(
            "eth_threat.color",
            col_threat,
            [0.382_230_9, 0.002_982_242, 0.001_060_269, 1.0],
        );

        // 6. Saturation
        let eth_sat = Ethereal {
            warp: 5.0,
            hit_delta: 0.8,
            miss_delta: 0.7,
            ..Default::default()
        };
        let clarity_sat = SpectralClarity {
            uv: 1.5,
            rl: 1.5,
            alpha: 1.0,
        };
        let mut op_sat = 1.0;
        let mut col_sat = Color::srgba(1.0, 0.9, 0.8, 1.0);
        apply_ethereal_visuals(
            &eth_sat,
            Some(&clarity_sat),
            &LightData {
                visible: 1.0,
                red: 1.0,
                infrared: 1.0,
                ultraviolet: 1.0,
            },
            &Difficulty::MasterChallenge,
            3.5,
            &mut op_sat,
            &mut col_sat,
        );
        assert_close("eth_sat.opacity", op_sat, 1.0);
        assert_color_srgba_close("eth_sat.color", col_sat, [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn golden_apply_ecto_visuals_dark_breach_and_saturation() {
        // 1. Dark
        let mut op_dark = 0.7;
        let mut col_dark = Color::srgba(0.5, 0.6, 0.7, 1.0);
        apply_ecto_visuals(
            &LightData::default(),
            &Difficulty::StandardChallenge,
            0.5,
            &mut op_dark,
            &mut col_dark,
            0.85,
            StdRng::seed_from_u64(101),
        );
        assert_close("ecto_dark.opacity", op_dark, 0.475_478_83);
        assert_color_srgba_close(
            "ecto_dark.color",
            col_dark,
            [0.002_041_474, 0.003_038_224, 0.004_272_807, 1.0],
        );

        // 2. UV breach
        let mut op_uv = 0.8;
        let mut col_uv = Color::srgba(0.3, 0.5, 0.4, 1.0);
        apply_ecto_visuals(
            &LightData {
                visible: 0.2,
                ultraviolet: 0.9,
                infrared: 0.05,
                ..Default::default()
            },
            &Difficulty::StandardChallenge,
            1.7,
            &mut op_uv,
            &mut col_uv,
            0.95,
            StdRng::seed_from_u64(202),
        );
        assert_close("ecto_uv.opacity", op_uv, 0.403_370_6);
        assert_color_srgba_close("ecto_uv.color", col_uv, [0.668_940_9, 0.518_395, 0.0, 1.0]);

        // 3. IR / saturation
        let mut op_sat = 1.0;
        let mut col_sat = Color::srgba(0.9, 0.8, 0.7, 1.0);
        apply_ecto_visuals(
            &LightData {
                visible: 1.0,
                red: 0.5,
                infrared: 0.8,
                ultraviolet: 1.0,
            },
            &Difficulty::HardChallenge,
            3.1,
            &mut op_sat,
            &mut col_sat,
            0.4,
            StdRng::seed_from_u64(303),
        );
        assert_close("ecto_sat.opacity", op_sat, 0.0);
        assert_color_srgba_close(
            "ecto_sat.color",
            col_sat,
            [0.590_082_6, 0.492_623_15, 0.0, 1.0],
        );
    }

    #[test]
    fn golden_apply_miasma_cloud_visuals_dark_neighborhood_and_saturation() {
        let config = MiasmaConfig::default();

        // 1. Dark / zero pressure
        let grid_dark = MiasmaGrid {
            pressure_field: Array3::zeros((4, 4, 1)),
            ..Default::default()
        };
        let sprite_dark = make_miasma_sprite(1.0, 0.9);
        let pos = Position {
            x: 1.25,
            y: 1.35,
            z: 0.0,
            visual_priority: 0.0,
        };
        let mut col_dark = Color::srgba(0.5, 0.6, 0.7, 1.0);
        let mut op_dark = 0.8;
        apply_miasma_cloud_visuals(
            &sprite_dark,
            &pos,
            &LightData::default(),
            &grid_dark,
            &config,
            1.0,
            &mut col_dark,
            &mut op_dark,
        );
        assert_close("miasma_dark.opacity", op_dark, 0.0);
        assert_color_srgba_close(
            "miasma_dark.color",
            col_dark,
            [0.429_962_64, 0.517_343_34, 0.604_723_93, 1.0],
        );

        // 2. Active 3x3 pressure neighborhood with varying distances
        let mut grid_active = MiasmaGrid {
            pressure_field: Array3::zeros((4, 4, 1)),
            ..Default::default()
        };
        grid_active.pressure_field[(0, 0, 0)] = 10.0;
        grid_active.pressure_field[(1, 0, 0)] = 25.0;
        grid_active.pressure_field[(2, 0, 0)] = 5.0;
        grid_active.pressure_field[(0, 1, 0)] = 30.0;
        grid_active.pressure_field[(1, 1, 0)] = 80.0;
        grid_active.pressure_field[(2, 1, 0)] = 40.0;
        grid_active.pressure_field[(0, 2, 0)] = 15.0;
        grid_active.pressure_field[(1, 2, 0)] = 60.0;
        grid_active.pressure_field[(2, 2, 0)] = 20.0;

        let sprite_active = make_miasma_sprite(0.85, 0.9);
        let mut col_active = Color::srgba(0.4, 0.5, 0.6, 1.0);
        let mut op_active = 0.75;
        apply_miasma_cloud_visuals(
            &sprite_active,
            &pos,
            &LightData {
                visible: 0.4,
                ultraviolet: 0.3,
                ..Default::default()
            },
            &grid_active,
            &config,
            0.75,
            &mut col_active,
            &mut op_active,
        );
        assert_close("miasma_active.opacity", op_active, 0.083_709_106);
        assert_color_srgba_close(
            "miasma_active.color",
            col_active,
            [0.339_368_55, 0.426_042_94, 0.512_717_4, 1.0],
        );

        // 3. Saturation / low quality factor clamp
        let grid_sat = MiasmaGrid {
            pressure_field: Array3::from_elem((4, 4, 1), 500.0),
            ..Default::default()
        };
        let sprite_sat = make_miasma_sprite(1.5, 1.0);
        let mut col_sat = Color::srgba(0.9, 0.8, 0.7, 1.0);
        let mut op_sat = 1.0;
        apply_miasma_cloud_visuals(
            &sprite_sat,
            &pos,
            &LightData {
                visible: 2.0,
                red: 1.5,
                infrared: 1.0,
                ultraviolet: 2.0,
            },
            &grid_sat,
            &config,
            0.05,
            &mut col_sat,
            &mut op_sat,
        );
        assert_close("miasma_sat.opacity", op_sat, 0.605_621_46);
        assert_color_srgba_close(
            "miasma_sat.color",
            col_sat,
            [0.800_340_83, 0.710_776_3, 0.621_211_8, 1.0],
        );
    }

    #[test]
    fn golden_step_alpha_clamped_snap_ramps_and_saturation() {
        assert_close(
            "alpha_snap",
            step_alpha_clamped(0.50, 0.505, 1.0, false, 0.8),
            0.4,
        );
        assert_close(
            "alpha_ramp_up",
            step_alpha_clamped(0.9, 0.1, 2.0, false, 1.0),
            0.376_666_67,
        );
        assert_close(
            "alpha_ramp_down",
            step_alpha_clamped(0.1, 0.9, 2.0, true, 1.0),
            0.623_333_33,
        );
        assert_close(
            "alpha_sat_high",
            step_alpha_clamped(2.0, 2.0, 0.0, false, 1.2),
            1.0,
        );
        assert_close(
            "alpha_sat_low",
            step_alpha_clamped(-0.5, -0.5, 0.0, false, 1.0),
            0.0,
        );
    }
}
