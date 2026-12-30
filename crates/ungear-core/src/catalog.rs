//! Spec 19 shared gear catalog, agency loaner taper, persistent ownership marker,
//! and mission-end gear return evaluator.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use undifficulty_core::difficulty::Difficulty;
use uninvestigation_core::evidence::Evidence;
use uuid::Uuid;

use crate::difficulty_ext::DifficultyGearExt;
use crate::types::gear::kind::GearKind;

/// Broad category for grouping items in the Equipment Shop & Van Stash UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GearCategory {
    Evidence,
    LightAndRecon,
    Consumable,
    Experimental,
}

/// Static catalog metadata for a single `GearKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GearCatalogEntry {
    pub kind: GearKind,
    pub category: GearCategory,
    pub max_per_van: u32,
    pub price: i64,
    pub evidence: Option<Evidence>,
}

/// Single authoritative table of Spec 19/24 prices and 9-player per-Van max caps.
pub const GEAR_CATALOG: &[GearCatalogEntry] = &[
    // Evidence tools (Ch1..Ch4)
    GearCatalogEntry {
        kind: GearKind::Thermometer,
        category: GearCategory::Evidence,
        max_per_van: 2,
        price: 45,
        evidence: Some(Evidence::FreezingTemp),
    },
    GearCatalogEntry {
        kind: GearKind::EMFMeter,
        category: GearCategory::Evidence,
        max_per_van: 2,
        price: 60,
        evidence: Some(Evidence::EMFLevel5),
    },
    GearCatalogEntry {
        kind: GearKind::UVTorch,
        category: GearCategory::Evidence,
        max_per_van: 2,
        price: 75,
        evidence: Some(Evidence::UVEctoplasm),
    },
    GearCatalogEntry {
        kind: GearKind::Videocam,
        category: GearCategory::Evidence,
        max_per_van: 4,
        price: 200,
        evidence: Some(Evidence::FloatingOrbs),
    },
    GearCatalogEntry {
        kind: GearKind::Recorder,
        category: GearCategory::Evidence,
        max_per_van: 4,
        price: 95,
        evidence: Some(Evidence::EVPRecording),
    },
    GearCatalogEntry {
        kind: GearKind::GeigerCounter,
        category: GearCategory::Evidence,
        max_per_van: 2,
        price: 150,
        evidence: Some(Evidence::CPM500),
    },
    GearCatalogEntry {
        kind: GearKind::RedTorch,
        category: GearCategory::Evidence,
        max_per_van: 2,
        price: 115,
        evidence: Some(Evidence::RLPresence),
    },
    GearCatalogEntry {
        kind: GearKind::SpiritBox,
        category: GearCategory::Evidence,
        max_per_van: 2,
        price: 180,
        evidence: Some(Evidence::SpiritBox),
    },
    // Light & Recon
    GearCatalogEntry {
        kind: GearKind::Flashlight,
        category: GearCategory::LightAndRecon,
        max_per_van: 9,
        price: 25,
        evidence: None,
    },
    GearCatalogEntry {
        kind: GearKind::MotionSensor,
        category: GearCategory::LightAndRecon,
        max_per_van: 4,
        price: 165,
        evidence: None,
    },
    // Consumables
    GearCatalogEntry {
        kind: GearKind::Salt,
        category: GearCategory::Consumable,
        max_per_van: 2,
        price: 55,
        evidence: None,
    },
    GearCatalogEntry {
        kind: GearKind::SageBundle,
        category: GearCategory::Consumable,
        max_per_van: 4,
        price: 95,
        evidence: None,
    },
    GearCatalogEntry {
        kind: GearKind::QuartzStone,
        category: GearCategory::Consumable,
        max_per_van: 4,
        price: 480,
        evidence: None,
    },
    // Experimental (hidden unless experimental_gear_enabled())
    GearCatalogEntry {
        kind: GearKind::Compass,
        category: GearCategory::Experimental,
        max_per_van: 2,
        price: 90,
        evidence: None,
    },
    GearCatalogEntry {
        kind: GearKind::EStaticMeter,
        category: GearCategory::Experimental,
        max_per_van: 2,
        price: 140,
        evidence: None,
    },
    GearCatalogEntry {
        kind: GearKind::IonMeter,
        category: GearCategory::Experimental,
        max_per_van: 2,
        price: 170,
        evidence: None,
    },
];

