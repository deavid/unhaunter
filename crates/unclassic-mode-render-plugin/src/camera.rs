use bevy::{
    camera::{ClearColorConfig, ScalingMode, visibility::RenderLayers},
    prelude::*,
    ui::IsDefaultUiCamera,
};
use bevy_persistent::Persistent;
use unboard_core::entity::MapTileSprite;
use unclassic_mode_core::components::GCameraArena;
use uncommon_states_core::UIContextState;
use uninput_core::states::InGameUiState;
use unlocomotion_core::components::PlayerLocomotionState;
use unpicking_core::picking::CustomSpritePickingCamera;
use unplayer_core::components::MainPlayer;
use unsettings_core::controls::ControlKeys;
use unsettings_core::game::GameplaySettings;
use unsettings_core::video::{VideoQuality, VideoSettings};
use unspatial_core::direction::Direction;
use unspatial_core::perspective;
use unspatial_core::viewpoint::ActiveViewpoint;

/// Dedicated full-screen UI-only overlay camera paired with `GCameraArena` so scissoring
/// `GCameraArena`'s `Camera.viewport` (e.g. for the Truck `Camera Feed` cutout) never clips Bevy UI.
#[derive(Component, Debug)]
pub(crate) struct GCameraArenaUi;

/// Lower-order full-screen clear camera active only when `GCameraArena` uses a scissored
/// `Camera.viewport` so outer margins and semi-transparent UI panels never show stale swapchain
/// pixels. Renders zero world layers (`RenderLayers::none()`).
#[derive(Component, Debug)]
pub(crate) struct GCameraArenaClear;

fn setup(
    mut commands: Commands,
    qc: Query<
        Entity,
        Or<(
            With<GCameraArena>,
            With<GCameraArenaUi>,
            With<GCameraArenaClear>,
        )>,
    >,
) {
    // Despawn old cameras if they exist
    for cam in qc.iter() {
        commands.entity(cam).despawn();
    }

    // Full-screen clear camera behind scissored GCameraArena (active only when viewport is Some)
    commands.spawn((
        Camera2d,
        Camera {
            order: -1,
            is_active: false,
            clear_color: ClearColorConfig::Custom(Color::srgb(0.049, 0.056, 0.071)),
            ..default()
        },
        RenderLayers::none(),
        GCameraArenaClear,
    ));

    // 2D orthographic camera - Arena (world layer, order 0)
    let mut projection = OrthographicProjection::default_2d();
    projection.scaling_mode = ScalingMode::FixedVertical {
        viewport_height: 224.0,
    };
    commands
        .spawn((
            Camera2d,
            Camera {
                order: 0,
                ..default()
            },
        ))
        .insert(Projection::Orthographic(projection))
        .insert(GCameraArena)
        .insert(Direction::zero())
        .insert(CustomSpritePickingCamera);

    // Full-screen UI-only overlay camera (draws zero world layers, all InGame/Truck UI at order 1)
    commands.spawn((
        Camera2d,
        Camera {
            order: 1,
            clear_color: ClearColorConfig::None,
            ..default()
        },
        IsDefaultUiCamera,
        RenderLayers::none(),
        GCameraArenaUi,
    ));
}

fn step_camera_follow(
    translation: &mut Vec3,
    cam_dir: &mut Direction,
    mut ref_point: Vec3,
    dt: f32,
) {
    if !ref_point.is_finite() {
        return;
    }
    if !translation.is_finite() {
        translation.x = ref_point.x;
        translation.y = ref_point.y;
        *cam_dir = Direction::zero();
        return;
    }
    if !cam_dir.to_vec3().is_finite() {
        *cam_dir = Direction::zero();
    }

    ref_point.z = translation.z;
    let mut delta = ref_point - *translation;
    delta.z = 0.0;
    let f_strength: f32 = 0.05;
    if delta.length_squared() <= 1e-6 {
        let damp = 1.0 / (1.0 + f_strength * dt);
        cam_dir.dx *= damp;
        cam_dir.dy *= damp;
        cam_dir.dz = 0.0;
        if cam_dir.to_vec3().length_squared() <= 1e-8 {
            *cam_dir = Direction::zero();
        }
        *translation += cam_dir.to_vec3() * dt;
        return;
    }

    let dist = (delta.length() - 1.0).max(0.00001);
    const RED: f32 = 120.0 * 2.0;
    const MEAN_DIST: f32 = 120.0 / 15.0;
    const MAX_DIST: f32 = 1000.0;
    let strength = ((dist.min(MAX_DIST) / MEAN_DIST).powf(1.4) * MEAN_DIST) / RED
        * (delta.dot(cam_dir.to_vec3()).clamp(0.2, 1.0));
    let vector = delta.normalize_or_zero() * strength;
    cam_dir.dx = (cam_dir.dx + vector.x * f_strength * dt) / (1.0 + f_strength * dt);
    cam_dir.dy = (cam_dir.dy + vector.y * f_strength * dt) / (1.0 + f_strength * dt);
    cam_dir.dz = (cam_dir.dz + vector.z * f_strength * dt) / (1.0 + f_strength * dt);

    *translation += cam_dir.to_vec3() * dt;
}

