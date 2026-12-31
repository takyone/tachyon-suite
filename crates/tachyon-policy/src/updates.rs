//! Pure, zero-FFI SemVer comparison, explicit-trigger update gating, and
//! pinned GitHub Releases URL validation for Tachyon Suite.

/// Official pinned GitHub Releases API endpoint for Tachyon Suite (returns up to 30
/// recent releases so independent per-app tags like `bar-v0.1.1` and suite tags like
/// `v0.2.0` are resolved accurately without cross-app false notifications).
pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/takyone/tachyon-suite/releases?per_page=30";

/// Official GitHub Releases web prefix for Tachyon Suite.
pub const GITHUB_RELEASES_WEB_PREFIX: &str =
    "https://github.com/takyone/tachyon-suite/releases";

/// Parsed `major.minor.patch` semantic version (optional leading `v` stripped).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimpleSemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SimpleSemVer {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

/// Parses a `vX.Y.Z` or `X.Y.Z` semantic version tag (ignoring any `-prerelease`
/// or `+build` suffix after the numeric core, rejecting malformed inputs).
pub fn parse_semver_tag(raw: &str) -> Option<SimpleSemVer> {
    let trimmed = raw.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = without_v.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SimpleSemVer::new(major, minor, patch))
}

/// Parses a per-app release tag (`<app>-vX.Y.Z` or `tachyon-<app>-vX.Y.Z`) or a
/// suite-wide tag (`vX.Y.Z`) for `app_short_name` (`"hub"`, `"notch"`, `"bar"`, `"mixer"`).
///
/// Tags belonging to other sibling apps (e.g. `bar-v0.2.0` when checking `"hub"`)
/// strictly return `None` so independent per-app releases never cross-notify.
pub fn parse_app_release_tag(raw_tag: &str, app_short_name: &str) -> Option<SimpleSemVer> {
    let tag = raw_tag.trim();
    if tag.is_empty() || app_short_name.trim().is_empty() {
        return None;
    }

    // Suite-wide tag: `vX.Y.Z`
    if (tag.starts_with('v') || tag.starts_with('V'))
        && tag.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
    {
        return parse_semver_tag(tag);
    }

    // Per-app tag: `<short>-vX.Y.Z` or `tachyon-<short>-vX.Y.Z`
    let short_lower = app_short_name.trim().to_ascii_lowercase();
    let tag_lower = tag.to_ascii_lowercase();
    let prefix_short = format!("{short_lower}-v");
    let prefix_full = format!("tachyon-{short_lower}-v");

    if let Some(rest) = tag_lower.strip_prefix(&prefix_short) {
        return parse_semver_tag(rest);
    }
    if let Some(rest) = tag_lower.strip_prefix(&prefix_full) {
        return parse_semver_tag(rest);
    }
    None
}

/// Returns `true` strictly when `latest` is a higher semantic version than `current`.
pub const fn is_update_available(current: SimpleSemVer, latest: SimpleSemVer) -> bool {
    if latest.major != current.major {
        latest.major > current.major
    } else if latest.minor != current.minor {
        latest.minor > current.minor
    } else {
        latest.patch > current.patch
    }
}

/// Fail-closed gate: update checks are permitted ONLY when explicitly triggered
/// by the user (GUI menu click or `tyhub update` CLI invocation).
pub const fn is_update_check_permitted(explicit_user_trigger: bool) -> bool {
    explicit_user_trigger
}

/// Validates that an update-check API endpoint equals the exact pinned
/// read-only GitHub Releases API URL for `takyone/tachyon-suite`.
pub fn validate_release_api_url(raw: &str) -> Result<&'static str, String> {
    let trimmed = raw.trim();
    if trimmed == GITHUB_RELEASES_API_URL {
        Ok(GITHUB_RELEASES_API_URL)
    } else {
        Err("update API URL must match the pinned Tachyon Suite GitHub Releases endpoint".into())
    }
}

