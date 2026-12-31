use bevy::prelude::*;
use bevy_persistent::Persistent;
use bevy_seedling::firewheel::StreamInfo;
use bevy_seedling::firewheel::channel_config::{ChannelConfig, ChannelCount};
use bevy_seedling::firewheel::core as firewheel_core;
use bevy_seedling::firewheel::diff::{Diff, Patch};
use bevy_seedling::firewheel::event::ProcEvents;
use bevy_seedling::firewheel::mask::SilenceMask;
use bevy_seedling::firewheel::node::{
    AudioNode, AudioNodeInfo, AudioNodeProcessor, ConstructProcessorContext, EmptyConfig,
    ProcBuffers, ProcExtra, ProcInfo, ProcStreamCtx, ProcessStatus,
};
use bevy_seedling::prelude::*;
use rand::RngExt;
use unaudiospatial_core::acoustics::ActiveAudioMonitor;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unbehavior_core::behavior::{AmbientSoundKind, Behavior};
use unbehavior_core::state::TileState;
use unboard_core::resources::mundane_emf::MundaneEmfSources;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use unmission_core::events::LevelReadyEvent;
use unmission_core::types::SimulationState;
use unnoise_core::weather::WeatherState;
use unplayer_core::components::MainPlayer;
use unreplicon_core::resources::LocalPlayerRole;
use unsettings_core::audio::AudioSettings;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::direction::Direction;
use unspatial_core::position::Position;
use unspatial_core::viewpoint::ActiveViewpoint;
use unthermal_core::resources::ThermalGrid;
use untruck_core::components::in_truck::InTruck;

use crate::weather_bus::{
    BiquadCoeffs, BiquadState, one_pole_coeff, rbj_lowpass, resolve_world_audio_listener,
    sanitize_sample_rate,
};

const CREAK_SOUNDS: [&str; 2] = [
    "third_party_cc0/sounds/house_wood_creak_1.ogg",
    "third_party_cc0/sounds/house_wood_creak_2.ogg",
];
const PIPE_SOUNDS: [&str; 2] = [
    "third_party_cc0/sounds/house_pipe_knock_1.ogg",
    "third_party_cc0/sounds/house_pipe_knock_2.ogg",
];
const WINDOW_RATTLE_SOUND: &str = "third_party_cc0/sounds/house_window_rattle_1.ogg";
const APPLIANCE_CLICK_SOUND: &str = "third_party_cc0/sounds/house_appliance_click.ogg";
const FRIDGE_HUM_SOUND: &str = "third_party_cc0/sounds/house_fridge_hum.ogg";

const FRIDGE_HUM_MAX_LINEAR: f32 = 0.14;
const FRIDGE_HUM_AUDIBLE_RADIUS: f32 = 10.0;
const APPLIANCE_FLOOR_SLAB_ATTEN_9DB: f32 = 0.355; // -9 dB per floor slab
const APPLIANCE_FLOOR_LPF_HZ: f32 = 310.0;
const APPLIANCE_SMOOTH_TAU_SECS: f32 = 0.060;
const THERMAL_CONTRACTION_THRESHOLD_K: f32 = 1.5;
/// Enforce a calm global silence gap after any mundane one-shot so cues never overlap.
const GLOBAL_SILENCE_GAP_RANGE: (f32, f32) = (12.0, 18.0);

#[derive(NodeLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct ApplianceFilterBus;

#[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct ApplianceAudioPool;

/// Stereo fixed-cutoff `310 Hz` 4-pole LPF crossfade node for per-floor appliance slab isolation.
/// Zero cutoff sweeps during gameplay: only `(g_direct, g_slab)` tap gains smooth (`60 ms` tau).
#[derive(Diff, Patch, Debug, Clone, Component)]
pub(crate) struct ApplianceFloorFilterNode {
    pub g_direct: f32,
    pub g_slab: f32,
}

impl Default for ApplianceFloorFilterNode {
    fn default() -> Self {
        Self {
            g_direct: 1.0,
            g_slab: 0.0,
        }
    }
}

impl AudioNode for ApplianceFloorFilterNode {
    type Configuration = EmptyConfig;

    fn info(&self, _configuration: &Self::Configuration) -> AudioNodeInfo {
        AudioNodeInfo::new()
            .debug_name("appliance_floor_filter")
            .channel_config(ChannelConfig {
                num_inputs: ChannelCount::STEREO,
                num_outputs: ChannelCount::STEREO,
            })
    }

    fn construct_processor(
        &self,
        _configuration: &Self::Configuration,
        cx: ConstructProcessorContext,
    ) -> impl AudioNodeProcessor {
        ApplianceFloorFilterProcessor::new(self.clone(), cx.stream_info.sample_rate.get() as f32)
    }
}

