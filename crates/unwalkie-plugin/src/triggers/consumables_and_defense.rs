use bevy::prelude::*;
use bevy_platform::collections::{HashMap, HashSet};
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use unfog_core::miasma::MiasmaGrid;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::quartz::QuartzStoneData;
use ungearitems_core::components::sage::SageBundleData;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::resources::signals::GhostHuntSignals;
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use untruck_core::truckgear::TruckGear;
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

/// Triggers a feedback event when the player's quartz stone cracks, after the hunt is over or player leaves the location.
fn quartz_cracked_feedback(
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    qp: Query<
        (&PlayerSprite, &Position, &PlayerGear),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    q_quartz: Query<&QuartzStoneData>,
    room_topology: Res<RoomTopology>,
    app_state: Res<State<UIContextState>>,
    time: Res<Time>,
    mut last_cracks: Local<HashMap<Entity, u8>>,
) {
    if app_state.get() != &UIContextState::InGame {
        last_cracks.clear();
        return;
    }
    let Some((_player, pos, gear)) = qp.iter().next() else {
        last_cracks.clear();
        return;
    };
    let player_bpos = pos.to_board_position();
    if room_topology.room_tiles.get(&player_bpos).is_none() {
        last_cracks.clear();
        return;
    }

    let carried = gear.all_gear_entities();
    last_cracks.retain(|entity, _| carried.contains(entity));

    for entity in carried {
        if let Ok(quartz) = q_quartz.get(entity) {
            if let Some(&prev) = last_cracks.get(&entity)
                && quartz.cracks > prev
                && quartz.cracks < 4
            {
                crate::triggers::net::walkie_set_or_propose(
                    unwalkie_core::events::walkie_types::WalkieEvent::QuartzCrackedFeedback,
                    time.elapsed_secs_f64(),
                    &mut walkie_play,
                    &mut ev_propose,
                );
            }
            last_cracks.insert(entity, quartz.cracks);
        }
    }
}

/// Triggers a feedback event when the player's quartz stone shatters, after the hunt is over or player leaves the location.
fn quartz_shattered_feedback(
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    qp: Query<
        (&PlayerSprite, &Position, &PlayerGear),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    q_quartz: Query<&QuartzStoneData>,
    room_topology: Res<RoomTopology>,
    app_state: Res<State<UIContextState>>,
    time: Res<Time>,
    mut shattered_entities: Local<HashSet<Entity>>,
) {
    if app_state.get() != &UIContextState::InGame {
        shattered_entities.clear();
        return;
    }
    let Some((_player, pos, gear)) = qp.iter().next() else {
        return;
    };
    let player_bpos = pos.to_board_position();
    if room_topology.room_tiles.get(&player_bpos).is_none() {
        return;
    }

    for entity in gear.all_gear_entities() {
        if let Ok(quartz) = q_quartz.get(entity)
            && quartz.cracks >= 4
            && !shattered_entities.contains(&entity)
            && crate::triggers::net::walkie_set_or_propose(
                unwalkie_core::events::walkie_types::WalkieEvent::QuartzShatteredFeedback,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            )
        {
            shattered_entities.insert(entity);
        }
    }
}

