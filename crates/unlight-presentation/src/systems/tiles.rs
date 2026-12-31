use bevy::color::palettes::css;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_persistent::Persistent;
use bevy_platform::collections::{HashMap, HashSet};
use rand::RngExt;

use unbehavior_core::behavior::Behavior;
use unboard_core::components::mapcolor::MapColor;
use unboard_core::entity::MapTileSprite;
use unboard_core::resources::visibility_data::VisibilityData;
use uncommon_app_core::random_seed;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use unfog_core::components::MiasmaSprite;
use ungear_core::components::playergear::PlayerGear;
use unghost_core::components::presentation::spectral::SpectralClarity;
use uninput_core::resources::MouseVisibility;
use uninteraction_core::hover::HoverState;
use unlight_core::color_utils::lerp_color;
use unlight_core::components::LightSensitive;
use unlight_core::flashlight::ActiveFlashlights;
use unlight_core::resources::exhale_light::{ExhaleLightPulse, ExhaleLightPulses};
use unlight_core::resources::light_grid::LightGrid;
use unlight_core::spectral::SpectralInfluence;
use unlight_core::types::light::LightData;
use unmission_core::resources::HauntingClearedState;
use unplayer_core::components::MainPlayer;
use unrender_std::components::visuals::{AlphaModulator, EctoplasmVisuals, Emissive, Ethereal};
use unrender_std::custom_material1::CustomMaterial1;
use unreplicon_core::ownership::LocallyOwned;
use unsettings_core::video::VideoSettings;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::direction::Direction;
use unspatial_core::orientation::Orientation;
use unspatial_core::perspective;
use unspatial_core::position::Position;

use crate::definitions::GridResources;
use crate::metrics::APPLY_LIGHTING;
use crate::sampler::{LightingSampler, SpectralParams};
use crate::visuals::{
    apply_alpha_modulator_visuals, apply_ecto_visuals, apply_emissive_visuals,
    apply_ethereal_visuals, apply_ir_visuals, apply_miasma_pressure, apply_uv_visuals,
    step_alpha_clamped, update_spectral_influence,
};
use unmetrics_core::metrics::SendMetric;

fn resolve_tile_sample_offset(behavior: &Behavior) -> Direction {
    let (mut dx, mut dy) = behavior.p.display.light_recv_offset;

    // Opaque wall sprites visually represent the boundary facing the exterior floor tile.
    // Shift their presentation sampling so stacked interior props on the same board tile
    // keep their own canonical interior lighting and visibility.
    if behavior.p.is_wall {
        match behavior.orientation() {
            Orientation::XAxis => dy -= 1, // "Outside" Left Wall = -Y in Unhaunter
            Orientation::YAxis => dx += 1, // "Outside" Right Wall = +X in Unhaunter
            Orientation::Both => {
                dx += 1;
                dy -= 1;
            }
            Orientation::None => {}
        }
    }

    Direction {
        dx: dx as f32,
        dy: dy as f32,
        dz: 0.0,
    }
}

fn resolve_tile_sample_position(pos: Position, o_behavior: Option<&Behavior>) -> Position {
    o_behavior
        .map(|behavior| pos + resolve_tile_sample_offset(behavior))
        .unwrap_or(pos)
}

#[derive(Default)]
pub(crate) struct ViewpointTileState {
    last_vp_gen: Option<u64>,
    force_refresh_frames: u8,
}

#[derive(SystemParam)]
pub(crate) struct TileLightingExtras<'w> {
    haunting_cleared: Option<Res<'w, HauntingClearedState>>,
    exhale_pulses: Option<Res<'w, ExhaleLightPulses>>,
    active_vp: Option<Res<'w, unspatial_core::viewpoint::ActiveViewpoint>>,
    preview_render: Option<Res<'w, crate::plugin::PreviewFullMapRender>>,
    weather: Option<Res<'w, unnoise_core::weather::WeatherState>>,
    weather_exposure:
        Option<Res<'w, unboard_core::resources::weather_exposure::TileWeatherExposure>>,
    room_topology: Option<Res<'w, unboard_core::resources::roomdb::RoomTopology>>,
}

/// Applies subtle cyan-tinted wet-ground darkening and specular lift to exterior open-sky floors.
pub(crate) fn apply_wet_ground_modulation(
    dst_color: &mut Color,
    wetness: f32,
    direct_lux_factor: f32,
) {
    let w = wetness.clamp(0.0, 1.0);
    if w <= 0.01 {
        return;
    }
    let dlf = direct_lux_factor.clamp(0.0, 1.0);
    let mut s = dst_color.to_srgba();
    s.red = (s.red * (1.0 - 0.14 * w) + 0.02 * w * dlf).clamp(0.0, 1.0);
    s.green = (s.green * (1.0 - 0.06 * w) + 0.06 * w * dlf).clamp(0.0, 1.0);
    s.blue = (s.blue * (1.0 - 0.01 * w) + 0.085 * w * dlf).clamp(0.0, 1.0);
    *dst_color = s.into();
}

#[derive(Resource, Default)]
pub(crate) struct TileWriteBudgetState {
    stale_age: HashMap<Entity, f32>,
    frame_count: u64,
}

