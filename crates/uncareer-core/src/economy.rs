//! Deterministic post-mission itemized economy and insurer debt settlement.
//!
//! Design invariants (Spec 14):
//! - **Score vs. Money separation:** Mission elapsed time is completely excluded from Money.
//!   Methodical investigations earn the same objective payout as speedruns.
//! - **Quick Clean Abort (`$0` Loss Guarantee):** Aborting alive with zero abandoned gear,
//!   zero extra repellent refills, and zero property damage returns 100% of the stashed deposit
//!   with `$0` deductions.
//! - **Tier-scaled fees:** Unit costs scale proportionally with the contract's deposit/reward tier
//!   so early `$13`-deposit contracts charge `$1–$8` fees while late `$5,807`-deposit contracts
//!   charge `$145–$1,800` fees.
//! - **Bankruptcy safety net:** `$0`-deposit stages (`required_deposit == 0`) never charge
//!   uninsured losses or accumulate `insurer_debt`, keeping them playable at `$0` bank balance.

use crate::progression::{ReserveWithholding, compute_win_withholding, max_insurance_reserve};
use bevy::prelude::Reflect;
use serde::{Deserialize, Serialize};
use undifficulty_core::difficulty::Difficulty;

/// Spec 25: Maximum personal gear capital a player may stake into the Van given `insurance_reserve`.
///
/// Agency loaners count as `$0`. The `$1,000` baseline floor covers `1x` of all 8 baseline
/// evidence tools + `1x` Flashlight (`$945`) even at `$0` reserve.
pub fn covered_loadout_cap(insurance_reserve: i64) -> i64 {
    1_000_i64.saturating_add(2_i64.saturating_mul(insurance_reserve.max(0)))
}

/// Spec 25: Post-death `Esc -> Q` medevac claim (`35%` of `required_coverage`, `$0` on free maps).
pub fn post_death_quit_medevac_claim(required_coverage: i64) -> i64 {
    if required_coverage <= 0 {
        return 0;
    }
    ((required_coverage as f64) * 0.35).round() as i64
}

/// Logical grouping for itemized post-mission ledger rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Reflect)]
pub enum LineItemCategory {
    Objective,
    Deduction,
    EmergencyBill,
    Insurance,
}

/// One transparent line item in the Contract & Insurance Ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Reflect)]
pub struct LineItem {
    pub label: String,
    /// Positive for payouts/credits, negative for deductions/bills/garnishes.
    pub amount: i64,
    pub category: LineItemCategory,
}

/// Maximum insurer risk tier (maps to `+25%` upfront deposit multiplier).
pub const MAX_INSURER_RISK_TIER: u8 = 3;

/// Returns the upfront deposit multiplier for a given `insurer_risk_tier`.
pub fn deposit_risk_multiplier(risk_tier: u8) -> f64 {
    match risk_tier {
        0 => 1.00,
        1 => 1.08,
        2 => 1.16,
        _ => 1.25,
    }
}

/// Returns the effective upfront deposit required for a map given the player's risk tier.
/// `$0`-deposit stages always stay `$0` so broke players can never be soft-locked.
pub fn effective_required_deposit(base_deposit: i64, risk_tier: u8) -> i64 {
    if base_deposit <= 0 {
        return 0;
    }
    ((base_deposit as f64) * deposit_risk_multiplier(risk_tier)).round() as i64
}

/// Returns the recoupment garnish rate applied to positive winning payouts when `insurer_debt > 0`.
pub fn insurer_garnish_rate(insurer_debt: i64, risk_tier: u8) -> f64 {
    if insurer_debt <= 0 {
        return 0.0;
    }
    match risk_tier {
        0 | 1 => 0.15,
        2 => 0.18,
        _ => 0.20,
    }
}

/// Resolves `(mission_reward_base, base_required_deposit)` for a map + active `Difficulty`
/// (before `insurer_risk_tier` multiplier).
///
/// Campaign maps and `$0`-reward practice maps return their raw terms unchanged.
/// Custom missions on paid maps scale payout modestly while steepening deposit faster than reward.
pub fn resolve_contract_terms(
    raw_map_reward: i64,
    raw_map_deposit: i64,
    is_campaign_mission: bool,
    difficulty: Difficulty,
) -> (i64, i64) {
    if is_campaign_mission || raw_map_reward <= 0 {
        return (raw_map_reward.max(0), raw_map_deposit.max(0));
    }
    let r = raw_map_reward as f64;
    let (rew_mult, dep_mult) = match difficulty {
        Difficulty::TutorialChapter1 | Difficulty::TutorialChapter2 => (0.50, 0.0),
        Difficulty::TutorialChapter3 => (0.65, 0.40),
        Difficulty::TutorialChapter4 => (0.80, 0.65),
        Difficulty::TutorialChapter5 => (0.90, 0.80),
        Difficulty::StandardChallenge => (1.00, 0.90),
        Difficulty::HardChallenge => (1.20, 1.40),
        Difficulty::ExpertChallenge => (1.40, 2.00),
        Difficulty::MasterChallenge => (1.65, 2.50),
    };
    let reward = (r * rew_mult).round() as i64;
    let deposit = (r * dep_mult).round() as i64;
    (reward, deposit)
}

/// Unsubsidized chemical synthesis fee charged for the 1st repellent flask on `Hard+`.
pub fn unsubsidized_first_repellent_fee(difficulty: Difficulty) -> i64 {
    match difficulty {
        Difficulty::HardChallenge => 65,
        Difficulty::ExpertChallenge => 110,
        Difficulty::MasterChallenge => 160,
        _ => 0,
    }
}

/// Difficulty-scaled collateral and retrieval overhead multiplier on `Hard+`.
pub fn difficulty_cost_multiplier(difficulty: Difficulty) -> f64 {
    match difficulty {
        Difficulty::HardChallenge => 1.35,
        Difficulty::ExpertChallenge => 1.75,
        Difficulty::MasterChallenge => 2.20,
        _ => 1.0,
    }
}

/// Inputs required to settle a mission's monetary ledger (explicitly excludes `time_taken_secs`).
#[derive(Debug, Clone, PartialEq)]
pub struct EconomyInput {
    pub difficulty: Difficulty,
    pub mission_reward_base: i64,
    pub required_deposit: i64,
    pub deposit_originally_held: i64,
    pub total_ghosts: u32,
    pub ghosts_unhaunted: u32,
    pub player_count: usize,
    pub alive_count: usize,
    pub local_player_died: bool,
    pub average_sanity: f32,
    /// Number of gear items left outside the Van at mission end (floor `DeployedGear` + outside players).
    pub abandoned_gear_count: u32,
    /// Total repellent flasks crafted during the mission (including the 1st flask).
    pub repellents_crafted_count: u32,
    /// Number of extra repellent flasks crafted/used beyond the 1st insurance-covered flask.
    pub extra_repellent_refills: u32,
    /// Wasted repellent spray misses recorded against walls/air/wrong type.
    pub repellent_miss_excess: u32,
    /// Number of ghost object throws while enraged.
    pub ghost_throw_impacts: u32,
    /// Existing insurer debt prior to this mission.
    pub existing_insurer_debt: i64,
    /// Existing insurer risk tier prior to this mission.
    pub existing_insurer_risk_tier: u8,
}

impl Default for EconomyInput {
    fn default() -> Self {
        Self {
            difficulty: Difficulty::StandardChallenge,
            mission_reward_base: 0,
            required_deposit: 0,
            deposit_originally_held: 0,
            total_ghosts: 0,
            ghosts_unhaunted: 0,
            player_count: 1,
            alive_count: 1,
            local_player_died: false,
            average_sanity: 100.0,
            abandoned_gear_count: 0,
            repellents_crafted_count: 0,
            extra_repellent_refills: 0,
            repellent_miss_excess: 0,
            ghost_throw_impacts: 0,
            existing_insurer_debt: 0,
            existing_insurer_risk_tier: 0,
        }
    }
}

/// Full deterministic settlement output for a single mission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EconomySettlement {
    pub mission_successful: bool,
    pub is_incapacitated: bool,
    pub gross_objective_payout: i64,
    pub total_deductions: i64,
    pub money_earned: i64,
    pub deposit_originally_held: i64,
    pub costs_deducted_from_deposit: i64,
    pub deposit_returned_to_bank: i64,
    pub insurer_recoup_garnish: i64,
    pub insurer_debt_added: i64,
    pub insurer_debt_remaining: i64,
    pub insurer_risk_tier: u8,
    pub ledger_items: Vec<LineItem>,
}

