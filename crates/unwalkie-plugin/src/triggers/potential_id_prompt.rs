use bevy::prelude::*;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use unghost_core::difficulty_ext::DifficultyGhostExt;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::resources::current_evidence_readings::CurrentEvidenceReadings;
use uninvestigation_core::resources::potential_id_timer::{PotentialIDData, PotentialIDTimer};
use unmission_core::events::LevelReadyEvent;
use unmission_core::resources::HauntingClearedState;
use unmission_core::types::SimulationState;
use unplayer_core::components::{MainPlayer, PlayerSpectating};
use unreplicon_core::components::MissionGoalEntity;
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::{
    events::walkie_types::{WalkieEvent, WalkieTalkingEvent},
    resources::WalkiePlay,
};

fn reset_potential_id_timer_on_exit(mut timer: ResMut<PotentialIDTimer>) {
    timer.data = None;
}

#[allow(clippy::too_many_arguments)]
fn potential_id_prompt_system(
    mut timer: ResMut<PotentialIDTimer>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    mut ev_level_ready: Option<MessageReader<LevelReadyEvent>>,
    q_active_player: Query<(), (With<MainPlayer>, Without<PlayerSpectating>)>,
    current_evidence_readings: Res<CurrentEvidenceReadings>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    difficulty: Res<CurrentDifficulty>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    time: Res<Time>,
) {
    if ev_level_ready
        .as_mut()
        .is_some_and(|r| r.read().count() > 0)
    {
        timer.data = None;
    }

    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::PotentialGhostIDWithNewEvidence))
        && let Some(ref potential_data) = timer.data
    {
        walkie_play.evidence_hinted_not_logged_via_walkie =
            Some((potential_data.evidence, time.elapsed_secs_f64()));
        timer.data = None;
    }

    let difficulty_info = &difficulty.0;
    if !difficulty_info.is_tutorial_difficulty()
        || *app_state.get() != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || haunting_cleared.as_deref().is_some_and(|s| s.cleared)
        || q_active_player.is_empty()
    {
        timer.data = None;
        return;
    }
    let Ok(ghost_guess) = q_gg.single() else {
        timer.data = None;
        return;
    };

    const HIGH_CLARITY_THRESHOLD: f32 = 0.75;
    const PROMPT_DELAY_SECONDS: f32 = 20.0;

    // --- Part e: Handle Loss of Condition for Active Timer (run this first) ---
    if let Some(ref potential_data) = timer.data {
        let timed_evidence = potential_data.evidence;
        let Some(ev_reading) = current_evidence_readings.get_reading(timed_evidence) else {
            return;
        };
        if ev_reading.clarity < HIGH_CLARITY_THRESHOLD {
            // info!("Clarity for timed evidence {:?} dropped. Clearing timer.", timed_evidence);
            timer.data = None;
        } else {
            // Re-simulate to check if it still leads to one ghost
            let mut simulated_found_evidences = ghost_guess.evidences_found.clone();
            simulated_found_evidences.insert(timed_evidence);
            let simulated_missing_evidences = ghost_guess.evidences_missing.clone();
            let mission_ghosts = difficulty.0.ghost_set().as_vec();
            let mut possible_ghosts_recheck = Vec::new();

            for ghost_candidate in mission_ghosts {
                if ghost_guess.ghosts_discarded.contains(&ghost_candidate) {
                    continue;
                }
                let mut is_compatible = true;
                for found_ev in &simulated_found_evidences {
                    if !ghost_candidate.evidences().contains(found_ev) {
                        is_compatible = false;
                        break;
                    }
                }
                if !is_compatible {
                    continue;
                }
                for missing_ev in &simulated_missing_evidences {
                    if ghost_candidate.evidences().contains(missing_ev) {
                        is_compatible = false;
                        break;
                    }
                }
                if is_compatible {
                    possible_ghosts_recheck.push(ghost_candidate);
                }
            }

            if possible_ghosts_recheck.len() != 1 {
                // info!("Timed evidence {:?} no longer leads to a single ghost. Clearing timer.", timed_evidence);
                timer.data = None;
            }
        }
    }

    // --- Part b & c: Identify "Newly" High-Clarity Evidence and Simulate Ghost ID ---
    // Only try to set a new timer if one isn't already active
    if timer.data.is_none() {
        for current_ev_candidate in Evidence::all() {
            let Some(ev_reading) = current_evidence_readings.get_reading(current_ev_candidate)
            else {
                return;
            };

            if ev_reading.clarity >= HIGH_CLARITY_THRESHOLD {
                // Check if this evidence is already found in the journal
                if ghost_guess.evidences_found.contains(&current_ev_candidate) {
                    continue; // Already logged, not "new" for this purpose
                }

                let mut simulated_found_evidences = ghost_guess.evidences_found.clone();
                simulated_found_evidences.insert(current_ev_candidate);
                let simulated_missing_evidences = ghost_guess.evidences_missing.clone();
                let mission_ghosts = difficulty.0.ghost_set().as_vec();
                let mut possible_ghosts = Vec::new();

                for ghost_candidate in mission_ghosts {
                    if ghost_guess.ghosts_discarded.contains(&ghost_candidate) {
                        continue;
                    }
                    let mut is_compatible = true;
                    for found_ev in &simulated_found_evidences {
                        if !ghost_candidate.evidences().contains(found_ev) {
                            is_compatible = false;
                            break;
                        }
                    }
                    if !is_compatible {
                        continue;
                    }
                    for missing_ev in &simulated_missing_evidences {
                        if ghost_candidate.evidences().contains(missing_ev) {
                            is_compatible = false;
                            break;
                        }
                    }
                    if is_compatible {
                        possible_ghosts.push(ghost_candidate);
                    }
                }

                if possible_ghosts.len() == 1 {
                    let identified_ghost = possible_ghosts[0];
                    timer.data = Some(PotentialIDData {
                        evidence: current_ev_candidate,
                        ghost_type: identified_ghost,
                        detection_time: time.elapsed_secs(),
                    });
                    break; // Start timer for the first one found, then process it next frame
                }
            }
        }
    }

    // --- Part d: Check Active Timer and Trigger Walkie ---
    if let Some(ref potential_data) = timer.data {
        let detection_time = potential_data.detection_time;

        if time.elapsed_secs() - detection_time > PROMPT_DELAY_SECONDS {
            crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::PotentialGhostIDWithNewEvidence,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            );
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Update, potential_id_prompt_system);
    app.add_systems(
        OnExit(UIContextState::InGame),
        reset_potential_id_timer_on_exit,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::state::app::StatesPlugin;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use undifficulty_core::difficulty::Difficulty;

    fn setup_potential_id_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(1)));
        app.init_state::<UIContextState>();
        app.init_state::<SimulationState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(NextState::Pending(SimulationState::Ready));
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter1));
        app.insert_resource(HauntingClearedState::default());
        app.init_resource::<PotentialIDTimer>();
        app.init_resource::<WalkiePlay>();
        app.add_message::<ProposeWalkieEvent>();
        app.add_message::<WalkieTalkingEvent>();

        let ghosts = Difficulty::TutorialChapter1.ghost_set().as_vec();
        let unique_ev = Evidence::all()
            .find(|ev| ghosts.iter().filter(|g| g.evidences().contains(ev)).count() == 1)
            .expect("expected distinguishing evidence");
        let mut readings = CurrentEvidenceReadings::default();
        readings.readings[unique_ev as usize].clarity = 0.9;
        app.insert_resource(readings);

        app.world_mut()
            .spawn((GhostGuess::default(), MissionGoalEntity));
        let player = app.world_mut().spawn(MainPlayer).id();
        app_setup(&mut app);
        app.update();
        (app, player)
    }

    #[test]
    fn potential_id_guards_spectator_cleared_non_ready_and_resets_on_exit() {
        let (mut app, player) = setup_potential_id_app();

        // Active living player in Ready state starts timer
        app.update();
        assert!(app.world().resource::<PotentialIDTimer>().data.is_some());

        // Spectator clears timer and prevents re-arming
        app.world_mut().entity_mut(player).insert(PlayerSpectating);
        app.update();
        assert!(app.world().resource::<PotentialIDTimer>().data.is_none());

        app.world_mut()
            .entity_mut(player)
            .remove::<PlayerSpectating>();
        app.update();
        assert!(app.world().resource::<PotentialIDTimer>().data.is_some());

        // HauntingClearedState.cleared clears timer
        app.insert_resource(HauntingClearedState {
            cleared: true,
            ..Default::default()
        });
        app.update();
        assert!(app.world().resource::<PotentialIDTimer>().data.is_none());

        app.insert_resource(HauntingClearedState {
            cleared: false,
            ..Default::default()
        });
        app.update();
        assert!(app.world().resource::<PotentialIDTimer>().data.is_some());

        // SimulationState != Ready clears timer
        app.insert_resource(NextState::Pending(SimulationState::TearingDown));
        app.update();
        assert!(app.world().resource::<PotentialIDTimer>().data.is_none());

        app.insert_resource(NextState::Pending(SimulationState::Ready));
        app.update();
        assert!(app.world().resource::<PotentialIDTimer>().data.is_some());

        // OnExit(UIContextState::InGame) clears timer
        app.insert_resource(NextState::Pending(UIContextState::MainMenu));
        app.update();
        assert!(app.world().resource::<PotentialIDTimer>().data.is_none());
    }
}
