use std::time::Duration;

use bevy::app::App;
use bevy::math::Vec2;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::state::app::StatesPlugin;
use bevy::time::TimeUpdateStrategy;
use bevy_replicon::prelude::{AppMarkerExt, RepliconPlugins, ToClients};
use ndarray::Array3;
use unbehavior_core::behavior::{
    Behavior, BehaviorProperties, Interactive, SpriteConfig, UnhaunterPropertyValue,
};
use unbehavior_core::state::TileState;
use unboard_core::events::board_topology_rebuild::BoardTopologyToRebuild;
use unboard_core::resources::board_topology::BoardCollisionField;
use unboard_core::types::fielddata::CollisionFieldData;
use unboard_core::resources::roomdb::{RoomStateMap, RoomTopology};
use unfog_core::components::MiasmaSource;
use uninteraction_core::events::RoomStateSyncEvent;
use uninteraction_plugin::plugin::UnhaunterInteractionCorePlugin;
use unmapload_core::components::MapTileComponents;
use unmapload_core::resources::SpriteDB;
use unmission_core::types::SimulationState;
use unreplicon_core::messages::{GhostSoundFieldBroadcast, ReplicatedSoundEvent};
use unreplicon_core::ownership::LocallyOwned;
use unreplicon_core::resources::AuthorityRole;
use unspatial_core::position::Position;

fn build_door_behavior(tileset: &str, tileuid: u32, state: &str) -> Behavior {
    let mut props = HashMap::new();
    props.insert(
        "behavior:is_door".to_string(),
        UnhaunterPropertyValue::BoolValue(true),
    );
    props.insert(
        "sprite:state".to_string(),
        UnhaunterPropertyValue::StringValue(state.to_string()),
    );
    props.insert(
        "sprite:variant".to_string(),
        UnhaunterPropertyValue::StringValue("wood_door".to_string()),
    );
    props.insert(
        "sprite:orientation".to_string(),
        UnhaunterPropertyValue::StringValue("XAxis".to_string()),
    );
    let cfg = SpriteConfig::from_class_str(
        Some("Door"),
        tileset.to_string(),
        tileuid,
        BehaviorProperties::from_map(props),
    );
    Behavior::from_config(cfg)
}

fn build_corridor_collision() -> BoardCollisionField {
    let mut grid = Array3::from_elem(
        (24, 24, 1),
        CollisionFieldData {
            player_free: true,
            ..Default::default()
        },
    );
    // Flanking wall along y=14 with a doorway opening at x=10.
    for x in 0..24 {
        if x != 10 {
            grid[[x, 14, 0]].player_free = false;
        }
    }
    BoardCollisionField(grid)
}

fn step_app(app: &mut App, secs: f32) {
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
        secs,
    )));
    app.update();
}

