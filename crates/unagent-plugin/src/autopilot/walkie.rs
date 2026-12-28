use unwalkie_core::events::walkie_types::WalkieEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalkieReaction {
    None,
    EvadeHunt,
    TurnOnLight,
    CutRoomLights,
    ActivateHeldGear,
    RetreatToVanForRecovery,
    CycleToolEarly,
    UnhideIfSafe,
    ProceedToCraftIfDeduced,
    ProceedToEndMission,
    MoveCloserForRepellent,
    ReevaluateAfterWrongRepellent,
}

/// Classify a `WalkieEvent` into a fair-play autonomous investigator reaction.
pub(crate) fn classify_walkie_event(ev: &WalkieEvent) -> WalkieReaction {
    match ev {
        WalkieEvent::GhostNearHunt
        | WalkieEvent::HuntWarningNoPlayerEvasion
        | WalkieEvent::HuntActiveNearHidingSpotNoHide => WalkieReaction::EvadeHunt,

        WalkieEvent::DarkRoomNoLightUsed | WalkieEvent::SanityDroppedBelowThresholdDarkness => {
            WalkieReaction::TurnOnLight
        }

        WalkieEvent::RoomLightsOnGearNeedsDark => WalkieReaction::CutRoomLights,

        WalkieEvent::GearSelectedNotActivated => WalkieReaction::ActivateHeldGear,

        WalkieEvent::VeryLowSanityNoTruckReturn
        | WalkieEvent::LowHealthGeneralWarning
        | WalkieEvent::SanityDroppedBelowThresholdGhost => {
            WalkieReaction::RetreatToVanForRecovery
        }

        WalkieEvent::ThermometerNonFreezingFixation
        | WalkieEvent::EMFNonEMF5Fixation
        | WalkieEvent::DidNotSwitchStartingGearInHotspot
        | WalkieEvent::DidNotCycleToOtherGear => WalkieReaction::CycleToolEarly,

        WalkieEvent::PlayerStaysHiddenTooLong => WalkieReaction::UnhideIfSafe,

        WalkieEvent::JournalPointsToOneGhostNoCraft
        | WalkieEvent::PotentialGhostIDWithNewEvidence
        | WalkieEvent::InTruckWithEvidenceNoJournal => WalkieReaction::ProceedToCraftIfDeduced,

        WalkieEvent::AllObjectivesMetReminderToEndMission
        | WalkieEvent::GhostExpelledPlayerLingers
        | WalkieEvent::GhostExpelledPlayerMissed => WalkieReaction::ProceedToEndMission,

        WalkieEvent::RepellentUsedTooFar => WalkieReaction::MoveCloserForRepellent,

        WalkieEvent::IncorrectRepellentHint(_) => WalkieReaction::ReevaluateAfterWrongRepellent,

        _ => WalkieReaction::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use undifficulty_core::difficulty::Difficulty;
    use uninvestigation_core::evidence::Evidence;

    #[test]
    fn classify_walkie_event_maps_all_actionable_variants_and_neutral() {
        assert_eq!(
            classify_walkie_event(&WalkieEvent::GhostNearHunt),
            WalkieReaction::EvadeHunt
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::HuntWarningNoPlayerEvasion),
            WalkieReaction::EvadeHunt
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::HuntActiveNearHidingSpotNoHide),
            WalkieReaction::EvadeHunt
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::DarkRoomNoLightUsed),
            WalkieReaction::TurnOnLight
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::SanityDroppedBelowThresholdDarkness),
            WalkieReaction::TurnOnLight
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::RoomLightsOnGearNeedsDark),
            WalkieReaction::CutRoomLights
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::GearSelectedNotActivated),
            WalkieReaction::ActivateHeldGear
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::VeryLowSanityNoTruckReturn),
            WalkieReaction::RetreatToVanForRecovery
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::LowHealthGeneralWarning),
            WalkieReaction::RetreatToVanForRecovery
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::SanityDroppedBelowThresholdGhost),
            WalkieReaction::RetreatToVanForRecovery
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::ThermometerNonFreezingFixation),
            WalkieReaction::CycleToolEarly
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::EMFNonEMF5Fixation),
            WalkieReaction::CycleToolEarly
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::DidNotSwitchStartingGearInHotspot),
            WalkieReaction::CycleToolEarly
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::DidNotCycleToOtherGear),
            WalkieReaction::CycleToolEarly
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::PlayerStaysHiddenTooLong),
            WalkieReaction::UnhideIfSafe
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::JournalPointsToOneGhostNoCraft),
            WalkieReaction::ProceedToCraftIfDeduced
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::PotentialGhostIDWithNewEvidence),
            WalkieReaction::ProceedToCraftIfDeduced
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::InTruckWithEvidenceNoJournal),
            WalkieReaction::ProceedToCraftIfDeduced
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::AllObjectivesMetReminderToEndMission),
            WalkieReaction::ProceedToEndMission
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::GhostExpelledPlayerLingers),
            WalkieReaction::ProceedToEndMission
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::GhostExpelledPlayerMissed),
            WalkieReaction::ProceedToEndMission
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::RepellentUsedTooFar),
            WalkieReaction::MoveCloserForRepellent
        );
        assert_eq!(
            classify_walkie_event(&WalkieEvent::IncorrectRepellentHint(Evidence::FreezingTemp)),
            WalkieReaction::ReevaluateAfterWrongRepellent
        );

        assert_eq!(
            classify_walkie_event(&WalkieEvent::ChapterIntro(Difficulty::StandardChallenge)),
            WalkieReaction::None
        );
    }
}
