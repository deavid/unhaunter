use bevy::prelude::*;
use bevy_replicon::prelude::{Channel, ClientMessageAppExt, FromClient};
use undifficulty_core::current_difficulty::CurrentDifficulty;
use unghost_core::difficulty_ext::DifficultyGhostExt;
use unghost_core::events::{JournalEvidenceToggled, JournalGhostToggled};
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::ghost::GhostType;
use uninvestigation_core::messages::{RequestJournalEvidenceToggle, RequestJournalGhostToggle};
use unmission_core::types::SimulationState;
use unreplicon_core::components::MissionGoalEntity;
use unreplicon_core::resources::AuthorityRole;

pub(crate) fn app_setup(app: &mut App) {
    app.add_client_message::<RequestJournalEvidenceToggle>(Channel::Ordered);
    app.add_client_message::<RequestJournalGhostToggle>(Channel::Ordered);
    app.add_systems(
        Update,
        (handle_journal_evidence_toggle, handle_journal_ghost_toggle)
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(SimulationState::Ready)),
    );
    app.add_systems(
        Update,
        (apply_journal_evidence_toggle, apply_journal_ghost_toggle)
            .run_if(resource_exists::<AuthorityRole>)
            .run_if(in_state(SimulationState::Ready)),
    );
}

fn handle_journal_evidence_toggle(
    mut reader: MessageReader<FromClient<RequestJournalEvidenceToggle>>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    mut writer: MessageWriter<JournalEvidenceToggled>,
) {
    let locked = q_gg.single().ok().map(|gg| &gg.evidences_locked);
    for msg in reader.read() {
        // Force-discard (discard && mark_as_found) is authority-only (IncorrectRepellentHint);
        // reject client-crafted attempts so clients cannot arbitrarily lock unlocked evidence.
        if msg.message.discard && msg.message.mark_as_found {
            warn!(
                "JOURNAL_NET: rejected client-crafted force-discard (discard=true, mark_as_found=true) from client {:?} for {:?}",
                msg.client_id, msg.message.evidence
            );
            continue;
        }
        if locked.is_some_and(|set| set.contains(&msg.message.evidence)) {
            warn!(
                "JOURNAL_NET: rejected evidence toggle from client {:?} for locked evidence {:?}",
                msg.client_id, msg.message.evidence
            );
            continue;
        }
        info!(
            "JOURNAL_NET: received evidence toggle from client {:?}: evidence={:?} discard={} mark_as_found={}",
            msg.client_id, msg.message.evidence, msg.message.discard, msg.message.mark_as_found
        );
        writer.write(JournalEvidenceToggled {
            evidence: msg.message.evidence,
            discard: msg.message.discard,
            mark_as_found: msg.message.mark_as_found,
        });
    }
}

fn handle_journal_ghost_toggle(
    mut reader: MessageReader<FromClient<RequestJournalGhostToggle>>,
    mut writer: MessageWriter<JournalGhostToggled>,
) {
    for msg in reader.read() {
        info!(
            "JOURNAL_NET: received ghost toggle from client {:?}: ghost={:?} discard={}",
            msg.client_id, msg.message.ghost_type, msg.message.discard
        );
        writer.write(JournalGhostToggled {
            ghost_type: msg.message.ghost_type,
            discard: msg.message.discard,
        });
    }
}

fn reconcile_ghost_guess_selection(ghost_guess: &mut GhostGuess, difficulty: &CurrentDifficulty) {
    let possible_ghosts: Vec<GhostType> = difficulty
        .0
        .ghost_set()
        .as_vec()
        .into_iter()
        .filter(|ghost_type| {
            if ghost_guess.ghosts_discarded.contains(ghost_type) {
                return false;
            }
            let ghost_ev = ghost_type.evidences();
            ghost_ev.is_superset(&ghost_guess.evidences_found)
                && ghost_ev.is_disjoint(&ghost_guess.evidences_missing)
        })
        .collect();

    if let Some(selected) = ghost_guess.ghost_type
        && !possible_ghosts.contains(&selected)
    {
        ghost_guess.ghost_type = None;
    }

    if possible_ghosts.len() == 1 && ghost_guess.ghost_type.is_none() {
        ghost_guess.ghost_type = Some(possible_ghosts[0]);
    }
}

