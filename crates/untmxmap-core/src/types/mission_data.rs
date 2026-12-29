use undifficulty_core::difficulty::Difficulty;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmxMissionData {
    /// Unique identifier for the mission, could be derived from file path or an explicit ID.
    /// For now, let's use the map file path as a simple unique ID.
    pub id: String, // Typically the map_filepath

    /// The full file path to the .tmx map file.
    pub map_filepath: String,

    /// Human-readable name of the mission (from TMX `display_name`).
    pub display_name: String,

    /// Flavor text or briefing for the mission (from TMX `flavor_text`).
    pub flavor_text: String,

    /// Sorting order string (e.g., "01A", "02B") (from TMX `campaign_order`).
    pub order: String,

    /// The fixed difficulty for this mission (parsed from TMX `campaign_difficulty`).
    pub difficulty: Difficulty,

    /// Whether this is a campaign mission or a custom mission.
    pub is_campaign_mission: bool,

    /// Path to the preview image for this map (from TMX `map_preview_image`).
    pub preview_image_path: String,

    /// The name of the location where the mission takes place (from TMX `location_name`).
    pub location_name: String,

    /// The address or more specific details of the mission location (from TMX `location_address`).
    pub location_address: String,

    /// The base reward for completing the mission.
    pub mission_reward_base: i64,

    /// The required deposit for the mission.
    pub required_deposit: i64,

    /// Score threshold for achieving grade A
    pub grade_a_score_threshold: i64,

    /// Score threshold for achieving grade B
    pub grade_b_score_threshold: i64,

    /// Score threshold for achieving grade C
    pub grade_c_score_threshold: i64,

    /// Score threshold for achieving grade D
    pub grade_d_score_threshold: i64,

    /// Minimum player level required for this map.
    pub min_player_level: i32,

    /// Statically recorded playable area in square meters (from TMX `usable_area_m2`).
    pub usable_area_m2: Option<u32>,
}

impl TmxMissionData {
    /// Canonical display ordering for map lists:
    /// 1. Campaign maps before custom maps
    /// 2. Explicit `order` before empty/missing `order`
    /// 3. Lexicographical `order`
    /// 4. Smaller known `usable_area_m2` before larger (known before `None`)
    /// 5. Lexicographical `display_name`
    /// 6. Lexicographical `map_filepath`
    pub fn cmp_display_order(&self, other: &Self) -> std::cmp::Ordering {
        other
            .is_campaign_mission
            .cmp(&self.is_campaign_mission)
            .then_with(|| self.order.is_empty().cmp(&other.order.is_empty()))
            .then_with(|| self.order.as_str().cmp(other.order.as_str()))
            .then_with(|| {
                self.usable_area_m2
                    .is_none()
                    .cmp(&other.usable_area_m2.is_none())
            })
            .then_with(|| self.usable_area_m2.cmp(&other.usable_area_m2))
            .then_with(|| self.display_name.cmp(&other.display_name))
            .then_with(|| self.map_filepath.cmp(&other.map_filepath))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_mission(
        path: &str,
        display_name: &str,
        is_campaign: bool,
        order: &str,
        usable_area_m2: Option<u32>,
    ) -> TmxMissionData {
        TmxMissionData {
            id: path.to_string(),
            map_filepath: path.to_string(),
            display_name: display_name.to_string(),
            flavor_text: String::new(),
            order: order.to_string(),
            difficulty: Difficulty::StandardChallenge,
            is_campaign_mission: is_campaign,
            preview_image_path: String::new(),
            location_name: String::new(),
            location_address: String::new(),
            mission_reward_base: 0,
            required_deposit: 0,
            grade_a_score_threshold: 1000,
            grade_b_score_threshold: 500,
            grade_c_score_threshold: 250,
            grade_d_score_threshold: 125,
            min_player_level: 0,
            usable_area_m2,
        }
    }

    #[test]
    fn campaign_maps_sort_before_custom_maps() {
        let custom = make_mission("maps/a_custom.tmx", "123 Custom", false, "", None);
        let campaign = make_mission("maps/stage1a.tmx", "Stage 1A", true, "01A", Some(40));
        assert_eq!(
            campaign.cmp_display_order(&custom),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            custom.cmp_display_order(&campaign),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn missing_order_sorts_after_explicit_order() {
        let ordered = make_mission("maps/stage1a.tmx", "Stage 1A", false, "01A", None);
        let unordered = make_mission("maps/custom.tmx", "000 Unordered", false, "", None);
        assert_eq!(
            ordered.cmp_display_order(&unordered),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            unordered.cmp_display_order(&ordered),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn smaller_usable_area_sorts_first_when_order_ties() {
        let small = make_mission("maps/b_small.tmx", "Z Small", false, "", Some(45));
        let large = make_mission("maps/a_large.tmx", "A Large", false, "", Some(300));
        let unknown = make_mission("maps/a_unknown.tmx", "0 Unknown", false, "", None);
        assert_eq!(small.cmp_display_order(&large), std::cmp::Ordering::Less);
        assert_eq!(large.cmp_display_order(&unknown), std::cmp::Ordering::Less);
    }
}
