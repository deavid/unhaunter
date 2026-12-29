use super::movement::spawn_salty_trace;
use super::roar::{RoarDecision, RoarReason, RoarType, execute_roar_decision};
use crate::metrics::GHOST_ENRAGE;
use crate::utils::{mean::MeanValue, time::PrintingTimer};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_replicon::prelude::ToClients;
use rand::RngExt;
use unaudiobg_core::events::AmbientSoundMuteEvent;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unboard_core::resources::board_topology::BoardCollisionField;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::random_seed;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use unghost_core::components::logic::ghost_death::GhostDeathSignal;
use unghost_core::components::logic::ghost_sprite::{GhostBehaviorDynamics, GhostSprite};
use unghost_core::events::GhostAudioMessage;
use unghost_core::types::ghost::personality::GhostPersonality;
use unlight_core::resources::light_grid::LightGrid;

use unmetrics_core::metrics::SendMetric;
use unplayer_core::components::{
    Hiding, PlayerDisconnected, PlayerInactive, PlayerLeftMission, PlayerSpectating,
};
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unvitals_core::components::PlayerVitals;

/// Enables/disables debug logs for hunting behavior.
const DEBUG_HUNTS: bool = true;

/// Result of rage calculation
#[derive(Debug)]
pub(crate) struct RageUpdateResult {
    pub rage_limit: f32,
    pub should_trigger_hunt: bool,
}

type ActivePlayerFilter = (
    Without<PlayerSpectating>,
    Without<PlayerDisconnected>,
    Without<PlayerInactive>,
    Without<PlayerLeftMission>,
    Without<InTruck>,
);

#[derive(SystemParam)]
pub(crate) struct EnrageAudioParams<'w> {
    local_audio: LocalAudioEmitter<'w>,
    ev_audio: MessageWriter<'w, ToClients<GhostAudioMessage>>,
    local_player_role: Option<Res<'w, unreplicon_core::resources::LocalPlayerRole>>,
}

/// Manages the ghost's rage level, hunting behavior, and player interactions
/// during a hunt.
///
/// This system updates the ghost's rage based on player proximity, sanity, and
/// sound levels. It triggers hunts when rage exceeds a threshold.
/// Player health damage during hunts is handled client-side by
/// `client_ghost_aura_damage` in `unplayer-plugin`.
pub(crate) fn ghost_enrage(
    mut timer: Local<PrintingTimer>,
    mut avg_angry: Local<MeanValue>,
    mut last_debug_log: Local<f32>,
    mut qg: Query<
        (Entity, &mut GhostSprite, &Position, &GhostBehaviorDynamics),
        Without<GhostDeathSignal>,
    >,
    q_player: Query<(&PlayerVitals, &Position, Option<&Hiding>), ActivePlayerFilter>,
    q_in_truck: Query<
        &PlayerVitals,
        (
            Without<PlayerSpectating>,
            Without<PlayerDisconnected>,
            Without<PlayerInactive>,
            Without<PlayerLeftMission>,
            With<InTruck>,
        ),
    >,
    time: Res<Time>,
    mut commands: Commands,
    board_collision: Res<BoardCollisionField>,
    mut last_roar: Local<f32>,
    difficulty: Res<CurrentDifficulty>,
    room_topology: Res<RoomTopology>,
    light_grid: Option<Res<LightGrid>>,
    mut ev_ambient_mute: Option<MessageWriter<AmbientSoundMuteEvent>>,
    mut audio: EnrageAudioParams,
) {
    let measure = GHOST_ENRAGE.time_measure();
    let has_local_player = audio.local_player_role.is_some();

    timer.tick(time.delta());
    let dt = time.delta_secs();
    *last_roar += dt;

    // Track debug log time for throttling (5 second interval)
    *last_debug_log += dt;
    let should_debug_log = *last_debug_log >= 5.0;
    if should_debug_log {
        *last_debug_log = 0.0;
    }

    let any_alive_outside = q_player.iter().any(|(v, _, _)| v.health > 0.0);
    let any_alive_in_truck = q_in_truck.iter().any(|v| v.health > 0.0);
    let full_team_in_truck = !any_alive_outside && any_alive_in_truck;

    for (_ghost_entity, mut ghost, ghost_position, dynamics) in qg.iter_mut() {
        // 1. Update basic timers
        update_ghost_timers_simple(&mut ghost, dt, &time);

        // 2. Handle salty trace spawning
        handle_salty_trace_spawning_simple(
            &mut ghost,
            ghost_position,
            &mut commands,
            &board_collision,
        );

        // 3. Calculate minimum player distance for this ghost
        let min_player_dist = calculate_min_player_distance(ghost_position, &q_player);

        // 4. Apply distance-based effects
        apply_distance_based_effects(&mut ghost, min_player_dist, dt);

        // 5. Handle hunting phase
        if ghost.hunt_target {
            let hunt_result = handle_hunting_phase(&mut ghost, dt, should_debug_log);

            if hunt_result.should_roar {
                let roar_decision = RoarDecision {
                    roar_type: hunt_result.roar_type,
                    should_play_now: *last_roar > 3.0,
                    reason: RoarReason::HuntingInProgress,
                    time_override: None,
                };

                execute_roar_decision(
                    &roar_decision,
                    &mut last_roar,
                    ghost_position,
                    &mut audio.local_audio,
                    &mut audio.ev_audio,
                    has_local_player,
                );
            }
            continue;
        }

        // 6. Handle pre-warning and warning phases
        let warning_result = handle_warning_phases(
            &mut ghost,
            dt,
            &time,
            &mut ev_ambient_mute,
            should_debug_log,
        );

        // 7. Calculate rage
        let rage_result = calculate_rage_update(
            &mut ghost,
            ghost_position,
            &q_player,
            dynamics,
            &mut avg_angry,
            &difficulty,
            &room_topology,
            light_grid.as_deref(),
            dt,
            should_debug_log,
        );

        // 7.5. Fast entity calming on full-team Van retreat (never interrupts an active hunt).
        apply_full_team_van_calming(&mut ghost, full_team_in_truck, dt);

        // 8. Check for hunt trigger
        if should_trigger_hunt(&ghost, &rage_result) {
            trigger_hunt_start(
                &mut ghost,
                &rage_result,
                &difficulty,
                &mut ev_ambient_mute,
                should_debug_log,
            );
        }

        // 9. Determine roar behavior
        let roar_decision =
            determine_roar_decision(&ghost, &rage_result, &warning_result, *last_roar, dt);

        // 9.5. Handle rage limit multiplier decay (for rage-based roars)
        if matches!(roar_decision.reason, RoarReason::RageBuildup)
            && ghost.rage_limit_multiplier > 1.0
        {
            ghost.rage_limit_multiplier /= 1.01_f32.powf(dt);
        }

        execute_roar_decision(
            &roar_decision,
            &mut last_roar,
            ghost_position,
            &mut audio.local_audio,
            &mut audio.ev_audio,
            has_local_player,
        );

        // 10. Debug logging
        if timer.just_finished() && DEBUG_HUNTS {
            debug_log_ghost_state(&ghost, &rage_result, &roar_decision);
        }
    }

    measure.end_ms();
}

