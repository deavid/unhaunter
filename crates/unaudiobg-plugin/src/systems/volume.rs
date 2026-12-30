use bevy::prelude::*;
use bevy_persistent::Persistent;
use bevy_seedling::prelude::*;
use unboard_core::resources::roomdb::RoomTopology;
use unboard_core::resources::weather_exposure::TileWeatherExposure;
use unmission_core::resources::HauntingClearedState;
use unplayer_core::components::{MainPlayer, PlayerSpectating};
use unsettings_core::audio::AudioSettings;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;
use unvitals_core::components::PlayerVitals;

use unaudiobg_core::components::{GameSound, SoundType};
use unaudiobg_core::mute::AmbientMuteController;
use unaudiobg_core::smooth::smooth_volume;
use unaudiospatial_core::acoustics::ActiveAudioMonitor;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unspatial_core::viewpoint::ActiveViewpoint;

use crate::systems::insane_filter::{InsaneLowpassNode, insane_filter_gains};

/// Peak linear multiplier before `volume_factor` (`2.0 * master * ambient`),
/// capping `BG House` at `+3.0 dB` (`1.412` linear) at 100% settings.
const HOUSE_BG_PEAK_LINEAR: f32 = 0.706;

/// Calculates the ambient sound volumes from pre-baked structural interior depth
/// (`TileWeatherExposure::interior_bfs_depth` + `floors_above`), ramping smoothly
/// as the player moves deeper inside the building or onto upper/basement floors.
fn calculate_ambient_sound_volumes(
    exposure: &TileWeatherExposure,
    room_topology: &RoomTopology,
    player_bpos: &BoardPosition,
) -> (f32, f32) {
    if exposure.map_size == (0, 0, 0) {
        return (0.00001, 0.00001);
    }

    let x = player_bpos.x as i32;
    let y = player_bpos.y as i32;
    let z = player_bpos.z as i32;

    let is_room = room_topology.room_tiles.contains_key(player_bpos);
    let bfs_depth = exposure.interior_depth_at(x, y, z);
    let floors_above = exposure.floors_above_at(x, y, z);

    let house_volume = house_volume_from_exposure(is_room, bfs_depth, floors_above);
    let street_volume = ((1.0 - (house_volume / HOUSE_BG_PEAK_LINEAR)) * HOUSE_BG_PEAK_LINEAR)
        .clamp(0.00001, HOUSE_BG_PEAK_LINEAR);

    (house_volume, street_volume)
}

/// Pure curve mapping structural depth (`interior_bfs_depth`, `floors_above`) to `BG House` gain.
pub(crate) fn house_volume_from_exposure(is_room: bool, bfs_depth: f32, floors_above: u8) -> f32 {
    if !is_room && bfs_depth <= 0.0 {
        return 0.00001;
    }

    // Each floor above (or basement penalty) adds 4 tiles of acoustic depth.
    let effective_depth =
        (bfs_depth.max(if is_room { 1.0 } else { 0.0 })) + (floors_above as f32) * 4.0;
    let ramp = 1.0 - (-effective_depth / 8.0).exp();
    (ramp * HOUSE_BG_PEAK_LINEAR).clamp(0.00001, HOUSE_BG_PEAK_LINEAR)
}

pub(crate) fn apply_exhale_ambient_targets(
    house_volume: f32,
    street_volume: f32,
    haunting_cleared: bool,
) -> (f32, f32) {
    if haunting_cleared {
        (0.0, street_volume.max(2.5))
    } else {
        (house_volume, street_volume)
    }
}

pub(crate) fn exhale_ambient_speeds(haunting_cleared: bool) -> (f32, f32) {
    if haunting_cleared {
        (2.0, 0.9)
    } else {
        (0.4, 0.4)
    }
}

/// Resolves the active listener board position and remote mic gain for depth-based
/// `BG House` room tone with precedence:
/// 1. `ActiveViewpoint` (`is_remote_feed()`, CCTV `Camera Feed`)
/// 2. `ActiveAudioMonitor` (`is_active()`, deployed `Recorder` `[Listen]`)
/// 3. Local `MainPlayer`
pub(crate) fn resolve_bg_house_listener(
    player_pos: &Position,
    active_vp: Option<&ActiveViewpoint>,
    audio_monitor: Option<&ActiveAudioMonitor>,
) -> (BoardPosition, f32) {
    if let Some(vp) = active_vp.filter(|v| v.is_remote_feed()) {
        let rf = if vp.rf_loss.is_finite() {
            vp.rf_loss.clamp(0.0, 1.0)
        } else {
            0.0
        };
        (vp.position.to_board_position(), 0.65 * (1.0 - 0.35 * rf))
    } else if let Some(mon) = audio_monitor.filter(|m| m.is_active()) {
        let rf = if mon.rf_loss.is_finite() {
            mon.rf_loss.clamp(0.0, 1.0)
        } else {
            0.0
        };
        (mon.position.to_board_position(), 0.78 * (1.0 - 0.35 * rf))
    } else {
        (player_pos.to_board_position(), 1.0)
    }
}

