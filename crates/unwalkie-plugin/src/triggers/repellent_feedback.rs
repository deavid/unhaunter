use bevy::prelude::*;
use bevy_platform::collections::{HashMap, HashSet};
use uncommon_states_core::UIContextState;
use unghost_core::components::presentation::repellent_particle::RepellentParticle;
use unghost_core::resources::signals::GhostHuntSignals;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;
use unreplicon_core::components::MissionGoalEntity;
use untruck_core::journal::ForceDiscardEvidenceEvent;
use unwalkie_core::events::walkie_types::{WalkieEvent, WalkieTalkingEvent};
use unwalkie_core::messages::ProposeIncorrectRepellentHint;
use unwalkie_core::resources::WalkiePlay;

const PROPOSAL_RETRY_COOLDOWN_SECS: f64 = 5.0;

// Track which repellent types have already given hints this mission.
// Clients never pick a discarded Evidence locally; they only notify authority
// which repellent type mismatched and await WalkieTalkingEvent confirmation.
#[derive(Resource, Default)]
struct RepellentHintsGiven {
    hints_given: HashSet<GhostType>,
    ready_to_play: HashSet<GhostType>, // Track which hints are ready to play when particle count drops
    pending_proposals: HashSet<GhostType>, // Proposed to authority, awaiting WalkieTalkingEvent
    last_proposed_time: HashMap<GhostType, f64>, // Per-repellent retry throttle
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<RepellentHintsGiven>()
        .add_systems(Update, repellent_feedback_trigger_system);
}

