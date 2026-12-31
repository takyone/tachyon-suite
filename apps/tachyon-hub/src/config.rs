use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticConfig {
    /// Disabled by default (0 MB overhead). Enable to blend local semantic similarity into search.
    #[serde(default)]
    pub enabled: bool,
    /// `"http"` (OpenAI-compatible `/v1/embeddings` e.g. llama-server / Ollama / air-slm)
    /// or `"apple_nl"` (macOS built-in NaturalLanguage.framework NLEmbedding).
    #[serde(default = "default_semantic_provider")]
    pub provider: String,
    /// Local embeddings endpoint URL when `provider == "http"`.
    #[serde(default = "default_semantic_endpoint")]
    pub endpoint: String,
    /// Model name sent in JSON body when `provider == "http"`.
    #[serde(default = "default_semantic_model")]
    pub model: String,
    /// Minimum cosine similarity (0.0..1.0) to boost/include a semantic match.
    #[serde(default = "default_semantic_min_score")]
    pub min_score: f32,
}

fn default_semantic_provider() -> String {
    "http".to_string()
}
fn default_semantic_endpoint() -> String {
    "http://127.0.0.1:8080/v1/embeddings".to_string()
}
fn default_semantic_model() -> String {
    "local".to_string()
}
fn default_semantic_min_score() -> f32 {
    0.45
}

impl Default for SemanticConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: default_semantic_provider(),
            endpoint: default_semantic_endpoint(),
            model: default_semantic_model(),
            min_score: default_semantic_min_score(),
        }
    }
}

pub fn default_excluded_domains() -> Vec<String> {
    vec![
        "1password".to_string(),
        "bitwarden".to_string(),
        "mail.proton".to_string(),
        "accounts.google".to_string(),
        "bank".to_string(),
    ]
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProfile {
    pub name: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub icon_path: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub allow_native_tools: bool,
    #[serde(default = "default_true")]
    pub allow_gateway_tools: bool,
    #[serde(default)]
    pub allowed_mcp_jobs: Vec<String>,
}

#[allow(dead_code)]
impl AgentProfile {
    pub fn default_emoji_for(name: &str) -> &'static str {
        match name.trim().to_ascii_lowercase().as_str() {
            "antigravity" | "agy" => "🚀",
            "claude-code" | "claude" => "✴️",
            "codex" => "🧠",
            "cursor" => "⌘",
            "agentmixer" => "🎛",
            "default" => "🪶",
            _ => "🤖",
        }
    }

    pub fn effective_icon(&self) -> &str {
        if self.icon.trim().is_empty() {
            Self::default_emoji_for(&self.name)
        } else {
            self.icon.as_str()
        }
    }
}

