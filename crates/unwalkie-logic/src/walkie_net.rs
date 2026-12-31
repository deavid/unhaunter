use bevy::prelude::*;
use bevy_platform::collections::HashSet;
use bevy_replicon::prelude::{
    Channel, ClientMessageAppExt, FromClient, SendMode, ServerMessageAppExt, ToClients,
};
use unghost_core::events::JournalEvidenceToggled;
use unghost_core::resources::signals::GhostHuntSignals;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;
use unmission_core::events::LevelReadyEvent;
use unreplicon_core::components::MissionGoalEntity;
use unreplicon_core::resources::{AuthorityRole, LocalPlayerRole};
use unwalkie_core::events::walkie_types::{WalkieEvent, WalkieScope};
use unwalkie_core::messages::{
    BroadcastWalkieEvent, ProposeIncorrectRepellentHint, ProposeWalkieEvent,
};
use unwalkie_core::resources::{WalkiePlay, WalkieSoundState};

const SERVER_INTRO_DURATION_SECS: f64 = 0.5;
const SERVER_TALKING_MARGIN_SECS: f64 = 0.5;
// Extra margin above client's radio-off-zzt.ogg (~0.3s) + 2.0s hold so back-to-back
// broadcasts don't arrive while the client is still finishing Outro.
const SERVER_OUTRO_DURATION_SECS: f64 = 2.6;

/// Tracks which repellent types the authority has already accepted and hinted this mission.
#[derive(Resource, Default)]
struct ServerRepellentHintsGiven {
    hints_given: HashSet<GhostType>,
}

/// Deterministically selects an undiscarded conflicting evidence for an incorrect
/// repellent spray. Iterates in canonical `Evidence::all()` order (no clocks or RNG),
/// excludes already-discarded evidences, never returns a real evidence of the ghost,
/// and prefers conflicting evidences currently marked as found in `GhostGuess`.
pub(crate) fn select_incorrect_repellent_evidence(
    repellent_type: GhostType,
    real_ghost_type: GhostType,
    ghost_guess: &GhostGuess,
) -> Option<Evidence> {
    let repellent_evidences = repellent_type.evidences();
    let real_evidences = real_ghost_type.evidences();

    let conflicting: Vec<Evidence> = Evidence::all()
        .filter(|ev| {
            repellent_evidences.contains(ev)
                && !real_evidences.contains(ev)
                && !ghost_guess.evidences_missing.contains(ev)
        })
        .collect();

    conflicting
        .iter()
        .copied()
        .find(|ev| ghost_guess.evidences_found.contains(ev))
        .or_else(|| conflicting.into_iter().next())
}

pub(crate) fn app_setup_messages(app: &mut App) {
    app.add_client_message::<ProposeWalkieEvent>(Channel::Ordered);
    app.add_client_message::<ProposeIncorrectRepellentHint>(Channel::Ordered);
    app.add_server_message::<BroadcastWalkieEvent>(Channel::Ordered);
    app.add_message::<JournalEvidenceToggled>();
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<ServerRepellentHintsGiven>();
    app.add_systems(
        Update,
        (
            server_reset_walkie_on_level_ready,
            receive_walkie_proposals,
            receive_incorrect_repellent_hint_proposals,
            server_walkie_state_machine,
            server_broadcast_on_event_set,
        )
            .chain()
            .run_if(resource_exists::<AuthorityRole>),
    );
    app.add_systems(
        Update,
        receive_walkie_broadcast.run_if(resource_exists::<LocalPlayerRole>),
    );
}

/// Dedicated-server system: resets `WalkiePlay` and repellent hint tracking when a new
/// mission loads so stale state does not leak across missions.
fn server_reset_walkie_on_level_ready(
    mut ev_level_ready: MessageReader<LevelReadyEvent>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut server_hints: ResMut<ServerRepellentHintsGiven>,
) {
    if ev_level_ready.is_empty() {
        return;
    }
    for _ in ev_level_ready.read() {}
    walkie_play.reset();
    server_hints.hints_given.clear();
}

