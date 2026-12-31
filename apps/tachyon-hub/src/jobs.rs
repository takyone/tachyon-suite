//! Unified Jobs Registry, Process-Group Supervisor, Port Detector & In-App Cron Scheduler.
//!
//! Manages four unified declarative job kinds (`OneShot`, `Server`, `Mcp`, `Cron`) persisted
//! atomically in `~/.config/tachyon-hub/jobs.json`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::{
    expand_tilde, job_logs_dir, jobs_store_path as config_jobs_store_path, now_unix,
    services_dropin_dir, FeatherHubConfig,
};

#[allow(dead_code)]
pub const JOBS_STORE_VERSION: u32 = 1;
#[allow(dead_code)]
pub const SERVICE_DROPIN_SCHEMA_VERSION: &str = "tachyonhub.service/v1";
const MAX_DROPIN_SERVICE_FILE_BYTES: u64 = 512 * 1024;
#[allow(dead_code)]
pub const JOB_SECRET_KEYCHAIN_SERVICE: &str = "dev.takyone.tachyon-hub.job-secret";
const LEGACY_JOB_SECRET_KEYCHAIN_SERVICE: &str = "com.featherhub.job-secret";
const LOG_MAX_BYTES: u64 = 1_500_000;
const LOG_KEEP_BYTES: usize = 512 * 1024;
const STOP_GRACE_MS: u64 = 1_500;
const PORT_PROBE_TIMEOUT_MS: u64 = 50;

#[allow(dead_code)]
pub const CRON_PRESETS: &[(&str, &str)] = &[
    ("Every 5m", "*/5 * * * *"),
    ("Hourly", "0 * * * *"),
    ("Daily 09:00", "0 9 * * *"),
    ("Weekdays 09:00", "0 9 * * 1-5"),
    ("Weekly Mon 09:00", "0 9 * * 1"),
];

// ============================================================================
// Core Data Model
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    #[serde(alias = "OneShot")]
    OneShot,
    #[serde(alias = "Server")]
    Server,
    #[serde(alias = "Mcp")]
    Mcp,
    #[serde(alias = "Cron")]
    Cron,
}

#[allow(dead_code)]
impl JobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            JobKind::OneShot => "one_shot",
            JobKind::Server => "server",
            JobKind::Mcp => "mcp",
            JobKind::Cron => "cron",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            JobKind::OneShot => "One-Shot",
            JobKind::Server => "Server",
            JobKind::Mcp => "MCP",
            JobKind::Cron => "Cron",
        }
    }

    pub fn default_icon(self) -> &'static str {
        match self {
            JobKind::OneShot => "⚡",
            JobKind::Server => "🚀",
            JobKind::Mcp => "🔌",
            JobKind::Cron => "⏰",
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    #[serde(alias = "Stdio")]
    Stdio,
    #[serde(alias = "LoopbackHttp")]
    LoopbackHttp,
}

#[allow(dead_code)]
impl McpTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            McpTransport::Stdio => "stdio",
            McpTransport::LoopbackHttp => "loopback_http",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            McpTransport::Stdio => "Stdio",
            McpTransport::LoopbackHttp => "Loopback HTTP",
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayExposeMode {
    #[default]
    #[serde(alias = "Off")]
    Off,
    #[serde(alias = "Lazy")]
    Lazy,
    #[serde(alias = "Direct")]
    Direct,
}

#[allow(dead_code)]
impl GatewayExposeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            GatewayExposeMode::Off => "off",
            GatewayExposeMode::Lazy => "lazy",
            GatewayExposeMode::Direct => "direct",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            GatewayExposeMode::Off => "Off",
            GatewayExposeMode::Lazy => "Lazy (Search)",
            GatewayExposeMode::Direct => "Direct (tools/list)",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "lazy" | "search" => GatewayExposeMode::Lazy,
            "direct" | "tools" | "expose" => GatewayExposeMode::Direct,
            _ => GatewayExposeMode::Off,
        }
    }
}

#[allow(dead_code)]
pub const DEFAULT_VIRTUAL_ADAPTER_TIMEOUT_MS: u64 = 30_000;
#[allow(dead_code)]
pub const MIN_VIRTUAL_ADAPTER_TIMEOUT_MS: u64 = 1_000;
#[allow(dead_code)]
pub const MAX_VIRTUAL_ADAPTER_TIMEOUT_MS: u64 = 1_800_000;
#[allow(dead_code)]
pub const DEFAULT_VIRTUAL_ENV_PREFIX: &str = "FH_ARG_";

const FORBIDDEN_VIRTUAL_ENV_EXACT: &[&str] = &[
    "PATH",
    "HOME",
    "SHELL",
    "USER",
    "IFS",
    "ENV",
    "BASH_ENV",
    "ZDOTDIR",
];

const FORBIDDEN_VIRTUAL_ENV_PREFIXES: &[&str] = &["DYLD_", "LD_", "SSL_"];
const FORBIDDEN_VIRTUAL_ARG_KEY_PREFIXES: &[&str] = &["DYLD_", "LD_"];

fn default_http_get() -> String {
    "GET".to_string()
}

fn default_env_prefix() -> String {
    DEFAULT_VIRTUAL_ENV_PREFIX.to_string()
}

fn default_adapter_timeout_ms() -> u64 {
    DEFAULT_VIRTUAL_ADAPTER_TIMEOUT_MS
}

fn deserialize_adapter_timeout_ms<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = u64::deserialize(deserializer)?;
    Ok(raw.clamp(MIN_VIRTUAL_ADAPTER_TIMEOUT_MS, MAX_VIRTUAL_ADAPTER_TIMEOUT_MS))
}

fn default_true() -> bool {
    true
}

/// Argument passing strategy when exposing a `OneShot` / `Cron` job as a Virtual MCP tool.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualArgMode {
    #[default]
    Argv,
    StdinJson,
    Env,
}

#[allow(dead_code)]
impl VirtualArgMode {
    pub fn as_str(self) -> &'static str {
        match self {
            VirtualArgMode::Argv => "argv",
            VirtualArgMode::StdinJson => "stdin_json",
            VirtualArgMode::Env => "env",
        }
    }
}

/// HTTP body encoding strategy for a templated loopback Virtual MCP HTTP tool.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualHttpBodyMode {
    #[default]
    None,
    Json,
}

#[allow(dead_code)]
impl VirtualHttpBodyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            VirtualHttpBodyMode::None => "none",
            VirtualHttpBodyMode::Json => "json",
        }
    }
}

/// MCP ToolAnnotations hints attached to a Virtual MCP tool (camelCase JSON wire format).
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VirtualToolAnnotations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

#[allow(dead_code)]
impl VirtualToolAnnotations {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.read_only_hint.is_none()
            && self.destructive_hint.is_none()
            && self.idempotent_hint.is_none()
            && self.open_world_hint.is_none()
    }
}

/// Declarative templated loopback HTTP tool mapped onto a `Server` job's local port.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualHttpToolSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_http_get")]
    pub method: String,
    pub path_template: String,
    #[serde(default)]
    pub query_params: Vec<String>,
    #[serde(default)]
    pub body_mode: VirtualHttpBodyMode,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub input_schema: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<VirtualToolAnnotations>,
}

/// Opt-in, fail-closed Virtual MCP Service Adapter configuration for non-MCP jobs
/// (`OneShot`, `Server`, `Cron`).
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VirtualMcpAdapterConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub arg_mode: VirtualArgMode,
    #[serde(default = "default_env_prefix")]
    pub env_prefix: String,
    #[serde(default)]
    pub input_schema: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<VirtualToolAnnotations>,
    #[serde(
        default = "default_adapter_timeout_ms",
        deserialize_with = "deserialize_adapter_timeout_ms"
    )]
    pub timeout_ms: u64,
    #[serde(default = "default_true")]
    pub expose_http_presets: bool,
    #[serde(default)]
    pub http_tools: Vec<VirtualHttpToolSpec>,
    #[serde(default = "default_true")]
    pub expose_cron_status: bool,
    #[serde(default)]
    pub expose_cron_trigger: bool,
}

impl Default for VirtualMcpAdapterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            tool_name: None,
            arg_mode: VirtualArgMode::Argv,
            env_prefix: default_env_prefix(),
            input_schema: serde_json::Value::Null,
            output_schema: None,
            annotations: None,
            timeout_ms: default_adapter_timeout_ms(),
            expose_http_presets: true,
            http_tools: Vec::new(),
            expose_cron_status: true,
            expose_cron_trigger: false,
        }
    }
}

#[allow(dead_code)]
impl VirtualMcpAdapterConfig {
    pub fn effective_timeout_ms(&self) -> u64 {
        self.timeout_ms
            .clamp(MIN_VIRTUAL_ADAPTER_TIMEOUT_MS, MAX_VIRTUAL_ADAPTER_TIMEOUT_MS)
    }

    pub fn effective_tool_name(&self) -> String {
        match self
            .tool_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => JobDef::effective_virtual_tool_slug(raw),
            None => "run".to_string(),
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpPreset {
    pub name: String,
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDef {
    #[serde(default)]
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub icon_path: Option<String>,
    pub kind: JobKind,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: Vec<(String, String)>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub health_path: Option<String>,
    #[serde(default)]
    pub mcp_transport: Option<McpTransport>,
    #[serde(default)]
    pub mcp_endpoint_path: Option<String>,
    #[serde(default)]
    pub cron_expr: Option<String>,
    #[serde(default)]
    pub cron_enabled: bool,
    #[serde(default)]
    pub keep_alive_on_quit: bool,
    #[serde(default)]
    pub http_presets: Vec<HttpPreset>,
    #[serde(default)]
    pub gateway_expose: GatewayExposeMode,
    #[serde(default)]
    pub standby: bool,
    #[serde(default)]
    pub secret_env_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_adapter: Option<VirtualMcpAdapterConfig>,
}

#[allow(dead_code)]
impl JobDef {
    pub fn new_default(kind: JobKind, id: String, title: String) -> Self {
        Self {
            id,
            title,
            description: String::new(),
            icon: kind.default_icon().to_string(),
            icon_path: None,
            kind,
            command: String::new(),
            cwd: None,
            env: Vec::new(),
            port: None,
            health_path: (kind == JobKind::Server).then(|| "/".to_string()),
            mcp_transport: (kind == JobKind::Mcp).then_some(McpTransport::Stdio),
            mcp_endpoint_path: None,
            cron_expr: (kind == JobKind::Cron).then(|| "0 9 * * *".to_string()),
            cron_enabled: false,
            keep_alive_on_quit: false,
            http_presets: Vec::new(),
            gateway_expose: GatewayExposeMode::Off,
            standby: false,
            secret_env_keys: Vec::new(),
            mcp_adapter: None,
        }
    }

    /// Returns `true` iff this job is eligible to be surfaced by the MCP Gateway.
    ///
    /// Fail-closed invariant:
    /// - `JobKind::Mcp`: eligible whenever `gateway_expose != GatewayExposeMode::Off`.
    /// - `JobKind::OneShot | Server | Cron`: eligible ONLY when BOTH
    ///   `gateway_expose != GatewayExposeMode::Off` AND `mcp_adapter.enabled == true`.
    pub fn is_gateway_eligible(&self) -> bool {
        match self.kind {
            JobKind::Mcp => self.gateway_expose != GatewayExposeMode::Off,
            JobKind::OneShot | JobKind::Server | JobKind::Cron => {
                self.gateway_expose != GatewayExposeMode::Off
                    && self.mcp_adapter.as_ref().is_some_and(|a| a.enabled)
            }
        }
    }

    /// Returns `true` iff this job is a non-MCP job opted into the Virtual MCP Service Adapter.
    pub fn is_virtual_mcp(&self) -> bool {
        self.kind != JobKind::Mcp && self.is_gateway_eligible()
    }

    /// Deterministic lowercase `[a-z0-9_]` slugifier for `http_presets` / `tool_name`,
    /// guaranteed non-empty (falls back to `"run"`).
    pub fn effective_virtual_tool_slug(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len().min(64));
        let mut prev_sep = true;
        for ch in raw.chars() {
            if ch.is_ascii_alphanumeric() {
                out.push(ch.to_ascii_lowercase());
                prev_sep = false;
            } else if !prev_sep {
                out.push('_');
                prev_sep = true;
            }
            if out.len() >= 64 {
                break;
            }
        }
        let trimmed = out.trim_matches('_');
        if trimmed.is_empty() {
            "run".to_string()
        } else {
            trimmed.to_string()
        }
    }

    /// Build and validate a safe `UPPER_SNAKE` (`[A-Z0-9_]`) environment variable name for
    /// `VirtualArgMode::Env`.
    ///
    /// Strictly rejects `PATH`, `HOME`, `SHELL`, `USER`, `IFS`, `ENV`, `BASH_ENV`, `ZDOTDIR`,
    /// any `DYLD_*` / `LD_*` / `SSL_*`, and any key listed in `forbidden_keys` (such as Keychain
    /// `secret_env_keys`).
    pub fn validate_virtual_env_key(
        prefix: &str,
        raw_key: &str,
        forbidden_keys: &[String],
    ) -> Result<String, String> {
        if prefix.len() > 64 {
            return Err("Virtual env prefix exceeds 64 bytes".to_string());
        }
        if !prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(format!(
                "Invalid virtual env prefix '{prefix}': only [A-Za-z0-9_-] allowed"
            ));
        }

        if raw_key.is_empty() || raw_key.len() > 128 {
            return Err("Virtual env argument key must be 1..=128 bytes".to_string());
        }
        if !raw_key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(format!(
                "Invalid virtual env argument key '{raw_key}': only [A-Za-z0-9_-] allowed"
            ));
        }

        let norm_prefix: String = prefix
            .chars()
            .map(|c| if c == '-' { '_' } else { c.to_ascii_uppercase() })
            .collect();

        let mut norm_key = String::with_capacity(raw_key.len() + 8);
        let mut prev_char: Option<char> = None;
        for ch in raw_key.chars() {
            if ch == '-' || ch == '_' {
                norm_key.push('_');
            } else {
                if ch.is_ascii_uppercase()
                    && prev_char.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
                    && !norm_key.ends_with('_')
                {
                    norm_key.push('_');
                }
                norm_key.push(ch.to_ascii_uppercase());
            }
            prev_char = Some(ch);
        }

        if !norm_key.chars().any(|c| c.is_ascii_alphanumeric()) {
            return Err(format!(
                "Invalid virtual env argument key '{raw_key}': must contain alphanumeric characters"
            ));
        }

        let full_key = format!("{norm_prefix}{norm_key}");
        if full_key.is_empty() || full_key.len() > 128 {
            return Err(format!(
                "Virtual env key '{full_key}' exceeds maximum length (128 bytes)"
            ));
        }

        let mut chars = full_key.chars();
        let first_ok = chars
            .next()
            .is_some_and(|c| c.is_ascii_uppercase() || c == '_');
        let rest_ok = chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !first_ok || !rest_ok {
            return Err(format!(
                "Invalid virtual env key '{full_key}': must match [A-Z_][A-Z0-9_]*"
            ));
        }

        if FORBIDDEN_VIRTUAL_ENV_EXACT.contains(&full_key.as_str()) {
            return Err(format!(
                "Refusing forbidden virtual environment variable '{full_key}'"
            ));
        }
        if FORBIDDEN_VIRTUAL_ENV_PREFIXES
            .iter()
            .any(|p| full_key.starts_with(p))
            || FORBIDDEN_VIRTUAL_ARG_KEY_PREFIXES
                .iter()
                .any(|p| norm_key.starts_with(p))
        {
            return Err(format!(
                "Refusing forbidden dynamic-loader or TLS environment variable '{full_key}'"
            ));
        }
        for forbidden in forbidden_keys {
            let trimmed = forbidden.trim();
            if trimmed.is_empty() {
                continue;
            }
            if full_key.eq_ignore_ascii_case(trimmed) || norm_key.eq_ignore_ascii_case(trimmed) {
                return Err(format!(
                    "Refusing to override protected secret environment variable '{trimmed}'"
                ));
            }
        }

        Ok(full_key)
    }