fn camera_follow_system(
    game_state: Res<State<InGameUiState>>,
    keyboard_input: Res<ButtonInput<KeyCode>>,
    active_vp: Option<Res<ActiveViewpoint>>,
    mut camera: Query<(&mut Transform, &mut Direction), With<GCameraArena>>,
    pc: Query<(&PlayerLocomotionState, &Transform), (Without<GCameraArena>, With<MainPlayer>)>,
    q_remote: Query<
        (&Transform, Option<&PlayerLocomotionState>),
        (Without<GCameraArena>, Without<MainPlayer>),
    >,
    time: Res<Time>,
    game_settings: Res<Persistent<GameplaySettings>>,
    control_settings: Res<Persistent<ControlKeys>>,
    mut warn_count: Local<u32>,
    mut last_vp_gen: Local<Option<u64>>,
    mut last_remote_sample: Local<Option<(Entity, Vec3)>>,
    mut remote_vel_smooth: Local<Vec3>,
) {
    let in_game = *game_state.get() == InGameUiState::Running;
    let Ok((mut transform, mut cam_dir)) = camera.single_mut() else {
        *warn_count += 1;
        if *warn_count > 60 {
            warn!("Camera error - Camera not found (or too many)");
            *warn_count = 0;
        }
        return;
    };

    let vp_remote = active_vp.as_deref().filter(|v| v.is_remote_feed());
    let cur_gen = active_vp.as_deref().map(|v| v.generation);
    let gen_changed = cur_gen != *last_vp_gen;
    *last_vp_gen = cur_gen;

    const CAMERA_AHEAD_FACTOR: f32 = 0.11 / 1.8;
    let raw_dt = time.delta_secs();
    let dt = raw_dt * 60.0;

    let (ref_point, is_remote) = if let Some(vp) = vp_remote {
        let (mut p, loco_opt) = match vp.entity.and_then(|e| q_remote.get(e).ok()) {
            Some((t, loco)) => (t.translation, loco),
            None => {
                let sc = perspective::to_screen_coord(vp.position);
                (Vec3::new(sc.x, sc.y, transform.translation.z), None)
            }
        };
        // Apply the same vertical framing and velocity look-ahead prediction as MainPlayer so
        // remote Bodycams lead ahead of moving teammates instead of trailing sluggishly behind.
        if let Some(ent) = vp.entity {
            if let Some(loco) = loco_opt {
                let sc_dir = perspective::direction_to_screen_coord(loco.movement);
                p.x += sc_dir.x * CAMERA_AHEAD_FACTOR;
                p.y += sc_dir.y * CAMERA_AHEAD_FACTOR;
                *remote_vel_smooth = Vec3::ZERO;
            } else {
                let inst_vel = match *last_remote_sample {
                    Some((prev_ent, prev_pos)) if prev_ent == ent && raw_dt > 1e-4 => {
                        ((p - prev_pos) / raw_dt).clamp_length_max(250.0)
                    }
                    _ => Vec3::ZERO,
                };
                if gen_changed {
                    *remote_vel_smooth = Vec3::ZERO;
                } else {
                    let alpha = (raw_dt * 8.0).clamp(0.0, 1.0);
                    *remote_vel_smooth = remote_vel_smooth.lerp(inst_vel, alpha);
                }
                // Roughly match CAMERA_AHEAD_FACTOR in screen-space units per second.
                const SCREEN_VEL_AHEAD_SECS: f32 = 0.25;
                p.x += remote_vel_smooth.x * SCREEN_VEL_AHEAD_SECS;
                p.y += remote_vel_smooth.y * SCREEN_VEL_AHEAD_SECS;
            }
            *last_remote_sample = Some((ent, p));
        } else {
            *last_remote_sample = None;
            *remote_vel_smooth = Vec3::ZERO;
        }
        (p, true)
    } else {
        *last_remote_sample = None;
        *remote_vel_smooth = Vec3::ZERO;
        let Ok((player_loco, p_transform)) = pc.single() else {
            *warn_count += 1;
            if *warn_count > 60 {
                warn!("Camera error - Player not found (or too many)");
                *warn_count = 0;
            }
            return;
        };
        let mut p = p_transform.translation;
        // Move the reference point a bit up since we have the UI on the bottom, so the player is better centered on the remaining available space.
        p.y -= 10.0;
        let sc_dir = perspective::direction_to_screen_coord(player_loco.movement);
        p.y += 20.0 + sc_dir.y * CAMERA_AHEAD_FACTOR;
        p.x += sc_dir.x * CAMERA_AHEAD_FACTOR;
        (p, false)
    };
    *warn_count = 0;

    if gen_changed {
        transform.translation.x = ref_point.x;
        transform.translation.y = ref_point.y;
        *cam_dir = Direction::zero();
        return;
    }

    step_camera_follow(&mut transform.translation, &mut cam_dir, ref_point, dt);

    if in_game && !is_remote && game_settings.camera_controls.on() {
        if keyboard_input.pressed(control_settings.camera_right) {
            transform.translation.x += 2.0 * dt;
        }
        if keyboard_input.pressed(control_settings.camera_left) {
            transform.translation.x -= 2.0 * dt;
        }
        if keyboard_input.pressed(control_settings.camera_up) {
            transform.translation.y += 2.0 * dt;
        }
        if keyboard_input.pressed(control_settings.camera_down) {
            transform.translation.y -= 2.0 * dt;
        }
        if keyboard_input.pressed(KeyCode::NumpadAdd) {
            transform.scale.x /= 1.02_f32.powf(dt);
            transform.scale.y /= 1.02_f32.powf(dt);
        }
        if keyboard_input.pressed(KeyCode::NumpadSubtract) {
            transform.scale.x *= 1.02_f32.powf(dt);
            transform.scale.y *= 1.02_f32.powf(dt);
        }
    }
}
fn debug_tile_transforms(
    q_tiles: Query<
        (
            &MeshMaterial2d<unrender_std::custom_material1::CustomMaterial1>,
            &Visibility,
        ),
        With<MapTileSprite>,
    >,
    q_stages: Query<
        (),
        Or<(
            With<unmapload_core::hydration::HydrationStage<1>>,
            With<unmapload_core::hydration::HydrationStage<2>>,
            With<unmapload_core::hydration::HydrationStage<3>>,
            With<unmapload_core::hydration::HydrationStage<4>>,
        )>,
    >,
    materials: Res<Assets<unrender_std::custom_material1::CustomMaterial1>>,
    time: Res<Time>,
    mut timer: Local<f32>,
) {
    if *timer <= 0.0 {
        *timer = 5.0;
        let pending_count = q_stages.iter().count();
        let total_tiles = q_tiles.iter().count();

        // Collect alpha values for tiles that are not explicitly hidden (i.e. active/current-floor tiles).
        let alphas: Vec<f32> = q_tiles
            .iter()
            .filter(|(_, vis)| **vis != Visibility::Hidden)
            .filter_map(|(mat_handle, _)| materials.get(mat_handle))
            .map(|mat| mat.data.color.alpha)
            .collect();

        let active_count = alphas.len();

        if active_count == 0 {
            if total_tiles == 0 {
                trace!("DEBUG tiles: no tiles found. Pending hydration: {pending_count}");
            } else {
                trace!(
                    "DEBUG tiles: {total_tiles} total, 0 active (all hidden). Pending hydration: {pending_count}"
                );
            }
            return;
        }

        let mean = alphas.iter().copied().sum::<f32>() / active_count as f32;
        let variance = alphas.iter().map(|a| (a - mean).powi(2)).sum::<f32>() / active_count as f32;
        let std_dev = variance.sqrt();
        let min = alphas.iter().copied().fold(f32::INFINITY, f32::min);
        let max = alphas.iter().copied().fold(f32::NEG_INFINITY, f32::max);

        trace!(
            "DEBUG tiles: {active_count}/{total_tiles} active, alpha mean={mean:.3} ±{std_dev:.3} min={min:.3} max={max:.3}. Pending hydration: {pending_count}"
        );
    }
    *timer -= time.delta_secs();
}

