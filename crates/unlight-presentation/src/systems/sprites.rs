use bevy::color::palettes::css;
use bevy::prelude::*;
use bevy_persistent::Persistent;
use rand::RngExt;
use unboard_core::components::mapcolor::MapColor;
use unboard_core::entity::MapTileSprite;
use unboard_core::resources::visibility_data::VisibilityData;
use uncommon_app_core::random_seed;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use unfog_core::components::MiasmaSprite;
use ungear_core::components::playergear::PlayerGear;
use ungearitems_core::components::salt::UVReactive;
use unghost_core::components::presentation::spectral::SpectralClarity;
use unlight_core::color_utils::lerp_color;
use unlight_core::components::LightSensitive;
use unlight_core::flashlight::ActiveFlashlights;
use unlight_core::resources::exhale_light::{ExhaleLightPulse, ExhaleLightPulses};
use unlight_core::resources::light_grid::LightGrid;
use unlight_core::spectral::SpectralInfluence;
use unlight_core::types::light::LightData;
use unmetrics_core::metrics::SendMetric;
use unmission_core::resources::HauntingClearedState;
use unplayer_core::components::MainPlayer;
use unrender_std::components::visuals::{
    AlphaModulator, EctoplasmVisuals, Emissive, Ethereal, ShadowCaster,
};
use unrender_std::custom_material1::{CustomMaterial1, linear_nearly_eq};
use unsettings_core::video::VideoSettings;
use unspatial_core::position::Position;

use crate::definitions::GridResources;
use crate::metrics;
use crate::sampler::{LightingSampler, SpectralParams};
use crate::visuals::{
    apply_alpha_modulator_visuals, apply_ecto_visuals, apply_emissive_visuals,
    apply_ethereal_visuals, apply_ir_visuals, apply_miasma_cloud_visuals, apply_uv_visuals,
    update_spectral_influence,
};

pub(crate) fn highlight_placement_tiles_system(
    qp: Query<(&Position, &PlayerGear, Has<MainPlayer>)>,
    mut tile_sprites: Query<
        (&Position, &mut Sprite),
        (
            With<MapTileSprite>,
            Without<Ethereal>,
            Without<ShadowCaster>,
        ),
    >,
) {
    let Some((p_pos, player_gear, _)) = qp.iter().find(|x| x.2) else {
        return;
    };
    if player_gear.held_item.is_none() {
        return;
    }

    // Only highlight if the player is holding an object
    let target_tile = p_pos.to_board_position();
    for (tile_pos, mut sprite) in tile_sprites.iter_mut() {
        if tile_pos.to_board_position() == target_tile {
            // Adjust highlight color and intensity as needed
            let highlight_color = Color::srgba(0.0, 1.0, 0.0, 0.3);
            sprite.color = lerp_color(sprite.color, highlight_color, 0.5);
        }
    }
}