    pub fn effective_icon(&self) -> &str {
        if self.icon.trim().is_empty() {
            self.kind.default_icon()
        } else {
            self.icon.as_str()
        }
    }

    pub fn effective_health_path(&self) -> &str {
        self.health_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("/")
    }

    pub fn effective_mcp_transport(&self) -> McpTransport {
        self.mcp_transport.unwrap_or(McpTransport::Stdio)
    }

    pub fn effective_mcp_endpoint_path(&self) -> &str {
        self.mcp_endpoint_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("/mcp")
    }

    pub fn resolved_cwd(&self) -> Option<PathBuf> {
        let raw = self.cwd.as_deref()?.trim();
        if raw.is_empty() {
            return None;
        }
        if raw == "~" {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            return Some(PathBuf::from(home));
        }
        Some(expand_tilde(raw))
    }
}

// ============================================================================
// Persistence (`~/.config/tachyon-hub/jobs.json`, versioned, atomic 0600)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JobsStoreFile {
    version: u32,
    #[serde(default)]
    jobs: Vec<JobDef>,
}

#[allow(dead_code)]
pub fn jobs_store_path() -> PathBuf {
    config_jobs_store_path()
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct ServicesDropInReport {
    pub jobs: Vec<JobDef>,
    pub dropin_ids: HashSet<String>,
    pub files_loaded: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ServicesDropInBundle {
    #[serde(default, alias = "jobs")]
    services: Vec<JobDef>,
}

fn validate_dropin_job(job: &JobDef) -> Result<(), String> {
    if job.id.trim().is_empty() {
        return Err("missing non-empty `id`".into());
    }
    if job.title.trim().is_empty() {
        return Err(format!("service '{}' is missing non-empty `title`", job.id));
    }
    if job.command.trim().is_empty() {
        return Err(format!("service '{}' is missing non-empty `command`", job.id));
    }
    Ok(())
}

/// Load and validate all regular `*.json` drop-in service files in `dir` in deterministic
/// lexicographical order. Rejects symlinks and files larger than 512 KiB.
#[allow(dead_code)]
pub fn load_services_dropin_dir(dir: &Path) -> ServicesDropInReport {
    let mut report = ServicesDropInReport::default();
    let Ok(dir_meta) = fs::symlink_metadata(dir) else {
        return report;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
        report
            .errors
            .push(format!("{}: refusing symlinked or non-directory services.d", dir.display()));
        return report;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return report;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.') && n.ends_with(".json"))
        })
        .collect();
    paths.sort();

    for path in paths {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            report
                .errors
                .push(format!("{}: skipping symlink or non-regular file", path.display()));
            continue;
        }
        if meta.len() > MAX_DROPIN_SERVICE_FILE_BYTES {
            report.errors.push(format!(
                "{}: exceeds {} byte drop-in limit",
                path.display(),
                MAX_DROPIN_SERVICE_FILE_BYTES
            ));
            continue;
        }
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                report.errors.push(format!("{}: read error: {e}", path.display()));
                continue;
            }
        };

        let parsed: Result<Vec<JobDef>, String> =
            if let Ok(bundle) = serde_json::from_str::<ServicesDropInBundle>(&text) {
                Ok(bundle.services)
            } else if let Ok(single) = serde_json::from_str::<JobDef>(&text) {
                Ok(vec![single])
            } else if let Ok(list) = serde_json::from_str::<Vec<JobDef>>(&text) {
                Ok(list)
            } else {
                Err("expected a service object, `{ \"services\": [...] }` bundle, or array".into())
            };

        match parsed {
            Ok(items) => {
                let mut file_ok = true;
                for item in items {
                    if let Err(reason) = validate_dropin_job(&item) {
                        report.errors.push(format!("{}: {reason}", path.display()));
                        file_ok = false;
                        continue;
                    }
                    let id = item.id.clone();
                    if let Some(pos) = report.jobs.iter().position(|j| j.id == id) {
                        report.jobs[pos] = item;
                    } else {
                        report.jobs.push(item);
                    }
                    report.dropin_ids.insert(id);
                }
                if file_ok {
                    report.files_loaded += 1;
                }
            }
            Err(e) => {
                report.errors.push(format!("{}: {e}", path.display()));
            }
        }
    }

    report
}

/// Merge base `jobs.json` items with `services.d/*.json` drop-ins (drop-ins override by `id`).
#[allow(dead_code)]
pub fn merge_jobs_with_dropins(base: Vec<JobDef>, dropins: &[JobDef]) -> Vec<JobDef> {
    let mut merged = base;
    for item in dropins {
        if let Some(pos) = merged.iter().position(|j| j.id == item.id) {
            merged[pos] = item.clone();
        } else {
            merged.push(item.clone());
        }
    }
    merged
}

#[allow(dead_code)]
pub fn load_declarative_jobs() -> Vec<JobDef> {
    let base = load_declarative_jobs_from(&jobs_store_path());
    let dropins = load_services_dropin_dir(&services_dropin_dir());
    merge_jobs_with_dropins(base, &dropins.jobs)
}

#[allow(dead_code)]
pub fn load_declarative_jobs_from(path: &Path) -> Vec<JobDef> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    if let Ok(store) = serde_json::from_str::<JobsStoreFile>(&text) {
        return store.jobs;
    }
    // Tolerate bare array format if manually authored.
    serde_json::from_str::<Vec<JobDef>>(&text).unwrap_or_default()
}

/// Load all declarative jobs from `~/.config/tachyon-hub/jobs.json` merged with
/// drop-in files under `~/.config/tachyon-hub/services.d/*.json`.
#[allow(dead_code)]
pub fn load_all_jobs(_config: &FeatherHubConfig) -> Vec<JobDef> {
    load_declarative_jobs()
}

#[allow(dead_code)]
pub fn load_all_jobs_from_store(store_path: &Path) -> Vec<JobDef> {
    load_declarative_jobs_from(store_path)
}

/// Persist declarative jobs atomically with `0600` perms.
/// Unmodified services that originate strictly from `services.d/*.json` are kept out of
/// `jobs.json` so dotfile drop-ins stay cleanly separated and never duplicated.
#[allow(dead_code)]
pub fn save_declarative_jobs(jobs: &[JobDef]) -> Result<(), String> {
    let dropins = load_services_dropin_dir(&services_dropin_dir());
    if dropins.jobs.is_empty() {
        return save_declarative_jobs_to(&jobs_store_path(), jobs);
    }
    let existing_base_ids: HashSet<String> = load_declarative_jobs_from(&jobs_store_path())
        .into_iter()
        .map(|j| j.id)
        .collect();
    let dropin_by_id: HashMap<&str, &JobDef> = dropins
        .jobs
        .iter()
        .map(|j| (j.id.as_str(), j))
        .collect();

    let filtered: Vec<JobDef> = jobs
        .iter()
        .filter(|job| {
            if let Some(di) = dropin_by_id.get(job.id.as_str()) {
                // Keep in jobs.json only if user explicitly had it there or modified it away from drop-in.
                existing_base_ids.contains(&job.id) || *di != *job
            } else {
                true
            }
        })
        .cloned()
        .collect();
    save_declarative_jobs_to(&jobs_store_path(), &filtered)
}

#[allow(dead_code)]
pub fn save_declarative_jobs_to(path: &Path, jobs: &[JobDef]) -> Result<(), String> {
    let payload = JobsStoreFile {
        version: JOBS_STORE_VERSION,
        jobs: jobs.to_vec(),
    };
    let mut json = serde_json::to_string_pretty(&payload)
        .map_err(|e| format!("Failed to serialize jobs store: {e}"))?;
    json.push('\n');

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("Invalid jobs store path: {}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create jobs config dir {}: {e}", parent.display()))?;

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("jobs.json");
    let tmp_path = parent.join(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        nanos
    ));

    let write_result = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|e| format!("Failed to create temp jobs file {}: {e}", tmp_path.display()))?;
        f.write_all(json.as_bytes())
            .map_err(|e| format!("Failed to write temp jobs file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("Failed to sync temp jobs file: {e}"))?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("Failed to set 0600 permissions on temp jobs file: {e}"))?;
        fs::rename(&tmp_path, path)
            .map_err(|e| format!("Failed to atomically replace {}: {e}", path.display()))?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

#[allow(dead_code)]
pub fn upsert_job(job: JobDef) -> Result<Vec<JobDef>, String> {
    upsert_job_in(&jobs_store_path(), job)
}

#[allow(dead_code)]
pub fn upsert_job_in(store_path: &Path, mut job: JobDef) -> Result<Vec<JobDef>, String> {
    if job.title.trim().is_empty() {
        return Err("Job title must not be empty".to_string());
    }
    if job.command.trim().is_empty() {
        return Err("Job command must not be empty".to_string());
    }
    if job.port == Some(0) {
        return Err("Job port must be >= 1".to_string());
    }
    if job.kind == JobKind::Cron {
        if let Some(expr) = job
            .cron_expr
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            CronSchedule::parse(expr)?;
        }
    }
    if !job.secret_env_keys.is_empty() {
        let mut normalized_keys = Vec::with_capacity(job.secret_env_keys.len());
        for raw_key in &job.secret_env_keys {
            let key = raw_key.trim();
            if !is_valid_env_key(key) {
                return Err(format!(
                    "Invalid secret_env_keys entry '{raw_key}': must match [A-Za-z_][A-Za-z0-9_]*"
                ));
            }
            if !normalized_keys.iter().any(|k| k == key) {
                normalized_keys.push(key.to_string());
            }
        }
        job.secret_env_keys = normalized_keys;
    }

    let mut jobs = load_declarative_jobs_from(store_path);
    if job.id.trim().is_empty() {
        job.id = slugify_job_id(&job.title, &jobs);
    } else {
        job.id = job.id.trim().to_string();
    }

    if let Some(slot) = jobs.iter_mut().find(|j| j.id == job.id) {
        *slot = job;
    } else {
        jobs.push(job);
    }
    save_declarative_jobs_to(store_path, &jobs)?;
    Ok(jobs)
}

#[allow(dead_code)]
pub fn delete_job(id: &str) -> Result<bool, String> {
    delete_job_in(&jobs_store_path(), id)
}

#[allow(dead_code)]
pub fn delete_job_in(store_path: &Path, id: &str) -> Result<bool, String> {
    let mut jobs = load_declarative_jobs_from(store_path);
    let before = jobs.len();
    jobs.retain(|j| j.id != id);
    let removed = jobs.len() != before;
    if removed {
        save_declarative_jobs_to(store_path, &jobs)?;
    }
    Ok(removed)
}

#[allow(dead_code)]
pub fn slugify_job_id(title: &str, existing: &[JobDef]) -> String {
    let raw: String = title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let collapsed = raw
        .trim_matches('-')
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let base = if collapsed.is_empty() {
        "job".to_string()
    } else {
        collapsed.chars().take(48).collect()
    };

    let taken: HashSet<&str> = existing.iter().map(|j| j.id.as_str()).collect();
    if !taken.contains(base.as_str()) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}-{n}");
        if !taken.contains(candidate.as_str()) {
            return candidate;
        }
        n += 1;
    }
}

