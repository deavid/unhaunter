//! This module defines systems related to managing the charge levels of objects
//! that influence ghost behavior.
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use unghost_core::components::logic::ghost_influence::{GhostInfluence, InfluenceType};
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::resources::object_interaction::ObjectInteractionConfig;
use unmission_core::types::SimulationState;
use unreplicon_core::resources::AuthorityRole;
use unspatial_core::position::Position;

use bevy::prelude::*;
use bevy_platform::collections::HashSet;

#[derive(Resource, Default, Debug)]
pub(crate) struct RemovedAttractiveObjects(pub(crate) HashSet<Entity>);

pub(crate) fn reset_removed_attractive_objects(mut removed: ResMut<RemovedAttractiveObjects>) {
    removed.0.clear();
}

/// System to accumulate charge on objects over time.
fn accumulate_charge(
    // Access the object interaction configuration
    config: Res<ObjectInteractionConfig>,
    // Access the time resource
    time: Res<Time>,
    // Query for mutable GhostInfluence components
    mut query: Query<&mut GhostInfluence>,
) {
    // Get the time elapsed since the last frame
    let delta_time = time.delta_secs();

    // Iterate through entities with GhostInfluence
    for mut ghost_influence in &mut query {
        // Increase charge_value by object_charge_rate * delta_time
        ghost_influence.charge_value += config.object_charge_rate * delta_time;

        // Clamp charge_value to a maximum of 1.0
        ghost_influence.charge_value = ghost_influence.charge_value.clamp(0.0, 1.0);
    }
}

/// Component to mark objects within the ghost's discharge range
#[derive(Component)]
struct WithinDischargeRange;

/// System to check ghost proximity to objects
fn check_ghost_proximity(
    // Access the object interaction configuration
    config: Res<ObjectInteractionConfig>,
    // Query for the ghost's position
    mut ghost_query: Query<(&Position, &mut GhostSprite)>,
    // Query for object positions and GhostInfluence
    object_query: Query<(Entity, &Position, &GhostInfluence)>,
    mut removed_attractive_objects: ResMut<RemovedAttractiveObjects>,
    // Access commands to add/remove components
    mut commands: Commands,
    // Access the room database
    room_topology: Res<RoomTopology>,
    // Access the time resource
    time: Res<Time>,
    // Access the difficulty settings
    difficulty: Res<CurrentDifficulty>,
) {
    // Get ghost position and breach position
    let Ok((ghost_position, mut ghost_sprite)) = ghost_query.single_mut() else {
        return;
    };
    let breach_position = ghost_sprite.spawn_point.to_position();

    let delta_time = time.delta_secs();

    // Iterate through objects with GhostInfluence
    for (entity, object_position, ghost_influence) in &object_query {
        // Calculate distance between object and ghost
        let distance_to_ghost = ghost_position.distance_zf(object_position, 3.0);

        // If distance <= object_discharge_radius
        if distance_to_ghost <= config.object_discharge_radius {
            // Add WithinDischargeRange component to the object entity
            commands.entity(entity).insert(WithinDischargeRange);

            // --- Hunt Provocation Logic ---
            if ghost_influence.influence_type == InfluenceType::Repulsive {
                // Calculate distance between object and breach
                let distance_to_breach = breach_position.distance_zf(object_position, 3.0);

                // If distance <= hunt_provocation_radius and charge_value is above threshold:
                if distance_to_breach <= difficulty.0.hunt_provocation_radius()
                    && ghost_influence.charge_value > 0.8
                {
                    ghost_sprite.rage += 0.2 * (delta_time * 60.0);
                }
            }
        } else {
            commands.entity(entity).remove::<WithinDischargeRange>();

            // --- Check for Removed Attractive Objects ---
            if ghost_influence.influence_type == InfluenceType::Attractive {
                // Remove the object from the list of removed objects if it's back inside a room
                if room_topology
                    .room_tiles
                    .get(&object_position.to_board_position())
                    .is_some()
                {
                    removed_attractive_objects.0.remove(&entity);
                } else {
                    // Add the object to the list of removed objects
                    removed_attractive_objects.0.insert(entity);
                }
            }
        }
    }

    // --- Increase Anger for Removed Attractive Objects ---
    for _ in removed_attractive_objects.0.iter() {
        ghost_sprite.rage += difficulty.0.attractive_removal_anger_rate() * delta_time;
    }
}

/// System to discharge objects within the ghost's range based on their influence
/// type.
fn discharge_objects(
    config: Res<ObjectInteractionConfig>,
    time: Res<Time>,
    // Query for mutable GhostInfluence components of objects within discharge range
    mut query: Query<&mut GhostInfluence, With<WithinDischargeRange>>,
) {
    let delta_time = time.delta_secs();
    for mut ghost_influence in &mut query {
        match ghost_influence.influence_type {
            InfluenceType::Attractive => {
                ghost_influence.charge_value -= config.attractive_discharge_multiplier * delta_time;
            }
            InfluenceType::Repulsive => {
                ghost_influence.charge_value -= config.repulsive_discharge_multiplier * delta_time;
            }
        }

        // Clamp charge_value to a minimum of 0.0
        ghost_influence.charge_value = ghost_influence.charge_value.clamp(0.0, 1.0);
    }
}

/// Adds the object charge management systems to the Bevy app.
pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<RemovedAttractiveObjects>()
        .add_systems(
            OnExit(UIContextState::InGame),
            reset_removed_attractive_objects,
        )
        .add_systems(
            OnEnter(SimulationState::TearingDown),
            reset_removed_attractive_objects,
        )
        .add_systems(
            Update,
            (accumulate_charge, check_ghost_proximity, discharge_objects)
                .chain()
                .run_if(resource_exists::<AuthorityRole>)
                .run_if(in_state(SimulationState::Ready)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_removed_attractive_objects_clears_set() {
        let mut app = App::new();
        let e = app.world_mut().spawn_empty().id();
        let mut removed = RemovedAttractiveObjects::default();
        removed.0.insert(e);
        app.insert_resource(removed);
        app.add_systems(Update, reset_removed_attractive_objects);

        app.update();

        assert!(
            app.world()
                .resource::<RemovedAttractiveObjects>()
                .0
                .is_empty()
        );
    }
}
