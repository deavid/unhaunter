//! Extension trait for Difficulty to access gear-related settings
//!
//! This trait breaks the dependency inversion: instead of undifficulty-core depending on ungear-core,
//! ungear-core now provides this extension trait to define what gear is available for each difficulty.

use crate::types::gear::kind::{GearKind, PlayerGearKind};
use std::sync::atomic::{AtomicBool, Ordering};
use undifficulty_core::difficulty::Difficulty;

static EXPERIMENTAL_GEAR_CLI_FLAG: AtomicBool = AtomicBool::new(false);

/// Enables or disables experimental gear (`Compass`, `EStaticMeter`, `IonMeter`) from CLI args
/// (`--experimental-gear`).
pub fn set_experimental_gear_flag(enabled: bool) {
    EXPERIMENTAL_GEAR_CLI_FLAG.store(enabled, Ordering::Relaxed);
}

/// Returns `true` when experimental candidate meters (`Compass`, `EStaticMeter`, `IonMeter`)
/// are unlocked via `--experimental-gear` or `UNHAUNTER_EXPERIMENTAL_GEAR=1` / `"true"`.
/// Defaults to `false`.
pub fn experimental_gear_enabled() -> bool {
    if EXPERIMENTAL_GEAR_CLI_FLAG.load(Ordering::Relaxed) {
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(val) = std::env::var("UNHAUNTER_EXPERIMENTAL_GEAR") {
            let trimmed = val.trim();
            if trimmed == "1" || trimmed.eq_ignore_ascii_case("true") {
                return true;
            }
        }
    }
    false
}

/// Extension trait providing gear-related difficulty settings.
///
/// This trait is implemented by `Difficulty` to provide loadout information without creating a
/// dependency from undifficulty-core to ungear-core.
pub trait DifficultyGearExt {
    /// Returns the truck gear available for this difficulty.
    fn truck_gear(&self) -> Vec<GearKind>;

    /// Returns the player's starting gear for this difficulty.
    fn player_gear(&self) -> PlayerGearKind;
}

impl DifficultyGearExt for Difficulty {
    fn truck_gear(&self) -> Vec<GearKind> {
        use crate::types::gear::kind::GearKind::*;
        let mut gear = Vec::new();

        match self {
            Difficulty::TutorialChapter1 => {
                gear.push(Flashlight);
                gear.push(Thermometer);
                gear.push(EMFMeter);
            }
            Difficulty::TutorialChapter2 => {
                gear.extend(Difficulty::TutorialChapter1.truck_gear());
                gear.push(UVTorch);
                gear.push(Videocam);
            }
            Difficulty::TutorialChapter3 => {
                gear.extend(Difficulty::TutorialChapter2.truck_gear());
                gear.push(Recorder);
                gear.push(GeigerCounter);
            }
            Difficulty::TutorialChapter4 => {
                gear.extend(Difficulty::TutorialChapter3.truck_gear());
                gear.push(SpiritBox);
                gear.push(RedTorch);
                gear.push(MotionSensor);
            }
            Difficulty::TutorialChapter5 => {
                gear.extend(Difficulty::TutorialChapter4.truck_gear());
                gear.push(Salt);
                gear.push(QuartzStone);
                gear.push(SageBundle);
            }
            // For StandardChallenge and above, they get all gear from TutorialChapter5
            Difficulty::StandardChallenge
            | Difficulty::HardChallenge
            | Difficulty::ExpertChallenge
            | Difficulty::MasterChallenge => {
                gear = Difficulty::TutorialChapter5.truck_gear();
            }
        }

        // Spec 12 §3: unlock Compass, EStaticMeter, and IonMeter on TutorialChapter4+ and
        // all Challenge difficulties only when the experimental gear runtime flag is enabled.
        // Keep ThermalImager and Photocam disabled until dedicated specs exist.
        if experimental_gear_enabled()
            && !matches!(
                self,
                Difficulty::TutorialChapter1
                    | Difficulty::TutorialChapter2
                    | Difficulty::TutorialChapter3
            )
        {
            for experimental in [Compass, EStaticMeter, IonMeter] {
                if !gear.contains(&experimental) {
                    gear.push(experimental);
                }
            }
        }
        gear
    }

    fn player_gear(&self) -> PlayerGearKind {
        match self {
            Difficulty::TutorialChapter1 => PlayerGearKind {
                left_hand: GearKind::Flashlight,
                right_hand: GearKind::Thermometer,
                inventory: vec![GearKind::EMFMeter, GearKind::None],
            },
            Difficulty::TutorialChapter2 => PlayerGearKind {
                left_hand: GearKind::UVTorch,
                right_hand: GearKind::Thermometer,
                inventory: vec![GearKind::Videocam, GearKind::EMFMeter],
            },
            _ => PlayerGearKind {
                left_hand: GearKind::Flashlight,
                right_hand: GearKind::None,
                inventory: vec![GearKind::None, GearKind::None],
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_sensor_ships_on_tutorial_4_plus_and_challenges_only() {
        for early in [
            Difficulty::TutorialChapter1,
            Difficulty::TutorialChapter2,
            Difficulty::TutorialChapter3,
        ] {
            assert!(
                !early.truck_gear().contains(&GearKind::MotionSensor),
                "MotionSensor must stay out of {early:?}"
            );
        }
        for shipped in [
            Difficulty::TutorialChapter4,
            Difficulty::TutorialChapter5,
            Difficulty::StandardChallenge,
            Difficulty::HardChallenge,
            Difficulty::ExpertChallenge,
            Difficulty::MasterChallenge,
        ] {
            assert!(
                shipped.truck_gear().contains(&GearKind::MotionSensor),
                "MotionSensor must ship on {shipped:?}"
            );
        }
    }

    #[test]
    fn experimental_gear_flag_gates_compass_estatic_and_ion_meters() {
        set_experimental_gear_flag(false);
        let default_gear = Difficulty::StandardChallenge.truck_gear();
        assert!(!default_gear.contains(&GearKind::Compass));
        assert!(!default_gear.contains(&GearKind::EStaticMeter));
        assert!(!default_gear.contains(&GearKind::IonMeter));

        set_experimental_gear_flag(true);
        assert!(experimental_gear_enabled());
        let exp_gear = Difficulty::StandardChallenge.truck_gear();
        assert!(exp_gear.contains(&GearKind::Compass));
        assert!(exp_gear.contains(&GearKind::EStaticMeter));
        assert!(exp_gear.contains(&GearKind::IonMeter));
        // ThermalImager & Photocam remain disabled even under the flag.
        assert!(!exp_gear.contains(&GearKind::ThermalImager));
        assert!(!exp_gear.contains(&GearKind::Photocam));
        // Early tutorial chapters stay clean even when flag is set.
        assert!(
            !Difficulty::TutorialChapter3
                .truck_gear()
                .contains(&GearKind::Compass)
        );
        set_experimental_gear_flag(false);
    }
}