impl EconomySettlement {
    /// Net delta applied to the player's bank balance relative to before staking the deposit.
    pub fn net_bank_change(&self) -> i64 {
        self.money_earned + self.deposit_returned_to_bank - self.deposit_originally_held
    }
}

/// Computes the full itemized financial settlement for a completed, aborted, or fatal mission.
///
/// Time is intentionally NOT a parameter of this function: Money depends strictly on
/// objectives completed, physical consumables/gear recovery, collateral damage, emergency
/// medical/extraction bills, and insurer debt recoupment.
pub fn settle_mission_economy(input: &EconomyInput) -> EconomySettlement {
    let deposit_held = input.deposit_originally_held.max(0);
    let required_deposit = input.required_deposit.max(0);
    let reward_base = input.mission_reward_base.max(0);
    let is_paid_contract = required_deposit > 0 || deposit_held > 0;
    let is_incapacitated =
        input.local_player_died || (input.player_count > 0 && input.alive_count == 0);
    let mission_successful =
        !is_incapacitated && input.total_ghosts > 0 && input.ghosts_unhaunted >= input.total_ghosts;

    let mut ledger_items = Vec::new();
    let mut debt = input.existing_insurer_debt.max(0);
    let mut risk_tier = input.existing_insurer_risk_tier.min(MAX_INSURER_RISK_TIER);

    // Tier scaling anchor: uses the larger of required_deposit and deposit_held on paid contracts,
    // falling back to reward_base on $0-deposit maps when calculating win-side consumable costs.
    let paid_anchor = required_deposit.max(deposit_held);
    let scale_anchor = if paid_anchor > 0 {
        paid_anchor
    } else {
        reward_base
    };

    // -------------------------------------------------------------------------
    // Branch 1: Incapacitated / Dead (5-line emergency bill)
    // -------------------------------------------------------------------------
    if is_incapacitated {
        let haunting_still_active =
            input.total_ghosts == 0 || input.ghosts_unhaunted < input.total_ghosts;

        // Zero-loss protection on $0-deposit stages (01A, 01B, tutorials).
        let (total_death_bill, insurer_debt_added) = if !is_paid_contract {
            (0_i64, 0_i64)
        } else {
            // Uninsured overage when dying on a paid contract with active haunting or low sanity
            // or elevated risk tier. Bounded so debt stays recoverable.
            let sanity_deficit = ((100.0 - input.average_sanity.clamp(0.0, 100.0)) / 100.0) as f64;
            let active_factor = if haunting_still_active { 0.15 } else { 0.0 };
            let risk_factor = 0.05 * (risk_tier as f64);
            let overage_rate = (active_factor + sanity_deficit * 0.10 + risk_factor).min(0.35);
            let overage = ((required_deposit as f64) * overage_rate).round() as i64;
            let max_debt_cap = (required_deposit * 2).max(500);
            let raw_bill = deposit_held + overage;
            let actual_added = overage.min(max_debt_cap.saturating_sub(debt));
            (
                deposit_held + actual_added.min(raw_bill - deposit_held),
                actual_added,
            )
        };

        push_five_line_emergency_bill(
            &mut ledger_items,
            total_death_bill,
            input.average_sanity,
            haunting_still_active,
        );

        let costs_deducted_from_deposit = total_death_bill.min(deposit_held);
        let deposit_returned_to_bank = deposit_held.saturating_sub(costs_deducted_from_deposit);

        if is_paid_contract && insurer_debt_added > 0 {
            debt += insurer_debt_added;
            risk_tier = (risk_tier + 1).min(MAX_INSURER_RISK_TIER);
        }

        return EconomySettlement {
            mission_successful: false,
            is_incapacitated: true,
            gross_objective_payout: 0,
            total_deductions: total_death_bill,
            money_earned: 0,
            deposit_originally_held: deposit_held,
            costs_deducted_from_deposit,
            deposit_returned_to_bank,
            insurer_recoup_garnish: 0,
            insurer_debt_added,
            insurer_debt_remaining: debt,
            insurer_risk_tier: risk_tier,
            ledger_items,
        };
    }

    // -------------------------------------------------------------------------
    // Branch 2: Alive (Contract Resolved or Emergency Abort)
    // -------------------------------------------------------------------------
    let gross_objective_payout =
        compute_gross_objective_payout(reward_base, input.total_ghosts, input.ghosts_unhaunted);

    if gross_objective_payout > 0 {
        ledger_items.push(LineItem {
            label: format!(
                "Haunting Expelled ({}/{})",
                input.ghosts_unhaunted.min(input.total_ghosts),
                input.total_ghosts
            ),
            amount: gross_objective_payout,
            category: LineItemCategory::Objective,
        });
    }

    // Compute physical deductions & collateral costs.
    let property_incidents =
        compute_property_incidents(input.repellent_miss_excess, input.ghost_throw_impacts);

    // Quick Clean Abort guarantee: zero ghosts unhaunted, alive, zero flasks crafted,
    // zero abandoned gear, zero extra refills, zero property damage => $0 deductions, 100% deposit returned.
    let is_clean_abort = input.ghosts_unhaunted == 0
        && input.repellents_crafted_count == 0
        && input.abandoned_gear_count == 0
        && input.extra_repellent_refills == 0
        && property_incidents == 0;

    let chem_fee = compute_chem_fee(
        input.difficulty,
        is_paid_contract,
        is_clean_abort,
        input.repellents_crafted_count,
        input.ghosts_unhaunted,
        input.extra_repellent_refills,
    );

    let (refill_fee, property_fee, abandoned_fee) = if is_clean_abort || scale_anchor == 0 {
        (0, 0, 0)
    } else {
        let cost_mult = difficulty_cost_multiplier(input.difficulty);
        let (win_gear_min, win_gear_max, win_gear_cap_pct, _) =
            difficulty_fee_bounds(input.difficulty);
        let is_full_win = input.total_ghosts > 0 && input.ghosts_unhaunted >= input.total_ghosts;
        let gear_unit = if is_full_win {
            // Ghost expelled: nominal van pickup fee (difficulty-scaled).
            ((scale_anchor as f64) * 0.005 * cost_mult)
                .round()
                .clamp(win_gear_min, win_gear_max) as i64
        } else {
            // Ghost still active (survived abort/partial): bounded hazard retrieval.
            ((scale_anchor as f64) * 0.025 * cost_mult)
                .round()
                .clamp(10.0 * cost_mult, 45.0 * cost_mult) as i64
        };

        let (raw_refill, raw_prop) = compute_refill_and_property_fees(
            input.difficulty,
            scale_anchor,
            paid_anchor,
            gross_objective_payout,
            input.extra_repellent_refills,
            property_incidents,
        );
        let raw_gear = {
            let base = (input.abandoned_gear_count as i64) * gear_unit;
            if is_full_win && gross_objective_payout > 0 {
                let win_gear_cap =
                    ((gross_objective_payout as f64) * win_gear_cap_pct).round() as i64;
                base.min(win_gear_cap)
            } else {
                base
            }
        };

        clamp_deductions_if_unpaid(
            is_paid_contract,
            gross_objective_payout,
            raw_refill,
            raw_prop,
            raw_gear,
        )
    };

    if chem_fee > 0 {
        ledger_items.push(LineItem {
            label: "Repellent Synthesis (Unsubsidized)".to_string(),
            amount: -chem_fee,
            category: LineItemCategory::Deduction,
        });
    }
    if input.extra_repellent_refills > 0 || refill_fee > 0 {
        ledger_items.push(LineItem {
            label: format!("Extra Repellent Refill ({})", input.extra_repellent_refills),
            amount: -refill_fee,
            category: LineItemCategory::Deduction,
        });
    }
    if property_incidents > 0 || property_fee > 0 {
        ledger_items.push(LineItem {
            label: "Property / Spray Damage".to_string(),
            amount: -property_fee,
            category: LineItemCategory::Deduction,
        });
    }
    ledger_items.push(LineItem {
        label: if input.abandoned_gear_count > 0 {
            format!("Abandoned Gear Recovery ({})", input.abandoned_gear_count)
        } else {
            "Abandoned Gear Recovery".to_string()
        },
        amount: -abandoned_fee,
        category: LineItemCategory::Deduction,
    });

    let total_deductions = chem_fee + refill_fee + property_fee + abandoned_fee;

    // Apply deductions to objective payout first, then overflow to stashed deposit.
    let (net_before_garnish, costs_deducted_from_deposit) =
        if total_deductions <= gross_objective_payout {
            (gross_objective_payout - total_deductions, 0)
        } else {
            let overflow = total_deductions - gross_objective_payout;
            (0, overflow.min(deposit_held))
        };

    let deposit_returned_to_bank = deposit_held.saturating_sub(costs_deducted_from_deposit);

    // Apply insurer debt recoupment garnish on positive winning payouts.
    let mut insurer_recoup_garnish = 0;
    let money_earned = if net_before_garnish > 0 && debt > 0 {
        let rate = insurer_garnish_rate(debt, risk_tier);
        let raw_garnish = ((net_before_garnish as f64) * rate).round() as i64;
        let garnish = raw_garnish.max(1).min(debt).min(net_before_garnish);
        debt -= garnish;
        if debt <= 0 {
            debt = 0;
            risk_tier = 0;
        }
        insurer_recoup_garnish = garnish;
        ledger_items.push(LineItem {
            label: "Insurer Recoup Garnish".to_string(),
            amount: -garnish,
            category: LineItemCategory::Insurance,
        });
        net_before_garnish - garnish
    } else {
        net_before_garnish
    };

    EconomySettlement {
        mission_successful,
        is_incapacitated: false,
        gross_objective_payout,
        total_deductions,
        money_earned,
        deposit_originally_held: deposit_held,
        costs_deducted_from_deposit,
        deposit_returned_to_bank,
        insurer_recoup_garnish,
        insurer_debt_added: 0,
        insurer_debt_remaining: debt,
        insurer_risk_tier: risk_tier,
        ledger_items,
    }
}