/// Server system: reads proposals from clients, gates them via the authoritative `WalkiePlay`
/// resource (same cooldown/priority logic). If accepted, the event is set on `WalkiePlay` and
/// `server_broadcast_on_event_set` will broadcast it to all clients on the same frame.
fn receive_walkie_proposals(
    mut reader: MessageReader<FromClient<ProposeWalkieEvent>>,
    mut walkie_play: ResMut<WalkiePlay>,
    time: Res<Time>,
) {
    for msg in reader.read() {
        let event = msg.message.event.clone();
        if matches!(event, WalkieEvent::IncorrectRepellentHint(_)) {
            warn!(
                "WALKIE_NET: ignoring client-selected IncorrectRepellentHint {:?} from client {:?}; authority owns selection via ProposeIncorrectRepellentHint",
                event, msg.client_id
            );
            continue;
        }
        if event.scope() != WalkieScope::Squad {
            debug!(
                "WALKIE_NET: ignoring Local-scoped proposal {:?} from client {:?}",
                event, msg.client_id
            );
            continue;
        }
        if walkie_play.set(event.clone(), time.elapsed_secs_f64()) {
            debug!(
                "WALKIE_NET: accepted proposal {:?} from client {:?}",
                event, msg.client_id
            );
        } else {
            warn!(
                "WALKIE_NET: rejected proposal {:?} from client {:?} (likely priority/cooldown)",
                event, msg.client_id
            );
        }
    }
}

/// Authority system: handles `ProposeIncorrectRepellentHint` by deterministically choosing
/// an undiscarded conflicting evidence against the real ghost, gating playback via
/// `WalkiePlay`, emitting `JournalEvidenceToggled` (idempotent force-discard) to update
/// `GhostGuess` authoritatively, and letting `server_broadcast_on_event_set` broadcast the
/// accepted cue to all clients.
#[allow(clippy::too_many_arguments)]
fn receive_incorrect_repellent_hint_proposals(
    mut reader: MessageReader<FromClient<ProposeIncorrectRepellentHint>>,
    hunt_signals: Option<Res<GhostHuntSignals>>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    mut server_hints: ResMut<ServerRepellentHintsGiven>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_journal_toggle: MessageWriter<JournalEvidenceToggled>,
    time: Res<Time>,
) {
    let Some(hunt_signals) = hunt_signals else {
        for _ in reader.read() {}
        return;
    };
    let Some(primary) = hunt_signals.primary.as_ref() else {
        for _ in reader.read() {}
        return;
    };
    let Ok(ghost_guess) = q_gg.single() else {
        for _ in reader.read() {}
        return;
    };

    let real_ghost_type = primary.class;
    let now = time.elapsed_secs_f64();

    for msg in reader.read() {
        let repellent_type = msg.message.repellent_type;
        if server_hints.hints_given.contains(&repellent_type) {
            debug!(
                "WALKIE_NET: ignoring duplicate IncorrectRepellentHint proposal for {:?} from client {:?}",
                repellent_type, msg.client_id
            );
            continue;
        }

        let Some(selected_evidence) =
            select_incorrect_repellent_evidence(repellent_type, real_ghost_type, ghost_guess)
        else {
            debug!(
                "WALKIE_NET: no undiscarded conflicting evidence for repellent {:?} vs ghost {:?}",
                repellent_type, real_ghost_type
            );
            continue;
        };

        let walkie_event = WalkieEvent::IncorrectRepellentHint(selected_evidence);
        if walkie_play.set(walkie_event, now) {
            server_hints.hints_given.insert(repellent_type);
            ev_journal_toggle.write(JournalEvidenceToggled {
                evidence: selected_evidence,
                discard: true,
                mark_as_found: true,
            });
            debug!(
                "WALKIE_NET: authority accepted IncorrectRepellentHint({:?}) for repellent {:?} vs ghost {:?} (from client {:?})",
                selected_evidence, repellent_type, real_ghost_type, msg.client_id
            );
        } else {
            warn!(
                "WALKIE_NET: rejected IncorrectRepellentHint({:?}) for repellent {:?} from client {:?} (likely priority/cooldown)",
                selected_evidence, repellent_type, msg.client_id
            );
        }
    }
}

