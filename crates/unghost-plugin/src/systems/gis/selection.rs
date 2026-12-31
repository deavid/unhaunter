use bevy::prelude::*;
use rand::Rng;
use rand::RngExt;
use unbehavior_core::behavior::Behavior;
use unbehavior_core::components::{Door, InteractableByGhost};
use unbehavior_core::state::TileState;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::visibility_data::VisibilityData;
use uncommon_app_core::random_seed;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::components::logic::interaction::Locked;
use unghost_core::events::{GhostInteractionEvent, GhostInteractionType};
use unghost_core::types::ghost::personality::GhostPersonality;
use unmetrics_core::metrics::SendMetric;
use unplayer_core::components::{
    PlayerDisconnected, PlayerInactive, PlayerLeftMission, PlayerSpectating, PlayerTag,
};
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unvitals_core::components::PlayerVitals;

use crate::metrics;

// Simple debug toggle to make GIS interactions more frequent and verbose during development
const GIS_DEBUG: bool = false;
const CROWD_RADIUS: f32 = 5.5;
const THRESHOLD_DOOR_RADIUS: f32 = 5.5;
const THRESHOLD_PLAYER_PROXIMITY_RADIUS: f32 = 2.2;

type ActivePlayerFilter = (
    With<PlayerTag>,
    Without<PlayerSpectating>,
    Without<PlayerDisconnected>,
    Without<PlayerInactive>,
    Without<PlayerLeftMission>,
    Without<InTruck>,
);

/// Server-only per-ghost state for the "door that won't stay shut" habit
/// (`threshold_guardian` temperament).
#[derive(Component, Debug, Default)]
pub(crate) struct GhostThresholdHabit {
    pub favorite_door: Option<Entity>,
    pub reopen_timer: f32,
    pub cooldown: f32,
}

/// Scales per-frame GIS probability based on nearby living indoor investigators.
pub(crate) fn scale_gis_chance_by_crowd(
    base_chance: f32,
    nearby_players: usize,
    personality: &GhostPersonality,
) -> f32 {
    if nearby_players >= 2 {
        base_chance * personality.crowd_activity_mul
    } else if nearby_players == 0 && personality.crowd_activity_mul < 0.5 {
        base_chance * 1.45
    } else {
        base_chance
    }
}

/// Selects a `Toggle` target from `(entity, destination, is_on)` candidates.
/// When `prefer_douse_on` is true, `TileState::On` switches/lights are weighted `4x`
/// higher than `OFF` targets.
pub(crate) fn pick_weighted_toggle_target(
    targets: &[(Entity, Option<Position>, bool)],
    prefer_douse_on: bool,
    rng: &mut impl Rng,
) -> Option<(Entity, Option<Position>)> {
    if targets.is_empty() {
        return None;
    }
    if !prefer_douse_on {
        let (entity, dest, _) = targets[rng.random_range(0..targets.len())];
        return Some((entity, dest));
    }

    let total_weight: u32 = targets
        .iter()
        .map(|(_, _, is_on)| if *is_on { 4 } else { 1 })
        .sum();
    let mut roll = rng.random_range(0..total_weight);
    for &(entity, dest, is_on) in targets {
        let w = if is_on { 4 } else { 1 };
        if roll < w {
            return Some((entity, dest));
        }
        roll -= w;
    }
    let (entity, dest, _) = targets[0];
    Some((entity, dest))
}