fn trigger_quartz_unused_in_relevant_situation_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        (&PlayerGear, &Position),
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    hunt_signals: Res<GhostHuntSignals>,
    difficulty: Res<CurrentDifficulty>,
    truck_gear: Option<Res<TruckGear>>,
    room_topology: Res<RoomTopology>,
    q_gear: Query<&GearKind>,
) {
    // 1. System Run Condition Checks
    if *app_state.get() != UIContextState::InGame {
        return;
    }

    // 2. Chapter Check: Only trigger for Chapter 5 or non-tutorial difficulties
    let current_chapter_index = difficulty.0.index();
    if current_chapter_index < undifficulty_core::difficulty::Difficulty::TutorialChapter5.index() {
        // If it's a tutorial chapter AND it's before Chapter 5, exit.
        // Non-tutorial difficulties (where tutorial_chapter is None, so current_chapter_index is usize::MAX) will pass this.
        return;
    }

    if !hunt_signals.any_hunted_this_mission || !hunt_signals.any_hunt_likely {
        return;
    }

    for (player_gear, player_pos) in player_query.iter() {
        {
            // 6. Check Player Inventory for Quartz
            let check_gear = |entity: Entity| -> bool {
                if let Ok(kind) = q_gear.get(entity) {
                    *kind == GearKind::QuartzStone
                } else {
                    false
                }
            };

            let player_has_quartz = player_gear.left_hand.map(check_gear).unwrap_or(false)
                || player_gear.right_hand.map(check_gear).unwrap_or(false)
                || player_gear.inventory.iter().any(|&e| check_gear(e));

            if player_has_quartz {
                continue; // Player already has quartz, no need for this hint
            }

            // 7. Check Truck Inventory for Quartz
            // Only trigger truck hint if player is currently outside (near truck)
            let player_bpos = player_pos.to_board_position();
            let is_outside = room_topology.room_tiles.get(&player_bpos).is_none();
            if !is_outside {
                continue; // Don't nag about truck gear while inside
            }

            let truck_gear = match truck_gear.as_ref() {
                Some(gear) => gear,
                None => continue, // No truck gear available, exit early
            };
            let truck_has_quartz = truck_gear.inventory.iter().any(|&gear| check_gear(gear));
            if !truck_has_quartz {
                continue; // Quartz isn't even available in the truck
            }

            // 8. Trigger Event: All conditions met
            if crate::triggers::net::walkie_set_or_propose(
                unwalkie_core::events::walkie_types::WalkieEvent::QuartzUnusedInRelevantSituation,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            ) {
                return;
            }
        }
    }
}

fn trigger_sage_unused_in_relevant_situation_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        (&PlayerGear, &Position),
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    hunt_signals: Res<GhostHuntSignals>,
    difficulty: Res<CurrentDifficulty>,
    truck_gear: Option<Res<TruckGear>>,
    room_topology: Res<RoomTopology>,
    q_gear: Query<&GearKind>,
    q_sage: Query<&SageBundleData>,
) {
    // 1. System Run Condition Checks
    if *app_state.get() != UIContextState::InGame {
        return;
    }

    // 2. Chapter Check: Only trigger for Chapter 5 or non-tutorial difficulties
    let current_chapter_index = difficulty.0.index();
    if current_chapter_index < 4 {
        // If it's a tutorial chapter AND it's before Chapter 5 (index 4), exit.
        // Non-tutorial difficulties (index 5+) will pass this.
        return;
    }

    if !hunt_signals.any_hunted_this_mission || !hunt_signals.any_hunt_likely {
        return;
    }

    for (player_gear, player_pos) in player_query.iter() {
        {
            // 6. Check Player Inventory for Sage
            let mut player_has_unlit_sage = false;
            let mut player_has_active_sage = false;

            let mut check_gear_status = |entity: Entity| {
                if let Ok(kind) = q_gear.get(entity)
                    && *kind == GearKind::SageBundle
                    && let Ok(sage_data) = q_sage.get(entity)
                    && !sage_data.consumed
                {
                    if sage_data.is_active {
                        player_has_active_sage = true;
                    } else {
                        player_has_unlit_sage = true;
                    }
                }
            };

            if let Some(e) = player_gear.left_hand {
                check_gear_status(e);
            }
            if let Some(e) = player_gear.right_hand {
                check_gear_status(e);
            }
            for &e in &player_gear.inventory {
                check_gear_status(e);
            }

            if player_has_active_sage {
                continue; // Already protected
            }

            if player_has_unlit_sage {
                // Trigger hint to light it up!
                if crate::triggers::net::walkie_set_or_propose(
                    unwalkie_core::events::walkie_types::WalkieEvent::SageUnusedInRelevantSituation,
                    time.elapsed_secs_f64(),
                    &mut walkie_play,
                    &mut ev_propose,
                ) {
                    return;
                }
                continue;
            }

            // 7. Player has no usable sage in inventory.
            // Check if player is outside (near truck) to suggest picking it up.
            let player_bpos = player_pos.to_board_position();
            let is_outside = room_topology.room_tiles.get(&player_bpos).is_none();
            if !is_outside {
                continue; // Don't nag if they've already committed to being inside without it.
            }

            let truck_gear = match truck_gear.as_ref() {
                Some(gear) => gear,
                None => continue, // No truck gear available, exit early
            };

            let check_gear_kind = |entity: Entity| -> bool {
                if let Ok(kind) = q_gear.get(entity) {
                    *kind == GearKind::SageBundle
                } else {
                    false
                }
            };
            let truck_has_sage = truck_gear
                .inventory
                .iter()
                .any(|&gear| check_gear_kind(gear));
            if !truck_has_sage {
                continue; // Sage isn't even available in the truck
            }

            // 8. Trigger Event: All conditions met
            if crate::triggers::net::walkie_set_or_propose(
                unwalkie_core::events::walkie_types::WalkieEvent::SageUnusedInRelevantSituation,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            ) {
                return;
            }
        }
    }
}

