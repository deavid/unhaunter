use std::collections::HashMap;

use bevy::prelude::*;
use bevy_persistent::Persistent;
use rand::RngExt;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use uncommon_app_core::random_seed;
use uncommon_app_core::utils::temperature::kelvin_to_celsius;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use ungear_core::components::core::{
    Battery, Electronic, GearSprite, ItemName, PerceivedClarity, StatusAccentColor, StatusText,
    StatusTextRefreshTimer,
};
use ungear_core::types::gear::equipment::EquipmentPosition;
use ungear_core::types::gear::sprite_id::GearSpriteID;
use ungear_core::types::gear::utils::on_off;
use ungearitems_core::components::thermometer::Thermometer;
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::evidence::Evidence;
use unmetrics_core::metrics::SendMetric;
use unprofile_core::profile::PlayerProfileData;
use unreplicon_core::resources::LocalPlayerRole;
use unspatial_core::position::Position;
use unthermal_core::resources::ThermalGrid;

use crate::metrics;

pub(crate) fn thermometer_gradient_click(
    prev_temp: Option<f32>,
    current_temp: f32,
) -> Option<(&'static str, f32)> {
    let prev = prev_temp?;
    let delta = current_temp - prev;
    if delta <= -0.4 {
        Some(("sounds/effects-chirp-short-d.ogg", current_temp))
    } else if delta >= 0.4 {
        Some(("sounds/effects-chirp-short-a.ogg", current_temp))
    } else {
        None
    }
}