#[allow(clippy::too_many_arguments)]
fn repellent_feedback_trigger_system(
    time: Res<Time>,
    hunt_signals: Res<GhostHuntSignals>,
    repellent_particle_query: Query<&RepellentParticle>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    walkie_play: Res<WalkiePlay>,
    mut ev_propose_incorrect: MessageWriter<ProposeIncorrectRepellentHint>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    mut ev_force_discard: MessageWriter<ForceDiscardEvidenceEvent>,
    mut hints_given: ResMut<RepellentHintsGiven>,
    app_state: Res<State<UIContextState>>,
) {
    // Reset hints when not in game
    if *app_state.get() != UIContextState::InGame {
        if !hints_given.hints_given.is_empty()
            || !hints_given.ready_to_play.is_empty()
            || !hints_given.pending_proposals.is_empty()
            || !hints_given.last_proposed_time.is_empty()
        {
            debug!("RepellentFeedback: Resetting hints given due to leaving game");
            hints_given.hints_given.clear();
            hints_given.ready_to_play.clear();
            hints_given.pending_proposals.clear();
            hints_given.last_proposed_time.clear();
        }
        return;
    }
    let Ok(ghost_guess) = q_gg.single() else {
        return;
    };

    // Commit one-shot state and lock the local UI button only once WalkieTalkingEvent
    // confirms the authority actually accepted and broadcast IncorrectRepellentHint.
    // Authority owns selecting the evidence and mutating GhostGuess.
    for talking_ev in ev_walkie_talking.read() {
        if let WalkieEvent::IncorrectRepellentHint(discarded_ev) = talking_ev.event {
            let matched_repellents: Vec<GhostType> = hints_given
                .ready_to_play
                .iter()
                .chain(hints_given.pending_proposals.iter())
                .filter(|rt| rt.evidences().contains(&discarded_ev))
                .copied()
                .collect();

            for rt in matched_repellents {
                hints_given.pending_proposals.remove(&rt);
                hints_given.ready_to_play.remove(&rt);
                hints_given.last_proposed_time.remove(&rt);
                hints_given.hints_given.insert(rt);
            }

            // Fire the local UI event on all clients so the journal button locks immediately.
            ev_force_discard.write(ForceDiscardEvidenceEvent(discarded_ev));
        }
    }

    // Count incorrect particles and total particles by repellent type
    let mut incorrect_particle_counts: HashMap<GhostType, usize> = HashMap::new();
    let mut total_particle_counts: HashMap<GhostType, usize> = HashMap::new();
    for particle in repellent_particle_query.iter() {
        *total_particle_counts.entry(particle.class).or_insert(0) += 1;
        if particle.hit_incorrect {
            *incorrect_particle_counts.entry(particle.class).or_insert(0) += 1;
        }
    }

    // First check: Mark repellent types as ready to play when they reach 50+ incorrect particles
    for (repellent_type, count) in incorrect_particle_counts.iter() {
        if *count >= 50
            && !hints_given.hints_given.contains(repellent_type)
            && !hints_given.ready_to_play.contains(repellent_type)
        {
            hints_given.ready_to_play.insert(*repellent_type);
            debug!(
                "RepellentFeedback: Marked {:?} as ready to play hint (50+ incorrect particles)",
                repellent_type
            );
        }
    }

    // Second check: Notify authority for repellent types that are ready once total particles drop
    // below 50 (conservative threshold; kept at < 50 rather than < 5 so feedback triggers promptly
    // after spraying stops while still waiting for particle density to subside).
    let now = time.elapsed_secs_f64();
    for repellent_type in hints_given.ready_to_play.clone() {
        if hints_given.hints_given.contains(&repellent_type) {
            continue;
        }
        let total_count = total_particle_counts.get(&repellent_type).unwrap_or(&0);

        if *total_count < 50 {
            let Some(primary) = hunt_signals.primary.as_ref() else {
                continue;
            };
            let real_ghost_type = primary.class;
            let repellent_evidences = repellent_type.evidences();
            let real_evidences = real_ghost_type.evidences();

            // Do not pick a discarded evidence locally; only skip proposing if every
            // conflicting evidence for this repellent is already discarded.
            let has_undiscarded_conflict = Evidence::all().any(|evidence| {
                repellent_evidences.contains(&evidence)
                    && !real_evidences.contains(&evidence)
                    && !ghost_guess.evidences_missing.contains(&evidence)
            });
            if !has_undiscarded_conflict {
                hints_given.ready_to_play.remove(&repellent_type);
                hints_given.pending_proposals.remove(&repellent_type);
                hints_given.last_proposed_time.remove(&repellent_type);
                continue;
            }

            if walkie_play.event.is_some() {
                continue;
            }
            if hints_given
                .last_proposed_time
                .get(&repellent_type)
                .is_some_and(|last| now - *last < PROPOSAL_RETRY_COOLDOWN_SECS)
            {
                continue;
            }

            hints_given.pending_proposals.insert(repellent_type);
            hints_given.last_proposed_time.insert(repellent_type, now);
            ev_propose_incorrect.write(ProposeIncorrectRepellentHint { repellent_type });
            debug!(
                "RepellentFeedback: Proposed repellent mismatch {:?} vs ghost {:?} ({} total particles) to authority; awaiting WalkieTalkingEvent",
                repellent_type, real_ghost_type, total_count
            );
            // Only one hint proposal per frame
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use unghost_core::resources::signals::PrimaryGhostSignal;
    use unspatial_core::boardposition::BoardPosition;
    use unspatial_core::position::Position;

    fn setup_feedback_test_app(ghost_class: GhostType, initial_guess: GhostGuess) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(6)));
        app.world_mut()
            .resource_mut::<Time<Virtual>>()
            .set_max_delta(Duration::from_secs(10));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay::default());
        app.insert_resource(GhostHuntSignals {
            primary: Some(PrimaryGhostSignal {
                class: ghost_class,
                position: Position::default(),
                spawn_point: BoardPosition::default(),
                health: 1.0,
                hunting: 0.0,
                hunt_warning_active: false,
                repellent_hits: 0,
            }),
            ..Default::default()
        });
        app.add_message::<ProposeIncorrectRepellentHint>();
        app.add_message::<WalkieTalkingEvent>();
        app.add_message::<ForceDiscardEvidenceEvent>();
        app.world_mut().spawn((MissionGoalEntity, initial_guess));
        app_setup(&mut app);
        app.update(); // transition state to InGame
        app
    }

    fn spawn_incorrect_particles(app: &mut App, repellent_class: GhostType, count: usize) {
        for _ in 0..count {
            let mut p = RepellentParticle::new(repellent_class);
            p.hit_incorrect = true;
            app.world_mut().spawn(p);
        }
    }

    fn despawn_all_particles(app: &mut App) {
        let particles: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<RepellentParticle>>()
            .iter(app.world())
            .collect();
        for e in particles {
            app.world_mut().entity_mut(e).despawn();
        }
    }

    #[test]
    fn client_proposes_repellent_type_only_and_awaits_authority_talking_event() {
        let mut app = setup_feedback_test_app(GhostType::Afrit, GhostGuess::default());

        // Spawn 55 incorrect particles, then let them decay below 50 to trigger proposal.
        spawn_incorrect_particles(&mut app, GhostType::BeanSidhe, 55);
        app.update();
        assert!(
            app.world()
                .resource::<RepellentHintsGiven>()
                .ready_to_play
                .contains(&GhostType::BeanSidhe)
        );

        despawn_all_particles(&mut app);
        app.update();

        // Client proposed only the repellent type, did NOT consume hints_given, and did NOT mutate GhostGuess.
        let proposed: Vec<GhostType> = app
            .world_mut()
            .resource_mut::<Messages<ProposeIncorrectRepellentHint>>()
            .drain()
            .map(|m| m.repellent_type)
            .collect();
        assert_eq!(proposed, vec![GhostType::BeanSidhe]);
        assert!(
            !app.world()
                .resource::<RepellentHintsGiven>()
                .hints_given
                .contains(&GhostType::BeanSidhe)
        );
        assert!(
            app.world()
                .resource::<RepellentHintsGiven>()
                .pending_proposals
                .contains(&GhostType::BeanSidhe)
        );

        // Advance >= 5s (ManualDuration step is 6s) without WalkieTalkingEvent: proposal retries cleanly.
        app.update();
        let retried: Vec<GhostType> = app
            .world_mut()
            .resource_mut::<Messages<ProposeIncorrectRepellentHint>>()
            .drain()
            .map(|m| m.repellent_type)
            .collect();
        assert_eq!(retried, vec![GhostType::BeanSidhe]);
        assert!(
            !app.world()
                .resource::<RepellentHintsGiven>()
                .hints_given
                .contains(&GhostType::BeanSidhe)
        );

        // Simulate authority broadcast accepted -> WalkieTalkingEvent fires on client with a
        // conflicting BeanSidhe evidence (not chosen by client).
        let authority_chosen = Evidence::all()
            .find(|ev| {
                GhostType::BeanSidhe.evidences().contains(ev)
                    && !GhostType::Afrit.evidences().contains(ev)
            })
            .expect("BeanSidhe vs Afrit must have a conflicting evidence");
        app.world_mut().write_message(WalkieTalkingEvent {
            event: WalkieEvent::IncorrectRepellentHint(authority_chosen),
        });
        app.update();

        let hints = app.world().resource::<RepellentHintsGiven>();
        assert!(hints.hints_given.contains(&GhostType::BeanSidhe));
        assert!(!hints.pending_proposals.contains(&GhostType::BeanSidhe));
        assert!(!hints.ready_to_play.contains(&GhostType::BeanSidhe));

        // Client fires local UI lock ForceDiscardEvidenceEvent only; GhostGuess stays untouched locally.
        let discard_count = app
            .world_mut()
            .resource_mut::<Messages<ForceDiscardEvidenceEvent>>()
            .drain()
            .filter(|m| m.0 == authority_chosen)
            .count();
        assert_eq!(discard_count, 1);

        let local_guess = app
            .world_mut()
            .query_filtered::<&GhostGuess, With<MissionGoalEntity>>()
            .single(app.world())
            .unwrap();
        assert!(
            local_guess.evidences_missing.is_empty(),
            "non-authority client must not mutate GhostGuess locally"
        );
    }

    #[test]
    fn client_skips_proposing_when_all_conflicting_evidences_already_discarded() {
        let mut initial_guess = GhostGuess::default();
        for ev in Evidence::all() {
            if GhostType::BeanSidhe.evidences().contains(&ev)
                && !GhostType::Afrit.evidences().contains(&ev)
            {
                initial_guess.evidences_missing.insert(ev);
            }
        }
        let mut app = setup_feedback_test_app(GhostType::Afrit, initial_guess);

        spawn_incorrect_particles(&mut app, GhostType::BeanSidhe, 55);
        app.update();
        despawn_all_particles(&mut app);
        app.update();

        let proposed_count = app
            .world_mut()
            .resource_mut::<Messages<ProposeIncorrectRepellentHint>>()
            .drain()
            .count();
        assert_eq!(proposed_count, 0);
        assert!(
            !app.world()
                .resource::<RepellentHintsGiven>()
                .ready_to_play
                .contains(&GhostType::BeanSidhe)
        );
    }
}