#[test]
fn miasma_surge_creaks_then_slams_open_door_end_to_end() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, StatesPlugin, RepliconPlugins));
    app.register_marker::<LocallyOwned>();
    app.add_plugins(UnhaunterInteractionCorePlugin);
    app.insert_state(SimulationState::Ready);
    app.insert_resource(AuthorityRole);
    app.init_resource::<RoomTopology>();
    app.init_resource::<RoomStateMap>();
    app.insert_resource(build_corridor_collision());
    app.add_message::<BoardTopologyToRebuild>();
    app.add_message::<ToClients<ReplicatedSoundEvent>>();
    app.add_message::<ToClients<GhostSoundFieldBroadcast>>();

    let open_beh = build_door_behavior("doors", 10, "Open");
    let closed_beh = build_door_behavior("doors", 11, "Closed");
    assert_eq!(open_beh.state(), TileState::Open);
    assert_eq!(closed_beh.state(), TileState::Closed);

    let cvo = open_beh.key_cvo();
    assert_eq!(cvo, closed_beh.key_cvo(), "open/closed pair must share CVO");

    let mut sprite_db = SpriteDB::default();
    sprite_db.map_tile.insert(
        ("doors".to_string(), 10),
        MapTileComponents {
            behavior: open_beh.clone(),
        },
    );
    sprite_db.map_tile.insert(
        ("doors".to_string(), 11),
        MapTileComponents {
            behavior: closed_beh,
        },
    );
    sprite_db.cvo_idx.insert(
        cvo,
        vec![("doors".to_string(), 10), ("doors".to_string(), 11)],
    );
    app.insert_resource(sprite_db);

    let door_pos = Position::new_i64(10, 14, 0);
    let door = app
        .world_mut()
        .spawn((
            open_beh,
            Interactive::new("sounds/door-open.ogg", "sounds/door-close.ogg"),
            door_pos,
        ))
        .id();

    let source = app
        .world_mut()
        .spawn((
            Position::new_i64(10, 10, 0),
            MiasmaSource {
                emission_rate: 200.0,
                repel_strength: 0.5,
                repel_radius: 5.0,
                directional_push: Vec2::new(0.0, 0.5),
                directional_radius: 8.0,
                attract_strength: 0.01,
                attract_min_radius: 15.0,
                agitation: 0.15,
                agitation_radius: 14.0,
            },
        ))
        .id();

    // First update initializes manual Time elapsed baseline cleanly.
    step_app(&mut app, 0.05);

    // Phase A: calm ambient drift leaves the door open and silent.
    step_app(&mut app, 0.30);
    assert_eq!(
        app.world().get::<Behavior>(door).unwrap().state(),
        TileState::Open
    );
    assert!(
        app.world_mut()
            .resource_mut::<Messages<ToClients<ReplicatedSoundEvent>>>()
            .drain()
            .next()
            .is_none(),
        "calm miasma drift must not emit door creak or slam audio"
    );

    // Phase B: moderate miasma buildup crosses the creak band without closing the door.
    app.world_mut()
        .get_mut::<MiasmaSource>(source)
        .unwrap()
        .agitation = 0.50;
    step_app(&mut app, 0.30);
    assert_eq!(
        app.world().get::<Behavior>(door).unwrap().state(),
        TileState::Open
    );
    let creak_sounds: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<ToClients<ReplicatedSoundEvent>>>()
        .drain()
        .collect();
    assert_eq!(creak_sounds.len(), 1, "expected exactly 1 creak sound");
    assert_eq!(
        creak_sounds[0].message.sound_file,
        "sounds/door_creak_slow.ogg"
    );
    assert_eq!(creak_sounds[0].message.position, Some([10.0, 14.0, 0.0]));

    // Phase C: high-agitation surge slams the aligned door shut via InteractiveStuff.
    app.world_mut()
        .get_mut::<MiasmaSource>(source)
        .unwrap()
        .agitation = 0.85;
    step_app(&mut app, 0.30);
    assert_eq!(
        app.world().get::<Behavior>(door).unwrap().state(),
        TileState::Closed,
        "high-agitation miasma surge must slam the open door shut"
    );
    let slam_sounds: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<ToClients<ReplicatedSoundEvent>>>()
        .drain()
        .collect();
    assert_eq!(slam_sounds.len(), 1, "expected exactly 1 slam sound");
    assert_eq!(slam_sounds[0].message.sound_file, "sounds/door-close.ogg");
    assert_eq!(slam_sounds[0].message.position, Some([10.0, 14.0, 0.0]));
    assert_eq!(slam_sounds[0].message.zone, None);

    let sound_fields: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<ToClients<GhostSoundFieldBroadcast>>>()
        .drain()
        .collect();
    assert_eq!(sound_fields.len(), 1);
    assert_eq!(sound_fields[0].message.position, [10.0, 14.0, 0.0]);

    let syncs: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<RoomStateSyncEvent>>()
        .drain()
        .collect();
    assert_eq!(syncs.len(), 1, "slam must emit RoomStateSyncEvent");
}
