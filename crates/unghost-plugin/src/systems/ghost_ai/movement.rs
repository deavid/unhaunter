use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_replicon::prelude::Replicated;
use rand::prelude::*;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unboard_core::entity::GameSprite;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::random_seed;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty::Difficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::salt::SaltyTrace;
use unghost_core::components::logic::ghost_death::{GhostDeathSequenceState, GhostDeathSignal};
use unghost_core::components::logic::ghost_influence::{GhostInfluence, InfluenceType};
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::components::logic::red_light_charge::{GhostRedLightCharge, RedLightChargeMode};
use unghost_core::events::GhostAudioMessage;
use unghost_core::resources::object_interaction::ObjectInteractionConfig;
use uninteraction_core::interaction::Toggleable;
use unlight_core::resources::light_grid::LightGrid;
use unmetrics_core::metrics::SendMetric;
use unplayer_core::components::PlayerTag;
use unplayer_core::components::{
    Hiding, PlayerDisconnected, PlayerInactive, PlayerLeftMission, PlayerSpectating,
};
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unvitals_core::components::PlayerVitals;

use bevy_replicon::prelude::*;
use unreplicon_core::messages::SpawnParticleNetEvent;

use crate::metrics::GHOST_MOVEMENT;
use crate::systems::ghost_ai::roar::emit_ghost_audio;

// Constants for movement penalties
const WALL_AVOIDANCE_PENALTY: f32 = -100.0; // Negative because it's added to score
const FURNITURE_PREFERENCE_PENALTY: f32 = -2.5; // Gentle preference penalty (score /= 1.25)
const FLOOR_CHANGE_PENALTY_BASE: f32 = -10.0; // Negative, base penalty for changing floors
const FLOOR_CHANGE_PENALTY_MIN: f32 = -1.0; // Smoothly approached when dest floor is much busier
const DISCHARGE_SPEED_MULTIPLIER: f32 = 1.45;
const CHARGING_SPEED_MULTIPLIER_IN_RED: f32 = 0.45;
const DISCHARGE_WARP_TRIGGER_CHANCE: i32 = 250;
const BASE_WARP_TRIGGER_CHANCE: i32 = 500;
const HUNT_DRAIN_BONUS_IN_RED: f32 = 0.65;
const RED_SEEK_RADIUS: i64 = 3;
const STALKER_LONE_PLAYER_MAX_DIST: f32 = 12.0;
const STALKER_CROWD_SEP_DIST: f32 = 5.5;

/// Computes the non-hunt breach attraction divisor after applying the ghost's
/// `breach_tether_mul`, clamping near `1.0` on `TutorialChapter1..2` so early
/// tutorial players do not lose the ghost across the house.
pub(crate) fn effective_breach_attraction(difficulty: Difficulty, breach_tether_mul: f32) -> f32 {
    let clean_mul = if breach_tether_mul.is_finite() {
        breach_tether_mul
    } else {
        1.0
    };
    let effective_mul = match difficulty {
        Difficulty::TutorialChapter1 | Difficulty::TutorialChapter2 => clean_mul.clamp(0.85, 1.15),
        _ => clean_mul,
    };
    (difficulty.ghost_attraction_to_breach() * effective_mul).max(0.01)
}

/// Validates a single stalker-bias destination candidate, ensuring finite coordinates,
/// valid map bounds, indoor room membership, and `ghost_free` collision.
pub(crate) fn validate_stalker_candidate(
    cand: Position,
    bf: &BoardTopology,
    room_topology: &RoomTopology,
    board_collision: &BoardCollisionField,
) -> Option<Position> {
    if !cand.x.is_finite() || !cand.y.is_finite() || !cand.z.is_finite() {
        return None;
    }
    let bpos = cand.to_board_position();
    if bpos.is_valid(bf.map_size)
        && room_topology.room_tiles.contains_key(&bpos)
        && board_collision.0[bpos.ndidx()].ghost_free
    {
        Some(cand)
    } else {
        None
    }
}

/// Picks a stalker-bias destination near a solitary indoor player when allowed by
/// difficulty (`TutorialChapter1..2` disabled), personality (`breach_tether_mul < 0.6`),
/// and floor-change hysteresis (`floor_stay_timer >= 8.0` for cross-floor targets).
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_stalker_bias_target(
    difficulty: Difficulty,
    breach_tether_mul: f32,
    ghost_pos: Position,
    floor_stay_timer: f32,
    active_player_positions: &[Position],
    bf: &BoardTopology,
    room_topology: &RoomTopology,
    board_collision: &BoardCollisionField,
    rng: &mut impl Rng,
) -> Option<Position> {
    if matches!(
        difficulty,
        Difficulty::TutorialChapter1 | Difficulty::TutorialChapter2
    ) || !breach_tether_mul.is_finite()
        || breach_tether_mul >= 0.6
    {
        return None;
    }

    let indoor_players: Vec<Position> = active_player_positions
        .iter()
        .copied()
        .filter(|p| {
            p.x.is_finite()
                && p.y.is_finite()
                && p.z.is_finite()
                && room_topology
                    .room_tiles
                    .contains_key(&p.to_board_position())
        })
        .collect();

    let lone_pos = find_farthest_lone_indoor_player(
        &ghost_pos,
        &indoor_players,
        STALKER_LONE_PLAYER_MAX_DIST,
    )?;

    if lone_pos.z.round() != ghost_pos.z.round() && floor_stay_timer < 8.0 {
        return None;
    }

    let max_x = bf.map_size.0.saturating_sub(1) as f32;
    let max_y = bf.map_size.1.saturating_sub(1) as f32;
    let max_z = bf.map_size.2.saturating_sub(1) as f32;
    for _ in 0..8 {
        let angle = rng.random_range(0.0..std::f32::consts::TAU);
        let radius = rng.random_range(3.0..=5.0);
        let cand = Position {
            x: (lone_pos.x + angle.cos() * radius).clamp(0.0, max_x),
            y: (lone_pos.y + angle.sin() * radius).clamp(0.0, max_y),
            z: lone_pos.z.round().clamp(0.0, max_z),
            visual_priority: 0.0,
        };
        if let Some(valid) = validate_stalker_candidate(cand, bf, room_topology, board_collision) {
            return Some(valid);
        }
    }
    None
}

/// Finds the farthest solitary living indoor player within `max_dist` tiles of `ghost_pos`.
/// A player is considered solitary when no other indoor player is within `5.5` tiles.
pub(crate) fn find_farthest_lone_indoor_player(
    ghost_pos: &Position,
    players: &[Position],
    max_dist: f32,
) -> Option<Position> {
    let max_dist_sq = max_dist * max_dist;
    let sep_sq = STALKER_CROWD_SEP_DIST * STALKER_CROWD_SEP_DIST;
    players
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            ghost_pos.distance2(p) <= max_dist_sq
                && players
                    .iter()
                    .enumerate()
                    .all(|(j, other)| *i == j || p.distance2(other) > sep_sq)
        })
        .map(|(_, p)| *p)
        .max_by(|a, b| ghost_pos.distance2(a).total_cmp(&ghost_pos.distance2(b)))
}
const EMI_TARGETING_MIN: f32 = 0.85;
const EMI_TARGETING_MAX: f32 = 1.25;
const EMI_TARGETING_SATURATION_RATE: f32 = 2.1;