/// Spec 25 inputs for deterministic pre-funded Reserve economy settlement.
#[derive(Debug, Clone, PartialEq)]
pub struct ReserveEconomyInput {
    pub difficulty: Difficulty,
    pub mission_reward_base: i64,
    pub required_coverage: i64,
    pub total_ghosts: u32,
    pub ghosts_unhaunted: u32,
    pub player_count: usize,
    pub alive_count: usize,
    pub local_player_died: bool,
    pub average_sanity: f32,
    /// Total catalog purchase value of non-consumed, non-loaner personal tools left outside the Van.
    pub exposed_personal_gear_value: i64,
    /// Total repellent flasks crafted during the mission (including the 1st flask).
    pub repellents_crafted_count: u32,
    /// Number of extra repellent flasks crafted/used beyond the 1st insurance-covered flask.
    pub extra_repellent_refills: u32,
    /// Wasted repellent spray misses recorded against walls/air/wrong type.
    pub repellent_miss_excess: u32,
    /// Number of ghost object throws while enraged.
    pub ghost_throw_impacts: u32,
    /// Player's `insurance_reserve` before settling this contract.
    pub existing_insurance_reserve: i64,
    /// Player's level after awarding this mission's XP (determines `max_insurance_reserve`).
    pub player_level_after_xp: i32,
}

impl Default for ReserveEconomyInput {
    fn default() -> Self {
        Self {
            difficulty: Difficulty::StandardChallenge,
            mission_reward_base: 0,
            required_coverage: 0,
            total_ghosts: 0,
            ghosts_unhaunted: 0,
            player_count: 1,
            alive_count: 1,
            local_player_died: false,
            average_sanity: 100.0,
            exposed_personal_gear_value: 0,
            repellents_crafted_count: 0,
            extra_repellent_refills: 0,
            repellent_miss_excess: 0,
            ghost_throw_impacts: 0,
            existing_insurance_reserve: 0,
            player_level_after_xp: 1,
        }
    }
}

/// Spec 25 deterministic settlement output for a completed, aborted, or fatal mission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReserveEconomySettlement {
    pub mission_successful: bool,
    pub is_incapacitated: bool,
    pub gross_objective_payout: i64,
    pub total_deductions: i64,
    pub net_payout: i64,
    pub reserve_withheld: i64,
    pub take_home_bank: i64,
    pub reserve_claimed: i64,
    pub insurer_absorbed_overage: i64,
    pub insurance_reserve_before: i64,
    pub insurance_reserve_after: i64,
    pub max_insurance_reserve: i64,
    pub base_medevac_bill: i64,
    pub gear_repair_bill: i64,
    pub ledger_items: Vec<LineItem>,
}

