use serde::{Deserialize, Serialize};

/// Spec 25: Maximum pre-funded insurance reserve allowed at `player_level` (`$500 * max(1, level)`).
pub fn max_insurance_reserve(player_level: i32) -> i64 {
    500_i64.saturating_mul(i64::from(player_level.max(1)))
}

/// Result of applying Spec 25's automatic `20%` win withholding toward `insurance_reserve`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReserveWithholding {
    /// Amount withheld from `net_payout` into `insurance_reserve` (`$0` once capped).
    pub reserve_contribution: i64,
    /// Remaining take-home cash credited to `bank`.
    pub take_home_bank: i64,
    /// Player level used to evaluate `max_insurance_reserve`.
    pub new_player_level: i32,
    /// Reserve ceiling at `new_player_level`.
    pub max_reserve: i64,
}

/// Computes Spec 25's automatic `20%` win withholding against `current_reserve` and the
/// post-level-up ceiling `max_insurance_reserve(new_player_level)`.
pub fn compute_win_withholding(
    net_payout: i64,
    current_reserve: i64,
    new_player_level: i32,
) -> ReserveWithholding {
    let effective_level = new_player_level.max(1);
    let max_reserve = max_insurance_reserve(effective_level);
    if net_payout <= 0 {
        return ReserveWithholding {
            reserve_contribution: 0,
            take_home_bank: 0,
            new_player_level: effective_level,
            max_reserve,
        };
    }

    let room_left = (max_reserve - current_reserve.max(0)).max(0);
    let raw_withholding = ((net_payout as f64) * 0.20).round() as i64;
    let reserve_contribution = raw_withholding.clamp(0, net_payout).min(room_left);
    let take_home_bank = net_payout - reserve_contribution;

    ReserveWithholding {
        reserve_contribution,
        take_home_bank,
        new_player_level: effective_level,
        max_reserve,
    }
}

/// Summary of legacy Spec 14/19/24 insurance fields migrated to Spec 25.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LegacyInsuranceMigration {
    pub refunded_deposit: i64,
    pub cleared_debt: i64,
    pub cleared_risk_tier: u8,
    pub clamped_negative_balances: bool,
}

impl LegacyInsuranceMigration {
    /// Returns `true` if any field on `ProgressionData` was modified by migration.
    pub fn any_changed(&self) -> bool {
        self.refunded_deposit > 0
            || self.cleared_debt != 0
            || self.cleared_risk_tier > 0
            || self.clamped_negative_balances
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(default)]
pub struct ProgressionData {
    pub bank: i64,
    /// Spec 25: Pre-funded contractor liability reserve (`>= $0`, capped at `max_insurance_reserve`).
    #[serde(default)]
    pub insurance_reserve: i64,
    /// Legacy Spec 14/19 upfront deposit escrow (migrated to `bank` and zeroed on load/recovery).
    #[serde(default)]
    pub insurance_deposit: i64,
    #[serde(default)]
    pub player_xp: i64,
    #[serde(default)]
    pub player_level: i32,
    /// Legacy uninsured emergency-response debt (zeroed by Spec 25 migration).
    #[serde(default)]
    pub insurer_debt: i64,
    /// Legacy insurer risk rating tier (zeroed by Spec 25 migration).
    #[serde(default)]
    pub insurer_risk_tier: u8,
}

impl Default for ProgressionData {
    fn default() -> Self {
        Self {
            bank: 0,
            insurance_reserve: 0,
            insurance_deposit: 0,
            player_xp: 0,
            player_level: 1,
            insurer_debt: 0,
            insurer_risk_tier: 0,
        }
    }
}

impl ProgressionData {
    /// Calculates the player level based on player_xp.
    pub fn calculate_player_level(player_xp: i64) -> f64 {
        let n: f64 = 250.0;
        let k: f64 = 1.5;
        (player_xp as f64 / n + 1.0).powf(k.recip())
    }

    /// Updates the player_level field based on the current player_xp.
    pub fn update_level(&mut self) {
        self.player_level = Self::calculate_player_level(self.player_xp).floor() as i32;
    }

    /// Gets the current progress towards the next level as a float between 0.0 and 1.0.
    pub fn get_level_progress(&self) -> f32 {
        (Self::calculate_player_level(self.player_xp).fract()) as f32
    }

    /// Returns the Spec 25 reserve ceiling (`$500 * max(1, player_level)`).
    pub fn max_insurance_reserve(&self) -> i64 {
        max_insurance_reserve(self.player_level)
    }

    /// Returns the remaining headroom before `insurance_reserve` hits `max_insurance_reserve()`.
    pub fn reserve_headroom(&self) -> i64 {
        (self.max_insurance_reserve() - self.insurance_reserve.max(0)).max(0)
    }