/// Subtle per-tool EMI signature emitted when a piece of gear is powered ON.
/// Non-electronic items and passive/idle tools contribute `0.0`.
pub(crate) fn tool_emi_signature(kind: GearKind) -> f32 {
    match kind {
        GearKind::SpiritBox
        | GearKind::Videocam
        | GearKind::EMFMeter
        | GearKind::GeigerCounter
        | GearKind::IonMeter => 0.40,
        GearKind::Flashlight
        | GearKind::UVTorch
        | GearKind::RedTorch
        | GearKind::Thermometer
        | GearKind::Recorder
        | GearKind::MotionSensor
        | GearKind::ThermalImager
        | GearKind::EStaticMeter => 0.22,
        GearKind::Photocam
        | GearKind::Compass
        | GearKind::RepellentFlask
        | GearKind::QuartzStone
        | GearKind::Salt
        | GearKind::SageBundle
        | GearKind::None => 0.0,
    }
}

/// Smoothly maps a player's summed active EMI signature to a subtle hunt targeting
/// multiplier in `[0.85, 1.25]`:
/// - `0.0` (all off / non-electronic) -> `0.85`
/// - single medium tool (`0.22`)      -> `~1.00`
/// - stacked high-EMI tools           -> smoothly saturates toward `1.25`
pub(crate) fn player_emi_targeting_factor(emi_sum: f32) -> f32 {
    if !emi_sum.is_finite() || emi_sum <= 0.0 {
        return EMI_TARGETING_MIN;
    }
    let span = EMI_TARGETING_MAX - EMI_TARGETING_MIN;
    (EMI_TARGETING_MIN + span * (1.0 - (-emi_sum * EMI_TARGETING_SATURATION_RATE).exp()))
        .clamp(EMI_TARGETING_MIN, EMI_TARGETING_MAX)
}

fn player_active_emi(
    gear: Option<&PlayerGear>,
    q_gear_state: &Query<(&GearKind, Option<&Toggleable>)>,
) -> f32 {
    let Some(gear) = gear else {
        return 0.0;
    };
    let mut sum = 0.0;
    let mut seen: Vec<Entity> = Vec::with_capacity(6);
    let mut add_if_on = |entity: Entity| {
        if seen.contains(&entity) {
            return;
        }
        seen.push(entity);
        if let Ok((kind, Some(toggle))) = q_gear_state.get(entity)
            && toggle.is_on
        {
            sum += tool_emi_signature(*kind);
        }
    };
    for entity in gear.belt.iter().copied().flatten() {
        add_if_on(entity);
    }
    if let Some(entity) = gear.overflow_entity() {
        add_if_on(entity);
    }
    sum
}

#[derive(SystemParam)]
pub(crate) struct GhostDeathAudioParams<'w> {
    local_audio: LocalAudioEmitter<'w>,
    ev_audio: MessageWriter<'w, ToClients<GhostAudioMessage>>,
    local_player_role: Option<Res<'w, unreplicon_core::resources::LocalPlayerRole>>,
}

