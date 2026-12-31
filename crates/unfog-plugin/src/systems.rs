use crate::metrics;
use crate::plugin::FogAssets;
use bevy::prelude::*;
use bevy::sprite::Anchor;
use bevy_persistent::Persistent;
use bevy_platform::collections::HashMap;
use ndarray::{Array3, s};
use rand::prelude::*;
use std::ops::Range;
use unbehavior_core::behavior::Behavior;
use unboard_core::components::chunk::{CHUNK_SIZE_X, CHUNK_SIZE_Y, CHUNK_SIZE_Z, CellIterator};
use unboard_core::components::physics::FluidEmitter;
use unboard_core::entity::GameSprite;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::roomdb::RoomTopology;
use unboard_core::resources::visibility_data::VisibilityData;
use unboard_core::resources::weather_exposure::TileWeatherExposure;
use unboard_core::utils::rebuild_collision_data;
use uncommon_app_core::random_seed;
use unfog_core::components::{MiasmaSource, MiasmaSprite};
use unfog_core::miasma::MiasmaGrid;
use unfog_core::resources::MiasmaConfig;
use unlight_core::components::LightSensitive;
use unlight_core::flashlight::ActiveFlashlights;
use unmetrics_core::metrics::SendMetric;
use unmission_core::events::{LevelReadyEvent, MapGeometryInitializedEvent};
use unmission_core::resources::HauntingClearedState;
use unnoise_core::perlin::PerlinNoise;
use unnoise_core::weather::WeatherState;
use unplayer_core::components::MainPlayer;
use unrender_std::components::sprite_layer::SpriteLayer;
use unsettings_core::video::VideoSettings;
use unsoundfield_core::resources::SoundGrid;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;
use unthermal_core::resources::ThermalGrid;

// FIXME: Copied from unmapload-core::assets::GRID_1X1_ANCHOR to remove upward T3 dependency.
// Fog sprite spawning via HydrationStage is being phased out; verify and remove when complete.
const MIASMA_SPRITE_ANCHOR: Vec2 = Vec2::new(0.0, -0.2045455); // calc(18, 31, 36, 44)

pub(crate) fn init_miasma_grid(
    mut commands: Commands,
    mut ev: MessageReader<MapGeometryInitializedEvent>,
) {
    for ev in ev.read() {
        commands.insert_resource(MiasmaGrid {
            pressure_field: Array3::from_elem(ev.map_size, 0.0),
            velocity_field: Array3::from_elem(ev.map_size, Vec2::ZERO),
            smoke_field: Array3::from_elem(ev.map_size, 0.0),
            room_modifiers: Default::default(),
        });
    }
}

pub(crate) fn reset_miasma_grid(mut commands: Commands) {
    commands.remove_resource::<MiasmaGrid>();
}

pub(crate) fn initialize_miasma(
    board_data: Res<BoardTopology>,
    mut bcf: ResMut<BoardCollisionField>,
    mut miasma: If<ResMut<MiasmaGrid>>,
    room_topology: Res<RoomTopology>,
    config: Res<MiasmaConfig>,
    mut level_ready: MessageReader<LevelReadyEvent>,
    qt: Query<(Entity, &Position, &Behavior)>,
) {
    // Only run on LevelLoadedEvent
    if level_ready.read().next().is_none() {
        return;
    }
    trace!("Miasma Init");
    rebuild_collision_data(&board_data, &mut bcf, &qt);

    miasma.room_modifiers.clear();

    let mut rng = random_seed::rng();
    let collision_field = bcf.0.clone();

    for (p, cfield) in collision_field.indexed_iter() {
        let board_position = BoardPosition::from_ndidx(p);
        let opt_room_id = room_topology.room_tiles.get(&board_position);

        // 1. Get or Insert Room Modifier:
        let mut modifier = if let Some(room_id) = opt_room_id {
            *miasma
                .room_modifiers
                .entry(room_id.clone()) // Try to get the modifier for this room_id.
                .or_insert_with(|| rng.random_range(0.4..=2.9)) // If not found, create one.
        } else {
            0.0
        };
        if !cfield.player_free {
            modifier = 0.0;
        }

        // 2. Set Initial Pressure:
        miasma.pressure_field[board_position.ndidx()] =
            config.initial_room_pressure * modifier * rng.random_range(0.9..=1.1);
    }
    trace!("Done: Miasma Init");
}