pub fn catalog_entry(kind: GearKind) -> Option<&'static GearCatalogEntry> {
    GEAR_CATALOG.iter().find(|entry| entry.kind == kind)
}

pub fn gear_price(kind: GearKind) -> Option<i64> {
    catalog_entry(kind).map(|e| e.price)
}

pub fn gear_max_per_van(kind: GearKind) -> u32 {
    catalog_entry(kind).map_or(0, |e| e.max_per_van)
}

/// Derives the contract's minimum required evidence tools (`>= 1` each) directly from
/// the evidence tools active in `difficulty.truck_gear()`:
/// - Ch1: 2 (`Thermometer`, `EMFMeter`)
/// - Ch2: 4 (+ `UVTorch`, `Videocam`)
/// - Ch3: 6 (+ `Recorder`, `GeigerCounter`)
/// - Ch4..MasterChallenge: 8 (+ `RedTorch`, `SpiritBox`)
pub fn required_evidence_tools(difficulty: Difficulty) -> Vec<GearKind> {
    difficulty
        .truck_gear()
        .into_iter()
        .filter(|&kind| catalog_entry(kind).is_some_and(|e| e.evidence.is_some()))
        .collect()
}

// TODO(onboarding-compaction): temporary 0.4.0 agency loaner taper; reshape in one place
// when Mission 0/1 compact onboarding lands.
pub fn agency_loaners(difficulty: Difficulty) -> Vec<GearKind> {
    match difficulty {
        Difficulty::TutorialChapter1 | Difficulty::TutorialChapter2 => {
            let mut list = vec![GearKind::Flashlight];
            list.extend(required_evidence_tools(difficulty));
            list
        }
        Difficulty::TutorialChapter3 => vec![
            GearKind::Flashlight,
            GearKind::Thermometer,
            GearKind::EMFMeter,
            GearKind::UVTorch,
            GearKind::Videocam,
        ],
        Difficulty::TutorialChapter4 | Difficulty::TutorialChapter5 => {
            vec![
                GearKind::Flashlight,
                GearKind::Thermometer,
                GearKind::EMFMeter,
            ]
        }
        Difficulty::StandardChallenge => vec![GearKind::Flashlight],
        Difficulty::HardChallenge | Difficulty::ExpertChallenge | Difficulty::MasterChallenge => {
            Vec::new()
        }
    }
}

/// Authority-only resource inserted when `--free-agency-gear` is passed on the CLI
/// (used by legacy `unplaytest` smoke/benchmark scripts to bypass Spec 19 gear staking).
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DevFreeAgencyGear;

/// Replicated persistent Locker owner attached to every spawned `GearMarker` entity.
/// Strictly decoupled from Replicon's network `Owner(OwnerId)` so grabbing, dropping,
/// docking, or `orphan_catcher` never transfers or strips persistent Locker ownership.
/// - `None`: Agency loaner
/// - `Some(uuid)`: Staked from player `uuid`'s Locker
#[derive(
    Component, Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Reflect,
)]
#[reflect(Component, Default)]
pub struct PersistentGearOwner(pub Option<Uuid>);

/// Outcome category for Spec 19 mission-end gear return evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Reflect)]
pub enum MissionGearOutcome {
    /// At least one player survived and exited with the mission completed.
    Win,
    /// At least one player survived and aborted/returned early.
    Abort,
    /// Team defeat (`living_players == 0`, including solo death).
    Defeat,
}

/// Disposition of a single gear entity at mission end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Reflect)]
pub enum GearReturnDisposition {
    Returned,
    Consumed,
    Lost,
}

