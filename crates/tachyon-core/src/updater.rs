//! Opt-in, explicitly user-triggered update checker & Homebrew Cask upgrader
//! shared by all four Tachyon Suite applications (`TachyonHub`, `TachyonNotch`,
//! `TachyonBar`, `TachyonMixer`).
//!
//! Zero background polling, zero startup network calls, and zero linked HTTP
//! frameworks (`CFNetwork` / `NSURLSession` / `libcurl`). Network access happens
//! strictly when the user explicitly clicks "Check for Updates…" or runs
//! `tyhub update`, via a single bounded read-only `/usr/bin/curl` call pinned
//! to `https://api.github.com/repos/takyone/tachyon-suite/releases/latest`.

use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use tachyon_policy::updates::{
    GITHUB_RELEASES_API_URL, GITHUB_RELEASES_WEB_PREFIX, SimpleSemVer, is_update_available,
    is_update_check_permitted, parse_app_release_tag, parse_semver_tag, validate_release_api_url,
    validate_release_page_url,
};

use crate::paths::TachyonApp;

/// Detected local installation method for a Tachyon Suite application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InstallMethod {
    HomebrewCask { cask_name: String },
    StandaloneBundle,
    SourceBuild,
}

impl InstallMethod {
    pub fn label_en(&self) -> &'static str {
        match self {
            Self::HomebrewCask { .. } => "Homebrew Cask",
            Self::StandaloneBundle => "Standalone .app Bundle",
            Self::SourceBuild => "Local Source Build",
        }
    }

    pub fn label_ja(&self) -> &'static str {
        match self {
            Self::HomebrewCask { .. } => "Homebrew Cask",
            Self::StandaloneBundle => "単体 .app バンドル",
            Self::SourceBuild => "ソースビルド",
        }
    }
}

/// Outcome of an explicitly triggered update check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatus {
    UpToDate,
    UpdateAvailable,
    NoReleasePublished,
}

/// Structured result returned by [`check_for_update_explicit`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub app: String,
    pub cask_name: String,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub latest_tag: Option<String>,
    pub status: UpdateStatus,
    pub release_url: String,
    pub published_at: Option<String>,
    pub notes_summary: Option<String>,
    pub install_method: InstallMethod,
    pub upgrade_command: String,
}

/// Detects whether `app` was installed via Homebrew Cask, `/Applications`, or a local cargo build.
/// Purely local filesystem inspection (zero network, zero subprocesses).
pub fn detect_install_method(app: TachyonApp) -> InstallMethod {
    let cask = app.slug();
    let caskroom_arm = Path::new("/opt/homebrew/Caskroom").join(cask);
    let caskroom_x64 = Path::new("/usr/local/Caskroom").join(cask);
    if caskroom_arm.is_dir() || caskroom_x64.is_dir() {
        return InstallMethod::HomebrewCask {
            cask_name: cask.to_string(),
        };
    }

    let app_bundle = Path::new("/Applications").join(format!("{}.app", app.display_name()));
    if app_bundle.is_dir() {
        InstallMethod::StandaloneBundle
    } else {
        InstallMethod::SourceBuild
    }
}

/// Finds the Homebrew executable on Apple Silicon or Intel Macs.
pub fn find_brew_binary() -> Option<&'static str> {
    if Path::new("/opt/homebrew/bin/brew").is_file() {
        Some("/opt/homebrew/bin/brew")
    } else if Path::new("/usr/local/bin/brew").is_file() {
        Some("/usr/local/bin/brew")
    } else {
        None
    }
}

/// Returns the list of Tachyon Suite apps currently managed by Homebrew Cask.
pub fn installed_homebrew_apps() -> Vec<TachyonApp> {
    TachyonApp::ALL
        .into_iter()
        .filter(|&app| matches!(detect_install_method(app), InstallMethod::HomebrewCask { .. }))
        .collect()
}

/// Performs a single bounded, read-only GitHub Releases lookup strictly after
/// explicit user action (`explicit_user_trigger == true`).
pub fn check_for_update_explicit(
    app: TachyonApp,
    current_version: &str,
    explicit_user_trigger: bool,
) -> Result<UpdateCheckResult, String> {
    if !is_update_check_permitted(explicit_user_trigger) {
        return Err("update check requires an explicit user trigger".into());
    }

    let api_url = validate_release_api_url(GITHUB_RELEASES_API_URL)?;
    let install_method = detect_install_method(app);
    let cask_name = app.slug().to_string();
    let upgrade_command = match &install_method {
        InstallMethod::HomebrewCask { cask_name } => {
            format!("brew upgrade --cask {cask_name}")
        }
        InstallMethod::StandaloneBundle | InstallMethod::SourceBuild => {
            format!("brew install --cask {cask_name}  # or pull & ./scripts/bundle.sh --install")
        }
    };

    let (http_status, body) = fetch_github_latest_release_json(api_url)?;
    if http_status == 404 {
        return Ok(UpdateCheckResult {
            app: app.display_name().to_string(),
            cask_name,
            current_version: current_version.to_string(),
            latest_version: None,
            latest_tag: None,
            status: UpdateStatus::NoReleasePublished,
            release_url: GITHUB_RELEASES_WEB_PREFIX.to_string(),
            published_at: None,
            notes_summary: None,
            install_method,
            upgrade_command,
        });
    }
    if http_status != 200 {
        return Err(format!("GitHub Releases API returned HTTP {http_status}"));
    }

    parse_release_response(
        app,
        current_version,
        &body,
        install_method,
        upgrade_command,
    )
}

