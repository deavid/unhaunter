pub(crate) mod footsteps;
pub(crate) mod net_state;
pub(crate) mod spawn;

use bevy::prelude::*;
use unbehavior_core::behavior::Behavior;
use unbehavior_core::behavior::Interactive;
use unbehavior_core::components::{RoomStateDelta, TmxEntityId};
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::resources::backpack::BackpackUiState;
use uninput_core::components::PlayerInput;
use uninput_core::resources::MouseVisibility;
use uninteraction_core::events::InteractionExecutionType;
use uninteraction_core::events::InteractionRequestMessage;
use unlocomotion_core::animation::{AnimationTimer, CharacterAnimation};
use unlocomotion_core::components::PlayerLocomotionState;
use unnavigation_core::collision_handler::CollisionHandler;
use unnpc_core::events::NpcHelpEvent;
use unplayer_core::components::{Hiding, MainPlayer, PlayerSpectating, PlayerSprite};
use unspatial_core::direction::Direction;
use unspatial_core::perspective;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unvitals_core::components::{PlayerVitals, Stamina};

const PLAYER_SPEED: f32 = 0.06;
const RUN_ADD_MULTIPLIER: f32 = 1.3;
const DIR_MIN: f32 = 5.0;
const DIR_MAX: f32 = 40.0;
const DIR_STEPS: f32 = 15.0;
const DIR_MAG2: f32 = DIR_MAX / DIR_STEPS;
const DIR_MAG3: f32 = DIR_MAG2 * 40.0;
const DIR_RED: f32 = 1.001;

/// Selects which interactive entity to trigger for a player interact intent.
///
/// When `requested_target` is `Some(target)`, that exact entity is selected if it exists
/// in `candidates` and is within `max_dist` (falling back safely to `None` if despawned or
/// out of range so we never accidentally toggle a nearby neighbor). When `None` (bare `[E]`
/// keyboard interact), selects the closest candidate within `max_dist`.
pub(crate) fn select_interaction_target(
    player_pos: &Position,
    requested_target: Option<Entity>,
    candidates: &[(Entity, Position)],
    max_dist: f32,
) -> Option<Entity> {
    if let Some(target) = requested_target {
        return candidates
            .iter()
            .find(|(e, _)| *e == target)
            .filter(|(_, item_pos)| player_pos.distance_zf(item_pos, 6.0) < max_dist)
            .map(|(e, _)| *e);
    }

    let mut best_dist = max_dist;
    let mut selected_entity = None;
    for (entity, item_pos) in candidates {
        let dist = player_pos.distance_zf(item_pos, 6.0);
        if dist < best_dist {
            best_dist = dist + 0.00001;
            selected_entity = Some(*entity);
        }
    }
    selected_entity
}