/// Updates the ghost's position based on its target location, hunting state, and
/// warping intensity.
///
/// This system handles the ghost's movement logic, ensuring it navigates the game
/// world according to its current state and objectives.
pub(crate) fn ghost_movement(
    mut q: Query<
        (
            &mut GhostSprite,
            &mut Position,
            Entity,
            Option<&mut GhostRedLightCharge>,
        ),
        (
            Without<PlayerTag>,
            Without<GhostInfluence>,
            Without<GhostDeathSignal>,
        ),
    >,
    qp: Query<
        (
            &Position,
            &PlayerVitals,
            Option<&Hiding>,
            Option<&PlayerGear>,
        ),
        (
            With<PlayerTag>,
            Without<PlayerSpectating>,
            Without<PlayerDisconnected>,
            Without<PlayerInactive>,
            Without<PlayerLeftMission>,
            Without<InTruck>,
        ),
    >,
    q_gear_state: Query<(&GearKind, Option<&Toggleable>)>,
    room_topology: Res<RoomTopology>,
    bf: Res<BoardTopology>,
    board_collision: Res<BoardCollisionField>,
    mut commands: Commands,
    time: Res<Time>,
    config: Res<ObjectInteractionConfig>,
    object_query: Query<(&Position, &GhostInfluence)>,
    difficulty: Res<CurrentDifficulty>,
    light_grid: Option<Res<LightGrid>>,
    mut log_timer: Local<f32>,
    mut death_audio: GhostDeathAudioParams,
    mut particle_net_writer: MessageWriter<ToClients<SpawnParticleNetEvent>>,
    qp_breach: Query<&Position, Without<GhostSprite>>,
) {
    let measure = GHOST_MOVEMENT.time_measure();
    let has_local_player = death_audio.local_player_role.is_some();

    *log_timer -= time.delta_secs();
    if *log_timer <= 0.0 {
        *log_timer = 10.0;
        for (_, pos, entity, _) in q.iter() {
            info!("[ghost_movement] ghost {:?} position: {:?}", entity, pos);
        }
    }

    let mut rng = random_seed::rng();
    let dt = time.delta_secs() * 60.0;
    let dt_secs = time.delta_secs();
    let current_secs = time.elapsed_secs_f64();
    for (mut ghost, mut pos, entity, mut red_charge) in q.iter_mut() {
        let mut speed_multiplier = 1.0;
        let mut warp_trigger_chance = BASE_WARP_TRIGGER_CHANCE;
        let mut can_accumulate_warp = true;
        let mut force_red_seek_target = None;

        let old_z = pos.z.round();
        ghost.floor_stay_timer += dt_secs;

        if let Some(charge) = red_charge.as_deref_mut() {
            let red_intensity = sample_red_intensity_at(&light_grid, *pos, &bf);
            let in_reactive_red = red_intensity > charge.red_react_threshold;

            match charge.mode {
                RedLightChargeMode::Charging => {
                    if in_reactive_red {
                        charge.charge += red_intensity * charge.charge_rate * dt_secs;
                        can_accumulate_warp = false;
                        ghost.warp = 0.0;
                        speed_multiplier = CHARGING_SPEED_MULTIPLIER_IN_RED;
                        ghost.hunting -= HUNT_DRAIN_BONUS_IN_RED * dt_secs;
                        if ghost.hunting <= 0.0 {
                            ghost.hunting = 0.0;
                            if ghost.hunt_target {
                                debug!(
                                    "[HUNT ABORT] Red light exposure - hunting drained to 0 (red_intensity={:.2})",
                                    red_intensity
                                );
                            }
                            ghost.hunt_target = false;
                        }
                        force_red_seek_target = find_brightest_red_target(
                            &light_grid,
                            *pos,
                            &bf,
                            &board_collision,
                            RED_SEEK_RADIUS,
                        );
                    }

                    if charge.charge >= charge.threshold {
                        charge.mode = RedLightChargeMode::Discharging;
                        charge.charge = charge.threshold;
                        info!(
                            "Ghost {:?} reached red-light overload threshold; switching to discharge mode",
                            entity
                        );
                    }
                }
                RedLightChargeMode::Discharging => {
                    charge.charge -= charge.discharge_rate * dt_secs;
                    speed_multiplier = DISCHARGE_SPEED_MULTIPLIER;
                    warp_trigger_chance = DISCHARGE_WARP_TRIGGER_CHANCE;
                    if charge.charge <= 0.0 {
                        charge.charge = 0.0;
                        charge.mode = RedLightChargeMode::Charging;
                        info!(
                            "Ghost {:?} finished red-light discharge; returning to charging mode",
                            entity
                        );
                    }
                }
            }
        }

        if let Some(target_point) = ghost.target_point {
            let mut delta = target_point.delta(*pos);
            if can_accumulate_warp
                && rng.random_range(0..warp_trigger_chance) == 0
                && delta.distance() > 3.0
                && ghost.warp < 0.1
            {
                // Sometimes, warp ahead. This also is to increase visibility of the ghost
                ghost.warp += 40.0;
            }
            ghost.warp -= dt * 0.5;
            if ghost.warp < 0.0 {
                ghost.warp = 0.0;
            }
            // Expand the braking zone dynamically based on warp speed
            let braking_zone = 5.0 + (ghost.warp * 2.0);
            if delta.distance() < braking_zone {
                ghost.warp /= 1.2_f32.powf(dt);
            }
            let dlen = delta.distance() + 0.001;
            if dlen > 1.0 {
                delta.dx /= dlen.sqrt();
                delta.dy /= dlen.sqrt();
                delta.dz /= dlen.sqrt();
            }
            delta.dx *= ghost.warp + 1.0;
            delta.dy *= ghost.warp + 1.0;
            delta.dz *= ghost.warp + 1.0;
            let mut finalize = false;
            if ghost.hunt_target {
                if time.elapsed_secs() - ghost.hunt_time_secs > 1.0 {
                    if dlen < 4.0 {
                        delta.dx /= (dlen + 1.5) / 4.0;
                        delta.dy /= (dlen + 1.5) / 4.0;
                        delta.dz /= (dlen + 1.5) / 4.0;
                    }
                    pos.x += delta.dx / 70.0
                        * dt
                        * difficulty.0.ghost_hunting_aggression()
                        * speed_multiplier;
                    pos.y += delta.dy / 70.0
                        * dt
                        * difficulty.0.ghost_hunting_aggression()
                        * speed_multiplier;
                    pos.z += delta.dz / 10.0
                        * dt
                        * difficulty.0.ghost_hunting_aggression()
                        * speed_multiplier;
                    ghost.hunting -= dt / 60.0;
                }
                if ghost.hunting < 0.0 {
                    if ghost.hunt_target {
                        debug!("[HUNT ABORT] Hunt timer expired - hunting drained below 0");
                        // Check if it was actually hunting
                        ghost.times_hunted_this_mission += 1;
                        // Removed mute event - mute is triggered anticipatory during hunt warning
                    }
                    ghost.hunting = 0.0;
                    ghost.hunt_target = false;
                    finalize = true;
                    info!("Hunt finished");
                }
            } else {
                pos.x += delta.dx / 200.0 * dt * difficulty.0.ghost_speed() * speed_multiplier;
                pos.y += delta.dy / 200.0 * dt * difficulty.0.ghost_speed() * speed_multiplier;
                pos.z += delta.dz / 20.0 * dt * difficulty.0.ghost_speed() * speed_multiplier;
            }
            pos.z = pos.z.clamp(0.0, (bf.map_size.2 - 1) as f32);
            if pos.z.round() != old_z {
                ghost.floor_stay_timer = 0.0;
            }
            if dlen < 0.5 {
                finalize = true;
            }
            if finalize {
                ghost.target_point = None;
            }
        }
        if let Some(seek_target) = force_red_seek_target {
            ghost.target_point = Some(seek_target);
        }
        if ghost.target_point.is_none() || (ghost.hunt_target && rng.random_range(0..60) == 0) {
            let mut target_point = ghost.spawn_point.to_position();
            let wander: f32 = rng.random_range(0.001..1.0_f32).powf(6.0) * 12.0 + 0.5;
            let dx: f32 = (0..5).map(|_| rng.random_range(-1.0..1.0)).sum();
            let dy: f32 = (0..5).map(|_| rng.random_range(-1.0..1.0)).sum();
            // Initial Z wandering: prefer staying on the same floor.
            let dz: f32 = (0..5)
                .map(|_| {
                    if rng.random_range(0.0..1.0) < 0.1 {
                        // 10% chance for a non-trivial dz component
                        rng.random_range(-0.1..0.1) // Small Z wander
                    } else {
                        0.0 // Most of the time, no Z wander component from this
                    }
                })
                .sum();
            let dist: f32 = (0..5).map(|_| rng.random_range(0.2..wander)).sum();
            let dd = ((dx * dx + dy * dy + dz * dz).sqrt() / dist.max(0.01)).max(0.01); // Include Z, ensure dd is not zero

            let mut hunt = false;
            target_point.x = (target_point.x + pos.x * wander) / (1.0 + wander) + dx / dd;
            target_point.y = (target_point.y + pos.y * wander) / (1.0 + wander) + dy / dd;
            target_point.z = (target_point.z + pos.z * wander) / (1.0 + wander) + dz / dd;
            target_point.z = target_point.z.round();
            let ghbonus = if ghost.hunt_target { 10000.0 } else { 0.0001 };
            if !ghost.hunt_warning_active
                && rng
                    .random_range(0.0..(ghost.hunting * 10.0 + ghbonus).sqrt().max(0.000001) * 10.0)
                    > 10.0
            {
                let player_pos_l: Vec<(&Position, bool, f32)> = qp
                    .iter()
                    .filter(|(_, v, _, _)| v.health > 0.0)
                    .map(|(pos, _, hiding, gear)| {
                        let emi_factor =
                            player_emi_targeting_factor(player_active_emi(gear, &q_gear_state));
                        (pos, hiding.is_some(), emi_factor)
                    })
                    .collect();
                if !player_pos_l.is_empty() {
                    let total_weight: f32 = player_pos_l.iter().map(|(_, _, w)| *w).sum();
                    let mut roll = rng.random_range(0.0..total_weight.max(f32::EPSILON));
                    let mut chosen = player_pos_l[0];
                    for entry in &player_pos_l {
                        if roll <= entry.2 {
                            chosen = *entry;
                            break;
                        }
                        roll -= entry.2;
                    }
                    let (ppos, hiding, emi_factor) = chosen;

                    let base_search_radius = if hiding { 2.0 } else { 1.0 };
                    let search_radius = base_search_radius / emi_factor;
                    let mut old_target = ghost.target_point.unwrap_or(*pos);

                    // --- THE CORRECTED FIX ---
                    let mut abort_hunt = false;
                    if ghost.hunt_target {
                        // Measure how far the TARGET moved since 1 second ago.
                        // A player can only run so far. If it's > 10 tiles, it swapped to Player B!
                        // We ONLY penalize if we already had a target point (established chase),
                        // not during initial acquisition.
                        if let Some(actual_old_target) = ghost.target_point {
                            let target_jump_dist = actual_old_target.distance(ppos);

                            if target_jump_dist > 10.0 {
                                // Only penalize the massive map-crossing jump
                                let rage_penalty = target_jump_dist * 0.5;
                                ghost.rage = (ghost.rage - rage_penalty).max(0.0);

                                if ghost.rage < ghost.rage_limit {
                                    abort_hunt = true;
                                    ghost.hunting = 0.0;
                                    info!(
                                        "Ghost dropped hunt: target swapped/jumped ({:.1} tiles), rage drained.",
                                        target_jump_dist
                                    );
                                }
                            }
                        }
                    }
                    // -------------------------

                    old_target.x += rng.random_range(-search_radius..search_radius);
                    old_target.y += rng.random_range(-search_radius..search_radius);
                    old_target.z += rng.random_range(-search_radius / 2.0..search_radius / 2.0); // Add small Z randomization
                    let ppos = if hiding || ghost.calm_time_secs > 5.0 {
                        old_target
                    } else {
                        *ppos
                    };
                    ghost.calm_time_secs -= 2.0_f32.min(ghost.calm_time_secs);
                    let mut rng = random_seed::rng();
                    let random_offset = Vec2::new(
                        rng.random_range(-search_radius..search_radius),
                        rng.random_range(-search_radius..search_radius),
                    );
                    target_point.x = ppos.x + random_offset.x;
                    target_point.y = ppos.y + random_offset.y;
                    target_point.z = ppos.z.round();
                    hunt = !abort_hunt; // If we aborted, hunt is safely false!
                }
            }

            // --- Sample Potential Destinations and Calculate Scores ---
            if !hunt {
                let personality = ghost.effective_personality();
                let stalker_bias_target = if personality.breach_tether_mul.is_finite()
                    && personality.breach_tether_mul < 0.6
                    && !matches!(
                        difficulty.0,
                        Difficulty::TutorialChapter1 | Difficulty::TutorialChapter2
                    )
                    && rng.random_bool(0.25)
                {
                    let active_player_positions: Vec<Position> = qp
                        .iter()
                        .filter(|(_, v, _, _)| v.health > 0.0)
                        .map(|(ppos, _, _, _)| *ppos)
                        .collect();
                    select_stalker_bias_target(
                        difficulty.0,
                        personality.breach_tether_mul,
                        *pos,
                        ghost.floor_stay_timer,
                        &active_player_positions,
                        &bf,
                        &room_topology,
                        &board_collision,
                        &mut rng,
                    )
                } else {
                    None
                };

                if let Some(biased) = stalker_bias_target {
                    target_point = biased;
                } else {
                    let mut candidate_positions: Vec<Position> =
                        Vec::with_capacity(config.num_destination_points_to_sample + 4);

                    for _ in 0..config.num_destination_points_to_sample {
                        let mut candidate_dest = ghost.spawn_point.to_position(); // Base for wandering
                        let wander: f32 = rng.random_range(0.001..1.0_f32).powf(6.0) * 12.0 + 0.5;
                        let dx: f32 = (0..5).map(|_| rng.random_range(-1.0..1.0)).sum();
                        let dy: f32 = (0..5).map(|_| rng.random_range(-1.0..1.0)).sum();
                        let dz: f32 = (0..5).map(|_| rng.random_range(-0.5..0.5)).sum(); // Allow Z exploration for samples
                        let dist_norm_factor: f32 =
                            (0..5).map(|_| rng.random_range(0.2..wander)).sum();
                        let dd_sample = ((dx * dx + dy * dy + dz * dz).sqrt()
                            / dist_norm_factor.max(0.01))
                        .max(0.01);

                        candidate_dest.x =
                            (candidate_dest.x + pos.x * wander) / (1.0 + wander) + dx / dd_sample;
                        candidate_dest.y =
                            (candidate_dest.y + pos.y * wander) / (1.0 + wander) + dy / dd_sample;
                        candidate_dest.z =
                            (candidate_dest.z + pos.z * wander) / (1.0 + wander) + dz / dd_sample;
                        candidate_dest.z = candidate_dest.z.round(); // Snap to floor

                        // Clamp candidate destination to map bounds before scoring
                        candidate_dest.x = candidate_dest.x.clamp(0.0, (bf.map_size.0 - 1) as f32);
                        candidate_dest.y = candidate_dest.y.clamp(0.0, (bf.map_size.1 - 1) as f32);
                        candidate_dest.z = candidate_dest.z.clamp(0.0, (bf.map_size.2 - 1) as f32);
                        candidate_positions.push(candidate_dest);
                    }

                    // Always include the breach and attractive haunted objects as roaming candidates
                    // so segmented / multi-floor maps still pull the ghost back when objects are moved.
                    let attractive_iter = object_query.iter().filter_map(|(opos, inf)| {
                        if matches!(inf.influence_type, InfluenceType::Attractive) {
                            Some((*opos, inf.charge_value))
                        } else {
                            None
                        }
                    });
                    candidate_positions.extend(collect_anchor_candidates(
                        ghost.spawn_point.to_position(),
                        attractive_iter,
                        bf.map_size,
                    ));

                    let breach_z = ghost.spawn_point.to_position().z.round() as i32;
                    let attractive_charges: Vec<(i32, f32)> = object_query
                        .iter()
                        .filter_map(|(opos, inf)| {
                            if matches!(inf.influence_type, InfluenceType::Attractive) {
                                Some((opos.z.round() as i32, inf.charge_value))
                            } else {
                                None
                            }
                        })
                        .collect();
                    let active_player_floors: Vec<i32> = qp
                        .iter()
                        .filter(|(_, v, _, _)| v.health > 0.0)
                        .map(|(ppos, _, _, _)| ppos.z.round() as i32)
                        .collect();
                    let cur_floor_z = pos.z.round() as i32;
                    let cur_business = compute_floor_business(
                        cur_floor_z,
                        breach_z,
                        &attractive_charges,
                        &active_player_floors,
                    );

                    let effective_attraction =
                        effective_breach_attraction(difficulty.0, personality.breach_tether_mul);

                    let mut potential_destinations: Vec<(f32, Position)> =
                        Vec::with_capacity(candidate_positions.len());

                    for candidate_dest in candidate_positions {
                        let mut score = 1.0; // Base score
                        score += calculate_object_influence_score(
                            candidate_dest,
                            &object_query,
                            &config,
                        ) / effective_attraction; // Scale object influence
                        score += calculate_player_curiosity_score(
                            candidate_dest,
                            &qp,
                            &q_gear_state,
                            &config,
                        ); // Add player curiosity attraction
                        let dest_business = compute_floor_business(
                            candidate_dest.z.round() as i32,
                            breach_z,
                            &attractive_charges,
                            &active_player_floors,
                        );
                        let penalty = 1.0
                            + calculate_movement_penalties(
                                candidate_dest,
                                &pos,
                                &ghost,
                                &bf,
                                &board_collision,
                                &difficulty,
                                cur_business,
                                dest_business,
                            )
                            .abs()
                                / 10.0;
                        score /= penalty;
                        potential_destinations.push((score, candidate_dest));
                    }

                    // --- Select Destination with Highest Score ---
                    let mut best_destination = ghost.spawn_point.to_position();
                    best_destination.z = pos.z.round().clamp(0.0, (bf.map_size.2 - 1) as f32); // Default to current floor

                    let mut best_score = f32::MIN;

                    for (score, point) in potential_destinations {
                        if score > best_score {
                            let point_bpos = point.to_board_position();
                            if point_bpos.is_valid(bf.map_size)
                                && room_topology.room_tiles.contains_key(&point_bpos)
                                && board_collision.0[point_bpos.ndidx()].ghost_free
                            {
                                best_score = score;
                                best_destination = point;
                            }
                        }
                    }
                    target_point = best_destination;
                }
            }
            // Clamp final target_point to map bounds (important if not from sampling or if sampling failed)
            target_point.x = target_point.x.clamp(0.0, (bf.map_size.0 - 1) as f32);
            target_point.y = target_point.y.clamp(0.0, (bf.map_size.1 - 1) as f32);
            target_point.z = target_point.z.clamp(0.0, (bf.map_size.2 - 1) as f32);
            let bpos = target_point.to_board_position();
            let dstroom = room_topology.room_tiles.get(&bpos);
            if dstroom.is_some() && board_collision.0[bpos.ndidx()].ghost_free {
                if hunt {
                    if !ghost.hunt_target {
                        ghost.hunt_time_secs = time.elapsed_secs();
                        info!("Hunting player for {:.1}s", ghost.hunting);
                        // Removed mute event - now triggered anticipatory during hunt warning
                    }
                } else if ghost.hunt_target {
                    info!("Hunt temporarily ended (remaining) {:.1}s", ghost.hunting);
                }
                // Final check to ensure the chosen bpos is valid before assigning.
                // This is somewhat redundant with checks in sampling, but good for safety.
                if bpos.is_valid(bf.map_size) && board_collision.0[bpos.ndidx()].ghost_free {
                    ghost.target_point = Some(target_point);
                }
                ghost.hunt_target = hunt;
            } else if ghost
                .target_point
                .map(|gp| pos.distance(&gp))
                .unwrap_or_default()
                < 0.5
            {
                ghost.hunt_target = false;
            }
        }
        if ghost.get_health() < 0.0 {
            // 1. Emit smoke effect over the network
            particle_net_writer.write(ToClients {
                mode: SendMode::Broadcast,
                message: SpawnParticleNetEvent {
                    particle_type: "smoke".to_string(),
                    position: [pos.x, pos.y, pos.z],
                },
            });

            // 2. Play the opening death roar through the explicit ghost audio path.
            emit_ghost_audio(
                "sounds/ghost-roar-1.ogg".to_string(),
                2.0,
                *pos,
                &mut death_audio.local_audio,
                &mut death_audio.ev_audio,
                has_local_player,
            );

            if let Some(breach) = ghost.breach_id {
                commands
                    .entity(breach)
                    .insert(GhostDeathSignal::new(current_secs, 5.0));

                if let Ok(breach_pos) = qp_breach.get(breach) {
                    particle_net_writer.write(ToClients {
                        mode: SendMode::Broadcast,
                        message: SpawnParticleNetEvent {
                            particle_type: "smoke".to_string(),
                            position: [breach_pos.x, breach_pos.y, breach_pos.z],
                        },
                    });
                }
            }
            commands.entity(entity).insert((
                GhostDeathSignal::new(current_secs, 5.0),
                GhostDeathSequenceState::default(),
            ));
        }
    }
    measure.end_ms();
}

