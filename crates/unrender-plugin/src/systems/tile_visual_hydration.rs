use bevy::prelude::*;
use unboard_core::entity::ResolutionFactor;
use unmapload_core::components::TileVisualRef;
use unrender_std::board::tiledata::PreMesh;
use unrender_std::custom_material1::CustomMaterial1;
use unrender_std::utils::quadcc::QuadCC;
use untmxmap_core::tiled::AtlasData;
use untmxmap_core::tiled::MapTileSetDb;

/// Marker inserted once a [`TileVisualRef`] has been resolved against [`MapTileSetDb`].
#[derive(Component)]
pub(crate) struct TileVisualHydrated;

/// Hydrate core tile visual references into render components on client builds.
/// Retries on subsequent frames if [`MapTileSetDb`] does not yet contain the referenced tileset.
fn hydrate_tile_visual_refs(
    mut commands: Commands,
    mut materials1: ResMut<Assets<CustomMaterial1>>,
    mut meshes: ResMut<Assets<Mesh>>,
    tilesetdb: Res<MapTileSetDb>,
    mut q_tiles: Query<
        (Entity, &TileVisualRef, Option<&mut Transform>),
        (With<TileVisualRef>, Without<TileVisualHydrated>),
    >,
) {
    for (entity, visual_ref, transform) in q_tiles.iter_mut() {
        let Some(tileset) = tilesetdb.db.get(&visual_ref.tileset) else {
            debug!(
                "hydrate_tile_visual_refs: deferring entity {:?} until tileset '{}' is registered",
                entity, visual_ref.tileset
            );
            continue;
        };

        let visibility = Visibility::Hidden;

        match &tileset.data {
            AtlasData::Sheet((_handle, cmat)) => {
                let mut cmat = cmat.clone();
                cmat.data.upscale_factor = tileset.factor;
                cmat.data.sheet_idx = visual_ref.tileuid;
                cmat.data.y_anchor = tileset.y_anchor;
                cmat.data.color.set_alpha(0.0);
                cmat.data.gamma = 0.1;
                cmat.data.gbl = 0.1;
                cmat.data.gbr = 0.1;
                cmat.data.gtl = 0.1;
                cmat.data.gtr = 0.1;

                let sprite_size = Vec2::new(
                    cmat.data.sprite_width * 1.005,
                    cmat.data.sprite_height * 1.005,
                );
                let sprite_anchor = Vec2::new(
                    sprite_size.x / 2.0,
                    sprite_size.y * (0.5 - tileset.y_anchor),
                );
                let base_quad = Mesh::from(QuadCC::new(sprite_size, sprite_anchor));
                let mesh_handle = meshes.add(base_quad);

                let tile_factor = if cmat.data.upscale_factor > 0.0 {
                    cmat.data.upscale_factor
                } else {
                    tileset.factor
                };
                let mat_handle = materials1.add(cmat);
                let rf = ResolutionFactor(tile_factor).ratio();
                let mut scale = Vec3::new(rf, rf, 1.0);
                if visual_ref.flip_x {
                    scale.x = -rf;
                }

                commands.entity(entity).insert((
                    PreMesh::Mesh(mesh_handle.into()),
                    MeshMaterial2d(mat_handle),
                    ResolutionFactor(tile_factor),
                    visibility,
                    TileVisualHydrated,
                ));

                if let Some(mut transform) = transform {
                    transform.scale = scale;
                } else {
                    commands.entity(entity).insert(Transform::from_scale(scale));
                }
            }
            AtlasData::Tiles(v_img) => {
                let Some((image_handle, mut cmat)) =
                    v_img.get(visual_ref.tileuid as usize).cloned()
                else {
                    warn!(
                        "hydrate_tile_visual_refs: tileuid {} out of range for tileset '{}'",
                        visual_ref.tileuid, visual_ref.tileset
                    );
                    commands.entity(entity).insert(TileVisualHydrated);
                    continue;
                };

                cmat.data.sheet_cols = 1;
                cmat.data.sheet_rows = 1;
                cmat.data.sheet_idx = 0;
                cmat.data.y_anchor = tileset.y_anchor;
                cmat.data.color.set_alpha(0.0);
                cmat.data.gamma = 0.1;
                cmat.data.gbl = 0.1;
                cmat.data.gbr = 0.1;
                cmat.data.gtl = 0.1;
                cmat.data.gtr = 0.1;

                let tile_factor = if cmat.data.upscale_factor > 0.0 {
                    cmat.data.upscale_factor
                } else {
                    tileset.factor
                };
                let mat_handle = materials1.add(cmat);
                let sprite_anchor = Vec2::new(0.5, 0.5 - tileset.y_anchor);

                let rf = ResolutionFactor(tile_factor).ratio();
                let mut scale = Vec3::new(rf, rf, 1.0);
                if visual_ref.flip_x {
                    scale.x = -rf;
                }

                commands.entity(entity).insert((
                    PreMesh::Image {
                        sprite_anchor,
                        image_handle,
                    },
                    MeshMaterial2d(mat_handle),
                    ResolutionFactor(tile_factor),
                    visibility,
                    TileVisualHydrated,
                ));

                if let Some(mut transform) = transform {
                    transform.scale = scale;
                } else {
                    commands.entity(entity).insert(Transform::from_scale(scale));
                }
            }
            AtlasData::Headless => {
                debug!(
                    "hydrate_tile_visual_refs: headless atlas for tileset '{}' entity {:?}",
                    visual_ref.tileset, entity
                );
                commands.entity(entity).insert(TileVisualHydrated);
            }
        }
    }
}