/// Computes Spec 25 itemized settlement under the Pre-Funded Insurance Reserve model.
///
/// Guarantees:
/// - `insurance_reserve_after >= 0` and `take_home_bank >= 0` (zero debt, zero negative bank).
/// - `$0`-coverage contracts (`required_coverage <= 0`) never claim from `insurance_reserve`.
/// - Incapacitation on paid contracts bills `35%–45%` of `required_coverage` plus
///   `round(0.35 * exposed_personal_gear_value * difficulty_cost_multiplier)` as the 6th line
///   `"Damaged Equipment Recovery & Repair"`.
pub fn settle_reserve_mission_economy(input: &ReserveEconomyInput) -> ReserveEconomySettlement {
    let required_coverage = input.required_coverage.max(0);
    let reward_base = input.mission_reward_base.max(0);
    let reserve_before = input.existing_insurance_reserve.max(0);
    let max_reserve = max_insurance_reserve(input.player_level_after_xp);
    let is_paid_contract = required_coverage > 0;
    let is_incapacitated =
        input.local_player_died || (input.player_count > 0 && input.alive_count == 0);
    let mission_successful =
        !is_incapacitated && input.total_ghosts > 0 && input.ghosts_unhaunted >= input.total_ghosts;

    let mut ledger_items = Vec::new();

    // -------------------------------------------------------------------------
    // Branch 1: Incapacitated / Dead (5-line progressive medevac + 6th line gear recovery)
    // -------------------------------------------------------------------------
    if is_incapacitated {
        let haunting_still_active =
            input.total_ghosts == 0 || input.ghosts_unhaunted < input.total_ghosts;

        let (base_medevac_bill, gear_repair_bill) = if !is_paid_contract {
            (0_i64, 0_i64)
        } else {
            let sanity_deficit = ((100.0 - input.average_sanity.clamp(0.0, 100.0)) / 100.0) as f64;
            let active_bonus = if haunting_still_active { 0.04 } else { 0.0 };
            let medevac_rate = (0.35 + active_bonus + 0.06 * sanity_deficit).clamp(0.35, 0.45);
            let medevac = ((required_coverage as f64) * medevac_rate).round() as i64;
            let cost_mult = difficulty_cost_multiplier(input.difficulty);
            let gear_repair = ((input.exposed_personal_gear_value.max(0) as f64) * 0.35 * cost_mult)
                .round() as i64;
            (medevac, gear_repair)
        };

        push_five_line_emergency_bill(
            &mut ledger_items,
            base_medevac_bill,
            input.average_sanity,
            haunting_still_active,
        );
        ledger_items.push(LineItem {
            label: "Damaged Equipment Recovery & Repair".to_string(),
            amount: -gear_repair_bill,
            category: LineItemCategory::EmergencyBill,
        });

        let total_claim = base_medevac_bill + gear_repair_bill;
        let reserve_claimed = total_claim.min(reserve_before);
        let reserve_after = reserve_before - reserve_claimed;
        let insurer_absorbed_overage = total_claim - reserve_claimed;

        return ReserveEconomySettlement {
            mission_successful: false,
            is_incapacitated: true,
            gross_objective_payout: 0,
            total_deductions: total_claim,
            net_payout: 0,
            reserve_withheld: 0,
            take_home_bank: 0,
            reserve_claimed,
            insurer_absorbed_overage,
            insurance_reserve_before: reserve_before,
            insurance_reserve_after: reserve_after,
            max_insurance_reserve: max_reserve,
            base_medevac_bill,
            gear_repair_bill,
            ledger_items,
        };
    }

    // -------------------------------------------------------------------------
    // Branch 2: Alive (Win or Abort)
    // -------------------------------------------------------------------------
    let gross_objective_payout =
        compute_gross_objective_payout(reward_base, input.total_ghosts, input.ghosts_unhaunted);

    if gross_objective_payout > 0 {
        ledger_items.push(LineItem {
            label: format!(
                "Haunting Expelled ({}/{})",
                input.ghosts_unhaunted.min(input.total_ghosts),
                input.total_ghosts
            ),
            amount: gross_objective_payout,
            category: LineItemCategory::Objective,
        });
    }

    let property_incidents =
        compute_property_incidents(input.repellent_miss_excess, input.ghost_throw_impacts);
    let exposed_gear = input.exposed_personal_gear_value.max(0);

    let is_clean_abort = input.ghosts_unhaunted == 0
        && input.repellents_crafted_count == 0
        && exposed_gear == 0
        && input.extra_repellent_refills == 0
        && property_incidents == 0;

    let chem_fee = compute_chem_fee(
        input.difficulty,
        is_paid_contract,
        is_clean_abort,
        input.repellents_crafted_count,
        input.ghosts_unhaunted,
        input.extra_repellent_refills,
    );

    let scale_anchor = if required_coverage > 0 {
        required_coverage
    } else {
        reward_base
    };
    let is_full_win = input.total_ghosts > 0 && input.ghosts_unhaunted >= input.total_ghosts;

    let (refill_fee, property_fee, gear_fee) = if is_clean_abort || scale_anchor == 0 {
        (0, 0, 0)
    } else {
        let cost_mult = difficulty_cost_multiplier(input.difficulty);
        let (_, _, win_gear_cap_pct, _) = difficulty_fee_bounds(input.difficulty);
        let (raw_refill, raw_prop) = compute_refill_and_property_fees(
            input.difficulty,
            scale_anchor,
            required_coverage,
            gross_objective_payout,
            input.extra_repellent_refills,
            property_incidents,
        );
        let raw_gear = if exposed_gear == 0 {
            0
        } else if is_full_win {
            let base = ((exposed_gear as f64) * 0.05 * cost_mult).round() as i64;
            if gross_objective_payout > 0 {
                let win_gear_cap =
                    ((gross_objective_payout as f64) * win_gear_cap_pct).round() as i64;
                base.min(win_gear_cap)
            } else {
                base
            }
        } else {
            ((exposed_gear as f64) * 0.22 * cost_mult).round() as i64
        };

        clamp_deductions_if_unpaid(
            is_paid_contract,
            gross_objective_payout,
            raw_refill,
            raw_prop,
            raw_gear,
        )
    };

    if chem_fee > 0 {
        ledger_items.push(LineItem {
            label: "Repellent Synthesis (Unsubsidized)".to_string(),
            amount: -chem_fee,
            category: LineItemCategory::Deduction,
        });
    }
    if refill_fee > 0 {
        ledger_items.push(LineItem {
            label: format!("Extra Repellent Refill ({})", input.extra_repellent_refills),
            amount: -refill_fee,
            category: LineItemCategory::Deduction,
        });
    }
    if property_fee > 0 {
        ledger_items.push(LineItem {
            label: "Property / Spray Damage".to_string(),
            amount: -property_fee,
            category: LineItemCategory::Deduction,
        });
    }
    if gear_fee > 0 {
        ledger_items.push(LineItem {
            label: if is_full_win {
                "Van Gear Pickup".to_string()
            } else {
                "Hazard Gear Retrieval".to_string()
            },
            amount: -gear_fee,
            category: LineItemCategory::Deduction,
        });
    }

    let total_deductions = chem_fee + refill_fee + property_fee + gear_fee;

    if gross_objective_payout >= total_deductions {
        let net_payout = gross_objective_payout - total_deductions;
        let ReserveWithholding {
            reserve_contribution,
            take_home_bank,
            ..
        } = compute_win_withholding(net_payout, reserve_before, input.player_level_after_xp);

        if net_payout > 0 {
            ledger_items.push(LineItem {
                label: if reserve_contribution > 0 {
                    "Insurance Reserve (20%)".to_string()
                } else {
                    "Insurance Reserve (Maxed)".to_string()
                },
                amount: -reserve_contribution,
                category: LineItemCategory::Insurance,
            });
        }

        ReserveEconomySettlement {
            mission_successful,
            is_incapacitated: false,
            gross_objective_payout,
            total_deductions,
            net_payout,
            reserve_withheld: reserve_contribution,
            take_home_bank,
            reserve_claimed: 0,
            insurer_absorbed_overage: 0,
            insurance_reserve_before: reserve_before,
            insurance_reserve_after: reserve_before + reserve_contribution,
            max_insurance_reserve: max_reserve,
            base_medevac_bill: 0,
            gear_repair_bill: 0,
            ledger_items,
        }
    } else {
        let overflow = total_deductions - gross_objective_payout;
        let claim_requested = if is_paid_contract { overflow } else { 0 };
        let reserve_claimed = claim_requested.min(reserve_before);
        let reserve_after = reserve_before - reserve_claimed;
        let insurer_absorbed_overage = claim_requested - reserve_claimed;

        ReserveEconomySettlement {
            mission_successful,
            is_incapacitated: false,
            gross_objective_payout,
            total_deductions,
            net_payout: 0,
            reserve_withheld: 0,
            take_home_bank: 0,
            reserve_claimed,
            insurer_absorbed_overage,
            insurance_reserve_before: reserve_before,
            insurance_reserve_after: reserve_after,
            max_insurance_reserve: max_reserve,
            base_medevac_bill: 0,
            gear_repair_bill: 0,
            ledger_items,
        }
    }
}

fn compute_gross_objective_payout(
    reward_base: i64,
    total_ghosts: u32,
    ghosts_unhaunted: u32,
) -> i64 {
    if total_ghosts > 0 && ghosts_unhaunted > 0 {
        let clamped_unhaunted = ghosts_unhaunted.min(total_ghosts);
        ((reward_base as f64) * (clamped_unhaunted as f64) / (total_ghosts as f64)).round() as i64
    } else {
        0
    }
}

fn compute_property_incidents(repellent_miss_excess: u32, ghost_throw_impacts: u32) -> u32 {
    (repellent_miss_excess / 4)
        + u32::from((2..4).contains(&repellent_miss_excess))
        + ghost_throw_impacts
}

fn compute_chem_fee(
    difficulty: Difficulty,
    is_paid_contract: bool,
    is_clean_abort: bool,
    repellents_crafted_count: u32,
    ghosts_unhaunted: u32,
    extra_repellent_refills: u32,
) -> i64 {
    if is_paid_contract
        && !is_clean_abort
        && (repellents_crafted_count > 0 || ghosts_unhaunted > 0 || extra_repellent_refills > 0)
    {
        unsubsidized_first_repellent_fee(difficulty)
    } else {
        0
    }
}

fn difficulty_fee_bounds(difficulty: Difficulty) -> (f64, f64, f64, f64) {
    match difficulty {
        Difficulty::HardChallenge => (6.0, 18.0, 0.18, 0.35),
        Difficulty::ExpertChallenge => (12.0, 28.0, 0.25, 0.45),
        Difficulty::MasterChallenge => (18.0, 40.0, 0.35, 0.55),
        _ => (2.0, 10.0, 0.10, 0.25),
    }
}

fn compute_refill_and_property_fees(
    difficulty: Difficulty,
    scale_anchor: i64,
    paid_anchor: i64,
    gross_objective_payout: i64,
    extra_repellent_refills: u32,
    property_incidents: u32,
) -> (i64, i64) {
    let cost_mult = difficulty_cost_multiplier(difficulty);
    let (_, _, _, prop_cap_pct) = difficulty_fee_bounds(difficulty);
    let refill_unit = ((scale_anchor as f64) * 0.06 * cost_mult).round().max(2.0) as i64;
    let prop_unit = ((scale_anchor as f64) * 0.025 * cost_mult).round().max(1.0) as i64;
    let raw_refill = (extra_repellent_refills as i64) * refill_unit;
    let prop_cap = if gross_objective_payout > 0 {
        ((gross_objective_payout as f64) * prop_cap_pct).round() as i64
    } else {
        ((paid_anchor as f64) * prop_cap_pct).round() as i64
    };
    let raw_prop = ((property_incidents as i64) * prop_unit).min(prop_cap);
    (raw_refill, raw_prop)
}

fn clamp_deductions_if_unpaid(
    is_paid_contract: bool,
    gross_objective_payout: i64,
    raw_refill: i64,
    raw_prop: i64,
    raw_gear: i64,
) -> (i64, i64, i64) {
    if !is_paid_contract {
        let cap = gross_objective_payout;
        let capped_refill = raw_refill.min(cap);
        let capped_prop = raw_prop.min(cap.saturating_sub(capped_refill));
        let capped_gear = raw_gear.min(cap.saturating_sub(capped_refill + capped_prop));
        (capped_refill, capped_prop, capped_gear)
    } else {
        (raw_refill, raw_prop, raw_gear)
    }
}

