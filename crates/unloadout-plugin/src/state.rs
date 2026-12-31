use bevy::prelude::*;
use uncommon_states_core::UIContextState;
use undifficulty_core::difficulty::Difficulty;
use ungear_core::catalog::{
    GEAR_CATALOG, GearCategory, gear_max_per_van, gear_price, required_evidence_tools,
};
use ungear_core::difficulty_ext::experimental_gear_enabled;
use ungear_core::types::gear::kind::GearKind;
use unmission_core::summary::SummaryGearReceipt;
use unprofile_core::profile::PlayerProfileData;
use unreplicon_core::components::{LobbyVanManifest, LockedVanManifest};
use unreplicon_core::messages::MissionGearSettlement;
use uuid::Uuid;

/// Determines what actions are shown inside `UIContextState::LoadoutStaging`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum LoadoutStagingMode {
    /// Standalone Equipment Shop from Main Menu (buy/inspect only, no Deploy button).
    #[default]
    ShopOnly,
    /// Solo Campaign / Custom / Replay staging (buy, stake, auto-pack, Deploy Mission).
    SoloPreLaunch,
}

/// Resource describing how `UIContextState::LoadoutStaging` was opened and where `[Back]` goes.
#[derive(Resource, Debug, Clone)]
pub struct LoadoutStagingContext {
    pub mode: LoadoutStagingMode,
    pub map_filepath: String,
    pub map_display_name: String,
    pub difficulty: Difficulty,
    pub required_deposit: i64,
    pub return_state: UIContextState,
}

impl Default for LoadoutStagingContext {
    fn default() -> Self {
        Self {
            mode: LoadoutStagingMode::ShopOnly,
            map_filepath: String::new(),
            map_display_name: String::new(),
            difficulty: Difficulty::TutorialChapter1,
            required_deposit: 0,
            return_state: UIContextState::MainMenu,
        }
    }
}

/// Inline status/rejection banner text displayed at the top of the Loadout panel.
#[derive(Resource, Debug, Default, Clone)]
pub struct LoadoutStatusBanner {
    pub message: Option<String>,
    pub is_error: bool,
    /// When true, survives the next `OnEnter(UIContextState::LoadoutStaging)` re-entry
    /// (used for `MissionStartRejected` bouncing back from `MissionLoading`).
    pub preserve_on_next_entry: bool,
}

impl LoadoutStatusBanner {
    pub fn info(&mut self, msg: impl Into<String>) {
        self.message = Some(msg.into());
        self.is_error = false;
        self.preserve_on_next_entry = false;
    }

    pub fn error(&mut self, msg: impl Into<String>) {
        self.message = Some(msg.into());
        self.is_error = true;
        self.preserve_on_next_entry = false;
    }

    pub fn error_persistent(&mut self, msg: impl Into<String>) {
        self.message = Some(msg.into());
        self.is_error = true;
        self.preserve_on_next_entry = true;
    }

    pub fn clear(&mut self) {
        self.message = None;
        self.is_error = false;
        self.preserve_on_next_entry = false;
    }

    /// Clears stale banner text on normal entry, or consumes the one-shot preservation flag
    /// so a rejection banner stays visible after bouncing back from `MissionLoading`.
    pub fn clear_unless_preserved(&mut self) {
        if self.preserve_on_next_entry {
            self.preserve_on_next_entry = false;
        } else {
            self.clear();
        }
    }
}

/// Guards `try_deploy_mission` so clicking `Deploy Mission` and pressing `Enter`
/// on the same frame cannot double-deduct deposits or emit duplicate `RequestStartMission`s.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DeployInFlight(pub bool);

/// Holds the contract `map_seed` rolled upon entering `LoadoutStaging` (`SoloPreLaunch`)
/// so the briefing weather forecast preview matches `InGame` 1:1 while replays roll fresh seeds.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StagedMapSeed(pub Option<u64>);

impl StagedMapSeed {
    /// Returns the existing staged seed, or rolls and stores a deterministic non-zero seed
    /// mixed from `entropy_nanos`.
    pub fn ensure_rolled(&mut self, entropy_nanos: u64) -> u64 {
        if let Some(seed) = self.0 {
            return seed;
        }
        let mixed = unnoise_core::weather::mix_u64(entropy_nanos ^ 0x9e37_79b9_7f4a_7c15);
        let seed = if mixed == 0 { 1 } else { mixed };
        self.0 = Some(seed);
        seed
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }
}

