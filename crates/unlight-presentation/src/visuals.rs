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

pub(crate) fn apply_ethereal_visuals<D: DifficultySettings>(
    ethereal: &Ethereal,
    spectral_clarity: Option<&SpectralClarity>,
    ld: &LightData,
    difficulty: &D,
    elapsed: f32,
    opacity: &mut f32,
    dst_color: &mut Color,
) {
    let orig_opacity = *opacity;

    // Make the ghost oscilate to increase visibility:
    let osc1 = (elapsed * 1.0 * difficulty.evidence_visibility()).sin() * 0.25 + 0.75;
    let osc2 = (elapsed * 1.15 * difficulty.evidence_visibility()).cos() * 0.5 + 0.5;
    *opacity =
        opacity.min(osc1 + 0.2) / (1.0 + ethereal.warp / 5.0) * difficulty.evidence_visibility();
    let l = (dst_color.luminance() + osc2) / 2.0;
    *dst_color = dst_color.with_luminance(l);
    let r = dst_color.to_srgba().red;
    let g = dst_color.to_srgba().green;
    let clarity = spectral_clarity.cloned().unwrap_or_default();
    let e_uv = ld.ultraviolet * 13.0 * clarity.uv.max(0.0);
    let e_rl_raw = (ld.red * 52.0 * clarity.rl.max(0.0)).clamp(0.0, 1.5);
    let rl_strength = (ld.red * 52.0 * clarity.rl.max(0.0)).clamp(0.0, 1.0);
    let e_infra = (ld.infrared * 1.1 * difficulty.evidence_visibility()).sqrt();
    let f = (ld.visible * difficulty.evidence_visibility() * 0.5 + ld.infrared * 4.0)
        .clamp(0.001, 0.999);
    *opacity = *opacity * f + orig_opacity * (1.0 - f);
    let spectral_visibility =
        (0.5 + e_uv + e_rl_raw + ld.ultraviolet * 2.0 + ld.red * 10.0 + ld.infrared * 2.0)
            .clamp(difficulty.evidence_visibility() * 0.1, 1.0);
    *opacity *= spectral_visibility * (clarity.alpha + ld.red * 2.0).clamp(0.0, 1.0);
    let srgba = dst_color
        .with_luminance((l * ld.visible - ld.infrared - ethereal.hit_delta * 3.0).clamp(0.0, 1.0))
        .to_srgba();

    let k_hit = (ethereal.hit_delta + ethereal.miss_delta)
        .clamp(0.0, 1.0)
        .cbrt();
    *opacity = *opacity * (1.0 - k_hit) + orig_opacity.cbrt() * k_hit;

    let mut final_color = srgba
        .with_red(r * ld.visible + ethereal.miss_delta / 2.0)
        .with_green(g * ld.visible + e_uv + ethereal.miss_delta / 2.5)
        .with_blue(srgba.blue);

    if rl_strength > 0.0 && !(ethereal.warning_active || ethereal.threat_active) {
        // Darkroom ink-black silhouette for RLPresence ghosts under Red Torch.
        let ink_r = 0.02_f32;
        let ink_g = 0.01_f32;
        let ink_b = 0.02_f32;
        final_color = final_color
            .with_red(final_color.red * (1.0 - rl_strength) + ink_r * rl_strength)
            .with_green(final_color.green * (1.0 - rl_strength) + ink_g * rl_strength)
            .with_blue(final_color.blue * (1.0 - rl_strength) + ink_b * rl_strength);
        let target_opacity = 0.88 + 0.08 * rl_strength;
        *opacity = opacity.max(target_opacity * rl_strength);
    }

    if ethereal.warning_active || ethereal.threat_active {
        // Make the ghost bright red and pulsing during a hunt/warning
        let pulse = (elapsed * 8.0).sin() * 0.5 + 0.5;
        let base_intensity = if ethereal.threat_active {
            1.0
        } else {
            ethereal.warning_intensity
        };
        let intensity = base_intensity.max(0.5) + pulse * 0.2;

        final_color = final_color.with_red((final_color.red + intensity).max(1.0));
        final_color = final_color.with_green(final_color.green * 0.2);
        final_color = final_color.with_blue(final_color.blue * 0.2);

        *opacity = opacity.max(0.9);
    }
    *dst_color = final_color.into();
    *dst_color = dst_color.with_luminance((dst_color.luminance() - e_infra / 2.0).clamp(0.0, 1.0));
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
    let e_nv = ld.ultraviolet.cbrt() / 10.0 * difficulty.evidence_visibility() - ld.infrared * 3.0
        + (difficulty.evidence_visibility() / 7.0 + ld.visible * difficulty.evidence_visibility()
            - ld.infrared)
            .powi(3);
    *opacity *= ((dst_color.luminance() / 2.0) + e_nv / 4.0).clamp(0.0, 0.9);
    *opacity = opacity.min(visibility_at_pos).cbrt();
    let l = dst_color.luminance();
    let rnd_f = rng.random_range(-1.0..1.0_f32).powi(3);
    // Make the breach oscilate to increase visibility:
    let osc1 = ((elapsed * 0.92).sin() * 10.0 + 8.0).tanh() * 0.5 + 0.5;

    *dst_color =
        dst_color.with_luminance(((l * (ld.visible - ld.infrared) + e_nv) * osc1).clamp(0.0, 0.99));
    let lin_dst_color = dst_color.to_linear();

    *dst_color = lin_dst_color
        .with_green(
            lin_dst_color.green
                + ld.ultraviolet * difficulty.evidence_visibility() * (1.3 - osc1 + rnd_f / 14.0),
        )
        .with_red(
            lin_dst_color.red
                + ld.ultraviolet
                    * difficulty.evidence_visibility()
                    * 1.2
                    * (1.4 - osc1 + rnd_f / 24.0),
        )
        .into();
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
                let weight = (distance + 0.1).recip();

                total_pressure += neighbor_pressure * weight;
                total_weight += weight;
            }
        }
    }

    let average_pressure = if total_weight > 0.0 {
        total_pressure / total_weight
    } else {
        0.0
    };

    let miasma_visibility = average_pressure.max(0.0).sqrt()
        * miasma_config.miasma_visibility_factor
        * miasma_sprite.life.clamp(0.0, 1.0)
        * (ld.magnitude().atan() / 1.1 + 0.4)
        * (1.0 + (1.0 - quality_factor.clamp(0.1, 1.0)) * 0.35);

    *dst_color =
        dst_color.with_luminance((dst_color.luminance().sqrt() * 0.9 + 0.01).clamp(0.0, 1.0));
    *opacity = opacity.max(0.0);
    *opacity *= miasma_visibility.clamp(0.0, 0.8)
        * miasma_sprite.visibility
        * (dst_color.luminance().sqrt() * 0.8 + 0.2);
}

pub(crate) fn step_alpha_clamped(
    opacity: f32,
    prev_a: f32,
    smooth_a: f32,
    _is_special: bool,
    map_alpha: f32,
) -> f32 {
    const A_DELTA: f32 = 0.01;
    let f_a = 1.0 / (1.0 + smooth_a);

    let next_a = opacity * f_a + prev_a * (1.0 - f_a);
    let new_a = if (next_a - opacity).abs() < A_DELTA {
        opacity
    } else {
        next_a - A_DELTA * (next_a - opacity).signum()
    };

    (new_a * map_alpha).clamp(0.0, 1.0)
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
}
