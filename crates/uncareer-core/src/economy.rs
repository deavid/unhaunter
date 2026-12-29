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

use bevy::prelude::Reflect;
use serde::{Deserialize, Serialize};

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

/// Inputs required to settle a mission's monetary ledger (explicitly excludes `time_taken_secs`).
#[derive(Debug, Clone, PartialEq)]
pub struct EconomyInput {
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

        let (ambulance, trauma, therapy, extraction, towing) = split_five_line_death_bill(
            total_death_bill,
            input.average_sanity,
            haunting_still_active,
        );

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
    let gross_objective_payout = if input.total_ghosts > 0 && input.ghosts_unhaunted > 0 {
        let clamped_unhaunted = input.ghosts_unhaunted.min(input.total_ghosts);
        ((reward_base as f64) * (clamped_unhaunted as f64) / (input.total_ghosts as f64)).round()
            as i64
    } else {
        0
    };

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
    let property_incidents = (input.repellent_miss_excess / 4)
        + u32::from(input.repellent_miss_excess >= 2 && input.repellent_miss_excess < 4)
        + input.ghost_throw_impacts;

    // Quick Clean Abort guarantee: zero ghosts unhaunted, alive, zero abandoned gear,
    // zero extra refills, zero property damage => $0 deductions, 100% deposit returned.
    let is_clean_abort = input.ghosts_unhaunted == 0
        && input.abandoned_gear_count == 0
        && input.extra_repellent_refills == 0
        && property_incidents == 0;

    let (refill_fee, property_fee, abandoned_fee) = if is_clean_abort || scale_anchor == 0 {
        (0, 0, 0)
    } else {
        // Tier-scaled unit costs:
        //   $13 deposit   -> refill $2, property $1, abandoned $2/item
        //   $737 deposit  -> refill $44, property $18, abandoned $88/item
        //   $5807 deposit -> refill $348, property $145, abandoned $697/item
        let refill_unit = ((scale_anchor as f64) * 0.06).round().max(2.0) as i64;
        let prop_unit = ((scale_anchor as f64) * 0.025).round().max(1.0) as i64;
        let gear_unit = ((scale_anchor as f64) * 0.12).round().max(2.0) as i64;

        let raw_refill = (input.extra_repellent_refills as i64) * refill_unit;
        let prop_cap = if gross_objective_payout > 0 {
            ((gross_objective_payout as f64) * 0.25).round() as i64
        } else {
            ((paid_anchor as f64) * 0.25).round() as i64
        };
        let raw_prop = ((property_incidents as i64) * prop_unit).min(prop_cap);
        let raw_gear = (input.abandoned_gear_count as i64) * gear_unit;

        // Zero-loss protection on $0-deposit stages: deductions can never exceed payout
        // when no deposit was staked.
        if !is_paid_contract {
            let cap = gross_objective_payout;
            let capped_refill = raw_refill.min(cap);
            let capped_prop = raw_prop.min(cap.saturating_sub(capped_refill));
            let capped_gear = raw_gear.min(cap.saturating_sub(capped_refill + capped_prop));
            (capped_refill, capped_prop, capped_gear)
        } else {
            (raw_refill, raw_prop, raw_gear)
        }
    };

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

    let total_deductions = refill_fee + property_fee + abandoned_fee;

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
        let early = settle_mission_economy(&EconomyInput {
            mission_reward_base: 23,
            required_deposit: 13,
            deposit_originally_held: 13,
            ghosts_unhaunted: 0,
            abandoned_gear_count: 2,
            ..base_win_input()
        });
        assert!(early.total_deductions >= 4 && early.total_deductions <= 13);
        assert_eq!(early.costs_deducted_from_deposit, early.total_deductions);
        assert_eq!(
            early.deposit_returned_to_bank,
            13 - early.costs_deducted_from_deposit
        );

        let late = settle_mission_economy(&EconomyInput {
            mission_reward_base: 2919,
            required_deposit: 5807,
            deposit_originally_held: 5807,
            ghosts_unhaunted: 0,
            abandoned_gear_count: 2,
            ..base_win_input()
        });
        assert!(late.total_deductions >= 500 && late.total_deductions <= 2000);
        assert!(late.total_deductions > early.total_deductions * 50);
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
}