/// Maps `unnoise_core::weather::WeatherIconId` to Vega's procedural `WeatherArtGlyph`.
pub fn map_weather_icon(
    icon: unnoise_core::weather::WeatherIconId,
) -> unrender_std::weather_art::WeatherArtGlyph {
    use unnoise_core::weather::WeatherIconId;
    use unrender_std::weather_art::WeatherArtGlyph;
    match icon {
        WeatherIconId::ClearMoon => WeatherArtGlyph::ClearMoon,
        WeatherIconId::PartlyCloudy => WeatherArtGlyph::PartlyCloudy,
        WeatherIconId::Overcast => WeatherArtGlyph::Overcast,
        WeatherIconId::WindSteady => WeatherArtGlyph::WindSteady,
        WeatherIconId::WindGusts => WeatherArtGlyph::WindGusts,
        WeatherIconId::Drizzle => WeatherArtGlyph::Drizzle,
        WeatherIconId::RainSteady => WeatherArtGlyph::RainSteady,
        WeatherIconId::RainPouring => WeatherArtGlyph::RainPouring,
        WeatherIconId::Thunderstorm => WeatherArtGlyph::Thunderstorm,
        WeatherIconId::SleetMix => WeatherArtGlyph::SleetMix,
        WeatherIconId::Snow => WeatherArtGlyph::Snow,
    }
}

/// Returns the dark-UI stencil tint color for a weather icon.
pub fn weather_icon_tint(icon: unnoise_core::weather::WeatherIconId) -> Color {
    use unnoise_core::weather::WeatherIconId;
    match icon {
        WeatherIconId::Thunderstorm => Color::srgb(0.96, 0.30, 0.30),
        WeatherIconId::RainPouring | WeatherIconId::WindGusts | WeatherIconId::SleetMix => {
            Color::srgb(1.0, 0.72, 0.22)
        }
        _ => Color::srgb(0.78, 0.90, 0.98),
    }
}

/// Returns the catalog entries visible in the Shop & Stash UI under the current flags.
pub fn visible_catalog_kinds() -> Vec<GearKind> {
    let show_exp = experimental_gear_enabled();
    GEAR_CATALOG
        .iter()
        .filter(|e| show_exp || e.category != GearCategory::Experimental)
        .map(|e| e.kind)
        .collect()
}

/// Purchases one copy of `kind` from `profile.progression.bank` into `profile.gear_locker`.
/// Returns `Ok(price)` on success or a human-readable error message.
pub fn try_buy_gear(profile: &mut PlayerProfileData, kind: GearKind) -> Result<i64, String> {
    let Some(price) = gear_price(kind) else {
        return Err(format!("{kind:?} is not purchasable."));
    };
    if profile.progression.bank < price {
        return Err(format!(
            "Need ${price} to buy {kind:?} (bank: ${}).",
            profile.progression.bank
        ));
    }
    profile.progression.bank -= price;
    *profile.gear_locker.entry(kind).or_insert(0) += 1;
    Ok(price)
}

/// Builds a deterministic sorted Locker snapshot suitable for `ReportLockerSnapshot`.
pub fn build_locker_snapshot(profile: &PlayerProfileData) -> Vec<(GearKind, u32)> {
    let mut snap: Vec<(GearKind, u32)> = profile
        .gear_locker
        .iter()
        .filter(|(kind, qty)| **kind != GearKind::None && **qty > 0)
        .map(|(&kind, &qty)| (kind, qty))
        .collect();
    snap.sort_by_key(|(kind, _)| format!("{kind:?}"));
    snap
}

