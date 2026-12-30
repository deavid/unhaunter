use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;

pub use uncareer_core::economy::{
    LineItem as SummaryLineItem, LineItemCategory as SummaryLineCategory,
};
use uncareer_core::grade::Grade;

/// Floor coordinate metadata captured before map teardown for rendering the Summary floorplan.
#[derive(Debug, Clone, Default, Serialize, Deserialize, Reflect, PartialEq)]
pub struct ForensicFloorInfo {
    pub tmx_floor: i32,
    pub label: String,
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
    pub tex_w: u32,
    pub tex_h: u32,
}

impl ForensicFloorInfo {
    pub fn width_tiles(&self) -> f32 {
        (self.max_x - self.min_x + 1).max(1) as f32
    }

    pub fn height_tiles(&self) -> f32 {
        (self.max_y - self.min_y + 1).max(1) as f32
    }
}

/// Classification for a forensic floorplan marker pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Reflect)]
pub enum ForensicPinKind {
    TrueBreach,
    AttractiveObject,
    RepulsiveObject,
    AbandonedGear,
}

/// A single pin placed on the post-mission forensic floorplan.
#[derive(Debug, Clone, Serialize, Deserialize, Reflect, PartialEq)]
pub struct ForensicPin {
    pub kind: ForensicPinKind,
    pub label: String,
    pub room_name: String,
    pub tmx_floor: i32,
    pub x: f32,
    pub y: f32,
}

/// Deduction audit status for one evidence type compared against the ghost's true evidences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Reflect)]
pub enum ForensicEvidenceStatus {
    /// True ghost evidence that the crew marked as Found.
    Confirmed,
    /// True ghost evidence that the crew left Unmarked.
    Missed,
    /// True ghost evidence that the crew wrongly Discarded/marked Missing.
    WronglyDiscarded,
    /// Non-ghost evidence that the crew wrongly marked as Found.
    FalseMark,
}

/// One entry in the post-mission Evidence & Deduction Audit.
#[derive(Debug, Clone, Serialize, Deserialize, Reflect, PartialEq, Eq)]
pub struct ForensicEvidenceEntry {
    pub evidence: Evidence,
    pub status: ForensicEvidenceStatus,
}

/// Pure-data post-mission Spec 19 equipment settlement receipt displayed on Summary.
#[derive(Debug, Clone, Default, Serialize, Deserialize, Reflect, PartialEq)]
pub struct SummaryGearReceipt {
    pub outcome: Option<ungear_core::catalog::MissionGearOutcome>,
    pub returned: Vec<(ungear_core::types::gear::kind::GearKind, u32)>,
    pub consumed: Vec<(ungear_core::types::gear::kind::GearKind, u32)>,
    pub lost: Vec<(ungear_core::types::gear::kind::GearKind, u32)>,
    pub loaners_used: Vec<(ungear_core::types::gear::kind::GearKind, u32)>,
    pub other_players_lost_count: u32,
}

/// Pure-data post-mission forensic snapshot captured *before* map teardown on `OnExit(InGame)`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, Reflect, PartialEq)]
pub struct ForensicMissionSnapshot {
    pub floors: Vec<ForensicFloorInfo>,
    pub breach_pins: Vec<ForensicPin>,
    pub haunted_object_pins: Vec<ForensicPin>,
    pub abandoned_gear_pins: Vec<ForensicPin>,
    pub evidence_audit: Vec<ForensicEvidenceEntry>,
    pub crew_guessed_ghost: Option<GhostType>,
}

/// Local per-player mission summary state.
///
/// This resource is computed and animated locally on player-bearing nodes.
/// It must never be replicated or attached to replicated entities.
/// Headless authority-only nodes do not own or build a summary.
#[derive(Debug, Clone, Resource, Default, Serialize, Deserialize, Reflect, PartialEq)]
#[reflect(Resource, Default, PartialEq)]
pub struct SummaryData {
    pub time_taken_secs: f32,
    pub ghost_types: Vec<GhostType>,
    pub repellent_used_amt: u32,
    pub ghosts_unhaunted: u32,
    pub animated_final_score: i64,
    pub base_score: i64,
    pub difficulty_multiplier: f32,
    pub grade_multiplier: f64,
    pub difficulty: CurrentDifficulty,
    pub average_sanity: f32,
    pub player_count: usize,
    pub alive_count: usize,
    pub full_score: i64,
    pub map_path: String,
    pub mission_successful: bool,
    pub local_player_died: bool,
    pub money_earned: i64,
    pub grade_achieved: Grade,
    pub required_deposit: i64,
    pub mission_reward_base: i64,
    pub deposit_originally_held: i64,
    pub deposit_returned_to_bank: i64,
    pub costs_deducted_from_deposit: i64,
    pub final_bank_total: i64,
    // Economy telemetry (captured before teardown)
    pub abandoned_gear_count: u32,
    pub extra_repellent_refills: u32,
    pub repellent_miss_excess: u32,
    pub ghost_throw_impacts: u32,
    #[serde(default)]
    pub repellents_crafted_count: u32,
    // Itemized settlement & insurer recoupment state (legacy fields retained for UI compat)
    pub ledger_items: Vec<SummaryLineItem>,
    pub insurer_recoup_garnish: i64,
    pub insurer_debt_added: i64,
    pub insurer_debt_remaining: i64,
    pub insurer_risk_tier: u8,
    // Spec 25: Pre-Funded Insurance Reserve settlement fields
    #[serde(default)]
    pub exposed_personal_gear_value: i64,
    #[serde(default)]
    pub insurance_reserve_withheld: i64,
    #[serde(default)]
    pub take_home_bank_payout: i64,
    #[serde(default)]
    pub claimed_from_reserve: i64,
    #[serde(default)]
    pub new_insurance_reserve: i64,
    #[serde(default)]
    pub max_insurance_reserve: i64,
    #[serde(default)]
    pub insurer_absorbed_overage: i64,
    // XP / Level progression snapshot after mission settlement
    pub xp_awarded: i64,
    pub player_level_after: i32,
    pub player_level_progress_after: f32,
    // Post-mission forensic debrief snapshot
    pub forensic: ForensicMissionSnapshot,
    // Spec 19 equipment settlement receipt
    pub gear_receipt: SummaryGearReceipt,
}

pub trait MissionEvaluator: Send + Sync {
    fn calculate_base_score(&self, data: &SummaryData) -> i64;
    fn evaluate_grade(&self, score: i64) -> Grade;
}

#[derive(Resource)]
pub struct ActiveMissionEvaluator(pub Box<dyn MissionEvaluator>);

impl SummaryData {
    pub fn new(ghost_types: Vec<GhostType>, difficulty: CurrentDifficulty) -> Self {
        Self {
            ghost_types,
            difficulty,
            mission_successful: false,
            ..default()
        }
    }

    pub fn calculate_score(&mut self, evaluator: &dyn MissionEvaluator) -> i64 {
        let base_score = evaluator.calculate_base_score(self);
        self.base_score = base_score;
        let difficulty_multiplier = self.difficulty.0.difficulty_score_multiplier();
        self.difficulty_multiplier = difficulty_multiplier;
        let score = (base_score as f32) * difficulty_multiplier;
        self.full_score = score.clamp(0.0, 1000000.0).round() as i64;
        self.full_score
    }
}
