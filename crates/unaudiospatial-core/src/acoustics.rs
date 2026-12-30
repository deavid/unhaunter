use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;

/// Base quiet-room acoustic noise floor in dB SPL.
pub const BASE_QUIET_DB: f32 = 26.0;
/// Minimum clamped SPL output.
pub const MIN_SPL_DB: f32 = 24.0;
/// Maximum clamped SPL output.
pub const MAX_SPL_DB: f32 = 98.0;
/// Peak-hold duration before decaying at [`PEAK_DECAY_DB_PER_SEC`].
pub const PEAK_HOLD_SECS: f32 = 4.0;
/// Peak-hold decay rate (dB/s) after the hold window expires.
pub const PEAK_DECAY_DB_PER_SEC: f32 = 8.0;
/// Loud transient threshold (dB SPL) that triggers CCTV horizontal sync jitter.
pub const CCTV_SHOCK_DB_THRESHOLD: f32 = 74.0;

/// Semantic category for an audible room sound reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AcousticTag {
    #[default]
    Quiet,
    Step,
    CreakDoor,
    Impact,
    VocalRoar,
    Hum,
    Weather,
    Anomaly,
}

impl AcousticTag {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Quiet => "QUIET",
            Self::Step => "STEP",
            Self::CreakDoor => "DOOR",
            Self::Impact => "IMPACT",
            Self::VocalRoar => "ROAR",
            Self::Hum => "HUM",
            Self::Weather => "WEATHER",
            Self::Anomaly => "ANOMALY",
        }
    }

    /// Classifies a sound asset path into `(tag, peak_db_boost, decay_tau_secs)`.
    pub fn classify_sound_file(path: &str) -> (Self, f32, f32) {
        let lower = path.to_ascii_lowercase();
        if lower.contains("ghost-roar") || lower.contains("roar") || lower.contains("whisper") {
            (Self::VocalRoar, 56.0, 0.70)
        } else if lower.contains("door-slam")
            || lower.contains("pipe_knock")
            || lower.contains("throw")
            || lower.contains("spark_arc")
            || lower.contains("thunder")
        {
            (Self::Impact, 52.0, 0.50)
        } else if lower.contains("door-open")
            || lower.contains("door-close")
            || lower.contains("creak")
            || lower.contains("window_rattle")
        {
            (Self::CreakDoor, 38.0, 0.45)
        } else if lower.contains("footstep") || lower.contains("step") {
            (Self::Step, 28.0, 0.25)
        } else if lower.contains("fridge_hum") || lower.contains("appliance") {
            (Self::Hum, 15.0, 0.60)
        } else if lower.contains("weather_rain") || lower.contains("weather_wind") {
            (Self::Weather, 12.0, 0.80)
        } else {
            (Self::Quiet, 14.0, 0.30)
        }
    }
}

/// Decaying client-side audible impulse tapped from `SoundEvent` / `ReplicatedSoundEvent`.
#[derive(Debug, Clone, Copy)]
pub struct AcousticImpulse {
    pub pos: Position,
    pub peak_db_boost: f32,
    pub tag: AcousticTag,
    pub age: f32,
    pub tau: f32,
}

/// Instantaneous sampled SPL reading for a microphone or CCTV camera.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AcousticSample {
    pub current_db: f32,
    pub dominant_tag: AcousticTag,
}

/// Per-sensor peak-hold tracking entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakHold {
    pub peak_db: f32,
    pub peak_tag: AcousticTag,
    pub hold_secs: f32,
}

impl Default for PeakHold {
    fn default() -> Self {
        Self {
            peak_db: MIN_SPL_DB,
            peak_tag: AcousticTag::Quiet,
            hold_secs: 0.0,
        }
    }
}

/// Client-side audible room dB SPL tracker.
///
/// Strictly decoupled from `SoundGrid`: NEVER writes to `unsoundfield-core`, so mundane
/// footsteps, doors, fridge hums, or thunder can never spoof EMF/Geiger/Sanity/EVP readings.
#[derive(Resource, Debug, Default, Clone)]
pub struct RoomAcousticTracker {
    pub impulses: Vec<AcousticImpulse>,
    pub peak_holds: HashMap<Entity, PeakHold>,
}

const MAX_ACTIVE_IMPULSES: usize = 64;

impl RoomAcousticTracker {
    pub fn clear(&mut self) {
        self.impulses.clear();
        self.peak_holds.clear();
    }

    pub fn push_impulse(&mut self, pos: Position, peak_db_boost: f32, tag: AcousticTag, tau: f32) {
        if !pos.is_finite() || !peak_db_boost.is_finite() || peak_db_boost <= 0.0 {
            return;
        }
        let tau = tau.max(0.05);
        if self.impulses.len() >= MAX_ACTIVE_IMPULSES {
            self.impulses.remove(0);
        }
        self.impulses.push(AcousticImpulse {
            pos,
            peak_db_boost,
            tag,
            age: 0.0,
            tau,
        });
    }

