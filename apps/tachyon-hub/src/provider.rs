use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use objc2_app_kit::{
    NSApplicationActivationOptions, NSPasteboard, NSPasteboardTypeString, NSRunningApplication,
    NSWorkspace,
};
use objc2_foundation::NSString;
use serde::{Deserialize, Serialize};

use crate::browser::{
    activate_browser_tab_by_index, browser_kind_from_str, BrowserKind, BrowserTab,
};
use crate::config::{config_dir, now_unix, FrecencyStore};
use crate::fuzzy::fuzzy_score;
use crate::search_engine::{
    HybridSearchIndex, ScoringPreset, SearchDoc, SearchGroup, SearchQueryOptions,
};
use crate::window_mgr::{activate_app_window, AppWindowEntry};

pub const PROVIDER_PROTOCOL_V1: &str = "tachyonhub.provider/v1";
const LEGACY_FEATHERHUB_PROVIDER_PROTOCOL_V1: &str = "featherhub.provider/v1";
const LEGACY_FEATHERCAST_PROVIDER_PROTOCOL_V1: &str = "feathercast.provider/v1";

/// Maximum accepted JSON snapshot size per provider file (8 MiB, holds thousands of threads).
pub const MAX_PROVIDER_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Hard per-provider item cap for in-memory filtering (initial display stays compact via `per_provider_cap`).
pub const MAX_ITEMS_PER_PROVIDER: usize = 5_000;
/// Maximum number of external provider JSON files scanned from `providers_dir()`.
pub const MAX_PROVIDER_FILES: usize = 64;

pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_SUBTITLE_CHARS: usize = 300;
pub const MAX_KEYWORDS_COUNT: usize = 20;
pub const MAX_KEYWORD_CHARS: usize = 64;
pub const MAX_ID_CHARS: usize = 160;
pub const MAX_BADGE_CHARS: usize = 48;
pub const MAX_LABEL_CHARS: usize = 48;
pub const MAX_COPY_TEXT_CHARS: usize = 4096;
pub const MAX_PROVIDER_ID_CHARS: usize = 64;
pub const MAX_PROVIDER_NAME_CHARS: usize = 80;
pub const MAX_PROVIDER_PREFIX_CHARS: usize = 16;

pub const DEFAULT_TTL_SECS: u64 = 300;
pub const DEFAULT_PER_PROVIDER_CAP: usize = 6;

pub use crate::policy::validate_safe_url;

static PROVIDERS_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

fn default_ttl_secs() -> u64 {
    DEFAULT_TTL_SECS
}

/// Directory containing push-based external provider JSON snapshots:
/// `~/.config/tachyon-hub/providers`.
pub fn providers_dir() -> PathBuf {
    config_dir().join("providers")
}

// === Core Activity Data Model ===

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityStatus {
    /// Waiting on the user (pending approval/ask, unread urgent mention, build failure).
    Attention,
    /// Currently running, focused, playing, or in progress.
    Active,
    /// Open or recently active working context.
    #[default]
    Idle,
    /// Recently completed work item.
    Done,
    /// Low-priority archived item.
    Archived,
}

impl ActivityStatus {
    /// Higher value = higher urgency (`Attention` > `Active` > `Idle` > `Done` > `Archived`).
    pub fn priority_rank(self) -> i32 {
        match self {
            ActivityStatus::Attention => 4,
            ActivityStatus::Active => 3,
            ActivityStatus::Idle => 2,
            ActivityStatus::Done => 1,
            ActivityStatus::Archived => 0,
        }
    }

    /// Additive ranking boost applied during Activity search/home ranking.
    pub fn score_boost(self) -> i32 {
        match self {
            ActivityStatus::Attention => 240,
            ActivityStatus::Active => 130,
            ActivityStatus::Idle => 20,
            ActivityStatus::Done => -40,
            ActivityStatus::Archived => -120,
        }
    }

