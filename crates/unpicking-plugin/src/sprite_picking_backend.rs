//! Custom sprite picking backend for map sprites using custom materials
//!
//! This backend enables mouse picking for map sprites that use `MeshMaterial2d<CustomMaterial1>`
//! instead of the standard `Sprite` component. It mimics the behavior of Bevy's built-in
//! `SpritePickingPlugin` but works with custom materials and mesh-based sprites.
//!
//! ## Architecture
//!
//! The picking system works by:
//! 1. Filtering visible sprites with the required components
//! 2. Sorting them by depth (Z-order) for proper picking priority
//! 3. Converting screen coordinates to world space using camera projection
//! 4. Testing bounding box intersections for each sprite
//! 5. Emitting `PointerHits` events for successful picks
//!
//! ## Performance
//!
//! This implementation uses simple bounding box collision detection for performance.
//! For pixel-perfect picking, the `CustomSpritePickingMode::AlphaThreshold` variant
//! is provided but not yet implemented.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_picking::backend::prelude::*;
use unpicking_core::picking::*;
use unrender_std::custom_material1::CustomMaterial1;

/// Main picking system that handles mouse interaction with custom map sprites.
///
/// This system runs in the `PickSet::Backend` schedule and processes pointer events
/// to determine which sprites are being clicked. It emits `PointerHits` events that
/// can be consumed by other systems.
///
/// ## Process
///
/// 1. **Sprite Filtering**: Finds all visible, pickable sprites with custom materials
/// 2. **Depth Sorting**: Orders sprites by Z-coordinate (front to back)
/// 3. **Camera Matching**: Locates the appropriate camera for each pointer
/// 4. **World Projection**: Converts screen coordinates to world space
/// 5. **Hit Testing**: Checks bounding box intersections
/// 6. **Event Emission**: Sends `PointerHits` for successful picks
pub(crate) fn custom_sprite_picking(
    pointers: Query<(&PointerId, &PointerLocation)>,
    cameras: Query<(
        Entity,
        &Camera,
        &GlobalTransform,
        &Projection,
        Has<CustomSpritePickingCamera>,
        &bevy::camera::RenderTarget,
    )>,
    primary_window: Query<Entity, With<PrimaryWindow>>,
    settings: Res<CustomSpritePickingSettings>,
    sprite_query: Query<(
        Entity,
        &MeshMaterial2d<CustomMaterial1>,
        &GlobalTransform,
        &Pickable,
        &ViewVisibility,
    )>,
    materials: Res<Assets<CustomMaterial1>>,
    images: Res<Assets<Image>>,
    mut output: MessageWriter<PointerHits>,
) {
    // Filter and sort sprites by depth (Z order) for proper picking priority
    let mut sorted_sprites: Vec<_> = sprite_query
        .iter()
        .filter_map(|(entity, material_handle, transform, pickable, vis)| {
            // Only include visible sprites
            if !vis.get() {
                return None;
            }

            // Check if picking is enabled for this entity
            if pickable == &Pickable::IGNORE {
                return None;
            }

            // Ensure transform is valid (no NaN or infinite values)
            if !transform.affine().is_finite() {
                return None;
            }

            Some((entity, material_handle, transform, pickable))
        })
        .collect();

    // Sort by depth (front to back for proper picking order)
    // Higher Z values are closer to the camera and should be picked first
    sorted_sprites.sort_by(|(_, _, transform_a, _), (_, _, transform_b, _)| {
        transform_b
            .translation()
            .z
            .partial_cmp(&transform_a.translation().z)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let primary_window = primary_window.single().ok();

    // Process each pointer (mouse, touch, etc.)
    for (pointer, location) in pointers.iter().filter_map(|(pointer, pointer_location)| {
        pointer_location.location().map(|loc| (pointer, loc))
    }) {
        let mut blocked = false;

        // Find the appropriate camera for this pointer's target window.
        // Prefer cameras marked with `CustomSpritePickingCamera` (even if `require_markers` is
        // disabled) so an unmarked UI overlay camera (e.g. `GCameraArenaUi`) never hijacks rays.
        let Some((
            cam_entity,
            camera,
            cam_transform,
            Projection::Orthographic(cam_ortho),
            _cam_can_pick,
            _cam_target,
        )) = cameras
            .iter()
            .filter(|(_, camera, _, _, cam_can_pick, target)| {
                let marker_requirement = !settings.require_markers || *cam_can_pick;
                let target_matches = target
                    .normalize(primary_window)
                    .is_some_and(|x| x == location.target);
                camera.is_active && marker_requirement && target_matches
            })
            .max_by_key(|(_, camera, _, _, cam_can_pick, _)| (*cam_can_pick, camera.order))
        else {
            continue;
        };

        let viewport_pos = camera
            .logical_viewport_rect()
            .map(|v| v.min)
            .unwrap_or_default();
        let pos_in_viewport = location.position - viewport_pos;

        // Convert screen position to world ray for 3D intersection
        let Ok(cursor_ray_world) = camera.viewport_to_world(cam_transform, pos_in_viewport) else {
            continue; // Skip if viewport-to-world conversion fails
        };

        let picks: Vec<(Entity, HitData)> = sorted_sprites
            .iter()
            .copied()
            .filter_map(|(entity, material_handle, sprite_transform, pickable)| {
                if blocked {
                    return None;
                }

                // Project cursor ray onto the sprite's Z-plane
                let t = (sprite_transform.translation().z - cursor_ray_world.origin.z)
                    / cursor_ray_world.direction.z;
                let cursor_at_sprite_z = cursor_ray_world.origin + *cursor_ray_world.direction * t;
                let cursor_2d = cursor_at_sprite_z.truncate();

                // Perform hit testing based on picking mode
                let hit = match settings.picking_mode {
                    CustomSpritePickingMode::BoundingBox => {
                        // Simple bounding box intersection using tile_size
                        let sprite_center = sprite_transform.translation().truncate();
                        let half_tile = settings.tile_size * 0.5;
                        let min_bounds = sprite_center - half_tile;
                        let max_bounds = sprite_center + half_tile;

                        cursor_2d.x >= min_bounds.x
                            && cursor_2d.x <= max_bounds.x
                            && cursor_2d.y >= min_bounds.y
                            && cursor_2d.y <= max_bounds.y
                    }
                    CustomSpritePickingMode::AlphaThreshold(_) => {
                        // TODO: Add caching if performance becomes an issue
                        pixel_perfect_hit_test(
                            cursor_2d,
                            sprite_transform,
                            material_handle,
                            &materials,
                            &images,
                            &settings,
                        )
                    }
                };

                if !hit {
                    return None;
                }

                blocked = pickable.should_block_lower;

                // Calculate hit data - similar to original SpritePickingPlugin
                let hit_pos_world = cursor_at_sprite_z;

                // Calculate depth from camera
                let hit_pos_cam = cam_transform
                    .affine()
                    .inverse()
                    .transform_point3(hit_pos_world);
                let depth = -cam_ortho.near - hit_pos_cam.z;

                Some((
                    entity,
                    HitData::new(
                        cam_entity,
                        depth,
                        Some(hit_pos_world),
                        Some(*sprite_transform.back()),
                    ),
                ))
            })
            .collect();

        let order = camera.order as f32;
        if !picks.is_empty() {
            output.write(PointerHits::new(*pointer, picks, order));
        }
    }
}

/// Performs pixel-perfect hit testing for a sprite using texture sampling.
///
/// This function:
/// 1. Extracts sprite dimensions and sheet layout from the material
/// 2. Calculates the proper bounding box using sprite anchoring
/// 3. Converts world coordinates to sprite-local UV coordinates
/// 4. Samples the texture at the calculated UV position
/// 5. Checks if the alpha value exceeds the threshold
///
/// **Important:** The UV coordinate system has Y-axis flipped compared to world coordinates.
/// In the mesh UV space: V=0.0 is the top of the sprite, V=1.0 is the bottom.
/// This matches the CustomMaterial1 shader's expectation.
///
/// Returns `true` if the click hit an opaque part of the sprite, `false` otherwise.
fn pixel_perfect_hit_test(
    cursor_world_pos: Vec2,
    sprite_transform: &GlobalTransform,
    material_handle: &MeshMaterial2d<CustomMaterial1>,
    materials: &Assets<CustomMaterial1>,
    images: &Assets<Image>,
    settings: &CustomSpritePickingSettings,
) -> bool {
    // Get the material data
    let Some(material) = materials.get(&material_handle.0) else {
        warn!("CustomSpritePicking: Material not found for pixel-perfect picking");
        return false;
    };

    // Get the texture image
    let Some(image) = images.get(material.texture()) else {
        // Image not loaded yet, treat as non-pickable
        return false;
    };

    // Extract sprite dimensions from material (these are upscaled pixels)
    let sprite_size_pixels = Vec2::new(material.data.sprite_width, material.data.sprite_height);

    // Get the world-space scale from the transform to convert upscaled pixels to world units.
    // Since Transform.scale is 1/N, multiplying upscaled pixels (dim * N) by scale (1/N)
    // gives us the original logical dimensions in world units.
    let (scale, _, _) = sprite_transform.to_scale_rotation_translation();
    let sprite_size = sprite_size_pixels * scale.truncate().abs();

    // Calculate sprite anchor point using the y_anchor from the material
    let y_anchor = material.data.y_anchor;
    let sprite_anchor = Vec2::new(sprite_size.x / 2.0, sprite_size.y * (0.5 - y_anchor));

    // Calculate sprite bounds in world space (similar to QuadCC logic)
    let sprite_center = sprite_transform.translation().truncate();
    let left_x = sprite_center.x - sprite_anchor.x;
    let right_x = sprite_center.x + (sprite_size.x - sprite_anchor.x);
    let bottom_y = sprite_center.y + (sprite_anchor.y - sprite_size.y);
    let top_y = sprite_center.y + sprite_anchor.y;

    // Check if cursor is within sprite bounds
    if cursor_world_pos.x < left_x
        || cursor_world_pos.x > right_x
        || cursor_world_pos.y < bottom_y
        || cursor_world_pos.y > top_y
    {
        return false;
    }

    // Convert world position to local sprite coordinates (0.0 to 1.0)
    let local_x = (cursor_world_pos.x - left_x) / sprite_size.x;
    let local_y = (cursor_world_pos.y - bottom_y) / sprite_size.y;

    // Handle horizontal flipping - check if sprite is flipped
    let is_flipped = sprite_transform.affine().x_axis.x < 0.0;
    let (u_local, v_local) = if is_flipped {
        // Y-axis is flipped in UV space: V=0.0 is top, V=1.0 is bottom
        // So we need to flip local_y to match the mesh UV layout
        (1.0 - local_x, 1.0 - local_y)
    } else {
        // Y-axis is flipped in UV space: V=0.0 is top, V=1.0 is bottom
        // So we need to flip local_y to match the mesh UV layout
        (local_x, 1.0 - local_y)
    };

    // Calculate UV coordinates within the sprite sheet
    let col = (material.data.sheet_idx % material.data.sheet_cols) as f32;
    let row = (material.data.sheet_idx / material.data.sheet_cols) as f32;

    // Apply margin protection like the shader does
    let margin = 0.5;
    let mx = margin / material.data.sprite_width;
    let my = margin / material.data.sprite_height;

    let clamped_u = u_local.clamp(mx, 1.0 - mx);
    let clamped_v = v_local.clamp(my, 1.0 - my);

    // Compute pixel coordinates
    let pixel_u = material.data.margin + col * (material.data.sprite_width + material.data.padding);
    let pixel_v =
        material.data.margin + row * (material.data.sprite_height + material.data.padding);

    let final_u = (pixel_u + clamped_u * material.data.sprite_width) / image.width() as f32;
    let final_v = (pixel_v + clamped_v * material.data.sprite_height) / image.height() as f32;

    // Sample the texture at the calculated UV coordinates
    let center_tex_x = (final_u * image.width() as f32) as i32;
    let center_tex_y = (final_v * image.height() as f32) as i32;

    // Helper function to check alpha at specific texture coordinates
    let check_pixel_alpha = |tex_x: i32, tex_y: i32| -> bool {
        // Bounds check
        if tex_x < 0 || tex_y < 0 || tex_x >= image.width() as i32 || tex_y >= image.height() as i32
        {
            return false;
        }

        let pixel_index = (tex_y as u32 * image.width() + tex_x as u32) as usize;

        // Get pixel data based on texture format
        match &image.texture_descriptor.format {
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb
            | bevy::render::render_resource::TextureFormat::Rgba8Unorm => {
                if let Some(ref pixel_data) = image.data {
                    let alpha_index = pixel_index * 4 + 3;
                    if alpha_index < pixel_data.len() {
                        let alpha_byte = pixel_data[alpha_index];
                        let alpha = alpha_byte as f32 / 255.0;
                        alpha > ALPHA_THRESHOLD
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            _ => {
                // For other formats, assume opaque for now
                true
            }
        }
    };

    // Check the center pixel first
    if check_pixel_alpha(center_tex_x, center_tex_y) {
        return true;
    }

    // If neighbor checking is disabled or we're not in alpha threshold mode, stop here
    if !settings.check_neighbors {
        return false;
    }

    // Generate neighbor offsets based on settings
    let mut neighbor_offsets = Vec::new();
    let distance = settings.neighbor_distance as i32;

    for dy in -distance..=distance {
        for dx in -distance..=distance {
            // Skip the center pixel (already checked)
            if dx == 0 && dy == 0 {
                continue;
            }

            // For 4-way connectivity, skip diagonal pixels
            if !settings.use_8_way_neighbors && dx != 0 && dy != 0 {
                continue;
            }

            neighbor_offsets.push((dx, dy));
        }
    }

    // Check each neighbor pixel
    for (dx, dy) in neighbor_offsets {
        let neighbor_x = center_tex_x + dx;
        let neighbor_y = center_tex_y + dy;

        if check_pixel_alpha(neighbor_x, neighbor_y) {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::visibility::SetViewVisibility;
    use bevy::camera::{CameraProjection, RenderTarget};
    use bevy::window::WindowRef;
    use bevy_picking::pointer::Location;

    fn make_test_app() -> (App, Entity, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<CustomSpritePickingSettings>()
            .init_resource::<Assets<CustomMaterial1>>()
            .init_resource::<Assets<Image>>()
            .add_message::<PointerHits>()
            .add_systems(Update, custom_sprite_picking);

        let window_entity = app.world_mut().spawn(PrimaryWindow).id();

        let make_camera =
            |order: isize, pos: Vec3| -> (Camera, GlobalTransform, Projection, RenderTarget) {
                let mut camera = Camera {
                    is_active: true,
                    order,
                    ..default()
                };
                camera.computed.target_info = Some(bevy::camera::RenderTargetInfo {
                    physical_size: UVec2::new(800, 600),
                    scale_factor: 1.0,
                });
                let mut ortho = OrthographicProjection::default_2d();
                ortho.update(800.0, 600.0);
                let projection = Projection::Orthographic(ortho);
                camera.computed.clip_from_view = projection.get_clip_from_view();
                (
                    camera,
                    GlobalTransform::from(Transform::from_translation(pos)),
                    projection,
                    RenderTarget::Window(WindowRef::Primary),
                )
            };

        // Unmarked UI overlay camera (mimics `GCameraArenaUi`: order 1 at origin, no marker).
        app.world_mut().spawn(make_camera(1, Vec3::ZERO));

        // Marked world camera (mimics `GCameraArena`: order 0 at (500, 300), with marker).
        let world_cam = app
            .world_mut()
            .spawn((
                make_camera(0, Vec3::new(500.0, 300.0, 0.0)),
                CustomSpritePickingCamera,
            ))
            .id();

        // Pointer centered in the 800x600 window -> hits (500, 300) via world_cam, (0, 0) via UI cam.
        let normalized_target = RenderTarget::Window(WindowRef::Primary)
            .normalize(Some(window_entity))
            .expect("normalized primary window target");
        let pointer_location = PointerLocation::new(Location {
            target: normalized_target,
            position: Vec2::new(400.0, 300.0),
        });
        app.world_mut().spawn((PointerId::Mouse, pointer_location));

        let mat = app
            .world_mut()
            .resource_mut::<Assets<CustomMaterial1>>()
            .add(CustomMaterial1::from_texture(Handle::default()));
        let sprite_entity = app
            .world_mut()
            .spawn((
                MeshMaterial2d(mat),
                GlobalTransform::from(Transform::from_xyz(500.0, 300.0, 1.0)),
                Pickable::default(),
                ViewVisibility::HIDDEN,
            ))
            .id();
        // Force visible for the test without needing the full rendering visibility propagation plugin.
        app.world_mut()
            .entity_mut(sprite_entity)
            .get_mut::<ViewVisibility>()
            .unwrap()
            .set_visible();

        (app, world_cam, sprite_entity, window_entity)
    }

    #[test]
    fn picks_sprite_via_marked_world_camera_ignoring_unmarked_ui_overlay() {
        let (mut app, world_cam, sprite_entity, _) = make_test_app();
        assert!(
            app.world()
                .resource::<CustomSpritePickingSettings>()
                .require_markers,
            "CustomSpritePickingSettings::default() must require markers"
        );
        app.world_mut()
            .resource_mut::<CustomSpritePickingSettings>()
            .picking_mode = CustomSpritePickingMode::BoundingBox;

        app.update();

        let hits: Vec<PointerHits> = app
            .world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .drain()
            .collect();
        assert_eq!(hits.len(), 1, "expected exactly one PointerHits message");
        assert_eq!(hits[0].picks.len(), 1);
        assert_eq!(hits[0].picks[0].0, sprite_entity);
        assert_eq!(hits[0].picks[0].1.camera, world_cam);
    }

    #[test]
    fn prefers_marked_camera_even_when_require_markers_is_false() {
        let (mut app, world_cam, sprite_entity, _) = make_test_app();
        {
            let mut settings = app
                .world_mut()
                .resource_mut::<CustomSpritePickingSettings>();
            settings.require_markers = false;
            settings.picking_mode = CustomSpritePickingMode::BoundingBox;
        }

        app.update();

        let hits: Vec<PointerHits> = app
            .world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .drain()
            .collect();
        assert_eq!(
            hits.len(),
            1,
            "expected marked camera to beat unmarked UI camera"
        );
        assert_eq!(hits[0].picks[0].0, sprite_entity);
        assert_eq!(hits[0].picks[0].1.camera, world_cam);
    }
}