#[allow(dead_code)]
pub fn default_agent_profiles() -> Vec<AgentProfile> {
    ["default", "antigravity", "claude-code", "codex"]
        .into_iter()
        .map(|name| AgentProfile {
            name: name.to_string(),
            icon: AgentProfile::default_emoji_for(name).to_string(),
            icon_path: None,
            enabled: true,
            allow_native_tools: true,
            allow_gateway_tools: true,
            allowed_mcp_jobs: Vec::new(),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentApiConfig {
    /// Local `0600` + `getpeereid` Unix socket enabled for read-only Activity, Tasks & Disk diagnostics.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Allow local Agent IPC/MCP clients to read Activity items (`list_activities`, `list_providers`).
    #[serde(default = "default_true")]
    pub allow_activity_read: bool,
    /// Allow local Agent IPC/MCP clients to read system tasks (`get_system_tasks`).
    #[serde(default = "default_true")]
    pub allow_tasks_read: bool,
    /// Allow local Agent IPC/MCP clients to run read-only disk diagnostics (`disk_*`).
    #[serde(default = "default_true")]
    pub allow_disk_diagnostics: bool,
    /// Opt-in: allow local Agent IPC/MCP clients to trigger focus actions (`focus_activity`).
    #[serde(default)]
    pub allow_focus_actions: bool,
    /// Opt-in: allow local Agent IPC/MCP clients to read clipboard history (`list_clipboard`).
    #[serde(default)]
    pub allow_clipboard_read: bool,
    /// Opt-in: allow local Agent IPC/MCP clients to read recent shots metadata (`list_recent_shots`).
    #[serde(default)]
    pub allow_shots_read: bool,
    /// Opt-in: allow local Agent IPC/MCP clients to list jobs, statuses, and logs.
    #[serde(default)]
    pub allow_jobs_read: bool,
    /// Opt-in: allow local Agent IPC/MCP clients to start/stop/restart/run/probe jobs.
    #[serde(default)]
    pub allow_jobs_control: bool,
    /// Respect `agent_visibility` metadata (hide Incognito/private windows and redact marked items).
    #[serde(default = "default_true", alias = "exclude_incognito_tabs")]
    pub respect_agent_visibility: bool,
    /// Opt-in: exclude all Safari tabs from MCP/IPC Activity responses.
    #[serde(default)]
    pub exclude_safari_tabs: bool,
    /// Include browser tab URLs in Activity responses (disable for titles only).
    #[serde(default = "default_true")]
    pub include_browser_urls: bool,
    /// Strip `?query` strings and `#fragments` from browser URLs returned to agents.
    #[serde(default = "default_true")]
    pub strip_url_query_params: bool,
    /// Redact API keys, bearer tokens, and PEM private keys before sending text to agents.
    #[serde(default = "default_true")]
    pub redact_secrets: bool,
    /// Case-insensitive domain / keyword substrings excluded from agent Activity responses.
    #[serde(default = "default_excluded_domains")]
    pub excluded_domains: Vec<String>,
    /// Opt-in: enable the unified MCP Gateway (fail-closed by default until user toggles ON).
    #[serde(default)]
    pub gateway_enabled: bool,
    /// Decoupled agent pairing profiles governing native tools, gateway tools, and MCP allowlists.
    #[serde(default = "default_agent_profiles")]
    pub agent_profiles: Vec<AgentProfile>,
}

impl Default for AgentApiConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_activity_read: true,
            allow_tasks_read: true,
            allow_disk_diagnostics: true,
            allow_focus_actions: false,
            allow_clipboard_read: false,
            allow_shots_read: false,
            allow_jobs_read: false,
            allow_jobs_control: false,
            respect_agent_visibility: true,
            exclude_safari_tabs: false,
            include_browser_urls: true,
            strip_url_query_params: true,
            redact_secrets: true,
            excluded_domains: default_excluded_domains(),
            gateway_enabled: false,
            agent_profiles: default_agent_profiles(),
        }
    }
}