pub(crate) struct ApplianceFloorFilterProcessor {
    params: ApplianceFloorFilterNode,
    lp_coeffs: BiquadCoeffs,
    smooth_alpha: f32,
    smoothed_direct: f32,
    smoothed_slab: f32,
    lp_state: [[BiquadState; 2]; 2],
}

impl ApplianceFloorFilterProcessor {
    pub(crate) fn new(params: ApplianceFloorFilterNode, sample_rate: f32) -> Self {
        let sr = sanitize_sample_rate(sample_rate);
        let g_direct = if params.g_direct.is_finite() {
            params.g_direct.max(0.0)
        } else {
            1.0
        };
        let g_slab = if params.g_slab.is_finite() {
            params.g_slab.max(0.0)
        } else {
            0.0
        };
        Self {
            params,
            lp_coeffs: rbj_lowpass(APPLIANCE_FLOOR_LPF_HZ, sr),
            smooth_alpha: one_pole_coeff(APPLIANCE_SMOOTH_TAU_SECS, sr),
            smoothed_direct: g_direct,
            smoothed_slab: g_slab,
            lp_state: [[BiquadState::default(); 2]; 2],
        }
    }

    fn is_settled(&self) -> bool {
        self.lp_state
            .iter()
            .all(|pair| pair[0].is_settled() && pair[1].is_settled())
    }

    pub(crate) fn process_inner(
        &mut self,
        in_silence_mask: SilenceMask,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
    ) -> ProcessStatus {
        let num_channels = inputs.len().min(outputs.len()).min(2);
        if num_channels == 0 || frames == 0 {
            return ProcessStatus::ClearAllOutputs;
        }
        let all_silent = (0..num_channels).all(|ch| in_silence_mask.is_channel_silent(ch));
        let target_direct = if self.params.g_direct.is_finite() {
            self.params.g_direct.max(0.0)
        } else {
            0.0
        };
        let target_slab = if self.params.g_slab.is_finite() {
            self.params.g_slab.max(0.0)
        } else {
            0.0
        };

        if all_silent && self.is_settled() {
            let decay = (1.0 - self.smooth_alpha).powi(frames as i32);
            self.smoothed_direct = target_direct + (self.smoothed_direct - target_direct) * decay;
            self.smoothed_slab = target_slab + (self.smoothed_slab - target_slab) * decay;
            for out_ch in outputs[..num_channels].iter_mut() {
                out_ch[..frames].fill(0.0);
            }
            return ProcessStatus::ClearAllOutputs;
        }

        let mut max_abs_out = 0.0_f32;
        for s in 0..frames {
            self.smoothed_direct += (target_direct - self.smoothed_direct) * self.smooth_alpha;
            self.smoothed_slab += (target_slab - self.smoothed_slab) * self.smooth_alpha;

            for ch in 0..num_channels {
                let x = if in_silence_mask.is_channel_silent(ch) {
                    0.0
                } else {
                    let raw = inputs[ch][s];
                    if raw.is_finite() { raw } else { 0.0 }
                };
                let lp1 = self.lp_state[ch][0].process(x, self.lp_coeffs);
                let y_slab = self.lp_state[ch][1].process(lp1, self.lp_coeffs);
                let out = self.smoothed_direct * x + self.smoothed_slab * y_slab;
                let clean = if out.is_finite() {
                    out.clamp(-2.0, 2.0)
                } else {
                    0.0
                };
                max_abs_out = max_abs_out.max(clean.abs());
                outputs[ch][s] = clean;
            }
        }

        if all_silent && self.is_settled() && max_abs_out < 1e-6 {
            for out_ch in outputs[..num_channels].iter_mut() {
                out_ch[..frames].fill(0.0);
            }
            return ProcessStatus::ClearAllOutputs;
        }

        ProcessStatus::OutputsModified
    }
}

impl AudioNodeProcessor for ApplianceFloorFilterProcessor {
    fn process(
        &mut self,
        proc_info: &ProcInfo,
        ProcBuffers { inputs, outputs }: ProcBuffers,
        events: &mut ProcEvents,
        _extra: &mut ProcExtra,
    ) -> ProcessStatus {
        for patch in events.drain_patches::<ApplianceFloorFilterNode>() {
            self.params.apply(patch);
        }
        self.process_inner(proc_info.in_silence_mask, inputs, outputs, proc_info.frames)
    }

    fn new_stream(&mut self, stream_info: &StreamInfo, _context: &mut ProcStreamCtx) {
        let sr = sanitize_sample_rate(stream_info.sample_rate.get() as f32);
        self.lp_coeffs = rbj_lowpass(APPLIANCE_FLOOR_LPF_HZ, sr);
        self.smooth_alpha = one_pole_coeff(APPLIANCE_SMOOTH_TAU_SECS, sr);
        self.lp_state = [[BiquadState::default(); 2]; 2];
    }
}

