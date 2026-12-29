use bevy::prelude::*;
use unboard_core::components::spawning::VanEntryPoint;
use uncommon_states_core::UIContextState;
use unfog_core::components::MiasmaSource;
use unghost_core::components::logic::ghost_breach::GhostBreach;
use unghost_core::resources::haunt_state::HauntState;
use unghost_core::resources::rf_anomaly::RfAnomalyField;
use unmission_core::types::SimulationState;
use unspatial_core::position::Position;

/// Syncs the decoupled [`RfAnomalyField`] from `VanEntryPoint` tiles, active `MiasmaSource`
/// haunting anomalies, and scalar `HauntState` agitation.
///
/// Strictly read-only with respect to floor electronics: NEVER mutates `Electronic.glitch_timer`.
pub(crate) fn sync_rf_anomaly_field(
    mut rf_field: ResMut<RfAnomalyField>,
    haunt_state: Option<Res<HauntState>>,
    q_van_entries: Query<&Position, With<VanEntryPoint>>,
    q_anomalies: Query<&Position, Or<(With<MiasmaSource>, With<GhostBreach>)>>,
) {
    if rf_field.van_anchor().is_none() {
        let mut sum = Vec3::ZERO;
        let mut count = 0u32;
        for pos in q_van_entries.iter() {
            if pos.is_finite() {
                sum += pos.to_vec3();
                count += 1;
            }
        }
        if count > 0 {
            let centroid = sum / count as f32;
            rf_field.set_van_anchor(Some(Position {
                x: centroid.x,
                y: centroid.y,
                z: centroid.z,
                visual_priority: 0.0,
            }));
        }
    }

    let agitation = haunt_state
        .as_deref()
        .map(|h| {
            h.ghost_rage_ratio
                .max(h.ghost_warning_intensity)
                .clamp(0.0, 1.0)
        })
        .unwrap_or(0.0);

    rf_field.set_anomalies(q_anomalies.iter().map(|pos| (*pos, agitation)));
}

fn clear_rf_anomaly_field(mut rf_field: ResMut<RfAnomalyField>) {
    rf_field.clear();
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<RfAnomalyField>()
        .add_systems(OnExit(UIContextState::InGame), clear_rf_anomaly_field)
        .add_systems(
            OnEnter(SimulationState::TearingDown),
            clear_rf_anomaly_field,
        )
        .add_systems(
            Update,
            sync_rf_anomaly_field.run_if(in_state(SimulationState::Ready)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ungear_core::components::core::Electronic;

    #[test]
    fn sync_rf_field_computes_chord_loss_without_touching_local_electronic_glitch_timer() {
        let mut app = App::new();
        app.init_resource::<RfAnomalyField>()
            .init_resource::<HauntState>()
            .add_systems(Update, sync_rf_anomaly_field);

        app.world_mut()
            .resource_mut::<HauntState>()
            .ghost_rage_ratio = 0.8;

        // Van centroid at (10, 0, 0) from two VanEntryPoint tiles.
        app.world_mut()
            .spawn((VanEntryPoint, Position::new_i64(9, 0, 0)));
        app.world_mut()
            .spawn((VanEntryPoint, Position::new_i64(11, 0, 0)));

        // Anomaly crossing midpoint (5, 0, 0).
        app.world_mut()
            .spawn((MiasmaSource::default(), Position::new_i64(5, 0, 0)));

        // Physical floor sensor at (0, 0, 0) with clean local Electronic component.
        let sensor = app
            .world_mut()
            .spawn((Position::new_i64(0, 0, 0), Electronic::default()))
            .id();

        app.update();

        let rf_field = app.world().resource::<RfAnomalyField>();
        let anchor = rf_field.van_anchor().expect("van anchor should be cached");
        assert!((anchor.x - 10.0).abs() < 1e-4);

        let sensor_pos = *app.world().entity(sensor).get::<Position>().unwrap();
        let loss = rf_field.sample_to_van(&sensor_pos);
        assert!(
            loss > 0.85,
            "expected strong RF loss when anomaly crosses midpoint, got {loss}"
        );

        // Crucial guarantee: physical floor device Electronic.glitch_timer remains untouched at 0.0.
        let elec = app.world().entity(sensor).get::<Electronic>().unwrap();
        assert_eq!(elec.glitch_timer, 0.0);
        assert_eq!(elec.glitch_intensity, 0.0);
    }

    #[test]
    fn sync_rf_field_includes_ghost_breach_without_miasma_source() {
        let mut app = App::new();
        app.init_resource::<RfAnomalyField>()
            .init_resource::<HauntState>()
            .add_systems(Update, sync_rf_anomaly_field);

        app.world_mut()
            .resource_mut::<HauntState>()
            .ghost_rage_ratio = 0.9;
        app.world_mut()
            .spawn((VanEntryPoint, Position::new_i64(10, 0, 0)));
        // Pure Join Client breach entity may lack MiasmaSource.
        app.world_mut()
            .spawn((GhostBreach, Position::new_i64(5, 0, 0)));

        app.update();

        let rf_field = app.world().resource::<RfAnomalyField>();
        let loss = rf_field.sample_to_van(&Position::new_i64(0, 0, 0));
        assert!(
            loss > 0.85,
            "expected GhostBreach without MiasmaSource to contribute RF loss, got {loss}"
        );
    }
}