pub(crate) fn spawn_miasma(
    time: Res<Time>,
    miasma: If<Res<MiasmaGrid>>,
    q_vf: Query<&VisibilityData, With<MainPlayer>>,
    mut q_miasma: Query<(Entity, &mut MiasmaSprite)>,
    q_player: Query<&Position, With<MainPlayer>>,
    fog_assets: Res<FogAssets>,
    board_data: Res<BoardTopology>,
    bcf: Res<BoardCollisionField>,
    video_settings: Res<Persistent<VideoSettings>>,
    mut commands: Commands,
) {
    let measure = metrics::SPAWN_MIASMA.time_measure();

    let Ok(vf) = q_vf.single() else {
        return;
    };
    let is_very_low = video_settings.quality == unsettings_core::video::VideoQuality::VeryLow;
    let count_quality = video_settings.quality.to_quality_factor2();
    let area_quality = video_settings.quality.to_quality_factor1();
    const THRESHOLD: f32 = 0.000001;
    const DIST_FACTOR: f32 = 0.00001;
    let target_sprite_count: usize = if is_very_low { 1 } else { 3 };
    let mut rng = random_seed::rng();
    let dt = time.delta_secs();

    if board_data.map_size.0 == 0 {
        return;
    }
    // Find the active player's position
    let Ok(player_pos) = q_player.single() else {
        return;
    };
    let player_bpos = player_pos.to_board_position();

    if vf.visibility_field.dim() != bcf.0.dim() {
        // If the visibility field hasn't updated to the same size, skip processing.
        // This happens on map load and takes 1-2 frames to stabilize.
        return;
    }

    let mut count: HashMap<BoardPosition, usize> = HashMap::new();
    for (entity, mut miasma_sprite) in q_miasma.iter_mut() {
        if miasma_sprite.despawn {
            miasma_sprite.life -= dt * 2.0;
        }
        if miasma_sprite.life < -2.0 {
            miasma_sprite.life = -2.0;
            commands.entity(entity).despawn();
        }
        if miasma_sprite.despawn {
            continue;
        }
        let bpos = miasma_sprite.base_position.to_board_position();
        let Some(pressure) = miasma.pressure_field.get(bpos.ndidx()) else {
            miasma_sprite.despawn = true;
            continue;
        };
        miasma_sprite.life -= dt / 10.0;
        if miasma_sprite.life < 0.02 {
            miasma_sprite.despawn = true;
            continue;
        }
        let player_dst2 = player_pos.distance2(&miasma_sprite.base_position);

        let vis = vf.visibility_field[bpos.ndidx()] + DIST_FACTOR / player_dst2;
        let target_f = (f32::cbrt(*pressure) / 3.1 + 0.1).min(1.0) * target_sprite_count as f32;
        let target_count = (target_f * count_quality).ceil() as usize;

        let pos_count = count.entry(bpos).or_default();

        let max_per_cell = if is_very_low { 1 } else { target_count * 3 };
        if vis < THRESHOLD || *pos_count > max_per_cell {
            miasma_sprite.despawn = true;
        } else {
            *pos_count += 1;
        }
    }
    // Limit the number of cells to check to 15x15 around the player
    let max_radius = (15.0 * area_quality).max(4.0) as i64;
    let visibility_boost = (1.0 / count_quality).sqrt();
    if board_data.map_size.0 == 0 || board_data.map_size.1 == 0 || board_data.map_size.2 == 0 {
        return;
    }
    let max_x_bound = board_data.map_size.0 as i64 - 1;
    let max_y_bound = board_data.map_size.1 as i64 - 1;
    let max_z_bound = board_data.map_size.2 as i64 - 1;
    if player_bpos.x + max_radius < 0
        || player_bpos.x - max_radius > max_x_bound
        || player_bpos.y + max_radius < 0
        || player_bpos.y - max_radius > max_y_bound
    {
        return;
    }
    let min_x = (player_bpos.x - max_radius).clamp(0, max_x_bound) as usize;
    let max_x = (player_bpos.x + max_radius).clamp(0, max_x_bound) as usize;
    let min_y = (player_bpos.y - max_radius).clamp(0, max_y_bound) as usize;
    let max_y = (player_bpos.y + max_radius).clamp(0, max_y_bound) as usize;
    let z = player_bpos.z.clamp(0, max_z_bound) as usize;

    for (bp, vis) in vf
        .visibility_field
        .slice(s![min_x..=max_x, min_y..=max_y, z..=z])
        .indexed_iter()
    {
        let bp = (bp.0 + min_x, bp.1 + min_y, bp.2 + z);
        let collision = &bcf.0[bp];
        if !collision.player_free && !collision.see_through {
            continue; // Skip only full walls, allow half-walls for miasma sprites
        }
        let bpos = BoardPosition::from_ndidx(bp);
        let player_dst2 = player_pos.distance2(&bpos.to_position_center());
        let vis = vis + DIST_FACTOR / player_dst2;
        if vis < THRESHOLD * 2.0 {
            continue;
        }
        let target9_f = (miasma.pressure_field[bpos.ndidx()] / 1.1 + 0.1).min(1.0)
            * 9.0
            * target_sprite_count as f32;
        let target9_count = (target9_f * count_quality).ceil() as usize;

        let pos9_count = bpos
            .iter_xy_neighbors(1, board_data.map_size)
            .map(|bpos| count.get(&bpos).copied().unwrap_or_default())
            .sum::<usize>();

        let pos_count = count.entry(bpos.clone()).or_default();

        if pos9_count < target9_count {
            // Spawn miasma if too low
            let scale = rng.random_range(0.15..1.0_f32).sqrt() * 1.8;
            let mut pos = bpos
                .to_position_center()
                .with_visual_priority(0.00037 * rng.random_range(0.99..1.01));
            pos.x += rng.random_range(-0.5..0.5);
            pos.y += rng.random_range(-0.5..0.5);

            commands
                .spawn(Sprite {
                    image: fog_assets.miasma.clone(),
                    color: Color::linear_rgba(1.0, 1.0, 1.0, 0.0),
                    ..default()
                })
                .insert(Anchor(MIASMA_SPRITE_ANCHOR))
                .insert(MiasmaSprite {
                    base_position: pos,
                    radius: rng.random_range(0.15..0.45), // Small radius
                    angular_speed: rng.random_range(0.05..0.5), // Slow speed
                    phase: rng.random_range(0.0..std::f32::consts::TAU), // Random initial angle. TAU is 2*PI
                    noise_offset_x: rng.random_range(0.0..1000.0),       // Large, distinct offsets
                    noise_offset_y: rng.random_range(0.0..1000.0),
                    visibility: (rng.random_range(0.9..1.0_f32) / scale / 1.3)
                        .powi(2)
                        .clamp(0.3, 2.0)
                        * visibility_boost,
                    time_alive: 0.0,
                    despawn: false,
                    life: 1.0 + rng.random_range(0.0..0.5),
                    vel_speed: rng.random_range(0.2..1.0_f32).powi(2),
                    direction: miasma.velocity_field[bpos.ndidx()],
                    base_scale: scale,
                    agitation: 0.0,
                })
                .insert(Transform::from_scale(Vec3::new(scale, scale, 1.0)))
                .insert(LightSensitive {
                    exposure_factor: 0.5,
                    bias: 0.6,
                })
                .insert(pos)
                .insert(GameSprite)
                .insert(SpriteLayer(-0.0002 + rng.random_range(-0.0001..0.0004)));
            *pos_count += 1;
        }
    }
    measure.end_ms();
}

pub(crate) fn blend_velocity(prev: Vec2, target: Vec2, dt: f32, tau_secs: f32) -> Vec2 {
    let alpha = if tau_secs <= 0.0 {
        1.0
    } else {
        1.0 - (-dt.max(0.0) / tau_secs).exp()
    };
    prev.lerp(target, alpha)
}

pub(crate) fn compute_localized_agitation<'a>(
    pos: Position,
    bpos: &BoardPosition,
    sources: impl Iterator<Item = (&'a Position, &'a MiasmaSource)>,
    sound_grid: Option<&SoundGrid>,
    thermal_grid: Option<&ThermalGrid>,
) -> f32 {
    let mut source_agitation = 0.0_f32;
    for (source_pos, source) in sources {
        if (source_pos.z - pos.z).abs() >= 0.5 || source.agitation <= 0.001 {
            continue;
        }
        let radius = source.agitation_radius.max(1.0);
        let dx = pos.x - source_pos.x;
        let dy = pos.y - source_pos.y;
        let dist_sq = dx * dx + dy * dy;
        if dist_sq < radius * radius {
            let dist = dist_sq.sqrt();
            let falloff = 1.0 - dist / radius;
            source_agitation = source_agitation.max(source.agitation.clamp(0.0, 1.0) * falloff);
        }
    }

    if sound_grid.is_none() && thermal_grid.is_none() {
        return source_agitation.clamp(0.0, 1.0);
    }

    let sound_energy = sound_grid
        .and_then(|sg| sg.sound_field.get(bpos))
        .map(|vecs| vecs.iter().map(|v| v.length()).sum::<f32>())
        .unwrap_or(0.0);
    let sound_agitation = (sound_energy / 4.0).clamp(0.0, 0.35);

    let thermal_agitation = thermal_grid
        .and_then(|tg| {
            let idx = bpos.ndidx_checked(tg.temperature_field.dim())?;
            let temp = tg.temperature_field[idx];
            let cold_delta = (tg.ambient_temp - temp).max(0.0) / 15.0;
            let activity = tg.temperature_activity.get(idx).copied().unwrap_or(0.0);
            Some((cold_delta * 0.25 + activity * 0.15).clamp(0.0, 0.35))
        })
        .unwrap_or(0.0);

    (source_agitation + sound_agitation * 0.5 + thermal_agitation * 0.5).clamp(0.0, 1.0)
}

