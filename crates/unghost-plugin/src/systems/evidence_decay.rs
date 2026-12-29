use bevy::prelude::*;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::resources::current_evidence_readings::CurrentEvidenceReadings;
use unmetrics_core::metrics::SendMetric;

use crate::metrics;

const DECAY_START_THRESHOLD_SECONDS: f64 = 0.1; // 100ms
const FULL_DECAY_DURATION_SECONDS: f64 = 10.0; // Time for clarity to go from 1.0 to 0.0 if not updated

fn decay_evidence_clarity_system(
    mut evidence_readings: ResMut<CurrentEvidenceReadings>,
    time: Res<Time>,
    mut last_report: Local<f64>,
) {
    let measure = metrics::EVIDENCE_DECAY.time_measure();
    let current_game_time = time.elapsed_secs_f64();
    let delta_seconds_for_decay = time.delta_secs_f64();

    let can_report = current_game_time - *last_report > 5.0;

    for evidence_type in Evidence::all() {
        // Iterate through all defined evidence types
        let idx = evidence_type as usize;
        if idx < evidence_readings.readings.len() {
            let reading = &mut evidence_readings.readings[idx];

            if reading.clarity > 0.0 {
                if can_report {
                    *last_report = current_game_time;
                    debug!(
                        "Evidence clarity for {:?}: {:.1}%",
                        evidence_type,
                        reading.clarity * 100.0
                    );
                }
                // Only decay if there's clarity to begin with
                let time_since_last_update = current_game_time - reading.last_updated_time;

                if time_since_last_update > DECAY_START_THRESHOLD_SECONDS {
                    let decay_rate_per_second = 1.0 / FULL_DECAY_DURATION_SECONDS;
                    let decay_this_frame = decay_rate_per_second * delta_seconds_for_decay;

                    reading.clarity -= decay_this_frame as f32;
                    reading.clarity = reading.clarity.clamp(0.0, 1.0);

                    if reading.clarity < 0.001 {
                        // If effectively zero
                        reading.clarity = 0.0;
                        reading._source_gear_entity = None;
                    }
                    // We don't touch last_updated_time here; decay doesn't count as an "update" by a source.
                }
            }
        }
    }
    measure.end_ms();
}

fn reset_current_evidence_readings(mut evidence_readings: ResMut<CurrentEvidenceReadings>) {
    *evidence_readings = CurrentEvidenceReadings::default();
}

pub(crate) fn app_setup(app: &mut App) {
    use uncommon_states_core::UIContextState;
    use unmission_core::events::LevelReadyEvent;
    use unmission_core::types::SimulationState;

    app.add_systems(
        Update,
        decay_evidence_clarity_system.run_if(in_state(UIContextState::InGame)),
    );
    app.add_systems(
        Update,
        reset_current_evidence_readings.run_if(on_message::<LevelReadyEvent>),
    );
    app.add_systems(
        OnExit(UIContextState::InGame),
        reset_current_evidence_readings,
    );
    app.add_systems(
        OnEnter(SimulationState::TearingDown),
        reset_current_evidence_readings,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::state::app::StatesPlugin;
    use uncommon_states_core::UIContextState;
    use unmission_core::events::LevelReadyEvent;
    use unmission_core::types::SimulationState;

    fn build_reset_test_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.init_state::<UIContextState>();
        app.init_state::<SimulationState>();
        app.add_message::<LevelReadyEvent>();
        app.init_resource::<CurrentEvidenceReadings>();
        app_setup(&mut app);
        app
    }

    fn seed_clarity(app: &mut App, evidence: Evidence, value: f32) {
        let mut readings = app.world_mut().resource_mut::<CurrentEvidenceReadings>();
        readings.readings[evidence as usize].clarity = value;
        readings.readings[evidence as usize].last_updated_time = 42.0;
    }

    #[test]
    fn current_evidence_readings_resets_on_exit_in_game() {
        let mut app = build_reset_test_app();
        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::InGame);
        app.update();

        seed_clarity(&mut app, Evidence::EMFLevel5, 0.9);
        assert!(
            app.world()
                .resource::<CurrentEvidenceReadings>()
                .is_clearly_visible(Evidence::EMFLevel5, 0.5)
        );

        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::MainMenu);
        app.update();

        let reading = app
            .world()
            .resource::<CurrentEvidenceReadings>()
            .get_reading(Evidence::EMFLevel5)
            .copied()
            .unwrap();
        assert_eq!(reading.clarity, 0.0);
        assert_eq!(reading.last_updated_time, 0.0);
    }

    #[test]
    fn current_evidence_readings_resets_on_tearing_down() {
        let mut app = build_reset_test_app();
        app.world_mut()
            .resource_mut::<NextState<SimulationState>>()
            .set(SimulationState::Ready);
        app.update();

        seed_clarity(&mut app, Evidence::UVEctoplasm, 0.85);

        app.world_mut()
            .resource_mut::<NextState<SimulationState>>()
            .set(SimulationState::TearingDown);
        app.update();

        assert_eq!(
            app.world()
                .resource::<CurrentEvidenceReadings>()
                .get_reading(Evidence::UVEctoplasm)
                .unwrap()
                .clarity,
            0.0
        );
    }

    #[test]
    fn current_evidence_readings_resets_on_level_ready_event() {
        let mut app = build_reset_test_app();
        app.update();

        seed_clarity(&mut app, Evidence::FloatingOrbs, 0.95);

        app.world_mut()
            .write_message(LevelReadyEvent { open_van: false });
        app.update();

        assert_eq!(
            app.world()
                .resource::<CurrentEvidenceReadings>()
                .get_reading(Evidence::FloatingOrbs)
                .unwrap()
                .clarity,
            0.0
        );
    }
}
