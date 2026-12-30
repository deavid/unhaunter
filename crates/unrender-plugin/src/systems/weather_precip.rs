//! True 3D isometric precipitation renderer (Spec 21 v3 Lane 2).
//!
//! - Uses 100% pure-Rust procedural textures from [`WeatherParticleTextures`].
//! - Anchors the active spawn volume to `GCameraArena`'s viewport center inverse-projected
//!   onto the active floor `gz`.
//! - Aligns `rain_filament` (`4x32`, bright head at local `-Y`) 1:1 with the projected 3D
//!   velocity vector `v_scr = direction_to_screen_coord(v3).truncate()`.
//! - Computes `Transform.z` strictly from the ground projection `(x, y, gz)` so walls and the
//!   Mission Van physically occlude background precipitation.
//! - Spawns 2-stage causal floor splashes (`splash_crown` -> hollow `2:1` `splash_ring_iso`)
//!   exclusively when an active 3D raindrop hits `h <= 0.0` on an `open_sky` tile.
//! - Shades every particle and splash instantaneously via [`LightingSampler::fpos_gamma_color`]
//!   + `VisibilityData` (marked [`WeatherWorldVisual`] to bypass `sprites.rs` smoothing lag).

use std::f32::consts::FRAC_PI_2;

use bevy::prelude::*;
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::roomdb::RoomTopology;
use unboard_core::resources::visibility_data::VisibilityData;
use unboard_core::resources::weather_exposure::TileWeatherExposure;
use unclassic_mode_core::components::GCameraArena;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use unlight_core::flashlight::ActiveFlashlights;
use unlight_core::resources::light_grid::LightGrid;
use unlight_presentation::sampler::LightingSampler;
use unmission_core::types::SimulationState;
use unnoise_core::weather::{WeatherState, smoothstep};
use unplayer_core::components::MainPlayer;
use unrender_std::weather_art::{WeatherParticleTextures, WeatherWorldVisual};
use unspatial_core::direction::Direction;
use unspatial_core::perspective;
use unspatial_core::position::Position;
use unspatial_core::viewpoint::ActiveViewpoint;

/// Pooled 3D falling raindrop streaks.
pub(crate) const RAIN_POOL_SIZE: usize = 960;
/// Pooled 3D falling / settling snowflakes.
pub(crate) const SNOW_POOL_SIZE: usize = 240;
/// Pooled causal floor splash pairs (crown + hollow `2:1` isometric ring).
pub(crate) const SPLASH_POOL_SIZE: usize = 240;

const SHUTTER_SECS: f32 = 0.020;
const SPAWN_HEIGHT_MIN: f32 = 2.4;
const SPAWN_HEIGHT_MAX: f32 = 3.0;
const RAIN_SHADOW_HEIGHT_LIMIT: f32 = 1.15;
const FRUSTUM_TILE_RADIUS: f32 = 13.5;
// Strictly above Floor (-0.00035) and strictly below Wall (-0.00005), Player (+0.00001), Van (+0.00005).
const RAIN_GROUND_Z_OFFSET: f32 = -0.00020;
const SPLASH_GROUND_Z_OFFSET: f32 = -0.00028;
const SPLASH_CROWN_END_SECS: f32 = 0.045;
const SPLASH_RING_START_SECS: f32 = 0.020;
const SPLASH_TOTAL_SECS: f32 = 0.185;
const VIS_SPLASH_THRESHOLD: f32 = 0.02;

#[derive(Component, Debug)]
struct RainDrop3D {
    active: bool,
    x: f32,
    y: f32,
    gz: i32,
    h: f32,
    fall_speed: f32,
    width: f32,
    base_alpha: f32,
    seed: u32,
}

#[derive(Component, Debug)]
struct SnowFlake3D {
    active: bool,
    x: f32,
    y: f32,
    gz: i32,
    h: f32,
    fall_speed: f32,
    size: f32,
    base_alpha: f32,
    rest_age: f32,
    rest_duration: f32,
    settling: bool,
    seed: u32,
}

#[derive(Component, Debug)]
struct SplashCrownVisual {
    active: bool,
    gx: f32,
    gy: f32,
    gz: i32,
    age: f32,
}

#[derive(Component, Debug)]
struct SplashRingVisual {
    active: bool,
    gx: f32,
    gy: f32,
    gz: i32,
    age: f32,
}

#[derive(Resource, Debug, Default)]
struct SplashPoolCursor(usize);

#[derive(Debug, Clone, Copy)]
struct PendingSplash {
    gx: f32,
    gy: f32,
    gz: i32,
}

#[inline]
fn hash_step(x: u32) -> u32 {
    let mut h = x.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    h
}

#[inline]
fn hash_unit(x: u32) -> f32 {
    ((hash_step(x) & 0x00FF_FFFF) as f32) / (0x0100_0000 as f32)
}

