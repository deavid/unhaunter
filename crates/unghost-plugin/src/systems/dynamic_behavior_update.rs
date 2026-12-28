use bevy::prelude::*;
use std::collections::HashMap;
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

            let evidence_presence_max = if ghost_sprite.class.evidences().contains(&evidence_type) {
                1.0
            } else {
                0.0
            };

            let final_clarity_value = scaled_value.clamp(-1.0, evidence_presence_max);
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
                "Dynamics: Frz:{:.2}, Orbs:{:.2}, UV:{:.2}, EMF:{:.2}, EVP:{:.2}, SprtBx:{:.2}, RL:{:.2}, CPM500:{:.2}, Alpha:{:.2}, Rage:{:.2}",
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

        let scale = hunt_force_scale(
            ghost.hunt_target,
            ghost.hunt_warning_active,
            ghost.hunt_warning_intensity,
        );
        let hunt_emit_mult = 1.0 + 99.0 * scale;
        source.emission_rate = 200.0 * hunt_emit_mult;

        let hunt_force_mult = 1.0 + 24.0 * scale;
        source.repel_strength = 0.5 * hunt_force_mult;
        source.repel_radius = 5.0;

        let warp_mult = 1.0 + (ghost.warp / 10.0).clamp(0.0, 3.0);
        source.directional_push = move_dir * (0.5 * hunt_force_mult * warp_mult);
        source.directional_radius = 8.0;

        source.attract_strength = 0.01 * hunt_force_mult;
        source.attract_min_radius = 15.0;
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
    use super::hunt_force_scale;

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
}
