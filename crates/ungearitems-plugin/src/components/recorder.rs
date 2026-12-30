use unaudiospatial_core::acoustics::RoomAcousticTracker;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::random_seed;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use ungear_core::components::core::{
    GearSprite, ItemName, PerceivedClarity, StatusAccentColor, StatusText, StatusTextRefreshTimer,
};
use unghost_core::resources::haunt_state::HauntState;
use uninteraction_core::interaction::Toggleable;
use unsoundfield_core::resources::SoundGrid;

use bevy::prelude::*;
use rand::RngExt;
use ungear_core::types::gear::equipment::EquipmentPosition;
use ungear_core::types::gear::sprite_id::GearSpriteID;
use ungear_core::types::gear::utils::on_off;
use ungearitems_core::components::recorder::Recorder;
use uninvestigation_core::evidence::Evidence;
use unmetrics_core::metrics::SendMetric;
use unreplicon_core::resources::LocalPlayerRole;
use unspatial_core::position::Position;

use crate::metrics;

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_recorder(
    mut commands: Commands,
    mut q_recorder: Query<(
        Entity,
        &mut Recorder,
        &mut StatusText,
        Option<&mut StatusAccentColor>,
        &mut GearSprite,
        &Toggleable,
        &Position,
        &ItemName,
        Option<&EquipmentPosition>,
        &mut PerceivedClarity,
        Has<StatusTextRefreshTimer>,
    )>,
    mut gs_audio: LocalAudioEmitter,
    sg: If<Res<SoundGrid>>,
    haunt_state: Res<HauntState>,
    difficulty: Res<CurrentDifficulty>,
    acoustic_tracker: Option<Res<RoomAcousticTracker>>,
    room_topology: Option<Res<RoomTopology>>,
) {
    let measure = metrics::SOUND_UPDATE.time_measure();
    for (
        entity,
        mut recorder,
        mut status,
        accent_opt,
        mut sprite,
        toggle,
        pos,
        name,
        ep,
        mut perceived_clarity,
        has_timer,
    ) in q_recorder.iter_mut()
    {
        let mut rng = random_seed::rng();
        recorder.frame_counter = recorder.frame_counter.wrapping_add(1);

        let room_sample = acoustic_tracker.as_deref().map(|tracker| {
            tracker.sample_spl_db(
                pos,
                |a, b| {
                    room_topology.as_deref().is_some_and(|rt| {
                        let ra = rt.room_tiles.get(&a.to_board_position());
                        let rb = rt.room_tiles.get(&b.to_board_position());
                        ra.is_some() && ra == rb
                    })
                },
                0.0,
                0.0,
            )
        });
        let legacy_spl = ((recorder.sound / 2000.0).tanh() * 70.0 + 26.0).clamp(24.0, 98.0);
        let display_db = room_sample
            .map(|s| s.current_db.max(legacy_spl))
            .unwrap_or(legacy_spl);
        let display_tag = room_sample
            .map(|s| s.dominant_tag.short_label())
            .unwrap_or("QUIET");

        // Update Sprite from max(legacy SoundGrid dB, audible RoomAcousticTracker dB)
        let mut op_sprite = {
            let mut db = display_db;
            if recorder.false_reading_timer > 0.0 {
                db = (db + 28.0 * recorder.false_reading_timer).min(98.0);
            }
            let _ = rng.random_range(0.0_f32..1.0);
            if db < 36.0 {
                GearSpriteID::Recorder1.to_visual_key()
            } else if db < 52.0 {
                GearSpriteID::Recorder2.to_visual_key()
            } else if db < 70.0 {
                GearSpriteID::Recorder3.to_visual_key()
            } else {
                GearSpriteID::Recorder4.to_visual_key()
            }
        };

        // Apply notification sequence if recordings exist
        if toggle.is_on && recorder.evp_recorded_count > 0 && recorder.display_glitch_timer <= 0.0 {
            let sec = gs_audio.time.elapsed_secs();
            let cycle_time = 3.09; // 0.49 (blinks) + 0.3 (pause) + 2.0 (normal) + 0.3 (pause)
            let t = sec % cycle_time;
            if t < 0.49 {
                // 3 fast blinks (70ms phases): 0, 1, 0, 1, 0, 1, 0
                if (t % 0.14) < 0.07 {
                    op_sprite = GearSpriteID::Recorder1.to_visual_key();
                } else {
                    op_sprite = GearSpriteID::Recorder4.to_visual_key();
                }
            } else if t < 0.79 {
                // Pause 300ms
                op_sprite = GearSpriteID::Recorder1.to_visual_key();
            } else if t < 2.79 {
                // Normal operation 2s - keep op_sprite as is
            } else {
                // Final pause 300ms
                op_sprite = GearSpriteID::Recorder1.to_visual_key();
            }
        }

        sprite.0 = if !toggle.is_on {
            GearSpriteID::RecorderOff.to_visual_key()
        } else {
            op_sprite
        };

        // Update Logic
        if toggle.is_on {
            let bpos = pos.to_board_position();
            let sound = sg.sound_field.get(&bpos).cloned().unwrap_or_default();
            let sound_reading = sound.iter().sum::<Vec2>().length() * 1000.0;

            recorder.sound_l.push(sound_reading);
            if recorder.sound_l.len() > 100 {
                recorder.sound_l.remove(0);
            }

            let dt = gs_audio.time.delta_secs();
            recorder.display_secs_since_last_update += dt;
            if recorder.display_secs_since_last_update > 0.5 {
                recorder.display_secs_since_last_update = 0.0;
                let sum: f32 = recorder.sound_l.iter().sum();
                recorder.sound = sum / recorder.sound_l.len() as f32;
            }

            let mut evp_recorded = false;
            if recorder.display_glitch_timer <= 0.0
                && let Some(ghost_pos) = haunt_state.ghost_warning_position
            {
                let dist2 = pos.distance2(&ghost_pos);
                if dist2 < 2.0 * 2.0 && haunt_state.evidences.contains(&Evidence::EVPRecording) {
                    evp_recorded = true;
                }
            }

            if evp_recorded {
                let clarity = haunt_state.ghost_dynamics.evp_recording_clarity.max(0.0);
                recorder.amt_recorded += dt * difficulty.0.equipment_sensitivity() * 6.3 * clarity;
            } else {
                recorder.amt_recorded -= dt * 0.1;
            }
            recorder.amt_recorded = recorder.amt_recorded.clamp(0.0, 20.0);

            if recorder.amt_recorded > 10.0 {
                recorder.evp_recorded_time_secs = 10.0;
                recorder.evp_recorded_count += 1;
                recorder.amt_recorded = 0.0;

                let volume = super::equipment_audio_volume(ep, 0.55, 0.45, 0.25);
                gs_audio.play_audio("sounds/effects-chirp-high.ogg".into(), volume, pos);

                // Update blinking_hint_active
                recorder.blinking_hint_active = true;
            }

            if recorder.evp_recorded_time_secs > 0.0 {
                recorder.evp_recorded_time_secs -= dt;
                recorder.evp_recorded_display = true;
            } else {
                recorder.evp_recorded_display = false;
                recorder.blinking_hint_active = false;
            }

            // Decrement glitch timer if active
            if recorder.display_glitch_timer > 0.0 {
                recorder.display_glitch_timer -= dt;
            }

            // Decrement false reading timer
            if recorder.false_reading_timer > 0.0 {
                recorder.false_reading_timer -= dt;
            }

            // Apply EMI if warning is active and we're electronic
            if let Some(ghost_pos) = &haunt_state.ghost_warning_position {
                let distance2 = pos.distance2(ghost_pos);
                let warning_level = haunt_state.ghost_warning_intensity;
                if warning_level > 0.0001 {
                    // Scale effect by distance and warning level
                    let effect_strength = warning_level * (100.0 / distance2).min(1.0);

                    // Random display glitches
                    if rng.random_range(0.0..1.0) < effect_strength.powi(2) {
                        recorder.display_glitch_timer = 0.4;
                    }
                }
            }
        }

        // Update Status Text
        let on_s = on_off(toggle.is_on);

        // Show garbled text when glitching
        let new_status = if toggle.is_on && recorder.display_glitch_timer > 0.0 {
            let garbled = match rng.random_range(0..5) {
                0 => "Vol: ****ERROR****",
                1 => "INTERFERENCE DETE---",
                2 => "--EVP D??E*T?D--",
                3 => "SIGNAL:NOISE=0.---",
                _ => "AUDIO MALFUNCTION",
            };
            format!("{}: {}\n{}", name.0, on_s, garbled)
        } else {
            // Normal display
            let msg = if toggle.is_on {
                if recorder.evp_recorded_display {
                    // This state implies evidence has been found and is being actively displayed
                    let banner = if recorder.blinking_hint_active {
                        if recorder.frame_counter % 30 < 15 {
                            "- EVP RECORDED !!! -"
                        } else {
                            "- EVP RECORDED     -"
                        }
                    } else {
                        "- EVP RECORDED -"
                    };
                    format!("{banner} [CAPTURED x{}]", recorder.evp_recorded_count)
                } else if recorder.evp_recorded_count == 0 {
                    format!("{display_db:4.0} dB · {display_tag} [ARMED - REC]")
                } else {
                    format!(
                        "{display_db:4.0} dB · {display_tag} [CAPTURED x{}]",
                        recorder.evp_recorded_count
                    )
                }
            } else {
                "".to_string()
            };
            format!("{}: {}\n{}", name.0, on_s, msg)
        };
        status.update(entity, &mut commands, !has_timer, new_status);

        let captured_active =
            toggle.is_on && recorder.display_glitch_timer <= 0.0 && recorder.evp_recorded_count > 0;
        let accent = if captured_active {
            Some(Color::srgb(0.35, 0.95, 0.50))
        } else {
            None
        };
        super::update_status_accent_color(&mut commands, entity, accent_opt, accent);

        perceived_clarity.from_status_text = if captured_active { 1.0 } else { 0.0 };
    }

    measure.end_ms();
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        update_recorder.run_if(resource_exists::<LocalPlayerRole>),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use unaudiospatial_core::acoustics::AcousticTag;

    #[test]
    fn loud_mundane_impact_drives_recorder_vu_without_spoofing_evp() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_resource::<SoundGrid>();
        app.init_resource::<HauntState>();
        app.insert_resource(CurrentDifficulty(
            undifficulty_core::difficulty::Difficulty::StandardChallenge,
        ));
        app.add_message::<unaudiospatial_core::events::LocalSoundEvent>();
        app.add_message::<unaudiospatial_core::events::SoundEvent>();

        let mut tracker = RoomAcousticTracker::default();
        let pos = Position::new_i64(4, 4, 0);
        // 90 dB-scale mundane door slam right next to the recorder
        tracker.push_impulse(pos, 64.0, AcousticTag::Impact, 0.5);
        app.insert_resource(tracker);
        app.insert_resource(RoomTopology::default());

        let rec_entity = app
            .world_mut()
            .spawn((
                Recorder::default(),
                StatusText::default(),
                GearSprite(GearSpriteID::Recorder1.to_visual_key()),
                Toggleable { is_on: true },
                pos,
                ItemName::new("Recorder"),
                PerceivedClarity::default(),
            ))
            .id();

        app.add_systems(Update, update_recorder);
        app.update();

        let rec = app.world().entity(rec_entity).get::<Recorder>().unwrap();
        assert_eq!(rec.amt_recorded, 0.0, "mundane slam must never accrue EVP");
        assert_eq!(rec.evp_recorded_count, 0);

        let sprite = app.world().entity(rec_entity).get::<GearSprite>().unwrap();
        assert_eq!(sprite.0, GearSpriteID::Recorder4.to_visual_key());
        assert!(app.world().resource::<SoundGrid>().sound_field.is_empty());
    }
}