    /// Voluntarily transfers up to `amount` from `bank` into `insurance_reserve` (one-way),
    /// clamped by available `bank` and remaining headroom to `max_insurance_reserve()`.
    /// Returns the actual transferred dollar amount.
    pub fn top_up_insurance_reserve(&mut self, amount: i64) -> i64 {
        if amount <= 0 {
            return 0;
        }
        let available_bank = self.bank.max(0);
        let headroom = self.reserve_headroom();
        let transferred = amount.min(available_bank).min(headroom).max(0);
        if transferred > 0 {
            self.bank -= transferred;
            self.insurance_reserve = self.insurance_reserve.max(0) + transferred;
        }
        transferred
    }

    /// Predicts `player_level` after adding `xp_awarded` without mutating `self`.
    pub fn level_after_xp(&self, xp_awarded: i64) -> i32 {
        let new_xp = self.player_xp.saturating_add(xp_awarded.max(0)).max(0);
        let computed = Self::calculate_player_level(new_xp).floor() as i32;
        self.player_level.max(computed).max(1)
    }

    /// Previews Spec 25 `20%` win withholding (computing post-level-up cap first) without mutating `self`.
    pub fn preview_win_withholding(&self, net_payout: i64, xp_awarded: i64) -> ReserveWithholding {
        let new_level = self.level_after_xp(xp_awarded);
        compute_win_withholding(net_payout, self.insurance_reserve, new_level)
    }

    /// Applies `xp_awarded` (updating `player_level` first) and settles `net_payout` across
    /// `insurance_reserve` (`20%` up to `max_insurance_reserve(new_level)`) and `bank`.
    pub fn apply_win_withholding(
        &mut self,
        net_payout: i64,
        xp_awarded: i64,
    ) -> ReserveWithholding {
        if xp_awarded > 0 {
            self.player_xp = self.player_xp.saturating_add(xp_awarded);
            let computed = Self::calculate_player_level(self.player_xp.max(0)).floor() as i32;
            self.player_level = self.player_level.max(computed).max(1);
        }
        let withholding =
            compute_win_withholding(net_payout, self.insurance_reserve, self.player_level.max(1));
        self.insurance_reserve = self.insurance_reserve.max(0) + withholding.reserve_contribution;
        self.bank = self.bank.max(0) + withholding.take_home_bank;
        withholding
    }

    /// Deducts a claim from `insurance_reserve`, floored at `$0` (never touches `bank`).
    /// Returns the actual dollar amount deducted from `insurance_reserve`.
    pub fn apply_reserve_claim(&mut self, claim: i64) -> i64 {
        let reserve_before = self.insurance_reserve.max(0);
        let deducted = claim.max(0).min(reserve_before);
        self.insurance_reserve = reserve_before - deducted;
        deducted
    }

    /// Spec-18-safe, idempotent migration from legacy `insurance_deposit` / `insurer_debt` /
    /// `insurer_risk_tier` to Spec 25's non-negative `bank` + `insurance_reserve` model.
    pub fn migrate_legacy_insurance(&mut self) -> LegacyInsuranceMigration {
        let mut out = LegacyInsuranceMigration::default();

        if self.bank < 0 {
            self.bank = 0;
            out.clamped_negative_balances = true;
        }
        if self.insurance_reserve < 0 {
            self.insurance_reserve = 0;
            out.clamped_negative_balances = true;
        }
        if self.insurance_deposit > 0 {
            self.bank = self.bank.saturating_add(self.insurance_deposit);
            out.refunded_deposit = self.insurance_deposit;
            self.insurance_deposit = 0;
        } else if self.insurance_deposit < 0 {
            self.insurance_deposit = 0;
            out.clamped_negative_balances = true;
        }
        if self.insurer_debt != 0 {
            out.cleared_debt = self.insurer_debt;
            self.insurer_debt = 0;
        }
        if self.insurer_risk_tier > 0 {
            out.cleared_risk_tier = self.insurer_risk_tier;
            self.insurer_risk_tier = 0;
        }

        out
    }

    /// Computes the effective upfront deposit required for a contract given the player's
    /// current `insurer_risk_tier`. `$0`-deposit contracts always return `$0`.
    pub fn effective_required_deposit(&self, base_deposit: i64) -> i64 {
        crate::economy::effective_required_deposit(base_deposit, self.insurer_risk_tier)
    }

