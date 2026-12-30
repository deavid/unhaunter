use crate::metrics;
use crate::plugin::UnSpatialPool;
use bevy::prelude::*;
use bevy_persistent::Persistent;
use bevy_seedling::firewheel::dsp::distance_attenuation::DistanceAttenuation;
use bevy_seedling::nodes::itd::{ItdConfig, ItdNode};
use bevy_seedling::prelude::*;
use unaudiospatial_core::acoustics::{ActiveAudioMonitor, RoomAcousticTracker};
use unaudiospatial_core::components::{
    AudioCategory, FlatAudio, SpatialAudioDelayedDespawn, SpatialAudioInstance,
};
use unaudiospatial_core::events::{LocalSoundEvent, SoundEvent};
use unaudiospatial_core::listener::{AcousticZone, SpatialListener};
use unboard_core::resources::board_topology::BoardCollisionField;
use unboard_core::resources::visibility_data::VisibilityData;
use unmetrics_core::metrics::SendMetric;
use unreplicon_core::messages::ReplicatedSoundEvent;
use unreplicon_core::ownership::Owner;
use unsettings_core::audio::{AudioSettings, SoundOutput};
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;

/// Minimum frame gap between two plays of the same sound to not be considered spam.
const AUDIO_SPAM_FRAME_THRESHOLD: u32 = 4;

pub(crate) struct SpatialParams {
    pub offset: bevy_seedling::firewheel::vector::Vec3,
    pub direction: Vec3,
    pub muffle_cutoff_hz: f32,
    pub panning_threshold: f32,
}

pub(crate) fn compute_spatial_params(
    player_position: &Position,
    player_dir: &Direction,
    sound_position: Option<Position>,
    is_mono: bool,
) -> SpatialParams {
    let aim = Vec2::new(player_dir.dx, player_dir.dy);
    let fwd = aim.normalize_or_zero();
    let fwd = if fwd == Vec2::ZERO { Vec2::Y } else { fwd };
    let right = Vec2::new(fwd.y, -fwd.x);

    let dist = sound_position
        .map(|pos| player_position.distance_zf(&pos, 12.5))
        .unwrap_or(0.0);

    let pos_val = sound_position.unwrap_or(*player_position);
    let delta = pos_val.delta(*player_position);

    let damp_lr = (dist / 2.0).clamp(0.0, 1.0);
    let damp_fb = (dist / 0.25).clamp(0.0, 1.0);

    let o_local_x = delta.dx * right.x + delta.dy * right.y;
    let o_local_y = delta.dx * fwd.x + delta.dy * fwd.y;

    let local_x = o_local_x * damp_lr;
    let local_y = o_local_y * damp_fb;
    let local_z = delta.dz * 12.5 * damp_lr + 0.5;

    let length_2 = (local_x * local_x + local_y * local_y + local_z * local_z).max(0.0000001);
    let length = length_2.sqrt();
    let far_enough = (length_2 / 4.0).tanh();
    let direction = Vec3::new(
        (local_x / length * far_enough).powi(3),
        local_y / length,
        local_z / length,
    )
    .normalize_or_zero();

    let dist_ratio = (dist / 100.0).clamp(0.0, 1.0);
    let base_muffle_hz = (9.9034f32 - (5.9914f32 * dist_ratio)).exp();

    let inv_behind = if direction.y < 0.0 {
        let behind_factor = -direction.y; // 0.0 at sides, 1.0 directly behind
        let penalty_curve = behind_factor * behind_factor;
        penalty_curve / 800.0 // At 180 degrees, pulls constraint down precisely towards ~800Hz
    } else {
        0.0
    };

    let inv_floor = if delta.dz.abs() > 0.8 {
        let z_factor = ((delta.dz.abs() - 0.8) / 0.7).clamp(0.0, 1.0); // Full penalty by 1.5 tiles up/down
        z_factor / 400.0 // Floors muffle extremely heavily (towards ~400Hz max)
    } else {
        0.0
    };

    let muffle_cutoff_hz =
        (1.0 / ((1.0 / base_muffle_hz) + inv_behind + inv_floor)).clamp(20.0, 20_480.0);

    let is_spatial = sound_position.is_some() && !is_mono;

    let offset = if is_spatial {
        bevy_seedling::firewheel::vector::Vec3::new(local_x, local_y, local_z)
    } else {
        bevy_seedling::firewheel::vector::Vec3::new(0.0, 0.0, 0.0)
    };

    SpatialParams {
        offset,
        direction,
        muffle_cutoff_hz,
        panning_threshold: 0.3 * far_enough,
    }
}

