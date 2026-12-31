use bevy::prelude::*;
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::visibility_data::VisibilityData;
use uncommon_states_core::UIContextState;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::components::presentation::spectral::SpectralClarity;
use unlight_core::resources::light_grid::LightGrid;
use unlight_core::types::light::LightFieldData;
use unmission_core::types::SimulationState;
use unplayer_core::components::MainPlayer;
use unrender_std::components::visuals::Ethereal;
use unrender_std::custom_material1::CustomMaterial1;
use unreplicon_core::resources::LocalPlayerRole;
use unspatial_core::position::Position;

const RL_AFTERIMAGE_CLARITY_THRESHOLD: f32 = 0.15;
const RL_AFTERIMAGE_RED_THRESHOLD: f32 = 0.02;
const RL_AFTERIMAGE_RED_DOMINANCE_MIN_SHARE: f32 = 0.55;
const RL_AFTERIMAGE_MIN_SRC_ALPHA: f32 = 0.05;
const RL_AFTERIMAGE_LOS_VIS_EPS: f32 = 0.001;
const RL_AFTERIMAGE_MIN_MOVE_DIST: f32 = 0.25;
const RL_AFTERIMAGE_INTERVAL_SECS: f32 = 0.14;
const RL_AFTERIMAGE_LIFETIME_SECS: f32 = 0.55;
const RL_AFTERIMAGE_MAX_PER_GHOST: usize = 3;
const RL_AFTERIMAGE_START_ALPHA: f32 = 0.85;
const RL_INK_RGB: (f32, f32, f32) = (0.48, 0.06, 0.08);
const RL_AFTERIMAGE_AMBIENT_RGB: (f32, f32, f32) = (0.12, 0.01, 0.015);
const RL_AFTERIMAGE_MIN_GAMMA: f32 = 1.25;