/// System to apply lighting and visual effects to all game sprites.
#[expect(clippy::type_complexity)]
pub(crate) fn apply_lighting_to_sprites_system(
    mut qt: Query<
        (
            Entity,
            &Position,
            Option<&mut Sprite>,
            Option<&MeshMaterial2d<CustomMaterial1>>,
            Option<&mut SpectralInfluence>,
            Option<&Ethereal>,
            Option<&EctoplasmVisuals>,
            Option<&SpectralClarity>,
            (
                Option<&LightSensitive>,
                Option<&ShadowCaster>,
                Option<&MapColor>,
                Option<&UVReactive>,
                Option<&MiasmaSprite>,
                Option<&AlphaModulator>,
                Option<&Emissive>,
            ),
        ),
        (
            Without<MapTileSprite>,
            Without<unrender_std::weather_art::WeatherWorldVisual>,
        ),
    >,
    mut materials1: ResMut<Assets<CustomMaterial1>>,
    active_flashlights: Res<ActiveFlashlights>,
    lg: If<Res<LightGrid>>,
    grids: GridResources,
    q_vf: Query<&VisibilityData, With<MainPlayer>>,
    difficulty: Res<CurrentDifficulty>,
    time: Res<Time>,
    video_settings: Res<Persistent<VideoSettings>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    exhale_pulses: Option<Res<ExhaleLightPulses>>,
    preview_render: Option<Res<crate::plugin::PreviewFullMapRender>>,
    room_topology: Option<Res<unboard_core::resources::roomdb::RoomTopology>>,
    weather_exposure: Option<Res<unboard_core::resources::weather_exposure::TileWeatherExposure>>,
) {
    let Ok(vf) = q_vf.single() else {
        return;
    };
    if vf.visibility_field.is_empty() {
        return;
    }
    let measure = metrics::APPLY_LIGHTING_SPRITES.time_measure();
    let bf = &grids.bf;
    if bf.map_size.0 == 0 || vf.visibility_field.dim() != bf.map_size {
        return;
    }
    let miasma = &grids.miasma;
    let miasma_config = &grids.miasma_config;
    let quality_factor = video_settings.quality.to_quality_factor3();
    let elapsed = time.elapsed_secs();
    let dt = time.delta_secs();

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

    let sampler = LightingSampler::new(&active_flashlights.list, bf, &lg, vf, &difficulty.0)
        .with_exhale(exhale_env, pulses_slice)
        .with_weather(room_topology.as_deref(), weather_exposure.as_deref());

    let mut rng = random_seed::rng();

    for (
        _entity,
        pos,
        o_sprite,
        o_mat,
        mut o_spectral_influence,
        o_ethereal,
        o_ecto_vis,
        o_spectral_clarity,
        (o_light_sens, o_shadow_caster, o_color, uv_reactive, o_miasma, o_alpha_mod, o_emissive),
    ) in qt.iter_mut()
    {
        let sprite_color = if let Some(sprite) = o_sprite.as_ref() {
            sprite.color
        } else if let Some(mat_handle) = o_mat {
            materials1
                .get(&mat_handle.0)
                .map(|m| Color::from(m.data.color))
                .unwrap_or(Color::WHITE)
        } else {
            continue;
        };
        // Reduce the chances of refreshing the sprite color by the quality setting
        if preview_render.is_none()
            && !exhale_animating
            && rng.random_range(0.0..2.0) > quality_factor
        {
            continue;
        }
        let bpos = pos.to_board_position_size(bf.map_size);
        let map_color = o_color.map(|x| x.color).unwrap_or_default();
        let visibility: f32 = vf.visibility_field[bpos.ndidx()].clamp(0.0, 1.0);
        let mut opacity: f32 = map_color.alpha() * visibility;
        opacity = (opacity.powf(0.5) * 2.0 - 0.1).clamp(0.0001, 1.0);

        let ((mut r, mut g, mut b), _raw, ld_abs) = sampler
            .fpos_gamma_color(*pos, o_light_sens.is_some())
            .unwrap_or(((1.0, 1.0, 1.0), (1.0, 1.0, 1.0), LightData::UNIT_VISIBLE));

        if let Some(light_sens) = o_light_sens {
            r = (r + light_sens.bias).max(0.05);
            g = (g + light_sens.bias).max(0.05);
            b = (b + light_sens.bias).max(0.05);
        }

        // Update spectral charges if the entity has SpectralInfluence
        if let Some(ref mut si) = o_spectral_influence {
            update_spectral_influence(si, &ld_abs, dt);
        }
        let sp = SpectralParams::from(o_spectral_influence.as_deref());

        sampler.apply_spectral_modulation(&mut r, &mut g, &mut b, &ld_abs, &sp);

        let ld = ld_abs.normalize();

        let mut dst_color = Color::srgb(r, g, b);

        // Apply MapColor as a multiplicative tint (Albedo)
        if let Some(map_color) = o_color {
            let mcl = map_color.color.to_linear();
            let mut dcl = dst_color.to_linear();
            dcl.red *= mcl.red;
            dcl.green *= mcl.green;
            dcl.blue *= mcl.blue;
            dst_color = dcl.into();
        }

        let smooth_a: f32 = quality_factor;

        if let Some(uv_react) = uv_reactive {
            let uv_react = uv_react.0 * visibility;
            dst_color = lerp_color(
                dst_color,
                css::GREEN.into(),
                (ld.ultraviolet * uv_react).max(0.0).sqrt(),
            );
            // Multiplier for fluorescence
            let mut srgba = dst_color.to_srgba();
            let l = (srgba.red + srgba.green + srgba.blue) / 3.0;
            let boost = ld.ultraviolet * uv_react * 5.0;
            srgba.red += boost * l;
            srgba.green += boost * l;
            srgba.blue += boost * l;
            dst_color = srgba.into();
        }

        if let Some(si) = o_spectral_influence.as_deref() {
            apply_uv_visuals(si, &ld, visibility, &mut opacity, &mut dst_color);
            apply_ir_visuals(si, &ld_abs, visibility, &mut opacity);
        }

        if let Some(am) = o_alpha_mod {
            apply_alpha_modulator_visuals(am, elapsed, &mut opacity);
        }

        if let Some(emissive) = o_emissive {
            apply_emissive_visuals(emissive, &ld_abs, elapsed, visibility, &mut dst_color);
        }

        let difficulty_val = &difficulty.0;

        if let Some(ethereal) = o_ethereal {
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
                vf.visibility_field[bpos.ndidx()],
                &mut rng,
            );
        }

        if let Some(miasma_sprite) = o_miasma {
            apply_miasma_cloud_visuals(
                miasma_sprite,
                pos,
                &ld,
                miasma,
                miasma_config,
                quality_factor,
                &mut dst_color,
                &mut opacity,
            );
        }
        let visibility2 = visibility * visibility;
        let mut dcl = dst_color.to_linear();
        if preview_render.is_some() {
            // Soft-knee Reinhard highlight compression + subtle dark slate-blue shadow floor
            let reinhard = |c: f32| c.max(0.0) / (1.0 + c.max(0.0) * 0.65);
            let mcl = o_color
                .map(|mc| mc.color.to_linear())
                .unwrap_or(LinearRgba::WHITE);
            dcl.red = reinhard(dcl.red).max(0.012 * mcl.red);
            dcl.green = reinhard(dcl.green).max(0.018 * mcl.green);
            dcl.blue = reinhard(dcl.blue).max(0.032 * mcl.blue);
        }
        let is_hunting = o_ethereal
            .map(|e| e.warning_active || e.threat_active)
            .unwrap_or(false);
        if !is_hunting {
            dcl.red *= visibility2;
            dcl.green *= visibility2;
            dcl.blue *= visibility2;
        }
        dst_color = dcl.into();

        let old_a = (sprite_color.alpha()).clamp(0.0001, 1.0);
        dst_color.set_alpha(
            ((opacity + old_a * smooth_a) / (smooth_a + 1.0)).clamp(0.0, 1.0) * map_color.alpha(),
        );

        let src_linear = sprite_color.to_linear();
        let dst_linear = dst_color.to_linear();
        let f = if o_shadow_caster.is_some() {
            0.01
        } else {
            0.11
        };
        let smooth_color = LinearRgba::from_vec4(
            (src_linear.to_vec4() * (1.0 - f) + dst_linear.to_vec4() * f)
                .clamp(Vec4::ZERO, Vec4::ONE),
        );
        // Skip no-op writes: touching the sprite/material marks it changed, and
        // for `CustomMaterial1` that forces a full GPU re-prepare every frame.
        // Compare against the (clamped) target, not the smoothed step, so slow
        // easing (f = 0.01) still converges fully instead of freezing early.
        let target_linear =
            LinearRgba::from_vec4(dst_linear.to_vec4().clamp(Vec4::ZERO, Vec4::ONE));
        if linear_nearly_eq(src_linear, target_linear) {
            continue;
        }
        if let Some(mut sprite) = o_sprite {
            sprite.color = smooth_color.into();
        } else if let Some(mat_handle) = o_mat
            && let Some(mat) = materials1.get_mut(&mat_handle.0)
        {
            mat.data.color = smooth_color;
        }
    }
    measure.end_ms();
}
