use bevy::prelude::*;
use bevy::time::Stopwatch;

use unboard_core::resources::roomdb::RoomTopology;
use unboard_core::resources::visibility_data::VisibilityData;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::components::core::Electronic;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::thermometer::Thermometer;
use unghost_core::components::logic::ghost_breach::GhostBreach;
use unghost_core::components::logic::ghost_death::GhostDeathSignal;
use unghost_core::components::logic::ghost_sprite::{GhostBehaviorDynamics, GhostSprite};
use unghost_core::components::presentation::spectral::SpectralClarity;
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::evidence::Evidence;
use unlight_core::resources::light_grid::LightGrid;
use unmission_core::events::LevelReadyEvent;
use unmission_core::types::SimulationState;
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};
use unrender_std::custom_material1::CustomMaterial1;
use unreplicon_core::components::MissionGoalEntity;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unwalkie_core::events::walkie_types::WalkieEvent;
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

/// System that monitors the player's exposure to darkness.
///
/// If the player is in-game, not in the truck, and the environment is very dark (exposure.lux < 0.1),
/// it accumulates time spent in darkness. If the player remains in darkness for more than 10 seconds,
/// a walkie-talkie warning event is triggered. The timer resets if the player leaves the dark or the game state changes.
fn trigger_darkness_level_system(
    time: Res<Time>,
    light_grid: If<Res<LightGrid>>,
    room_topology: Res<RoomTopology>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    sim_state: Option<Res<State<SimulationState>>>,
    mut ev_level_ready: Option<MessageReader<LevelReadyEvent>>,
    qp: Query<
        (&Position, &PlayerSprite),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    mut stopwatch: Local<Stopwatch>,
) {
    if ev_level_ready
        .as_mut()
        .is_some_and(|r| r.read().count() > 0)
    {
        stopwatch.reset();
    }
    if sim_state
        .as_deref()
        .is_some_and(|s| *s != SimulationState::Ready)
    {
        stopwatch.reset();
        return;
    }
    let mut any_in_dark = false;
    for (player_pos, _) in qp.iter() {
        let player_bpos = player_pos.to_board_position();
        let player_room = room_topology.room_tiles.get(&player_bpos);

        if player_room.is_some() && light_grid.exposure.lux < 0.4 {
            any_in_dark = true;
            break;
        }
    }

    if any_in_dark {
        stopwatch.tick(time.delta()); // Changed from *seconds_dark += time.delta_secs();
        if stopwatch.elapsed_secs() > 2.0 {
            crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::DarkRoomNoLightUsed,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            );
        }
    } else {
        stopwatch.reset(); // Changed from *seconds_dark = 0.0;
    }
}

/// Triggers a walkie-talkie event if the player is in the same room as a breach.
fn trigger_breach_showcase(
    time: Res<Time>,
    room_topology: Res<RoomTopology>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    qp: Query<
        (&Position, &PlayerSprite),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    q_breach: Query<&Position, With<GhostBreach>>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
) {
    // Don't fire if any evidence is already confirmed in the journal
    if q_gg.iter().any(|gg| !gg.evidences_found.is_empty()) {
        return;
    }

    for (player_pos, _) in qp.iter() {
        let player_bpos = player_pos.to_board_position();
        let player_room = room_topology.room_tiles.get(&player_bpos);
        for breach_pos in q_breach.iter() {
            let breach_bpos = breach_pos.to_board_position();
            let breach_room = room_topology.room_tiles.get(&breach_bpos);

            if player_room.is_some()
                && breach_room.is_some()
                && player_room == breach_room
                && breach_pos.distance(player_pos) < 3.0
                && crate::triggers::net::walkie_set_or_propose(
                    WalkieEvent::BreachShowcase,
                    time.elapsed_secs_f64(),
                    &mut walkie_play,
                    &mut ev_propose,
                )
            {
                return;
            }
        }
    }
}

