use std::sync::OnceLock;

use crate::dsp::WalkieRadioDspNode;
use bevy::{ecs::system::SystemParam, prelude::*, time::Stopwatch};
use bevy_persistent::Persistent;
use bevy_seedling::prelude::{EffectsQuery, SampleEffects, Volume, VolumeNode, sample_effects};
use unaudiospatial_core::components::{AudioCategory, FlatAudio};
use uncommon_app_core::random_seed;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty::Difficulty;
use unghost_core::resources::haunt_state::HauntState;
use unghost_core::resources::rf_anomaly::{
    RfAnomalyField, apply_rf_multipath_flutter, smooth_rf_loss,
};
use unmission_core::events::LevelReadyEvent;
use unplayer_core::components::MainPlayer;
use unsettings_core::audio::AudioSettings;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unwalkie_core::components::WalkieText;
use unwalkie_core::events::hint::OnScreenHintEvent;
use unwalkie_core::events::walkie_types::{WalkieEvent, WalkieEventPriority, WalkieTalkingEvent};
use unwalkie_core::resources::{WalkiePlay, WalkieSoundState};

/// Interference threshold above which walkie audio & subtitles begin to degrade.
pub(crate) const WALKIE_INTERFERENCE_THRESHOLD: f32 = 0.35;
/// Maximum effective walkie interference allowed on early tutorial chapters (`1..=2`).
pub(crate) const WALKIE_EARLY_TUTORIAL_INTERFERENCE_CAP: f32 = 0.35;
/// Maximum effective walkie interference allowed on later tutorial chapters (`3..=5`).
pub(crate) const WALKIE_TUTORIAL_INTERFERENCE_CAP: f32 = 0.55;
/// Interference threshold above which non-urgent transmissions cut off cleanly.
pub(crate) const WALKIE_PEAK_CUTOFF_THRESHOLD: f32 = 0.85;
/// Interference threshold above which carrier squelch dropouts begin.
pub(crate) const WALKIE_CARRIER_GATE_THRESHOLD: f32 = 0.20;
/// Clean hook/input resource for Spec 21 lightning/grid-surge transients (`0.0..=0.45`).
#[derive(Resource, Debug, Default, Clone, Copy)]
pub(crate) struct WalkieStormSurge {
    pub intensity: f32,
}
/// Floor intensity applied when `UNHAUNTER_TEST_FORCE_HIGH_AGITATION=1` is set.
const FORCED_HIGH_AGITATION_INTENSITY: f32 = 0.78;
/// Duration to hold peak warning intensity across the 2 Hz `sin^2` warning wave.
const WARNING_PEAK_HOLD_SECS: f32 = 0.55;
/// Decay rate (units/sec) once the warning peak hold expires.
const WARNING_DECAY_PER_SEC: f32 = 1.2;

fn force_high_agitation_env() -> bool {
    static FORCE: OnceLock<bool> = OnceLock::new();
    *FORCE.get_or_init(|| {
        std::env::var("UNHAUNTER_TEST_FORCE_HIGH_AGITATION")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    })
}

