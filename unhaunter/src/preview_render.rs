use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bevy::app::AppExit;
use bevy::camera::visibility::VisibilitySystems;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::transform::TransformSystems;
use unbehavior_core::behavior::Behavior;
use unbehavior_core::state::TileState;
use unboard_core::components::spawning::VanEntryPoint;
use unboard_core::entity::MapTileSprite;
use unboard_core::events::board_topology_rebuild::BoardTopologyToRebuild;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::roomdb::{RoomState, RoomStateMap, RoomTopology};
use unboard_core::resources::visibility_data::VisibilityData;
use unclassic_mode_core::components::GCameraArena;
use uncommon_states_core::{BootState, UIContextState};
use undifficulty_core::difficulty::Difficulty;
use unfog_core::components::MiasmaSprite;
use ungear_core::components::core::GearSprite;
use unghost_core::components::logic::{
    ghost_breach::GhostBreach, ghost_sprite::GhostSprite, miasma_hazard_orb::MiasmaHazardOrb,
};
use uninteraction_core::interaction::Toggleable;
use unlight_core::flashlight::ActiveFlashlights;
use unlight_core::sets::LightUpdateSet;
use unlight_presentation::PreviewFullMapRender;
use unmapload_core::hydration::HydrationStage;
use unmapload_core::resources::SpriteDB;
use unmission_core::types::SimulationState;
use unplayer_core::components::{MainPlayer, PlayerNameLabel, PlayerSprite};
use unrender_std::custom_material1::CustomMaterial1;
use unreplicon_core::components::LobbyInfo;
use unreplicon_core::messages::{RequestSelectDifficulty, RequestSelectMap, RequestStartMission};
use unreplicon_core::resources::{MissionAutoJoinArmed, SessionOrigin};
use unspatial_core::perspective;
use unspatial_core::position::Position;
use untmxmap_core::resources::maps::Maps;
use unwalkie_core::components::WalkieText;

use crate::embedded_server::EmbeddedServer;

const PREVIEW_WIDTH: f32 = 2560.0;
const PREVIEW_HEIGHT: f32 = 1440.0;
const PREVIEW_OUTPUT_WIDTH: u32 = 1280;
const PREVIEW_OUTPUT_HEIGHT: u32 = 720;
const BASE_VIEWPORT_HEIGHT: f32 = 224.0;
const CAMERA_MARGIN_FACTOR: f32 = 1.15;
const MAX_ASSET_WAIT_FRAMES: u32 = 300;
const SETTLE_FRAMES: u32 = 30;

pub(crate) struct PreviewRenderPlugin {
    pub(crate) output_path: String,
    pub(crate) map_path: Option<String>,
}

#[derive(Resource, Debug, Clone)]
struct PreviewRenderConfig {
    output_path: String,
    map_path: Option<String>,
}

#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
enum PreviewPhase {
    #[default]
    WaitingForBoot,
    WaitingForMissionReady,
    WaitingForAssets {
        frames: u32,
    },
    Settling {
        frames: u32,
    },
    Capturing {
        post_save_frames: u32,
    },
    Done,
}

#[derive(Resource, Default, Clone)]
struct PreviewScreenshotSaved(Arc<AtomicBool>);

impl Plugin for PreviewRenderPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(PreviewRenderConfig {
            output_path: self.output_path.clone(),
            map_path: self.map_path.clone(),
        })
        .init_resource::<PreviewPhase>()
        .init_resource::<PreviewScreenshotSaved>()
        .insert_resource(PreviewFullMapRender)
        .add_systems(
            Update,
            (
                drive_preview_boot
                    .run_if(in_state(BootState::Ready).and(in_state(UIContextState::MainMenu))),
                drive_preview_capture
                    .run_if(in_state(UIContextState::InGame).and(in_state(SimulationState::Ready))),
            ),
        )
        .add_systems(
            PostUpdate,
            (
                override_visibility_for_preview
                    .after(LightUpdateSet::Gather)
                    .before(LightUpdateSet::Apply)
                    .run_if(in_state(UIContextState::InGame).and(in_state(SimulationState::Ready))),
                fit_camera_for_preview
                    .before(TransformSystems::Propagate)
                    .run_if(in_state(UIContextState::InGame).and(in_state(SimulationState::Ready))),
                hide_preview_clutter
                    .after(LightUpdateSet::Apply)
                    .before(VisibilitySystems::VisibilityPropagate)
                    .run_if(in_state(UIContextState::InGame)),
            ),
        );
    }
}

