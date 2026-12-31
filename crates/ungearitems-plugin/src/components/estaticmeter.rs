use bevy::prelude::*;
use rand::RngExt;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use uncommon_app_core::random_seed;
use unfog_core::miasma::MiasmaGrid;
use ungear_core::components::core::{
    Battery, Electronic, GearSprite, ItemName, StatusAccentColor, StatusText,
};
use ungear_core::types::gear::equipment::EquipmentPosition;
use ungear_core::types::gear::sprite_id::GearSpriteID;
use ungear_core::types::gear::utils::on_off;
pub(crate) use ungearitems_core::components::estaticmeter::EStaticMeter;
use unghost_core::components::logic::ghost_influence::GhostInfluence;
use unghost_core::resources::haunt_state::HauntState;
use uninteraction_core::interaction::Toggleable;
use unmetrics_core::metrics::SendMetric;
use unreplicon_core::resources::LocalPlayerRole;
use unspatial_core::position::Position;

use super::equipment_audio_volume;
use crate::metrics;

const ESTATIC_TAU_SECS: f32 = 0.6;
const ESTATIC_ELEVATED_V_M: f32 = 600.0;
const ESTATIC_DANGER_V_M: f32 = 1800.0;
const COLOR_ESTATIC_ELEVATED: Color = Color::srgb(0.98, 0.85, 0.25);
const COLOR_ESTATIC_DANGER: Color = Color::srgb(0.95, 0.30, 0.78);

pub(crate) fn compute_estatic_target_v_per_m(
    local_pressure: f32,
    nearby_influence_charge: f32,
    rage_ratio: f32,
    warning_intensity: f32,
    jitter: f32,
) -> f32 {
    let baseline = 180.0 + jitter;
    let miasma_term = (local_pressure.max(0.0) * 900.0).min(1200.0);
    let influence_term = (nearby_influence_charge.max(0.0) * 700.0).min(1100.0);
    let haunt_term =
        rage_ratio.clamp(0.0, 1.0).powf(1.5) * 1400.0 + warning_intensity.clamp(0.0, 1.0) * 2200.0;
    (baseline + miasma_term + influence_term + haunt_term).clamp(80.0, 4000.0)
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn update_estaticmeter(
    mut commands: Commands,
    time: Res<Time>,
    miasma_grid: Option<Res<MiasmaGrid>>,
    haunt_state: Option<Res<HauntState>>,
    q_influences: Query<(&Position, &GhostInfluence)>,
    mut q_estaticmeter: Query<(
        Entity,
        &mut EStaticMeter,
        &Position,
        Option<&EquipmentPosition>,
        &mut StatusText,
        Option<&mut StatusAccentColor>,
        &mut GearSprite,
        &Toggleable,
        &mut Battery,
        &Electronic,
        &ItemName,
    )>,
    mut audio: LocalAudioEmitter,
) {
    let measure = metrics::ESTATICMETER_UPDATE.time_measure();
    let dt = time.delta_secs();
    let mut rng = random_seed::rng();

    let (rage_ratio, warning_intensity) = haunt_state
        .as_deref()
        .map(|hs| (hs.ghost_rage_ratio, hs.ghost_warning_intensity))
        .unwrap_or((0.0, 0.0));

    for (
        entity,
        mut meter,
        pos,
        ep,
        mut status,
        accent,
        mut sprite,
        toggle,
        mut battery,
        electronic,
        name,
    ) in q_estaticmeter.iter_mut()
    {
        battery.drain_rate = if toggle.is_on { 1.0 / 600.0 } else { 0.0 };
        sprite.0 = GearSpriteID::EStaticMeter.to_visual_key();

        let on_s = on_off(toggle.is_on);
        if !toggle.is_on {
            status.0 = format!("{}: {}\n", name.0, on_s);
            if let Some(mut acc) = accent {
                acc.0 = None;
            }
            continue;
        }

        let bpos = pos.to_board_position();
        let local_pressure = miasma_grid
            .as_deref()
            .and_then(|g| g.pressure_field.get(bpos.ndidx()).copied())
            .unwrap_or(0.0);

        let mut nearby_influence = 0.0_f32;
        for (ipos, inf) in q_influences.iter() {
            if (ipos.z - pos.z).abs() >= 0.5 || inf.charge_value <= 0.01 {
                continue;
            }
            let d = ((ipos.x - pos.x).powi(2) + (ipos.y - pos.y).powi(2)).sqrt();
            if d <= 4.0 {
                nearby_influence += inf.charge_value / (d + 1.0);
            }
        }

        let jitter = rng.random_range(-15.0..=15.0);
        let target = compute_estatic_target_v_per_m(
            local_pressure,
            nearby_influence,
            rage_ratio,
            warning_intensity,
            jitter,
        );
        let alpha = (dt / ESTATIC_TAU_SECS).clamp(0.0, 1.0);
        meter.field_v_per_m += (target - meter.field_v_per_m) * alpha;

        let (msg, accent_color) = if electronic.glitch_timer > 0.0 {
            ("Reading: ERR".to_string(), None)
        } else if meter.field_v_per_m >= ESTATIC_DANGER_V_M {
            // Sparse static discharge clicks scaling from 0.5 Hz to 4.0 Hz.
            meter.click_timer -= dt;
            if meter.click_timer <= 0.0 {
                let t = ((meter.field_v_per_m - ESTATIC_DANGER_V_M) / 1700.0).clamp(0.0, 1.0);
                let hz = 0.5 + 3.5 * t;
                meter.click_timer = 1.0 / hz;
                let vol = equipment_audio_volume(ep, 0.35, 0.25, 0.18);
                if vol > 0.0 {
                    audio.play_audio("sounds/effects-chirp-click.ogg".into(), vol, pos);
                }
            }
            (
                format!("{:.0} V/m · DANGER — AIR CHARGING!", meter.field_v_per_m),
                Some(COLOR_ESTATIC_DANGER),
            )
        } else if meter.field_v_per_m >= ESTATIC_ELEVATED_V_M {
            (
                format!("{:.0} V/m · ELEVATED STATIC", meter.field_v_per_m),
                Some(COLOR_ESTATIC_ELEVATED),
            )
        } else {
            (format!("{:.0} V/m · Calm", meter.field_v_per_m), None)
        };

        status.0 = format!("{}: {}\n{}", name.0, on_s, msg);
        if let Some(mut acc) = accent {
            acc.0 = accent_color;
        } else if accent_color.is_some() {
            commands
                .entity(entity)
                .insert(StatusAccentColor(accent_color));
        }
    }

    measure.end_ms();
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        update_estaticmeter.run_if(resource_exists::<LocalPlayerRole>),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estatic_meter_scales_from_calm_to_elevated_to_danger() {
        let calm = compute_estatic_target_v_per_m(0.0, 0.0, 0.0, 0.0, 0.0);
        assert!((120.0..=240.0).contains(&calm));

        let elevated = compute_estatic_target_v_per_m(0.7, 0.4, 0.3, 0.0, 0.0);
        assert!(
            (ESTATIC_ELEVATED_V_M..ESTATIC_DANGER_V_M).contains(&elevated),
            "expected elevated static, got {elevated}"
        );

        let danger = compute_estatic_target_v_per_m(0.5, 0.3, 0.85, 0.8, 0.0);
        assert!(
            danger >= ESTATIC_DANGER_V_M,
            "expected danger static, got {danger}"
        );
    }
}