/// Computes the quaternion rotating `rain_filament` (`4x32`, leading bright head at local `-Y`)
/// so its leading head points strictly along `+v_scr.normalize()`.
#[inline]
pub(crate) fn rain_filament_rotation(v_scr: Vec2) -> Quat {
    if v_scr.length_squared() < 1e-6 {
        return Quat::IDENTITY;
    }
    let angle = v_scr.y.atan2(v_scr.x) + FRAC_PI_2;
    Quat::from_rotation_z(angle)
}

/// Computes ground-anchored isometric `Transform.z` for a precipitation particle at `(x, y, gz)`
/// so walls and the Van at the same or nearer depth physically occlude background drops.
#[inline]
pub(crate) fn floor_anchored_depth_z(x: f32, y: f32, gz: i32, visual_offset: f32) -> f32 {
    perspective::to_screen_coord(Position {
        x,
        y,
        z: gz as f32,
        visual_priority: 0.0,
    })
    .z + visual_offset
}

/// 3D windward rain-shadow check: returns `false` if a drop descending below roof height
/// (`h < 1.15`) enters a non-`open_sky` tile (building wall/roof/interior shelter).
#[inline]
pub(crate) fn passes_rain_shadow(
    x: f32,
    y: f32,
    gz: i32,
    h: f32,
    exposure: &TileWeatherExposure,
) -> bool {
    if h >= RAIN_SHADOW_HEIGHT_LIMIT {
        return true;
    }
    exposure.is_open_sky(x.round() as i32, y.round() as i32, gz)
}

/// Coherent 3D spatial curl eddy so nearby snowflakes swirl together on gusts.
#[inline]
fn snow_eddy_xy(x: f32, y: f32, h: f32, t: f32) -> Vec2 {
    let sx = x * 0.30;
    let sy = y * 0.30;
    let sh = h * 0.50;
    let st = t * 0.45;
    let ex = (sy + sh + st).sin() + 0.45 * (sx * 1.3 - st * 0.8).cos();
    let ey = (sx - sh + st * 0.9).cos() + 0.45 * (sy * 1.3 + st * 0.7).sin();
    Vec2::new(ex, ey) * 0.48
}

/// Resolves the camera-frustum world center on the active floor `gz` by inverse-projecting
/// `GCameraArena`'s viewport center onto `target_z = gz`, falling back to `ActiveViewpoint`
/// (only if remote feed) or `MainPlayer`.
fn resolve_frustum_anchor(
    active_vp: Option<&ActiveViewpoint>,
    player_pos: Option<&Position>,
    camera_opt: Option<(&Camera, &GlobalTransform)>,
) -> Option<(Vec2, i32)> {
    let base_pos = if let Some(vp) = active_vp
        && vp.is_remote_feed()
    {
        vp.position
    } else {
        *player_pos?
    };
    let gz = base_pos.z.round() as i32;
    if let Some((cam, gtr)) = camera_opt
        && let Some(vp_size) = cam.logical_viewport_size()
        && let Some(world_center) = perspective::screen_to_world(vp_size * 0.5, gz as f32, cam, gtr)
        && world_center.x.is_finite()
        && world_center.y.is_finite()
    {
        return Some((Vec2::new(world_center.x, world_center.y), gz));
    }
    Some((Vec2::new(base_pos.x, base_pos.y), gz))
}

fn pick_open_sky_target(
    exposure: &TileWeatherExposure,
    gz: i32,
    center: Vec2,
    wind_dir: Vec2,
    seed: &mut u32,
) -> Option<(f32, f32)> {
    let tiles = exposure.open_sky_tiles_by_floor.get(&gz)?;
    if tiles.is_empty() {
        return None;
    }
    let windward_center = center - wind_dir * 2.0;
    let max_r2 = FRUSTUM_TILE_RADIUS * FRUSTUM_TILE_RADIUS;
    for _ in 0..16 {
        *seed = hash_step(seed.wrapping_add(1));
        let idx = (*seed as usize) % tiles.len();
        let (tx, ty) = tiles[idx];
        let dx = tx as f32 - windward_center.x;
        let dy = ty as f32 - windward_center.y;
        if dx * dx + dy * dy <= max_r2 {
            let jx = hash_unit(*seed ^ 0x1357) - 0.5;
            let jy = hash_unit(*seed ^ 0x2468) - 0.5;
            return Some((tx as f32 + jx, ty as f32 + jy));
        }
    }
    None
}