/// Triggers a walkie-talkie event if the player is in the same room as a visibly manifested ghost.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn trigger_ghost_showcase(
    time: Res<Time>,
    sim_state: Option<Res<State<SimulationState>>>,
    room_topology: Res<RoomTopology>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    qp: Query<
        (&Position, &PlayerSprite, Option<&VisibilityData>),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    q_ghost: Query<
        (
            &Position,
            Option<&SpectralClarity>,
            Option<&GhostBehaviorDynamics>,
            Option<&Sprite>,
            Option<&MeshMaterial2d<CustomMaterial1>>,
            Option<&Visibility>,
        ),
        (With<GhostSprite>, Without<GhostDeathSignal>),
    >,
    materials1: Option<Res<Assets<CustomMaterial1>>>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
) {
    if sim_state
        .as_deref()
        .is_some_and(|s| *s != SimulationState::Ready)
    {
        return;
    }

    // Don't fire if any evidence is already confirmed in the journal
    if q_gg.iter().any(|gg| !gg.evidences_found.is_empty()) {
        return;
    }

    for (player_pos, _, maybe_vis) in qp.iter() {
        let player_bpos = player_pos.to_board_position();
        let player_room = room_topology.room_tiles.get(&player_bpos);
        for (ghost_pos, maybe_clarity, maybe_dynamics, maybe_sprite, maybe_mat, maybe_visibility) in
            q_ghost.iter()
        {
            let ghost_bpos = ghost_pos.to_board_position();
            let ghost_room = room_topology.room_tiles.get(&ghost_bpos);
            if !(player_room.is_some() && ghost_room.is_some() && player_room == ghost_room) {
                continue;
            }

            // Never spoil an invisible/unseen ghost: check player LOS visibility if available
            if let Some(vis_data) = maybe_vis {
                let tile_vis = ghost_bpos
                    .ndidx_checked(vis_data.visibility_field.dim())
                    .and_then(|idx| vis_data.visibility_field.get(idx).copied())
                    .unwrap_or(0.0);
                if tile_vis <= 0.0 {
                    continue;
                }
            }

            // Check ghost sprite/material visibility & manifestation alpha if present
            if maybe_visibility.is_some_and(|v| matches!(v, Visibility::Hidden)) {
                continue;
            }
            if maybe_sprite.is_some_and(|s| s.color.alpha() <= 0.05) {
                continue;
            }
            if let Some(mat_handle) = maybe_mat
                && let Some(mats) = materials1.as_ref()
                && mats
                    .get(&mat_handle.0)
                    .is_some_and(|mat| mat.data.color.alpha() <= 0.05)
            {
                continue;
            }
            if maybe_clarity.is_some_and(|c| c.alpha <= 0.05) {
                continue;
            }
            if maybe_clarity.is_none()
                && maybe_dynamics.is_some_and(|d| d.visual_alpha_multiplier <= 0.05)
            {
                continue;
            }

            if crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::GhostShowcase,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            ) {
                return;
            }
        }
    }
}

/// Triggers a walkie-talkie event if the player uses gear that requires darkness in a lit room.
fn trigger_room_lights_on_gear_needs_dark(
    time: Res<Time>,
    light_grid: If<Res<LightGrid>>,
    room_topology: Res<RoomTopology>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    qp: Query<
        (&Position, &PlayerSprite, &PlayerGear),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    q_gear: Query<(&Toggleable, &GearKind)>,
) {
    let map_size = light_grid.light_field.dim();
    for (player_pos, _player, player_gear) in qp.iter() {
        let player_bpos = player_pos.to_board_position();
        let player_room = room_topology.room_tiles.get(&player_bpos);

        if player_room.is_none() {
            continue;
        }

        let Some(idx) = player_bpos.ndidx_checked(map_size) else {
            continue;
        };
        let Some(light_cell) = light_grid.light_field.get(idx) else {
            continue;
        };
        if light_cell.lux <= 0.5 {
            continue;
        }

        // Check active hand and belt-clipped items (exclude zipped-away backpack items)
        for gear_entity in player_gear
            .belt
            .iter()
            .copied()
            .flatten()
            .chain(player_gear.overflow_entity())
        {
            if let Ok((toggleable, kind)) = q_gear.get(gear_entity) {
                let needs_darkness = matches!(
                    kind,
                    GearKind::SpiritBox
                        | GearKind::UVTorch
                        | GearKind::RedTorch
                        | GearKind::Videocam
                );
                if needs_darkness
                    && toggleable.is_on
                    && crate::triggers::net::walkie_set_or_propose(
                        WalkieEvent::RoomLightsOnGearNeedsDark,
                        time.elapsed_secs_f64(),
                        &mut walkie_play,
                        &mut ev_propose,
                    )
                {
                    return;
                }
            }
        }
    }
}

#[derive(Resource, Default)]
struct ThermometerNonFreezingState {
    stopwatch: Stopwatch,
    trigger_count: u32,
}

fn reset_thermometer_non_freezing_state_on_exit(mut state: ResMut<ThermometerNonFreezingState>) {
    state.stopwatch.reset();
    state.trigger_count = 0;
}

