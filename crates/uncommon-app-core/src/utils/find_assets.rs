#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

/// Sentinel file expected inside a valid Unhaunter `assets/` directory.
#[cfg(not(target_arch = "wasm32"))]
const ASSETS_SENTINEL: &str = "index/maps-tmx.assetidx";

#[cfg(not(target_arch = "wasm32"))]
fn is_valid_assets_dir(path: &Path) -> bool {
    path.is_dir() && path.join(ASSETS_SENTINEL).is_file()
}

#[cfg(not(target_arch = "wasm32"))]
fn find_assets_directory_with(
    bevy_asset_root: Option<&Path>,
    exe_dir: Option<&Path>,
    manifest_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    let candidates = [bevy_asset_root, exe_dir, manifest_dir, cwd];
    for base in candidates.into_iter().flatten() {
        let assets_path = base.join("assets");
        if is_valid_assets_dir(&assets_path) {
            return Some(assets_path);
        }
    }
    None
}

/// Locate the Unhaunter `assets/` directory on native platforms.
///
/// Precedence:
/// 1. `BEVY_ASSET_ROOT/assets` (explicit override, e.g. Flatpak or custom launches)
/// 2. `<exe_dir>/assets` (packaged release tarballs always win over an arbitrary cwd)
/// 3. `CARGO_MANIFEST_DIR/assets` (`cargo run` from any working directory)
/// 4. `<cwd>/assets` (running `./target/debug/unhaunter_game` directly from repo root)
#[cfg(not(target_arch = "wasm32"))]
pub fn find_assets_directory() -> Option<PathBuf> {
    let bevy_asset_root = std::env::var_os("BEVY_ASSET_ROOT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(Path::parent);
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let cwd = std::env::current_dir().ok();

    find_assets_directory_with(
        bevy_asset_root.as_deref(),
        exe_dir,
        manifest_dir.as_deref(),
        cwd.as_deref(),
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn bevy_asset_file_path_with(
    bevy_asset_root: Option<&Path>,
    exe_dir: Option<&Path>,
    manifest_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> String {
    // When BEVY_ASSET_ROOT is explicitly set, let Bevy join it with "assets" as usual.
    if bevy_asset_root.is_some() {
        return "assets".to_string();
    }

    if let Some(assets_dir) = find_assets_directory_with(None, exe_dir, manifest_dir, cwd)
        && assets_dir.is_absolute()
        && let Some(path_str) = assets_dir.to_str()
    {
        return path_str.to_string();
    }

    "assets".to_string()
}

/// Returns the `file_path` value for Bevy's `AssetPlugin`.
///
/// On WASM this always returns `"assets"` (HTTP URL prefix). On native platforms it
/// preserves `BEVY_ASSET_ROOT` when set and otherwise resolves the absolute `assets/`
/// path via [`find_assets_directory`] so running binaries outside `cargo run` works.
pub fn bevy_asset_file_path() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        "assets".to_string()
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let bevy_asset_root = std::env::var_os("BEVY_ASSET_ROOT")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let exe_path = std::env::current_exe().ok();
        let exe_dir = exe_path.as_deref().and_then(Path::parent);
        let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let cwd = std::env::current_dir().ok();

        bevy_asset_file_path_with(
            bevy_asset_root.as_deref(),
            exe_dir,
            manifest_dir.as_deref(),
            cwd.as_deref(),
        )
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "unhaunter_find_assets_test_{}_{}_{}",
                std::process::id(),
                id,
                label
            ));
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn create_valid_assets(&self, subdir: &str) -> PathBuf {
            let root = self.0.join(subdir);
            let sentinel = root.join("assets").join(ASSETS_SENTINEL);
            fs::create_dir_all(sentinel.parent().unwrap()).expect("create assets/index");
            fs::write(&sentinel, "maps/test.tmx\n").expect("write sentinel assetidx");
            root
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn precedence_and_fallbacks() {
        let tmp = TempDir::new("precedence");
        let root_override = tmp.create_valid_assets("override");
        let exe_dir = tmp.create_valid_assets("exe");
        let manifest_dir = tmp.create_valid_assets("manifest");
        let cwd = tmp.create_valid_assets("cwd");
        let empty = tmp.path().join("empty");
        fs::create_dir_all(&empty).unwrap();

        // 1. BEVY_ASSET_ROOT wins over everything
        assert_eq!(
            find_assets_directory_with(
                Some(&root_override),
                Some(&exe_dir),
                Some(&manifest_dir),
                Some(&cwd),
            ),
            Some(root_override.join("assets"))
        );

        // 2. exe_dir (packaged release) wins over manifest_dir and cwd
        assert_eq!(
            find_assets_directory_with(None, Some(&exe_dir), Some(&manifest_dir), Some(&cwd)),
            Some(exe_dir.join("assets"))
        );

        // 3. manifest_dir (cargo run) wins over cwd when exe_dir has no assets
        assert_eq!(
            find_assets_directory_with(None, Some(&empty), Some(&manifest_dir), Some(&cwd)),
            Some(manifest_dir.join("assets"))
        );

        // 4. cwd fallback works when running ./target/debug/unhaunter_game directly
        assert_eq!(
            find_assets_directory_with(None, Some(&empty), None, Some(&cwd)),
            Some(cwd.join("assets"))
        );

        // 5. None when no valid assets dir exists
        assert_eq!(
            find_assets_directory_with(None, Some(&empty), None, Some(&empty)),
            None
        );
    }

    #[test]
    fn skips_unrelated_assets_dir_without_sentinel() {
        let tmp = TempDir::new("sentinel");
        let fake_exe = tmp.path().join("fake_exe");
        fs::create_dir_all(fake_exe.join("assets")).unwrap();
        let valid_cwd = tmp.create_valid_assets("valid_cwd");

        // Unrelated assets/ without index/maps-tmx.assetidx is skipped
        assert_eq!(
            find_assets_directory_with(None, Some(&fake_exe), None, Some(&valid_cwd)),
            Some(valid_cwd.join("assets"))
        );
        assert_eq!(
            find_assets_directory_with(None, Some(&fake_exe), None, None),
            None
        );
    }

    #[test]
    fn bevy_asset_file_path_respects_override_and_resolves_fallback() {
        let tmp = TempDir::new("bevy_path");
        let cwd = tmp.create_valid_assets("cwd");
        let empty = tmp.path().join("empty");
        fs::create_dir_all(&empty).unwrap();

        // Explicit BEVY_ASSET_ROOT preserves Bevy's own handling
        assert_eq!(
            bevy_asset_file_path_with(Some(tmp.path()), Some(&empty), None, Some(&cwd)),
            "assets"
        );

        // Without override, returns resolved absolute assets path from cwd
        assert_eq!(
            bevy_asset_file_path_with(None, Some(&empty), None, Some(&cwd)),
            cwd.join("assets").to_str().unwrap()
        );

        // When nothing matches, falls back to Bevy default "assets"
        assert_eq!(
            bevy_asset_file_path_with(None, Some(&empty), None, Some(&empty)),
            "assets"
        );
    }
}
