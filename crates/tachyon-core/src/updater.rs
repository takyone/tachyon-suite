//! Opt-in, explicitly user-triggered update checker & Homebrew Cask upgrader
//! shared by all four Tachyon Suite applications (`TachyonHub`, `TachyonNotch`,
//! `TachyonBar`, `TachyonMixer`).
//!
//! Zero background polling, zero startup network calls, and zero linked HTTP
//! frameworks (`CFNetwork` / `NSURLSession` / `libcurl`). Network access happens
//! strictly when the user explicitly clicks "Check for Updates…" or runs
//! `tyhub update`, via a single bounded read-only `/usr/bin/curl` call pinned
//! to `https://api.github.com/repos/takyone/tachyon-suite/releases?per_page=30`.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
pub use tachyon_policy::updates::UpdateChannel;
use tachyon_policy::updates::{
    GITHUB_RELEASES_API_URL, GITHUB_RELEASES_WEB_PREFIX, SimpleSemVer,
    is_release_eligible_for_channel, is_update_available, is_update_check_permitted,
    parse_app_release_tag, parse_semver_tag, validate_release_api_url, validate_release_page_url,
};

use crate::paths::TachyonApp;

mod channel_serde {
    use serde::{Deserialize, Deserializer, Serializer};
    use tachyon_policy::updates::UpdateChannel;

    pub fn serialize<S>(channel: &UpdateChannel, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(channel.as_str())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<UpdateChannel, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        UpdateChannel::parse(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid update channel: {raw}")))
    }
}

/// Returns the canonical Homebrew Cask token for `(app, channel)`:
/// `tachyon-<app>` for `Stable`, `tachyon-<app>@beta` for `Beta`.
pub const fn cask_name_for_channel(app: TachyonApp, channel: UpdateChannel) -> &'static str {
    match (app, channel) {
        (TachyonApp::Hub, UpdateChannel::Stable) => "tachyon-hub",
        (TachyonApp::Hub, UpdateChannel::Beta) => "tachyon-hub@beta",
        (TachyonApp::Notch, UpdateChannel::Stable) => "tachyon-notch",
        (TachyonApp::Notch, UpdateChannel::Beta) => "tachyon-notch@beta",
        (TachyonApp::Bar, UpdateChannel::Stable) => "tachyon-bar",
        (TachyonApp::Bar, UpdateChannel::Beta) => "tachyon-bar@beta",
        (TachyonApp::Mixer, UpdateChannel::Stable) => "tachyon-mixer",
        (TachyonApp::Mixer, UpdateChannel::Beta) => "tachyon-mixer@beta",
    }
}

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
    #[serde(with = "channel_serde")]
    pub channel: UpdateChannel,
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

/// Detects whether `app` was installed via Homebrew Cask (either stable
/// `tachyon-<app>` or beta `tachyon-<app>@beta`), `/Applications`, or a local cargo build.
/// Purely local filesystem inspection (zero network, zero subprocesses).
pub fn detect_install_method(app: TachyonApp) -> InstallMethod {
    for channel in [UpdateChannel::Stable, UpdateChannel::Beta] {
        let cask = cask_name_for_channel(app, channel);
        let caskroom_arm = Path::new("/opt/homebrew/Caskroom").join(cask);
        let caskroom_x64 = Path::new("/usr/local/Caskroom").join(cask);
        if caskroom_arm.is_dir() || caskroom_x64.is_dir() {
            return InstallMethod::HomebrewCask {
                cask_name: cask.to_string(),
            };
        }
    }

    let app_bundle = Path::new("/Applications").join(format!("{}.app", app.display_name()));
    if app_bundle.is_dir() {
        InstallMethod::StandaloneBundle
    } else {
        InstallMethod::SourceBuild
    }
}

