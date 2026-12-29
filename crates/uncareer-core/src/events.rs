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
}

/// Emitted by `uncareer-plugin` when the local player dies.
/// Triggers economic consequences (loss of deposit).
#[derive(Debug, Clone, Message)]
pub struct CareerDeathRecordedEvent {
    pub map_path: String,
    pub difficulty: Difficulty,
}