#[allow(dead_code)]
impl AgentApiConfig {
    /// Resolve an agent pairing profile by trimmed lowercase name.
    ///
    /// - `None` or blank defaults to `"default"`.
    /// - Explicit unknown profile names fail closed (`None`).
    pub fn resolve_profile(&self, name: Option<&str>) -> Option<AgentProfile> {
        let target = match name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => n.to_ascii_lowercase(),
            None => "default".to_string(),
        };
        self.agent_profiles
            .iter()
            .find(|p| p.name.trim().to_ascii_lowercase() == target)
            .cloned()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeatherHubConfig {
    /// Global shortcut for Launcher palette: `"option+space"` (default) or `"cmd+space"`.
    #[serde(default = "default_launcher_hotkey")]
    pub launcher_hotkey: String,
    /// Global shortcut for Quick Clipboard & Shots Drawer: `"cmd+shift+v"` (default) or `"option+v"`.
    #[serde(default = "default_clipboard_hotkey")]
    pub clipboard_hotkey: String,
    /// Global shortcut for Task Manager (`⌃⇧⎋` by default).
    #[serde(default = "default_task_manager_hotkey")]
    pub task_manager_hotkey: String,
    /// Global shortcut for ephemeral area screenshot capture (`⇧⌘2` by default).
    #[serde(default = "default_screenshot_hotkey")]
    pub screenshot_hotkey: String,
    /// Enable global window snapping hotkeys (`⌃⌥←/→/↑/↓/↩/C/⌫/U/I/J/K`).
    #[serde(default = "default_true")]
    pub enable_window_hotkeys: bool,
    /// Direct paste (`⌘V`) when pressing Return in Clipboard Drawer (otherwise copy only).
    #[serde(default = "default_true")]
    pub clipboard_auto_paste: bool,
    /// Maximum unpinned items kept in clipboard history.
    #[serde(default = "default_clipboard_limit")]
    pub clipboard_max_items: usize,
    /// Auto-delete unpinned temporary screenshots & recordings after this many hours (default: 24 = 1d).
    #[serde(default = "default_screenshot_retention_hours")]
    pub screenshot_retention_hours: u32,
    /// Maximum unpinned temporary screenshots kept in the ephemeral vault.
    #[serde(default = "default_screenshot_max_items")]
    pub screenshot_max_items: usize,
    /// Opt-in: redirect macOS native `⌘⇧5` / `⌘⇧4` / `⌘⇧3` screenshots & recordings into FeatherHub.
    #[serde(default)]
    pub capture_macos_handoff: bool,
    /// Opt-in: automatically run offline Apple Vision OCR when opening the Screenshot Editor (default: false).
    #[serde(default)]
    pub auto_ocr_shots: bool,
    /// Extra script directories (supports standard `@raycast.*` / `@featherhub.*` metadata headers and plain executable scripts).
    #[serde(default)]
    pub script_dirs: Vec<String>,
    /// Optional local semantic embeddings boost (off by default).
    #[serde(default)]
    pub semantic: SemanticConfig,
    /// Local Agent IPC/MCP Unix socket settings (read-only enabled by default; sensitive ops opt-in).
    #[serde(default)]
    pub agent_api: AgentApiConfig,
    /// Opt-in allowlist of external provider IDs permitted to execute `exec` actions (empty by default).
    #[serde(default)]
    pub allowed_exec_providers: Vec<String>,
    /// Custom Launcher category tab order (`All` stays pinned first; empty uses default order).
    #[serde(default)]
    pub tab_order: Vec<String>,
}

fn default_launcher_hotkey() -> String {
    "option+space".to_string()
}
fn default_clipboard_hotkey() -> String {
    "cmd+shift+v".to_string()
}
fn default_task_manager_hotkey() -> String {
    "ctrl+shift+escape".to_string()
}
fn default_screenshot_hotkey() -> String {
    "cmd+shift+2".to_string()
}
fn default_true() -> bool {
    true
}
fn default_clipboard_limit() -> usize {
    150
}
fn default_screenshot_retention_hours() -> u32 {
    24
}
fn default_screenshot_max_items() -> usize {
    80
}

pub fn cycle_retention_hours(current: u32) -> u32 {
    match current {
        0..=6 => 24,
        7..=24 => 72,
        25..=72 => 168,
        73..=168 => 720,
        _ => 6,
    }
}

pub fn format_retention_label(hours: u32) -> String {
    let h = hours.max(1);
    if h < 24 {
        format!("{h}h")
    } else {
        format!("{}d", h / 24)
    }
}

impl Default for FeatherHubConfig {
    fn default() -> Self {
        Self {
            launcher_hotkey: default_launcher_hotkey(),
            clipboard_hotkey: default_clipboard_hotkey(),
            task_manager_hotkey: default_task_manager_hotkey(),
            screenshot_hotkey: default_screenshot_hotkey(),
            enable_window_hotkeys: true,
            clipboard_auto_paste: true,
            clipboard_max_items: default_clipboard_limit(),
            screenshot_retention_hours: default_screenshot_retention_hours(),
            screenshot_max_items: default_screenshot_max_items(),
            capture_macos_handoff: false,
            auto_ocr_shots: false,
            script_dirs: Vec::new(),
            semantic: SemanticConfig::default(),
            agent_api: AgentApiConfig::default(),
            allowed_exec_providers: Vec::new(),
            tab_order: Vec::new(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".config").join("feather-hub")
}

fn legacy_config_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".config").join("feather-cast")
}

/// Non-destructively migrate legacy `~/.config/feather-cast` data into `~/.config/feather-hub`
/// on first launch so existing users lose zero settings, frecency, scripts, providers, or media.
fn migrate_legacy_config_dir(legacy_dir: &Path, new_dir: &Path) {
    if new_dir.exists() {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(legacy_dir) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return;
    }
    if fs::create_dir_all(new_dir).is_err() {
        return;
    }

    for file_name in [
        "config.json",
        "frecency.json",
        "clipboard.json",
        "shots.json",
    ] {
        let src = legacy_dir.join(file_name);
        let dst = new_dir.join(file_name);
        copy_regular_file_if_exists(&src, &dst);
    }

    for sub_name in ["scripts", "providers", "shots", "clipboard_images"] {
        let src = legacy_dir.join(sub_name);
        let dst = new_dir.join(sub_name);
        copy_dir_tree_no_symlinks(&src, &dst);
    }
}

fn copy_regular_file_if_exists(src: &Path, dst: &Path) {
    let Ok(meta) = fs::symlink_metadata(src) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return;
    }
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::copy(src, dst);
}

