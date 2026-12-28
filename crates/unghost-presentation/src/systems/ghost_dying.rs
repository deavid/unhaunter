use bevy::prelude::*;
use bevy::sprite::Sprite;
use rand::prelude::*;
use unboard_core::components::mapcolor::MapColor;
use unboard_core::entity::GameSprite;
use unboard_core::resources::board_topology::BoardTopology;
use unboard_core::resources::visibility_data::VisibilityData;
use uncommon_app_core::random_seed;
use uncommon_states_core::UIContextState;
use unghost_core::components::logic::ghost_death::GhostDeathSignal;
use unghost_core::components::presentation::ghost_dying::GhostDying;
use unlight_core::resources::exhale_light::{ExhaleLightPulse, ExhaleLightPulses, pulse_intensity};
use unmission_core::types::SimulationState;
use unplayer_core::components::MainPlayer;
use unrender_std::components::sprite_layer::SpriteLayer;
use unrender_std::components::visuals::Emissive;
use unreplicon_core::resources::LocalPlayerRole;
use unspatial_core::perspective::to_screen_coord;
use unspatial_core::position::Position;

#[derive(Component)]
struct GhostDeathSmokeParticle {
    timer: Timer,
    dx: f32,
    dy: f32,
}

#[derive(Component)]
struct ExhaleLightHalo {
    age_secs: f32,
    duration_secs: f32,
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<ExhaleLightPulses>();
    app.add_systems(
        Update,
        (
            start_ghost_dying_visuals_system,
            tick_ghost_dying_visuals_system,
            ghost_dying_visuals_system,
            tick_ghost_death_smoke_system,
            tick_exhale_light_pulses_system,
        )
            .run_if(in_state(UIContextState::InGame))
            .run_if(resource_exists::<LocalPlayerRole>),
    );
    app.add_systems(
        OnExit(UIContextState::InGame),
        cleanup_exhale_light_visuals,
    );
    app.add_systems(
        OnEnter(SimulationState::TearingDown),
        cleanup_exhale_light_visuals,
    );
}

fn start_ghost_dying_visuals_system(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut exhale_pulses: Option<ResMut<ExhaleLightPulses>>,
    query: Query<
        (Entity, &GhostDeathSignal, Option<&Position>),
        (Added<GhostDeathSignal>, Without<GhostDying>),
    >,
) {
    for (entity, death_signal, pos_opt) in query.iter() {
        commands
            .entity(entity)
            .insert(GhostDying::new(death_signal.duration_secs));

        if let Some(pos) = pos_opt {
            const PULSE_DURATION: f32 = 4.0;
            const PULSE_COLOR: [f32; 3] = [0.90, 0.95, 1.0];
            if let Some(pulses) = exhale_pulses.as_deref_mut() {
                pulses.pulses.push(ExhaleLightPulse {
                    pos: [pos.x, pos.y, pos.z],
                    age_secs: 0.0,
                    duration_secs: PULSE_DURATION,
                    radius: 7.5,
                    color: PULSE_COLOR,
                    intensity: 2.8,
                });
            }

            commands.spawn((
                Sprite {
                    image: asset_server.load("img/particle_glow.png"),
                    color: Color::linear_rgba(PULSE_COLOR[0], PULSE_COLOR[1], PULSE_COLOR[2], 0.0),
                    ..default()
                },
                *pos,
                GameSprite,
                MapColor {
                    color: Color::linear_rgba(PULSE_COLOR[0], PULSE_COLOR[1], PULSE_COLOR[2], 0.0),
                },
                Emissive {
                    color: Color::linear_rgba(PULSE_COLOR[0], PULSE_COLOR[1], PULSE_COLOR[2], 1.0),
                    intensity: 0.0,
                    ..default()
                },
                SpriteLayer(6.5),
                Visibility::Hidden,
                Transform::from_translation(to_screen_coord(*pos)).with_scale(Vec3::splat(6.0)),
                ExhaleLightHalo {
                    age_secs: 0.0,
                    duration_secs: PULSE_DURATION,
                },
            ));
        }
    }
}