    pub fn default_label(self) -> &'static str {
        match self {
            ActivityStatus::Attention => "Attention",
            ActivityStatus::Active => "Active",
            ActivityStatus::Idle => "Idle",
            ActivityStatus::Done => "Done",
            ActivityStatus::Archived => "Archived",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ActivityStatus::Attention => "attention",
            ActivityStatus::Active => "active",
            ActivityStatus::Idle => "idle",
            ActivityStatus::Done => "done",
            ActivityStatus::Archived => "archived",
        }
    }

    pub fn from_filter_token(tok: &str) -> Option<Self> {
        let trimmed = tok.trim();
        let norm = trimmed.strip_prefix('@').unwrap_or(trimmed).to_ascii_lowercase();
        if norm.is_empty() {
            return None;
        }
        match norm.as_str() {
            "attention" | "waiting" | "needs_input" | "needs-input" | "urgent" => {
                Some(ActivityStatus::Attention)
            }
            "active" | "running" | "live" | "focused" | "playing" => Some(ActivityStatus::Active),
            "idle" | "open" | "recent" => Some(ActivityStatus::Idle),
            "done" | "finished" | "completed" => Some(ActivityStatus::Done),
            "archived" | "archive" => Some(ActivityStatus::Archived),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityState {
    #[serde(default)]
    pub status: ActivityStatus,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub updated_at: Option<u64>,
}

impl ActivityState {
    pub fn display_label(&self) -> &str {
        self.label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.status.default_label())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActivityAction {
    Url {
        url: String,
    },
    ActivateApp {
        bundle_id: String,
    },
    FocusBrowserTab {
        browser: String,
        window_index: usize,
        tab_index: usize,
    },
    FocusAppWindow {
        pid: i32,
        window_index: usize,
        app_name: String,
        bundle_id: String,
    },
    Copy {
        text: String,
    },
    Exec {
        cmd: Vec<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityIcon {
    #[serde(default)]
    pub bundle_id: Option<String>,
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(default)]
    pub app_path: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentVisibility {
    #[default]
    Default,
    Hidden,
    Redacted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityItem {
    pub id: String,
    pub provider_id: String,
    pub provider_prefix: String,
    pub title: String,
    pub subtitle: String,
    pub keywords: Vec<String>,
    pub badge: String,
    pub icon: ActivityIcon,
    pub state: ActivityState,
    pub action: ActivityAction,
    pub copy_text: Option<String>,
    pub updated_at: u64,
    #[serde(default)]
    pub agent_visibility: AgentVisibility,
}

impl ActivityItem {
    /// Extract a primary URL for display/IPC inspection when available.
    pub fn primary_url(&self) -> Option<&str> {
        match &self.action {
            ActivityAction::Url { url } => Some(url.as_str()),
            ActivityAction::FocusBrowserTab { .. }
                if self.subtitle.starts_with("http://") || self.subtitle.starts_with("https://") =>
            {
                Some(self.subtitle.as_str())
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub bundle_id: Option<String>,
    #[serde(default)]
    pub pid: Option<i32>,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default = "default_ttl_secs")]
    pub ttl_secs: u64,
    /// Optional hard expiry in seconds (0 = never drop idle items; TTL only downgrades stale active status).
    #[serde(default)]
    pub expire_after_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawProviderItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub icon: Option<ActivityIcon>,
    #[serde(default)]
    pub state: Option<ActivityState>,
    pub action: ActivityAction,
    #[serde(default)]
    pub copy_text: Option<String>,
    #[serde(default)]
    pub updated_at: Option<u64>,
    #[serde(default)]
    pub agent_visibility: AgentVisibility,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderSnapshot {
    pub protocol: String,
    pub provider: ProviderMeta,
    #[serde(default)]
    pub items: Vec<RawProviderItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSummary {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub item_count: usize,
    pub attention_count: usize,
    pub active_count: usize,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedActivity {
    pub item: ActivityItem,
    pub score: i32,
}

#[derive(Debug, Clone, Default)]
pub struct LoadedProviders {
    pub items: Vec<ActivityItem>,
    pub summaries: Vec<ProviderSummary>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivityQueryFilter {
    pub status_filter: Option<ActivityStatus>,
    pub provider_prefix: Option<String>,
    pub app_filter: Option<String>,
    pub text_query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppFilterSuggestion {
    pub slug: String,
    pub display_name: String,
    pub item_count: usize,
    pub active_count: usize,
    pub attention_count: usize,
    pub bundle_id: Option<String>,
    pub app_path: Option<String>,
    pub symbol: Option<String>,
}

// === Security & Validation Helpers ===

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        trimmed.chars().take(max_chars).collect()
    }
}

fn truncate_preserving_newlines(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    if cleaned.chars().count() <= max_chars {
        cleaned
    } else {
        cleaned.chars().take(max_chars).collect()
    }
}

fn is_valid_provider_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_PROVIDER_ID_CHARS
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !id.starts_with('.')
        && !id.contains("..")
}

fn sanitize_prefix(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(MAX_PROVIDER_PREFIX_CHARS)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn is_valid_bundle_id(bundle_id: &str) -> bool {
    let s = bundle_id.trim();
    !s.is_empty()
        && s.len() <= 200
        && !s.starts_with('-')
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn is_valid_exec_program(program: &str) -> bool {
    !program.is_empty()
        && program == program.trim()
        && program.len() <= 512
        && !program.chars().any(|c| c.is_control())
}

fn normalize_unix_ts(ts: u64) -> u64 {
    // Gracefully convert accidental Unix milliseconds to seconds
    if ts >= 1_000_000_000_000 {
        ts / 1000
    } else {
        ts
    }
}

/// Check whether a process ID is alive on macOS via `kill(pid, 0)`.
/// Returns `false` for `pid <= 1` or when `ESRCH` indicates the process has exited.
pub fn is_pid_alive(pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

/// Inspect a candidate provider JSON file via `symlink_metadata` before opening.
/// Rejects symlinks, non-regular files, oversized files, foreign owners, and world-writable files.
pub fn validate_provider_file_metadata(path: &Path) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Failed to stat provider file: {e}"))?;
    validate_unix_metadata(&meta)?;
    Ok(meta)
}

fn validate_unix_metadata(meta: &fs::Metadata) -> Result<(), String> {
    if meta.file_type().is_symlink() {
        return Err("Symlink provider files are rejected".to_string());
    }
    if !meta.file_type().is_file() {
        return Err("Non-regular provider files are rejected".to_string());
    }
    if meta.len() > MAX_PROVIDER_FILE_BYTES {
        return Err(format!(
            "Provider file exceeds max size ({} > {} bytes)",
            meta.len(),
            MAX_PROVIDER_FILE_BYTES
        ));
    }
    let my_uid = unsafe { libc::geteuid() };
    if meta.uid() != my_uid {
        return Err(format!(
            "Provider file owner uid {} does not match current user uid {}",
            meta.uid(),
            my_uid
        ));
    }
    if (meta.mode() & 0o002) != 0 {
        return Err("World-writable provider files are rejected".to_string());
    }
    Ok(())
}

fn read_provider_file_secure(path: &Path) -> Result<(Vec<u8>, u64), String> {
    // 1. Pre-open symlink_metadata inspection
    let _ = validate_provider_file_metadata(path)?;

    // 2. Open with O_NOFOLLOW to close symlink TOCTOU window
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| format!("Failed to open provider file: {e}"))?;

    // 3. Re-validate fd metadata after open
    let fd_meta = file
        .metadata()
        .map_err(|e| format!("Failed to inspect open provider file: {e}"))?;
    validate_unix_metadata(&fd_meta)?;

    let mtime_secs = fd_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // 4. Bounded read
    let mut buf = Vec::with_capacity((fd_meta.len() as usize).min(64 * 1024));
    file.take(MAX_PROVIDER_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed to read provider file: {e}"))?;
    if (buf.len() as u64) > MAX_PROVIDER_FILE_BYTES {
        return Err("Provider file grew beyond max size limit during read".to_string());
    }
    Ok((buf, mtime_secs))
}

// === Snapshot Parsing & External Provider Loader ===

#[cfg(test)]
pub fn parse_provider_snapshot(
    bytes: &[u8],
    now: u64,
) -> Result<(ProviderSummary, Vec<ActivityItem>), String> {
    parse_provider_snapshot_with_fallback_ts(bytes, now, now)
}

pub fn parse_provider_snapshot_with_fallback_ts(
    bytes: &[u8],
    now: u64,
    fallback_ts: u64,
) -> Result<(ProviderSummary, Vec<ActivityItem>), String> {
    if (bytes.len() as u64) > MAX_PROVIDER_FILE_BYTES {
        return Err(format!(
            "Snapshot exceeds max size ({} bytes)",
            MAX_PROVIDER_FILE_BYTES
        ));
    }

    let snapshot: ProviderSnapshot =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid provider JSON: {e}"))?;

    if snapshot.protocol != PROVIDER_PROTOCOL_V1
        && snapshot.protocol != LEGACY_FEATHERHUB_PROVIDER_PROTOCOL_V1
        && snapshot.protocol != LEGACY_FEATHERCAST_PROVIDER_PROTOCOL_V1
    {
        return Err(format!(
            "Unsupported provider protocol '{}' (expected '{}')",
            snapshot.protocol, PROVIDER_PROTOCOL_V1
        ));
    }

    let meta = snapshot.provider;
    let provider_id = sanitize_single_line(&meta.id, MAX_PROVIDER_ID_CHARS);
    if !is_valid_provider_id(&provider_id) {
        return Err(format!("Invalid provider id '{}'", meta.id));
    }

    let provider_name_raw = sanitize_single_line(&meta.name, MAX_PROVIDER_NAME_CHARS);
    let provider_name = if provider_name_raw.is_empty() {
        provider_id.clone()
    } else {
        provider_name_raw
    };
    let provider_prefix = sanitize_prefix(&meta.prefix);
    let provider_bundle_id = meta
        .bundle_id
        .as_deref()
        .map(str::trim)
        .filter(|b| is_valid_bundle_id(b))
        .map(str::to_string);

    let provider_updated_at = if meta.updated_at > 0 {
        normalize_unix_ts(meta.updated_at)
    } else {
        normalize_unix_ts(fallback_ts)
    };

    let ttl = meta.ttl_secs;
    let expire_after = meta.expire_after_secs;
    let pid_dead = meta.pid.is_some_and(|pid| pid > 1 && !is_pid_alive(pid));
    let provider_age = now.saturating_sub(provider_updated_at);
    let ttl_stale = ttl > 0 && provider_age > ttl;
    // Only drop items if the provider explicitly sets `expire_after_secs > 0`.
    // Otherwise `ttl_secs` safely downgrades stale `Attention`/`Active` states to `Idle`
    // while keeping idle threads/history searchable!
    let hard_expired = expire_after > 0 && provider_age > expire_after;
    let provider_stale = pid_dead || ttl_stale;

    let id_prefix = format!("{provider_id}:");
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut items: Vec<ActivityItem> = Vec::new();

    for raw in snapshot.items {
        let raw_id = sanitize_single_line(&raw.id, MAX_ID_CHARS);
        let title = sanitize_single_line(&raw.title, MAX_TITLE_CHARS);
        if raw_id.is_empty() || title.is_empty() {
            continue;
        }

        // Action safety validation on ingestion
        let sanitized_action = match sanitize_raw_action(raw.action) {
            Some(act) => act,
            None => continue,
        };

        let item_updated_at = raw
            .updated_at
            .filter(|&t| t > 0)
            .map(normalize_unix_ts)
            .unwrap_or(provider_updated_at);

        if hard_expired {
            continue;
        }

        let full_id = if raw_id.starts_with(&id_prefix) {
            raw_id
        } else {
            sanitize_single_line(&format!("{id_prefix}{raw_id}"), MAX_ID_CHARS)
        };
        if !seen_ids.insert(full_id.clone()) {
            continue;
        }

        let subtitle = sanitize_single_line(&raw.subtitle, MAX_SUBTITLE_CHARS);
        let keywords: Vec<String> = raw
            .keywords
            .into_iter()
            .map(|k| sanitize_single_line(&k, MAX_KEYWORD_CHARS))
            .filter(|k| !k.is_empty())
            .take(MAX_KEYWORDS_COUNT)
            .collect();

        let badge = raw
            .badge
            .as_deref()
            .map(|b| sanitize_single_line(b, MAX_BADGE_CHARS))
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| sanitize_single_line(&provider_name, MAX_BADGE_CHARS));

        let mut icon = raw.icon.unwrap_or_default();
        icon.bundle_id = icon
            .bundle_id
            .as_deref()
            .map(str::trim)
            .filter(|b| is_valid_bundle_id(b))
            .map(str::to_string)
            .or_else(|| provider_bundle_id.clone());
        icon.symbol = icon
            .symbol
            .as_deref()
            .map(|s| sanitize_single_line(s, 64))
            .filter(|s| !s.is_empty());
        icon.app_path = icon
            .app_path
            .as_deref()
            .map(|s| sanitize_single_line(s, 256))
            .filter(|s| !s.is_empty() && !s.contains(".."));

        let mut state = raw.state.unwrap_or_default();
        state.label = state
            .label
            .as_deref()
            .map(|l| sanitize_single_line(l, MAX_LABEL_CHARS))
            .filter(|l| !l.is_empty());
        state.updated_at = state
            .updated_at
            .filter(|&t| t > 0)
            .map(normalize_unix_ts)
            .or(Some(item_updated_at));

        if provider_stale {
            if matches!(
                state.status,
                ActivityStatus::Attention | ActivityStatus::Active
            ) {
                state.status = ActivityStatus::Idle;
                state.active = false;
                state.label = Some("Stale".to_string());
            } else {
                state.active = false;
            }
        } else {
            state.active = match state.status {
                ActivityStatus::Attention | ActivityStatus::Active => true,
                ActivityStatus::Idle => state.active,
                ActivityStatus::Done | ActivityStatus::Archived => false,
            };
        }

        let copy_text = raw
            .copy_text
            .as_deref()
            .map(|c| truncate_preserving_newlines(c, MAX_COPY_TEXT_CHARS))
            .filter(|c| !c.is_empty());

        items.push(ActivityItem {
            id: full_id,
            provider_id: provider_id.clone(),
            provider_prefix: provider_prefix.clone(),
            title,
            subtitle,
            keywords,
            badge,
            icon,
            state,
            action: sanitized_action,
            copy_text,
            updated_at: item_updated_at,
            agent_visibility: raw.agent_visibility,
        });
    }

    // Prioritize urgent/recent items before applying the hard Working Set cap (50)
    items.sort_by(|a, b| {
        b.state
            .status
            .priority_rank()
            .cmp(&a.state.status.priority_rank())
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    items.truncate(MAX_ITEMS_PER_PROVIDER);

    let summary = summarize_provider_items(
        &provider_id,
        &provider_name,
        &provider_prefix,
        &items,
        provider_stale,
    );

    Ok((summary, items))
}

fn sanitize_raw_action(action: ActivityAction) -> Option<ActivityAction> {
    match action {
        ActivityAction::Url { url } => {
            validate_safe_url(&url).ok()?;
            Some(ActivityAction::Url { url })
        }
        ActivityAction::ActivateApp { bundle_id } => {
            let clean = bundle_id.trim().to_string();
            if !is_valid_bundle_id(&clean) {
                return None;
            }
            Some(ActivityAction::ActivateApp { bundle_id: clean })
        }
        ActivityAction::FocusBrowserTab {
            browser,
            window_index,
            tab_index,
        } => {
            let b = sanitize_single_line(&browser, 32).to_ascii_lowercase();
            browser_kind_from_str(&b)?;
            Some(ActivityAction::FocusBrowserTab {
                browser: b,
                window_index,
                tab_index,
            })
        }
        ActivityAction::FocusAppWindow {
            pid,
            window_index,
            app_name,
            bundle_id,
        } => {
            if pid <= 0 && !is_valid_bundle_id(&bundle_id) {
                return None;
            }
            Some(ActivityAction::FocusAppWindow {
                pid,
                window_index,
                app_name: sanitize_single_line(&app_name, 80),
                bundle_id: bundle_id.trim().to_string(),
            })
        }
        ActivityAction::Copy { text } => {
            let clean = truncate_preserving_newlines(&text, MAX_COPY_TEXT_CHARS);
            if clean.is_empty() {
                return None;
            }
            Some(ActivityAction::Copy { text: clean })
        }
        ActivityAction::Exec { cmd } => {
            if cmd.is_empty() || !is_valid_exec_program(&cmd[0]) {
                return None;
            }
            if cmd.len() > 32
                || cmd
                    .iter()
                    .any(|arg| arg.len() > 1024 || arg.chars().any(|c| c == '\0'))
            {
                return None;
            }
            Some(ActivityAction::Exec { cmd })
        }
    }
}

pub fn summarize_provider_items(
    id: &str,
    name: &str,
    prefix: &str,
    items: &[ActivityItem],
    stale: bool,
) -> ProviderSummary {
    let mut attention_count = 0usize;
    let mut active_count = 0usize;
    for item in items {
        match item.state.status {
            ActivityStatus::Attention => attention_count += 1,
            ActivityStatus::Active => active_count += 1,
            _ => {}
        }
    }
    ProviderSummary {
        id: id.to_string(),
        name: name.to_string(),
        prefix: prefix.to_string(),
        item_count: items.len(),
        attention_count,
        active_count,
        stale,
    }
}

/// Load all valid external provider snapshots from `~/.config/tachyon-hub/providers/*.json`.
pub fn load_external_providers() -> LoadedProviders {
    load_providers_from_dir(&providers_dir(), now_unix())
}

/// Load all valid external provider snapshots from `dir` using `now` (Unix seconds) for staleness.
pub fn load_providers_from_dir(dir: &Path, now: u64) -> LoadedProviders {
    let mut out = LoadedProviders::default();
    let Ok(dir_meta) = fs::symlink_metadata(dir) else {
        return out;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
        return out;
    }
    let my_uid = unsafe { libc::geteuid() };
    if dir_meta.uid() != my_uid || (dir_meta.mode() & 0o002) != 0 {
        return out;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };

    let mut json_paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let fname_ok = p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.'));
            let ext_ok = p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("json"));
            fname_ok && ext_ok
        })
        .collect();

    json_paths.sort();
    json_paths.truncate(MAX_PROVIDER_FILES);

    let mut seen_providers: HashSet<String> = HashSet::new();
    for path in json_paths {
        let Ok((bytes, mtime_secs)) = read_provider_file_secure(&path) else {
            continue;
        };
        let fallback_ts = if mtime_secs > 0 { mtime_secs } else { now };
        let Ok((summary, items)) = parse_provider_snapshot_with_fallback_ts(&bytes, now, fallback_ts)
        else {
            continue;
        };
        if !seen_providers.insert(summary.id.clone()) {
            continue;
        }
        out.summaries.push(summary);
        out.items.extend(items);
    }

    out
}

// === Action Execution ===

/// Execute an `ActivityAction` safely with URL allow/block validation and opt-in `Exec` gating.
pub fn execute_activity_action(
    action: &ActivityAction,
    provider_id: &str,
    allowed_exec_providers: &[String],
) -> Result<String, String> {
    match action {
        ActivityAction::Url { url } => {
            validate_safe_url(url)?;
            Command::new("/usr/bin/open")
                .arg(url)
                .spawn()
                .map_err(|e| format!("Failed to open URL: {e}"))?;
            Ok(format!("Opened {url}"))
        }
        ActivityAction::ActivateApp { bundle_id } => activate_app_by_bundle_id(bundle_id),
        ActivityAction::FocusBrowserTab {
            browser,
            window_index,
            tab_index,
        } => {
            let kind = browser_kind_from_str(browser)
                .ok_or_else(|| format!("Unsupported browser '{browser}'"))?;
            activate_browser_tab_by_index(kind, *window_index, *tab_index);
            Ok(format!("Focused {} tab", kind.app_name()))
        }
        ActivityAction::FocusAppWindow {
            pid,
            window_index,
            app_name,
            bundle_id,
        } => {
            if *pid > 0 && NSRunningApplication::runningApplicationWithProcessIdentifier(*pid).is_some()
            {
                activate_app_window(*pid, "", *window_index);
                let label = if app_name.is_empty() {
                    format!("PID {pid}")
                } else {
                    app_name.clone()
                };
                Ok(format!("Focused {label}"))
            } else if is_valid_bundle_id(bundle_id) {
                activate_app_by_bundle_id(bundle_id)
            } else {
                Err(format!("Target window process {pid} is no longer running"))
            }
        }
        ActivityAction::Copy { text } => {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let ok = pb.setString_forType(&NSString::from_str(text), unsafe {
                NSPasteboardTypeString
            });
            if ok {
                Ok("Copied".to_string())
            } else {
                Err("Failed to write text to pasteboard".to_string())
            }
        }
        ActivityAction::Exec { cmd } => {
            if !crate::policy::authorize_exec_provider(provider_id, allowed_exec_providers) {
                return Err(format!(
                    "Exec action blocked for provider '{provider_id}'. Opt in by adding \"{provider_id}\" to \"allowed_exec_providers\" in ~/.config/tachyon-hub/config.json"
                ));
            }
            if cmd.is_empty() || !is_valid_exec_program(&cmd[0]) {
                return Err("Exec action requires a non-empty executable name".to_string());
            }
            Command::new(&cmd[0])
                .args(&cmd[1..])
                .spawn()
                .map_err(|e| format!("Failed to execute '{}': {e}", cmd[0]))?;
            Ok(format!("Executed {}", cmd[0]))
        }
    }
}

fn activate_app_by_bundle_id(bundle_id: &str) -> Result<String, String> {
    let bid = bundle_id.trim();
    if !is_valid_bundle_id(bid) {
        return Err(format!("Invalid bundle_id '{bundle_id}'"));
    }

    let running = NSWorkspace::sharedWorkspace().runningApplications();
    for app in running.iter() {
        if app
            .bundleIdentifier()
            .is_some_and(|b| b.to_string() == bid)
        {
            let _ = app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
            return Ok(format!("Activated {bid}"));
        }
    }

    Command::new("/usr/bin/open")
        .args(["-b", bid])
        .spawn()
        .map_err(|e| format!("Failed to activate bundle '{bid}': {e}"))?;
    Ok(format!("Activated {bid}"))
}

// === Query Parsing & Working Set Diversity Ranking ===

const BUILTIN_PREFIXES: &[&str] = &["amx", "agy", "tab", "tabs", "win", "window", "windows"];

fn canonicalize_prefix(p: &str) -> String {
    match p {
        "tabs" => "tab".to_string(),
        "window" | "windows" => "win".to_string(),
        other => other.to_string(),
    }
}

fn slugify_app_name(raw: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        let lc = ch.to_ascii_lowercase();
        if lc.is_ascii_alphanumeric() {
            slug.push(lc);
            last_dash = false;
        } else if matches!(lc, ' ' | '-' | '_' | '.') && !slug.is_empty() && !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    slug.trim_end_matches('-').to_string()
}

/// Derive a normalized `(slug, display_name)` app identifier for an `ActivityItem`
/// so `app:gemini`, `app:antigravity`, `app:safari`, `app:agentmixer`, etc. work consistently.
pub fn activity_app_slug(item: &ActivityItem) -> (String, String) {
    match &item.action {
        ActivityAction::FocusBrowserTab { browser, .. } => {
            let b = browser.to_ascii_lowercase();
            let display = match b.as_str() {
                "safari" => "Safari",
                "chrome" | "google chrome" => "Chrome",
                "brave" | "brave browser" => "Brave",
                "arc" => "Arc",
                _ => item.badge.as_str(),
            };
            let slug = match b.as_str() {
                "safari" => "safari".to_string(),
                "chrome" | "google chrome" => "chrome".to_string(),
                "brave" | "brave browser" => "brave".to_string(),
                "arc" => "arc".to_string(),
                _ => slugify_app_name(display),
            };
            (slug, display.to_string())
        }
        ActivityAction::FocusAppWindow { app_name, .. } => {
            let clean = app_name.trim();
            let display = if clean.is_empty() {
                item.badge.as_str()
            } else {
                clean
            };
            let slug = slugify_app_name(display);
            (
                if slug.is_empty() {
                    item.provider_id.clone()
                } else {
                    slug
                },
                display.to_string(),
            )
        }
        _ => {
            let display = if item.badge.trim().is_empty() {
                item.provider_id.as_str()
            } else {
                item.badge.as_str()
            };
            let slug = slugify_app_name(&item.provider_id);
            (
                if slug.is_empty() {
                    slugify_app_name(display)
                } else {
                    slug
                },
                display.to_string(),
            )
        }
    }
}

/// If `raw` is actively typing an `app:` filter token at the end (no trailing space yet),
/// returns `(leading_prefix, partial_app_query)` for autocomplete suggestions.
/// Examples:
/// - `"app:"` -> `Some(("", ""))`
/// - `"app:gem"` -> `Some(("", "gem"))`
/// - `"@active app:anti"` -> `Some(("@active ", "anti"))`
/// - `"app:gemini foo"` -> `None` (already completed with trailing space)
pub fn extract_incomplete_app_token(raw: &str) -> Option<(String, String)> {
    if raw.is_empty() || raw.ends_with(char::is_whitespace) {
        return None;
    }
    let last_ws = raw.rfind(char::is_whitespace);
    let (prefix, last_tok) = match last_ws {
        Some(idx) => (&raw[..=idx], &raw[idx + 1..]),
        None => ("", raw),
    };
    let rest = last_tok
        .strip_prefix("app:")
        .or_else(|| last_tok.strip_prefix("APP:"))
        .or_else(|| last_tok.strip_prefix("App:"))?;
    Some((prefix.to_string(), rest.to_ascii_lowercase()))
}

/// Collect ranked `app:<slug>` autocomplete suggestions from live Activity items.
pub fn suggest_activity_apps(items: &[ActivityItem], partial: &str) -> Vec<AppFilterSuggestion> {
    let q = partial.trim().to_ascii_lowercase();
    let mut by_slug: HashMap<String, AppFilterSuggestion> = HashMap::new();

    for item in items {
        let (slug, display_name) = activity_app_slug(item);
        if slug.is_empty() {
            continue;
        }
        let entry = by_slug
            .entry(slug.clone())
            .or_insert_with(|| AppFilterSuggestion {
                slug,
                display_name,
                item_count: 0,
                active_count: 0,
                attention_count: 0,
                bundle_id: item.icon.bundle_id.clone(),
                app_path: item.icon.app_path.clone(),
                symbol: item.icon.symbol.clone(),
            });
        entry.item_count += 1;
        match item.state.status {
            ActivityStatus::Attention => entry.attention_count += 1,
            ActivityStatus::Active => entry.active_count += 1,
            _ => {}
        }
        if entry.bundle_id.is_none() && item.icon.bundle_id.is_some() {
            entry.bundle_id = item.icon.bundle_id.clone();
        }
        if entry.app_path.is_none() && item.icon.app_path.is_some() {
            entry.app_path = item.icon.app_path.clone();
        }
    }

    let mut list: Vec<(i32, AppFilterSuggestion)> = by_slug
        .into_values()
        .filter_map(|sug| {
            let match_rank = if q.is_empty() {
                100
            } else if sug.slug == q || sug.display_name.eq_ignore_ascii_case(&q) {
                1000
            } else if sug.slug.starts_with(&q)
                || sug.display_name.to_ascii_lowercase().starts_with(&q)
            {
                800
            } else if sug.slug.contains(&q)
                || sug.display_name.to_ascii_lowercase().contains(&q)
                || sug
                    .bundle_id
                    .as_deref()
                    .is_some_and(|b| b.to_ascii_lowercase().contains(&q))
            {
                500
            } else {
                fuzzy_score(&q, &sug.display_name, &sug.slug, "")?
            };
            Some((match_rank, sug))
        })
        .collect();

    list.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| (b.1.attention_count > 0).cmp(&(a.1.attention_count > 0)))
            .then_with(|| (b.1.active_count > 0).cmp(&(a.1.active_count > 0)))
            .then_with(|| b.1.item_count.cmp(&a.1.item_count))
            .then_with(|| a.1.slug.cmp(&b.1.slug))
    });

    list.into_iter().map(|(_, s)| s).take(8).collect()
}

/// Parse an Activity search query supporting state filters (`@active`, `@attention`/`@waiting`,
/// `@idle`, `@done`, `@archived`), app filters (`app:gemini`, `app:antigravity`), and optional
/// provider prefixes (`amx ...`, `agy ...`, `tab ...`, `win ...`, or explicit `<prefix>:...`).
pub fn parse_activity_query(raw: &str) -> ActivityQueryFilter {
    parse_activity_query_with_prefixes(raw, BUILTIN_PREFIXES)
}

pub fn parse_activity_query_with_prefixes(
    raw: &str,
    known_prefixes: &[&str],
) -> ActivityQueryFilter {
    let mut status_filter: Option<ActivityStatus> = None;
    let mut provider_prefix: Option<String> = None;
    let mut app_filter: Option<String> = None;
    let mut text_tokens: Vec<String> = Vec::new();

    for tok in raw.split_whitespace() {
        // 1. State filter token (`@active`, `@waiting`, `@attention`, `@idle`, `@done`, `@archived`)
        if let Some(rest) = tok.strip_prefix('@') {
            if let Some(st) = ActivityStatus::from_filter_token(rest) {
                status_filter = Some(st);
                continue;
            }
        }

        // 2. Explicit `app:<name>` filter (e.g., `app:gemini`, `app:antigravity`, `app:safari`)
        if app_filter.is_none() && !tok.contains("://") {
            if let Some((left, right)) = tok.split_once(':') {
                let left_lc = left.to_ascii_lowercase();
                if left_lc == "app" {
                    app_filter = Some(right.trim().to_ascii_lowercase());
                    continue;
                }
            }
        }

        // 3. Explicit `p:<prefix>` / `provider:<prefix>` or `<prefix>:<rest>` (avoiding URLs)
        if provider_prefix.is_none() && !tok.contains("://") {
            if let Some((left, right)) = tok.split_once(':') {
                let left_lc = left.to_ascii_lowercase();
                if matches!(left_lc.as_str(), "p" | "provider") {
                    let pref = sanitize_prefix(right);
                    if !pref.is_empty() {
                        provider_prefix = Some(canonicalize_prefix(&pref));
                        continue;
                    }
                } else if !left_lc.is_empty()
                    && left_lc.len() <= MAX_PROVIDER_PREFIX_CHARS
                    && left_lc
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                {
                    provider_prefix = Some(canonicalize_prefix(&left_lc));
                    if !right.is_empty() {
                        text_tokens.push(right.to_string());
                    }
                    continue;
                }
            }
        }

        // 4. Leading bare provider prefix (`amx ...`, `agy ...`, `tab ...`, `win ...`, or dynamic provider prefix)
        if provider_prefix.is_none() && app_filter.is_none() && text_tokens.is_empty() {
            let tok_lc = tok.to_ascii_lowercase();
            let is_known = BUILTIN_PREFIXES.contains(&tok_lc.as_str())
                || known_prefixes
                    .iter()
                    .any(|p| !p.is_empty() && p.eq_ignore_ascii_case(&tok_lc));
            if is_known {
                provider_prefix = Some(canonicalize_prefix(&tok_lc));
                continue;
            }
        }

        text_tokens.push(tok.to_string());
    }

    ActivityQueryFilter {
        status_filter,
        provider_prefix,
        app_filter,
        text_query: text_tokens.join(" "),
    }
}

fn recency_boost(updated_at: u64, now: u64) -> i32 {
    if updated_at == 0 {
        return 0;
    }
    let age = now.saturating_sub(updated_at);
    if age < 60 {
        90
    } else if age < 300 {
        75
    } else if age < 1800 {
        55
    } else if age < 3600 * 3 {
        35
    } else if age < 3600 * 24 {
        15
    } else {
        0
    }
}

/// Rank unified Activity items with state-aware urgency, recency decay, fuzzy search,
/// frecency boost, and Working Set per-provider diversity capping.
pub fn rank_activities(
    items: &[ActivityItem],
    raw_query: &str,
    frecency: &FrecencyStore,
    per_provider_cap: usize,
    total_limit: usize,
) -> Vec<RankedActivity> {
    rank_activities_at(
        items,
        raw_query,
        frecency,
        per_provider_cap,
        total_limit,
        now_unix(),
    )
}

/// Deterministic variant of `rank_activities` accepting an explicit `now` Unix timestamp.
pub fn rank_activities_at(
    items: &[ActivityItem],
    raw_query: &str,
    frecency: &FrecencyStore,
    per_provider_cap: usize,
    total_limit: usize,
    now: u64,
) -> Vec<RankedActivity> {
    if total_limit == 0 || items.is_empty() {
        return Vec::new();
    }

    let mut known_prefixes: Vec<&str> = Vec::new();
    for item in items {
        if !item.provider_prefix.is_empty() {
            known_prefixes.push(item.provider_prefix.as_str());
        }
        if !item.provider_id.is_empty() {
            known_prefixes.push(item.provider_id.as_str());
        }
    }

    let filter = parse_activity_query_with_prefixes(raw_query, &known_prefixes);

    let mut filtered_items: Vec<&ActivityItem> = Vec::new();

    for item in items {
        if let Some(req_status) = filter.status_filter {
            if item.state.status != req_status {
                continue;
            }
        } else if filter.text_query.is_empty() && item.state.status == ActivityStatus::Archived {
            // Hide archived noise on empty home views unless explicitly requested via `@archived`
            continue;
        }

        if let Some(ref pref) = filter.provider_prefix {
            let item_pref = canonicalize_prefix(&item.provider_prefix.to_ascii_lowercase());
            let matches_pref = (!item_pref.is_empty() && item_pref == *pref)
                || item.provider_id.eq_ignore_ascii_case(pref);
            if !matches_pref {
                continue;
            }
        }

        if let Some(ref app_q) = filter.app_filter {
            if !app_q.is_empty() {
                let (slug, display_name) = activity_app_slug(item);
                let disp_lc = display_name.to_ascii_lowercase();
                let badge_lc = item.badge.to_ascii_lowercase();
                let pid_lc = item.provider_id.to_ascii_lowercase();
                let pref_lc = item.provider_prefix.to_ascii_lowercase();
                let bid_lc = item
                    .icon
                    .bundle_id
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let matches_app = slug == *app_q
                    || slug.starts_with(app_q)
                    || slug.contains(app_q)
                    || disp_lc.contains(app_q)
                    || badge_lc.contains(app_q)
                    || pid_lc.contains(app_q)
                    || (!pref_lc.is_empty() && pref_lc == *app_q)
                    || bid_lc.contains(app_q)
                    || fuzzy_score(app_q, &display_name, &slug, &badge_lc).is_some();
                if !matches_app {
                    continue;
                }
            }
        }

        filtered_items.push(item);
    }

    if filtered_items.is_empty() {
        return Vec::new();
    }

    let has_explicit_scope = filter.provider_prefix.is_some()
        || filter.app_filter.as_deref().is_some_and(|s| !s.is_empty());
    let enforce_cap = per_provider_cap > 0 && !has_explicit_scope;
    let mut provider_counts: HashMap<&str, usize> = HashMap::new();
    let mut ranked: Vec<RankedActivity> = Vec::with_capacity(total_limit.min(filtered_items.len()));

    if filter.text_query.is_empty() {
        let mut candidates: Vec<(&ActivityItem, i32)> = filtered_items
            .into_iter()
            .map(|item| {
                let ts = item.state.updated_at.unwrap_or(item.updated_at);
                let total_score =
                    item.state.status.score_boost() + recency_boost(ts, now) + frecency.boost(&item.id);
                (item, total_score)
            })
            .collect();

        candidates.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| {
                    b.0.state
                        .status
                        .priority_rank()
                        .cmp(&a.0.state.status.priority_rank())
                })
                .then_with(|| b.0.updated_at.cmp(&a.0.updated_at))
                .then_with(|| a.0.id.cmp(&b.0.id))
        });

        for (item, total_score) in candidates {
            if ranked.len() >= total_limit {
                break;
            }
            if enforce_cap {
                let count = provider_counts.entry(item.provider_id.as_str()).or_insert(0);
                if *count >= per_provider_cap {
                    continue;
                }
                *count += 1;
            }
            ranked.push(RankedActivity {
                item: item.clone(),
                score: total_score,
            });
        }

        return ranked;
    }

    // Non-empty text query: rank via shared multi-channel HybridSearchIndex (General preset)
    let mut group_map: HashMap<&str, usize> = HashMap::new();
    let mut provider_groups: Vec<SearchGroup> = Vec::new();
    let mut group_badges: Vec<HashSet<&str>> = Vec::new();
    let mut activity_docs: Vec<SearchDoc> = Vec::with_capacity(filtered_items.len());

    for item in &filtered_items {
        let group_idx = if let Some(&existing) = group_map.get(item.provider_id.as_str()) {
            if !item.badge.is_empty() && group_badges[existing].insert(item.badge.as_str()) {
                if !provider_groups[existing].extra_terms.is_empty() {
                    provider_groups[existing].extra_terms.push(' ');
                }
                provider_groups[existing].extra_terms.push_str(&item.badge);
            }
            existing
        } else {
            let idx = provider_groups.len();
            group_map.insert(item.provider_id.as_str(), idx);
            let group_title = if item.badge.is_empty() {
                item.provider_id.clone()
            } else {
                item.badge.clone()
            };
            provider_groups.push(SearchGroup {
                id: item.provider_id.clone(),
                title: group_title,
                description: format!("{} {}", item.provider_id, item.provider_prefix),
                extra_terms: String::new(),
            });
            let mut bset = HashSet::new();
            if !item.badge.is_empty() {
                bset.insert(item.badge.as_str());
            }
            group_badges.push(bset);
            idx
        };

        let group_meta = if item.provider_prefix.is_empty() {
            item.badge.clone()
        } else {
            format!("{} {}", item.badge, item.provider_prefix)
        };

        let mut meta_parts: Vec<&str> = item.keywords.iter().map(String::as_str).collect();
        meta_parts.push(item.state.status.as_str());
        meta_parts.push(item.state.display_label());
        let metadata = meta_parts.join(" ");

        let ts = item.state.updated_at.unwrap_or(item.updated_at);
        let prior_boost =
            item.state.status.score_boost() + recency_boost(ts, now) + frecency.boost(&item.id);
        let tie_break = format!(
            "{}:{:020}:{}",
            9 - item.state.status.priority_rank(),
            u64::MAX - item.updated_at,
            item.id
        );

        activity_docs.push(SearchDoc {
            id: item.id.clone(),
            group_idx,
            title: item.title.clone(),
            group_meta,
            metadata,
            body: item.subtitle.clone(),
            exact_aliases: Vec::new(),
            semantic_key: Some(item.id.clone()),
            prior_boost,
            tie_break,
        });
    }

    let index = HybridSearchIndex::build(ScoringPreset::General, provider_groups, activity_docs);
    let search_limit = if enforce_cap {
        filtered_items.len()
    } else {
        total_limit
    };
    let hits = index.search(
        &filter.text_query,
        &SearchQueryOptions {
            allowed_mask: None,
            dense_boosts: None,
            limit: search_limit,
            sort_empty_by_prior: false,
        },
    );

    for hit in hits {
        if ranked.len() >= total_limit {
            break;
        }
        let item = filtered_items[hit.doc_index];
        if enforce_cap {
            // Relax diversity cap for strong multi-channel / exact matches when actively filtering
            let strong_text_match = hit.exact_match || hit.score >= 2800;
            let count = provider_counts.entry(item.provider_id.as_str()).or_insert(0);
            if !strong_text_match && *count >= per_provider_cap {
                continue;
            }
            *count += 1;
        }
        ranked.push(RankedActivity {
            item: item.clone(),
            score: hit.score,
        });
    }

    ranked
}

// === Zero-CPU Kernel kqueue Directory Watcher ===

/// Start a zero-CPU `kqueue` (`EVFILT_VNODE`) watcher on `providers_dir()`.
/// Debounces rapid writes/renames over a 120ms quiet window before invoking `on_changed`.
/// Idempotent: starts at most one background thread per process.
pub fn start_providers_watcher<F>(on_changed: F)
where
    F: Fn() + Send + Sync + 'static,
{
    if PROVIDERS_WATCHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let dir = providers_dir();
    if ensure_secure_providers_dir(&dir).is_err() {
        return;
    }
    spawn_kqueue_watcher_thread(dir, Arc::new(on_changed));
}

pub fn ensure_secure_providers_dir(dir: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err("providers directory is a symlink or non-directory".to_string());
        }
        let my_uid = unsafe { libc::geteuid() };
        if meta.uid() != my_uid {
            return Err("providers directory is not owned by current user".to_string());
        }
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        return Ok(());
    }
    fs::create_dir_all(dir).map_err(|e| format!("failed to create providers dir: {e}"))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("failed to chmod providers dir: {e}"))?;
    Ok(())
}

