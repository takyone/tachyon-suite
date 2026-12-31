//! Pure, zero-FFI SemVer 2.0 comparison, release-channel eligibility,
//! explicit-trigger update gating, and pinned GitHub Releases URL validation
//! for Tachyon Suite.

use std::cmp::Ordering;
use std::fmt;

/// Official pinned GitHub Releases API endpoint for Tachyon Suite (returns up to 30
/// recent releases so independent per-app tags like `bar-v0.1.1` and suite tags like
/// `v0.2.0` are resolved accurately without cross-app false notifications).
pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/takyone/tachyon-suite/releases?per_page=30";

/// Official GitHub Releases web prefix for Tachyon Suite.
pub const GITHUB_RELEASES_WEB_PREFIX: &str =
    "https://github.com/takyone/tachyon-suite/releases";

/// Release channel for opt-in update checks and Homebrew Cask selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UpdateChannel {
    #[default]
    Stable,
    Beta,
}

impl UpdateChannel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Self::Stable),
            "beta" => Some(Self::Beta),
            _ => None,
        }
    }
}

impl fmt::Display for UpdateChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured SemVer 2.0 pre-release identifier (`alpha.N`, `beta.N`, `rc.N`),
/// ordered strictly `Alpha < Beta < Rc` and numerically within each stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreRelease {
    Alpha(u32),
    Beta(u32),
    Rc(u32),
}

impl PreRelease {
    pub const fn stage_rank(self) -> u8 {
        match self {
            Self::Alpha(_) => 0,
            Self::Beta(_) => 1,
            Self::Rc(_) => 2,
        }
    }

    pub const fn number(self) -> u32 {
        match self {
            Self::Alpha(n) | Self::Beta(n) | Self::Rc(n) => n,
        }
    }

    pub const fn as_stage_str(self) -> &'static str {
        match self {
            Self::Alpha(_) => "alpha",
            Self::Beta(_) => "beta",
            Self::Rc(_) => "rc",
        }
    }
}

impl Ord for PreRelease {
    fn cmp(&self, other: &Self) -> Ordering {
        self.stage_rank()
            .cmp(&other.stage_rank())
            .then_with(|| self.number().cmp(&other.number()))
    }
}

impl PartialOrd for PreRelease {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PreRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.as_stage_str(), self.number())
    }
}

/// Parsed `major.minor.patch[-alpha.N|-beta.N|-rc.N]` semantic version
/// (optional leading `v` and `+build` metadata stripped).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimpleSemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub pre: Option<PreRelease>,
}

impl SimpleSemVer {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
            pre: None,
        }
    }

    pub const fn new_prerelease(major: u32, minor: u32, patch: u32, pre: PreRelease) -> Self {
        Self {
            major,
            minor,
            patch,
            pre: Some(pre),
        }
    }

    pub const fn with_prerelease(self, pre: PreRelease) -> Self {
        Self {
            pre: Some(pre),
            ..self
        }
    }

    pub const fn is_prerelease(self) -> bool {
        self.pre.is_some()
    }
}

impl Ord for SimpleSemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        if *self == *other {
            Ordering::Equal
        } else if is_update_available(*self, *other) {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    }
}

impl PartialOrd for SimpleSemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SimpleSemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.pre {
            None => write!(f, "{}.{}.{}", self.major, self.minor, self.patch),
            Some(pre) => write!(f, "{}.{}.{}-{}", self.major, self.minor, self.patch, pre),
        }
    }
}

fn parse_ascii_u32(raw: &str) -> Option<u32> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u32>().ok()
}

/// Parses a structured SemVer pre-release segment (`alpha.N`, `beta.N`, or `rc.N`).
pub fn parse_prerelease(raw: &str) -> Option<PreRelease> {
    let (stage, num_str) = raw.split_once('.')?;
    let num = parse_ascii_u32(num_str)?;
    match stage.to_ascii_lowercase().as_str() {
        "alpha" => Some(PreRelease::Alpha(num)),
        "beta" => Some(PreRelease::Beta(num)),
        "rc" => Some(PreRelease::Rc(num)),
        _ => None,
    }
}