pub(crate) fn dispatch_interact_intent(
    mut commands: Commands,
    mut players: Query<
        (
            Entity,
            &Position,
            &mut PlayerInput,
            Option<&Hiding>,
            Option<&InTruck>,
            Option<&PlayerSpectating>,
        ),
        With<MainPlayer>,
    >,
    interactables: Query<
        (
            Entity,
            &Position,
            Option<&Interactive>,
            &Behavior,
            Option<&RoomStateDelta>,
            Option<&TmxEntityId>,
        ),
        Without<PlayerSprite>,
    >,
    mut ev_interaction_req: MessageWriter<InteractionRequestMessage>,
    mut ev_npc: Option<MessageWriter<NpcHelpEvent>>,
) {
    for (player_entity, pos, mut player_input, hiding, in_truck, spectating) in players.iter_mut() {
        if in_truck.is_some() || hiding.is_some() || spectating.is_some() {
            continue;
        }
        if player_input.interact {
            player_input.interact = false;
            let requested_target = player_input.interact_target.take();
            const MAX_INTERACT_DIST: f32 = 1.5; // Slightly larger than INTERACTION_DISTANCE in waypoints (1.4) to avoid float precision drops
            let candidates: Vec<(Entity, Position)> = interactables
                .iter()
                .filter_map(|(entity, item_pos, interactive, behavior, _, _)| {
                    let interactive = interactive?;
                    let cp_delta = interactive.control_point_delta(behavior);
                    let cp_pos = Position {
                        x: item_pos.x + cp_delta.x,
                        y: item_pos.y + cp_delta.y,
                        z: item_pos.z + cp_delta.z,
                        visual_priority: item_pos.visual_priority,
                    };
                    Some((entity, cp_pos))
                })
                .collect();
            let selected_entity =
                select_interaction_target(pos, requested_target, &candidates, MAX_INTERACT_DIST);
            if let Some(entity) = selected_entity
                && let Ok((entity, item_pos, _interactive, behavior, _, tmx_id)) =
                    interactables.get(entity)
            {
                if behavior.is_npc()
                    && let Some(ev) = ev_npc.as_mut()
                {
                    ev.write(NpcHelpEvent::new(entity));
                }
                if behavior.is_van_entry() {
                    commands.entity(player_entity).insert(InTruck);
                } else {
                    let bpos = item_pos.to_board_position();
                    let bpos_arr = [bpos.x as i32, bpos.y as i32, bpos.z as i32];
                    ev_interaction_req.write(InteractionRequestMessage {
                        position: bpos_arr,
                        ietype: InteractionExecutionType::ChangeState,
                        force_tuid: None,
                        target_tmx_id: tmx_id.map(|id| (id.layer_idx, id.x, id.y)),
                    });
                }
            }
        }
    }
}