#[inline]
fn sanitize_nonneg(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

/// Returns `true` only when an active Red Torch beam (`additional.red > 0.02`) hits
/// the tile AND the additional red channel itself accounts for the dominant share
/// (`total_r > total_g && total_r > total_b`, `additional.red / (total_r + total_g + total_b) >= 0.55`)
/// of total RGB illumination (`lux * color`, extra white `additional.visible`,
/// `additional.red`, and `additional.ultraviolet`).
/// Pitch-black, warm ambient rooms with trace red scatter, white flashlights, and UV beams return `false`.
pub(crate) fn has_dominant_red_light(ld: &LightFieldData) -> bool {
    let red_additional = sanitize_nonneg(ld.additional.red);
    if red_additional <= RL_AFTERIMAGE_RED_THRESHOLD {
        return false;
    }

    let lux = sanitize_nonneg(ld.lux);
    let room_r = lux * sanitize_nonneg(ld.color.0);
    let room_g = lux * sanitize_nonneg(ld.color.1);
    let room_b = lux * sanitize_nonneg(ld.color.2);

    // `tiles.rs` adds `lf.lux` into `additional.visible` when populating `LightGrid`,
    // so subtract `lux` to isolate extra white flashlight / ambient visible light without
    // double-counting prebaked room illumination.
    let extra_visible = (sanitize_nonneg(ld.additional.visible) - lux).max(0.0);
    let uv = sanitize_nonneg(ld.additional.ultraviolet);

    // Match `crates/ungearitems-plugin/src/registration.rs`:
    // RedTorch emits `Color::srgb(1.0, 0.20, 0.07)`; UVTorch emits `Color::srgb(0.60, 0.25, 1.00)`.
    let total_r = room_r + extra_visible + red_additional + 0.60 * uv;
    let total_g = room_g + extra_visible + 0.20 * red_additional + 0.25 * uv;
    let total_b = room_b + extra_visible + 0.07 * red_additional + 1.00 * uv;

    let total_rgb = total_r + total_g + total_b;
    if total_rgb <= 0.0 {
        return false;
    }

    total_r > total_g
        && total_r > total_b
        && (red_additional / total_rgb) >= RL_AFTERIMAGE_RED_DOMINANCE_MIN_SHARE
}

#[inline]
fn source_material_alpha(mat: &CustomMaterial1) -> f32 {
    mat.data
        .color
        .alpha
        .max(mat.data.ctl.alpha)
        .max(mat.data.ctr.alpha)
        .max(mat.data.cbl.alpha)
        .max(mat.data.cbr.alpha)
}

/// Client-only motion afterimage ("shutter-burn frame") spawned behind an `RLPresence`
/// ghost moving through a Red Torch beam.
#[derive(Component, Debug)]
struct RlAfterimage {
    owner: Entity,
    age: f32,
    lifetime: f32,
}

/// Per-ghost client presentation tracker for throttling RL afterimages.
#[derive(Component, Debug)]
struct RlAfterimageTracker {
    last_pos: Position,
    last_transform: Transform,
    cooldown: f32,
}

#[allow(clippy::too_many_arguments)]
fn spawn_rl_afterimages(
    mut commands: Commands,
    time: Res<Time>,
    local_player_role: Option<Res<LocalPlayerRole>>,
    board_topology: Option<Res<BoardTopology>>,
    light_grid: Option<Res<LightGrid>>,
    mut materials: Option<ResMut<Assets<CustomMaterial1>>>,
    q_vf: Query<&VisibilityData, With<MainPlayer>>,
    q_ghosts: Query<
        (
            Entity,
            &Position,
            &Transform,
            &SpectralClarity,
            &Ethereal,
            &Mesh2d,
            &MeshMaterial2d<CustomMaterial1>,
            Option<&mut RlAfterimageTracker>,
        ),
        With<GhostSprite>,
    >,
    q_existing: Query<(Entity, &RlAfterimage)>,
) {
    if local_player_role.is_none() {
        return;
    }
    let (Some(light_grid), Some(materials)) = (light_grid, materials.as_mut()) else {
        return;
    };

    let vf = q_vf.single().ok();
    let map_size = board_topology.as_deref().map(|b| b.map_size);
    let dt = time.delta_secs();
    for (entity, pos, transform, clarity, ethereal, mesh2d, mat_handle, tracker_opt) in q_ghosts {
        let Some(mut tracker) = tracker_opt else {
            commands.entity(entity).insert(RlAfterimageTracker {
                last_pos: *pos,
                last_transform: *transform,
                cooldown: RL_AFTERIMAGE_INTERVAL_SECS,
            });
            continue;
        };

        tracker.cooldown += dt;

        let bpos = pos.to_board_position();
        let los_vis = match (vf, map_size) {
            (Some(vf), Some(map_size)) => bpos
                .ndidx_checked(map_size)
                .and_then(|idx| vf.visibility_field.get(idx).copied())
                .unwrap_or(0.0),
            _ => 0.0,
        };
        let has_los = los_vis > RL_AFTERIMAGE_LOS_VIS_EPS;

        let red_dominant = match map_size {
            Some(map_size) => bpos
                .ndidx_checked(map_size)
                .and_then(|idx| light_grid.light_field.get(idx))
                .is_some_and(has_dominant_red_light),
            None => light_grid
                .light_field
                .get(bpos.ndidx())
                .is_some_and(has_dominant_red_light),
        };

        let src_alpha = materials
            .get(&mat_handle.0)
            .map(source_material_alpha)
            .unwrap_or(0.0);

        let eligible = has_los
            && src_alpha > RL_AFTERIMAGE_MIN_SRC_ALPHA
            && clarity.rl > RL_AFTERIMAGE_CLARITY_THRESHOLD
            && red_dominant
            && !ethereal.warning_active
            && !ethereal.threat_active;

        let moved = pos.distance(&tracker.last_pos) >= RL_AFTERIMAGE_MIN_MOVE_DIST;

        if eligible && moved && tracker.cooldown >= RL_AFTERIMAGE_INTERVAL_SECS {
            // Cap live afterimages per ghost by despawning the oldest first.
            let mut owned: Vec<(Entity, f32)> = q_existing
                .iter()
                .filter(|(_, img)| img.owner == entity)
                .map(|(e, img)| (e, img.age))
                .collect();
            owned.sort_by(|a, b| b.1.total_cmp(&a.1));
            while owned.len() >= RL_AFTERIMAGE_MAX_PER_GHOST {
                let (oldest, _) = owned.remove(0);
                commands.entity(oldest).despawn();
            }

            if let Some(src_mat) = materials.get(&mat_handle.0) {
                let mut cloned = src_mat.clone();
                let ink: LinearRgba = Color::srgba(
                    RL_INK_RGB.0,
                    RL_INK_RGB.1,
                    RL_INK_RGB.2,
                    RL_AFTERIMAGE_START_ALPHA,
                )
                .into();
                cloned.data.color = ink;
                // CustomMaterial1's WGSL shader multiplies by interpolated corner tints
                // (ctl/ctr/cbl/cbr) and adds ambient_color — it does not read data.color.
                cloned.data.ctl = ink;
                cloned.data.ctr = ink;
                cloned.data.cbl = ink;
                cloned.data.cbr = ink;
                cloned.data.ambient_color = LinearRgba::new(
                    RL_AFTERIMAGE_AMBIENT_RGB.0,
                    RL_AFTERIMAGE_AMBIENT_RGB.1,
                    RL_AFTERIMAGE_AMBIENT_RGB.2,
                    0.0,
                );
                cloned.data.gamma = cloned.data.gamma.max(RL_AFTERIMAGE_MIN_GAMMA);
                cloned.data.gtl = cloned.data.gtl.max(RL_AFTERIMAGE_MIN_GAMMA);
                cloned.data.gtr = cloned.data.gtr.max(RL_AFTERIMAGE_MIN_GAMMA);
                cloned.data.gbl = cloned.data.gbl.max(RL_AFTERIMAGE_MIN_GAMMA);
                cloned.data.gbr = cloned.data.gbr.max(RL_AFTERIMAGE_MIN_GAMMA);
                let new_mat_handle = materials.add(cloned);

                let mut spawn_tf = tracker.last_transform;
                spawn_tf.translation.z -= 0.01;

                commands.spawn((
                    Mesh2d(mesh2d.0.clone()),
                    MeshMaterial2d(new_mat_handle),
                    spawn_tf,
                    RlAfterimage {
                        owner: entity,
                        age: 0.0,
                        lifetime: RL_AFTERIMAGE_LIFETIME_SECS,
                    },
                ));
            }

            tracker.last_pos = *pos;
            tracker.last_transform = *transform;
            tracker.cooldown = 0.0;
        } else if !eligible {
            tracker.last_pos = *pos;
            tracker.last_transform = *transform;
        }
    }
}

fn tick_rl_afterimages(
    mut commands: Commands,
    time: Res<Time>,
    mut materials: Option<ResMut<Assets<CustomMaterial1>>>,
    q_ghosts: Query<(), With<GhostSprite>>,
    mut q_afterimages: Query<(Entity, &mut RlAfterimage, &MeshMaterial2d<CustomMaterial1>)>,
) {
    let dt = time.delta_secs();
    for (entity, mut img, mat_handle) in &mut q_afterimages {
        img.age += dt;
        if img.age >= img.lifetime || !q_ghosts.contains(img.owner) {
            commands.entity(entity).despawn();
            continue;
        }

        if let Some(materials) = materials.as_mut()
            && let Some(mat) = materials.get_mut(&mat_handle.0)
        {
            let frac = (1.0 - img.age / img.lifetime).clamp(0.0, 1.0);
            let alpha = RL_AFTERIMAGE_START_ALPHA * frac;
            let ink: LinearRgba =
                Color::srgba(RL_INK_RGB.0, RL_INK_RGB.1, RL_INK_RGB.2, alpha).into();
            mat.data.color = ink;
            mat.data.ctl = ink;
            mat.data.ctr = ink;
            mat.data.cbl = ink;
            mat.data.cbr = ink;
            mat.data.ambient_color = LinearRgba::new(
                RL_AFTERIMAGE_AMBIENT_RGB.0 * frac,
                RL_AFTERIMAGE_AMBIENT_RGB.1 * frac,
                RL_AFTERIMAGE_AMBIENT_RGB.2 * frac,
                0.0,
            );
        }
    }
}

fn cleanup_rl_afterimages(
    mut commands: Commands,
    q_afterimages: Query<Entity, With<RlAfterimage>>,
) {
    for entity in q_afterimages.iter() {
        commands.entity(entity).despawn();
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        (spawn_rl_afterimages, tick_rl_afterimages)
            .chain()
            .run_if(in_state(UIContextState::InGame)),
    )
    .add_systems(OnExit(UIContextState::InGame), cleanup_rl_afterimages)
    .add_systems(
        OnEnter(SimulationState::TearingDown),
        cleanup_rl_afterimages,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    #[test]
    fn tick_rl_afterimages_fades_and_despawns_on_expiry_or_owner_gone() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            200,
        )));
        app.init_resource::<Assets<CustomMaterial1>>();
        app.add_systems(Update, tick_rl_afterimages);

        let owner = app.world_mut().spawn(GhostSprite::default()).id();
        let mat_handle = app
            .world_mut()
            .resource_mut::<Assets<CustomMaterial1>>()
            .add(CustomMaterial1::from_texture(Handle::default()));
        let img_ent = app
            .world_mut()
            .spawn((
                MeshMaterial2d(mat_handle.clone()),
                RlAfterimage {
                    owner,
                    age: 0.0,
                    lifetime: RL_AFTERIMAGE_LIFETIME_SECS,
                },
            ))
            .id();

        // First update initializes Bevy Time; second update advances 200ms (< 450ms).
        app.update();
        app.update();
        assert!(app.world().get_entity(img_ent).is_ok());
        let mat = app
            .world()
            .resource::<Assets<CustomMaterial1>>()
            .get(&mat_handle)
            .unwrap();
        let alpha_mid = mat.data.color.alpha;
        assert!(alpha_mid > 0.0 && alpha_mid < RL_AFTERIMAGE_START_ALPHA);
        assert_eq!(mat.data.ctl.alpha, alpha_mid);
        assert_eq!(mat.data.ctr.alpha, alpha_mid);
        assert_eq!(mat.data.cbl.alpha, alpha_mid);
        assert_eq!(mat.data.cbr.alpha, alpha_mid);

        // After 600ms total (> 550ms): despawned.
        app.update();
        app.update();
        assert!(app.world().get_entity(img_ent).is_err());
    }

    #[test]
    fn dominant_red_light_gate_rejects_darkness_white_uv_and_triggers_on_red_torch() {
        use unlight_core::types::light::LightData;

        // (a) Pitch-black and ambient unlit darkness must NEVER trigger.
        assert!(!has_dominant_red_light(&LightFieldData::default()));
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                visible: 0.0001,
                red: 0.0,
                infrared: 0.0,
                ultraviolet: 0.0,
            },
        }));
        // Sub-threshold red and non-finite poisoned inputs must also return false.
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                red: 0.02,
                ..Default::default()
            },
        }));
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: f32::NAN,
            color: (f32::INFINITY, 0.0, 0.0),
            transmissivity: 1.0,
            additional: LightData {
                red: f32::NAN,
                ..Default::default()
            },
        }));

        // (b) Neutral white room / flashlight, green tint, and UV light must NOT trigger.
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 1.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                visible: 1.0001,
                ..Default::default()
            },
        }));
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                visible: 1.5,
                ..Default::default()
            },
        }));
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                ultraviolet: 1.2,
                ..Default::default()
            },
        }));
        // White flashlight or bright white room light washing out a Red Torch must NOT trigger.
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                visible: 1.0,
                red: 0.35,
                ..Default::default()
            },
        }));
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 0.8,
            color: (0.2, 0.9, 0.3),
            transmissivity: 1.0,
            additional: LightData {
                visible: 0.8,
                red: 0.25,
                ..Default::default()
            },
        }));
        // UV overpowering Red Torch must NOT trigger.
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                red: 0.25,
                ultraviolet: 1.0,
                ..Default::default()
            },
        }));
        // Warm ambient room with trace red scatter (0.021) must NOT trigger.
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 0.5,
            color: (1.0, 0.30, 0.10),
            transmissivity: 1.0,
            additional: LightData {
                visible: 0.5,
                red: 0.021,
                ..Default::default()
            },
        }));
        // UVTorch alone (even with trace red scatter) must NOT trigger.
        assert!(!has_dominant_red_light(&LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                red: 0.05,
                ultraviolet: 1.2,
                ..Default::default()
            },
        }));

        // (c) Real Red Torch beam in darkness or overpowering faint ambient light triggers cleanly.
        assert!(has_dominant_red_light(&LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                visible: 0.0001,
                red: 0.15,
                ..Default::default()
            },
        }));
        assert!(has_dominant_red_light(&LightFieldData {
            lux: 0.05,
            color: (0.8, 0.9, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                visible: 0.0501,
                red: 0.50,
                ..Default::default()
            },
        }));
    }

    fn setup_afterimage_app(
        src_alpha: f32,
        los_vis: f32,
    ) -> (App, Entity, Handle<CustomMaterial1>) {
        use bevy::time::TimeUpdateStrategy;
        use std::time::Duration;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            200,
        )));
        app.insert_resource(LocalPlayerRole);
        app.init_resource::<BoardTopology>();
        app.world_mut().resource_mut::<BoardTopology>().map_size = (1, 1, 1);
        app.init_resource::<LightGrid>();
        app.init_resource::<Assets<CustomMaterial1>>();
        app.add_systems(Update, spawn_rl_afterimages);

        let visibility_field = app
            .world()
            .resource::<LightGrid>()
            .light_field
            .map(|_| los_vis);
        app.world_mut()
            .spawn((MainPlayer, VisibilityData { visibility_field }));

        let mut src_mat = CustomMaterial1::from_texture(Handle::default());
        let visible_tint = LinearRgba::new(1.0, 1.0, 1.0, src_alpha);
        src_mat.data.color = visible_tint;
        src_mat.data.ctl = visible_tint;
        src_mat.data.ctr = visible_tint;
        src_mat.data.cbl = visible_tint;
        src_mat.data.cbr = visible_tint;
        let mat_handle = app
            .world_mut()
            .resource_mut::<Assets<CustomMaterial1>>()
            .add(src_mat);
        let ghost = app
            .world_mut()
            .spawn((
                GhostSprite::default(),
                Position::new_i64(0, 0, 0),
                Transform::default(),
                SpectralClarity {
                    rl: 0.9,
                    ..Default::default()
                },
                Ethereal::default(),
                Mesh2d::default(),
                MeshMaterial2d(mat_handle.clone()),
            ))
            .id();
        (app, ghost, mat_handle)
    }

    #[test]
    fn spawn_rl_afterimages_respects_dominant_red_gate_and_applies_boosted_visibility() {
        use unlight_core::types::light::LightData;

        let (mut app, ghost, _mat_handle) = setup_afterimage_app(1.0, 1.0);

        // Frame 1: inserts RlAfterimageTracker without spawning.
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&RlAfterimage>()
                .iter(app.world())
                .count(),
            0
        );

        // (a) Moving in pitch-black darkness must spawn ZERO afterimages.
        app.world_mut().get_mut::<Position>(ghost).unwrap().x = 0.35;
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&RlAfterimage>()
                .iter(app.world())
                .count(),
            0
        );

        // (b) Moving under a neutral white flashlight or UV beam must spawn ZERO afterimages.
        app.world_mut().resource_mut::<LightGrid>().light_field[(0, 0, 0)] = LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                visible: 1.5,
                ultraviolet: 0.8,
                ..Default::default()
            },
        };
        app.world_mut().get_mut::<Position>(ghost).unwrap().x = 0.0;
        app.update();
        assert_eq!(
            app.world_mut()
                .query::<&RlAfterimage>()
                .iter(app.world())
                .count(),
            0
        );

        // (c) Moving under a dominant Red Torch beam spawns an afterimage with boosted visibility.
        app.world_mut().resource_mut::<LightGrid>().light_field[(0, 0, 0)] = LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                visible: 0.0001,
                red: 0.35,
                ..Default::default()
            },
        };
        app.world_mut().get_mut::<Position>(ghost).unwrap().x = 0.35;
        app.update();

        let spawned: Vec<(Entity, Handle<CustomMaterial1>)> = app
            .world_mut()
            .query::<(Entity, &RlAfterimage, &MeshMaterial2d<CustomMaterial1>)>()
            .iter(app.world())
            .map(|(e, _, m)| (e, m.0.clone()))
            .collect();
        assert_eq!(spawned.len(), 1);

        let mat = app
            .world()
            .resource::<Assets<CustomMaterial1>>()
            .get(&spawned[0].1)
            .unwrap();
        assert!(
            (mat.data.ctl.alpha - RL_AFTERIMAGE_START_ALPHA).abs() < 1e-4
                && RL_AFTERIMAGE_START_ALPHA >= 0.80,
            "expected boosted alpha >= 0.80, got {}",
            mat.data.ctl.alpha
        );
        assert!(
            mat.data.ambient_color.red > 0.05,
            "expected non-zero red ambient_color boost, got {:?}",
            mat.data.ambient_color
        );
        assert!(
            mat.data.gamma >= RL_AFTERIMAGE_MIN_GAMMA,
            "expected boosted gamma >= {RL_AFTERIMAGE_MIN_GAMMA}, got {}",
            mat.data.gamma
        );
    }

    #[test]
    fn spawn_rl_afterimages_skips_low_alpha_and_occluded_ghosts() {
        use unlight_core::types::light::LightData;

        let red_beam = LightFieldData {
            lux: 0.0,
            color: (1.0, 1.0, 1.0),
            transmissivity: 1.0,
            additional: LightData {
                visible: 0.0001,
                red: 0.35,
                ..Default::default()
            },
        };

        // Low-alpha source material (<= 0.05) with full LoS must NOT spawn.
        let (mut app_low_alpha, ghost_a, _mat_a) = setup_afterimage_app(0.02, 1.0);
        app_low_alpha
            .world_mut()
            .resource_mut::<LightGrid>()
            .light_field[(0, 0, 0)] = red_beam.clone();
        app_low_alpha.update();
        app_low_alpha
            .world_mut()
            .get_mut::<Position>(ghost_a)
            .unwrap()
            .x = 0.35;
        app_low_alpha.update();
        assert_eq!(
            app_low_alpha
                .world_mut()
                .query::<&RlAfterimage>()
                .iter(app_low_alpha.world())
                .count(),
            0
        );

        // Full alpha source material behind a wall (LoS == 0.0) must NOT spawn.
        let (mut app_occluded, ghost_b, _mat_b) = setup_afterimage_app(1.0, 0.0);
        app_occluded
            .world_mut()
            .resource_mut::<LightGrid>()
            .light_field[(0, 0, 0)] = red_beam;
        app_occluded.update();
        app_occluded
            .world_mut()
            .get_mut::<Position>(ghost_b)
            .unwrap()
            .x = 0.35;
        app_occluded.update();
        assert_eq!(
            app_occluded
                .world_mut()
                .query::<&RlAfterimage>()
                .iter(app_occluded.world())
                .count(),
            0
        );
    }
}