fn copy_dir_tree_no_symlinks(src: &Path, dst: &Path) {
    let Ok(meta) = fs::symlink_metadata(src) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return;
    }
    if fs::create_dir_all(dst).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for entry in entries.flatten() {
        let src_path = entry.path();
        let Ok(ent_meta) = fs::symlink_metadata(&src_path) else {
            continue;
        };
        if ent_meta.file_type().is_symlink() {
            continue;
        }
        let dst_path = dst.join(entry.file_name());
        if ent_meta.file_type().is_dir() {
            copy_dir_tree_no_symlinks(&src_path, &dst_path);
        } else if ent_meta.file_type().is_file() {
            let _ = fs::copy(&src_path, &dst_path);
        }
    }
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn clipboard_dir() -> PathBuf {
    config_dir().join("clipboard_images")
}

pub fn clipboard_store_path() -> PathBuf {
    config_dir().join("clipboard.json")
}

pub fn shots_dir() -> PathBuf {
    config_dir().join("shots")
}

pub fn shots_store_path() -> PathBuf {
    config_dir().join("shots.json")
}

/// Declarative Jobs registry store (`~/.config/feather-hub/jobs.json`).
#[allow(dead_code)]
pub fn jobs_store_path() -> PathBuf {
    config_dir().join("jobs.json")
}

/// Managed job log directory (`~/Library/Application Support/FeatherHub/job_logs`).
#[allow(dead_code)]
pub fn job_logs_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("FeatherHub")
        .join("job_logs")
}

/// Standard non-dot inbox folder for macOS native `⌘⇧5` / `⌘⇧4` / `⌘⇧3` handoff.
pub fn capture_inbox_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("FeatherHub")
        .join("Inbox")
}

pub fn frecency_path() -> PathBuf {
    config_dir().join("frecency.json")
}

pub fn embeddings_cache_path() -> PathBuf {
    config_dir().join("embeddings_cache.json")
}

/// Directory for external Activity Provider JSON snapshots (`~/.config/feather-hub/providers`).
#[allow(dead_code)]
pub fn providers_dir() -> PathBuf {
    config_dir().join("providers")
}

/// Local Unix domain socket path for FeatherHub's Agent IPC/MCP server
/// (`~/Library/Application Support/FeatherHub/ipc.sock`).
#[allow(dead_code)]
pub fn ipc_socket_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("FeatherHub")
        .join("ipc.sock")
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(raw)
    }
}