fn sample_red_intensity_at(
    light_grid: &Option<Res<LightGrid>>,
    pos: Position,
    bf: &Res<BoardTopology>,
) -> f32 {
    let Some(light_grid) = light_grid else {
        return 0.0;
    };
    let bpos = pos.to_board_position();
    if !bpos.is_valid(bf.map_size) {
        return 0.0;
    }
    light_grid
        .light_field
        .get(bpos.ndidx())
        .map(|f| f.additional.red.max(0.0))
        .unwrap_or(0.0)
}

fn find_brightest_red_target(
    light_grid: &Option<Res<LightGrid>>,
    pos: Position,
    bf: &Res<BoardTopology>,
    board_collision: &Res<BoardCollisionField>,
    radius: i64,
) -> Option<Position> {
    let Some(light_grid) = light_grid else {
        return None;
    };

    let origin = pos.to_board_position();
    if !origin.is_valid(bf.map_size) {
        return None;
    }

    let mut best = origin.clone();
    let mut best_red = light_grid
        .light_field
        .get(origin.ndidx())
        .map(|f| f.additional.red)
        .unwrap_or(0.0);

    for dz in -1..=1 {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let candidate = BoardPosition {
                    x: origin.x + dx,
                    y: origin.y + dy,
                    z: origin.z + dz,
                };
                if !candidate.is_valid(bf.map_size) {
                    continue;
                }
                let idx = candidate.ndidx();
                if !board_collision.0[idx].ghost_free {
                    continue;
                }
                let red = light_grid
                    .light_field
                    .get(idx)
                    .map(|f| f.additional.red)
                    .unwrap_or(0.0);
                if red > best_red {
                    best_red = red;
                    best = candidate;
                }
            }
        }
    }

    if best == origin {
        None
    } else {
        Some(best.to_position())
    }
}