pub(crate) fn reset_tile_write_budget_state(mut state: ResMut<TileWriteBudgetState>) {
    state.stale_age.clear();
    state.frame_count = 0;
}

const LOW_QUALITY_MAT_BUDGET: usize = 28;

#[expect(clippy::type_complexity)]
pub(crate) fn apply_lighting_to_tiles_system(
    mut qt2: Query<
        (
            Entity,
            &Position,
            &MeshMaterial2d<CustomMaterial1>,
            &mut Visibility,
            Option<&Behavior>,
            Option<&mut SpectralInfluence>,
            Option<&HoverState>,
            Option<&Ethereal>,
            Option<&EctoplasmVisuals>,
            Option<&SpectralClarity>,
            (
                Option<&LightSensitive>,
                Option<&MapColor>,
                Option<&MiasmaSprite>,
                Option<&AlphaModulator>,
                Option<&Emissive>,
            ),
            Has<LocallyOwned>,
        ),
        With<MapTileSprite>,
    >,
    materials1: ResMut<Assets<CustomMaterial1>>,
    qp: Query<(&Position, &Direction, &PlayerGear, Has<MainPlayer>)>,
    q_special: Query<
        Entity,
        (
            With<MapTileSprite>,
            Or<(
                With<Ethereal>,
                With<EctoplasmVisuals>,
                With<AlphaModulator>,
                With<HoverState>,
                With<LightSensitive>,
            )>,
        ),
    >,
    active_flashlights: Res<ActiveFlashlights>,
    mut lg: If<ResMut<LightGrid>>,
    grids: GridResources,
    // haunt_state: Res<HauntState>,
    q_vf: Query<&VisibilityData, With<MainPlayer>>,
    time: Res<Time>,
    difficulty: Res<CurrentDifficulty>,
    mut visible: Local<HashSet<Entity>>,
    mouse_visibility: Res<MouseVisibility>,
    video_settings: Res<Persistent<VideoSettings>>,
    extras: TileLightingExtras,
    mut vp_state: Local<ViewpointTileState>,
    mut budget_state: ResMut<TileWriteBudgetState>,
) {
    let haunting_cleared = extras.haunting_cleared;
    let exhale_pulses = extras.exhale_pulses;
    let active_vp = extras.active_vp;
    let is_preview = extras.preview_render.is_some();
    let ViewpointTileState {
        last_vp_gen,
        force_refresh_frames,
    } = &mut *vp_state;
    let bf = &grids.bf;
    let bcf = &grids.bcf;
    let bef = &grids.bef;
    let miasma = &grids.miasma;
    let video_quality = video_settings.quality.to_quality_factor3();
    let use_write_budget = video_quality < 0.2;
    let budget_dt = time.delta_secs().max(1.0 / 240.0);
    budget_state.frame_count = budget_state.frame_count.wrapping_add(1);
    let frame_count = budget_state.frame_count;
    let mut deferred_writes: Vec<(
        f32,
        Entity,
        Handle<CustomMaterial1>,
        unrender_std::custom_material1::CustomMaterial1Data,
    )> = Vec::new();

    let measure = APPLY_LIGHTING.time_measure();

    let Ok(vf) = q_vf.single() else {
        return;
    };

    let mut rng = random_seed::rng();

    // --- High-Level Intent: Perceptual Scene Reconstruction ---
    // The goal of this function is to transform a mathematical simulation of photons
    // into an atmospheric, readable visual scene that reacts to the player's presence.

    let mut player_pos = Position::new_i64(0, 0, 0);
    let elapsed = time.elapsed_secs();

    if bf.map_size.0 == 0 {
        // If we don't have a valid map, skip this
        return;
    }

    // Check if visibility field is properly initialized
    if vf.visibility_field.is_empty() {
        return;
    }

    if let Some(vp) = active_vp.as_deref() {
        if *last_vp_gen != Some(vp.generation) {
            *last_vp_gen = Some(vp.generation);
            *force_refresh_frames = 3;
        }
        if vp.is_remote_feed() {
            player_pos = vp.position;
        }
    } else if let Some((pos, _direction, _gear, _)) = qp.iter().find(|x| x.3) {
        player_pos = *pos;
    }
    if active_vp.as_deref().is_some_and(|v| !v.is_remote_feed())
        && let Some((pos, _direction, _gear, _)) = qp.iter().find(|x| x.3)
    {
        player_pos = *pos;
    }

    let mut lightdata_map: HashMap<BoardPosition, LightData> = HashMap::new();

    // Primes: 13,17,19,23,29,31,37,41,43,47,53,59,61,67,71,173,281,409,541,659,809
    const VSMALL_PRIME: usize = 59;
    const BIG_PRIME: usize = 95629;
    let mask: usize = rng.random_range(0..usize::MAX);

    // --- Shared Lighting Sampling Logic ---

    let exhale_elapsed = haunting_cleared
        .as_deref()
        .filter(|h| h.cleared)
        .map(|h| h.exhale_elapsed_secs);
    let exhale_env = exhale_elapsed
        .map(crate::tonemapping::exhale_env)
        .unwrap_or(0.0);
    let pulses_slice: &[ExhaleLightPulse] = exhale_pulses
        .as_deref()
        .map(|p| p.pulses.as_slice())
        .unwrap_or(&[]);
    let exhale_animating = exhale_elapsed.is_some_and(|t| t < 6.0) || !pulses_slice.is_empty();
    let lightning_active = lg.lightning_flash_lux > 0.005;
    if lightning_active {
        *force_refresh_frames = (*force_refresh_frames).max(4);
    }
    let force_full_refresh =
        is_preview || exhale_animating || lightning_active || *force_refresh_frames > 0;
    if *force_refresh_frames > 0 {
        *force_refresh_frames -= 1;
    }

    let sampler = LightingSampler::new(&active_flashlights.list, bf, &lg, vf, &difficulty.0)
        .with_exhale(exhale_env, pulses_slice)
        .with_weather(
            extras.room_topology.as_deref(),
            extras.weather_exposure.as_deref(),
        );
    let wetness = extras
        .weather
        .as_deref()
        .map(|w| w.surface_wetness.clamp(0.0, 1.0))
        .unwrap_or(0.0);

    // --- End of Shared Lighting Sampling Logic ---

    // let start = Instant::now();
    let materials1 = materials1.into_inner();

    let update_radius: usize = if force_full_refresh {
        32
    } else {
        rng.random_range(8..32)
    };
    let player_bpos = player_pos.to_board_position();
    let (map_width, map_height, map_depth) = bf.map_size;
    if map_width == 0 || map_height == 0 || map_depth == 0 {
        return;
    }
    if vf.visibility_field.dim() != bf.map_size
        || bef.0.dim() != bf.map_size
        || bcf.0.dim() != bf.map_size
    {
        return;
    }
    let player_ndidx = (
        player_bpos.x.clamp(0, map_width as i64 - 1) as usize,
        player_bpos.y.clamp(0, map_height as i64 - 1) as usize,
        player_bpos.z.clamp(0, map_depth as i64 - 1) as usize,
    );
    let (min_x, max_x, min_y, max_y, min_z, max_z) = if is_preview {
        (0, map_width - 1, 0, map_height - 1, 0, map_depth - 1)
    } else {
        (
            player_ndidx.0.saturating_sub(update_radius),
            player_ndidx
                .0
                .saturating_add(update_radius)
                .min(map_width - 1),
            player_ndidx.1.saturating_sub(update_radius),
            player_ndidx
                .1
                .saturating_add(update_radius)
                .min(map_height - 1),
            player_ndidx.2.saturating_sub(1),
            player_ndidx.2.saturating_add(1).min(map_depth - 1),
        )
    };
    let mut entities = Vec::with_capacity(256);

    let video_quality_recip = video_quality.recip().round() as usize;

    for z in min_z..=max_z {
        for x in min_x..=max_x {
            for y in min_y..=max_y {
                let n = x + y * map_width + z * map_width * map_height;
                let dist = ((player_ndidx.0 as isize - x as isize).abs()
                    + (player_ndidx.1 as isize - y as isize).abs()
                    + (player_ndidx.2 as isize - z as isize).abs())
                    as usize
                    + 1;
                let min_threshold = ((n * BIG_PRIME) ^ mask) % VSMALL_PRIME;
                let skip_tile = !force_full_refresh
                    && min_threshold * dist * video_quality_recip / 9
                        > update_radius.saturating_sub(dist + 2);
                if vf.visibility_field[(x, y, z)] > 0.00001 {
                    if skip_tile {
                        // Skip
                    } else {
                        entities.extend_from_slice(&bef.0[(x, y, z)]);
                    }
                }
            }
        }
    }

    // --- Special Entity Updates (Always) ---
    // Entities that are interactive, ethereal, etc. must update every frame
    // to ensure smooth animation and responsiveness.
    for entity in q_special.iter() {
        if visible.contains(&entity) {
            entities.push(entity);
        }
    }

    // --- Flashlight Coverage Updates ---
    // Tiles touched by active flashlights must update to ensure crisp edges.
    // Iterating dense field might be faster than spatial query if N is small.
    for fl in active_flashlights.list.iter() {
        // Optimization: We could use bounding box, but iterating array is simd-fast.
        // We only check if > 0.
        // To speed this up, we can use the flashlight pos and direction to
        // limit the iteration range.
        let c_z = fl.pos.z as isize;

        // Fallback to full simple box for now to rely on vis_field array access speed
        // Actually, iterating 64x64 is tiny (4096).
        // Let's just iterate the whole valid Z plane for the flashlight
        let fl_z = c_z.clamp(0, map_depth as isize - 1) as usize;

        if fl.vis_field.dim() != bf.map_size {
            continue;
        }
        // We use the pre-computed vis_field to just pick what is lit.
        // Note: vis_field is 3D.
        // Iterating only relevant Z slices.
        for z in fl_z.saturating_sub(1)..=fl_z.min(map_depth - 1) {
            // Only iterate a loose bounding box around the player/flashlight
            // Because flashlights can be 200m long, we should arguably iterate the whole map
            // or trust the pre-computed bounds.
            // For now, let's just iterate the sub-volume likely to be affected.
            // A 64x64 loop is cheap enough.
            for x in 0..map_width {
                for y in 0..map_height {
                    if fl.vis_field[(x, y, z)] > 0.001 {
                        entities.extend_from_slice(&bef.0[(x, y, z)]);
                    }
                }
            }
        }
    }

    // --- Background Decay (Random Sample) ---
    // On VeryLow, immediately hide tiles outside the visibility field so stale
    // out-of-range tiles don't linger and waste raster time.
    if !is_preview && video_settings.quality == unsettings_core::video::VideoQuality::VeryLow {
        let mut to_hide = Vec::new();
        for e in visible.iter() {
            if let Ok((_, pos, _, mut vis, ..)) = qt2.get_mut(*e) {
                let bpos = pos.to_board_position();
                let out_of_range = !bpos.is_valid(bf.map_size)
                    || vf.visibility_field[bpos.ndidx()] <= 0.00001
                    || pos.distance_zf(&player_pos, 6.0) > 7.0;
                if out_of_range {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    to_hide.push(*e);
                }
            }
        }
        for e in to_hide {
            visible.remove(&e);
            budget_state.stale_age.remove(&e);
        }
    } else {
        // Iterate visible set to find candidates for "turning off".
        // We do NOT check components here to avoid O(N) query lookup overhead.
        // Purely random sampling.
        let decay_rate = 5; // 5% per frame -> ~0.3s to full sweep
        for e in visible.iter() {
            if rng.random_range(0..100) < decay_rate {
                entities.push(*e);
            }
        }
    }

    // Sort and Deduplicate
    entities.sort_unstable();
    entities.dedup();

    for entity in entities.iter() {
        let min_threshold: f32 = rng.random::<f32>() / 10.0 / video_quality;
        if let Ok((
            _entity_id,
            pos,
            mat,
            mut vis,
            o_behavior,
            mut o_spectral_influence,
            o_hover,
            o_ethereal,
            o_ecto_vis,
            o_spectral_clarity,
            (o_light_sens, o_map_color, o_miasma, o_alpha_mod, o_emissive),
            is_locally_owned,
        )) = qt2.get_mut(*entity)
        {
            if !is_locally_owned {
                // Temporary debug log for remote entities
                // warn!("Processing remote entity: {:?}", _entity_id);
            }
            // --- Per-Entity Spectral & Visual Processing ---
            // This is the core 'flavor' of the investigation mechanics.
            // Objects react differently to UV, Red, and IR light, sometimes 'charging'
            // or glowing based on their paranormal properties.
            let on_hover = o_hover
                .map(|x| x.is_hovered && mouse_visibility.is_visible)
                .unwrap_or_default();
            let mut opacity: f32 = 1.0;

            let sample_pos = resolve_tile_sample_position(*pos, o_behavior);
            let sample_bpos = sample_pos.to_board_position_size(bf.map_size);
            let tile_bpos = pos.to_board_position_size(bf.map_size);

            let sample_visibility = vf.visibility_field[sample_bpos.ndidx()].clamp(0.0, 1.0);

            // Hide interior props from outside viewers.
            // If the entity is on a wall tile but is NOT a wall or a door itself,
            // we determine if the player is looking at it from the "outside"
            // (the exterior facing of the wall) based on geographic coordinates.
            let mut final_visibility = sample_visibility;
            if !is_preview
                && !o_behavior
                    .map(|b| b.p.is_wall || b.p.is_door)
                    .unwrap_or(false)
            {
                let cf = &bcf.0[tile_bpos.ndidx()];
                if !cf.player_free && !cf.see_through {
                    // It sits exactly on an opaque/vision-blocking wall tile
                    match cf.wall_orientation {
                        Orientation::XAxis => {
                            // Wall separates Inside (-Y) from Outside (+Y).
                            // Unhaunter `y` is inverted, so `player.y < tile_bpos.y` means Player is Outside.
                            if player_bpos.y < tile_bpos.y {
                                final_visibility = 0.0;
                            }
                        }
                        Orientation::YAxis => {
                            // Wall separates Inside (-X) from Outside (+X).
                            if player_bpos.x > tile_bpos.x {
                                final_visibility = 0.0;
                            }
                        }
                        Orientation::Both => {
                            if player_bpos.y < tile_bpos.y || player_bpos.x > tile_bpos.x {
                                final_visibility = 0.0;
                            }
                        }
                        Orientation::None => {}
                    }
                }
            }

            if let Some(behavior) = o_behavior {
                if !is_preview && behavior.p.display.auto_hide {
                    // Make big objects semitransparent when the player is behind them
                    const MAX_DIST: f32 = 8.0;
                    let dist = pos.distance(&player_pos);
                    if dist < MAX_DIST {
                        let delta_z = perspective::to_screen_coord(*pos).z
                            - perspective::to_screen_coord(player_pos).z;
                        if delta_z > 0.0 {
                            opacity = 0.1;
                        }
                    }
                }
            } else {
                opacity = (final_visibility * 1.5).clamp(0.0001, 1.0);
            }

            // Use a margin (that should be baked on the map) to avoid negative access.
            if sample_bpos.x < 2 || sample_bpos.y < 2 {
                continue;
            }

            let mut lux_c;
            let vis_c = sampler.f_vis(final_visibility);

            // Corner offsets correspond to tile intersections.
            // In our isometric perspective (PERSPECTIVE_X/Y in perspective.rs):
            // (+0.5, +0.5) -> Screen Right
            // (-0.5, -0.5) -> Screen Left
            // (-0.5, +0.5) -> Screen Top
            // (+0.5, -0.5) -> Screen Bottom
            let (mut lux_right, vis_right, mut color_right, ld_right) = sampler
                .fpos_sampling_corner(
                    sample_pos
                        + Direction {
                            dx: 0.5,
                            dy: 0.5,
                            dz: 0.0,
                        },
                    o_light_sens,
                );
            let (mut lux_left, vis_left, mut color_left, ld_left) = sampler.fpos_sampling_corner(
                sample_pos
                    + Direction {
                        dx: -0.5,
                        dy: -0.5,
                        dz: 0.0,
                    },
                o_light_sens,
            );
            let (mut lux_top, vis_top, mut color_top, ld_top) = sampler.fpos_sampling_corner(
                sample_pos
                    + Direction {
                        dx: -0.5,
                        dy: 0.5,
                        dz: 0.0,
                    },
                o_light_sens,
            );
            let (mut lux_bot, vis_bot, mut color_bot, ld_bot) = sampler.fpos_sampling_corner(
                sample_pos
                    + Direction {
                        dx: 0.5,
                        dy: -0.5,
                        dz: 0.0,
                    },
                o_light_sens,
            );

            let ((mut r, mut g, mut b), _raw, light_data) = sampler
                .fpos_gamma_color(sample_pos, o_light_sens.is_some())
                .unwrap_or(((1.0, 1.0, 1.0), (1.0, 1.0, 1.0), LightData::UNIT_VISIBLE));
            if let Some(ls) = o_light_sens {
                r = (r + ls.bias).max(0.05);
                g = (g + ls.bias).max(0.05);
                b = (b + ls.bias).max(0.05);
            }

            let dt = time.delta_secs();

            // Update spectral charges if the entity has SpectralInfluence
            if let Some(ref mut si) = o_spectral_influence {
                update_spectral_influence(si, &light_data, dt);
            }
            let sp = SpectralParams::from(o_spectral_influence.as_deref());

            let res = sampler.apply_spectral_modulation(&mut r, &mut g, &mut b, &light_data, &sp);
            lux_c = (res / 10.0).tanh() * 10.0;

            let process_corner = |lux: &mut f32, color: &mut Color, ld: &LightData| {
                let srgba = color.to_srgba();
                let (mut cr, mut cg, mut cb) = (srgba.red, srgba.green, srgba.blue);
                *lux = sampler.apply_spectral_modulation(&mut cr, &mut cg, &mut cb, ld, &sp);
                *color = Color::srgb(cr, cg, cb);
            };

            process_corner(&mut lux_right, &mut color_right, &ld_right);
            process_corner(&mut lux_left, &mut color_left, &ld_left);
            process_corner(&mut lux_top, &mut color_top, &ld_top);
            process_corner(&mut lux_bot, &mut color_bot, &ld_bot);

            let ld = light_data.normalize();

            if let Some(behavior) = o_behavior
                && behavior.p.movement.walkable
            {
                lightdata_map.insert(sample_bpos.clone(), light_data);
            }
            let max_color = r.max(g).max(b).max(0.2);
            let mut src_color_base = Color::srgb(r / max_color, g / max_color, b / max_color);
            let mut smooth_f: f32;
            let mut smooth_a: f32 = 1.0;

            let is_tile = o_behavior.is_some();
            if is_tile {
                // Tiles DO NOT need instant synchronization to avoid seams between neighbors. It is fine.
                smooth_f = 0.5;
            } else {
                // Players and characters need smoother color transitions than tiles
                smooth_f = 3.0;
            }
            let map_color = o_map_color
                .map(|x| x.color)
                .unwrap_or(Color::LinearRgba(LinearRgba::rgb(1.0, 1.0, 1.0)));

            if let Some(ethereal) = o_ethereal {
                smooth_f = 299.0 / 3.0;
                smooth_a = 199.0 / 3.0;
                if ethereal.warning_active {
                    src_color_base = lerp_color(
                        css::RED.into(),
                        css::ALICE_BLUE.into(),
                        ethereal.warning_intensity.clamp(0.0, 1.0),
                    );
                } else if ethereal.threat_active {
                    src_color_base = lerp_color(
                        css::RED.into(),
                        css::ALICE_BLUE.into(),
                        ethereal.threat_calm_mix.clamp(0.0, 1.0),
                    );
                }
            }

            if let Some(_ecto) = o_ecto_vis {
                smooth_f = 99.0;
                smooth_a = 99.0;
            }

            let occlusion = o_behavior
                .map(|b| b.obsolete_occlusion_type())
                .unwrap_or(Orientation::None);
            match occlusion {
                Orientation::None => {}
                Orientation::XAxis => {
                    lux_top = lux_c;
                    lux_bot = lux_c;
                }
                Orientation::YAxis => {
                    lux_right = lux_c;
                    lux_left = lux_c;
                }
                Orientation::Both => {
                    lux_top = lux_c;
                    lux_bot = lux_c;
                    lux_right = lux_c;
                    lux_left = lux_c;
                }
            }
            opacity = opacity.min(final_visibility * 2.0).clamp(0.0, 1.0);
            let mut new_mat = materials1.get(&mat.0).unwrap().clone();
            let orig_mat = new_mat.clone();

            // remove brightness calculation for main tile:
            let mut dst_color = src_color_base;

            // Cyan-tinted wet-ground darkening & sheen on open-sky exterior floors.
            if wetness > 0.01
                && o_behavior.is_some_and(|b| b.p.is_floor)
                && extras.weather_exposure.as_deref().is_some_and(|ex| {
                    ex.is_open_sky(tile_bpos.x as i32, tile_bpos.y as i32, tile_bpos.z as i32)
                })
            {
                let direct_lux_factor = (lux_c / 0.8).clamp(0.0, 1.0);
                apply_wet_ground_modulation(&mut dst_color, wetness, direct_lux_factor);
            }

            let difficulty_val = &difficulty.0;

            if let Some(am) = o_alpha_mod {
                apply_alpha_modulator_visuals(am, elapsed, &mut opacity);
            }

            if let Some(ethereal) = o_ethereal.filter(|e| !e.warning_active && !e.threat_active) {
                apply_ethereal_visuals(
                    ethereal,
                    o_spectral_clarity,
                    &ld,
                    difficulty_val,
                    elapsed,
                    &mut opacity,
                    &mut dst_color,
                );
            }

            if let Some(_ecto) = o_ecto_vis.filter(|e| e.use_breach_curve) {
                apply_ecto_visuals(
                    &ld,
                    difficulty_val,
                    elapsed,
                    &mut opacity,
                    &mut dst_color,
                    final_visibility,
                    &mut rng,
                );
            }

            if let Some(_miasma_sprite) = o_miasma {
                apply_miasma_pressure(pos, miasma, bf, &mut opacity);
            }

            if let Some(emissive) = o_emissive {
                apply_emissive_visuals(
                    emissive,
                    &light_data,
                    elapsed,
                    final_visibility,
                    &mut dst_color,
                );
            }

            if let Some(si) = o_spectral_influence.as_deref() {
                apply_uv_visuals(si, &ld, final_visibility, &mut opacity, &mut dst_color);
                apply_ir_visuals(si, &light_data, final_visibility, &mut opacity);
            }

            if !is_tile {
                let mc = map_color.to_linear().to_vec4();
                let sc = dst_color.to_linear().to_vec4();
                dst_color = LinearRgba::from_vec4(mc * sc * 0.9 + mc * 0.1).into();
            }
            let prev_a = new_mat.data.color.alpha();
            dst_color.set_alpha(step_alpha_clamped(
                opacity,
                prev_a,
                smooth_a,
                o_behavior.is_none(),
                map_color.alpha(),
            ));

            new_mat.data.ambient_color = if is_preview
                && o_behavior.is_some_and(|b| !b.p.is_wall && b.p.movement.walkable)
            {
                let shadow_w = (1.0 - (lux_c / 0.5).clamp(0.0, 1.0)).powi(2);
                LinearRgba::new(0.007 * shadow_w, 0.011 * shadow_w, 0.022 * shadow_w, 0.0)
            } else {
                Color::NONE.into()
            };

            let tint_comp = (1.0 - src_color_base.luminance()).clamp(0.0, 1.0);
            let is_very_low =
                video_settings.quality == unsettings_core::video::VideoQuality::VeryLow;
            let smooth_f = if is_tile && (lightning_active || *force_refresh_frames > 0) {
                0.0
            } else if is_tile && is_very_low {
                0.2
            } else {
                prev_a + 0.3 + smooth_f
            };

            let gamma_mean = |a: f32, b: f32, tc: f32| {
                let raw_gamma = sampler.calc_gamma(b, tc);
                let target_gamma = if is_preview {
                    preview_soft_gamma(raw_gamma)
                } else {
                    raw_gamma
                };
                (a * smooth_f + target_gamma) / (1.0 + smooth_f)
            };

            let color_mean = |a: LinearRgba, b: LinearRgba| -> LinearRgba {
                let target_b = if is_preview { preview_soft_color(b) } else { b };
                let a_v = a.to_vec4();
                let b_v = target_b.to_vec4();
                LinearRgba::from_vec4((a_v * smooth_f + b_v) / (1.0 + smooth_f))
            };

            // Mapping to vertices:
            // gtl (Top): Logic (0.5, -0.5)
            // gtr (Right): Logic (0.5, 0.5)
            // gbl (Left): Logic (-0.5, -0.5)
            // gbr (Bottom): Logic (-0.5, 0.5)

            // For tiles, we use a neutral tint_comp for corners to ensure neighbors agree on the value.
            let corner_tc = if is_tile { 0.5 } else { tint_comp };

            new_mat.data.gamma = gamma_mean(new_mat.data.gamma, lux_c, tint_comp);
            if is_tile {
                new_mat.data.gtl = gamma_mean(new_mat.data.gtl, lux_top, corner_tc);
                new_mat.data.gtr = gamma_mean(new_mat.data.gtr, lux_right, corner_tc);
                new_mat.data.gbl = gamma_mean(new_mat.data.gbl, lux_left, corner_tc);
                new_mat.data.gbr = gamma_mean(new_mat.data.gbr, lux_bot, corner_tc);

                let new_c_c =
                    sampler.calc_rgba(lux_c, vis_c, None, dst_color, is_tile, map_color.alpha());
                let new_c_tl = sampler.calc_rgba(
                    lux_top,
                    vis_top,
                    Some(color_top),
                    dst_color,
                    is_tile,
                    map_color.alpha(),
                );
                let new_c_tr = sampler.calc_rgba(
                    lux_right,
                    vis_right,
                    Some(color_right),
                    dst_color,
                    is_tile,
                    map_color.alpha(),
                );
                let new_c_bl = sampler.calc_rgba(
                    lux_left,
                    vis_left,
                    Some(color_left),
                    dst_color,
                    is_tile,
                    map_color.alpha(),
                );
                let new_c_br = sampler.calc_rgba(
                    lux_bot,
                    vis_bot,
                    Some(color_bot),
                    dst_color,
                    is_tile,
                    map_color.alpha(),
                );

                new_mat.data.color = color_mean(new_mat.data.color, new_c_c);
                new_mat.data.ctl = color_mean(new_mat.data.ctl, new_c_tl);
                new_mat.data.ctr = color_mean(new_mat.data.ctr, new_c_tr);
                new_mat.data.cbl = color_mean(new_mat.data.cbl, new_c_bl);
                new_mat.data.cbr = color_mean(new_mat.data.cbr, new_c_br);
            } else {
                new_mat.data.gtl = new_mat.data.gamma;
                new_mat.data.gtr = new_mat.data.gamma;
                new_mat.data.gbl = new_mat.data.gamma;
                new_mat.data.gbr = new_mat.data.gamma;

                let new_c =
                    sampler.calc_rgba(lux_c, vis_c, None, dst_color, is_tile, map_color.alpha());

                new_mat.data.color = color_mean(new_mat.data.color, new_c);
                new_mat.data.color.alpha = new_c.alpha;
                new_mat.data.ctl = new_mat.data.color;
                new_mat.data.ctr = new_mat.data.color;
                new_mat.data.cbl = new_mat.data.color;
                new_mat.data.cbr = new_mat.data.color;
            }

            if on_hover {
                lux_c += 1.0;
                new_mat.data.ambient_color = Color::srgb(0.20, 0.20, 0.0).into();

                let mut h_color = new_mat.data.color.to_vec4();
                h_color.x = (h_color.x + 0.5).min(1.0);
                h_color.y = (h_color.y + 0.5).min(1.0);
                h_color.z *= 0.3;
                new_mat.data.color = LinearRgba::from_vec4(h_color);
                if !is_tile {
                    new_mat.data.ctl = new_mat.data.color;
                    new_mat.data.ctr = new_mat.data.color;
                    new_mat.data.cbl = new_mat.data.color;
                    new_mat.data.cbr = new_mat.data.color;
                }

                // We update gamma with the hover boost too
                new_mat.data.gamma = gamma_mean(new_mat.data.gamma, lux_c, tint_comp);
                if !is_tile {
                    new_mat.data.gtl = new_mat.data.gamma;
                    new_mat.data.gtr = new_mat.data.gamma;
                    new_mat.data.gbl = new_mat.data.gamma;
                    new_mat.data.gbr = new_mat.data.gamma;
                }
            }

            let draw_radius: Option<f32> = if is_preview {
                None
            } else {
                match video_settings.quality {
                    unsettings_core::video::VideoQuality::VeryLow => Some(7.0),
                    unsettings_core::video::VideoQuality::Low => Some(14.0),
                    _ => None,
                }
            };
            let outside_draw_radius =
                draw_radius.is_some_and(|r| pos.distance_zf(&player_pos, 6.0) > r);
            let outside_vf_very_low = !is_preview
                && video_settings.quality == unsettings_core::video::VideoQuality::VeryLow
                && ({
                    let bp = pos.to_board_position();
                    !bp.is_valid(bf.map_size) || vf.visibility_field[bp.ndidx()] <= 0.00001
                });
            let invisible = outside_draw_radius
                || outside_vf_very_low
                || (is_tile && new_mat.data.color.alpha() < 0.005)
                || o_behavior.map(|b| b.p.display.disable).unwrap_or_default();
            let new_vis = if invisible {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            };
            if new_vis != *vis {
                if invisible {
                    visible.remove(entity);
                } else {
                    visible.insert(entity.to_owned());
                }
                *vis = new_vis;
            } else if !invisible && !visible.contains(entity) {
                visible.insert(entity.to_owned());
            }
            // Sign-bit sentinel: negative opts VeryLow into the fast single-tap
            // WGSL path while preserving magnitude so switching VeryLow <->
            // Medium/High live restores pixel-perfect Native (+1.0) sampling.
            // Applied BEFORE `delta` so toggling quality while standing still
            // triggers `wants_write` immediately on static tiles.
            let base_upscale = new_mat.data.upscale_factor.abs();
            new_mat.data.upscale_factor = if is_very_low {
                -base_upscale
            } else {
                base_upscale
            };
            let delta = orig_mat.data.delta(&new_mat.data);
            let thr = 0.02;
            let auto_hide = o_behavior
                .map(|b| b.p.display.auto_hide)
                .unwrap_or_default();
            let wants_write = is_preview
                || exhale_animating
                || force_full_refresh
                || auto_hide
                || delta > thr + min_threshold
                || o_ethereal.is_some()
                || o_ecto_vis.is_some()
                || o_behavior.is_none();
            let is_slow_fade = o_ethereal.is_some() || o_ecto_vis.is_some();
            // Skip no-op writes: `get_mut` makes Bevy re-prepare the material
            // (new GPU buffer + bind group) even when nothing changed.
            // Slow-fading entities (Ethereal/EctoplasmVisuals) bypass the
            // epsilon skip so their small per-frame steps always converge.
            if wants_write && (is_slow_fade || !orig_mat.data.nearly_eq(&new_mat.data)) {
                let is_urgent = is_preview || exhale_animating || force_full_refresh;
                if use_write_budget && !is_urgent {
                    let age = budget_state.stale_age.entry(*entity).or_insert(0.0);
                    *age += budget_dt;
                    // Small frame-varying hash tie-breaker to avoid repeating patterns
                    let hash = entity.index_u32().wrapping_mul(2_654_435_761)
                        ^ (frame_count as u32).wrapping_mul(40_503);
                    let jitter = 1.0 + ((hash & 0x3ff) as f32 / 1024.0) * 0.05;
                    let score = delta.max(0.01) * *age * jitter;
                    deferred_writes.push((score, *entity, mat.0.clone(), new_mat.data));
                } else {
                    let mat = materials1.get_mut(&mat.0).unwrap();
                    mat.data = new_mat.data;
                    budget_state.stale_age.remove(entity);
                }
            } else if use_write_budget {
                budget_state.stale_age.remove(entity);
            }
        }
    }

    if !deferred_writes.is_empty() {
        let count = deferred_writes.len();
        if count > LOW_QUALITY_MAT_BUDGET {
            deferred_writes
                .select_nth_unstable_by(LOW_QUALITY_MAT_BUDGET, |a, b| b.0.total_cmp(&a.0));
        }
        let limit = count.min(LOW_QUALITY_MAT_BUDGET);
        for (_score, entity, handle, data) in deferred_writes.into_iter().take(limit) {
            if let Some(mat) = materials1.get_mut(&handle) {
                mat.data = data;
            }
            budget_state.stale_age.remove(&entity);
        }
    }

    for (bpos, ld) in lightdata_map.into_iter() {
        lg.light_field[bpos.ndidx()].additional = ld;
    }

    measure.end_ms();
}