pub(crate) fn apply_journal_evidence_toggle(
    mut reader: MessageReader<JournalEvidenceToggled>,
    difficulty: Res<CurrentDifficulty>,
    mut q_gg: Query<&mut GhostGuess, With<MissionGoalEntity>>,
) {
    let Ok(mut ghost_guess) = q_gg.single_mut() else {
        error!("apply_journal_evidence_toggle: MissionGoalEntity (GhostGuess) missing or multiple");
        return;
    };
    for msg in reader.read() {
        let before = ghost_guess.clone();
        if msg.discard && msg.mark_as_found {
            // Idempotent force-discard (e.g. IncorrectRepellentHint): never XOR back off,
            // and replicate the lock via GhostGuess.evidences_locked.
            ghost_guess.evidences_missing.insert(msg.evidence);
            ghost_guess.evidences_found.remove(&msg.evidence);
            ghost_guess.evidences_locked.insert(msg.evidence);
        } else if ghost_guess.evidences_locked.contains(&msg.evidence) {
            warn!(
                "JOURNAL_APPLY: ignoring non-force toggle for locked evidence {:?}",
                msg.evidence
            );
            continue;
        } else if msg.discard {
            if ghost_guess.evidences_missing.contains(&msg.evidence) {
                ghost_guess.evidences_missing.remove(&msg.evidence);
            } else {
                ghost_guess.evidences_missing.insert(msg.evidence);
                ghost_guess.evidences_found.remove(&msg.evidence);
            }
        } else if msg.mark_as_found {
            ghost_guess.evidences_found.insert(msg.evidence);
            ghost_guess.evidences_missing.remove(&msg.evidence);
        } else {
            ghost_guess.evidences_found.remove(&msg.evidence);
            // Non-discard clear maps to "unset".
            ghost_guess.evidences_missing.remove(&msg.evidence);
        }
        reconcile_ghost_guess_selection(&mut ghost_guess, &difficulty);
        info!(
            "JOURNAL_APPLY: evidence toggle applied evidence={:?} discard={} mark_as_found={} before={:?} after={:?}",
            msg.evidence, msg.discard, msg.mark_as_found, before, *ghost_guess
        );
    }
}

