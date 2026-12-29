use bevy::prelude::*;
use std::collections::HashMap;
use std::sync::OnceLock;
use unboard_core::components::physics::{FluidEmitter, ThermalEmitter};
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use unfog_core::components::MiasmaSource;
use unghost_core::components::logic::ghost_breach::GhostBreach;
use unghost_core::components::logic::ghost_sprite::{GhostBehaviorDynamics, GhostSprite};
use unghost_core::resources::haunt_state::HauntState;
use uninvestigation_core::evidence::Evidence;
use unmetrics_core::metrics::SendMetric;
use unnoise_core::perlin::{LONG_TERM_NOISE_FREQ, PerlinNoise, SHORT_TERM_NOISE_FREQ};
use unsoundfield_core::components::SoundFieldSource;
use unspatial_core::position::Position;

use crate::metrics;

/// How much slower (relative to the other dynamics properties) the
/// `rage_tendency_multiplier` noise should evolve. The raw noise time is divided
/// by this factor before sampling, so the rage-limit modulation drifts much
/// more gradually than clarity/visual dynamics.
const RAGE_TENDENCY_TIME_SCALE: f32 = 1.0 / 50.0;

/// Helper function to calculate a noise-based multiplier value
///
/// This function combines short-term and long-term noise values with given offsets,
/// normalizes them, combines them, applies power scaling, and clamps the result.
///
/// `time_scale` controls how fast this particular property evolves over time:
/// a value of `1.0` uses the base noise speed, while smaller values (e.g. `1.0 /
/// 50.0`) slow the evolution down proportionally.
fn calculate_noise_multiplier(
    noise_table: &PerlinNoise,
    elapsed_seconds: f32,
    offset_x: f32,
    offset_y: f32,
    power_scale: f32,
    time_scale: f32,
) -> f32 {
    let scaled_seconds = elapsed_seconds * time_scale;
    let short_term_noise = noise_table.get(
        scaled_seconds * SHORT_TERM_NOISE_FREQ + offset_x,
        scaled_seconds * LONG_TERM_NOISE_FREQ + offset_y,
    );
    let long_term_noise = noise_table.get(
        scaled_seconds * LONG_TERM_NOISE_FREQ + offset_x * -1.5,
        scaled_seconds * LONG_TERM_NOISE_FREQ * 0.1 + offset_y * 3.3,
    );
    let sum = (short_term_noise + long_term_noise) * 2.0;

    let combined_noise = sum.tanh() * 0.5 + 0.5;
    combined_noise.powf(power_scale) * 2.0 - 1.0 // Scale to [-1, 1]
}

