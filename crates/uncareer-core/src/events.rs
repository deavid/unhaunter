use crate::grade::Grade;
use bevy::prelude::*;
use undifficulty_core::difficulty::Difficulty;

/// Emitted by `uncareer-plugin` after grade and reward computation.
/// This is the canonical signal for the economy domain.
#[derive(Debug, Clone, Message)]
pub struct CareerRewardCalculatedEvent {
    pub money_earned: i64,
    pub xp_awarded: i64,
    pub deposit_refunded: i64,
    pub grade: Grade,
    pub map_path: String,
    pub difficulty: Difficulty,
    pub mission_successful: bool,
    pub time_taken_secs: f32,
    /// Garnished amount applied toward `ProgressionData.insurer_debt` on winning payouts.
    pub insurer_recoup_garnish: i64,
    /// New uninsured debt added on fatal paid contracts (`required_deposit > 0`).
    pub insurer_debt_added: i64,
    /// Updated remaining insurer debt after this contract settles.
    pub insurer_debt_remaining: i64,
    /// Updated insurer risk tier after this contract settles.
    pub insurer_risk_tier: u8,
    /// Spec 25: amount withheld (`20%` up to cap) into `insurance_reserve` on winning payouts.
    pub reserve_withheld: i64,
    /// Spec 25: liquid cash paid to `bank` after withholding.
    pub take_home_bank: i64,
    /// Spec 25: amount claimed from `insurance_reserve` on defeat / overflow deductions.
    pub reserve_claimed: i64,
    /// Spec 25: updated `insurance_reserve` after settlement (`>= $0`).
    pub new_insurance_reserve: i64,
    /// Spec 25: updated `max_insurance_reserve` after XP/level update.
    pub max_insurance_reserve: i64,
}

/// Emitted by `uncareer-plugin` when the local player dies.
/// Triggers economic consequences (loss of deposit).
#[derive(Debug, Clone, Message)]
pub struct CareerDeathRecordedEvent {
    pub map_path: String,
    pub difficulty: Difficulty,
}