fn sample_particle_color(
    sampler: Option<&LightingSampler<'_>>,
    vf: Option<&VisibilityData>,
    map_size: (usize, usize, usize),
    x: f32,
    y: f32,
    gz: i32,
    base_alpha: f32,
) -> Color {
    let sample_pos = Position {
        x,
        y,
        z: gz as f32,
        visual_priority: 0.0,
    };
    let bpos = sample_pos.to_board_position();
    let vis_fov = match (vf, bpos.ndidx_checked(map_size)) {
        (Some(v), Some(idx)) => v.visibility_field[idx].clamp(0.0, 1.0),
        _ => 1.0,
    };
    if vis_fov <= 0.02 {
        return Color::srgba(1.0, 1.0, 1.0, 0.0);
    }
    let vis_boosted = smoothstep(0.02, 0.28, vis_fov);

    let Some(sampler) = sampler else {
        return Color::srgba(0.76, 0.86, 0.96, base_alpha * vis_boosted);
    };

    let Some(((tm_r, tm_g, tm_b), _, _)) = sampler.fpos_gamma_color(sample_pos, false) else {
        return Color::srgba(1.0, 1.0, 1.0, 0.0);
    };
    let tile_lum = tm_r.max(tm_g).max(tm_b);
    let direct_weight = smoothstep(0.02, 0.28, tile_lum);
    // Subtle cool nocturnal sky silhouette floor so visible exterior tiles read as a
    // continuous curtain of rain while direct lamps/flashlights/lightning brighten to 1.0x.
    let sky_floor = 0.34;
    let light_strength = sky_floor + (1.0 - sky_floor) * direct_weight;

    let max_c = tile_lum.max(0.001);
    let lit_r = (tm_r / max_c).clamp(0.0, 1.0);
    let lit_g = (tm_g / max_c).clamp(0.0, 1.0);
    let lit_b = (tm_b / max_c).clamp(0.0, 1.0);
    let cr = 0.62 + (lit_r - 0.62) * direct_weight;
    let cg = 0.74 + (lit_g - 0.74) * direct_weight;
    let cb = 0.88 + (lit_b - 0.88) * direct_weight;
    let alpha = (base_alpha * light_strength * vis_boosted).clamp(0.0, 1.0);
    Color::srgba(cr, cg, cb, alpha)
}

fn setup_weather_art_resources(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let textures = WeatherParticleTextures::create(&mut images);
    commands.insert_resource(textures);
}

fn spawn_precip_pools(mut commands: Commands, textures: Option<Res<WeatherParticleTextures>>) {
    let Some(textures) = textures else {
        return;
    };

    for i in 0..RAIN_POOL_SIZE {
        let seed = (i as u32).wrapping_mul(0x9E37_79B9).wrapping_add(11);
        commands.spawn((
            Sprite {
                image: textures.rain_filament.clone(),
                color: Color::srgba(1.0, 1.0, 1.0, 0.0),
                custom_size: Some(Vec2::new(0.28, 4.0)),
                ..default()
            },
            Transform::from_xyz(0.0, 0.0, 0.0),
            Visibility::Hidden,
            WeatherWorldVisual,
            RainDrop3D {
                active: false,
                x: 0.0,
                y: 0.0,
                gz: 0,
                h: 0.0,
                fall_speed: 4.0,
                width: 0.24 + hash_unit(seed ^ 0x44) * 0.08,
                base_alpha: 0.34 + hash_unit(seed ^ 0x77) * 0.18,
                seed,
            },
        ));
    }

    for i in 0..SNOW_POOL_SIZE {
        let seed = (i as u32).wrapping_mul(0x85EB_CA6B).wrapping_add(37);
        let variant = i % 3;
        commands.spawn((
            Sprite {
                image: textures.snow_flakes[variant].clone(),
                color: Color::srgba(1.0, 1.0, 1.0, 0.0),
                custom_size: Some(Vec2::splat(0.36)),
                ..default()
            },
            Transform::from_xyz(0.0, 0.0, 0.0),
            Visibility::Hidden,
            WeatherWorldVisual,
            SnowFlake3D {
                active: false,
                x: 0.0,
                y: 0.0,
                gz: 0,
                h: 0.0,
                fall_speed: 0.45,
                size: 0.36 + hash_unit(seed ^ 0x55) * 0.28,
                base_alpha: 0.52 + hash_unit(seed ^ 0x88) * 0.20,
                rest_age: 0.0,
                rest_duration: 0.9,
                settling: false,
                seed,
            },
        ));
    }

    for _ in 0..SPLASH_POOL_SIZE {
        commands.spawn((
            Sprite {
                image: textures.splash_crown.clone(),
                color: Color::srgba(1.0, 1.0, 1.0, 0.0),
                custom_size: Some(Vec2::new(0.45, 0.30)),
                ..default()
            },
            Transform::from_xyz(0.0, 0.0, 0.0),
            Visibility::Hidden,
            WeatherWorldVisual,
            SplashCrownVisual {
                active: false,
                gx: 0.0,
                gy: 0.0,
                gz: 0,
                age: 0.0,
            },
        ));
        commands.spawn((
            Sprite {
                image: textures.splash_ring_iso.clone(),
                color: Color::srgba(1.0, 1.0, 1.0, 0.0),
                custom_size: Some(Vec2::new(0.55, 0.28)),
                ..default()
            },
            Transform::from_xyz(0.0, 0.0, 0.0),
            Visibility::Hidden,
            WeatherWorldVisual,
            SplashRingVisual {
                active: false,
                gx: 0.0,
                gy: 0.0,
                gz: 0,
                age: 0.0,
            },
        ));
    }
}