    /// Updates the player insurance deposit and bank balance.
    /// Returns an error message if the bank balance is insufficient.
    pub fn update_deposit(&mut self, required_deposit: i64) -> Result<(), String> {
        let additional_needed = required_deposit - self.insurance_deposit;

        match additional_needed.cmp(&0) {
            std::cmp::Ordering::Greater => {
                if self.bank >= additional_needed {
                    self.bank -= additional_needed;
                    self.insurance_deposit += additional_needed;
                } else {
                    return Err(format!(
                        "Insufficient Money in Bank for deposit. Required: ${}, Available: ${}",
                        required_deposit, self.bank
                    ));
                }
            }
            std::cmp::Ordering::Less => {
                let refund = -additional_needed;
                self.bank += refund;
                self.insurance_deposit -= refund;
            }
            std::cmp::Ordering::Equal => {}
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_insurance_reserve_scales_at_500_per_level_with_level_1_floor() {
        assert_eq!(max_insurance_reserve(-3), 500);
        assert_eq!(max_insurance_reserve(0), 500);
        assert_eq!(max_insurance_reserve(1), 500);
        assert_eq!(max_insurance_reserve(2), 1_000);
        assert_eq!(max_insurance_reserve(5), 2_500);
        assert_eq!(max_insurance_reserve(7), 3_500);
        assert_eq!(max_insurance_reserve(9), 4_500);
        assert_eq!(max_insurance_reserve(10), 5_000);
    }

    #[test]
    fn top_up_insurance_reserve_clamps_to_bank_and_headroom() {
        let mut prog = ProgressionData {
            bank: 300,
            insurance_reserve: 350,
            player_level: 1, // cap = 500, headroom = 150
            ..Default::default()
        };

        // Non-positive requests transfer $0.
        assert_eq!(prog.top_up_insurance_reserve(0), 0);
        assert_eq!(prog.top_up_insurance_reserve(-50), 0);

        // Requested $200, bank has $300, headroom is $150 -> transfers $150.
        assert_eq!(prog.top_up_insurance_reserve(200), 150);
        assert_eq!(prog.bank, 150);
        assert_eq!(prog.insurance_reserve, 500);
        assert_eq!(prog.reserve_headroom(), 0);

        // Already capped -> transfers $0.
        assert_eq!(prog.top_up_insurance_reserve(50), 0);
        assert_eq!(prog.bank, 150);

        // Level up raises cap to $1,000, bank only has $150 -> clamped by bank.
        prog.player_level = 2;
        assert_eq!(prog.top_up_insurance_reserve(400), 150);
        assert_eq!(prog.bank, 0);
        assert_eq!(prog.insurance_reserve, 650);
    }

    #[test]
    fn win_withholding_uses_post_level_up_cap_and_stops_at_ceiling() {
        // Level 1 (xp = 400, cap = 500) already sitting at $500 reserve.
        // Earning +100 XP crosses 458 XP into Level 2 (cap = $1,000), unlocking headroom!
        let mut prog = ProgressionData {
            bank: 0,
            insurance_reserve: 500,
            player_xp: 400,
            player_level: 1,
            ..Default::default()
        };
        let preview = prog.preview_win_withholding(200, 100);
        assert_eq!(preview.new_player_level, 2);
        assert_eq!(preview.max_reserve, 1_000);
        assert_eq!(preview.reserve_contribution, 40);
        assert_eq!(preview.take_home_bank, 160);

        let applied = prog.apply_win_withholding(200, 100);
        assert_eq!(applied, preview);
        assert_eq!(prog.player_level, 2);
        assert_eq!(prog.insurance_reserve, 540);
        assert_eq!(prog.bank, 160);

        // Fill reserve to $1,000 cap, then win without leveling up -> $0 withheld, 100% bank.
        prog.insurance_reserve = 1_000;
        let capped = prog.apply_win_withholding(300, 0);
        assert_eq!(capped.reserve_contribution, 0);
        assert_eq!(capped.take_home_bank, 300);
        assert_eq!(prog.insurance_reserve, 1_000);
        assert_eq!(prog.bank, 460);

        // After a claim drops reserve below cap, withholding automatically resumes.
        assert_eq!(prog.apply_reserve_claim(150), 150);
        assert_eq!(prog.insurance_reserve, 850);
        let resumed = prog.apply_win_withholding(300, 0);
        assert_eq!(resumed.reserve_contribution, 60);
        assert_eq!(resumed.take_home_bank, 240);
        assert_eq!(prog.insurance_reserve, 910);
        assert_eq!(prog.bank, 700);
    }

    #[test]
    fn legacy_migration_refunds_deposit_clears_debt_and_is_idempotent() {
        let mut prog = ProgressionData {
            bank: 250,
            insurance_reserve: 100,
            insurance_deposit: 400,
            player_xp: 1_200,
            player_level: 3,
            insurer_debt: 320,
            insurer_risk_tier: 2,
        };

        let first = prog.migrate_legacy_insurance();
        assert!(first.any_changed());
        assert_eq!(first.refunded_deposit, 400);
        assert_eq!(first.cleared_debt, 320);
        assert_eq!(first.cleared_risk_tier, 2);
        assert_eq!(prog.bank, 650);
        assert_eq!(prog.insurance_reserve, 100);
        assert_eq!(prog.insurance_deposit, 0);
        assert_eq!(prog.insurer_debt, 0);
        assert_eq!(prog.insurer_risk_tier, 0);
        assert_eq!(prog.player_xp, 1_200);
        assert_eq!(prog.player_level, 3);

        // Second pass must be a strict no-op.
        let second = prog.migrate_legacy_insurance();
        assert!(!second.any_changed());
        assert_eq!(prog.bank, 650);
        assert_eq!(prog.insurance_reserve, 100);
    }
}