/// Calculates the score contribution from player positions (curiosity/natural attraction).
fn calculate_player_curiosity_score(
    potential_destination: Position,
    player_query: &Query<
        (
            &Position,
            &PlayerVitals,
            Option<&Hiding>,
            Option<&PlayerGear>,
        ),
        (
            With<PlayerTag>,
            Without<PlayerSpectating>,
            Without<PlayerDisconnected>,
            Without<PlayerInactive>,
            Without<PlayerLeftMission>,
            Without<InTruck>,
        ),
    >,
    q_gear_state: &Query<(&GearKind, Option<&Toggleable>)>,
    config: &Res<ObjectInteractionConfig>,
) -> f32 {
    let mut score = 0.0;
    // Iterate through players and add attraction based on distance
    for (player_position, _, hiding, gear) in player_query.iter() {
        // Give less attraction to hiding players (they're hidden from ghost senses)
        let curiosity_modifier = if hiding.is_some() { 0.1 } else { 1.0 };
        let emi_factor = player_emi_targeting_factor(player_active_emi(gear, q_gear_state));

        let distance = potential_destination.distance(player_position);
        // Add player attraction to score, weighted by player_curiosity_multiplier and subtle EMI signature
        score += config.player_curiosity_multiplier * curiosity_modifier * emi_factor
            / (distance + 10.0);
    }
    score
}

/// Calculates the score contribution from object influences.
fn calculate_object_influence_score(
    potential_destination: Position,
    object_query: &Query<(&Position, &GhostInfluence)>,
    config: &Res<ObjectInteractionConfig>,
) -> f32 {
    let mut score = 0.0;
    // Iterate through objects with GhostInfluence
    for (object_position, ghost_influence) in object_query.iter() {
        let distance2 = potential_destination.distance2_zf(object_position, 12.0);
        let dist = distance2.sqrt();

        // Apply influence based on distance and charge value
        match ghost_influence.influence_type {
            InfluenceType::Attractive => {
                // Add to score for Attractive objects, weighted by attractive_influence_multiplier
                // Use 1/(d+5) for a slower falloff at distance
                score += config.attractive_influence_multiplier * ghost_influence.charge_value
                    / (dist + 5.0);
            }
            InfluenceType::Repulsive => {
                // Subtract from score for Repulsive objects, weighted by
                // repulsive_influence_multiplier
                score -= config.repulsive_influence_multiplier * ghost_influence.charge_value
                    / (dist + 5.0);
            }
        }
    }
    score
}