fn update_ghost_behavior_dynamics_system(
    time: Res<Time>,
    difficulty: Res<CurrentDifficulty>,
    noise_table: Res<PerlinNoise>,
    mut query: Query<(&GhostSprite, &mut GhostBehaviorDynamics)>,
    mut report_time: Local<f32>,
) {
    let measure = metrics::GHOST_BEHAVIOR_DYNAMICS.time_measure();
    let elapsed_seconds = time.elapsed_secs();
    let evidence_visibility_recip = difficulty.0.evidence_visibility().recip();
    *report_time += time.delta_secs();
    for (ghost_sprite, mut dynamics) in query.iter_mut() {
        let agitation = compute_ghost_agitation(
            ghost_sprite.rage,
            ghost_sprite.rage_limit,
            ghost_sprite.hunt_target,
            ghost_sprite.hunt_warning_active,
            ghost_sprite.hunt_warning_intensity,
            ghost_sprite.pre_warning_timer,
        );
        let calm_factor = (ghost_sprite.calm_time_secs / 30.0).clamp(0.0, 1.0);

        // Iterate through all 8 actual Evidence enum variants
        for evidence_type in Evidence::all() {
            // Evidence::all() comes from enum_iterator trait
            let (offset_x, offset_y) = dynamics.noise_offsets.get_evidence_offsets(evidence_type);
            // Some evidences are easier than others, so this is to adjust and make it fair.
            // Lower values = evidence is more stable/easier to detect
            let ev_diff_mult = match evidence_type {
                Evidence::FreezingTemp => 0.1,
                Evidence::FloatingOrbs => 1.0,
                Evidence::UVEctoplasm => 1.0,
                Evidence::EMFLevel5 => 1.0,
                Evidence::EVPRecording => 1.0,
                Evidence::SpiritBox => 1.0,
                Evidence::RLPresence => 1.0,
                Evidence::CPM500 => 0.1,
            };
            let scaled_value = calculate_noise_multiplier(
                &noise_table,
                elapsed_seconds,
                offset_x,
                offset_y,
                evidence_visibility_recip * ev_diff_mult,
                1.0,
            );

            let is_owned = ghost_sprite.class.evidences().contains(&evidence_type);
            let final_clarity_value = apply_mood_clarity_bias(
                evidence_type,
                scaled_value,
                agitation,
                calm_factor,
                is_owned,
            );
            dynamics.set_clarity(evidence_type, final_clarity_value);
        }

        // Update visual_alpha_multiplier
        dynamics.visual_alpha_multiplier = calculate_noise_multiplier(
            &noise_table,
            elapsed_seconds,
            dynamics.noise_offsets.visual_alpha_multiplier_x,
            dynamics.noise_offsets.visual_alpha_multiplier_y,
            evidence_visibility_recip,
            1.0,
        );

        // Update rage_tendency_multiplier (moves much slower than the other
        // dynamics properties so the rage-limit modulation drifts gradually).
        dynamics.rage_tendency_multiplier = calculate_noise_multiplier(
            &noise_table,
            elapsed_seconds,
            dynamics.noise_offsets.rage_tendency_multiplier_x,
            dynamics.noise_offsets.rage_tendency_multiplier_y,
            evidence_visibility_recip,
            RAGE_TENDENCY_TIME_SCALE,
        );
        if *report_time > 10.0 {
            info!(
                "Dynamics: Frz:{:.2}, Orbs:{:.2}, UV:{:.2}, EMF:{:.2}, EVP:{:.2}, SprtBx:{:.2}, RL:{:.2}, CPM500:{:.2}, Alpha:{:.2}, Rage:{:.2}, agitation={agitation:.2} calm={calm_factor:.2}",
                dynamics.freezing_temp_clarity,
                dynamics.floating_orbs_clarity,
                dynamics.uv_ectoplasm_clarity,
                dynamics.emf_level5_clarity,
                dynamics.evp_recording_clarity,
                dynamics.spirit_box_clarity,
                dynamics.rl_presence_clarity,
                dynamics.cpm500_clarity,
                dynamics.visual_alpha_multiplier,
                dynamics.rage_tendency_multiplier
            );
            *report_time = 0.0;
        }
    }
    measure.end_ms();
}

fn sync_ghost_field_sources(
    haunt_state: Res<HauntState>,
    mut q_emitters: Query<(
        &mut ThermalEmitter,
        &mut FluidEmitter,
        &mut SoundFieldSource,
        Option<&GhostSprite>,
        Option<&GhostBreach>,
    )>,
) {
    let measure = metrics::GHOST_EMITTER_SYNC.time_measure();
    let freezing = haunt_state.ghost_dynamics.freezing_temp_clarity;
    let ghost_target_temp =
        uncommon_app_core::utils::temperature::celsius_to_kelvin(1.0 - 10.0 * freezing);
    let power = freezing * 0.5 + 0.5;

    const GHOST_MAX_POWER: f32 = 0.01;
    const BREACH_MAX_POWER: f32 = 10.0;

    for (mut thermal, mut fluid, mut sound, opt_ghost, opt_breach) in q_emitters.iter_mut() {
        if opt_ghost.is_none() && opt_breach.is_none() {
            continue;
        }
        thermal.target_temp = ghost_target_temp;
        if opt_ghost.is_some() {
            thermal.power = GHOST_MAX_POWER * power;
        } else {
            // It's the breach
            thermal.power = BREACH_MAX_POWER * power;
        }

        // Fluid emitter logic (based on existence currently)
        fluid.pressure = 1.0;

        // Sound emitter logic (volume)
        sound.volume = 1.0;
    }
    measure.end_ms();
}