/// Pure snapshot of a gear entity's end-of-mission state for `evaluate_gear_return`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GearReturnSample {
    pub kind: GearKind,
    pub docked_in_van: bool,
    pub quartz_cracks: u8,
    pub salt_charges: u8,
    pub sage_active: bool,
    pub sage_consumed: bool,
}

/// Evaluates whether an item returns to its owner's Locker, is consumed, or is lost.
///
/// Spec 25 (Permanent Hardware Preservation):
/// - Consumables (`QuartzStone` if cracked, `Salt` if partially used, `SageBundle` if lit/spent)
///   retain their exact consumption/loss rules.
/// - All permanent hardware ALWAYS returns `GearReturnDisposition::Returned` across
///   `Win`, `Abort`, AND `Defeat`. Tools left outside the Van instead accrue an itemized
///   `"Damaged Equipment Recovery & Repair"` claim via `exposed_personal_gear_value`.
pub fn evaluate_gear_return(
    sample: &GearReturnSample,
    _outcome: MissionGearOutcome,
) -> GearReturnDisposition {
    match sample.kind {
        GearKind::QuartzStone if sample.quartz_cracks > 0 => GearReturnDisposition::Lost,
        GearKind::Salt if sample.salt_charges < 4 => GearReturnDisposition::Consumed,
        GearKind::SageBundle if sample.sage_active || sample.sage_consumed => {
            GearReturnDisposition::Consumed
        }
        _ => GearReturnDisposition::Returned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_evidence_tools_match_curriculum_counts() {
        assert_eq!(
            required_evidence_tools(Difficulty::TutorialChapter1).len(),
            2
        );
        assert_eq!(
            required_evidence_tools(Difficulty::TutorialChapter2).len(),
            4
        );
        assert_eq!(
            required_evidence_tools(Difficulty::TutorialChapter3).len(),
            6
        );
        assert_eq!(
            required_evidence_tools(Difficulty::TutorialChapter4).len(),
            8
        );
        assert_eq!(
            required_evidence_tools(Difficulty::TutorialChapter5).len(),
            8
        );
        assert_eq!(
            required_evidence_tools(Difficulty::StandardChallenge).len(),
            8
        );
        assert_eq!(required_evidence_tools(Difficulty::HardChallenge).len(), 8);
        assert_eq!(
            required_evidence_tools(Difficulty::ExpertChallenge).len(),
            8
        );
        assert_eq!(
            required_evidence_tools(Difficulty::MasterChallenge).len(),
            8
        );
    }

    #[test]
    fn agency_loaner_taper_matches_spec_19() {
        assert_eq!(agency_loaners(Difficulty::TutorialChapter1).len(), 3);
        assert_eq!(agency_loaners(Difficulty::TutorialChapter2).len(), 5);
        assert_eq!(agency_loaners(Difficulty::TutorialChapter3).len(), 5);
        assert_eq!(agency_loaners(Difficulty::TutorialChapter4).len(), 3);
        assert_eq!(
            agency_loaners(Difficulty::StandardChallenge),
            vec![GearKind::Flashlight]
        );
        assert!(agency_loaners(Difficulty::HardChallenge).is_empty());
        assert!(agency_loaners(Difficulty::ExpertChallenge).is_empty());
        assert!(agency_loaners(Difficulty::MasterChallenge).is_empty());
    }

    #[test]
    fn catalog_prices_and_caps_match_spec_19_and_24() {
        assert_eq!(gear_price(GearKind::Flashlight), Some(25));
        assert_eq!(gear_price(GearKind::Thermometer), Some(45));
        assert_eq!(gear_price(GearKind::EMFMeter), Some(60));
        assert_eq!(gear_price(GearKind::UVTorch), Some(75));
        assert_eq!(gear_price(GearKind::Recorder), Some(95));
        assert_eq!(gear_price(GearKind::RedTorch), Some(115));
        assert_eq!(gear_price(GearKind::GeigerCounter), Some(150));
        assert_eq!(gear_price(GearKind::MotionSensor), Some(165));
        assert_eq!(gear_price(GearKind::SpiritBox), Some(180));
        assert_eq!(gear_price(GearKind::Videocam), Some(200));
        assert_eq!(gear_price(GearKind::Salt), Some(55));
        assert_eq!(gear_price(GearKind::SageBundle), Some(95));
        assert_eq!(gear_price(GearKind::QuartzStone), Some(480));
        assert_eq!(gear_price(GearKind::Compass), Some(90));
        assert_eq!(gear_price(GearKind::EStaticMeter), Some(140));
        assert_eq!(gear_price(GearKind::IonMeter), Some(170));
        assert_eq!(gear_max_per_van(GearKind::Flashlight), 9);
        assert_eq!(gear_max_per_van(GearKind::Videocam), 4);
        assert_eq!(gear_max_per_van(GearKind::MotionSensor), 4);
        assert_eq!(gear_max_per_van(GearKind::Recorder), 4);
        assert_eq!(gear_max_per_van(GearKind::Salt), 2);
        assert_eq!(gear_max_per_van(GearKind::SageBundle), 4);
        assert_eq!(gear_max_per_van(GearKind::QuartzStone), 4);
        assert_eq!(gear_max_per_van(GearKind::Thermometer), 2);
        assert_eq!(gear_max_per_van(GearKind::EMFMeter), 2);
    }

    #[test]
    fn evaluate_gear_return_covers_quartz_consumables_and_defeat_van_survival() {
        let cracked_quartz = GearReturnSample {
            kind: GearKind::QuartzStone,
            docked_in_van: true,
            quartz_cracks: 1,
            salt_charges: 4,
            sage_active: false,
            sage_consumed: false,
        };
        assert_eq!(
            evaluate_gear_return(&cracked_quartz, MissionGearOutcome::Win),
            GearReturnDisposition::Lost
        );
        assert_eq!(
            evaluate_gear_return(&cracked_quartz, MissionGearOutcome::Abort),
            GearReturnDisposition::Lost
        );
        assert_eq!(
            evaluate_gear_return(&cracked_quartz, MissionGearOutcome::Defeat),
            GearReturnDisposition::Lost
        );

        let used_salt = GearReturnSample {
            kind: GearKind::Salt,
            docked_in_van: true,
            quartz_cracks: 0,
            salt_charges: 3,
            sage_active: false,
            sage_consumed: false,
        };
        assert_eq!(
            evaluate_gear_return(&used_salt, MissionGearOutcome::Win),
            GearReturnDisposition::Consumed
        );

        let lit_sage = GearReturnSample {
            kind: GearKind::SageBundle,
            docked_in_van: true,
            quartz_cracks: 0,
            salt_charges: 4,
            sage_active: true,
            sage_consumed: false,
        };
        assert_eq!(
            evaluate_gear_return(&lit_sage, MissionGearOutcome::Abort),
            GearReturnDisposition::Consumed
        );

        let tool_in_house = GearReturnSample {
            kind: GearKind::Thermometer,
            docked_in_van: false,
            quartz_cracks: 0,
            salt_charges: 4,
            sage_active: false,
            sage_consumed: false,
        };
        assert_eq!(
            evaluate_gear_return(&tool_in_house, MissionGearOutcome::Win),
            GearReturnDisposition::Returned
        );
        // Spec 25: permanent hardware is always preserved even on Defeat outside the Van.
        assert_eq!(
            evaluate_gear_return(&tool_in_house, MissionGearOutcome::Defeat),
            GearReturnDisposition::Returned
        );
        assert_eq!(
            evaluate_gear_return(&tool_in_house, MissionGearOutcome::Abort),
            GearReturnDisposition::Returned
        );

        let tool_in_van = GearReturnSample {
            docked_in_van: true,
            ..tool_in_house
        };
        assert_eq!(
            evaluate_gear_return(&tool_in_van, MissionGearOutcome::Defeat),
            GearReturnDisposition::Returned
        );
    }
}
