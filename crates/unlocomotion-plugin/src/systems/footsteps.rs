use bevy::prelude::*;
use rand::RngExt;
use unaudiospatial_core::components::{
    AudioCategory, AudioPlaybackSpeed, FlatAudio, SpatialAudioDelayedDespawn,
};
use unbehavior_core::behavior::{AcousticSurface, Behavior};
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use uninput_core::components::PlayerInput;
use unmission_core::types::SimulationState;
use unplayer_core::components::{Hiding, MainPlayer, PlayerSpectating};
use unreplicon_core::resources::LocalPlayerRole;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;

/// Calibrated to actual speed (`PLAYER_SPEED = 0.06`, `60 ticks/s`, `difficulty.player_speed() = 1.20..=1.30`):
/// - Walk (`4.32..=4.68 tiles/s`): `1.84..=1.99 steps/s` (~0.50–0.54s between crisp taps)
/// - Sprint (`9.94..=10.76 tiles/s`): `2.72..=2.95 steps/s` (~0.34–0.37s between crisp taps)
const WALK_STRIDE_UNITS: f32 = 2.35;
const SPRINT_STRIDE_UNITS: f32 = 3.65;
const TELEPORT_RESET_DIST: f32 = 2.0;
const IDLE_RESET_SECS: f32 = 0.25;
const FIRST_STEP_LEAD_FRAC: f32 = 0.35;
const MIN_STEP_MOVEMENT_DIST: f32 = 0.005;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FloorSurface {
    Wood,
    Stone,
    Carpet,
}

impl FloorSurface {
    pub(crate) fn from_acoustic_surface(surface: AcousticSurface) -> Option<Self> {
        match surface {
            AcousticSurface::Wood => Some(FloorSurface::Wood),
            AcousticSurface::Stone | AcousticSurface::Metal => Some(FloorSurface::Stone),
            AcousticSurface::Carpet => Some(FloorSurface::Carpet),
            AcousticSurface::Default => None,
        }
    }

    pub(crate) fn sound_paths(self) -> &'static [&'static str] {
        match self {
            FloorSurface::Wood => &[
                "third_party_cc0/sounds/footstep_wood_1.ogg",
                "third_party_cc0/sounds/footstep_wood_2.ogg",
                "third_party_cc0/sounds/footstep_wood_3.ogg",
                "third_party_cc0/sounds/footstep_wood_4.ogg",
            ],
            FloorSurface::Stone => &[
                "third_party_cc0/sounds/footstep_stone_1.ogg",
                "third_party_cc0/sounds/footstep_stone_2.ogg",
                "third_party_cc0/sounds/footstep_stone_3.ogg",
                "third_party_cc0/sounds/footstep_stone_4.ogg",
            ],
            FloorSurface::Carpet => &[
                "third_party_cc0/sounds/footstep_carpet_1.ogg",
                "third_party_cc0/sounds/footstep_carpet_2.ogg",
                "third_party_cc0/sounds/footstep_carpet_3.ogg",
                "third_party_cc0/sounds/footstep_carpet_4.ogg",
            ],
        }
    }

    #[cfg(test)]
    pub(crate) fn sound_path(self, index: usize) -> &'static str {
        let paths = self.sound_paths();
        paths[index % paths.len()]
    }
}

pub(crate) fn classify_floor_surface(label: &str) -> FloorSurface {
    let lower = label.to_lowercase();
    if lower.contains("carpet") || lower.contains("rug") || lower.contains("mat") {
        FloorSurface::Carpet
    } else if lower.contains("stone")
        || lower.contains("tile")
        || lower.contains("concrete")
        || lower.contains("brick")
        || lower.contains("marble")
        || lower.contains("slate")
        || lower.contains("pave")
        || lower.contains("gravel")
        || lower.contains("ceramic")
        || lower.contains("bath")
        || lower.contains("garage")
        || lower.contains("basement")
        || lower.contains("cellar")
        || lower.contains("kitchen")
        || lower.contains("porch")
        || lower.contains("patio")
        || lower.contains("garden")
        || lower.contains("driveway")
    {
        FloorSurface::Stone
    } else {
        FloorSurface::Wood
    }
}

#[derive(Resource, Debug)]
struct PlayerFootstepState {
    last_pos: Option<Position>,
    stride_accum: f32,
    idle_secs: f32,
    first_step_pending: bool,
    step_index: usize,
}

impl Default for PlayerFootstepState {
    fn default() -> Self {
        Self {
            last_pos: None,
            stride_accum: 0.0,
            idle_secs: IDLE_RESET_SECS + 0.1,
            first_step_pending: true,
            step_index: 0,
        }
    }
}

impl PlayerFootstepState {
    fn reset(&mut self) {
        *self = Self::default();
    }
}