    pub fn push_sound_event(&mut self, sound_file: &str, pos: Position, volume: f32) {
        let vol = if volume.is_finite() {
            volume.clamp(0.0, 2.0)
        } else {
            return;
        };
        if vol <= 0.01 {
            return;
        }
        let (tag, base_boost, tau) = AcousticTag::classify_sound_file(sound_file);
        if tag == AcousticTag::Weather {
            return;
        }
        self.push_impulse(pos, base_boost * vol.sqrt(), tag, tau);
    }

    pub fn tick(&mut self, dt_secs: f32) {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        for imp in &mut self.impulses {
            imp.age += dt_secs;
        }
        self.impulses.retain(|imp| imp.age < imp.tau * 5.0);

        for hold in self.peak_holds.values_mut() {
            let decay_dt = if hold.hold_secs > 0.0 {
                let remaining = (dt_secs - hold.hold_secs).max(0.0);
                hold.hold_secs = (hold.hold_secs - dt_secs).max(0.0);
                remaining
            } else {
                dt_secs
            };
            if decay_dt > 0.0 {
                hold.peak_db = (hold.peak_db - PEAK_DECAY_DB_PER_SEC * decay_dt).max(MIN_SPL_DB);
                if hold.peak_db <= BASE_QUIET_DB + 1.0 {
                    hold.peak_tag = AcousticTag::Quiet;
                }
            }
        }
    }

    /// Samples audible SPL at `pos`, applying distance and cross-room attenuation.
    /// `same_room_fn` returns `true` when two positions are inside the same `RoomTopology` room.
    pub fn sample_spl_db<F>(
        &self,
        pos: &Position,
        same_room_fn: F,
        sound_grid_db_flutter: f32,
        ambient_boost_db: f32,
    ) -> AcousticSample
    where
        F: Fn(&Position, &Position) -> bool,
    {
        if !pos.x.is_finite() || !pos.y.is_finite() || !pos.z.is_finite() {
            return AcousticSample {
                current_db: 0.0,
                dominant_tag: AcousticTag::Quiet,
            };
        }
        let mut total_boost = ambient_boost_db.max(0.0);
        let mut dominant_tag = if ambient_boost_db > 4.0 {
            AcousticTag::Weather
        } else {
            AcousticTag::Quiet
        };
        let mut max_contrib = ambient_boost_db.max(0.0);

        for imp in &self.impulses {
            let dz = (imp.pos.z - pos.z).abs();
            let floor_scale = if dz < 0.5 {
                1.0
            } else if dz < 1.5 {
                0.25
            } else {
                continue;
            };
            let dx = imp.pos.x - pos.x;
            let dy = imp.pos.y - pos.y;
            let dist2 = dx * dx + dy * dy;
            let same_room_factor = if same_room_fn(pos, &imp.pos) {
                1.0
            } else {
                2.6
            };
            let atten = floor_scale / (1.0 + 0.38 * dist2 * same_room_factor);
            let decay = (-imp.age / imp.tau).exp();
            let contrib = imp.peak_db_boost * atten * decay;
            if contrib > max_contrib {
                max_contrib = contrib;
                dominant_tag = imp.tag;
            }
            total_boost += contrib;
        }

        let flutter = if sound_grid_db_flutter.is_finite() {
            sound_grid_db_flutter.clamp(0.0, 16.0)
        } else {
            0.0
        };
        if flutter > max_contrib && flutter > 2.0 {
            dominant_tag = AcousticTag::Anomaly;
        }
        total_boost += flutter;

        let current_db = (BASE_QUIET_DB + total_boost).clamp(MIN_SPL_DB, MAX_SPL_DB);
        AcousticSample {
            current_db,
            dominant_tag,
        }
    }

    /// Samples SPL and updates the per-sensor 4-second peak hold entry.
    pub fn sample_with_peak_hold<F>(
        &mut self,
        sensor: Entity,
        pos: &Position,
        same_room_fn: F,
        sound_grid_db_flutter: f32,
        ambient_boost_db: f32,
    ) -> (AcousticSample, PeakHold)
    where
        F: Fn(&Position, &Position) -> bool,
    {
        let sample = self.sample_spl_db(pos, same_room_fn, sound_grid_db_flutter, ambient_boost_db);
        let entry = self.peak_holds.entry(sensor).or_default();
        if sample.current_db >= entry.peak_db {
            entry.peak_db = sample.current_db;
            entry.peak_tag = sample.dominant_tag;
            entry.hold_secs = PEAK_HOLD_SECS;
        }
        (sample, *entry)
    }
}