/// Combines Hunt EMI, Spec 16 `Player <-> Van` RF loss, and Spec 21 storm surge
/// transients into a single clamped `[0.0, 1.0]` raw interference signal.
pub(crate) fn combine_walkie_interference_sources(
    hunt_emi: f32,
    rf_loss: f32,
    storm_surge: f32,
) -> f32 {
    let emi = if hunt_emi.is_finite() {
        hunt_emi.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let rf = if rf_loss.is_finite() {
        rf_loss.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let storm = if storm_surge.is_finite() {
        storm_surge.clamp(0.0, 0.45)
    } else {
        0.0
    };
    (emi.max(rf) + storm).clamp(0.0, 1.0)
}

/// Computes effective walkie-talkie interference (`0.0..=1.0`) from raw ghost warning
/// intensity, local truck shelter state, and tutorial difficulty gating.
pub(crate) fn effective_walkie_interference(
    raw_intensity: f32,
    in_truck: bool,
    is_tutorial: bool,
) -> f32 {
    if in_truck || !raw_intensity.is_finite() {
        return 0.0;
    }
    let clamped = raw_intensity.clamp(0.0, 1.0);
    if is_tutorial {
        clamped.min(WALKIE_TUTORIAL_INTERFERENCE_CAP)
    } else {
        clamped
    }
}

/// Difficulty-aware walkie interference cap (`<= 0.35` on `TutorialChapter1..2`,
/// `<= 0.55` on `TutorialChapter3..5`, full `[0.0, 1.0]` on challenge modes).
pub(crate) fn effective_walkie_interference_for_difficulty(
    raw_intensity: f32,
    in_truck: bool,
    difficulty: Difficulty,
) -> f32 {
    if in_truck || !raw_intensity.is_finite() {
        return 0.0;
    }
    let clamped = raw_intensity.clamp(0.0, 1.0);
    match difficulty {
        Difficulty::TutorialChapter1 | Difficulty::TutorialChapter2 => {
            clamped.min(WALKIE_EARLY_TUTORIAL_INTERFERENCE_CAP)
        }
        d if d.is_tutorial_difficulty() => clamped.min(WALKIE_TUTORIAL_INTERFERENCE_CAP),
        _ => clamped,
    }
}

/// Computes a deterministic organic FM multipath carrier squelch gate in `[0.0, 1.0]`
/// for [`WalkieRadioDspNode`]. Uses non-harmonic multi-sine RF fading rather than a fixed
/// 75 ms clock so interference sounds like analog multipath breakup instead of tremolo.
pub(crate) fn compute_walkie_carrier_gate(interference: f32, elapsed_secs: f64, seed: u64) -> f32 {
    if !interference.is_finite() || interference <= WALKIE_CARRIER_GATE_THRESHOLD {
        return 1.0;
    }
    let severity = ((interference - WALKIE_CARRIER_GATE_THRESHOLD)
        / (1.0 - WALKIE_CARRIER_GATE_THRESHOLD))
        .clamp(0.0, 1.0);
    let phase_seed = (splitmix64(seed ^ 0x517C_C1B7_2722_0A95) & 0xFFFF) as f32 * 0.001;
    let t = elapsed_secs.max(0.0) as f32;
    let tau = core::f32::consts::TAU;
    let wave = 0.45 * (tau * 2.3 * t + phase_seed).sin()
        + 0.35 * (tau * 6.1 * t + phase_seed * 2.7).sin()
        + 0.20 * (tau * 14.7 * t + phase_seed * 4.3).sin();
    let excess = wave - (0.62 - 0.85 * severity);
    if excess <= 0.0 {
        1.0
    } else {
        let drop = (excess * (1.4 + 1.2 * severity)).clamp(0.0, 1.0);
        (1.0 - drop * (0.55 + 0.42 * severity)).clamp(0.04, 1.0)
    }
}

/// Returns `true` when peak hunt interference (`> 0.85`) should cut off the active
/// transmission cleanly with a static burst, preserving urgent safety calls.
pub(crate) fn should_cutoff_walkie_at_peak(
    interference: f32,
    event: &WalkieEvent,
    urgent_pending: bool,
) -> bool {
    if !interference.is_finite() || interference <= WALKIE_PEAK_CUTOFF_THRESHOLD || urgent_pending {
        return false;
    }
    !matches!(event.priority(), WalkieEventPriority::Urgent)
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[inline]
fn hash_unit_f32(seed: u64, salt: u64) -> f32 {
    let h = splitmix64(seed ^ salt.wrapping_mul(0xD6E8_FEB8_6659_FD93));
    ((h >> 40) as f32) / ((1u64 << 24) as f32)
}

/// Deterministically redacts spans of spoken walkie subtitle text when `interference > 0.35`,
/// preserving `**bzzrt**` intro/outro framing markers untouched.
pub(crate) fn apply_walkie_static_redaction(
    text: &str,
    interference: f32,
    seed: u64,
    phase: u32,
) -> String {
    if !interference.is_finite() || interference <= WALKIE_INTERFERENCE_THRESHOLD {
        return text.to_string();
    }

    let trimmed = text.trim();
    if trimmed.is_empty() {
        return text.to_string();
    }

    // Preserve any leading/trailing `**bzzrt**` framing markers intact.
    let (has_prefix_marker, after_prefix) = if let Some(rest) = trimmed.strip_prefix("**bzzrt**") {
        (true, rest.trim_start())
    } else {
        (false, trimmed)
    };
    let (has_suffix_marker, body) = if let Some(rest) = after_prefix.strip_suffix("**bzzrt**") {
        (true, rest.trim_end())
    } else {
        (false, after_prefix)
    };

    let words: Vec<&str> = body.split_whitespace().collect();
    if words.is_empty() {
        return text.to_string();
    }

    let severity = ((interference - WALKIE_INTERFERENCE_THRESHOLD)
        / (1.0 - WALKIE_INTERFERENCE_THRESHOLD))
        .clamp(0.0, 1.0);
    let redact_prob = 0.18 + 0.62 * severity;

    let mut mask: Vec<bool> = words
        .iter()
        .enumerate()
        .map(|(idx, _)| {
            let salt = ((phase as u64) << 32) | (idx as u64).wrapping_add(1);
            hash_unit_f32(seed, salt) < redact_prob
        })
        .collect();

    // Guarantee at least one visible static dropout whenever interference > 0.35.
    if !mask.iter().any(|&m| m) {
        let pick = (splitmix64(seed ^ ((phase as u64).wrapping_add(7))) as usize) % words.len();
        mask[pick] = true;
    }

    // Avoid blanking out the entire line for moderate interference so clues remain partly legible.
    if words.len() >= 3 && severity < 0.75 && mask.iter().all(|&m| m) {
        let keep = (splitmix64(seed ^ ((phase as u64).wrapping_add(19))) as usize) % words.len();
        mask[keep] = false;
    }

    let mut out_tokens: Vec<&str> = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        if mask[i] {
            let start = i;
            while i < words.len() && mask[i] {
                i += 1;
            }
            let span_len = i - start;
            let token = if span_len >= 2
                || hash_unit_f32(seed, ((phase as u64) << 16) ^ (start as u64)) < 0.55
            {
                "...ksshh..."
            } else {
                "---"
            };
            out_tokens.push(token);
        } else {
            out_tokens.push(words[i]);
            i += 1;
        }
    }

    let redacted_body = out_tokens.join(" ");
    match (has_prefix_marker, has_suffix_marker) {
        (true, true) => format!("**bzzrt**  {redacted_body} **bzzrt**"),
        (true, false) => format!("**bzzrt**  {redacted_body}"),
        (false, true) => format!("{redacted_body} **bzzrt**"),
        (false, false) => redacted_body,
    }
}

/// Computes an organic radio-breakup volume multiplier (`0.12..=1.0`) for `VolumeNode` ducking.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn compute_walkie_ducking_multiplier(
    interference: f32,
    elapsed_secs: f64,
    seed: u64,
) -> f32 {
    if !interference.is_finite() || interference <= WALKIE_INTERFERENCE_THRESHOLD {
        return 1.0;
    }
    let severity = ((interference - WALKIE_INTERFERENCE_THRESHOLD)
        / (1.0 - WALKIE_INTERFERENCE_THRESHOLD))
        .clamp(0.0, 1.0);
    let slice = (elapsed_secs.max(0.0) / 0.08).floor() as u64;
    let roll = hash_unit_f32(seed ^ 0x517C_C1B7_2722_0A95, slice);
    let chop_prob = 0.22 + 0.43 * severity;
    if roll < chop_prob {
        // Organic choppy dropout rather than clean silence.
        (0.42 - 0.28 * severity).clamp(0.12, 0.45)
    } else {
        (1.0 - 0.30 * severity).clamp(0.65, 1.0)
    }
}

#[derive(Resource, Default)]
pub(crate) struct WalkieInterferenceState {
    held_intensity: f32,
    hold_timer: f32,
    smoothed_rf_loss: f32,
    phase: u32,
    phase_timer: f32,
    clean_subtitle: Option<String>,
}

impl WalkieInterferenceState {
    pub(crate) fn reset_all(&mut self) {
        self.held_intensity = 0.0;
        self.hold_timer = 0.0;
        self.smoothed_rf_loss = 0.0;
        self.reset_playback();
    }

    fn reset_playback(&mut self) {
        self.phase = 0;
        self.phase_timer = 0.0;
        self.clean_subtitle = None;
    }

    fn update_raw_intensity(&mut self, instant_intensity: f32, dt: f32) -> f32 {
        let clamped = if instant_intensity.is_finite() {
            instant_intensity.clamp(0.0, 1.0)
        } else {
            0.0
        };

        if clamped >= self.held_intensity {
            self.held_intensity = clamped;
            self.hold_timer = WARNING_PEAK_HOLD_SECS;
        } else if self.hold_timer > 0.0 {
            self.hold_timer = (self.hold_timer - dt).max(0.0);
        } else {
            self.held_intensity = (self.held_intensity - dt * WARNING_DECAY_PER_SEC).max(clamped);
        }

        if force_high_agitation_env() {
            self.held_intensity.max(FORCED_HIGH_AGITATION_INTENSITY)
        } else {
            self.held_intensity
        }
    }
}

#[derive(SystemParam)]
struct WalkieTalkParams<'w, 's> {
    commands: Commands<'w, 's>,
    walkie_play: ResMut<'w, WalkiePlay>,
    hint_event_writer: MessageWriter<'w, OnScreenHintEvent>,
    walkie_talking_writer: MessageWriter<'w, WalkieTalkingEvent>,
    q_sound_state: Query<
        'w,
        's,
        (
            Entity,
            &'static WalkieSoundState,
            Option<&'static FlatAudio>,
            Option<&'static SampleEffects>,
        ),
    >,
    q_volume: Query<'w, 's, &'static mut VolumeNode>,
    q_dsp: Query<'w, 's, &'static mut WalkieRadioDspNode>,
    qt: Query<'w, 's, (&'static mut Text, &'static mut Visibility), With<WalkieText>>,
    q_local_player: Query<'w, 's, (Has<InTruck>, Option<&'static Position>), With<MainPlayer>>,
    haunt_state: Option<Res<'w, HauntState>>,
    rf_field: Option<Res<'w, RfAnomalyField>>,
    storm_surge: Option<Res<'w, WalkieStormSurge>>,
    weather_state: Option<Res<'w, unnoise_core::weather::WeatherState>>,
    van_power: Option<Res<'w, unnoise_core::weather::VanPowerState>>,
    current_difficulty: Option<Res<'w, CurrentDifficulty>>,
    audio_settings: Option<Res<'w, Persistent<AudioSettings>>>,
    time: Res<'w, Time>,
}

fn on_game_load(
    mut ev_level_ready: MessageReader<LevelReadyEvent>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut interference_state: ResMut<WalkieInterferenceState>,
) {
    for _ in ev_level_ready.read() {
        // Reset the walkie play state
        walkie_play.reset();
        interference_state.reset_all();
    }
}

fn on_exit_game(
    mut commands: Commands,
    mut walkie_play: ResMut<WalkiePlay>,
    mut interference_state: ResMut<WalkieInterferenceState>,
    q_sound_state: Query<Entity, With<WalkieSoundState>>,
    mut qt: Query<(&mut Text, &mut Visibility), With<WalkieText>>,
) {
    walkie_play.reset();
    interference_state.reset_all();
    for entity in q_sound_state.iter() {
        commands.entity(entity).despawn();
    }
    for (mut text, mut vis) in qt.iter_mut() {
        text.0.clear();
        *vis = Visibility::Hidden;
    }
}

fn state_tracking(
    mut walkie_play: ResMut<WalkiePlay>,
    q_in_truck: Query<(), (With<MainPlayer>, With<InTruck>)>,
) {
    if !q_in_truck.is_empty() {
        walkie_play.truck_accessed = true;
    }
}

fn format_talking_subtitle(clean: &str, interference: f32, seed: u64, phase: u32) -> String {
    apply_walkie_static_redaction(clean, interference, seed, phase)
}

fn walkie_talk(
    mut p: WalkieTalkParams,
    mut stopwatch: Local<Stopwatch>,
    mut env: ResMut<WalkieInterferenceState>,
) {
    // Spec 21 v3: When the Mission Van UPS is completely depleted (Tier 3 — Van Dark),
    // the HQ-to-Van walkie repeater is unpowered. Silence active transmissions and suppress new ones.
    if p.van_power
        .as_deref()
        .is_some_and(|vp| !vp.walkie_repeater_powered())
    {
        for (entity, _sound_state, _, _) in p.q_sound_state.iter() {
            p.commands.entity(entity).despawn();
        }
        if p.walkie_play.event.is_some() || p.walkie_play.state.is_some() {
            p.walkie_play.event = None;
            p.walkie_play.state = None;
            p.walkie_play.current_voice_line = None;
            p.walkie_play.urgent_pending = false;
        }
        for (mut text, mut vis) in p.qt.iter_mut() {
            if !text.0.is_empty() {
                text.0.clear();
            }
            if *vis != Visibility::Hidden {
                *vis = Visibility::Hidden;
            }
        }
        stopwatch.reset();
        env.reset_playback();
        return;
    }

    p.walkie_play.decay_priority_bar();

    let dt = p.time.delta_secs();
    let instant_intensity = p
        .haunt_state
        .as_ref()
        .map(|hs| hs.ghost_warning_intensity)
        .unwrap_or(0.0);
    let raw_intensity = env.update_raw_intensity(instant_intensity, dt);
    let (in_truck, player_pos_opt) = p.q_local_player.iter().next().unwrap_or((false, None));
    let raw_rf_loss = if in_truck {
        0.0
    } else {
        p.rf_field
            .as_ref()
            .and_then(|rf| player_pos_opt.map(|pos| rf.sample_to_van(pos)))
            .unwrap_or(0.0)
    };
    env.smoothed_rf_loss = smooth_rf_loss(env.smoothed_rf_loss, raw_rf_loss, dt);
    let rf_loss = apply_rf_multipath_flutter(
        env.smoothed_rf_loss,
        p.time.elapsed_secs(),
        p.walkie_play.current_seed as u32,
    );
    let sferic_boost = p
        .weather_state
        .as_deref()
        .map_or(0.0, |w| (0.35 * w.sferic_pulse).clamp(0.0, 0.35));
    let storm = (p
        .storm_surge
        .as_ref()
        .map(|s| {
            if s.intensity.is_finite() {
                s.intensity.clamp(0.0, 0.45)
            } else {
                0.0
            }
        })
        .unwrap_or(0.0)
        + sferic_boost)
        .clamp(0.0, 0.45);
    let combined_raw = combine_walkie_interference_sources(raw_intensity, rf_loss, storm);
    let interference = match p.current_difficulty.as_ref() {
        Some(d) => effective_walkie_interference_for_difficulty(combined_raw, in_truck, d.0),
        None => effective_walkie_interference(combined_raw, in_truck, false),
    };
    let console_mix = if in_truck { 1.0 } else { 0.0 };
    let carrier_gate = if in_truck {
        1.0
    } else {
        compute_walkie_carrier_gate(
            interference,
            p.time.elapsed_secs_f64(),
            p.walkie_play.current_seed,
        )
    };

    let Some(walkie_event) = p.walkie_play.event.clone() else {
        stopwatch.reset();
        env.reset_playback();
        return;
    };

    if p.q_sound_state.iter().count() > 0 {
        // Already playing a sound
        if p.walkie_play.urgent_pending {
            // WalkiePlay::set already reverted the interrupted event and queued the urgent one.
            // Stop active sounds and reset UI/playback state so the urgent event begins Intro cleanly.
            p.walkie_play.urgent_pending = false;
            for (mut text, mut vis) in p.qt.iter_mut() {
                text.0 = "".to_string();
                *vis = Visibility::Hidden;
            }
            stopwatch.reset();
            env.reset_playback();
            for (entity, _sound_state, _, _) in p.q_sound_state.iter() {
                p.commands.entity(entity).despawn();
            }
            return;
        }

        // Peak hunt cutoff (> 0.85) for non-urgent transmissions.
        if matches!(
            p.walkie_play.state,
            Some(WalkieSoundState::Intro | WalkieSoundState::Talking)
        ) && should_cutoff_walkie_at_peak(
            interference,
            &walkie_event,
            p.walkie_play.urgent_pending,
        ) {
            for (entity, _sound_state, _, _) in p.q_sound_state.iter() {
                p.commands.entity(entity).despawn();
            }
            p.walkie_play.state = Some(WalkieSoundState::Outro);
            stopwatch.reset();

            let cutoff_sub = env
                .clean_subtitle
                .as_deref()
                .map(|clean| {
                    apply_walkie_static_redaction(
                        clean,
                        interference,
                        p.walkie_play.current_seed,
                        env.phase,
                    )
                })
                .unwrap_or_else(|| "...ksshh...".to_string());
            if let Some(vl) = p.walkie_play.current_voice_line.as_mut()
                && vl.subtitle_text != cutoff_sub
            {
                vl.subtitle_text = cutoff_sub.clone();
            }
            for (mut text, mut vis) in p.qt.iter_mut() {
                *vis = Visibility::Inherited;
                text.0 = format!("**bzzrt**  {cutoff_sub} **bzzrt**");
            }
            p.commands.spawn((
                FlatAudio {
                    sound_file: "sounds/radio-off-zzt.ogg".to_string(),
                    volume_multiplier: 0.45,
                    category: AudioCategory::VoiceChat,
                },
                WalkieSoundState::Outro,
            ));
            return;
        }

        // While Talking: update live WalkieRadioDspNode + VolumeNode gain, and refresh subtitle redaction/recovery.
        if matches!(p.walkie_play.state, Some(WalkieSoundState::Talking)) {
            let voice_settings_gain = p
                .audio_settings
                .as_ref()
                .map(|s| s.volume_master.as_f32() * s.volume_voice_chat.as_f32())
                .unwrap_or(1.0);
            for (_entity, sound_state, flat_opt, effects_opt) in p.q_sound_state.iter() {
                if *sound_state == WalkieSoundState::Talking
                    && let Some(effects) = effects_opt
                {
                    if let Ok(mut dsp_node) = p.q_dsp.get_effect_mut(effects) {
                        dsp_node.console_mix = console_mix;
                        dsp_node.interference = interference;
                        dsp_node.carrier_gate = carrier_gate;
                    }
                    if let Some(flat) = flat_opt
                        && let Ok(mut vol_node) = p.q_volume.get_effect_mut(effects)
                    {
                        let target_vol =
                            (voice_settings_gain * flat.volume_multiplier).clamp(0.0, 10.0);
                        vol_node.volume = Volume::Linear(target_vol);
                    }
                }
            }

            if interference > WALKIE_INTERFERENCE_THRESHOLD {
                env.phase_timer += dt;
                if env.phase_timer >= 0.45 {
                    env.phase_timer = 0.0;
                    env.phase = env.phase.wrapping_add(1);
                }
            } else {
                env.phase_timer = 0.0;
            }

            if let Some(clean_sub) = env.clean_subtitle.as_deref() {
                let seed = p.walkie_play.current_seed;
                let display_sub = format_talking_subtitle(clean_sub, interference, seed, env.phase);
                if let Some(vl) = p.walkie_play.current_voice_line.as_mut()
                    && vl.subtitle_text != display_sub
                {
                    vl.subtitle_text = display_sub.clone();
                }
                let expected_ui = format!("**bzzrt**  {display_sub}");
                for (mut text, _) in p.qt.iter_mut() {
                    if text.0 != expected_ui {
                        text.0 = expected_ui.clone();
                    }
                }
            }
        }
        return;
    }

    let state_changed = p.walkie_play.tick_state();

    if state_changed {
        if let Some(WalkieSoundState::Talking) = &p.walkie_play.state {
            // Fire WalkieTalkingEvent when transitioning to the Talking state
            p.walkie_talking_writer.write(WalkieTalkingEvent {
                event: walkie_event.clone(),
            });

            let seed = p.walkie_play.current_seed;
            if let Some(vl) = p.walkie_play.current_voice_line.as_mut() {
                env.clean_subtitle = Some(vl.subtitle_text.clone());
                let display_sub =
                    format_talking_subtitle(&vl.subtitle_text, interference, seed, env.phase);
                vl.subtitle_text = display_sub;
            } else {
                env.clean_subtitle = None;
            }

            let hint_text = walkie_event.get_on_screen_actionable_hint_text();
            if !hint_text.is_empty() {
                let saved_count = p
                    .walkie_play
                    .other_mission_event_count
                    .get(&walkie_event)
                    .copied()
                    .unwrap_or_default();
                use rand::prelude::*;
                let mut rng = random_seed::rng();
                let dice = rng.random_range(0..=saved_count.pow(2));
                debug!(
                    "hint dice: {:?}: {}/{}",
                    walkie_event,
                    dice,
                    saved_count.pow(2)
                );
                if dice < 8 {
                    p.hint_event_writer.write(OnScreenHintEvent {
                        hint_text: hint_text.into_owned(),
                    });
                }
            }
        }
    } else if let Some(WalkieSoundState::Outro) = &p.walkie_play.state {
        stopwatch.tick(p.time.delta());
        if stopwatch.elapsed().as_secs_f32() > 2.0 {
            p.walkie_play.event = None;
            p.walkie_play.state = None;
            p.walkie_play.current_voice_line = None;
            p.walkie_play.last_message_time = p.time.elapsed_secs_f64();
            env.reset_playback();
            for (mut text, mut vis) in p.qt.iter_mut() {
                text.0 = "".to_string();
                *vis = Visibility::Hidden;
            }
            return;
        }
        return; // Still waiting for Outro to finish
    }

    if !state_changed {
        return; // Wait until sounds finish before doing anything else
    }

    let new_state = p.walkie_play.state.clone();
    stopwatch.reset();

    for (mut text, mut vis) in p.qt.iter_mut() {
        if new_state.is_some() {
            *vis = Visibility::Inherited;
        } else {
            *vis = Visibility::Hidden;
        }
        text.0 = match new_state {
            Some(WalkieSoundState::Intro) => "**bzzrt**".to_string(),
            Some(WalkieSoundState::Talking) => {
                if let Some(voice_line) = &p.walkie_play.current_voice_line {
                    format!("**bzzrt**  {}", voice_line.subtitle_text)
                } else {
                    "**bzzrt**  [ERROR: Missing subtitle]".to_string()
                }
            }
            Some(WalkieSoundState::Outro) => format!("{} **bzzrt**", text.0),
            None => "".to_string(),
        };
    }

    p.walkie_play.state = new_state.clone();
    if new_state.is_none() {
        // When walkie ends, send an OnScreenHintEvent with on_completion=true
        p.walkie_play.event = None;
        p.walkie_play.current_voice_line = None;
        p.walkie_play.last_message_time = p.time.elapsed_secs_f64();
        env.reset_playback();
        return;
    }

    let new_state_unwrapped = new_state.unwrap();

    let (walkie_volume, sound_file) = match new_state_unwrapped {
        WalkieSoundState::Intro => (0.45, "sounds/radio-on-zzt.ogg".to_string()),
        WalkieSoundState::Talking => (
            0.65,
            if let Some(voice_line) = &p.walkie_play.current_voice_line {
                voice_line.ogg_path.clone()
            } else {
                "sounds/radio-on-zzt.ogg".to_string()
            },
        ),
        WalkieSoundState::Outro => (0.45, "sounds/radio-off-zzt.ogg".to_string()),
    };

    if matches!(new_state_unwrapped, WalkieSoundState::Talking) {
        p.commands.spawn((
            FlatAudio {
                sound_file,
                volume_multiplier: walkie_volume,
                category: AudioCategory::VoiceChat,
            },
            new_state_unwrapped,
            crate::plugin::WalkiePool,
            sample_effects![
                WalkieRadioDspNode::new(console_mix, interference, carrier_gate),
                VolumeNode::default(),
            ],
        ));
    } else {
        p.commands.spawn((
            FlatAudio {
                sound_file,
                volume_multiplier: walkie_volume,
                category: AudioCategory::VoiceChat,
            },
            new_state_unwrapped,
        ));
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<WalkieInterferenceState>()
        .init_resource::<WalkieStormSurge>()
        .add_systems(OnExit(UIContextState::InGame), on_exit_game)
        .add_systems(Update, walkie_talk)
        .add_systems(Update, on_game_load)
        .add_systems(Update, state_tracking);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use undifficulty_core::difficulty::Difficulty;

    #[test]
    fn calm_interference_leaves_subtitle_unchanged() {
        let original = "Check the bedroom with your thermometer and EMF meter.";
        assert_eq!(
            apply_walkie_static_redaction(original, 0.0, 42, 0),
            original
        );
        assert_eq!(
            apply_walkie_static_redaction(original, 0.35, 42, 0),
            original
        );
        let framed = "**bzzrt**  Check the bedroom now. **bzzrt**";
        assert_eq!(apply_walkie_static_redaction(framed, 0.25, 42, 1), framed);
    }

    #[test]
    fn moderate_interference_redacts_subtitle_preserving_framing() {
        let framed = "**bzzrt**  Ghost activity spiked near the basement stairs **bzzrt**";
        let redacted = apply_walkie_static_redaction(framed, 0.65, 1337, 0);
        assert!(
            redacted.starts_with("**bzzrt**  "),
            "expected intro **bzzrt** framing preserved: {redacted}"
        );
        assert!(
            redacted.ends_with(" **bzzrt**"),
            "expected outro **bzzrt** framing preserved: {redacted}"
        );
        assert_ne!(redacted, framed);
        assert!(
            redacted.contains("...ksshh...") || redacted.contains("---"),
            "expected static redaction marker in '{redacted}'"
        );
    }

    #[test]
    fn tutorial_difficulty_cap_prevents_peak_cutoff() {
        assert_eq!(effective_walkie_interference(1.0, false, true), 0.55);
        assert_eq!(effective_walkie_interference(0.45, false, true), 0.45);
        assert_eq!(effective_walkie_interference(1.0, false, false), 1.0);
        assert!(!should_cutoff_walkie_at_peak(
            effective_walkie_interference(1.0, false, true),
            &WalkieEvent::GearInVan,
            false
        ));
    }

    #[test]
    fn in_truck_bypass_returns_zero_interference() {
        assert_eq!(effective_walkie_interference(0.99, true, false), 0.0);
        assert_eq!(effective_walkie_interference(0.80, true, true), 0.0);
        assert_eq!(compute_walkie_ducking_multiplier(0.0, 1.2, 42), 1.0);
    }

    #[test]
    fn peak_hunt_cutoff_differentiates_non_urgent_vs_urgent() {
        assert!(should_cutoff_walkie_at_peak(
            0.90,
            &WalkieEvent::GearInVan,
            false
        ));
        assert!(should_cutoff_walkie_at_peak(
            0.90,
            &WalkieEvent::DarkRoomNoLightUsed,
            false
        ));
        // Urgent safety calls stay audible through heavy static.
        assert!(!should_cutoff_walkie_at_peak(
            0.95,
            &WalkieEvent::HuntWarningNoPlayerEvasion,
            false
        ));
        // Do not hijack urgent override path when urgent_pending is set.
        assert!(!should_cutoff_walkie_at_peak(
            0.95,
            &WalkieEvent::GearInVan,
            true
        ));
        // Below 0.85 threshold never cuts off.
        assert!(!should_cutoff_walkie_at_peak(
            0.85,
            &WalkieEvent::GearInVan,
            false
        ));
    }

    #[test]
    fn walkie_interference_state_reset_all_clears_held_and_playback_fields() {
        let mut state = WalkieInterferenceState {
            held_intensity: 0.92,
            hold_timer: 0.45,
            smoothed_rf_loss: 0.65,
            phase: 7,
            phase_timer: 0.2,
            clean_subtitle: Some("Watch out for the hunt.".to_string()),
        };
        state.reset_all();
        assert_eq!(state.held_intensity, 0.0);
        assert_eq!(state.hold_timer, 0.0);
        assert_eq!(state.smoothed_rf_loss, 0.0);
        assert_eq!(state.phase, 0);
        assert_eq!(state.phase_timer, 0.0);
        assert!(state.clean_subtitle.is_none());
    }

    #[test]
    fn combine_interference_sources_and_early_tutorial_cap() {
        assert!((combine_walkie_interference_sources(0.4, 0.2, 0.0) - 0.4).abs() < 1e-6);
        assert!((combine_walkie_interference_sources(0.1, 0.7, 0.0) - 0.7).abs() < 1e-6);
        assert!((combine_walkie_interference_sources(0.5, 0.2, 0.25) - 0.75).abs() < 1e-6);
        assert_eq!(combine_walkie_interference_sources(0.9, 0.9, 0.45), 1.0);

        // TutorialChapter1..2 cap <= 0.35; TutorialChapter3..5 cap <= 0.55; InTruck -> 0.0.
        assert_eq!(
            effective_walkie_interference_for_difficulty(0.95, false, Difficulty::TutorialChapter1),
            0.35
        );
        assert_eq!(
            effective_walkie_interference_for_difficulty(0.95, false, Difficulty::TutorialChapter2),
            0.35
        );
        assert_eq!(
            effective_walkie_interference_for_difficulty(0.95, false, Difficulty::TutorialChapter3),
            0.55
        );
        assert_eq!(
            effective_walkie_interference_for_difficulty(0.95, true, Difficulty::StandardChallenge),
            0.0
        );
    }

    fn walkie_test_app(difficulty: Difficulty, in_truck: bool) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.init_state::<UIContextState>();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            100,
        )));
        app.add_message::<LevelReadyEvent>();
        app.add_message::<OnScreenHintEvent>();
        app.add_message::<WalkieTalkingEvent>();
        app.init_resource::<WalkiePlay>();
        app.init_resource::<HauntState>();
        app.insert_resource(CurrentDifficulty(difficulty));
        if in_truck {
            app.world_mut().spawn((MainPlayer, InTruck));
        } else {
            app.world_mut().spawn(MainPlayer);
        }
        app.world_mut()
            .spawn((Text::new(""), Visibility::Hidden, WalkieText));
        app_setup(&mut app);
        app
    }

    #[test]
    fn walkie_talk_peak_cutoff_and_truck_recovery() {
        let mut app = walkie_test_app(Difficulty::StandardChallenge, false);
        app.update();

        // Start a non-urgent line while calm, advance Intro -> Talking.
        {
            let mut wp = app.world_mut().resource_mut::<WalkiePlay>();
            wp.set_forced(WalkieEvent::GearInVan, 1.0, 99);
        }
        app.update(); // None -> Intro
        assert_eq!(
            app.world().resource::<WalkiePlay>().state,
            Some(WalkieSoundState::Intro)
        );

        // Despawn Intro FlatAudio to simulate Intro finishing, then advance to Talking.
        let intro_ents: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<WalkieSoundState>>()
            .iter(app.world())
            .collect();
        for e in intro_ents {
            app.world_mut().entity_mut(e).despawn();
        }
        app.update(); // Intro -> Talking
        assert_eq!(
            app.world().resource::<WalkiePlay>().state,
            Some(WalkieSoundState::Talking)
        );

        // Spike warning intensity above 0.85 -> non-urgent Talking cuts off cleanly to Outro with radio-off-zzt.ogg.
        app.world_mut()
            .resource_mut::<HauntState>()
            .ghost_warning_intensity = 0.95;
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().state,
            Some(WalkieSoundState::Outro)
        );
        let has_cutoff_outro = app
            .world_mut()
            .query::<(&WalkieSoundState, &FlatAudio)>()
            .iter(app.world())
            .any(|(s, f)| {
                *s == WalkieSoundState::Outro && f.sound_file == "sounds/radio-off-zzt.ogg"
            });
        assert!(
            has_cutoff_outro,
            "expected cutoff to spawn radio-off-zzt.ogg Outro"
        );

        // Now test Urgent event stays in Talking and recovers when stepping into truck.
        let outro_ents: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<WalkieSoundState>>()
            .iter(app.world())
            .collect();
        for e in outro_ents {
            app.world_mut().entity_mut(e).despawn();
        }
        {
            let mut wp = app.world_mut().resource_mut::<WalkiePlay>();
            wp.set_forced(WalkieEvent::HuntWarningNoPlayerEvasion, 5.0, 77);
        }
        app.update(); // None -> Intro
        let intro_ents: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<WalkieSoundState>>()
            .iter(app.world())
            .collect();
        for e in intro_ents {
            app.world_mut().entity_mut(e).despawn();
        }
        app.update(); // Intro -> Talking
        assert_eq!(
            app.world().resource::<WalkiePlay>().state,
            Some(WalkieSoundState::Talking)
        );
        let (garbled, talking_base_vol) = {
            let wp = app.world().resource::<WalkiePlay>();
            let sub = wp
                .current_voice_line
                .as_ref()
                .unwrap()
                .subtitle_text
                .clone();
            let vol = app
                .world_mut()
                .query::<(&WalkieSoundState, &FlatAudio)>()
                .iter(app.world())
                .find(|(s, _)| **s == WalkieSoundState::Talking)
                .map(|(_, f)| f.volume_multiplier)
                .unwrap();
            (sub, vol)
        };
        assert!(
            (talking_base_vol - 0.65).abs() < f32::EPSILON,
            "expected un-ducked base FlatAudio volume_multiplier 0.65 for clean recovery, got {talking_base_vol}"
        );
        assert!(
            garbled.contains("...ksshh...") || garbled.contains("---"),
            "expected urgent line to still carry static redaction at 0.95: {garbled}"
        );

        // Step into truck -> immediate clean recovery of ungarbled subtitle!
        let player_ent = app
            .world_mut()
            .query_filtered::<Entity, With<MainPlayer>>()
            .single(app.world())
            .unwrap();
        app.world_mut().entity_mut(player_ent).insert(InTruck);
        app.update();
        let recovered = app
            .world()
            .resource::<WalkiePlay>()
            .current_voice_line
            .as_ref()
            .unwrap()
            .subtitle_text
            .clone();
        assert!(
            !recovered.contains("...ksshh...") && !recovered.contains("---"),
            "expected InTruck to immediately restore ungarbled subtitle: {recovered}"
        );
    }

    #[test]
    fn on_exit_game_resets_walkie_play_despawns_audio_and_hides_subtitle() {
        let mut app = walkie_test_app(Difficulty::StandardChallenge, false);
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.update();

        // Start a walkie line and confirm audio entity + subtitle exist.
        app.world_mut()
            .resource_mut::<WalkiePlay>()
            .set_forced(WalkieEvent::GearInVan, 1.0, 11);
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::GearInVan)
        );
        let sound_count_before = app
            .world_mut()
            .query::<(&FlatAudio, &WalkieSoundState)>()
            .iter(app.world())
            .count();
        assert_eq!(sound_count_before, 1);

        // Exit InGame -> WalkiePlay reset, active audio despawned, WalkieText cleared & hidden.
        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::MainMenu);
        app.update();

        let wp = app.world().resource::<WalkiePlay>();
        assert_eq!(wp.event, None);
        assert_eq!(wp.state, None);
        let sound_count_after = app
            .world_mut()
            .query::<(&FlatAudio, &WalkieSoundState)>()
            .iter(app.world())
            .count();
        assert_eq!(sound_count_after, 0);
        let (txt, vis) = app
            .world_mut()
            .query_filtered::<(&Text, &Visibility), With<WalkieText>>()
            .single(app.world())
            .unwrap();
        assert!(txt.0.is_empty());
        assert_eq!(*vis, Visibility::Hidden);
    }

    #[test]
    fn walkie_talk_attaches_and_updates_dsp_node_from_rf_field_and_in_truck() {
        let mut app = walkie_test_app(Difficulty::StandardChallenge, false);
        app.init_resource::<RfAnomalyField>();

        let player_ent = app
            .world_mut()
            .query_filtered::<Entity, With<MainPlayer>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .entity_mut(player_ent)
            .insert(Position::new_i64(0, 0, 0));

        {
            let mut rf = app.world_mut().resource_mut::<RfAnomalyField>();
            rf.set_van_anchor(Some(Position::new_i64(10, 0, 0)));
            // Calm/moderate anomaly agitation -> ~0.64 peak RF loss (strong static without triggering >0.85 cutoff).
            rf.set_anomalies([(Position::new_i64(5, 0, 0), 0.2)]);
        }

        app.update();

        app.world_mut()
            .resource_mut::<WalkiePlay>()
            .set_forced(WalkieEvent::GearInVan, 1.0, 55);
        app.update(); // None -> Intro
        let intro_ents: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<WalkieSoundState>>()
            .iter(app.world())
            .collect();
        for e in intro_ents {
            app.world_mut().entity_mut(e).despawn();
        }
        app.update(); // Intro -> Talking
        // Step a few frames so smooth_rf_loss rises meaningfully.
        for _ in 0..4 {
            app.update();
        }

        let field_dsp = app
            .world_mut()
            .query::<&WalkieRadioDspNode>()
            .single(app.world())
            .expect("WalkieRadioDspNode attached to Talking entity")
            .clone();
        assert_eq!(field_dsp.console_mix, 0.0);
        assert!(
            field_dsp.interference > 0.35,
            "expected Spec 16 RF chord loss to raise walkie DSP interference, got {}",
            field_dsp.interference
        );

        // Step inside the Van -> console_mix switches to 1.0, interference drops to 0.0, carrier_gate = 1.0.
        app.world_mut().entity_mut(player_ent).insert(InTruck);
        app.update();

        let truck_dsp = app
            .world_mut()
            .query::<&WalkieRadioDspNode>()
            .single(app.world())
            .expect("WalkieRadioDspNode present in truck");
        assert_eq!(truck_dsp.console_mix, 1.0);
        assert_eq!(truck_dsp.interference, 0.0);
        assert_eq!(truck_dsp.carrier_gate, 1.0);
    }

    #[test]
    fn van_dark_gates_walkie_repeater_and_sferic_pulse_boosts_interference() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            50,
        )));
        app.init_resource::<WalkiePlay>();
        app.init_resource::<WalkieInterferenceState>();
        app.init_resource::<WalkieStormSurge>();
        app.add_message::<OnScreenHintEvent>();
        app.add_message::<WalkieTalkingEvent>();
        app.insert_resource(CurrentDifficulty(Difficulty::StandardChallenge));

        let mut weather = unnoise_core::weather::WeatherState::from_contract(
            "maps/test.tmx",
            7,
            Difficulty::StandardChallenge,
        );
        weather.sferic_pulse = 1.0;
        app.insert_resource(weather);
        app.insert_resource(unnoise_core::weather::VanPowerState::default());
        app.add_systems(Update, walkie_talk);

        app.world_mut()
            .spawn((MainPlayer, Position::new_i64(0, 0, 0)));
        app.world_mut()
            .resource_mut::<WalkiePlay>()
            .set_forced(WalkieEvent::GearInVan, 1.0, 99);
        app.update(); // None -> Intro
        let intro_ents: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<WalkieSoundState>>()
            .iter(app.world())
            .collect();
        for e in intro_ents {
            app.world_mut().entity_mut(e).despawn();
        }
        app.update(); // Intro -> Talking
        app.update();

        let dsp = app
            .world_mut()
            .query::<&WalkieRadioDspNode>()
            .single(app.world())
            .expect("WalkieRadioDspNode attached to Talking entity")
            .clone();
        assert!(
            dsp.interference >= 0.34,
            "expected sferic_pulse = 1.0 to add ~0.35 RF interference, got {}",
            dsp.interference
        );

        // Kill Van UPS -> repeater shuts off immediately and clears active playback.
        {
            let mut vp = app
                .world_mut()
                .resource_mut::<unnoise_core::weather::VanPowerState>();
            vp.mode = unnoise_core::weather::VanPowerMode::OnUpsBattery;
            vp.ups_charge = 0.0;
            vp.tier = unnoise_core::weather::VanUpsTier::VanDark;
        }
        app.update();
        assert!(app.world().resource::<WalkiePlay>().event.is_none());
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<WalkieSoundState>>()
                .iter(app.world())
                .count(),
            0
        );
    }
}