/// Applies mood-based clarity bias to a base evidence noise value while
/// preserving the invariant that unowned evidences remain `<= 0.0`.
pub(crate) fn apply_mood_clarity_bias(
    evidence_type: Evidence,
    base_noise: f32,
    agitation: f32,
    calm_factor: f32,
    is_owned: bool,
) -> f32 {
    let agitation = agitation.clamp(0.0, 1.0);
    let calm_factor = calm_factor.clamp(0.0, 1.0);
    let biased_value = match evidence_type {
        Evidence::EMFLevel5 | Evidence::CPM500 | Evidence::RLPresence | Evidence::UVEctoplasm => {
            base_noise + 0.35 * agitation
        }
        Evidence::SpiritBox | Evidence::EVPRecording | Evidence::FloatingOrbs => {
            base_noise + 0.25 * (1.0 - agitation) + 0.25 * calm_factor - 0.25 * agitation
        }
        Evidence::FreezingTemp => base_noise + 0.15 * agitation,
    };
    let evidence_presence_max = if is_owned { 1.0 } else { 0.0 };
    biased_value.clamp(-1.0, evidence_presence_max)
}

pub(crate) fn force_high_agitation_env() -> bool {
    static FORCE: OnceLock<bool> = OnceLock::new();
    *FORCE.get_or_init(|| {
        std::env::var("UNHAUNTER_TEST_FORCE_HIGH_AGITATION")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    })
}

pub(crate) fn compute_ghost_agitation(
    rage: f32,
    rage_limit: f32,
    hunt_target: bool,
    hunt_warning_active: bool,
    hunt_warning_intensity: f32,
    pre_warning_timer: f32,
) -> f32 {
    let rage_tension = 10.0 / (rage_limit - rage).clamp(10.0, 10_000.0);
    if hunt_target {
        1.0
    } else if hunt_warning_active {
        hunt_warning_intensity.max(rage_tension).clamp(0.5, 1.0)
    } else if pre_warning_timer > 0.0 {
        rage_tension.max(0.75)
    } else {
        rage_tension.clamp(0.0, 1.0)
    }
}

pub(crate) fn hunt_force_scale(
    hunt_active: bool,
    warning_active: bool,
    warning_intensity: f32,
) -> f32 {
    if hunt_active {
        1.0
    } else if warning_active {
        warning_intensity.clamp(0.0, 1.0) * 0.35
    } else {
        0.0
    }
}