fn push_five_line_emergency_bill(
    ledger_items: &mut Vec<LineItem>,
    total_bill: i64,
    average_sanity: f32,
    haunting_still_active: bool,
) {
    let (ambulance, trauma, therapy, extraction, towing) =
        split_five_line_death_bill(total_bill, average_sanity, haunting_still_active);

    ledger_items.push(LineItem {
        label: "Ambulance Transport".to_string(),
        amount: -ambulance,
        category: LineItemCategory::EmergencyBill,
    });
    ledger_items.push(LineItem {
        label: "Hospital Trauma Recovery".to_string(),
        amount: -trauma,
        category: LineItemCategory::EmergencyBill,
    });
    ledger_items.push(LineItem {
        label: "Post-Incident Sanity Therapy".to_string(),
        amount: -therapy,
        category: LineItemCategory::EmergencyBill,
    });
    ledger_items.push(LineItem {
        label: if haunting_still_active {
            "Hazardous Site Extraction Team".to_string()
        } else {
            "Site Recovery Team (Cleared)".to_string()
        },
        amount: -extraction,
        category: LineItemCategory::EmergencyBill,
    });
    ledger_items.push(LineItem {
        label: "Operations Truck Towing".to_string(),
        amount: -towing,
        category: LineItemCategory::EmergencyBill,
    });
}