fn resolve_map_path(maps: &Maps, requested: &str) -> Option<String> {
    let trimmed = requested.trim().trim_start_matches("assets/");
    let with_maps = format!("maps/{trimmed}");
    let with_tmx = format!("maps/{trimmed}.tmx");
    let stem = trimmed.trim_end_matches(".tmx");

    maps.maps
        .iter()
        .find(|m| m.path == trimmed)
        .or_else(|| maps.maps.iter().find(|m| m.path == with_maps))
        .or_else(|| maps.maps.iter().find(|m| m.path == with_tmx))
        .or_else(|| {
            maps.maps.iter().find(|m| {
                m.path
                    .strip_prefix("maps/")
                    .and_then(|s| s.strip_suffix(".tmx"))
                    == Some(stem)
            })
        })
        .map(|m| m.path.clone())
}

fn drive_preview_boot(
    config: Res<PreviewRenderConfig>,
    mut phase: ResMut<PreviewPhase>,
    client_maps: Res<Maps>,
    embedded: Option<NonSend<EmbeddedServer>>,
    q_lobby: Query<&LobbyInfo>,
    mut ev_diff: MessageWriter<RequestSelectDifficulty>,
    mut ev_map: MessageWriter<RequestSelectMap>,
    mut ev_start: MessageWriter<RequestStartMission>,
    mut session_origin: ResMut<SessionOrigin>,
    mut auto_join_armed: ResMut<MissionAutoJoinArmed>,
    mut next_ui_state: ResMut<NextState<UIContextState>>,
    mut exit: MessageWriter<AppExit>,
    mut wait_frames: Local<u32>,
) {
    if *phase != PreviewPhase::WaitingForBoot {
        return;
    }

    let Some(requested) = config.map_path.as_deref() else {
        error!("--render-preview requires --map <MAP_PATH>");
        exit.write(AppExit::error());
        *phase = PreviewPhase::Done;
        return;
    };

    let Some(matched_path) = resolve_map_path(&client_maps, requested) else {
        *wait_frames += 1;
        if *wait_frames > 600 {
            error!(
                "Preview renderer: map '{}' not found after waiting for map index ({} maps loaded)",
                requested,
                client_maps.maps.len()
            );
            exit.write(AppExit::error());
            *phase = PreviewPhase::Done;
        }
        return;
    };

    // Ensure the embedded server has also finished loading the target map and accepted the client.
    if let Some(embedded) = embedded.as_ref() {
        let server_maps = embedded.0.world().resource::<Maps>();
        if !server_maps.maps.iter().any(|m| m.path == matched_path) {
            return;
        }
    }
    if !q_lobby.iter().any(|lobby| lobby.leader_uuid.is_some()) {
        return;
    }

    info!("Preview renderer: launching mission '{matched_path}'");
    *session_origin = SessionOrigin::CustomMission;
    ev_diff.write(RequestSelectDifficulty {
        difficulty_id: Difficulty::StandardChallenge.to_string(),
    });
    ev_map.write(RequestSelectMap {
        map_filepath: matched_path,
    });
    ev_start.write(RequestStartMission { map_seed: 42 });
    auto_join_armed.0 = true;
    next_ui_state.set(UIContextState::MissionLoading);
    *phase = PreviewPhase::WaitingForMissionReady;
}