/// Parses a `vX.Y.Z`, `X.Y.Z`, or `vX.Y.Z-(alpha|beta|rc).N[+build]` semantic
/// version tag, rejecting malformed inputs and unrecognized pre-release stages.
pub fn parse_semver_tag(raw: &str) -> Option<SimpleSemVer> {
    let trimmed = raw.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);

    // SemVer 2.0: strip optional `+build` metadata before splitting `-prerelease`.
    let (ver_and_pre, build_opt) = match without_v.split_once('+') {
        Some((left, build)) => (left, Some(build)),
        None => (without_v, None),
    };
    if let Some(build) = build_opt
        && (build.is_empty() || build.bytes().any(|b| b <= 0x20 || b == 0x7f))
    {
        return None;
    }

    let (core, pre_opt) = match ver_and_pre.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (ver_and_pre, None),
    };

    let mut parts = core.split('.');
    let major = parse_ascii_u32(parts.next()?)?;
    let minor = parse_ascii_u32(parts.next()?)?;
    let patch = parse_ascii_u32(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }

    let pre = match pre_opt {
        None => None,
        Some(pre_raw) => Some(parse_prerelease(pre_raw)?),
    };

    Some(SimpleSemVer {
        major,
        minor,
        patch,
        pre,
    })
}

/// Parses a per-app release tag (`<app>-vX.Y.Z[-pre]` or `tachyon-<app>-vX.Y.Z[-pre]`)
/// or a suite-wide tag (`vX.Y.Z[-pre]`) for `app_short_name`
/// (`"hub"`, `"notch"`, `"bar"`, `"mixer"`).
///
/// Tags belonging to other sibling apps (e.g. `bar-v0.2.0-beta.1` when checking `"hub"`)
/// strictly return `None` so independent per-app releases never cross-notify.
pub fn parse_app_release_tag(raw_tag: &str, app_short_name: &str) -> Option<SimpleSemVer> {
    let tag = raw_tag.trim();
    if tag.is_empty() || app_short_name.trim().is_empty() {
        return None;
    }

    // Suite-wide tag: `vX.Y.Z[-pre]`
    if (tag.starts_with('v') || tag.starts_with('V'))
        && tag.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
    {
        return parse_semver_tag(tag);
    }

    // Per-app tag: `<short>-vX.Y.Z[-pre]` or `tachyon-<short>-vX.Y.Z[-pre]`
    let short_lower = app_short_name.trim().to_ascii_lowercase();
    let tag_lower = tag.to_ascii_lowercase();
    let prefix_short = format!("{short_lower}-v");
    let prefix_full = format!("tachyon-{short_lower}-v");

    if let Some(rest) = tag_lower.strip_prefix(&prefix_short)
        && rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        return parse_semver_tag(rest);
    }
    if let Some(rest) = tag_lower.strip_prefix(&prefix_full)
        && rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        return parse_semver_tag(rest);
    }
    None
}

/// Returns `true` strictly when `latest` is a higher SemVer 2.0 version than `current`.
///
/// Pre-release ordering for matching `major.minor.patch`:
/// `alpha.1 < beta.1 < beta.2 < rc.1 < stable` (`pre: None`).
pub const fn is_update_available(current: SimpleSemVer, latest: SimpleSemVer) -> bool {
    if latest.major != current.major {
        return latest.major > current.major;
    }
    if latest.minor != current.minor {
        return latest.minor > current.minor;
    }
    if latest.patch != current.patch {
        return latest.patch > current.patch;
    }
    match (current.pre, latest.pre) {
        (None, None) | (None, Some(_)) => false,
        (Some(_), None) => true,
        (Some(cur_pre), Some(lat_pre)) => {
            let cur_rank = cur_pre.stage_rank();
            let lat_rank = lat_pre.stage_rank();
            if lat_rank != cur_rank {
                lat_rank > cur_rank
            } else {
                lat_pre.number() > cur_pre.number()
            }
        }
    }
}

