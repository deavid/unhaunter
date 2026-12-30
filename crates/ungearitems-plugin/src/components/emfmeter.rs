use unaudiospatial_core::emitter::LocalAudioEmitter;
use unboard_core::resources::mundane_emf::{
    MAX_MUNDANE_EMF_MG, MundaneEmfSources, combine_paranormal_and_mundane_emf,
};
use uncommon_app_core::random_seed;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use unfog_core::miasma::MiasmaGrid;
use ungear_core::components::core::{
    Battery, Electronic, GearSprite, ItemName, PerceivedClarity, StatusAccentColor, StatusText,
    StatusTextRefreshTimer,
};
use unghost_core::resources::haunt_state::HauntState;
use uninteraction_core::interaction::Toggleable;
use unmetrics_core::metrics::SendMetric;
use unsoundfield_core::resources::SoundGrid;
use unthermal_core::resources::ThermalGrid;

use crate::metrics;

use uninvestigation_core::evidence::Evidence;
use unspatial_core::position::Position;

use bevy::prelude::*;
use rand::RngExt;
use ungear_core::types::gear::equipment::EquipmentPosition;
use ungear_core::types::gear::sprite_id::GearSpriteID;
use ungear_core::types::gear::utils::on_off;
pub(crate) use ungearitems_core::components::emfmeter::{EMFLevel, EMFMeter};
use unreplicon_core::resources::LocalPlayerRole;