const MIN_EFFECTIVE_SAGE_CALM_INCREASE: f32 = 5.0; // Seconds of calm_time added to be "effective"
const MIN_EFFECTIVE_SAGE_MIASMA_PRESSURE: f32 = 500.0; // Local miasma pressure threshold above baseline room pressure
const SAGE_TRACKING_TIMEOUT_SECONDS: f32 = 15.0; // A bit longer than sage burn time

#[derive(Default, Clone, Debug)]
struct SageBurnTrack {
    sage_activated_game_time: f32,
    prev_ghost_calms: HashMap<Entity, f32>,
    positive_calm_gain: f32,
    hit_calm_cap: bool,
    had_local_miasma: bool,
}

fn has_local_miasma_above_threshold(
    miasma_grid: Option<&MiasmaGrid>,
    pos: Option<&Position>,
) -> bool {
    let (Some(miasma), Some(pos)) = (miasma_grid, pos) else {
        return false;
    };
    let bpos = pos.to_board_position();
    bpos.ndidx_checked(miasma.pressure_field.dim())
        .and_then(|idx| miasma.pressure_field.get(idx).copied())
        .is_some_and(|pressure| pressure >= MIN_EFFECTIVE_SAGE_MIASMA_PRESSURE)
}

#[allow(clippy::too_many_arguments)]
fn trigger_sage_activated_ineffectively_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        (&PlayerGear, Option<&Position>),
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    ghost_query: Query<(Entity, &GhostSprite)>,
    difficulty: Res<CurrentDifficulty>,
    miasma_grid: Option<Res<MiasmaGrid>>,
    mut active_burns: Local<HashMap<Entity, SageBurnTrack>>,
    q_gear: Query<&GearKind>,
    q_sage: Query<(&SageBundleData, Option<&Position>)>,
) {
    // 1. System Run Condition & Chapter Check & Reset conditions
    if *app_state.get() != UIContextState::InGame || difficulty.0.index() < 4 {
        active_burns.clear();
        return;
    }

    let Some((player_gear, player_pos)) = player_query.iter().next() else {
        active_burns.clear();
        return;
    };

    let carried_sage: Vec<Entity> = player_gear
        .all_gear_entities()
        .into_iter()
        .filter(|&e| q_gear.get(e).is_ok_and(|k| *k == GearKind::SageBundle))
        .collect();

    // Prune burns for sage bundles no longer carried
    active_burns.retain(|sage_ent, _| carried_sage.contains(sage_ent));

    let now = time.elapsed_secs();

    for sage_entity in carried_sage {
        let Ok((sage_data, sage_pos)) = q_sage.get(sage_entity) else {
            continue;
        };

        if sage_data.is_active && !sage_data.consumed {
            let track = active_burns
                .entry(sage_entity)
                .or_insert_with(|| SageBurnTrack {
                    sage_activated_game_time: now,
                    prev_ghost_calms: ghost_query
                        .iter()
                        .map(|(ge, g)| (ge, g.calm_time_secs))
                        .collect(),
                    positive_calm_gain: 0.0,
                    hit_calm_cap: ghost_query.iter().any(|(_, g)| g.calm_time_secs >= 29.5),
                    had_local_miasma: false,
                });

            if has_local_miasma_above_threshold(miasma_grid.as_deref(), sage_pos.or(player_pos)) {
                track.had_local_miasma = true;
            }

            // Accumulate positive calm gains across ghosts so prior calm decay does not mask effectiveness
            for (ghost_ent, ghost_sprite) in ghost_query.iter() {
                let prev = track
                    .prev_ghost_calms
                    .insert(ghost_ent, ghost_sprite.calm_time_secs)
                    .unwrap_or(ghost_sprite.calm_time_secs);
                let delta = ghost_sprite.calm_time_secs - prev;
                if delta > 0.0 {
                    track.positive_calm_gain += delta;
                }
                if ghost_sprite.calm_time_secs >= 29.5 {
                    track.hit_calm_cap = true;
                }
            }

            if now - track.sage_activated_game_time > SAGE_TRACKING_TIMEOUT_SECONDS {
                active_burns.remove(&sage_entity);
            }
        } else if let Some(track) = active_burns.remove(&sage_entity)
            && sage_data.consumed
            && !ghost_query.is_empty()
            && !track.hit_calm_cap
            && !track.had_local_miasma
            && track.positive_calm_gain < MIN_EFFECTIVE_SAGE_CALM_INCREASE
        {
            crate::triggers::net::walkie_set_or_propose(
                unwalkie_core::events::walkie_types::WalkieEvent::SageActivatedIneffectively,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            );
        }
    }
}