/// Moves the local player's entries from a newly received `LockedVanManifest` into
/// `profile.escrowed_gear`. Returns `true` if the profile was modified (idempotent per `mission_id`).
pub fn escrow_entries_for_player(
    profile: &mut PlayerProfileData,
    local_uuid: Uuid,
    locked: &LockedVanManifest,
) -> bool {
    if profile.escrowed_mission_id == Some(locked.mission_id) {
        return false;
    }

    // Return any stale escrow from an earlier mission before taking a new snapshot.
    if !profile.escrowed_gear.is_empty() {
        let stale: Vec<_> = profile.escrowed_gear.drain().collect();
        for (kind, qty) in stale {
            if qty > 0 {
                *profile.gear_locker.entry(kind).or_insert(0) += qty;
            }
        }
    }

    for entry in &locked.entries {
        if entry.owner_uuid != Some(local_uuid) || entry.kind == GearKind::None {
            continue;
        }
        let avail = profile.gear_locker.get(&entry.kind).copied().unwrap_or(0);
        if avail == 0 {
            continue;
        }
        if avail == 1 {
            profile.gear_locker.remove(&entry.kind);
        } else {
            profile.gear_locker.insert(entry.kind, avail - 1);
        }
        *profile.escrowed_gear.entry(entry.kind).or_insert(0) += 1;
    }
    profile.escrowed_mission_id = Some(locked.mission_id);
    true
}

/// Applies a `MissionGearSettlement` message to `profile` idempotently (guarded by
/// `last_settled_mission_id`). Returns `Some(SummaryGearReceipt)` when applied.
pub fn apply_gear_settlement_to_profile(
    profile: &mut PlayerProfileData,
    msg: &MissionGearSettlement,
) -> Option<SummaryGearReceipt> {
    if profile.last_settled_mission_id == Some(msg.mission_id) {
        return None;
    }

    profile.escrowed_gear.clear();
    profile.escrowed_mission_id = None;
    for &(kind, qty) in &msg.returned {
        if kind != GearKind::None && qty > 0 {
            *profile.gear_locker.entry(kind).or_insert(0) += qty;
        }
    }
    profile.last_settled_mission_id = Some(msg.mission_id);

    Some(SummaryGearReceipt {
        outcome: Some(msg.outcome),
        returned: msg.returned.clone(),
        consumed: msg.consumed.clone(),
        lost: msg.lost.clone(),
        loaners_used: msg.loaners_used.clone(),
        other_players_lost_count: msg.other_players_lost_count,
    })
}

/// Counts `(loaners + pledges)` for `kind` inside `manifest`.
pub fn manifest_total_for_kind(manifest: &LobbyVanManifest, kind: GearKind) -> u32 {
    let loaners = manifest.loaners.iter().filter(|&&k| k == kind).count() as u32;
    let pledges = manifest.pledges.iter().filter(|p| p.kind == kind).count() as u32;
    loaners + pledges
}

/// Counts how many copies of `kind` are pledged specifically by `player_uuid`.
pub fn manifest_player_pledged(
    manifest: &LobbyVanManifest,
    player_uuid: Uuid,
    kind: GearKind,
) -> u32 {
    manifest
        .pledges
        .iter()
        .filter(|p| p.owner_uuid == player_uuid && p.kind == kind)
        .count() as u32
}

/// Returns `(present_required_count, total_required_count, missing_tools)`.
pub fn manifest_readiness_summary(
    difficulty: Difficulty,
    manifest: &LobbyVanManifest,
) -> (usize, usize, Vec<GearKind>) {
    let required = required_evidence_tools(difficulty);
    let total = required.len();
    let missing: Vec<GearKind> = required
        .into_iter()
        .filter(|&kind| manifest_total_for_kind(manifest, kind) == 0)
        .collect();
    let present = total.saturating_sub(missing.len());
    (present, total, missing)
}

/// Returns whether a player can currently stake one more copy of `kind`.
pub fn can_request_stake(
    profile: &PlayerProfileData,
    manifest: &LobbyVanManifest,
    local_uuid: Uuid,
    kind: GearKind,
) -> bool {
    let cap = gear_max_per_van(kind);
    if cap == 0 || manifest_total_for_kind(manifest, kind) >= cap {
        return false;
    }
    let owned = profile.gear_locker.get(&kind).copied().unwrap_or(0);
    let pledged = manifest_player_pledged(manifest, local_uuid, kind);
    pledged < owned
}

#[cfg(test)]
mod tests {
    use super::*;
    use ungear_core::catalog::{MissionGearOutcome, agency_loaners};
    use unreplicon_core::components::{VanGearPledge, VanManifestEntry};

