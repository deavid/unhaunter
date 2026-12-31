use bevy::prelude::Resource;
use bevy_platform::collections::HashMap;
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;
use uncareer_core::grade::Grade;
use uncareer_core::progression::ProgressionData;
use uncareer_core::statistics::{MapStatisticsData, StatisticsData};
use undifficulty_core::difficulty::Difficulty;
use ungear_core::types::gear::kind::GearKind;
use uninvestigation_core::evidence::Evidence;
use uuid::Uuid;

/// Current player profile schema version stamped on every persist.
pub const CURRENT_PROFILE_SCHEMA_VERSION: u32 = 2;

#[derive(Deserialize)]
#[serde(untagged)]
enum MaybeKnown<T> {
    Known(T),
    Unknown(serde::de::IgnoredAny),
}

fn deserialize_map_statistics_lossy<'de, D>(
    deserializer: D,
) -> Result<HashMap<String, HashMap<Difficulty, MapStatisticsData>>, D::Error>
where
    D: Deserializer<'de>,
{
    struct OuterVisitor;

    impl<'de> serde::de::Visitor<'de> for OuterVisitor {
        type Value = HashMap<String, HashMap<Difficulty, MapStatisticsData>>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a map of map paths to difficulty statistics")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut outer = HashMap::new();
            while let Some((map_path, inner_lossy)) = map.next_entry::<String, InnerMapLossy>()? {
                outer.insert(map_path, inner_lossy.0);
            }
            Ok(outer)
        }
    }

    struct InnerMapLossy(HashMap<Difficulty, MapStatisticsData>);

    impl<'de> Deserialize<'de> for InnerMapLossy {
        fn deserialize<D2>(deserializer: D2) -> Result<Self, D2::Error>
        where
            D2: Deserializer<'de>,
        {
            struct InnerVisitor;

            impl<'de> serde::de::Visitor<'de> for InnerVisitor {
                type Value = HashMap<Difficulty, MapStatisticsData>;

                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a map of Difficulty keys to MapStatisticsData")
                }

                fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
                where
                    A: serde::de::MapAccess<'de>,
                {
                    let mut inner = HashMap::new();
                    while let Some((key, value)) =
                        map.next_entry::<MaybeKnown<Difficulty>, MapStatisticsData>()?
                    {
                        if let MaybeKnown::Known(difficulty) = key {
                            inner.insert(difficulty, value);
                        }
                    }
                    Ok(inner)
                }
            }

            deserializer
                .deserialize_map(InnerVisitor)
                .map(InnerMapLossy)
        }
    }

    deserializer.deserialize_map(OuterVisitor)
}

fn deserialize_evidence_ack_lossy<'de, D>(
    deserializer: D,
) -> Result<HashMap<Evidence, u32>, D::Error>
where
    D: Deserializer<'de>,
{
    struct EvidenceMapVisitor;

    impl<'de> serde::de::Visitor<'de> for EvidenceMapVisitor {
        type Value = HashMap<Evidence, u32>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a map of Evidence keys to acknowledgment counts")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut out = HashMap::new();
            while let Some((key, count)) = map.next_entry::<MaybeKnown<Evidence>, u32>()? {
                if let MaybeKnown::Known(evidence) = key {
                    out.insert(evidence, count);
                }
            }
            Ok(out)
        }
    }

    deserializer.deserialize_map(EvidenceMapVisitor)
}

fn deserialize_gear_count_map_lossy<'de, D>(
    deserializer: D,
) -> Result<HashMap<GearKind, u32>, D::Error>
where
    D: Deserializer<'de>,
{
    struct GearMapVisitor;

    impl<'de> serde::de::Visitor<'de> for GearMapVisitor {
        type Value = HashMap<GearKind, u32>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a map of GearKind keys to owned/escrowed counts")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut out = HashMap::new();
            while let Some((key, count)) = map.next_entry::<MaybeKnown<GearKind>, u32>()? {
                if let MaybeKnown::Known(kind) = key
                    && kind != GearKind::None
                {
                    out.insert(kind, count);
                }
            }
            Ok(out)
        }
    }

    deserializer.deserialize_map(GearMapVisitor)
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct AchievementData {
    pub expelled_first_ghost: bool,
}

/// Statistics for a single walkie event
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct WalkieEventStats {
    /// Number of times this walkie event has been played
    pub play_count: u32,
    /// Total play time in seconds when this event was last played
    pub last_played_at_time: f64,
}

#[derive(Resource, Serialize, Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct PlayerProfileData {
    pub schema_version: u32,
    pub last_saved_by_version: String,
    pub revision: u64,
    pub last_saved_unix_secs: u64,
    pub installation_id: Uuid,
    pub progression: ProgressionData,
    pub achievements: AchievementData,
    pub statistics: StatisticsData,
    #[serde(deserialize_with = "deserialize_map_statistics_lossy")]
    pub map_statistics: HashMap<String, HashMap<Difficulty, MapStatisticsData>>,
    /// Tracks statistics for each walkie event, keyed by the event ID
    pub walkie_event_stats: HashMap<String, WalkieEventStats>,
    #[serde(deserialize_with = "deserialize_evidence_ack_lossy")]
    pub times_evidence_acknowledged_in_journal: HashMap<Evidence, u32>,
    /// Spec 19 persistent gear owned in the player's Locker.
    #[serde(deserialize_with = "deserialize_gear_count_map_lossy")]
    pub gear_locker: HashMap<GearKind, u32>,
    /// Spec 19 crash-safe escrow holding gear staked into an active mission.
    #[serde(deserialize_with = "deserialize_gear_count_map_lossy")]
    pub escrowed_gear: HashMap<GearKind, u32>,
    /// Active mission ID whose gear is currently held in `escrowed_gear`.
    pub escrowed_mission_id: Option<Uuid>,
    /// Most recent mission ID already settled into `gear_locker` (idempotency guard).
    pub last_settled_mission_id: Option<Uuid>,
}

#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeInstallationId(pub Uuid);

impl PlayerProfileData {
    /// Monotonic career watermark used for Spec 18 v2 cross-channel save adoption.
    pub fn career_watermark(&self) -> (u64, i64, u64, u64) {
        (
            self.statistics.total_missions_completed as u64 + self.statistics.total_deaths as u64,
            self.progression.player_xp,
            self.revision,
            self.last_saved_unix_secs,
        )
    }

    /// Gets the best grade achieved for a specific map and difficulty.
    pub fn get_map_grade(&self, map_path: &str, difficulty: &Difficulty) -> Grade {
        self.map_statistics
            .get(map_path)
            .and_then(|stats| stats.get(difficulty))
            .filter(|s| s.total_missions_completed > 0)
            .map(|s| s.best_grade)
            .unwrap_or(Grade::NA)
    }
}