#[derive(Default, Clone, Debug)]
enum HuntPhaseForSageCheck {
    #[default]
    NotInHunt,
    InHunt {
        sage_was_activated_during_this_hunt: bool,
    },
}

#[derive(Default, Clone, Debug, Resource)] // Make it a resource for easier reset
struct HuntSageUsageTracker {
    phase: HuntPhaseForSageCheck,
}

// System to reset the tracker when a new mission starts or player leaves InGame
fn reset_hunt_sage_tracker_on_mission_change(
    mut tracker: ResMut<HuntSageUsageTracker>,
    app_state: Res<State<UIContextState>>,
    mut last_app_state: Local<Option<UIContextState>>, // Track previous app state
) {
    let current_app_state = *app_state.get();
    if *last_app_state != Some(current_app_state) {
        // If app state changed or it's the first run
        if current_app_state != UIContextState::InGame
            || (last_app_state.is_some()
                && last_app_state.unwrap() != UIContextState::InGame
                && current_app_state == UIContextState::InGame)
        {
            // If we are NOT in game, OR if we JUST entered InGame (new mission)
            if !matches!(tracker.phase, HuntPhaseForSageCheck::NotInHunt) {
                // info!("Resetting HuntSageUsageTracker due to state change or new mission.");
                *tracker = HuntSageUsageTracker::default();
            }
        }
    }
    *last_app_state = Some(current_app_state);
}