pub(crate) fn apply_journal_ghost_toggle(
    mut reader: MessageReader<JournalGhostToggled>,
    difficulty: Res<CurrentDifficulty>,
    mut q_gg: Query<&mut GhostGuess, With<MissionGoalEntity>>,
) {
    let Ok(mut ghost_guess) = q_gg.single_mut() else {
        error!("apply_journal_ghost_toggle: MissionGoalEntity (GhostGuess) missing or multiple");
        return;
    };
    for msg in reader.read() {
        let before = ghost_guess.clone();
        if msg.discard {
            if let Some(ghost_type) = msg.ghost_type {
                if ghost_guess.ghosts_discarded.contains(&ghost_type) {
                    ghost_guess.ghosts_discarded.remove(&ghost_type);
                } else {
                    ghost_guess.ghosts_discarded.insert(ghost_type);
                    if ghost_guess.ghost_type == Some(ghost_type) {
                        ghost_guess.ghost_type = None;
                    }
                }
                reconcile_ghost_guess_selection(&mut ghost_guess, &difficulty);
            }
        } else {
            ghost_guess.ghost_type = msg.ghost_type;
        }
        info!(
            "JOURNAL_APPLY: ghost toggle applied ghost={:?} discard={} before={:?} after={:?}",
            msg.ghost_type, msg.discard, before, *ghost_guess
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use undifficulty_core::difficulty::Difficulty;
    use uninvestigation_core::evidence::Evidence;

    #[test]
    fn reconcile_auto_selects_and_auto_deselects() {
        let difficulty = CurrentDifficulty::new(Difficulty::StandardChallenge);
        // Full signature of BeanSidhe uniquely narrows candidates to 1 -> auto-select.
        let mut guess = GhostGuess {
            evidences_found: GhostType::BeanSidhe.evidences(),
            ..Default::default()
        };
        reconcile_ghost_guess_selection(&mut guess, &difficulty);
        assert_eq!(guess.ghost_type, Some(GhostType::BeanSidhe));

        // Adding a conflicting evidence invalidates BeanSidhe -> auto-deselect.
        guess.evidences_found.insert(Evidence::CPM500);
        reconcile_ghost_guess_selection(&mut guess, &difficulty);
        assert_eq!(guess.ghost_type, None);

        // Discarding a selected ghost clears it and does not keep it selected.
        let mut guess2 = GhostGuess {
            ghost_type: Some(GhostType::BeanSidhe),
            ..Default::default()
        };
        guess2.ghosts_discarded.insert(GhostType::BeanSidhe);
        reconcile_ghost_guess_selection(&mut guess2, &difficulty);
        assert_eq!(guess2.ghost_type, None);
    }

    #[test]
    fn force_discard_is_idempotent_while_ui_discard_toggles() {
        let mut app = App::new();
        app.insert_resource(CurrentDifficulty::new(Difficulty::StandardChallenge));
        app.add_message::<JournalEvidenceToggled>();
        let mut initial = GhostGuess::default();
        initial.evidences_found.insert(Evidence::CPM500);
        let gg_ent = app.world_mut().spawn((MissionGoalEntity, initial)).id();
        app.add_systems(Update, apply_journal_evidence_toggle);

        // First idempotent force-discard removes from found, inserts into missing, and locks.
        app.world_mut().write_message(JournalEvidenceToggled {
            evidence: Evidence::CPM500,
            discard: true,
            mark_as_found: true,
        });
        app.update();
        let guess = app.world().get::<GhostGuess>(gg_ent).unwrap();
        assert!(guess.evidences_missing.contains(&Evidence::CPM500));
        assert!(guess.evidences_locked.contains(&Evidence::CPM500));
        assert!(!guess.evidences_found.contains(&Evidence::CPM500));

        // Second idempotent force-discard must NOT XOR back off.
        app.world_mut().write_message(JournalEvidenceToggled {
            evidence: Evidence::CPM500,
            discard: true,
            mark_as_found: true,
        });
        app.update();
        let guess = app.world().get::<GhostGuess>(gg_ent).unwrap();
        assert!(guess.evidences_missing.contains(&Evidence::CPM500));
        assert!(guess.evidences_locked.contains(&Evidence::CPM500));
        assert!(!guess.evidences_found.contains(&Evidence::CPM500));

        // Normal UI discard (mark_as_found: false) cannot unlock or toggle a locked evidence.
        app.world_mut().write_message(JournalEvidenceToggled {
            evidence: Evidence::CPM500,
            discard: true,
            mark_as_found: false,
        });
        app.update();
        let guess = app.world().get::<GhostGuess>(gg_ent).unwrap();
        assert!(guess.evidences_missing.contains(&Evidence::CPM500));
        assert!(guess.evidences_locked.contains(&Evidence::CPM500));

        // Quick-log mark_as_found ([C]) cannot override a locked evidence.
        app.world_mut().write_message(JournalEvidenceToggled {
            evidence: Evidence::CPM500,
            discard: false,
            mark_as_found: true,
        });
        app.update();
        let guess = app.world().get::<GhostGuess>(gg_ent).unwrap();
        assert!(guess.evidences_missing.contains(&Evidence::CPM500));
        assert!(!guess.evidences_found.contains(&Evidence::CPM500));
    }

    #[test]
    fn handle_journal_evidence_toggle_rejects_locked_evidence() {
        use bevy_replicon::prelude::ClientId;

        let mut app = App::new();
        app.add_message::<FromClient<RequestJournalEvidenceToggle>>();
        app.add_message::<JournalEvidenceToggled>();
        let mut initial = GhostGuess::default();
        initial.evidences_locked.insert(Evidence::CPM500);
        initial.evidences_missing.insert(Evidence::CPM500);
        app.world_mut().spawn((MissionGoalEntity, initial));
        app.add_systems(Update, handle_journal_evidence_toggle);

        let client_id = ClientId::Client(app.world_mut().spawn_empty().id());
        // Locked evidence must be rejected.
        app.world_mut().write_message(FromClient {
            client_id,
            message: RequestJournalEvidenceToggle {
                evidence: Evidence::CPM500,
                discard: false,
                mark_as_found: true,
            },
        });
        // Client-crafted force-discard on unlocked evidence must be rejected.
        app.world_mut().write_message(FromClient {
            client_id,
            message: RequestJournalEvidenceToggle {
                evidence: Evidence::FreezingTemp,
                discard: true,
                mark_as_found: true,
            },
        });
        // Unlocked evidence passes through.
        app.world_mut().write_message(FromClient {
            client_id,
            message: RequestJournalEvidenceToggle {
                evidence: Evidence::EMFLevel5,
                discard: false,
                mark_as_found: true,
            },
        });
        app.update();

        let emitted: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<JournalEvidenceToggled>>()
            .drain()
            .collect();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].evidence, Evidence::EMFLevel5);
    }
}