/// Preview-only soft-knee HDR gamma compression with a raised shadow floor so
/// unlit interiors stay readable and bright lights/white surfaces never clip.
fn preview_soft_gamma(gamma: f32) -> f32 {
    const FLOOR: f32 = 0.48;
    const CEIL: f32 = 1.24;
    const KNEE: f32 = 1.40;
    let g = gamma.max(0.0);
    FLOOR + (CEIL - FLOOR) * (g / (g + KNEE))
}

/// Preview-only shadow tint softener: keeps warm light colors untouched while
/// lifting deep cool shadows from crushed cyan toward soft slate-blue.
fn preview_soft_color(c: LinearRgba) -> LinearRgba {
    let r = c.red.max(c.blue * 0.38);
    let g = c.green.max(c.blue * 0.56);
    LinearRgba::new(r, g, c.blue, c.alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wet_ground_darkens_warm_channels_and_adds_cyan_sheen_under_direct_light() {
        let mut dry = Color::srgb(0.60, 0.60, 0.60);
        apply_wet_ground_modulation(&mut dry, 0.0, 1.0);
        let d = dry.to_srgba();
        assert!((d.red - 0.60).abs() < 1e-5);

        let mut wet_shadow = Color::srgb(0.60, 0.60, 0.60);
        apply_wet_ground_modulation(&mut wet_shadow, 1.0, 0.0);
        let ws = wet_shadow.to_srgba();
        assert!(ws.red < ws.green && ws.green < ws.blue);
        assert!(ws.red < 0.54);

        let mut wet_lit = Color::srgb(0.60, 0.60, 0.60);
        apply_wet_ground_modulation(&mut wet_lit, 1.0, 1.0);
        let wl = wet_lit.to_srgba();
        assert!(wl.blue > ws.blue + 0.07);
        assert!(wl.green > ws.green + 0.05);
        assert!(wl.blue > wl.green && wl.green > wl.red);
    }
}