/// Builds the recommended human-readable Homebrew upgrade or channel-switch command.
/// Never suggests `--zap` so local user configuration is preserved.
pub fn build_upgrade_command(
    app: TachyonApp,
    channel: UpdateChannel,
    install_method: &InstallMethod,
) -> String {
    let target_cask = cask_name_for_channel(app, channel);
    match install_method {
        InstallMethod::HomebrewCask { cask_name } => {
            if cask_name == target_cask {
                format!("brew upgrade --cask {target_cask}")
            } else {
                format!("brew uninstall --cask {cask_name} && brew install --cask {target_cask}")
            }
        }
        InstallMethod::StandaloneBundle | InstallMethod::SourceBuild => {
            format!("brew install --cask {target_cask}  # or pull & ./scripts/bundle.sh --install")
        }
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
/// explicit user action (`explicit_user_trigger == true`) for the requested `channel`.
pub fn check_for_update_explicit(
    app: TachyonApp,
    current_version: &str,
    channel: UpdateChannel,
    explicit_user_trigger: bool,
) -> Result<UpdateCheckResult, String> {
    if !is_update_check_permitted(explicit_user_trigger) {
        return Err("update check requires an explicit user trigger".into());
    }

    let api_url = validate_release_api_url(GITHUB_RELEASES_API_URL)?;
    let install_method = detect_install_method(app);
    let cask_name = cask_name_for_channel(app, channel).to_string();
    let upgrade_command = build_upgrade_command(app, channel, &install_method);

    let (http_status, body) = fetch_github_latest_release_json(api_url)?;
    if http_status == 404 {
        return Ok(UpdateCheckResult {
            app: app.display_name().to_string(),
            channel,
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

    parse_release_list(
        app,
        current_version,
        channel,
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

/// Parses a GitHub Releases API JSON response (array or single release object),
/// filters releases strictly via [`is_release_eligible_for_channel`] (checking both
/// the GitHub Releases `prerelease` boolean AND parsed tag pre-release suffix),
/// and selects the highest SemVer matching `app` and `channel`.
fn parse_release_list(
    app: TachyonApp,
    current_version: &str,
    channel: UpdateChannel,
    json_body: &str,
    install_method: InstallMethod,
    upgrade_command: String,
) -> Result<UpdateCheckResult, String> {
    let cur_sem = parse_semver_tag(current_version)
        .ok_or_else(|| format!("invalid current version: {current_version}"))?;
    let cask_name = cask_name_for_channel(app, channel).to_string();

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
        if rel.draft {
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
        let is_prerelease = rel.prerelease || ver.is_prerelease();
        if !is_release_eligible_for_channel(is_prerelease, channel) {
            continue;
        }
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
            channel,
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
        channel,
        cask_name,
        current_version: current_version.to_string(),
        latest_version: Some(latest_sem.to_string()),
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

/// Planned non-destructive Homebrew Cask operation for a single Tachyon Suite app.
/// Never passes `--zap` so user configs and Application Support data stay intact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomebrewCaskAction {
    /// Already installed on the target channel; upgrade in place.
    Upgrade { cask: &'static str },
    /// Switching between `tachyon-<app>` and `tachyon-<app>@beta`.
    SwitchChannel {
        from_cask: &'static str,
        to_cask: &'static str,
    },
    /// Both channel casks detected; uninstall the opposite channel (never `--zap`) and upgrade target.
    CleanupAndUpgrade {
        remove_cask: &'static str,
        upgrade_cask: &'static str,
    },
    /// Target cask is not yet installed; install directly.
    Install { cask: &'static str },
}

impl HomebrewCaskAction {
    /// Exact argument lists passed directly to `brew` (zero shell interpolation, never `--zap`).
    pub fn brew_commands(&self) -> Vec<Vec<&'static str>> {
        match *self {
            Self::Upgrade { cask } => vec![vec!["upgrade", "--cask", cask]],
            Self::SwitchChannel { from_cask, to_cask } => vec![
                vec!["uninstall", "--cask", from_cask],
                vec!["install", "--cask", to_cask],
            ],
            Self::CleanupAndUpgrade {
                remove_cask,
                upgrade_cask,
            } => vec![
                vec!["uninstall", "--cask", remove_cask],
                vec!["upgrade", "--cask", upgrade_cask],
            ],
            Self::Install { cask } => vec![vec!["install", "--cask", cask]],
        }
    }
}

/// Parses `brew list --cask` output into normalized cask tokens (stripping optional tap prefixes).
pub fn parse_brew_list_casks(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.rsplit('/').next().unwrap_or(line).trim().to_string())
        .filter(|tok| !tok.is_empty())
        .collect()
}

/// Plans safe Homebrew Cask upgrade / channel-switch steps for `apps` given the
/// currently installed casks returned by `brew list --cask`.
pub fn plan_homebrew_channel_actions(
    apps: &[TachyonApp],
    channel: UpdateChannel,
    installed_casks: &[String],
) -> Vec<HomebrewCaskAction> {
    let installed: BTreeSet<&str> = installed_casks.iter().map(String::as_str).collect();
    let other_channel = match channel {
        UpdateChannel::Stable => UpdateChannel::Beta,
        UpdateChannel::Beta => UpdateChannel::Stable,
    };

    let mut seen_apps = Vec::new();
    let mut actions = Vec::new();
    for &app in apps {
        if seen_apps.contains(&app) {
            continue;
        }
        seen_apps.push(app);

        let target_cask = cask_name_for_channel(app, channel);
        let other_cask = cask_name_for_channel(app, other_channel);
        let has_target = installed.contains(target_cask);
        let has_other = installed.contains(other_cask);

        let action = match (has_target, has_other) {
            (true, false) => HomebrewCaskAction::Upgrade { cask: target_cask },
            (false, true) => HomebrewCaskAction::SwitchChannel {
                from_cask: other_cask,
                to_cask: target_cask,
            },
            (true, true) => HomebrewCaskAction::CleanupAndUpgrade {
                remove_cask: other_cask,
                upgrade_cask: target_cask,
            },
            (false, false) => HomebrewCaskAction::Install { cask: target_cask },
        };
        actions.push(action);
    }
    actions
}

fn list_installed_homebrew_casks(brew: &str) -> Result<Vec<String>, String> {
    let output = Command::new(brew)
        .args(["list", "--cask"])
        .output()
        .map_err(|e| format!("failed to execute {brew} list --cask: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("brew list --cask exited with status {}", output.status)
        } else {
            stderr
        });
    }

    Ok(parse_brew_list_casks(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

fn run_brew_step(brew: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(brew)
        .args(args)
        .output()
        .map_err(|e| format!("failed to execute {brew} {}: {e}", args.join(" ")))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if output.status.success() {
        if !stdout.is_empty() {
            Ok(stdout)
        } else if !stderr.is_empty() {
            Ok(stderr)
        } else {
            Ok(String::new())
        }
    } else {
        Err(if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!(
                "brew {} exited with status {}",
                args.join(" "),
                output.status
            )
        })
    }
}

/// Safely upgrades or switches Homebrew Casks for `apps` onto `channel` without
/// invoking a shell.
///
/// Inspects currently installed casks via `brew list --cask`:
/// - Same channel already installed -> `brew upgrade --cask <target>`
/// - Opposite channel installed -> `brew uninstall --cask <old>` (NEVER `--zap`)
///   followed by `brew install --cask <target>`
/// - Neither installed -> `brew install --cask <target>`
pub fn run_homebrew_channel_upgrade(
    apps: &[TachyonApp],
    channel: UpdateChannel,
) -> Result<String, String> {
    if apps.is_empty() {
        return Err("no Tachyon Suite apps selected for Homebrew upgrade".into());
    }
    let brew = find_brew_binary().ok_or_else(|| {
        "Homebrew (brew) was not found in /opt/homebrew/bin or /usr/local/bin".to_string()
    })?;

    let installed = list_installed_homebrew_casks(brew)?;
    let actions = plan_homebrew_channel_actions(apps, channel, &installed);

    let mut outputs = Vec::new();
    for action in &actions {
        for cmd in action.brew_commands() {
            let step_out = run_brew_step(brew, &cmd)?;
            if !step_out.is_empty() {
                outputs.push(step_out);
            }
        }
    }

    if outputs.is_empty() {
        Ok("Homebrew casks are already up to date.".to_string())
    } else {
        Ok(outputs.join("\n"))
    }
}

/// Runs channel-aware Homebrew Cask upgrade/switch for `apps` on `channel`.
pub fn run_homebrew_upgrade(
    apps: &[TachyonApp],
    channel: UpdateChannel,
) -> Result<String, String> {
    run_homebrew_channel_upgrade(apps, channel)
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
        let err_stable =
            check_for_update_explicit(TachyonApp::Hub, "0.1.0", UpdateChannel::Stable, false)
                .unwrap_err();
        assert!(err_stable.contains("explicit user trigger"));

        let err_beta =
            check_for_update_explicit(TachyonApp::Hub, "0.1.0", UpdateChannel::Beta, false)
                .unwrap_err();
        assert!(err_beta.contains("explicit user trigger"));
    }

    #[test]
    fn cask_name_for_channel_maps_all_apps_for_stable_and_beta() {
        assert_eq!(
            cask_name_for_channel(TachyonApp::Hub, UpdateChannel::Stable),
            "tachyon-hub"
        );
        assert_eq!(
            cask_name_for_channel(TachyonApp::Hub, UpdateChannel::Beta),
            "tachyon-hub@beta"
        );
        assert_eq!(
            cask_name_for_channel(TachyonApp::Notch, UpdateChannel::Stable),
            "tachyon-notch"
        );
        assert_eq!(
            cask_name_for_channel(TachyonApp::Notch, UpdateChannel::Beta),
            "tachyon-notch@beta"
        );
        assert_eq!(
            cask_name_for_channel(TachyonApp::Bar, UpdateChannel::Stable),
            "tachyon-bar"
        );
        assert_eq!(
            cask_name_for_channel(TachyonApp::Bar, UpdateChannel::Beta),
            "tachyon-bar@beta"
        );
        assert_eq!(
            cask_name_for_channel(TachyonApp::Mixer, UpdateChannel::Stable),
            "tachyon-mixer"
        );
        assert_eq!(
            cask_name_for_channel(TachyonApp::Mixer, UpdateChannel::Beta),
            "tachyon-mixer@beta"
        );
    }

    #[test]
    fn parse_release_response_detects_newer_and_current_versions() {
        let json = r###"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/v0.2.0",
            "published_at": "2026-12-31T12:00:00Z",
            "body": "## Highlights\n- Added opt-in update check\n- Added services.d/ drop-ins\n"
        }"###;
        let res = parse_release_list(
            TachyonApp::Hub,
            "0.1.0",
            UpdateChannel::Stable,
            json,
            InstallMethod::HomebrewCask {
                cask_name: "tachyon-hub".into(),
            },
            "brew upgrade --cask tachyon-hub".into(),
        )
        .unwrap();
        assert_eq!(res.status, UpdateStatus::UpdateAvailable);
        assert_eq!(res.channel, UpdateChannel::Stable);
        assert_eq!(res.cask_name, "tachyon-hub");
        assert_eq!(res.latest_version.as_deref(), Some("0.2.0"));
        assert_eq!(res.latest_tag.as_deref(), Some("v0.2.0"));
        assert!(res.notes_summary.unwrap().contains("services.d/"));

        let same = parse_release_list(
            TachyonApp::Hub,
            "0.2.0",
            UpdateChannel::Stable,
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
        let res = parse_release_list(
            TachyonApp::Notch,
            "0.1.0",
            UpdateChannel::Stable,
            json,
            InstallMethod::StandaloneBundle,
            "brew install --cask tachyon-notch".into(),
        )
        .unwrap();
        assert_eq!(res.release_url, GITHUB_RELEASES_WEB_PREFIX);
    }

    #[test]
    fn parse_release_list_stable_strictly_rejects_prereleases_by_flag_and_tag() {
        let list_json = r#"[
            {"tag_name": "bar-v0.4.0", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/bar-v0.4.0", "draft": false, "prerelease": false},
            {"tag_name": "hub-v0.9.0-beta.2", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.9.0-beta.2", "draft": false, "prerelease": false},
            {"tag_name": "hub-v0.8.0", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.8.0", "draft": false, "prerelease": true},
            {"tag_name": "hub-v0.2.0", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.2.0", "draft": false, "prerelease": false},
            {"tag_name": "hub-v0.9.0-rc.1", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.9.0-rc.1", "draft": false, "prerelease": true},
            {"tag_name": "v0.1.0", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/v0.1.0", "draft": false, "prerelease": false}
        ]"#;

        // Even when `hub-v0.9.0-beta.2` forgot GitHub's `prerelease: true`, tag suffix blocks it on Stable.
        // Even when `hub-v0.8.0` had no suffix, GitHub's `prerelease: true` blocks it on Stable.
        let hub = parse_release_list(
            TachyonApp::Hub,
            "0.1.0",
            UpdateChannel::Stable,
            list_json,
            InstallMethod::StandaloneBundle,
            "brew upgrade --cask tachyon-hub".into(),
        )
        .unwrap();
        assert_eq!(hub.status, UpdateStatus::UpdateAvailable);
        assert_eq!(hub.channel, UpdateChannel::Stable);
        assert_eq!(hub.cask_name, "tachyon-hub");
        assert_eq!(hub.latest_tag.as_deref(), Some("hub-v0.2.0"));
        assert_eq!(hub.latest_version.as_deref(), Some("0.2.0"));

        let notch = parse_release_list(
            TachyonApp::Notch,
            "0.1.0",
            UpdateChannel::Stable,
            list_json,
            InstallMethod::StandaloneBundle,
            "brew upgrade --cask tachyon-notch".into(),
        )
        .unwrap();
        assert_eq!(notch.status, UpdateStatus::UpToDate);
        assert_eq!(notch.latest_tag.as_deref(), Some("v0.1.0"));
    }

    #[test]
    fn parse_release_list_beta_picks_highest_prerelease_and_promotes_to_stable() {
        let beta_list = r#"[
            {"tag_name": "bar-v0.5.0-beta.1", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/bar-v0.5.0-beta.1", "draft": false, "prerelease": true},
            {"tag_name": "v0.2.0-alpha.1", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/v0.2.0-alpha.1", "draft": false, "prerelease": true},
            {"tag_name": "hub-v0.2.0-beta.1", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.2.0-beta.1", "draft": false, "prerelease": true},
            {"tag_name": "hub-v0.2.0-beta.2", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.2.0-beta.2", "draft": false, "prerelease": true},
            {"tag_name": "v0.1.0", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/v0.1.0", "draft": false, "prerelease": false},
            {"tag_name": "hub-v0.3.0-beta.1", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.3.0-beta.1", "draft": true, "prerelease": true}
        ]"#;

        let beta_check = parse_release_list(
            TachyonApp::Hub,
            "0.2.0-beta.1",
            UpdateChannel::Beta,
            beta_list,
            InstallMethod::HomebrewCask {
                cask_name: "tachyon-hub@beta".into(),
            },
            "brew upgrade --cask tachyon-hub@beta".into(),
        )
        .unwrap();
        assert_eq!(beta_check.status, UpdateStatus::UpdateAvailable);
        assert_eq!(beta_check.channel, UpdateChannel::Beta);
        assert_eq!(beta_check.cask_name, "tachyon-hub@beta");
        assert_eq!(beta_check.latest_tag.as_deref(), Some("hub-v0.2.0-beta.2"));
        assert_eq!(beta_check.latest_version.as_deref(), Some("0.2.0-beta.2"));

        // When final stable 0.2.0 ships, Beta channel promotes users cleanly from 0.2.0-beta.2 -> 0.2.0.
        let promoted_list = r#"[
            {"tag_name": "hub-v0.2.0-beta.2", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/hub-v0.2.0-beta.2", "draft": false, "prerelease": true},
            {"tag_name": "tachyon-hub-v0.2.0-rc.1", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/tachyon-hub-v0.2.0-rc.1", "draft": false, "prerelease": true},
            {"tag_name": "v0.2.0", "html_url": "https://github.com/takyone/tachyon-suite/releases/tag/v0.2.0", "draft": false, "prerelease": false}
        ]"#;

        let promoted = parse_release_list(
            TachyonApp::Hub,
            "0.2.0-beta.2",
            UpdateChannel::Beta,
            promoted_list,
            InstallMethod::HomebrewCask {
                cask_name: "tachyon-hub@beta".into(),
            },
            "brew upgrade --cask tachyon-hub@beta".into(),
        )
        .unwrap();
        assert_eq!(promoted.status, UpdateStatus::UpdateAvailable);
        assert_eq!(promoted.latest_tag.as_deref(), Some("v0.2.0"));
        assert_eq!(promoted.latest_version.as_deref(), Some("0.2.0"));
    }

    #[test]
    fn plan_homebrew_channel_actions_handles_upgrade_switch_install_and_never_zaps() {
        let installed = parse_brew_list_casks(
            "takyone/tap/tachyon-hub\ntachyon-bar@beta\nother-cask\n",
        );
        assert_eq!(installed, vec!["tachyon-hub", "tachyon-bar@beta", "other-cask"]);

        // Switching Hub stable -> beta, keeping Bar on beta, installing Notch@beta fresh.
        let actions = plan_homebrew_channel_actions(
            &[
                TachyonApp::Hub,
                TachyonApp::Bar,
                TachyonApp::Notch,
                TachyonApp::Hub, // duplicate ignored
            ],
            UpdateChannel::Beta,
            &installed,
        );
        assert_eq!(
            actions,
            vec![
                HomebrewCaskAction::SwitchChannel {
                    from_cask: "tachyon-hub",
                    to_cask: "tachyon-hub@beta",
                },
                HomebrewCaskAction::Upgrade {
                    cask: "tachyon-bar@beta",
                },
                HomebrewCaskAction::Install {
                    cask: "tachyon-notch@beta",
                },
            ]
        );
        assert_eq!(
            actions[0].brew_commands(),
            vec![
                vec!["uninstall", "--cask", "tachyon-hub"],
                vec!["install", "--cask", "tachyon-hub@beta"],
            ]
        );
        assert_eq!(
            actions[1].brew_commands(),
            vec![vec!["upgrade", "--cask", "tachyon-bar@beta"]]
        );
        assert_eq!(
            actions[2].brew_commands(),
            vec![vec!["install", "--cask", "tachyon-notch@beta"]]
        );

        // Switching Bar beta -> stable and cleaning up dual-installed Mixer.
        let dual = vec![
            "tachyon-bar@beta".to_string(),
            "tachyon-mixer".to_string(),
            "tachyon-mixer@beta".to_string(),
        ];
        let back_to_stable = plan_homebrew_channel_actions(
            &[TachyonApp::Bar, TachyonApp::Mixer],
            UpdateChannel::Stable,
            &dual,
        );
        assert_eq!(
            back_to_stable,
            vec![
                HomebrewCaskAction::SwitchChannel {
                    from_cask: "tachyon-bar@beta",
                    to_cask: "tachyon-bar",
                },
                HomebrewCaskAction::CleanupAndUpgrade {
                    remove_cask: "tachyon-mixer@beta",
                    upgrade_cask: "tachyon-mixer",
                },
            ]
        );

        // Safety invariant: NEVER emit `--zap` in any planned command.
        for action in actions.iter().chain(back_to_stable.iter()) {
            for cmd in action.brew_commands() {
                assert!(
                    !cmd.contains(&"--zap"),
                    "Homebrew command must NEVER pass --zap: {cmd:?}"
                );
            }
        }
    }

    #[test]
    fn build_upgrade_command_reflects_channel_switch_and_never_zaps() {
        let stable_brew = InstallMethod::HomebrewCask {
            cask_name: "tachyon-hub".into(),
        };
        assert_eq!(
            build_upgrade_command(TachyonApp::Hub, UpdateChannel::Stable, &stable_brew),
            "brew upgrade --cask tachyon-hub"
        );
        assert_eq!(
            build_upgrade_command(TachyonApp::Hub, UpdateChannel::Beta, &stable_brew),
            "brew uninstall --cask tachyon-hub && brew install --cask tachyon-hub@beta"
        );

        let beta_brew = InstallMethod::HomebrewCask {
            cask_name: "tachyon-hub@beta".into(),
        };
        assert_eq!(
            build_upgrade_command(TachyonApp::Hub, UpdateChannel::Beta, &beta_brew),
            "brew upgrade --cask tachyon-hub@beta"
        );
        assert_eq!(
            build_upgrade_command(TachyonApp::Hub, UpdateChannel::Stable, &beta_brew),
            "brew uninstall --cask tachyon-hub@beta && brew install --cask tachyon-hub"
        );
    }

    #[test]
    fn update_check_result_json_roundtrips_channel() {
        let res = UpdateCheckResult {
            app: "TachyonHub".into(),
            channel: UpdateChannel::Beta,
            cask_name: "tachyon-hub@beta".into(),
            current_version: "0.1.0".into(),
            latest_version: Some("0.2.0-beta.1".into()),
            latest_tag: Some("v0.2.0-beta.1".into()),
            status: UpdateStatus::UpdateAvailable,
            release_url: GITHUB_RELEASES_WEB_PREFIX.into(),
            published_at: None,
            notes_summary: None,
            install_method: InstallMethod::StandaloneBundle,
            upgrade_command: "brew install --cask tachyon-hub@beta".into(),
        };
        let encoded = serde_json::to_value(&res).unwrap();
        assert_eq!(encoded["channel"], "beta");
        assert_eq!(encoded["cask_name"], "tachyon-hub@beta");
        let decoded: UpdateCheckResult = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, res);
    }
}