/// Server system: mimics the client's walkie state machine to track how long the
/// walkie-talkie channel is "busy". Since the dedicated server doesn't play audio,
/// elapsed time in each state is measured against when the current state was entered.
fn server_walkie_state_machine(
    mut walkie_play: ResMut<WalkiePlay>,
    time: Res<Time>,
    mut state_entered_at: Local<f64>,
    mut tracked_state: Local<Option<WalkieSoundState>>,
) {
    walkie_play.decay_priority_bar();

    let now = time.elapsed_secs_f64();
    if walkie_play.event.is_none() {
        *tracked_state = None;
        return;
    }

    if walkie_play.urgent_pending {
        // WalkiePlay::set already reverted the interrupted event and queued the urgent one.
        // Clear the flag and reset tracked_state so the urgent event starts its Intro cleanly.
        walkie_play.urgent_pending = false;
        *tracked_state = None;
    }

    if walkie_play.state != *tracked_state {
        *tracked_state = walkie_play.state.clone();
        *state_entered_at = now;
    }

    match &walkie_play.state {
        None => {
            if walkie_play.tick_state() {
                *tracked_state = walkie_play.state.clone();
                *state_entered_at = now;
            }
        }
        Some(WalkieSoundState::Intro) => {
            if now - *state_entered_at >= SERVER_INTRO_DURATION_SECS && walkie_play.tick_state() {
                *tracked_state = walkie_play.state.clone();
                *state_entered_at = now;
            }
        }
        Some(WalkieSoundState::Talking) => {
            let duration = walkie_play
                .current_voice_line
                .as_ref()
                .map(|l| l.length_seconds as f64)
                .unwrap_or(2.0);
            if now - *state_entered_at >= duration + SERVER_TALKING_MARGIN_SECS
                && walkie_play.tick_state()
            {
                *tracked_state = walkie_play.state.clone();
                *state_entered_at = now;
            }
        }
        Some(WalkieSoundState::Outro) => {
            if now - *state_entered_at >= SERVER_OUTRO_DURATION_SECS {
                walkie_play.event = None;
                walkie_play.state = None;
                walkie_play.current_voice_line = None;
                walkie_play.last_message_time = now;
                *tracked_state = None;
            }
        }
    }
}

/// Server system: watches `WalkiePlay` for newly queued events and broadcasts them
/// to all clients so they can play local audio. Runs after `receive_walkie_proposals`.
fn server_broadcast_on_event_set(
    walkie_play: Res<WalkiePlay>,
    mut ev_broadcast: MessageWriter<ToClients<BroadcastWalkieEvent>>,
    mut last_broadcast: Local<Option<WalkieEvent>>,
) {
    if !walkie_play.is_changed() {
        return;
    }
    let current = walkie_play.event.clone();
    if current != *last_broadcast {
        *last_broadcast = current.clone();
        if let Some(event) = current
            && event.scope() == WalkieScope::Squad
        {
            debug!("WALKIE_NET: broadcasting {:?} to all clients", event);
            ev_broadcast.write(ToClients {
                mode: SendMode::Broadcast,
                message: BroadcastWalkieEvent {
                    event,
                    seed: walkie_play.current_seed,
                },
            });
        }
    }
}