fn spawn_kqueue_watcher_thread<F>(dir: PathBuf, cb: Arc<F>)
where
    F: Fn() + Send + Sync + 'static,
{
    std::thread::spawn(move || {
        let Ok(c_path) = CString::new(dir.as_os_str().as_bytes()) else {
            return;
        };
        let dir_fd = unsafe { libc::open(c_path.as_ptr(), libc::O_EVTONLY | libc::O_NOFOLLOW) };
        if dir_fd < 0 {
            return;
        }
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            unsafe { libc::close(dir_fd) };
            return;
        }

        let change = libc::kevent {
            ident: dir_fd as usize,
            filter: libc::EVFILT_VNODE,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_WRITE
                | libc::NOTE_EXTEND
                | libc::NOTE_RENAME
                | libc::NOTE_DELETE
                | libc::NOTE_ATTRIB,
            data: 0,
            udata: std::ptr::null_mut(),
        };

        let reg = unsafe {
            libc::kevent(
                kq,
                &change as *const libc::kevent,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if reg < 0 {
            unsafe {
                libc::close(kq);
                libc::close(dir_fd);
            }
            return;
        }

        let debounce = libc::timespec {
            tv_sec: 0,
            tv_nsec: 120_000_000, // 120ms quiet window
        };
        let max_coalesce = Duration::from_millis(600);
        let mut event: libc::kevent = unsafe { std::mem::zeroed() };

        loop {
            // Sleep inside kernel indefinitely (0.0% idle CPU) until directory changes
            let n = unsafe {
                libc::kevent(
                    kq,
                    std::ptr::null(),
                    0,
                    &mut event as *mut libc::kevent,
                    1,
                    std::ptr::null(),
                )
            };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if n == 0 {
                continue;
            }

            // Coalesce burst writes/atomic renames over a 120ms debounce window
            let burst_start = Instant::now();
            while burst_start.elapsed() < max_coalesce {
                let m = unsafe {
                    libc::kevent(
                        kq,
                        std::ptr::null(),
                        0,
                        &mut event as *mut libc::kevent,
                        1,
                        &debounce as *const libc::timespec,
                    )
                };
                if m <= 0 {
                    // Timeout (quiet for 120ms) or signal -> flush callback now
                    break;
                }
            }

            cb();
        }

        unsafe {
            libc::close(kq);
            libc::close(dir_fd);
        }
    });
}

// === Built-in Adapters (Browser Tabs & App Windows) ===

fn browser_kind_key(kind: BrowserKind) -> &'static str {
    match kind {
        BrowserKind::Safari => "safari",
        BrowserKind::Chrome => "chrome",
        BrowserKind::Brave => "brave",
        BrowserKind::Arc => "arc",
    }
}

