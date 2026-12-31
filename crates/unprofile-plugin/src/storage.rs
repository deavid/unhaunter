use bevy::prelude::*;
use ron::ser::PrettyConfig;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
use unprofile_core::channel::{ProfileChannel, parse_profile_semver};
use unprofile_core::profile::{CURRENT_PROFILE_SCHEMA_VERSION, PlayerProfileData};
use unprofile_core::store::{PlayerProfileStore, ProfileRecoveryNotice, ProfileStorageBackend};
use web_time::{SystemTime, UNIX_EPOCH};

/// Canonical RON serializer matching `0.3.x` `bevy-persistent` (`RonPrettyWithStructNames`).
pub(crate) fn serialize_profile_ron(data: &PlayerProfileData) -> Result<String, String> {
    ron::ser::to_string_pretty(data, PrettyConfig::new().struct_names(true))
        .map_err(|e| format!("Failed to serialize PlayerProfileData as RON: {e}"))
}

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Evaluates whether a peer profile should be adopted into `own` per Spec 18 v2:
/// - `peer_semver <= my_semver` (SemVer ceiling; unparseable versions skipped)
/// - `own` is missing OR `peer.career_watermark() > own.career_watermark()` (strict `>`, ties stay on `own`).
fn select_better_peer<I>(
    own: Option<&PlayerProfileData>,
    my_version_str: &str,
    candidates: I,
) -> Option<(ProfileChannel, PlayerProfileData)>
where
    I: IntoIterator<Item = (ProfileChannel, PlayerProfileData)>,
{
    let my_semver = parse_profile_semver(my_version_str)?;
    let mut best: Option<(ProfileChannel, PlayerProfileData)> = None;

    for (peer_channel, peer_data) in candidates {
        let Some(peer_semver) = parse_profile_semver(&peer_data.last_saved_by_version) else {
            warn!(
                "Profile: skipping peer {:?} with unparseable version '{}'",
                peer_channel, peer_data.last_saved_by_version
            );
            continue;
        };
        if peer_semver > my_semver {
            info!(
                "Profile: skipping peer {:?} (version {} > current {})",
                peer_channel, peer_semver, my_semver
            );
            continue;
        }
        let peer_wm = peer_data.career_watermark();
        let beats_best = best
            .as_ref()
            .is_none_or(|(_, cur)| peer_wm > cur.career_watermark());
        if beats_best {
            best = Some((peer_channel, peer_data));
        }
    }

    let (best_ch, best_data) = best?;
    match own {
        None => Some((best_ch, best_data)),
        Some(own_data) if best_data.career_watermark() > own_data.career_watermark() => {
            Some((best_ch, best_data))
        }
        Some(_) => None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn native_config_base_dir() -> PathBuf {
    dirs::config_dir()
        .map(|native_config_dir| native_config_dir.join("unhaunter-game").join("config"))
        .unwrap_or_else(|| {
            warn!("Could not find native config directory. Using local 'config/' directory.");
            PathBuf::from("local").join("config")
        })
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn native_profile_path(base_config_dir: &Path, channel: ProfileChannel) -> PathBuf {
    match channel {
        ProfileChannel::Stable => base_config_dir.join("player_profile.ron"),
        ProfileChannel::Beta => base_config_dir.join("beta").join("player_profile.ron"),
        ProfileChannel::Alpha => base_config_dir.join("alpha").join("player_profile.ron"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn prev_path_for(primary: &Path) -> PathBuf {
    primary.with_file_name("player_profile.prev.ron")
}

#[cfg(not(target_arch = "wasm32"))]
fn tmp_path_for(primary: &Path) -> PathBuf {
    primary.with_file_name("player_profile.ron.tmp")
}

#[cfg(not(target_arch = "wasm32"))]
fn version_backup_path_for(primary: &Path, version: u32) -> PathBuf {
    primary.with_file_name(format!("player_profile.v{version}.bak.ron"))
}

#[cfg(not(target_arch = "wasm32"))]
fn corrupt_quarantine_path_for(primary: &Path, unix_ts: u64) -> PathBuf {
    primary.with_file_name(format!("player_profile.corrupt-{unix_ts}.ron"))
}

#[cfg(not(target_arch = "wasm32"))]
fn atomic_write_native(primary: &Path, ron_str: &str) -> Result<(), String> {
    if let Some(parent) = primary.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create profile dir {}: {e}", parent.display()))?;
    }

    let tmp_path = tmp_path_for(primary);
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp file {}: {e}", tmp_path.display()))?;
        file.write_all(ron_str.as_bytes())
            .map_err(|e| format!("Failed to write temp file {}: {e}", tmp_path.display()))?;
        file.sync_all()
            .map_err(|e| format!("Failed to sync temp file {}: {e}", tmp_path.display()))?;
    }

    if let Ok(meta) = std::fs::metadata(primary)
        && meta.len() > 0
    {
        let prev_path = prev_path_for(primary);
        if let Err(e) = std::fs::copy(primary, &prev_path) {
            warn!(
                "Profile: failed to rotate backup {} -> {}: {}",
                primary.display(),
                prev_path.display(),
                e
            );
        }
    }

    std::fs::rename(&tmp_path, primary).map_err(|e| {
        format!(
            "Failed to atomically replace {} from {}: {e}",
            primary.display(),
            tmp_path.display()
        )
    })
}

/// Native filesystem backend with `tmp + sync_all + .prev.ron rotate + rename`.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub(crate) struct NativeProfileBackend {
    primary_path: PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl NativeProfileBackend {
    pub(crate) fn new(primary_path: PathBuf) -> Self {
        Self { primary_path }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ProfileStorageBackend for NativeProfileBackend {
    fn persist(&self, data: &PlayerProfileData) -> Result<(), String> {
        let ron_str = serialize_profile_ron(data)?;
        atomic_write_native(&self.primary_path, &ron_str)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_native_peer_candidates(
    base_config_dir: &Path,
    channel: ProfileChannel,
) -> Vec<(ProfileChannel, PlayerProfileData)> {
    let mut out = Vec::new();
    for &peer in channel.peer_channels() {
        let peer_path = native_profile_path(base_config_dir, peer);
        if !peer_path.exists() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&peer_path) else {
            warn!(
                "Profile: skipping unreadable peer {:?} at {}",
                peer,
                peer_path.display()
            );
            continue;
        };
        if raw.trim().is_empty() {
            warn!(
                "Profile: skipping empty peer {:?} at {}",
                peer,
                peer_path.display()
            );
            continue;
        }
        match ron::from_str::<PlayerProfileData>(&raw) {
            Ok(data) => out.push((peer, data)),
            Err(e) => {
                warn!(
                    "Profile: skipping corrupt peer {:?} at {} (peer left untouched): {}",
                    peer,
                    peer_path.display(),
                    e
                );
            }
        }
    }
    out
}

/// Loads `PlayerProfileStore` from `base_config_dir` for the given `channel`.
/// Performs Spec 18 v2 SemVer-gated Career Watermark peer adoption (+ immediate persist),
/// one-time `.v{N}.bak.ron` pre-downgrade backup, non-destructive `.corrupt-<ts>.ron` quarantine,
/// and `.prev.ron` auto-rollback with zero panics.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn load_native_profile_store(
    base_config_dir: &Path,
    channel: ProfileChannel,
) -> (PlayerProfileStore, Option<ProfileRecoveryNotice>) {
    load_native_profile_store_for_version(base_config_dir, channel, env!("CARGO_PKG_VERSION"))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn load_native_profile_store_for_version(
    base_config_dir: &Path,
    channel: ProfileChannel,
    my_version_str: &str,
) -> (PlayerProfileStore, Option<ProfileRecoveryNotice>) {
    let primary_path = native_profile_path(base_config_dir, channel);
    let prev_path = prev_path_for(&primary_path);
    let backend = NativeProfileBackend::new(primary_path.clone());

    if let Some(parent) = primary_path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        warn!(
            "Profile: failed to ensure config directory {}: {}",
            parent.display(),
            e
        );
    }

    let (own_opt, recovery_notice) = if !primary_path.exists() {
        (None, None)
    } else {
        match std::fs::read_to_string(&primary_path) {
            Err(e) => {
                let reason = format!("read error: {e}");
                warn!(
                    "Profile: failed to read {}: {}",
                    primary_path.display(),
                    reason
                );
                let (recovered, notice) =
                    recover_native_corrupt(&primary_path, &prev_path, None, reason);
                (Some(recovered), Some(notice))
            }
            Ok(raw_primary) if raw_primary.trim().is_empty() => {
                let (recovered, notice) = recover_native_corrupt(
                    &primary_path,
                    &prev_path,
                    Some(&raw_primary),
                    "profile file was empty (0 bytes)".to_string(),
                );
                (Some(recovered), Some(notice))
            }
            Ok(raw_primary) => match ron::from_str::<PlayerProfileData>(&raw_primary) {
                Ok(data) => {
                    if data.schema_version > CURRENT_PROFILE_SCHEMA_VERSION {
                        let bak_path = version_backup_path_for(&primary_path, data.schema_version);
                        if !bak_path.exists() {
                            if let Err(e) = std::fs::write(&bak_path, &raw_primary) {
                                warn!(
                                    "Profile: failed to write pre-downgrade backup {}: {}",
                                    bak_path.display(),
                                    e
                                );
                            } else {
                                info!(
                                    "Profile: saved pre-downgrade backup to {} (schema v{} > current v{})",
                                    bak_path.display(),
                                    data.schema_version,
                                    CURRENT_PROFILE_SCHEMA_VERSION
                                );
                            }
                        }
                    }
                    (Some(data), None)
                }
                Err(e) => {
                    let reason = format!("parse error: {e}");
                    warn!(
                        "Profile: failed to parse {}: {}",
                        primary_path.display(),
                        reason
                    );
                    let (recovered, notice) = recover_native_corrupt(
                        &primary_path,
                        &prev_path,
                        Some(&raw_primary),
                        reason,
                    );
                    (Some(recovered), Some(notice))
                }
            },
        }
    };

    // SemVer-gated Career Watermark cross-channel adoption (Spec 18 v2).
    let peers = read_native_peer_candidates(base_config_dir, channel);
    if let Some((adopted_from, mut adopted_data)) =
        select_better_peer(own_opt.as_ref(), my_version_str, peers)
    {
        let migration = adopted_data.progression.migrate_legacy_insurance();
        if migration.any_changed() {
            info!(
                "Profile: migrated legacy insurance on adopted {:?} save (refunded_deposit={}, cleared_debt={}, cleared_risk_tier={})",
                adopted_from,
                migration.refunded_deposit,
                migration.cleared_debt,
                migration.cleared_risk_tier,
            );
        }
        info!(
            "Profile: adopting {:?} career save into {:?} (watermark {:?} > {:?})",
            adopted_from,
            channel,
            adopted_data.career_watermark(),
            own_opt.as_ref().map(PlayerProfileData::career_watermark)
        );
        let mut store = PlayerProfileStore::new(adopted_data, Box::new(backend));
        // Immediately persist to own channel while preserving peer's revision and
        // timestamp so equal-SemVer channels (Stable <-> Beta) do not ping-pong.
        if let Err(e) = store.persist_adopted(my_version_str) {
            error!(
                "Profile: failed to persist adopted {:?} save into {:?}: {}",
                adopted_from, channel, e
            );
        }
        return (store, recovery_notice);
    }

    if let Some(mut own_data) = own_opt {
        let migration = own_data.progression.migrate_legacy_insurance();
        if migration.any_changed() {
            info!(
                "Profile: migrated legacy insurance on {:?} load (refunded_deposit={}, cleared_debt={}, cleared_risk_tier={})",
                channel,
                migration.refunded_deposit,
                migration.cleared_debt,
                migration.cleared_risk_tier,
            );
        }
        let mut store = PlayerProfileStore::new(own_data, Box::new(backend));
        if (recovery_notice.is_some() || migration.any_changed())
            && let Err(e) = store.persist()
        {
            error!("Profile: failed to heal primary save after recovery: {e}");
        }
        return (store, recovery_notice);
    }

    (
        PlayerProfileStore::new(PlayerProfileData::default(), Box::new(backend)),
        None,
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn recover_native_corrupt(
    primary_path: &Path,
    prev_path: &Path,
    raw_primary: Option<&str>,
    reason: String,
) -> (PlayerProfileData, ProfileRecoveryNotice) {
    let ts = unix_timestamp_secs();
    let quarantine_path = corrupt_quarantine_path_for(primary_path, ts);
    // Move corrupt primary out of `primary_path` before healing so the subsequent
    // `store.persist()` never rotates the corrupt primary into `.prev.ron`.
    let quarantine_result = match std::fs::rename(primary_path, &quarantine_path) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            let copy_res = if let Some(raw) = raw_primary {
                std::fs::write(&quarantine_path, raw)
            } else {
                std::fs::copy(primary_path, &quarantine_path).map(|_| ())
            };
            let _ = std::fs::remove_file(primary_path);
            copy_res.map_err(|e| format!("{rename_err}; fallback write/copy failed: {e}"))
        }
    };
    if let Err(e) = quarantine_result {
        warn!(
            "Profile: failed to quarantine corrupt save to {}: {}",
            quarantine_path.display(),
            e
        );
    } else {
        warn!(
            "Profile: quarantined unreadable save to {}",
            quarantine_path.display()
        );
    }

    if prev_path.exists()
        && let Ok(raw_prev) = std::fs::read_to_string(prev_path)
        && let Ok(restored) = ron::from_str::<PlayerProfileData>(&raw_prev)
    {
        warn!("Profile: restored backup from {}", prev_path.display());
        let notice = ProfileRecoveryNotice::RestoredFromBackup {
            backup_location: prev_path.display().to_string(),
            quarantine_location: quarantine_path.display().to_string(),
        };
        return (restored, notice);
    }

    let notice = ProfileRecoveryNotice::ResetAfterCorruption {
        quarantine_location: quarantine_path.display().to_string(),
        reason,
    };
    (PlayerProfileData::default(), notice)
}

#[cfg(target_arch = "wasm32")]
#[derive(Debug)]
pub(crate) struct WasmLocalStorageBackend {
    channel: ProfileChannel,
}

#[cfg(target_arch = "wasm32")]
impl WasmLocalStorageBackend {
    pub(crate) fn new(channel: ProfileChannel) -> Self {
        Self { channel }
    }
}

#[cfg(target_arch = "wasm32")]
impl ProfileStorageBackend for WasmLocalStorageBackend {
    fn persist(&self, data: &PlayerProfileData) -> Result<(), String> {
        use gloo_storage::{LocalStorage, Storage};

        let ron_str = serialize_profile_ron(data)?;
        let primary_key = self.channel.storage_key();
        let prev_key = self.channel.prev_storage_key();

        let storage = LocalStorage::raw();
        if let Ok(Some(existing_raw)) = storage.get_item(primary_key)
            && !existing_raw.trim().is_empty()
            && let Err(e) = storage.set_item(prev_key, &existing_raw)
        {
            warn!("Profile(WASM): failed to rotate prev backup key '{prev_key}': {e:?}");
        }

        // Preserve gloo-storage JSON-wrapped string format for 0.3.x LocalStorage compatibility.
        LocalStorage::set::<&str>(primary_key, &ron_str)
            .map_err(|e| format!("Failed to persist WASM LocalStorage '{primary_key}': {e:?}"))
    }
}

#[cfg(target_arch = "wasm32")]
fn prune_wasm_corrupt_keys(channel: ProfileChannel, keep_newest: usize) {
    use gloo_storage::{LocalStorage, Storage};
    let storage = LocalStorage::raw();
    let prefix = channel.corrupt_storage_prefix();
    let Ok(len) = storage.length() else {
        return;
    };
    let mut keys: Vec<String> = Vec::new();
    for i in 0..len {
        if let Ok(Some(k)) = storage.key(i)
            && k.starts_with(prefix)
        {
            keys.push(k);
        }
    }
    keys.sort();
    while keys.len() > keep_newest {
        let oldest = keys.remove(0);
        let _ = storage.remove_item(&oldest);
    }
}

#[cfg(target_arch = "wasm32")]
fn read_wasm_peer_candidates(channel: ProfileChannel) -> Vec<(ProfileChannel, PlayerProfileData)> {
    use gloo_storage::{LocalStorage, Storage};
    let storage = LocalStorage::raw();
    let mut out = Vec::new();
    for &peer in channel.peer_channels() {
        let key = peer.storage_key();
        let Ok(Some(raw_item)) = storage.get_item(key) else {
            continue;
        };
        let ron_text = LocalStorage::get::<String>(key).ok().unwrap_or(raw_item);
        if ron_text.trim().is_empty() {
            warn!("Profile(WASM): skipping empty peer {:?} at '{key}'", peer);
            continue;
        }
        match ron::from_str::<PlayerProfileData>(&ron_text) {
            Ok(data) => out.push((peer, data)),
            Err(e) => {
                warn!(
                    "Profile(WASM): skipping corrupt peer {:?} at '{key}' (peer left untouched): {e}",
                    peer
                );
            }
        }
    }
    out
}

#[cfg(target_arch = "wasm32")]
fn load_wasm_profile_store(
    channel: ProfileChannel,
) -> (PlayerProfileStore, Option<ProfileRecoveryNotice>) {
    use gloo_storage::{LocalStorage, Storage};

    let primary_key = channel.storage_key();
    let backend = WasmLocalStorageBackend::new(channel);
    let storage = LocalStorage::raw();

    let raw_item = storage.get_item(primary_key).ok().flatten();
    let (own_opt, recovery_notice) = match raw_item {
        None => (None, None),
        Some(raw) => {
            let ron_text = LocalStorage::get::<String>(primary_key)
                .ok()
                .unwrap_or_else(|| raw.clone());
            if ron_text.trim().is_empty() {
                let (recovered, notice) =
                    recover_wasm_corrupt(channel, &raw, "profile entry was empty".to_string());
                (Some(recovered), Some(notice))
            } else {
                match ron::from_str::<PlayerProfileData>(&ron_text) {
                    Ok(data) => {
                        if data.schema_version > CURRENT_PROFILE_SCHEMA_VERSION {
                            let bak_key = channel.version_backup_storage_key(data.schema_version);
                            if storage.get_item(&bak_key).ok().flatten().is_none() {
                                let _ = LocalStorage::set::<&str>(&bak_key, &ron_text);
                            }
                        }
                        (Some(data), None)
                    }
                    Err(e) => {
                        let reason = format!("parse error: {e}");
                        warn!("Profile(WASM): failed to parse '{primary_key}': {reason}");
                        let (recovered, notice) = recover_wasm_corrupt(channel, &raw, reason);
                        (Some(recovered), Some(notice))
                    }
                }
            }
        }
    };

    let peers = read_wasm_peer_candidates(channel);
    if let Some((adopted_from, mut adopted_data)) =
        select_better_peer(own_opt.as_ref(), env!("CARGO_PKG_VERSION"), peers)
    {
        let migration = adopted_data.progression.migrate_legacy_insurance();
        if migration.any_changed() {
            info!(
                "Profile(WASM): migrated legacy insurance on adopted {:?} save (refunded_deposit={}, cleared_debt={}, cleared_risk_tier={})",
                adopted_from,
                migration.refunded_deposit,
                migration.cleared_debt,
                migration.cleared_risk_tier,
            );
        }
        info!(
            "Profile(WASM): adopting {:?} career save into {:?}",
            adopted_from, channel
        );
        let mut store = PlayerProfileStore::new(adopted_data, Box::new(backend));
        if let Err(e) = store.persist_adopted(env!("CARGO_PKG_VERSION")) {
            error!(
                "Profile(WASM): failed to persist adopted {:?} save into {:?}: {e}",
                adopted_from, channel
            );
        }
        return (store, recovery_notice);
    }

    if let Some(mut own_data) = own_opt {
        let migration = own_data.progression.migrate_legacy_insurance();
        if migration.any_changed() {
            info!(
                "Profile(WASM): migrated legacy insurance on {:?} load (refunded_deposit={}, cleared_debt={}, cleared_risk_tier={})",
                channel,
                migration.refunded_deposit,
                migration.cleared_debt,
                migration.cleared_risk_tier,
            );
        }
        let mut store = PlayerProfileStore::new(own_data, Box::new(backend));
        if (recovery_notice.is_some() || migration.any_changed())
            && let Err(e) = store.persist()
        {
            error!("Profile(WASM): failed to heal primary save after recovery: {e}");
        }
        return (store, recovery_notice);
    }

    (
        PlayerProfileStore::new(PlayerProfileData::default(), Box::new(backend)),
        None,
    )
}

#[cfg(target_arch = "wasm32")]
fn recover_wasm_corrupt(
    channel: ProfileChannel,
    raw_primary: &str,
    reason: String,
) -> (PlayerProfileData, ProfileRecoveryNotice) {
    use gloo_storage::{LocalStorage, Storage};

    let storage = LocalStorage::raw();
    let ts = unix_timestamp_secs();
    let quarantine_key = format!("{}{}.ron", channel.corrupt_storage_prefix(), ts);
    let _ = storage.set_item(&quarantine_key, raw_primary);
    // Remove corrupt primary key before healing so `store.persist()` never rotates
    // the corrupt string into `prev_key`.
    let _ = storage.remove_item(channel.storage_key());
    prune_wasm_corrupt_keys(channel, 2);

    let prev_key = channel.prev_storage_key();
    if let Ok(Some(raw_prev)) = storage.get_item(prev_key) {
        let prev_ron = LocalStorage::get::<String>(prev_key)
            .ok()
            .unwrap_or(raw_prev);
        if let Ok(restored) = ron::from_str::<PlayerProfileData>(&prev_ron) {
            return (
                restored,
                ProfileRecoveryNotice::RestoredFromBackup {
                    backup_location: prev_key.to_string(),
                    quarantine_location: quarantine_key,
                },
            );
        }
    }

    (
        PlayerProfileData::default(),
        ProfileRecoveryNotice::ResetAfterCorruption {
            quarantine_location: quarantine_key,
            reason,
        },
    )
}

/// Loads the active platform's `PlayerProfileStore` for the resolved `ProfileChannel`.
pub(crate) fn load_player_profile_store() -> (PlayerProfileStore, Option<ProfileRecoveryNotice>) {
    let channel = ProfileChannel::current();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let base_dir = native_config_base_dir();
        load_native_profile_store(&base_dir, channel)
    }
    #[cfg(target_arch = "wasm32")]
    {
        load_wasm_profile_store(channel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uncareer_core::grade::Grade;
    use undifficulty_core::difficulty::Difficulty;
    use uninvestigation_core::evidence::Evidence;
    #[cfg(not(target_arch = "wasm32"))]
    use uuid::Uuid;

    #[cfg(not(target_arch = "wasm32"))]
    fn unique_test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "unhaunter_spec18_{}_{}_{}",
            label,
            std::process::id(),
            Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn write_profile(dir: &Path, channel: ProfileChannel, data: &PlayerProfileData) -> PathBuf {
        let path = native_profile_path(dir, channel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, serialize_profile_ron(data).unwrap()).unwrap();
        path
    }

    #[test]
    fn legacy_beta4_beta5_and_v0_3_1_profiles_deserialize_and_round_trip() {
        for (name, ron_text) in [
            (
                "beta4",
                include_str!("../tests/fixtures/player_profiles/player_profile_v0_3_0_beta4.ron"),
            ),
            (
                "beta5",
                include_str!("../tests/fixtures/player_profiles/player_profile_v0_3_0_beta5.ron"),
            ),
            (
                "v0.3.1",
                include_str!("../tests/fixtures/player_profiles/player_profile_v0_3_1.ron"),
            ),
        ] {
            let parsed: PlayerProfileData =
                ron::from_str(ron_text).unwrap_or_else(|e| panic!("{name} parse failed: {e}"));
            let round_tripped = serialize_profile_ron(&parsed)
                .unwrap_or_else(|e| panic!("{name} serialize failed: {e}"));
            let reparsed: PlayerProfileData = ron::from_str(&round_tripped)
                .unwrap_or_else(|e| panic!("{name} reparse failed: {e}"));
            assert_eq!(parsed.progression.bank, reparsed.progression.bank);
            assert_eq!(parsed.installation_id, reparsed.installation_id);
        }

        let v031: PlayerProfileData = ron::from_str(include_str!(
            "../tests/fixtures/player_profiles/player_profile_v0_3_1.ron"
        ))
        .unwrap();
        assert_eq!(v031.progression.bank, 8420);
        assert_eq!(v031.progression.player_level, 21);
        assert_eq!(v031.statistics.total_missions_completed, 14);
        assert!(v031.achievements.expelled_first_ghost);
        assert_eq!(
            v031.times_evidence_acknowledged_in_journal
                .get(&Evidence::EMFLevel5),
            Some(&5)
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn synthetic_v99_tolerates_unknown_fields_and_enums_and_creates_version_backup() {
        let dir = unique_test_dir("v99");
        let path = native_profile_path(&dir, ProfileChannel::Stable);
        let v99_ron = r#"PlayerProfileData(
    schema_version: 99,
    last_saved_by_version: "9.9.9",
    future_top_level_flag: true,
    installation_id: "11111111-2222-3333-4444-555555555555",
    progression: ProgressionData(
        bank: 4242,
        player_xp: 900,
        player_level: 3,
        future_currency: 77,
    ),
    achievements: AchievementData(
        expelled_first_ghost: true,
        future_medal: "obsidian",
    ),
    statistics: StatisticsData(
        total_missions_completed: 7,
        future_stat: 123,
    ),
    map_statistics: {
        "maps/house.tmx": {
            StandardChallenge: MapStatisticsData(
                total_missions_completed: 5,
                best_score: 1234,
                best_grade: A,
                future_map_metric: 9.5,
            ),
            FutureNightmare99: MapStatisticsData(
                total_missions_completed: 2,
                best_score: 9999,
                best_grade: SPlus99,
            ),
        },
        "maps/future.tmx": {
            HardChallenge: MapStatisticsData(
                total_missions_completed: 1,
                best_grade: SPlus99,
            ),
        },
    },
    walkie_event_stats: {
        "evt_1": WalkieEventStats(
            play_count: 3,
            last_played_at_time: 12.5,
            future_walkie_field: "abc",
        ),
    },
    times_evidence_acknowledged_in_journal: {
        EMFLevel5: 4,
        FutureThermalAura99: 9,
    },
)"#;
        std::fs::write(&path, v99_ron).expect("write v99 fixture");

        let (store, notice) =
            load_native_profile_store_for_version(&dir, ProfileChannel::Stable, "0.4.0");
        assert!(notice.is_none());
        assert_eq!(store.progression.bank, 4242);
        assert_eq!(store.progression.player_xp, 900);
        assert_eq!(
            store.installation_id,
            Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap()
        );
        assert_eq!(
            store
                .map_statistics
                .get("maps/house.tmx")
                .and_then(|m| m.get(&Difficulty::StandardChallenge))
                .map(|s| s.best_score),
            Some(1234)
        );
        assert_eq!(
            store
                .map_statistics
                .get("maps/future.tmx")
                .and_then(|m| m.get(&Difficulty::HardChallenge))
                .map(|s| s.best_grade),
            Some(Grade::NA)
        );
        assert_eq!(
            store
                .times_evidence_acknowledged_in_journal
                .get(&Evidence::EMFLevel5),
            Some(&4)
        );
        assert!(
            version_backup_path_for(&path, 99).exists(),
            "expected player_profile.v99.bak.ron to be created on downgrade load"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn v2_directed_watermark_adoption_persists_immediately_and_blocks_alpha_leak_and_newer_semver()
    {
        let dir = unique_test_dir("v2_adoption");

        // Stable (0.4.0, 2 missions, rev 3)
        let mut stable = PlayerProfileData {
            last_saved_by_version: "0.4.0".to_string(),
            revision: 3,
            last_saved_unix_secs: 1_700_000_000,
            ..Default::default()
        };
        stable.statistics.total_missions_completed = 2;
        stable.progression.bank = 1000;
        let stable_path = write_profile(&dir, ProfileChannel::Stable, &stable);

        // Alpha (0.4.0-dev, 99 missions, rev 50) — must NEVER leak back into Stable or Beta.
        let mut alpha = PlayerProfileData {
            last_saved_by_version: "0.4.0-dev".to_string(),
            revision: 50,
            ..Default::default()
        };
        alpha.statistics.total_missions_completed = 99;
        alpha.progression.bank = 99999;
        write_profile(&dir, ProfileChannel::Alpha, &alpha);

        // Beta (0.4.0-beta.1) starts missing -> Stable 0.4.0 is strictly newer SemVer, so it must NOT be adopted.
        let (beta_blocked, _) =
            load_native_profile_store_for_version(&dir, ProfileChannel::Beta, "0.4.0-beta.1");
        assert_eq!(beta_blocked.statistics.total_missions_completed, 0);

        // With 0.4.0, Beta adopts Stable (0.4.0 <= 0.4.0), ignores Alpha, and preserves rev=3
        // so Beta's watermark == Stable's watermark (no ping-pong).
        let (mut beta_adopted, _) =
            load_native_profile_store_for_version(&dir, ProfileChannel::Beta, "0.4.0");
        assert_eq!(beta_adopted.progression.bank, 1000);
        assert_eq!(beta_adopted.statistics.total_missions_completed, 2);
        assert_eq!(beta_adopted.revision, 3);
        assert_eq!(beta_adopted.last_saved_unix_secs, 1_700_000_000);
        assert!(native_profile_path(&dir, ProfileChannel::Beta).exists());

        // Stable must NOT adopt Alpha even though Alpha has 99 missions, and must NOT ping-pong
        // with Beta on equal SemVer & equal watermark.
        let (stable_after, _) =
            load_native_profile_store_for_version(&dir, ProfileChannel::Stable, "0.4.0");
        assert_eq!(stable_after.revision, 3);
        assert_eq!(stable_after.progression.bank, 1000);
        assert!(!prev_path_for(&stable_path).exists());

        // Once Beta genuinely advances progress and persists (rev=4), Stable adopts it once
        // without subsequent ping-pong back to Beta.
        beta_adopted.statistics.total_missions_completed = 3;
        beta_adopted.progression.bank = 1500;
        beta_adopted.persist().unwrap();

        let (stable_adopted_new, _) =
            load_native_profile_store_for_version(&dir, ProfileChannel::Stable, "0.4.0");
        assert_eq!(stable_adopted_new.statistics.total_missions_completed, 3);
        assert_eq!(stable_adopted_new.progression.bank, 1500);
        assert_eq!(stable_adopted_new.revision, 4);

        let (beta_next_boot, _) =
            load_native_profile_store_for_version(&dir, ProfileChannel::Beta, "0.4.0");
        assert_eq!(beta_next_boot.revision, 4);
        assert_eq!(beta_next_boot.statistics.total_missions_completed, 3);
        assert_eq!(beta_next_boot.progression.bank, 1500);

        // Corrupt Beta peer must be silently skipped without touching/quarantining Beta's files.
        let beta_path = native_profile_path(&dir, ProfileChannel::Beta);
        std::fs::write(&beta_path, "PlayerProfileData(broken").unwrap();
        let stable_before_raw = std::fs::read_to_string(&stable_path).unwrap();
        let (stable_skip_corrupt, stable_notice) =
            load_native_profile_store_for_version(&dir, ProfileChannel::Stable, "0.4.0");
        assert!(stable_notice.is_none());
        assert_eq!(stable_skip_corrupt.revision, 4);
        assert_eq!(
            std::fs::read_to_string(&stable_path).unwrap(),
            stable_before_raw
        );
        let beta_quarantined = std::fs::read_dir(beta_path.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
        assert!(
            !beta_quarantined,
            "corrupt peer slot must never be quarantined when another channel inspects it"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn corrupt_primary_quarantines_and_restores_prev_backup_or_defaults() {
        // Case A: valid .prev.ron exists -> RestoredFromBackup, and .prev.ron is NOT overwritten by corrupt primary.
        let dir_a = unique_test_dir("corrupt_restore");
        let path_a = native_profile_path(&dir_a, ProfileChannel::Stable);
        let prev_a = prev_path_for(&path_a);

        let mut good = PlayerProfileData::default();
        good.progression.bank = 777;
        std::fs::write(&prev_a, serialize_profile_ron(&good).unwrap()).unwrap();
        std::fs::write(&path_a, "PlayerProfileData(broken").unwrap();

        let (store_a, notice_a) = load_native_profile_store(&dir_a, ProfileChannel::Stable);
        assert_eq!(store_a.progression.bank, 777);
        assert!(matches!(
            notice_a,
            Some(ProfileRecoveryNotice::RestoredFromBackup { .. })
        ));
        let quarantined_a = std::fs::read_dir(&dir_a)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
        assert!(quarantined_a, "expected .corrupt-*.ron quarantine file");

        // Verify .prev.ron still holds the valid backup (not the corrupt primary).
        let prev_parsed: PlayerProfileData =
            ron::from_str(&std::fs::read_to_string(&prev_a).unwrap())
                .expect(".prev.ron must remain a valid RON backup after recovery");
        assert_eq!(prev_parsed.progression.bank, 777);
        let _ = std::fs::remove_dir_all(&dir_a);

        // Case B: empty primary and no .prev.ron -> ResetAfterCorruption
        let dir_b = unique_test_dir("corrupt_reset");
        let path_b = native_profile_path(&dir_b, ProfileChannel::Stable);
        std::fs::write(&path_b, "").unwrap();

        let (store_b, notice_b) = load_native_profile_store(&dir_b, ProfileChannel::Stable);
        assert_eq!(store_b.progression.bank, 0);
        assert!(matches!(
            notice_b,
            Some(ProfileRecoveryNotice::ResetAfterCorruption { .. })
        ));
        let quarantined_b = std::fs::read_dir(&dir_b)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
        assert!(quarantined_b, "expected .corrupt-*.ron quarantine file");
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn spec25_legacy_profile_load_migrates_deposit_and_debt_idempotently() {
        let dir = unique_test_dir("spec25_legacy_migration");
        let mut legacy = PlayerProfileData {
            schema_version: 2,
            last_saved_by_version: "0.3.1".to_string(),
            revision: 7,
            last_saved_unix_secs: 1_700_000_000,
            ..Default::default()
        };
        legacy.progression.bank = 400;
        legacy.progression.insurance_deposit = 250;
        legacy.progression.insurer_debt = 320;
        legacy.progression.insurer_risk_tier = 2;
        legacy.progression.player_xp = 1_500;
        legacy.progression.player_level = 3;
        legacy.statistics.total_missions_completed = 6;
        legacy.statistics.total_deaths = 1;
        write_profile(&dir, ProfileChannel::Stable, &legacy);

        // First load migrates legacy deposit/debt/tier and persists once (revision 7 -> 8).
        let (store1, notice1) =
            load_native_profile_store_for_version(&dir, ProfileChannel::Stable, "0.4.0");
        assert!(notice1.is_none());
        assert_eq!(store1.progression.bank, 650);
        assert_eq!(store1.progression.insurance_reserve, 0);
        assert_eq!(store1.progression.insurance_deposit, 0);
        assert_eq!(store1.progression.insurer_debt, 0);
        assert_eq!(store1.progression.insurer_risk_tier, 0);
        assert_eq!(store1.progression.player_xp, 1_500);
        assert_eq!(store1.progression.player_level, 3);
        assert_eq!(store1.statistics.total_missions_completed, 6);
        assert_eq!(store1.statistics.total_deaths, 1);
        assert_eq!(store1.revision, 8);

        // Second load is a strict no-op (revision stays 8).
        let (store2, notice2) =
            load_native_profile_store_for_version(&dir, ProfileChannel::Stable, "0.4.0");
        assert!(notice2.is_none());
        assert_eq!(store2.revision, 8);
        assert_eq!(store2.progression.bank, 650);
        assert_eq!(store2.progression.insurance_reserve, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