    #[test]
    fn buy_gear_deducts_bank_and_increments_locker() {
        let mut profile = PlayerProfileData::default();
        profile.progression.bank = 100;

        let spent = try_buy_gear(&mut profile, GearKind::Recorder).expect("should afford $95");
        assert_eq!(spent, 95);
        assert_eq!(profile.progression.bank, 5);
        assert_eq!(profile.gear_locker.get(&GearKind::Recorder), Some(&1));

        // Cannot afford $480 QuartzStone
        assert!(try_buy_gear(&mut profile, GearKind::QuartzStone).is_err());
        assert_eq!(profile.progression.bank, 5);
    }

    #[test]
    fn escrow_and_settlement_are_idempotent_and_update_locker() {
        let player_id = Uuid::new_v4();
        let mission_id = Uuid::new_v4();
        let mut profile = PlayerProfileData::default();
        profile.gear_locker.insert(GearKind::Thermometer, 2);
        profile.gear_locker.insert(GearKind::QuartzStone, 1);

        let locked = LockedVanManifest {
            mission_id,
            entries: vec![
                VanManifestEntry {
                    owner_uuid: None,
                    kind: GearKind::Flashlight,
                },
                VanManifestEntry {
                    owner_uuid: Some(player_id),
                    kind: GearKind::Thermometer,
                },
                VanManifestEntry {
                    owner_uuid: Some(player_id),
                    kind: GearKind::QuartzStone,
                },
            ],
        };

        assert!(escrow_entries_for_player(&mut profile, player_id, &locked));
        // Duplicate call is a no-op
        assert!(!escrow_entries_for_player(&mut profile, player_id, &locked));
        assert_eq!(profile.gear_locker.get(&GearKind::Thermometer), Some(&1));
        assert_eq!(profile.gear_locker.get(&GearKind::QuartzStone), None);
        assert_eq!(profile.escrowed_gear.get(&GearKind::Thermometer), Some(&1));
        assert_eq!(profile.escrowed_gear.get(&GearKind::QuartzStone), Some(&1));

        let settlement = MissionGearSettlement {
            mission_id,
            outcome: MissionGearOutcome::Win,
            returned: vec![(GearKind::Thermometer, 1)],
            consumed: vec![],
            lost: vec![(GearKind::QuartzStone, 1)],
            loaners_used: vec![(GearKind::Flashlight, 1)],
            other_players_lost_count: 0,
        };

        let receipt = apply_gear_settlement_to_profile(&mut profile, &settlement)
            .expect("first settlement applies");
        assert_eq!(receipt.returned, vec![(GearKind::Thermometer, 1)]);
        assert_eq!(receipt.lost, vec![(GearKind::QuartzStone, 1)]);
        assert_eq!(profile.gear_locker.get(&GearKind::Thermometer), Some(&2));
        assert_eq!(profile.gear_locker.get(&GearKind::QuartzStone), None);
        assert!(profile.escrowed_gear.is_empty());

        // Duplicate settlement for the same mission_id is ignored
        assert!(apply_gear_settlement_to_profile(&mut profile, &settlement).is_none());
        assert_eq!(profile.gear_locker.get(&GearKind::Thermometer), Some(&2));
    }

    #[test]
    fn staged_map_seed_locks_preview_until_cleared_for_replay() {
        let mut staged = StagedMapSeed::default();
        let s1 = staged.ensure_rolled(12_345);
        assert_ne!(s1, 0);
        // Re-reading returns the exact same seed so Staging matches InGame 1:1.
        assert_eq!(staged.ensure_rolled(99_999), s1);

        let preview = unnoise_core::weather::WeatherForecastPreview::from_contract(
            "maps/map_house1.tmx",
            s1,
            Difficulty::StandardChallenge,
        );
        let ingame = unnoise_core::weather::WeatherState::from_contract(
            "maps/map_house1.tmx",
            s1,
            Difficulty::StandardChallenge,
        );
        assert_eq!(preview.weather_seed, ingame.weather_seed);
        assert_eq!(preview.archetype, ingame.archetype);
        assert_eq!(preview.icon, ingame.icon_id());

        // Clearing on exit lets a replay roll a fresh seed.
        staged.clear();
        let s2 = staged.ensure_rolled(99_999);
        assert_ne!(s2, s1);
    }