fn turn_on_all_lights_in_world(world: &mut World, force_rebuild: bool) -> bool {
    if let Some(mut room_state) = world.get_resource_mut::<RoomStateMap>() {
        for state in room_state.room_state.values_mut() {
            *state = RoomState::On;
        }
    }

    let sdb_variants: Vec<(Entity, Option<Behavior>, bool)> = {
        let sdb = world.get_resource::<SpriteDB>().cloned();
        let mut q = world.query::<(Entity, &Behavior, Option<&Toggleable>)>();
        q.iter(world)
            .filter_map(|(entity, behavior, toggle)| {
                let is_light_control = behavior.p.is_breaker
                    || behavior.p.is_switch
                    || behavior.p.is_room_switch
                    || behavior.p.is_light_source;
                if !is_light_control {
                    return None;
                }
                let needs_behavior_change =
                    behavior.state() != TileState::On || behavior.p.light.flickering;
                let needs_toggle_change = toggle.is_some_and(|t| !t.is_on);
                if !needs_behavior_change && !needs_toggle_change {
                    return None;
                }

                let next_behavior = if needs_behavior_change {
                    let from_sdb = sdb.as_ref().and_then(|db| {
                        let variants = db.cvo_idx.get(&behavior.key_cvo())?;
                        variants.iter().find_map(|tuid| {
                            let entry = db.map_tile.get(tuid)?;
                            if entry.behavior.state() == TileState::On {
                                let mut b = entry.behavior.clone();
                                b.flip(behavior.p.flip);
                                b.p.light.flickering = false;
                                Some(b)
                            } else {
                                None
                            }
                        })
                    });
                    Some(from_sdb.unwrap_or_else(|| {
                        let mut b = behavior.clone();
                        b.set_state(TileState::On);
                        b.p.light.flickering = false;
                        b
                    }))
                } else {
                    None
                };

                Some((entity, next_behavior, needs_toggle_change))
            })
            .collect()
    };

    let any_changed = !sdb_variants.is_empty();
    for (entity, next_behavior, set_toggle) in sdb_variants {
        if let Ok(mut e_mut) = world.get_entity_mut(entity) {
            if let Some(beh) = next_behavior {
                e_mut.insert(beh);
            }
            if set_toggle && let Some(mut toggle) = e_mut.get_mut::<Toggleable>() {
                toggle.is_on = true;
            }
        }
    }

    if any_changed || force_rebuild {
        world.write_message(BoardTopologyToRebuild {
            lighting: true,
            collision: true,
        });
    }

    any_changed
}

fn force_all_lights_on(world: &mut World, force_rebuild: bool) {
    let server_changed =
        if let Some(mut embedded) = world.get_non_send_resource_mut::<EmbeddedServer>() {
            turn_on_all_lights_in_world(embedded.0.world_mut(), force_rebuild)
        } else {
            false
        };
    let client_changed = turn_on_all_lights_in_world(world, force_rebuild);
    if server_changed || client_changed {
        debug!(
            "Preview renderer: turned on lights/switches/breakers (force_rebuild={force_rebuild})"
        );
    }
}

fn all_tile_textures_loaded(world: &mut World) -> bool {
    let mut q_mats =
        world.query_filtered::<&MeshMaterial2d<CustomMaterial1>, With<MapTileSprite>>();
    let tex_handles: Vec<Handle<Image>> = {
        let materials = world.resource::<Assets<CustomMaterial1>>();
        let mut out = Vec::new();
        for mat_handle in q_mats.iter(world) {
            let Some(mat) = materials.get(&mat_handle.0) else {
                return false;
            };
            out.push(mat.texture().clone());
        }
        out
    };
    let images = world.resource::<Assets<Image>>();
    let asset_server = world.resource::<AssetServer>();
    tex_handles
        .iter()
        .all(|tex| images.contains(tex) && !asset_server.load_state(tex).is_loading())
}

