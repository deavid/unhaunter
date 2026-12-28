use bevy::{prelude::*, time::Stopwatch};
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::kind::GearKind;
use unghost_core::resources::signals::GhostHuntSignals;
use unplayer_core::components::{Hiding, MainPlayer, PlayerSpectating, PlayerSprite};
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

const NO_EVASION_TIMER_SECONDS: f32 = 4.0;
const NO_EVASION_MAX_DISTANCE: f32 = 1.0; // Max distance player can move to still be considered "not evaded"

fn trigger_hunt_warning_no_player_evasion_system(
    time: Res<Time>,
    app_state: Res<State<UIContextState>>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    q_player: Query<
        (&Position, Option<&Hiding>, &PlayerGear),
        (
            With<PlayerSprite>,
            With<MainPlayer>,
            Without<InTruck>,
            Without<PlayerSpectating>,
        ),
    >,
    hunt_signals: Res<GhostHuntSignals>,
    room_topology: Res<RoomTopology>,
    mut warning_timer: Local<Option<Stopwatch>>,
    mut player_pos_at_warning: Local<Option<Position>>,
    q_gear: Query<&GearKind>,
) {
    // 1. System Run Condition Checks
    if *app_state.get() != UIContextState::InGame || q_player.is_empty() {
        if warning_timer.is_some() {
            *warning_timer = None;
            *player_pos_at_warning = None;
        }
        return;
    }

    for (player_current_pos, maybe_hiding, player_gear) in q_player.iter() {
        // Check if player is inside a room (must be inside location for hunt warnings)
        let player_bpos = player_current_pos.to_board_position();
        if room_topology.room_tiles.get(&player_bpos).is_none() {
            // Player is outside the location, reset timer and don't trigger
            if warning_timer.is_some() {
                *warning_timer = None;
                *player_pos_at_warning = None;
            }
            continue;
        }
        // Check if player has RepellentFlask in inventory (hands or general inventory)
        let check_gear = |entity: Entity| -> bool {
            if let Ok(kind) = q_gear.get(entity) {
                *kind == GearKind::RepellentFlask
            } else {
                false
            }
        };

        let has_repellent = player_gear
            .all_gear_entities()
            .into_iter()
            .any(check_gear);

        if has_repellent {
            if warning_timer.is_some() {
                *warning_timer = None;
                *player_pos_at_warning = None;
            }
            continue;
        }

        let is_player_hiding = maybe_hiding.is_some();
        let is_hunt_warning_active_for_any_ghost = hunt_signals.any_warning_active;

        // 3. Conditions for starting/resetting the timer
        if is_hunt_warning_active_for_any_ghost && !is_player_hiding {
            if warning_timer.is_none() {
                *warning_timer = Some(Stopwatch::new());
                *player_pos_at_warning = Some(*player_current_pos);
            }
        } else if warning_timer.is_some() {
            *warning_timer = None;
            *player_pos_at_warning = None;
        }

        // 4. Conditions for triggering the event
        if let Some(ref mut stopwatch) = *warning_timer {
            stopwatch.tick(time.delta());

            if stopwatch.elapsed_secs() > NO_EVASION_TIMER_SECONDS {
                if !is_player_hiding {
                    // Re-check hiding status
                    if let Some(initial_pos) = *player_pos_at_warning {
                        if player_current_pos.distance(&initial_pos) < NO_EVASION_MAX_DISTANCE {
                            // FIXME: Verification needed: Not sure if this trigger actually fires. Don't recall it having fired in testing.
                            if crate::triggers::net::walkie_set_or_propose(
                                unwalkie_core::events::walkie_types::WalkieEvent::HuntWarningNoPlayerEvasion,
                                time.elapsed_secs_f64(),
                                &mut walkie_play,
                                &mut ev_propose,
                            ) {
                                *warning_timer = None;
                                *player_pos_at_warning = None;
                            }
                        } else {
                            // Player moved enough, reset timer
                            *warning_timer = None;
                            *player_pos_at_warning = None;
                        }
                    } else {
                        // Should not happen if timer is Some, but good to reset
                        *warning_timer = None;
                        *player_pos_at_warning = None;
                    }
                } else {
                    // Player started hiding, reset timer
                    *warning_timer = None;
                    *player_pos_at_warning = None;
                }
            }
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(Update, trigger_hunt_warning_no_player_evasion_system);
}