/// Client system: receives broadcast from server and force-queues the event for local audio.
fn receive_walkie_broadcast(
    mut commands: Commands,
    mut reader: MessageReader<BroadcastWalkieEvent>,
    mut walkie_play: ResMut<WalkiePlay>,
    q_sound_state: Query<Entity, With<WalkieSoundState>>,
    time: Res<Time>,
) {
    for msg in reader.read() {
        let is_mid_sentence = walkie_play.event.is_some()
            && !matches!(walkie_play.state, Some(WalkieSoundState::Outro));
        if is_mid_sentence && !walkie_play.is_urgent_override(&msg.event) {
            debug!(
                "WALKIE_NET: ignoring non-urgent broadcast {:?} while {:?} is active mid-sentence",
                msg.event, walkie_play.event
            );
            continue;
        }
        if walkie_play.event.is_some() {
            for entity in q_sound_state.iter() {
                commands.entity(entity).despawn();
            }
        }
        debug!(
            "WALKIE_NET: received broadcast {:?}, force-playing",
            msg.event
        );
        walkie_play.set_forced(msg.event.clone(), time.elapsed_secs_f64(), msg.seed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use bevy_replicon::prelude::ClientId;
    use std::time::Duration;
    use unghost_core::resources::signals::PrimaryGhostSignal;
    use unspatial_core::boardposition::BoardPosition;
    use unspatial_core::position::Position;

    fn test_app(is_dedicated: bool) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            100,
        )));
        app.add_message::<LevelReadyEvent>();
        app.add_message::<FromClient<ProposeWalkieEvent>>();
        app.add_message::<FromClient<ProposeIncorrectRepellentHint>>();
        app.add_message::<ToClients<BroadcastWalkieEvent>>();
        app.add_message::<BroadcastWalkieEvent>();
        app.add_message::<JournalEvidenceToggled>();
        app.init_resource::<WalkiePlay>();
        if is_dedicated {
            app.insert_resource(AuthorityRole);
        } else {
            app.insert_resource(LocalPlayerRole);
        }
        app_setup(&mut app);
        app
    }

    fn setup_authority_repellent_app(
        real_ghost: GhostType,
        initial_guess: GhostGuess,
        is_authority: bool,
    ) -> App {
        let mut app = test_app(is_authority);
        app.insert_resource(GhostHuntSignals {
            primary: Some(PrimaryGhostSignal {
                class: real_ghost,
                position: Position::default(),
                spawn_point: BoardPosition::default(),
                health: 1.0,
                hunting: 0.0,
                hunt_warning_active: false,
                repellent_hits: 0,
            }),
            ..Default::default()
        });
        app.world_mut().spawn((MissionGoalEntity, initial_guess));
        app
    }

    fn client_entity(app: &mut App) -> Entity {
        app.world_mut().spawn_empty().id()
    }

    #[test]
    fn select_incorrect_repellent_evidence_is_deterministic_and_excludes_discarded_and_real() {
        let repellent = GhostType::BeanSidhe;
        let real_ghost = GhostType::Kappa;
        let real_evs = real_ghost.evidences();
        let rep_evs = repellent.evidences();

        let expected_conflicts: Vec<Evidence> = Evidence::all()
            .filter(|ev| rep_evs.contains(ev) && !real_evs.contains(ev))
            .collect();
        assert!(
            expected_conflicts.len() >= 2,
            "test requires at least two conflicting evidences between {repellent:?} and {real_ghost:?}"
        );

        let empty_guess = GhostGuess::default();
        let first_pick = select_incorrect_repellent_evidence(repellent, real_ghost, &empty_guess)
            .expect("should pick first conflicting evidence");
        assert_eq!(first_pick, expected_conflicts[0]);
        assert!(!real_evs.contains(&first_pick));

        // Same inputs always return the exact same evidence.
        for _ in 0..10 {
            assert_eq!(
                select_incorrect_repellent_evidence(repellent, real_ghost, &empty_guess),
                Some(first_pick)
            );
        }

        // Excluding already-discarded evidence advances deterministically to the next candidate.
        let mut discarded_first = GhostGuess::default();
        discarded_first.evidences_missing.insert(first_pick);
        let second_pick =
            select_incorrect_repellent_evidence(repellent, real_ghost, &discarded_first)
                .expect("should pick next undiscarded conflicting evidence");
        assert_eq!(second_pick, expected_conflicts[1]);
        assert_ne!(second_pick, first_pick);
        assert!(!real_evs.contains(&second_pick));

        // Wrongly-marked found evidence that is conflicting and undiscarded is prioritized.
        let mut found_second = GhostGuess::default();
        found_second.evidences_found.insert(expected_conflicts[1]);
        assert_eq!(
            select_incorrect_repellent_evidence(repellent, real_ghost, &found_second),
            Some(expected_conflicts[1])
        );

        // If a conflicting evidence is both marked found AND already discarded, skip it.
        let mut found_but_discarded = GhostGuess::default();
        found_but_discarded.evidences_found.insert(first_pick);
        found_but_discarded.evidences_missing.insert(first_pick);
        assert_eq!(
            select_incorrect_repellent_evidence(repellent, real_ghost, &found_but_discarded),
            Some(expected_conflicts[1])
        );

        // If all conflicting evidences are already discarded, return None.
        let mut all_discarded = GhostGuess::default();
        for ev in &expected_conflicts {
            all_discarded.evidences_missing.insert(*ev);
        }
        assert_eq!(
            select_incorrect_repellent_evidence(repellent, real_ghost, &all_discarded),
            None
        );

        // Matching repellent never discards a real ghost evidence.
        assert_eq!(
            select_incorrect_repellent_evidence(real_ghost, real_ghost, &empty_guess),
            None
        );
    }

    #[test]
    fn authority_handles_incorrect_repellent_hint_and_rejects_client_selection() {
        let repellent = GhostType::BeanSidhe;
        let real_ghost = GhostType::Kappa;
        let real_evs = real_ghost.evidences();
        let rep_evs = repellent.evidences();
        let conflicts: Vec<Evidence> = Evidence::all()
            .filter(|ev| rep_evs.contains(ev) && !real_evs.contains(ev))
            .collect();
        let already_discarded = conflicts[0];
        let expected_pick = conflicts[1];
        let real_ev = *real_evs.iter().next().unwrap();

        let mut initial_guess = GhostGuess::default();
        initial_guess.evidences_missing.insert(already_discarded);

        let mut app = setup_authority_repellent_app(real_ghost, initial_guess, true);
        let client_a = client_entity(&mut app);
        let client_b = client_entity(&mut app);
        app.update();

        // Raw client-picked IncorrectRepellentHint via ProposeWalkieEvent must be ignored
        // even if the client tries to discard a real evidence of the ghost.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_a),
            message: ProposeWalkieEvent {
                event: WalkieEvent::IncorrectRepellentHint(real_ev),
            },
        });
        app.update();
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<JournalEvidenceToggled>>()
                .drain()
                .count(),
            0
        );
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<ToClients<BroadcastWalkieEvent>>>()
                .drain()
                .count(),
            0
        );

        // Both peers propose the repellent type; authority picks expected_pick deterministically,
        // emits one idempotent JournalEvidenceToggled, and broadcasts once.
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_a),
            message: ProposeIncorrectRepellentHint {
                repellent_type: repellent,
            },
        });
        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_b),
            message: ProposeIncorrectRepellentHint {
                repellent_type: repellent,
            },
        });
        app.update();

        let toggles: Vec<JournalEvidenceToggled> = app
            .world_mut()
            .resource_mut::<Messages<JournalEvidenceToggled>>()
            .drain()
            .collect();
        assert_eq!(toggles.len(), 1);
        assert_eq!(toggles[0].evidence, expected_pick);
        assert!(toggles[0].discard);
        assert!(toggles[0].mark_as_found);

        let broadcasts: Vec<BroadcastWalkieEvent> = app
            .world_mut()
            .resource_mut::<Messages<ToClients<BroadcastWalkieEvent>>>()
            .drain()
            .map(|tc| tc.message)
            .collect();
        assert_eq!(broadcasts.len(), 1);
        assert_eq!(
            broadcasts[0].event,
            WalkieEvent::IncorrectRepellentHint(expected_pick)
        );
        assert!(
            app.world()
                .resource::<ServerRepellentHintsGiven>()
                .hints_given
                .contains(&repellent)
        );

        // LevelReadyEvent resets ServerRepellentHintsGiven for the next mission.
        app.world_mut()
            .write_message(LevelReadyEvent { open_van: false });
        app.update();
        assert!(
            app.world()
                .resource::<ServerRepellentHintsGiven>()
                .hints_given
                .is_empty()
        );
    }

    #[test]
    fn non_authority_peer_does_not_pick_or_mutate_on_incorrect_repellent_proposal() {
        let mut app = setup_authority_repellent_app(GhostType::Afrit, GhostGuess::default(), false);
        let client_a = client_entity(&mut app);
        app.update();

        app.world_mut().write_message(FromClient {
            client_id: ClientId::Client(client_a),
            message: ProposeIncorrectRepellentHint {
                repellent_type: GhostType::BeanSidhe,
            },
        });
        app.update();

        assert_eq!(app.world().resource::<WalkiePlay>().event, None);
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<JournalEvidenceToggled>>()
                .drain()
                .count(),
            0
        );
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<ToClients<BroadcastWalkieEvent>>>()
                .drain()
                .count(),
            0
        );
        let guess = app
            .world_mut()
            .query_filtered::<&GhostGuess, With<MissionGoalEntity>>()
            .single(app.world())
            .unwrap();
        assert!(guess.evidences_missing.is_empty());
    }

    #[test]
    fn server_walkie_state_machine_respects_durations_and_resets_on_level_ready() {
        let mut app = test_app(true);
        app.update();

        let ev = WalkieEvent::RepellentUsedTooFar;
        {
            let mut wp = app.world_mut().resource_mut::<WalkiePlay>();
            assert!(wp.set(ev.clone(), 1.0));
        }

        // Frame 1: None -> Intro
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().state,
            Some(WalkieSoundState::Intro)
        );

        // Next 4 frames (400ms < 500ms Intro): still Intro (not collapsed in 4 frames!)
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(
            app.world().resource::<WalkiePlay>().state,
            Some(WalkieSoundState::Intro)
        );

        // After >= 0.5s: Intro -> Talking
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().state,
            Some(WalkieSoundState::Talking)
        );
        let talk_secs = app
            .world()
            .resource::<WalkiePlay>()
            .current_voice_line
            .as_ref()
            .unwrap()
            .length_seconds;

        // Advance through Talking + Outro
        let steps_for_talking = ((talk_secs as usize) + 1) * 10;
        for _ in 0..steps_for_talking {
            app.update();
        }
        assert_eq!(
            app.world().resource::<WalkiePlay>().state,
            Some(WalkieSoundState::Outro)
        );

        for _ in 0..25 {
            app.update();
        }
        let wp = app.world().resource::<WalkiePlay>();
        assert_eq!(wp.event, None);
        assert_eq!(wp.state, None);
        assert!(wp.last_message_time > 0.0);

        // LevelReadyEvent resets WalkiePlay on dedicated server
        app.world_mut()
            .write_message(LevelReadyEvent { open_van: false });
        app.update();
        let wp = app.world().resource::<WalkiePlay>();
        assert!(wp.played_events.is_empty());
        assert_eq!(wp.last_message_time, -100.0);
        assert_eq!(wp.priority_bar, 0.0);
    }

    #[test]
    fn receive_walkie_broadcast_blocks_non_urgent_mid_sentence_and_allows_urgent_despawn() {
        let mut app = test_app(false);
        app.update();

        let low_ev = WalkieEvent::GearInVan;
        {
            let mut wp = app.world_mut().resource_mut::<WalkiePlay>();
            wp.set_forced(low_ev.clone(), 1.0, 1);
            wp.tick_state(); // Intro
            wp.tick_state(); // Talking
        }
        let sound_ent = app.world_mut().spawn(WalkieSoundState::Talking).id();

        // Non-urgent broadcast while Talking should be ignored without despawning sound
        app.world_mut().write_message(BroadcastWalkieEvent {
            event: WalkieEvent::PlayerStuckAtStart,
            seed: 2,
        });
        app.update();
        assert_eq!(app.world().resource::<WalkiePlay>().event, Some(low_ev));
        assert!(app.world().get_entity(sound_ent).is_ok());

        // Urgent broadcast should despawn active WalkieSoundState and force-queue urgent event
        app.world_mut().write_message(BroadcastWalkieEvent {
            event: WalkieEvent::HuntWarningNoPlayerEvasion,
            seed: 3,
        });
        app.update();
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::HuntWarningNoPlayerEvasion)
        );
        assert!(app.world().get_entity(sound_ent).is_err());
    }
}