fn clear_tile_visual_hydrated_on_exit(
    mut commands: Commands,
    q: Query<Entity, With<TileVisualHydrated>>,
) {
    for entity in q.iter() {
        commands.entity(entity).remove::<TileVisualHydrated>();
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Update, hydrate_tile_visual_refs);
    app.add_systems(
        OnExit(uncommon_states_core::UIContextState::InGame),
        clear_tile_visual_hydrated_on_exit,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use untmxmap_core::tiled::MapTileSet;

    #[test]
    fn hydrate_tile_visual_refs_retries_when_tileset_db_populates_later() {
        let mut app = App::new();
        app.init_resource::<Assets<CustomMaterial1>>();
        app.init_resource::<Assets<Mesh>>();
        app.init_resource::<MapTileSetDb>();
        app_setup(&mut app);

        let entity = app
            .world_mut()
            .spawn(TileVisualRef {
                tileset: "late_sheet".to_string(),
                tileuid: 0,
                flip_x: false,
            })
            .id();

        // First update: tileset missing -> deferred (not marked hydrated).
        app.update();
        assert!(
            app.world()
                .entity(entity)
                .get::<TileVisualHydrated>()
                .is_none()
        );

        // Populate MapTileSetDb on a later frame -> retry succeeds and marks hydrated.
        struct MemReader(&'static [u8]);
        impl tiled::ResourceReader for MemReader {
            type Resource = std::io::Cursor<&'static [u8]>;
            type Error = std::io::Error;
            fn read_from(&mut self, _: &std::path::Path) -> Result<Self::Resource, Self::Error> {
                Ok(std::io::Cursor::new(self.0))
            }
        }
        const TSX: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<tileset version="1.10" name="late_sheet" tilewidth="32" tileheight="32" tilecount="1" columns="1"/>"#;
        let mut loader = tiled::Loader::with_cache_and_reader(
            tiled::DefaultResourceCache::new(),
            MemReader(TSX),
        );
        let tileset = std::sync::Arc::new(
            loader
                .load_tsx_tileset("late_sheet.tsx")
                .expect("minimal tsx should parse"),
        );
        app.world_mut().resource_mut::<MapTileSetDb>().db.insert(
            "late_sheet".to_string(),
            MapTileSet {
                tileset,
                y_anchor: 0.0,
                factor: 1.0,
                data: AtlasData::Headless,
            },
        );
        app.update();
        assert!(
            app.world()
                .entity(entity)
                .get::<TileVisualHydrated>()
                .is_some()
        );
    }
}
