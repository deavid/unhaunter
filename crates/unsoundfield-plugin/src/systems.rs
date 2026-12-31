use crate::metrics;
use bevy::prelude::*;
use rand::prelude::*;
use std::mem::swap;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::random_seed;
use unmetrics_core::metrics::SendMetric;
use unmission_core::events::MapGeometryInitializedEvent;
use unsoundfield_core::resources::SoundGrid;
use unspatial_core::position::Position;

pub fn reset_sound_grid(mut commands: Commands) {
    commands.remove_resource::<SoundGrid>();
}

/// Diffuses the sound field across the board by propagating vectors from their
/// current positions to adjacent tiles within the room topology.
/// Ghost-specific pulse generation is handled by `unghost-plugin`.
pub fn sound_field_propagate(
    mut sound_grid: If<ResMut<SoundGrid>>,
    room_topology: Res<RoomTopology>,
) {
    let measure = metrics::SOUND_UPDATE.time_measure();
    let mut rng = random_seed::rng();
    const MAX_PROPAGATE_STEPS: usize = 64;
    let map_pos = sound_grid.sound_field.keys().cloned().collect::<Vec<_>>();
    for mpos in map_pos.into_iter() {
        let Some(s_v) = sound_grid.sound_field.get_mut(&mpos) else {
            continue;
        };
        let mut data: Vec<Vec2> = vec![];
        swap(s_v, &mut data);
        if data.is_empty() {
            sound_grid.sound_field.remove(&mpos);
            continue;
        }
        let v: Vec2 = data.into_iter().sum();
        if !v.is_finite() {
            sound_grid.sound_field.remove(&mpos);
            continue;
        }
        let len = v.length();
        if len <= 0.00002 {
            sound_grid.sound_field.remove(&mpos);
            continue;
        }
        let jitter = 0.05 * len;
        let sz = ((len * 2.0).ceil() as usize).clamp(1, MAX_PROPAGATE_STEPS);
        for _ in 0..sz {
            let mut v = v;
            v.x += rng.random_range(-jitter..jitter) + rng.random_range(-jitter..jitter);
            v.y += rng.random_range(-jitter..jitter) + rng.random_range(-jitter..jitter);
            v /= 1.05 * sz as f32;
            let dir = v.normalize_or_zero();
            if dir == Vec2::ZERO {
                continue;
            }
            let mut v1 = dir * 1.1;
            v1 *= rng.random_range(0.1..1.0);
            v1.x += rng.random_range(-0.3..0.3) + rng.random_range(-0.3..0.3);
            v1.y += rng.random_range(-0.3..0.3) + rng.random_range(-0.3..0.3);
            let n_p = Position {
                x: mpos.x as f32 + v1.x,
                y: mpos.y as f32 + v1.y,
                z: mpos.z as f32,
                visual_priority: 0.0,
            };
            let bn_p = n_p.to_board_position();
            if room_topology.room_tiles.get(&bn_p).is_some() && v.length() > 0.00002 {
                sound_grid.sound_field.entry(bn_p).or_default().push(v);
            }
        }
        if sound_grid.sound_field.get(&mpos).is_some_and(Vec::is_empty) {
            sound_grid.sound_field.remove(&mpos);
        }
    }

    measure.end_ms();
}

pub fn init_sound_grid(mut commands: Commands, mut ev: MessageReader<MapGeometryInitializedEvent>) {
    for _ in ev.read() {
        commands.insert_resource(SoundGrid::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unspatial_core::boardposition::BoardPosition;

    #[test]
    fn sound_field_propagate_prunes_empty_and_non_finite_keys() {
        let mut app = App::new();
        let mut grid = SoundGrid::default();
        let empty_pos = BoardPosition { x: 1, y: 1, z: 0 };
        let nan_pos = BoardPosition { x: 2, y: 2, z: 0 };
        let zero_pos = BoardPosition { x: 3, y: 3, z: 0 };
        grid.sound_field.insert(empty_pos.clone(), vec![]);
        grid.sound_field
            .insert(nan_pos.clone(), vec![Vec2::new(f32::NAN, 1.0)]);
        grid.sound_field.insert(zero_pos, vec![Vec2::ZERO]);

        app.insert_resource(grid);
        app.insert_resource(RoomTopology::default());
        app.add_systems(Update, sound_field_propagate);
        app.update();

        let grid = app.world().resource::<SoundGrid>();
        assert!(!grid.sound_field.contains_key(&empty_pos));
        assert!(!grid.sound_field.contains_key(&nan_pos));
        assert!(
            grid.sound_field
                .values()
                .flat_map(|v| v.iter())
                .all(|vec| vec.is_finite())
        );
    }

    #[test]
    fn sound_field_decays_to_zero_and_prunes_empty_keys() {
        let mut app = App::new();
        let mut grid = SoundGrid::default();
        let mut room_topology = RoomTopology::default();
        let origin = BoardPosition { x: 5, y: 5, z: 0 };
        for x in 2..=8 {
            for y in 2..=8 {
                room_topology
                    .room_tiles
                    .insert(BoardPosition { x, y, z: 0 }, Default::default());
            }
        }
        grid.sound_field.insert(origin, vec![Vec2::new(0.2, 0.0)]);

        app.insert_resource(grid);
        app.insert_resource(room_topology);
        app.add_systems(Update, sound_field_propagate);

        // Run enough ticks for 0.2 * (1 / 1.05)^N to fall below 0.00002 (even with +jitter).
        for _ in 0..300 {
            app.update();
            if app.world().resource::<SoundGrid>().sound_field.is_empty() {
                break;
            }
        }

        let grid = app.world().resource::<SoundGrid>();
        assert!(
            grid.sound_field.is_empty(),
            "sound field should decay to empty, got {} active tiles",
            grid.sound_field.len()
        );
    }
}