/// Convert live macOS browser tabs into unified `ActivityItem`s (`provider_id = "browser-tabs"`, `prefix = "tab"`).
pub fn browser_tabs_to_activities(tabs: &[BrowserTab]) -> Vec<ActivityItem> {
    let now = now_unix();
    tabs.iter()
        .map(|tab| {
            let bkey = browser_kind_key(tab.browser);
            let status = if tab.is_active {
                ActivityStatus::Active
            } else {
                ActivityStatus::Idle
            };
            let label = if tab.is_active {
                Some("Active Tab".to_string())
            } else {
                Some("Open Tab".to_string())
            };
            let mut keywords = vec![
                tab.browser.app_name().to_string(),
                bkey.to_string(),
                "tab".to_string(),
                "browser".to_string(),
                "タブ".to_string(),
                "ブラウザ".to_string(),
            ];
            if tab.is_active {
                keywords.push("active".to_string());
            }
            let title = sanitize_single_line(&tab.title, MAX_TITLE_CHARS);
            let subtitle = sanitize_single_line(&tab.url, MAX_SUBTITLE_CHARS);
            let copy_text = (!tab.url.is_empty()).then(|| tab.url.clone());

            ActivityItem {
                id: format!("tab:{bkey}:{}:{}", tab.window_index, tab.tab_index),
                provider_id: "browser-tabs".to_string(),
                provider_prefix: "tab".to_string(),
                title: if title.is_empty() {
                    subtitle.clone()
                } else {
                    title
                },
                subtitle,
                keywords,
                badge: tab.browser.badge().to_string(),
                icon: ActivityIcon {
                    bundle_id: Some(tab.browser.bundle_id().to_string()),
                    symbol: Some("globe".to_string()),
                    app_path: None,
                },
                state: ActivityState {
                    status,
                    label,
                    active: tab.is_active,
                    updated_at: Some(now),
                },
                action: ActivityAction::FocusBrowserTab {
                    browser: bkey.to_string(),
                    window_index: tab.window_index,
                    tab_index: tab.tab_index,
                },
                copy_text,
                updated_at: now,
                agent_visibility: if tab.is_private {
                    AgentVisibility::Hidden
                } else {
                    AgentVisibility::Default
                },
            }
        })
        .collect()
}