pub(crate) fn update_emfmeter(
    mut commands: Commands,
    mut q_emf: Query<(
        Entity,
        &mut EMFMeter,
        &mut StatusText,
        Option<&mut StatusAccentColor>,
        &mut GearSprite,
        &Toggleable,
        &mut Battery,
        &Electronic,
        &Position,
        &ItemName,
        &EquipmentPosition,
        &mut PerceivedClarity,
        Has<StatusTextRefreshTimer>,
    )>,
    mut gs_audio: LocalAudioEmitter,
    miasma: If<Res<MiasmaGrid>>,
    tg: If<Res<ThermalGrid>>,
    sg: If<Res<SoundGrid>>,
    mundane_emf: Option<Res<MundaneEmfSources>>,
    difficulty: Res<CurrentDifficulty>,
    haunt_state: Res<HauntState>,
) {
    let measure = metrics::EMF_UPDATE.time_measure();
    for (
        entity,
        mut emf,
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
    ) in q_emf.iter_mut()
    {
        let mut rng = random_seed::rng();
        emf.frame_counter = emf.frame_counter.wrapping_add(1);

        let sec = gs_audio.time.elapsed_secs();

        // Manage start time for sensitivity ramp-up
        if toggle.is_on {
            if emf.start_time_secs.is_none() {
                emf.start_time_secs = Some(sec);
            }
        } else {
            emf.start_time_secs = None;
        }

        let calibrating =
            toggle.is_on && emf.start_time_secs.is_some_and(|start| (sec - start) < 1.5);

        // Update Sprite (never exceed EMFMeter4 during interference)
        if toggle.is_on {
            if electronic.glitch_timer > 0.0 && random_seed::rng().random_range(0.0..1.0) < 0.3 {
                // Flicker when glitching, capped <= EMFMeter4
                sprite.0 = match random_seed::rng().random_range(0..3) {
                    0 => GearSpriteID::EMFMeterOff.to_visual_key(),
                    1 => GearSpriteID::EMFMeter2.to_visual_key(),
                    _ => GearSpriteID::EMFMeter4.to_visual_key(),
                };
            } else if electronic.glitch_timer > 0.0 {
                sprite.0 = match &emf.emf_level {
                    EMFLevel::EMF5 => GearSpriteID::EMFMeter4.to_visual_key(),
                    level => level.to_spriteid().to_visual_key(),
                };
            } else {
                // Normal operation, not glitching or glitch not causing visual disruption this frame
                sprite.0 = emf.emf_level.to_spriteid().to_visual_key();
            }
        } else {
            sprite.0 = GearSpriteID::EMFMeterOff.to_visual_key();
        }

        // Update Logic
        if toggle.is_on {
            {
                const K: f32 = 0.5;
                const F: f32 = 0.95;
                for _ in 0..20 {
                    let pos = Position {
                        x: pos.x + rng.random_range(-K..K) + rng.random_range(-K..K),
                        y: pos.y + rng.random_range(-K..K) + rng.random_range(-K..K),
                        z: pos.z,
                        visual_priority: pos.visual_priority,
                    };
                    let bpos = pos.to_board_position();

                    let miasma_pressure = bpos
                        .ndidx_checked(miasma.pressure_field.dim())
                        .map(|idx| miasma.pressure_field[idx])
                        .unwrap_or(0.0);

                    emf.miasma_pressure = emf.miasma_pressure * F + miasma_pressure * (1.0 - F);
                }
                emf.miasma_pressure_2 = emf.miasma_pressure_2 * F + emf.miasma_pressure * (1.0 - F);

                let posk = Position {
                    x: pos.x + rng.random_range(-K..K) + rng.random_range(-K..K),
                    y: pos.y + rng.random_range(-K..K) + rng.random_range(-K..K),
                    z: pos.z,
                    visual_priority: pos.visual_priority,
                };
                let bpos = posk.to_board_position();

                let temperature = bpos
                    .ndidx_checked(tg.temperature_field.dim())
                    .map(|idx| tg.temperature_field[idx])
                    .unwrap_or(tg.ambient_temp);
                let sound = sg.sound_field.get(&bpos).cloned().unwrap_or_default();
                let sound_reading = sound.iter().sum::<Vec2>().length() * 100.0;
                let temp_reading = temperature / 10.0 + sound_reading;
                let air_mass: f32 = 5.0 / difficulty.0.equipment_sensitivity();
                if emf.temp_l2.len() < 2 {
                    emf.temp_l2.push(temp_reading);
                }

                // Double noise reduction to remove any noise from measurement.
                let n = emf.frame_counter as usize % emf.temp_l2.len();
                emf.temp_l2[n] = (emf.temp_l2[n] * air_mass + temp_reading) / (air_mass + 1.0);
                emf.temp_l1 = (emf.temp_l1 * air_mass + temp_reading) / (air_mass + 1.0);
                if emf.temp_l2.len() < 40 {
                    let temp_l1 = emf.temp_l1;
                    emf.temp_l2.push(temp_l1);
                }
                if emf.last_meter_update_secs + 0.5 < sec {
                    emf.last_meter_update_secs = sec;
                    let sum_temp: f32 = emf.temp_l2.iter().sum();
                    let avg_temp: f32 = sum_temp / emf.temp_l2.len() as f32;
                    let mut new_emf = (avg_temp - emf.temp_l1).abs() * 3.0;

                    // Apply sensitivity ramp-up
                    let sensitivity = if let Some(start_time) = emf.start_time_secs {
                        let elapsed = sec - start_time;
                        (elapsed / 5.0).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    new_emf *= sensitivity;

                    emf.emf -= 0.2 * difficulty.0.equipment_sensitivity();
                    emf.emf /= 1.4_f32.powf(difficulty.0.equipment_sensitivity());

                    if haunt_state.evidences.contains(&Evidence::EMFLevel5) {
                        let emf5_evidence = haunt_state.ghost_dynamics.emf_level5_clarity.max(-0.2);
                        new_emf = f32::tanh(new_emf / (15.0 + emf5_evidence * 10.0))
                            * (10.0 + emf5_evidence * 20.0);
                    } else {
                        // Capped at Level 4 (threshold is 10.0). EMF5 threshold is 20.0.
                        new_emf = f32::tanh(new_emf / 5.0) * 15.0;
                    }
                    let mundane_mg = mundane_emf
                        .as_deref()
                        .map(|sources| sources.sample_mg(pos) * sensitivity)
                        .unwrap_or(0.0)
                        .clamp(0.0, MAX_MUNDANE_EMF_MG);
                    let combined_emf = combine_paranormal_and_mundane_emf(new_emf, mundane_mg);
                    emf.emf = emf.emf.max(combined_emf);
                    emf.emf_level = EMFLevel::from_milligauss(emf.emf);
                }
            }

            let sec = gs_audio.time.elapsed_secs();
            if emf.last_meter_update_secs + 0.5 < sec {
                // Update blinking_hint_active
                emf.blinking_hint_active = emf.emf_level == EMFLevel::EMF5;
            }
            let volume = match ep {
                EquipmentPosition::Hand(_) => 1.0,
                EquipmentPosition::Stowed => 0.5,
                EquipmentPosition::Backpacked | EquipmentPosition::InVan => 0.0,
                EquipmentPosition::Deployed => 0.7,
            };

            let delta = (10.0 / (emf.emf + 0.5).powf(1.5)).clamp(0.01, 2.0);
            if emf.last_sound_secs + delta < sec && emf.last_glitch_sound_secs + 0.03 < sec {
                emf.last_sound_secs = sec;
                gs_audio.play_audio("sounds/effects-chirp-shorter.ogg".into(), volume, pos);
            }

            // Play static/interference sound when glitching
            if electronic.glitch_timer > 0.0
                && emf.last_glitch_sound_secs + 0.07 < sec
                && random_seed::rng().random_range(0.0..1.0) < 0.5
            {
                emf.last_glitch_sound_secs = sec;
                let sound = match random_seed::rng().random_range(0..4) {
                    0 => "sounds/effects-chirp-short-a.ogg",
                    1 => "sounds/effects-chirp-short-b.ogg",
                    2 => "sounds/effects-chirp-short-c.ogg",
                    _ => "sounds/effects-chirp-short-d.ogg",
                };
                gs_audio.play_audio(sound.into(), volume, pos);
            }
        }

        // Update Status Text
        let on_s = on_off(toggle.is_on);

        let new_status = if toggle.is_on && electronic.glitch_timer > 0.0 {
            format!("{}:  {}\nINTERFERENCE / CALIBRATING...", name.0, on_s)
        } else if calibrating {
            format!("{}:  {}\nCALIBRATING...", name.0, on_s)
        } else {
            // Regular display
            let msg = if toggle.is_on {
                let emf_status_text = emf.emf_level.to_status();
                let blinking_emf_text = if emf.frame_counter % 30 < 15
                    && emf.blinking_hint_active
                    && emf.emf_level == EMFLevel::EMF5
                {
                    format!(">[{}]<", emf_status_text)
                } else {
                    format!("  {}  ", emf_status_text)
                };
                format!(
                    "Reading: {:>6.1}mG {}\nEnergy: {:>9.3}T",
                    emf.emf, blinking_emf_text, emf.miasma_pressure_2,
                )
            } else {
                "".to_string()
            };
            format!("{}:  {}\n{}", name.0, on_s, msg)
        };
        status.update(entity, &mut commands, !has_timer, new_status);

        let emf5_active = toggle.is_on
            && electronic.glitch_timer <= 0.0
            && !calibrating
            && emf.emf_level == EMFLevel::EMF5;
        let accent = if emf5_active {
            Some(Color::srgb(1.0, 0.58, 0.15))
        } else {
            None
        };
        super::update_status_accent_color(&mut commands, entity, accent_opt, accent);

        perceived_clarity.from_status_text = if emf5_active { 1.0 } else { 0.0 };
        perceived_clarity.from_icon = perceived_clarity.from_status_text;
    }

    measure.end_ms();
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        update_emfmeter.run_if(resource_exists::<LocalPlayerRole>),
    );
}