fn despawn_precip_pools(mut commands: Commands, q: Query<Entity, With<WeatherWorldVisual>>) {
    for entity in q.iter() {
        commands.entity(entity).despawn();
    }
}

#[allow(clippy::too_many_arguments)]
fn update_weather_precip_3d(
    time: Res<Time>,
    weather: Option<Res<WeatherState>>,
    exposure: Option<Res<TileWeatherExposure>>,
    room_topology: Option<Res<RoomTopology>>,
    bf: Option<Res<BoardTopology>>,
    lg: Option<Res<LightGrid>>,
    active_flashlights: Option<Res<ActiveFlashlights>>,
    difficulty: Option<Res<CurrentDifficulty>>,
    active_vp: Option<Res<ActiveViewpoint>>,
    mut splash_cursor: ResMut<SplashPoolCursor>,
    q_player: Query<(&Position, Option<&VisibilityData>), With<MainPlayer>>,
    q_cam: Query<(&Camera, &GlobalTransform), With<GCameraArena>>,
    mut q_rain: Query<
        (
            &mut RainDrop3D,
            &mut Sprite,
            &mut Transform,
            &mut Visibility,
        ),
        (
            Without<SnowFlake3D>,
            Without<SplashCrownVisual>,
            Without<SplashRingVisual>,
        ),
    >,
    mut q_snow: Query<
        (
            &mut SnowFlake3D,
            &mut Sprite,
            &mut Transform,
            &mut Visibility,
        ),
        (
            Without<RainDrop3D>,
            Without<SplashCrownVisual>,
            Without<SplashRingVisual>,
        ),
    >,
    mut q_crowns: Query<
        (
            &mut SplashCrownVisual,
            &mut Sprite,
            &mut Transform,
            &mut Visibility,
        ),
        (
            Without<RainDrop3D>,
            Without<SnowFlake3D>,
            Without<SplashRingVisual>,
        ),
    >,
    mut q_rings: Query<
        (
            &mut SplashRingVisual,
            &mut Sprite,
            &mut Transform,
            &mut Visibility,
        ),
        (
            Without<RainDrop3D>,
            Without<SnowFlake3D>,
            Without<SplashCrownVisual>,
        ),
    >,
) {
    let hide_all = |q_r: &mut Query<
        (
            &mut RainDrop3D,
            &mut Sprite,
            &mut Transform,
            &mut Visibility,
        ),
        (
            Without<SnowFlake3D>,
            Without<SplashCrownVisual>,
            Without<SplashRingVisual>,
        ),
    >,
                    q_s: &mut Query<
        (
            &mut SnowFlake3D,
            &mut Sprite,
            &mut Transform,
            &mut Visibility,
        ),
        (
            Without<RainDrop3D>,
            Without<SplashCrownVisual>,
            Without<SplashRingVisual>,
        ),
    >,
                    q_c: &mut Query<
        (
            &mut SplashCrownVisual,
            &mut Sprite,
            &mut Transform,
            &mut Visibility,
        ),
        (
            Without<RainDrop3D>,
            Without<SnowFlake3D>,
            Without<SplashRingVisual>,
        ),
    >,
                    q_g: &mut Query<
        (
            &mut SplashRingVisual,
            &mut Sprite,
            &mut Transform,
            &mut Visibility,
        ),
        (
            Without<RainDrop3D>,
            Without<SnowFlake3D>,
            Without<SplashCrownVisual>,
        ),
    >| {
        for (mut d, _, _, mut vis) in q_r.iter_mut() {
            d.active = false;
            *vis = Visibility::Hidden;
        }
        for (mut s, _, _, mut vis) in q_s.iter_mut() {
            s.active = false;
            *vis = Visibility::Hidden;
        }
        for (mut c, _, _, mut vis) in q_c.iter_mut() {
            c.active = false;
            *vis = Visibility::Hidden;
        }
        for (mut g, _, _, mut vis) in q_g.iter_mut() {
            g.active = false;
            *vis = Visibility::Hidden;
        }
    };

    let (Some(w), Some(exposure)) = (weather.as_deref(), exposure.as_deref()) else {
        hide_all(&mut q_rain, &mut q_snow, &mut q_crowns, &mut q_rings);
        return;
    };
    let (player_pos, vf) = match q_player.iter().next() {
        Some((p, v)) => (Some(p), v),
        None => (None, None),
    };
    let Some((frustum_center, gz)) =
        resolve_frustum_anchor(active_vp.as_deref(), player_pos, q_cam.iter().next())
    else {
        hide_all(&mut q_rain, &mut q_snow, &mut q_crowns, &mut q_rings);
        return;
    };

    let dt = time.delta_secs().clamp(0.0, 0.1);
    let elapsed = time.elapsed_secs();
    let precip = w.precip_rate.clamp(0.0, 1.0);
    let snow_frac = w.snow_fraction.clamp(0.0, 1.0);
    let rain_frac = 1.0 - snow_frac;
    let wind_dir = w.wind_dir();
    // Strong wind & gusts drive rain heavily sideways (up to ~60 deg off vertical, ~2x total speed)
    // while keeping vertical fall speed constant.
    let wind_speed = 4.5 * w.wind_base.clamp(0.0, 1.0) + 5.5 * w.live_gust_surge.clamp(0.0, 1.0);
    let wind_vx = wind_dir.x * wind_speed;
    let wind_vy = wind_dir.y * wind_speed;

    let rain_budget = if precip > 0.01 && rain_frac > 0.01 {
        ((RAIN_POOL_SIZE as f32 * precip.powf(1.45) * rain_frac).round() as usize)
            .min(RAIN_POOL_SIZE)
    } else {
        0
    };
    let snow_budget = if precip > 0.01 && snow_frac > 0.01 {
        ((SNOW_POOL_SIZE as f32 * precip.powf(0.85) * snow_frac).round() as usize)
            .min(SNOW_POOL_SIZE)
    } else {
        0
    };

    let default_diff = undifficulty_core::difficulty::Difficulty::StandardChallenge;
    let diff = difficulty.as_deref().map(|d| &d.0).unwrap_or(&default_diff);
    let map_size = bf
        .as_deref()
        .map(|b| b.map_size)
        .unwrap_or(exposure.map_size);
    let sampler = match (
        bf.as_deref(),
        lg.as_deref(),
        vf,
        active_flashlights.as_deref(),
    ) {
        (Some(bf), Some(lg), Some(vf), Some(af)) => Some(
            LightingSampler::new(&af.list, bf, lg, vf, diff)
                .with_weather(room_topology.as_deref(), Some(exposure)),
        ),
        _ => None,
    };

    // --- Layer V1: True 3D Falling Raindrops ---
    let mut pending_splashes: Vec<PendingSplash> = Vec::new();
    let base_fall_vz = 3.4 + (5.4 - 3.4) * precip;
    for (idx, (mut drop, mut sprite, mut transform, mut vis)) in q_rain.iter_mut().enumerate() {
        let should_run = idx < rain_budget;
        if drop.active {
            drop.x += wind_vx * dt;
            drop.y += wind_vy * dt;
            drop.h -= drop.fall_speed * dt;

            if drop.h <= 0.0 {
                // Causal floor splash strictly on open_sky tiles with VisibilityData > 0.02.
                let bpos = Position {
                    x: drop.x,
                    y: drop.y,
                    z: drop.gz as f32,
                    visual_priority: 0.0,
                }
                .to_board_position();
                let is_vis = match (vf, bpos.ndidx_checked(map_size)) {
                    (Some(v), Some(i)) => v.visibility_field[i] > VIS_SPLASH_THRESHOLD,
                    _ => true,
                };
                if is_vis && exposure.is_open_sky(bpos.x as i32, bpos.y as i32, drop.gz) {
                    pending_splashes.push(PendingSplash {
                        gx: drop.x,
                        gy: drop.y,
                        gz: drop.gz,
                    });
                }
                drop.active = false;
            } else if !passes_rain_shadow(drop.x, drop.y, drop.gz, drop.h, exposure) {
                // 3D windward building rain-shadow terminates drop early (no splash).
                drop.active = false;
            }
        }

        if !drop.active
            && should_run
            && let Some((gx, gy)) =
                pick_open_sky_target(exposure, gz, frustum_center, wind_dir, &mut drop.seed)
        {
            let h0 = SPAWN_HEIGHT_MIN
                + hash_unit(drop.seed ^ 0xBEEF) * (SPAWN_HEIGHT_MAX - SPAWN_HEIGHT_MIN);
            let fall_vz = base_fall_vz * (0.90 + 0.22 * hash_unit(drop.seed ^ 0xCAFE));
            let flight_t = h0 / fall_vz;
            drop.active = true;
            drop.gz = gz;
            drop.h = h0 * hash_unit(drop.seed ^ 0xFACE).max(0.05);
            drop.x = gx - wind_vx * flight_t * (drop.h / h0);
            drop.y = gy - wind_vy * flight_t * (drop.h / h0);
            drop.fall_speed = fall_vz;
        }

        if !drop.active {
            *vis = Visibility::Hidden;
            continue;
        }

        let v_scr = perspective::direction_to_screen_coord(Direction {
            dx: wind_vx,
            dy: wind_vy,
            dz: -drop.fall_speed,
        })
        .truncate();
        let len = (v_scr.length() * SHUTTER_SECS).clamp(2.8, 11.5);
        let screen_xy = perspective::to_screen_coord(Position {
            x: drop.x,
            y: drop.y,
            z: drop.gz as f32 + drop.h,
            visual_priority: 0.0,
        });
        let depth_z = floor_anchored_depth_z(drop.x, drop.y, drop.gz, RAIN_GROUND_Z_OFFSET);
        let col = sample_particle_color(
            sampler.as_ref(),
            vf,
            map_size,
            drop.x,
            drop.y,
            drop.gz,
            drop.base_alpha,
        );
        if col.alpha() <= 0.002 {
            *vis = Visibility::Hidden;
            continue;
        }
        sprite.custom_size = Some(Vec2::new(drop.width, len));
        sprite.color = col;
        transform.translation = Vec3::new(screen_xy.x, screen_xy.y, depth_z);
        transform.rotation = rain_filament_rotation(v_scr);
        *vis = Visibility::Visible;
    }

    // --- Layer V2: Causal 2-Stage Floor Splashes (Crown -> Hollow 2:1 Iso Ring) ---
    let mut crowns: Vec<_> = q_crowns.iter_mut().collect();
    let mut rings: Vec<_> = q_rings.iter_mut().collect();
    for sp in pending_splashes {
        let slot = splash_cursor.0 % SPLASH_POOL_SIZE;
        splash_cursor.0 = splash_cursor.0.wrapping_add(1);
        if let Some((c, _, _, _)) = crowns.get_mut(slot) {
            c.active = true;
            c.gx = sp.gx;
            c.gy = sp.gy;
            c.gz = sp.gz;
            c.age = 0.0;
        }
        if let Some((g, _, _, _)) = rings.get_mut(slot) {
            g.active = true;
            g.gx = sp.gx;
            g.gy = sp.gy;
            g.gz = sp.gz;
            g.age = 0.0;
        }
    }

    for (mut crown, mut sprite, mut transform, mut vis) in crowns {
        if !crown.active {
            *vis = Visibility::Hidden;
            continue;
        }
        crown.age += dt;
        if crown.age >= SPLASH_CROWN_END_SECS {
            crown.active = false;
            *vis = Visibility::Hidden;
            continue;
        }
        let p = (crown.age / SPLASH_CROWN_END_SECS).clamp(0.0, 1.0);
        let screen_xy = perspective::to_screen_coord(Position {
            x: crown.gx,
            y: crown.gy,
            z: crown.gz as f32,
            visual_priority: 0.0,
        });
        let depth_z = floor_anchored_depth_z(
            crown.gx.round(),
            crown.gy.round(),
            crown.gz,
            SPLASH_GROUND_Z_OFFSET,
        );
        let col = sample_particle_color(
            sampler.as_ref(),
            vf,
            map_size,
            crown.gx,
            crown.gy,
            crown.gz,
            0.55 * (1.0 - p),
        );
        if col.alpha() <= 0.002 {
            *vis = Visibility::Hidden;
            continue;
        }
        sprite.custom_size = Some(Vec2::new(0.55, 0.36));
        sprite.color = col;
        transform.translation = Vec3::new(screen_xy.x, screen_xy.y, depth_z);
        transform.rotation = Quat::IDENTITY;
        *vis = Visibility::Visible;
    }

    for (mut ring, mut sprite, mut transform, mut vis) in rings {
        if !ring.active {
            *vis = Visibility::Hidden;
            continue;
        }
        ring.age += dt;
        if ring.age >= SPLASH_TOTAL_SECS {
            ring.active = false;
            *vis = Visibility::Hidden;
            continue;
        }
        if ring.age < SPLASH_RING_START_SECS {
            *vis = Visibility::Hidden;
            continue;
        }
        let p = ((ring.age - SPLASH_RING_START_SECS)
            / (SPLASH_TOTAL_SECS - SPLASH_RING_START_SECS))
            .clamp(0.0, 1.0);
        let w_u = 0.65 + (1.90 - 0.65) * p;
        let h_u = 0.33 + (0.95 - 0.33) * p;
        let screen_xy = perspective::to_screen_coord(Position {
            x: ring.gx,
            y: ring.gy,
            z: ring.gz as f32,
            visual_priority: 0.0,
        });
        let depth_z = floor_anchored_depth_z(
            ring.gx.round(),
            ring.gy.round(),
            ring.gz,
            SPLASH_GROUND_Z_OFFSET,
        );
        let col = sample_particle_color(
            sampler.as_ref(),
            vf,
            map_size,
            ring.gx,
            ring.gy,
            ring.gz,
            0.54 * (1.0 - p).powf(1.5),
        );
        if col.alpha() <= 0.002 {
            *vis = Visibility::Hidden;
            continue;
        }
        sprite.custom_size = Some(Vec2::new(w_u, h_u));
        sprite.color = col;
        transform.translation = Vec3::new(screen_xy.x, screen_xy.y, depth_z);
        transform.rotation = Quat::IDENTITY;
        *vis = Visibility::Visible;
    }

    // --- Layer V3: 3D Snow & Sleet (coherent curl eddy + floor settle/melt) ---
    let sleet_speed_mult = 1.0 + 0.6 * (1.0 - snow_frac);
    let sleet_rest_secs = 0.20 + 0.90 * snow_frac;
    for (idx, (mut flake, mut sprite, mut transform, mut vis)) in q_snow.iter_mut().enumerate() {
        let should_run = idx < snow_budget;
        if flake.active {
            if flake.settling {
                flake.rest_age += dt;
                if flake.rest_age >= flake.rest_duration {
                    flake.active = false;
                }
            } else {
                let eddy = snow_eddy_xy(flake.x, flake.y, flake.h, elapsed);
                flake.x += (wind_vx * 0.65 + eddy.x) * dt;
                flake.y += (wind_vy * 0.65 + eddy.y) * dt;
                flake.h -= flake.fall_speed * dt;
                if flake.h <= 0.0 {
                    flake.h = 0.0;
                    if exposure.is_open_sky(
                        flake.x.round() as i32,
                        flake.y.round() as i32,
                        flake.gz,
                    ) {
                        flake.settling = true;
                        flake.rest_age = 0.0;
                    } else {
                        flake.active = false;
                    }
                } else if !passes_rain_shadow(flake.x, flake.y, flake.gz, flake.h, exposure) {
                    // Prevent wind from drifting snowflakes laterally across roofed interiors.
                    flake.active = false;
                }
            }
        }

        if !flake.active
            && should_run
            && let Some((gx, gy)) =
                pick_open_sky_target(exposure, gz, frustum_center, wind_dir, &mut flake.seed)
        {
            let h0 = SPAWN_HEIGHT_MIN
                + hash_unit(flake.seed ^ 0xAAAA) * (SPAWN_HEIGHT_MAX - SPAWN_HEIGHT_MIN);
            let fall_speed = (0.35 + hash_unit(flake.seed ^ 0xDDDD) * 0.37) * sleet_speed_mult;
            let flight_t = h0 / fall_speed.max(0.1);
            let h = h0 * hash_unit(flake.seed ^ 0xCCCC).max(0.05);
            flake.active = true;
            flake.settling = false;
            flake.rest_age = 0.0;
            flake.rest_duration = sleet_rest_secs * (0.65 + 0.70 * hash_unit(flake.seed ^ 0xBBBB));
            flake.gz = gz;
            flake.h = h;
            flake.x = gx - wind_vx * 0.65 * flight_t * (h / h0);
            flake.y = gy - wind_vy * 0.65 * flight_t * (h / h0);
            flake.fall_speed = fall_speed;
        }

        if !flake.active {
            *vis = Visibility::Hidden;
            continue;
        }

        let fade = if flake.settling {
            (1.0 - flake.rest_age / flake.rest_duration.max(0.01)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let screen_xy = perspective::to_screen_coord(Position {
            x: flake.x,
            y: flake.y,
            z: flake.gz as f32 + flake.h,
            visual_priority: 0.0,
        });
        let depth_z = floor_anchored_depth_z(
            flake.x,
            flake.y,
            flake.gz,
            if flake.settling {
                SPLASH_GROUND_Z_OFFSET
            } else {
                RAIN_GROUND_Z_OFFSET
            },
        );
        let col = sample_particle_color(
            sampler.as_ref(),
            vf,
            map_size,
            flake.x,
            flake.y,
            flake.gz,
            flake.base_alpha * fade,
        );
        if col.alpha() <= 0.002 {
            *vis = Visibility::Hidden;
            continue;
        }
        sprite.custom_size = Some(Vec2::splat(flake.size));
        sprite.color = col;
        transform.translation = Vec3::new(screen_xy.x, screen_xy.y, depth_z);
        transform.rotation = Quat::IDENTITY;
        *vis = Visibility::Visible;
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<SplashPoolCursor>()
        .add_systems(Startup, setup_weather_art_resources)
        .add_systems(OnEnter(UIContextState::InGame), spawn_precip_pools)
        .add_systems(OnEnter(SimulationState::TearingDown), despawn_precip_pools)
        .add_systems(OnExit(UIContextState::InGame), despawn_precip_pools)
        .add_systems(
            Update,
            update_weather_precip_3d
                .run_if(in_state(UIContextState::InGame))
                .run_if(in_state(SimulationState::Ready)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array3;
    use unspatial_core::boardposition::BoardPosition;

    #[test]
    fn rain_filament_bright_head_aligns_1_to_1_with_projected_velocity() {
        for v_scr in [
            Vec2::new(0.0, -10.0),
            Vec2::new(6.0, -12.0),
            Vec2::new(-8.0, -9.0),
            Vec2::new(15.0, -2.0),
        ] {
            let rot = rain_filament_rotation(v_scr);
            let head_dir = (rot * Vec3::NEG_Y).truncate().normalize();
            let expected = v_scr.normalize();
            assert!(
                head_dir.dot(expected) > 0.9999,
                "expected head {expected:?}, got {head_dir:?} for v_scr={v_scr:?}"
            );
        }
    }

    #[test]
    fn floor_anchored_depth_z_matches_ground_plane_not_air_height() {
        let ground_z = floor_anchored_depth_z(10.0, 12.0, 1, RAIN_GROUND_Z_OFFSET);
        let splash_z = floor_anchored_depth_z(10.0, 12.0, 1, SPLASH_GROUND_Z_OFFSET);
        let raw_ground = perspective::to_screen_coord(Position::new_i64(10, 12, 1)).z;
        let upper_story_z = perspective::to_screen_coord(Position::new_i64(10, 12, 3)).z;
        assert!((ground_z - (raw_ground + RAIN_GROUND_Z_OFFSET)).abs() < 1e-6);
        assert!(
            splash_z > raw_ground - 0.00035 && ground_z < raw_ground - 0.00005,
            "rain/splash depth Z must sit above Floor (-0.00035) and below Wall (-0.00005)"
        );
        assert!(
            ground_z < upper_story_z,
            "rain depth Z must stay anchored to ground plane gz, never jump to upper stories"
        );
    }

    #[test]
    fn windward_rain_shadow_terminates_drops_entering_sheltered_tiles() {
        let mut open_sky = Array3::from_elem((8, 8, 2), false);
        open_sky[(2, 2, 1)] = true;
        let exposure = TileWeatherExposure {
            map_size: (8, 8, 2),
            open_sky,
            ..Default::default()
        };
        // Above roof height (h >= 1.15), drops pass freely even over buildings.
        assert!(passes_rain_shadow(5.0, 5.0, 1, 1.5, &exposure));
        // Below roof height, open_sky tile passes; sheltered tile terminates.
        assert!(passes_rain_shadow(2.0, 2.0, 1, 0.8, &exposure));
        assert!(!passes_rain_shadow(5.0, 5.0, 1, 0.8, &exposure));
    }

    #[test]
    fn causal_splash_spawns_only_when_raindrop_hits_open_sky_ground() {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.init_resource::<Assets<Image>>();
        app.init_resource::<SplashPoolCursor>();

        let mut open_sky = Array3::from_elem((8, 8, 2), false);
        open_sky[(4, 4, 1)] = true;
        let mut by_floor = bevy_platform::collections::HashMap::new();
        by_floor.insert(1, vec![(4, 4)]);
        app.insert_resource(TileWeatherExposure {
            map_size: (8, 8, 2),
            open_sky,
            open_sky_tiles_by_floor: by_floor,
            ..Default::default()
        });
        app.insert_resource(WeatherState::from_contract(
            "maps/test.tmx",
            42,
            undifficulty_core::difficulty::Difficulty::StandardChallenge,
        ));
        app.world_mut().spawn((
            MainPlayer,
            Position::new_i64(4, 4, 1),
            VisibilityData {
                visibility_field: Array3::from_elem((8, 8, 2), 1.0),
            },
        ));

        app.add_systems(
            Startup,
            (setup_weather_art_resources, spawn_precip_pools).chain(),
        );
        app.add_systems(Update, update_weather_precip_3d);
        app.update();

        // Force one raindrop to cross h <= 0.0 on the open_sky tile (4, 4, 1).
        let mut q_r = app.world_mut().query::<&mut RainDrop3D>();
        let mut first_drop = q_r.iter_mut(app.world_mut()).next().unwrap();
        first_drop.active = true;
        first_drop.x = 4.0;
        first_drop.y = 4.0;
        first_drop.gz = 1;
        first_drop.h = 0.01;
        first_drop.fall_speed = 4.0;

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(16));
        app.update();

        let mut q_c = app.world_mut().query::<&SplashCrownVisual>();
        let active_crowns = q_c.iter(app.world()).filter(|c| c.active).count();
        assert_eq!(
            active_crowns, 1,
            "expected exactly 1 causal splash crown spawned on raindrop impact"
        );
        let crown = q_c.iter(app.world()).find(|c| c.active).unwrap();
        assert_eq!(
            BoardPosition {
                x: crown.gx.round() as i64,
                y: crown.gy.round() as i64,
                z: crown.gz as i64,
            },
            BoardPosition { x: 4, y: 4, z: 1 }
        );
    }
}
