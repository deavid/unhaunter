use bevy::prelude::*;

use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::events::{EvidenceClarityThresholdCrossed, GhostActualTypeChanged};
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::resources::current_evidence_readings::{
    CurrentEvidenceReadings, HIGH_CLARITY_THRESHOLD,
};

#[derive(Resource, Debug, Default)]
struct ClarityThresholdState {
    prev_above: [bool; 8],
}

fn reset_clarity_threshold_state(mut state: ResMut<ClarityThresholdState>) {
    *state = ClarityThresholdState::default();
}

/// Monitors `CurrentEvidenceReadings` for threshold crossings and emits events on rising/falling edges.
///
/// Runs without a state gate so events are captured even when the player is not in the truck.
fn push_clarity_threshold_events(
    evidence_readings: Res<CurrentEvidenceReadings>,
    mut writer: MessageWriter<EvidenceClarityThresholdCrossed>,
    mut state: ResMut<ClarityThresholdState>,
) {
    for evidence in Evidence::all() {
        let idx = evidence as usize;
        let clarity = evidence_readings
            .get_reading(evidence)
            .map_or(0.0, |r| r.clarity);
        let now_above = clarity >= HIGH_CLARITY_THRESHOLD;
        if now_above != state.prev_above[idx] {
            state.prev_above[idx] = now_above;
            writer.write(EvidenceClarityThresholdCrossed {
                evidence,
                above_threshold: now_above,
            });
        }
    }
}

/// Emits `GhostActualTypeChanged` whenever the `GhostSprite` component changes.
///
/// Runs without a state gate; `GhostSprite` is spawned at mission start, before the truck opens.
fn push_ghost_type_changed(
    q_ghost: Query<&GhostSprite, Changed<GhostSprite>>,
    mut writer: MessageWriter<GhostActualTypeChanged>,
) {
    for gs in q_ghost.iter() {
        writer.write(GhostActualTypeChanged {
            ghost_type: gs.class,
        });
    }
}

pub(crate) fn app_setup(app: &mut App) {
    use uncommon_states_core::UIContextState;
    use unmission_core::events::LevelReadyEvent;
    use unmission_core::types::SimulationState;

    app.init_resource::<ClarityThresholdState>();
    app.add_systems(
        FixedUpdate,
        (push_clarity_threshold_events, push_ghost_type_changed),
    );
    app.add_systems(
        Update,
        reset_clarity_threshold_state.run_if(on_message::<LevelReadyEvent>),
    );
    app.add_systems(
        OnExit(UIContextState::InGame),
        reset_clarity_threshold_state,
    );
    app.add_systems(
        OnEnter(SimulationState::TearingDown),
        reset_clarity_threshold_state,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::state::app::StatesPlugin;
    use uncommon_states_core::UIContextState;
    use unmission_core::events::LevelReadyEvent;
    use unmission_core::types::SimulationState;

    #[test]
    fn prev_above_resets_on_level_ready_event() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.init_state::<UIContextState>();
        app.init_state::<SimulationState>();
        app.add_message::<LevelReadyEvent>();
        app.add_message::<EvidenceClarityThresholdCrossed>();
        app.add_message::<GhostActualTypeChanged>();
        app.init_resource::<CurrentEvidenceReadings>();
        app_setup(&mut app);

        app.world_mut()
            .resource_mut::<ClarityThresholdState>()
            .prev_above[Evidence::EMFLevel5 as usize] = true;

        app.world_mut()
            .write_message(LevelReadyEvent { open_van: false });
        app.update();

        assert!(
            !app.world().resource::<ClarityThresholdState>().prev_above
                [Evidence::EMFLevel5 as usize]
        );
    }

    #[test]
    fn prev_above_resets_on_exit_in_game() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.init_state::<UIContextState>();
        app.init_state::<SimulationState>();
        app.add_message::<LevelReadyEvent>();
        app.add_message::<EvidenceClarityThresholdCrossed>();
        app.add_message::<GhostActualTypeChanged>();
        app.init_resource::<CurrentEvidenceReadings>();
        app_setup(&mut app);

        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::InGame);
        app.update();

        app.world_mut()
            .resource_mut::<ClarityThresholdState>()
            .prev_above[Evidence::UVEctoplasm as usize] = true;

        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::MainMenu);
        app.update();

        assert!(
            !app.world().resource::<ClarityThresholdState>().prev_above
                [Evidence::UVEctoplasm as usize]
        );
    }
}
