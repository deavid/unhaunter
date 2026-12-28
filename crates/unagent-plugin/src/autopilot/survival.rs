use crate::autopilot::memory::InvestigatorMemory;
use bevy::prelude::*;
use std::collections::HashMap;
use unspatial_core::position::Position;
use unvitals_core::components::PlayerVitals;

pub(crate) const ASPHYXIA_IMMEDIATE_RETREAT: f32 = 12.0;
pub(crate) const ASPHYXIA_ACUTE_RETREAT: f32 = 11.5;
pub(crate) const ASPHYXIA_CHRONIC_RETREAT: f32 = 9.0;
pub(crate) const ASPHYXIA_RECOVER_IMMEDIATE: f32 = 4.0;
pub(crate) const ASPHYXIA_RECOVER_ACUTE: f32 = 5.0;
pub(crate) const ASPHYXIA_VAN_MAX_RECOVERY_SECS: f32 = 30.0;

pub(crate) const STAMINA_TENSE_RESERVE_PCT: f32 = 60.0;
pub(crate) const MAX_SELECTIVE_LIT_ROOMS: usize = 3;
pub(crate) const DEEP_ROOM_VAN_DIST_TILES: f32 = 13.0;
pub(crate) const NEAR_VAN_EXIT_DIST_TILES: f32 = 11.0;
pub(crate) const SANITY_RECOVERY_THRESHOLD: f32 = 55.0;
pub(crate) const HIDE_QUIET_CLEAR_SECS: f32 = 5.0;
pub(crate) const HIDE_MAX_DURATION_SECS: f32 = 35.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum SurvivalDirective {
    HideAt(Entity, Position),
    FleeToVan(Entity, Position),
    EvadeWithSage(Option<Position>),
    EvadeWithoutHiding(Option<Position>),
    StayHidden,
    DouseGear,
}

/// Snapshot of current sensory, vitals, and spatial cues used by survival triage.
pub(crate) struct SurvivalContext<'a> {
    pub(crate) vitals: Option<&'a PlayerVitals>,
    pub(crate) glitching: bool,
    pub(crate) walkie_hunt_warning: bool,
    pub(crate) full_roar_recent: bool,
    pub(crate) dim_roar_recent: bool,
    pub(crate) taking_hunt_damage: bool,
    pub(crate) walkie_retreat_hint: bool,
    pub(crate) post_hunt_recovery: bool,
    pub(crate) hiding: bool,
    pub(crate) has_ready_or_burning_sage: bool,
    pub(crate) player_pos: Position,
    pub(crate) current_room: Option<&'a str>,
    pub(crate) breach_pos: Option<Position>,
    pub(crate) breach_room: Option<&'a str>,
    pub(crate) hiding_spot_rooms: &'a HashMap<u64, String>,
    pub(crate) now_secs: f64,
}

/// Return `true` when normal non-survival movement should sprint without eroding emergency reserves.
pub(crate) fn should_sprint_for_normal_movement(
    is_tense: bool,
    stamina_pct: f32,
    dist_to_goal: f32,
) -> bool {
    if is_tense {
        false
    } else {
        stamina_pct > STAMINA_TENSE_RESERVE_PCT && dist_to_goal > 2.5
    }
}