/// Advances a `GhostThresholdHabit` by `dt` seconds and returns `Some(door)` when the
/// ghost decides to ease its closed favorite threshold door back ajar (`DoorCreak`).
pub(crate) fn tick_stubborn_threshold_habit<'a>(
    habit: &mut GhostThresholdHabit,
    breach_pos: &Position,
    personality: &GhostPersonality,
    doors: impl IntoIterator<Item = (Entity, &'a Position, &'a Behavior, bool)>,
    living_players: &[Position],
    dt: f32,
    rng: &mut impl Rng,
) -> Option<Entity> {
    if personality.stubborn_threshold_affinity <= 0.5 || !dt.is_finite() || dt < 0.0 {
        return None;
    }

    habit.cooldown = (habit.cooldown - dt).max(0.0);

    let door_list: Vec<(Entity, &Position, &Behavior, bool)> = doors.into_iter().collect();

    // Validate existing favorite_door (must still exist and remain unlocked).
    let current_valid = habit.favorite_door.and_then(|fav| {
        door_list
            .iter()
            .find(|(e, _, _, is_locked)| *e == fav && !*is_locked)
            .copied()
    });

    let chosen = match current_valid {
        Some(door) => door,
        None => {
            habit.favorite_door = None;
            habit.reopen_timer = 0.0;
            let max_dist_sq = THRESHOLD_DOOR_RADIUS * THRESHOLD_DOOR_RADIUS;
            let closest = door_list
                .iter()
                .filter(|(_, pos, _, is_locked)| {
                    !*is_locked && breach_pos.distance2(pos) <= max_dist_sq
                })
                .min_by(|(_, a, _, _), (_, b, _, _)| {
                    breach_pos.distance2(a).total_cmp(&breach_pos.distance2(b))
                })
                .copied()?;
            habit.favorite_door = Some(closest.0);
            closest
        }
    };

    let (door_entity, door_pos, door_behavior, _) = chosen;

    if habit.cooldown > 0.0 {
        return None;
    }

    let is_closed = door_behavior.state() == TileState::Closed;
    let player_near_door = living_players.iter().any(|p| {
        door_pos.distance2(p)
            <= THRESHOLD_PLAYER_PROXIMITY_RADIUS * THRESHOLD_PLAYER_PROXIMITY_RADIUS
    });

    if !is_closed || player_near_door {
        habit.reopen_timer = 0.0;
        return None;
    }

    if habit.reopen_timer <= 0.0 {
        habit.reopen_timer = rng.random_range(10.0..=22.0);
        return None;
    }

    habit.reopen_timer -= dt;
    if habit.reopen_timer > 0.0 {
        return None;
    }

    habit.reopen_timer = 0.0;
    if rng.random_bool(personality.stubborn_threshold_affinity.clamp(0.0, 1.0) as f64) {
        habit.cooldown = rng.random_range(25.0..=45.0);
        Some(door_entity)
    } else {
        habit.cooldown = 30.0;
        None
    }
}

/// Registers selection systems with the Bevy app
pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        bevy::prelude::Update,
        ghost_interaction_selection_system
            .run_if(resource_exists::<unreplicon_core::resources::AuthorityRole>),
    );
}