/// Splits `total_bill` across the 5 canonical emergency response line items so their sum
/// equals `total_bill` exactly.
fn split_five_line_death_bill(
    total_bill: i64,
    average_sanity: f32,
    haunting_still_active: bool,
) -> (i64, i64, i64, i64, i64) {
    if total_bill <= 0 {
        return (0, 0, 0, 0, 0);
    }

    let sanity_weight = 0.14 + 0.12 * (1.0 - (average_sanity.clamp(0.0, 100.0) / 100.0) as f64);
    let extraction_weight = if haunting_still_active { 0.22 } else { 0.08 };
    let ambulance_weight = 0.16;
    let trauma_weight = 0.30;
    let towing_weight = 0.16;
    let weight_sum =
        ambulance_weight + trauma_weight + sanity_weight + extraction_weight + towing_weight;

    let ambulance = ((total_bill as f64) * (ambulance_weight / weight_sum)).round() as i64;
    let trauma = ((total_bill as f64) * (trauma_weight / weight_sum)).round() as i64;
    let therapy = ((total_bill as f64) * (sanity_weight / weight_sum)).round() as i64;
    let extraction = ((total_bill as f64) * (extraction_weight / weight_sum)).round() as i64;
    let towing = (total_bill - ambulance - trauma - therapy - extraction).max(0);

    // Ensure exact sum even if rounding overshot by 1.
    let sum = ambulance + trauma + therapy + extraction + towing;
    let adjusted_trauma = trauma - (sum - total_bill);
    (ambulance, adjusted_trauma, therapy, extraction, towing)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_win_input() -> EconomyInput {
        EconomyInput {
            difficulty: Difficulty::StandardChallenge,
            mission_reward_base: 384,
            required_deposit: 737,
            deposit_originally_held: 737,
            total_ghosts: 1,
            ghosts_unhaunted: 1,
            player_count: 1,
            alive_count: 1,
            local_player_died: false,
            average_sanity: 85.0,
            abandoned_gear_count: 0,
            repellents_crafted_count: 0,
            extra_repellent_refills: 0,
            repellent_miss_excess: 0,
            ghost_throw_impacts: 0,
            existing_insurer_debt: 0,
            existing_insurer_risk_tier: 0,
        }
    }

    #[test]
    fn money_is_completely_independent_of_mission_time() {
        // EconomyInput does not even accept time_taken_secs; identical physical outcomes
        // yield identical payouts regardless of whether a run took 2 min or 35 min.
        let fast_run = settle_mission_economy(&base_win_input());
        let methodical_run = settle_mission_economy(&base_win_input());
        assert_eq!(fast_run, methodical_run);
        assert_eq!(fast_run.money_earned, 384);
        assert_eq!(fast_run.deposit_returned_to_bank, 737);
        assert_eq!(fast_run.net_bank_change(), 384);
    }

    #[test]
    fn clean_abort_guarantees_zero_loss_and_full_deposit_return() {
        let input = EconomyInput {
            ghosts_unhaunted: 0,
            ..base_win_input()
        };
        let out = settle_mission_economy(&input);
        assert!(!out.mission_successful);
        assert!(!out.is_incapacitated);
        assert_eq!(out.money_earned, 0);
        assert_eq!(out.total_deductions, 0);
        assert_eq!(out.costs_deducted_from_deposit, 0);
        assert_eq!(out.deposit_returned_to_bank, 737);
        assert_eq!(out.net_bank_change(), 0);
    }

    #[test]
    fn abandoned_gear_fee_scales_with_contract_tier() {
        // Survived abort (ghost still active): hazard retrieval fee $10-$45/item.
        let early = settle_mission_economy(&EconomyInput {
            mission_reward_base: 23,
            required_deposit: 13,
            deposit_originally_held: 13,
            ghosts_unhaunted: 0,
            abandoned_gear_count: 2,
            ..base_win_input()
        });
        assert_eq!(early.total_deductions, 20); // 2 * $10 min hazard fee
        assert_eq!(early.costs_deducted_from_deposit, 13); // bounded by deposit held
        assert_eq!(early.deposit_returned_to_bank, 0);

        let late = settle_mission_economy(&EconomyInput {
            mission_reward_base: 2919,
            required_deposit: 5807,
            deposit_originally_held: 5807,
            ghosts_unhaunted: 0,
            abandoned_gear_count: 2,
            ..base_win_input()
        });
        assert_eq!(late.total_deductions, 90); // 2 * $45 max hazard fee
        assert_eq!(late.costs_deducted_from_deposit, 90);
        assert!(late.total_deductions > early.total_deductions);
    }

    #[test]
    fn majestic_theatre_win_abandoned_gear_stays_strongly_profitable() {
        let out = settle_mission_economy(&EconomyInput {
            mission_reward_base: 1297,
            required_deposit: 2050,
            deposit_originally_held: 2050,
            ghosts_unhaunted: 1,
            total_ghosts: 1,
            abandoned_gear_count: 7,
            repellent_miss_excess: 2,
            ..base_win_input()
        });
        assert!(out.mission_successful);
        assert_eq!(out.gross_objective_payout, 1297);
        // 7 * $10 capped pickup fee = $70 (<= 10% of $1,297), NOT $1,722!
        let gear_line = out
            .ledger_items
            .iter()
            .find(|i| i.label.starts_with("Abandoned Gear Recovery"))
            .expect("abandoned gear ledger line");
        assert_eq!(gear_line.amount, -70);
        assert!(
            out.money_earned > 1000,
            "Grade A win must stay strongly profitable"
        );
        assert_eq!(out.deposit_returned_to_bank, 2050);
    }

    #[test]
    fn extra_repellent_and_property_damage_deduct_cleanly_on_win() {
        let out = settle_mission_economy(&EconomyInput {
            extra_repellent_refills: 1,
            ghost_throw_impacts: 1,
            ..base_win_input()
        });
        assert!(out.mission_successful);
        assert_eq!(out.gross_objective_payout, 384);
        assert!(out.total_deductions > 0 && out.total_deductions < 100);
        assert_eq!(out.money_earned, 384 - out.total_deductions);
        assert_eq!(out.deposit_returned_to_bank, 737);
        assert_eq!(out.costs_deducted_from_deposit, 0);
    }

    #[test]
    fn death_produces_five_item_emergency_bill_and_accumulates_bounded_debt() {
        let out = settle_mission_economy(&EconomyInput {
            ghosts_unhaunted: 0,
            alive_count: 0,
            local_player_died: true,
            average_sanity: 20.0,
            ..base_win_input()
        });
        assert!(out.is_incapacitated);
        assert!(!out.mission_successful);
        assert_eq!(out.ledger_items.len(), 5);
        assert!(
            out.ledger_items
                .iter()
                .all(|i| i.category == LineItemCategory::EmergencyBill)
        );

        let bill_sum: i64 = out.ledger_items.iter().map(|i| -i.amount).sum();
        assert_eq!(bill_sum, out.total_deductions);
        assert_eq!(out.costs_deducted_from_deposit, 737);
        assert_eq!(out.deposit_returned_to_bank, 0);
        assert!(out.insurer_debt_added > 0);
        assert_eq!(out.insurer_debt_remaining, out.insurer_debt_added);
        assert_eq!(out.insurer_risk_tier, 1);
    }

    #[test]
    fn insurer_debt_garnishes_future_wins_and_relaxes_risk_tier_when_paid_off() {
        // First win with $120 debt and tier 2: garnishes ~18% of $384 (~$69), leaving $51 debt.
        let win1 = settle_mission_economy(&EconomyInput {
            existing_insurer_debt: 120,
            existing_insurer_risk_tier: 2,
            ..base_win_input()
        });
        assert!(win1.insurer_recoup_garnish > 0);
        assert_eq!(
            win1.insurer_debt_remaining,
            120 - win1.insurer_recoup_garnish
        );
        assert_eq!(win1.money_earned, 384 - win1.insurer_recoup_garnish);
        assert_eq!(win1.insurer_risk_tier, 2);

        // Second win pays off remaining $51 debt -> tier resets to 0.
        let win2 = settle_mission_economy(&EconomyInput {
            existing_insurer_debt: win1.insurer_debt_remaining,
            existing_insurer_risk_tier: win1.insurer_risk_tier,
            ..base_win_input()
        });
        assert_eq!(win2.insurer_recoup_garnish, win1.insurer_debt_remaining);
        assert_eq!(win2.insurer_debt_remaining, 0);
        assert_eq!(win2.insurer_risk_tier, 0);
    }

    #[test]
    fn zero_deposit_stage_bankruptcy_safety_net() {
        // Even at max risk tier, $0-deposit stages stay $0 deposit and never add insurer debt.
        assert_eq!(effective_required_deposit(0, MAX_INSURER_RISK_TIER), 0);
        assert!(effective_required_deposit(100, MAX_INSURER_RISK_TIER) == 125);

        let fatal_free_stage = settle_mission_economy(&EconomyInput {
            mission_reward_base: 10,
            required_deposit: 0,
            deposit_originally_held: 0,
            ghosts_unhaunted: 0,
            alive_count: 0,
            local_player_died: true,
            ..base_win_input()
        });
        assert_eq!(fatal_free_stage.costs_deducted_from_deposit, 0);
        assert_eq!(fatal_free_stage.insurer_debt_added, 0);
        assert_eq!(fatal_free_stage.net_bank_change(), 0);
    }

    #[test]
    fn mission_1_gratification_pays_two_starter_tools() {
        let out = settle_mission_economy(&EconomyInput {
            difficulty: Difficulty::TutorialChapter1,
            mission_reward_base: 120,
            required_deposit: 0,
            deposit_originally_held: 0,
            ..base_win_input()
        });
        assert_eq!(out.money_earned, 120);
        assert_eq!(out.total_deductions, 0);
        assert!(out.money_earned >= 2 * 60); // 2x EMFMeter ($60)
        assert!(out.money_earned >= 45 + 25); // Thermometer ($45) + Flashlight ($25)
    }

    #[test]
    fn one_pass_campaign_solvency_funds_ch3_and_ch4_with_buffer() {
        let stages = [
            // (difficulty, deposit, reward)
            (Difficulty::TutorialChapter1, 0_i64, 120_i64), // 1a
            (Difficulty::TutorialChapter1, 0, 140),         // 1b
            (Difficulty::TutorialChapter1, 50, 165),        // 1c
            (Difficulty::TutorialChapter2, 90, 190),        // 2a
            (Difficulty::TutorialChapter2, 130, 215),       // 2b
            (Difficulty::TutorialChapter2, 170, 240),       // 2c
            (Difficulty::TutorialChapter3, 220, 270),       // 3a (Ch3 buy: $245)
            (Difficulty::TutorialChapter3, 270, 300),       // 3b
            (Difficulty::TutorialChapter3, 320, 335),       // 3c
            (Difficulty::TutorialChapter4, 400, 370),       // 4a (Ch4 buy: $570)
        ];
        let mut bank = 0_i64;
        for (idx, (difficulty, deposit, reward)) in stages.iter().enumerate() {
            if idx == 6 {
                bank -= 245; // Recorder ($95) + GeigerCounter ($150)
            }
            if idx == 9 {
                bank -= 570; // Ch4 mandatory buy budget (Spec 24: $570)
            }
            assert!(
                bank >= *deposit,
                "stage index {idx} bank={bank} cannot cover required_deposit={deposit}"
            );
            let out = settle_mission_economy(&EconomyInput {
                difficulty: *difficulty,
                mission_reward_base: *reward,
                required_deposit: *deposit,
                deposit_originally_held: *deposit,
                ..base_win_input()
            });
            bank += out.net_bank_change();
        }
        assert!(
            bank > 200,
            "expected > $200 liquid buffer after 1-pass stage1a..4a, got {bank}"
        );
    }

    #[test]
    fn custom_map_contract_terms_scale_by_difficulty_and_keep_free_maps_free() {
        assert_eq!(
            resolve_contract_terms(550, 500, false, Difficulty::TutorialChapter1),
            (275, 0)
        );
        assert_eq!(
            resolve_contract_terms(550, 500, false, Difficulty::TutorialChapter2),
            (275, 0)
        );
        assert_eq!(
            resolve_contract_terms(550, 500, false, Difficulty::StandardChallenge),
            (550, 495)
        );
        assert_eq!(
            resolve_contract_terms(550, 500, false, Difficulty::HardChallenge),
            (660, 770)
        );
        assert_eq!(
            resolve_contract_terms(550, 500, false, Difficulty::ExpertChallenge),
            (770, 1100)
        );
        assert_eq!(
            resolve_contract_terms(550, 500, false, Difficulty::MasterChallenge),
            (908, 1375)
        );

        // Campaign maps stay unchanged regardless of difficulty.
        assert_eq!(
            resolve_contract_terms(370, 400, true, Difficulty::MasterChallenge),
            (370, 400)
        );
        // Free practice maps stay $0 / $0 on all difficulties.
        for diff in [
            Difficulty::TutorialChapter1,
            Difficulty::StandardChallenge,
            Difficulty::HardChallenge,
            Difficulty::MasterChallenge,
        ] {
            assert_eq!(resolve_contract_terms(0, 0, false, diff), (0, 0));
        }
    }

    #[test]
    fn master_challenge_margin_squeeze_and_clean_abort_vs_crafted_abort() {
        let (reward, deposit) =
            resolve_contract_terms(550, 500, false, Difficulty::MasterChallenge);
        assert_eq!((reward, deposit), (908, 1375));

        // Sloppy Master win: 1st flask (-$160), 1 extra refill, 6 ghost throws, 4 abandoned items -> <35% net.
        let sloppy = settle_mission_economy(&EconomyInput {
            difficulty: Difficulty::MasterChallenge,
            mission_reward_base: reward,
            required_deposit: deposit,
            deposit_originally_held: deposit,
            repellents_crafted_count: 2,
            extra_repellent_refills: 1,
            ghost_throw_impacts: 6,
            abandoned_gear_count: 4,
            ..base_win_input()
        });
        assert!(
            (sloppy.money_earned as f64) < (reward as f64) * 0.35,
            "sloppy Master win should net <35% of {reward}, got {}",
            sloppy.money_earned
        );
        assert!(
            sloppy
                .ledger_items
                .iter()
                .any(|i| i.label == "Repellent Synthesis (Unsubsidized)" && i.amount == -160)
        );

        // Surgical clean Master win: 1st flask (-$160), 0 refills, 0 abandoned, minimal throws -> >65% net.
        let clean = settle_mission_economy(&EconomyInput {
            difficulty: Difficulty::MasterChallenge,
            mission_reward_base: reward,
            required_deposit: deposit,
            deposit_originally_held: deposit,
            repellents_crafted_count: 1,
            extra_repellent_refills: 0,
            ghost_throw_impacts: 0,
            abandoned_gear_count: 0,
            ..base_win_input()
        });
        assert!(
            (clean.money_earned as f64) > (reward as f64) * 0.65,
            "surgical Master win should net >65% of {reward}, got {}",
            clean.money_earned
        );

        // Clean abort with 0 flasks crafted -> $0 deductions.
        let clean_abort = settle_mission_economy(&EconomyInput {
            difficulty: Difficulty::MasterChallenge,
            mission_reward_base: reward,
            required_deposit: deposit,
            deposit_originally_held: deposit,
            ghosts_unhaunted: 0,
            repellents_crafted_count: 0,
            ..base_win_input()
        });
        assert_eq!(clean_abort.total_deductions, 0);
        assert_eq!(clean_abort.deposit_returned_to_bank, deposit);

        // Abort after crafting 1 flask on Master -> -$160 unsubsidized synthesis fee.
        let crafted_abort = settle_mission_economy(&EconomyInput {
            difficulty: Difficulty::MasterChallenge,
            mission_reward_base: reward,
            required_deposit: deposit,
            deposit_originally_held: deposit,
            ghosts_unhaunted: 0,
            repellents_crafted_count: 1,
            ..base_win_input()
        });
        assert_eq!(crafted_abort.total_deductions, 160);
        assert_eq!(crafted_abort.costs_deducted_from_deposit, 160);
        assert_eq!(crafted_abort.deposit_returned_to_bank, deposit - 160);
    }

    // =========================================================================
    // Spec 25 Unit Tests (Pre-Funded Insurance Reserve & Progressive Step-Down)
    // =========================================================================

    #[test]
    fn spec25_covered_loadout_cap_covers_baseline_kit_at_zero_reserve_and_scales_2x() {
        // $0 (and negative defensive input) -> $1,000 baseline cap, fitting 1x of all 8 evidence tools
        // + Flashlight ($945) while blocking $2,500 heavy duplicate stacks.
        assert_eq!(covered_loadout_cap(-100), 1_000);
        assert_eq!(covered_loadout_cap(0), 1_000);
        assert!(945 <= covered_loadout_cap(0));
        assert!(2_500 > covered_loadout_cap(0));

        // $500 reserve -> $2,000 cap; $750 reserve -> $2,500 cap.
        assert_eq!(covered_loadout_cap(500), 2_000);
        assert_eq!(covered_loadout_cap(750), 2_500);
        assert!(2_500 <= covered_loadout_cap(750));
    }

    #[test]
    fn spec25_clean_15_stage_campaign_unlocks_every_stage_and_earns_3944_bank() {
        // Exact Section 3.A campaign table: (difficulty, base_payout, required_coverage)
        let stages = [
            (Difficulty::TutorialChapter1, 120_i64, 0_i64), // 1a
            (Difficulty::TutorialChapter1, 140, 0),         // 1b
            (Difficulty::TutorialChapter1, 165, 45),        // 1c
            (Difficulty::TutorialChapter2, 190, 75),        // 2a
            (Difficulty::TutorialChapter2, 215, 110),       // 2b
            (Difficulty::TutorialChapter2, 240, 150),       // 2c
            (Difficulty::TutorialChapter3, 270, 195),       // 3a
            (Difficulty::TutorialChapter3, 300, 245),       // 3b
            (Difficulty::TutorialChapter3, 335, 300),       // 3c
            (Difficulty::TutorialChapter4, 370, 360),       // 4a
            (Difficulty::TutorialChapter4, 410, 430),       // 4b
            (Difficulty::TutorialChapter4, 450, 500),       // 4c
            (Difficulty::TutorialChapter5, 500, 585),       // 5a
            (Difficulty::TutorialChapter5, 575, 680),       // 5b
            (Difficulty::TutorialChapter5, 650, 780),       // 5c
        ];
        let expected_reserve_before = [
            0, 24, 52, 85, 123, 166, 214, 268, 328, 395, 469, 551, 641, 741, 856,
        ];

        let mut reserve = 0_i64;
        let mut bank = 0_i64;
        for (idx, ((difficulty, payout, req_cov), &expected_before)) in stages
            .iter()
            .zip(expected_reserve_before.iter())
            .enumerate()
        {
            assert_eq!(
                reserve, expected_before,
                "stage index {idx}: unexpected cumulative reserve before launch"
            );
            assert!(
                reserve >= *req_cov,
                "stage index {idx}: reserve={reserve} failed required_coverage={req_cov}"
            );

            // Simulate natural level progression across chapters (Lv 1 in Ch1-2, Lv 5 Ch3, Lv 7 Ch4, Lv 9 Ch5).
            let level = match difficulty {
                Difficulty::TutorialChapter3 => 5,
                Difficulty::TutorialChapter4 => 7,
                Difficulty::TutorialChapter5 => 9,
                _ => 1,
            };

            let out = settle_reserve_mission_economy(&ReserveEconomyInput {
                difficulty: *difficulty,
                mission_reward_base: *payout,
                required_coverage: *req_cov,
                total_ghosts: 1,
                ghosts_unhaunted: 1,
                player_count: 1,
                alive_count: 1,
                existing_insurance_reserve: reserve,
                player_level_after_xp: level,
                ..Default::default()
            });

            assert!(out.mission_successful);
            assert_eq!(out.reserve_claimed, 0);
            reserve = out.insurance_reserve_after;
            bank += out.take_home_bank;
        }

        // Final stage 5c (payout $650) adds +$130 reserve -> $986 total reserve, and $3,944 liquid bank.
        assert_eq!(reserve, 856 + 130);
        assert_eq!(bank, 3_944);
    }

    #[test]
    fn spec25_withholding_stops_at_max_reserve_and_resumes_after_claim_or_level_up() {
        // Level 1 cap = $500; reserve is $480 -> $200 net payout wants $40 (20%) but caps at $20.
        let capped = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::TutorialChapter2,
            mission_reward_base: 200,
            required_coverage: 150,
            total_ghosts: 1,
            ghosts_unhaunted: 1,
            existing_insurance_reserve: 480,
            player_level_after_xp: 1,
            ..Default::default()
        });
        assert_eq!(capped.reserve_withheld, 20);
        assert_eq!(capped.take_home_bank, 180);
        assert_eq!(capped.insurance_reserve_after, 500);

        // Already at $500 cap -> $0 withheld, 100% take-home to Bank.
        let maxed = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::TutorialChapter2,
            mission_reward_base: 200,
            required_coverage: 150,
            total_ghosts: 1,
            ghosts_unhaunted: 1,
            existing_insurance_reserve: 500,
            player_level_after_xp: 1,
            ..Default::default()
        });
        assert_eq!(maxed.reserve_withheld, 0);
        assert_eq!(maxed.take_home_bank, 200);
        assert_eq!(maxed.insurance_reserve_after, 500);
        assert!(
            maxed
                .ledger_items
                .iter()
                .any(|i| i.label == "Insurance Reserve (Maxed)" && i.amount == 0)
        );

        // Level up to Level 2 (cap = $1,000) -> full 20% ($40) resumes automatically.
        let leveled = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::TutorialChapter2,
            mission_reward_base: 200,
            required_coverage: 150,
            total_ghosts: 1,
            ghosts_unhaunted: 1,
            existing_insurance_reserve: 500,
            player_level_after_xp: 2,
            ..Default::default()
        });
        assert_eq!(leveled.reserve_withheld, 40);
        assert_eq!(leveled.take_home_bank, 160);
        assert_eq!(leveled.insurance_reserve_after, 540);
    }

    #[test]
    fn spec25_death_emits_six_emergency_lines_and_steps_down_progressively_over_three_wipes() {
        // Stage 4C ($500 required coverage), Reserve $551, $300 exposed personal gear, 80% sanity.
        let death1 = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::TutorialChapter4,
            mission_reward_base: 450,
            required_coverage: 500,
            total_ghosts: 1,
            ghosts_unhaunted: 0,
            player_count: 1,
            alive_count: 0,
            local_player_died: true,
            average_sanity: 80.0,
            exposed_personal_gear_value: 300,
            existing_insurance_reserve: 551,
            player_level_after_xp: 7,
            ..Default::default()
        });
        assert!(death1.is_incapacitated);
        assert!(!death1.mission_successful);
        assert_eq!(death1.take_home_bank, 0);
        assert_eq!(death1.ledger_items.len(), 6);
        assert!(
            death1
                .ledger_items
                .iter()
                .all(|i| i.category == LineItemCategory::EmergencyBill)
        );
        // Base medevac = 35%..45% of $500 -> $201; 6th line = round(0.35 * 300 * 1.0) = $105.
        assert!((175..=225).contains(&death1.base_medevac_bill));
        assert_eq!(death1.gear_repair_bill, 105);
        assert_eq!(
            death1.total_deductions,
            death1.base_medevac_bill + death1.gear_repair_bill
        );
        let repair_line = death1
            .ledger_items
            .iter()
            .find(|i| i.label == "Damaged Equipment Recovery & Repair")
            .expect("6th emergency line item");
        assert_eq!(repair_line.amount, -105);
        let bill_sum: i64 = death1.ledger_items.iter().map(|i| -i.amount).sum();
        assert_eq!(bill_sum, death1.total_deductions);

        // Step 1 lands in Chapter 3 territory (~$245, NOT reset to Tutorial 1A!).
        assert!(
            death1.insurance_reserve_after >= 195 && death1.insurance_reserve_after <= 300,
            "1st wipe from 4C should step down to Ch3, got reserve={}",
            death1.insurance_reserve_after
        );

        // Wipe 2 on Stage 3B ($245 coverage, $200 exposed gear) steps down into Chapter 2.
        let death2 = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::TutorialChapter3,
            mission_reward_base: 300,
            required_coverage: 245,
            total_ghosts: 1,
            ghosts_unhaunted: 0,
            player_count: 1,
            alive_count: 0,
            local_player_died: true,
            average_sanity: 80.0,
            exposed_personal_gear_value: 200,
            existing_insurance_reserve: death1.insurance_reserve_after,
            player_level_after_xp: 7,
            ..Default::default()
        });
        assert!(
            death2.insurance_reserve_after >= 45 && death2.insurance_reserve_after < 150,
            "2nd wipe should step down to Ch2/1C, got reserve={}",
            death2.insurance_reserve_after
        );

        // Wipe 3 on Stage 2A ($75 coverage, $150 exposed gear) floors cleanly at >= $0.
        let death3 = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::TutorialChapter2,
            mission_reward_base: 190,
            required_coverage: 75,
            total_ghosts: 1,
            ghosts_unhaunted: 0,
            player_count: 1,
            alive_count: 0,
            local_player_died: true,
            average_sanity: 80.0,
            exposed_personal_gear_value: 150,
            existing_insurance_reserve: death2.insurance_reserve_after,
            player_level_after_xp: 7,
            ..Default::default()
        });
        assert!(death3.insurance_reserve_after >= 0);
        assert_eq!(
            death3.reserve_claimed + death3.insurer_absorbed_overage,
            death3.total_deductions
        );
    }

    #[test]
    fn spec25_death_scales_repair_line_with_difficulty_and_charges_zero_when_docked() {
        let hard_death = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::HardChallenge,
            mission_reward_base: 500,
            required_coverage: 700,
            total_ghosts: 1,
            ghosts_unhaunted: 0,
            player_count: 1,
            alive_count: 0,
            local_player_died: true,
            average_sanity: 100.0,
            exposed_personal_gear_value: 400,
            existing_insurance_reserve: 2_000,
            player_level_after_xp: 8,
            ..Default::default()
        });
        // round(0.35 * 400 * 1.35) = 189
        assert_eq!(hard_death.gear_repair_bill, 189);
        // Active haunting + 100% sanity -> 39% of $700 = $273
        assert_eq!(hard_death.base_medevac_bill, 273);

        // Cleared haunting + 100% sanity + all personal gear safely DockedInVan ($0 exposed).
        let docked_death = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::HardChallenge,
            mission_reward_base: 500,
            required_coverage: 700,
            total_ghosts: 1,
            ghosts_unhaunted: 1,
            player_count: 1,
            alive_count: 0,
            local_player_died: true,
            average_sanity: 100.0,
            exposed_personal_gear_value: 0,
            existing_insurance_reserve: 2_000,
            player_level_after_xp: 8,
            ..Default::default()
        });
        assert_eq!(docked_death.base_medevac_bill, 245); // exact 35% floor
        assert_eq!(docked_death.gear_repair_bill, 0);
    }

    #[test]
    fn spec25_alive_win_and_abort_value_proportional_gear_fees_and_overflow_claims() {
        // Full win: 5% pickup fee = round(0.05 * 400 * 1.0) = $20 (under 10% of $450 = $45 cap).
        let win = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::StandardChallenge,
            mission_reward_base: 450,
            required_coverage: 405,
            total_ghosts: 1,
            ghosts_unhaunted: 1,
            exposed_personal_gear_value: 400,
            existing_insurance_reserve: 405,
            player_level_after_xp: 5,
            ..Default::default()
        });
        assert!(win.mission_successful);
        assert_eq!(win.total_deductions, 20);
        assert_eq!(win.net_payout, 430);
        assert_eq!(win.reserve_withheld, 86);
        assert_eq!(win.take_home_bank, 344);
        assert_eq!(win.reserve_claimed, 0);
        assert_eq!(win.insurance_reserve_after, 491);

        // Full win with huge exposed gear value ($3,000) is capped at 10% of payout ($45).
        let capped_win = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::StandardChallenge,
            mission_reward_base: 450,
            required_coverage: 405,
            total_ghosts: 1,
            ghosts_unhaunted: 1,
            exposed_personal_gear_value: 3_000,
            existing_insurance_reserve: 405,
            player_level_after_xp: 5,
            ..Default::default()
        });
        assert_eq!(capped_win.total_deductions, 45);
        assert_eq!(capped_win.net_payout, 405);

        // Clean abort: 0 ghosts, 0 crafted, 0 exposed, 0 refills, 0 incidents => $0 deductions, $0 claim.
        let clean_abort = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::StandardChallenge,
            mission_reward_base: 450,
            required_coverage: 405,
            total_ghosts: 1,
            ghosts_unhaunted: 0,
            exposed_personal_gear_value: 0,
            existing_insurance_reserve: 405,
            player_level_after_xp: 5,
            ..Default::default()
        });
        assert_eq!(clean_abort.total_deductions, 0);
        assert_eq!(clean_abort.reserve_claimed, 0);
        assert_eq!(clean_abort.insurance_reserve_after, 405);
        assert!(clean_abort.ledger_items.is_empty());

        // Survived abort on paid contract leaving $500 of personal gear indoors:
        // 22% hazard retrieval = round(0.22 * 500 * 1.0) = $110 -> claimed from Reserve ($405 -> $295).
        let dirty_abort = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::StandardChallenge,
            mission_reward_base: 450,
            required_coverage: 405,
            total_ghosts: 1,
            ghosts_unhaunted: 0,
            exposed_personal_gear_value: 500,
            existing_insurance_reserve: 405,
            player_level_after_xp: 5,
            ..Default::default()
        });
        assert_eq!(dirty_abort.total_deductions, 110);
        assert_eq!(dirty_abort.net_payout, 0);
        assert_eq!(dirty_abort.take_home_bank, 0);
        assert_eq!(dirty_abort.reserve_claimed, 110);
        assert_eq!(dirty_abort.insurance_reserve_after, 295);
    }

    #[test]
    fn spec25_zero_coverage_safety_net_and_post_death_quit_medevac_claim() {
        // $0-coverage contract: death never touches reserve, even with exposed gear.
        let free_death = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::TutorialChapter1,
            mission_reward_base: 120,
            required_coverage: 0,
            total_ghosts: 1,
            ghosts_unhaunted: 0,
            player_count: 1,
            alive_count: 0,
            local_player_died: true,
            exposed_personal_gear_value: 300,
            existing_insurance_reserve: 50,
            player_level_after_xp: 1,
            ..Default::default()
        });
        assert_eq!(free_death.total_deductions, 0);
        assert_eq!(free_death.reserve_claimed, 0);
        assert_eq!(free_death.insurance_reserve_after, 50);

        // $0-coverage contract: abort with exposed gear never touches reserve.
        let free_abort = settle_reserve_mission_economy(&ReserveEconomyInput {
            difficulty: Difficulty::TutorialChapter1,
            mission_reward_base: 120,
            required_coverage: 0,
            total_ghosts: 1,
            ghosts_unhaunted: 0,
            exposed_personal_gear_value: 300,
            existing_insurance_reserve: 50,
            player_level_after_xp: 1,
            ..Default::default()
        });
        assert_eq!(free_abort.total_deductions, 0);
        assert_eq!(free_abort.reserve_claimed, 0);
        assert_eq!(free_abort.insurance_reserve_after, 50);

        // Post-death Esc -> Q claim: $0 on free maps, 35% of required_coverage on paid maps.
        assert_eq!(post_death_quit_medevac_claim(0), 0);
        assert_eq!(post_death_quit_medevac_claim(-10), 0);
        assert_eq!(post_death_quit_medevac_claim(500), 175);
        assert_eq!(post_death_quit_medevac_claim(45), 16);
    }
}