pub(crate) fn apply_movement_intent(
    time: Res<Time>,
    authority: Option<Res<unreplicon_core::resources::AuthorityRole>>,
    mut players: Query<(
        &mut Position,
        &mut Direction,
        &mut PlayerSprite,
        &mut PlayerLocomotionState,
        &PlayerGear,
        &PlayerInput,
        Option<&Hiding>,
        Option<&InTruck>,
        &mut Stamina,
        &PlayerVitals,
        Option<&MainPlayer>,
        Has<PlayerSpectating>,
    )>,
    colhand: CollisionHandler,
    interactables: Query<
        (
            Entity,
            &Position,
            &Interactive,
            &Behavior,
            Option<&RoomStateDelta>,
        ),
        Without<PlayerSprite>,
    >,
    difficulty: Res<CurrentDifficulty>,
    mut avg_running: Local<f32>,
    mut last_error_log: Local<f32>,
    mouse_visibility: Option<Res<MouseVisibility>>,
    backpack_ui: Option<Res<BackpackUiState>>,
) {
    let backpack_open = backpack_ui.as_ref().is_some_and(|b| b.is_open);
    let is_authority = authority.is_some();
    let dt = time.delta_secs() * 60.0;
    let now = time.elapsed_secs();
    let mut can_log = false;
    if now - *last_error_log > 1.0 {
        can_log = true;
        *last_error_log = now;
    }

    for (
        mut pos,
        mut dir,
        _player_sprite,
        mut player_loco,
        player_gear,
        player_input,
        hiding,
        in_truck,
        mut stamina,
        player_vitals,
        main_player,
        is_spectating,
    ) in players.iter_mut()
    {
        let is_main_player = main_player.is_some();
        if !is_authority && !is_main_player {
            continue;
        }

        if in_truck.is_some() {
            continue;
        }

        if !dir.is_finite() {
            if can_log {
                error!("Player direction is not finite: {dir:?}");
                can_log = false;
            }
            *dir = Direction::zero();
        }
        if !pos.is_finite() {
            if can_log {
                error!("Player position is not finite: {pos:?}");
                can_log = false;
            }
            if let Some((_, int_pos, _, _, _)) = interactables.iter().next() {
                *pos = *int_pos;
            }
        }

        let mut col_delta;
        if hiding.is_none() && !is_spectating {
            col_delta = colhand.delta(&pos);
            if col_delta.is_finite() {
                pos.x -= col_delta.x;
                pos.y -= col_delta.y;
            } else {
                if can_log {
                    error!("Player collision delta is not finite: {col_delta:?}");
                    can_log = false;
                }
                col_delta = Vec3::ZERO;
            }
        } else {
            col_delta = Vec3::ZERO;
        }

        let input_vec = player_input.movement;
        let mut d = Direction {
            dx: input_vec.x,
            dy: input_vec.y,
            dz: 0.0,
        };

        d = d.normalized();
        let col_delta_n = (col_delta * 100.0).clamp_length_max(1.0);
        let col_dotp = (d.dx * col_delta_n.x + d.dy * col_delta_n.y).clamp(0.0, 1.0);
        d.dx -= col_delta_n.x * col_dotp;
        d.dy -= col_delta_n.y * col_dotp;

        player_loco.velocity = Vec2::new(d.dx, d.dy);

        if is_spectating {
            let spectate_speed = PLAYER_SPEED * difficulty.0.player_speed() * 2.0;
            pos.x += d.dx * spectate_speed * dt;
            pos.y += d.dy * spectate_speed * dt;

            col_delta = colhand.spectator_delta(&pos);
            if col_delta.is_finite() {
                pos.x -= col_delta.x;
                pos.y -= col_delta.y;
            }

            if d.distance() > 0.001 {
                dir.dx = d.dx;
                dir.dy = d.dy;
                dir.dz = 0.0;
            }

            continue;
        }

        let mut speed_penalty = if player_gear.held_item.is_some() {
            0.5
        } else {
            1.0
        };
        if backpack_open && is_main_player {
            speed_penalty *= 0.35;
        }

        let wants_to_run = player_input.run && !(backpack_open && is_main_player);

        // Use smoothed asphyxia values (already cbrt'd and cascaded through 2s→5s→60s)
        let miasma_factor = (player_vitals.asphyxia_acute / 100.0)
            .max(0.0)
            .clamp(0.0, 0.7);

        // Blend acute and chronic asphyxia 50:50 for effective oxygen/vitality level
        // (these are already smoothed through the 2-second immediate tier)
        let effective_asphyxia =
            (player_vitals.asphyxia_acute + player_vitals.asphyxia_chronic) / 2.0;

        // Apply speed multiplier based on blended asphyxia
        // Already cbrt'd, so just apply the divisor 10 formula
        let mut asphyxia_speed_mult = 1.0 / (1.0 + effective_asphyxia / 10.0);

        stamina.depletion_rate = miasma_factor;
        let is_running = stamina.update(dt, wants_to_run).cbrt();

        // Running bonus: reduce miasma penalty by 50% when running to allow escape velocity
        if is_running > 0.3 {
            asphyxia_speed_mult = asphyxia_speed_mult.lerp(1.0, 0.5);
        }

        let run_multiplier = 1.0 + RUN_ADD_MULTIPLIER * is_running;

        player_loco.movement.dx += DIR_MAG2 * d.dx;
        player_loco.movement.dy += DIR_MAG2 * d.dy;
        let dir_dist = (player_loco.movement.dx.powi(2) + player_loco.movement.dy.powi(2)).sqrt();
        if dir_dist > DIR_MAX {
            player_loco.movement.dx *= DIR_MAX / dir_dist;
            player_loco.movement.dy *= DIR_MAX / dir_dist;
        } else if dir_dist > DIR_MIN {
            player_loco.movement.dx /= DIR_RED;
            player_loco.movement.dy /= DIR_RED;
        }

        if hiding.is_some() {
            continue;
        }

        let pdx = PLAYER_SPEED
            * d.dx
            * dt
            * speed_penalty
            * difficulty.0.player_speed()
            * run_multiplier
            * asphyxia_speed_mult;
        let pdy = PLAYER_SPEED
            * d.dy
            * dt
            * speed_penalty
            * difficulty.0.player_speed()
            * run_multiplier
            * asphyxia_speed_mult;

        *avg_running = (*avg_running + is_running * dt) / (1.0 + dt);

        player_loco.movement.dx += DIR_MAG3 * d.dx * (*avg_running + 0.5);
        player_loco.movement.dy += DIR_MAG3 * d.dy * (*avg_running + 0.5);

        if is_main_player {
            pos.x += pdx;
            pos.y += pdy;
        }

        if is_main_player
            && mouse_visibility
                .as_ref()
                .map(|m| m.is_visible)
                .unwrap_or(false)
        {
        } else if player_input.aim_direction.length_squared() > 0.001 {
            dir.dx = player_input.aim_direction.x;
            dir.dy = player_input.aim_direction.y;
            dir.dz = 0.0;
        } else if d.distance() > 0.1 {
            *dir = player_loco.movement;
        } else {
            let dir_dist = (dir.dx.powi(2) + dir.dy.powi(2)).sqrt();
            if dir_dist > DIR_MIN {
                dir.dx /= DIR_RED;
                dir.dy /= DIR_RED;
            }
        }
    }
}

