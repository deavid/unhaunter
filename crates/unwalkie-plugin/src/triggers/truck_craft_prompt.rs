use bevy::prelude::*;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::kind::GearKind;
use unghost_core::difficulty_ext::DifficultyGhostExt;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::ghost::GhostType;
use unmission_core::resources::HauntingClearedState;
use unmission_core::types::SimulationState;
use unplayer_core::components::{MainPlayer, PlayerSpectating};
use unreplicon_core::components::MissionGoalEntity;
use unwalkie_core::events::walkie_types::{WalkieEvent, WalkieTalkingEvent};
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

/// Returns the compatible candidate ghosts matching the player's **live** Journal state
/// (`evidences_found`, `evidences_missing`, and `ghosts_discarded`) against the active
/// difficulty's ghost pool.
fn compatible_journal_ghosts(
    mission_ghosts: &[GhostType],
    ghost_guess: &GhostGuess,
) -> Vec<GhostType> {
    mission_ghosts
        .iter()
        .copied()
        .filter(|ghost_type| {
            if ghost_guess.ghosts_discarded.contains(ghost_type) {
                return false;
            }
            let ghost_evidences = ghost_type.evidences();
            let all_found = ghost_guess
                .evidences_found
                .iter()
                .all(|ev| ghost_evidences.contains(ev));
            let no_missing = ghost_guess
                .evidences_missing
                .iter()
                .all(|ev| !ghost_evidences.contains(ev));
            all_found && no_missing
        })
        .collect()
}

fn player_has_repellent(player_gear: &PlayerGear, q_gear: &Query<&GearKind>) -> bool {
    player_gear.all_gear_entities().into_iter().any(|entity| {
        q_gear
            .get(entity)
            .is_ok_and(|kind| *kind == GearKind::RepellentFlask)
    })
}