impl FeatherHubConfig {
    pub fn load() -> Self {
        let dir = config_dir();
        if !dir.exists() {
            migrate_legacy_config_dir(&legacy_config_dir(), &dir);
        }
        let _ = fs::create_dir_all(&dir);
        let path = config_path();
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<Self>(&text) {
                return cfg;
            }
        }
        let cfg = Self::default();
        cfg.save();
        cfg
    }

    pub fn save(&self) {
        let dir = config_dir();
        let _ = fs::create_dir_all(&dir);
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(config_path(), json);
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FrecencyEntry {
    pub count: u32,
    pub last_used_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FrecencyStore {
    pub entries: HashMap<String, FrecencyEntry>,
}

impl FrecencyStore {
    pub fn load() -> Self {
        fs::read_to_string(frecency_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = fs::create_dir_all(config_dir());
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(frecency_path(), json);
        }
    }

    pub fn record(&mut self, item_id: &str) {
        let now = now_unix();
        let e = self.entries.entry(item_id.to_string()).or_default();
        e.count = e.count.saturating_add(1);
        e.last_used_unix = now;
        self.save();
    }

    /// Compute a smooth frecency boost (0..320) combining launch count and recency decay.
    pub fn boost(&self, item_id: &str) -> i32 {
        let Some(e) = self.entries.get(item_id) else {
            return 0;
        };
        let age_hours = now_unix().saturating_sub(e.last_used_unix) / 3600;
        let recency = if age_hours < 4 {
            140
        } else if age_hours < 24 {
            95
        } else if age_hours < 24 * 7 {
            55
        } else {
            20
        };
        let freq = ((e.count as f64).ln_1p() * 55.0).round() as i32;
        (recency + freq).min(320)
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_config_deserializes_with_secure_agent_api_defaults() {
        let legacy_json = r#"{
            "launcher_hotkey": "option+space",
            "clipboard_hotkey": "cmd+shift+v",
            "task_manager_hotkey": "ctrl+shift+escape",
            "screenshot_hotkey": "cmd+shift+2",
            "enable_window_hotkeys": true,
            "clipboard_auto_paste": true,
            "clipboard_max_items": 150,
            "screenshot_retention_hours": 24,
            "screenshot_max_items": 80,
            "capture_macos_handoff": false,
            "script_dirs": [],
            "semantic": {
                "enabled": false,
                "provider": "http",
                "endpoint": "http://127.0.0.1:8080/v1/embeddings",
                "model": "local",
                "min_score": 0.45
            }
        }"#;

        let cfg: FeatherHubConfig =
            serde_json::from_str(legacy_json).expect("legacy config.json should deserialize");
        assert!(cfg.agent_api.enabled);
        assert!(cfg.agent_api.allow_activity_read);
        assert!(cfg.agent_api.allow_tasks_read);
        assert!(cfg.agent_api.allow_disk_diagnostics);
        assert!(!cfg.agent_api.allow_focus_actions);
        assert!(!cfg.agent_api.allow_clipboard_read);
        assert!(!cfg.agent_api.allow_shots_read);
        assert!(!cfg.agent_api.allow_jobs_read);
        assert!(!cfg.agent_api.allow_jobs_control);
        assert!(cfg.agent_api.respect_agent_visibility);
        assert!(!cfg.agent_api.exclude_safari_tabs);
        assert!(cfg.agent_api.include_browser_urls);
        assert!(cfg.agent_api.strip_url_query_params);
        assert!(cfg.agent_api.redact_secrets);
        assert_eq!(cfg.agent_api.excluded_domains, default_excluded_domains());
        assert!(!cfg.agent_api.gateway_enabled);
        assert_eq!(cfg.agent_api.agent_profiles, default_agent_profiles());
        assert!(cfg.allowed_exec_providers.is_empty());

        let partial_json = r#"{"agent_api": {"allow_focus_actions": true}, "allowed_exec_providers": ["agentmixer"]}"#;
        let partial: FeatherHubConfig =
            serde_json::from_str(partial_json).expect("partial config.json should deserialize");
        assert!(partial.agent_api.enabled);
        assert!(partial.agent_api.allow_activity_read);
        assert!(partial.agent_api.allow_tasks_read);
        assert!(partial.agent_api.allow_disk_diagnostics);
        assert!(partial.agent_api.allow_focus_actions);
        assert!(!partial.agent_api.allow_clipboard_read);
        assert!(!partial.agent_api.allow_shots_read);
        assert!(!partial.agent_api.allow_jobs_read);
        assert!(!partial.agent_api.allow_jobs_control);
        assert!(partial.agent_api.respect_agent_visibility);
        assert_eq!(partial.allowed_exec_providers, vec!["agentmixer"]);

        let disabled_json = r#"{"agent_api": {"enabled": false}}"#;
        let disabled: FeatherHubConfig =
            serde_json::from_str(disabled_json).expect("disabled agent_api should deserialize");
        assert!(!disabled.agent_api.enabled);
        assert!(!disabled.agent_api.allow_focus_actions);
        assert!(!disabled.agent_api.allow_clipboard_read);
        assert!(!disabled.agent_api.allow_shots_read);
        assert!(!disabled.agent_api.allow_jobs_read);
        assert!(!disabled.agent_api.allow_jobs_control);
    }

    #[test]
    fn agent_api_config_roundtrips_and_accepts_legacy_incognito_alias() {
        let custom = AgentApiConfig {
            enabled: true,
            allow_activity_read: false,
            allow_tasks_read: true,
            allow_disk_diagnostics: false,
            allow_focus_actions: true,
            allow_clipboard_read: true,
            allow_shots_read: true,
            allow_jobs_read: true,
            allow_jobs_control: true,
            respect_agent_visibility: false,
            exclude_safari_tabs: true,
            include_browser_urls: false,
            strip_url_query_params: false,
            redact_secrets: false,
            excluded_domains: vec!["internal.corp".to_string(), "payroll".to_string()],
            gateway_enabled: true,
            agent_profiles: vec![
                AgentProfile {
                    name: "default".to_string(),
                    icon: "🪶".to_string(),
                    icon_path: None,
                    enabled: true,
                    allow_native_tools: true,
                    allow_gateway_tools: true,
                    allowed_mcp_jobs: Vec::new(),
                },
                AgentProfile {
                    name: "codex".to_string(),
                    icon: "🧠".to_string(),
                    icon_path: Some("~/icons/codex.svg".to_string()),
                    enabled: true,
                    allow_native_tools: false,
                    allow_gateway_tools: true,
                    allowed_mcp_jobs: vec!["github-mcp".to_string()],
                },
            ],
        };
        let json = serde_json::to_string(&custom).expect("serialize AgentApiConfig");
        let parsed: AgentApiConfig =
            serde_json::from_str(&json).expect("deserialize AgentApiConfig");
        assert_eq!(parsed, custom);

        let alias_json = r#"{"exclude_incognito_tabs": false, "exclude_safari_tabs": true}"#;
        let aliased: AgentApiConfig =
            serde_json::from_str(alias_json).expect("deserialize alias");
        assert!(!aliased.respect_agent_visibility);
        assert!(aliased.exclude_safari_tabs);
        assert!(aliased.enabled);
        assert!(aliased.allow_activity_read);
        assert!(aliased.allow_tasks_read);
        assert!(aliased.allow_disk_diagnostics);
        assert!(!aliased.allow_jobs_read);
        assert!(!aliased.allow_jobs_control);
        assert!(!aliased.gateway_enabled);
        assert_eq!(aliased.agent_profiles, default_agent_profiles());
        assert_eq!(aliased.excluded_domains, default_excluded_domains());
    }

    #[test]
    fn agent_profiles_default_seed_and_fail_closed_resolution() {
        let cfg = AgentApiConfig::default();
        assert!(!cfg.gateway_enabled);
        let names: Vec<&str> = cfg.agent_profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["default", "antigravity", "claude-code", "codex"]);
        for p in &cfg.agent_profiles {
            assert!(p.enabled);
            assert!(p.allow_native_tools);
            assert!(p.allow_gateway_tools);
            assert!(p.allowed_mcp_jobs.is_empty());
        }

        // None / blank resolves "default"
        assert_eq!(
            cfg.resolve_profile(None).map(|p| p.name),
            Some("default".to_string())
        );
        assert_eq!(
            cfg.resolve_profile(Some("   ")).map(|p| p.name),
            Some("default".to_string())
        );

        // Case-insensitive + trimmed lookup
        assert_eq!(
            cfg.resolve_profile(Some("  Claude-Code  ")).map(|p| p.name),
            Some("claude-code".to_string())
        );
        assert_eq!(
            cfg.resolve_profile(Some("ANTIGRAVITY")).map(|p| p.name),
            Some("antigravity".to_string())
        );
        assert_eq!(
            cfg.resolve_profile(Some("codex")).map(|p| p.name),
            Some("codex".to_string())
        );

        // Explicit unknown profile fails closed (None)
        assert_eq!(cfg.resolve_profile(Some("rogue-agent")), None);

        // Missing "default" profile also fails closed
        let mut custom = cfg;
        custom.agent_profiles.retain(|p| p.name != "default");
        assert_eq!(custom.resolve_profile(None), None);
        assert!(custom.resolve_profile(Some("codex")).is_some());
    }

    #[test]
    fn providers_inbox_and_ipc_socket_paths_match_expected_locations() {
        let p_dir = providers_dir();
        assert_eq!(p_dir, config_dir().join("providers"));
        assert!(p_dir.ends_with(".config/feather-hub/providers"));

        let inbox = capture_inbox_dir();
        assert!(inbox.ends_with("Library/Application Support/FeatherHub/Inbox"));

        let sock = ipc_socket_path();
        assert!(sock.ends_with("Library/Application Support/FeatherHub/ipc.sock"));
    }

    #[test]
    fn migrates_legacy_feather_cast_config_without_data_loss() {
        use std::os::unix::fs::symlink;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "feather_hub_migrate_test_{}_{}",
            std::process::id(),
            nanos
        ));
        let legacy = root.join("feather-cast");
        let target = root.join("feather-hub");

        fs::create_dir_all(legacy.join("scripts")).unwrap();
        fs::create_dir_all(legacy.join("providers")).unwrap();
        fs::create_dir_all(legacy.join("shots")).unwrap();
        fs::create_dir_all(legacy.join("clipboard_images")).unwrap();

        fs::write(legacy.join("config.json"), r#"{"launcher_hotkey":"cmd+space"}"#).unwrap();
        fs::write(legacy.join("frecency.json"), r#"{"entries":{}}"#).unwrap();
        fs::write(legacy.join("clipboard.json"), r#"[]"#).unwrap();
        fs::write(legacy.join("shots.json"), r#"[]"#).unwrap();
        fs::write(legacy.join("scripts/hello.sh"), "#!/bin/sh\necho hi\n").unwrap();
        fs::write(legacy.join("providers/demo.json"), r#"{"ok":true}"#).unwrap();
        fs::write(legacy.join("shots/s1.png"), b"png-bytes").unwrap();
        fs::write(legacy.join("clipboard_images/c1.png"), b"img-bytes").unwrap();

        let outside = root.join("outside.txt");
        fs::write(&outside, b"secret").unwrap();
        symlink(&outside, legacy.join("scripts/evil_link.sh")).unwrap();

        migrate_legacy_config_dir(&legacy, &target);

        assert_eq!(
            fs::read_to_string(target.join("config.json")).unwrap(),
            r#"{"launcher_hotkey":"cmd+space"}"#
        );
        assert!(target.join("frecency.json").is_file());
        assert!(target.join("clipboard.json").is_file());
        assert!(target.join("shots.json").is_file());
        assert_eq!(
            fs::read_to_string(target.join("scripts/hello.sh")).unwrap(),
            "#!/bin/sh\necho hi\n"
        );
        assert!(target.join("providers/demo.json").is_file());
        assert_eq!(fs::read(target.join("shots/s1.png")).unwrap(), b"png-bytes");
        assert_eq!(
            fs::read(target.join("clipboard_images/c1.png")).unwrap(),
            b"img-bytes"
        );
        // Symlinks must NOT be copied during migration
        assert!(!target.join("scripts/evil_link.sh").exists());
        // Legacy dir remains intact (non-destructive copy)
        assert!(legacy.join("config.json").is_file());

        // Subsequent migration is a no-op once target exists
        fs::write(target.join("config.json"), r#"{"launcher_hotkey":"option+space"}"#).unwrap();
        migrate_legacy_config_dir(&legacy, &target);
        assert_eq!(
            fs::read_to_string(target.join("config.json")).unwrap(),
            r#"{"launcher_hotkey":"option+space"}"#
        );

        let _ = fs::remove_dir_all(&root);
    }
}