fn sync_ghost_miasma_source(
    time: Res<Time>,
    mut q_ghosts: Query<(Entity, &Position, &GhostSprite, &mut MiasmaSource)>,
    mut prev_motion: Local<HashMap<Entity, (Vec2, Vec2)>>,
) {
    const DIR_SMOOTH_TAU_SECS: f32 = 0.35;
    let dt = time.delta_secs();
    let dir_alpha = if dt > 0.0 {
        1.0 - (-dt / DIR_SMOOTH_TAU_SECS).exp()
    } else {
        0.0
    };

    let mut active_entities = Vec::new();
    for (entity, pos, ghost, mut source) in q_ghosts.iter_mut() {
        active_entities.push(entity);

        let pos_xy = pos.to_vec3().truncate();
        let (prev_pos, prev_dir) = prev_motion
            .get(&entity)
            .copied()
            .unwrap_or((pos_xy, Vec2::ZERO));
        let disp = pos_xy - prev_pos;
        let raw_dir = if disp.length_squared() > 1e-10 {
            disp.normalize()
        } else {
            Vec2::ZERO
        };
        let move_dir = prev_dir.lerp(raw_dir, dir_alpha);
        prev_motion.insert(entity, (pos_xy, move_dir));

        let escalation = crate::systems::ghost_ai::enrage::hunt_escalation_factor(ghost.hunt_count);
        let scale = hunt_force_scale(
            ghost.hunt_target,
            ghost.hunt_warning_active,
            ghost.hunt_warning_intensity,
        );
        let hunt_emit_mult = 1.0 + 11.0 * scale;
        source.emission_rate = 45.0 * escalation * hunt_emit_mult;

        let hunt_force_mult = 1.0 + 24.0 * scale;
        source.repel_strength = 0.5 * hunt_force_mult;
        source.repel_radius = 5.0;

        let warp_mult = 1.0 + (ghost.warp / 10.0).clamp(0.0, 3.0);
        source.directional_push = move_dir * (0.5 * hunt_force_mult * warp_mult);
        source.directional_radius = 8.0;

        source.attract_strength = 0.01 * hunt_force_mult;
        source.attract_min_radius = 15.0;

        let mut agitation = compute_ghost_agitation(
            ghost.rage,
            ghost.rage_limit,
            ghost.hunt_target,
            ghost.hunt_warning_active,
            ghost.hunt_warning_intensity,
            ghost.pre_warning_timer,
        );
        if force_high_agitation_env() {
            agitation = agitation.max(0.85);
        }
        source.agitation = agitation;
        source.agitation_radius = 14.0;
    }

    prev_motion.retain(|entity, _| active_entities.contains(entity));
}

pub(crate) fn app_setup(app: &mut bevy::prelude::App) {
    app.add_systems(
        bevy::prelude::Update,
        (
            update_ghost_behavior_dynamics_system
                .run_if(resource_exists::<unreplicon_core::resources::AuthorityRole>),
            sync_ghost_field_sources,
            sync_ghost_miasma_source,
        )
            .chain(),
    );
}

#[cfg(test)]
mod tests {
    use super::{
        apply_mood_clarity_bias, calculate_noise_multiplier, compute_ghost_agitation,
        hunt_force_scale,
    };
    use std::collections::HashSet;
    use uninvestigation_core::evidence::Evidence;
    use unnoise_core::perlin::{LONG_TERM_NOISE_FREQ, PerlinNoise, SHORT_TERM_NOISE_FREQ};

    #[test]
    fn hunt_force_scale_ramps_during_warning_and_peaks_on_hunt() {
        assert_eq!(hunt_force_scale(false, false, 0.0), 0.0);
        assert_eq!(hunt_force_scale(false, false, 1.0), 0.0);

        let w0 = hunt_force_scale(false, true, 0.0);
        let w_mid = hunt_force_scale(false, true, 0.5);
        let w_max = hunt_force_scale(false, true, 1.0);
        assert_eq!(w0, 0.0);
        assert!((w_mid - 0.175).abs() < 1e-6);
        assert!((w_max - 0.35).abs() < 1e-6);
        assert_eq!(hunt_force_scale(false, true, 2.0), 0.35);

        assert_eq!(hunt_force_scale(true, false, 0.0), 1.0);
        assert_eq!(hunt_force_scale(true, true, 0.2), 1.0);
    }