/// Returns the movement avoidance penalty for a single tile:
/// - Real wall (`!ghost_free`): `WALL_AVOIDANCE_PENALTY` (`-100.0`).
/// - Furniture (`ghost_free && !player_free`): gentle `FURNITURE_PREFERENCE_PENALTY` (`-2.5`).
/// - Open floor (`ghost_free && player_free`): `0.0`.
pub(crate) fn tile_avoidance_penalty(ghost_free: bool, player_free: bool) -> f32 {
    if !ghost_free {
        WALL_AVOIDANCE_PENALTY
    } else if !player_free {
        FURNITURE_PREFERENCE_PENALTY
    } else {
        0.0
    }
}

/// Softly sums activity "business" on a floor:
/// - `+2.0` if the ghost breach is on `floor_z`
/// - `+charge.max(0.0)` for each `Attractive` haunted object on `floor_z`
/// - `+1.0` for each alive non-truck player on `floor_z`
pub(crate) fn compute_floor_business(
    floor_z: i32,
    breach_z: i32,
    attractive_charges: &[(i32, f32)],
    active_player_floors: &[i32],
) -> f32 {
    let mut score = if floor_z == breach_z { 2.0 } else { 0.0 };
    for &(z, charge) in attractive_charges {
        if z == floor_z {
            score += charge.max(0.0);
        }
    }
    for &z in active_player_floors {
        if z == floor_z {
            score += 1.0;
        }
    }
    score
}

/// Smoothly interpolates the floor-change penalty from `FLOOR_CHANGE_PENALTY_BASE` (`-10.0`)
/// when the current floor is at least as busy as the destination, down to
/// `FLOOR_CHANGE_PENALTY_MIN` (`-1.0`) as the destination floor dominates.
/// Preserves the `< 8.0s && !hunt_target` anti-ping-pong hysteresis (`* 20.0`).
pub(crate) fn effective_floor_change_penalty(
    cur_business: f32,
    dest_business: f32,
    floor_stay_timer: f32,
    hunt_target: bool,
) -> f32 {
    let cur = cur_business.max(0.0);
    let dest = dest_business.max(0.0);
    let advantage = ((dest - cur) / (dest + cur + 1.0)).clamp(0.0, 1.0);
    let mut floor_change_penalty = FLOOR_CHANGE_PENALTY_BASE
        + advantage * (FLOOR_CHANGE_PENALTY_MIN - FLOOR_CHANGE_PENALTY_BASE);
    if floor_stay_timer < 8.0 && !hunt_target {
        floor_change_penalty *= 20.0;
    }
    floor_change_penalty
}

/// Calculates penalties for movement choices (walls, furniture, floor changes).
#[allow(clippy::too_many_arguments)]
fn calculate_movement_penalties(
    potential_destination: Position,
    current_ghost_pos: &Position,
    current_ghost_sprite: &GhostSprite,
    bf: &Res<BoardTopology>,
    board_collision: &Res<BoardCollisionField>,
    _difficulty: &Res<CurrentDifficulty>, // Available for future use if penalties scale with difficulty
    cur_business: f32,
    dest_business: f32,
) -> f32 {
    let mut penalty_score = 0.0;
    let dest_bpos = potential_destination.to_board_position();

    // Bounds check (should be redundant if candidate generation is correct, but good for safety)
    if !dest_bpos.is_valid(bf.map_size) {
        return f32::MIN / 2.0; // Heavily penalize out-of-bounds
    }

    // Wall & Furniture Avoidance Penalty
    let cell = &board_collision.0[dest_bpos.ndidx()];
    penalty_score += tile_avoidance_penalty(cell.ghost_free, cell.player_free);

    // Floor Change Penalty
    // Penalize if the destination is on a different floor (rounded Z)
    if potential_destination.z.round() != current_ghost_pos.z.round() {
        penalty_score += effective_floor_change_penalty(
            cur_business,
            dest_business,
            current_ghost_sprite.floor_stay_timer,
            current_ghost_sprite.hunt_target,
        );
    }

    penalty_score
}

/// Collects explicit roaming anchor candidates (the breach and any attractive haunted
/// objects with positive charge) snapped to whole floor Z and clamped to map bounds.
/// Ensures segmented or upper-floor breach/object locations are always evaluated even when
/// local random sampling around the ghost never lands on them.
pub(crate) fn collect_anchor_candidates(
    spawn_pos: Position,
    attractive_objects: impl IntoIterator<Item = (Position, f32)>,
    map_size: (usize, usize, usize),
) -> Vec<Position> {
    let max_x = (map_size.0.saturating_sub(1)) as f32;
    let max_y = (map_size.1.saturating_sub(1)) as f32;
    let max_z = (map_size.2.saturating_sub(1)) as f32;
    let clamp_snap = |mut p: Position| {
        p.x = p.x.clamp(0.0, max_x);
        p.y = p.y.clamp(0.0, max_y);
        p.z = p.z.round().clamp(0.0, max_z);
        p
    };

    let mut out = Vec::new();
    out.push(clamp_snap(spawn_pos));
    for (opos, charge) in attractive_objects {
        if charge > 0.0 {
            out.push(clamp_snap(opos));
        }
    }
    out
}

