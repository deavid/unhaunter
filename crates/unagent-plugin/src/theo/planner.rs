//! Declarative P0–P3 GOAP Director & Skill Planner for Theo v3.
//!
//! Pure deterministic Rust module with zero Bevy queries, systems, or world
//! resources. Given an immutable [`PlannerSnapshot`] built from `WorldBelief`,
//! `ArchitecturalBlueprint`, and current vitals/inventory, [`decide_next_plan`]
//! produces a single active [`SkillRequest`] alongside optional opportunistic
//! P2/P3 intents to satisfy in passing.

use ungear_core::types::gear::kind::GearKind;
use uninvestigation_core::evidence::Evidence;

/// Default maximum number of exploratory roams before falling back to full sweeps.
pub const DEFAULT_MAX_ROAMS: u32 = 4;

/// Maximum Van distance (in tiles) considered a clear close exit during a hunt.
pub const CLEAR_EXIT_MAX_DIST_TILES: f32 = 11.0;

/// Immediate asphyxia threshold triggering an emergency Van retreat.
pub const ASPHYXIA_IMMEDIATE_RETREAT: f32 = 12.0;

/// Acute asphyxia threshold triggering an emergency Van retreat.
pub const ASPHYXIA_ACUTE_RETREAT: f32 = 11.5;

/// Chronic asphyxia threshold triggering an emergency Van retreat.
pub const ASPHYXIA_CHRONIC_RETREAT: f32 = 9.0;

/// Sanity percentage below which Theo retreats to the Van to recover.
pub const LOW_SANITY_RETREAT: f32 = 45.0;

/// Minimum active field work time (seconds) after exiting Van recovery before normal
/// low-sanity retreat can trigger again (critical sanity / low HP / asphyxia still preempt).
pub const MIN_FIELD_WORK_SECS: f32 = 120.0;

/// Exit threshold for sanity recovery inside the Van (hysteresis: Trigger != Exit).
pub const SANITY_RECOVERY_TARGET: f32 = 85.0;

/// Primary investigation tool battery level (`<= 5%`) triggering return-to-Van recharge.
pub const LOW_BATTERY_RETREAT_TOOL: f32 = 0.05;

/// Fleet-wide battery threshold (`< 15%` across all carried tools) triggering return-to-Van recharge.
pub const LOW_BATTERY_ALL_TOOLS: f32 = 0.15;

/// Exit threshold for battery recovery inside the Van (hysteresis: Trigger != Exit).
pub const BATTERY_RECOVERY_TARGET: f32 = 0.85;

/// Cooldown after a capped battery-recovery exit (e.g. `VanDark` blackout) so Theo
/// doesn't immediately ping-pong back into the Van while tools remain depleted.
pub const BATTERY_RETREAT_COOLDOWN_SECS: f32 = 30.0;

/// Health percentage below which Theo retreats to the Van to recover.
pub const LOW_HEALTH_RETREAT: f32 = 50.0;

/// Exit threshold for health recovery inside the Van (hysteresis: Trigger != Exit).
pub const HEALTH_RECOVERY_TARGET: f32 = 85.0;

/// Minimum intentional stay (seconds) inside the Van for any recovery visit.
pub const MIN_VAN_RECOVERY_STAY_SECS: f32 = 8.0;

/// Safety cap (seconds) for any recovery visit in case regeneration stalls.
pub const MAX_VAN_RECOVERY_SECS: f32 = 45.0;

/// Cooldown (seconds) after hitting `MAX_VAN_RECOVERY_SECS` on `LowHealth` so Theo
/// doesn't immediately loop back into the Van while `health < LOW_HEALTH_RETREAT`.
pub const HEALTH_RETREAT_COOLDOWN_SECS: f32 = 30.0;

/// Minimum health required to stand ground and spray during `BaitAndExpel`.
pub const BAIT_STAND_GROUND_MIN_HEALTH: f32 = 50.0;

/// Critical sanity threshold below which even `BaitAndExpel` yields to Van recovery.
pub const BAIT_FATAL_SANITY: f32 = 20.0;

/// Maximum number of transit-spine hub rooms kept lit simultaneously.
pub const MAX_LIT_HUB_ROOMS: usize = 3;

/// Maximum detour distance (in tiles) allowed to flip the breaker on during Roam 1.
pub const BREAKER_OPPORTUNISTIC_DETOUR_TILES: f32 = 3.0;

/// Maximum detour distance (in tiles) allowed to flip a transit-spine hub light on.
pub const HUB_LIGHT_OPPORTUNISTIC_DETOUR_TILES: f32 = 2.5;

/// Goal priority tier in the declarative GOAP hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    P0Survival,
    P1Mission,
    P2TacticalEnabler,
    P3Opportunistic,
}

/// Immediate survival action chosen during an active hunt or hunt warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HuntTriage {
    FleeToVan,
    DouseAndHide { spot_room: String },
    PopSageAndDribble,
}

/// Reason for retreating to or remaining inside the Van for recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VanRecoveryReason {
    HuntSurvived,
    LowSanity,
    LowHealth,
    HighAsphyxia,
    TeammateRegroup,
    LowBattery,
}

/// Strategic intent behind an exploratory roam pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoamPurpose {
    Baseline,
    ContrastRefinement,
}

/// Single active skill selected by the GOAP Director for execution.
#[derive(Debug, Clone, PartialEq)]
pub enum SkillRequest {
    PackKit,
    ExecuteRoam {
        roam_idx: u32,
        target_rooms: Vec<String>,
        purpose: RoamPurpose,
    },
    StageTool {
        tool: GearKind,
        room: String,
        requires_dark: bool,
    },
    ObserveBreach {
        room: String,
        duration_secs: f32,
    },
    LocateAndMoveHauntedObjects {
        breach_room: String,
    },
    ScanGhostEvidence {
        room: String,
        target_evidences: Vec<Evidence>,
    },
    CraftRepellent {
        ghost_name: String,
    },
    BaitAndExpel {
        breach_room: String,
    },
    SurviveHunt {
        triage: HuntTriage,
    },
    RecoverInVan {
        reason: VanRecoveryReason,
    },
    ReturnToVanAndEnd,
}

/// Non-blocking P2/P3 intent that may be satisfied in passing during P1 travel.
#[derive(Debug, Clone, PartialEq)]
pub enum OpportunisticIntent {
    TurnBreakerOn { max_detour_tiles: f32 },
    TurnHubLightOn { room: String, max_detour_tiles: f32 },
    BookmarkHidingSpot,
}