    #[test]
    fn compute_ghost_agitation_is_monotonically_continuous_across_phases() {
        let rage_limit = 100.0;
        let calm_low = compute_ghost_agitation(0.0, rage_limit, false, false, 0.0, 0.0);
        let calm_mid = compute_ghost_agitation(50.0, rage_limit, false, false, 0.0, 0.0);
        let calm_high = compute_ghost_agitation(85.0, rage_limit, false, false, 0.0, 0.0);
        assert!(calm_low < calm_mid && calm_mid < calm_high);
        assert!(calm_low > 0.0 && calm_high < 0.75);

        // Pre-warning: even if rage resets to 0.0 on hunt initiation, agitation stays >= 0.75.
        let pre_warn_reset = compute_ghost_agitation(0.0, rage_limit, false, false, 0.0, 3.0);
        let pre_warn_high_rage = compute_ghost_agitation(95.0, rage_limit, false, false, 0.0, 1.5);
        assert!(pre_warn_reset >= 0.75);
        assert!(pre_warn_reset >= calm_high);
        assert!(pre_warn_high_rage >= pre_warn_reset);

        // Hunt warning: stays >= 0.5 and ramps with warning intensity up to 1.0.
        let warn_start = compute_ghost_agitation(0.0, rage_limit, false, true, 0.1, 0.0);
        let warn_mid = compute_ghost_agitation(0.0, rage_limit, false, true, 0.75, 0.0);
        let warn_peak = compute_ghost_agitation(0.0, rage_limit, false, true, 1.0, 0.0);
        assert!((warn_start - 0.5).abs() < 1e-6);
        assert!((warn_mid - 0.75).abs() < 1e-6);
        assert!((warn_peak - 1.0).abs() < 1e-6);

        // Active hunt: always 1.0 even after rage resets to 0.0 (never drops to 0.05).
        let active_hunt = compute_ghost_agitation(0.0, rage_limit, true, false, 0.0, 0.0);
        assert_eq!(active_hunt, 1.0);
    }