/// System that determines when and what interactions a ghost performs based on personality.
///
/// This system replaces the old distance-based probability system with a personality-driven
/// approach that considers ghost rage state, player visibility, and object-specific rules.
#[allow(clippy::too_many_arguments)]
fn ghost_interaction_selection_system(
    mut commands: Commands,
    time: Res<Time>,
    difficulty: Res<CurrentDifficulty>,
    board_topology: Res<BoardTopology>,
    board_collision: Res<BoardCollisionField>,
    q_visibility: Query<&VisibilityData>,
    q_player: Query<&Position>,
    q_living_players: Query<(&Position, &PlayerVitals), ActivePlayerFilter>,
    mut q_ghost: Query<(
        Entity,
        &GhostSprite,
        &Position,
        Option<&mut GhostThresholdHabit>,
    )>,
    q_interactables: Query<(
        Entity,
        &Position,
        &Behavior,
        Option<&Door>,
        Option<&Locked>,
        Option<&InteractableByGhost>,
    )>,
    mut ev_ghost_interaction: MessageWriter<GhostInteractionEvent>,
) {
    let measure = metrics::GIS_SELECTION.time_measure();
    let mut rng = random_seed::rng();
    let dt = time.delta().as_secs_f32();
    let living_player_positions: Vec<Position> = q_living_players
        .iter()
        .filter(|(_, vitals)| vitals.health > 0.0)
        .map(|(pos, _)| *pos)
        .collect();

    for (ghost_entity, ghost_sprite, ghost_pos, habit_opt) in q_ghost.iter_mut() {
        // Get ghost's mission-jittered personality
        let personality = ghost_sprite.effective_personality();

        // Stubborn threshold door habit ("a door that won't stay shut")
        if personality.stubborn_threshold_affinity > 0.5 {
            let breach_pos = ghost_sprite.spawn_point.to_position();
            let doors_iter = q_interactables.iter().filter_map(
                |(entity, pos, behavior, door_comp, locked_comp, ghost_marker)| {
                    if door_comp.is_some() && (GIS_DEBUG || ghost_marker.is_some()) {
                        Some((entity, pos, behavior, locked_comp.is_some()))
                    } else {
                        None
                    }
                },
            );
            let triggered_door = if let Some(mut habit) = habit_opt {
                tick_stubborn_threshold_habit(
                    &mut habit,
                    &breach_pos,
                    &personality,
                    doors_iter,
                    &living_player_positions,
                    dt,
                    &mut rng,
                )
            } else {
                let mut habit = GhostThresholdHabit::default();
                let res = tick_stubborn_threshold_habit(
                    &mut habit,
                    &breach_pos,
                    &personality,
                    doors_iter,
                    &living_player_positions,
                    dt,
                    &mut rng,
                );
                commands.entity(ghost_entity).insert(habit);
                res
            };
            if let Some(door_target) = triggered_door {
                ev_ghost_interaction.write(GhostInteractionEvent {
                    target: door_target,
                    interaction_type: GhostInteractionType::DoorCreak,
                    destination: None,
                });
            }
        }

        let nearby_players = living_player_positions
            .iter()
            .filter(|p| ghost_pos.distance2(p) <= CROWD_RADIUS * CROWD_RADIUS)
            .count();

        // Calculate current rage ratio (0.0 = calm, 1.0 = max rage)
        let rage_ratio = (ghost_sprite.rage / ghost_sprite.rage_limit).clamp(0.0, 1.0);

        // Apply difficulty multiplier to interaction frequency
        let difficulty_multiplier = difficulty.0.ghost_interaction_frequency();

        // Check each interaction type for probability
        let interaction_types = [
            (GhostInteractionType::Toggle, personality.toggle_rate),
            (GhostInteractionType::DoorSlam, personality.door_slam_rate),
            (GhostInteractionType::DoorCreak, personality.door_creak_rate),
            (GhostInteractionType::Throw, personality.throw_rate),
            (GhostInteractionType::Nudge, personality.nudge_rate),
            (
                GhostInteractionType::HauntedMove,
                personality.haunted_move_rate,
            ),
            (GhostInteractionType::Lock, personality.lock_rate),
            (
                GhostInteractionType::TripBreaker,
                personality.trip_breaker_rate,
            ),
        ];

        for (interaction_type, (calm_rate, angry_rate)) in interaction_types {
            // Interpolate rate based on rage level
            let current_rate = calm_rate + (angry_rate - calm_rate) * rage_ratio;

            // Apply difficulty multiplier
            let adjusted_rate = current_rate * difficulty_multiplier;

            // Convert from per-hour to per-frame probability and apply crowd scaling
            let base_chance = (adjusted_rate / 3600.0) * dt;
            let mut chance_this_frame =
                scale_gis_chance_by_crowd(base_chance, nearby_players, &personality);

            // When debugging, scale up the frequency aggressively to observe interactions
            if GIS_DEBUG {
                // Baseline: ~60x increases converts per-hour to per-minute behavior while running
                chance_this_frame *= 60.0;
            }

            // Roll for this interaction type
            if rng.random_range(0.0..1.0) < chance_this_frame {
                // Try to find a suitable target for this interaction
                if let Some((target, destination)) = find_interaction_target(
                    interaction_type,
                    ghost_pos,
                    personality.darkness_preference,
                    &q_interactables,
                    &q_player,
                    &board_topology,
                    &board_collision,
                    &q_visibility,
                    &mut rng,
                ) {
                    // Dispatch the interaction event
                    ev_ghost_interaction.write(GhostInteractionEvent {
                        target,
                        interaction_type,
                        destination,
                    });

                    if GIS_DEBUG {
                        // One-line log for emitted interaction
                        if let Some(p) = destination {
                            debug!(
                                "GIS selection -> emitted {:?} to {:?} with dest ({:.2}, {:.2}, {:.2})",
                                interaction_type, target, p.x, p.y, p.z
                            );
                        } else {
                            debug!(
                                "GIS selection -> emitted {:?} to {:?}",
                                interaction_type, target
                            );
                        }
                    }

                    // Only trigger one interaction per frame to avoid spam
                    measure.end_ms();
                    return;
                }
            }
        }
    }

    measure.end_ms();
}

