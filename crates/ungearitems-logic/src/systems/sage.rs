use bevy::prelude::*;
use unfog_core::miasma::MiasmaGrid;
use ungearitems_core::components::sage::SageBundleData;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unreplicon_core::resources::AuthorityRole;
use unspatial_core::position::Position;

#[derive(Component, Debug, Clone)]
pub(crate) struct SageBurnTimer(pub Timer);

pub(crate) fn update_sage_skeleton(
    time: Res<Time>,
    authority: Option<Res<AuthorityRole>>,
    mut q_sage: Query<(
        Entity,
        &mut SageBundleData,
        Option<&mut SageBurnTimer>,
        Has<unreplicon_core::ownership::LocallyOwned>,
    )>,
    q_triggered: Query<&uninteraction_core::interaction::Triggered>,
    mut commands: Commands,
) {
    let is_authority = authority.is_some();
    for (entity, mut sage, burn_timer, is_locally_owned) in q_sage.iter_mut() {
        if is_locally_owned && q_triggered.get(entity).is_ok() {
            commands
                .entity(entity)
                .remove::<uninteraction_core::interaction::Triggered>();
            if !sage.is_active && !sage.consumed {
                sage.is_active = true;
                commands
                    .entity(entity)
                    .insert(SageBurnTimer(Timer::from_seconds(
                        SageBundleData::BURN_DURATION_SECS,
                        TimerMode::Once,
                    )));
                continue;
            }
        }

        if (is_locally_owned || is_authority) && sage.is_active && !sage.consumed {
            if let Some(mut timer) = burn_timer {
                timer.0.tick(time.delta());
                if timer.0.is_finished() {
                    sage.is_active = false;
                    sage.consumed = true;
                    commands.entity(entity).remove::<SageBurnTimer>();
                }
            } else {
                // Ensure a transferred or pre-activated bundle still finishes burning
                // even on a dedicated server where SageBundleSkin is absent.
                commands
                    .entity(entity)
                    .insert(SageBurnTimer(Timer::from_seconds(
                        SageBundleData::BURN_DURATION_SECS,
                        TimerMode::Once,
                    )));
            }
        }
    }
}

pub(crate) fn sage_authority_system(
    q_sage: Query<(&SageBundleData, &Position)>,
    mut q_ghost: Query<(&mut GhostSprite, &Position)>,
    _authority: Res<AuthorityRole>,
    time: Res<Time>,
) {
    let dt = time.delta_secs();
    for (sage, sage_pos) in q_sage.iter() {
        if sage.is_active && !sage.consumed {
            for (mut ghost, ghost_pos) in q_ghost.iter_mut() {
                let dist2 = sage_pos.distance2(ghost_pos);
                if dist2 < 6.0 * 6.0 {
                    let dist = dist2.sqrt();
                    let factor = 1.0 / (1.0 + dist);

                    ghost.rage = (ghost.rage - (30.0 * dt * factor)).max(0.0);
                    ghost.calm_time_secs = (ghost.calm_time_secs + (10.0 * dt * factor)).min(30.0);
                }
            }
        }
    }
}

pub(crate) fn sage_miasma_system(
    q_sage: Query<(&SageBundleData, &Position)>,
    time: Res<Time>,
    mut miasma_grid: ResMut<MiasmaGrid>,
) {
    let dt = time.delta_secs();
    let (width, height, depth) = miasma_grid.smoke_field.dim();
    for (sage, sage_pos) in q_sage.iter() {
        if sage.is_active && !sage.consumed {
            let bpos = sage_pos.to_board_position();
            if bpos.is_valid((width, height, depth)) {
                miasma_grid.smoke_field[bpos.ndidx()] += 0.12 * dt;
                miasma_grid.pressure_field[bpos.ndidx()] *= 0.9;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array3;
    use std::time::Duration;

    #[test]
    fn sage_authority_system_calms_ghost_without_miasma_grid() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f32(0.5));
        app.insert_resource(time);
        app.insert_resource(AuthorityRole);
        app.add_systems(Update, sage_authority_system);

        app.world_mut().spawn((
            SageBundleData {
                is_active: true,
                consumed: false,
            },
            Position::new_i64(2, 2, 0),
        ));
        let ghost_entity = app
            .world_mut()
            .spawn((
                GhostSprite {
                    rage: 50.0,
                    calm_time_secs: 0.0,
                    ..default()
                },
                Position::new_i64(3, 2, 0),
            ))
            .id();

        app.update();

        let ghost = app.world().get::<GhostSprite>(ghost_entity).unwrap();
        assert!(ghost.rage < 50.0);
        assert!(ghost.calm_time_secs > 0.0);
    }

    #[test]
    fn sage_miasma_system_updates_miasma_grid() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f32(0.5));
        app.insert_resource(time);
        app.insert_resource(MiasmaGrid {
            pressure_field: Array3::from_elem((4, 4, 1), 100.0),
            velocity_field: Array3::from_elem((4, 4, 1), Vec2::ZERO),
            smoke_field: Array3::from_elem((4, 4, 1), 0.0),
            room_modifiers: Default::default(),
        });
        app.add_systems(Update, sage_miasma_system);

        app.world_mut().spawn((
            SageBundleData {
                is_active: true,
                consumed: false,
            },
            Position::new_i64(1, 2, 0),
        ));

        app.update();

        let miasma = app.world().resource::<MiasmaGrid>();
        assert!(miasma.smoke_field[(1, 2, 0)] > 0.0);
        assert!(miasma.pressure_field[(1, 2, 0)] < 100.0);
    }

    #[test]
    fn update_sage_skeleton_burns_and_consumes_without_skin() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        app.insert_resource(time);
        app.add_systems(Update, update_sage_skeleton);

        let sage_entity = app
            .world_mut()
            .spawn((
                SageBundleData::default(),
                unreplicon_core::ownership::LocallyOwned,
                uninteraction_core::interaction::Triggered,
            ))
            .id();

        app.update();
        let sage = app.world().get::<SageBundleData>(sage_entity).unwrap();
        assert!(sage.is_active);
        assert!(!sage.consumed);
        assert!(app.world().get::<SageBurnTimer>(sage_entity).is_some());

        // Advance past BURN_DURATION_SECS
        time.advance_by(Duration::from_secs_f32(
            SageBundleData::BURN_DURATION_SECS + 0.1,
        ));
        app.insert_resource(time);
        app.update();

        let sage = app.world().get::<SageBundleData>(sage_entity).unwrap();
        assert!(!sage.is_active);
        assert!(sage.consumed);
        assert!(app.world().get::<SageBurnTimer>(sage_entity).is_none());
    }

    #[test]
    fn dropped_lit_sage_continues_burning_on_authority_without_locally_owned() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        app.insert_resource(time);
        app.insert_resource(AuthorityRole);
        app.add_systems(Update, update_sage_skeleton);

        let sage_entity = app
            .world_mut()
            .spawn((
                SageBundleData {
                    is_active: true,
                    consumed: false,
                },
                SageBurnTimer(Timer::from_seconds(
                    SageBundleData::BURN_DURATION_SECS,
                    TimerMode::Once,
                )),
            ))
            .id();

        time.advance_by(Duration::from_secs_f32(
            SageBundleData::BURN_DURATION_SECS + 0.1,
        ));
        app.insert_resource(time);
        app.update();

        let sage = app.world().get::<SageBundleData>(sage_entity).unwrap();
        assert!(!sage.is_active);
        assert!(sage.consumed);
        assert!(app.world().get::<SageBurnTimer>(sage_entity).is_none());
    }
}