/// Triggers a walkie-talkie event if the player lingers with the thermometer in cold (1-10°C, not freezing) for a set duration.
#[allow(clippy::too_many_arguments)]
fn trigger_thermometer_non_freezing_fixation(
    time: Res<Time>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    sim_state: Option<Res<State<SimulationState>>>,
    difficulty: Option<Res<CurrentDifficulty>>,
    mut ev_level_ready: Option<MessageReader<LevelReadyEvent>>,
    mut state: ResMut<ThermometerNonFreezingState>,
    q_gg: Query<&GhostGuess, With<MissionGoalEntity>>,
    qp: Query<
        (&PlayerGear, &PlayerSprite),
        (
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    q_thermometer: Query<(&Thermometer, &Toggleable, Option<&Electronic>)>,
) {
    // Only allow 2 triggers per mission
    const MAX_TRIGGERS: u32 = 2;
    const REQUIRED_DURATION: f32 = 15.0;
    if ev_level_ready
        .as_mut()
        .is_some_and(|r| r.read().count() > 0)
    {
        state.stopwatch.reset();
        state.trigger_count = 0;
    }
    if sim_state
        .as_deref()
        .is_some_and(|s| *s != SimulationState::Ready)
        || difficulty
            .as_deref()
            .is_some_and(|d| !d.0.is_tutorial_difficulty())
    {
        state.stopwatch.reset();
        state.trigger_count = 0;
        return;
    }
    if state.trigger_count >= MAX_TRIGGERS
        || q_gg
            .iter()
            .any(|gg| gg.evidences_found.contains(&Evidence::FreezingTemp))
    {
        state.stopwatch.reset();
        return;
    }
    let mut any_player_fixing_on_cold = false;
    for (player_gear, _) in qp.iter() {
        // Check active hand and belt-clipped thermometer (belt + overflow, excluding zipped backpack)
        for gear_entity in player_gear
            .belt
            .iter()
            .copied()
            .flatten()
            .chain(player_gear.overflow_entity())
        {
            if let Ok((thermo, toggleable, electronic)) = q_thermometer.get(gear_entity) {
                if electronic.is_some_and(|e| e.glitch_timer > 0.0) {
                    continue;
                }
                let temp_c = uncommon_app_core::utils::temperature::kelvin_to_celsius(thermo.temp);
                if toggleable.is_on && (1.0..=10.0).contains(&temp_c) {
                    any_player_fixing_on_cold = true;
                    break;
                }
            }
        }
        if any_player_fixing_on_cold {
            break;
        }
    }

    if any_player_fixing_on_cold {
        state.stopwatch.tick(time.delta());
        if state.stopwatch.elapsed_secs() > REQUIRED_DURATION {
            // FIXME: Verification needed: Not sure if this trigger actually fires. Don't recall it having fired in testing.
            if crate::triggers::net::walkie_set_or_propose(
                WalkieEvent::ThermometerNonFreezingFixation,
                time.elapsed_secs_f64(),
                &mut walkie_play,
                &mut ev_propose,
            ) {
                state.trigger_count += 1;
                state.stopwatch.reset();
            }
        }
    } else {
        state.stopwatch.reset();
    }
}

/// Registers the environmental awareness systems to the Bevy app.
pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<ThermometerNonFreezingState>();
    app.add_systems(
        OnExit(UIContextState::InGame),
        reset_thermometer_non_freezing_state_on_exit,
    );
    app.add_systems(
        Update,
        (
            trigger_darkness_level_system.run_if(in_state(UIContextState::InGame)),
            trigger_breach_showcase.run_if(in_state(UIContextState::InGame)),
            trigger_ghost_showcase.run_if(in_state(UIContextState::InGame)),
            trigger_room_lights_on_gear_needs_dark.run_if(in_state(UIContextState::InGame)),
            trigger_thermometer_non_freezing_fixation.run_if(in_state(UIContextState::InGame)),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    use ungear_core::components::playergear::ActiveHandSlot;
    use unspatial_core::boardposition::BoardPosition;

    fn setup_env_test_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(6)));
        app.init_state::<UIContextState>();
        app.insert_resource(NextState::Pending(UIContextState::InGame));
        app.insert_resource(WalkiePlay::default());
        app.add_message::<ProposeWalkieEvent>();

        let mut room_topology = RoomTopology::default();
        room_topology.room_tiles.insert(
            BoardPosition::from_ndidx((0, 0, 0)),
            "LivingRoom".to_string(),
        );
        room_topology.room_tiles.insert(
            BoardPosition::from_ndidx((50, 50, 0)),
            "OutOfBoundsRoom".to_string(),
        );
        app.insert_resource(room_topology);

        let mut light_grid = LightGrid::default();
        light_grid.light_field[(0, 0, 0)].lux = 1.2;
        app.insert_resource(light_grid);

        app_setup(&mut app);
        app.update();
        app
    }

    #[test]
    fn room_lights_on_gear_needs_dark_handles_oob_ignores_flashlight_and_fires_for_dark_gear() {
        let mut app = setup_env_test_app();

        // Out-of-bounds position must not panic
        let flashlight = app
            .world_mut()
            .spawn((Toggleable { is_on: true }, GearKind::Flashlight))
            .id();
        let mut oob_gear = PlayerGear::default();
        oob_gear.belt[0] = Some(flashlight);
        oob_gear.active_slot = Some(ActiveHandSlot::Belt(0));
        oob_gear.sync_legacy_mirrors();
        let oob_player = app
            .world_mut()
            .spawn((
                Position::new_i64(50, 50, 0),
                MainPlayer,
                PlayerSprite::default(),
                oob_gear,
            ))
            .id();
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Move player into lit room (0, 0, 0) with Flashlight ON -> still must NOT trigger
        app.world_mut()
            .entity_mut(oob_player)
            .insert(Position::new_i64(0, 0, 0));
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Replace belt item with each darkness-requiring gear kind (belt-clipped ON, even if another slot is active)
        for kind in [
            GearKind::UVTorch,
            GearKind::SpiritBox,
            GearKind::RedTorch,
            GearKind::Videocam,
        ] {
            let gear_ent = app
                .world_mut()
                .spawn((Toggleable { is_on: true }, kind))
                .id();
            let mut gear = PlayerGear::default();
            gear.belt[1] = Some(gear_ent); // belt-clipped while slot 0 is active
            gear.active_slot = Some(ActiveHandSlot::Belt(0));
            gear.sync_legacy_mirrors();
            app.world_mut().entity_mut(oob_player).insert(gear);
            // Reset WalkiePlay cooldown so each variant can fire locally
            *app.world_mut().resource_mut::<WalkiePlay>() = WalkiePlay::default();
            app.update();
            let proposals = app
                .world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .count();
            assert_eq!(
                proposals, 0,
                "Local event RoomLightsOnGearNeedsDark must not emit ProposeWalkieEvent for {:?}",
                kind
            );
            assert_eq!(
                app.world().resource::<WalkiePlay>().event,
                Some(WalkieEvent::RoomLightsOnGearNeedsDark),
                "expected RoomLightsOnGearNeedsDark for belt-clipped active {:?}",
                kind
            );
        }
    }

    #[test]
    fn ghost_showcase_never_spoils_invisible_ghost_or_fires_for_spectator() {
        let mut app = setup_env_test_app();
        let vis_field = app
            .world()
            .resource::<LightGrid>()
            .light_field
            .mapv(|_| 0.0_f32);
        let mut vis = VisibilityData {
            visibility_field: vis_field,
        };
        let player = app
            .world_mut()
            .spawn((
                Position::new_i64(0, 0, 0),
                MainPlayer,
                PlayerSprite::default(),
                vis.clone(),
            ))
            .id();
        let ghost = app
            .world_mut()
            .spawn((
                Position::new_i64(0, 0, 0),
                GhostSprite::default(),
                SpectralClarity {
                    alpha: 0.0,
                    ..Default::default()
                },
            ))
            .id();

        // Tile vis == 0.0 and clarity.alpha == 0.0 -> must NOT trigger
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Tile becomes visible, but ghost SpectralClarity alpha is still 0.0 -> still must NOT trigger
        vis.visibility_field[(0, 0, 0)] = 1.0;
        app.world_mut().entity_mut(player).insert(vis);
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Ghost manifests while player is spectating -> still must NOT trigger
        app.world_mut().entity_mut(ghost).insert(SpectralClarity {
            alpha: 0.8,
            ..Default::default()
        });
        app.world_mut().entity_mut(player).insert(PlayerSpectating);
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<ProposeWalkieEvent>>()
                .drain()
                .next()
                .is_none()
        );
        assert_eq!(app.world().resource::<WalkiePlay>().event, None);

        // Living MainPlayer in LOS with manifested ghost -> triggers GhostShowcase locally
        app.world_mut()
            .entity_mut(player)
            .remove::<PlayerSpectating>();
        app.update();
        let proposals = app
            .world_mut()
            .resource_mut::<Messages<ProposeWalkieEvent>>()
            .drain()
            .count();
        assert_eq!(proposals, 0);
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::GhostShowcase)
        );
    }
}