/// Return `true` if `room_name` is the safe room or a high-traffic hub/corridor room worth lighting.
pub(crate) fn is_preferred_hub_room(room_name: &str, safe_room: Option<&str>) -> bool {
    if safe_room.is_some_and(|sr| sr.eq_ignore_ascii_case(room_name)) {
        return true;
    }
    let lower = room_name.to_ascii_lowercase();
    [
        "foyer",
        "hall",
        "corridor",
        "entry",
        "lobby",
        "landing",
        "living",
        "stair",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// Decide whether turning on a light switch in `room_name` respects fuse load and breach darkness.
pub(crate) fn should_flip_switch_on(
    room_name: Option<&str>,
    lit_room_count: usize,
    breaker_likely_off: bool,
    breach_room: Option<&str>,
    safe_room: Option<&str>,
) -> bool {
    if breaker_likely_off || lit_room_count >= MAX_SELECTIVE_LIT_ROOMS {
        return false;
    }
    if room_name.is_some() && room_name == breach_room {
        return false;
    }
    room_name.is_some_and(|r| is_preferred_hub_room(r, safe_room)) || lit_room_count == 0
}

/// Return `true` when entering a deep room without a nearby non-breach hiding spot or safe room.
pub(crate) fn needs_escape_scout_before_deep_dwell(
    dist_to_van: f32,
    has_nearby_non_breach_hiding: bool,
    has_safe_room: bool,
    scout_done: bool,
) -> bool {
    !scout_done
        && dist_to_van > DEEP_ROOM_VAN_DIST_TILES
        && !has_nearby_non_breach_hiding
        && !has_safe_room
}

/// Return `true` when `breach_xy` lies directly between `player_xy` and `van_xy`.
pub(crate) fn path_crosses_breach(
    player_xy: Vec2,
    van_xy: Vec2,
    breach_xy: Option<Vec2>,
) -> bool {
    let Some(b) = breach_xy else {
        return false;
    };
    let seg = van_xy - player_xy;
    let len_sq = seg.length_squared();
    if len_sq <= 1e-4 {
        return false;
    }
    let t = (b - player_xy).dot(seg) / len_sq;
    if !(0.05..0.95).contains(&t) {
        return false;
    }
    let proj = player_xy + seg * t;
    (b - proj).length() <= 3.5
}

/// Return `true` while hiding should continue until quiet threshold or max safety cap.
pub(crate) fn should_stay_hidden(secs_since_last_hunt_cue: f32, total_hide_secs: f32) -> bool {
    total_hide_secs < HIDE_MAX_DURATION_SECS && secs_since_last_hunt_cue < HIDE_QUIET_CLEAR_SECS
}

/// Return `true` when Van recovery has cleared sufficiently to re-enter the house.
pub(crate) fn is_van_recovery_complete(
    recovering_from_asphyxia: bool,
    asphyxia_immediate: f32,
    asphyxia_acute: f32,
    quiet_elapsed_secs: f64,
    sanity: f32,
    in_truck_recovery_secs: f32,
) -> bool {
    if recovering_from_asphyxia {
        (asphyxia_immediate < ASPHYXIA_RECOVER_IMMEDIATE
            && asphyxia_acute < ASPHYXIA_RECOVER_ACUTE
            && quiet_elapsed_secs > 5.0)
            || in_truck_recovery_secs >= ASPHYXIA_VAN_MAX_RECOVERY_SECS
    } else {
        (quiet_elapsed_secs > 10.0 && sanity >= 70.0) || in_truck_recovery_secs >= 18.0
    }
}

fn compute_escape_target(ctx: &SurvivalContext<'_>, memory: &InvestigatorMemory) -> Option<Position> {
    let player_xy = Vec2::new(ctx.player_pos.x, ctx.player_pos.y);
    let breach_xy = ctx.breach_pos.map(|p| Vec2::new(p.x, p.y));

    if let Some((_, van_pos)) = memory.known_van_entry {
        let van_xy = Vec2::new(van_pos.x, van_pos.y);
        if !path_crosses_breach(player_xy, van_xy, breach_xy) {
            return Some(van_pos);
        }
    }

    if let Some(sr) = memory.safe_room.as_deref()
        && Some(sr) != ctx.breach_room
        && let Some(sr_mem) = memory.visited_rooms.get(sr)
    {
        return Some(sr_mem.anchor_pos);
    }

    if let Some(bxy) = breach_xy {
        let away = (player_xy - bxy).normalize_or_zero();
        if away != Vec2::ZERO {
            return Some(Position {
                x: ctx.player_pos.x + away.x * 8.0,
                y: ctx.player_pos.y + away.y * 8.0,
                z: ctx.player_pos.z,
                visual_priority: 0.0,
            });
        }
    }

    memory.known_van_entry.map(|(_, p)| p)
}

fn pick_best_hiding_spot<'a>(
    ctx: &SurvivalContext<'_>,
    memory: &'a InvestigatorMemory,
    allow_breach_room: bool,
) -> Option<&'a crate::autopilot::memory::KnownObject> {
    let cur_z = ctx.player_pos.z.round() as i32;
    memory
        .known_hiding_spots
        .values()
        .filter(|s| !memory.is_blacklisted(s.entity_bits, ctx.now_secs))
        .filter(|s| {
            let in_breach = ctx.breach_room.is_some()
                && ctx
                    .hiding_spot_rooms
                    .get(&s.entity_bits)
                    .map(String::as_str)
                    == ctx.breach_room;
            allow_breach_room || !in_breach
        })
        .min_by(|a, b| {
            let key = |s: &crate::autopilot::memory::KnownObject| {
                let in_breach = ctx.breach_room.is_some()
                    && ctx
                        .hiding_spot_rooms
                        .get(&s.entity_bits)
                        .map(String::as_str)
                        == ctx.breach_room;
                let too_close_to_breach = ctx
                    .breach_pos
                    .is_some_and(|bp| s.pos.distance(&bp) < 3.0);
                let diff_floor = s.pos.z.round() as i32 != cur_z;
                let dist = ctx.player_pos.distance_zf(&s.pos, 6.0);
                (in_breach, too_close_to_breach, diff_floor, dist)
            };
            let ka = key(a);
            let kb = key(b);
            (ka.0, ka.1, ka.2)
                .cmp(&(kb.0, kb.1, kb.2))
                .then_with(|| ka.3.total_cmp(&kb.3))
        })
}