pub(crate) fn update_thermometer(
    mut commands: Commands,
    mut q_thermometer: Query<(
        Entity,
        &mut Thermometer,
        &mut StatusText,
        Option<&mut StatusAccentColor>,
        &mut GearSprite,
        &Toggleable,
        &mut Battery,
        &Electronic,
        &Position,
        &ItemName,
        Option<&EquipmentPosition>,
        &mut PerceivedClarity,
        Has<StatusTextRefreshTimer>,
    )>,
    mut gs_audio: LocalAudioEmitter,
    tg: If<Res<ThermalGrid>>,
    difficulty: Res<CurrentDifficulty>,
    player_profile: Res<Persistent<PlayerProfileData>>,
    mut last_ticks: Local<HashMap<Entity, f32>>,
) {
    let measure = metrics::TEMPERATURE_UPDATE.time_measure();
    for (
        entity,
        mut thermometer,
        mut status,
        accent_opt,
        mut sprite,
        toggle,
        _battery,
        electronic,
        pos,
        name,
        ep,
        mut perceived_clarity,
        has_timer,
    ) in q_thermometer.iter_mut()
    {
        let mut rng = random_seed::rng();
        thermometer.frame_counter = thermometer.frame_counter.wrapping_add(1);

        // Update Sprite
        sprite.0 = match toggle.is_on {
            true => GearSpriteID::ThermometerOn.to_visual_key(),
            false => GearSpriteID::ThermometerOff.to_visual_key(),
        };

        // Update Logic
        if toggle.is_on {
            // We update the thermometer temperature locally on both client and server.
            // This ensures the thermometer is responsive even if the server is slow
            // to sync or if we want local simulation to take precedence.
            const K: f32 = 0.7;
            let pos = Position {
                x: pos.x + rng.random_range(-K..K) + rng.random_range(-K..K),
                y: pos.y + rng.random_range(-K..K) + rng.random_range(-K..K),
                z: pos.z,
                visual_priority: pos.visual_priority,
            };
            let bpos = pos.to_board_position();
            let temperature = bpos
                .ndidx_checked(tg.temperature_field.dim())
                .map(|idx| tg.temperature_field[idx])
                .unwrap_or(tg.ambient_temp);
            let temp_reading = temperature;
            let air_mass: f32 = 50.0 / difficulty.0.equipment_sensitivity();

            // Double noise reduction to remove any noise from measurement.
            let n = thermometer.frame_counter as usize % thermometer.temp_l2.len();
            thermometer.temp_l2[n] =
                (thermometer.temp_l2[n] * air_mass + thermometer.temp_l1) / (air_mass + 1.0);
            thermometer.temp_l1 =
                (thermometer.temp_l1 * air_mass + temp_reading) / (air_mass + 1.0);
            if thermometer.frame_counter % 5 == 0 {
                let sum_temp: f32 = thermometer.temp_l2.iter().sum();
                let avg_temp: f32 = sum_temp / thermometer.temp_l2.len() as f32;
                thermometer.temp = (avg_temp * 5.0).round() / 5.0;
            }

            if thermometer.frame_counter % 5 == 0 {
                // Update blinking_hint_active
                const HINT_ACKNOWLEDGE_THRESHOLD: u32 = 3;
                if kelvin_to_celsius(thermometer.temp) < 0.0 && electronic.glitch_timer <= 0.0 {
                    let count = player_profile
                        .times_evidence_acknowledged_on_gear
                        .get(&Evidence::FreezingTemp)
                        .copied()
                        .unwrap_or(0);
                    thermometer.blinking_hint_active = count < HINT_ACKNOWLEDGE_THRESHOLD;
                } else {
                    thermometer.blinking_hint_active = false;
                }
            }

            // Ensure blinking_hint_active is false if not updating temp this frame,
            // or if we want it to strictly follow the evidence condition.
            // For now, let's ensure it's false if the condition isn't met.
            if !(kelvin_to_celsius(thermometer.temp) < 0.0 && electronic.glitch_timer <= 0.0) {
                thermometer.blinking_hint_active = false;
            }
        }

        let temp_celsius = kelvin_to_celsius(thermometer.temp);
        if !toggle.is_on {
            last_ticks.remove(&entity);
        } else if electronic.glitch_timer <= 0.0 {
            if let Some(&prev) = last_ticks.get(&entity) {
                if let Some((sound, new_tick)) =
                    thermometer_gradient_click(Some(prev), temp_celsius)
                {
                    last_ticks.insert(entity, new_tick);
                    let volume = super::equipment_audio_volume(ep, 0.35, 0.2, 0.15);
                    gs_audio.play_audio(sound.into(), volume, pos);
                }
            } else {
                last_ticks.insert(entity, temp_celsius);
            }
        }

        // Update Status Text
        let on_s = on_off(toggle.is_on);

        // Show honest EMI state when glitching (never flash fake sub-zero digits)
        let new_status_msg = if toggle.is_on && electronic.glitch_timer > 0.0 {
            "UNSTABLE / EMI".to_string()
        } else if toggle.is_on {
            if thermometer.blinking_hint_active {
                let temp_str = format!("{:>5.1}ºC", temp_celsius);
                let blinking_temp_str = if thermometer.frame_counter % 30 < 15 {
                    format!(">[{}]<", temp_str.trim())
                } else {
                    format!("  {}  ", temp_str.trim())
                };
                format!("Temperature: {}", blinking_temp_str)
            } else {
                format!("Temperature: {:>5.1}ºC", temp_celsius)
            }
        } else {
            "".to_string()
        };
        let new_status = format!("{}: {}\n{}", name.0, on_s, new_status_msg);
        status.update(entity, &mut commands, !has_timer, new_status);

        let freezing_active = toggle.is_on && electronic.glitch_timer <= 0.0 && temp_celsius < 0.0;
        let accent = if freezing_active {
            Some(Color::srgb(0.45, 0.85, 1.0))
        } else {
            None
        };
        super::update_status_accent_color(&mut commands, entity, accent_opt, accent);

        perceived_clarity.from_status_text = if freezing_active { 1.0 } else { 0.0 };
    }

    measure.end_ms();
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        update_thermometer.run_if(resource_exists::<LocalPlayerRole>),
    );
}

#[cfg(test)]
mod tests {
    use super::thermometer_gradient_click;

    #[test]
    fn thermometer_gradient_click_emits_only_on_significant_delta() {
        assert_eq!(thermometer_gradient_click(None, 12.0), None);
        assert_eq!(thermometer_gradient_click(Some(12.0), 11.7), None);
        assert_eq!(thermometer_gradient_click(Some(12.0), 12.3), None);
        assert_eq!(
            thermometer_gradient_click(Some(12.0), 11.5),
            Some(("sounds/effects-chirp-short-d.ogg", 11.5))
        );
        assert_eq!(
            thermometer_gradient_click(Some(12.0), 12.5),
            Some(("sounds/effects-chirp-short-a.ogg", 12.5))
        );
    }
}
