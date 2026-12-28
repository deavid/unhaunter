use bevy::prelude::*;
use unboard_core::components::mapcolor::MapColor;
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::visibility_data::VisibilityData;
use uncommon_states_core::UIContextState;
use unghost_core::assets::GhostAssets;
use unghost_core::components::logic::miasma_hazard_orb::MiasmaHazardOrb;
use unplayer_core::components::MainPlayer;
use unrender_std::components::sprite_layer::SpriteLayer;
use unrender_std::components::visuals::Emissive;
use unreplicon_core::resources::LocalPlayerRole;
use unspatial_core::position::Position;

const ORB_BASE_SCALE: f32 = 0.875;
const ORB_PULSE_AMP: f32 = 0.14;
const ORB_EMISSIVE_PEAK: f32 = 7.5;
const ORB_LOS_VIS_EPS: f32 = 0.001;

#[derive(Component)]
pub(crate) struct MiasmaHazardVisualHydrated;

pub(crate) fn hydrate_miasma_hazard_visuals(
    mut commands: Commands,
    ghost_assets: Option<Res<GhostAssets>>,
    q_added: Query<Entity, (With<MiasmaHazardOrb>, Without<MiasmaHazardVisualHydrated>)>,
) {
    let Some(ghost_assets) = ghost_assets else {
        return;
    };

    for entity in q_added.iter() {
        commands
            .entity(entity)
            .insert(Sprite {
                image: ghost_assets.miasma_orb.clone(),
                color: Color::linear_rgba(1.0, 0.14, 0.08, 0.0),
                ..default()
            })
            .insert(MapColor {
                color: Color::linear_rgba(1.0, 0.14, 0.08, 0.0),
            })
            .insert(Emissive {
                color: Color::linear_rgba(1.0, 0.12, 0.05, 1.0),
                intensity: 0.0,
                pulse_speed: 2.5,
                ..default()
            })
            .insert(Transform::from_scale(Vec3::new(
                ORB_BASE_SCALE,
                ORB_BASE_SCALE,
                1.0,
            )))
            .insert(SpriteLayer(6.0))
            .insert(Visibility::Hidden)
            .insert(MiasmaHazardVisualHydrated);
    }
}

pub(crate) fn animate_miasma_hazard_visuals(
    board_topology: Option<Res<BoardTopology>>,
    q_vf: Query<&VisibilityData, With<MainPlayer>>,
    mut q: Query<(
        &MiasmaHazardOrb,
        &Position,
        &mut MapColor,
        &mut Sprite,
        &mut Emissive,
        &mut Transform,
        &mut Visibility,
    )>,
) {
    let vf = q_vf.single().ok();
    let map_size = board_topology.as_deref().map(|b| b.map_size);

    for (orb, pos, mut map_color, mut sprite, mut emissive, mut transform, mut visibility) in
        q.iter_mut()
    {
        let los_vis = match (vf, map_size) {
            (Some(vf), Some(map_size)) => pos
                .to_board_position()
                .ndidx_checked(map_size)
                .and_then(|idx| vf.visibility_field.get(idx).copied())
                .unwrap_or(0.0)
                .clamp(0.0, 1.0),
            _ => 0.0,
        };

        if los_vis <= ORB_LOS_VIS_EPS {
            *visibility = Visibility::Hidden;
            map_color.color.set_alpha(0.0);
            sprite.color.set_alpha(0.0);
            emissive.intensity = 0.0;
            continue;
        }

        *visibility = Visibility::Inherited;
        let fade_in = (orb.time_alive / 0.8).clamp(0.0, 1.0);
        let fade_out = ((orb.max_lifetime - orb.time_alive) / 1.5).clamp(0.0, 1.0);
        let alpha = fade_in.min(fade_out) * los_vis;

        map_color.color.set_alpha(alpha * 0.95);
        sprite.color.set_alpha(alpha * 0.95);
        emissive.intensity = ORB_EMISSIVE_PEAK * alpha;
        let scale = ORB_BASE_SCALE + (orb.time_alive * 2.5 + orb.phase_offset).sin() * ORB_PULSE_AMP;
        transform.scale = Vec3::new(scale, scale, 1.0);
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        (
            hydrate_miasma_hazard_visuals,
            animate_miasma_hazard_visuals,
        )
            .run_if(resource_exists::<LocalPlayerRole>)
            .run_if(in_state(UIContextState::InGame)),
    );
}