fn sync_scissored_viewport_clear_camera(
    q_arena: Query<&Camera, (With<GCameraArena>, Without<GCameraArenaClear>)>,
    mut q_clear: Query<&mut Camera, (With<GCameraArenaClear>, Without<GCameraArena>)>,
) {
    let any_scissored = q_arena.iter().any(|c| c.viewport.is_some());
    for mut clear_cam in &mut q_clear {
        if clear_cam.is_active != any_scissored {
            clear_cam.is_active = any_scissored;
        }
    }
}

fn cleanup_clear_camera(mut commands: Commands, q_clear: Query<Entity, With<GCameraArenaClear>>) {
    for cam in &q_clear {
        commands.entity(cam).despawn();
    }
}

fn sync_camera_msaa_for_quality(
    mut commands: Commands,
    video_settings: Res<Persistent<VideoSettings>>,
    q_cams: Query<(Entity, Option<&Msaa>), With<Camera>>,
) {
    let want_off = video_settings.quality == VideoQuality::VeryLow;
    for (entity, msaa) in &q_cams {
        if want_off {
            if msaa != Some(&Msaa::Off) {
                commands.entity(entity).insert(Msaa::Off);
            }
        } else if msaa == Some(&Msaa::Off) {
            commands.entity(entity).remove::<Msaa>();
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<ActiveViewpoint>();
    app.add_systems(OnEnter(UIContextState::InGame), setup);
    app.add_systems(OnExit(UIContextState::InGame), cleanup_clear_camera);
    app.add_systems(PostUpdate, sync_camera_msaa_for_quality);
    app.add_systems(
        Update,
        (
            camera_follow_system.run_if(in_state(UIContextState::InGame)),
            debug_tile_transforms.run_if(in_state(UIContextState::InGame)),
        ),
    );
    app.add_systems(
        PostUpdate,
        sync_scissored_viewport_clear_camera.run_if(in_state(UIContextState::InGame)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_camera_follow_stays_finite_on_zero_delta_and_recovers_from_nan() {
        let target = Vec3::new(516.2, 42.4, 999.0);
        let mut translation = Vec3::new(516.2, 42.4, 100.0);
        let mut cam_dir = Direction::zero();

        // Stationary snap (exact zero delta) must NOT produce NaN.
        step_camera_follow(&mut translation, &mut cam_dir, target, 1.0);
        assert!(translation.is_finite());
        assert!(cam_dir.to_vec3().is_finite());
        assert_eq!(translation, Vec3::new(516.2, 42.4, 100.0));
        assert_eq!(cam_dir, Direction::zero());

        // Moving target advances smoothly and remains finite.
        step_camera_follow(
            &mut translation,
            &mut cam_dir,
            Vec3::new(540.0, 50.0, 0.0),
            1.0,
        );
        assert!(translation.is_finite());
        assert!(cam_dir.to_vec3().is_finite());
        assert!(translation.x > 516.2);

        // Poisoned NaN translation/velocity recovers cleanly onto ref_point.
        let mut bad_pos = Vec3::new(f32::NAN, f32::NAN, 100.0);
        let mut bad_dir = Direction {
            dx: f32::NAN,
            dy: f32::INFINITY,
            dz: 0.0,
        };
        step_camera_follow(&mut bad_pos, &mut bad_dir, target, 1.0);
        assert!(bad_pos.is_finite());
        assert_eq!(bad_pos.x, target.x);
        assert_eq!(bad_pos.y, target.y);
        assert_eq!(bad_dir, Direction::zero());
    }
}