/// Pushes a miasma target velocity along `wind_vel` without ever accelerating
/// the component along the wind direction beyond `wind_vel.length()`.
pub(crate) fn apply_wind_to_miasma_target(base_vel: Vec2, wind_vel: Vec2) -> Vec2 {
    let wind_speed = wind_vel.length();
    if wind_speed <= 1e-5 {
        return base_vel;
    }
    let wind_dir = wind_vel / wind_speed;
    let along = base_vel.dot(wind_dir);
    let boost = (wind_speed - along).max(0.0);
    base_vel + wind_dir * boost
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn animate_miasma_sprites(
    time: Res<Time>,
    board_data: Res<BoardTopology>,
    bcf: Res<BoardCollisionField>,
    miasma: If<Res<MiasmaGrid>>,
    noise_table: Res<PerlinNoise>,
    q_player: Query<&Position, (With<MainPlayer>, Without<MiasmaSprite>)>,
    q_sources: Query<(&Position, &MiasmaSource), Without<MiasmaSprite>>,
    sound_grid: Option<Res<SoundGrid>>,
    thermal_grid: Option<Res<ThermalGrid>>,
    weather: Option<Res<WeatherState>>,
    exposure: Option<Res<TileWeatherExposure>>,
    mut query: Query<(
        &mut Position,
        &mut MiasmaSprite,
        &mut Transform,
        Option<&Visibility>,
        Option<&Sprite>,
    )>,
    video_settings: Res<Persistent<VideoSettings>>,
) {
    let measure = metrics::ANIMATE_MIASMA.time_measure();

    let dt = time.delta_secs();
    let elapsed = time.elapsed_secs();
    let wind_vel = weather
        .as_deref()
        .map(|w| {
            let wind_speed = (1.8 * w.wind_base.clamp(0.0, 1.0)
                + 2.6 * w.live_gust_surge.clamp(0.0, 1.0))
            .clamp(0.0, 4.4);
            w.wind_dir() * wind_speed
        })
        .unwrap_or(Vec2::ZERO);
    let agitation_alpha = if dt > 0.0 {
        1.0 - (-dt / 0.1).exp()
    } else {
        0.0
    };
    let player_floor_z: Option<f32> = q_player.single().ok().map(|p| p.z);
    let active_sources: Vec<(Position, MiasmaSource)> = q_sources
        .iter()
        .filter(|(_, src)| src.agitation > 0.001)
        .map(|(pos, src)| (*pos, *src))
        .collect();
    let no_agitation_inputs =
        active_sources.is_empty() && sound_grid.is_none() && thermal_grid.is_none();
    let quality_factor = video_settings.quality.to_quality_factor2();
    const MOVEMENT_FACTOR: f32 = 1.01;
    let is_miasma_passable = |pos: Position| -> bool {
        pos.to_board_position()
            .ndidx_checked(board_data.map_size)
            .and_then(|idx| bcf.0.get(idx))
            .map(|collision| collision.player_free || collision.see_through)
            .unwrap_or(false)
    };
    for (mut pos, mut miasma_sprite, mut transform, vis, sprite) in query.iter_mut() {
        miasma_sprite.time_alive += dt;
        // 1. Circular Motion:
        let angle = miasma_sprite.angular_speed * miasma_sprite.time_alive + miasma_sprite.phase;
        let circular_x = miasma_sprite.radius * angle.cos();
        let circular_y = miasma_sprite.radius * angle.sin();

        // 2. Perlin Noise Offset using precomputed values:
        let noise_x = noise_table.get(
            miasma_sprite.noise_offset_x + miasma_sprite.time_alive * 0.2,
            miasma_sprite.noise_offset_y,
        );
        let noise_y = noise_table.get(
            miasma_sprite.noise_offset_x,
            miasma_sprite.noise_offset_y + miasma_sprite.time_alive * 0.2,
        );

        // 3. Combine and Update Position:
        pos.x = miasma_sprite.base_position.x + (circular_x + noise_x * 0.6) * MOVEMENT_FACTOR; // Scale noise influence
        pos.y = miasma_sprite.base_position.y + (circular_y + noise_y * 0.6) * MOVEMENT_FACTOR;

        // We do *not* modify pos.z or pos.visual_priority here.  The Z position is set
        // during initialization and should remain constant.
        let bpos = pos.to_board_position();
        let skip_agitation = vis == Some(&Visibility::Hidden)
            || sprite.is_some_and(|s| s.color.alpha() <= 0.001)
            || player_floor_z.is_some_and(|pz| (pos.z - pz).abs() >= 0.5);

        let target_agitation = if skip_agitation || no_agitation_inputs {
            0.0
        } else {
            compute_localized_agitation(
                *pos,
                &bpos,
                active_sources.iter().map(|(p, s)| (p, s)),
                sound_grid.as_deref(),
                thermal_grid.as_deref(),
            )
        };

        if skip_agitation || (target_agitation < 0.005 && miasma_sprite.agitation < 0.005) {
            miasma_sprite.agitation = 0.0;
            if (transform.scale.x - miasma_sprite.base_scale).abs() > 1e-4 {
                transform.scale =
                    Vec3::new(miasma_sprite.base_scale, miasma_sprite.base_scale, 1.0);
            }
        } else {
            miasma_sprite.agitation +=
                (target_agitation - miasma_sprite.agitation) * agitation_alpha;

            let shiver_x = noise_table.get(
                miasma_sprite.noise_offset_x + miasma_sprite.time_alive * 14.0,
                miasma_sprite.noise_offset_y + 13.7,
            ) * 0.09
                * miasma_sprite.agitation;
            let shiver_y = noise_table.get(
                miasma_sprite.noise_offset_x + 29.3,
                miasma_sprite.noise_offset_y + miasma_sprite.time_alive * 14.0,
            ) * 0.09
                * miasma_sprite.agitation;
            pos.x += shiver_x;
            pos.y += shiver_y;

            let scale = miasma_sprite.base_scale
                * (1.0
                    + 0.05 * miasma_sprite.agitation * (elapsed * 9.0 + miasma_sprite.phase).sin());
            transform.scale = Vec3::new(scale, scale, 1.0);
        }
        let vel = if quality_factor > 0.4 {
            let mut total_vel = Vec2::ZERO;
            let mut total_w = 0.0001;
            for bpos in bpos.iter_xy_neighbors(1, board_data.map_size) {
                // Defensive check: iter_xy_neighbors should not return out-of-bounds coordinates
                // FIXME: This needs to be optimized away! - we must not need bounds checking!
                let ndidx = bpos.ndidx();
                if ndidx.0 >= board_data.map_size.0
                    || ndidx.1 >= board_data.map_size.1
                    || ndidx.2 >= board_data.map_size.2
                {
                    warn!("Iterator returned out-of-bounds position: {:?}", bpos);
                    continue;
                }
                let collision = &bcf.0[ndidx];
                if !collision.player_free && !collision.see_through {
                    continue;
                }
                let w = (bpos.to_position().distance2(&pos) + 0.1).recip();
                let vel = miasma.velocity_field[bpos.ndidx()];
                total_vel += vel * w;
                total_w += w;
            }
            total_vel / total_w
        } else {
            miasma
                .velocity_field
                .get(bpos.ndidx())
                .copied()
                .unwrap_or_default()
        };
        let target_vel = if wind_vel.length_squared() > 1e-6
            && exposure
                .as_deref()
                .is_some_and(|e| e.is_open_sky(bpos.x as i32, bpos.y as i32, bpos.z as i32))
        {
            apply_wind_to_miasma_target(vel, wind_vel)
        } else {
            vel
        };
        miasma_sprite.direction = blend_velocity(miasma_sprite.direction, target_vel, dt, 0.15);

        let vel = miasma_sprite.direction;

        let vel_len = (vel.length() + 0.00001) * 5.0;
        let vel = vel * (vel_len.sqrt() / vel_len);
        const SPEED: f32 = 3.5;
        let prev_base_position = miasma_sprite.base_position;
        let step_x = vel.x * dt * SPEED * miasma_sprite.vel_speed;
        let step_y = vel.y * dt * SPEED * miasma_sprite.vel_speed;
        let candidate_xy = Position {
            x: prev_base_position.x + step_x,
            y: prev_base_position.y + step_y,
            ..prev_base_position
        };
        if is_miasma_passable(candidate_xy) {
            miasma_sprite.base_position = candidate_xy;
        } else {
            let candidate_x = Position {
                x: prev_base_position.x + step_x,
                ..prev_base_position
            };
            let candidate_y = Position {
                y: prev_base_position.y + step_y,
                ..prev_base_position
            };
            if is_miasma_passable(candidate_x) {
                miasma_sprite.base_position = candidate_x;
            } else if is_miasma_passable(candidate_y) {
                miasma_sprite.base_position = candidate_y;
            } else {
                miasma_sprite.base_position = prev_base_position;
            }
            miasma_sprite.direction *= 0.3;
        }
    }
    measure.end_ms();
}

const MAX_CELL_PRESSURE: f32 = 15_000.0;

type ChunkRange = (Range<usize>, Range<usize>, Range<usize>);

fn chunk_range_from_coords(
    cx: usize,
    cy: usize,
    cz: usize,
    map_size: (usize, usize, usize),
) -> ChunkRange {
    let start_x = cx * CHUNK_SIZE_X;
    let end_x = (start_x + CHUNK_SIZE_X).min(map_size.0);
    let start_y = cy * CHUNK_SIZE_Y;
    let end_y = (start_y + CHUNK_SIZE_Y).min(map_size.1);
    let start_z = cz * CHUNK_SIZE_Z;
    let end_z = (start_z + CHUNK_SIZE_Z).min(map_size.2);

    (start_x..end_x, start_y..end_y, start_z..end_z)
}

pub(crate) fn select_miasma_chunks<R: Rng + ?Sized>(
    map_size: (usize, usize, usize),
    player_bpos: &BoardPosition,
    sources: &[(Position, MiasmaSource)],
    quality_factor: f32,
    rng: &mut R,
) -> Vec<ChunkRange> {
    if map_size.0 == 0 || map_size.1 == 0 || map_size.2 == 0 {
        return Vec::new();
    }

    let max_cx = map_size.0.div_ceil(CHUNK_SIZE_X);
    let max_cy = map_size.1.div_ceil(CHUNK_SIZE_Y);
    let max_cz = map_size.2.div_ceil(CHUNK_SIZE_Z);

    let mut coords: Vec<(usize, usize, usize)> = Vec::new();
    let mut push_unique = |cx: usize, cy: usize, cz: usize| {
        let coord = (cx, cy, cz);
        if !coords.contains(&coord) {
            coords.push(coord);
        }
    };

    // Always cover the 3x3 chunk neighborhood around the player on the player's floor.
    let pcx = (player_bpos.x.clamp(0, map_size.0 as i64 - 1) as usize) / CHUNK_SIZE_X;
    let pcy = (player_bpos.y.clamp(0, map_size.1 as i64 - 1) as usize) / CHUNK_SIZE_Y;
    let pcz = (player_bpos.z.clamp(0, map_size.2 as i64 - 1) as usize) / CHUNK_SIZE_Z;

    for dy in -1_isize..=1 {
        for dx in -1_isize..=1 {
            let cx = pcx as isize + dx;
            let cy = pcy as isize + dy;
            if cx >= 0 && (cx as usize) < max_cx && cy >= 0 && (cy as usize) < max_cy {
                push_unique(cx as usize, cy as usize, pcz);
            }
        }
    }

    // Always include active MiasmaSource chunks so off-screen/multi-floor sources diffuse.
    for (s_pos, source) in sources {
        let is_active = source.emission_rate > 0.0
            || source.repel_strength.abs() > 0.0
            || source.directional_push.length_squared() > 0.0
            || source.attract_strength.abs() > 0.0;
        if !is_active {
            continue;
        }
        let s_bpos = s_pos.to_board_position();
        if s_bpos.is_valid(map_size) {
            push_unique(
                (s_bpos.x as usize) / CHUNK_SIZE_X,
                (s_bpos.y as usize) / CHUNK_SIZE_Y,
                (s_bpos.z as usize) / CHUNK_SIZE_Z,
            );
        }
    }

    // Add 2..=4 uniformly random background chunks (scaled by quality_factor) for distant settling.
    let total_chunks = max_cx * max_cy * max_cz;
    let bg_target = ((2.0 + 2.0 * quality_factor.clamp(0.0, 1.0)).round() as usize).clamp(2, 4);
    let mut added = 0;
    let mut attempts = 0;
    while added < bg_target && coords.len() < total_chunks && attempts < bg_target * 6 {
        attempts += 1;
        let cx = rng.random_range(0..max_cx);
        let cy = rng.random_range(0..max_cy);
        let cz = rng.random_range(0..max_cz);
        let coord = (cx, cy, cz);
        if !coords.contains(&coord) {
            coords.push(coord);
            added += 1;
        }
    }

    coords
        .into_iter()
        .map(|(cx, cy, cz)| chunk_range_from_coords(cx, cy, cz, map_size))
        .collect()
}

fn emit_source_pressure(
    pressure_field: &mut Array3<f32>,
    s_pos: &Position,
    emission_rate: f32,
    dt: f32,
) {
    let s_bpos = s_pos.to_board_position();
    if let Some(idx) = s_bpos.ndidx_checked(pressure_field.dim())
        && let Some(pressure) = pressure_field.get_mut(idx)
    {
        *pressure = (*pressure + emission_rate * dt).clamp(0.0, MAX_CELL_PRESSURE);
    }
}

fn source_velocity_force(cell_pos: Position, source_pos: Position, source: &MiasmaSource) -> Vec2 {
    if (cell_pos.z.round() - source_pos.z.round()).abs() >= 0.5 {
        return Vec2::ZERO;
    }

    let mut force = Vec2::ZERO;
    let dist = cell_pos.distance(&source_pos);

    // 2. Push away (~5 tiles)
    if source.repel_radius > 0.0 && dist < source.repel_radius {
        let push_dir = (cell_pos.to_vec3() - source_pos.to_vec3())
            .truncate()
            .normalize_or_zero();
        force += push_dir * (1.0 - dist / source.repel_radius) * source.repel_strength;
    }

    // 3. Movement/Warp push
    if source.directional_radius > 0.0 && dist < source.directional_radius {
        force += source.directional_push * (1.0 - dist / source.directional_radius);
    }

    // 4. Attraction (>15 tiles), bounded and attenuated by distance
    if source.attract_strength != 0.0 && dist > source.attract_min_radius && dist > 0.0 {
        let pull_dir = (source_pos.to_vec3() - cell_pos.to_vec3())
            .truncate()
            .normalize_or_zero();
        let atten = (source.attract_min_radius / dist).clamp(0.15, 1.0);
        force += pull_dir * source.attract_strength * atten;
    }

    force
}

pub(crate) fn apply_exhale_pressure_decay(pressure: &mut Array3<f32>, dt: f32) {
    let factor = (-dt.max(0.0) * 1.1).exp();
    pressure.mapv_inplace(|v| v * factor);
}

pub(crate) fn apply_exhale_radial_surge(
    velocity: &mut Array3<Vec2>,
    origins: &[[f32; 3]],
    elapsed: f32,
    dt: f32,
) {
    if elapsed >= 2.0 || elapsed < 0.0 || dt <= 0.0 {
        return;
    }

    let dim = velocity.dim();
    if dim.0 == 0 || dim.1 == 0 || dim.2 == 0 {
        return;
    }

    let fallback = [[dim.0 as f32 * 0.5, dim.1 as f32 * 0.5, 0.0]];
    let effective_origins = if origins.is_empty() {
        &fallback[..]
    } else {
        origins
    };

    const MAX_RADIUS: f32 = 22.0;
    const MAX_SURGE_SPEED: f32 = 4.5;
    let push_mag = (1.0 - elapsed / 2.0).max(0.0) * 8.0 * dt;

    for origin in effective_origins {
        let oz = origin[2].round() as i64;
        if oz < 0 || oz >= dim.2 as i64 {
            continue;
        }
        let z = oz as usize;
        let min_x = (origin[0].floor() as isize - MAX_RADIUS as isize).max(0) as usize;
        let max_x = ((origin[0].ceil() as isize + MAX_RADIUS as isize) as usize).min(dim.0 - 1);
        let min_y = (origin[1].floor() as isize - MAX_RADIUS as isize).max(0) as usize;
        let max_y = ((origin[1].ceil() as isize + MAX_RADIUS as isize) as usize).min(dim.1 - 1);

        for x in min_x..=max_x {
            for y in min_y..=max_y {
                let dx = x as f32 - origin[0];
                let dy = y as f32 - origin[1];
                let dist_sq = dx * dx + dy * dy;
                if dist_sq <= 1e-4 || dist_sq >= MAX_RADIUS * MAX_RADIUS {
                    continue;
                }
                let dist = dist_sq.sqrt();
                let dir = Vec2::new(dx, dy) / dist;
                let falloff = (1.0 - dist / MAX_RADIUS).clamp(0.0, 1.0);
                let vel = &mut velocity[(x, y, z)];
                *vel = (*vel + dir * push_mag * falloff).clamp_length_max(MAX_SURGE_SPEED);
            }
        }
    }
}

pub(crate) fn update_miasma(
    board_data: Res<BoardTopology>,
    bcf: If<Res<BoardCollisionField>>,
    mut miasma: If<ResMut<MiasmaGrid>>,
    miasma_config: Res<MiasmaConfig>,
    time: Res<Time>,
    room_topology: Res<RoomTopology>,
    q_player: Query<&Position, With<MainPlayer>>,
    q_sources: Query<(&Position, &MiasmaSource)>,
    fluid_emitter_query: Query<&FluidEmitter>,
    mut room_present: Local<Array3<bool>>,
    mut ev_level_ready: MessageReader<unmission_core::events::LevelReadyEvent>,
    mut ev_geom_init: MessageReader<unmission_core::events::MapGeometryInitializedEvent>,
    video_settings: Res<Persistent<VideoSettings>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
) {
    let measure = metrics::UPDATE_MIASMA.time_measure();

    let mut rng = random_seed::rng();
    let quality_factor = video_settings.quality.to_quality_factor2();

    let dt = time.delta_secs();
    let emitters_remain = !fluid_emitter_query.is_empty();
    let diffusion_rate = if emitters_remain {
        miasma_config.diffusion_rate
    } else {
        miasma_config.diffusion_rate * 20.0
    };
    const EXCHANGE_VEL_SCALE: f32 = 2.0;
    let mut pressure_changes = Array3::from_elem(board_data.map_size, 0.0);
    let mut velocity_changes = Array3::from_elem(board_data.map_size, Vec2::ZERO);

    let level_reloaded = !ev_level_ready.is_empty() || !ev_geom_init.is_empty();
    for _ in ev_level_ready.read() {}
    for _ in ev_geom_init.read() {}

    if room_present.dim() != board_data.map_size || level_reloaded {
        *room_present = Array3::from_elem(board_data.map_size, false);
        for bpos in room_topology.room_tiles.keys() {
            if let Some(p) = bpos.ndidx_checked(board_data.map_size) {
                room_present[p] = true;
            }
        }
    }

    // Find the active player's position
    let Ok(player_pos) = q_player.single() else {
        return;
    };

    let sources: Vec<(Position, MiasmaSource)> =
        q_sources.iter().map(|(pos, src)| (*pos, *src)).collect();

    // --- Miasma Sources: Emission ---
    let is_exhale = haunting_cleared.as_deref().is_some_and(|h| h.cleared);
    if is_exhale {
        apply_exhale_pressure_decay(&mut miasma.pressure_field, dt);
    } else {
        for (s_pos, source) in &sources {
            emit_source_pressure(&mut miasma.pressure_field, s_pos, source.emission_rate, dt);
        }
    }
    let player_bpos = player_pos.to_board_position();

    let chunks = select_miasma_chunks(
        board_data.map_size,
        &player_bpos,
        &sources,
        quality_factor,
        &mut rng,
    );

    for chunk in &chunks {
        // Iterate through all cells in the pressure field within the chunk.
        for p in CellIterator::new(chunk) {
            // Check for walls and closed doors (collision)
            // Allow miasma to spread through half-walls (like repellent particles)
            let collision = &bcf.0.0[p];
            if !collision.player_free && !collision.see_through {
                continue; // Skip full walls that block both movement and sight
            }
            let p1 = miasma.pressure_field[p];
            let bpos = BoardPosition::from_ndidx(p);
            let is_room = room_present[p];
            // let player_presence =
            //     (256 / (1 + bpos.distance_taxicab(&player_bpos).clamp(0, 64))).clamp(0, 255) as u8;
            // arr_j += 1;
            // arr_j %= arr.len();
            // if arr[arr_j] > player_presence {
            //     continue;
            // }

            // Process each neighbor (up, down, left, right):
            let mut neighbors = vec![bpos.top(), bpos.bottom(), bpos.left(), bpos.right()];

            // Add stair connections for very strong miasma transmission
            let cp = &bcf.0.0[p];
            if cp.stair_offset != 0 {
                let stair_target_z = bpos.z + cp.stair_offset as i64;
                if stair_target_z >= 0 && stair_target_z < board_data.map_size.2 as i64 {
                    let stair_neighbor = BoardPosition {
                        x: bpos.x,
                        y: bpos.y,
                        z: stair_target_z,
                    };
                    // Add stair neighbor - we'll handle the extra strength in the exchange calculation
                    neighbors.push(stair_neighbor);
                }
            }

            let neighbors = neighbors
                .into_iter()
                .filter(|nb_pos| {
                    let n_idx = nb_pos.ndidx();
                    bcf.0
                        .0
                        .get(n_idx)
                        .map(|collision| {
                            // Allow miasma to spread through half-walls (like repellent particles)
                            collision.player_free || collision.see_through
                        })
                        .unwrap_or(true)
                })
                .collect::<Vec<_>>();
            let nb_len = neighbors.len() as f32 + 0.01;
            let mut total_v = Vec2::ZERO;
            for neighbor_pos in neighbors {
                if bcf.0.0.get(neighbor_pos.ndidx()).is_none() {
                    continue;
                }
                let np = neighbor_pos.ndidx();
                // Get the neighbor's pressure (treat out-of-bounds as 0.0)
                let mut p2 = miasma.pressure_field.get(np).copied().unwrap_or(0.0);
                let mut v2 = miasma.velocity_field.get(np).copied().unwrap_or(Vec2::ZERO);
                let is_room_nb = room_present[np];
                if !is_room_nb {
                    // Consider outside to be zero pressure and velocity.
                    p2 = 0.0;
                    v2 = Vec2::ZERO;
                }

                total_v += v2;
                // Calculate pressure difference and exchange amount.
                let delta_pressure = p1 - p2;
                let max_exchange_outwards = p1.max(-p2) / 4.0; // Max positive exchange
                let max_exchange_inwards = (-p2).min(p1) / 4.0; // Max negative exchange

                let mut exchange = delta_pressure * diffusion_rate * dt / nb_len;

                // Check if this is a stair connection for super strong miasma flow
                let is_stair_connection = neighbor_pos.z != bpos.z;
                if is_stair_connection {
                    // Miasma flows extremely strongly through stairs - like air
                    // Use 100x stronger diffusion for stairs (increased from 50x)
                    exchange = delta_pressure * diffusion_rate * dt * 100.0 / nb_len;
                } else if !is_room {
                    // Diffuse slower outside of rooms (only for non-stair connections)
                    exchange /= 10.0;
                }

                // --- Biased Diffusion ---
                let velocity = *miasma.velocity_field.get(p).unwrap_or(&Vec2::ZERO);
                // Skip velocity adjustments for stair connections since they're vertical
                if !is_stair_connection {
                    // Adjust exchange based on velocity components
                    if neighbor_pos == bpos.top() {
                        exchange -= velocity.y * EXCHANGE_VEL_SCALE;
                    } else if neighbor_pos == bpos.bottom() {
                        exchange += velocity.y * EXCHANGE_VEL_SCALE;
                    } else if neighbor_pos == bpos.left() {
                        exchange -= velocity.x * EXCHANGE_VEL_SCALE;
                    } else if neighbor_pos == bpos.right() {
                        exchange += velocity.x * EXCHANGE_VEL_SCALE;
                    }
                }

                exchange = exchange.clamp(max_exchange_inwards, max_exchange_outwards);

                pressure_changes[p] -= exchange;
                pressure_changes[np] += exchange;
            }
            velocity_changes[p] = total_v / nb_len;
        }
    }

    // Average velocities over space
    for chunk in &chunks {
        // Iterate through all cells in the pressure field within the chunk.
        for p in CellIterator::new(chunk) {
            let vel = velocity_changes[p];
            let Some(entry) = miasma.velocity_field.get_mut(p) else {
                continue;
            };
            let f = 0.0001;
            *entry = *entry * (1.0 - f) + vel * f;

            // let is_room = room_present[p] && bcf.0[p].player_free;
            // if !is_room {
            //     // Slow particles that aren't in a room.
            //     *entry /= 1.00001;
            // }
        }
    }
    for chunk in &chunks {
        // Iterate through all cells in the pressure field within the chunk.
        for p in CellIterator::new(chunk) {
            let delta = pressure_changes[p];
            let collision = &bcf.0.0[p];
            let is_room = room_present[p] && (collision.player_free || collision.see_through);

            let Some(entry) = miasma.pressure_field.get_mut(p) else {
                continue;
            };
            *entry += delta;
            if emitters_remain && !is_exhale && is_room {
                // Gentle passive indoor dissipation (~17s half-life) prevents indefinite buildup.
                *entry *= (-0.04 * dt.max(0.0)).exp();
            }
            if !is_room {
                // Evaporate miasma fast when outside.
                *entry /= 1.00001;
            }
            if !emitters_remain {
                // Once every ghost is expelled, evaporate the miasma.
                *entry /= 1.001;
            }
            *entry = entry.clamp(0.0, MAX_CELL_PRESSURE);
        }
    }

    // --- 2. Velocity Calculation and Inertia ---
    let mut new_velocities = miasma.velocity_field.clone();
    for chunk in &chunks {
        for p in CellIterator::new(chunk) {
            let p_center = miasma.pressure_field[p];
            let bpos = BoardPosition::from_ndidx(p);
            let is_room = room_present[p];
            if !is_room {
                // Don't compute velocity outside of rooms.
                // Slow particles that aren't in a room.
                new_velocities[p] /= 1.00001;
                continue;
            }
            // let player_presence = (256
            //     / (1 + (bpos.distance_taxicab(&player_bpos) / 8).clamp(0, 64)))
            // .clamp(0, 255) as u8;
            // arr_j += 1;
            // arr_j %= arr.len();
            // if arr[arr_j] > player_presence {
            //     continue;
            // }

            let get_pressure = |pos: &BoardPosition| -> f32 {
                let Some(gp) = pos.ndidx_checked(room_present.dim()) else {
                    return 0.0;
                };
                let is_room = room_present[gp];
                if !is_room {
                    // Consider outside to be zero pressure always.
                    return 0.0;
                }
                let Some(collision) = bcf.0.0.get(gp) else {
                    return 0.0;
                };
                if collision.player_free || collision.see_through {
                    // Allow pressure reading from half-walls (like repellent particles)
                    miasma.pressure_field.get(gp).copied().unwrap_or(p_center)
                } else {
                    p_center
                }
            };

            let p_left = get_pressure(&bpos.left());
            let p_right = get_pressure(&bpos.right());
            let p_top = get_pressure(&bpos.top());
            let p_bottom = get_pressure(&bpos.bottom());

            let calculated_velocity = Vec2::new(
                (p_left - p_right) * miasma_config.velocity_scale,
                (p_top - p_bottom) * miasma_config.velocity_scale,
            );
            let calc_vel_len = calculated_velocity.length() + 0.000001;
            let adjusted_vel = f32::cbrt(calc_vel_len).min(1.0);
            let calculated_velocity = calculated_velocity * (adjusted_vel / calc_vel_len); // .min(calculated_velocity);

            let mut source_force = Vec2::ZERO;
            let pos_v = bpos.to_position_center();
            for (s_pos, source) in q_sources.iter() {
                source_force += source_velocity_force(pos_v, *s_pos, source);
            }

            // --- Stair Velocity Sink ---
            // Miasma is pulled through stairs based on floor-to-floor pressure difference.
            // Uses cube root curve to scale smoothly without overboard speeds.
            let mut stair_sink = Vec2::ZERO;
            let cp = &bcf.0.0[p];
            if cp.stair_offset != 0 {
                let stair_target_z = bpos.z + cp.stair_offset as i64;
                if stair_target_z >= 0 && stair_target_z < board_data.map_size.2 as i64 {
                    let stair_pos = BoardPosition {
                        x: bpos.x,
                        y: bpos.y,
                        z: stair_target_z,
                    };
                    let stair_idx = stair_pos.ndidx();

                    if let Some(stair_pressure) = miasma.pressure_field.get(stair_idx) {
                        let pressure_delta = p_center - stair_pressure;

                        // Cube root curve: fast ramp initially, then smooths out
                        let sink_magnitude = f32::cbrt(pressure_delta.abs()) * 0.3;

                        // Direction: toward lower pressure (positive delta means go down, negative means go up)
                        let sink_direction = if pressure_delta > 0.0 { -1.0 } else { 1.0 };

                        stair_sink = Vec2::new(0.0, sink_direction * sink_magnitude);
                    }
                }
            }

            let previous_velocity = miasma.velocity_field[p];

            let source_len = source_force.length();
            let calibrated_source = if source_len > 1.0 {
                source_force * ((1.0 + (source_len - 1.0).cbrt() * 0.4) / source_len)
            } else {
                source_force
            };
            let target_velocity =
                (calculated_velocity + calibrated_source + stair_sink).clamp_length_max(2.0);
            const VELOCITY_TAU_SECS: f32 = 1.5;
            let mut new_velocity =
                blend_velocity(previous_velocity, target_velocity, dt, VELOCITY_TAU_SECS)
                    .clamp_length_max(2.0);

            // Take walls into account.
            const WALL_REPEL_SPEED: f32 = 0.00;
            if new_velocity.x > -WALL_REPEL_SPEED
                && !bcf
                    .0
                    .0
                    .get(bpos.right().ndidx())
                    .map(|c| c.player_free)
                    .unwrap_or(true)
            {
                new_velocity.x = -WALL_REPEL_SPEED;
            }
            if new_velocity.x < WALL_REPEL_SPEED
                && !bcf
                    .0
                    .0
                    .get(bpos.left().ndidx())
                    .map(|c| c.player_free)
                    .unwrap_or(true)
            {
                new_velocity.x = WALL_REPEL_SPEED;
            }
            if new_velocity.y < WALL_REPEL_SPEED
                && !bcf
                    .0
                    .0
                    .get(bpos.top().ndidx())
                    .map(|c| c.player_free)
                    .unwrap_or(true)
            {
                new_velocity.y = WALL_REPEL_SPEED;
            }
            if new_velocity.y > -WALL_REPEL_SPEED
                && !bcf
                    .0
                    .0
                    .get(bpos.bottom().ndidx())
                    .map(|c| c.player_free)
                    .unwrap_or(true)
            {
                new_velocity.y = -WALL_REPEL_SPEED;
            }
            new_velocities[p] = new_velocity; // Store calculated velocity
        }
    }

    // --- 3. Apply New Velocities ---
    miasma.velocity_field = new_velocities;

    if let Some(cleared) = haunting_cleared.as_deref().filter(|h| h.cleared) {
        let dim = miasma.velocity_field.dim();
        let fallback = [[dim.0 as f32 * 0.5, dim.1 as f32 * 0.5, player_bpos.z as f32]];
        let origins = if cleared.exhale_origins.is_empty() {
            &fallback[..]
        } else {
            cleared.exhale_origins.as_slice()
        };
        apply_exhale_radial_surge(
            &mut miasma.velocity_field,
            origins,
            cleared.exhale_elapsed_secs,
            dt,
        );
    }

    measure.end_ms();
}

/// Diffuses smoke field to random neighbors and applies decay (~30 second lifetime).
/// Smoke suppresses miasma pressure and spreads via cheap diffusion.
pub(crate) fn diffuse_smoke_field(
    bcf: If<Res<BoardCollisionField>>,
    mut miasma: If<ResMut<MiasmaGrid>>,
    time: Res<Time>,
) {
    let mut rng = random_seed::rng();

    const SMOKE_LINEAR_DECAY: f32 = 1.0 / 1900.0;

    let dt = time.delta_secs();
    let mut new_smoke_field = miasma.smoke_field.clone();

    // Apply linear decay to all smoke
    for smoke_val in new_smoke_field.iter_mut() {
        *smoke_val = (*smoke_val - SMOKE_LINEAR_DECAY * dt).max(0.0);
    }

    // Diffuse smoke to random neighbors (cheap diffusion)
    for (ndidx, current_smoke) in miasma.smoke_field.indexed_iter() {
        if *current_smoke < 0.0001 {
            continue;
        }

        let bpos = BoardPosition::from_ndidx(ndidx);
        let collision = bcf.0.0.get(ndidx);

        // Skip if this is a wall
        if let Some(c) = collision {
            if !c.player_free && !c.see_through {
                continue;
            }
        } else {
            continue;
        }

        // Pick 1 random neighbor
        let neighbors = vec![bpos.left(), bpos.right(), bpos.top(), bpos.bottom()];
        let valid_neighbors: Vec<_> = neighbors
            .into_iter()
            .filter(|nb| {
                let nb_idx = nb.ndidx();
                if let Some(c) = bcf.0.0.get(nb_idx) {
                    c.player_free || c.see_through
                } else {
                    false
                }
            })
            .collect();

        if !valid_neighbors.is_empty() {
            let neighbor = &valid_neighbors[rng.random_range(0..valid_neighbors.len())];
            let neighbor_idx = neighbor.ndidx();

            let spread_amount = current_smoke * 0.05; // Much slower diffusion
            new_smoke_field[neighbor_idx] =
                (new_smoke_field[neighbor_idx] + spread_amount).min(1.0);
            new_smoke_field[ndidx] = (new_smoke_field[ndidx] - spread_amount).max(0.0);
        }
    }

    // Store the diffused smoke field back
    miasma.smoke_field = new_smoke_field.clone();

    // Apply smoke suppression to miasma pressure
    // Smoke reduces pressure: pressure *= (1.0 - smoke_level)
    for (pressure_idx, pressure) in miasma.pressure_field.indexed_iter_mut() {
        let smoke = new_smoke_field[pressure_idx];
        *pressure *= 1.0 - smoke.clamp(0.0, 0.01);
    }
}

pub(crate) fn apply_flashlight_miasma_effects(
    active_flashlights: Res<ActiveFlashlights>,
    mut miasma: If<ResMut<MiasmaGrid>>,
    time: Res<Time>,
) {
    use unlight_core::types::light_type::LightType;

    let dt = time.delta_secs();

    // Iterate through each active flashlight
    for flashlight in &active_flashlights.list {
        // Only apply effects to the regular visible (white) flashlight
        // Not to night vision, red light, UV, or static lights
        if flashlight.light_type != LightType::Visible {
            continue;
        }

        let flashlight_pos = flashlight.pos;

        // Iterate through the visibility field
        for ((x, y, z), &visibility) in flashlight.vis_field.indexed_iter() {
            // Only apply effects where the flashlight actually shines (high visibility)
            // Use a visibility threshold to target illuminated areas
            if visibility < 0.05 {
                continue;
            }

            let idx = (x, y, z);

            // Evaporate miasma (reduce pressure in illuminated areas)
            if let Some(pressure) = miasma.pressure_field.get_mut(idx) {
                // Reduce pressure based on visibility and power
                // Visibility acts as an intensity multiplier (0..1 range)
                // Power is already scaled, so use it directly
                let evaporation_rate = visibility.clamp(0.0, 1.0) * flashlight.power * 0.002 * dt;
                *pressure = (*pressure - evaporation_rate).max(0.0);
            }

            // Add outward velocity (push miasma away from flashlight source)
            if let Some(velocity) = miasma.velocity_field.get_mut(idx) {
                let cell_board_pos = BoardPosition {
                    x: x as i64,
                    y: y as i64,
                    z: z as i64,
                };
                let cell_world_pos = cell_board_pos.to_position_center();
                let to_cell = (cell_world_pos.to_vec3() - flashlight_pos.to_vec3()).truncate();

                // Only apply push if there's a meaningful distance
                if to_cell.length_squared() > 0.01 {
                    let outward_dir = to_cell.normalize();
                    // Push force scales with visibility and power
                    let push_force = visibility.clamp(0.0, 1.0) * flashlight.power * 0.008 * dt;
                    *velocity += outward_dir * push_force;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand::rngs::StdRng;
    use unboard_core::components::chunk::ChunkIterator;

    #[test]
    fn source_velocity_force_applies_repel_directional_and_attract() {
        let source_pos = Position::new_i64(10, 10, 0);
        let source = MiasmaSource {
            emission_rate: 200.0,
            repel_strength: 0.5,
            repel_radius: 5.0,
            directional_push: Vec2::new(1.0, 0.0),
            directional_radius: 8.0,
            attract_strength: 0.01,
            attract_min_radius: 15.0,
            ..Default::default()
        };

        // Within repel_radius (dist = 2.0): pushes +x AND adds directional push (+x).
        let near_cell = Position::new_i64(12, 10, 0);
        let near_force = source_velocity_force(near_cell, source_pos, &source);
        let expected_repel = (1.0 - 2.0 / 5.0) * 0.5;
        let expected_dir = 1.0 - 2.0 / 8.0;
        assert!((near_force.x - (expected_repel + expected_dir)).abs() < 1e-5);
        assert!(near_force.y.abs() < 1e-5);

        // Beyond attract_min_radius (dist = 20.0): pulls inward (-x), attenuated by min_radius / dist.
        let far_cell = Position::new_i64(30, 10, 0);
        let far_force = source_velocity_force(far_cell, source_pos, &source);
        let expected_attract = 0.01 * (15.0 / 20.0);
        assert!((far_force.x + expected_attract).abs() < 1e-5);
        assert!(far_force.y.abs() < 1e-5);

        // Different floor produces zero force.
        assert_eq!(
            source_velocity_force(Position::new_i64(12, 10, 1), source_pos, &source),
            Vec2::ZERO
        );

        // Default MiasmaSource produces zero force everywhere.
        assert_eq!(
            source_velocity_force(near_cell, source_pos, &MiasmaSource::default()),
            Vec2::ZERO
        );
    }

    #[test]
    fn emit_source_pressure_clamps_to_max_cell_pressure() {
        let mut field = Array3::from_elem((4, 4, 1), 14_900.0);
        let pos = Position::new_i64(1, 2, 0);
        emit_source_pressure(&mut field, &pos, 20_000.0, 1.0);
        assert_eq!(field[(1, 2, 0)], MAX_CELL_PRESSURE);

        // Out-of-bounds position does not panic.
        emit_source_pressure(&mut field, &Position::new_i64(-1, 2, 0), 200.0, 1.0);
    }

    #[test]
    fn blend_velocity_is_dt_independent_and_decays() {
        let start = Vec2::new(2.0, -1.0);
        let target = Vec2::new(0.4, 0.8);
        let tau = 1.5;

        let mut coarse = start;
        for _ in 0..3 {
            coarse = blend_velocity(coarse, target, 0.5, tau);
        }

        let mut fine = start;
        for _ in 0..30 {
            fine = blend_velocity(fine, target, 0.05, tau);
        }

        assert!((coarse - fine).length() < 1e-5);

        let mut decayed = Vec2::new(2.0, 0.0);
        for _ in 0..60 {
            decayed = blend_velocity(decayed, Vec2::ZERO, 0.05, tau);
        }
        let expected = 2.0 * (-3.0_f32 / tau).exp();
        assert!((decayed.x - expected).abs() < 1e-5);
        assert!(decayed.length() < 0.3);
    }

    #[test]
    fn select_miasma_chunks_always_covers_player_3x3_and_sources() {
        let map_size = (40, 40, 3);
        let player_bpos = BoardPosition { x: 12, y: 12, z: 1 };
        let active_source_pos = Position::new_i64(33, 25, 2);
        let active_source = MiasmaSource {
            emission_rate: 200.0,
            ..Default::default()
        };
        let force_only_pos = Position::new_i64(1, 33, 0);
        let force_only_source = MiasmaSource {
            repel_strength: 0.5,
            ..Default::default()
        };
        let inactive_pos = Position::new_i64(33, 1, 0);
        let sources = [
            (active_source_pos, active_source),
            (force_only_pos, force_only_source),
            (inactive_pos, MiasmaSource::default()),
        ];

        let mut rng = StdRng::seed_from_u64(42);
        let chunks = select_miasma_chunks(map_size, &player_bpos, &sources, 1.0, &mut rng);

        // Full 3x3 around player chunk (1, 1, 1) -> cx in 0..=2, cy in 0..=2, z=1..2
        for cy in 0..=2 {
            for cx in 0..=2 {
                let expected = chunk_range_from_coords(cx, cy, 1, map_size);
                assert!(chunks.contains(&expected));
            }
        }

        // Active source chunks on other floors are included.
        assert!(chunks.contains(&chunk_range_from_coords(4, 3, 2, map_size)));
        assert!(chunks.contains(&chunk_range_from_coords(0, 4, 0, map_size)));

        // Deduplicated and all chunks are valid ChunkIterator items.
        let all_valid: Vec<_> = ChunkIterator::new(map_size).collect();
        for (i, chunk) in chunks.iter().enumerate() {
            assert!(all_valid.contains(chunk));
            assert!(!chunks[i + 1..].contains(chunk));
        }

        // At least 9 (3x3) + 2 (active sources) + 4 (background at quality 1.0) chunks
        assert!(chunks.len() >= 11);

        // Border clamping check: player at corner (0, 0, 0) yields 2x2 = 4 player chunks without OOB.
        let corner_chunks = select_miasma_chunks(
            map_size,
            &BoardPosition { x: 0, y: 0, z: 0 },
            &[],
            0.25,
            &mut rng,
        );
        for chunk in &corner_chunks {
            assert!(all_valid.contains(chunk));
        }
        for cy in 0..=1 {
            for cx in 0..=1 {
                assert!(corner_chunks.contains(&chunk_range_from_coords(cx, cy, 0, map_size)));
            }
        }
    }

    #[test]
    fn apply_exhale_pressure_decay_clears_more_than_95_percent_over_5_seconds() {
        let mut pressure = Array3::from_elem((4, 4, 1), 1000.0);
        for _ in 0..100 {
            apply_exhale_pressure_decay(&mut pressure, 0.05);
        }
        assert!(
            pressure.iter().all(|&p| p < 10.0),
            "expected >99% decay (< 10.0 at rate 1.1), got {:?}",
            pressure[(0, 0, 0)]
        );
    }

    #[test]
    fn apply_exhale_radial_surge_pushes_outward_on_same_floor_and_stops_after_two_seconds() {
        let mut velocity = Array3::from_elem((32, 32, 2), Vec2::ZERO);
        let origins = [[16.0, 16.0, 0.0]];

        apply_exhale_radial_surge(&mut velocity, &origins, 0.5, 0.1);

        // Right of origin on floor 0 pushes +X, left pushes -X, above pushes +Y.
        assert!(velocity[(20, 16, 0)].x > 0.0);
        assert!(velocity[(20, 16, 0)].y.abs() < 1e-5);
        assert!(velocity[(12, 16, 0)].x < 0.0);
        assert!(velocity[(16, 20, 0)].y > 0.0);

        // Clamped to <= 4.5 even with huge dt.
        apply_exhale_radial_surge(&mut velocity, &origins, 0.0, 10.0);
        assert!(velocity[(20, 16, 0)].length() <= 4.5 + 1e-5);

        // Other floor is untouched.
        assert_eq!(velocity[(20, 16, 1)], Vec2::ZERO);

        // Stops after 2.0s.
        let mut after_velocity = Array3::from_elem((32, 32, 2), Vec2::ZERO);
        apply_exhale_radial_surge(&mut after_velocity, &origins, 2.0, 0.1);
        assert_eq!(after_velocity[(20, 16, 0)], Vec2::ZERO);
    }

    #[test]
    fn compute_localized_agitation_filters_floor_threshold_and_radius() {
        let pos = Position {
            x: 10.0,
            y: 10.0,
            z: 0.0,
            visual_priority: 0.0,
        };
        let bpos = pos.to_board_position();

        // Empty sources & absent grids short-circuit to 0.0.
        assert_eq!(
            compute_localized_agitation(pos, &bpos, std::iter::empty(), None, None),
            0.0
        );

        let same_floor_src = (
            Position {
                x: 13.0,
                y: 14.0,
                z: 0.0,
                visual_priority: 0.0,
            },
            MiasmaSource {
                agitation: 0.8,
                agitation_radius: 10.0,
                ..Default::default()
            },
        );
        let other_floor_src = (
            Position {
                x: 10.0,
                y: 10.0,
                z: 1.0,
                visual_priority: 0.0,
            },
            MiasmaSource {
                agitation: 1.0,
                agitation_radius: 10.0,
                ..Default::default()
            },
        );
        let tiny_src = (
            pos,
            MiasmaSource {
                agitation: 0.001,
                agitation_radius: 10.0,
                ..Default::default()
            },
        );
        let out_of_range_src = (
            Position {
                x: 20.0,
                y: 10.0,
                z: 0.0,
                visual_priority: 0.0,
            },
            MiasmaSource {
                agitation: 1.0,
                agitation_radius: 10.0,
                ..Default::default()
            },
        );

        let sources = [same_floor_src, other_floor_src, tiny_src, out_of_range_src];
        let val = compute_localized_agitation(
            pos,
            &bpos,
            sources.iter().map(|(p, s)| (p, s)),
            None,
            None,
        );
        // Distance = sqrt(3^2 + 4^2) = 5.0; falloff = 1 - 5/10 = 0.5; 0.8 * 0.5 = 0.4.
        assert!((val - 0.4).abs() < 1e-5, "got {val}");
    }
}