/// Spawns a shared salty-trace skeleton at the given tile.
pub(crate) fn spawn_salty_trace(commands: &mut Commands, tile_position: BoardPosition) {
    commands.spawn((
        SaltyTrace,
        tile_position.to_position(),
        Replicated,
        GameSprite,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_electronic_and_off_gear_give_minimum_targeting_factor() {
        assert_eq!(tool_emi_signature(GearKind::SageBundle), 0.0);
        assert_eq!(tool_emi_signature(GearKind::QuartzStone), 0.0);
        assert_eq!(tool_emi_signature(GearKind::Salt), 0.0);
        assert_eq!(tool_emi_signature(GearKind::RepellentFlask), 0.0);
        assert_eq!(tool_emi_signature(GearKind::None), 0.0);

        assert!((player_emi_targeting_factor(0.0) - 0.85).abs() < 1e-5);
        assert!((player_emi_targeting_factor(-1.0) - 0.85).abs() < 1e-5);
        assert!((player_emi_targeting_factor(f32::NAN) - 0.85).abs() < 1e-5);
    }

    #[test]
    fn high_emi_tools_weight_higher_than_medium_tools() {
        let high = tool_emi_signature(GearKind::SpiritBox);
        let med = tool_emi_signature(GearKind::Flashlight);
        assert!(high > med);
        assert!(med > 0.0);
        assert!(player_emi_targeting_factor(high) > player_emi_targeting_factor(med));
        assert!((player_emi_targeting_factor(med) - 1.0).abs() < 0.02);
    }

    #[test]
    fn stacked_powered_on_tools_saturate_cleanly_at_1_25() {
        let big_stack = tool_emi_signature(GearKind::SpiritBox)
            + tool_emi_signature(GearKind::Videocam)
            + tool_emi_signature(GearKind::EMFMeter)
            + tool_emi_signature(GearKind::GeigerCounter)
            + tool_emi_signature(GearKind::Flashlight);
        let factor = player_emi_targeting_factor(big_stack);
        assert!(factor > 1.15 && factor <= 1.25);
        assert!(player_emi_targeting_factor(100.0) <= 1.25);
    }

    #[test]
    fn player_active_emi_counts_only_powered_on_belt_and_overflow_items() {
        #[derive(Resource, Default)]
        struct MeasuredEmi(f32);

        fn measure_system(
            q_player: Query<&PlayerGear>,
            q_gear_state: Query<(&GearKind, Option<&Toggleable>)>,
            mut out: ResMut<MeasuredEmi>,
        ) {
            if let Some(gear) = q_player.iter().next() {
                out.0 = player_active_emi(Some(gear), &q_gear_state);
            }
        }

        let mut app = App::new();
        app.init_resource::<MeasuredEmi>();
        app.add_systems(Update, measure_system);

        let on_box = app
            .world_mut()
            .spawn((GearKind::SpiritBox, Toggleable { is_on: true }))
            .id();
        let off_emf = app
            .world_mut()
            .spawn((GearKind::EMFMeter, Toggleable { is_on: false }))
            .id();
        let on_sage = app
            .world_mut()
            .spawn((GearKind::SageBundle, Toggleable { is_on: true }))
            .id();
        let on_light = app
            .world_mut()
            .spawn((GearKind::Flashlight, Toggleable { is_on: true }))
            .id();
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(on_box);
        gear.belt[1] = Some(off_emf);
        gear.belt[2] = Some(on_sage);
        gear.active_slot =
            Some(ungear_core::components::playergear::ActiveHandSlot::Overflow(on_light));
        app.world_mut().spawn(gear);
        app.update();

        let total = app.world().resource::<MeasuredEmi>().0;
        assert!((total - 0.62).abs() < 1e-5);
        assert!(player_emi_targeting_factor(total) > 1.1);
    }

    #[test]
    fn anchor_candidates_include_upper_floor_breach_and_attractive_objects() {
        let breach = Position {
            x: 40.0,
            y: 42.0,
            z: 1.2,
            visual_priority: 0.0,
        };
        let obj1 = Position {
            x: 41.0,
            y: 42.0,
            z: 1.0,
            visual_priority: 0.0,
        };
        let zero_charge = Position {
            x: 10.0,
            y: 10.0,
            z: 0.0,
            visual_priority: 0.0,
        };
        let anchors =
            collect_anchor_candidates(breach, [(obj1, 5.0), (zero_charge, 0.0)], (50, 50, 2));
        assert_eq!(anchors.len(), 2);
        assert_eq!(anchors[0].z, 1.0);
        assert_eq!(anchors[1].x, 41.0);
        assert_eq!(anchors[1].z, 1.0);
    }

    #[test]
    fn tile_avoidance_penalty_separates_furniture_from_walls() {
        let open = tile_avoidance_penalty(true, true);
        let furniture = tile_avoidance_penalty(true, false);
        let wall = tile_avoidance_penalty(false, false);

        assert_eq!(open, 0.0);
        assert_eq!(furniture, -2.5);
        assert_eq!(wall, -100.0);

        let divisor = |p: f32| 1.0 + p.abs() / 10.0;
        assert!((divisor(open) - 1.0).abs() < 1e-6);
        assert!((divisor(furniture) - 1.25).abs() < 1e-6);
        assert!((divisor(wall) - 11.0).abs() < 1e-6);
    }

    #[test]
    fn compute_floor_business_sums_breach_attractive_and_players() {
        let attractive = [(1, 3.5), (1, -2.0), (0, 5.0), (1, 1.5)];
        let players = [1, 0, 1, 2];

        // Floor 1: breach (+2.0) + attractive (3.5 + 0.0 + 1.5 = 5.0) + 2 players (+2.0) = 9.0
        let floor1 = compute_floor_business(1, 1, &attractive, &players);
        assert!((floor1 - 9.0).abs() < 1e-6);

        // Floor 0: no breach (0.0) + attractive (5.0) + 1 player (+1.0) = 6.0
        let floor0 = compute_floor_business(0, 1, &attractive, &players);
        assert!((floor0 - 6.0).abs() < 1e-6);

        // Floor 2: no breach + no attractive + 1 player = 1.0
        let floor2 = compute_floor_business(2, 1, &attractive, &players);
        assert!((floor2 - 1.0).abs() < 1e-6);
    }

    #[test]
    fn effective_floor_change_penalty_is_smoothly_monotonic_and_respects_hysteresis() {
        // When dest <= cur (advantage == 0.0), penalty stays at FLOOR_CHANGE_PENALTY_BASE (-10.0)
        assert!((effective_floor_change_penalty(5.0, 5.0, 10.0, false) - (-10.0)).abs() < 1e-6);
        assert!((effective_floor_change_penalty(5.0, 2.0, 10.0, false) - (-10.0)).abs() < 1e-6);

        // Monotonically increases toward FLOOR_CHANGE_PENALTY_MIN (-1.0) as dest grows above cur
        let dest_levels = [0.0_f32, 1.0, 3.0, 8.0, 20.0, 100.0];
        let penalties: Vec<f32> = dest_levels
            .iter()
            .map(|&dest| effective_floor_change_penalty(0.0, dest, 10.0, false))
            .collect();
        for &p in &penalties {
            assert!((-10.0..=-1.0).contains(&p), "penalty {p} out of [-10, -1]");
        }
        for pair in penalties.windows(2) {
            assert!(
                pair[1] > pair[0],
                "expected strict monotonic increase, got {} then {}",
                pair[0],
                pair[1]
            );
        }
        assert!(penalties.last().copied().unwrap() > -1.2);

        // Anti-ping-pong hysteresis: < 8.0s && !hunt_target multiplies by 20.0
        let base_p = effective_floor_change_penalty(0.0, 8.0, 10.0, false);
        let hyst_p = effective_floor_change_penalty(0.0, 8.0, 3.0, false);
        assert!((hyst_p - base_p * 20.0).abs() < 1e-5);

        // Hunt target bypasses hysteresis even when floor_stay_timer < 8.0
        let hunt_p = effective_floor_change_penalty(0.0, 8.0, 3.0, true);
        assert!((hunt_p - base_p).abs() < 1e-6);
    }

    #[test]
    fn effective_breach_attraction_scales_patrol_tether_and_protects_early_tutorials() {
        use undifficulty_core::difficulty::Difficulty;

        // Standard challenge multiplies cleanly by breach_tether_mul (floored at 0.01).
        assert!(
            (effective_breach_attraction(Difficulty::StandardChallenge, 1.85) - 1.85).abs() < 1e-5
        );
        assert!(
            (effective_breach_attraction(Difficulty::StandardChallenge, 0.42) - 0.42).abs() < 1e-5
        );

        // TutorialChapter1..2 clamp extreme tether multipliers near 1.0 so new players don't lose the ghost.
        let tut1_stalker = effective_breach_attraction(Difficulty::TutorialChapter1, 0.42);
        let tut1_homebody = effective_breach_attraction(Difficulty::TutorialChapter1, 1.85);
        assert!((tut1_stalker - 8.5).abs() < 1e-4);
        assert!((tut1_homebody - 11.5).abs() < 1e-4);

        let tut2_stalker = effective_breach_attraction(Difficulty::TutorialChapter2, 0.42);
        assert!((tut2_stalker - 6.8).abs() < 1e-4);
    }

    #[test]
    fn master_challenge_keeps_all_six_families_differentiated_above_safety_floor() {
        use undifficulty_core::difficulty::Difficulty;
        use unghost_core::types::ghost::personality::GhostPersonality;

        let stalker = effective_breach_attraction(
            Difficulty::MasterChallenge,
            GhostPersonality::wandering_stalker().breach_tether_mul,
        );
        let darkness = effective_breach_attraction(
            Difficulty::MasterChallenge,
            GhostPersonality::darkness_keeper().breach_tether_mul,
        );
        let poltergeist = effective_breach_attraction(
            Difficulty::MasterChallenge,
            GhostPersonality::restless_poltergeist().breach_tether_mul,
        );
        let shy = effective_breach_attraction(
            Difficulty::MasterChallenge,
            GhostPersonality::shy_elusive().breach_tether_mul,
        );
        let threshold = effective_breach_attraction(
            Difficulty::MasterChallenge,
            GhostPersonality::threshold_guardian().breach_tether_mul,
        );
        let homebody = effective_breach_attraction(
            Difficulty::MasterChallenge,
            GhostPersonality::territorial_homebody().breach_tether_mul,
        );

        assert!((stalker - 0.021).abs() < 1e-5);
        assert!((darkness - 0.05).abs() < 1e-5);
        assert!((poltergeist - 0.05).abs() < 1e-5);
        assert!((shy - 0.05).abs() < 1e-5);
        assert!((threshold - 0.0625).abs() < 1e-5);
        assert!((homebody - 0.0925).abs() < 1e-5);
        assert!(
            stalker > 0.01 && stalker < darkness && darkness < threshold && threshold < homebody
        );
    }

    #[test]
    fn stalker_bias_respects_tutorial_floor_hysteresis_indoor_and_finite_guards() {
        use bevy::ecs::system::SystemState;
        use rand::SeedableRng;
        use unbehavior_core::behavior::{Behavior, BehaviorProperties, SpriteConfig};
        use unboard_core::utils::rebuild_collision_data;
        use undifficulty_core::difficulty::Difficulty;

        let mut app = App::new();
        let mut bf = BoardTopology::from_world(app.world_mut());
        bf.map_size = (24, 24, 2);
        let mut room_topology = RoomTopology::default();
        let mut walkable = Behavior::from_config(SpriteConfig::from_class_str(
            None,
            "A1x1x1".to_string(),
            0,
            BehaviorProperties::from_map(Default::default()),
        ));
        walkable.p.movement.walkable = true;

        for z in 0..2 {
            for y in 2..22 {
                for x in 2..22 {
                    room_topology
                        .room_tiles
                        .insert(BoardPosition { x, y, z }, "Hallway".to_string());
                    app.world_mut()
                        .spawn((Position::new_i64(x, y, z), walkable.clone()));
                }
            }
        }
        // Also make (0,0,0) walkable outdoors for the finite/room guard test at the end.
        app.world_mut()
            .spawn((Position::new_i64(0, 0, 0), walkable));

        let mut board_collision = BoardCollisionField::default();
        let mut state: SystemState<Query<(Entity, &Position, &Behavior)>> =
            SystemState::new(app.world_mut());
        let qt = state.get(app.world());
        rebuild_collision_data(&bf, &mut board_collision, &qt);

        let ghost_pos = Position::new_i64(10, 10, 0);
        let same_floor_lone = Position::new_i64(18, 10, 0);
        let other_floor_lone = Position::new_i64(18, 10, 1);
        let outdoor_lone = Position::new_i64(0, 0, 0); // not in room_tiles
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);

        // Baseline: StandardChallenge, same floor, indoor lone player -> selects valid finite indoor target.
        let picked = select_stalker_bias_target(
            Difficulty::StandardChallenge,
            0.42,
            ghost_pos,
            10.0,
            &[same_floor_lone],
            &bf,
            &room_topology,
            &board_collision,
            &mut rng,
        );
        assert!(picked.is_some());

        // Guard 1: TutorialChapter1 and TutorialChapter2 disable stalker bias.
        for tut in [Difficulty::TutorialChapter1, Difficulty::TutorialChapter2] {
            assert_eq!(
                select_stalker_bias_target(
                    tut,
                    0.42,
                    ghost_pos,
                    10.0,
                    &[same_floor_lone],
                    &bf,
                    &room_topology,
                    &board_collision,
                    &mut rng,
                ),
                None
            );
        }

        // Guard 2: Floor-change hysteresis blocks cross-floor target when floor_stay_timer < 8.0,
        // and permits it once floor_stay_timer >= 8.0.
        assert_eq!(
            select_stalker_bias_target(
                Difficulty::StandardChallenge,
                0.42,
                ghost_pos,
                3.0,
                &[other_floor_lone],
                &bf,
                &room_topology,
                &board_collision,
                &mut rng,
            ),
            None
        );
        assert!(
            select_stalker_bias_target(
                Difficulty::StandardChallenge,
                0.42,
                ghost_pos,
                8.0,
                &[other_floor_lone],
                &bf,
                &room_topology,
                &board_collision,
                &mut rng,
            )
            .is_some()
        );

        // Guard 3: Outdoor players (not in room_tiles) are ignored.
        assert_eq!(
            select_stalker_bias_target(
                Difficulty::StandardChallenge,
                0.42,
                Position::new_i64(4, 4, 0),
                10.0,
                &[outdoor_lone],
                &bf,
                &room_topology,
                &board_collision,
                &mut rng,
            ),
            None
        );

        // Guard 4: Non-finite candidate coordinates are rejected even if NaN would cast to (0,0,0).
        room_topology
            .room_tiles
            .insert(BoardPosition { x: 0, y: 0, z: 0 }, "Porch".to_string());
        assert_eq!(
            validate_stalker_candidate(
                Position {
                    x: f32::NAN,
                    y: 5.0,
                    z: 0.0,
                    visual_priority: 0.0,
                },
                &bf,
                &room_topology,
                &board_collision,
            ),
            None
        );
        assert_eq!(
            validate_stalker_candidate(
                Position {
                    x: 5.0,
                    y: f32::INFINITY,
                    z: 0.0,
                    visual_priority: 0.0,
                },
                &bf,
                &room_topology,
                &board_collision,
            ),
            None
        );
    }

    #[test]
    fn find_farthest_lone_indoor_player_ignores_crowds_and_beyond_12_tiles() {
        let ghost = Position::new_i64(0, 0, 0);
        let paired_a = Position::new_i64(8, 0, 0);
        let paired_b = Position::new_i64(9, 1, 0); // within 5.5 tiles of paired_a -> not lone
        let lone_mid = Position::new_i64(0, 7, 0); // lone, 7 tiles
        let lone_far = Position::new_i64(-10, 0, 0); // lone, 10 tiles
        let too_far = Position::new_i64(0, -14, 0); // > 12 tiles

        let chosen = find_farthest_lone_indoor_player(
            &ghost,
            &[paired_a, paired_b, lone_mid, lone_far, too_far],
            12.0,
        );
        assert_eq!(chosen, Some(lone_far));

        // If everyone is paired and within 12 tiles, returns None.
        assert_eq!(
            find_farthest_lone_indoor_player(&ghost, &[paired_a, paired_b], 12.0),
            None
        );
    }
}