#[derive(Debug, Deserialize)]
struct GithubReleasePayload {
    tag_name: Option<String>,
    html_url: Option<String>,
    published_at: Option<String>,
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

fn parse_release_response(
    app: TachyonApp,
    current_version: &str,
    json_body: &str,
    install_method: InstallMethod,
    upgrade_command: String,
) -> Result<UpdateCheckResult, String> {
    let cur_sem = parse_semver_tag(current_version)
        .ok_or_else(|| format!("invalid current version: {current_version}"))?;

    // Accept either a JSON array (`/releases?per_page=30`) or single release object (`/releases/latest`).
    let candidates: Vec<GithubReleasePayload> =
        if let Ok(list) = serde_json::from_str::<Vec<GithubReleasePayload>>(json_body) {
            list
        } else {
            let single: GithubReleasePayload = serde_json::from_str(json_body)
                .map_err(|e| format!("failed to parse GitHub release metadata: {e}"))?;
            vec![single]
        };

    let mut best: Option<(SimpleSemVer, GithubReleasePayload, String)> = None;
    for rel in candidates {
        if rel.draft || rel.prerelease {
            continue;
        }
        let Some(tag) = rel
            .tag_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            continue;
        };
        let Some(ver) = parse_app_release_tag(&tag, app.short_name()) else {
            continue;
        };
        let replace = match &best {
            None => true,
            Some((best_ver, _, _)) => is_update_available(*best_ver, ver),
        };
        if replace {
            best = Some((ver, rel, tag));
        }
    }

    let Some((latest_sem, payload, tag)) = best else {
        return Ok(UpdateCheckResult {
            app: app.display_name().to_string(),
            cask_name: app.slug().to_string(),
            current_version: current_version.to_string(),
            latest_version: None,
            latest_tag: None,
            status: UpdateStatus::NoReleasePublished,
            release_url: GITHUB_RELEASES_WEB_PREFIX.to_string(),
            published_at: None,
            notes_summary: None,
            install_method,
            upgrade_command,
        });
    };

    let release_url = payload
        .html_url
        .as_deref()
        .and_then(|u| validate_release_page_url(u).ok())
        .unwrap_or_else(|| GITHUB_RELEASES_WEB_PREFIX.to_string());

    let status = if is_update_available(cur_sem, latest_sem) {
        UpdateStatus::UpdateAvailable
    } else {
        UpdateStatus::UpToDate
    };

    let notes_summary = payload.body.as_deref().and_then(summarize_release_notes);

    Ok(UpdateCheckResult {
        app: app.display_name().to_string(),
        cask_name: app.slug().to_string(),
        current_version: current_version.to_string(),
        latest_version: Some(format!(
            "{}.{}.{}",
            latest_sem.major, latest_sem.minor, latest_sem.patch
        )),
        latest_tag: Some(tag),
        status,
        release_url,
        published_at: payload.published_at,
        notes_summary,
        install_method,
        upgrade_command,
    })
}

fn summarize_release_notes(raw: &str) -> Option<String> {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("```") {
            continue;
        }
        lines.push(trimmed);
        if lines.len() >= 5 {
            break;
        }
    }
    if lines.is_empty() {
        None
    } else {
        let joined = lines.join("\n");
        let clipped: String = joined.chars().take(360).collect();
        Some(clipped)
    }
}

/// Strictly audited single `/usr/bin/curl` invocation site for explicit update checks.
/// Sends zero machine identifiers, zero cookies, and accepts only TLS 1.2+ responses
/// up to 256 KiB from the pinned `GITHUB_RELEASES_API_URL`.
fn fetch_github_latest_release_json(api_url: &'static str) -> Result<(u16, String), String> {
    debug_assert_eq!(api_url, GITHUB_RELEASES_API_URL);
    let output = Command::new("/usr/bin/curl")
        .args([
            "-sS",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--max-time",
            "6",
            "--max-filesize",
            "262144",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: tachyon-suite-updater",
            "-w",
            "\n%{http_code}",
            api_url,
        ])
        .output()
        .map_err(|e| format!("failed to run /usr/bin/curl: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(if msg.is_empty() {
            format!("curl exited with status {}", output.status)
        } else {
            msg.to_string()
        });
    }

    let raw = String::from_utf8_lossy(&output.stdout);
    let (body, code_str) = raw
        .rsplit_once('\n')
        .ok_or_else(|| "unexpected response format from update check".to_string())?;
    let status_code = code_str
        .trim()
        .parse::<u16>()
        .map_err(|_| format!("invalid HTTP status code: {}", code_str.trim()))?;
    Ok((status_code, body.to_string()))
}