#[derive(Component, Debug)]
struct FridgeHumAudio {
    anchor: Position,
}

/// Computes per-floor (`-9 dB` = `0.355^floor_diff`) appliance hum gain, gated off when
/// the building breaker is off or external `grid_outage_active` is active.
pub(crate) fn compute_appliance_hum_gain(
    listener_pos: &Position,
    appliance_pos: &Position,
    power_on: bool,
    grid_outage_active: bool,
    active_cycle: bool,
    indoors: bool,
    gain_scale: f32,
) -> (f32, u32) {
    let floor_diff = (listener_pos.z.round() - appliance_pos.z.round()).abs() as u32;
    if !power_on || grid_outage_active || !active_cycle || !indoors {
        return (0.0, floor_diff);
    }
    let dx = listener_pos.x - appliance_pos.x;
    let dy = listener_pos.y - appliance_pos.y;
    let xy_dist = (dx * dx + dy * dy).sqrt();
    let xy_atten = (1.0 - xy_dist / FRIDGE_HUM_AUDIBLE_RADIUS).clamp(0.0, 1.0);
    let floor_atten = APPLIANCE_FLOOR_SLAB_ATTEN_9DB.powi(floor_diff as i32);
    let gain = FRIDGE_HUM_MAX_LINEAR * xy_atten * xy_atten * floor_atten * gain_scale.max(0.0);
    (gain, floor_diff)
}

#[derive(Resource, Debug)]
struct MundaneHouseAudioState {
    creak_timer: f32,
    pipe_timer: f32,
    window_timer: f32,
    relay_click_timer: f32,
    global_silence_cooldown: f32,
    temp_sample_timer: f32,
    prev_temps: Vec<(BoardPosition, f32)>,
    fridge_spawned: bool,
    fridge_active_cycle: bool,
    prev_power_on: Option<bool>,
    cache_populated: bool,
    cached_breakers: Vec<Entity>,
    cached_fridge_anchor: Option<Position>,
}

impl Default for MundaneHouseAudioState {
    fn default() -> Self {
        let mut rng = rand::rng();
        Self {
            creak_timer: rng.random_range(12.0..=24.0),
            pipe_timer: rng.random_range(22.0..=40.0),
            window_timer: rng.random_range(28.0..=50.0),
            relay_click_timer: rng.random_range(20.0..=45.0),
            global_silence_cooldown: 0.0,
            temp_sample_timer: 2.0,
            prev_temps: Vec::new(),
            fridge_spawned: false,
            fridge_active_cycle: true,
            prev_power_on: None,
            cache_populated: false,
            cached_breakers: Vec::new(),
            cached_fridge_anchor: None,
        }
    }
}

impl MundaneHouseAudioState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn populate_cache(&mut self, q_behavior: &Query<(Entity, &Behavior, &Position)>) {
        self.cached_breakers.clear();
        self.cached_fridge_anchor = None;
        for (entity, b, pos) in q_behavior.iter() {
            if b.p.is_breaker {
                self.cached_breakers.push(entity);
            }
            if self.cached_fridge_anchor.is_none()
                && b.p.ambient_sound_kind == AmbientSoundKind::FridgeAppliance
            {
                self.cached_fridge_anchor = Some(*pos);
            }
        }
        let power_on = is_building_power_on(&self.cached_breakers, q_behavior);
        self.prev_power_on = Some(power_on);
        self.cache_populated = true;
    }
}

fn is_building_power_on(
    cached_breakers: &[Entity],
    q_behavior: &Query<(Entity, &Behavior, &Position)>,
) -> bool {
    if cached_breakers.is_empty() {
        // If a map has no breaker entity, assume baseline utility power is on.
        return true;
    }
    cached_breakers.iter().any(|&entity| {
        q_behavior
            .get(entity)
            .is_ok_and(|(_, b, _)| b.state() == TileState::On)
    })
}

fn populate_mundane_house_cache(
    mut state: ResMut<MundaneHouseAudioState>,
    q_behavior: Query<(Entity, &Behavior, &Position)>,
) {
    state.populate_cache(&q_behavior);
}

fn is_nearby_same_floor(player_pos: &Position, candidate: &BoardPosition) -> bool {
    let pb = player_pos.to_board_position();
    if candidate.z != pb.z {
        return false;
    }
    let dx = (candidate.x - pb.x) as f32;
    let dy = (candidate.y - pb.y) as f32;
    let dist_sq = dx * dx + dy * dy;
    (1.0..=196.0).contains(&dist_sq)
}