/// Pure, immutable planner input snapshot capturing current belief, vitals, and progress.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannerSnapshot {
    pub equipped: bool,
    pub ghost_expelled: bool,
    pub deduced_ghost: Option<String>,
    pub has_usable_repellent: bool,
    pub can_craft_repellent: bool,
    pub repellent_exhausted: bool,
    pub hunt_active_or_warning: bool,
    pub taking_hunt_damage: bool,
    pub has_sage_ready: bool,
    pub dist_to_van_tiles: f32,
    pub path_to_van_crosses_breach: bool,
    pub has_non_breach_hiding_spot: Option<String>,
    pub health: f32,
    pub sanity: f32,
    pub asphyxia_immediate: f32,
    pub asphyxia_acute: f32,
    pub asphyxia_chronic: f32,
    pub in_truck: bool,
    pub post_hunt_recovery_pending: bool,
    pub teammate_regroup_requested: bool,
    pub breach_room: Option<String>,
    pub roams_completed: u32,
    pub max_roams: u32,
    pub top_20_rooms: Vec<String>,
    pub all_roam_rooms: Vec<String>,
    pub current_roam_in_progress: Option<SkillRequest>,
    pub next_unstaged_tool: Option<(GearKind, bool)>,
    pub remaining_discriminating_evidences: Vec<Evidence>,
    pub ghost_contained: Option<bool>,
    pub haunted_herding_done: bool,
    pub is_large_map: bool,
    pub breaker_likely_off: bool,
    pub transit_spine_rooms: Vec<String>,
    pub lit_hub_rooms: Vec<String>,
    pub suppressed_light_rooms: Vec<String>,
    /// True while Emma (the Walkie-Talkie Lady) is actively speaking.
    pub walkie_active: bool,
    /// Difficulty-scoped tool allow-list; empty means allow all tools.
    pub available_tools: Vec<GearKind>,
    /// True when actively expelling or within close same-floor range of the ghost.
    pub hunt_near_ghost_or_expelling: bool,
    /// True during post-Van-recovery cooldown so asphyxia plateaus do not immediately re-trap Theo.
    pub asphyxia_cooldown_active: bool,
    /// True during the 2-minute active field stint after exiting Van recovery so normal
    /// low-sanity retreat cannot yo-yo Theo straight back to the Van.
    pub sanity_retreat_cooldown_active: bool,
    /// True once an asphyxia retreat began until Van recovery completes (hysteresis against 12.0 thrash).
    pub asphyxia_recovery_pending: bool,
    /// True once a low-sanity retreat began until sanity recovers to `SANITY_RECOVERY_TARGET`.
    pub sanity_recovery_pending: bool,
    /// True once a low-health retreat began until health recovers to `HEALTH_RECOVERY_TARGET`.
    pub health_recovery_pending: bool,
    /// True during post-cap cooldown so exiting Van with `health < LOW_HEALTH_RETREAT` doesn't loop.
    pub health_retreat_cooldown_active: bool,
    /// True when any primary investigation tool is depleted (`<= 5%`) or all carried tools `< 15%`.
    pub low_battery_needs_recharge: bool,
    /// True once a low-battery return-to-Van started until tools recharge to `BATTERY_RECOVERY_TARGET`.
    pub battery_recovery_pending: bool,
    /// True during post-cap cooldown so exiting Van with depleted tools doesn't loop.
    pub battery_retreat_cooldown_active: bool,
    /// True while Theo is physically holding a hauled object (`PlayerGear.held_item.is_some()`).
    pub has_held_item: bool,
}

impl Default for PlannerSnapshot {
    fn default() -> Self {
        Self {
            equipped: false,
            ghost_expelled: false,
            deduced_ghost: None,
            has_usable_repellent: false,
            can_craft_repellent: false,
            repellent_exhausted: false,
            hunt_active_or_warning: false,
            taking_hunt_damage: false,
            has_sage_ready: false,
            dist_to_van_tiles: 0.0,
            path_to_van_crosses_breach: false,
            has_non_breach_hiding_spot: None,
            health: 100.0,
            sanity: 100.0,
            asphyxia_immediate: 0.0,
            asphyxia_acute: 0.0,
            asphyxia_chronic: 0.0,
            in_truck: false,
            post_hunt_recovery_pending: false,
            teammate_regroup_requested: false,
            breach_room: None,
            roams_completed: 0,
            max_roams: DEFAULT_MAX_ROAMS,
            top_20_rooms: Vec::new(),
            all_roam_rooms: Vec::new(),
            current_roam_in_progress: None,
            next_unstaged_tool: None,
            remaining_discriminating_evidences: Vec::new(),
            ghost_contained: None,
            haunted_herding_done: false,
            is_large_map: false,
            breaker_likely_off: false,
            transit_spine_rooms: Vec::new(),
            lit_hub_rooms: Vec::new(),
            suppressed_light_rooms: Vec::new(),
            walkie_active: false,
            available_tools: Vec::new(),
            hunt_near_ghost_or_expelling: false,
            asphyxia_cooldown_active: false,
            sanity_retreat_cooldown_active: false,
            asphyxia_recovery_pending: false,
            sanity_recovery_pending: false,
            health_recovery_pending: false,
            health_retreat_cooldown_active: false,
            low_battery_needs_recharge: false,
            battery_recovery_pending: false,
            battery_retreat_cooldown_active: false,
            has_held_item: false,
        }
    }
}

/// Output of [`decide_next_plan`]: one authoritative skill plus optional P2/P3 intents.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanDecision {
    pub priority: Priority,
    pub skill: SkillRequest,
    pub reason: String,
    pub radio_announcement: Option<String>,
    pub opportunistic: Vec<OpportunisticIntent>,
}

fn is_tool_available(snap: &PlannerSnapshot, tool: GearKind) -> bool {
    snap.available_tools.is_empty() || snap.available_tools.contains(&tool)
}

fn effective_sage_ready(snap: &PlannerSnapshot) -> bool {
    snap.has_sage_ready && is_tool_available(snap, GearKind::SageBundle)
}

/// Selects the hunt survival triage action in strict priority order:
/// 1. Case A: clear close exit (`<= 11.0` tiles, path doesn't cross breach, no hunt damage) -> `FleeToVan`
/// 2. Case C: currently taking hunt damage -> `PopSageAndDribble` (if Sage available, else `FleeToVan`)
/// 3. Case B: deep/blocked exit with a known non-breach hiding spot -> `DouseAndHide`
/// 4. Fallback: `PopSageAndDribble` if sage is ready and available, otherwise `FleeToVan`.
fn choose_hunt_triage(snap: &PlannerSnapshot) -> HuntTriage {
    let sage_ready = effective_sage_ready(snap);
    if !snap.taking_hunt_damage
        && !snap.path_to_van_crosses_breach
        && snap.dist_to_van_tiles <= CLEAR_EXIT_MAX_DIST_TILES
    {
        return HuntTriage::FleeToVan;
    }
    if snap.taking_hunt_damage {
        return if sage_ready {
            HuntTriage::PopSageAndDribble
        } else {
            HuntTriage::FleeToVan
        };
    }
    if !snap.has_held_item
        && let Some(ref spot_room) = snap.has_non_breach_hiding_spot
    {
        return HuntTriage::DouseAndHide {
            spot_room: spot_room.clone(),
        };
    }
    if sage_ready {
        HuntTriage::PopSageAndDribble
    } else {
        HuntTriage::FleeToVan
    }
}

/// Returns `true` when Theo holds a usable repellent for a deduced ghost outside the Van
/// and is healthy enough (`HP >= 50`, non-fatal sanity/asphyxia, no teammate regroup) to
/// stand ground and finish `BaitAndExpel` instead of retreating 2 floors to the truck.
fn should_stand_ground_for_bait(snap: &PlannerSnapshot) -> bool {
    let bait_eligible = !snap.ghost_expelled
        && snap.equipped
        && snap.deduced_ghost.is_some()
        && snap.has_usable_repellent
        && !snap.in_truck;
    if !bait_eligible {
        return false;
    }
    let high_asphyxia = !snap.asphyxia_cooldown_active
        && (snap.asphyxia_recovery_pending
            || snap.asphyxia_immediate >= ASPHYXIA_IMMEDIATE_RETREAT
            || snap.asphyxia_acute >= ASPHYXIA_ACUTE_RETREAT
            || snap.asphyxia_chronic >= ASPHYXIA_CHRONIC_RETREAT);
    snap.health >= BAIT_STAND_GROUND_MIN_HEALTH
        && snap.sanity >= BAIT_FATAL_SANITY
        && !high_asphyxia
        && !snap.teammate_regroup_requested
}