pub(crate) fn drive_character_animation(
    mut players: Query<(
        &PlayerLocomotionState,
        &Direction,
        &Stamina,
        &mut AnimationTimer,
        Option<&Hiding>,
        Option<&InTruck>,
    )>,
) {
    for (player_loco, dir, stamina, mut anim, hiding, in_truck) in players.iter_mut() {
        if in_truck.is_some() {
            continue;
        }

        if hiding.is_some() {
            anim.set_range(CharacterAnimation::from_dir(0.0, 0.0).to_vec());
            continue;
        }

        let delta =
            Direction::from(player_loco.velocity) / 0.1 + dir.normalized() / DIR_MAG2 / 1000.0;
        let animation_speed_factor = if stamina.running { 1.5 } else { 1.0 };
        let dscreen = perspective::direction_to_screen_coord(delta);
        anim.set_range(
            CharacterAnimation::from_dir(
                dscreen.x * animation_speed_factor,
                dscreen.y * 2.0 * animation_speed_factor,
            )
            .to_vec(),
        );
    }
}

pub(crate) fn app_setup(app: &mut App) {
    spawn::app_setup(app);
    net_state::app_setup(app);
    footsteps::app_setup(app);

    app.add_systems(
        Update,
        (
            dispatch_interact_intent,
            apply_movement_intent,
            drive_character_animation,
        )
            .after(uninput_core::PlayerInputSet),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targeted_interact_picks_requested_b_over_closer_a() {
        let player = Position::new_i64(5, 5, 0);
        let entity_a = Entity::from_bits(10);
        let entity_b = Entity::from_bits(20);
        let candidates = vec![
            (
                entity_a,
                Position {
                    x: 5.2,
                    y: 5.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
            ), // closer (0.2)
            (
                entity_b,
                Position {
                    x: 6.1,
                    y: 5.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
            ), // farther (1.1), still in range
        ];

        // Bare [E] (None) keeps closest-entity behavior -> A.
        assert_eq!(
            select_interaction_target(&player, None, &candidates, 1.5),
            Some(entity_a)
        );
        // Targeted interact for B -> picks B even though A is closer.
        assert_eq!(
            select_interaction_target(&player, Some(entity_b), &candidates, 1.5),
            Some(entity_b)
        );
        // Out-of-range or despawned explicit target -> returns None instead of toggling A.
        let far_c = Entity::from_bits(30);
        let with_far = vec![
            candidates[0],
            (
                far_c,
                Position {
                    x: 9.0,
                    y: 5.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
            ),
        ];
        assert_eq!(
            select_interaction_target(&player, Some(far_c), &with_far, 1.5),
            None
        );
        assert_eq!(
            select_interaction_target(&player, Some(Entity::from_bits(99)), &candidates, 1.5),
            None
        );
    }
}
