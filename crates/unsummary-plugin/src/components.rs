use bevy::prelude::*;

#[derive(Debug, Component, Clone)]
pub(crate) struct SCamera;

#[derive(Debug, Component, Clone)]
pub(crate) struct SummaryUI;

#[derive(Debug, Component, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SummaryFloorButton(pub i32);

#[derive(Debug, Component, Clone)]
pub(crate) struct SummaryBlueprintImage;

#[derive(Debug, Component, Clone)]
pub(crate) struct SummaryBlueprintPinsContainer;

#[derive(Debug, Component, Clone)]
pub(crate) struct SummaryContinueButton;

#[derive(Debug, Component, Clone)]
pub(crate) struct SummaryContinueLabel;

#[derive(Debug, Component, Clone)]
pub(crate) struct SummaryReplayButton;

#[derive(Debug, Component, Clone)]
pub(crate) struct SummaryReplayLabel;

#[derive(Debug, Component, Clone)]
pub(crate) struct SummaryXpFillBar;

#[derive(Debug, Component, Clone)]
pub(crate) enum SummaryUIType {
    GhostList,
    TimeTaken,
    MapMissionName,
    DifficultyName,
    GhostUnhaunted,
    AvgSanity,
    PlayersAlive,
    FinalScore,
    GradeAchieved,
    XpLevelLabel,
    NetChange,
    FinalBankTotal,
    DepositStashed,
    DepositReturned,
    InsurerDebtStatus,
}