    #[test]
    fn manifest_readiness_tracks_loaners_plus_pledges() {
        let player_id = Uuid::new_v4();
        let mut manifest = LobbyVanManifest {
            difficulty_id: Difficulty::TutorialChapter3.to_string(),
            loaners: agency_loaners(Difficulty::TutorialChapter3),
            pledges: Vec::new(),
        };
        let (present, total, missing) =
            manifest_readiness_summary(Difficulty::TutorialChapter3, &manifest);
        assert_eq!(total, 6);
        assert_eq!(present, 4);
        assert_eq!(missing.len(), 2);

        for kind in missing {
            manifest.pledges.push(VanGearPledge {
                owner_uuid: player_id,
                kind,
            });
        }
        let (present, total, missing) =
            manifest_readiness_summary(Difficulty::TutorialChapter3, &manifest);
        assert_eq!(present, total);
        assert!(missing.is_empty());
    }

    #[test]
    fn verify_spec19_shop_stash_quartz_win_loss_and_defeat_van_survival() {
        use ungear_core::catalog::{GearReturnDisposition, GearReturnSample, evaluate_gear_return};

        let player_id = Uuid::new_v4();
        let mut profile = PlayerProfileData::default();
        profile.progression.bank = 1000;

        // Shop buys (Spec 24 prices): QuartzStone ($480), EMFMeter ($60), UVTorch ($75)
        try_buy_gear(&mut profile, GearKind::QuartzStone).unwrap();
        try_buy_gear(&mut profile, GearKind::EMFMeter).unwrap();
        try_buy_gear(&mut profile, GearKind::UVTorch).unwrap();
        assert_eq!(profile.progression.bank, 385);

        // Win with cracked Quartz -> permanently lost
        let quartz_disp = evaluate_gear_return(
            &GearReturnSample {
                kind: GearKind::QuartzStone,
                docked_in_van: true,
                quartz_cracks: 1,
                salt_charges: 4,
                sage_active: false,
                sage_consumed: false,
            },
            MissionGearOutcome::Win,
        );
        assert_eq!(quartz_disp, GearReturnDisposition::Lost);

        // Defeat: docked EMFMeter survives, field UVTorch lost
        let emf_disp = evaluate_gear_return(
            &GearReturnSample {
                kind: GearKind::EMFMeter,
                docked_in_van: true,
                quartz_cracks: 0,
                salt_charges: 4,
                sage_active: false,
                sage_consumed: false,
            },
            MissionGearOutcome::Defeat,
        );
        let uv_disp = evaluate_gear_return(
            &GearReturnSample {
                kind: GearKind::UVTorch,
                docked_in_van: false,
                quartz_cracks: 0,
                salt_charges: 4,
                sage_active: false,
                sage_consumed: false,
            },
            MissionGearOutcome::Defeat,
        );
        assert_eq!(emf_disp, GearReturnDisposition::Returned);
        // Spec 25: permanent hardware is always preserved on Defeat (claims are settled via Insurance Reserve).
        assert_eq!(uv_disp, GearReturnDisposition::Returned);

        // Escrow and settle defeat
        let mission_id = Uuid::new_v4();
        let locked = LockedVanManifest {
            mission_id,
            entries: vec![
                VanManifestEntry {
                    owner_uuid: Some(player_id),
                    kind: GearKind::QuartzStone,
                },
                VanManifestEntry {
                    owner_uuid: Some(player_id),
                    kind: GearKind::EMFMeter,
                },
                VanManifestEntry {
                    owner_uuid: Some(player_id),
                    kind: GearKind::UVTorch,
                },
            ],
        };
        assert!(escrow_entries_for_player(&mut profile, player_id, &locked));
        let receipt = apply_gear_settlement_to_profile(
            &mut profile,
            &MissionGearSettlement {
                mission_id,
                outcome: MissionGearOutcome::Defeat,
                returned: vec![(GearKind::EMFMeter, 1)],
                consumed: vec![],
                lost: vec![(GearKind::QuartzStone, 1), (GearKind::UVTorch, 1)],
                loaners_used: vec![],
                other_players_lost_count: 0,
            },
        )
        .expect("settlement should apply");
        assert_eq!(receipt.returned, vec![(GearKind::EMFMeter, 1)]);
        assert_eq!(profile.gear_locker.get(&GearKind::EMFMeter), Some(&1));
        assert_eq!(profile.gear_locker.get(&GearKind::UVTorch), None);
        assert_eq!(profile.gear_locker.get(&GearKind::QuartzStone), None);
    }
}