/// Finds a suitable target entity for the given interaction type.
///
/// Returns (target_entity, optional_destination) if a valid target is found.
#[allow(clippy::too_many_arguments)]
fn find_interaction_target(
    interaction_type: GhostInteractionType,
    ghost_pos: &Position,
    darkness_preference: f32,
    q_interactables: &Query<(
        Entity,
        &Position,
        &Behavior,
        Option<&Door>,
        Option<&Locked>,
        Option<&InteractableByGhost>,
    )>,
    q_player: &Query<&Position>,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    q_visibility: &Query<&VisibilityData>,
    rng: &mut impl Rng,
) -> Option<(Entity, Option<Position>)> {
    // Respect production interaction radius at all times (do not increase in debug)
    const MAX_INTERACTION_DISTANCE: f32 = 4.0;
    const MAX_INTERACTION_DISTANCE_SQ: f32 = MAX_INTERACTION_DISTANCE * MAX_INTERACTION_DISTANCE;

    // Find all entities within interaction range
    let nearby_entities: Vec<_> = q_interactables
        .iter()
        .filter(|(_, pos, _, _, _, _)| ghost_pos.distance2(pos) <= MAX_INTERACTION_DISTANCE_SQ)
        .collect();

    if nearby_entities.is_empty() {
        return None;
    }

    let nearby_count = nearby_entities.len();
    // Debug counters for why interactions may fail to find targets
    let mut can_emit_light_count = 0usize;
    let mut doors_total = 0usize;
    let mut doors_open = 0usize;
    let mut doors_closed = 0usize;
    let mut doors_locked = 0usize;
    let mut doors_unlocked = 0usize;
    let mut breaker_on = 0usize;
    let mut breaker_off = 0usize;
    let mut throwable_flag = 0usize;
    let mut throwable_with_dest = 0usize;
    let mut nudgeable_flag = 0usize;
    let mut haunt_flag = 0usize;
    let mut haunt_with_dest = 0usize;

    // Filter entities based on interaction-specific rules
    let suitable_targets: Vec<_> = nearby_entities
        .into_iter()
        .filter_map(
            |(entity, pos, behavior, door_comp, locked_comp, ghost_marker)| {
                // In production, require the InteractableByGhost marker to match existing behavior
                if !GIS_DEBUG && ghost_marker.is_none() {
                    return None;
                }
                match interaction_type {
                    GhostInteractionType::Toggle => {
                        // Can toggle lights, lamps, or switches.
                        if behavior.can_emit_light()
                            || behavior.p.light.can_emit_light
                            || behavior.p.is_switch
                            || behavior.p.is_light_source
                        {
                            if GIS_DEBUG {
                                can_emit_light_count += 1;
                            }
                            Some((entity, pos, None, behavior.state() == TileState::On))
                        } else {
                            None
                        }
                    }
                    GhostInteractionType::DoorSlam | GhostInteractionType::DoorCreak => {
                        // Only target actual doors that are currently open
                        if GIS_DEBUG && door_comp.is_some() {
                            doors_total += 1;
                            match behavior.state() {
                                TileState::Open => doors_open += 1,
                                TileState::Closed => doors_closed += 1,
                                _ => {}
                            }
                        }
                        // For DoorCreak allow both open and closed doors (creak while opening/closing)
                        if door_comp.is_some()
                            && (interaction_type == GhostInteractionType::DoorCreak
                                || behavior.state() == TileState::Open)
                        {
                            Some((entity, pos, None, false))
                        } else {
                            None
                        }
                    }
                    GhostInteractionType::Lock => {
                        // Only target doors that are closed and not already locked
                        if GIS_DEBUG && door_comp.is_some() {
                            doors_total += 1;
                            if locked_comp.is_some() {
                                doors_locked += 1;
                            } else {
                                doors_unlocked += 1;
                            }
                        }
                        if door_comp.is_some()
                            && locked_comp.is_none()
                            && behavior.state() == TileState::Closed
                        {
                            Some((entity, pos, None, false))
                        } else {
                            None
                        }
                    }
                    GhostInteractionType::TripBreaker => {
                        // Only target breakers that are currently On
                        if GIS_DEBUG && behavior.p.is_breaker {
                            if behavior.state() == TileState::On {
                                breaker_on += 1;
                            } else {
                                breaker_off += 1;
                            }
                        }
                        if behavior.p.is_breaker && behavior.state() == TileState::On {
                            Some((entity, pos, None, false))
                        } else {
                            None
                        }
                    }
                    GhostInteractionType::Throw => {
                        // Only items explicitly throwable or movable are eligible
                        if behavior.p.object.throwable || behavior.p.object.movable {
                            if GIS_DEBUG {
                                throwable_flag += 1;
                            }
                            // Find a destination for throwing with collision checking
                            if let Some(destination) = find_throw_destination(
                                entity,
                                pos,
                                q_player,
                                board_topology,
                                board_collision,
                                rng,
                            ) {
                                if GIS_DEBUG {
                                    throwable_with_dest += 1;
                                }
                                Some((entity, pos, Some(destination), false))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    GhostInteractionType::Nudge => {
                        // Only items explicitly nudgeable or movable are eligible
                        if behavior.p.object.nudgeable || behavior.p.object.movable {
                            if GIS_DEBUG {
                                nudgeable_flag += 1;
                            }
                            // Find a small, nearby floor destination to nudge towards.
                            // Only emit if a safe destination is found to avoid collisions/overlaps.
                            if let Some(destination) = find_nudge_destination(
                                entity,
                                pos,
                                board_topology,
                                board_collision,
                                rng,
                            ) {
                                Some((entity, pos, Some(destination), false))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    GhostInteractionType::HauntedMove => {
                        // Only items explicitly haunt_movable or movable are eligible
                        if behavior.p.object.haunt_movable || behavior.p.object.movable {
                            if GIS_DEBUG {
                                haunt_flag += 1;
                            }
                            // Find a destination for haunted movement with collision checking
                            if let Some(destination) = find_movement_destination(
                                entity,
                                pos,
                                board_topology,
                                board_collision,
                                rng,
                            ) {
                                if GIS_DEBUG {
                                    haunt_with_dest += 1;
                                }
                                Some((entity, pos, Some(destination), false))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                }
            },
        )
        .collect();

    if suitable_targets.is_empty() {
        if GIS_DEBUG {
            match interaction_type {
                GhostInteractionType::Toggle => {
                    debug!(
                        "GIS selection -> no target for Toggle: nearby={}, togglables(lights+switches)={}",
                        nearby_count, can_emit_light_count
                    );
                }
                GhostInteractionType::DoorSlam | GhostInteractionType::DoorCreak => {
                    debug!(
                        "GIS selection -> no door target: nearby={}, doors_total={}, open={}, closed={}",
                        nearby_count, doors_total, doors_open, doors_closed
                    );
                }
                GhostInteractionType::Lock => {
                    debug!(
                        "GIS selection -> no lock target: nearby={}, doors_total={}, closed_unlocked={}, locked={}",
                        nearby_count, doors_total, doors_unlocked, doors_locked
                    );
                }
                GhostInteractionType::TripBreaker => {
                    debug!(
                        "GIS selection -> no breaker target: nearby={}, breakers_on={}, breakers_off={}",
                        nearby_count, breaker_on, breaker_off
                    );
                }
                GhostInteractionType::Throw => {
                    debug!(
                        "GIS selection -> no throw target: nearby={}, throwable_flag={}, with_dest={}",
                        nearby_count, throwable_flag, throwable_with_dest
                    );
                }
                GhostInteractionType::Nudge => {
                    debug!(
                        "GIS selection -> no nudge target: nearby={}, nudgeable_flag={}",
                        nearby_count, nudgeable_flag
                    );
                }
                GhostInteractionType::HauntedMove => {
                    debug!(
                        "GIS selection -> no haunted move target: nearby={}, haunt_flag={}, with_dest={}",
                        nearby_count, haunt_flag, haunt_with_dest
                    );
                }
            }
        }
        return None;
    }

    // Separate targets into visible and non-visible to player
    let mut visible_targets = Vec::new();
    let mut hidden_targets = Vec::new();

    for (entity, pos, destination, is_on) in suitable_targets {
        let target_board_pos = pos.to_board_position();

        // Check if the target is visible to ANY player using the visibility data
        let is_visible_to_player = q_visibility.iter().any(|v| {
            if let Some(idx) = target_board_pos.ndidx_checked(board_topology.map_size) {
                v.visibility_field.get(idx).copied().unwrap_or(0.0) > 0.1
            } else {
                false
            }
        });

        if is_visible_to_player {
            visible_targets.push((entity, destination, is_on));
        } else {
            hidden_targets.push((entity, destination, is_on));
        }
    }

    // Prefer visible targets for dramatic effect (70% chance), otherwise use hidden targets
    let use_visible = !visible_targets.is_empty() && rng.random_range(0.0..1.0) < 0.7;

    let chosen_targets = if use_visible && !visible_targets.is_empty() {
        &visible_targets
    } else if !hidden_targets.is_empty() {
        &hidden_targets
    } else {
        &visible_targets // Fallback to visible if hidden is empty
    };

    if chosen_targets.is_empty() {
        return None;
    }

    if interaction_type == GhostInteractionType::Toggle {
        let prefer_douse_on = darkness_preference > 0.0
            && rng.random_bool(darkness_preference.clamp(0.0, 1.0) as f64);
        return pick_weighted_toggle_target(chosen_targets, prefer_douse_on, rng);
    }

    // Select a random target from the chosen category
    let (entity, destination, _) = chosen_targets[rng.random_range(0..chosen_targets.len())];
    Some((entity, destination))
}

/// Finds a suitable destination for throwing an object.
///
/// Prefers locations that are visible to the player for maximum impact.
fn find_throw_destination(
    _entity: Entity,
    object_pos: &Position,
    q_player: &Query<&Position>,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    rng: &mut impl Rng,
) -> Option<Position> {
    // Get player position for dramatic effect preference
    let players: Vec<&Position> = q_player.iter().collect();
    if players.is_empty() {
        return None;
    }
    let player_pos = players[rng.random_range(0..players.len())];

    // Try to find a valid destination near the player for maximum impact
    for _ in 0..10 {
        let offset_x = rng.random_range(-3.0..3.0);
        let offset_y = rng.random_range(-3.0..3.0);

        let candidate_pos = Position {
            x: player_pos.x + offset_x,
            y: player_pos.y + offset_y,
            z: player_pos
                .z
                .floor()
                .clamp(0.0, (board_topology.map_size.2 as f32) - 1.0), // Clamp to valid floor range
            visual_priority: 0.0,
        };

        // Check if destination is valid (walkable floor) AND within map bounds
        let board_pos = candidate_pos.to_board_position();
        if let Some(_collision_data) = board_pos
            .ndidx_checked(board_topology.map_size)
            .and_then(|idx| board_collision.0.get(idx))
            .filter(|c| c.player_free)
        {
            return Some(candidate_pos);
        }
    }

    // If no good position near player found, try closer to object
    for _ in 0..5 {
        let offset_x = rng.random_range(-2.0..2.0);
        let offset_y = rng.random_range(-2.0..2.0);

        let candidate_pos = Position {
            x: object_pos.x + offset_x,
            y: object_pos.y + offset_y,
            z: object_pos
                .z
                .floor()
                .clamp(0.0, (board_topology.map_size.2 as f32) - 1.0), // Clamp to valid floor range
            visual_priority: 0.0,
        };

        let board_pos = candidate_pos.to_board_position();
        if let Some(_collision_data) = board_pos
            .ndidx_checked(board_topology.map_size)
            .and_then(|idx| board_collision.0.get(idx))
            .filter(|c| c.player_free)
        {
            return Some(candidate_pos);
        }
    }

    None
}

/// Finds a suitable destination for haunted object movement.
///
/// Selects a nearby location for slow, eerie sliding movement.
fn find_movement_destination(
    _entity: Entity,
    object_pos: &Position,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    rng: &mut impl Rng,
) -> Option<Position> {
    // Try several nearby positions for subtle movement
    for _ in 0..8 {
        let offset_x = rng.random_range(-2.0..2.0);
        let offset_y = rng.random_range(-2.0..2.0);

        let candidate_pos = Position {
            x: object_pos.x + offset_x,
            y: object_pos.y + offset_y,
            z: object_pos
                .z
                .floor()
                .clamp(0.0, (board_topology.map_size.2 as f32) - 1.0), // Clamp to valid floor range
            visual_priority: object_pos.visual_priority,
        };

        // Check if destination is valid (walkable floor) AND within map bounds
        let board_pos = candidate_pos.to_board_position();
        if let Some(_collision_data) = board_pos
            .ndidx_checked(board_topology.map_size)
            .and_then(|idx| board_collision.0.get(idx))
            .filter(|c| c.player_free)
        {
            return Some(candidate_pos);
        }
    }

    None
}

/// Finds a small nearby floor destination for a nudge.
fn find_nudge_destination(
    _entity: Entity,
    object_pos: &Position,
    board_topology: &BoardTopology,
    board_collision: &BoardCollisionField,
    rng: &mut impl Rng,
) -> Option<Position> {
    // Try a handful of tiny offsets around the object
    for _ in 0..8 {
        let offset_x = rng.random_range(-1.0..1.0);
        let offset_y = rng.random_range(-1.0..1.0);

        let candidate_pos = Position {
            x: object_pos.x + offset_x,
            y: object_pos.y + offset_y,
            z: object_pos
                .z
                .floor()
                .clamp(0.0, (board_topology.map_size.2 as f32) - 1.0), // Clamp to valid floor range
            visual_priority: object_pos.visual_priority,
        };

        let board_pos = candidate_pos.to_board_position();
        if let Some(_collision_data) = board_pos
            .ndidx_checked(board_topology.map_size)
            .and_then(|idx| board_collision.0.get(idx))
            .filter(|c| c.player_free)
        {
            return Some(candidate_pos);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use unbehavior_core::behavior::{BehaviorProperties, SpriteConfig};
    use unghost_core::types::ghost::personality::GhostTypePersonalityExt;
    use uninvestigation_core::ghost::GhostType;

    fn make_behavior(class_name: &str, state: TileState) -> Behavior {
        let mut beh = Behavior::from_config(SpriteConfig::from_class_str(
            Some(class_name),
            "A6x6x10".to_string(),
            0,
            BehaviorProperties::from_map(Default::default()),
        ));
        beh.set_state(state);
        beh
    }

    #[test]
    fn darkness_keeper_toggle_selection_prefers_on_switches_over_off() {
        let mut world = World::new();
        let on_switch = world.spawn_empty().id();
        let off_switch = world.spawn_empty().id();

        let targets = vec![(on_switch, None, true), (off_switch, None, false)];
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        let mut on_picks = 0usize;
        let trials = 400;
        for _ in 0..trials {
            let (chosen, _) =
                pick_weighted_toggle_target(&targets, true, &mut rng).expect("target");
            if chosen == on_switch {
                on_picks += 1;
            }
        }
        // Expected 4 / 5 = 80% ON picks (320 / 400); verify strongly > 65%.
        assert!(
            on_picks > (trials * 65) / 100,
            "expected ON switch preference (~80%), got {on_picks}/{trials}"
        );

        // Integration check via find_interaction_target with DarknessKeeper (BaobhanSith).
        let mut app = App::new();
        app.init_resource::<BoardTopology>();
        app.world_mut().resource_mut::<BoardTopology>().map_size = (16, 16, 2);
        app.insert_resource(BoardCollisionField::default());

        let ghost_pos = Position::new_i64(5, 5, 0);
        let on_ent = app
            .world_mut()
            .spawn((
                Position::new_i64(6, 5, 0),
                make_behavior("Switch", TileState::On),
                InteractableByGhost,
            ))
            .id();
        let off_ent = app
            .world_mut()
            .spawn((
                Position::new_i64(5, 6, 0),
                make_behavior("Switch", TileState::Off),
                InteractableByGhost,
            ))
            .id();

        use bevy::ecs::system::SystemState;
        type TargetQueryState<'w, 's> = SystemState<(
            Query<
                'w,
                's,
                (
                    Entity,
                    &'static Position,
                    &'static Behavior,
                    Option<&'static Door>,
                    Option<&'static Locked>,
                    Option<&'static InteractableByGhost>,
                ),
            >,
            Query<'w, 's, &'static Position>,
            Res<'w, BoardTopology>,
            Res<'w, BoardCollisionField>,
            Query<'w, 's, &'static VisibilityData>,
        )>;
        let mut state: TargetQueryState<'_, '_> = SystemState::new(app.world_mut());
        let (q_inter, q_player, topo, coll, q_vis) = state.get(app.world());

        let dk = GhostType::BaobhanSith.personality();
        let mut on_count = 0usize;
        let mut off_count = 0usize;
        for _ in 0..250 {
            let (chosen, _) = find_interaction_target(
                GhostInteractionType::Toggle,
                &ghost_pos,
                dk.darkness_preference,
                &q_inter,
                &q_player,
                &topo,
                &coll,
                &q_vis,
                &mut rng,
            )
            .expect("toggle target");
            if chosen == on_ent {
                on_count += 1;
            } else if chosen == off_ent {
                off_count += 1;
            }
        }
        assert!(
            on_count > off_count * 2,
            "expected darkness_keeper Toggle to pick ON switches much more often than OFF (on={on_count}, off={off_count})"
        );
    }

    #[test]
    fn threshold_guardian_reopens_closed_favorite_door_behind_players_and_respects_cooldown() {
        let mut world = World::new();
        let near_door = world.spawn_empty().id();
        let far_door = world.spawn_empty().id();
        let breach_pos = Position::new_i64(5, 5, 0);
        let near_door_pos = Position::new_i64(6, 5, 0);
        let far_door_pos = Position::new_i64(9, 5, 0);
        let closed_door = make_behavior("Door", TileState::Closed);
        let open_door = make_behavior("Door", TileState::Open);

        let personality = GhostType::Domovoy.personality();
        assert!(personality.stubborn_threshold_affinity > 0.5);

        let mut habit = GhostThresholdHabit::default();
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);

        // 1. Player standing within 2.2 tiles of the door cancels/prevents reopen timer.
        let close_player = [Position::new_i64(7, 5, 0)];
        let doors = vec![
            (far_door, &far_door_pos, &open_door, false),
            (near_door, &near_door_pos, &closed_door, false),
        ];
        assert_eq!(
            tick_stubborn_threshold_habit(
                &mut habit,
                &breach_pos,
                &personality,
                doors.clone(),
                &close_player,
                1.0,
                &mut rng
            ),
            None
        );
        assert_eq!(habit.favorite_door, Some(near_door));
        assert_eq!(habit.reopen_timer, 0.0);

        // 2. Once players step > 2.2 tiles away, timer arms in [10, 22]s and triggers DoorCreak.
        let far_player = [Position::new_i64(12, 5, 0)];
        let mut triggered = None;
        for _ in 0..30 {
            if let Some(target) = tick_stubborn_threshold_habit(
                &mut habit,
                &breach_pos,
                &personality,
                doors.clone(),
                &far_player,
                1.0,
                &mut rng,
            ) {
                triggered = Some(target);
                break;
            }
        }
        assert_eq!(triggered, Some(near_door));
        assert!(habit.cooldown >= 25.0 && habit.cooldown <= 45.0);

        // 3. During cooldown, even if door stays closed and players stay far, it does not re-trigger.
        for _ in 0..20 {
            assert_eq!(
                tick_stubborn_threshold_habit(
                    &mut habit,
                    &breach_pos,
                    &personality,
                    doors.clone(),
                    &far_player,
                    1.0,
                    &mut rng
                ),
                None
            );
        }
        assert!(habit.cooldown > 0.0);
    }

    #[test]
    fn crowd_activity_scaling_modulates_shy_and_poltergeist_ghosts() {
        let shy = GhostType::Orla.personality();
        let poltergeist = GhostType::Leprechaun.personality();
        let base = 0.01;

        assert!((scale_gis_chance_by_crowd(base, 0, &shy) - base * 1.45).abs() < 1e-6);
        assert!((scale_gis_chance_by_crowd(base, 1, &shy) - base).abs() < 1e-6);
        assert!(
            (scale_gis_chance_by_crowd(base, 2, &shy) - base * shy.crowd_activity_mul).abs() < 1e-6
        );
        assert!(scale_gis_chance_by_crowd(base, 2, &poltergeist) > base);
    }
}