/// Evaluates vital and squad-regroup conditions requiring Van recovery.
fn choose_van_recovery_reason(snap: &PlannerSnapshot) -> Option<VanRecoveryReason> {
    let high_asphyxia = !snap.asphyxia_cooldown_active
        && (snap.asphyxia_recovery_pending
            || snap.asphyxia_immediate >= ASPHYXIA_IMMEDIATE_RETREAT
            || snap.asphyxia_acute >= ASPHYXIA_ACUTE_RETREAT
            || snap.asphyxia_chronic >= ASPHYXIA_CHRONIC_RETREAT);
    let stand_ground_bait = should_stand_ground_for_bait(snap);

    let sanity_threshold = if stand_ground_bait || snap.sanity_retreat_cooldown_active {
        BAIT_FATAL_SANITY
    } else {
        LOW_SANITY_RETREAT
    };

    if high_asphyxia {
        Some(VanRecoveryReason::HighAsphyxia)
    } else if !snap.health_retreat_cooldown_active
        && (snap.health_recovery_pending || snap.health < LOW_HEALTH_RETREAT)
    {
        Some(VanRecoveryReason::LowHealth)
    } else if (!stand_ground_bait && snap.sanity_recovery_pending) || snap.sanity < sanity_threshold
    {
        Some(VanRecoveryReason::LowSanity)
    } else if snap.post_hunt_recovery_pending && !stand_ground_bait {
        Some(VanRecoveryReason::HuntSurvived)
    } else if snap.teammate_regroup_requested {
        Some(VanRecoveryReason::TeammateRegroup)
    } else if !snap.hunt_active_or_warning
        && !stand_ground_bait
        && !snap.battery_retreat_cooldown_active
        && (snap.battery_recovery_pending || snap.low_battery_needs_recharge)
    {
        Some(VanRecoveryReason::LowBattery)
    } else {
        None
    }
}

/// Builds passive P2/P3 opportunistic intents for non-P0 plans.
pub fn plan_opportunistic_intents(snap: &PlannerSnapshot) -> Vec<OpportunisticIntent> {
    let mut intents = Vec::new();

    if snap.breaker_likely_off && snap.roams_completed == 0 {
        intents.push(OpportunisticIntent::TurnBreakerOn {
            max_detour_tiles: BREAKER_OPPORTUNISTIC_DETOUR_TILES,
        });
    }

    let mut lit_budget = MAX_LIT_HUB_ROOMS.saturating_sub(snap.lit_hub_rooms.len());
    for room in &snap.transit_spine_rooms {
        if lit_budget == 0 {
            break;
        }
        if snap.breach_room.as_deref() == Some(room.as_str())
            || snap.lit_hub_rooms.contains(room)
            || snap.suppressed_light_rooms.contains(room)
        {
            continue;
        }
        intents.push(OpportunisticIntent::TurnHubLightOn {
            room: room.clone(),
            max_detour_tiles: HUB_LIGHT_OPPORTUNISTIC_DETOUR_TILES,
        });
        lit_budget -= 1;
    }

    if snap.has_non_breach_hiding_spot.is_none() && snap.breach_room.is_some() {
        intents.push(OpportunisticIntent::BookmarkHidingSpot);
    }

    intents
}

/// Computes the next deterministic GOAP plan decision for the current snapshot.
pub fn decide_next_plan(snap: &PlannerSnapshot) -> PlanDecision {
    // P0 — Survival: preempts all mission tasks and strips opportunistic detours.
    // Exception: when deduced with usable repellent on hand outside the Van and healthy
    // enough (HP >= 50, non-fatal sanity/asphyxia), stand ground in BaitAndExpel instead
    // of fleeing 2 floors back to the truck during a hunt or post-hunt cooldown.
    let hold_bait_during_hunt = snap.hunt_active_or_warning
        && (should_stand_ground_for_bait(snap)
            || (!snap.ghost_expelled
                && snap.deduced_ghost.is_some()
                && snap.has_usable_repellent
                && !snap.in_truck
                && snap.health >= BAIT_STAND_GROUND_MIN_HEALTH
                && snap.sanity >= BAIT_FATAL_SANITY
                && snap.hunt_near_ghost_or_expelling));
    if hold_bait_during_hunt {
        let breach_room = snap.breach_room.clone().unwrap_or_default();
        let ghost_name = snap.deduced_ghost.as_deref().unwrap_or("ghost");
        let mut decision = PlanDecision {
            priority: Priority::P1Mission,
            skill: SkillRequest::BaitAndExpel {
                breach_room: breach_room.clone(),
            },
            reason: format!(
                "Ghost deduced ({ghost_name}) attacking — spraying repellent before retreating"
            ),
            radio_announcement: Some(format!(
                "Ghost is right here — spraying repellent for {ghost_name}!"
            )),
            opportunistic: Vec::new(),
        };
        if snap.walkie_active {
            decision.radio_announcement = None;
        }
        return decision;
    }

    if snap.hunt_active_or_warning {
        let triage = choose_hunt_triage(snap);
        let sage_ready = effective_sage_ready(snap);
        let radio = match triage {
            HuntTriage::PopSageAndDribble if snap.taking_hunt_damage && sage_ready => {
                "Popped Sage — pulling back to Van!".to_string()
            }
            _ => "Hunt! Taking cover.".to_string(),
        };
        let reason = match &triage {
            HuntTriage::FleeToVan => "Hunt active with clear path to Van".to_string(),
            HuntTriage::DouseAndHide { spot_room } => {
                format!("Hunt active — dousing gear and hiding in {spot_room}")
            }
            HuntTriage::PopSageAndDribble => {
                "Hunt active under pressure — deploying Sage and breaking LoS".to_string()
            }
        };
        return PlanDecision {
            priority: Priority::P0Survival,
            skill: SkillRequest::SurviveHunt { triage },
            reason,
            radio_announcement: Some(radio),
            opportunistic: Vec::new(),
        };
    }

    if let Some(reason) = choose_van_recovery_reason(snap) {
        let (reason_text, radio) = match reason {
            VanRecoveryReason::HighAsphyxia => (
                "High asphyxia level requires fresh air in Van",
                "Air is toxic — retreating to Van.",
            ),
            VanRecoveryReason::LowHealth => (
                "Low health requires Van recovery",
                "Injured — pulling back to Van to recover.",
            ),
            VanRecoveryReason::LowSanity => (
                "Low sanity requires Van recovery",
                "Sanity dropping — heading to Van to recover.",
            ),
            VanRecoveryReason::HuntSurvived => (
                "Post-hunt recovery pending in Van",
                "Survived the hunt — regrouping at Van.",
            ),
            VanRecoveryReason::TeammateRegroup => {
                ("Teammate requested Van regroup", "Regrouping at Van.")
            }
            VanRecoveryReason::LowBattery => (
                "Carried investigation tool battery depleted — recharging in Van",
                "Tool battery drained — heading to Van to recharge.",
            ),
        };
        return PlanDecision {
            priority: Priority::P0Survival,
            skill: SkillRequest::RecoverInVan { reason },
            reason: reason_text.to_string(),
            radio_announcement: Some(radio.to_string()),
            opportunistic: Vec::new(),
        };
    }

    // P1 — Core Mission Loop (may carry passive P2/P3 opportunistic intents).
    let mut decision = decide_p1_mission(snap);
    if snap.walkie_active && decision.priority != Priority::P0Survival {
        decision.radio_announcement = None;
    }
    decision
}