// ============================================================================
// In-App 5-Field Cron Engine
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub weekday_sun0: u32,
}

#[allow(dead_code)]
pub fn unix_to_local(ts: u64) -> Option<LocalDateTime> {
    let t = libc::time_t::try_from(ts).ok()?;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let res = unsafe { libc::localtime_r(&t, &mut tm) };
    if res.is_null() {
        return None;
    }
    Some(LocalDateTime {
        year: tm.tm_year + 1900,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
        weekday_sun0: tm.tm_wday as u32,
    })
}

#[allow(dead_code)]
pub fn format_local_timestamp(ts: u64) -> String {
    match unix_to_local(ts) {
        Some(dt) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
        ),
        None => ts.to_string(),
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: u64,
    hours: u32,
    days_of_month: u32,
    months: u16,
    days_of_week: u8,
    dom_is_wildcard: bool,
    dow_is_wildcard: bool,
}

fn parse_cron_field(
    field: &str,
    min: u32,
    max: u32,
    map_7_to_0: bool,
    field_name: &str,
) -> Result<u64, String> {
    if field.is_empty() {
        return Err(format!("Empty cron {field_name} field"));
    }
    let mut mask: u64 = 0;

    for part in field.split(',') {
        if part.is_empty() {
            return Err(format!("Empty list item in cron {field_name} field: '{field}'"));
        }
        let (base, step) = match part.split_once('/') {
            Some((b, s_str)) => {
                if s_str.contains('/') || s_str.is_empty() {
                    return Err(format!(
                        "Invalid step syntax in cron {field_name} field: '{part}'"
                    ));
                }
                let step: u32 = s_str.parse().map_err(|_| {
                    format!("Invalid step value '{s_str}' in cron {field_name} field")
                })?;
                if step == 0 {
                    return Err(format!(
                        "Step value must be >= 1 in cron {field_name} field: '{part}'"
                    ));
                }
                (b, Some(step))
            }
            None => (part, None),
        };

        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((a_str, b_str)) = base.split_once('-') {
            let a: u32 = a_str
                .parse()
                .map_err(|_| format!("Invalid range start '{a_str}' in cron {field_name}"))?;
            let b: u32 = b_str
                .parse()
                .map_err(|_| format!("Invalid range end '{b_str}' in cron {field_name}"))?;
            if a < min || a > max || b < min || b > max {
                return Err(format!(
                    "Range {a}-{b} out of bounds ({min}..={max}) in cron {field_name}"
                ));
            }
            if a > b {
                return Err(format!(
                    "Range start {a} exceeds end {b} in cron {field_name}"
                ));
            }
            (a, b)
        } else {
            let v: u32 = base
                .parse()
                .map_err(|_| format!("Invalid value '{base}' in cron {field_name}"))?;
            if v < min || v > max {
                return Err(format!(
                    "Value {v} out of bounds ({min}..={max}) in cron {field_name}"
                ));
            }
            if step.is_some() {
                (v, max)
            } else {
                (v, v)
            }
        };

        let step_val = step.unwrap_or(1) as usize;
        let mut cur = start;
        while cur <= end {
            let mapped = if map_7_to_0 && cur == 7 { 0 } else { cur };
            mask |= 1u64 << mapped;
            match cur.checked_add(step_val as u32) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }

    if mask == 0 {
        return Err(format!("Cron {field_name} field matches no values: '{field}'"));
    }
    Ok(mask)
}

#[allow(dead_code)]
impl CronSchedule {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let trimmed = expr.trim();
        if trimmed.is_empty() {
            return Err("Cron expression must not be empty".to_string());
        }
        let expanded = match trimmed.to_ascii_lowercase().as_str() {
            "@hourly" => "0 * * * *",
            "@daily" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            "@monthly" => "0 0 1 * *",
            "@yearly" | "@annually" => "0 0 1 1 *",
            _ => trimmed,
        };
        let fields: Vec<&str> = expanded.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "Cron expression must have 5 fields (min hour dom month dow), got {}: '{expr}'",
                fields.len()
            ));
        }

        let minutes = parse_cron_field(fields[0], 0, 59, false, "minute")?;
        let hours = parse_cron_field(fields[1], 0, 23, false, "hour")? as u32;
        let days_of_month = parse_cron_field(fields[2], 1, 31, false, "day-of-month")? as u32;
        let months = parse_cron_field(fields[3], 1, 12, false, "month")? as u16;
        let days_of_week = parse_cron_field(fields[4], 0, 7, true, "day-of-week")? as u8;

        Ok(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
            dom_is_wildcard: fields[2] == "*",
            dow_is_wildcard: fields[4] == "*",
        })
    }

    pub fn matches_local(
        &self,
        _year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        weekday_sun0: u32,
    ) -> bool {
        if minute > 59 || hour > 23 || !(1..=31).contains(&day) || !(1..=12).contains(&month) || weekday_sun0 > 6 {
            return false;
        }
        if (self.minutes & (1u64 << minute)) == 0 {
            return false;
        }
        if (self.hours & (1u32 << hour)) == 0 {
            return false;
        }
        if (self.months & (1u16 << month)) == 0 {
            return false;
        }
        self.matches_day(day, weekday_sun0)
    }

    fn matches_day(&self, day: u32, weekday_sun0: u32) -> bool {
        let dom_ok = (self.days_of_month & (1u32 << day)) != 0;
        let dow_ok = (self.days_of_week & (1u8 << weekday_sun0)) != 0;
        match (self.dom_is_wildcard, self.dow_is_wildcard) {
            (true, true) => true,
            (true, false) => dow_ok,
            (false, true) => dom_ok,
            (false, false) => dom_ok || dow_ok,
        }
    }

    /// Find the next matching local-time minute strictly after `now_unix`, up to 366 days ahead.
    pub fn next_run_local_from(&self, now_unix: u64) -> Option<u64> {
        let start = (now_unix / 60).saturating_add(1).saturating_mul(60);
        let limit = start.saturating_add(366u64 * 86_400);
        let mut candidate = start;

        while candidate <= limit {
            let dt = unix_to_local(candidate)?;
            let month_ok = (self.months & (1u16 << dt.month)) != 0;
            let day_ok = self.matches_day(dt.day, dt.weekday_sun0);

            if !month_ok || !day_ok {
                // DST-safe stepping: never skip across midnight.
                if dt.hour < 21 {
                    candidate = candidate.saturating_add(3_600);
                } else if dt.minute < 50 {
                    candidate = candidate.saturating_add(600);
                } else {
                    candidate = candidate.saturating_add(60);
                }
                continue;
            }

            if self.matches_local(
                dt.year,
                dt.month,
                dt.day,
                dt.hour,
                dt.minute,
                dt.weekday_sun0,
            ) {
                return Some(candidate);
            }

            candidate = candidate.saturating_add(60);
        }
        None
    }
}

// ============================================================================
// Runtime Status & Batched Port Detection
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobRunState {
    Stopped,
    RunningManaged { pid: u32, pgid: i32, started_at: u64 },
    RunningExternal { pid: Option<u32> },
    Failed { exit_code: i32, finished_at: u64 },
}

#[allow(dead_code)]
impl JobRunState {
    pub fn is_running(&self) -> bool {
        matches!(
            self,
            JobRunState::RunningManaged { .. } | JobRunState::RunningExternal { .. }
        )
    }

    pub fn pid(&self) -> Option<u32> {
        match *self {
            JobRunState::RunningManaged { pid, .. } => Some(pid),
            JobRunState::RunningExternal { pid } => pid,
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            JobRunState::Stopped => "Stopped",
            JobRunState::RunningManaged { .. } => "Running",
            JobRunState::RunningExternal { .. } => "External",
            JobRunState::Failed { .. } => "Failed",
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRuntimeStatus {
    pub id: String,
    pub state: JobRunState,
    pub port_listening: bool,
    pub last_run_at: Option<u64>,
    pub last_exit_code: Option<i32>,
    pub next_run_at: Option<u64>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortListenerInfo {
    pub pid: u32,
    pub uid: u32,
    pub name: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct JobRunOutput {
    pub success: bool,
    pub exit_code: i32,
    pub output: String,
}

/// Fast loopback TCP connect probe (`127.0.0.1` then `[::1]`, 50ms timeout each).
#[allow(dead_code)]
pub fn is_loopback_port_listening(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let timeout = Duration::from_millis(PORT_PROBE_TIMEOUT_MS);
    let v4 = SocketAddr::from(([127, 0, 0, 1], port));
    if TcpStream::connect_timeout(&v4, timeout).is_ok() {
        return true;
    }
    let v6 = SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port));
    TcpStream::connect_timeout(&v6, timeout).is_ok()
}

/// Parse `lsof -nP -iTCP -sTCP:LISTEN -F pn` output into a `port -> pid` map.
#[allow(dead_code)]
pub fn parse_lsof_listen_output(output: &str) -> HashMap<u16, u32> {
    let mut map = HashMap::new();
    let mut cur_pid: Option<u32> = None;

    for line in output.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            cur_pid = rest.trim().parse::<u32>().ok();
        } else if let Some(rest) = line.strip_prefix('n') {
            let Some(pid) = cur_pid else { continue };
            let trimmed = rest.trim();
            // Examples: "127.0.0.1:8080", "*:3000", "[::1]:5173", "[::]:8080"
            if let Some((_, port_str)) = trimmed.rsplit_once(':') {
                if let Ok(port) = port_str.parse::<u16>() {
                    if port > 0 {
                        map.entry(port).or_insert(pid);
                    }
                }
            }
        }
    }
    map
}

/// Single batched `lsof` query returning all listening TCP ports mapped to their listening PID.
#[allow(dead_code)]
pub fn scan_listening_tcp_ports() -> HashMap<u16, u32> {
    let Ok(out) = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pn"])
        .output()
    else {
        return HashMap::new();
    };
    if out.stdout.is_empty() {
        return HashMap::new();
    }
    parse_lsof_listen_output(&String::from_utf8_lossy(&out.stdout))
}

/// Inspect the external process currently listening on `port` (if any), including UID and short name
/// for policy verification.
#[allow(dead_code)]
pub fn detect_port_listener(port: u16) -> Option<PortListenerInfo> {
    if port == 0 {
        return None;
    }
    let pid = *scan_listening_tcp_ports().get(&port)?;
    inspect_process_uid_and_name(pid)
}

fn inspect_process_uid_and_name(pid: u32) -> Option<PortListenerInfo> {
    let out = Command::new("/bin/ps")
        .args(["-o", "uid=,comm=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    let mut parts = line.split_whitespace();
    let uid: u32 = parts.next()?.parse().ok()?;
    let comm = parts.collect::<Vec<_>>().join(" ");
    if comm.is_empty() {
        return None;
    }
    let short_name = Path::new(&comm)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&comm)
        .to_string();
    Some(PortListenerInfo {
        pid,
        uid,
        name: short_name,
    })
}

// ============================================================================
// Process-Group Supervisor, Log Manager & In-App Cron Scheduler
// ============================================================================

#[derive(Debug, Clone)]
struct ManagedProc {
    run_id: u64,
    pid: u32,
    pgid: i32,
    started_at: u64,
    stopping: bool,
}

#[derive(Debug, Default, Clone)]
struct JobRecord {
    managed: Option<ManagedProc>,
    last_state: Option<JobRunState>,
    last_run_at: Option<u64>,
    last_exit_code: Option<i32>,
}

struct SupervisorInner {
    next_run_id: u64,
    records: HashMap<String, JobRecord>,
    last_cron_minute: HashMap<String, u64>,
}

#[allow(dead_code)]
#[derive(Clone)]
pub struct JobSupervisor {
    log_dir: PathBuf,
    inner: Arc<Mutex<SupervisorInner>>,
}

impl Default for JobSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

/// Process-wide shared `JobSupervisor` so Launcher, Jobs Manager, Cron scheduler,
/// and local IPC / MCP server operate on the exact same managed process table.
#[allow(dead_code)]
pub fn shared_supervisor() -> &'static JobSupervisor {
    static SHARED: std::sync::OnceLock<JobSupervisor> = std::sync::OnceLock::new();
    SHARED.get_or_init(JobSupervisor::new)
}

fn fnv1a_64(input: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in input {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[allow(dead_code)]
pub fn safe_log_filename(job_id: &str) -> String {
    let mut clean = String::with_capacity(job_id.len().min(48));
    let mut needs_hash = job_id.is_empty() || job_id.len() > 48 || job_id == "." || job_id == "..";

    for ch in job_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            if clean.len() < 48 {
                clean.push(ch);
            } else {
                needs_hash = true;
            }
        } else {
            needs_hash = true;
            if clean.len() < 48 {
                clean.push('_');
            }
        }
    }

    let trimmed = clean.trim_matches('_');
    let prefix = if trimmed.is_empty() { "job" } else { trimmed };
    if needs_hash {
        format!("{prefix}-{:016x}.log", fnv1a_64(job_id.as_bytes()))
    } else {
        format!("{prefix}.log")
    }
}

fn ensure_secure_log_dir(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refusing to use symlink as job log directory: {}",
                    dir.display()
                ));
            }
            if !meta.file_type().is_dir() {
                return Err(format!(
                    "Job log path is not a directory: {}",
                    dir.display()
                ));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(dir)
                .map_err(|err| format!("Failed to create job log dir {}: {err}", dir.display()))?;
        }
        Err(e) => {
            return Err(format!(
                "Failed to inspect job log dir {}: {e}",
                dir.display()
            ));
        }
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|err| format!("Failed to set 0700 perms on job log dir: {err}"))?;
    Ok(())
}

