use bevy::prelude::*;
use unbehavior_core::behavior::Behavior;
use unspatial_core::orientation::Orientation;
use unspatial_core::position::Position;

use crate::resources::board_topology::{BoardCollisionField, BoardTopology};
use crate::types::fielddata::CollisionFieldData;

/// Rebuilds the collision data for the board based on the current state of the board and behaviors.
///
/// # Arguments
///
/// * `bf` - A reference to the `BoardTopology` resource.
/// * `bcf` - A mutable reference to the `BoardCollisionField` resource.
/// * `qt` - A query for entities with `Position` and `Behavior` components.
pub fn rebuild_collision_data(
    bf: &BoardTopology,
    bcf: &mut BoardCollisionField,
    qt: &Query<(Entity, &Position, &Behavior)>,
) {
    if bf.map_size.0 == 0 || bf.map_size.1 == 0 || bf.map_size.2 == 0 {
        return;
    }
    if bcf.0.dim() != bf.map_size {
        bcf.0 = ndarray::Array3::default(bf.map_size);
    } else {
        bcf.0.fill(CollisionFieldData::default());
    }

    for (_entity, pos, behavior) in qt.iter().filter(|(_e, _p, b)| b.p.movement.walkable) {
        let bpos = pos.to_board_position();
        let Some(idx) = bpos.ndidx_checked(bf.map_size) else {
            continue;
        };
        let colfd = CollisionFieldData {
            player_free: true,
            ghost_free: true,
            see_through: true,
            wall_orientation: Orientation::None,
            is_dynamic: false,
            stair_offset: behavior.p.movement.stair_offset,
        };
        bcf.0[idx] = colfd;
    }
    for (_entity, pos, behavior) in qt
        .iter()
        .filter(|(_e, _p, b)| b.p.movement.player_collision)
    {
        let bpos = pos.to_board_position();
        let Some(idx) = bpos.ndidx_checked(bf.map_size) else {
            continue;
        };

        bcf.0[idx].player_free = false;
        bcf.0[idx].ghost_free &= !behavior.p.movement.ghost_collision;
        bcf.0[idx].see_through &= behavior.p.light.see_through;
        bcf.0[idx].is_dynamic |= behavior.p.movement.is_dynamic;

        if behavior.orientation() != Orientation::None {
            bcf.0[idx].wall_orientation = behavior.orientation();
        }
        if behavior.p.movement.stair_offset != 0 {
            bcf.0[idx].stair_offset = behavior.p.movement.stair_offset;
        }
    }
    for (_entity, pos, behavior) in qt
        .iter()
        .filter(|(_e, _p, b)| b.p.movement.stair_offset != 0)
    {
        let bpos = pos.to_board_position();
        if let Some(idx) = bpos.ndidx_checked(bf.map_size) {
            bcf.0[idx].stair_offset = behavior.p.movement.stair_offset;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn rebuild_collision_data_handles_zero_mismatched_and_oob() {
        let mut world = World::new();
        let mut walkable =
            Behavior::from_config(unbehavior_core::behavior::SpriteConfig::from_class_str(
                None,
                String::new(),
                0,
                Default::default(),
            ));
        walkable.p.movement.walkable = true;
        // Out-of-bounds entity should be skipped cleanly.
        world.spawn((
            Position {
                x: 99.0,
                y: 99.0,
                z: 99.0,
                visual_priority: 0.0,
            },
            walkable.clone(),
        ));
        // In-bounds walkable entity should populate the resized array.
        world.spawn((
            Position {
                x: 1.0,
                y: 2.0,
                z: 0.0,
                visual_priority: 0.0,
            },
            walkable,
        ));

        fn make_topology(map_size: (usize, usize, usize)) -> BoardTopology {
            BoardTopology {
                map_size,
                origin: (0, 0, 0),
                ambient_temp: 293.15,
                floor_z_map: Default::default(),
                z_floor_map: Default::default(),
                floor_mapping: crate::types::floor::FloorLevelMapping {
                    floor_to_z: Default::default(),
                    z_to_floor: Default::default(),
                    floor_display_names: Default::default(),
                    ghost_attracting_objects: Default::default(),
                    ghost_repelling_objects: Default::default(),
                },
                map_path: String::new(),
                level_ready_time: 0.0,
                mission_reward_base: 0,
                required_deposit: 0,
            }
        }

        // Zero-size board should return without panicking.
        let zero_bf = make_topology((0, 0, 0));
        let mut bcf = BoardCollisionField::default();
        world
            .run_system_once(move |q: Query<(Entity, &Position, &Behavior)>| {
                rebuild_collision_data(&zero_bf, &mut bcf, &q);
            })
            .expect("zero-size rebuild should succeed");

        // Mismatched bcf dims should resize to bf.map_size without panicking.
        let bf = make_topology((4, 4, 2));
        let mut bcf = BoardCollisionField(ndarray::Array3::default((1, 1, 1)));
        let resized = world
            .run_system_once(move |q: Query<(Entity, &Position, &Behavior)>| {
                rebuild_collision_data(&bf, &mut bcf, &q);
                (bcf.0.dim(), bcf.0[(1, 2, 0)].player_free)
            })
            .expect("mismatched rebuild should succeed");
        assert_eq!(resized, ((4, 4, 2), true));
    }
}