fn pick_matching_entity(
    kind: AmbientSoundKind,
    player_pos: &Position,
    q_behavior: &Query<(Entity, &Behavior, &Position)>,
    prev_temps: &[(BoardPosition, f32)],
    thermal: Option<&ThermalGrid>,
    rng: &mut impl rand::Rng,
) -> Option<Position> {
    let candidates: Vec<Position> = q_behavior
        .iter()
        .filter(|(_, b, pos)| {
            b.p.ambient_sound_kind == kind
                && is_nearby_same_floor(player_pos, &pos.to_board_position())
        })
        .map(|(_, _, pos)| *pos)
        .collect();
    if candidates.is_empty() {
        return None;
    }

    // Optional thermal contraction bias for wooden structure creaks (Law 6 safe).
    if kind == AmbientSoundKind::WoodStructure
        && let Some(tg) = thermal
        && !prev_temps.is_empty()
    {
        let (dx, dy, dz) = tg.temperature_field.dim();
        let shifted: Vec<Position> = candidates
            .iter()
            .copied()
            .filter(|pos| {
                let bp = pos.to_board_position();
                bp.x >= 0
                    && bp.y >= 0
                    && bp.z >= 0
                    && (bp.x as usize) < dx
                    && (bp.y as usize) < dy
                    && (bp.z as usize) < dz
                    && prev_temps.iter().any(|(pbp, old_t)| {
                        *pbp == bp
                            && (tg.temperature_field[[bp.x as usize, bp.y as usize, bp.z as usize]]
                                - old_t)
                                .abs()
                                >= THERMAL_CONTRACTION_THRESHOLD_K
                    })
            })
            .collect();
        if !shifted.is_empty() && rng.random_bool(0.6) {
            return Some(shifted[rng.random_range(0..shifted.len())]);
        }
    }

    Some(candidates[rng.random_range(0..candidates.len())])
}

fn is_player_indoors(player_pos: &Position, room_topology: &RoomTopology) -> bool {
    room_topology
        .room_tiles
        .contains_key(&player_pos.to_board_position())
}