fn decide_p1_mission(snap: &PlannerSnapshot) -> PlanDecision {
    let opportunistic = plan_opportunistic_intents(snap);

    if snap.ghost_expelled {
        return PlanDecision {
            priority: Priority::P1Mission,
            skill: SkillRequest::ReturnToVanAndEnd,
            reason: "Ghost expelled; returning to Van to finish mission".to_string(),
            radio_announcement: Some("Ghost expelled! Heading back to Van.".to_string()),
            opportunistic,
        };
    }

    if !snap.equipped {
        return PlanDecision {
            priority: Priority::P1Mission,
            skill: SkillRequest::PackKit,
            reason: "Investigator kit not yet packed".to_string(),
            radio_announcement: Some("Packing investigation kit in Van.".to_string()),
            opportunistic,
        };
    }

    if let Some(ref ghost_name) = snap.deduced_ghost {
        if snap.has_usable_repellent {
            let breach_room = snap.breach_room.clone().unwrap_or_default();
            let radio_announcement = if breach_room.is_empty() {
                format!("Repellent ready for {ghost_name} — searching house to expel.")
            } else {
                format!("Repellent ready for {ghost_name} — moving to {breach_room} to expel.")
            };
            return PlanDecision {
                priority: Priority::P1Mission,
                skill: SkillRequest::BaitAndExpel {
                    breach_room: breach_room.clone(),
                },
                reason: format!("Ghost deduced ({ghost_name}) with usable repellent ready"),
                radio_announcement: Some(radio_announcement),
                opportunistic,
            };
        }
        if snap.can_craft_repellent && !snap.repellent_exhausted {
            return PlanDecision {
                priority: Priority::P1Mission,
                skill: SkillRequest::CraftRepellent {
                    ghost_name: ghost_name.clone(),
                },
                reason: format!("Ghost deduced ({ghost_name}); crafting repellent in Van"),
                radio_announcement: Some(format!(
                    "Only {ghost_name} left — heading to Van to craft repellent."
                )),
                opportunistic,
            };
        }
        return PlanDecision {
            priority: Priority::P1Mission,
            skill: SkillRequest::ReturnToVanAndEnd,
            reason: format!(
                "Ghost deduced ({ghost_name}) but repellent is exhausted or unavailable"
            ),
            radio_announcement: Some("No repellent left — returning to Van.".to_string()),
            opportunistic,
        };
    }

    let Some(ref room) = snap.breach_room else {
        if let Some(ref active) = snap.current_roam_in_progress {
            return PlanDecision {
                priority: Priority::P1Mission,
                skill: active.clone(),
                reason: "Continuing committed exploration roam".to_string(),
                radio_announcement: None,
                opportunistic,
            };
        }

        if snap.roams_completed == 0 {
            return PlanDecision {
                priority: Priority::P1Mission,
                skill: SkillRequest::ExecuteRoam {
                    roam_idx: 1,
                    target_rooms: snap.all_roam_rooms.clone(),
                    purpose: RoamPurpose::Baseline,
                },
                reason: "Starting Roam 1 baseline sweep across all rooms".to_string(),
                radio_announcement: Some("Starting baseline sweep of the building.".to_string()),
                opportunistic,
            };
        }

        let roam_idx = snap.roams_completed + 1;
        if snap.roams_completed < snap.max_roams.max(1) && !snap.top_20_rooms.is_empty() {
            return PlanDecision {
                priority: Priority::P1Mission,
                skill: SkillRequest::ExecuteRoam {
                    roam_idx,
                    target_rooms: snap.top_20_rooms.clone(),
                    purpose: RoamPurpose::ContrastRefinement,
                },
                reason: format!(
                    "Starting contrast refinement roam #{roam_idx} over top anomalous rooms"
                ),
                radio_announcement: Some(format!("Refining anomalous zones (sweep #{roam_idx}).")),
                opportunistic,
            };
        }

        return PlanDecision {
            priority: Priority::P1Mission,
            skill: SkillRequest::ExecuteRoam {
                roam_idx,
                target_rooms: snap.all_roam_rooms.clone(),
                purpose: RoamPurpose::Baseline,
            },
            reason: format!(
                "Starting fallback baseline roam #{roam_idx} (max roams reached or no contrast targets)"
            ),
            radio_announcement: Some(format!("Running full sweep #{roam_idx}.")),
            opportunistic,
        };
    };

    if let Some((tool, requires_dark)) = snap.next_unstaged_tool
        && is_tool_available(snap, tool)
    {
        return PlanDecision {
            priority: Priority::P1Mission,
            skill: SkillRequest::StageTool {
                tool,
                room: room.clone(),
                requires_dark,
            },
            reason: format!("Staging {tool:?} in breach room {room}"),
            radio_announcement: Some(format!("Staging {tool:?} at {room}.")),
            opportunistic,
        };
    }

    if snap.is_large_map && snap.ghost_contained == Some(false) && !snap.haunted_herding_done {
        return PlanDecision {
            priority: Priority::P1Mission,
            skill: SkillRequest::LocateAndMoveHauntedObjects {
                breach_room: room.clone(),
            },
            reason: format!(
                "Large map with uncontained ghost; herding haunted objects toward {room}"
            ),
            radio_announcement: Some(format!(
                "Ghost is roaming wide — sweeping haunted objects back to {room}."
            )),
            opportunistic,
        };
    }

    PlanDecision {
        priority: Priority::P1Mission,
        skill: SkillRequest::ScanGhostEvidence {
            room: room.clone(),
            target_evidences: snap.remaining_discriminating_evidences.clone(),
        },
        reason: format!("Scanning remaining discriminating evidences in {room}"),
        radio_announcement: None,
        opportunistic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p0_survival_preempts_all_p1_mission_skills() {
        let base_opportunistic_snap = |mut s: PlannerSnapshot| {
            s.breaker_likely_off = true;
            s.roams_completed = 0;
            s.transit_spine_rooms = vec!["Foyer".to_string(), "Hallway".to_string()];
            s
        };

        // Preempts PackKit when hunt is active.
        let snap_pack = base_opportunistic_snap(PlannerSnapshot {
            equipped: false,
            hunt_active_or_warning: true,
            dist_to_van_tiles: 6.0,
            ..Default::default()
        });
        let dec = decide_next_plan(&snap_pack);
        assert_eq!(dec.priority, Priority::P0Survival);
        assert_eq!(
            dec.skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::FleeToVan
            }
        );
        assert!(dec.opportunistic.is_empty());

        // Preempts ExecuteRoam when asphyxia exceeds threshold.
        let snap_roam = base_opportunistic_snap(PlannerSnapshot {
            equipped: true,
            all_roam_rooms: vec!["Foyer".to_string()],
            asphyxia_immediate: ASPHYXIA_IMMEDIATE_RETREAT,
            ..Default::default()
        });
        let dec = decide_next_plan(&snap_roam);
        assert_eq!(dec.priority, Priority::P0Survival);
        assert_eq!(
            dec.skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::HighAsphyxia
            }
        );
        assert!(dec.opportunistic.is_empty());

        // Also checks acute and chronic asphyxia thresholds.
        let snap_acute = PlannerSnapshot {
            equipped: true,
            asphyxia_acute: ASPHYXIA_ACUTE_RETREAT,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&snap_acute).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::HighAsphyxia
            }
        );

        let snap_chronic = PlannerSnapshot {
            equipped: true,
            asphyxia_chronic: ASPHYXIA_CHRONIC_RETREAT,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&snap_chronic).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::HighAsphyxia
            }
        );

        // Preempts StageTool on low health.
        let snap_stage = base_opportunistic_snap(PlannerSnapshot {
            equipped: true,
            breach_room: Some("Kitchen".to_string()),
            next_unstaged_tool: Some((GearKind::Thermometer, false)),
            health: LOW_HEALTH_RETREAT - 1.0,
            ..Default::default()
        });
        let dec = decide_next_plan(&snap_stage);
        assert_eq!(dec.priority, Priority::P0Survival);
        assert_eq!(
            dec.skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowHealth
            }
        );
        assert!(dec.opportunistic.is_empty());

        // Preempts CraftRepellent / non-bait P1 tasks on low sanity, post-hunt pending, and teammate regroup.
        let snap_sanity = base_opportunistic_snap(PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Banshee".to_string()),
            has_usable_repellent: false,
            can_craft_repellent: true,
            breach_room: Some("Attic".to_string()),
            sanity: LOW_SANITY_RETREAT - 0.5,
            ..Default::default()
        });
        let dec = decide_next_plan(&snap_sanity);
        assert_eq!(dec.priority, Priority::P0Survival);
        assert_eq!(
            dec.skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowSanity
            }
        );
        assert!(dec.opportunistic.is_empty());

        // 50% sanity stays in the field under the lowered 45% threshold.
        let dec_mid = decide_next_plan(&PlannerSnapshot {
            equipped: true,
            sanity: 50.0,
            roams_completed: 1,
            breach_room: Some("Attic".to_string()),
            ..Default::default()
        });
        assert!(!matches!(dec_mid.skill, SkillRequest::RecoverInVan { .. }));

        // During the 2-minute active field stint, 35% sanity stays working, while fatal sanity
        // (< 20%) still retreats immediately.
        let dec_stint = decide_next_plan(&PlannerSnapshot {
            equipped: true,
            sanity: 35.0,
            sanity_retreat_cooldown_active: true,
            roams_completed: 1,
            breach_room: Some("Attic".to_string()),
            ..Default::default()
        });
        assert!(!matches!(
            dec_stint.skill,
            SkillRequest::RecoverInVan { .. }
        ));

        let dec_fatal = decide_next_plan(&PlannerSnapshot {
            equipped: true,
            sanity: BAIT_FATAL_SANITY - 1.0,
            sanity_retreat_cooldown_active: true,
            roams_completed: 1,
            breach_room: Some("Attic".to_string()),
            ..Default::default()
        });
        assert_eq!(
            dec_fatal.skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowSanity
            }
        );

        let snap_post_hunt = PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Banshee".to_string()),
            has_usable_repellent: false,
            can_craft_repellent: true,
            post_hunt_recovery_pending: true,
            ..Default::default()
        };
        let dec = decide_next_plan(&snap_post_hunt);
        assert_eq!(dec.priority, Priority::P0Survival);
        assert_eq!(
            dec.skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::HuntSurvived
            }
        );
        assert!(dec.opportunistic.is_empty());

        let snap_regroup = PlannerSnapshot {
            equipped: true,
            teammate_regroup_requested: true,
            ..Default::default()
        };
        let dec = decide_next_plan(&snap_regroup);
        assert_eq!(dec.priority, Priority::P0Survival);
        assert_eq!(
            dec.skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::TeammateRegroup
            }
        );
        assert!(dec.opportunistic.is_empty());
    }

    #[test]
    fn hunt_triage_selects_flee_hide_and_pop_sage_cleanly() {
        // Case A: clear & close (<= 11.0 tiles) and NOT taking damage -> FleeToVan.
        let case_a = PlannerSnapshot {
            hunt_active_or_warning: true,
            taking_hunt_damage: false,
            path_to_van_crosses_breach: false,
            dist_to_van_tiles: CLEAR_EXIT_MAX_DIST_TILES,
            has_non_breach_hiding_spot: Some("Closet".to_string()),
            has_sage_ready: true,
            ..Default::default()
        };
        let dec_a = decide_next_plan(&case_a);
        assert_eq!(
            dec_a.skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::FleeToVan
            }
        );
        assert_eq!(
            dec_a.radio_announcement.as_deref(),
            Some("Hunt! Taking cover.")
        );

        // Case C: taking_hunt_damage overrides close exit -> PopSageAndDribble.
        let case_c = PlannerSnapshot {
            hunt_active_or_warning: true,
            taking_hunt_damage: true,
            path_to_van_crosses_breach: false,
            dist_to_van_tiles: 5.0,
            has_non_breach_hiding_spot: Some("Closet".to_string()),
            has_sage_ready: true,
            ..Default::default()
        };
        let dec_c = decide_next_plan(&case_c);
        assert_eq!(
            dec_c.skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::PopSageAndDribble
            }
        );
        assert_eq!(
            dec_c.radio_announcement.as_deref(),
            Some("Popped Sage — pulling back to Van!")
        );

        // Case B: deep unseen (or path crosses breach) with hiding spot -> DouseAndHide.
        let case_b_deep = PlannerSnapshot {
            hunt_active_or_warning: true,
            taking_hunt_damage: false,
            path_to_van_crosses_breach: false,
            dist_to_van_tiles: CLEAR_EXIT_MAX_DIST_TILES + 2.0,
            has_non_breach_hiding_spot: Some("UtilityCloset".to_string()),
            has_sage_ready: true,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&case_b_deep).skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::DouseAndHide {
                    spot_room: "UtilityCloset".to_string()
                }
            }
        );

        let case_b_blocked = PlannerSnapshot {
            hunt_active_or_warning: true,
            taking_hunt_damage: false,
            path_to_van_crosses_breach: true,
            dist_to_van_tiles: 6.0,
            has_non_breach_hiding_spot: Some("Bathroom".to_string()),
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&case_b_blocked).skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::DouseAndHide {
                    spot_room: "Bathroom".to_string()
                }
            }
        );

        // Fallback when no hiding spot: PopSageAndDribble if sage ready, else FleeToVan.
        let fallback_sage = PlannerSnapshot {
            hunt_active_or_warning: true,
            taking_hunt_damage: false,
            dist_to_van_tiles: 20.0,
            has_non_breach_hiding_spot: None,
            has_sage_ready: true,
            ..Default::default()
        };
        let dec_fs = decide_next_plan(&fallback_sage);
        assert_eq!(
            dec_fs.skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::PopSageAndDribble
            }
        );
        assert_eq!(
            dec_fs.radio_announcement.as_deref(),
            Some("Hunt! Taking cover.")
        );

        let fallback_flee = PlannerSnapshot {
            hunt_active_or_warning: true,
            taking_hunt_damage: false,
            dist_to_van_tiles: 20.0,
            has_non_breach_hiding_spot: None,
            has_sage_ready: false,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&fallback_flee).skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::FleeToVan
            }
        );
    }

    #[test]
    fn roam_lifecycle_baseline_then_contrast_refinement_and_stays_committed() {
        let all_rooms = vec![
            "Foyer".to_string(),
            "Kitchen".to_string(),
            "Basement".to_string(),
            "Attic".to_string(),
        ];
        let top_20 = vec!["Basement".to_string()];

        // Roam 1: Baseline over all_roam_rooms.
        let roam1_snap = PlannerSnapshot {
            equipped: true,
            roams_completed: 0,
            all_roam_rooms: all_rooms.clone(),
            top_20_rooms: top_20.clone(),
            ..Default::default()
        };
        let dec1 = decide_next_plan(&roam1_snap);
        assert_eq!(dec1.priority, Priority::P1Mission);
        assert_eq!(
            dec1.skill,
            SkillRequest::ExecuteRoam {
                roam_idx: 1,
                target_rooms: all_rooms.clone(),
                purpose: RoamPurpose::Baseline,
            }
        );

        // Stays committed to current_roam_in_progress while breach_room is None.
        let committed_roam = SkillRequest::ExecuteRoam {
            roam_idx: 1,
            target_rooms: vec!["Kitchen".to_string(), "Basement".to_string()],
            purpose: RoamPurpose::Baseline,
        };
        let committed_snap = PlannerSnapshot {
            equipped: true,
            roams_completed: 1,
            top_20_rooms: top_20.clone(),
            all_roam_rooms: all_rooms.clone(),
            current_roam_in_progress: Some(committed_roam.clone()),
            ..Default::default()
        };
        assert_eq!(decide_next_plan(&committed_snap).skill, committed_roam);

        // Roam 2: ContrastRefinement over top_20_rooms.
        let roam2_snap = PlannerSnapshot {
            equipped: true,
            roams_completed: 1,
            max_roams: 4,
            top_20_rooms: top_20.clone(),
            all_roam_rooms: all_rooms.clone(),
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&roam2_snap).skill,
            SkillRequest::ExecuteRoam {
                roam_idx: 2,
                target_rooms: top_20.clone(),
                purpose: RoamPurpose::ContrastRefinement,
            }
        );

        // Fallback to Baseline after max_roams reached.
        let max_reached_snap = PlannerSnapshot {
            equipped: true,
            roams_completed: 4,
            max_roams: 4,
            top_20_rooms: top_20,
            all_roam_rooms: all_rooms.clone(),
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&max_reached_snap).skill,
            SkillRequest::ExecuteRoam {
                roam_idx: 5,
                target_rooms: all_rooms.clone(),
                purpose: RoamPurpose::Baseline,
            }
        );

        // Fallback to Baseline when top_20_rooms is empty.
        let empty_top20_snap = PlannerSnapshot {
            equipped: true,
            roams_completed: 1,
            max_roams: 4,
            top_20_rooms: Vec::new(),
            all_roam_rooms: all_rooms.clone(),
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&empty_top20_snap).skill,
            SkillRequest::ExecuteRoam {
                roam_idx: 2,
                target_rooms: all_rooms,
                purpose: RoamPurpose::Baseline,
            }
        );
    }

    #[test]
    fn deduced_ghost_jumps_to_craft_bait_or_end() {
        // CraftRepellent when ghost deduced and can craft without usable flask.
        let craft_snap = PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Phantom".to_string()),
            can_craft_repellent: true,
            has_usable_repellent: false,
            repellent_exhausted: false,
            breach_room: Some("Study".to_string()),
            ..Default::default()
        };
        let craft_dec = decide_next_plan(&craft_snap);
        assert_eq!(
            craft_dec.skill,
            SkillRequest::CraftRepellent {
                ghost_name: "Phantom".to_string()
            }
        );
        assert_eq!(
            craft_dec.radio_announcement.as_deref(),
            Some("Only Phantom left — heading to Van to craft repellent.")
        );

        // BaitAndExpel when usable repellent is ready (even without breach_room, defaults empty).
        let bait_snap = PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Phantom".to_string()),
            has_usable_repellent: true,
            can_craft_repellent: true,
            breach_room: Some("Study".to_string()),
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&bait_snap).skill,
            SkillRequest::BaitAndExpel {
                breach_room: "Study".to_string()
            }
        );

        // ReturnToVanAndEnd when repellent is exhausted.
        let exhausted_snap = PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Phantom".to_string()),
            has_usable_repellent: false,
            can_craft_repellent: true,
            repellent_exhausted: true,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&exhausted_snap).skill,
            SkillRequest::ReturnToVanAndEnd
        );

        // ReturnToVanAndEnd when cannot craft repellent.
        let no_craft_snap = PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Phantom".to_string()),
            has_usable_repellent: false,
            can_craft_repellent: false,
            repellent_exhausted: false,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&no_craft_snap).skill,
            SkillRequest::ReturnToVanAndEnd
        );

        // ghost_expelled -> ReturnToVanAndEnd with specific radio line.
        let expelled_snap = PlannerSnapshot {
            equipped: true,
            ghost_expelled: true,
            deduced_ghost: Some("Phantom".to_string()),
            has_usable_repellent: true,
            ..Default::default()
        };
        let expelled_dec = decide_next_plan(&expelled_snap);
        assert_eq!(expelled_dec.skill, SkillRequest::ReturnToVanAndEnd);
        assert_eq!(
            expelled_dec.radio_announcement.as_deref(),
            Some("Ghost expelled! Heading back to Van.")
        );
    }

    #[test]
    fn large_map_uncontained_ghost_triggers_haunted_herding_while_small_or_contained_skips() {
        let evidences = vec![Evidence::FreezingTemp, Evidence::SpiritBox];

        // Unstaged tools come before herding even on large uncontained maps.
        let tool_first_snap = PlannerSnapshot {
            equipped: true,
            breach_room: Some("Chapel".to_string()),
            next_unstaged_tool: Some((GearKind::SpiritBox, true)),
            is_large_map: true,
            ghost_contained: Some(false),
            haunted_herding_done: false,
            remaining_discriminating_evidences: evidences.clone(),
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&tool_first_snap).skill,
            SkillRequest::StageTool {
                tool: GearKind::SpiritBox,
                room: "Chapel".to_string(),
                requires_dark: true,
            }
        );

        // Large map + uncontained (Some(false)) + herding not done -> LocateAndMoveHauntedObjects.
        let herd_snap = PlannerSnapshot {
            equipped: true,
            breach_room: Some("Chapel".to_string()),
            is_large_map: true,
            ghost_contained: Some(false),
            haunted_herding_done: false,
            remaining_discriminating_evidences: evidences.clone(),
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&herd_snap).skill,
            SkillRequest::LocateAndMoveHauntedObjects {
                breach_room: "Chapel".to_string()
            }
        );

        // Contained (Some(true)) -> skips herding and scans evidence.
        let contained_snap = PlannerSnapshot {
            ghost_contained: Some(true),
            ..herd_snap.clone()
        };
        assert_eq!(
            decide_next_plan(&contained_snap).skill,
            SkillRequest::ScanGhostEvidence {
                room: "Chapel".to_string(),
                target_evidences: evidences.clone(),
            }
        );

        // Unknown containment (None) -> skips herding and scans evidence.
        let unknown_containment_snap = PlannerSnapshot {
            ghost_contained: None,
            ..herd_snap.clone()
        };
        assert_eq!(
            decide_next_plan(&unknown_containment_snap).skill,
            SkillRequest::ScanGhostEvidence {
                room: "Chapel".to_string(),
                target_evidences: evidences.clone(),
            }
        );

        // Herding already done -> skips herding and scans evidence.
        let done_snap = PlannerSnapshot {
            haunted_herding_done: true,
            ..herd_snap.clone()
        };
        assert_eq!(
            decide_next_plan(&done_snap).skill,
            SkillRequest::ScanGhostEvidence {
                room: "Chapel".to_string(),
                target_evidences: evidences.clone(),
            }
        );

        // Small map -> skips herding and scans evidence.
        let small_map_snap = PlannerSnapshot {
            is_large_map: false,
            ..herd_snap
        };
        assert_eq!(
            decide_next_plan(&small_map_snap).skill,
            SkillRequest::ScanGhostEvidence {
                room: "Chapel".to_string(),
                target_evidences: evidences,
            }
        );
    }

    #[test]
    fn opportunistic_intents_respect_cap_breach_exclusion_and_suppressed_lights() {
        // 1 already lit + 3 max = budget of 2 more hub lights.
        // Spine includes already-lit Foyer, breach_room LivingRoom, suppressed Library,
        // and eligible Hallway, Landing, DiningRoom (only first 2 fit budget).
        let snap = PlannerSnapshot {
            equipped: true,
            roams_completed: 0,
            breaker_likely_off: true,
            breach_room: Some("LivingRoom".to_string()),
            has_non_breach_hiding_spot: None,
            lit_hub_rooms: vec!["Foyer".to_string()],
            suppressed_light_rooms: vec!["Library".to_string()],
            transit_spine_rooms: vec![
                "Foyer".to_string(),
                "LivingRoom".to_string(),
                "Library".to_string(),
                "Hallway".to_string(),
                "Landing".to_string(),
                "DiningRoom".to_string(),
            ],
            ..Default::default()
        };

        let intents = plan_opportunistic_intents(&snap);
        assert_eq!(
            intents,
            vec![
                OpportunisticIntent::TurnBreakerOn {
                    max_detour_tiles: BREAKER_OPPORTUNISTIC_DETOUR_TILES,
                },
                OpportunisticIntent::TurnHubLightOn {
                    room: "Hallway".to_string(),
                    max_detour_tiles: HUB_LIGHT_OPPORTUNISTIC_DETOUR_TILES,
                },
                OpportunisticIntent::TurnHubLightOn {
                    room: "Landing".to_string(),
                    max_detour_tiles: HUB_LIGHT_OPPORTUNISTIC_DETOUR_TILES,
                },
                OpportunisticIntent::BookmarkHidingSpot,
            ]
        );

        // No TurnBreakerOn once roams_completed > 0, no BookmarkHidingSpot when spot known or breach unknown.
        let later_snap = PlannerSnapshot {
            equipped: true,
            roams_completed: 1,
            breaker_likely_off: true,
            breach_room: Some("LivingRoom".to_string()),
            has_non_breach_hiding_spot: Some("Closet".to_string()),
            lit_hub_rooms: vec![
                "Foyer".to_string(),
                "Hallway".to_string(),
                "Landing".to_string(),
            ],
            transit_spine_rooms: vec!["DiningRoom".to_string()],
            ..Default::default()
        };
        assert!(plan_opportunistic_intents(&later_snap).is_empty());

        let no_breach_snap = PlannerSnapshot {
            equipped: true,
            roams_completed: 1,
            breach_room: None,
            has_non_breach_hiding_spot: None,
            ..Default::default()
        };
        assert!(plan_opportunistic_intents(&no_breach_snap).is_empty());
    }

    #[test]
    fn deterministic_same_snapshot_produces_identical_plan() {
        let snap = PlannerSnapshot {
            equipped: true,
            breach_room: Some("Basement".to_string()),
            remaining_discriminating_evidences: vec![
                Evidence::EMFLevel5,
                Evidence::FloatingOrbs,
                Evidence::UVEctoplasm,
            ],
            is_large_map: true,
            ghost_contained: Some(true),
            breaker_likely_off: false,
            transit_spine_rooms: vec!["Foyer".to_string(), "Stairs".to_string()],
            lit_hub_rooms: vec!["Foyer".to_string()],
            ..Default::default()
        };

        let first = decide_next_plan(&snap);
        for _ in 0..10 {
            assert_eq!(decide_next_plan(&snap), first);
        }
    }

    #[test]
    fn walkie_active_suppresses_non_p0_announcements_but_preserves_p0_hunt() {
        // P1 announcements are suppressed while Emma is talking on the walkie.
        let p1_snap = PlannerSnapshot {
            equipped: false,
            walkie_active: true,
            ..Default::default()
        };
        let p1 = decide_next_plan(&p1_snap);
        assert_eq!(p1.priority, Priority::P1Mission);
        assert_eq!(p1.radio_announcement, None);

        let craft_snap = PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Banshee".to_string()),
            can_craft_repellent: true,
            walkie_active: true,
            ..Default::default()
        };
        let craft = decide_next_plan(&craft_snap);
        assert_eq!(craft.priority, Priority::P1Mission);
        assert_eq!(craft.radio_announcement, None);

        // P0 hunt warnings still come through immediately even when walkie_active is true.
        let p0_snap = PlannerSnapshot {
            equipped: true,
            hunt_active_or_warning: true,
            taking_hunt_damage: true,
            has_sage_ready: true,
            walkie_active: true,
            ..Default::default()
        };
        let p0 = decide_next_plan(&p0_snap);
        assert_eq!(p0.priority, Priority::P0Survival);
        assert!(p0.radio_announcement.is_some());
    }

    #[test]
    fn available_tools_skips_unavailable_stage_tools_and_sage_claims() {
        // Ch1-like allow-list without SpiritBox or SageBundle.
        let stage_snap = PlannerSnapshot {
            equipped: true,
            breach_room: Some("Kitchen".to_string()),
            next_unstaged_tool: Some((GearKind::SpiritBox, true)),
            available_tools: vec![GearKind::Thermometer, GearKind::EMFMeter],
            remaining_discriminating_evidences: vec![Evidence::EMFLevel5],
            ..Default::default()
        };
        let decision = decide_next_plan(&stage_snap);
        assert_eq!(
            decision.skill,
            SkillRequest::ScanGhostEvidence {
                room: "Kitchen".to_string(),
                target_evidences: vec![Evidence::EMFLevel5],
            }
        );

        // When SageBundle is unavailable on the difficulty, don't pick/claim PopSageAndDribble.
        let hunt_snap = PlannerSnapshot {
            equipped: true,
            hunt_active_or_warning: true,
            taking_hunt_damage: true,
            has_sage_ready: true,
            available_tools: vec![GearKind::Thermometer, GearKind::EMFMeter],
            ..Default::default()
        };
        let hunt = decide_next_plan(&hunt_snap);
        assert_eq!(
            hunt.skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::FleeToVan,
            }
        );
        assert_eq!(
            hunt.radio_announcement.as_deref(),
            Some("Hunt! Taking cover.")
        );

        // Empty available_tools preserves backwards compatibility (all tools allowed).
        let legacy_snap = PlannerSnapshot {
            equipped: true,
            breach_room: Some("Kitchen".to_string()),
            next_unstaged_tool: Some((GearKind::SpiritBox, true)),
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&legacy_snap).skill,
            SkillRequest::StageTool {
                tool: GearKind::SpiritBox,
                room: "Kitchen".to_string(),
                requires_dark: true,
            }
        );
    }

    #[test]
    fn bait_and_expel_sprays_during_hunt_instead_of_fleeing_when_healthy() {
        let snap = PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Brown Lady".to_string()),
            has_usable_repellent: true,
            breach_room: Some("Garden".to_string()),
            hunt_active_or_warning: true,
            taking_hunt_damage: true,
            hunt_near_ghost_or_expelling: true,
            health: 80.0,
            ..Default::default()
        };
        let decision = decide_next_plan(&snap);
        assert_eq!(
            decision.skill,
            SkillRequest::BaitAndExpel {
                breach_room: "Garden".to_string(),
            }
        );

        // Once HP drops below 50.0 or flask is empty, P0 survival preempts normally.
        let low_hp = PlannerSnapshot {
            health: 49.9,
            ..snap.clone()
        };
        assert!(matches!(
            decide_next_plan(&low_hp).skill,
            SkillRequest::SurviveHunt { .. }
        ));
        let empty = PlannerSnapshot {
            has_usable_repellent: false,
            ..snap
        };
        assert!(matches!(
            decide_next_plan(&empty).skill,
            SkillRequest::SurviveHunt { .. }
        ));
    }

    #[test]
    fn bait_and_expel_stays_engaged_during_hunt_and_post_hunt_when_hp_at_least_50() {
        // Active hunt even before reaching breach / without hunt_near_ghost_or_expelling stays in BaitAndExpel.
        let hunt_en_route = PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Phantom".to_string()),
            has_usable_repellent: true,
            breach_room: Some("Attic".to_string()),
            hunt_active_or_warning: true,
            hunt_near_ghost_or_expelling: false,
            health: 50.0,
            sanity: 35.0,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&hunt_en_route).skill,
            SkillRequest::BaitAndExpel {
                breach_room: "Attic".to_string(),
            }
        );

        // post_hunt_recovery_pending with usable repellent and HP >= 50.0 does NOT flee 2 floors to Van.
        let post_hunt = PlannerSnapshot {
            hunt_active_or_warning: false,
            post_hunt_recovery_pending: true,
            ..hunt_en_route.clone()
        };
        assert_eq!(
            decide_next_plan(&post_hunt).skill,
            SkillRequest::BaitAndExpel {
                breach_room: "Attic".to_string(),
            }
        );

        // Yields to survival retreat once HP < 50.0 (during hunt or post-hunt).
        let low_hp_hunt = PlannerSnapshot {
            health: 49.9,
            ..hunt_en_route.clone()
        };
        assert_eq!(
            decide_next_plan(&low_hp_hunt).priority,
            Priority::P0Survival
        );
        assert!(matches!(
            decide_next_plan(&low_hp_hunt).skill,
            SkillRequest::SurviveHunt { .. }
        ));

        let low_hp_post_hunt = PlannerSnapshot {
            health: 49.9,
            ..post_hunt
        };
        assert_eq!(
            decide_next_plan(&low_hp_post_hunt).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowHealth,
            }
        );

        // Fatal sanity (< 20.0) also yields to P0 Van recovery.
        let fatal_sanity = PlannerSnapshot {
            hunt_active_or_warning: false,
            sanity: 15.0,
            ..hunt_en_route
        };
        assert_eq!(
            decide_next_plan(&fatal_sanity).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowSanity,
            }
        );
    }

    #[test]
    fn asphyxia_cooldown_prevents_immediate_re_entry_into_van() {
        let snap = PlannerSnapshot {
            equipped: true,
            asphyxia_acute: 12.1,
            asphyxia_cooldown_active: true,
            ..Default::default()
        };
        assert!(!matches!(
            decide_next_plan(&snap).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::HighAsphyxia,
            }
        ));

        let uncooled = PlannerSnapshot {
            asphyxia_cooldown_active: false,
            ..snap
        };
        assert_eq!(
            decide_next_plan(&uncooled).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::HighAsphyxia,
            }
        );
    }

    #[test]
    fn sanity_and_health_recovery_hysteresis_latches_until_target() {
        // Sanity 44.4 triggers LowSanity recovery.
        let low = PlannerSnapshot {
            equipped: true,
            sanity: 44.4,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&low).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowSanity,
            }
        );

        // Once latched, sanity bouncing to 45.1 stays in LowSanity recovery.
        let bounced = PlannerSnapshot {
            equipped: true,
            sanity: 45.1,
            sanity_recovery_pending: true,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&bounced).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowSanity,
            }
        );

        // Health latch works identically.
        let health_bounced = PlannerSnapshot {
            equipped: true,
            health: 60.0,
            health_recovery_pending: true,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&health_bounced).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowHealth,
            }
        );
    }

    #[test]
    fn known_breach_never_reenters_execute_roam() {
        let snap = PlannerSnapshot {
            equipped: true,
            breach_room: Some("Library".to_string()),
            roams_completed: 0,
            current_roam_in_progress: Some(SkillRequest::ExecuteRoam {
                roam_idx: 1,
                target_rooms: vec!["Hallway".to_string()],
                purpose: RoamPurpose::Baseline,
            }),
            next_unstaged_tool: None,
            ..Default::default()
        };
        let d = decide_next_plan(&snap);
        assert!(
            !matches!(d.skill, SkillRequest::ExecuteRoam { .. }),
            "must never emit ExecuteRoam once breach_room is known, got {:?}",
            d.skill
        );
    }

    #[test]
    fn held_item_disallows_douse_and_hide_during_hunt() {
        let snap = PlannerSnapshot {
            equipped: true,
            hunt_active_or_warning: true,
            dist_to_van_tiles: 25.0,
            has_non_breach_hiding_spot: Some("Closet".to_string()),
            has_sage_ready: true,
            has_held_item: true,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&snap).skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::PopSageAndDribble,
            }
        );

        let no_sage = PlannerSnapshot {
            has_sage_ready: false,
            ..snap
        };
        assert_eq!(
            decide_next_plan(&no_sage).skill,
            SkillRequest::SurviveHunt {
                triage: HuntTriage::FleeToVan,
            }
        );
    }

    #[test]
    fn health_retreat_cooldown_prevents_immediate_reentry_and_stale_sanity_yields_to_bait() {
        let after_cap = PlannerSnapshot {
            equipped: true,
            health: 40.0,
            health_retreat_cooldown_active: true,
            ..Default::default()
        };
        assert!(
            !matches!(
                decide_next_plan(&after_cap).skill,
                SkillRequest::RecoverInVan {
                    reason: VanRecoveryReason::LowHealth
                }
            ),
            "health_retreat_cooldown_active must break immediate Van re-entry loop"
        );

        let bait_with_stale_sanity = PlannerSnapshot {
            equipped: true,
            deduced_ghost: Some("Wraith".to_string()),
            has_usable_repellent: true,
            breach_room: Some("Kitchen".to_string()),
            health: 65.0,
            sanity: 35.0,
            sanity_recovery_pending: true,
            in_truck: false,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&bait_with_stale_sanity).skill,
            SkillRequest::BaitAndExpel {
                breach_room: "Kitchen".to_string(),
            }
        );
    }

    #[test]
    fn low_battery_triggers_van_recovery_unless_hunting_or_baiting() {
        let low_bat = PlannerSnapshot {
            equipped: true,
            low_battery_needs_recharge: true,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&low_bat).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowBattery
            }
        );

        // Hysteresis stays latched while battery_recovery_pending is true.
        let latched = PlannerSnapshot {
            equipped: true,
            in_truck: true,
            low_battery_needs_recharge: false,
            battery_recovery_pending: true,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&latched).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowBattery
            }
        );

        // Active hunt or vital emergency preempts low-battery return.
        let hunting = PlannerSnapshot {
            equipped: true,
            hunt_active_or_warning: true,
            low_battery_needs_recharge: true,
            ..Default::default()
        };
        assert!(!matches!(
            decide_next_plan(&hunting).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowBattery
            }
        ));

        let low_hp = PlannerSnapshot {
            equipped: true,
            health: 20.0,
            low_battery_needs_recharge: true,
            ..Default::default()
        };
        assert_eq!(
            decide_next_plan(&low_hp).skill,
            SkillRequest::RecoverInVan {
                reason: VanRecoveryReason::LowHealth
            }
        );

        // Cooldown after MAX_VAN_RECOVERY_SECS cap breaks immediate Van door ping-pong.
        let after_cap = PlannerSnapshot {
            equipped: true,
            low_battery_needs_recharge: true,
            battery_retreat_cooldown_active: true,
            ..Default::default()
        };
        assert!(
            !matches!(
                decide_next_plan(&after_cap).skill,
                SkillRequest::RecoverInVan {
                    reason: VanRecoveryReason::LowBattery
                }
            ),
            "battery_retreat_cooldown_active must break immediate Van re-entry loop"
        );
    }
}