/// Validates that a browser-openable release page URL stays strictly within
/// `https://github.com/takyone/tachyon-suite/releases` without whitespace,
/// control characters, or authority spoofing.
pub fn validate_release_page_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err("release page URL length out of bounds".into());
    }
    if trimmed
        .bytes()
        .any(|b| b <= 0x20 || b == 0x7f || b == b'\\' || b == b'@')
    {
        return Err("release page URL contains forbidden characters".into());
    }
    if trimmed == GITHUB_RELEASES_WEB_PREFIX
        || trimmed
            .strip_prefix(GITHUB_RELEASES_WEB_PREFIX)
            .is_some_and(|rest| rest.starts_with('/'))
    {
        Ok(trimmed.to_string())
    } else {
        Err("release page URL must stay inside https://github.com/takyone/tachyon-suite/releases"
            .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_semver_tag_accepts_standard_tags_and_rejects_malformed() {
        assert_eq!(parse_semver_tag("v0.1.0"), Some(SimpleSemVer::new(0, 1, 0)));
        assert_eq!(parse_semver_tag("1.2.3"), Some(SimpleSemVer::new(1, 2, 3)));
        assert_eq!(
            parse_semver_tag(" v2.10.4-rc.1+build7 "),
            Some(SimpleSemVer::new(2, 10, 4))
        );
        assert_eq!(parse_semver_tag(""), None);
        assert_eq!(parse_semver_tag("v1.2"), None);
        assert_eq!(parse_semver_tag("v1.2.3.4"), None);
        assert_eq!(parse_semver_tag("v1.a.0"), None);
    }

    #[test]
    fn parse_app_release_tag_isolates_per_app_versions_and_accepts_suite_tags() {
        assert_eq!(
            parse_app_release_tag("bar-v0.1.2", "bar"),
            Some(SimpleSemVer::new(0, 1, 2))
        );
        assert_eq!(
            parse_app_release_tag("tachyon-hub-v1.0.0", "hub"),
            Some(SimpleSemVer::new(1, 0, 0))
        );
        assert_eq!(
            parse_app_release_tag("v0.2.0", "hub"),
            Some(SimpleSemVer::new(0, 2, 0))
        );
        // Sibling app tag must NOT match another app
        assert_eq!(parse_app_release_tag("bar-v0.9.0", "hub"), None);
        assert_eq!(parse_app_release_tag("notch-v0.5.0", "mixer"), None);
        assert_eq!(parse_app_release_tag("random-tag", "hub"), None);
    }

    #[test]
    fn update_comparison_and_explicit_trigger_gate() {
        let v010 = SimpleSemVer::new(0, 1, 0);
        let v011 = SimpleSemVer::new(0, 1, 1);
        let v020 = SimpleSemVer::new(0, 2, 0);
        let v100 = SimpleSemVer::new(1, 0, 0);

        assert!(!is_update_available(v010, v010));
        assert!(is_update_available(v010, v011));
        assert!(is_update_available(v011, v020));
        assert!(is_update_available(v020, v100));
        assert!(!is_update_available(v100, v020));

        assert!(!is_update_check_permitted(false));
        assert!(is_update_check_permitted(true));
    }

    #[test]
    fn release_url_validators_pin_official_repo_strictly() {
        assert_eq!(
            validate_release_api_url(GITHUB_RELEASES_API_URL).unwrap(),
            GITHUB_RELEASES_API_URL
        );
        assert!(validate_release_api_url("https://api.github.com/repos/other/repo/releases/latest").is_err());
        assert!(validate_release_api_url("http://api.github.com/repos/takyone/tachyon-suite/releases/latest").is_err());

        assert!(validate_release_page_url("https://github.com/takyone/tachyon-suite/releases").is_ok());
        assert!(validate_release_page_url("https://github.com/takyone/tachyon-suite/releases/tag/v0.2.0").is_ok());
        assert!(validate_release_page_url("https://github.com/takyone/tachyon-suite/releases.evil.com/tag/v1.0.0").is_err());
        assert!(validate_release_page_url("https://github.com/takyone/tachyon-suite/releases/tag/v1\n").is_ok()); // trimmed cleanly
        assert!(validate_release_page_url("https://github.com/takyone/tachyon-suite/releases/tag/v1 2").is_err());
        assert!(validate_release_page_url("https://github.com/takyone/tachyon-suite/releases@evil.com").is_err());
    }
}