fn trigger_sage_unused_defensively_during_hunt_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    player_query: Query<
        &PlayerGear,
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    hunt_signals: Res<GhostHuntSignals>,
    difficulty: Res<CurrentDifficulty>,
    mut tracker: ResMut<HuntSageUsageTracker>, // Use ResMut for the tracker
    q_gear: Query<&GearKind>,
    q_sage: Query<&SageBundleData>,
) {
    // 1. System Run Condition & Chapter Check
    if *app_state.get() != UIContextState::InGame {
        // Tracker reset is handled by `reset_hunt_sage_tracker_on_mission_change`
        return;
    }
    let current_chapter_index = difficulty.0.index();
    if current_chapter_index < 4 {
        return;
    }

    let current_ghost_is_hunting = hunt_signals.any_hunting;

    // 2. Allow exiting InHunt even when the player is currently InTruck or PlayerSpectating,
    // so the tracker never stays latched across a hunt that ended while outside the house.
    if player_query.is_empty() {
        if matches!(tracker.phase, HuntPhaseForSageCheck::InHunt { .. })
            && !current_ghost_is_hunting
        {
            *tracker = HuntSageUsageTracker::default();
        }
        return;
    }

    // 3. Get Player & Ghost Info
    for player_gear in player_query.iter() {
        match &mut tracker.phase {
            HuntPhaseForSageCheck::NotInHunt => {
                if current_ghost_is_hunting {
                    // Hunt just started
                    tracker.phase = HuntPhaseForSageCheck::InHunt {
                        sage_was_activated_during_this_hunt: false,
                    };
                    // info!("Hunt started. Tracking sage usage.");
                }
            }
            HuntPhaseForSageCheck::InHunt {
                sage_was_activated_during_this_hunt,
            } => {
                if !current_ghost_is_hunting {
                    // Hunt just ended
                    // info!("Hunt ended. Sage activated during this hunt: {}", *sage_was_activated_during_this_hunt);
                    let mut player_has_unconsumed_sage_now = false;
                    let gear_iter = player_gear
                        .left_hand
                        .iter()
                        .chain(player_gear.right_hand.iter())
                        .chain(player_gear.inventory.iter());

                    for entity in gear_iter {
                        if let Ok(kind) = q_gear.get(*entity)
                            && *kind == GearKind::SageBundle
                            && let Ok(sage_data) = q_sage.get(*entity)
                            && !sage_data.consumed
                        {
                            player_has_unconsumed_sage_now = true;
                            break;
                        }
                    }

                    if player_has_unconsumed_sage_now && !*sage_was_activated_during_this_hunt {
                        // FIXME: Verification needed: Not sure if this trigger actually fires. Don't recall it having fired in testing.
                        crate::triggers::net::walkie_set_or_propose(
                            unwalkie_core::events::walkie_types::WalkieEvent::SageUnusedDefensivelyDuringHunt,
                            time.elapsed_secs_f64(),
                            &mut walkie_play,
                            &mut ev_propose,
                        );
                    }
                    // Reset tracker for the next hunt
                    *tracker = HuntSageUsageTracker::default();
                } else {
                    // Still hunting, check if player activates sage
                    if !*sage_was_activated_during_this_hunt {
                        // Only check if not already flagged
                        let gear_iter = player_gear
                            .left_hand
                            .iter()
                            .chain(player_gear.right_hand.iter())
                            .chain(player_gear.inventory.iter());

                        for entity in gear_iter {
                            if let Ok(kind) = q_gear.get(*entity)
                                && *kind == GearKind::SageBundle
                                && let Ok(sage_data) = q_sage.get(*entity)
                                && sage_data.is_active
                            {
                                *sage_was_activated_during_this_hunt = true;
                                // info!("Sage activated by player during current hunt.");
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Update, quartz_cracked_feedback);
    app.add_systems(Update, quartz_shattered_feedback);
    app.add_systems(Update, trigger_quartz_unused_in_relevant_situation_system);
    app.add_systems(Update, trigger_sage_unused_in_relevant_situation_system);
    app.add_systems(Update, trigger_sage_activated_ineffectively_system);
    app.init_resource::<HuntSageUsageTracker>()
        .add_systems(Update, reset_hunt_sage_tracker_on_mission_change)
        .add_systems(
            Update,
            trigger_sage_unused_defensively_during_hunt_system
                .after(reset_hunt_sage_tracker_on_mission_change),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use undifficulty_core::difficulty::Difficulty;
    use ungear_core::components::playergear::ActiveHandSlot;
    use unspatial_core::boardposition::BoardPosition;
    use unwalkie_core::events::walkie_types::WalkieEvent;

    #[test]
    fn multi_stone_quartz_does_not_oscillate_and_shatter_fires_once_per_stone() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(6)));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay::default());
        app.add_message::<ProposeWalkieEvent>();

        let mut room_topology = RoomTopology::default();
        room_topology
            .room_tiles
            .insert(BoardPosition::from_ndidx((1, 1, 0)), "Study".to_string());
        app.insert_resource(room_topology);
        app.add_systems(Update, (quartz_cracked_feedback, quartz_shattered_feedback));
        app.update();

        // Two quartz stones in inventory with different initial crack counts (0 and 2)
        let q1 = app.world_mut().spawn(QuartzStoneData { cracks: 0 }).id();
        let q2 = app.world_mut().spawn(QuartzStoneData { cracks: 2 }).id();

        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(q1);
        gear.belt[1] = Some(q2);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        gear.sync_legacy_mirrors();

        let player = app
            .world_mut()
            .spawn((
                Position::new_i64(1, 1, 0),
                MainPlayer,
                PlayerSprite::default(),
                gear,
            ))
            .id();

        // Baseline frame + multiple steady frames: must NOT fire from stone1 vs stone2 difference
        app.update();
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Stone 1 cracks from 0 -> 1 -> fires QuartzCrackedFeedback locally without proposing
        app.world_mut()
            .get_mut::<QuartzStoneData>(q1)
            .unwrap()
            .cracks = 1;
        app.update();
        let cracked_proposals = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(cracked_proposals, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::QuartzCrackedFeedback)
        );

        // Clear active playback state before next trigger phase (playback system is not registered)
        {
            let mut wp = app.world_mut().resource_mut::<WalkiePlay>();
            wp.event = None;
            wp.priority_bar = 0.0;
        }

        // Stone 2 shatters (>=4) -> fires QuartzShatteredFeedback once locally, even after stepping out and back in
        app.world_mut()
            .get_mut::<QuartzStoneData>(q2)
            .unwrap()
            .cracks = 4;
        app.update();
        let shattered_proposals = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(shattered_proposals, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::QuartzShatteredFeedback)
        );

        // Step outside then re-enter with the same shattered stone -> must NOT re-trigger
        app.world_mut()
            .entity_mut(player)
            .insert(Position::new_i64(99, 99, 0));
        app.update();
        *app.world_mut().resource_mut::<WalkiePlay>() = WalkiePlay::default();
        app.world_mut()
            .entity_mut(player)
            .insert(Position::new_i64(1, 1, 0));
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);
    }

    #[test]
    fn sage_effective_with_second_bundle_and_calm_decay_does_not_false_fire() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(1)));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay::default());
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter5));
        app.add_message::<ProposeWalkieEvent>();
        app.add_systems(Update, trigger_sage_activated_ineffectively_system);
        app.update();

        // Slot 0 has an inactive sage; slot 1 has the active sage (tests multi-sage break bug)
        let s0 = app
            .world_mut()
            .spawn((
                GearKind::SageBundle,
                SageBundleData {
                    is_active: false,
                    consumed: false,
                },
            ))
            .id();
        let s1 = app
            .world_mut()
            .spawn((
                GearKind::SageBundle,
                SageBundleData {
                    is_active: true,
                    consumed: false,
                },
            ))
            .id();

        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(s0);
        gear.belt[1] = Some(s1);
        gear.active_slot = Some(ActiveHandSlot::Belt(1));
        gear.sync_legacy_mirrors();

        app.world_mut()
            .spawn((MainPlayer, PlayerSprite::default(), gear));
        let ghost = app
            .world_mut()
            .spawn(GhostSprite {
                calm_time_secs: 10.0,
                ..Default::default()
            })
            .id();

        app.update(); // initial calm=10.0
        // Calm decays down to 4.0, then sage calms ghost up to 11.0 (+7.0 positive gain, even though end-initial = +1.0 < 5.0)
        app.world_mut()
            .get_mut::<GhostSprite>(ghost)
            .unwrap()
            .calm_time_secs = 4.0;
        app.update();
        app.world_mut()
            .get_mut::<GhostSprite>(ghost)
            .unwrap()
            .calm_time_secs = 11.0;
        app.update();

        // Burn finishes
        {
            let mut sage = app.world_mut().get_mut::<SageBundleData>(s1).unwrap();
            sage.is_active = false;
            sage.consumed = true;
        }
        app.update();

        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none(),
            "effective sage with prior calm decay must not false-fire SageActivatedIneffectively"
        );
        assert!(
            app.world().resource::<WalkiePlay>().event.is_none(),
            "effective sage with prior calm decay must leave WalkiePlay.event None"
        );
    }

    #[test]
    fn sage_burned_in_local_miasma_above_threshold_does_not_false_fire() {
        use unlight_core::resources::light_grid::LightGrid;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(1)));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay {
            last_message_time: -10_000.0,
            ..Default::default()
        });
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter5));
        let pressure_field = LightGrid::default().light_field.mapv(|_| 800.0_f32);
        app.insert_resource(MiasmaGrid {
            pressure_field,
            ..Default::default()
        });
        app.add_message::<ProposeWalkieEvent>();
        app.add_systems(Update, trigger_sage_activated_ineffectively_system);
        app.update();

        let sage = app
            .world_mut()
            .spawn((
                GearKind::SageBundle,
                SageBundleData {
                    is_active: true,
                    consumed: false,
                },
                Position::new_i64(0, 0, 0),
            ))
            .id();

        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(sage);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        gear.sync_legacy_mirrors();

        app.world_mut().spawn((
            MainPlayer,
            PlayerSprite::default(),
            Position::new_i64(0, 0, 0),
            gear,
        ));
        app.world_mut().spawn(GhostSprite {
            calm_time_secs: 0.0,
            ..Default::default()
        });

        // Frame 1: Sage burns in local miasma above threshold with 0.0 calm increase
        app.update();

        // Frame 2: Miasma clears mid-burn; had_local_miasma must remain latched
        app.world_mut().resource_mut::<MiasmaGrid>().pressure_field[(0, 0, 0)] = 0.0;
        app.update();

        // Frame 3: Burn finishes with 0.0 total calm increase -> must NOT warn
        {
            let mut s = app.world_mut().get_mut::<SageBundleData>(sage).unwrap();
            s.is_active = false;
            s.consumed = true;
        }
        app.update();

        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none(),
            "sage clearing local miasma must not emit ProposeWalkieEvent"
        );
        assert!(
            app.world().resource::<WalkiePlay>().event.is_none(),
            "sage clearing local miasma must leave WalkiePlay.event None"
        );
    }
}