/// Runs `brew upgrade --cask <apps...>` without invoking a shell.
pub fn run_homebrew_upgrade(apps: &[TachyonApp]) -> Result<String, String> {
    if apps.is_empty() {
        return Err("no Tachyon Suite apps selected for Homebrew upgrade".into());
    }
    let brew = find_brew_binary()
        .ok_or_else(|| "Homebrew (brew) was not found in /opt/homebrew/bin or /usr/local/bin".to_string())?;

    let mut args = vec!["upgrade", "--cask"];
    for app in apps {
        args.push(app.slug());
    }

    let output = Command::new(brew)
        .args(&args)
        .output()
        .map_err(|e| format!("failed to execute {brew}: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if output.status.success() {
        if !stdout.is_empty() {
            Ok(stdout)
        } else if !stderr.is_empty() {
            Ok(stderr)
        } else {
            Ok("Homebrew casks are already up to date.".to_string())
        }
    } else {
        Err(if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("brew upgrade exited with status {}", output.status)
        })
    }
}

/// Opens a validated Tachyon Suite GitHub Releases page in the user's default browser.
pub fn open_validated_release_page(url: &str) -> Result<(), String> {
    let safe_url = validate_release_page_url(url)?;
    Command::new("/usr/bin/open")
        .arg(&safe_url)
        .status()
        .map_err(|e| format!("failed to open browser: {e}"))
        .and_then(|st| {
            if st.success() {
                Ok(())
            } else {
                Err(format!("/usr/bin/open exited with status {st}"))
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implicit_update_check_is_rejected_without_network() {
        let err = check_for_update_explicit(TachyonApp::Hub, "0.1.0", false).unwrap_err();
        assert!(err.contains("explicit user trigger"));
    }

    #[test]
    fn parse_release_response_detects_newer_and_current_versions() {
        let json = r###"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/v0.2.0",
            "published_at": "2026-12-31T12:00:00Z",
            "body": "## Highlights\n- Added opt-in update check\n- Added services.d/ drop-ins\n"
        }"###;
        let res = parse_release_response(
            TachyonApp::Hub,
            "0.1.0",
            json,
            InstallMethod::HomebrewCask {
                cask_name: "tachyon-hub".into(),
            },
            "brew upgrade --cask tachyon-hub".into(),
        )
        .unwrap();
        assert_eq!(res.status, UpdateStatus::UpdateAvailable);
        assert_eq!(res.latest_version.as_deref(), Some("0.2.0"));
        assert_eq!(res.latest_tag.as_deref(), Some("v0.2.0"));
        assert!(res.notes_summary.unwrap().contains("services.d/"));

        let same = parse_release_response(
            TachyonApp::Hub,
            "0.2.0",
            json,
            InstallMethod::StandaloneBundle,
            "brew install --cask tachyon-hub".into(),
        )
        .unwrap();
        assert_eq!(same.status, UpdateStatus::UpToDate);
    }

    #[test]
    fn parse_release_response_falls_back_on_untrusted_html_url() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://evil.example/phish"
        }"#;
        let res = parse_release_response(
            TachyonApp::Notch,
            "0.1.0",
            json,
            InstallMethod::StandaloneBundle,
            "brew install --cask tachyon-notch".into(),
        )
        .unwrap();
        assert_eq!(res.release_url, GITHUB_RELEASES_WEB_PREFIX);
    }

    #[test]
    fn parse_release_list_picks_only_matching_app_or_suite_releases() {
        let list_json = r#"[
            {"tag_name": "bar-v0.4.0", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/bar-v0.4.0", "draft": false, "prerelease": false},
            {"tag_name": "hub-v0.2.0", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.2.0", "draft": false, "prerelease": false},
            {"tag_name": "hub-v0.9.0-rc.1", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.9.0-rc.1", "draft": false, "prerelease": true},
            {"tag_name": "v0.1.0", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/v0.1.0", "draft": false, "prerelease": false}
        ]"#;

        let hub = parse_release_response(
            TachyonApp::Hub,
            "0.1.0",
            list_json,
            InstallMethod::StandaloneBundle,
            "brew upgrade --cask tachyon-hub".into(),
        )
        .unwrap();
        assert_eq!(hub.status, UpdateStatus::UpdateAvailable);
        assert_eq!(hub.latest_tag.as_deref(), Some("hub-v0.2.0"));
        assert_eq!(hub.latest_version.as_deref(), Some("0.2.0"));

        let notch = parse_release_response(
            TachyonApp::Notch,
            "0.1.0",
            list_json,
            InstallMethod::StandaloneBundle,
            "brew upgrade --cask tachyon-notch".into(),
        )
        .unwrap();
        assert_eq!(notch.status, UpdateStatus::UpToDate);
        assert_eq!(notch.latest_tag.as_deref(), Some("v0.1.0"));
    }
}