#[allow(clippy::too_many_arguments)]
fn trigger_almost_ready_to_craft_repellent_system(
    q_active_player: Query<(), (With<MainPlayer>, Without<PlayerSpectating>)>,
    all_players_gear: Query<&PlayerGear>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    app_state: Res<State<UIContextState>>,
    sim_state: Option<Res<State<SimulationState>>>,
    haunting_cleared: Option<Res<HauntingClearedState>>,
    difficulty: Res<CurrentDifficulty>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    mut ev_walkie_talking: MessageReader<WalkieTalkingEvent>,
    time: Res<Time>,
    mut repellent_crafted: Local<bool>,
    mut first_ready_time: Local<Option<f64>>,
    q_gear: Query<&GearKind>,
) {
    if ev_walkie_talking
        .read()
        .any(|e| matches!(e.event, WalkieEvent::JournalPointsToOneGhostNoCraft))
    {
        *first_ready_time = None;
    }

    if *app_state != UIContextState::InGame
        || sim_state
            .as_deref()
            .is_some_and(|s| *s != SimulationState::Ready)
        || haunting_cleared.as_deref().is_some_and(|s| s.cleared)
    {
        *repellent_crafted = false;
        *first_ready_time = None;
        return;
    }
    if q_active_player.is_empty() {
        *first_ready_time = None;
        return;
    }
    let Ok(ghost_guess) = q_gg.single() else {
        *first_ready_time = None;
        return;
    };
    if *repellent_crafted {
        *first_ready_time = None;
        return;
    }
    // Squad-scoped line: suppress if *any* player already carries a repellent flask
    // anywhere in belt, overflow, backpack, or held slot.
    for player_gear in all_players_gear.iter() {
        if player_has_repellent(player_gear, &q_gear) {
            *repellent_crafted = true;
            *first_ready_time = None;
            return;
        }
    }

    // Require at least one marked/ruled-out evidence or discarded ghost in the live Journal.
    if ghost_guess.evidences_found.is_empty()
        && ghost_guess.evidences_missing.is_empty()
        && ghost_guess.ghosts_discarded.is_empty()
    {
        *first_ready_time = None;
        return;
    }

    let mission_ghosts = difficulty.0.ghost_set().as_vec();
    let compatible_ghosts = compatible_journal_ghosts(&mission_ghosts, ghost_guess);

    if compatible_ghosts.len() != 1 {
        *first_ready_time = None;
        return;
    }

    // All conditions met: trigger the prompt after a brief grace window.
    let current_time = time.elapsed_secs_f64();
    if first_ready_time.is_none() {
        *first_ready_time = Some(current_time);
    }

    if current_time - first_ready_time.unwrap() < 15.0 {
        return;
    }

    crate::triggers::net::walkie_set_or_propose(
        WalkieEvent::JournalPointsToOneGhostNoCraft,
        current_time,
        &mut walkie_play,
        &mut ev_propose,
    );
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Update, trigger_almost_ready_to_craft_repellent_system);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::state::app::StatesPlugin;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use undifficulty_core::difficulty::Difficulty;
    use ungear_core::components::playergear::ActiveHandSlot;
    use uninvestigation_core::evidence::Evidence;

    fn test_app(difficulty: Difficulty) -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(1)));
        app.insert_resource(CurrentDifficulty(difficulty));
        app.init_resource::<WalkiePlay>();
        app.add_message::<ProposeWalkieEvent>();
        app.add_message::<WalkieTalkingEvent>();
        let gg_entity = app
            .world_mut()
            .spawn((GhostGuess::default(), MissionGoalEntity))
            .id();
        app_setup(&mut app);
        (app, gg_entity)
    }

    #[test]
    fn unmarking_evidence_resets_readiness_immediately() {
        let (mut app, gg_entity) = test_app(Difficulty::TutorialChapter1);
        app.world_mut().spawn((MainPlayer, PlayerGear::default()));

        // TutorialChapter1 has 2 ghosts; pick an evidence unique to one of them.
        let ghosts = Difficulty::TutorialChapter1.ghost_set().as_vec();
        let unique_ev = Evidence::all()
            .find(|ev| ghosts.iter().filter(|g| g.evidences().contains(ev)).count() == 1)
            .expect("expected a distinguishing evidence in TutorialChapter1");

        // Mark unique evidence and advance 10s (under 15s delay).
        app.world_mut()
            .get_mut::<GhostGuess>(gg_entity)
            .unwrap()
            .evidences_found
            .insert(unique_ev);
        for _ in 0..10 {
            app.update();
        }
        assert!(
            app.world()
                .resource::<WalkiePlay>()
                .last_proposed_time
                .is_empty()
        );

        // Unmark the evidence -> timer resets, no sticky false-positive.
        app.world_mut()
            .get_mut::<GhostGuess>(gg_entity)
            .unwrap()
            .evidences_found
            .remove(&unique_ev);
        for _ in 0..10 {
            app.update();
        }
        assert!(
            app.world()
                .resource::<WalkiePlay>()
                .last_proposed_time
                .is_empty()
        );
    }

    #[test]
    fn compatible_journal_ghosts_respects_missing_and_discarded() {
        let ghosts = Difficulty::TutorialChapter1.ghost_set().as_vec();
        assert_eq!(ghosts.len(), 2);
        let target = ghosts[0];
        let other = ghosts[1];

        let mut gg = GhostGuess::default();
        gg.ghosts_discarded.insert(other);
        assert_eq!(compatible_journal_ghosts(&ghosts, &gg), vec![target]);

        let only_other_ev = other
            .evidences()
            .into_iter()
            .find(|ev| !target.evidences().contains(ev))
            .expect("expected evidence unique to second ghost");
        let mut gg_missing = GhostGuess::default();
        gg_missing.evidences_missing.insert(only_other_ev);
        assert_eq!(
            compatible_journal_ghosts(&ghosts, &gg_missing),
            vec![target]
        );
    }

    #[test]
    fn repellent_in_belt_or_backpack_suppresses_craft_prompt() {
        // Belt slot
        let (mut app_belt, gg_belt) = test_app(Difficulty::TutorialChapter1);
        let ghosts = Difficulty::TutorialChapter1.ghost_set().as_vec();
        app_belt
            .world_mut()
            .get_mut::<GhostGuess>(gg_belt)
            .unwrap()
            .ghosts_discarded
            .insert(ghosts[1]);
        let flask_belt = app_belt.world_mut().spawn(GearKind::RepellentFlask).id();
        let mut belt_gear = PlayerGear::default();
        belt_gear.belt[2] = Some(flask_belt);
        belt_gear.active_slot = Some(ActiveHandSlot::Belt(0));
        belt_gear.sync_legacy_mirrors();
        app_belt.world_mut().spawn((MainPlayer, belt_gear));
        for _ in 0..20 {
            app_belt.update();
        }
        assert!(
            app_belt
                .world()
                .resource::<WalkiePlay>()
                .last_proposed_time
                .is_empty()
        );

        // Backpack slot
        let (mut app_bag, gg_bag) = test_app(Difficulty::TutorialChapter1);
        app_bag
            .world_mut()
            .get_mut::<GhostGuess>(gg_bag)
            .unwrap()
            .ghosts_discarded
            .insert(ghosts[1]);
        let flask_bag = app_bag.world_mut().spawn(GearKind::RepellentFlask).id();
        let mut bag_gear = PlayerGear::default();
        bag_gear.backpack[5] = Some(flask_bag);
        bag_gear.sync_legacy_mirrors();
        app_bag.world_mut().spawn((MainPlayer, bag_gear));
        for _ in 0..20 {
            app_bag.update();
        }
        assert!(
            app_bag
                .world()
                .resource::<WalkiePlay>()
                .last_proposed_time
                .is_empty()
        );
    }

    #[test]
    fn teammate_repellent_suppresses_squad_craft_prompt_and_walkie_event_resets_timer() {
        let (mut app, gg_entity) = test_app(Difficulty::TutorialChapter1);
        app.init_state::<SimulationState>();
        app.insert_resource(NextState::Pending(SimulationState::Ready));
        app.insert_resource(HauntingClearedState::default());

        let ghosts = Difficulty::TutorialChapter1.ghost_set().as_vec();
        app.world_mut()
            .get_mut::<GhostGuess>(gg_entity)
            .unwrap()
            .ghosts_discarded
            .insert(ghosts[1]);

        // Local MainPlayer has NO repellent
        app.world_mut().spawn((MainPlayer, PlayerGear::default()));

        // Remote teammate (no MainPlayer marker) carries a repellent flask in backpack
        let teammate_flask = app.world_mut().spawn(GearKind::RepellentFlask).id();
        let mut teammate_gear = PlayerGear::default();
        teammate_gear.backpack[0] = Some(teammate_flask);
        teammate_gear.sync_legacy_mirrors();
        app.world_mut().spawn(teammate_gear);

        for _ in 0..20 {
            app.update();
        }
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none(),
            "teammate carrying repellent must suppress JournalPointsToOneGhostNoCraft"
        );

        // Separate app: WalkieTalkingEvent resets first_ready_time so prompt doesn't re-fire immediately
        let (mut app2, gg2) = test_app(Difficulty::TutorialChapter1);
        app2.init_state::<SimulationState>();
        app2.insert_resource(NextState::Pending(SimulationState::Ready));
        app2.insert_resource(HauntingClearedState::default());
        app2.world_mut()
            .get_mut::<GhostGuess>(gg2)
            .unwrap()
            .ghosts_discarded
            .insert(ghosts[1]);
        app2.world_mut().spawn((MainPlayer, PlayerGear::default()));

        // Advance 12s (just under 15s threshold)
        for _ in 0..12 {
            app2.update();
        }
        assert!(
            app2.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );

        // Talking event resets first_ready_time -> another 10s must still be under 15s
        app2.world_mut().write_message(WalkieTalkingEvent {
            event: WalkieEvent::JournalPointsToOneGhostNoCraft,
        });
        for _ in 0..10 {
            app2.update();
        }
        assert!(
            app2.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none(),
            "WalkieTalkingEvent must reset first_ready_time"
        );
    }
}