/// Active deployed `Recorder` live-eavesdrop target selected from the Van `Sensors` tab.
///
/// Listener precedence in `resolve_audio_listener`:
/// 1. `ActiveViewpoint` (`is_remote_feed()`, CCTV `Camera Feed` tab)
/// 2. `ActiveAudioMonitor` (deployed `Recorder` `[Listen]` while `InTruck`)
/// 3. Local `MainPlayer` `SpatialListener`
#[derive(Resource, Debug, Clone)]
pub struct ActiveAudioMonitor {
    pub target_recorder: Option<Entity>,
    pub position: Position,
    pub direction: Direction,
    pub rf_loss: f32,
}

impl Default for ActiveAudioMonitor {
    fn default() -> Self {
        Self {
            target_recorder: None,
            position: Position::new_i64(0, 0, 0),
            direction: Direction::zero(),
            rf_loss: 0.0,
        }
    }
}

impl ActiveAudioMonitor {
    pub fn clear(&mut self) {
        self.target_recorder = None;
        self.rf_loss = 0.0;
    }

    pub fn is_active(&self) -> bool {
        self.target_recorder.is_some()
    }
}

/// Formats a compact 5-bar ASCII VU meter for the Van `Sensors` tab (`24..98 dB`).
pub fn format_vu_bars_5(db: f32) -> &'static str {
    if db >= 74.0 {
        "[####!]"
    } else if db >= 62.0 {
        "[####-]"
    } else if db >= 50.0 {
        "[###--]"
    } else if db >= 38.0 {
        "[##---]"
    } else if db >= 30.0 {
        "[#----]"
    } else {
        "[-----]"
    }
}

/// Formats a compact 8-bar retro camcorder ASCII VU meter for the `Camera Feed` HUD (`24..98 dB`).
pub fn format_camcorder_vu_8(db: f32) -> &'static str {
    let lit = (((db - MIN_SPL_DB) / (MAX_SPL_DB - MIN_SPL_DB)).clamp(0.0, 1.0) * 8.0).round() as u8;
    match lit {
        0 => "[--------]",
        1 => "[#-------]",
        2 => "[##------]",
        3 => "[###-----]",
        4 => "[####----]",
        5 => "[#####---]",
        6 => "[######--]",
        7 => "[#######-]",
        _ => "[########]",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_applies_distance_cross_room_attenuation_and_peak_hold_decay() {
        let mut tracker = RoomAcousticTracker::default();
        let src = Position::new_i64(5, 5, 0);
        let near = Position::new_i64(7, 5, 0);
        tracker.push_impulse(src, 52.0, AcousticTag::Impact, 0.5);

        let same_room = tracker.sample_spl_db(&near, |_, _| true, 0.0, 0.0);
        let diff_room = tracker.sample_spl_db(&near, |_, _| false, 0.0, 0.0);
        assert!(same_room.current_db > diff_room.current_db);
        assert_eq!(same_room.dominant_tag, AcousticTag::Impact);
        assert!(same_room.current_db <= MAX_SPL_DB);

        let sensor = Entity::from_bits(1);
        let (_s, hold0) = tracker.sample_with_peak_hold(sensor, &near, |_, _| true, 0.0, 0.0);
        assert!((hold0.peak_db - same_room.current_db).abs() < 1e-4);
        assert_eq!(hold0.hold_secs, PEAK_HOLD_SECS);

        // During the 4.0s hold window, peak does not decay.
        tracker.tick(2.0);
        assert_eq!(tracker.peak_holds[&sensor].peak_db, hold0.peak_db);

        // After the 4.0s hold expires, peak decays at 8 dB/s.
        tracker.tick(3.0);
        let decayed = tracker.peak_holds[&sensor].peak_db;
        assert!(
            decayed < hold0.peak_db - 6.0,
            "expected peak hold decay after 4s, got {decayed} vs {}",
            hold0.peak_db
        );
    }

    #[test]
    fn vu_formatters_use_ascii_only() {
        for db in [20.0, 26.0, 34.0, 42.0, 56.0, 68.0, 82.0, 98.0] {
            assert!(format_vu_bars_5(db).is_ascii());
            assert!(format_camcorder_vu_8(db).is_ascii());
        }
    }

    #[test]
    fn sample_spl_db_returns_zero_for_non_finite_positions() {
        let mut tracker = RoomAcousticTracker::default();
        tracker.push_impulse(Position::new_i64(0, 0, 0), 50.0, AcousticTag::Impact, 1.0);
        for bad in [
            Position {
                x: f32::NAN,
                y: 0.0,
                z: 0.0,
                visual_priority: 0.0,
            },
            Position {
                x: 0.0,
                y: f32::INFINITY,
                z: 0.0,
                visual_priority: 0.0,
            },
            Position {
                x: 0.0,
                y: 0.0,
                z: f32::NEG_INFINITY,
                visual_priority: 0.0,
            },
        ] {
            let s = tracker.sample_spl_db(&bad, |_, _| true, 5.0, 10.0);
            assert_eq!(s.current_db, 0.0);
            assert_eq!(s.dominant_tag, AcousticTag::Quiet);
        }
    }
}
