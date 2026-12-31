/// Release channel that controls save-file isolation.
///
/// Per Spec 18 v2, `Stable`, `Beta`, and `Alpha` each own an isolated slot:
/// - `Stable`: `config/player_profile.ron`
/// - `Beta`:   `config/beta/player_profile.ron`
/// - `Alpha`:  `config/alpha/player_profile.ron`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileChannel {
    /// Canonical stable career save (`config/player_profile.ron`).
    Stable,
    /// Beta channel career save (`config/beta/player_profile.ron`).
    Beta,
    /// Alpha / local dev sandbox (`config/alpha/player_profile.ron`).
    Alpha,
}

impl ProfileChannel {
    /// Parses a channel name string (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "alpha" | "dev" => Some(Self::Alpha),
            "beta" => Some(Self::Beta),
            "stable" | "main" => Some(Self::Stable),
            _ => None,
        }
    }

    /// Resolves the active `ProfileChannel`:
    /// 1. Native runtime override `UNHAUNTER_PROFILE_CHANNEL`
    /// 2. Compile-time CI env `option_env!("UNHAUNTER_CHANNEL")`
    /// 3. Fallback parse of `CARGO_PKG_VERSION` (`-alpha`/`-dev` -> `Alpha`, `-beta` -> `Beta`, else `Stable`).
    pub fn current() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        if let Ok(runtime) = std::env::var("UNHAUNTER_PROFILE_CHANNEL")
            && let Some(ch) = Self::parse(&runtime)
        {
            return ch;
        }

        Self::resolve(option_env!("UNHAUNTER_CHANNEL"), env!("CARGO_PKG_VERSION"))
    }

    /// Pure resolution helper for deterministic unit testing.
    pub fn resolve(compile_time_channel: Option<&str>, pkg_version: &str) -> Self {
        if let Some(raw) = compile_time_channel
            && let Some(ch) = Self::parse(raw)
        {
            return ch;
        }

        let lower = pkg_version.to_ascii_lowercase();
        if lower.contains("-alpha") || lower.contains("-dev") {
            Self::Alpha
        } else if lower.contains("-beta") {
            Self::Beta
        } else {
            Self::Stable
        }
    }

    /// Directed peer-adoption graph (`Alpha` never leaks back to `Beta` or `Stable`).
    pub fn peer_channels(self) -> &'static [ProfileChannel] {
        match self {
            Self::Stable => &[Self::Beta],
            Self::Beta => &[Self::Stable],
            Self::Alpha => &[Self::Beta, Self::Stable],
        }
    }

    /// Relative storage key used by WASM `LocalStorage` (exact match with `0.3.x` for `Stable`).
    pub fn storage_key(self) -> &'static str {
        match self {
            Self::Stable => "config/player_profile.ron",
            Self::Beta => "config/beta/player_profile.ron",
            Self::Alpha => "config/alpha/player_profile.ron",
        }
    }

    /// Backup storage key used by WASM `LocalStorage`.
    pub fn prev_storage_key(self) -> &'static str {
        match self {
            Self::Stable => "config/player_profile.prev.ron",
            Self::Beta => "config/beta/player_profile.prev.ron",
            Self::Alpha => "config/alpha/player_profile.prev.ron",
        }
    }

    /// Quarantine prefix used by WASM `LocalStorage` pruning.
    pub fn corrupt_storage_prefix(self) -> &'static str {
        match self {
            Self::Stable => "config/player_profile.corrupt-",
            Self::Beta => "config/beta/player_profile.corrupt-",
            Self::Alpha => "config/alpha/player_profile.corrupt-",
        }
    }

    /// Pre-downgrade backup key used by WASM `LocalStorage`.
    pub fn version_backup_storage_key(self, version: u32) -> String {
        match self {
            Self::Stable => format!("config/player_profile.v{version}.bak.ron"),
            Self::Beta => format!("config/beta/player_profile.v{version}.bak.ron"),
            Self::Alpha => format!("config/alpha/player_profile.v{version}.bak.ron"),
        }
    }
}

/// Parses a profile's `last_saved_by_version` string into a `semver::Version`:
/// - Empty / whitespace (legacy `0.3.x` saves) -> `0.3.0`
/// - Strips a leading `'v'` / `'V'`
/// - Normalizes `-beta5` -> `-beta.5`, `-alpha2` -> `-alpha.2`, `-rc3` -> `-rc.3`
pub fn parse_profile_semver(raw: &str) -> Option<semver::Version> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return semver::Version::parse("0.3.0").ok();
    }
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);

    let normalized = normalize_prerelease_dot(stripped);
    semver::Version::parse(&normalized).ok()
}

fn normalize_prerelease_dot(version: &str) -> String {
    for tag in ["-alpha", "-beta", "-rc"] {
        if let Some(pos) = version.find(tag) {
            let after_tag = &version[pos + tag.len()..];
            if !after_tag.is_empty()
                && !after_tag.starts_with('.')
                && after_tag.chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                let mut out = String::with_capacity(version.len() + 1);
                out.push_str(&version[..pos + tag.len()]);
                out.push('.');
                out.push_str(after_tag);
                return out;
            }
        }
    }
    version.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_resolution_matches_spec_18_v2_matrix() {
        assert_eq!(
            ProfileChannel::resolve(Some("alpha"), "0.4.0"),
            ProfileChannel::Alpha
        );
        assert_eq!(
            ProfileChannel::resolve(Some("dev"), "0.4.0"),
            ProfileChannel::Alpha
        );
        assert_eq!(
            ProfileChannel::resolve(Some("beta"), "0.4.0-dev"),
            ProfileChannel::Beta
        );
        assert_eq!(
            ProfileChannel::resolve(Some("stable"), "0.4.0-alpha.1"),
            ProfileChannel::Stable
        );
        assert_eq!(
            ProfileChannel::resolve(None, "0.4.0-dev"),
            ProfileChannel::Alpha
        );
        assert_eq!(
            ProfileChannel::resolve(None, "0.4.0-alpha.3"),
            ProfileChannel::Alpha
        );
        assert_eq!(
            ProfileChannel::resolve(None, "0.4.0-beta.1"),
            ProfileChannel::Beta
        );
        assert_eq!(
            ProfileChannel::resolve(None, "0.4.0"),
            ProfileChannel::Stable
        );

        assert_eq!(
            ProfileChannel::Stable.peer_channels(),
            &[ProfileChannel::Beta]
        );
        assert_eq!(
            ProfileChannel::Beta.peer_channels(),
            &[ProfileChannel::Stable]
        );
        assert_eq!(
            ProfileChannel::Alpha.peer_channels(),
            &[ProfileChannel::Beta, ProfileChannel::Stable]
        );
    }

    #[test]
    fn parse_profile_semver_normalizes_legacy_and_compact_prereleases() {
        assert_eq!(
            parse_profile_semver(""),
            Some(semver::Version::new(0, 3, 0))
        );
        assert_eq!(
            parse_profile_semver("v0.3.0-beta5"),
            Some(semver::Version::parse("0.3.0-beta.5").unwrap())
        );
        assert_eq!(
            parse_profile_semver("0.4.0-alpha2"),
            Some(semver::Version::parse("0.4.0-alpha.2").unwrap())
        );
        assert_eq!(
            parse_profile_semver("0.4.0-rc1"),
            Some(semver::Version::parse("0.4.0-rc.1").unwrap())
        );
        assert_eq!(
            parse_profile_semver("0.4.0"),
            Some(semver::Version::new(0, 4, 0))
        );
        assert!(parse_profile_semver("not-a-version").is_none());
    }
}