#[allow(clippy::too_many_arguments)]
fn update_mundane_house_oneshots(
    time: Res<Time>,
    mut state: ResMut<MundaneHouseAudioState>,
    mundane_emf: Option<Res<MundaneEmfSources>>,
    weather: Option<Res<WeatherState>>,
    room_topology: Res<RoomTopology>,
    thermal: Option<Res<ThermalGrid>>,
    active_vp: Option<Res<ActiveViewpoint>>,
    audio_monitor: Option<Res<ActiveAudioMonitor>>,
    q_player: Query<(&Position, &Direction, Has<InTruck>), With<MainPlayer>>,
    q_behavior: Query<(Entity, &Behavior, &Position)>,
    mut audio: LocalAudioEmitter,
) {
    let Some(listener) =
        resolve_world_audio_listener(active_vp.as_deref(), audio_monitor.as_deref(), &q_player)
    else {
        return;
    };
    let listener_pos = &listener.pos;
    if room_topology.room_tiles.is_empty() {
        return;
    }

    let dt = time.delta_secs();
    let mut rng = rand::rng();

    state.global_silence_cooldown = (state.global_silence_cooldown - dt).max(0.0);

    // Refresh sparse thermal delta snapshot every ~4s for wood creak contraction bias.
    state.temp_sample_timer -= dt;
    if state.temp_sample_timer <= 0.0 {
        state.temp_sample_timer = 4.0;
        if let Some(tg) = thermal.as_deref() {
            let (dx, dy, dz) = tg.temperature_field.dim();
            state.prev_temps = room_topology
                .room_tiles
                .keys()
                .filter(|b| is_nearby_same_floor(listener_pos, b))
                .take(48)
                .filter_map(|bp| {
                    if bp.x >= 0
                        && bp.y >= 0
                        && bp.z >= 0
                        && (bp.x as usize) < dx
                        && (bp.y as usize) < dy
                        && (bp.z as usize) < dz
                    {
                        Some((
                            bp.clone(),
                            tg.temperature_field[[bp.x as usize, bp.y as usize, bp.z as usize]],
                        ))
                    } else {
                        None
                    }
                })
                .collect();
        }
    }

    // Tick individual timers even during silence cooldown so cues remain staggered naturally.
    state.relay_click_timer -= dt;
    state.creak_timer -= dt;
    state.pipe_timer -= dt;
    state.window_timer -= dt;

    let indoors = !listener.in_truck && is_player_indoors(listener_pos, &room_topology);
    if !indoors || state.global_silence_cooldown > 0.0 {
        return;
    }

    if !state.cache_populated {
        state.populate_cache(&q_behavior);
    }
    let grid_outage_active = weather.as_deref().is_some_and(|w| w.grid_outage_active);
    let power_on = is_building_power_on(&state.cached_breakers, &q_behavior) && !grid_outage_active;

    // Emit at most one grounded cue, then enforce the global 12-18s silence gap.
    let emf_compressor_active = mundane_emf
        .as_deref()
        .and_then(|m| {
            m.sources
                .iter()
                .find(|s| {
                    s.kind == unbehavior_core::behavior::MundaneEmfSourceKind::CyclingCompressor
                })
                .map(|s| s.compressor_active)
        })
        .unwrap_or(state.fridge_active_cycle);
    let compressor_changed = emf_compressor_active != state.fridge_active_cycle;
    if state.relay_click_timer <= 0.0 || compressor_changed {
        state.relay_click_timer = rng.random_range(28.0..=65.0);
        state.fridge_active_cycle = emf_compressor_active;
        if power_on
            && let Some(anchor) = state.cached_fridge_anchor
            && anchor.distance_zf(listener_pos, 12.5) <= 14.0
        {
            let vol = rng.random_range(0.12..=0.22);
            audio.play_audio(APPLIANCE_CLICK_SOUND.to_string(), vol, &anchor);
            state.global_silence_cooldown =
                rng.random_range(GLOBAL_SILENCE_GAP_RANGE.0..=GLOBAL_SILENCE_GAP_RANGE.1);
            return;
        }
    }

    if state.creak_timer <= 0.0 {
        state.creak_timer = rng.random_range(18.0..=45.0);
        if let Some(pos) = pick_matching_entity(
            AmbientSoundKind::WoodStructure,
            listener_pos,
            &q_behavior,
            &state.prev_temps,
            thermal.as_deref(),
            &mut rng,
        ) {
            let file = CREAK_SOUNDS[rng.random_range(0..CREAK_SOUNDS.len())];
            let vol = rng.random_range(0.16..=0.28);
            audio.play_audio(file.to_string(), vol, &pos);
            state.global_silence_cooldown =
                rng.random_range(GLOBAL_SILENCE_GAP_RANGE.0..=GLOBAL_SILENCE_GAP_RANGE.1);
            return;
        }
    }

    if state.pipe_timer <= 0.0 {
        state.pipe_timer = rng.random_range(30.0..=75.0);
        if let Some(pos) = pick_matching_entity(
            AmbientSoundKind::Plumbing,
            listener_pos,
            &q_behavior,
            &[],
            None,
            &mut rng,
        ) {
            let file = PIPE_SOUNDS[rng.random_range(0..PIPE_SOUNDS.len())];
            let vol = rng.random_range(0.14..=0.25);
            audio.play_audio(file.to_string(), vol, &pos);
            state.global_silence_cooldown =
                rng.random_range(GLOBAL_SILENCE_GAP_RANGE.0..=GLOBAL_SILENCE_GAP_RANGE.1);
            return;
        }
    }

    if state.window_timer <= 0.0 {
        state.window_timer = rng.random_range(35.0..=80.0);
        if let Some(pos) = pick_matching_entity(
            AmbientSoundKind::Window,
            listener_pos,
            &q_behavior,
            &[],
            None,
            &mut rng,
        ) {
            let vol = rng.random_range(0.12..=0.24);
            audio.play_audio(WINDOW_RATTLE_SOUND.to_string(), vol, &pos);
            state.global_silence_cooldown =
                rng.random_range(GLOBAL_SILENCE_GAP_RANGE.0..=GLOBAL_SILENCE_GAP_RANGE.1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn update_fridge_hum(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut state: ResMut<MundaneHouseAudioState>,
    weather: Option<Res<WeatherState>>,
    room_topology: Res<RoomTopology>,
    audio_settings: Res<Persistent<AudioSettings>>,
    active_vp: Option<Res<ActiveViewpoint>>,
    audio_monitor: Option<Res<ActiveAudioMonitor>>,
    q_player: Query<(&Position, &Direction, Has<InTruck>), With<MainPlayer>>,
    q_behavior: Query<(Entity, &Behavior, &Position)>,
    q_hum: Query<(&FridgeHumAudio, &SampleEffects)>,
    mut q_volume: Query<&mut VolumeNode>,
    mut q_filter: Query<&mut ApplianceFloorFilterNode>,
    debug_meters: Option<ResMut<crate::debug_mixer_hud::WeatherAudioDebugMeters>>,
) {
    if !state.cache_populated {
        state.populate_cache(&q_behavior);
    }
    if !state.fridge_spawned
        && let Some(anchor) = state.cached_fridge_anchor
    {
        commands.spawn((
            SamplePlayer::new(asset_server.load(FRIDGE_HUM_SOUND)).looping(),
            sample_effects![VolumeNode {
                volume: Volume::Linear(0.0),
                ..default()
            }],
            FridgeHumAudio { anchor },
            ApplianceAudioPool,
        ));
        state.fridge_spawned = true;
    }

    let Some(listener) =
        resolve_world_audio_listener(active_vp.as_deref(), audio_monitor.as_deref(), &q_player)
    else {
        return;
    };
    let power_on = is_building_power_on(&state.cached_breakers, &q_behavior);
    let grid_outage_active = weather.as_deref().is_some_and(|w| w.grid_outage_active);
    let indoors = !listener.in_truck && is_player_indoors(&listener.pos, &room_topology);
    let gain_scale = audio_settings.volume_ambient.as_f32()
        * audio_settings.volume_master.as_f32()
        * listener.remote_gain;

    let mut active_floor_diff = 0_u32;
    let mut fridge_gain = 0.0_f32;

    for (hum, effects) in q_hum.iter() {
        let Ok(mut vol_node) = q_volume.get_effect_mut(effects) else {
            continue;
        };
        let (target, floor_diff) = compute_appliance_hum_gain(
            &listener.pos,
            &hum.anchor,
            power_on,
            grid_outage_active,
            state.fridge_active_cycle,
            indoors,
            gain_scale,
        );
        active_floor_diff = floor_diff;
        fridge_gain = fridge_gain.max(target);
        vol_node.volume = Volume::Linear(target);
    }

    if let Some(mut meters) = debug_meters {
        meters.appliance_fridge_hum = fridge_gain;
    }

    for mut filter in q_filter.iter_mut() {
        if active_floor_diff > 0 {
            filter.g_direct = 0.0;
            filter.g_slab = 1.0;
        } else {
            filter.g_direct = 1.0;
            filter.g_slab = 0.0;
        }
    }
}

fn create_appliance_audio_pools(mut commands: Commands) {
    commands
        .spawn((ApplianceFloorFilterNode::default(), ApplianceFilterBus))
        .connect(MainBus);

    commands
        .spawn((
            SamplerPool(ApplianceAudioPool),
            PoolSize(1..=4),
            sample_effects![VolumeNode {
                volume: Volume::Decibels(-120.0),
                ..default()
            }],
        ))
        .connect(ApplianceFilterBus);
}

fn cleanup_mundane_house_audio(
    mut commands: Commands,
    mut state: ResMut<MundaneHouseAudioState>,
    q_hum: Query<Entity, With<FridgeHumAudio>>,
) {
    for entity in q_hum.iter() {
        commands.entity(entity).despawn();
    }
    state.reset();
}

pub(crate) fn app_setup(app: &mut App) {
    app.register_node::<ApplianceFloorFilterNode>()
        .init_resource::<MundaneHouseAudioState>()
        .add_systems(Startup, create_appliance_audio_pools)
        .add_systems(OnExit(UIContextState::InGame), cleanup_mundane_house_audio)
        .add_systems(
            OnEnter(SimulationState::TearingDown),
            cleanup_mundane_house_audio,
        )
        .add_systems(
            Update,
            populate_mundane_house_cache
                .run_if(on_message::<LevelReadyEvent>)
                .run_if(resource_exists::<LocalPlayerRole>),
        )
        .add_systems(
            Update,
            (update_mundane_house_oneshots, update_fridge_hum)
                .run_if(in_state(UIContextState::InGame))
                .run_if(in_state(SimulationState::Ready))
                .run_if(resource_exists::<LocalPlayerRole>),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::f32::consts::PI;

    fn rms(samples: &[f32]) -> f32 {
        let sum_sq: f32 = samples.iter().map(|&x| x * x).sum();
        (sum_sq / samples.len().max(1) as f32).sqrt()
    }

    #[test]
    fn appliance_hum_applies_9db_per_floor_and_silences_during_grid_outage() {
        let fridge = Position::new_i64(5, 5, 0);
        let same_floor = Position::new_i64(5, 5, 0);
        let one_floor_up = Position::new_i64(5, 5, 1);
        let two_floors_up = Position::new_i64(5, 5, 2);

        let (g0, d0) =
            compute_appliance_hum_gain(&same_floor, &fridge, true, false, true, true, 1.0);
        let (g1, d1) =
            compute_appliance_hum_gain(&one_floor_up, &fridge, true, false, true, true, 1.0);
        let (g2, d2) =
            compute_appliance_hum_gain(&two_floors_up, &fridge, true, false, true, true, 1.0);

        assert_eq!(d0, 0);
        assert_eq!(d1, 1);
        assert_eq!(d2, 2);
        assert!((g0 - FRIDGE_HUM_MAX_LINEAR).abs() < 1e-6);
        assert!((g1 - g0 * 0.355).abs() < 1e-5);
        assert!((g2 - g0 * 0.355 * 0.355).abs() < 1e-5);

        // External grid outage silences mains appliance hum even when house breaker is ON.
        let (g_outage, _) =
            compute_appliance_hum_gain(&same_floor, &fridge, true, true, true, true, 1.0);
        assert_eq!(g_outage, 0.0);

        // Breaker off also silences hum.
        let (g_breaker_off, _) =
            compute_appliance_hum_gain(&same_floor, &fridge, false, false, true, true, 1.0);
        assert_eq!(g_breaker_off, 0.0);
    }

    #[test]
    fn appliance_floor_filter_enforces_fixed_310hz_lpf_and_silence_mask() {
        let sr = 48_000.0;
        let frames = 24_000;
        let settle = 6_000;

        let process_tone = |g_direct: f32, g_slab: f32, freq_hz: f32| -> Vec<f32> {
            let input: Vec<f32> = (0..frames)
                .map(|i| 0.5 * (2.0 * PI * freq_hz * (i as f32) / sr).sin())
                .collect();
            let mut proc = ApplianceFloorFilterProcessor::new(
                ApplianceFloorFilterNode { g_direct, g_slab },
                sr,
            );
            let mut out_l = vec![0.0_f32; frames];
            let mut out_r = vec![0.0_f32; frames];
            proc.process_inner(
                SilenceMask::NONE_SILENT,
                &[input.as_slice(), input.as_slice()],
                &mut [out_l.as_mut_slice(), out_r.as_mut_slice()],
                frames,
            );
            out_l
        };

        let same_floor_hi = rms(&process_tone(1.0, 0.0, 1200.0)[settle..]);
        let cross_floor_low = rms(&process_tone(0.0, 1.0, 120.0)[settle..]);
        let cross_floor_hi = rms(&process_tone(0.0, 1.0, 1200.0)[settle..]);

        assert!(same_floor_hi > 0.30);
        assert!(cross_floor_low > 0.30);
        assert!(
            cross_floor_hi < cross_floor_low * 0.015,
            "expected fixed 310 Hz 4-pole LPF to heavily attenuate 1200 Hz: hi={cross_floor_hi}, low={cross_floor_low}"
        );

        let mut proc = ApplianceFloorFilterProcessor::new(
            ApplianceFloorFilterNode {
                g_direct: 0.0,
                g_slab: 1.0,
            },
            sr,
        );
        let in_l = [1.0_f32; 128];
        let in_r = [f32::NAN; 128];
        let mut out_l = [0.5_f32; 128];
        let mut out_r = [-0.5_f32; 128];
        let mut silent_mask = SilenceMask::NONE_SILENT;
        silent_mask.set_channel(0, true);
        silent_mask.set_channel(1, true);
        let status = proc.process_inner(
            silent_mask,
            &[&in_l, &in_r],
            &mut [&mut out_l, &mut out_r],
            128,
        );
        assert!(matches!(status, ProcessStatus::ClearAllOutputs));
        assert!(out_l.iter().all(|&x| x == 0.0));
        assert!(out_r.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn mundane_house_oneshots_use_remote_feed_and_monitor_listener() {
        use unaudiospatial_core::events::LocalSoundEvent;
        use unbehavior_core::behavior::SpriteConfig;
        use unspatial_core::viewpoint::{RemoteFeedKind, ViewMode};

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_resource::<MundaneHouseAudioState>();
        app.init_resource::<RoomTopology>();
        app.add_message::<LocalSoundEvent>();
        app.add_systems(Update, update_mundane_house_oneshots);

        {
            let mut rt = app.world_mut().resource_mut::<RoomTopology>();
            rt.room_tiles
                .insert(BoardPosition { x: 8, y: 8, z: 0 }, "Kitchen".to_string());
        }

        // MainPlayer is outdoors inside the Van (`InTruck`).
        app.world_mut().spawn((
            MainPlayer,
            InTruck,
            Position::new_i64(0, 0, 0),
            Direction::new_right(),
        ));

        // Spawn a wood-creak prop inside the Kitchen at (10, 8, 0) (2 tiles from remote listener).
        let wood_cfg = SpriteConfig::from_class_str(
            Some("Furniture"),
            "test_chair".to_string(),
            1,
            Default::default(),
        );
        let mut wood_beh = Behavior::from_config(wood_cfg);
        wood_beh.p.ambient_sound_kind = AmbientSoundKind::WoodStructure;
        app.world_mut()
            .spawn((wood_beh, Position::new_i64(10, 8, 0)));

        // Force creak timer ready to fire.
        {
            let mut st = app.world_mut().resource_mut::<MundaneHouseAudioState>();
            st.global_silence_cooldown = 0.0;
            st.relay_click_timer = 999.0;
            st.creak_timer = 0.0;
            st.pipe_timer = 999.0;
            st.window_timer = 999.0;
        }

        // Without remote feed/monitor, InTruck player gets zero indoor oneshots.
        app.update();
        assert_eq!(app.world().resource::<Messages<LocalSoundEvent>>().len(), 0);

        // With ActiveAudioMonitor inside Kitchen, oneshot fires near the Recorder!
        app.insert_resource(ActiveAudioMonitor {
            target_recorder: Some(Entity::from_bits(77)),
            position: Position::new_i64(8, 8, 0),
            direction: Direction::new_right(),
            rf_loss: 0.0,
        });
        app.world_mut()
            .resource_mut::<MundaneHouseAudioState>()
            .creak_timer = 0.0;
        app.update();
        assert_eq!(
            app.world().resource::<Messages<LocalSoundEvent>>().len(),
            1,
            "expected indoor creak LocalSoundEvent via ActiveAudioMonitor while MainPlayer is InTruck"
        );

        // Also test ActiveViewpoint::RemoteFeed precedence over InTruck.
        app.world_mut().remove_resource::<ActiveAudioMonitor>();
        app.insert_resource(ActiveViewpoint {
            mode: ViewMode::RemoteFeed {
                entity: Entity::from_bits(88),
                kind: RemoteFeedKind::Videocam,
            },
            entity: Some(Entity::from_bits(88)),
            position: Position::new_i64(8, 8, 0),
            direction: Direction::new_right(),
            generation: 1,
            rf_loss: 0.0,
        });
        {
            let mut st = app.world_mut().resource_mut::<MundaneHouseAudioState>();
            st.global_silence_cooldown = 0.0;
            st.creak_timer = 0.0;
        }
        app.update();
        assert_eq!(
            app.world().resource::<Messages<LocalSoundEvent>>().len(),
            2,
            "expected indoor creak LocalSoundEvent via ActiveViewpoint::RemoteFeed while MainPlayer is InTruck"
        );
    }

    #[test]
    fn fridge_compressor_cycle_tracks_on_off_on_ignoring_non_compressor_sources() {
        use unaudiospatial_core::events::LocalSoundEvent;
        use unbehavior_core::behavior::MundaneEmfSourceKind;
        use unboard_core::resources::mundane_emf::MundaneEmfSource;
        use unspatial_core::viewpoint::ViewMode;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.init_resource::<MundaneHouseAudioState>();
        app.init_resource::<RoomTopology>();
        app.add_message::<LocalSoundEvent>();
        app.insert_resource(ActiveViewpoint {
            mode: ViewMode::LocalPlayer,
            entity: None,
            position: Position::new_i64(8, 8, 0),
            direction: Direction::new_right(),
            generation: 1,
            rf_loss: 0.0,
        });
        app.world_mut()
            .resource_mut::<RoomTopology>()
            .room_tiles
            .insert(BoardPosition { x: 8, y: 8, z: 0 }, "Kitchen".to_string());
        app.world_mut().spawn((
            MainPlayer,
            Position::new_i64(8, 8, 0),
            Direction::new_right(),
        ));

        let mut emf = MundaneEmfSources::default();
        emf.sources.push(MundaneEmfSource::new(
            Entity::from_bits(1),
            Position::new_i64(2, 2, 0),
            MundaneEmfSourceKind::BreakerPanel,
        ));
        emf.sources.push(MundaneEmfSource::new(
            Entity::from_bits(2),
            Position::new_i64(9, 8, 0),
            MundaneEmfSourceKind::CyclingCompressor,
        ));
        app.insert_resource(emf);
        app.add_systems(Update, update_mundane_house_oneshots);

        {
            let mut st = app.world_mut().resource_mut::<MundaneHouseAudioState>();
            st.fridge_active_cycle = false;
            st.global_silence_cooldown = 0.0;
            st.relay_click_timer = 999.0;
            st.creak_timer = 999.0;
            st.pipe_timer = 999.0;
            st.window_timer = 999.0;
        }

        // Transition false -> true.
        app.update();
        assert!(
            app.world()
                .resource::<MundaneHouseAudioState>()
                .fridge_active_cycle
        );

        // Transition true -> false while BreakerPanel stays true.
        app.world_mut().resource_mut::<MundaneEmfSources>().sources[1].compressor_active = false;
        app.world_mut()
            .resource_mut::<MundaneHouseAudioState>()
            .global_silence_cooldown = 0.0;
        app.update();
        assert!(
            !app.world()
                .resource::<MundaneHouseAudioState>()
                .fridge_active_cycle
        );

        // Transition false -> true again.
        app.world_mut().resource_mut::<MundaneEmfSources>().sources[1].compressor_active = true;
        app.world_mut()
            .resource_mut::<MundaneHouseAudioState>()
            .global_silence_cooldown = 0.0;
        app.update();
        assert!(
            app.world()
                .resource::<MundaneHouseAudioState>()
                .fridge_active_cycle
        );
    }
}