/// Channel eligibility gate:
/// - `UpdateChannel::Stable` strictly rejects all pre-releases (`is_prerelease == true`).
/// - `UpdateChannel::Beta` accepts both pre-releases and stable releases so beta users
///   promote cleanly when the final stable version ships.
pub const fn is_release_eligible_for_channel(
    is_prerelease: bool,
    channel: UpdateChannel,
) -> bool {
    match channel {
        UpdateChannel::Stable => !is_prerelease,
        UpdateChannel::Beta => true,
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
    fn parse_semver_tag_accepts_stable_and_prerelease_tags_and_rejects_malformed() {
        assert_eq!(parse_semver_tag("v0.1.0"), Some(SimpleSemVer::new(0, 1, 0)));
        assert_eq!(parse_semver_tag("1.2.3"), Some(SimpleSemVer::new(1, 2, 3)));
        assert_eq!(
            parse_semver_tag("v0.2.0-alpha.1"),
            Some(SimpleSemVer::new_prerelease(0, 2, 0, PreRelease::Alpha(1)))
        );
        assert_eq!(
            parse_semver_tag("v0.2.0-beta.1"),
            Some(SimpleSemVer::new_prerelease(0, 2, 0, PreRelease::Beta(1)))
        );
        assert_eq!(
            parse_semver_tag(" v2.10.4-rc.1+build7 "),
            Some(SimpleSemVer::new_prerelease(2, 10, 4, PreRelease::Rc(1)))
        );
        assert_eq!(
            parse_semver_tag("V0.2.0-BETA.12+sha-deadbeef"),
            Some(SimpleSemVer::new_prerelease(0, 2, 0, PreRelease::Beta(12)))
        );
        assert_eq!(
            parse_semver_tag("v0.2.0+build.1"),
            Some(SimpleSemVer::new(0, 2, 0))
        );

        // Malformed cores and pre-releases must fail closed (return None).
        for bad in [
            "",
            "v1.2",
            "v1.2.3.4",
            "v1.a.0",
            "v+1.0.0",
            "v0.2.0-",
            "v0.2.0-beta",
            "v0.2.0-beta.",
            "v0.2.0-beta.x",
            "v0.2.0-beta.1.2",
            "v0.2.0-nightly.1",
            "v0.2.0+",
            "v0.2.0+bad space",
        ] {
            assert_eq!(parse_semver_tag(bad), None, "expected None for `{bad}`");
        }
    }

    #[test]
    fn parse_app_release_tag_isolates_per_app_versions_and_prereleases() {
        assert_eq!(
            parse_app_release_tag("v0.1.0", "hub"),
            Some(SimpleSemVer::new(0, 1, 0))
        );
        assert_eq!(
            parse_app_release_tag("v0.2.0-beta.1", "hub"),
            Some(SimpleSemVer::new_prerelease(0, 2, 0, PreRelease::Beta(1)))
        );
        assert_eq!(
            parse_app_release_tag("hub-v0.2.0-beta.2", "hub"),
            Some(SimpleSemVer::new_prerelease(0, 2, 0, PreRelease::Beta(2)))
        );
        assert_eq!(
            parse_app_release_tag("bar-v0.1.1-alpha.1", "bar"),
            Some(SimpleSemVer::new_prerelease(0, 1, 1, PreRelease::Alpha(1)))
        );
        assert_eq!(
            parse_app_release_tag("tachyon-hub-v0.2.0-rc.1", "hub"),
            Some(SimpleSemVer::new_prerelease(0, 2, 0, PreRelease::Rc(1)))
        );
        assert_eq!(
            parse_app_release_tag("bar-v0.1.2", "bar"),
            Some(SimpleSemVer::new(0, 1, 2))
        );
        assert_eq!(
            parse_app_release_tag("tachyon-hub-v1.0.0", "hub"),
            Some(SimpleSemVer::new(1, 0, 0))
        );

        // Sibling app tags and double-v tags must NOT match.
        assert_eq!(parse_app_release_tag("bar-v0.1.1-alpha.1", "hub"), None);
        assert_eq!(parse_app_release_tag("bar-v0.9.0", "hub"), None);
        assert_eq!(parse_app_release_tag("notch-v0.5.0-beta.1", "mixer"), None);
        assert_eq!(parse_app_release_tag("tachyon-hub-v0.2.0-rc.1", "notch"), None);
        assert_eq!(parse_app_release_tag("hub-vv0.2.0", "hub"), None);
        assert_eq!(parse_app_release_tag("random-tag", "hub"), None);
    }

    #[test]
    fn semver_ordering_matches_exact_semver_2_0_precedence() {
        let chain = [
            parse_semver_tag("v0.1.0").unwrap(),
            parse_semver_tag("v0.1.1-alpha.1").unwrap(),
            parse_semver_tag("v0.1.1").unwrap(),
            parse_semver_tag("v0.2.0-alpha.0").unwrap(),
            parse_semver_tag("v0.2.0-alpha.1").unwrap(),
            parse_semver_tag("v0.2.0-alpha.2").unwrap(),
            parse_semver_tag("v0.2.0-beta.1").unwrap(),
            parse_semver_tag("v0.2.0-beta.2").unwrap(),
            parse_semver_tag("v0.2.0-beta.10").unwrap(),
            parse_semver_tag("v0.2.0-rc.1").unwrap(),
            parse_semver_tag("v0.2.0-rc.2").unwrap(),
            parse_semver_tag("v0.2.0").unwrap(),
            parse_semver_tag("v0.2.1-beta.1").unwrap(),
            parse_semver_tag("v0.2.1").unwrap(),
            parse_semver_tag("v1.0.0-alpha.1").unwrap(),
            parse_semver_tag("v1.0.0").unwrap(),
        ];

        for (i, &a) in chain.iter().enumerate() {
            assert!(!is_update_available(a, a), "reflexive check failed for {a}");
            assert_eq!(a.cmp(&a), Ordering::Equal);
            for (j, &b) in chain.iter().enumerate() {
                if i < j {
                    assert!(
                        is_update_available(a, b),
                        "expected {a} < {b} via is_update_available"
                    );
                    assert!(a < b, "expected {a} < {b} via Ord");
                    assert!(
                        !is_update_available(b, a),
                        "expected !({b} < {a}) via is_update_available"
                    );
                    assert!(b > a, "expected {b} > {a} via Ord");
                }
            }
        }
    }

    #[test]
    fn channel_eligibility_and_explicit_trigger_gate_enforce_fail_closed_rules() {
        // Stable strictly rejects pre-releases and accepts stable releases.
        assert!(is_release_eligible_for_channel(false, UpdateChannel::Stable));
        assert!(!is_release_eligible_for_channel(true, UpdateChannel::Stable));

        // Beta accepts both pre-releases and final stable releases (clean promotion).
        assert!(is_release_eligible_for_channel(true, UpdateChannel::Beta));
        assert!(is_release_eligible_for_channel(false, UpdateChannel::Beta));

        assert_eq!(UpdateChannel::default(), UpdateChannel::Stable);
        assert_eq!(UpdateChannel::parse("stable"), Some(UpdateChannel::Stable));
        assert_eq!(UpdateChannel::parse("BETA"), Some(UpdateChannel::Beta));
        assert_eq!(UpdateChannel::parse(" beta "), Some(UpdateChannel::Beta));
        assert_eq!(UpdateChannel::parse("nightly"), None);
        assert_eq!(UpdateChannel::Stable.as_str(), "stable");
        assert_eq!(UpdateChannel::Beta.as_str(), "beta");

        assert!(!is_update_check_permitted(false));
        assert!(is_update_check_permitted(true));
    }

    #[test]
    fn display_formatting_preserves_prerelease_suffix() {
        assert_eq!(SimpleSemVer::new(0, 2, 0).to_string(), "0.2.0");
        assert!(!SimpleSemVer::new(0, 2, 0).is_prerelease());

        let beta = SimpleSemVer::new_prerelease(0, 2, 0, PreRelease::Beta(2));
        assert_eq!(beta.to_string(), "0.2.0-beta.2");
        assert!(beta.is_prerelease());

        let alpha = SimpleSemVer::new(0, 1, 1).with_prerelease(PreRelease::Alpha(1));
        assert_eq!(alpha.to_string(), "0.1.1-alpha.1");
        assert!(alpha.is_prerelease());

        let rc = SimpleSemVer::new_prerelease(0, 2, 0, PreRelease::Rc(1));
        assert_eq!(rc.to_string(), "0.2.0-rc.1");
    }

    #[test]
    fn release_url_validators_pin_official_repo_strictly() {
        assert_eq!(
            validate_release_api_url(GITHUB_RELEASES_API_URL).unwrap(),
            GITHUB_RELEASES_API_URL
        );
        assert!(
            validate_release_api_url("https://api.github.com/repos/other/repo/releases/latest")
                .is_err()
        );
        assert!(
            validate_release_api_url(
                "http://api.github.com/repos/takyone/tachyon-suite/releases/latest"
            )
            .is_err()
        );

        assert!(
            validate_release_page_url("https://github.com/takyone/tachyon-suite/releases").is_ok()
        );
        assert!(
            validate_release_page_url(
                "https://github.com/takyone/tachyon-suite/releases/tag/v0.2.0-beta.1"
            )
            .is_ok()
        );
        assert!(
            validate_release_page_url(
                "https://github.com/takyone/tachyon-suite/releases.evil.com/tag/v1.0.0"
            )
            .is_err()
        );
        assert!(
            validate_release_page_url("https://github.com/takyone/tachyon-suite/releases/tag/v1\n")
                .is_ok()
        ); // trimmed cleanly
        assert!(
            validate_release_page_url(
                "https://github.com/takyone/tachyon-suite/releases/tag/v1 2"
            )
            .is_err()
        );
        assert!(
            validate_release_page_url("https://github.com/takyone/tachyon-suite/releases@evil.com")
                .is_err()
        );
    }
}