// Helper functions for simplified ghost behavior processing

/// Updates basic ghost timers
fn update_ghost_timers_simple(ghost: &mut GhostSprite, dt: f32, _time: &Res<Time>) {
    // Update calm time
    if ghost.calm_time_secs > 0.0 {
        ghost.calm_time_secs -= dt.min(ghost.calm_time_secs);
    }

    // Update salty effect timers if active
    if ghost.salty_effect_remaining_secs > 0.0 && ghost.hunting <= 0.1 {
        ghost.salty_effect_remaining_secs -= dt;
        ghost.salty_effect_remaining_secs = ghost.salty_effect_remaining_secs.max(0.0);
        ghost.salty_trace_spawn_countdown_secs -= dt;
    }
}

/// Spawns salty traces when conditions are met
fn handle_salty_trace_spawning_simple(
    ghost: &mut GhostSprite,
    ghost_position: &Position,
    commands: &mut Commands,
    board_collision: &BoardCollisionField,
) {
    if ghost.salty_effect_remaining_secs > 0.0
        && ghost.hunting <= 0.1
        && ghost.salty_trace_spawn_countdown_secs <= 0.0
    {
        if random_seed::rng().random_bool(0.5) {
            // Find valid floor tile
            let ghost_board_position = ghost_position.to_board_position();
            let mut valid_tile = None;
            let map_size = board_collision.0.dim();
            for nearby_tile in ghost_board_position.iter_xy_neighbors(1, map_size) {
                if let Some(collision_data) = board_collision.0.get(nearby_tile.ndidx())
                    && collision_data.player_free
                {
                    valid_tile = Some(nearby_tile);
                    break;
                }
            }

            if let Some(tile_position) = valid_tile {
                spawn_salty_trace(commands, tile_position);
            }
        }
        ghost.salty_trace_spawn_countdown_secs = 0.3;
    }
}