/// Evaluate immediate threats and return an overriding survival directive if needed.
pub(crate) fn evaluate_survival(
    ctx: &SurvivalContext<'_>,
    memory: &mut InvestigatorMemory,
) -> Option<(String, SurvivalDirective)> {
    let low_sanity_or_in_breach = ctx
        .vitals
        .is_some_and(|v| v.sanity < SANITY_RECOVERY_THRESHOLD)
        || (ctx.current_room.is_some() && ctx.current_room == ctx.breach_room);
    let active_hunt_cue = ctx.glitching
        || ctx.walkie_hunt_warning
        || ctx.full_roar_recent
        || (ctx.taking_hunt_damage
            && (ctx.dim_roar_recent
                || ctx.glitching
                || ctx.walkie_hunt_warning
                || ctx.full_roar_recent))
        || (ctx.dim_roar_recent && low_sanity_or_in_breach);
    let hunt_or_warning = active_hunt_cue || ctx.dim_roar_recent;

    let asphyxia_crit = ctx.vitals.is_some_and(|v| {
        v.asphyxia_immediate >= ASPHYXIA_IMMEDIATE_RETREAT
            || v.asphyxia_acute >= ASPHYXIA_ACUTE_RETREAT
            || v.asphyxia_chronic >= ASPHYXIA_CHRONIC_RETREAT
    });
    let health_crit = ctx.vitals.is_some_and(|v| v.health < 55.0);
    let sanity_low = ctx
        .vitals
        .is_some_and(|v| v.sanity < SANITY_RECOVERY_THRESHOLD);

    let reason = if ctx.taking_hunt_damage && hunt_or_warning {
        "hunt_damage_evasion"
    } else if ctx.glitching {
        "electronic_glitch"
    } else if ctx.walkie_hunt_warning {
        "walkie_hunt_warning"
    } else if ctx.full_roar_recent {
        "ghost_roar_hunt"
    } else if ctx.dim_roar_recent {
        "ghost_early_warning"
    } else if asphyxia_crit {
        "high_asphyxia"
    } else if health_crit {
        "critical_health"
    } else if ctx.walkie_retreat_hint && memory.known_van_entry.is_some() {
        "walkie_wellbeing_retreat"
    } else if sanity_low {
        "low_sanity_recovery"
    } else if ctx.post_hunt_recovery {
        "post_hunt_recovery"
    } else {
        return None;
    };

    memory.push_danger_event(reason);

    if ctx.hiding && hunt_or_warning {
        return Some((reason.to_string(), SurvivalDirective::StayHidden));
    }

    // Case C: Already taking hunt damage / cornered during hunt -> Sage or direct LoS break.
    if ctx.taking_hunt_damage && hunt_or_warning {
        let escape_pos = compute_escape_target(ctx, memory);
        let directive = if ctx.has_ready_or_burning_sage {
            SurvivalDirective::EvadeWithSage(escape_pos)
        } else {
            SurvivalDirective::EvadeWithoutHiding(escape_pos)
        };
        return Some((reason.to_string(), directive));
    }

    // Case A & Case B: Hunt or early-warning triage.
    if hunt_or_warning {
        let player_xy = Vec2::new(ctx.player_pos.x, ctx.player_pos.y);
        let breach_xy = ctx.breach_pos.map(|p| Vec2::new(p.x, p.y));

        // Case A: Near exit & clear path to Van.
        if let Some((van_ent, van_pos)) = memory.known_van_entry {
            let van_dist = ctx.player_pos.distance_zf(&van_pos, 6.0);
            let van_xy = Vec2::new(van_pos.x, van_pos.y);
            if van_dist <= NEAR_VAN_EXIT_DIST_TILES
                && !path_crosses_breach(player_xy, van_xy, breach_xy)
            {
                return Some((
                    reason.to_string(),
                    SurvivalDirective::FleeToVan(van_ent, van_pos),
                ));
            }
        }

        // Case B: Deep indoors -> non-breach hiding spot, else safe room, else Van, else DouseGear.
        if let Some(spot) = pick_best_hiding_spot(ctx, memory, false) {
            return Some((
                reason.to_string(),
                SurvivalDirective::HideAt(spot.entity, spot.pos),
            ));
        }

        if let Some(sr) = memory.safe_room.as_deref()
            && Some(sr) != ctx.breach_room
            && let Some(sr_mem) = memory.visited_rooms.get(sr)
        {
            return Some((
                reason.to_string(),
                SurvivalDirective::EvadeWithoutHiding(Some(sr_mem.anchor_pos)),
            ));
        }

        if let Some((van_ent, van_pos)) = memory.known_van_entry {
            return Some((
                reason.to_string(),
                SurvivalDirective::FleeToVan(van_ent, van_pos),
            ));
        }

        if let Some(spot) = pick_best_hiding_spot(ctx, memory, true) {
            return Some((
                reason.to_string(),
                SurvivalDirective::HideAt(spot.entity, spot.pos),
            ));
        }

        return Some((reason.to_string(), SurvivalDirective::DouseGear));
    }

    // Non-hunt recovery (asphyxia / health < 55 / sanity < 55 / post_hunt_recovery / walkie hint).
    if let Some((van_ent, van_pos)) = memory.known_van_entry {
        return Some((
            reason.to_string(),
            SurvivalDirective::FleeToVan(van_ent, van_pos),
        ));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autopilot::memory::{KnownObject, RoomMemory};

    fn base_ctx<'a>(
        vitals: Option<&'a PlayerVitals>,
        hiding_spot_rooms: &'a HashMap<u64, String>,
    ) -> SurvivalContext<'a> {
        SurvivalContext {
            vitals,
            glitching: false,
            walkie_hunt_warning: false,
            full_roar_recent: false,
            dim_roar_recent: false,
            taking_hunt_damage: false,
            walkie_retreat_hint: false,
            post_hunt_recovery: false,
            hiding: false,
            has_ready_or_burning_sage: false,
            player_pos: Position::new_i64(10, 10, 0),
            current_room: None,
            breach_pos: None,
            breach_room: None,
            hiding_spot_rooms,
            now_secs: 10.0,
        }
    }

    #[test]
    fn asphyxia_thresholds_and_van_recovery_hysteresis() {
        let mut mem = InvestigatorMemory::default();
        let van_ent = Entity::from_bits(77);
        let van_pos = Position::new_i64(0, 0, 0);
        mem.known_van_entry = Some((van_ent, van_pos));
        let spot_rooms = HashMap::new();

        // Mild/moderate miasma (7.88 acute, 9.8 immediate) does NOT trigger retreat.
        let moderate_vitals = PlayerVitals {
            health: 85.0,
            asphyxia_immediate: 9.8,
            asphyxia_acute: 7.88,
            asphyxia_chronic: 4.5,
            ..Default::default()
        };
        assert!(evaluate_survival(&base_ctx(Some(&moderate_vitals), &spot_rooms), &mut mem).is_none());

        // High immediate (12.5), acute (11.5), or chronic (9.0) DO trigger high_asphyxia FleeToVan.
        for (imm, acute, chronic) in [(12.5, 0.0, 0.0), (0.0, 11.5, 0.0), (0.0, 0.0, 9.0)] {
            let crit_vitals = PlayerVitals {
                health: 85.0,
                asphyxia_immediate: imm,
                asphyxia_acute: acute,
                asphyxia_chronic: chronic,
                ..Default::default()
            };
            match evaluate_survival(&base_ctx(Some(&crit_vitals), &spot_rooms), &mut mem) {
                Some((reason, SurvivalDirective::FleeToVan(e, p))) => {
                    assert_eq!(reason, "high_asphyxia");
                    assert_eq!(e, van_ent);
                    assert_eq!(p, van_pos);
                }
                _ => panic!("expected FleeToVan for ({imm}, {acute}, {chronic})"),
            }
        }

        // Van recovery hysteresis holds until imm < 4.0 && acute < 5.0 (with >5s quiet) or 30s cap.
        assert!(!is_van_recovery_complete(true, 4.0, 3.0, 8.0, 90.0, 10.0));
        assert!(!is_van_recovery_complete(true, 2.0, 5.0, 8.0, 90.0, 10.0));
        assert!(!is_van_recovery_complete(true, 2.0, 3.0, 4.0, 90.0, 10.0));
        assert!(is_van_recovery_complete(true, 3.9, 4.9, 5.1, 60.0, 6.0));
        assert!(is_van_recovery_complete(true, 8.0, 7.0, 2.0, 60.0, 30.0));
    }

    #[test]
    fn calm_low_asphyxia_does_not_trigger_retreat() {
        let mut mem = InvestigatorMemory {
            known_van_entry: Some((Entity::from_bits(77), Position::new_i64(0, 0, 0))),
            ..Default::default()
        };

        let vitals = PlayerVitals {
            health: 90.0,
            asphyxia_immediate: 3.0,
            asphyxia_acute: 2.5,
            asphyxia_chronic: 1.0,
            ..Default::default()
        };
        let spot_rooms = HashMap::new();
        let ctx = base_ctx(Some(&vitals), &spot_rooms);

        let res = evaluate_survival(&ctx, &mut mem);
        assert!(res.is_none());
    }

    #[test]
    fn walkie_retreat_hint_triggers_van_retreat() {
        let mut mem = InvestigatorMemory::default();
        let van_ent = Entity::from_bits(88);
        let van_pos = Position::new_i64(1, 2, 0);
        mem.known_van_entry = Some((van_ent, van_pos));

        let vitals = PlayerVitals {
            health: 80.0,
            sanity: 40.0,
            ..Default::default()
        };
        let spot_rooms = HashMap::new();
        let mut ctx = base_ctx(Some(&vitals), &spot_rooms);
        ctx.walkie_retreat_hint = true;
        ctx.now_secs = 15.0;

        let res = evaluate_survival(&ctx, &mut mem);
        match res {
            Some((reason, SurvivalDirective::FleeToVan(e, p))) => {
                assert_eq!(reason, "walkie_wellbeing_retreat");
                assert_eq!(e, van_ent);
                assert_eq!(p, van_pos);
            }
            _ => panic!("expected FleeToVan for walkie_wellbeing_retreat"),
        }
    }

    #[test]
    fn stamina_discipline_sprints_when_calm_and_conserves_when_tense() {
        assert!(should_sprint_for_normal_movement(false, 85.0, 5.0));
        assert!(should_sprint_for_normal_movement(false, 61.0, 3.0));
        assert!(!should_sprint_for_normal_movement(false, 60.0, 10.0));
        assert!(!should_sprint_for_normal_movement(false, 40.0, 10.0));
        assert!(!should_sprint_for_normal_movement(false, 90.0, 2.5));
        assert!(!should_sprint_for_normal_movement(true, 100.0, 12.0));
    }

    #[test]
    fn selective_lighting_caps_lit_rooms_and_respects_breaker_off() {
        // Preferred hub & safe rooms allowed up to 3 lit rooms, refused at 4th.
        assert!(should_flip_switch_on(
            Some("Main Hall"),
            0,
            false,
            Some("Kitchen"),
            Some("Bedroom"),
        ));
        assert!(should_flip_switch_on(
            Some("Foyer"),
            2,
            false,
            Some("Kitchen"),
            None,
        ));
        assert!(should_flip_switch_on(
            Some("Bedroom"),
            2,
            false,
            Some("Kitchen"),
            Some("Bedroom"),
        ));
        assert!(!should_flip_switch_on(
            Some("Main Hall"),
            3,
            false,
            Some("Kitchen"),
            None,
        ));

        // Breach room refused even when 0 rooms are lit.
        assert!(!should_flip_switch_on(
            Some("Kitchen"),
            0,
            false,
            Some("Kitchen"),
            None,
        ));

        // Non-hub room allowed only as 1st anchor light (lit_room_count == 0).
        assert!(should_flip_switch_on(
            Some("Storage"),
            0,
            false,
            Some("Kitchen"),
            None,
        ));
        assert!(!should_flip_switch_on(
            Some("Storage"),
            1,
            false,
            Some("Kitchen"),
            None,
        ));

        // Breaker likely off refuses all switches.
        assert!(!should_flip_switch_on(
            Some("Main Hall"),
            0,
            true,
            Some("Kitchen"),
            None,
        ));
    }

    #[test]
    fn hunt_triage_routes_near_exit_to_van_and_deep_indoors_to_non_breach_hide() {
        let vitals = PlayerVitals {
            health: 95.0,
            sanity: 85.0,
            ..Default::default()
        };

        let van_ent = Entity::from_bits(10);
        let van_pos = Position::new_i64(0, 0, 0);
        let breach_spot_ent = Entity::from_bits(101);
        let safe_spot_ent = Entity::from_bits(102);

        let mut spot_rooms = HashMap::new();
        spot_rooms.insert(breach_spot_ent.to_bits(), "Kitchen".to_string());
        spot_rooms.insert(safe_spot_ent.to_bits(), "Hallway".to_string());

        let mut mem = InvestigatorMemory {
            known_van_entry: Some((van_ent, van_pos)),
            safe_room: Some("Hallway".to_string()),
            ..Default::default()
        };
        mem.known_hiding_spots.insert(
            breach_spot_ent.to_bits(),
            KnownObject {
                entity_bits: breach_spot_ent.to_bits(),
                entity: breach_spot_ent,
                pos: Position::new_i64(19, 0, 0),
                kind: "hiding_spot".to_string(),
                is_open: None,
                is_on: None,
                stair_offset: None,
                orientation: None,
            },
        );
        mem.known_hiding_spots.insert(
            safe_spot_ent.to_bits(),
            KnownObject {
                entity_bits: safe_spot_ent.to_bits(),
                entity: safe_spot_ent,
                pos: Position::new_i64(10, 8, 0),
                kind: "hiding_spot".to_string(),
                is_open: None,
                is_on: None,
                stair_offset: None,
                orientation: None,
            },
        );
        mem.visited_rooms.insert(
            "Hallway".to_string(),
            RoomMemory {
                name: "Hallway".to_string(),
                visits: 1,
                dwell_secs: 4.0,
                min_temp_c: None,
                max_temp_c: None,
                max_emf: None,
                glitch_seen: false,
                non_orb_evidence_seen: false,
                anchor_pos: Position::new_i64(10, 8, 0),
            },
        );

        // 1. Near exit (8.0 tiles from Van), breach behind player at (12, 0) -> FleeToVan.
        let mut ctx = base_ctx(Some(&vitals), &spot_rooms);
        ctx.player_pos = Position::new_i64(8, 0, 0);
        ctx.breach_pos = Some(Position::new_i64(12, 0, 0));
        ctx.breach_room = Some("Kitchen");
        ctx.full_roar_recent = true;
        match evaluate_survival(&ctx, &mut mem) {
            Some((_, SurvivalDirective::FleeToVan(e, _))) => assert_eq!(e, van_ent),
            other => panic!("expected FleeToVan when near exit and clear, got {other:?}"),
        }

        // 2. Near exit (8.0 tiles from Van), breach directly blocks path at (4, 0) -> HideAt non-breach.
        ctx.breach_pos = Some(Position::new_i64(4, 0, 0));
        match evaluate_survival(&ctx, &mut mem) {
            Some((_, SurvivalDirective::HideAt(e, _))) => assert_eq!(e, safe_spot_ent),
            other => panic!("expected HideAt non-breach when breach blocks Van, got {other:?}"),
        }

        // 3. Deep indoors (20.0 tiles from Van) -> HideAt strictly chooses non-breach spot
        //    even though breach-room spot at (19, 0) is only 1 tile away!
        ctx.player_pos = Position::new_i64(20, 0, 0);
        ctx.breach_pos = Some(Position::new_i64(20, 1, 0));
        match evaluate_survival(&ctx, &mut mem) {
            Some((_, SurvivalDirective::HideAt(e, _))) => assert_eq!(e, safe_spot_ent),
            other => panic!("expected non-breach HideAt deep indoors, got {other:?}"),
        }

        // 4. Taking hunt damage with ready Sage -> EvadeWithSage (do NOT hide in front of ghost).
        ctx.taking_hunt_damage = true;
        ctx.has_ready_or_burning_sage = true;
        match evaluate_survival(&ctx, &mut mem) {
            Some((_, SurvivalDirective::EvadeWithSage(_))) => {}
            other => panic!("expected EvadeWithSage on hunt damage with Sage, got {other:?}"),
        }

        // 5. Taking hunt damage without Sage -> EvadeWithoutHiding (do NOT hide in front of ghost).
        ctx.has_ready_or_burning_sage = false;
        match evaluate_survival(&ctx, &mut mem) {
            Some((_, SurvivalDirective::EvadeWithoutHiding(_))) => {}
            other => panic!("expected EvadeWithoutHiding on hunt damage without Sage, got {other:?}"),
        }
    }

    #[test]
    fn hide_hold_timer_stays_hidden_until_quiet_five_seconds_with_safety_cap() {
        assert!(should_stay_hidden(4.9, 10.0));
        assert!(!should_stay_hidden(5.1, 10.0));
        assert!(!should_stay_hidden(0.5, 35.0));
        assert!(!should_stay_hidden(0.0, 35.5));
    }

    #[test]
    fn post_hunt_and_low_sanity_below_55_rotate_to_van() {
        let van_ent = Entity::from_bits(99);
        let van_pos = Position::new_i64(0, 0, 0);
        let mut mem = InvestigatorMemory {
            known_van_entry: Some((van_ent, van_pos)),
            ..Default::default()
        };
        let spot_rooms = HashMap::new();

        let low_sanity = PlayerVitals {
            health: 90.0,
            sanity: 50.0,
            ..Default::default()
        };
        let ctx_low = base_ctx(Some(&low_sanity), &spot_rooms);
        match evaluate_survival(&ctx_low, &mut mem) {
            Some((reason, SurvivalDirective::FleeToVan(e, _))) => {
                assert_eq!(reason, "low_sanity_recovery");
                assert_eq!(e, van_ent);
            }
            other => panic!("expected FleeToVan for low sanity < 55, got {other:?}"),
        }

        let healthy = PlayerVitals {
            health: 90.0,
            sanity: 85.0,
            ..Default::default()
        };
        let mut ctx_post = base_ctx(Some(&healthy), &spot_rooms);
        ctx_post.post_hunt_recovery = true;
        match evaluate_survival(&ctx_post, &mut mem) {
            Some((reason, SurvivalDirective::FleeToVan(e, _))) => {
                assert_eq!(reason, "post_hunt_recovery");
                assert_eq!(e, van_ent);
            }
            other => panic!("expected FleeToVan for post_hunt_recovery, got {other:?}"),
        }
    }
}