fn is_sensitive_app_window(win: &AppWindowEntry) -> bool {
    let bundle_lc = win.bundle_id.to_ascii_lowercase();
    if bundle_lc.contains("1password")
        || bundle_lc.contains("bitwarden")
        || bundle_lc.contains("keychainaccess")
    {
        return true;
    }

    let app_lc = win.app_name.to_ascii_lowercase();
    if app_lc.contains("1password")
        || app_lc.contains("bitwarden")
        || app_lc.contains("keychain access")
    {
        return true;
    }

    let title_lc = win.window_title.to_ascii_lowercase();
    if title_lc.contains("private browsing")
        || title_lc.contains("incognito")
        || win.window_title.contains("プライベートブラウズ")
    {
        return true;
    }

    if bundle_lc == BrowserKind::Safari.bundle_id().to_ascii_lowercase()
        && crate::browser::is_safari_private_title(&win.window_title)
    {
        return true;
    }

    false
}

/// Convert live macOS running app windows into unified `ActivityItem`s (`provider_id = "app-windows"`, `prefix = "win"`).
pub fn app_windows_to_activities(windows: &[AppWindowEntry]) -> Vec<ActivityItem> {
    let now = now_unix();
    windows
        .iter()
        .map(|win| {
            let status = if win.is_frontmost {
                ActivityStatus::Active
            } else {
                ActivityStatus::Idle
            };
            let label = if win.is_frontmost {
                Some("Focused".to_string())
            } else {
                Some("Window".to_string())
            };
            let mut keywords = vec![
                win.app_name.clone(),
                "window".to_string(),
                "app".to_string(),
                "ウィンドウ".to_string(),
            ];
            if win.is_frontmost {
                keywords.push("focused".to_string());
                keywords.push("active".to_string());
            }
            let title = sanitize_single_line(&win.window_title, MAX_TITLE_CHARS);
            let app_name = sanitize_single_line(&win.app_name, 80);
            let agent_visibility = if is_sensitive_app_window(win) {
                AgentVisibility::Hidden
            } else {
                AgentVisibility::Default
            };

            ActivityItem {
                id: format!("win:{}:{}", win.pid, win.window_index),
                provider_id: "app-windows".to_string(),
                provider_prefix: "win".to_string(),
                title: title.clone(),
                subtitle: format!("{app_name} — Window"),
                keywords,
                badge: app_name.clone(),
                icon: ActivityIcon {
                    bundle_id: (!win.bundle_id.is_empty()).then(|| win.bundle_id.clone()),
                    symbol: Some("macwindow".to_string()),
                    app_path: None,
                },
                state: ActivityState {
                    status,
                    label,
                    active: win.is_frontmost,
                    updated_at: Some(now),
                },
                action: ActivityAction::FocusAppWindow {
                    pid: win.pid,
                    window_index: win.window_index,
                    app_name,
                    bundle_id: win.bundle_id.clone(),
                },
                copy_text: (!title.is_empty()).then_some(title),
                updated_at: now,
                agent_visibility,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "featherhub_provider_test_{label}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod temp dir");
        dir
    }

    fn sample_activity(
        id: &str,
        provider_id: &str,
        prefix: &str,
        title: &str,
        status: ActivityStatus,
        updated_at: u64,
    ) -> ActivityItem {
        ActivityItem {
            id: id.to_string(),
            provider_id: provider_id.to_string(),
            provider_prefix: prefix.to_string(),
            title: title.to_string(),
            subtitle: format!("sub-{id}"),
            keywords: vec![prefix.to_string()],
            badge: provider_id.to_string(),
            icon: ActivityIcon::default(),
            state: ActivityState {
                status,
                label: None,
                active: matches!(status, ActivityStatus::Attention | ActivityStatus::Active),
                updated_at: Some(updated_at),
            },
            action: ActivityAction::Copy {
                text: id.to_string(),
            },
            copy_text: Some(id.to_string()),
            updated_at,
            agent_visibility: AgentVisibility::Default,
        }
    }

    #[test]
    fn parses_v1_snapshot_enforces_working_set_cap_and_truncation() {
        let now = 1_750_000_000u64;
        let long_title = "T".repeat(260);
        let long_subtitle = "S".repeat(380);
        let many_keywords: Vec<String> = (0..30).map(|i| format!("kw{i}")).collect();

        let mut raw_items = Vec::new();
        for i in 0..75 {
            let status = if i == 74 {
                "attention"
            } else if i == 73 {
                "active"
            } else {
                "idle"
            };
            raw_items.push(serde_json::json!({
                "id": format!("item-{i}"),
                "title": if i == 74 { long_title.clone() } else { format!("Thread {i}") },
                "subtitle": if i == 74 { long_subtitle.clone() } else { format!("Subtitle {i}") },
                "keywords": if i == 74 { many_keywords.clone() } else { vec!["work".to_string()] },
                "state": { "status": status, "label": if i == 74 { "Needs Input" } else { "Open" } },
                "action": { "type": "url", "url": "https://example.com/thread" },
                "updated_at": now - (i as u64)
            }));
        }

        let payload = serde_json::json!({
            "protocol": "featherhub.provider/v1",
            "provider": {
                "id": "agentmixer",
                "name": "AgentMixer",
                "prefix": "amx",
                "updated_at": now,
                "ttl_secs": 300
            },
            "items": raw_items
        });

        let bytes = serde_json::to_vec(&payload).unwrap();
        let (summary, items) = parse_provider_snapshot(&bytes, now).expect("valid snapshot");

        assert_eq!(items.len(), 75);
        assert_eq!(summary.item_count, 75);
        assert_eq!(summary.attention_count, 1);
        assert_eq!(summary.active_count, 1);
        assert!(!summary.stale);

        // Urgent items come first and oversized fields are truncated safely
        assert_eq!(items[0].id, "agentmixer:item-74");
        assert_eq!(items[0].state.status, ActivityStatus::Attention);
        assert!(items[0].state.active);
        assert_eq!(items[0].title.chars().count(), MAX_TITLE_CHARS);
        assert_eq!(items[0].subtitle.chars().count(), MAX_SUBTITLE_CHARS);
        assert_eq!(items[0].keywords.len(), MAX_KEYWORDS_COUNT);
        assert_eq!(items[1].id, "agentmixer:item-73");
        assert_eq!(items[1].state.status, ActivityStatus::Active);
    }

    #[test]
    fn filters_thousands_of_idle_threads_while_capping_initial_view_and_suggesting_apps() {
        let now = 1_750_000_000u64;
        let frec = FrecencyStore::default();
        let mut items = Vec::with_capacity(2_100);
        for i in 0..2_000 {
            let title = if i == 1_777 {
                "Portfolio Tax Optimization Thread".to_string()
            } else {
                format!("Idle Antigravity thread #{i}")
            };
            items.push(sample_activity(
                &format!("agy-{i}"),
                "antigravity",
                "agy",
                &title,
                ActivityStatus::Idle,
                now - (i as u64) * 60,
            ));
        }
        items.push(sample_activity(
            "gem-1",
            "app-windows",
            "win",
            "Gemini - Architecture Notes",
            ActivityStatus::Active,
            now - 10,
        ));
        items.last_mut().unwrap().action = ActivityAction::FocusAppWindow {
            pid: 42,
            window_index: 0,
            app_name: "Gemini".to_string(),
            bundle_id: "com.google.GeminiMacOS".to_string(),
        };

        // Empty view stays strictly capped per provider
        let empty = rank_activities_at(&items, "", &frec, 6, 30, now);
        assert_eq!(empty.len(), 7); // 1 Gemini + 6 capped Antigravity

        // Searching deep inside 2,000 idle threads finds exact match immediately
        let deep = rank_activities_at(&items, "app:antigravity portfolio tax", &frec, 6, 30, now);
        assert_eq!(deep.len(), 1);
        assert_eq!(deep[0].item.id, "agy-1777");

        // `app:gemini` scopes cleanly to Gemini window
        let gem = rank_activities_at(&items, "app:gemini", &frec, 6, 30, now);
        assert_eq!(gem.len(), 1);
        assert_eq!(gem[0].item.id, "gem-1");

        // Autocomplete suggestions for `app:` and `app:g`
        assert_eq!(
            extract_incomplete_app_token("app:"),
            Some(("".to_string(), "".to_string()))
        );
        assert_eq!(
            extract_incomplete_app_token("@active app:gem"),
            Some(("@active ".to_string(), "gem".to_string()))
        );
        assert_eq!(extract_incomplete_app_token("app:gemini foo"), None);

        let sugs = suggest_activity_apps(&items, "g");
        assert!(sugs.iter().any(|s| s.slug == "gemini" && s.active_count == 1));
    }

    #[test]
    fn accepts_legacy_feathercast_provider_protocol_for_backwards_compatibility() {
        let now = 1_750_000_000u64;
        let legacy = serde_json::json!({
            "protocol": "feathercast.provider/v1",
            "provider": { "id": "legacy", "name": "Legacy", "prefix": "lg", "updated_at": now, "ttl_secs": 300 },
            "items": [{
                "id": "item-1",
                "title": "Legacy Provider Item",
                "state": { "status": "active" },
                "action": { "type": "copy", "text": "ok" }
            }]
        });
        let (summary, items) =
            parse_provider_snapshot(&serde_json::to_vec(&legacy).unwrap(), now)
                .expect("legacy feathercast.provider/v1 should still parse");
        assert_eq!(summary.id, "legacy");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Legacy Provider Item");
    }

    #[test]
    fn rejects_invalid_protocol_and_downgrades_or_drops_stale_items() {
        let now = 1_750_001_000u64;

        let bad_proto = serde_json::json!({
            "protocol": "featherhub.provider/v99",
            "provider": { "id": "test", "name": "Test", "updated_at": now },
            "items": []
        });
        assert!(parse_provider_snapshot(&serde_json::to_vec(&bad_proto).unwrap(), now).is_err());

        // Stale by TTL (> ttl_secs, <= ttl_secs * 3): downgrades Attention/Active -> Idle
        let stale_snap = serde_json::json!({
            "protocol": "featherhub.provider/v1",
            "provider": { "id": "sync", "name": "Sync", "prefix": "sy", "updated_at": now - 400, "ttl_secs": 300 },
            "items": [
                {
                    "id": "a1",
                    "title": "Waiting ask",
                    "state": { "status": "attention", "active": true },
                    "action": { "type": "copy", "text": "a1" }
                }
            ]
        });
        let (summary, items) =
            parse_provider_snapshot(&serde_json::to_vec(&stale_snap).unwrap(), now).unwrap();
        assert!(summary.stale);
        assert_eq!(summary.attention_count, 0);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].state.status, ActivityStatus::Idle);
        assert!(!items[0].state.active);
        assert_eq!(items[0].state.display_label(), "Stale");

        // Past TTL without `expire_after_secs`: idle items STAY searchable (stale active -> idle)
        let old_idle_snap = serde_json::json!({
            "protocol": "featherhub.provider/v1",
            "provider": { "id": "sync", "name": "Sync", "prefix": "sy", "updated_at": now - 10_000, "ttl_secs": 300 },
            "items": [
                {
                    "id": "idle1",
                    "title": "Old searchable thread",
                    "state": { "status": "idle" },
                    "action": { "type": "copy", "text": "idle1" }
                }
            ]
        });
        let (summary_old, items_old) =
            parse_provider_snapshot(&serde_json::to_vec(&old_idle_snap).unwrap(), now).unwrap();
        assert!(summary_old.stale);
        assert_eq!(items_old.len(), 1);
        assert_eq!(items_old[0].state.status, ActivityStatus::Idle);

        // Explicit `expire_after_secs` drops expired ephemeral items
        let expired_snap = serde_json::json!({
            "protocol": "featherhub.provider/v1",
            "provider": { "id": "sync", "name": "Sync", "prefix": "sy", "updated_at": now - 1000, "ttl_secs": 300, "expire_after_secs": 900 },
            "items": [
                {
                    "id": "a1",
                    "title": "Ancient ephemeral alert",
                    "state": { "status": "attention" },
                    "action": { "type": "copy", "text": "a1" }
                }
            ]
        });
        let (summary_exp, items_exp) =
            parse_provider_snapshot(&serde_json::to_vec(&expired_snap).unwrap(), now).unwrap();
        assert!(summary_exp.stale);
        assert!(items_exp.is_empty());

        // Dead PID detection downgrades active item to Idle
        let dead_pid_snap = serde_json::json!({
            "protocol": "featherhub.provider/v1",
            "provider": { "id": "dead", "name": "DeadProc", "pid": 999_999, "updated_at": now, "ttl_secs": 0 },
            "items": [
                {
                    "id": "run1",
                    "title": "Zombie run",
                    "state": { "status": "active", "active": true },
                    "action": { "type": "copy", "text": "run1" }
                }
            ]
        });
        let (dead_sum, dead_items) =
            parse_provider_snapshot(&serde_json::to_vec(&dead_pid_snap).unwrap(), now).unwrap();
        assert!(dead_sum.stale);
        assert_eq!(dead_items[0].state.status, ActivityStatus::Idle);
        assert!(!dead_items[0].state.active);
    }

    #[test]
    fn security_rejects_symlinks_world_writable_and_oversized_files() {
        let dir = unique_temp_dir("sec");
        let now = 1_750_000_000u64;

        let good_payload = serde_json::json!({
            "protocol": "featherhub.provider/v1",
            "provider": { "id": "good", "name": "Good", "prefix": "gd", "updated_at": now, "ttl_secs": 300 },
            "items": [
                {
                    "id": "ok",
                    "title": "Safe item",
                    "state": { "status": "active" },
                    "action": { "type": "url", "url": "https://example.com" }
                },
                {
                    "id": "evil-url",
                    "title": "Blocked scheme item",
                    "state": { "status": "attention" },
                    "action": { "type": "url", "url": "javascript:alert(1)" }
                }
            ]
        });
        let good_path = dir.join("good.json");
        fs::write(&good_path, serde_json::to_vec(&good_payload).unwrap()).unwrap();
        fs::set_permissions(&good_path, fs::Permissions::from_mode(0o600)).unwrap();

        // Symlink pointing to an external file -> MUST be rejected
        let target_path = dir.join("symlink_target.txt");
        let link_payload = serde_json::json!({
            "protocol": "featherhub.provider/v1",
            "provider": { "id": "linked", "name": "Linked", "updated_at": now, "ttl_secs": 300 },
            "items": [{
                "id": "x",
                "title": "Via symlink",
                "action": { "type": "copy", "text": "x" }
            }]
        });
        fs::write(&target_path, serde_json::to_vec(&link_payload).unwrap()).unwrap();
        fs::set_permissions(&target_path, fs::Permissions::from_mode(0o600)).unwrap();
        let symlink_path = dir.join("linked.json");
        symlink(&target_path, &symlink_path).unwrap();
        assert!(validate_provider_file_metadata(&symlink_path).is_err());

        // World-writable file (0666) -> MUST be rejected
        let ww_payload = serde_json::json!({
            "protocol": "featherhub.provider/v1",
            "provider": { "id": "world", "name": "World", "updated_at": now, "ttl_secs": 300 },
            "items": [{
                "id": "w",
                "title": "World writable",
                "action": { "type": "copy", "text": "w" }
            }]
        });
        let ww_path = dir.join("world.json");
        fs::write(&ww_path, serde_json::to_vec(&ww_payload).unwrap()).unwrap();
        fs::set_permissions(&ww_path, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(validate_provider_file_metadata(&ww_path).is_err());

        // Oversized file (> 512 KiB) -> MUST be rejected
        let big_path = dir.join("big.json");
        fs::write(&big_path, vec![b' '; (MAX_PROVIDER_FILE_BYTES as usize) + 16]).unwrap();
        fs::set_permissions(&big_path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(validate_provider_file_metadata(&big_path).is_err());

        let loaded = load_providers_from_dir(&dir, now);
        assert_eq!(loaded.summaries.len(), 1);
        assert_eq!(loaded.summaries[0].id, "good");
        assert_eq!(loaded.items.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn url_validation_enforces_scheme_allowlist_and_blocklist() {
        // Allowed
        assert!(validate_safe_url("https://example.com/path?a=1").is_ok());
        assert!(validate_safe_url("http://127.0.0.1:8080/status").is_ok());
        assert!(validate_safe_url(
            "x-apple.systempreferences:com.apple.Accessibility-Settings.extension"
        )
        .is_ok());
        assert!(validate_safe_url("slack://channel?id=C123").is_ok());
        assert!(validate_safe_url("obsidian://open?vault=notes").is_ok());

        // Blocked dangerous schemes
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "JAVASCRIPT:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "smb://evil.local/share",
            "afp://evil.local/share",
            "nfs://evil.local/export",
            "ftp://example.com/file",
            "applescript://com.apple.scripteditor",
            "ssh://host/cmd",
            "telnet://host",
            "shell:///bin/sh",
            "https://example.com/\nopen -a Calculator",
            "https://example.com/\rfoo",
            "https://",
            "-a Calculator",
            "",
        ] {
            assert!(
                validate_safe_url(bad).is_err(),
                "expected URL to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn exec_action_requires_explicit_provider_opt_in() {
        let action = ActivityAction::Exec {
            cmd: vec!["/usr/bin/true".to_string()],
        };

        // Blocked by default when allowed_exec_providers is empty or doesn't contain provider_id
        let err = execute_activity_action(&action, "agentmixer", &[]).unwrap_err();
        assert!(err.contains("allowed_exec_providers"));

        let err2 = execute_activity_action(&action, "agentmixer", &["other".to_string()]).unwrap_err();
        assert!(err2.contains("allowed_exec_providers"));

        // Empty cmd rejected even when opted in
        let empty = ActivityAction::Exec { cmd: vec![] };
        assert!(execute_activity_action(&empty, "agentmixer", &["agentmixer".to_string()]).is_err());

        // Allowed when provider_id is explicitly opted in
        let ok = execute_activity_action(&action, "agentmixer", &["agentmixer".to_string()]);
        assert!(ok.is_ok());

        // Unsafe URL action rejected at execution too
        let bad_url = ActivityAction::Url {
            url: "file:///etc/hosts".to_string(),
        };
        assert!(execute_activity_action(&bad_url, "agentmixer", &[]).is_err());
    }

    #[test]
    fn query_parser_handles_status_tokens_and_provider_prefixes() {
        assert_eq!(
            ActivityStatus::from_filter_token("attention"),
            Some(ActivityStatus::Attention)
        );
        assert_eq!(
            ActivityStatus::from_filter_token("waiting"),
            Some(ActivityStatus::Attention)
        );
        assert_eq!(
            ActivityStatus::from_filter_token("needs_input"),
            Some(ActivityStatus::Attention)
        );
        assert_eq!(
            ActivityStatus::from_filter_token("running"),
            Some(ActivityStatus::Active)
        );
        assert_eq!(
            ActivityStatus::from_filter_token("live"),
            Some(ActivityStatus::Active)
        );
        assert_eq!(
            ActivityStatus::from_filter_token("open"),
            Some(ActivityStatus::Idle)
        );
        assert_eq!(
            ActivityStatus::from_filter_token("done"),
            Some(ActivityStatus::Done)
        );
        assert_eq!(ActivityStatus::from_filter_token("unknown"), None);

        let f1 = parse_activity_query("@waiting amx deploy");
        assert_eq!(f1.status_filter, Some(ActivityStatus::Attention));
        assert_eq!(f1.provider_prefix.as_deref(), Some("amx"));
        assert_eq!(f1.text_query, "deploy");

        let f2 = parse_activity_query("tab @active github");
        assert_eq!(f2.status_filter, Some(ActivityStatus::Active));
        assert_eq!(f2.provider_prefix.as_deref(), Some("tab"));
        assert_eq!(f2.text_query, "github");

        let f3 = parse_activity_query("win cursor");
        assert_eq!(f3.status_filter, None);
        assert_eq!(f3.provider_prefix.as_deref(), Some("win"));
        assert_eq!(f3.text_query, "cursor");

        let f4 = parse_activity_query("lin:auth bug");
        assert_eq!(f4.provider_prefix.as_deref(), Some("lin"));
        assert_eq!(f4.text_query, "auth bug");
    }

    #[test]
    fn ranking_boosts_attention_active_and_enforces_per_provider_diversity_cap() {
        let now = 1_750_000_000u64;
        let frecency = FrecencyStore::default();
        let mut items = Vec::new();

        // 12 noisy browser tabs (Idle)
        for i in 0..12 {
            items.push(sample_activity(
                &format!("tab:safari:1:{i}"),
                "browser-tabs",
                "tab",
                &format!("Docs Page {i}"),
                ActivityStatus::Idle,
                now - 10,
            ));
        }
        // 1 active browser tab
        items.push(sample_activity(
            "tab:safari:1:99",
            "browser-tabs",
            "tab",
            "Pull Request #42",
            ActivityStatus::Active,
            now - 5,
        ));
        // 1 attention AgentMixer item
        items.push(sample_activity(
            "agentmixer:ask-1",
            "agentmixer",
            "amx",
            "Approve deploy plan",
            ActivityStatus::Attention,
            now - 20,
        ));
        // 1 done item
        items.push(sample_activity(
            "agentmixer:done-1",
            "agentmixer",
            "amx",
            "Old migration",
            ActivityStatus::Done,
            now - 30,
        ));

        // Broad empty query: Attention first, then Active, browser-tabs capped at 6
        let ranked = rank_activities_at(&items, "", &frecency, 6, 20, now);
        assert_eq!(ranked[0].item.id, "agentmixer:ask-1");
        assert_eq!(ranked[1].item.id, "tab:safari:1:99");
        let tab_count = ranked
            .iter()
            .filter(|r| r.item.provider_id == "browser-tabs")
            .count();
        assert_eq!(tab_count, 6);

        // Status filter `@waiting` returns only Attention items
        let waiting = rank_activities_at(&items, "@waiting", &frecency, 6, 20, now);
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].item.id, "agentmixer:ask-1");

        // Status filter `@active` returns only Active items
        let active = rank_activities_at(&items, "@active", &frecency, 6, 20, now);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].item.id, "tab:safari:1:99");

        // Prefix filter `tab` relaxes per-provider cap and shows all 13 tabs
        let only_tabs = rank_activities_at(&items, "tab", &frecency, 6, 20, now);
        assert_eq!(only_tabs.len(), 13);
        assert!(only_tabs.iter().all(|r| r.item.provider_id == "browser-tabs"));
    }

    #[test]
    fn converts_builtin_browser_tabs_and_app_windows_with_live_state() {
        let tabs = vec![
            BrowserTab {
                browser: BrowserKind::Safari,
                window_index: 1,
                tab_index: 2,
                title: "FeatherHub".to_string(),
                url: "https://github.com/example/feather-hub".to_string(),
                is_active: true,
                is_private: false,
            },
            BrowserTab {
                browser: BrowserKind::Chrome,
                window_index: 1,
                tab_index: 5,
                title: "Rust Docs".to_string(),
                url: "https://doc.rust-lang.org".to_string(),
                is_active: false,
                is_private: true,
            },
        ];
        let tab_items = browser_tabs_to_activities(&tabs);
        assert_eq!(tab_items.len(), 2);
        assert_eq!(tab_items[0].state.status, ActivityStatus::Active);
        assert!(tab_items[0].state.active);
        assert_eq!(tab_items[0].provider_prefix, "tab");
        assert_eq!(tab_items[0].agent_visibility, AgentVisibility::Default);
        assert_eq!(tab_items[1].state.status, ActivityStatus::Idle);
        assert!(!tab_items[1].state.active);
        assert_eq!(tab_items[1].agent_visibility, AgentVisibility::Hidden);

        let windows = vec![
            AppWindowEntry {
                pid: 4242,
                app_name: "Terminal".to_string(),
                bundle_id: "com.apple.Terminal".to_string(),
                window_title: "zsh — repo".to_string(),
                window_index: 0,
                is_frontmost: true,
            },
            AppWindowEntry {
                pid: 5151,
                app_name: "Notes".to_string(),
                bundle_id: "com.apple.Notes".to_string(),
                window_title: "Scratchpad".to_string(),
                window_index: 1,
                is_frontmost: false,
            },
            AppWindowEntry {
                pid: 6161,
                app_name: "1Password".to_string(),
                bundle_id: "com.1password.1password".to_string(),
                window_title: "Personal Vault".to_string(),
                window_index: 0,
                is_frontmost: false,
            },
            AppWindowEntry {
                pid: 6262,
                app_name: "Bitwarden".to_string(),
                bundle_id: "com.bitwarden.desktop".to_string(),
                window_title: "Vault".to_string(),
                window_index: 0,
                is_frontmost: false,
            },
            AppWindowEntry {
                pid: 6363,
                app_name: "Keychain Access".to_string(),
                bundle_id: "com.apple.keychainaccess".to_string(),
                window_title: "login".to_string(),
                window_index: 0,
                is_frontmost: false,
            },
            AppWindowEntry {
                pid: 6464,
                app_name: "Google Chrome".to_string(),
                bundle_id: "com.google.Chrome".to_string(),
                window_title: "Docs — Incognito".to_string(),
                window_index: 1,
                is_frontmost: false,
            },
            AppWindowEntry {
                pid: 6565,
                app_name: "Safari".to_string(),
                bundle_id: "com.apple.Safari".to_string(),
                window_title: "プライベートブラウズ".to_string(),
                window_index: 1,
                is_frontmost: false,
            },
            AppWindowEntry {
                pid: 6666,
                app_name: "Safari".to_string(),
                bundle_id: "com.apple.Safari".to_string(),
                window_title: "Private Browsing — Start Page".to_string(),
                window_index: 2,
                is_frontmost: false,
            },
        ];
        let win_items = app_windows_to_activities(&windows);
        assert_eq!(win_items.len(), 8);
        assert_eq!(win_items[0].state.status, ActivityStatus::Active);
        assert!(win_items[0].state.active);
        assert_eq!(win_items[0].provider_prefix, "win");
        assert_eq!(win_items[0].agent_visibility, AgentVisibility::Default);
        assert_eq!(win_items[1].state.status, ActivityStatus::Idle);
        assert!(!win_items[1].state.active);
        assert_eq!(win_items[1].agent_visibility, AgentVisibility::Default);
        for sensitive in &win_items[2..] {
            assert_eq!(
                sensitive.agent_visibility,
                AgentVisibility::Hidden,
                "expected sensitive window '{}' to be hidden",
                sensitive.title
            );
        }
    }

    #[test]
    fn parses_external_provider_agent_visibility_levels() {
        let now = 1_750_000_000u64;
        let payload = serde_json::json!({
            "protocol": "featherhub.provider/v1",
            "provider": {
                "id": "vault-sync",
                "name": "VaultSync",
                "prefix": "vs",
                "updated_at": now,
                "ttl_secs": 300
            },
            "items": [
                {
                    "id": "pub-1",
                    "title": "Public Thread",
                    "state": { "status": "active" },
                    "action": { "type": "copy", "text": "pub-1" },
                    "updated_at": now
                },
                {
                    "id": "hid-1",
                    "title": "Secret Incognito Thread",
                    "state": { "status": "active" },
                    "action": { "type": "copy", "text": "hid-1" },
                    "agent_visibility": "hidden",
                    "updated_at": now - 1
                },
                {
                    "id": "red-1",
                    "title": "Confidential Draft",
                    "state": { "status": "active" },
                    "action": { "type": "copy", "text": "red-1" },
                    "agent_visibility": "redacted",
                    "updated_at": now - 2
                }
            ]
        });

        let (_, items) =
            parse_provider_snapshot(&serde_json::to_vec(&payload).unwrap(), now).expect("valid");
        assert_eq!(items.len(), 3);
        let by_id: HashMap<&str, AgentVisibility> = items
            .iter()
            .map(|i| (i.id.as_str(), i.agent_visibility))
            .collect();
        assert_eq!(by_id.get("vault-sync:pub-1"), Some(&AgentVisibility::Default));
        assert_eq!(by_id.get("vault-sync:hid-1"), Some(&AgentVisibility::Hidden));
        assert_eq!(
            by_id.get("vault-sync:red-1"),
            Some(&AgentVisibility::Redacted)
        );
    }

    #[test]
    fn kqueue_watcher_detects_atomic_provider_rename_with_debounce() {
        use std::sync::atomic::AtomicUsize;

        let dir = unique_temp_dir("kqueue");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        spawn_kqueue_watcher_thread(dir.clone(), Arc::new(move || {
            hits_cb.fetch_add(1, Ordering::SeqCst);
        }));

        // Allow watcher thread to register kevent before writing
        std::thread::sleep(Duration::from_millis(60));

        // Simulate rapid atomic writes; 120ms debounce should coalesce into a single callback
        let tmp1 = dir.join(".demo.json.tmp.1");
        let dst = dir.join("demo.json");
        fs::write(&tmp1, b"{}").unwrap();
        fs::rename(&tmp1, &dst).unwrap();
        let tmp2 = dir.join(".demo.json.tmp.2");
        fs::write(&tmp2, b"{\"ok\":true}").unwrap();
        fs::rename(&tmp2, &dst).unwrap();

        let deadline = Instant::now() + Duration::from_millis(1500);
        while hits.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }

        let count = hits.load(Ordering::SeqCst);
        assert!(count >= 1, "expected kqueue watcher to trigger callback");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hybrid_activity_ranking_supports_stemming_identifiers_kana_romaji_acronyms_and_typos() {
        let now = 1_750_000_000u64;
        let frec = FrecencyStore::default();

        let mut port_tab = sample_activity(
            "tab:safari:1:1",
            "browser-tabs",
            "tab",
            "Local Port Forwarding Guide",
            ActivityStatus::Idle,
            now - 30,
        );
        port_tab.badge = "Safari".to_string();
        port_tab.subtitle = "https://docs.example.com/port-forwarding".to_string();
        port_tab.keywords = vec!["safari".to_string(), "browser".to_string(), "network".to_string()];

        let mut camel_item = sample_activity(
            "agentmixer:dock-1",
            "agentmixer",
            "amx",
            "fix dockResetHandler crash",
            ActivityStatus::Active,
            now - 15,
        );
        camel_item.badge = "AgentMixer".to_string();
        camel_item.subtitle = "branch: fix/dock_reset_ui".to_string();
        camel_item.keywords = vec!["agentmixer".to_string(), "amx".to_string()];

        let mut jp_item = sample_activity(
            "app-windows:clip",
            "app-windows",
            "win",
            "クリップボード履歴メモ",
            ActivityStatus::Idle,
            now - 20,
        );
        jp_item.badge = "Notes".to_string();
        jp_item.subtitle = "Notes — Window".to_string();
        jp_item.keywords = vec!["notes".to_string(), "クリップボード".to_string()];

        let mut crm_item = sample_activity(
            "agentmixer:crm-1",
            "agentmixer",
            "amx",
            "Colab Runtime Manager",
            ActivityStatus::Idle,
            now - 25,
        );
        crm_item.badge = "AgentMixer".to_string();
        crm_item.subtitle = "gpu runtime session".to_string();

        let mut safari_win = sample_activity(
            "app-windows:safari",
            "app-windows",
            "win",
            "Safari",
            ActivityStatus::Idle,
            now - 40,
        );
        safari_win.badge = "Safari".to_string();

        let mut slack_win = sample_activity(
            "app-windows:slack",
            "app-windows",
            "win",
            "Slack",
            ActivityStatus::Active,
            now - 5,
        );
        slack_win.badge = "Slack".to_string();

        let mut docker_item = sample_activity(
            "agentmixer:docker-1",
            "agentmixer",
            "amx",
            "inspect_docker_containers",
            ActivityStatus::Idle,
            now - 50,
        );
        docker_item.badge = "AgentMixer".to_string();

        let items = vec![
            port_tab,
            camel_item,
            jp_item,
            crm_item,
            safari_win,
            slack_win,
            docker_item,
        ];

        // English stemming: "ports" matches "Port Forwarding"
        let h_ports = rank_activities_at(&items, "ports", &frec, 6, 10, now);
        assert_eq!(h_ports[0].item.id, "tab:safari:1:1");

        // camelCase / snake_case: "dock reset" and "dockReset" match dockResetHandler
        let h_camel1 = rank_activities_at(&items, "dock reset", &frec, 6, 10, now);
        assert_eq!(h_camel1[0].item.id, "agentmixer:dock-1");
        let h_camel2 = rank_activities_at(&items, "dockReset", &frec, 6, 10, now);
        assert_eq!(h_camel2[0].item.id, "agentmixer:dock-1");

        // Japanese Hiragana / Katakana / Romaji
        for q in ["くりっぷ", "kurippu", "クリップボード"] {
            let h_jp = rank_activities_at(&items, q, &frec, 6, 10, now);
            assert_eq!(
                h_jp[0].item.id, "app-windows:clip",
                "expected Japanese clipboard activity #1 for query '{q}'"
            );
        }

        // Short prefix: "sa" -> Safari over Slack
        let h_sa = rank_activities_at(&items, "sa", &frec, 6, 10, now);
        assert_eq!(h_sa[0].item.id, "app-windows:safari");

        // Acronym: "crm" -> Colab Runtime Manager
        let h_crm = rank_activities_at(&items, "crm", &frec, 6, 10, now);
        assert_eq!(h_crm[0].item.id, "agentmixer:crm-1");

        // Typo tolerance: "contaners" -> inspect_docker_containers (and "dockr" retrieves it too)
        let h_typo = rank_activities_at(&items, "contaners", &frec, 6, 10, now);
        assert_eq!(
            h_typo[0].item.id, "agentmixer:docker-1",
            "expected typo query 'contaners' to rank inspect_docker_containers #1"
        );
        let h_typo2 = rank_activities_at(&items, "dockr", &frec, 6, 10, now);
        assert!(
            h_typo2.iter().any(|r| r.item.id == "agentmixer:docker-1"),
            "expected typo query 'dockr' to retrieve docker activity, got {:?}",
            h_typo2.iter().map(|r| &r.item.id).collect::<Vec<_>>()
        );
    }
}
