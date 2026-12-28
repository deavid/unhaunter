use bevy::prelude::*;
use bevy_persistent::Persistent;
use bevy_seedling::prelude::*;
use rand::RngExt;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unbehavior_core::behavior::{AmbientSoundKind, Behavior};
use unbehavior_core::state::TileState;
use unboard_core::resources::mundane_emf::MundaneEmfSources;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use unmission_core::events::LevelReadyEvent;
use unmission_core::types::SimulationState;
use unplayer_core::components::MainPlayer;
use unreplicon_core::resources::LocalPlayerRole;
use unsettings_core::audio::AudioSettings;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;
use unthermal_core::resources::ThermalGrid;

use crate::plugin::WorldAudioPool;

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
const THERMAL_CONTRACTION_THRESHOLD_K: f32 = 1.5;
/// Enforce a calm global silence gap after any mundane one-shot so cues never overlap.
const GLOBAL_SILENCE_GAP_RANGE: (f32, f32) = (12.0, 18.0);

#[derive(Component, Debug)]
struct FridgeHumAudio {
    anchor: Position,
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
    room_topology: Res<RoomTopology>,
    thermal: Option<Res<ThermalGrid>>,
    q_player: Query<&Position, With<MainPlayer>>,
    q_behavior: Query<(Entity, &Behavior, &Position)>,
    mut audio: LocalAudioEmitter,
) {
    let Ok(player_pos) = q_player.single() else {
        return;
    };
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
                .filter(|b| is_nearby_same_floor(player_pos, b))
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

    let indoors = is_player_indoors(player_pos, &room_topology);
    if !indoors || state.global_silence_cooldown > 0.0 {
        return;
    }

    if !state.cache_populated {
        state.populate_cache(&q_behavior);
    }
    let power_on = is_building_power_on(&state.cached_breakers, &q_behavior);

    // Emit at most one grounded cue, then enforce the global 12-18s silence gap.
    let emf_compressor_active = mundane_emf
        .as_deref()
        .and_then(|m| m.sources.iter().find(|s| s.compressor_active).map(|_| true))
        .unwrap_or(state.fridge_active_cycle);
    let compressor_changed = emf_compressor_active != state.fridge_active_cycle;
    if state.relay_click_timer <= 0.0 || compressor_changed {
        state.relay_click_timer = rng.random_range(28.0..=65.0);
        state.fridge_active_cycle = emf_compressor_active;
        if power_on
            && let Some(anchor) = state.cached_fridge_anchor
            && anchor.distance_zf(player_pos, 12.5) <= 14.0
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
            player_pos,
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
            player_pos,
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
            player_pos,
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
    room_topology: Res<RoomTopology>,
    audio_settings: Res<Persistent<AudioSettings>>,
    q_player: Query<&Position, With<MainPlayer>>,
    q_behavior: Query<(Entity, &Behavior, &Position)>,
    q_hum: Query<(&FridgeHumAudio, &SampleEffects)>,
    mut q_volume: Query<&mut VolumeNode>,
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
            WorldAudioPool,
        ));
        state.fridge_spawned = true;
    }

    let Ok(player_pos) = q_player.single() else {
        return;
    };
    let power_on = is_building_power_on(&state.cached_breakers, &q_behavior);
    let indoors = is_player_indoors(player_pos, &room_topology);
    let gain_scale = audio_settings.volume_ambient.as_f32() * audio_settings.volume_master.as_f32();

    for (hum, effects) in q_hum.iter() {
        let Ok(mut vol_node) = q_volume.get_effect_mut(effects) else {
            continue;
        };
        let target = if power_on && state.fridge_active_cycle && indoors {
            let dist = player_pos.distance_zf(&hum.anchor, 12.5);
            let atten = (1.0 - dist / FRIDGE_HUM_AUDIBLE_RADIUS).clamp(0.0, 1.0);
            FRIDGE_HUM_MAX_LINEAR * atten * atten * gain_scale
        } else {
            0.0
        };
        vol_node.volume = Volume::Linear(target);
    }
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
    app.init_resource::<MundaneHouseAudioState>()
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