/// Calculate minimum player distance to ghost
/// Calculate minimum distance to any alive player
fn calculate_min_player_distance(
    ghost_position: &Position,
    q_player: &Query<(&PlayerVitals, &Position, Option<&Hiding>), ActivePlayerFilter>,
) -> f32 {
    q_player
        .iter()
        .filter(|(v, _, _)| v.health > 0.0)
        .map(|(_, pos, _)| ghost_position.weighted_distance(pos))
        .min_by(|a: &f32, b: &f32| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap_or(1000.0)
        .clamp(1.0, 1000.0)
}

/// Hunt-by-hunt escalation factor: starts peaceful at `1.0x` and grows by
/// `+18%` per completed/triggered hunt, capping at `2.08x` after 6 hunts.
pub(crate) fn hunt_escalation_factor(hunt_count: u32) -> f32 {
    1.0 + 0.18 * (hunt_count.min(6) as f32)
}

/// Apply fast rage decay and gentle `rage_limit_multiplier` relaxation when
/// every alive, active player has retreated to the Van and no hunt is active.
pub(crate) fn apply_full_team_van_calming(
    ghost: &mut GhostSprite,
    full_team_in_truck: bool,
    dt: f32,
) {
    if !full_team_in_truck || ghost.hunt_target {
        return;
    }
    ghost.rage = (ghost.rage - dt * 15.0).max(0.0);
    ghost.rage /= 1.15_f32.powf(dt);
    if ghost.rage_limit_multiplier > 1.0 {
        ghost.rage_limit_multiplier = (ghost.rage_limit_multiplier / 1.05_f32.powf(dt)).max(1.0);
    }
}

/// Apply distance-based effects on ghost behavior
fn apply_distance_based_effects(ghost: &mut GhostSprite, min_player_dist: f32, dt: f32) {
    // Reduce ghost rage as player is further away
    ghost.rage -= dt * min_player_dist.sqrt() / 10.0;
    if !ghost.hunt_target && !ghost.hunt_warning_active && ghost.pre_warning_timer <= 0.0 {
        ghost.hunting -= dt * min_player_dist.sqrt() / 3.0;
    }
}

/// Result of hunting phase processing
#[derive(Debug)]
pub(crate) struct HuntingResult {
    pub should_roar: bool,
    pub roar_type: RoarType,
}

/// Handle the hunting phase of ghost behavior
pub(crate) fn handle_hunting_phase(
    ghost: &mut GhostSprite,
    dt: f32,
    should_debug_log: bool,
) -> HuntingResult {
    // Reset warning states during hunting
    ghost.hunt_warning_active = false;
    ghost.hunt_warning_intensity = 1.0;
    ghost.hunt_warning_timer = 0.0;

    // Reduce rage during hunting
    let rage_before_hunt = ghost.rage;
    ghost.rage -= dt * 20.0;
    if ghost.rage < 0.0 {
        ghost.rage = 0.0;
    }

    if DEBUG_HUNTS && should_debug_log {
        debug!(
            "[HUNTING] hunting duration: {:.2}s, rage reduced {:.2} -> {:.2}",
            ghost.hunting, rage_before_hunt, ghost.rage
        );
    }

    // Determine roar during hunting
    let roar_type = if ghost.hunting > 4.0 {
        RoarType::Full
    } else {
        RoarType::Dim
    };

    HuntingResult {
        should_roar: true,
        roar_type,
    }
}

/// Result of warning phase processing
#[derive(Debug)]
pub(crate) struct WarningResult {
    pub roar_triggered: bool,
    pub roar_type: RoarType,
    pub hunt_started: bool,
}

/// Handle pre-warning and warning phases
pub(crate) fn handle_warning_phases(
    ghost: &mut GhostSprite,
    dt: f32,
    time: &Res<Time>,
    o_ev_ambient_mute: &mut Option<MessageWriter<AmbientSoundMuteEvent>>,
    should_debug_log: bool,
) -> WarningResult {
    let mut result = WarningResult {
        roar_triggered: false,
        roar_type: RoarType::None,
        hunt_started: false,
    };

    // Pre-warning phase
    if ghost.pre_warning_timer > 0.0 {
        ghost.pre_warning_timer -= dt;
        let pre_p = 1.0 - (ghost.pre_warning_timer / 3.0).clamp(0.0, 1.0);
        ghost.hunt_warning_intensity = 0.30 * pre_p * pre_p;
        if DEBUG_HUNTS && should_debug_log && ghost.pre_warning_timer <= 0.0 {
            debug!("[WARNING] Pre-warning phase ended, starting hunt warning");
        }
        if ghost.pre_warning_timer <= 0.0 {
            // Pre-warning timer expired, start actual hunt warning with roar
            if !ghost.hunt_warning_active {
                ghost.hunt_warning_active = true;
                ghost.hunt_warning_timer = 5.0;
                ghost.hunt_warning_intensity = 0.30;

                result.roar_triggered = true;
                result.roar_type = RoarType::Full;
            }
        }
    }

    // Warning phase
    if ghost.hunt_warning_active {
        ghost.hunt_warning_timer -= dt;
        let warn_progress = ((5.0 - ghost.hunt_warning_timer) / 4.5).clamp(0.0, 1.0);
        ghost.hunt_warning_intensity = 0.30 + 0.70 * warn_progress;

        // Send stronger mute event when hunt is about to start (anticipatory)
        if ghost.hunt_warning_timer <= 0.5 {
            // Send stronger/faster mute for actual hunt start
            if let Some(ev_ambient_mute) = o_ev_ambient_mute {
                ev_ambient_mute.write(AmbientSoundMuteEvent::default());
            }

            // Trigger hunt after warning period
            ghost.hunt_warning_active = false;
            ghost.hunt_warning_intensity = 1.0; //Max intensity
            ghost.hunt_warning_timer = 0.0;
            ghost.hunt_target = true;
            ghost.hunt_time_secs = time.elapsed_secs();
            info!("Hunting player for {:.1}s", ghost.hunting);

            result.hunt_started = true;
        }
    } else if ghost.hunting < 0.001 && ghost.pre_warning_timer <= 0.0 {
        ghost.hunt_warning_intensity /= 2.2_f32.powf(dt);
    }

    result
}

/// Computes the combined non-hunt rage buildup multiplier from temperament,
/// room crowd count (`>= 2`), and light level (for `darkness_keeper` ghosts),
/// strictly clamped within `[0.70, 1.45]`.
pub(crate) fn compute_personality_rage_multiplier(
    personality: &GhostPersonality,
    players_in_ghost_room: usize,
    ghost_lux: Option<f32>,
) -> f32 {
    let mut mul = if personality.base_rage_buildup_mul.is_finite() {
        personality.base_rage_buildup_mul
    } else {
        1.0
    };
    if players_in_ghost_room >= 2 {
        let crowd = if personality.crowd_rage_mul.is_finite() {
            personality.crowd_rage_mul
        } else {
            1.0
        };
        mul *= crowd;
    }
    if personality.darkness_preference > 0.6
        && let Some(lux) = ghost_lux
        && lux.is_finite()
    {
        if lux > 0.55 {
            mul *= 1.20;
        } else if lux < 0.08 {
            mul *= 0.85;
        }
    }
    if mul.is_finite() {
        mul.clamp(0.70, 1.45)
    } else {
        1.0
    }
}

/// Calculate rage update and return result information
#[allow(clippy::too_many_arguments)]
pub(crate) fn calculate_rage_update(
    ghost: &mut GhostSprite,
    ghost_position: &Position,
    q_player: &Query<(&PlayerVitals, &Position, Option<&Hiding>), ActivePlayerFilter>,
    dynamics: &GhostBehaviorDynamics,
    avg_angry: &mut MeanValue,
    difficulty: &Res<CurrentDifficulty>,
    room_topology: &Res<RoomTopology>,
    light_grid: Option<&LightGrid>,
    dt: f32,
    should_debug_log: bool,
) -> RageUpdateResult {
    // Calculate player-induced rage
    let mut total_angry2 = 0.0;
    let mut player_in_room = false;
    let mut players_in_ghost_room = 0usize;
    let mut total_inv_sanity = 0.0;
    let ghost_room = room_topology
        .room_tiles
        .get(&ghost_position.to_board_position());

    const SOUND_RAGE_60HZ_COEFF: f32 = 3000.1 / 60.0;
    for (player_vitals, player_pos, _) in q_player.iter() {
        let sanity = if player_vitals.sanity.is_finite() {
            player_vitals.sanity.clamp(1.0, 100.0)
        } else {
            100.0
        };
        let mean_sound = if player_vitals.mean_sound.is_finite() {
            player_vitals.mean_sound.max(0.0)
        } else {
            0.0
        };
        let health_factor = if player_vitals.health.is_finite() {
            (player_vitals.health / 100.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let inv_sanity = (120.0 - sanity) / 100.0;

        let dist2 = ghost_position.weighted_distance_squared(player_pos)
            / difficulty.0.hunt_provocation_radius()
            * (0.01 + sanity)
            + 0.1
            + sanity / 100.0;

        let angry2 = dist2.recip() * 1_000_000.0 / sanity * mean_sound * health_factor;

        total_angry2 +=
            angry2 * inv_sanity + mean_sound.sqrt() * inv_sanity * SOUND_RAGE_60HZ_COEFF;

        let player_board_position = player_pos.to_board_position();
        if let Some(player_room) = room_topology.room_tiles.get(&player_board_position) {
            player_in_room = true;
            total_inv_sanity += inv_sanity;
            if player_vitals.health > 0.0 && ghost_room == Some(player_room) {
                players_in_ghost_room += 1;
            }
        }
    }

    let ghost_lux = light_grid.and_then(|lg| {
        let bpos = ghost_position.to_board_position();
        let dim = lg.light_field.dim();
        bpos.ndidx_checked(dim)
            .and_then(|idx| lg.light_field.get(idx))
            .map(|field| field.lux)
    });
    let personality_rage_mul = compute_personality_rage_multiplier(
        &ghost.effective_personality(),
        players_in_ghost_room,
        ghost_lux,
    );

    let angry = total_angry2.sqrt();
    let a_f = 1.0 + (avg_angry.avg() * 2.0).powi(2);

    if DEBUG_HUNTS && should_debug_log {
        debug!(
            "[RAGE] angry={:.2}, a_f={:.2}, player_in_room={}, total_inv_sanity={:.2}, calm_time={:.2}",
            angry, a_f, player_in_room, total_inv_sanity, ghost.calm_time_secs
        );
    }

    let rage_before = ghost.rage;

    // Apply rage decay
    ghost.rage /= 1.01_f32.powf(dt / a_f);
    ghost.rage -= dt * 2.0 / a_f;
    if ghost.rage < 0.0 {
        ghost.rage = 0.0;
    }

    if DEBUG_HUNTS && should_debug_log {
        debug!(
            "[RAGE] decay: {:.2} -> {:.2} (delta: {:.2})",
            rage_before,
            ghost.rage,
            ghost.rage - rage_before
        );
    }

    let escalation = hunt_escalation_factor(ghost.hunt_count);

    // Apply rage increases
    if player_in_room {
        let room_rage_increase = dt
            * difficulty.0.ghost_rage_likelihood()
            * 5.2
            * escalation
            * total_inv_sanity
            * personality_rage_mul;
        ghost.rage += room_rage_increase;
        if DEBUG_HUNTS && should_debug_log {
            debug!(
                "[RAGE] room_rage_increase: {:.2} (difficulty={:.2}, escalation={:.2})",
                room_rage_increase,
                difficulty.0.ghost_rage_likelihood(),
                escalation
            );
        }
    }

    let angry_rage_factor = difficulty.0.ghost_rage_likelihood();
    let angry_increase = angry * dt / 10.0 / (1.0 + ghost.calm_time_secs)
        * angry_rage_factor
        * escalation
        * personality_rage_mul;
    ghost.rage += angry_increase;

    if DEBUG_HUNTS && should_debug_log {
        debug!(
            "[RAGE] angry_increase: {:.2} (angry={:.2}, factor={:.2}, escalation={:.2})",
            angry_increase, angry, angry_rage_factor, escalation
        );
    }

    // Update hunting decay
    if ghost.hunt_target {
        ghost.hunting -= dt * 0.2 / difficulty.0.ghost_hunt_duration();
        if ghost.hunting < 0.0 {
            debug!(
                "[HUNT ABORT] Passive hunting decay - hunt would drop below 0 (hunt_duration_factor={:.4})",
                difficulty.0.ghost_hunt_duration()
            );
            ghost.hunting = 0.0;
        }
    }

    avg_angry.push_len(angry, dt);

    // Calculate rage limit with smooth, symmetric modulation across [-1, 1]
    // (0.0 -> 1.0x, +1.0 -> 0.5x, -1.0 -> 2.0x). Non-finite values fall back to 0.0.
    let tendency = if dynamics.rage_tendency_multiplier.is_finite() {
        dynamics.rage_tendency_multiplier.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let rage_limit = 400.0
        * difficulty.0.ghost_rage_likelihood().sqrt()
        * ghost.rage_limit_multiplier
        * 2.0_f32.powf(-tendency);
    ghost.rage_limit = rage_limit;

    // Determine if hunt should be triggered
    let should_trigger_hunt = ghost.rage > rage_limit
        && !ghost.hunt_warning_active
        && !ghost.hunt_target
        && ghost.pre_warning_timer <= 0.0;

    if DEBUG_HUNTS && should_debug_log {
        debug!(
            "[HUNT] should_trigger={}, rage={:.2} > limit={:.2}, warn_active={}, hunt_target={}, pre_warning={:.2}",
            should_trigger_hunt,
            ghost.rage,
            rage_limit,
            ghost.hunt_warning_active,
            ghost.hunt_target,
            ghost.pre_warning_timer
        );
    }

    RageUpdateResult {
        rage_limit,
        should_trigger_hunt,
    }
}

/// Check if hunt should be triggered
pub(crate) fn should_trigger_hunt(_ghost: &GhostSprite, rage_result: &RageUpdateResult) -> bool {
    rage_result.should_trigger_hunt
}

/// Trigger the start of a hunt
pub(crate) fn trigger_hunt_start(
    ghost: &mut GhostSprite,
    _rage_result: &RageUpdateResult,
    difficulty: &Res<CurrentDifficulty>,
    o_ev_ambient_mute: &mut Option<MessageWriter<AmbientSoundMuteEvent>>,
    should_debug_log: bool,
) {
    // Start Pre-Warning Phase (anticipatory audio muting)
    ghost.pre_warning_timer = 3.0;
    ghost.hunt_count = ghost.hunt_count.saturating_add(1);
    ghost.rage_limit_multiplier *= 1.08;

    let prev_rage = ghost.rage;
    ghost.rage /= 1.0 + difficulty.0.ghost_hunt_cooldown();
    let hunt_increment = prev_rage / 50.0 + 5.0;
    ghost.hunting += hunt_increment;

    // Ensure hunts last at least 10 seconds
    ghost.hunting = ghost.hunting.max(10.0);

    if DEBUG_HUNTS && should_debug_log {
        debug!(
            "[HUNT_START] prev_rage={:.2}, hunt_cooldown_factor={:.2}, hunting duration set to {:.2}s",
            prev_rage,
            difficulty.0.ghost_hunt_cooldown(),
            ghost.hunting
        );
    }

    ghost.hunt_warning_active = false;

    // Send anticipatory mute event BEFORE the hunt warning begins
    if let Some(ev_ambient_mute) = o_ev_ambient_mute {
        ev_ambient_mute.write(AmbientSoundMuteEvent::default());
    }
}

/// Determine roar decision based on current state
pub(crate) fn determine_roar_decision(
    ghost: &GhostSprite,
    rage_result: &RageUpdateResult,
    warning_result: &WarningResult,
    last_roar_time: f32,
    _dt: f32,
) -> RoarDecision {
    // Handle warning-triggered roars first
    if warning_result.roar_triggered {
        return RoarDecision {
            roar_type: warning_result.roar_type,
            should_play_now: last_roar_time > 0.2,
            reason: RoarReason::HuntWarningStart,
            time_override: Some(0.2),
        };
    }

    // Check for rage-based roars when not hunting (sparse vocal budget: 40s cooldown, >70% rage limit)
    if ghost.rage > rage_result.rage_limit * 0.7 && ghost.hunting < 1.0 && last_roar_time > 40.0 {
        // Apply rage limit multiplier decay here instead of in main function
        // Note: we can't modify ghost here, so we'll handle this in the main function
        return RoarDecision {
            roar_type: RoarType::Dim,
            should_play_now: true,
            reason: RoarReason::RageBuildup,
            time_override: None,
        };
    }

    // Periodic snore (sparse vocal budget: 90s cooldown so the building holds the calm baseline)
    if last_roar_time > 90.0 {
        return RoarDecision {
            roar_type: RoarType::Snore,
            should_play_now: true,
            reason: RoarReason::PeriodicSnore,
            time_override: None,
        };
    }

    RoarDecision {
        roar_type: RoarType::None,
        should_play_now: false,
        reason: RoarReason::None,
        time_override: None,
    }
}

/// Debug logging for ghost state
pub(crate) fn debug_log_ghost_state(
    ghost: &GhostSprite,
    rage_result: &RageUpdateResult,
    roar_decision: &RoarDecision,
) {
    debug!(
        "Ghost calm time: {:.1}, rage: {:.1}, rage limit: {:.1}, hunting: {:.1}, warn act: {}, warning int: {:.1}, warning timer: {:.1}, roar reason: {:?}",
        ghost.calm_time_secs,
        ghost.rage,
        rage_result.rage_limit,
        ghost.hunting,
        ghost.hunt_warning_active,
        ghost.hunt_warning_intensity,
        ghost.hunt_warning_timer,
        roar_decision.reason
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunt_escalation_factor_starts_peaceful_and_caps_at_six_hunts() {
        assert!((hunt_escalation_factor(0) - 1.0).abs() < 1e-6);
        assert!((hunt_escalation_factor(1) - 1.18).abs() < 1e-6);
        assert!((hunt_escalation_factor(3) - 1.54).abs() < 1e-6);
        assert!((hunt_escalation_factor(6) - 2.08).abs() < 1e-6);
        assert!((hunt_escalation_factor(10) - 2.08).abs() < 1e-6);
    }

    #[test]
    fn full_team_van_calming_decays_rage_and_relaxes_limit() {
        let mut ghost = GhostSprite {
            rage: 300.0,
            rage_limit_multiplier: 1.6,
            hunt_target: false,
            ..Default::default()
        };
        for _ in 0..200 {
            apply_full_team_van_calming(&mut ghost, true, 0.1);
        }
        assert!(
            ghost.rage < 5.0,
            "expected rage < 5.0 after 20s full-team retreat, got {}",
            ghost.rage
        );
        assert!(
            ghost.rage_limit_multiplier < 1.1 && ghost.rage_limit_multiplier >= 1.0,
            "expected rage_limit_multiplier in [1.0, 1.1), got {}",
            ghost.rage_limit_multiplier
        );

        // Floor stays >= 1.0 even after prolonged retreat.
        for _ in 0..2000 {
            apply_full_team_van_calming(&mut ghost, true, 0.1);
        }
        assert!((ghost.rage_limit_multiplier - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn full_team_van_calming_noops_when_player_outside_or_hunting() {
        let mut outside = GhostSprite {
            rage: 250.0,
            rage_limit_multiplier: 1.4,
            hunt_target: false,
            ..Default::default()
        };
        apply_full_team_van_calming(&mut outside, false, 1.0);
        assert_eq!(outside.rage, 250.0);
        assert_eq!(outside.rage_limit_multiplier, 1.4);

        let mut hunting = GhostSprite {
            rage: 250.0,
            rage_limit_multiplier: 1.4,
            hunt_target: true,
            ..Default::default()
        };
        apply_full_team_van_calming(&mut hunting, true, 1.0);
        assert_eq!(hunting.rage, 250.0);
        assert_eq!(hunting.rage_limit_multiplier, 1.4);
        assert!(hunting.hunt_target);
    }

    #[test]
    fn determine_roar_decision_enforces_sparse_vocal_budget() {
        let rage_result = RageUpdateResult {
            rage_limit: 100.0,
            should_trigger_hunt: false,
        };
        let no_warning = WarningResult {
            roar_triggered: false,
            roar_type: RoarType::None,
            hunt_started: false,
        };

        // Rage below 0.7 * rage_limit does not trigger RageBuildup even past 40s.
        let mild_ghost = GhostSprite {
            rage: 60.0,
            hunting: 0.0,
            ..Default::default()
        };
        assert!(matches!(
            determine_roar_decision(&mild_ghost, &rage_result, &no_warning, 50.0, 0.1).reason,
            RoarReason::None
        ));

        // Rage above 0.7 * rage_limit stays silent at 25s cooldown, fires past 40s.
        let tense_ghost = GhostSprite {
            rage: 75.0,
            hunting: 0.0,
            ..Default::default()
        };
        assert!(matches!(
            determine_roar_decision(&tense_ghost, &rage_result, &no_warning, 25.0, 0.1).reason,
            RoarReason::None
        ));
        let d_rage = determine_roar_decision(&tense_ghost, &rage_result, &no_warning, 41.0, 0.1);
        assert!(matches!(d_rage.reason, RoarReason::RageBuildup));
        assert!(matches!(d_rage.roar_type, RoarType::Dim));
        assert!(d_rage.should_play_now);

        // PeriodicSnore stays silent at 60s, fires past 90s.
        assert!(matches!(
            determine_roar_decision(&mild_ghost, &rage_result, &no_warning, 60.0, 0.1).reason,
            RoarReason::None
        ));
        let d_snore = determine_roar_decision(&mild_ghost, &rage_result, &no_warning, 95.0, 0.1);
        assert!(matches!(d_snore.reason, RoarReason::PeriodicSnore));
        assert!(matches!(d_snore.roar_type, RoarType::Snore));
        assert!(d_snore.should_play_now);

        // HuntWarningStart remains immediate and unmistakable.
        let warning = WarningResult {
            roar_triggered: true,
            roar_type: RoarType::Full,
            hunt_started: false,
        };
        let d_warn = determine_roar_decision(&mild_ghost, &rage_result, &warning, 1.0, 0.1);
        assert!(matches!(d_warn.reason, RoarReason::HuntWarningStart));
        assert!(matches!(d_warn.roar_type, RoarType::Full));
        assert!(d_warn.should_play_now);
    }

    fn run_calculate_rage_step(
        ghost: &mut GhostSprite,
        dynamics: &GhostBehaviorDynamics,
        avg_angry: &mut MeanValue,
        difficulty: undifficulty_core::difficulty::Difficulty,
        player_vitals: PlayerVitals,
        dt: f32,
    ) -> RageUpdateResult {
        use bevy::ecs::system::SystemState;

        let mut world = World::new();
        world.insert_resource(CurrentDifficulty::new(difficulty));
        let mut topology = RoomTopology::default();
        let pos = Position::new_i64(5, 5, 0);
        topology
            .room_tiles
            .insert(pos.to_board_position(), "Hallway".to_string());
        world.insert_resource(topology);
        world.spawn((player_vitals, pos));

        type RageSystemState<'w, 's> = SystemState<(
            Query<
                'w,
                's,
                (
                    &'static PlayerVitals,
                    &'static Position,
                    Option<&'static Hiding>,
                ),
                ActivePlayerFilter,
            >,
            Res<'w, CurrentDifficulty>,
            Res<'w, RoomTopology>,
        )>;
        let mut state: RageSystemState<'_, '_> = SystemState::new(&mut world);

        let (q_player, res_diff, res_topo) = state.get(&world);
        calculate_rage_update(
            ghost, &pos, &q_player, dynamics, avg_angry, &res_diff, &res_topo, None, dt, false,
        )
    }

    #[test]
    fn quiet_full_sanity_player_indoors_has_net_negative_rage_rate() {
        let mut ghost = GhostSprite {
            rage: 50.0,
            hunt_count: 0,
            ..Default::default()
        };
        let dynamics = GhostBehaviorDynamics::default();
        let mut avg_angry = MeanValue::default();
        let vitals = PlayerVitals {
            sanity: 100.0,
            mean_sound: 0.0,
            health: 100.0,
            ..Default::default()
        };

        let result = run_calculate_rage_step(
            &mut ghost,
            &dynamics,
            &mut avg_angry,
            undifficulty_core::difficulty::Difficulty::StandardChallenge,
            vitals,
            0.5,
        );

        assert!(
            ghost.rage < 50.0,
            "expected quiet 100%-sanity player on StandardChallenge to have net-negative rage rate, got rage={}",
            ghost.rage
        );
        assert!(!result.should_trigger_hunt);
    }

    #[test]
    fn low_sanity_or_escalated_hunts_produce_net_positive_rage_buildup() {
        let dynamics = GhostBehaviorDynamics::default();

        // Case 1: Low sanity (40%) at hunt_count = 0 produces net-positive rage buildup.
        let mut low_sanity_ghost = GhostSprite {
            rage: 20.0,
            hunt_count: 0,
            ..Default::default()
        };
        let mut avg_angry_low = MeanValue::default();
        let low_sanity_vitals = PlayerVitals {
            sanity: 40.0,
            mean_sound: 0.0,
            health: 100.0,
            ..Default::default()
        };
        run_calculate_rage_step(
            &mut low_sanity_ghost,
            &dynamics,
            &mut avg_angry_low,
            undifficulty_core::difficulty::Difficulty::StandardChallenge,
            low_sanity_vitals,
            0.5,
        );
        assert!(
            low_sanity_ghost.rage > 20.0,
            "expected 40% sanity indoors to build rage, got rage={}",
            low_sanity_ghost.rage
        );

        // Case 2: Even at 100% sanity, escalation after several hunts (6 hunts -> 2.08x) builds rage.
        let mut escalated_ghost = GhostSprite {
            rage: 0.0,
            hunt_count: 6,
            ..Default::default()
        };
        let mut avg_angry_esc = MeanValue::default();
        let full_sanity_vitals = PlayerVitals {
            sanity: 100.0,
            mean_sound: 0.0,
            health: 100.0,
            ..Default::default()
        };
        run_calculate_rage_step(
            &mut escalated_ghost,
            &dynamics,
            &mut avg_angry_esc,
            undifficulty_core::difficulty::Difficulty::StandardChallenge,
            full_sanity_vitals,
            0.5,
        );
        assert!(
            escalated_ghost.rage > 0.0,
            "expected 6-hunt escalation indoors to build rage even at 100% sanity, got rage={}",
            escalated_ghost.rage
        );
    }

    #[test]
    fn rage_limit_is_smoothly_bounded_and_guards_non_finite_inputs() {
        let difficulty = undifficulty_core::difficulty::Difficulty::StandardChallenge;
        let base_limit = 400.0 * difficulty.ghost_rage_likelihood().sqrt();

        let eval_limit = |tendency: f32| {
            let mut ghost = GhostSprite {
                rage_limit_multiplier: 1.0,
                ..Default::default()
            };
            let dynamics = GhostBehaviorDynamics {
                rage_tendency_multiplier: tendency,
                ..Default::default()
            };
            let mut avg_angry = MeanValue::default();
            let vitals = PlayerVitals {
                sanity: 100.0,
                mean_sound: 0.0,
                health: 100.0,
                ..Default::default()
            };
            run_calculate_rage_step(
                &mut ghost,
                &dynamics,
                &mut avg_angry,
                difficulty,
                vitals,
                0.1,
            )
            .rage_limit
        };

        let at_neg = eval_limit(-1.0);
        let at_zero = eval_limit(0.0);
        let at_pos = eval_limit(1.0);

        assert!((at_neg - base_limit * 2.0).abs() < 1e-3);
        assert!((at_zero - base_limit).abs() < 1e-3);
        assert!((at_pos - base_limit * 0.5).abs() < 1e-3);
        assert!(at_neg > at_zero && at_zero > at_pos);

        // Extreme finite values clamp cleanly to [0.5x, 2.0x] with no singularity.
        assert!((eval_limit(-100.0) - base_limit * 2.0).abs() < 1e-3);
        assert!((eval_limit(-1.01) - base_limit * 2.0).abs() < 1e-3);
        assert!((eval_limit(100.0) - base_limit * 0.5).abs() < 1e-3);

        // Non-finite inputs fall back to 0.0 (1.0x base limit).
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let limit = eval_limit(bad);
            assert!(
                limit.is_finite(),
                "expected finite limit for {bad}, got {limit}"
            );
            assert!(
                (limit - base_limit).abs() < 1e-3,
                "expected fallback to base limit {base_limit} for {bad}, got {limit}"
            );
        }
    }

    #[test]
    fn calculate_rage_update_guards_zero_and_nan_vitals_and_is_framerate_independent() {
        let difficulty = undifficulty_core::difficulty::Difficulty::StandardChallenge;
        let dynamics = GhostBehaviorDynamics::default();

        // 1. Zeroed / NaN client-exported PlayerVitals must never poison ghost.rage with NaN.
        for bad_vitals in [
            PlayerVitals {
                sanity: 0.0,
                mean_sound: 0.0,
                health: 100.0,
                ..Default::default()
            },
            PlayerVitals {
                sanity: f32::NAN,
                mean_sound: f32::NAN,
                health: f32::NAN,
                ..Default::default()
            },
        ] {
            let mut ghost = GhostSprite {
                rage: 10.0,
                ..Default::default()
            };
            let mut avg_angry = MeanValue::default();
            run_calculate_rage_step(
                &mut ghost,
                &dynamics,
                &mut avg_angry,
                difficulty,
                bad_vitals,
                1.0 / 60.0,
            );
            assert!(
                ghost.rage.is_finite(),
                "ghost.rage must stay finite for malformed vitals, got {}",
                ghost.rage
            );
        }

        // 2. Identical rage accumulation over 1.0s at 30 Hz, 60 Hz, and 144 Hz.
        let simulate_one_sec = |hz: u32| -> f32 {
            let dt = 1.0 / hz as f32;
            let mut ghost = GhostSprite {
                rage: 0.0,
                calm_time_secs: 0.0,
                ..Default::default()
            };
            let mut avg_angry = MeanValue::default();
            let vitals = PlayerVitals {
                sanity: 60.0,
                mean_sound: 2.5,
                health: 100.0,
                ..Default::default()
            };
            for _ in 0..hz {
                run_calculate_rage_step(
                    &mut ghost,
                    &dynamics,
                    &mut avg_angry,
                    difficulty,
                    vitals.clone(),
                    dt,
                );
            }
            ghost.rage
        };

        let r30 = simulate_one_sec(30);
        let r60 = simulate_one_sec(60);
        let r144 = simulate_one_sec(144);
        assert!(r60 > 1.0, "expected meaningful rage buildup, got {r60}");
        assert!(
            ((r30 - r60) / r60).abs() < 0.02,
            "30 Hz ({r30}) and 60 Hz ({r60}) rage drifted >2%"
        );
        assert!(
            ((r144 - r60) / r60).abs() < 0.02,
            "144 Hz ({r144}) and 60 Hz ({r60}) rage drifted >2%"
        );
    }

    #[test]
    fn handle_warning_phases_ramps_continuously_and_never_skips_hunt_trigger() {
        use bevy::ecs::system::RunSystemOnce;

        fn step_warning(world: &mut World, ghost_ent: Entity, dt: f32) -> WarningResult {
            world
                .run_system_once(
                    move |time: Res<Time>, mut q_ghost: Query<&mut GhostSprite>| {
                        let mut ghost = q_ghost.get_mut(ghost_ent).unwrap();
                        let mut no_mute = None;
                        handle_warning_phases(&mut ghost, dt, &time, &mut no_mute, false)
                    },
                )
                .unwrap()
        }

        let mut world = World::new();
        world.init_resource::<Time>();

        let ghost_ent = world
            .spawn(GhostSprite {
                pre_warning_timer: 3.0,
                hunt_warning_active: false,
                hunt_warning_timer: 0.0,
                hunt_warning_intensity: 0.0,
                hunting: 10.0,
                ..Default::default()
            })
            .id();
        let dt = 1.0 / 60.0;
        let mut prev_intensity = 0.0_f32;
        let mut roar_count = 0u32;
        let mut hunt_count = 0u32;

        for _ in 0..600 {
            let res = step_warning(&mut world, ghost_ent, dt);
            if res.roar_triggered {
                roar_count += 1;
            }
            if res.hunt_started {
                hunt_count += 1;
            }
            let ghost = world.get::<GhostSprite>(ghost_ent).unwrap();
            let step_jump = (ghost.hunt_warning_intensity - prev_intensity).abs();
            assert!(
                step_jump <= 0.05,
                "discontinuity > 0.05 detected: {} -> {} (jump={})",
                prev_intensity,
                ghost.hunt_warning_intensity,
                step_jump
            );
            assert!(
                ghost.hunt_warning_intensity >= prev_intensity - 1e-5,
                "intensity must ramp monotonically: {} -> {}",
                prev_intensity,
                ghost.hunt_warning_intensity
            );
            prev_intensity = ghost.hunt_warning_intensity;
            if ghost.hunt_target {
                break;
            }
        }
        let ghost = world.get::<GhostSprite>(ghost_ent).unwrap();
        assert_eq!(roar_count, 1);
        assert_eq!(hunt_count, 1);
        assert!(ghost.hunt_target);
        assert!((ghost.hunt_warning_intensity - 1.0).abs() < 1e-5);

        // Edge case 1: dt == 0.0 at timer == 0.5 (Solo pause) followed by resume still triggers hunt.
        let paused_ent = world
            .spawn(GhostSprite {
                hunt_warning_active: true,
                hunt_warning_timer: 0.5,
                hunt_warning_intensity: 0.99,
                hunting: 10.0,
                ..Default::default()
            })
            .id();
        let res_pause = step_warning(&mut world, paused_ent, 0.0);
        let paused_ghost = world.get::<GhostSprite>(paused_ent).unwrap();
        assert!(res_pause.hunt_started);
        assert!(paused_ghost.hunt_target);
        assert!(!paused_ghost.hunt_warning_active);

        // Edge case 2: single large dt = 0.8 jumping straight across 0.5 still triggers hunt once.
        let spike_ent = world
            .spawn(GhostSprite {
                hunt_warning_active: true,
                hunt_warning_timer: 0.9,
                hunt_warning_intensity: 0.9,
                hunting: 10.0,
                ..Default::default()
            })
            .id();
        let res_spike = step_warning(&mut world, spike_ent, 0.8);
        let spike_ghost = world.get::<GhostSprite>(spike_ent).unwrap();
        assert!(res_spike.hunt_started);
        assert!(spike_ghost.hunt_target);
        assert!(!spike_ghost.hunt_warning_active);
    }

    #[test]
    fn personality_rage_multiplier_is_strictly_clamped_and_responds_to_light_and_crowds() {
        use unghost_core::types::ghost::personality::GhostTypePersonalityExt;
        use uninvestigation_core::ghost::GhostType;

        let dk = GhostType::BaobhanSith.personality();
        assert!((compute_personality_rage_multiplier(&dk, 1, Some(0.80)) - 1.20).abs() < 1e-5);
        assert!((compute_personality_rage_multiplier(&dk, 1, Some(0.02)) - 0.85).abs() < 1e-5);
        assert!((compute_personality_rage_multiplier(&dk, 1, Some(0.30)) - 1.0).abs() < 1e-5);

        let territorial = GhostType::Gashadokuro.personality();
        let terr_solo = compute_personality_rage_multiplier(&territorial, 1, None);
        let terr_crowd = compute_personality_rage_multiplier(&territorial, 2, None);
        assert!(terr_crowd > terr_solo);
        assert!((0.70..=1.45).contains(&terr_crowd));

        let shy = GhostType::Orla.personality();
        let shy_crowd = compute_personality_rage_multiplier(&shy, 3, None);
        assert!((shy_crowd - 0.78).abs() < 1e-5);

        // Extreme synthetic values still clamp strictly within [0.70, 1.45].
        let extreme_high = GhostPersonality {
            base_rage_buildup_mul: 2.5,
            crowd_rage_mul: 2.5,
            darkness_preference: 1.0,
            ..Default::default()
        };
        assert_eq!(
            compute_personality_rage_multiplier(&extreme_high, 4, Some(1.0)),
            1.45
        );

        let extreme_low = GhostPersonality {
            base_rage_buildup_mul: 0.3,
            crowd_rage_mul: 0.3,
            darkness_preference: 1.0,
            ..Default::default()
        };
        assert_eq!(
            compute_personality_rage_multiplier(&extreme_low, 4, Some(0.0)),
            0.70
        );

        // All 44 ghosts with extreme jitter + light + crowd combinations stay in [0.70, 1.45].
        for ghost in GhostType::all() {
            for seed in [0_u64, 17, 999] {
                let p = ghost.personality().with_jitter(seed);
                for players in [0_usize, 1, 3] {
                    for lux in [None, Some(0.0), Some(0.3), Some(0.9)] {
                        let m = compute_personality_rage_multiplier(&p, players, lux);
                        assert!(
                            (0.70..=1.45).contains(&m),
                            "{ghost:?} seed={seed} players={players} lux={lux:?} gave out-of-bounds rage mul {m}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn calculate_rage_update_modulates_darkness_keeper_by_light_grid() {
        use bevy::ecs::system::SystemState;
        use uninvestigation_core::ghost::GhostType;

        let make_rage_after_step = |lux: f32| -> f32 {
            let mut world = World::new();
            world.insert_resource(CurrentDifficulty::new(
                undifficulty_core::difficulty::Difficulty::StandardChallenge,
            ));
            let pos = Position::new_i64(0, 0, 0);
            let mut topology = RoomTopology::default();
            topology
                .room_tiles
                .insert(pos.to_board_position(), "Study".to_string());
            world.insert_resource(topology);

            let mut lg = LightGrid::default();
            lg.light_field[(0, 0, 0)].lux = lux;

            world.spawn((
                PlayerVitals {
                    sanity: 40.0,
                    mean_sound: 0.0,
                    health: 100.0,
                    ..Default::default()
                },
                pos,
            ));

            type RageState<'w, 's> = SystemState<(
                Query<
                    'w,
                    's,
                    (
                        &'static PlayerVitals,
                        &'static Position,
                        Option<&'static Hiding>,
                    ),
                    ActivePlayerFilter,
                >,
                Res<'w, CurrentDifficulty>,
                Res<'w, RoomTopology>,
            )>;
            let mut state: RageState<'_, '_> = SystemState::new(&mut world);
            let (qp, diff, topo) = state.get(&world);

            let mut ghost = GhostSprite {
                class: GhostType::BaobhanSith,
                rage: 20.0,
                ..Default::default()
            };
            let dynamics = GhostBehaviorDynamics::default();
            let mut avg_angry = MeanValue::default();
            calculate_rage_update(
                &mut ghost,
                &pos,
                &qp,
                &dynamics,
                &mut avg_angry,
                &diff,
                &topo,
                Some(&lg),
                0.5,
                false,
            );
            ghost.rage
        };

        let bright_rage = make_rage_after_step(0.85);
        let dark_rage = make_rage_after_step(0.02);
        assert!(
            bright_rage > dark_rage,
            "expected darkness_keeper in bright light ({bright_rage}) to build more rage than in dark ({dark_rage})"
        );
    }
}
