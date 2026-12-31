use serde::{Deserialize, Deserializer, Serialize};

use crate::grade::Grade;

#[derive(Deserialize)]
#[serde(untagged)]
enum MaybeKnownGrade {
    Known(Grade),
    Unknown(serde::de::IgnoredAny),
}

fn deserialize_grade_lossy<'de, D>(deserializer: D) -> Result<Grade, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match MaybeKnownGrade::deserialize(deserializer)? {
        MaybeKnownGrade::Known(grade) => grade,
        MaybeKnownGrade::Unknown(_) => Grade::NA,
    })
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct StatisticsData {
    pub total_missions_completed: u32,
    pub total_deaths: u32,
    pub total_play_time_seconds: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct MapStatisticsData {
    pub total_missions_completed: u32,
    pub total_deaths: u32,
    pub total_play_time_seconds: f64,
    pub total_mission_completed_time_seconds: f64,
    pub best_score: i64,
    #[serde(deserialize_with = "deserialize_grade_lossy")]
    pub best_grade: Grade,
}