fn drive_preview_capture(world: &mut World) {
    let phase = *world.resource::<PreviewPhase>();
    match phase {
        PreviewPhase::WaitingForBoot | PreviewPhase::Done => {}
        PreviewPhase::WaitingForMissionReady => {
            let ready = {
                let has_rooms = world
                    .get_resource::<RoomTopology>()
                    .is_some_and(|rt| !rt.room_tiles.is_empty());
                let mut q_tiles = world.query_filtered::<Entity, With<MapTileSprite>>();
                let has_tiles = q_tiles.iter(world).next().is_some();
                let mut q_cam = world.query_filtered::<Entity, With<GCameraArena>>();
                let has_cam = q_cam.iter(world).next().is_some();
                let mut q_pending = world.query_filtered::<Entity, Or<(
                    With<HydrationStage<1>>,
                    With<HydrationStage<2>>,
                    With<HydrationStage<3>>,
                    With<HydrationStage<4>>,
                )>>();
                let hydration_done = q_pending.iter(world).next().is_none();
                has_rooms && has_tiles && has_cam && hydration_done
            };
            if !ready {
                return;
            }
            force_all_lights_on(world, true);
            *world.resource_mut::<PreviewPhase>() = PreviewPhase::WaitingForAssets { frames: 0 };
        }
        PreviewPhase::WaitingForAssets { frames } => {
            force_all_lights_on(world, false);
            let loaded = all_tile_textures_loaded(world);
            if loaded || frames >= MAX_ASSET_WAIT_FRAMES {
                if !loaded {
                    warn!(
                        "Preview renderer: timed out waiting for tile textures after {frames} frames; proceeding"
                    );
                }
                *world.resource_mut::<PreviewPhase>() = PreviewPhase::Settling { frames: 0 };
            } else {
                *world.resource_mut::<PreviewPhase>() =
                    PreviewPhase::WaitingForAssets { frames: frames + 1 };
            }
        }
        PreviewPhase::Settling { frames } => {
            force_all_lights_on(world, false);
            if frames < SETTLE_FRAMES {
                *world.resource_mut::<PreviewPhase>() =
                    PreviewPhase::Settling { frames: frames + 1 };
                return;
            }

            let out_path = PathBuf::from(&world.resource::<PreviewRenderConfig>().output_path);
            if let Some(parent) = out_path.parent()
                && !parent.as_os_str().is_empty()
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                error!("Preview renderer: failed to create output dir: {e}");
                world.write_message(AppExit::error());
                *world.resource_mut::<PreviewPhase>() = PreviewPhase::Done;
                return;
            }

            let saved_flag = world.resource::<PreviewScreenshotSaved>().0.clone();
            saved_flag.store(false, Ordering::Release);
            info!(
                "Preview renderer: capturing screenshot to {}",
                out_path.display()
            );
            world.spawn(Screenshot::primary_window()).observe(
                move |captured: On<ScreenshotCaptured>| {
                    save_supersampled_preview(&captured.image, &out_path);
                    saved_flag.store(true, Ordering::Release);
                },
            );
            *world.resource_mut::<PreviewPhase>() = PreviewPhase::Capturing {
                post_save_frames: 0,
            };
        }
        PreviewPhase::Capturing { post_save_frames } => {
            let saved = world
                .resource::<PreviewScreenshotSaved>()
                .0
                .load(Ordering::Acquire);
            if saved {
                if post_save_frames >= 2 {
                    info!("Preview renderer: screenshot complete, exiting cleanly");
                    world.write_message(AppExit::Success);
                    *world.resource_mut::<PreviewPhase>() = PreviewPhase::Done;
                } else {
                    *world.resource_mut::<PreviewPhase>() = PreviewPhase::Capturing {
                        post_save_frames: post_save_frames + 1,
                    };
                }
            }
        }
    }
}

fn preview_target_z(bf: &BoardTopology, room_topology: &RoomTopology) -> usize {
    let max_z = bf.map_size.2.saturating_sub(1);
    if let Some(&ground_z) = bf.floor_z_map.get(&0) {
        return ground_z.min(max_z);
    }
    let mut counts: HashMap<i64, usize> = HashMap::new();
    for bpos in room_topology.room_tiles.keys() {
        *counts.entry(bpos.z).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(z, _)| (z.max(0) as usize).min(max_z))
        .unwrap_or(0)
}

fn override_visibility_for_preview(
    bf: Res<BoardTopology>,
    bcf: Res<BoardCollisionField>,
    room_topology: Res<RoomTopology>,
    mut q_vf: Query<&mut VisibilityData, With<MainPlayer>>,
    mut active_flashlights: ResMut<ActiveFlashlights>,
    mut lg: Option<ResMut<unlight_core::resources::light_grid::LightGrid>>,
) {
    let dim = bcf.0.dim();
    if dim.0 == 0 || dim.1 == 0 || dim.2 == 0 {
        return;
    }

    let target_z = preview_target_z(&bf, &room_topology);
    for mut vf in q_vf.iter_mut() {
        if vf.visibility_field.dim() != dim {
            continue;
        }
        vf.visibility_field.fill(-0.001_f32);
        for x in 0..dim.0 {
            for y in 0..dim.1 {
                vf.visibility_field[(x, y, target_z)] = 1.0_f32;
            }
        }
    }

    if let Some(lg) = lg.as_mut() {
        lg.exposure.current = 0.50;
    }

    active_flashlights.list.clear();
}

const ZOOM_MIN: f32 = 1.2;
const ZOOM_MAX: f32 = 2.0;