fn cap_log_file_if_oversized(log_path: &Path) {
    let Ok(meta) = fs::metadata(log_path) else {
        return;
    };
    if meta.len() <= LOG_MAX_BYTES {
        return;
    }
    let Ok(mut f) = File::open(log_path) else {
        return;
    };
    let start = meta.len().saturating_sub(LOG_KEEP_BYTES as u64);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut buf = Vec::with_capacity(LOG_KEEP_BYTES + 64);
    if f.read_to_end(&mut buf).is_err() {
        return;
    }
    let slice = match buf.iter().position(|&b| b == b'\n') {
        Some(pos) if pos + 1 < buf.len() => &buf[pos + 1..],
        _ => &buf[..],
    };
    let mut out = Vec::with_capacity(slice.len() + 64);
    out.extend_from_slice(b"[... earlier log truncated ...]\n");
    out.extend_from_slice(slice);

    if let Ok(mut wf) = OpenOptions::new()
        .write(true)
        .truncate(true)
        .create(true)
        .mode(0o600)
        .open(log_path)
    {
        let _ = wf.write_all(&out);
        let _ = fs::set_permissions(log_path, fs::Permissions::from_mode(0o600));
    }
}

fn open_log_for_append(log_dir: &Path, log_path: &Path, header: Option<&str>) -> Result<File, String> {
    ensure_secure_log_dir(log_dir)?;
    cap_log_file_if_oversized(log_path);

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log_path)
        .map_err(|e| format!("Failed to open job log {}: {e}", log_path.display()))?;
    let _ = fs::set_permissions(log_path, fs::Permissions::from_mode(0o600));
    if let Some(h) = header {
        let _ = file.write_all(h.as_bytes());
        let _ = file.flush();
    }
    Ok(file)
}

// ============================================================================
// macOS Keychain Secret Storage (Zero Extra Crates, Stdin-Only Secret Passing)
// ============================================================================

/// Validate an environment variable key name (`[A-Za-z_][A-Za-z0-9_]*`).
#[allow(dead_code)]
pub fn is_valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn validate_secret_account(job_id: &str, key: &str) -> Result<String, String> {
    let jid = job_id.trim();
    if jid.is_empty()
        || jid.len() > 128
        || jid
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ':'))
    {
        return Err(format!("Invalid job_id for Keychain secret: '{job_id}'"));
    }
    if !is_valid_env_key(key) {
        return Err(format!(
            "Invalid secret environment variable key '{key}': must match [A-Za-z_][A-Za-z0-9_]*"
        ));
    }
    Ok(format!("{jid}:{key}"))
}

fn hex_encode_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn store_job_secret_in(
    job_id: &str,
    key: &str,
    value: &str,
    keychain: Option<&Path>,
) -> Result<(), String> {
    let account = validate_secret_account(job_id, key)?;
    if value.is_empty() {
        return Err("Secret value must not be empty".to_string());
    }
    if value.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(
            "Secret value must not contain NUL, newline, or control characters".to_string(),
        );
    }

    let hex_val = hex_encode_bytes(value.as_bytes());
    let mut cmd_line = format!(
        "add-generic-password -U -s {JOB_SECRET_KEYCHAIN_SERVICE} -a \"{account}\" -X {hex_val}"
    );
    if let Some(kc) = keychain {
        let kc_str = kc
            .to_str()
            .filter(|s| !s.contains('"') && !s.contains('\n') && !s.contains('\r'))
            .ok_or_else(|| "Invalid Keychain path".to_string())?;
        cmd_line.push_str(&format!(" \"{kc_str}\""));
    }
    cmd_line.push('\n');

    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn /usr/bin/security: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(cmd_line.as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("Failed writing command to /usr/bin/security: {e}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting on /usr/bin/security: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "Failed to store Keychain secret for '{account}' (security exited with {:?})",
            output.status.code()
        ));
    }
    Ok(())
}

fn load_job_secret_in(job_id: &str, key: &str, keychain: Option<&Path>) -> Option<String> {
    let account = validate_secret_account(job_id, key).ok()?;
    let mut cmd = Command::new("/usr/bin/security");
    cmd.args([
        "find-generic-password",
        "-s",
        JOB_SECRET_KEYCHAIN_SERVICE,
        "-a",
        &account,
        "-w",
    ]);
    if let Some(kc) = keychain {
        cmd.arg(kc);
    }
    let output = cmd.stdin(Stdio::null()).output().ok()?;
    if output.status.success() {
        let raw = String::from_utf8(output.stdout).ok()?;
        let trimmed = raw.trim_end_matches(&['\r', '\n'][..]);
        return Some(trimmed.to_string());
    }
    // Lossless fallback to legacy FeatherHub Keychain service so existing user secrets keep working.
    let mut legacy_cmd = Command::new("/usr/bin/security");
    legacy_cmd.args([
        "find-generic-password",
        "-s",
        LEGACY_JOB_SECRET_KEYCHAIN_SERVICE,
        "-a",
        &account,
        "-w",
    ]);
    if let Some(kc) = keychain {
        legacy_cmd.arg(kc);
    }
    let legacy_out = legacy_cmd.stdin(Stdio::null()).output().ok()?;
    if !legacy_out.status.success() {
        return None;
    }
    let raw = String::from_utf8(legacy_out.stdout).ok()?;
    let trimmed = raw.trim_end_matches(&['\r', '\n'][..]);
    Some(trimmed.to_string())
}

fn delete_job_secret_in(
    job_id: &str,
    key: &str,
    keychain: Option<&Path>,
) -> Result<(), String> {
    let account = validate_secret_account(job_id, key)?;
    let mut cmd = Command::new("/usr/bin/security");
    cmd.args([
        "delete-generic-password",
        "-s",
        JOB_SECRET_KEYCHAIN_SERVICE,
        "-a",
        &account,
    ]);
    if let Some(kc) = keychain {
        cmd.arg(kc);
    }
    let output = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Failed to execute /usr/bin/security: {e}"))?;
    // Exit code 44 is errSecItemNotFound -> treat delete as idempotent success.
    if output.status.success() || output.status.code() == Some(44) {
        return Ok(());
    }
    Err(format!(
        "Failed to delete Keychain secret for '{account}' (security exited with {:?})",
        output.status.code()
    ))
}

/// Store or update a job secret in macOS Keychain under service `"dev.takyone.tachyon-hub.job-secret"`,
/// account `"{job_id}:{key}"`. Uses `/usr/bin/security -i` over stdin with hex encoding so
/// the secret value NEVER appears in `ps` command-line arguments.
#[allow(dead_code)]
pub fn store_job_secret(job_id: &str, key: &str, value: &str) -> Result<(), String> {
    store_job_secret_in(job_id, key, value, None)
}

/// Load a job secret from macOS Keychain (`dev.takyone.tachyon-hub.job-secret`, with legacy fallback).
#[allow(dead_code)]
pub fn load_job_secret(job_id: &str, key: &str) -> Option<String> {
    load_job_secret_in(job_id, key, None)
}

/// Delete a job secret from macOS Keychain (`dev.takyone.tachyon-hub.job-secret`, account `"{job_id}:{key}"`).
#[allow(dead_code)]
pub fn delete_job_secret(job_id: &str, key: &str) -> Result<(), String> {
    delete_job_secret_in(job_id, key, None)
}

fn resolve_job_runtime_env_with_loader(
    job: &JobDef,
    loader: impl Fn(&str, &str) -> Option<String>,
) -> (Vec<(String, String)>, Vec<String>) {
    let mut merged: Vec<(String, String)> = Vec::with_capacity(job.env.len() + job.secret_env_keys.len());
    for (k, v) in &job.env {
        let key = k.trim();
        if !key.is_empty() {
            if let Some(existing) = merged.iter_mut().find(|(ek, _)| ek == key) {
                existing.1 = v.clone();
            } else {
                merged.push((key.to_string(), v.clone()));
            }
        }
    }

    let mut secret_values: Vec<String> = Vec::new();
    if job.secret_env_keys.is_empty() {
        return (merged, secret_values);
    }

    for raw_key in &job.secret_env_keys {
        let key = raw_key.trim();
        if !is_valid_env_key(key) {
            continue;
        }
        if let Some(val) = loader(&job.id, key) {
            if let Some(existing) = merged.iter_mut().find(|(ek, _)| ek == key) {
                existing.1 = val.clone();
            } else {
                merged.push((key.to_string(), val.clone()));
            }
            if val.chars().count() >= 6 && !secret_values.iter().any(|s| s == &val) {
                secret_values.push(val);
            }
        }
    }

    (merged, secret_values)
}

/// Resolve runtime environment variables for a job by merging `job.env` with macOS Keychain
/// secrets listed in `job.secret_env_keys` (never invokes Keychain when `secret_env_keys` is empty).
///
/// Returns `(merged_env, secret_values_for_redaction)` where `secret_values_for_redaction`
/// collects all non-empty loaded secret values with length >= 6 characters.
#[allow(dead_code)]
pub fn resolve_job_runtime_env(job: &JobDef) -> (Vec<(String, String)>, Vec<String>) {
    resolve_job_runtime_env_with_loader(job, load_job_secret)
}

#[allow(dead_code)]
pub fn build_job_command_with_env(
    job: &JobDef,
    extra_args: &[String],
    resolved_env: &[(String, String)],
) -> Result<Command, String> {
    let raw_cmd = job.command.trim();
    if raw_cmd.is_empty() {
        return Err(format!("Job '{}' has an empty command", job.title));
    }
    let mut cmd = Command::new("/bin/zsh");
    cmd.arg("-lc").arg(raw_cmd);
    if !extra_args.is_empty() {
        cmd.arg("tachyonhub-job");
        cmd.args(extra_args);
    }

    if let Some(dir) = job.resolved_cwd() {
        if !dir.is_dir() {
            return Err(format!("Working directory does not exist: {}", dir.display()));
        }
        cmd.current_dir(dir);
    }

    let base_path = std::env::var("PATH").unwrap_or_default();
    cmd.env(
        "PATH",
        format!("/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:{base_path}"),
    );
    for (k, v) in resolved_env {
        let key = k.trim();
        if !key.is_empty() {
            cmd.env(key, v);
        }
    }

    Ok(cmd)
}

#[allow(dead_code)]
pub fn build_job_command(job: &JobDef, extra_args: &[String]) -> Result<Command, String> {
    let (merged_env, _secrets) = resolve_job_runtime_env(job);
    build_job_command_with_env(job, extra_args, &merged_env)
}