/// Stores the unoccluded linear gain (prior to remote feed and LoS occlusion) on
/// positional [`SpatialAudioInstance`] entities so [`update_spatial_audio`] can update
/// dynamic 260 Hz LoS muffling and attenuation as the listener moves or switches feeds.
#[derive(Component, Debug, Clone, Copy)]
pub struct DynamicLosAudio {
    pub unoccluded_volume: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct PlayOcclusionParams {
    /// Persistent structural/zone cutoff cap stored on `SpatialAudioInstance`.
    structural_cap_hz: Option<f32>,
    /// Transient listener attenuation (`cctv_gain * los_gain`).
    listener_gain: f32,
    /// Transient listener cutoff cap (`min(cctv_cap_hz, los_cap_hz)`).
    listener_cap_hz: Option<f32>,
    /// Whether `update_spatial_audio` should dynamically re-evaluate LoS & gain.
    track_dynamic_los: bool,
}

#[inline]
fn min_cap(a: Option<f32>, b: Option<f32>) -> Option<f32> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn play_sound_event(
    sound_event: &SoundEvent,
    player_position: &Position,
    player_dir: &Direction,
    audio_settings: &Persistent<AudioSettings>,
    asset_server: &AssetServer,
    commands: &mut Commands,
    q_instances: &Query<(Entity, &SpatialAudioInstance), Without<SpatialAudioDelayedDespawn>>,
    cur_frame: u32,
    now: f32,
    occ: PlayOcclusionParams,
) {
    // Deduplication & Spam Detection
    let mut is_spam = false;
    let reverb_file = sound_event.sound_file.replace("sounds/", "reverbs/");

    for (entity, instance) in q_instances.iter() {
        if instance.sound_file == sound_event.sound_file || instance.sound_file == reverb_file {
            let frame_diff = cur_frame.saturating_sub(instance.spawn_frame);
            if !instance.is_reverb && frame_diff < AUDIO_SPAM_FRAME_THRESHOLD {
                warn!(
                    "AUDIO SPAM: Sound '{}' triggered too rapidly ({} frames). Skipping.",
                    sound_event.sound_file, frame_diff
                );
                is_spam = true;
                break;
            } else {
                commands
                    .entity(entity)
                    .insert(SpatialAudioDelayedDespawn::new(0.3));
            }
        }
    }

    if is_spam {
        return;
    }

    let dist = sound_event
        .position
        .map(|pos| player_position.distance_zf(&pos, 12.5))
        .unwrap_or(0.0);

    let is_mono = audio_settings.sound_output == SoundOutput::Mono;
    let params = compute_spatial_params(player_position, player_dir, sound_event.position, is_mono);

    let base_vol = sound_event.volume
        * audio_settings.volume_effects.as_f32()
        * audio_settings.volume_master.as_f32();
    if !base_vol.is_finite() {
        warn!(
            "Skipping sound '{}' with non-finite volume: {}",
            sound_event.sound_file, base_vol
        );
        return;
    }

    let mono_div = if is_mono { 1.0 + dist * 0.4 } else { 1.0 };
    let unoccluded_dry = base_vol / mono_div;
    let dry_vol = (unoccluded_dry * occ.listener_gain).clamp(0.0, 1.0);

    let rev_max_ratio = 2.0;
    let rev_ramp = (dist / 20.0).clamp(0.0, 1.0);
    let unoccluded_rev = (base_vol * rev_max_ratio * rev_ramp) / mono_div;
    let rev_vol = (unoccluded_rev * occ.listener_gain).clamp(0.0, 1.0);

    let direction = params.direction;
    let offset = params.offset;
    let eff_cap = min_cap(occ.structural_cap_hz, occ.listener_cap_hz);
    let muffle_hz = match eff_cap {
        Some(cap) => params.muffle_cutoff_hz.min(cap),
        None => params.muffle_cutoff_hz,
    };
    let panning_threshold = params.panning_threshold;

    trace!("ITD direction: {direction:?}");

    let mut dry_cmd = commands.spawn((
        SpatialAudioInstance {
            sound_file: sound_event.sound_file.clone(),
            is_reverb: false,
            initial_volume: dry_vol,
            spawn_time: now,
            spawn_frame: cur_frame,
            position: sound_event.position,
            muffle_cutoff_cap_hz: occ.structural_cap_hz,
        },
        SamplePlayer::new(asset_server.load(sound_event.sound_file.clone())),
        sample_effects![
            VolumeNode {
                volume: Volume::Linear(dry_vol),
                smooth_seconds: 0.0005,
                ..default()
            },
            SpatialBasicNode {
                offset,
                muffle_cutoff_hz: muffle_hz,
                smooth_seconds: 0.0005,
                downmix: false,
                panning_threshold,
                ..default()
            },
            (
                ItdNode { direction },
                ItdConfig {
                    inter_ear_distance: 0.11,
                    ..default()
                }
            )
        ],
        UnSpatialPool,
    ));
    if occ.track_dynamic_los {
        dry_cmd.insert(DynamicLosAudio {
            unoccluded_volume: unoccluded_dry,
        });
    }

    if rev_vol > 0.001 || (occ.track_dynamic_los && unoccluded_rev > 0.001) {
        let mut rev_cmd = commands.spawn((
            SpatialAudioInstance {
                sound_file: reverb_file.clone(),
                is_reverb: true,
                initial_volume: rev_vol,
                spawn_time: now,
                spawn_frame: cur_frame,
                position: sound_event.position,
                muffle_cutoff_cap_hz: occ.structural_cap_hz,
            },
            SamplePlayer::new(asset_server.load(reverb_file)),
            sample_effects![
                VolumeNode {
                    volume: Volume::Linear(rev_vol),
                    smooth_seconds: 0.0005,
                    ..default()
                },
                SpatialBasicNode {
                    offset,
                    muffle_cutoff_hz: muffle_hz,
                    distance_attenuation: DistanceAttenuation {
                        distance_gain_factor: 0.25,
                        ..default()
                    },
                    smooth_seconds: 0.0005,
                    downmix: false,
                    panning_threshold,
                    ..default()
                },
                (
                    ItdNode { direction },
                    ItdConfig {
                        inter_ear_distance: 0.11,
                        ..default()
                    }
                )
            ],
            UnSpatialPool,
        ));
        if occ.track_dynamic_los {
            rev_cmd.insert(DynamicLosAudio {
                unoccluded_volume: unoccluded_rev,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn local_spatial_audio_playback(
    mut sound_events: MessageReader<LocalSoundEvent>,
    asset_server: Res<AssetServer>,
    qp: Query<(&Position, &Direction, Option<&VisibilityData>), With<SpatialListener>>,
    active_vp: Option<Res<unspatial_core::viewpoint::ActiveViewpoint>>,
    audio_monitor: Option<Res<ActiveAudioMonitor>>,
    bcf: Option<Res<BoardCollisionField>>,
    mut commands: Commands,
    audio_settings: Res<Persistent<AudioSettings>>,
    time: Res<Time>,
    mut last_error_log: Local<f32>,
    q_instances: Query<(Entity, &SpatialAudioInstance), Without<SpatialAudioDelayedDespawn>>,
) {
    let measure = metrics::SOUND_PLAYBACK.time_measure();
    let now = time.elapsed_secs();
    let cur_frame = (now * 60.0) as u32;
    let mut can_log = now - *last_error_log > 1.0;
    let Ok((player_position, player_dir, visibility_data)) = qp.single() else {
        if can_log {
            warn!("player not found!");
            *last_error_log = now;
        }
        measure.end_ms();
        return;
    };
    let (listener_pos, listener_dir, cctv_gain, cctv_cap_hz) = resolve_audio_listener_with_monitor(
        player_position,
        player_dir,
        active_vp.as_deref(),
        audio_monitor.as_deref(),
    );

    for sound_event in sound_events.read() {
        if !listener_pos.is_finite() && can_log {
            error!("Listener position is not finite: {listener_pos:?}");
            *last_error_log = now;
            can_log = false;
        }

        let replicated_view = SoundEvent::from(sound_event);
        let is_positional = replicated_view.position.is_some();
        let (eff_pos, eff_dir, occ) = if is_positional {
            let (los_gain, los_cap) = resolve_positional_los_occlusion(
                replicated_view.position,
                active_vp.as_deref(),
                audio_monitor.as_deref(),
                visibility_data,
                bcf.as_deref(),
            );
            (
                listener_pos,
                listener_dir,
                PlayOcclusionParams {
                    structural_cap_hz: None,
                    listener_gain: cctv_gain * los_gain,
                    listener_cap_hz: min_cap(cctv_cap_hz, los_cap),
                    track_dynamic_los: true,
                },
            )
        } else {
            (
                player_position,
                player_dir,
                PlayOcclusionParams {
                    structural_cap_hz: None,
                    listener_gain: 1.0,
                    listener_cap_hz: None,
                    track_dynamic_los: false,
                },
            )
        };

        play_sound_event(
            &replicated_view,
            eff_pos,
            eff_dir,
            &audio_settings,
            &asset_server,
            &mut commands,
            &q_instances,
            cur_frame,
            now,
            occ,
        );
    }
    measure.end_ms();
}

/// Ticks and decays client-side `RoomAcousticTracker` impulses and peak-holds.
pub fn tick_room_acoustics(time: Res<Time>, mut tracker: ResMut<RoomAcousticTracker>) {
    tracker.tick(time.delta_secs());
}

/// Clears `RoomAcousticTracker` and `ActiveAudioMonitor` when leaving a mission.
pub fn clear_room_acoustics(
    mut tracker: ResMut<RoomAcousticTracker>,
    mut monitor: ResMut<ActiveAudioMonitor>,
) {
    tracker.clear();
    monitor.clear();
}

/// Resolves listener pose and optional remote mic attenuation `(gain, muffle_cap_hz)`
/// with precedence:
/// 1. `ActiveViewpoint` (`is_remote_feed()`, CCTV `Camera Feed`)
/// 2. `ActiveAudioMonitor` (deployed `Recorder` `[Listen]`)
/// 3. Local `MainPlayer` `SpatialListener`
pub fn resolve_audio_listener_with_monitor<'a>(
    local_pos: &'a Position,
    local_dir: &'a Direction,
    active_vp: Option<&'a unspatial_core::viewpoint::ActiveViewpoint>,
    audio_monitor: Option<&'a ActiveAudioMonitor>,
) -> (&'a Position, &'a Direction, f32, Option<f32>) {
    if let Some(vp) = active_vp.filter(|v| v.is_remote_feed()) {
        let rf = if vp.rf_loss.is_finite() {
            vp.rf_loss.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let gain = 0.65 * (1.0 - 0.35 * rf);
        let cap_hz = 1800.0 - 650.0 * rf;
        (&vp.position, &vp.direction, gain, Some(cap_hz))
    } else if let Some(mon) = audio_monitor.filter(|m| m.is_active()) {
        let rf = if mon.rf_loss.is_finite() {
            mon.rf_loss.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let gain = 0.78 * (1.0 - 0.35 * rf);
        let cap_hz = 2200.0 - 750.0 * rf;
        (&mon.position, &mon.direction, gain, Some(cap_hz))
    } else {
        (local_pos, local_dir, 1.0, None)
    }
}

/// Resolves listener pose and optional CCTV mic attenuation `(gain, muffle_cap_hz)`
/// when `ActiveViewpoint` is watching a remote camera feed.
pub fn resolve_audio_listener<'a>(
    local_pos: &'a Position,
    local_dir: &'a Direction,
    active_vp: Option<&'a unspatial_core::viewpoint::ActiveViewpoint>,
) -> (&'a Position, &'a Direction, f32, Option<f32>) {
    resolve_audio_listener_with_monitor(local_pos, local_dir, active_vp, None)
}

#[allow(clippy::too_many_arguments)]
pub fn spatial_audio_playback(
    mut sound_events: MessageReader<SoundEvent>,
    asset_server: Res<AssetServer>,
    qp: Query<(&Position, &Direction, Option<&VisibilityData>), With<SpatialListener>>,
    active_vp: Option<Res<unspatial_core::viewpoint::ActiveViewpoint>>,
    audio_monitor: Option<Res<ActiveAudioMonitor>>,
    bcf: Option<Res<BoardCollisionField>>,
    mut acoustic_tracker: Option<ResMut<RoomAcousticTracker>>,
    mut commands: Commands,
    audio_settings: Res<Persistent<AudioSettings>>,
    time: Res<Time>,
    mut last_error_log: Local<f32>,
    q_instances: Query<(Entity, &SpatialAudioInstance), Without<SpatialAudioDelayedDespawn>>,
) {
    let measure = metrics::SOUND_PLAYBACK.time_measure();
    let now = time.elapsed_secs();
    let cur_frame = (now * 60.0) as u32; // Time-based pseudo-frame counter
    let mut can_log = now - *last_error_log > 1.0;
    let Ok((player_position, player_dir, visibility_data)) = qp.single() else {
        if can_log {
            warn!("player not found!");
            *last_error_log = now;
        }
        measure.end_ms();
        return;
    };
    let (listener_pos, listener_dir, cctv_gain, cctv_cap_hz) = resolve_audio_listener_with_monitor(
        player_position,
        player_dir,
        active_vp.as_deref(),
        audio_monitor.as_deref(),
    );

    for sound_event in sound_events.read() {
        if let Some(spos) = sound_event.position
            && let Some(tracker) = acoustic_tracker.as_deref_mut()
        {
            tracker.push_sound_event(&sound_event.sound_file, spos, sound_event.volume);
        }
        if !listener_pos.is_finite() && can_log {
            error!("Listener position is not finite: {listener_pos:?}");
            *last_error_log = now;
            can_log = false;
        }

        let is_positional = sound_event.position.is_some();
        let (eff_pos, eff_dir, occ) = if is_positional {
            let (los_gain, los_cap) = resolve_positional_los_occlusion(
                sound_event.position,
                active_vp.as_deref(),
                audio_monitor.as_deref(),
                visibility_data,
                bcf.as_deref(),
            );
            (
                listener_pos,
                listener_dir,
                PlayOcclusionParams {
                    structural_cap_hz: None,
                    listener_gain: cctv_gain * los_gain,
                    listener_cap_hz: min_cap(cctv_cap_hz, los_cap),
                    track_dynamic_los: true,
                },
            )
        } else {
            (
                player_position,
                player_dir,
                PlayOcclusionParams {
                    structural_cap_hz: None,
                    listener_gain: 1.0,
                    listener_cap_hz: None,
                    track_dynamic_los: false,
                },
            )
        };

        play_sound_event(
            sound_event,
            eff_pos,
            eff_dir,
            &audio_settings,
            &asset_server,
            &mut commands,
            &q_instances,
            cur_frame,
            now,
            occ,
        );
    }
    measure.end_ms();
}

/// Computes `(gain_mult, muffle_cap_hz)` for positional world sounds based on the
/// active `VisibilityData` line-of-sight field at `sound_pos`.
/// - No LoS (`vis <= 0.05`): heavily muffled (`260 Hz` cap, `0.62x` gain).
/// - Partial LoS (`0.05..0.45`): smoothly opens from `260 Hz` -> `2400 Hz`.
/// - Clear LoS (`vis >= 0.45`): unmuffled (`1.0x`, `None`).
fn positional_los_occlusion(
    sound_pos: Option<Position>,
    visibility_data: Option<&VisibilityData>,
) -> (f32, Option<f32>) {
    let (Some(pos), Some(vf)) = (sound_pos, visibility_data) else {
        return (1.0, None);
    };
    let dims = vf.visibility_field.dim();
    if dims.0 == 0 || dims.1 == 0 || dims.2 == 0 {
        return (1.0, None);
    }
    let vis = pos
        .to_board_position()
        .ndidx_checked(dims)
        .map(|idx| vf.visibility_field[idx])
        .unwrap_or(0.0);
    if vis >= 0.45 {
        (1.0, None)
    } else if vis <= 0.05 {
        (0.62, Some(260.0))
    } else {
        let t = ((vis - 0.05) / 0.40).clamp(0.0, 1.0);
        let gain = 0.62 + 0.38 * t;
        let cutoff_hz = 260.0 + (2400.0 - 260.0) * t;
        (gain, Some(cutoff_hz))
    }
}

/// Evaluates LoS from a deployed `ActiveAudioMonitor` (Recorder `[Listen]`) via
/// `BoardCollisionField`, because `MainPlayer`'s `VisibilityData` still reflects
/// the Van rather than the Recorder when no remote camera feed is active.
fn monitor_los_occlusion(
    listener_pos: &Position,
    sound_pos: Option<Position>,
    bcf: Option<&BoardCollisionField>,
) -> (f32, Option<f32>) {
    let (Some(spos), Some(field)) = (sound_pos, bcf) else {
        return (1.0, None);
    };
    let dims = field.0.dim();
    if dims.0 == 0 || dims.1 == 0 || dims.2 == 0 {
        return (1.0, None);
    }
    let src = listener_pos.to_board_position();
    let dst = spos.to_board_position();
    if src.z != dst.z {
        return (0.62, Some(260.0));
    }
    if src == dst {
        return (1.0, None);
    }
    let dist_xy = ((spos.x - listener_pos.x).powi(2) + (spos.y - listener_pos.y).powi(2)).sqrt();
    let steps = (dist_xy / 0.25).ceil().max(1.0) as usize;
    for i in 0..steps {
        let t = i as f32 / steps as f32;
        let sample = Position {
            x: listener_pos.x + (spos.x - listener_pos.x) * t,
            y: listener_pos.y + (spos.y - listener_pos.y) * t,
            z: listener_pos.z,
            visual_priority: 0.0,
        };
        let bp = sample.to_board_position();
        if bp == dst {
            continue;
        }
        let passable = bp
            .ndidx_checked(dims)
            .is_some_and(|idx| field.0[idx].player_free || field.0[idx].see_through);
        if !passable {
            return (0.62, Some(260.0));
        }
    }
    (1.0, None)
}

fn resolve_positional_los_occlusion(
    sound_pos: Option<Position>,
    active_vp: Option<&unspatial_core::viewpoint::ActiveViewpoint>,
    audio_monitor: Option<&ActiveAudioMonitor>,
    visibility_data: Option<&VisibilityData>,
    bcf: Option<&BoardCollisionField>,
) -> (f32, Option<f32>) {
    let using_monitor_only = !active_vp.is_some_and(|v| v.is_remote_feed())
        && audio_monitor.is_some_and(|m| m.is_active());
    if using_monitor_only && let Some(mon) = audio_monitor {
        return monitor_los_occlusion(&mon.position, sound_pos, bcf);
    }
    positional_los_occlusion(sound_pos, visibility_data)
}

#[allow(clippy::too_many_arguments)]
pub fn replicated_spatial_audio_playback(
    mut sound_events: MessageReader<ReplicatedSoundEvent>,
    asset_server: Res<AssetServer>,
    qp: Query<
        (
            &Position,
            &Direction,
            Option<&Owner>,
            Option<&AcousticZone>,
            Option<&VisibilityData>,
        ),
        With<SpatialListener>,
    >,
    active_vp: Option<Res<unspatial_core::viewpoint::ActiveViewpoint>>,
    audio_monitor: Option<Res<ActiveAudioMonitor>>,
    bcf: Option<Res<BoardCollisionField>>,
    mut acoustic_tracker: Option<ResMut<RoomAcousticTracker>>,
    mut commands: Commands,
    audio_settings: Res<Persistent<AudioSettings>>,
    time: Res<Time>,
    mut last_error_log: Local<f32>,
    q_instances: Query<(Entity, &SpatialAudioInstance), Without<SpatialAudioDelayedDespawn>>,
) {
    let measure = metrics::SOUND_PLAYBACK.time_measure();
    let now = time.elapsed_secs();
    let cur_frame = (now * 60.0) as u32;
    let mut can_log = now - *last_error_log > 1.0;
    let Ok((player_position, player_dir, local_owner, listener_zone, visibility_data)) =
        qp.single()
    else {
        if can_log {
            warn!("player not found!");
            *last_error_log = now;
        }
        measure.end_ms();
        return;
    };
    let (listener_pos, listener_dir, cctv_gain, cctv_cap_hz) = resolve_audio_listener_with_monitor(
        player_position,
        player_dir,
        active_vp.as_deref(),
        audio_monitor.as_deref(),
    );

    let local_owner_id = local_owner.map(|o| o.0);

    for ev in sound_events.read() {
        if let Some([x, y, z]) = ev.position
            && let Some(tracker) = acoustic_tracker.as_deref_mut()
        {
            tracker.push_sound_event(
                &ev.sound_file,
                Position {
                    x,
                    y,
                    z,
                    visual_priority: 0.0,
                },
                ev.volume,
            );
        }
        if !listener_pos.is_finite() && can_log {
            error!("Listener position is not finite: {listener_pos:?}");
            *last_error_log = now;
            can_log = false;
        }

        let is_triggerer = local_owner_id.is_some_and(|id| id == ev.triggerer);
        let mut volume = ev.volume;
        let mut structural_cap_hz: Option<f32> = None;

        if !is_triggerer {
            volume *= 0.4;
            structural_cap_hz = min_cap(structural_cap_hz, Some(1200.0));
        }
        if ev
            .zone
            .is_some_and(|z| listener_zone.map(|lz| lz.0) != Some(z))
        {
            volume *= 0.2;
            structural_cap_hz = min_cap(structural_cap_hz, Some(400.0));
        }
        let sound_pos = ev.position.map(|[x, y, z]| Position {
            x,
            y,
            z,
            visual_priority: 0.0,
        });
        let (eff_pos, eff_dir, occ) = if sound_pos.is_some() {
            let (los_gain, los_cap) = resolve_positional_los_occlusion(
                sound_pos,
                active_vp.as_deref(),
                audio_monitor.as_deref(),
                visibility_data,
                bcf.as_deref(),
            );
            (
                listener_pos,
                listener_dir,
                PlayOcclusionParams {
                    structural_cap_hz,
                    listener_gain: cctv_gain * los_gain,
                    listener_cap_hz: min_cap(cctv_cap_hz, los_cap),
                    track_dynamic_los: true,
                },
            )
        } else {
            (
                player_position,
                player_dir,
                PlayOcclusionParams {
                    structural_cap_hz,
                    listener_gain: 1.0,
                    listener_cap_hz: None,
                    track_dynamic_los: false,
                },
            )
        };

        let sound_event = SoundEvent {
            sound_file: ev.sound_file.clone(),
            volume,
            position: sound_pos,
        };

        play_sound_event(
            &sound_event,
            eff_pos,
            eff_dir,
            &audio_settings,
            &asset_server,
            &mut commands,
            &q_instances,
            cur_frame,
            now,
            occ,
        );
    }
    measure.end_ms();
}

pub fn process_audio_delayed_despawns(
    mut commands: Commands,
    time: Res<Time>,
    mut q_fadeouts: Query<(Entity, &mut SpatialAudioDelayedDespawn)>,
) {
    for (entity, mut fadeout) in q_fadeouts.iter_mut() {
        fadeout.timer.tick(time.delta());
        if fadeout.timer.just_finished() {
            commands.entity(entity).despawn();
        }
    }
}

pub fn monitor_audio_pileup(
    q_audio_players: Query<&SamplePlayer>,
    time: Res<Time>,
    asset_server: Res<AssetServer>,
    mut last_warn: Local<f32>,
) {
    let count = q_audio_players.iter().count();
    let now = time.elapsed_secs();
    if count > 30 && now - *last_warn > 1.0 {
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for player in q_audio_players.iter() {
            let path = asset_server
                .get_path(&player.sample)
                .map(|p| p.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            *counts.entry(path).or_insert(0) += 1;
        }
        let mut details: Vec<_> = counts.into_iter().filter(|(_, c)| *c > 1).collect();
        details.sort_by_key(|b| std::cmp::Reverse(b.1));

        warn!(
            "AUDIO PILEUP: {} active SamplePlayer entities detected! Details: {:?}",
            count, details
        );
        *last_warn = now;
    }
}

pub(crate) fn attach_flat_audio(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    audio_settings: Res<Persistent<AudioSettings>>,
    q_flat: Query<
        (
            Entity,
            &FlatAudio,
            Option<&unaudiospatial_core::components::AudioPlaybackSpeed>,
            Option<&SampleEffects>,
        ),
        Added<FlatAudio>,
    >,
    mut q_volume: Query<&mut VolumeNode>,
) {
    for (entity, flat, speed_opt, effects_opt) in q_flat.iter() {
        let base_vol = audio_settings.volume_master.as_f32() * flat.volume_multiplier;
        let final_vol = match flat.category {
            AudioCategory::Effects => base_vol * audio_settings.volume_effects.as_f32(),
            AudioCategory::VoiceChat => base_vol * audio_settings.volume_voice_chat.as_f32(),
            AudioCategory::Master => base_vol,
        };
        if !final_vol.is_finite() {
            warn!(
                "Skipping flat audio '{}' with non-finite volume: {}",
                flat.sound_file, final_vol
            );
            continue;
        }
        let final_vol = final_vol.max(0.0);

        let player = SamplePlayer::new(asset_server.load(&flat.sound_file));
        let mut ec = commands.entity(entity);
        if let Some(effects) = effects_opt {
            if let Ok(mut vol_node) = q_volume.get_effect_mut(effects) {
                vol_node.volume = Volume::Linear(final_vol);
            }
            // Do NOT insert DefaultPool here: DefaultPool has only a VolumeNode and attaches
            // PoolLabelContainer, which causes bevy_seedling's update_dynamic_pools to skip
            // the entity and silently bypass custom SampleEffects DSP nodes.
            ec.try_insert(player);
        } else {
            ec.try_insert((
                player,
                sample_effects![VolumeNode {
                    volume: Volume::Linear(final_vol),
                    ..default()
                }],
                DefaultPool,
            ));
        }
        if let Some(speed) = speed_opt
            && speed.0.is_finite()
            && speed.0 > 0.0
        {
            ec.try_insert(PlaybackSettings::default().with_speed(speed.0));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn update_spatial_audio(
    qp: Query<(&Position, &Direction, Option<&VisibilityData>), With<SpatialListener>>,
    active_vp: Option<Res<unspatial_core::viewpoint::ActiveViewpoint>>,
    audio_monitor: Option<Res<ActiveAudioMonitor>>,
    bcf: Option<Res<BoardCollisionField>>,
    audio_settings: Res<Persistent<AudioSettings>>,
    q_audio: Query<(
        &SpatialAudioInstance,
        &SampleEffects,
        Option<&DynamicLosAudio>,
    )>,
    mut q_volume: Query<&mut VolumeNode>,
    mut q_basic: Query<&mut SpatialBasicNode>,
    mut q_itd: Query<&mut ItdNode>,
) {
    let Ok((player_position, player_dir, visibility_data)) = qp.single() else {
        return;
    };
    let (listener_pos, listener_dir, cctv_gain, cctv_cap_hz) = resolve_audio_listener_with_monitor(
        player_position,
        player_dir,
        active_vp.as_deref(),
        audio_monitor.as_deref(),
    );

    let is_mono = audio_settings.sound_output == SoundOutput::Mono;

    for (instance, effects, dyn_los_opt) in q_audio.iter() {
        let (eff_pos, eff_dir, eff_cap) = if instance.position.is_some() {
            let base_cap = min_cap(instance.muffle_cutoff_cap_hz, cctv_cap_hz);
            let final_cap = if let Some(dyn_los) = dyn_los_opt {
                let (los_gain, los_cap) = resolve_positional_los_occlusion(
                    instance.position,
                    active_vp.as_deref(),
                    audio_monitor.as_deref(),
                    visibility_data,
                    bcf.as_deref(),
                );
                if let Ok(mut vol_node) = q_volume.get_effect_mut(effects) {
                    let target = (dyn_los.unoccluded_volume * cctv_gain * los_gain).clamp(0.0, 1.0);
                    vol_node.volume = Volume::Linear(target);
                    vol_node.smooth_seconds = 0.02;
                }
                min_cap(base_cap, los_cap)
            } else {
                base_cap
            };
            (listener_pos, listener_dir, final_cap)
        } else {
            (player_position, player_dir, instance.muffle_cutoff_cap_hz)
        };
        let params = compute_spatial_params(eff_pos, eff_dir, instance.position, is_mono);

        if let Ok(mut basic_node) = q_basic.get_effect_mut(effects) {
            basic_node.offset = params.offset;
            basic_node.muffle_cutoff_hz = match eff_cap {
                Some(cap) => params.muffle_cutoff_hz.min(cap),
                None => params.muffle_cutoff_hz,
            };
            basic_node.panning_threshold = params.panning_threshold;
            basic_node.smooth_seconds = 0.02; // 20ms during updates
        }

        if let Ok(mut itd_node) = q_itd.get_effect_mut(effects) {
            itd_node.direction = params.direction;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(x: f32, y: f32, z: f32) -> Position {
        Position {
            x,
            y,
            z,
            visual_priority: 0.0,
        }
    }

    fn vec3_len(v: bevy_seedling::firewheel::vector::Vec3) -> f32 {
        (v.x * v.x + v.y * v.y + v.z * v.z).sqrt()
    }

    #[test]
    fn spatial_params_reflect_distance_unlike_none() {
        let listener_pos = pos(10.0, 10.0, 0.0);
        let listener_dir = Direction {
            dx: 0.0,
            dy: 1.0,
            dz: 0.0,
        };

        let none_params = compute_spatial_params(&listener_pos, &listener_dir, None, false);
        let near_params = compute_spatial_params(
            &listener_pos,
            &listener_dir,
            Some(pos(10.0, 11.0, 0.0)),
            false,
        );
        let far_params = compute_spatial_params(
            &listener_pos,
            &listener_dir,
            Some(pos(10.0, 20.0, 0.0)),
            false,
        );

        assert_eq!(vec3_len(none_params.offset), 0.0);
        assert!(vec3_len(near_params.offset) < 2.0);
        assert!(vec3_len(far_params.offset) > 9.0);
        assert!(far_params.muffle_cutoff_hz < near_params.muffle_cutoff_hz);
    }

    #[test]
    fn update_spatial_audio_preserves_muffle_cap() {
        let tmp_path = std::env::temp_dir().join(format!(
            "unaudiospatial_test_audio_{}.ron",
            std::process::id()
        ));
        let persistent_audio = Persistent::<AudioSettings>::builder()
            .name("test_audio")
            .format(bevy_persistent::StorageFormat::RonPrettyWithStructNames)
            .path(&tmp_path)
            .default(AudioSettings::default())
            .build()
            .expect("build persistent audio settings");

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(persistent_audio);
        app.add_systems(Update, update_spatial_audio);

        app.world_mut().spawn((
            SpatialListener,
            pos(0.0, 0.0, 0.0),
            Direction {
                dx: 0.0,
                dy: 1.0,
                dz: 0.0,
            },
        ));

        let instance_entity = app
            .world_mut()
            .spawn((
                SpatialAudioInstance {
                    sound_file: "sounds/effects-dingdingding.ogg".to_string(),
                    is_reverb: false,
                    initial_volume: 0.08,
                    spawn_time: 0.0,
                    spawn_frame: 0,
                    position: Some(pos(0.0, 1.0, 0.0)),
                    muffle_cutoff_cap_hz: Some(400.0),
                },
                sample_effects![
                    SpatialBasicNode {
                        muffle_cutoff_hz: 400.0,
                        ..default()
                    },
                    ItdNode::default(),
                ],
            ))
            .id();

        app.update();

        let effects = app
            .world()
            .get::<SampleEffects>(instance_entity)
            .expect("SampleEffects present");
        let basic = effects
            .iter()
            .find_map(|e| app.world().get::<SpatialBasicNode>(e))
            .expect("SpatialBasicNode effect present");
        assert!(
            basic.muffle_cutoff_hz <= 400.0,
            "expected update_spatial_audio to preserve 400 Hz muffle cap, got {}",
            basic.muffle_cutoff_hz
        );
        let _ = std::fs::remove_file(tmp_path);
    }

    #[test]
    fn attach_flat_audio_preserves_preattached_sample_effects_and_updates_volume() {
        let tmp_path = std::env::temp_dir().join(format!(
            "unaudiospatial_flat_effects_test_{}.ron",
            std::process::id()
        ));
        let persistent_audio = Persistent::<AudioSettings>::builder()
            .name("test_flat_audio")
            .format(bevy_persistent::StorageFormat::RonPrettyWithStructNames)
            .path(&tmp_path)
            .default(AudioSettings::default())
            .build()
            .expect("build persistent audio settings");

        #[derive(Component)]
        struct CustomDspMarker;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_asset::<AudioSample>();
        app.insert_resource(persistent_audio);
        app.add_systems(Update, attach_flat_audio);

        let flat_entity = app
            .world_mut()
            .spawn((
                FlatAudio {
                    sound_file: "sounds/radio-on-zzt.ogg".to_string(),
                    volume_multiplier: 0.65,
                    category: AudioCategory::VoiceChat,
                },
                sample_effects![CustomDspMarker, VolumeNode::default()],
            ))
            .id();

        app.update();

        let effects = app
            .world()
            .get::<SampleEffects>(flat_entity)
            .expect("SampleEffects preserved");
        assert_eq!(effects.len(), 2);
        let has_custom = effects
            .iter()
            .any(|e| app.world().get::<CustomDspMarker>(e).is_some());
        assert!(has_custom, "expected custom effect node to be preserved");
        let vol = effects
            .iter()
            .find_map(|e| app.world().get::<VolumeNode>(e))
            .expect("VolumeNode present");
        let settings = app.world().resource::<Persistent<AudioSettings>>();
        let expected_vol =
            settings.volume_master.as_f32() * settings.volume_voice_chat.as_f32() * 0.65;
        assert!(
            matches!(vol.volume, Volume::Linear(v) if (v - expected_vol).abs() < 1e-5),
            "expected VolumeNode updated to {expected_vol}, got {:?}",
            vol.volume
        );
        assert!(
            app.world().get::<DefaultPool>(flat_entity).is_none(),
            "custom SampleEffects FlatAudio must NOT be routed into DefaultPool"
        );
        let _ = std::fs::remove_file(tmp_path);
    }

    #[test]
    fn resolve_audio_listener_precedence_cctv_over_monitor_over_player() {
        use unspatial_core::viewpoint::{ActiveViewpoint, RemoteFeedKind, ViewMode};

        let local_pos = pos(0.0, 0.0, 0.0);
        let local_dir = Direction::new_right();
        let mon_pos = pos(4.0, 5.0, 0.0);
        let cctv_pos = pos(8.0, 9.0, 1.0);
        let monitor = ActiveAudioMonitor {
            target_recorder: Some(Entity::from_bits(10)),
            position: mon_pos,
            direction: Direction::new_right(),
            rf_loss: 0.0,
        };
        let cctv = ActiveViewpoint {
            mode: ViewMode::RemoteFeed {
                entity: Entity::from_bits(20),
                kind: RemoteFeedKind::Videocam,
            },
            entity: Some(Entity::from_bits(20)),
            position: cctv_pos,
            direction: Direction::new_right(),
            ..default()
        };

        let (p, _, gain, cap) =
            resolve_audio_listener_with_monitor(&local_pos, &local_dir, None, None);
        assert_eq!(*p, local_pos);
        assert_eq!(gain, 1.0);
        assert_eq!(cap, None);

        let (p, _, gain, cap) =
            resolve_audio_listener_with_monitor(&local_pos, &local_dir, None, Some(&monitor));
        assert_eq!(*p, mon_pos);
        assert!((gain - 0.78).abs() < 1e-4);
        assert_eq!(cap, Some(2200.0));

        let (p, _, gain, cap) = resolve_audio_listener_with_monitor(
            &local_pos,
            &local_dir,
            Some(&cctv),
            Some(&monitor),
        );
        assert_eq!(*p, cctv_pos);
        assert!((gain - 0.65).abs() < 1e-4);
        assert_eq!(cap, Some(1800.0));
    }

    #[test]
    fn remote_feed_and_local_playback_enforce_260hz_los_muffling_and_dynamic_update() {
        use ndarray::Array3;
        use unboard_core::types::fielddata::CollisionFieldData;
        use unspatial_core::viewpoint::{ActiveViewpoint, RemoteFeedKind, ViewMode};

        let tmp_path = std::env::temp_dir().join(format!(
            "unaudiospatial_h4_m10_test_{}.ron",
            std::process::id()
        ));
        let persistent_audio = Persistent::<AudioSettings>::builder()
            .name("test_h4_m10_audio")
            .format(bevy_persistent::StorageFormat::RonPrettyWithStructNames)
            .path(&tmp_path)
            .default(AudioSettings::default())
            .build()
            .expect("build persistent audio settings");

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_asset::<AudioSample>();
        app.insert_resource(persistent_audio);
        app.add_message::<SoundEvent>();
        app.add_message::<LocalSoundEvent>();
        app.add_message::<ReplicatedSoundEvent>();
        app.insert_resource(ActiveViewpoint {
            mode: ViewMode::RemoteFeed {
                entity: Entity::from_bits(99),
                kind: RemoteFeedKind::Videocam,
            },
            entity: Some(Entity::from_bits(99)),
            position: pos(2.0, 2.0, 0.0),
            direction: Direction::new_right(),
            generation: 1,
            rf_loss: 0.0,
        });
        app.add_systems(
            Update,
            (
                spatial_audio_playback,
                local_spatial_audio_playback,
                replicated_spatial_audio_playback,
                update_spatial_audio,
            )
                .chain(),
        );

        let mut vis = Array3::from_elem((10, 10, 1), 0.0_f32);
        vis[(2, 2, 0)] = 1.0;
        vis[(4, 2, 0)] = 0.0; // occluded tile near CCTV
        let listener_ent = app
            .world_mut()
            .spawn((
                SpatialListener,
                pos(0.0, 0.0, 0.0), // Van is away from CCTV
                Direction::new_right(),
                VisibilityData {
                    visibility_field: vis,
                },
            ))
            .id();

        // 1. SoundEvent behind a wall relative to CCTV -> 260 Hz LoS cap (NOT skipped at 1800 Hz).
        app.world_mut().write_message(SoundEvent {
            sound_file: "sounds/footstep-1.ogg".to_string(),
            volume: 1.0,
            position: Some(pos(4.0, 2.0, 0.0)),
        });
        // 2. LocalSoundEvent behind wall -> follows ActiveViewpoint + 260 Hz LoS cap.
        app.world_mut().write_message(LocalSoundEvent {
            sound_file: "sounds/creak-1.ogg".to_string(),
            volume: 1.0,
            position: Some(pos(4.0, 2.0, 0.0)),
        });
        // 3. ReplicatedSoundEvent behind wall -> combines CCTV + 260 Hz LoS cap.
        app.world_mut().write_message(ReplicatedSoundEvent {
            sound_file: "sounds/door-1.ogg".to_string(),
            volume: 1.0,
            position: Some([4.0, 2.0, 0.0]),
            triggerer: unreplicon_core::ownership::OwnerId::Client(Entity::from_bits(1)),
            zone: None,
        });

        app.update();
        // Run update_spatial_audio on spawned entities.
        app.update();

        let mut checked = 0usize;
        for (inst, fx) in app
            .world_mut()
            .query::<(&SpatialAudioInstance, &SampleEffects)>()
            .iter(app.world())
        {
            if inst.is_reverb {
                continue;
            }
            let basic = fx
                .iter()
                .find_map(|e| app.world().get::<SpatialBasicNode>(e))
                .expect("SpatialBasicNode present");
            assert!(
                basic.muffle_cutoff_hz <= 260.0 + 1e-3,
                "expected 260 Hz LoS muffle while on remote feed for {}, got {}",
                inst.sound_file,
                basic.muffle_cutoff_hz
            );
            checked += 1;
        }
        assert_eq!(checked, 3);

        // M-10: Clear LoS at (4, 2, 0) -> update_spatial_audio dynamically opens cutoff & gain!
        app.world_mut()
            .get_mut::<VisibilityData>(listener_ent)
            .unwrap()
            .visibility_field[(4, 2, 0)] = 1.0;
        app.update();

        for (inst, fx) in app
            .world_mut()
            .query::<(&SpatialAudioInstance, &SampleEffects)>()
            .iter(app.world())
        {
            if inst.is_reverb {
                continue;
            }
            let basic = fx
                .iter()
                .find_map(|e| app.world().get::<SpatialBasicNode>(e))
                .expect("SpatialBasicNode present");
            assert!(
                basic.muffle_cutoff_hz > 1000.0,
                "expected dynamic LoS unmuffle after clearing wall for {}, got {}",
                inst.sound_file,
                basic.muffle_cutoff_hz
            );
        }

        // Verify ActiveAudioMonitor uses BoardCollisionField LoS from Recorder rather than Van VisibilityData.
        let mut bcf = Array3::from_elem(
            (10, 10, 1),
            CollisionFieldData {
                player_free: true,
                see_through: true,
                ..Default::default()
            },
        );
        bcf[(3, 2, 0)] = CollisionFieldData {
            player_free: false,
            see_through: false,
            ..Default::default()
        };
        let monitor = ActiveAudioMonitor {
            target_recorder: Some(Entity::from_bits(5)),
            position: pos(2.0, 2.0, 0.0),
            direction: Direction::new_right(),
            rf_loss: 0.0,
        };
        let vp_local = ActiveViewpoint::default();
        let bcf_res = BoardCollisionField(bcf);

        let (g_blocked, cap_blocked) = resolve_positional_los_occlusion(
            Some(pos(4.0, 2.0, 0.0)),
            Some(&vp_local),
            Some(&monitor),
            None,
            Some(&bcf_res),
        );
        assert_eq!(g_blocked, 0.62);
        assert_eq!(cap_blocked, Some(260.0));

        let (g_clear, cap_clear) = resolve_positional_los_occlusion(
            Some(pos(2.0, 4.0, 0.0)),
            Some(&vp_local),
            Some(&monitor),
            None,
            Some(&bcf_res),
        );
        assert_eq!(g_clear, 1.0);
        assert_eq!(cap_clear, None);

        let _ = std::fs::remove_file(tmp_path);
    }
}