fn reset_footstep_state(mut state: ResMut<PlayerFootstepState>) {
    state.reset();
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn emit_local_player_footsteps(
    mut commands: Commands,
    time: Res<Time>,
    mut state: ResMut<PlayerFootstepState>,
    room_topology: Option<Res<RoomTopology>>,
    q_player: Query<
        (
            &Position,
            &PlayerInput,
            Has<InTruck>,
            Has<PlayerSpectating>,
            Has<Hiding>,
        ),
        With<MainPlayer>,
    >,
    q_floors: Query<(&Behavior, &Position)>,
) {
    let Ok((pos, input, in_truck, spectating, hiding)) = q_player.single() else {
        state.reset();
        return;
    };
    if in_truck || spectating || hiding {
        state.reset();
        return;
    }

    let Some(prev) = state.last_pos else {
        state.last_pos = Some(*pos);
        return;
    };
    state.last_pos = Some(*pos);

    let dx = pos.x - prev.x;
    let dy = pos.y - prev.y;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist > TELEPORT_RESET_DIST {
        state.stride_accum = 0.0;
        state.idle_secs = IDLE_RESET_SECS + 0.1;
        state.first_step_pending = true;
        return;
    }

    if dist < MIN_STEP_MOVEMENT_DIST {
        state.idle_secs += time.delta_secs();
        if state.idle_secs > IDLE_RESET_SECS {
            state.stride_accum = 0.0;
            state.first_step_pending = true;
        }
        return;
    }

    state.idle_secs = 0.0;
    state.stride_accum += dist;
    let base_threshold = if input.run {
        SPRINT_STRIDE_UNITS
    } else {
        WALK_STRIDE_UNITS
    };
    let threshold = if state.first_step_pending {
        base_threshold * FIRST_STEP_LEAD_FRAC
    } else {
        base_threshold
    };

    if state.stride_accum >= threshold {
        if state.first_step_pending {
            state.stride_accum = (state.stride_accum - threshold).min(base_threshold * 0.2);
            state.first_step_pending = false;
        } else {
            state.stride_accum -= base_threshold;
        }

        let bpos = pos.to_board_position();
        // Prefer actual Floor tile sprite's AcousticSurface beneath the player;
        // fall back to room name only when Default.
        let floor_surface = q_floors
            .iter()
            .find(|(b, fpos)| b.p.is_floor && fpos.to_board_position() == bpos)
            .and_then(|(b, _)| FloorSurface::from_acoustic_surface(b.p.acoustic_surface));
        let surface = floor_surface
            .or_else(|| {
                room_topology
                    .as_deref()
                    .and_then(|rt| rt.room_tiles.get(&bpos))
                    .map(|name| classify_floor_surface(name))
            })
            .unwrap_or(FloorSurface::Stone);

        let paths = surface.sound_paths();
        state.step_index = (state.step_index + 1) % paths.len();
        let path = paths[state.step_index];

        let mut rng = rand::rng();
        let base_vol = if input.run { 0.36 } else { 0.22 };
        let volume = base_vol * rng.random_range(0.90..=1.10);
        let pitch = rng.random_range(0.96..=1.04);

        debug!(
            "FOOTSTEP: run={} surface={:?} path={} vol={:.3} pitch={:.3} pos=({:.2},{:.2})",
            input.run, surface, path, volume, pitch, pos.x, pos.y
        );

        // Local player footsteps play dry (no hall reverb smear) with subtle pitch/gain jitter.
        commands.spawn((
            FlatAudio {
                sound_file: path.to_string(),
                volume_multiplier: volume,
                category: AudioCategory::Effects,
            },
            AudioPlaybackSpeed(pitch),
            SpatialAudioDelayedDespawn::new(1.5),
        ));
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<PlayerFootstepState>()
        .add_systems(OnExit(UIContextState::InGame), reset_footstep_state)
        .add_systems(
            Update,
            emit_local_player_footsteps
                .run_if(in_state(UIContextState::InGame))
                .run_if(in_state(SimulationState::Ready))
                .run_if(resource_exists::<LocalPlayerRole>),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_floor_surface_matches_expected_materials() {
        assert_eq!(classify_floor_surface("Oak Wood"), FloorSurface::Wood);
        assert_eq!(classify_floor_surface("Master Bedroom"), FloorSurface::Wood);
        assert_eq!(classify_floor_surface("Blue Carpet"), FloorSurface::Carpet);
        assert_eq!(classify_floor_surface("Hallway Rug"), FloorSurface::Carpet);
        assert_eq!(classify_floor_surface("Bathroom"), FloorSurface::Stone);
        assert_eq!(classify_floor_surface("Kitchen Tile"), FloorSurface::Stone);
        assert_eq!(
            classify_floor_surface("Garage Concrete"),
            FloorSurface::Stone
        );
        assert_eq!(classify_floor_surface("Garden"), FloorSurface::Stone);
    }

    #[test]
    fn footstep_sound_paths_cycle_cleanly() {
        assert_eq!(
            FloorSurface::Wood.sound_path(0),
            "third_party_cc0/sounds/footstep_wood_1.ogg"
        );
        assert_eq!(
            FloorSurface::Wood.sound_path(3),
            "third_party_cc0/sounds/footstep_wood_4.ogg"
        );
        assert_eq!(
            FloorSurface::Wood.sound_path(4),
            "third_party_cc0/sounds/footstep_wood_1.ogg"
        );
        assert_eq!(
            FloorSurface::Stone.sound_path(2),
            "third_party_cc0/sounds/footstep_stone_3.ogg"
        );
        assert_eq!(
            FloorSurface::Carpet.sound_path(3),
            "third_party_cc0/sounds/footstep_carpet_4.ogg"
        );
    }

    #[test]
    fn calibrated_stride_targets_human_cadence() {
        for diff_mult in [1.20_f32, 1.30_f32] {
            let walk_speed = 0.06 * 60.0 * diff_mult;
            let walk_rate = walk_speed / WALK_STRIDE_UNITS;
            assert!(
                (1.8..=2.0).contains(&walk_rate),
                "diff={diff_mult} walk_rate={walk_rate}"
            );

            let sprint_speed = walk_speed * 2.3;
            let sprint_rate = sprint_speed / SPRINT_STRIDE_UNITS;
            assert!(
                (2.7..=3.0).contains(&sprint_rate),
                "diff={diff_mult} sprint_rate={sprint_rate}"
            );
        }
    }
}