fn is_pgid_alive(pgid: i32) -> bool {
    if pgid <= 1 {
        return false;
    }
    let rc = unsafe { libc::kill(-pgid, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

fn is_pid_alive(pid: i32) -> bool {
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

#[allow(dead_code)]
impl JobSupervisor {
    pub fn new() -> Self {
        Self::with_log_dir(job_logs_dir())
    }

    pub fn with_log_dir(log_dir: PathBuf) -> Self {
        Self {
            log_dir,
            inner: Arc::new(Mutex::new(SupervisorInner {
                next_run_id: 1,
                records: HashMap::new(),
                last_cron_minute: HashMap::new(),
            })),
        }
    }

    pub fn log_path(&self, job_id: &str) -> PathBuf {
        self.log_dir.join(safe_log_filename(job_id))
    }

    /// Start a managed job (`Server`/`Mcp`) or run a `OneShot`/`Cron` job asynchronously with
    /// process-group isolation (`setpgid(0, 0)`), capped log capture, and zero-polling wait thread.
    pub fn start_or_run_job(
        &self,
        job: &JobDef,
        extra_args: &[String],
    ) -> Result<JobRuntimeStatus, String> {
        {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rec) = guard.records.get(&job.id) {
                if let Some(ref m) = rec.managed {
                    if is_pgid_alive(m.pgid) {
                        if matches!(job.kind, JobKind::Server | JobKind::Mcp) {
                            return Ok(self.build_status_from_record(job, Some(rec), false, None, now_unix()));
                        }
                        return Err(format!("Job '{}' is already running (PID {})", job.title, m.pid));
                    }
                }
            }
        }

        let mut cmd = build_job_command(job, extra_args)?;
        let log_path = self.log_path(&job.id);
        let started_at = now_unix();
        let header = format!(
            "\n=== [{}] Started: {} ===\n",
            format_local_timestamp(started_at),
            job.command.trim()
        );
        let stdout_file = open_log_for_append(&self.log_dir, &log_path, Some(&header))?;
        let stderr_file = stdout_file
            .try_clone()
            .map_err(|e| format!("Failed to duplicate job log fd: {e}"))?;

        cmd.stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file));

        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn job '{}': {e}", job.title))?;
        let pid = child.id();
        let pgid = pid as i32;

        let (run_id, status) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let run_id = guard.next_run_id;
            guard.next_run_id = guard.next_run_id.saturating_add(1);

            let rec = guard.records.entry(job.id.clone()).or_default();
            rec.managed = Some(ManagedProc {
                run_id,
                pid,
                pgid,
                started_at,
                stopping: false,
            });
            rec.last_run_at = Some(started_at);
            rec.last_state = None;

            let st = self.build_status_from_record(job, Some(rec), false, None, started_at);
            (run_id, st)
        };

        // Zero-polling waiter thread blocks in kernel waitpid until the process exits.
        let inner_cl = Arc::clone(&self.inner);
        let job_id_cl = job.id.clone();
        let log_dir_cl = self.log_dir.clone();
        let log_path_cl = log_path;
        let _ = thread::Builder::new()
            .name(format!("tachyonhub-job-wait-{pid}"))
            .spawn(move || {
                let exit_code = match child.wait() {
                    Ok(st) => st
                        .code()
                        .unwrap_or_else(|| st.signal().map(|sig| -sig).unwrap_or(-1)),
                    Err(_) => -1,
                };
                let finished_at = now_unix();
                let footer = format!(
                    "=== [{}] Exited (code {}) ===\n",
                    format_local_timestamp(finished_at),
                    exit_code
                );
                let _ = open_log_for_append(&log_dir_cl, &log_path_cl, Some(&footer));

                let mut guard = inner_cl.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rec) = guard.records.get_mut(&job_id_cl) {
                    if let Some(ref m) = rec.managed {
                        if m.run_id == run_id {
                            let was_stopping = m.stopping;
                            rec.managed = None;
                            rec.last_exit_code = Some(exit_code);
                            rec.last_state = if !was_stopping && exit_code != 0 {
                                Some(JobRunState::Failed {
                                    exit_code,
                                    finished_at,
                                })
                            } else {
                                Some(JobRunState::Stopped)
                            };
                        }
                    }
                }
            });

        Ok(status)
    }

    /// Execute a `OneShot` job synchronously, capturing stdout/stderr for Launcher output toasts
    /// while also logging the run and recording `last_run_at` + `last_exit_code`.
    pub fn run_oneshot_capture(
        &self,
        job: &JobDef,
        extra_args: &[String],
    ) -> Result<JobRunOutput, String> {
        let started_at = now_unix();
        let log_path = self.log_path(&job.id);
        let header = format!(
            "\n=== [{}] Started: {} ===\n",
            format_local_timestamp(started_at),
            job.command.trim()
        );
        let _ = open_log_for_append(&self.log_dir, &log_path, Some(&header));

        let mut cmd = build_job_command(job, extra_args)?;
        cmd.stdin(Stdio::null());
        let output_res = cmd
            .output()
            .map_err(|e| format!("Failed to run job '{}': {e}", job.title))?;

        let exit_code = output_res
            .status
            .code()
            .unwrap_or_else(|| output_res.status.signal().map(|sig| -sig).unwrap_or(-1));
        let finished_at = now_unix();

        let stdout = String::from_utf8_lossy(&output_res.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output_res.stderr).trim().to_string();
        let combined = if !stdout.is_empty() && !stderr.is_empty() {
            format!("{stdout}\n{stderr}")
        } else if !stdout.is_empty() {
            stdout
        } else {
            stderr
        };

        let mut log_tail = String::new();
        if !combined.is_empty() {
            log_tail.push_str(&combined);
            log_tail.push('\n');
        }
        log_tail.push_str(&format!(
            "=== [{}] Exited (code {}) ===\n",
            format_local_timestamp(finished_at),
            exit_code
        ));
        let _ = open_log_for_append(&self.log_dir, &log_path, Some(&log_tail));

        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let rec = guard.records.entry(job.id.clone()).or_default();
            rec.last_run_at = Some(started_at);
            rec.last_exit_code = Some(exit_code);
            rec.last_state = if exit_code != 0 {
                Some(JobRunState::Failed {
                    exit_code,
                    finished_at,
                })
            } else {
                Some(JobRunState::Stopped)
            };
        }

        Ok(JobRunOutput {
            success: output_res.status.success(),
            exit_code,
            output: combined,
        })
    }

    /// Stop a managed process group (`SIGTERM` -> 1.5s grace -> `SIGKILL` to `-pgid`), or safely
    /// stop an externally-started process listening on `job.port` after `policy::is_safe_to_terminate`.
    pub fn stop_job(&self, job: &JobDef) -> Result<String, String> {
        let managed_opt = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rec) = guard.records.get_mut(&job.id) {
                if let Some(ref mut m) = rec.managed {
                    m.stopping = true;
                    Some((m.run_id, m.pid, m.pgid))
                } else {
                    None
                }
            } else {
                None
            }
        };

        let self_pid = std::process::id() as i32;

        if let Some((run_id, pid, pgid)) = managed_opt {
            if pgid <= 1 || pgid == self_pid {
                return Err(format!("Refusing to signal protected pgid {pgid}"));
            }
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }

            let deadline = Instant::now() + Duration::from_millis(STOP_GRACE_MS);
            while Instant::now() < deadline {
                if !is_pgid_alive(pgid) && !self.is_run_active(&job.id, run_id) {
                    break;
                }
                thread::sleep(Duration::from_millis(40));
            }

            if is_pgid_alive(pgid) {
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
                let kill_deadline = Instant::now() + Duration::from_millis(400);
                while Instant::now() < kill_deadline {
                    if !is_pgid_alive(pgid) && !self.is_run_active(&job.id, run_id) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(30));
                }
            }

            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rec) = guard.records.get_mut(&job.id) {
                    if rec.managed.as_ref().is_some_and(|m| m.run_id == run_id) {
                        rec.managed = None;
                        rec.last_state = Some(JobRunState::Stopped);
                    }
                }
            }

            return Ok(format!("Stopped '{}' (PID {}, pgid {})", job.title, pid, pgid));
        }

        // Not managed by this supervisor: check external listener on job.port.
        if let Some(port) = job.port {
            if let Some(ext) = detect_port_listener(port) {
                let my_uid = unsafe { libc::getuid() };
                if !crate::policy::is_safe_to_terminate(
                    ext.pid as i32,
                    self_pid,
                    ext.uid,
                    my_uid,
                    &ext.name,
                ) {
                    return Err(format!(
                        "Refusing to stop protected or non-owned process '{}' (PID {}) on port {}",
                        ext.name, ext.pid, port
                    ));
                }

                let target_pid = ext.pid as i32;
                let rc = unsafe { libc::kill(target_pid, libc::SIGTERM) };
                if rc != 0 && is_pid_alive(target_pid) {
                    return Err(format!(
                        "Failed to send SIGTERM to '{}' (PID {}) on port {}",
                        ext.name, ext.pid, port
                    ));
                }

                let deadline = Instant::now() + Duration::from_millis(STOP_GRACE_MS);
                while Instant::now() < deadline && is_pid_alive(target_pid) {
                    thread::sleep(Duration::from_millis(40));
                }

                if is_pid_alive(target_pid) {
                    unsafe {
                        libc::kill(target_pid, libc::SIGKILL);
                    }
                    let kill_deadline = Instant::now() + Duration::from_millis(400);
                    while Instant::now() < kill_deadline && is_pid_alive(target_pid) {
                        thread::sleep(Duration::from_millis(30));
                    }
                }

                return Ok(format!(
                    "Stopped external process '{}' (PID {}) on port {}",
                    ext.name, ext.pid, port
                ));
            }
        }

        Ok(format!("'{}' is already stopped", job.title))
    }

    pub fn restart_job(&self, job: &JobDef) -> Result<JobRuntimeStatus, String> {
        self.stop_job(job)?;
        if let Some(port) = job.port {
            let deadline = Instant::now() + Duration::from_millis(400);
            while Instant::now() < deadline && is_loopback_port_listening(port) {
                thread::sleep(Duration::from_millis(40));
            }
        }
        self.start_or_run_job(job, &[])
    }

    /// Gracefully stop all managed process groups whose job does NOT have `keep_alive_on_quit == true`.
    /// Sends `SIGTERM` to all target process groups in parallel, waits up to 1.5s collectively,
    /// then escalates remaining live groups to `SIGKILL`.
    pub fn stop_all_non_keepalive(&self, jobs: &[JobDef]) {
        let keep_alive_ids: HashSet<&str> = jobs
            .iter()
            .filter(|j| j.keep_alive_on_quit)
            .map(|j| j.id.as_str())
            .collect();

        let self_pid = std::process::id() as i32;
        let targets: Vec<(String, u64, i32)> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut list = Vec::new();
            for (id, rec) in guard.records.iter_mut() {
                if keep_alive_ids.contains(id.as_str()) {
                    continue;
                }
                if let Some(ref mut m) = rec.managed {
                    if m.pgid > 1 && m.pgid != self_pid {
                        m.stopping = true;
                        list.push((id.clone(), m.run_id, m.pgid));
                    }
                }
            }
            list
        };

        if targets.is_empty() {
            return;
        }

        for &(_, _, pgid) in &targets {
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
        }

        let deadline = Instant::now() + Duration::from_millis(STOP_GRACE_MS);
        while Instant::now() < deadline {
            if targets.iter().all(|&(_, _, pgid)| !is_pgid_alive(pgid)) {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }

        for &(_, _, pgid) in &targets {
            if is_pgid_alive(pgid) {
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for (id, run_id, _) in targets {
            if let Some(rec) = guard.records.get_mut(&id) {
                if rec.managed.as_ref().is_some_and(|m| m.run_id == run_id) {
                    rec.managed = None;
                    rec.last_state = Some(JobRunState::Stopped);
                }
            }
        }
    }

    pub fn snapshot_statuses(
        &self,
        jobs: &[JobDef],
        probe_ports: bool,
    ) -> HashMap<String, JobRuntimeStatus> {
        let now = now_unix();
        let has_any_port = probe_ports && jobs.iter().any(|j| j.port.is_some());
        let lsof_ports = if has_any_port {
            scan_listening_tcp_ports()
        } else {
            HashMap::new()
        };

        let records_snap: HashMap<String, JobRecord> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.records.clone()
        };

        let mut out = HashMap::with_capacity(jobs.len());
        for job in jobs {
            let (port_listening, external_pid) = if probe_ports {
                if let Some(port) = job.port {
                    let ext_pid = lsof_ports.get(&port).copied();
                    let listening = ext_pid.is_some() || is_loopback_port_listening(port);
                    (listening, ext_pid)
                } else {
                    (false, None)
                }
            } else {
                (false, None)
            };

            let status = self.build_status_from_record(
                job,
                records_snap.get(&job.id),
                port_listening,
                external_pid,
                now,
            );
            out.insert(job.id.clone(), status);
        }
        out
    }

    pub fn status_for_job(&self, job: &JobDef, probe_port: bool) -> JobRuntimeStatus {
        let map = self.snapshot_statuses(std::slice::from_ref(job), probe_port);
        map.into_values().next().unwrap_or(JobRuntimeStatus {
            id: job.id.clone(),
            state: JobRunState::Stopped,
            port_listening: false,
            last_run_at: None,
            last_exit_code: None,
            next_run_at: None,
        })
    }

    pub fn read_log_tail(&self, job_id: &str, max_lines: usize, max_bytes: usize) -> String {
        let path = self.log_path(job_id);
        let Ok(mut f) = File::open(&path) else {
            return String::new();
        };
        let Ok(meta) = f.metadata() else {
            return String::new();
        };
        let len = meta.len();
        if len == 0 || max_lines == 0 || max_bytes == 0 {
            return String::new();
        }

        let start = len.saturating_sub(max_bytes as u64);
        if start > 0 && f.seek(SeekFrom::Start(start)).is_err() {
            return String::new();
        }

        let mut buf = Vec::with_capacity((len - start) as usize);
        if f.read_to_end(&mut buf).is_err() {
            return String::new();
        }

        let slice = if start > 0 {
            match buf.iter().position(|&b| b == b'\n') {
                Some(pos) if pos + 1 < buf.len() => &buf[pos + 1..],
                _ => &buf[..],
            }
        } else {
            &buf[..]
        };

        let text = String::from_utf8_lossy(slice);
        let lines: Vec<&str> = text.lines().collect();
        let skip = lines.len().saturating_sub(max_lines);
        lines[skip..].join("\n")
    }

    pub fn clear_log(&self, job_id: &str) -> Result<(), String> {
        let path = self.log_path(job_id);
        match fs::metadata(&path) {
            Ok(_) => {
                OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&path)
                    .map_err(|e| format!("Failed to clear log {}: {e}", path.display()))?;
                Ok(())
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Failed to inspect log {}: {e}", path.display())),
        }
    }

    /// Trigger any enabled `Cron` jobs whose schedule matches the current local minute and
    /// haven't already fired during that minute. Returns IDs of jobs triggered on this tick.
    pub fn tick_cron_scheduler(&self, jobs: &[JobDef], now: u64) -> Vec<String> {
        let Some(dt) = unix_to_local(now) else {
            return Vec::new();
        };
        let current_minute = now / 60;
        let mut due_jobs: Vec<&JobDef> = Vec::new();

        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for job in jobs {
                if job.kind != JobKind::Cron || !job.cron_enabled {
                    continue;
                }
                let Some(expr) = job.cron_expr.as_deref() else {
                    continue;
                };
                let Ok(schedule) = CronSchedule::parse(expr) else {
                    continue;
                };
                if !schedule.matches_local(
                    dt.year,
                    dt.month,
                    dt.day,
                    dt.hour,
                    dt.minute,
                    dt.weekday_sun0,
                ) {
                    continue;
                }
                if guard.last_cron_minute.get(&job.id).copied() == Some(current_minute) {
                    continue;
                }
                if guard
                    .records
                    .get(&job.id)
                    .and_then(|r| r.managed.as_ref())
                    .is_some_and(|m| is_pgid_alive(m.pgid))
                {
                    continue;
                }
                guard.last_cron_minute.insert(job.id.clone(), current_minute);
                due_jobs.push(job);
            }
        }

        let mut triggered = Vec::new();
        for job in due_jobs {
            if self.start_or_run_job(job, &[]).is_ok() {
                triggered.push(job.id.clone());
            }
        }
        triggered
    }

    fn is_run_active(&self, job_id: &str, run_id: u64) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .records
            .get(job_id)
            .and_then(|r| r.managed.as_ref())
            .is_some_and(|m| m.run_id == run_id)
    }

    fn build_status_from_record(
        &self,
        job: &JobDef,
        rec: Option<&JobRecord>,
        port_listening: bool,
        external_pid: Option<u32>,
        now: u64,
    ) -> JobRuntimeStatus {
        let state = if let Some(m) = rec.and_then(|r| r.managed.as_ref()) {
            if is_pgid_alive(m.pgid) {
                JobRunState::RunningManaged {
                    pid: m.pid,
                    pgid: m.pgid,
                    started_at: m.started_at,
                }
            } else if port_listening {
                JobRunState::RunningExternal { pid: external_pid }
            } else {
                rec.and_then(|r| r.last_state.clone())
                    .unwrap_or(JobRunState::Stopped)
            }
        } else if port_listening {
            JobRunState::RunningExternal { pid: external_pid }
        } else {
            rec.and_then(|r| r.last_state.clone())
                .unwrap_or(JobRunState::Stopped)
        };

        let next_run_at = if job.kind == JobKind::Cron && job.cron_enabled {
            job.cron_expr
                .as_deref()
                .and_then(|expr| CronSchedule::parse(expr).ok())
                .and_then(|sched| sched.next_run_local_from(now))
        } else {
            None
        };

        JobRuntimeStatus {
            id: job.id.clone(),
            state,
            port_listening,
            last_run_at: rec.and_then(|r| r.last_run_at),
            last_exit_code: rec.and_then(|r| r.last_exit_code),
            next_run_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "feather_hub_jobs_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn persistence_roundtrip_atomic_0600_and_upsert_validation() {
        let dir = unique_tmp_dir("persist");
        let store = dir.join("jobs.json");

        let mut server = JobDef::new_default(
            JobKind::Server,
            "api-dev".to_string(),
            "API Dev Server".to_string(),
        );
        server.command = "make dev".to_string();
        server.port = Some(8080);
        server.env = vec![("LOCAL_TOKEN".to_string(), "dev-only".to_string())];
        server.http_presets = vec![HttpPreset {
            name: "Health".to_string(),
            method: "GET".to_string(),
            path: "/health".to_string(),
            headers: vec![("Accept".to_string(), "application/json".to_string())],
            body: String::new(),
        }];

        save_declarative_jobs_to(&store, std::slice::from_ref(&server)).unwrap();
        let meta = fs::metadata(&store).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);

        let loaded = load_all_jobs_from_store(&store);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], server);

        // Upsert updates existing and inserts new
        let mut updated = server.clone();
        updated.port = Some(9090);
        let after_upsert = upsert_job_in(&store, updated).unwrap();
        assert_eq!(after_upsert.len(), 1);
        assert_eq!(after_upsert[0].port, Some(9090));

        let mut cron_job =
            JobDef::new_default(JobKind::Cron, "nightly".to_string(), "Nightly".to_string());
        cron_job.command = "echo nightly".to_string();
        let after_insert = upsert_job_in(&store, cron_job).unwrap();
        assert_eq!(after_insert.len(), 2);

        // Auto-generates unique slug id when job.id is empty or whitespace
        let mut auto_slug = JobDef::new_default(
            JobKind::OneShot,
            "   ".to_string(),
            "API Dev".to_string(),
        );
        auto_slug.command = "echo hi".to_string();
        let after_auto = upsert_job_in(&store, auto_slug).unwrap();
        assert_eq!(after_auto.len(), 3);
        assert_eq!(after_auto[2].id, "api-dev-2");

        // Validation rejects empty title, empty command, port == Some(0), and invalid cron_expr
        let mut bad_title = JobDef::new_default(
            JobKind::OneShot,
            "bad-title".to_string(),
            "   ".to_string(),
        );
        bad_title.command = "echo ok".to_string();
        assert!(upsert_job_in(&store, bad_title).is_err());

        let bad_cmd = JobDef::new_default(
            JobKind::OneShot,
            "bad-cmd".to_string(),
            "No Command".to_string(),
        );
        assert!(upsert_job_in(&store, bad_cmd).is_err());

        let mut bad_port = JobDef::new_default(
            JobKind::Server,
            "bad-port".to_string(),
            "Zero Port".to_string(),
        );
        bad_port.command = "npm run dev".to_string();
        bad_port.port = Some(0);
        assert!(upsert_job_in(&store, bad_port).is_err());

        let mut bad_cron = JobDef::new_default(
            JobKind::Cron,
            "bad-cron".to_string(),
            "Bad Cron".to_string(),
        );
        bad_cron.command = "echo hi".to_string();
        bad_cron.cron_expr = Some("not a cron".to_string());
        assert!(upsert_job_in(&store, bad_cron).is_err());

        // Cron job with empty/None cron_expr is still accepted (e.g. paused draft)
        let mut draft_cron = JobDef::new_default(
            JobKind::Cron,
            "draft-cron".to_string(),
            "Draft Cron".to_string(),
        );
        draft_cron.command = "echo draft".to_string();
        draft_cron.cron_expr = None;
        assert!(upsert_job_in(&store, draft_cron).is_ok());

        assert!(delete_job_in(&store, "nightly").unwrap());
        assert!(delete_job_in(&store, "api-dev-2").unwrap());
        assert!(delete_job_in(&store, "draft-cron").unwrap());
        assert!(!delete_job_in(&store, "does-not-exist").unwrap());
        assert_eq!(load_declarative_jobs_from(&store).len(), 1);

        // Slugify deduplicates cleanly
        let existing = load_declarative_jobs_from(&store);
        assert_eq!(slugify_job_id("API Dev", &existing), "api-dev-2");
        assert_eq!(slugify_job_id("日本語", &existing), "job");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cron_parser_matches_ranges_steps_lists_aliases_and_next_run() {
        for &(_label, expr) in CRON_PRESETS {
            assert!(
                CronSchedule::parse(expr).is_ok(),
                "preset cron expression should parse: {expr}"
            );
        }

        let weekdays_9am = CronSchedule::parse("0 9 * * 1-5").unwrap();
        assert!(weekdays_9am.matches_local(2026, 5, 1, 9, 0, 1)); // Mon 09:00
        assert!(weekdays_9am.matches_local(2026, 5, 1, 9, 0, 5)); // Fri 09:00
        assert!(!weekdays_9am.matches_local(2026, 5, 2, 9, 0, 6)); // Sat 09:00
        assert!(!weekdays_9am.matches_local(2026, 5, 3, 9, 0, 0)); // Sun 09:00
        assert!(!weekdays_9am.matches_local(2026, 5, 1, 9, 1, 1)); // 09:01

        // 7 == Sunday (0)
        let sunday_7 = CronSchedule::parse("15 10 * * 7").unwrap();
        assert!(sunday_7.matches_local(2026, 5, 3, 10, 15, 0));
        assert!(!sunday_7.matches_local(2026, 5, 4, 10, 15, 1));

        // Steps, lists, ranges with steps
        let complex = CronSchedule::parse("*/15 8-12/2 1,15 1-6 *").unwrap();
        assert!(complex.matches_local(2026, 3, 15, 10, 45, 2));
        assert!(!complex.matches_local(2026, 3, 15, 9, 45, 2));
        assert!(!complex.matches_local(2026, 7, 15, 10, 45, 2));

        // Aliases
        let hourly = CronSchedule::parse("@hourly").unwrap();
        assert!(hourly.matches_local(2026, 1, 1, 14, 0, 4));
        assert!(!hourly.matches_local(2026, 1, 1, 14, 1, 4));

        let daily = CronSchedule::parse("@daily").unwrap();
        assert!(daily.matches_local(2026, 1, 1, 0, 0, 4));
        assert!(!daily.matches_local(2026, 1, 1, 1, 0, 4));

        let weekly = CronSchedule::parse("@weekly").unwrap();
        assert!(weekly.matches_local(2026, 1, 4, 0, 0, 0));
        assert!(!weekly.matches_local(2026, 1, 5, 0, 0, 1));

        // Invalid expressions rejected
        for bad in [
            "",
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * 32 * *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "10-5 * * * *",
            "1,,2 * * * *",
        ] {
            assert!(
                CronSchedule::parse(bad).is_err(),
                "expected invalid cron expression to fail: '{bad}'"
            );
        }

        // next_run_local_from returns strictly future matching timestamp
        let now = now_unix();
        let every_5m = CronSchedule::parse("*/5 * * * *").unwrap();
        let next = every_5m.next_run_local_from(now).expect("next run");
        assert!(next > now);
        assert!(next - now <= 300);
        let dt = unix_to_local(next).unwrap();
        assert_eq!(dt.minute % 5, 0);
        assert_eq!(dt.second, 0);
        assert!(format_local_timestamp(next).len() == 19);
    }

    #[test]
    fn parses_lsof_listen_output_for_ipv4_ipv6_and_wildcard() {
        let sample = "\
p1234
n127.0.0.1:8080
n[::1]:5173
p5678
n*:3000
n[::]:9090
";
        let map = parse_lsof_listen_output(sample);
        assert_eq!(map.get(&8080), Some(&1234));
        assert_eq!(map.get(&5173), Some(&1234));
        assert_eq!(map.get(&3000), Some(&5678));
        assert_eq!(map.get(&9090), Some(&5678));
    }

    #[test]
    fn supervisor_spawns_process_group_captures_logs_and_stops_cleanly() {
        let dir = unique_tmp_dir("supervisor");
        let log_dir = dir.join("logs");
        let pid_file = dir.join("grandchild.pid");
        let sup = JobSupervisor::with_log_dir(log_dir.clone());

        let mut job = JobDef::new_default(
            JobKind::Server,
            "pgid-test".to_string(),
            "PGID Test Server".to_string(),
        );
        // Spawn a grandchild sleep in the background and write its PID so we verify
        // process-group SIGTERM cleans up BOTH shell AND grandchild!
        job.command = format!(
            "echo 'hello-from-job-log'; sleep 30 & echo $! > '{}'; wait",
            pid_file.display()
        );

        let started = sup.start_or_run_job(&job, &[]).expect("start job");
        let pgid = match started.state {
            JobRunState::RunningManaged { pgid, .. } => pgid,
            other => panic!("expected RunningManaged, got {other:?}"),
        };

        // Wait briefly for grandchild PID file & log output
        let wait_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < wait_deadline && !pid_file.exists() {
            thread::sleep(Duration::from_millis(30));
        }
        let grandchild_pid: i32 = fs::read_to_string(&pid_file)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("valid grandchild pid");
        assert!(is_pid_alive(grandchild_pid));

        let log_tail = sup.read_log_tail(&job.id, 50, 8192);
        assert!(
            log_tail.contains("hello-from-job-log"),
            "expected job output in log tail, got: {log_tail}"
        );

        // Stop job -> entire process group including grandchild must terminate!
        let msg = sup.stop_job(&job).expect("stop job");
        assert!(msg.contains("Stopped"));
        assert!(!is_pgid_alive(pgid));
        assert!(!is_pid_alive(grandchild_pid));

        let st_after = sup.status_for_job(&job, false);
        assert_eq!(st_after.state, JobRunState::Stopped);

        // Clear log works
        sup.clear_log(&job.id).unwrap();
        assert!(sup.read_log_tail(&job.id, 50, 8192).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn supervisor_cron_tick_triggers_once_per_minute_and_detects_external_port() {
        let dir = unique_tmp_dir("cron_and_port");
        let sup = JobSupervisor::with_log_dir(dir.join("logs"));

        // Bind a real loopback listener to verify port detection
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(is_loopback_port_listening(port));

        let mut ext_job = JobDef::new_default(
            JobKind::Server,
            "ext-srv".to_string(),
            "External Server".to_string(),
        );
        ext_job.port = Some(port);

        let mut cron_job = JobDef::new_default(
            JobKind::Cron,
            "every-min".to_string(),
            "Every Minute".to_string(),
        );
        cron_job.command = "echo cron-fired".to_string();
        cron_job.cron_expr = Some("* * * * *".to_string());
        cron_job.cron_enabled = true;

        let jobs = vec![ext_job.clone(), cron_job.clone()];
        let snap = sup.snapshot_statuses(&jobs, true);
        let ext_st = snap.get("ext-srv").unwrap();
        assert!(ext_st.port_listening);
        assert!(matches!(ext_st.state, JobRunState::RunningExternal { .. }));

        let cron_st = snap.get("every-min").unwrap();
        assert!(cron_st.next_run_at.is_some());

        // Cron tick fires once for a given minute and deduplicates on second call
        let now = now_unix();
        let fired1 = sup.tick_cron_scheduler(&jobs, now);
        assert_eq!(fired1, vec!["every-min".to_string()]);
        let fired2 = sup.tick_cron_scheduler(&jobs, now);
        assert!(fired2.is_empty());

        // Wait briefly for `echo cron-fired` to finish so temp dir cleanup is tidy
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if sup.read_log_tail("every-min", 20, 4096).contains("cron-fired") {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(sup.read_log_tail("every-min", 20, 4096).contains("cron-fired"));

        drop(listener);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn supervisor_oneshot_capture_and_keepalive_quit_cleanup_work() {
        let dir = unique_tmp_dir("oneshot_keepalive");
        let sup = JobSupervisor::with_log_dir(dir.join("logs"));

        // 1. OneShot capture logs and records exit code
        let mut oneshot = JobDef::new_default(
            JobKind::OneShot,
            "greet".to_string(),
            "Greet".to_string(),
        );
        oneshot.command = "echo \"hi $1\"".to_string();
        let out = sup
            .run_oneshot_capture(&oneshot, &["feather".to_string()])
            .expect("oneshot run");
        assert!(out.success);
        assert_eq!(out.exit_code, 0);
        assert_eq!(out.output, "hi feather");
        assert!(sup.read_log_tail("greet", 20, 4096).contains("hi feather"));
        let st = sup.status_for_job(&oneshot, false);
        assert_eq!(st.last_exit_code, Some(0));
        assert!(st.last_run_at.is_some());

        // 2. stop_all_non_keepalive stops ephemeral servers and preserves keep_alive_on_quit servers
        let mut ephem = JobDef::new_default(
            JobKind::Server,
            "ephem-srv".to_string(),
            "Ephemeral".to_string(),
        );
        ephem.command = "sleep 30".to_string();
        ephem.keep_alive_on_quit = false;

        let mut keep = JobDef::new_default(
            JobKind::Server,
            "keep-srv".to_string(),
            "Keep Alive".to_string(),
        );
        keep.command = "sleep 30".to_string();
        keep.keep_alive_on_quit = true;

        let ephem_st = sup.start_or_run_job(&ephem, &[]).unwrap();
        let keep_st = sup.start_or_run_job(&keep, &[]).unwrap();
        let ephem_pgid = match ephem_st.state {
            JobRunState::RunningManaged { pgid, .. } => pgid,
            other => panic!("expected RunningManaged, got {other:?}"),
        };
        let keep_pgid = match keep_st.state {
            JobRunState::RunningManaged { pgid, .. } => pgid,
            other => panic!("expected RunningManaged, got {other:?}"),
        };

        sup.stop_all_non_keepalive(&[ephem.clone(), keep.clone()]);
        assert!(!is_pgid_alive(ephem_pgid));
        assert!(is_pgid_alive(keep_pgid));

        // Clean up the keep_alive server after verifying
        sup.stop_job(&keep).unwrap();
        assert!(!is_pgid_alive(keep_pgid));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gateway_expose_mode_defaults_and_legacy_job_deserialization() {
        assert_eq!(GatewayExposeMode::default(), GatewayExposeMode::Off);
        assert_eq!(GatewayExposeMode::Off.as_str(), "off");
        assert_eq!(GatewayExposeMode::Lazy.as_str(), "lazy");
        assert_eq!(GatewayExposeMode::Direct.as_str(), "direct");
        assert_eq!(GatewayExposeMode::Off.label(), "Off");
        assert_eq!(GatewayExposeMode::Lazy.label(), "Lazy (Search)");
        assert_eq!(GatewayExposeMode::Direct.label(), "Direct (tools/list)");

        assert_eq!(GatewayExposeMode::from_str_lossy("lazy"), GatewayExposeMode::Lazy);
        assert_eq!(GatewayExposeMode::from_str_lossy(" DIRECT "), GatewayExposeMode::Direct);
        assert_eq!(GatewayExposeMode::from_str_lossy("off"), GatewayExposeMode::Off);
        assert_eq!(GatewayExposeMode::from_str_lossy("unknown"), GatewayExposeMode::Off);

        // Legacy JobDef JSON without gateway_expose / standby / secret_env_keys deserializes fail-closed
        let legacy_json = r#"{
            "id": "old-mcp",
            "title": "Old MCP",
            "kind": "mcp",
            "command": "node server.js"
        }"#;
        let parsed: JobDef = serde_json::from_str(legacy_json).expect("legacy JobDef");
        assert_eq!(parsed.gateway_expose, GatewayExposeMode::Off);
        assert!(!parsed.standby);
        assert!(parsed.secret_env_keys.is_empty());

        // New fields roundtrip cleanly
        let mut modern = JobDef::new_default(
            JobKind::Mcp,
            "gh-mcp".to_string(),
            "GitHub MCP".to_string(),
        );
        modern.command = "npx -y @modelcontextprotocol/server-github".to_string();
        modern.gateway_expose = GatewayExposeMode::Direct;
        modern.standby = true;
        modern.secret_env_keys = vec!["GITHUB_TOKEN".to_string()];

        let json = serde_json::to_string(&modern).unwrap();
        let back: JobDef = serde_json::from_str(&json).unwrap();
        assert_eq!(back, modern);
        assert!(json.contains("\"gateway_expose\":\"direct\""));
        assert!(json.contains("\"standby\":true"));
        assert!(json.contains("\"GITHUB_TOKEN\""));
    }

    #[test]
    fn keychain_secret_validation_ephemeral_roundtrip_and_env_resolution() {
        // Env key validation
        for ok in ["A", "_PRIVATE", "GITHUB_TOKEN", "API_KEY_2"] {
            assert!(is_valid_env_key(ok), "expected valid env key: {ok}");
        }
        for bad in ["", "1BAD", "BAD-KEY", "BAD KEY", "KEY=VAL", "bad.key", "KEY\n"] {
            assert!(!is_valid_env_key(bad), "expected invalid env key: {bad}");
        }

        // Ephemeral temporary Keychain (never touches user's login Keychain)
        struct TempKeychainGuard(PathBuf);
        impl Drop for TempKeychainGuard {
            fn drop(&mut self) {
                let _ = Command::new("/usr/bin/security")
                    .args(["delete-keychain"])
                    .arg(&self.0)
                    .stdin(Stdio::null())
                    .output();
                let _ = fs::remove_file(&self.0);
            }
        }

        let dir = unique_tmp_dir("keychain");
        let kc_path = dir.join("test.keychain-db");
        let create_out = Command::new("/usr/bin/security")
            .args(["create-keychain", "-p", "testpass"])
            .arg(&kc_path)
            .stdin(Stdio::null())
            .output()
            .expect("create-keychain");
        assert!(create_out.status.success());
        let _kc_guard = TempKeychainGuard(kc_path.clone());

        let unlock_out = Command::new("/usr/bin/security")
            .args(["unlock-keychain", "-p", "testpass"])
            .arg(&kc_path)
            .stdin(Stdio::null())
            .output()
            .expect("unlock-keychain");
        assert!(unlock_out.status.success());

        // Validation errors never store
        assert!(store_job_secret_in("my-mcp", "1INVALID", "secret123", Some(&kc_path)).is_err());
        assert!(store_job_secret_in("bad:id", "API_KEY", "secret123", Some(&kc_path)).is_err());
        assert!(store_job_secret_in("my-mcp", "API_KEY", "", Some(&kc_path)).is_err());
        assert!(store_job_secret_in("my-mcp", "API_KEY", "line1\nline2", Some(&kc_path)).is_err());

        // Roundtrip with quotes, spaces, symbols via stdin hex encoding
        let secret_val = "sk_test \"quoted\" $HOME \\ token-987654";
        store_job_secret_in("my-mcp", "API_KEY", secret_val, Some(&kc_path))
            .expect("store secret");
        assert_eq!(
            load_job_secret_in("my-mcp", "API_KEY", Some(&kc_path)).as_deref(),
            Some(secret_val)
        );

        // Update in place (-U)
        let updated_val = "updated-secret-value-42";
        store_job_secret_in("my-mcp", "API_KEY", updated_val, Some(&kc_path))
            .expect("update secret");
        assert_eq!(
            load_job_secret_in("my-mcp", "API_KEY", Some(&kc_path)).as_deref(),
            Some(updated_val)
        );

        // Resolve env merges job.env + secrets and collects >=6 char values for redaction
        let mut job = JobDef::new_default(
            JobKind::Mcp,
            "my-mcp".to_string(),
            "My MCP".to_string(),
        );
        job.command = "printf '%s|%s' \"$PLAIN_VAR\" \"$API_KEY\"".to_string();
        job.env = vec![
            ("PLAIN_VAR".to_string(), "hello".to_string()),
            ("API_KEY".to_string(), "stale-placeholder".to_string()),
        ];
        job.secret_env_keys = vec!["API_KEY".to_string(), "SHORT_KEY".to_string()];

        store_job_secret_in("my-mcp", "SHORT_KEY", "tiny", Some(&kc_path)).unwrap();

        let (merged_env, redaction_vals) =
            resolve_job_runtime_env_with_loader(&job, |jid, k| {
                load_job_secret_in(jid, k, Some(&kc_path))
            });
        assert!(merged_env.contains(&("PLAIN_VAR".to_string(), "hello".to_string())));
        assert!(merged_env.contains(&("API_KEY".to_string(), updated_val.to_string())));
        assert!(merged_env.contains(&("SHORT_KEY".to_string(), "tiny".to_string())));
        // Only >= 6 char secret values are collected for redaction
        assert_eq!(redaction_vals, vec![updated_val.to_string()]);

        // Verify build_job_command_with_env injects resolved secret into child process env
        let out = build_job_command_with_env(&job, &[], &merged_env)
            .unwrap()
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("hello|{updated_val}")
        );

        // Delete secret + idempotent second delete
        delete_job_secret_in("my-mcp", "API_KEY", Some(&kc_path)).expect("delete secret");
        assert_eq!(load_job_secret_in("my-mcp", "API_KEY", Some(&kc_path)), None);
        delete_job_secret_in("my-mcp", "API_KEY", Some(&kc_path))
            .expect("idempotent second delete");

        // When secret_env_keys is empty, loader is NEVER invoked
        let mut plain_job = JobDef::new_default(
            JobKind::OneShot,
            "plain".to_string(),
            "Plain".to_string(),
        );
        plain_job.env = vec![("FOO".to_string(), "bar".to_string())];
        let (plain_env, plain_secrets) =
            resolve_job_runtime_env_with_loader(&plain_job, |_, _| {
                panic!("Keychain loader must never be called when secret_env_keys is empty");
            });
        assert_eq!(plain_env, vec![("FOO".to_string(), "bar".to_string())]);
        assert!(plain_secrets.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_non_mcp_jobs_without_adapter_deserialize_fail_closed() {
        for (kind_str, expected_kind) in [
            ("one_shot", JobKind::OneShot),
            ("server", JobKind::Server),
            ("cron", JobKind::Cron),
        ] {
            let legacy = format!(
                r#"{{
                    "id": "legacy-{kind_str}",
                    "title": "Legacy {kind_str}",
                    "kind": "{kind_str}",
                    "command": "echo ok",
                    "gateway_expose": "lazy"
                }}"#
            );
            let parsed: JobDef = serde_json::from_str(&legacy).expect("legacy non-MCP JobDef");
            assert_eq!(parsed.kind, expected_kind);
            assert_eq!(parsed.mcp_adapter, None);
            assert!(
                !parsed.is_gateway_eligible(),
                "legacy {kind_str} without mcp_adapter must stay ineligible even if gateway_expose=lazy"
            );
            assert!(!parsed.is_virtual_mcp());

            // Serializing without mcp_adapter omits the field completely
            let serialized = serde_json::to_string(&parsed).unwrap();
            assert!(!serialized.contains("mcp_adapter"));
        }

        // Legacy MCP job remains gateway-eligible when exposed without mcp_adapter
        let legacy_mcp = r#"{
            "id": "legacy-mcp",
            "title": "Legacy MCP",
            "kind": "mcp",
            "command": "node mcp.js",
            "gateway_expose": "direct"
        }"#;
        let mcp_parsed: JobDef = serde_json::from_str(legacy_mcp).expect("legacy MCP JobDef");
        assert_eq!(mcp_parsed.mcp_adapter, None);
        assert!(mcp_parsed.is_gateway_eligible());
        assert!(!mcp_parsed.is_virtual_mcp());
    }

    #[test]
    fn virtual_mcp_adapter_eligibility_defaults_clamping_and_roundtrip() {
        // Default VirtualMcpAdapterConfig is fail-closed
        let defaults: VirtualMcpAdapterConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults, VirtualMcpAdapterConfig::default());
        assert!(!defaults.enabled);
        assert_eq!(defaults.arg_mode, VirtualArgMode::Argv);
        assert_eq!(defaults.env_prefix, "FH_ARG_");
        assert_eq!(defaults.timeout_ms, 30_000);
        assert!(defaults.expose_http_presets);
        assert!(defaults.expose_cron_status);
        assert!(!defaults.expose_cron_trigger);
        assert_eq!(defaults.effective_tool_name(), "run");

        // Timeout clamping on deserialize & helper
        let too_low: VirtualMcpAdapterConfig =
            serde_json::from_str(r#"{"timeout_ms": 50}"#).unwrap();
        assert_eq!(too_low.timeout_ms, 1_000);
        assert_eq!(too_low.effective_timeout_ms(), 1_000);

        let too_high: VirtualMcpAdapterConfig =
            serde_json::from_str(r#"{"timeout_ms": 99999999}"#).unwrap();
        assert_eq!(too_high.timeout_ms, 1_800_000);
        assert_eq!(too_high.effective_timeout_ms(), 1_800_000);

        // Opted-in OneShot / Server / Cron eligibility matrix
        for kind in [JobKind::OneShot, JobKind::Server, JobKind::Cron] {
            let mut job = JobDef::new_default(kind, format!("v-{}", kind.as_str()), "V".into());
            job.command = "echo ok".to_string();

            // gateway_expose=Off + enabled=true -> FALSE
            job.gateway_expose = GatewayExposeMode::Off;
            job.mcp_adapter = Some(VirtualMcpAdapterConfig {
                enabled: true,
                ..VirtualMcpAdapterConfig::default()
            });
            assert!(!job.is_gateway_eligible());
            assert!(!job.is_virtual_mcp());

            // gateway_expose=Lazy + enabled=false -> FALSE
            job.gateway_expose = GatewayExposeMode::Lazy;
            job.mcp_adapter.as_mut().unwrap().enabled = false;
            assert!(!job.is_gateway_eligible());
            assert!(!job.is_virtual_mcp());

            // gateway_expose=Lazy + enabled=true -> TRUE
            job.mcp_adapter.as_mut().unwrap().enabled = true;
            assert!(job.is_gateway_eligible());
            assert!(job.is_virtual_mcp());

            // gateway_expose=Direct + enabled=true -> TRUE
            job.gateway_expose = GatewayExposeMode::Direct;
            assert!(job.is_gateway_eligible());
            assert!(job.is_virtual_mcp());
        }

        // Full schema JSON deserialization + camelCase annotations roundtrip
        let rich_json = r#"{
            "enabled": true,
            "tool_name": "Run Build",
            "arg_mode": "stdin_json",
            "env_prefix": "FH_ARG_",
            "input_schema": {
                "type": "object",
                "properties": { "target": { "type": "string" } },
                "required": ["target"]
            },
            "output_schema": null,
            "annotations": {
                "title": "Build Runner",
                "readOnlyHint": false,
                "destructiveHint": false
            },
            "timeout_ms": 45000,
            "expose_http_presets": true,
            "http_tools": [
                {
                    "name": "get_user",
                    "description": "Fetch user by ID",
                    "path_template": "/api/users/{id}",
                    "query_params": ["include_roles"],
                    "body_mode": "none",
                    "input_schema": {
                        "type": "object",
                        "properties": { "id": { "type": "string" } },
                        "required": ["id"]
                    },
                    "annotations": { "readOnlyHint": true, "idempotentHint": true }
                }
            ],
            "expose_cron_status": true,
            "expose_cron_trigger": false
        }"#;

        let cfg: VirtualMcpAdapterConfig =
            serde_json::from_str(rich_json).expect("rich VirtualMcpAdapterConfig");
        assert!(cfg.enabled);
        assert_eq!(cfg.arg_mode, VirtualArgMode::StdinJson);
        assert_eq!(cfg.effective_tool_name(), "run_build");
        assert_eq!(cfg.timeout_ms, 45_000);
        assert_eq!(cfg.http_tools.len(), 1);
        assert_eq!(cfg.http_tools[0].method, "GET");
        assert_eq!(cfg.http_tools[0].body_mode, VirtualHttpBodyMode::None);
        assert_eq!(
            cfg.annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(false)
        );
        assert_eq!(
            cfg.http_tools[0]
                .annotations
                .as_ref()
                .and_then(|a| a.read_only_hint),
            Some(true)
        );

        let serialized = serde_json::to_string(&cfg).unwrap();
        assert!(serialized.contains("\"readOnlyHint\":false"));
        assert!(serialized.contains("\"destructiveHint\":false"));
        assert!(!serialized.contains("\"openWorldHint\""));
        let roundtripped: VirtualMcpAdapterConfig = serde_json::from_str(&serialized).unwrap();
        assert_eq!(roundtripped, cfg);
    }

    #[test]
    fn virtual_env_key_validator_blocks_dangerous_and_secret_keys() {
        let secrets = vec!["GITHUB_TOKEN".to_string(), "FH_ARG_SECRET".to_string()];

        // Clean keys accepted and normalized to UPPER_SNAKE
        assert_eq!(
            JobDef::validate_virtual_env_key("FH_ARG_", "target", &secrets).unwrap(),
            "FH_ARG_TARGET"
        );
        assert_eq!(
            JobDef::validate_virtual_env_key("FH_ARG_", "targetDir", &secrets).unwrap(),
            "FH_ARG_TARGET_DIR"
        );
        assert_eq!(
            JobDef::validate_virtual_env_key("FH_ARG_", "dry-run", &secrets).unwrap(),
            "FH_ARG_DRY_RUN"
        );
        assert_eq!(
            JobDef::validate_virtual_env_key("FH_ARG_", "path", &secrets).unwrap(),
            "FH_ARG_PATH"
        );

        // Forbidden exact system/shell variables rejected
        for exact in [
            "PATH", "path", "HOME", "SHELL", "USER", "IFS", "ENV", "BASH_ENV", "ZDOTDIR",
        ] {
            assert!(
                JobDef::validate_virtual_env_key("", exact, &secrets).is_err(),
                "expected forbidden exact env var '{exact}' to be rejected"
            );
        }

        // Dynamic loader & TLS prefixes rejected whether unprefixed, split, or prefixed
        for (prefix, key) in [
            ("", "DYLD_INSERT_LIBRARIES"),
            ("DYLD_", "insert_libraries"),
            ("DY", "LD_FRAMEWORK_PATH"),
            ("FH_ARG_", "DYLD_INSERT_LIBRARIES"),
            ("", "LD_PRELOAD"),
            ("LD_", "library_path"),
            ("FH_ARG_", "LD_PRELOAD"),
            ("", "SSL_CERT_FILE"),
            ("SSL_", "keylog_file"),
        ] {
            assert!(
                JobDef::validate_virtual_env_key(prefix, key, &secrets).is_err(),
                "expected forbidden env ({prefix}, {key}) to be rejected"
            );
        }

        // Keychain secret_env_keys rejected
        assert!(JobDef::validate_virtual_env_key("", "GITHUB_TOKEN", &secrets).is_err());
        assert!(JobDef::validate_virtual_env_key("", "github_token", &secrets).is_err());
        assert!(JobDef::validate_virtual_env_key("FH_ARG_", "GITHUB_TOKEN", &secrets).is_err());
        assert!(JobDef::validate_virtual_env_key("FH_ARG_", "secret", &secrets).is_err());

        // Malformed keys / prefixes rejected
        for (prefix, key) in [
            ("FH_ARG_", ""),
            ("FH_ARG_", "bad=val"),
            ("FH_ARG_", "bad key"),
            ("FH_ARG_", "bad\nkey"),
            ("FH_ARG_", "___"),
            ("", "1NUMERIC"),
            ("BAD PREFIX", "ok"),
        ] {
            assert!(
                JobDef::validate_virtual_env_key(prefix, key, &secrets).is_err(),
                "expected malformed env ({prefix}, {key}) to be rejected"
            );
        }
    }

    #[test]
    fn effective_virtual_tool_slug_produces_deterministic_clean_slugs() {
        assert_eq!(JobDef::effective_virtual_tool_slug("Get User"), "get_user");
        assert_eq!(
            JobDef::effective_virtual_tool_slug("  Health-Check (v2)!! "),
            "health_check_v2"
        );
        assert_eq!(
            JobDef::effective_virtual_tool_slug("API__v1---users"),
            "api_v1_users"
        );
        assert_eq!(JobDef::effective_virtual_tool_slug("run"), "run");
        assert_eq!(JobDef::effective_virtual_tool_slug(""), "run");
        assert_eq!(JobDef::effective_virtual_tool_slug("   ___---  "), "run");
        assert_eq!(JobDef::effective_virtual_tool_slug("日本語ツール"), "run");
        assert_eq!(
            JobDef::effective_virtual_tool_slug("v2.0/users/{id}"),
            "v2_0_users_id"
        );
    }

    #[test]
    fn services_dropin_dir_loads_single_bundle_overrides_and_skips_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = std::env::temp_dir().join(format!(
            "tachyon_services_d_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        fs::write(
            dir.join("10-single.json"),
            r#"{
                "schemaVersion": "tachyonhub.service/v1",
                "id": "local-api",
                "title": "Local API v1",
                "kind": "server",
                "command": "echo api1",
                "port": 4001
            }"#,
        )
        .unwrap();

        fs::write(
            dir.join("20-bundle.json"),
            r#"{
                "schemaVersion": "tachyonhub.service/v1",
                "services": [
                    {
                        "id": "local-api",
                        "title": "Local API v2",
                        "kind": "server",
                        "command": "echo api2",
                        "port": 4002
                    },
                    {
                        "id": "daily-ping",
                        "title": "Daily Ping",
                        "kind": "one_shot",
                        "command": "echo ok"
                    }
                ]
            }"#,
        )
        .unwrap();

        let outside = std::env::temp_dir().join(format!(
            "tachyon_services_d_outside_{}.json",
            std::process::id()
        ));
        fs::write(&outside, r#"{"id":"evil","title":"Evil","kind":"one_shot","command":"true"}"#).unwrap();
        symlink(&outside, dir.join("30-symlink.json")).unwrap();

        let report = load_services_dropin_dir(&dir);
        assert_eq!(report.files_loaded, 2);
        assert_eq!(report.jobs.len(), 2);
        assert_eq!(report.errors.len(), 1, "expected symlink rejection error");
        let api = report.jobs.iter().find(|j| j.id == "local-api").unwrap();
        assert_eq!(api.title, "Local API v2");
        assert_eq!(api.port, Some(4002));
        assert!(report.jobs.iter().all(|j| j.id != "evil"));

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&outside);
    }
}