/// Anchor points `(base_scale, zoom)` mapping full-footprint scale to adaptive preview zoom.
const ADAPTIVE_ZOOM_CURVE: [(f32, f32); 4] = [
    (2.05, ZOOM_MIN), // small maps (house1, house2, glass house)
    (2.30, 1.4),      // medium maps (tarin library)
    (4.60, 1.6),      // large maps (tut01_basics)
    (6.20, ZOOM_MAX), // huge maps (school1)
];

/// Maps the unzoomed full-footprint `base_scale` to an adaptive preview zoom in `[1.2, 2.0]`.
pub(crate) fn preview_adaptive_zoom(base_scale: f32) -> f32 {
    if !base_scale.is_finite() {
        return ZOOM_MIN;
    }
    if base_scale <= ADAPTIVE_ZOOM_CURVE[0].0 {
        return ZOOM_MIN;
    }
    for window in ADAPTIVE_ZOOM_CURVE.windows(2) {
        let (x0, y0) = window[0];
        let (x1, y1) = window[1];
        if base_scale <= x1 {
            let t = (base_scale - x0) / (x1 - x0);
            return (y0 + t * (y1 - y0)).clamp(ZOOM_MIN, ZOOM_MAX);
        }
    }
    ZOOM_MAX
}

fn fit_camera_for_preview(
    bf: Res<BoardTopology>,
    room_topology: Res<RoomTopology>,
    q_van: Query<&Position, With<VanEntryPoint>>,
    mut q_camera: Query<(&mut Transform, &mut Projection), With<GCameraArena>>,
    mut last_logged_scale: Local<Option<f32>>,
) {
    let Ok((mut cam_transform, mut projection)) = q_camera.single_mut() else {
        return;
    };
    let target_z = preview_target_z(&bf, &room_topology);

    let mut min_bx = i64::MAX;
    let mut max_bx = i64::MIN;
    let mut min_by = i64::MAX;
    let mut max_by = i64::MIN;

    let mut min_sx = f32::INFINITY;
    let mut max_sx = f32::NEG_INFINITY;
    let mut min_sy = f32::INFINITY;
    let mut max_sy = f32::NEG_INFINITY;

    for bpos in room_topology.room_tiles.keys() {
        if bpos.z as usize != target_z {
            continue;
        }
        min_bx = min_bx.min(bpos.x);
        max_bx = max_bx.max(bpos.x);
        min_by = min_by.min(bpos.y);
        max_by = max_by.max(bpos.y);

        let sc = perspective::to_screen_coord(Position::new_i64(bpos.x, bpos.y, bpos.z));
        min_sx = min_sx.min(sc.x);
        max_sx = max_sx.max(sc.x);
        min_sy = min_sy.min(sc.y);
        max_sy = max_sy.max(sc.y);
    }

    if !min_sx.is_finite() {
        return;
    }

    // Include VanEntryPoint if it sits close to the building's ground-floor footprint.
    for van_pos in q_van.iter() {
        if van_pos.z.round() as usize != target_z {
            continue;
        }
        let vx = van_pos.x.round() as i64;
        let vy = van_pos.y.round() as i64;
        let dx = if vx < min_bx {
            min_bx - vx
        } else if vx > max_bx {
            vx - max_bx
        } else {
            0
        };
        let dy = if vy < min_by {
            min_by - vy
        } else if vy > max_by {
            vy - max_by
        } else {
            0
        };
        if dx <= 16 && dy <= 16 {
            let sc = perspective::to_screen_coord(*van_pos);
            min_sx = min_sx.min(sc.x - 90.0);
            max_sx = max_sx.max(sc.x + 32.0);
            min_sy = min_sy.min(sc.y - 24.0);
            max_sy = max_sy.max(sc.y + 48.0);
        }
    }

    // Pad for tile width and vertical wall/roof sprite height.
    min_sx -= 24.0;
    max_sx += 24.0;
    min_sy -= 20.0;
    max_sy += 42.0;

    let center_x = (min_sx + max_sx) * 0.5;
    let center_y = (min_sy + max_sy) * 0.5;
    cam_transform.translation.x = center_x;
    cam_transform.translation.y = center_y;
    cam_transform.scale = Vec3::ONE;

    let bb_width = (max_sx - min_sx).max(64.0) * CAMERA_MARGIN_FACTOR;
    let bb_height = (max_sy - min_sy).max(64.0) * CAMERA_MARGIN_FACTOR;
    let aspect = PREVIEW_WIDTH / PREVIEW_HEIGHT;

    if let Projection::Orthographic(ortho) = &mut *projection {
        let scale_h = bb_height / BASE_VIEWPORT_HEIGHT;
        let scale_w = bb_width / (BASE_VIEWPORT_HEIGHT * aspect);
        let base_scale = scale_h.max(scale_w).max(0.5);
        let zoom = preview_adaptive_zoom(base_scale);
        let final_scale = (base_scale / zoom).max(0.5);
        ortho.scale = final_scale;
        if last_logged_scale.is_none_or(|prev| (prev - final_scale).abs() > 1e-4) {
            *last_logged_scale = Some(final_scale);
            info!(
                "Preview camera: base_scale={base_scale:.3}, zoom={zoom:.3}, ortho.scale={final_scale:.3}"
            );
        }
    }
}