fn tick_exhale_light_pulses_system(
    mut commands: Commands,
    time: Res<Time>,
    mut exhale_pulses: Option<ResMut<ExhaleLightPulses>>,
    board_topology: Option<Res<BoardTopology>>,
    q_vf: Query<&VisibilityData, With<MainPlayer>>,
    mut q_halos: Query<(
        Entity,
        &Position,
        &mut ExhaleLightHalo,
        &mut MapColor,
        &mut Sprite,
        &mut Emissive,
        &mut Transform,
        &mut Visibility,
    )>,
) {
    let dt = time.delta_secs();
    if let Some(pulses) = exhale_pulses.as_deref_mut() {
        for pulse in &mut pulses.pulses {
            pulse.age_secs += dt;
        }
        pulses
            .pulses
            .retain(|pulse| pulse.age_secs < pulse.duration_secs);
    }

    let vf = q_vf.single().ok();
    let map_size = board_topology.as_deref().map(|b| b.map_size);

    for (
        entity,
        pos,
        mut halo,
        mut map_color,
        mut sprite,
        mut emissive,
        mut transform,
        mut visibility,
    ) in q_halos.iter_mut()
    {
        halo.age_secs += dt;
        if halo.age_secs >= halo.duration_secs {
            commands.entity(entity).despawn();
            continue;
        }

        let los_vis = match (vf, map_size) {
            (Some(vf), Some(map_size)) => pos
                .to_board_position()
                .ndidx_checked(map_size)
                .and_then(|idx| vf.visibility_field.get(idx).copied())
                .unwrap_or(0.0)
                .clamp(0.0, 1.0),
            _ => 0.0,
        };

        if los_vis <= 0.001 {
            *visibility = Visibility::Hidden;
            map_color.color.set_alpha(0.0);
            sprite.color.set_alpha(0.0);
            emissive.intensity = 0.0;
            continue;
        }

        *visibility = Visibility::Inherited;
        let env = pulse_intensity(&ExhaleLightPulse {
            pos: [0.0; 3],
            age_secs: halo.age_secs,
            duration_secs: halo.duration_secs,
            radius: 1.0,
            color: [1.0; 3],
            intensity: 1.0,
        });
        let alpha = env * 0.45 * los_vis;
        map_color.color.set_alpha(alpha);
        sprite.color.set_alpha(alpha);
        emissive.intensity = env * 3.5;

        let progress = (halo.age_secs / halo.duration_secs).clamp(0.0, 1.0);
        let scale = 6.0 + 9.0 * progress;
        transform.scale = Vec3::new(scale, scale, 1.0);
    }
}

fn cleanup_exhale_light_visuals(
    mut commands: Commands,
    mut exhale_pulses: Option<ResMut<ExhaleLightPulses>>,
    q_halos: Query<Entity, With<ExhaleLightHalo>>,
) {
    if let Some(pulses) = exhale_pulses.as_deref_mut() {
        pulses.pulses.clear();
    }
    for entity in q_halos.iter() {
        commands.entity(entity).despawn();
    }
}

fn tick_ghost_dying_visuals_system(
    mut commands: Commands,
    time: Res<Time>,
    asset_server: Res<AssetServer>,
    mut query: Query<(&mut GhostDying, Option<&Position>)>,
) {
    let mut rng = random_seed::rng();
    for (mut dying, pos_opt) in query.iter_mut() {
        dying.timer.tick(time.delta());

        let rem_f = dying.timer.remaining_secs() / dying.timer.duration().as_secs_f32();
        if dying.timer.remaining_secs() > 0.0 {
            let roll_chance = ((1.0 - rem_f) / 3.0) as f64;
            if let Some(pos) = pos_opt.filter(|_| rng.random_bool(roll_chance)) {
                commands
                    .spawn((
                        Sprite {
                            image: asset_server.load("img/smoke.png"),
                            color: Color::NONE,
                            ..default()
                        },
                        *pos,
                        GameSprite,
                        MapColor {
                            color: Color::srgba(1.0, 1.0, 1.0, 0.20),
                        },
                        SpriteLayer::default(),
                    ))
                    .insert(
                        Transform::from_translation(to_screen_coord(*pos))
                            .with_scale(Vec3::new(0.2, 0.2, 0.2)),
                    )
                    .insert(GhostDeathSmokeParticle {
                        timer: Timer::from_seconds(5.0, TimerMode::Once),
                        dx: rng.random_range(-0.9..0.9),
                        dy: rng.random_range(-0.9..0.9),
                    });
            }
        }
    }
}

fn tick_ghost_death_smoke_system(
    mut commands: Commands,
    time: Res<Time>,
    mut smoke_particles: Query<(
        Entity,
        &mut Position,
        &mut Transform,
        &mut GhostDeathSmokeParticle,
        &mut MapColor,
    )>,
) {
    let dt = time.delta_secs();
    for (entity, mut position, mut transform, mut smoke_particle, mut map_color) in
        smoke_particles.iter_mut()
    {
        smoke_particle.timer.tick(time.delta());
        if smoke_particle.timer.just_finished() {
            commands.entity(entity).despawn();
            continue;
        }

        let elap = smoke_particle.timer.elapsed_secs();
        let rem = smoke_particle.timer.remaining_secs();
        let a = ((elap * 3.0)
            .clamp(0.0, 1.0)
            .min((rem / 2.0 - 0.01).clamp(0.0, 1.0)))
        .powf(2.0);
        map_color.color.set_alpha(a * 0.4);

        position.z += 0.3 * dt / (1.0 + elap.powi(2));
        position.x += smoke_particle.dx * dt;
        position.y += smoke_particle.dy * dt;
        transform.scale.x += 0.1 * dt;
        transform.scale.y += 0.1 * dt;
    }
}

fn ghost_dying_visuals_system(mut query: Query<(&GhostDying, &mut MapColor)>) {
    for (dying, mut map_color) in query.iter_mut() {
        let rem_f = dying.timer.remaining_secs() / dying.timer.duration().as_secs_f32();
        map_color.color.set_alpha(rem_f.powi(2));
    }
}