    #[test]
    fn unowned_evidences_never_positive_across_mood_extremes() {
        for evidence in Evidence::all() {
            for agitation in [0.0_f32, 0.5, 1.0] {
                for calm_factor in [0.0_f32, 1.0] {
                    for base_noise in [-1.0_f32, 0.0, 1.0] {
                        let clarity = apply_mood_clarity_bias(
                            evidence,
                            base_noise,
                            agitation,
                            calm_factor,
                            false,
                        );
                        assert!(
                            clarity <= 0.0,
                            "unowned {evidence:?} exceeded 0.0 ({clarity}) for agitation={agitation}, calm={calm_factor}, base={base_noise}"
                        );
                        assert!(
                            clarity >= -1.0,
                            "unowned {evidence:?} below -1.0 ({clarity})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn agitation_amplified_evidences_increase_with_agitation() {
        let agitation_evidences = [
            Evidence::EMFLevel5,
            Evidence::CPM500,
            Evidence::RLPresence,
            Evidence::UVEctoplasm,
        ];
        for evidence in agitation_evidences {
            let v0 = apply_mood_clarity_bias(evidence, 0.0, 0.0, 0.0, true);
            let v_mid = apply_mood_clarity_bias(evidence, 0.0, 0.5, 0.0, true);
            let v_high = apply_mood_clarity_bias(evidence, 0.0, 1.0, 0.0, true);
            assert!(
                v0 < v_mid && v_mid < v_high,
                "{evidence:?} should strictly increase with agitation: {v0} -> {v_mid} -> {v_high}"
            );
        }
    }

    #[test]
    fn calm_favored_evidences_increase_with_calm_and_decrease_with_agitation() {
        let calm_evidences = [
            Evidence::SpiritBox,
            Evidence::EVPRecording,
            Evidence::FloatingOrbs,
        ];
        for evidence in calm_evidences {
            let c0 = apply_mood_clarity_bias(evidence, 0.0, 0.0, 0.0, true);
            let c_mid = apply_mood_clarity_bias(evidence, 0.0, 0.0, 0.5, true);
            let c_high = apply_mood_clarity_bias(evidence, 0.0, 0.0, 1.0, true);
            assert!(
                c0 < c_mid && c_mid < c_high,
                "{evidence:?} should strictly increase with calm_factor: {c0} -> {c_mid} -> {c_high}"
            );

            let a0 = apply_mood_clarity_bias(evidence, 0.0, 0.0, 0.5, true);
            let a_mid = apply_mood_clarity_bias(evidence, 0.0, 0.5, 0.5, true);
            let a_high = apply_mood_clarity_bias(evidence, 0.0, 1.0, 0.5, true);
            assert!(
                a0 > a_mid && a_mid > a_high,
                "{evidence:?} should strictly decrease with agitation: {a0} -> {a_mid} -> {a_high}"
            );
        }
    }

    #[test]
    fn calculate_noise_multiplier_varies_across_offsets_and_is_smooth_across_seam() {
        let noise = PerlinNoise::new_low_mem(42);
        let offsets = [0.0_f32, 1.5, 4.7, 12.3, 37.9, 64.2, 91.8];
        let mut multiplier_bits = HashSet::new();
        let mut long_term_bits = HashSet::new();

        for offset_x in offsets {
            let offset_y = 17.3;
            let val = calculate_noise_multiplier(&noise, 12.0, offset_x, offset_y, 1.0, 1.0);
            assert!(
                val.is_finite() && (-1.0..=1.0).contains(&val),
                "out-of-range noise multiplier {val} for offset_x={offset_x}"
            );
            multiplier_bits.insert(val.to_bits());

            // Check the negative-X long-term sample directly so we prove it doesn't collapse to x=0.
            let lt = noise.get(
                12.0 * LONG_TERM_NOISE_FREQ + offset_x * -1.5,
                12.0 * LONG_TERM_NOISE_FREQ * 0.1 + offset_y * 3.3,
            );
            long_term_bits.insert(lt.to_bits());
        }

        assert!(
            multiplier_bits.len() >= offsets.len() - 1,
            "expected distinct multiplier values across offset_x in [0, 100), got {} unique out of {}",
            multiplier_bits.len(),
            offsets.len()
        );
        assert!(
            long_term_bits.len() >= offsets.len() - 1,
            "expected distinct long-term noise values for negative X offsets, got {} unique out of {}",
            long_term_bits.len(),
            offsets.len()
        );

        // Verify continuity across the table boundary for both short-term and long-term paths.
        // Use eps=1e-4 on the long-term path so the faster short-term axis moves <1 grid cell
        // (0.02s * 0.2 = 0.004 < 0.01 resolution) while crossing the exact table boundary.
        let bound = 512.0_f32 * 0.01; // PerlinNoise::new_low_mem table extent
        let eps = 1e-3;
        let t_short_left = (bound - eps) / SHORT_TERM_NOISE_FREQ;
        let t_short_right = (bound + eps) / SHORT_TERM_NOISE_FREQ;
        let short_left = calculate_noise_multiplier(&noise, t_short_left, 0.0, 1.25, 1.0, 1.0);
        let short_right = calculate_noise_multiplier(&noise, t_short_right, 0.0, 1.25, 1.0, 1.0);
        assert!(
            (short_left - short_right).abs() < 0.05,
            "discontinuity across short-term seam: left={short_left}, right={short_right}"
        );

        let long_eps = 1e-4;
        let t_long_left = (bound - long_eps) / LONG_TERM_NOISE_FREQ;
        let t_long_right = (bound + long_eps) / LONG_TERM_NOISE_FREQ;
        let long_left = calculate_noise_multiplier(&noise, t_long_left, 0.0, 1.25, 1.0, 1.0);
        let long_right = calculate_noise_multiplier(&noise, t_long_right, 0.0, 1.25, 1.0, 1.0);
        assert!(
            (long_left - long_right).abs() < 0.05,
            "discontinuity across long-term seam: left={long_left}, right={long_right}"
        );

        // Also check negative-X offset crossing -bound.
        let neg_left = calculate_noise_multiplier(&noise, 0.0, (bound - eps) / 1.5, 1.25, 1.0, 1.0);
        let neg_right =
            calculate_noise_multiplier(&noise, 0.0, (bound + eps) / 1.5, 1.25, 1.0, 1.0);
        assert!(
            (neg_left - neg_right).abs() < 0.05,
            "discontinuity across negative-X long-term seam: left={neg_left}, right={neg_right}"
        );
    }
}