#[expect(clippy::type_complexity)]
fn hide_preview_clutter(
    mut q_entities: Query<
        &mut Visibility,
        (
            Without<Node>,
            Or<(
                With<PlayerSprite>,
                With<PlayerNameLabel>,
                With<GhostSprite>,
                With<GhostBreach>,
                With<MiasmaSprite>,
                With<MiasmaHazardOrb>,
                With<WalkieText>,
                With<GearSprite>,
            )>,
        ),
    >,
    mut q_ui_roots: Query<(&mut Node, &mut Visibility), Without<ChildOf>>,
) {
    for mut vis in q_entities.iter_mut() {
        *vis = Visibility::Hidden;
    }
    for (mut node, mut vis) in q_ui_roots.iter_mut() {
        node.display = Display::None;
        *vis = Visibility::Hidden;
    }
}

fn save_supersampled_preview(image: &Image, out_path: &std::path::Path) {
    match image.clone().try_into_dynamic() {
        Ok(dyn_img) => {
            let resized = if dyn_img.width() == PREVIEW_OUTPUT_WIDTH
                && dyn_img.height() == PREVIEW_OUTPUT_HEIGHT
            {
                dyn_img
            } else {
                dyn_img.resize_exact(
                    PREVIEW_OUTPUT_WIDTH,
                    PREVIEW_OUTPUT_HEIGHT,
                    image::imageops::FilterType::Lanczos3,
                )
            };
            if let Err(e) = resized.save_with_format(out_path, image::ImageFormat::Png) {
                error!(
                    "Preview renderer: failed to save PNG {}: {e}",
                    out_path.display()
                );
            }
        }
        Err(e) => {
            error!("Preview renderer: failed to convert screenshot image: {e:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_adaptive_zoom_endpoints_and_tiers() {
        assert!((preview_adaptive_zoom(0.5) - 1.2).abs() < 1e-5);
        assert!((preview_adaptive_zoom(1.577) - 1.2).abs() < 1e-5);
        assert!((preview_adaptive_zoom(2.043) - 1.2).abs() < 1e-5);

        let med_mid = preview_adaptive_zoom(3.45);
        assert!((med_mid - 1.5).abs() < 1e-4, "expected ~1.5, got {med_mid}");

        let tarin = preview_adaptive_zoom(2.290);
        assert!(
            (1.38..=1.42).contains(&tarin),
            "expected ~1.4 for tarin library, got {tarin}"
        );

        let basics = preview_adaptive_zoom(4.569);
        assert!(
            (1.55..=1.65).contains(&basics),
            "expected ~1.6 for tut01_basics, got {basics}"
        );

        assert!((preview_adaptive_zoom(6.20) - 2.0).abs() < 1e-5);
        assert!((preview_adaptive_zoom(6.515) - 2.0).abs() < 1e-5);
        assert!((preview_adaptive_zoom(10.0) - 2.0).abs() < 1e-5);
    }

    #[test]
    fn preview_adaptive_zoom_is_monotonic_and_clamped() {
        let mut prev = preview_adaptive_zoom(0.5);
        for step in 10..=160 {
            let scale = step as f32 * 0.05;
            let zoom = preview_adaptive_zoom(scale);
            assert!(
                (ZOOM_MIN..=ZOOM_MAX).contains(&zoom),
                "zoom {zoom} out of bounds at scale {scale}"
            );
            assert!(
                zoom + 1e-6 >= prev,
                "zoom decreased from {prev} to {zoom} at scale {scale}"
            );
            prev = zoom;
        }
        assert!((preview_adaptive_zoom(f32::NAN) - ZOOM_MIN).abs() < 1e-5);
    }
}