/// System that updates ambient sound volumes based on player visibility,
/// audio settings, and mute effects.
///
/// This system:
/// 1. Calculates ambient sound volumes based on active listener depth
/// 2. Calculates HeartBeat volume based on player health (analog/fuzzy logic)
/// 3. Calculates Insane volume based on player sanity (analog/fuzzy logic)
/// 4. Applies dB-based smoothing for perceptual volume transitions
/// 5. Applies audio settings (volume_ambient, volume_master)
/// 6. Applies mute effects from the ambient mute controller
/// 7. Updates the actual VolumeNode volumes for GameSound entities
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_ambient_sound_volumes(
    game_sound_query: Query<(&GameSound, &SampleEffects)>,
    mut q_volume: Query<&mut VolumeNode>,
    mut q_insane_filter: Query<&mut InsaneLowpassNode>,
    player_query: Query<(&Position, &PlayerVitals, Has<PlayerSpectating>), With<MainPlayer>>,
    active_vp: Option<Res<ActiveViewpoint>>,
    audio_monitor: Option<Res<ActiveAudioMonitor>>,
    room_topology: Res<RoomTopology>,
    weather_exposure: Res<TileWeatherExposure>,
    audio_settings: Res<Persistent<AudioSettings>>,
    ambient_mute_controller: Res<AmbientMuteController>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    mut prev_cleared: Local<bool>,
    mut local_audio: LocalAudioEmitter,
) {
    let dt_secs = local_audio.time.delta_secs();

    // Get player position and viewer data
    let Ok((player_pos, vitals, is_spectating)) = player_query.single() else {
        return;
    };
    let (listener_bpos, bg_house_remote_gain) =
        resolve_bg_house_listener(player_pos, active_vp.as_deref(), audio_monitor.as_deref());

    let now_cleared = haunting_cleared.is_some_and(|h| h.cleared);
    if !*prev_cleared && now_cleared {
        local_audio.play_audio_nopos(
            "third_party_cc0/sounds/exhale_air_release.ogg".to_string(),
            0.55,
        );
    }
    *prev_cleared = now_cleared;

    // Calculate the base ambient volumes from pre-baked structural interior depth
    // at the active listener (CCTV / Recorder / local MainPlayer).
    let (house_volume, street_volume) =
        calculate_ambient_sound_volumes(&weather_exposure, &room_topology, &listener_bpos);
    let (house_volume, _street_volume) =
        apply_exhale_ambient_targets(house_volume, street_volume, now_cleared);
    let house_volume = house_volume * bg_house_remote_gain;

    // Calculate HeartBeat volume based on health (analog/fuzzy logic)
    // HeartBeat should get louder as health gets lower
    let health_ratio = (vitals.health / 100.0).clamp(0.0, 1.0);
    let heartbeat_volume = if !is_spectating && health_ratio < 0.5 {
        // Health is below 50%, calculate heartbeat intensity
        let health_deficit = 1.0 - health_ratio; // 0.5 to 1.0
        let intensity: f32 = ((health_deficit - 0.5) * 2.0).clamp(0.0, 1.0); // 0.0 to 1.0 when health 50% to 0%
        intensity.powf(0.8) // Smooth curve, gets louder faster as health drops
    } else {
        0.0 // No heartbeat when health is above 50%
    };

    // Calculate Insane low-pass lead-in (100 Hz) + full-band dry mix from sanity
    let sanity_ratio = (vitals.sanity / 100.0).clamp(0.0, 1.0);
    let (insane_lp_gain, insane_dry_gain) = insane_filter_gains(sanity_ratio, is_spectating);
    let insane_volume = if insane_lp_gain > 0.0 || insane_dry_gain > 0.0 {
        1.0
    } else {
        0.0
    };

    // Apply audio settings
    let ambient_volume_setting = audio_settings.volume_ambient.as_f32();
    let master_volume_setting = audio_settings.volume_master.as_f32();

    // Apply mute effects (multiplicative)
    let mute_multiplier = ambient_mute_controller.current_multiplier();

    // Volume scaling factors
    let volume_factor = 2.0 * master_volume_setting * ambient_volume_setting;
    let (house_speed, street_speed) = exhale_ambient_speeds(now_cleared);

    // Update each ambient sound entity
    for (game_sound, effects) in &game_sound_query {
        if game_sound.class == SoundType::Insane
            && let Ok(mut filter_node) = q_insane_filter.get_effect_mut(effects)
        {
            filter_node.lowpass_gain = insane_lp_gain;
            filter_node.dry_gain = insane_dry_gain;
        }
        if let Ok(mut volume_node) = q_volume.get_effect_mut(effects) {
            let (base_volume, speed) = match game_sound.class {
                SoundType::BackgroundHouse => (house_volume, house_speed),
                SoundType::BackgroundStreet => (0.0, street_speed),
                SoundType::HeartBeat => (heartbeat_volume, 2.0),
                SoundType::Insane => (insane_volume, 2.0),
            };

            // Calculate target volume: base * mute (settings are applied in volume_factor)
            let calculated_volume = base_volume * mute_multiplier;

            // Apply cubic-based smoothing for all tracks
            let current_linear = volume_node.volume.linear();
            let target_linear = calculated_volume * volume_factor;
            let new_volume = smooth_volume(current_linear, target_linear, speed, dt_secs);

            // Apply to volume node
            volume_node.volume = Volume::Linear(new_volume.clamp(0.00001, 10.0));
        } else {
            warn!(
                "GameSound {:?} has no VolumeNode in its SampleEffects chain; \
                audio pool spawn/wiring may be broken",
                game_sound.class
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn haunting_cleared_drops_background_house_to_zero() {
        let (house_normal, street_normal) = apply_exhale_ambient_targets(1.5, 0.8, false);
        assert_eq!(house_normal, 1.5);
        assert_eq!(street_normal, 0.8);

        let (house_cleared, street_cleared) = apply_exhale_ambient_targets(1.5, 0.8, true);
        assert_eq!(house_cleared, 0.0);
        assert!(street_cleared >= 2.5);

        let (house_speed, _) = exhale_ambient_speeds(true);
        assert!(house_speed > 1.0);
    }

    #[test]
    fn house_volume_ramps_smoothly_with_interior_depth_and_floors() {
        let outside = house_volume_from_exposure(false, 0.0, 0);
        let doorway = house_volume_from_exposure(true, 1.0, 0);
        let inner_room = house_volume_from_exposure(true, 6.0, 0);
        let deep_basement = house_volume_from_exposure(true, 12.0, 2);

        assert!(outside <= 0.0001);
        assert!(doorway > outside);
        assert!(inner_room > doorway);
        assert!(deep_basement > inner_room);
        assert!(deep_basement <= HOUSE_BG_PEAK_LINEAR);
    }

    #[test]
    fn bg_house_listener_follows_active_viewpoint_and_audio_monitor() {
        use unspatial_core::direction::Direction;
        use unspatial_core::viewpoint::{RemoteFeedKind, ViewMode};

        let van_pos = Position::new_i64(0, 0, 0);
        let recorder_pos = Position::new_i64(6, 6, 0);
        let cctv_pos = Position::new_i64(10, 10, 1);

        let monitor = ActiveAudioMonitor {
            target_recorder: Some(Entity::from_bits(1)),
            position: recorder_pos,
            direction: Direction::new_right(),
            rf_loss: 0.0,
        };
        let cctv = ActiveViewpoint {
            mode: ViewMode::RemoteFeed {
                entity: Entity::from_bits(2),
                kind: RemoteFeedKind::Videocam,
            },
            entity: Some(Entity::from_bits(2)),
            position: cctv_pos,
            direction: Direction::new_right(),
            ..default()
        };

        let (bpos_local, gain_local) = resolve_bg_house_listener(&van_pos, None, None);
        assert_eq!(bpos_local, van_pos.to_board_position());
        assert_eq!(gain_local, 1.0);

        let (bpos_mon, gain_mon) = resolve_bg_house_listener(&van_pos, None, Some(&monitor));
        assert_eq!(bpos_mon, recorder_pos.to_board_position());
        assert!((gain_mon - 0.78).abs() < 1e-5);

        let (bpos_cctv, gain_cctv) =
            resolve_bg_house_listener(&van_pos, Some(&cctv), Some(&monitor));
        assert_eq!(bpos_cctv, cctv_pos.to_board_position());
        assert!((gain_cctv - 0.65).abs() < 1e-5);

        // Verify remote indoor room resolves non-silent BG House gain while Van stays silent.
        let mut topology = RoomTopology::default();
        topology
            .room_tiles
            .insert(recorder_pos.to_board_position(), "LivingRoom".to_string());
        let mut exposure = TileWeatherExposure {
            map_size: (16, 16, 2),
            interior_bfs_depth: ndarray::Array3::zeros((16, 16, 2)),
            floors_above: ndarray::Array3::zeros((16, 16, 2)),
            ..Default::default()
        };
        exposure.interior_bfs_depth[(6, 6, 0)] = 6.0;

        let (van_house, _) = calculate_ambient_sound_volumes(&exposure, &topology, &bpos_local);
        let (mon_house, _) = calculate_ambient_sound_volumes(&exposure, &topology, &bpos_mon);
        assert!(van_house <= 0.0001);
        assert!(mon_house * gain_mon > 0.25);
    }
}
