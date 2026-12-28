use bevy::prelude::*;
use unfog_core::miasma::MiasmaGrid;
use ungearitems_core::components::sage::SageBundleData;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unreplicon_core::resources::AuthorityRole;
use unspatial_core::position::Position;

pub(crate) fn update_sage_skeleton(
    mut q_sage: Query<
        (Entity, &mut SageBundleData),
        With<unreplicon_core::ownership::LocallyOwned>,
    >,
    q_triggered: Query<&uninteraction_core::interaction::Triggered>,
    mut commands: Commands,
) {
    for (entity, mut sage) in q_sage.iter_mut() {
        if q_triggered.get(entity).is_ok() && !sage.is_active && !sage.consumed {
            sage.is_active = true;
            commands
                .entity(entity)
                .remove::<uninteraction_core::interaction::Triggered>();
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
}
