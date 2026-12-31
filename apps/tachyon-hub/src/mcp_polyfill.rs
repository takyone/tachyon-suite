//! Zero-dependency, `#[forbid(unsafe_code)]` MCP Protocol Polyfill Engine & Async Task Store.
//!
//! Provides composable, pure-Rust middleware primitives and an in-process bounded async task
//! supervisor so FeatherHub can seamlessly bridge legacy and modern MCP servers (`2024-11-05`
//! through `2026-07-28`) as well as opted-in virtual services without any external crates or
//! network access:
//! - Protocol version negotiation, `server/discover`, and stateless `_meta` extraction
//! - Declarative polyfill configuration (`GatewayPolyfillConfig`) with `auto`/`force`/`off` modes
//! - Tool catalog enrichment (`annotations`, `outputSchema`, SEP-973 `icons`, `execution.taskSupport`)
//! - Offline SEP-973 local icon encoder (`data:image/png;base64,...`) + unconditional URI sanitizer
//! - Recursive JSON secret scrubber + safe `structuredContent` auto-lifter & version downgrader
//! - Thread-safe, tenant-isolated `PolyfillTaskStore` with dual `2025-11-25` & `2026-07-28` wire views

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::config::config_dir;
use crate::gateway_policy::glob_match;
use crate::icons::validate_local_icon_path;
use crate::policy::{redact_secret_patterns, scrub_exact_secret_values, scrub_secret_values};

// ============================================================================
// 1. Constants & MCP Extension Identifiers
// ============================================================================

#[allow(dead_code)]
pub const MCP_META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
#[allow(dead_code)]
pub const MCP_META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
#[allow(dead_code)]
pub const MCP_META_RELATED_TASK: &str = "io.modelcontextprotocol/related-task";
#[allow(dead_code)]
pub const MCP_TASKS_EXTENSION_ID: &str = "io.modelcontextprotocol/tasks";

#[allow(dead_code)]
pub const DEFAULT_TASK_TTL_MS: u64 = 300_000;
#[allow(dead_code)]
pub const MIN_TASK_TTL_MS: u64 = 5_000;
#[allow(dead_code)]
pub const MAX_TASK_TTL_MS: u64 = 3_600_000;
#[allow(dead_code)]
pub const DEFAULT_TASK_POLL_INTERVAL_MS: u64 = 1_000;
#[allow(dead_code)]
pub const DEFAULT_MAX_CONCURRENT_TASKS: usize = 16;
#[allow(dead_code)]
pub const DEFAULT_MAX_STORED_TASKS: usize = 128;
#[allow(dead_code)]
pub const MAX_TASK_RESULT_BYTES: usize = 512 * 1024;
#[allow(dead_code)]
pub const DEFAULT_MAX_LIFT_BYTES: usize = 256 * 1024;
#[allow(dead_code)]
pub const DEFAULT_MAX_ICON_BYTES: usize = 32 * 1024;

const MAX_JSON_SCRUB_DEPTH: usize = 128;
const MAX_ICON_MEMORY_CACHE_ENTRIES: usize = 256;
const MAX_TASK_LIST_PAGE_SIZE: usize = 100;
const MIN_ICON_BYTES_BUDGET: usize = 1024;
const MAX_ICON_BYTES_BUDGET: usize = 256 * 1024;

static TASK_ID_FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(1);

// ============================================================================
// 2. Protocol Version & Downstream Capabilities
// ============================================================================

/// Ordered MCP protocol versions supported by FeatherHub's polyfill bridge.
///
/// Variant declaration order defines chronological `Ord` for clean feature gating.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub enum McpProtocolVersion {
    #[serde(rename = "2024-11-05")]
    V2024_11_05,
    #[serde(rename = "2025-03-26")]
    V2025_03_26,
    #[serde(rename = "2025-06-18")]
    V2025_06_18,
    #[serde(rename = "2025-11-25")]
    V2025_11_25,
    #[default]
    #[serde(rename = "2026-07-28")]
    V2026_07_28,
}

#[allow(dead_code)]
impl McpProtocolVersion {
    /// All supported protocol versions in chronological order.
    pub const ALL: &'static [Self] = &[
        Self::V2024_11_05,
        Self::V2025_03_26,
        Self::V2025_06_18,
        Self::V2025_11_25,
        Self::V2026_07_28,
    ];

    /// Recommended downstream handshake probe sequence (newest widely deployed -> legacy).
    pub const DOWNSTREAM_PROBE_ORDER: &'static [Self] = &[
        Self::V2025_11_25,
        Self::V2025_03_26,
        Self::V2024_11_05,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V2024_11_05 => "2024-11-05",
            Self::V2025_03_26 => "2025-03-26",
            Self::V2025_06_18 => "2025-06-18",
            Self::V2025_11_25 => "2025-11-25",
            Self::V2026_07_28 => "2026-07-28",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "2024-11-05" => Some(Self::V2024_11_05),
            "2025-03-26" => Some(Self::V2025_03_26),
            "2025-06-18" => Some(Self::V2025_06_18),
            "2025-11-25" => Some(Self::V2025_11_25),
            "2026-07-28" => Some(Self::V2026_07_28),
            _ => None,
        }
    }

    /// Negotiate the effective MCP protocol version given an optional client request and an upper
    /// bound (`max_supported`): echoes `requested` iff supported and `<= max_supported`, otherwise
    /// responds with `max_supported`.
    pub fn negotiate(requested: Option<&str>, max_supported: Self) -> Self {
        match requested.and_then(Self::parse) {
            Some(ver) if ver <= max_supported => ver,
            _ => max_supported,
        }
    }

    pub const fn supports_annotations(self) -> bool {
        !matches!(self, Self::V2024_11_05)
    }

    pub const fn supports_structured_output(self) -> bool {
        matches!(
            self,
            Self::V2025_06_18 | Self::V2025_11_25 | Self::V2026_07_28
        )
    }

    pub const fn supports_icons(self) -> bool {
        matches!(self, Self::V2025_11_25 | Self::V2026_07_28)
    }

    pub const fn supports_tasks_2025(self) -> bool {
        matches!(self, Self::V2025_11_25)
    }

    pub const fn supports_tasks_2026(self) -> bool {
        matches!(self, Self::V2026_07_28)
    }

    pub const fn supports_tasks(self) -> bool {
        self.supports_tasks_2025() || self.supports_tasks_2026()
    }

    pub const fn supports_stateless_discover(self) -> bool {
        matches!(self, Self::V2026_07_28)
    }
}

impl fmt::Display for McpProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Capabilities captured from a downstream MCP server's `initialize` response.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownstreamCapabilities {
    pub protocol_version: McpProtocolVersion,
    #[serde(default)]
    pub native_tasks_2025: bool,
    #[serde(default)]
    pub native_tasks_2026: bool,
    #[serde(default)]
    pub native_tools_list_changed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_icons: Vec<McpIcon>,
}

impl Default for DownstreamCapabilities {
    fn default() -> Self {
        Self {
            protocol_version: McpProtocolVersion::V2024_11_05,
            native_tasks_2025: false,
            native_tasks_2026: false,
            native_tools_list_changed: false,
            server_icons: Vec::new(),
        }
    }
}

#[allow(dead_code)]
impl DownstreamCapabilities {
    /// Extract downstream protocol version, native task support, tools listChanged capability,
    /// and sanitized `serverInfo.icons` from an MCP `initialize` result payload.
    pub fn from_initialize_result(result: &Value, fallback_ver: McpProtocolVersion) -> Self {
        let protocol_version = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .and_then(McpProtocolVersion::parse)
            .unwrap_or(fallback_ver);

        let caps = result.get("capabilities").and_then(Value::as_object);

        let native_tasks_2025 = caps
            .and_then(|c| c.get("tasks"))
            .is_some_and(Value::is_object);

        let native_tasks_2026 = caps
            .and_then(|c| c.get("extensions"))
            .and_then(Value::as_object)
            .and_then(|ext| ext.get(MCP_TASKS_EXTENSION_ID))
            .is_some_and(|v| v.is_object() || v.as_bool() == Some(true));

        let native_tools_list_changed = caps
            .and_then(|c| c.get("tools"))
            .and_then(Value::as_object)
            .and_then(|t| t.get("listChanged"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let raw_icons = result
            .get("serverInfo")
            .and_then(|si| si.get("icons"))
            .or_else(|| result.get("icons"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(McpIcon::from_wire_value)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        // Security sanitizer runs immediately on untrusted downstream icons.
        let server_icons = sanitize_mcp_icons(raw_icons, false);

        Self {
            protocol_version,
            native_tasks_2025,
            native_tasks_2026,
            native_tools_list_changed,
            server_icons,
        }
    }

    pub fn supports_native_tasks(&self) -> bool {
        self.native_tasks_2025 || self.native_tasks_2026
    }

    pub fn supports_native_tasks_for(&self, upstream_ver: McpProtocolVersion) -> bool {
        (upstream_ver.supports_tasks_2025() && self.native_tasks_2025)
            || (upstream_ver.supports_tasks_2026() && self.native_tasks_2026)
    }
}

// ============================================================================
// 3. Declarative Polyfill Config & Tool Metadata Types
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolyfillMode {
    #[default]
    Auto,
    #[serde(alias = "on")]
    Force,
    Off,
}

#[allow(dead_code)]
impl PolyfillMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Force => "force",
            Self::Off => "off",
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskSupportMode {
    Optional,
    Required,
    Forbidden,
}

#[allow(dead_code)]
impl TaskSupportMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Optional => "optional",
            Self::Required => "required",
            Self::Forbidden => "forbidden",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "optional" => Some(Self::Optional),
            "required" => Some(Self::Required),
            "forbidden" => Some(Self::Forbidden),
            _ => None,
        }
    }
}

/// MCP ToolAnnotations (`2025-03-26`+). Strictly enforces `deny_unknown_fields` for
/// declarative policy parsing; use `from_wire_value` for tolerant downstream parsing.
#[allow(dead_code)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolAnnotations {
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
impl ToolAnnotations {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.read_only_hint.is_none()
            && self.destructive_hint.is_none()
            && self.idempotent_hint.is_none()
            && self.open_world_hint.is_none()
    }

    /// Tolerant wire parser for downstream MCP servers that may attach extra fields.
    pub fn from_wire_value(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let parsed = Self {
            title: obj
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_string),
            read_only_hint: obj.get("readOnlyHint").and_then(Value::as_bool),
            destructive_hint: obj.get("destructiveHint").and_then(Value::as_bool),
            idempotent_hint: obj.get("idempotentHint").and_then(Value::as_bool),
            open_world_hint: obj.get("openWorldHint").and_then(Value::as_bool),
        };
        if parsed.is_empty() {
            None
        } else {
            Some(parsed)
        }
    }

    /// Merge fields from `other`: when `overwrite == false` (`Auto`), only fills `None` fields;
    /// when `overwrite == true` (`Force`), replaces any field specified by `other`.
    pub fn merge_from(&mut self, other: &Self, overwrite: bool) {
        if other.title.is_some() && (overwrite || self.title.is_none()) {
            self.title = other.title.clone();
        }
        if other.read_only_hint.is_some() && (overwrite || self.read_only_hint.is_none()) {
            self.read_only_hint = other.read_only_hint;
        }
        if other.destructive_hint.is_some() && (overwrite || self.destructive_hint.is_none()) {
            self.destructive_hint = other.destructive_hint;
        }
        if other.idempotent_hint.is_some() && (overwrite || self.idempotent_hint.is_none()) {
            self.idempotent_hint = other.idempotent_hint;
        }
        if other.open_world_hint.is_some() && (overwrite || self.open_world_hint.is_none()) {
            self.open_world_hint = other.open_world_hint;
        }
    }

    /// Conservative annotations derived strictly from an explicit HTTP method on FeatherHub's
    /// own Virtual `Server` HTTP adapter tools (never guessed from arbitrary MCP tool names!).
    pub fn from_virtual_http_method(method: &str) -> Self {
        match method.trim().to_ascii_uppercase().as_str() {
            "GET" | "HEAD" => Self {
                title: None,
                read_only_hint: Some(true),
                destructive_hint: Some(false),
                idempotent_hint: Some(true),
                open_world_hint: None,
            },
            "DELETE" => Self {
                title: None,
                read_only_hint: Some(false),
                destructive_hint: Some(true),
                idempotent_hint: None,
                open_world_hint: None,
            },
            "PUT" => Self {
                title: None,
                read_only_hint: Some(false),
                destructive_hint: None,
                idempotent_hint: Some(true),
                open_world_hint: None,
            },
            "POST" | "PATCH" => Self {
                title: None,
                read_only_hint: Some(false),
                destructive_hint: None,
                idempotent_hint: None,
                open_world_hint: None,
            },
            _ => Self::default(),
        }
    }
}

/// MCP Tool execution metadata (`2025-11-25`+).
#[allow(dead_code)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_support: Option<TaskSupportMode>,
}

#[allow(dead_code)]
impl ToolExecution {
    pub fn is_empty(&self) -> bool {
        self.task_support.is_none()
    }

    pub fn from_wire_value(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let task_support = obj
            .get("taskSupport")
            .and_then(Value::as_str)
            .and_then(TaskSupportMode::parse);
        let parsed = Self { task_support };
        if parsed.is_empty() {
            None
        } else {
            Some(parsed)
        }
    }
}

/// SEP-973 MCP Icon descriptor (`2025-11-25`+).
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpIcon {
    pub src: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sizes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

#[allow(dead_code)]
impl McpIcon {
    pub fn from_wire_value(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let src = obj.get("src").and_then(Value::as_str)?.to_string();
        let mime_type = obj
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_string);
        let sizes = obj.get("sizes").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        });
        let theme = obj
            .get("theme")
            .and_then(Value::as_str)
            .map(str::to_string);
        Some(Self {
            src,
            mime_type,
            sizes,
            theme,
        })
    }
}

/// Serializable protocol enrichment metadata attached to every Gateway tool entry.
#[allow(dead_code)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayToolMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<McpIcon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<ToolExecution>,
}

#[allow(dead_code)]
impl GatewayToolMeta {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.output_schema.is_none()
            && self.annotations.as_ref().is_none_or(ToolAnnotations::is_empty)
            && self.icons.is_empty()
            && self.execution.as_ref().is_none_or(ToolExecution::is_empty)
    }

    /// Tolerantly extract metadata fields from a downstream `tools/list` item JSON object.
    pub fn from_tool_json(tool: &Value) -> Self {
        let Some(obj) = tool.as_object() else {
            return Self::default();
        };
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let output_schema = obj
            .get("outputSchema")
            .filter(|v| v.is_object())
            .cloned();
        let annotations = obj
            .get("annotations")
            .and_then(ToolAnnotations::from_wire_value);
        let icons = obj
            .get("icons")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(McpIcon::from_wire_value).collect())
            .unwrap_or_default();
        let execution = obj.get("execution").and_then(ToolExecution::from_wire_value);

        Self {
            title,
            output_schema,
            annotations,
            icons,
            execution,
        }
    }

    /// Project this metadata onto a mutable `tools/list` JSON object, inserting present fields
    /// and removing absent/empty fields so downgraded clients never receive stale keys.
    pub fn apply_to_tool_json(&self, tool_obj: &mut Map<String, Value>) {
        match &self.title {
            Some(t) if !t.is_empty() => {
                tool_obj.insert("title".to_string(), Value::String(t.clone()));
            }
            _ => {
                tool_obj.remove("title");
            }
        }
        match &self.output_schema {
            Some(schema) => {
                tool_obj.insert("outputSchema".to_string(), schema.clone());
            }
            None => {
                tool_obj.remove("outputSchema");
            }
        }
        match &self.annotations {
            Some(ann) if !ann.is_empty() => {
                if let Ok(val) = serde_json::to_value(ann) {
                    tool_obj.insert("annotations".to_string(), val);
                }
            }
            _ => {
                tool_obj.remove("annotations");
            }
        }
        if !self.icons.is_empty() {
            if let Ok(val) = serde_json::to_value(&self.icons) {
                tool_obj.insert("icons".to_string(), val);
            }
        } else {
            tool_obj.remove("icons");
        }
        match &self.execution {
            Some(exec) if !exec.is_empty() => {
                if let Ok(val) = serde_json::to_value(exec) {
                    tool_obj.insert("execution".to_string(), val);
                }
            }
            _ => {
                tool_obj.remove("execution");
            }
        }
    }
}

#[allow(dead_code)]
fn default_task_ttl_ms() -> u64 {
    DEFAULT_TASK_TTL_MS
}

#[allow(dead_code)]
fn default_task_poll_interval_ms() -> u64 {
    DEFAULT_TASK_POLL_INTERVAL_MS
}

#[allow(dead_code)]
fn default_max_concurrent_tasks() -> usize {
    DEFAULT_MAX_CONCURRENT_TASKS
}

#[allow(dead_code)]
fn default_max_stored_tasks() -> usize {
    DEFAULT_MAX_STORED_TASKS
}

#[allow(dead_code)]
fn default_max_lift_bytes() -> usize {
    DEFAULT_MAX_LIFT_BYTES
}

#[allow(dead_code)]
fn default_max_icon_bytes() -> usize {
    DEFAULT_MAX_ICON_BYTES
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AsyncTasksPolyfillConfig {
    #[serde(default)]
    pub mode: PolyfillMode,
    #[serde(default = "default_task_ttl_ms")]
    pub default_ttl_ms: u64,
    #[serde(default = "default_task_poll_interval_ms")]
    pub poll_interval_ms: u64,
    #[serde(default = "default_max_concurrent_tasks")]
    pub max_concurrent: usize,
    #[serde(default = "default_max_stored_tasks")]
    pub max_stored: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_promote_ms: Option<u64>,
}

impl Default for AsyncTasksPolyfillConfig {
    fn default() -> Self {
        Self {
            mode: PolyfillMode::Auto,
            default_ttl_ms: DEFAULT_TASK_TTL_MS,
            poll_interval_ms: DEFAULT_TASK_POLL_INTERVAL_MS,
            max_concurrent: DEFAULT_MAX_CONCURRENT_TASKS,
            max_stored: DEFAULT_MAX_STORED_TASKS,
            auto_promote_ms: None,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StructuredOutputPolyfillConfig {
    #[serde(default)]
    pub mode: PolyfillMode,
    #[serde(default = "default_max_lift_bytes")]
    pub max_lift_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap_array_key: Option<String>,
}

impl Default for StructuredOutputPolyfillConfig {
    fn default() -> Self {
        Self {
            mode: PolyfillMode::Auto,
            max_lift_bytes: DEFAULT_MAX_LIFT_BYTES,
            wrap_array_key: None,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnnotationsPolyfillConfig {
    #[serde(default)]
    pub mode: PolyfillMode,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IconsPolyfillConfig {
    #[serde(default)]
    pub mode: PolyfillMode,
    #[serde(default = "default_max_icon_bytes")]
    pub max_icon_bytes: usize,
    #[serde(default)]
    pub strip_remote_icons: bool,
}

impl Default for IconsPolyfillConfig {
    fn default() -> Self {
        Self {
            mode: PolyfillMode::Auto,
            max_icon_bytes: DEFAULT_MAX_ICON_BYTES,
            strip_remote_icons: false,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolPolyfillOverride {
    pub service: String,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_support: Option<TaskSupportMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Single-source-of-truth declarative polyfill policy embedded in `gateway-policy.json`.
#[allow(dead_code)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GatewayPolyfillConfig {
    #[serde(default)]
    pub upstream_max_version: McpProtocolVersion,
    #[serde(default)]
    pub protocol_bridge: PolyfillMode,
    #[serde(default)]
    pub async_tasks: AsyncTasksPolyfillConfig,
    #[serde(default)]
    pub structured_output: StructuredOutputPolyfillConfig,
    #[serde(default)]
    pub annotations: AnnotationsPolyfillConfig,
    #[serde(default)]
    pub icons: IconsPolyfillConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_overrides: Vec<ToolPolyfillOverride>,
}

#[allow(dead_code)]
impl GatewayPolyfillConfig {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    /// Return all `toolOverrides` whose `(service, tool)` glob patterns match `(server_id, tool_name)`.
    pub fn matching_overrides<'a>(
        &'a self,
        server_id: &str,
        tool_name: &str,
    ) -> Vec<&'a ToolPolyfillOverride> {
        if server_id.trim().is_empty() || tool_name.trim().is_empty() {
            return Vec::new();
        }
        self.tool_overrides
            .iter()
            .filter(|ov| {
                !ov.service.trim().is_empty()
                    && !ov.tool.trim().is_empty()
                    && glob_match(&ov.service, server_id)
                    && glob_match(&ov.tool, tool_name)
            })
            .collect()
    }

    /// Effective per-tool timeout override (last matching override with `timeoutMs` wins).
    pub fn effective_timeout_override_ms(&self, server_id: &str, tool_name: &str) -> Option<u64> {
        self.matching_overrides(server_id, tool_name)
            .into_iter()
            .rev()
            .find_map(|ov| ov.timeout_ms)
    }

    /// Effective per-tool `outputSchema` override (last matching override with `outputSchema` wins).
    pub fn effective_output_schema_override<'a>(
        &'a self,
        server_id: &str,
        tool_name: &str,
    ) -> Option<&'a Value> {
        self.matching_overrides(server_id, tool_name)
            .into_iter()
            .rev()
            .find_map(|ov| ov.output_schema.as_ref())
    }

    /// Effective per-tool `taskSupport` override (last matching override with `taskSupport` wins).
    pub fn effective_task_support_override(
        &self,
        server_id: &str,
        tool_name: &str,
    ) -> Option<TaskSupportMode> {
        self.matching_overrides(server_id, tool_name)
            .into_iter()
            .rev()
            .find_map(|ov| ov.task_support)
    }
}

// ============================================================================
// 4. Pure-Rust Base64, SEP-973 Icon Sanitizer & Offline Data-URI Cache
// ============================================================================

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Pure-Rust RFC 4648 standard Base64 encoder (zero crates, `#[forbid(unsafe_code)]`).
#[allow(dead_code)]
pub fn encode_base64(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(BASE64_TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn is_valid_base64_payload(payload: &str) -> bool {
    if payload.is_empty() {
        return false;
    }
    let mut seen_pad = false;
    let mut pad_count = 0usize;
    for b in payload.bytes() {
        if b == b'=' {
            seen_pad = true;
            pad_count += 1;
            if pad_count > 2 {
                return false;
            }
        } else if seen_pad {
            return false;
        } else if !(b.is_ascii_alphanumeric() || b == b'+' || b == b'/') {
            return false;
        }
    }
    true
}

fn is_safe_mcp_icon_src(src: &str, strip_remote: bool) -> bool {
    if src.is_empty() || src != src.trim() || src.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let lower = src.to_ascii_lowercase();
    if let Some(after_data) = lower.strip_prefix("data:") {
        let Some((header, payload_lower)) = after_data.split_once(',') else {
            return false;
        };
        let allowed_header = matches!(
            header,
            "image/png;base64"
                | "image/jpeg;base64"
                | "image/webp;base64"
                | "image/svg+xml;base64"
        );
        if !allowed_header {
            return false;
        }
        // Validate the original-case payload after the first comma.
        let orig_payload = src
            .split_once(',')
            .map(|(_, p)| p)
            .unwrap_or(payload_lower);
        return is_valid_base64_payload(orig_payload);
    }

    if let Some(after_https) = lower.strip_prefix("https://") {
        if strip_remote {
            return false;
        }
        let authority = after_https.split(['/', '?', '#']).next().unwrap_or("");
        return !authority.is_empty() && !authority.contains('@');
    }

    false
}

/// Security sanitizer for SEP-973 `icons[]` arrays (ALWAYS executes even when `icons.mode == Off`).
///
/// Rejects `file://`, `javascript:`, `http://`, raw non-base64 `data:`, non-image `data:`, and
/// control/whitespace characters. Strips `https://` entries whenever `strip_remote == true`.
#[allow(dead_code)]
pub fn sanitize_mcp_icons(icons: Vec<McpIcon>, strip_remote: bool) -> Vec<McpIcon> {
    let mut out = Vec::with_capacity(icons.len());
    for icon in icons {
        let trimmed_src = icon.src.trim();
        if !is_safe_mcp_icon_src(trimmed_src, strip_remote) {
            continue;
        }
        let mime_type = icon
            .mime_type
            .as_deref()
            .map(str::trim)
            .filter(|m| {
                !m.is_empty()
                    && m.len() <= 64
                    && !m.chars().any(|c| c.is_control() || c.is_whitespace())
                    && m.to_ascii_lowercase().starts_with("image/")
            })
            .map(str::to_string);

        let sizes = icon.sizes.and_then(|list| {
            let clean: Vec<String> = list
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 32
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'x' || b == b'X')
                })
                .collect();
            if clean.is_empty() {
                None
            } else {
                Some(clean)
            }
        });

        let theme = icon
            .theme
            .as_deref()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| matches!(t.as_str(), "light" | "dark"));

        out.push(McpIcon {
            src: trimmed_src.to_string(),
            mime_type,
            sizes,
            theme,
        });
    }
    out
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct IconCacheKey {
    canonical_path: PathBuf,
    len: u64,
    mtime_secs: u64,
    max_icon_bytes: usize,
}

/// Offline SEP-973 local icon encoder and memory/disk cache (`~/.config/feather-hub/icons_cache`).
///
/// Never makes network requests: validates local paths via `crate::icons::validate_local_icon_path`,
/// rasterizes `.svg` files via macOS `/usr/bin/qlmanage -t -s 64`, and downscales oversized rasters
/// via `/usr/bin/sips -Z 64 -s format png` into cached `mcp64_<hash>.png` files.
#[allow(dead_code)]
pub struct IconDataUriCache {
    cache_dir: PathBuf,
    entries: Mutex<HashMap<IconCacheKey, McpIcon>>,
}

impl Default for IconDataUriCache {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
impl IconDataUriCache {
    pub fn new() -> Self {
        Self::with_cache_dir(config_dir().join("icons_cache"))
    }

    pub fn with_cache_dir(cache_dir: PathBuf) -> Self {
        Self {
            cache_dir,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Encode a local icon file as a size-bounded `data:image/...;base64,...` `McpIcon`.
    pub fn encode_local_icon(&self, raw_path: &str, max_icon_bytes: usize) -> Result<McpIcon, String> {
        let validated = validate_local_icon_path(raw_path)?;
        let meta = fs::metadata(&validated)
            .map_err(|e| format!("Icon file unreadable ({}): {e}", validated.display()))?;
        if !meta.is_file() {
            return Err(format!(
                "Icon path is not a regular file: {}",
                validated.display()
            ));
        }

        let canonical = fs::canonicalize(&validated).unwrap_or(validated);
        let mtime_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let budget = if max_icon_bytes == 0 {
            DEFAULT_MAX_ICON_BYTES
        } else {
            max_icon_bytes.clamp(MIN_ICON_BYTES_BUDGET, MAX_ICON_BYTES_BUDGET)
        };

        let key = IconCacheKey {
            canonical_path: canonical.clone(),
            len: meta.len(),
            mtime_secs,
            max_icon_bytes: budget,
        };

        {
            let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = guard.get(&key) {
                return Ok(hit.clone());
            }
        }

        let ext = canonical
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        let (bytes, mime_type, forced_size): (Vec<u8>, &'static str, Option<String>) =
            if ext == "svg" {
                let png_path = self.rasterize_to_mcp64_png(&canonical, meta.len(), mtime_secs, true)?;
                let png_bytes = self.read_within_budget(&png_path, budget)?;
                (png_bytes, "image/png", Some("64x64".to_string()))
            } else if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp")
                && (meta.len() as usize) <= budget
            {
                let raw_bytes = fs::read(&canonical)
                    .map_err(|e| format!("Failed reading icon {}: {e}", canonical.display()))?;
                if raw_bytes.is_empty() {
                    return Err("Icon file is empty".to_string());
                }
                let mime = match ext.as_str() {
                    "png" => "image/png",
                    "webp" => "image/webp",
                    _ => "image/jpeg",
                };
                (raw_bytes, mime, None)
            } else {
                let png_path =
                    self.rasterize_to_mcp64_png(&canonical, meta.len(), mtime_secs, false)?;
                let png_bytes = self.read_within_budget(&png_path, budget)?;
                (png_bytes, "image/png", Some("64x64".to_string()))
            };

        let sizes = if mime_type == "image/png" {
            png_dimensions(&bytes)
                .map(|(w, h)| vec![format!("{w}x{h}")])
                .or_else(|| forced_size.map(|s| vec![s]))
        } else {
            forced_size.map(|s| vec![s])
        };

        let icon = McpIcon {
            src: format!("data:{mime_type};base64,{}", encode_base64(&bytes)),
            mime_type: Some(mime_type.to_string()),
            sizes,
            theme: None,
        };

        {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= MAX_ICON_MEMORY_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(key, icon.clone());
        }

        Ok(icon)
    }

    fn read_within_budget(&self, png_path: &Path, budget: usize) -> Result<Vec<u8>, String> {
        let bytes = fs::read(png_path)
            .map_err(|e| format!("Failed reading cached icon PNG {}: {e}", png_path.display()))?;
        if bytes.is_empty() {
            return Err("Cached icon PNG is empty".to_string());
        }
        if bytes.len() <= budget {
            return Ok(bytes);
        }

        // One offline 32px retry via /usr/bin/sips if 64px PNG still exceeded tight budget.
        let tmp_32 = png_path.with_extension("32.tmp.png");
        let status = Command::new("/usr/bin/sips")
            .args(["-Z", "32", "-s", "format", "png"])
            .arg(png_path)
            .arg("--out")
            .arg(&tmp_32)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        let retry_bytes = if matches!(status, Ok(st) if st.success()) && tmp_32.is_file() {
            fs::read(&tmp_32).ok()
        } else {
            None
        };
        let _ = fs::remove_file(&tmp_32);

        if let Some(smaller) = retry_bytes
            && !smaller.is_empty()
            && smaller.len() <= budget
        {
            return Ok(smaller);
        }

        Err(format!(
            "Encoded icon ({} bytes) exceeds maxIconBytes budget ({budget} bytes)",
            bytes.len()
        ))
    }

    fn rasterize_to_mcp64_png(
        &self,
        canonical: &Path,
        len: u64,
        mtime_secs: u64,
        prefer_qlmanage: bool,
    ) -> Result<PathBuf, String> {
        let key_str = format!("mcp64|{}|{}|{}", canonical.to_string_lossy(), len, mtime_secs);
        let hash = fnv1a_64(key_str.as_bytes());
        let target = self.cache_dir.join(format!("mcp64_{hash:016x}.png"));

        if target.is_file() {
            return Ok(target);
        }

        fs::create_dir_all(&self.cache_dir).map_err(|e| {
            format!(
                "Failed creating icon cache dir {}: {e}",
                self.cache_dir.display()
            )
        })?;
        let _ = fs::set_permissions(&self.cache_dir, fs::Permissions::from_mode(0o700));

        let work_dir = self
            .cache_dir
            .join(format!(".tmp_mcp64_{}_{:016x}", std::process::id(), hash));
        let _ = fs::remove_dir_all(&work_dir);
        fs::create_dir_all(&work_dir)
            .map_err(|e| format!("Failed creating temp icon dir: {e}"))?;

        let result = if prefer_qlmanage {
            run_qlmanage_64(canonical, &work_dir, &target)
        } else {
            run_sips_64(canonical, &work_dir, &target)
                .or_else(|_| run_qlmanage_64(canonical, &work_dir, &target))
        };

        let _ = fs::remove_dir_all(&work_dir);
        result
    }
}

fn run_qlmanage_64(canonical: &Path, work_dir: &Path, target: &Path) -> Result<PathBuf, String> {
    let status = Command::new("/usr/bin/qlmanage")
        .args(["-t", "-s", "64", "-o"])
        .arg(work_dir)
        .arg(canonical)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed running /usr/bin/qlmanage: {e}"))?;

    let produced = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .map(|name| work_dir.join(format!("{name}.png")));

    match produced {
        Some(p) if status.success() && p.is_file() => {
            fs::rename(&p, target)
                .or_else(|_| fs::copy(&p, target).map(|_| ()))
                .map_err(|e| format!("Failed caching mcp64 icon PNG: {e}"))?;
            Ok(target.to_path_buf())
        }
        _ => Err(format!("qlmanage rasterization failed with status {status}")),
    }
}

fn run_sips_64(canonical: &Path, work_dir: &Path, target: &Path) -> Result<PathBuf, String> {
    let tmp_out = work_dir.join("out.png");
    let status = Command::new("/usr/bin/sips")
        .args(["-Z", "64", "-s", "format", "png"])
        .arg(canonical)
        .arg("--out")
        .arg(&tmp_out)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed running /usr/bin/sips: {e}"))?;

    if status.success() && tmp_out.is_file() {
        fs::rename(&tmp_out, target)
            .or_else(|_| fs::copy(&tmp_out, target).map(|_| ()))
            .map_err(|e| format!("Failed caching sips icon PNG: {e}"))?;
        Ok(target.to_path_buf())
    } else {
        Err(format!("sips downscale failed with status {status}"))
    }
}

// ============================================================================
// 5. Pure Polyfill Middleware Hooks (Protocol Bridge, Catalog, Result Adapter)
// ============================================================================

/// Build the upstream MCP `initialize` `capabilities` object for a negotiated protocol version.
#[allow(dead_code)]
pub fn build_initialize_capabilities(
    ver: McpProtocolVersion,
    cfg: &GatewayPolyfillConfig,
) -> Value {
    let mut caps = Map::new();
    caps.insert("tools".to_string(), json!({}));
    caps.insert("prompts".to_string(), json!({}));

    if cfg.async_tasks.mode.is_enabled() {
        if ver.supports_tasks_2025() {
            caps.insert(
                "tasks".to_string(),
                json!({
                    "list": {},
                    "cancel": {},
                    "requests": {
                        "tools": {
                            "call": {}
                        }
                    }
                }),
            );
        } else if ver.supports_tasks_2026() {
            caps.insert(
                "extensions".to_string(),
                json!({
                    MCP_TASKS_EXTENSION_ID: {}
                }),
            );
        }
    }

    Value::Object(caps)
}

/// Build the `2026-07-28` stateless `server/discover` response payload.
#[allow(dead_code)]
pub fn build_server_discover_result(
    server_name: &str,
    version: &str,
    cfg: &GatewayPolyfillConfig,
    server_icons: &[McpIcon],
) -> Value {
    let mut server_info = Map::new();
    server_info.insert("name".to_string(), Value::String(server_name.to_string()));
    server_info.insert("version".to_string(), Value::String(version.to_string()));
    server_info.insert("title".to_string(), Value::String(server_name.to_string()));

    let sanitized_icons = sanitize_mcp_icons(server_icons.to_vec(), cfg.icons.strip_remote_icons);
    if !sanitized_icons.is_empty()
        && let Ok(icons_val) = serde_json::to_value(&sanitized_icons)
    {
        server_info.insert("icons".to_string(), icons_val);
    }

    let capabilities = build_initialize_capabilities(McpProtocolVersion::V2026_07_28, cfg);

    json!({
        "protocolVersion": McpProtocolVersion::V2026_07_28.as_str(),
        "serverInfo": Value::Object(server_info),
        "capabilities": capabilities
    })
}

/// Extract optional stateless `2026-07-28` per-request `_meta` protocol version and client
/// capabilities from JSON-RPC `params`.
#[allow(dead_code)]
pub fn extract_stateless_meta(params: &Value) -> (Option<McpProtocolVersion>, Option<Value>) {
    let Some(meta) = params.get("_meta").and_then(Value::as_object) else {
        return (None, None);
    };
    let ver = meta
        .get(MCP_META_PROTOCOL_VERSION)
        .and_then(Value::as_str)
        .and_then(McpProtocolVersion::parse);
    let client_caps = meta
        .get(MCP_META_CLIENT_CAPABILITIES)
        .filter(|v| v.is_object())
        .cloned();
    (ver, client_caps)
}

/// Check whether a client's capabilities object advertises the `2026-07-28` tasks extension.
#[allow(dead_code)]
pub fn client_supports_tasks_2026(client_caps: Option<&Value>) -> bool {
    client_caps
        .and_then(|c| c.get("extensions"))
        .and_then(Value::as_object)
        .and_then(|ext| ext.get(MCP_TASKS_EXTENSION_ID))
        .is_some_and(|v| v.is_object() || v.as_bool() == Some(true))
}

/// Stage-3 call routing decision for synchronous vs async-task execution.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallDecision {
    DirectCall,
    PassthroughNativeTask,
    SpawnPolyfillTask,
    RejectTaskForbidden,
    RejectTaskRequired,
}

/// Pure routing decision for a `tools/call` invocation combining upstream version, downstream
/// native task support, policy mode, and per-tool `taskSupport` overrides.
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub fn decide_call_execution(
    upstream_ver: McpProtocolVersion,
    server_id: &str,
    tool_name: &str,
    ds_caps: &DownstreamCapabilities,
    cfg: &GatewayPolyfillConfig,
    explicit_task_requested: bool,
    client_tasks_2026: bool,
) -> CallDecision {
    let override_task_support = cfg.effective_task_support_override(server_id, tool_name);

    if explicit_task_requested {
        if override_task_support == Some(TaskSupportMode::Forbidden) {
            return CallDecision::RejectTaskForbidden;
        }
        return match cfg.async_tasks.mode {
            PolyfillMode::Off => {
                if ds_caps.supports_native_tasks_for(upstream_ver) {
                    CallDecision::PassthroughNativeTask
                } else {
                    CallDecision::DirectCall
                }
            }
            PolyfillMode::Auto => {
                if ds_caps.supports_native_tasks_for(upstream_ver) {
                    CallDecision::PassthroughNativeTask
                } else {
                    CallDecision::SpawnPolyfillTask
                }
            }
            PolyfillMode::Force => CallDecision::SpawnPolyfillTask,
        };
    }

    if override_task_support == Some(TaskSupportMode::Required) {
        if upstream_ver.supports_tasks_2026()
            && client_tasks_2026
            && cfg.async_tasks.mode.is_enabled()
        {
            return if cfg.async_tasks.mode == PolyfillMode::Auto && ds_caps.native_tasks_2026 {
                CallDecision::PassthroughNativeTask
            } else {
                CallDecision::SpawnPolyfillTask
            };
        }
        if upstream_ver.supports_tasks() {
            return CallDecision::RejectTaskRequired;
        }
    }

    CallDecision::DirectCall
}

/// Enrich and version-adapt a tool's `GatewayToolMeta` according to the `Auto` / `Force` / `Off`
/// passthrough matrix, matching `toolOverrides` globs, SEP-973 icon encoder + sanitizer, and
/// negotiated upstream protocol version.
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub fn enrich_tool_meta(
    upstream_ver: McpProtocolVersion,
    server_id: &str,
    tool_name: &str,
    service_icon_path: Option<&str>,
    ds_caps: &DownstreamCapabilities,
    cfg: &GatewayPolyfillConfig,
    meta: &mut GatewayToolMeta,
    icon_cache: &IconDataUriCache,
) {
    let overrides = cfg.matching_overrides(server_id, tool_name);

    // 1. Annotations (NEVER auto-guess readOnlyHint from tool name prefixes!)
    if cfg.annotations.mode.is_enabled() {
        let overwrite = cfg.annotations.mode == PolyfillMode::Force;
        for ov in &overrides {
            if let Some(ref ov_ann) = ov.annotations {
                match meta.annotations.as_mut() {
                    Some(existing) => existing.merge_from(ov_ann, overwrite),
                    None => meta.annotations = Some(ov_ann.clone()),
                }
            }
        }
    }
    if meta.annotations.as_ref().is_some_and(ToolAnnotations::is_empty) {
        meta.annotations = None;
    }

    // 2. Output schema (`structuredOutput`)
    if cfg.structured_output.mode.is_enabled() {
        let override_schema = overrides
            .iter()
            .rev()
            .find_map(|ov| ov.output_schema.as_ref());
        if let Some(schema) = override_schema {
            match cfg.structured_output.mode {
                PolyfillMode::Auto => {
                    if meta.output_schema.is_none() {
                        meta.output_schema = Some(schema.clone());
                    }
                }
                PolyfillMode::Force => {
                    meta.output_schema = Some(schema.clone());
                }
                PolyfillMode::Off => {}
            }
        }
    }

    // 3. SEP-973 Icons — ALWAYS sanitize downstream icons unconditionally (even in `Off` mode!)
    meta.icons = sanitize_mcp_icons(
        std::mem::take(&mut meta.icons),
        cfg.icons.strip_remote_icons,
    );

    if cfg.icons.mode.is_enabled() {
        let override_icon_path = overrides
            .iter()
            .rev()
            .find_map(|ov| ov.icon_path.as_deref());

        let resolve_local_icon = || -> Option<McpIcon> {
            if let Some(ov_path) = override_icon_path
                && let Ok(encoded) = icon_cache.encode_local_icon(ov_path, cfg.icons.max_icon_bytes)
            {
                return Some(encoded);
            }
            if let Some(svc_path) = service_icon_path
                && let Ok(encoded) =
                    icon_cache.encode_local_icon(svc_path, cfg.icons.max_icon_bytes)
            {
                return Some(encoded);
            }
            None
        };

        let fallback_server_icons = || {
            sanitize_mcp_icons(ds_caps.server_icons.clone(), cfg.icons.strip_remote_icons)
        };

        match cfg.icons.mode {
            PolyfillMode::Auto => {
                if meta.icons.is_empty() {
                    if let Some(encoded) = resolve_local_icon() {
                        meta.icons = vec![encoded];
                    } else {
                        meta.icons = fallback_server_icons();
                    }
                }
            }
            PolyfillMode::Force => {
                if let Some(encoded) = resolve_local_icon() {
                    meta.icons = vec![encoded];
                } else if meta.icons.is_empty() {
                    meta.icons = fallback_server_icons();
                }
            }
            PolyfillMode::Off => {}
        }
    }

    // 4. Execution (`taskSupport`)
    if cfg.async_tasks.mode.is_enabled() {
        let override_task_support = overrides.iter().rev().find_map(|ov| ov.task_support);
        match cfg.async_tasks.mode {
            PolyfillMode::Auto => {
                let has_native_decl = meta
                    .execution
                    .as_ref()
                    .and_then(|e| e.task_support)
                    .is_some();
                if !has_native_decl {
                    if let Some(ts) = override_task_support {
                        meta.execution = Some(ToolExecution {
                            task_support: Some(ts),
                        });
                    } else if !ds_caps.supports_native_tasks() {
                        meta.execution = Some(ToolExecution {
                            task_support: Some(TaskSupportMode::Optional),
                        });
                    }
                }
            }
            PolyfillMode::Force => {
                meta.execution = Some(ToolExecution {
                    task_support: Some(override_task_support.unwrap_or(TaskSupportMode::Optional)),
                });
            }
            PolyfillMode::Off => {}
        }
    }
    if meta.execution.as_ref().is_some_and(ToolExecution::is_empty) {
        meta.execution = None;
    }

    // 5. Strict version-appropriate field stripping for older upstream clients.
    if !upstream_ver.supports_annotations() {
        meta.annotations = None;
    }
    if !upstream_ver.supports_structured_output() {
        meta.output_schema = None;
        meta.title = None;
    }
    if !upstream_ver.supports_icons() {
        meta.icons.clear();
        meta.execution = None;
    }
}

// ============================================================================
// 6. Recursive JSON Secret Scrubber & Structured Output Auto-Lifter
// ============================================================================

fn scrub_json_value_secrets_inner(
    val: &mut Value,
    exact_secrets: &[String],
    redact_patterns: bool,
    depth: usize,
) {
    if depth > MAX_JSON_SCRUB_DEPTH {
        return;
    }
    match val {
        Value::String(s) => {
            if !s.is_empty() {
                if redact_patterns {
                    *s = scrub_secret_values(s, exact_secrets);
                } else if !exact_secrets.is_empty() {
                    *s = scrub_exact_secret_values(s, exact_secrets);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                scrub_json_value_secrets_inner(item, exact_secrets, redact_patterns, depth + 1);
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                scrub_json_value_secrets_inner(child, exact_secrets, redact_patterns, depth + 1);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Recursively scrub EVERY `Value::String` leaf inside an arbitrary JSON value (`content[]`,
/// `structuredContent`, nested objects/arrays) using Keychain exact secret values and optional
/// token/PEM pattern redaction.
#[allow(dead_code)]
pub fn scrub_json_value_secrets(
    val: &mut Value,
    exact_secrets: &[String],
    redact_patterns: bool,
) {
    scrub_json_value_secrets_inner(val, exact_secrets, redact_patterns, 0);
}

fn conforms_to_output_schema(candidate: &Value, schema: &Value) -> bool {
    let Some(schema_obj) = schema.as_object() else {
        return true;
    };

    if let Some(expected_type) = schema_obj.get("type").and_then(Value::as_str) {
        let type_ok = match expected_type {
            "object" => candidate.is_object(),
            "array" => candidate.is_array(),
            "string" => candidate.is_string(),
            "number" => candidate.is_number(),
            "integer" => candidate.is_i64() || candidate.is_u64(),
            "boolean" => candidate.is_boolean(),
            "null" => candidate.is_null(),
            _ => true,
        };
        if !type_ok {
            return false;
        }
    }

    if let (Some(cand_obj), Some(req_arr)) = (
        candidate.as_object(),
        schema_obj.get("required").and_then(Value::as_array),
    ) {
        for req in req_arr {
            if let Some(key) = req.as_str()
                && !cand_obj.contains_key(key)
            {
                return false;
            }
        }
    }

    true
}

fn ensure_text_content_fallback(obj: &mut Map<String, Value>, fallback_val: &Value) {
    let has_content = obj
        .get("content")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    if !has_content {
        let pretty =
            serde_json::to_string_pretty(fallback_val).unwrap_or_else(|_| fallback_val.to_string());
        obj.insert(
            "content".to_string(),
            json!([{
                "type": "text",
                "text": pretty
            }]),
        );
    }
}

/// Stage 4 + Stage 5 CallToolResult pipeline:
/// 1. ALWAYS runs `scrub_json_value_secrets` FIRST across every string leaf.
/// 2. Downgrades `< 2025-06-18` clients by stripping `structuredContent` (synthesizing a
///    pretty-JSON text `content[]` block if `content` was missing/empty).
/// 3. Bypasses structured lifting when `isError == true`.
/// 4. In `Auto` / `Force` on `>= 2025-06-18`, safely lifts single-text JSON payloads (capped at
///    `maxLiftBytes`, no markdown fence stripping), enforces the JSON Object rule on
///    `2025-06-18`/`2025-11-25` (or wraps arrays with `wrapArrayKey`), validates against any
///    declared `outputSchema`, and ALWAYS preserves `content[]` alongside `structuredContent`.
#[allow(dead_code)]
pub fn transform_call_tool_result(
    upstream_ver: McpProtocolVersion,
    cfg: &GatewayPolyfillConfig,
    output_schema: Option<&Value>,
    exact_secrets: &[String],
    redact_patterns: bool,
    raw_result: &mut Value,
) {
    // Stage 4: Secret scrubbing ALWAYS runs FIRST!
    scrub_json_value_secrets(raw_result, exact_secrets, redact_patterns);

    let Some(obj) = raw_result.as_object_mut() else {
        return;
    };

    // Stage 5a: Pre-2025-06-18 version downgrade strip.
    if !upstream_ver.supports_structured_output() {
        if let Some(sc) = obj.remove("structuredContent") {
            ensure_text_content_fallback(obj, &sc);
        }
        return;
    }

    // Stage 5b: Tool error responses bypass structuredContent lifting per MCP spec.
    if obj.get("isError").and_then(Value::as_bool) == Some(true) {
        return;
    }

    // Stage 5c: Respect PolyfillMode (`Off` / `Auto` passthrough).
    let mode = cfg.structured_output.mode;
    if mode == PolyfillMode::Off {
        return;
    }

    let wrap_key = cfg
        .structured_output
        .wrap_array_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty());

    if mode == PolyfillMode::Auto
        && let Some(existing_sc) = obj.get("structuredContent").filter(|v| !v.is_null()).cloned()
    {
        // On 2025-06-18 / 2025-11-25, structuredContent MUST be a JSON Object.
        if upstream_ver < McpProtocolVersion::V2026_07_28 && !existing_sc.is_object() {
            if existing_sc.is_array()
                && let Some(key) = wrap_key
            {
                let mut wrapped = Map::new();
                wrapped.insert(key.to_string(), existing_sc);
                obj.insert("structuredContent".to_string(), Value::Object(wrapped));
            } else {
                obj.remove("structuredContent");
                ensure_text_content_fallback(obj, &existing_sc);
            }
        }
        return;
    }

    // Stage 5d: Safe auto-lifting from single-text content[0].text.
    let single_text = match obj.get("content").and_then(Value::as_array) {
        Some(blocks) if blocks.len() == 1 => {
            let first = &blocks[0];
            if first.get("type").and_then(Value::as_str) == Some("text") {
                first.get("text").and_then(Value::as_str)
            } else {
                None
            }
        }
        _ => None,
    };

    let Some(raw_text) = single_text else {
        return;
    };
    if raw_text.len() > cfg.structured_output.max_lift_bytes {
        return;
    }
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        return;
    }

    // Never strip markdown fences: only pure JSON values starting with `{` or `[` are considered.
    let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
        return;
    };

    let candidate = match parsed {
        Value::Object(_) => parsed,
        Value::Array(_) => {
            if let Some(key) = wrap_key {
                let mut wrapped = Map::new();
                wrapped.insert(key.to_string(), parsed);
                Value::Object(wrapped)
            } else if upstream_ver >= McpProtocolVersion::V2026_07_28
                && output_schema
                    .and_then(|s| s.get("type"))
                    .and_then(Value::as_str)
                    == Some("array")
            {
                parsed
            } else {
                return;
            }
        }
        // Top-level primitives (strings/numbers/bools/null) are never auto-lifted from text.
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => return,
    };

    if let Some(schema) = output_schema
        && !conforms_to_output_schema(&candidate, schema)
    {
        return;
    }

    // Always preserve `content[]` alongside `structuredContent`!
    obj.insert("structuredContent".to_string(), candidate);
}

/// Convenience namespace grouping the pure polyfill pipeline hooks.
#[allow(dead_code)]
pub struct PolyfillPipeline;

#[allow(dead_code)]
impl PolyfillPipeline {
    pub fn build_initialize_capabilities(
        ver: McpProtocolVersion,
        cfg: &GatewayPolyfillConfig,
    ) -> Value {
        build_initialize_capabilities(ver, cfg)
    }

    pub fn build_server_discover_result(
        server_name: &str,
        version: &str,
        cfg: &GatewayPolyfillConfig,
        server_icons: &[McpIcon],
    ) -> Value {
        build_server_discover_result(server_name, version, cfg, server_icons)
    }

    pub fn extract_stateless_meta(params: &Value) -> (Option<McpProtocolVersion>, Option<Value>) {
        extract_stateless_meta(params)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enrich_tool_meta(
        upstream_ver: McpProtocolVersion,
        server_id: &str,
        tool_name: &str,
        service_icon_path: Option<&str>,
        ds_caps: &DownstreamCapabilities,
        cfg: &GatewayPolyfillConfig,
        meta: &mut GatewayToolMeta,
        icon_cache: &IconDataUriCache,
    ) {
        enrich_tool_meta(
            upstream_ver,
            server_id,
            tool_name,
            service_icon_path,
            ds_caps,
            cfg,
            meta,
            icon_cache,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn decide_call_execution(
        upstream_ver: McpProtocolVersion,
        server_id: &str,
        tool_name: &str,
        ds_caps: &DownstreamCapabilities,
        cfg: &GatewayPolyfillConfig,
        explicit_task_requested: bool,
        client_tasks_2026: bool,
    ) -> CallDecision {
        decide_call_execution(
            upstream_ver,
            server_id,
            tool_name,
            ds_caps,
            cfg,
            explicit_task_requested,
            client_tasks_2026,
        )
    }

    pub fn transform_call_tool_result(
        upstream_ver: McpProtocolVersion,
        cfg: &GatewayPolyfillConfig,
        output_schema: Option<&Value>,
        exact_secrets: &[String],
        redact_patterns: bool,
        raw_result: &mut Value,
    ) {
        transform_call_tool_result(
            upstream_ver,
            cfg,
            output_schema,
            exact_secrets,
            redact_patterns,
            raw_result,
        );
    }
}

// ============================================================================
// 7. In-Process Bounded Async Task Store (`PolyfillTaskStore`)
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Working,
    InputRequired,
    Completed,
    Failed,
    Cancelled,
}

#[allow(dead_code)]
impl TaskStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::InputRequired => "input_required",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskStoreError {
    NotFound,
    ConcurrencyLimitReached { max_concurrent: usize },
    AlreadyTerminal { status: TaskStatus },
    NotAwaitingInput,
    NotReady { status: TaskStatus },
    Cancelled,
    InvalidParams(String),
}

#[allow(dead_code)]
impl TaskStoreError {
    /// Standard JSON-RPC 2.0 error code for this task store error.
    pub fn json_rpc_code(&self) -> i64 {
        match self {
            Self::NotFound
            | Self::AlreadyTerminal { .. }
            | Self::NotAwaitingInput
            | Self::InvalidParams(_) => -32602,
            Self::ConcurrencyLimitReached { .. } => -32001,
            Self::NotReady { .. } => -32002,
            Self::Cancelled => -32003,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NotFound => "Unknown taskId".to_string(),
            Self::ConcurrencyLimitReached { max_concurrent } => format!(
                "Async task concurrency limit reached (maxConcurrent={max_concurrent})"
            ),
            Self::AlreadyTerminal { status } => format!(
                "Cannot cancel task in terminal status '{}'",
                status.as_str()
            ),
            Self::NotAwaitingInput => "Task is not awaiting input".to_string(),
            Self::NotReady { status } => format!(
                "Task result is not ready (current status: '{}')",
                status.as_str()
            ),
            Self::Cancelled => "Task was cancelled".to_string(),
            Self::InvalidParams(msg) => msg.clone(),
        }
    }
}

impl fmt::Display for TaskStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

/// Immutable snapshot of a stored async task for wire projection and inspection.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRecord {
    pub task_id: String,
    pub owner_profile: String,
    pub server_id: String,
    pub tool_name: String,
    pub status: TaskStatus,
    pub status_message: Option<String>,
    pub created_at: String,
    pub last_updated_at: String,
    pub created_at_ms: u64,
    pub last_updated_ms: u64,
    pub ttl_ms: u64,
    pub poll_interval_ms: u64,
    pub result_payload: Option<Value>,
    pub error_payload: Option<Value>,
}

type CancelHook = Box<dyn FnOnce() + Send>;

struct TaskEntry {
    record: TaskRecord,
    created_seq: u64,
    update_seq: u64,
    expires_at_mono_ms: u64,
    last_updated_mono_ms: u64,
    cancelled_flag: Arc<AtomicBool>,
    cancel_hook: Option<CancelHook>,
}

struct TaskStoreInner {
    tasks: HashMap<String, TaskEntry>,
    next_seq: u64,
    default_ttl_ms: u64,
    poll_interval_ms: u64,
    max_concurrent: usize,
    max_stored: usize,
}

impl TaskStoreInner {
    fn bump_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1);
        self.next_seq
    }
}

fn normalize_owner_profile(profile: &str) -> String {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed.to_ascii_lowercase()
    }
}

/// Convert Unix epoch seconds to ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`) with zero external crates.
/// Uses Howard Hinnant's civil-from-days Gregorian algorithm.
#[allow(dead_code)]
pub fn format_unix_secs_iso8601(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn now_wall_ms_and_iso() -> (u64, String) {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let ms = dur.as_millis() as u64;
    let iso = format_unix_secs_iso8601(dur.as_secs());
    (ms, iso)
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e3779b97f4a7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

fn generate_opaque_task_id() -> String {
    let mut bytes = [0u8; 16];
    let got_os_random = File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok();

    if !got_os_random {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let cnt = TASK_ID_FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id() as u64;
        let a = splitmix64(nanos ^ (pid << 32) ^ cnt);
        let b = splitmix64(a ^ cnt.wrapping_mul(0x517cc1b727220a95));
        bytes[..8].copy_from_slice(&a.to_le_bytes());
        bytes[8..].copy_from_slice(&b.to_le_bytes());
    }

    let mut id = String::with_capacity(36);
    id.push_str("fht_");
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in bytes {
        id.push(HEX[(b >> 4) as usize] as char);
        id.push(HEX[(b & 0x0f) as usize] as char);
    }
    id
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    &s[..idx]
}

fn enforce_task_result_size_cap(result: Value) -> Value {
    let encoded_len = serde_json::to_vec(&result).map(|v| v.len()).unwrap_or(usize::MAX);
    if encoded_len <= MAX_TASK_RESULT_BYTES {
        return result;
    }

    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let source_text = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|b| b.get("text"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| result.to_string());

    let suffix = "\n[truncated: task result exceeded 512 KiB limit]";
    // Leave ample room for JSON escaping overhead so final serialized JSON stays <= MAX_TASK_RESULT_BYTES.
    let mut max_raw = (MAX_TASK_RESULT_BYTES / 2).saturating_sub(suffix.len() + 128);
    loop {
        let prefix = truncate_utf8_prefix(&source_text, max_raw);
        let text = format!("{prefix}{suffix}");
        let mut obj = Map::new();
        obj.insert(
            "content".to_string(),
            json!([{ "type": "text", "text": text }]),
        );
        if is_error {
            obj.insert("isError".to_string(), Value::Bool(true));
        }
        let candidate = Value::Object(obj);
        if serde_json::to_vec(&candidate)
            .map(|v| v.len() <= MAX_TASK_RESULT_BYTES)
            .unwrap_or(false)
            || max_raw == 0
        {
            return candidate;
        }
        max_raw /= 2;
    }
}

fn attach_related_task_meta(mut payload: Value, task_id: &str) -> Value {
    if !payload.is_object() {
        payload = json!({
            "content": [{ "type": "text", "text": payload.to_string() }]
        });
    }
    if let Some(obj) = payload.as_object_mut() {
        let meta_val = obj
            .entry("_meta".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !meta_val.is_object() {
            *meta_val = Value::Object(Map::new());
        }
        if let Some(meta_obj) = meta_val.as_object_mut() {
            meta_obj.insert(
                MCP_META_RELATED_TASK.to_string(),
                json!({ "taskId": task_id }),
            );
        }
    }
    payload
}

/// Project a `TaskRecord` to its core MCP `Task` JSON object for the requested protocol version.
#[allow(dead_code)]
pub fn project_task_object(ver: McpProtocolVersion, rec: &TaskRecord) -> Value {
    let mut obj = Map::new();
    obj.insert("taskId".to_string(), Value::String(rec.task_id.clone()));
    obj.insert(
        "status".to_string(),
        Value::String(rec.status.as_str().to_string()),
    );
    if let Some(ref msg) = rec.status_message {
        obj.insert("statusMessage".to_string(), Value::String(msg.clone()));
    }
    obj.insert(
        "createdAt".to_string(),
        Value::String(rec.created_at.clone()),
    );
    obj.insert(
        "lastUpdatedAt".to_string(),
        Value::String(rec.last_updated_at.clone()),
    );
    if ver.supports_tasks_2026() {
        obj.insert("ttlMs".to_string(), json!(rec.ttl_ms));
        obj.insert("pollIntervalMs".to_string(), json!(rec.poll_interval_ms));
    } else {
        obj.insert("ttl".to_string(), json!(rec.ttl_ms));
        obj.insert("pollInterval".to_string(), json!(rec.poll_interval_ms));
    }
    Value::Object(obj)
}

/// Project a newly created `TaskRecord` into a protocol-specific `CreateTaskResult`:
/// - `2025-11-25`: `{ "task": { "taskId", "status", ..., "ttl", "pollInterval" } }`
/// - `2026-07-28`: `{ "resultType": "task", "taskId", "status", ..., "ttlMs", "pollIntervalMs" }`
#[allow(dead_code)]
pub fn project_create_result(ver: McpProtocolVersion, rec: &TaskRecord) -> Value {
    if ver.supports_tasks_2026() {
        let mut obj = match project_task_object(ver, rec) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        obj.insert(
            "resultType".to_string(),
            Value::String("task".to_string()),
        );
        Value::Object(obj)
    } else {
        json!({
            "task": project_task_object(ver, rec)
        })
    }
}

/// Project a `TaskRecord` for `tasks/get`:
/// - `2025-11-25`: Task object (`ttl`, `pollInterval`)
/// - `2026-07-28`: Task object (`ttlMs`, `pollIntervalMs`) PLUS inline `result` (when `completed`)
///   or `error` (when `failed`).
#[allow(dead_code)]
pub fn project_get_result(ver: McpProtocolVersion, rec: &TaskRecord) -> Value {
    let mut obj = match project_task_object(ver, rec) {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if ver.supports_tasks_2026() {
        match rec.status {
            TaskStatus::Completed => {
                let res = rec
                    .result_payload
                    .clone()
                    .unwrap_or_else(|| json!({ "content": [] }));
                obj.insert("result".to_string(), res);
            }
            TaskStatus::Failed => {
                let err = rec.error_payload.clone().unwrap_or_else(|| {
                    json!({
                        "code": -32000,
                        "message": rec.status_message.clone().unwrap_or_else(|| "Task failed".to_string())
                    })
                });
                obj.insert("error".to_string(), err);
            }
            TaskStatus::Working | TaskStatus::InputRequired | TaskStatus::Cancelled => {}
        }
    }
    Value::Object(obj)
}

/// Thread-safe, bounded, tenant-isolated in-process async task supervisor for FeatherHub.
#[allow(dead_code)]
pub struct PolyfillTaskStore {
    inner: Mutex<TaskStoreInner>,
    condvar: Condvar,
    started_at: Instant,
    clock_offset_ms: AtomicU64,
}

impl Default for PolyfillTaskStore {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
impl PolyfillTaskStore {
    pub fn new() -> Self {
        Self::from_config(&AsyncTasksPolyfillConfig::default())
    }

    pub fn from_config(cfg: &AsyncTasksPolyfillConfig) -> Self {
        let max_concurrent = cfg.max_concurrent.clamp(1, 256);
        let max_stored = cfg.max_stored.clamp(max_concurrent, 4096);
        let default_ttl_ms = cfg.default_ttl_ms.clamp(MIN_TASK_TTL_MS, MAX_TASK_TTL_MS);
        let poll_interval_ms = cfg.poll_interval_ms.clamp(100, 60_000);
        Self {
            inner: Mutex::new(TaskStoreInner {
                tasks: HashMap::new(),
                next_seq: 0,
                default_ttl_ms,
                poll_interval_ms,
                max_concurrent,
                max_stored,
            }),
            condvar: Condvar::new(),
            started_at: Instant::now(),
            clock_offset_ms: AtomicU64::new(0),
        }
    }

    /// Update limits dynamically when `gateway-policy.json` is reloaded.
    pub fn reconfigure(&self, cfg: &AsyncTasksPolyfillConfig) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.max_concurrent = cfg.max_concurrent.clamp(1, 256);
        inner.max_stored = cfg.max_stored.clamp(inner.max_concurrent, 4096);
        inner.default_ttl_ms = cfg.default_ttl_ms.clamp(MIN_TASK_TTL_MS, MAX_TASK_TTL_MS);
        inner.poll_interval_ms = cfg.poll_interval_ms.clamp(100, 60_000);
    }

    fn now_mono_ms(&self) -> u64 {
        (self.started_at.elapsed().as_millis() as u64)
            .saturating_add(self.clock_offset_ms.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    fn advance_clock_ms(&self, delta_ms: u64) {
        self.clock_offset_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }

    /// Lazy TTL eviction helper; returns collected cancel hooks to fire AFTER unlocking mutex.
    fn evict_expired_locked(inner: &mut TaskStoreInner, now_mono: u64) -> Vec<CancelHook> {
        let expired_ids: Vec<String> = inner
            .tasks
            .iter()
            .filter(|(_, entry)| now_mono >= entry.expires_at_mono_ms)
            .map(|(id, _)| id.clone())
            .collect();

        let mut hooks = Vec::new();
        for id in expired_ids {
            if let Some(mut entry) = inner.tasks.remove(&id) {
                if !entry.record.status.is_terminal() {
                    entry.cancelled_flag.store(true, Ordering::SeqCst);
                    if let Some(hook) = entry.cancel_hook.take() {
                        hooks.push(hook);
                    }
                }
            }
        }
        hooks
    }

    fn run_hooks(hooks: Vec<CancelHook>) {
        for hook in hooks {
            hook();
        }
    }

    /// Explicitly evict expired tasks (also runs lazily on every store operation).
    pub fn evict_expired(&self) -> usize {
        let now_mono = self.now_mono_ms();
        let (evicted, hooks) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let before = inner.tasks.len();
            let hooks = Self::evict_expired_locked(&mut inner, now_mono);
            let removed = before.saturating_sub(inner.tasks.len());
            if removed > 0 {
                self.condvar.notify_all();
            }
            (removed, hooks)
        };
        Self::run_hooks(hooks);
        evicted
    }

    /// Create a new bounded async task owned strictly by `owner_profile`.
    /// Returns `(TaskRecord, cancel_flag)` for the background worker to monitor.
    pub fn create_task(
        &self,
        owner_profile: &str,
        server_id: &str,
        tool_name: &str,
        requested_ttl_ms: Option<u64>,
        status_message: Option<String>,
    ) -> Result<(TaskRecord, Arc<AtomicBool>), TaskStoreError> {
        if server_id.trim().is_empty() || tool_name.trim().is_empty() {
            return Err(TaskStoreError::InvalidParams(
                "server_id and tool_name must not be empty".to_string(),
            ));
        }

        let norm_owner = normalize_owner_profile(owner_profile);
        let now_mono = self.now_mono_ms();
        let (wall_ms, iso_now) = now_wall_ms_and_iso();

        let (result, hooks) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let hooks = Self::evict_expired_locked(&mut inner, now_mono);

            let active = inner
                .tasks
                .values()
                .filter(|e| !e.record.status.is_terminal())
                .count();
            if active >= inner.max_concurrent {
                (
                    Err(TaskStoreError::ConcurrencyLimitReached {
                        max_concurrent: inner.max_concurrent,
                    }),
                    hooks,
                )
            } else {
                // Enforce max_stored by evicting oldest terminal task deterministically if needed.
                while inner.tasks.len() >= inner.max_stored {
                    let oldest_terminal = inner
                        .tasks
                        .iter()
                        .filter(|(_, e)| e.record.status.is_terminal())
                        .min_by_key(|(_, e)| (e.last_updated_mono_ms, e.update_seq))
                        .map(|(id, _)| id.clone());
                    if let Some(evict_id) = oldest_terminal {
                        inner.tasks.remove(&evict_id);
                    } else {
                        break;
                    }
                }

                if inner.tasks.len() >= inner.max_stored {
                    (
                        Err(TaskStoreError::ConcurrencyLimitReached {
                            max_concurrent: inner.max_concurrent,
                        }),
                        hooks,
                    )
                } else {
                    let ttl_ms = requested_ttl_ms
                        .unwrap_or(inner.default_ttl_ms)
                        .clamp(MIN_TASK_TTL_MS, MAX_TASK_TTL_MS);
                    let poll_interval_ms = inner.poll_interval_ms;

                    let mut task_id = generate_opaque_task_id();
                    while inner.tasks.contains_key(&task_id) {
                        task_id = generate_opaque_task_id();
                    }

                    let seq = inner.bump_seq();
                    let record = TaskRecord {
                        task_id: task_id.clone(),
                        owner_profile: norm_owner,
                        server_id: server_id.to_string(),
                        tool_name: tool_name.to_string(),
                        status: TaskStatus::Working,
                        status_message: status_message
                            .or_else(|| Some(format!("Running {server_id}:{tool_name}"))),
                        created_at: iso_now.clone(),
                        last_updated_at: iso_now,
                        created_at_ms: wall_ms,
                        last_updated_ms: wall_ms,
                        ttl_ms,
                        poll_interval_ms,
                        result_payload: None,
                        error_payload: None,
                    };

                    let cancel_flag = Arc::new(AtomicBool::new(false));
                    let entry = TaskEntry {
                        record: record.clone(),
                        created_seq: seq,
                        update_seq: seq,
                        expires_at_mono_ms: now_mono.saturating_add(ttl_ms),
                        last_updated_mono_ms: now_mono,
                        cancelled_flag: Arc::clone(&cancel_flag),
                        cancel_hook: None,
                    };
                    inner.tasks.insert(task_id, entry);
                    (Ok((record, cancel_flag)), hooks)
                }
            }
        };

        Self::run_hooks(hooks);
        result
    }

    /// Register a one-shot cooperative cancellation hook (e.g. daemon `pgid` terminator).
    ///
    /// Race-free: if the task was already cancelled before registration, the hook runs immediately
    /// outside the store lock and this returns `false`.
    pub fn register_cancel_hook(&self, task_id: &str, hook: CancelHook) -> bool {
        let mut run_immediately: Option<CancelHook> = None;
        let registered = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match inner.tasks.get_mut(task_id) {
                Some(entry) if !entry.record.status.is_terminal() => {
                    if entry.cancelled_flag.load(Ordering::SeqCst) {
                        run_immediately = Some(hook);
                        false
                    } else {
                        entry.cancel_hook = Some(hook);
                        true
                    }
                }
                Some(entry) if entry.record.status == TaskStatus::Cancelled => {
                    run_immediately = Some(hook);
                    false
                }
                _ => false,
            }
        };

        if let Some(h) = run_immediately {
            h();
        }
        registered
    }

    /// Update the human-readable progress `statusMessage` of a non-terminal task.
    pub fn set_status_message(&self, task_id: &str, message: impl Into<String>) -> bool {
        let now_mono = self.now_mono_ms();
        let (wall_ms, iso_now) = now_wall_ms_and_iso();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let Some(entry) = inner.tasks.get_mut(task_id) else {
            return false;
        };
        if entry.record.status.is_terminal() {
            return false;
        }
        entry.record.status_message = Some(message.into());
        entry.record.last_updated_at = iso_now;
        entry.record.last_updated_ms = wall_ms;
        entry.last_updated_mono_ms = now_mono;
        entry.update_seq = seq;
        true
    }

    /// Transition a working task to `Completed` with a size-bounded result payload.
    /// Returns `false` if the task is missing or already terminal (e.g. cancelled).
    pub fn complete_task(&self, task_id: &str, result_payload: Value) -> bool {
        let capped = enforce_task_result_size_cap(result_payload);
        let now_mono = self.now_mono_ms();
        let (wall_ms, iso_now) = now_wall_ms_and_iso();

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let Some(entry) = inner.tasks.get_mut(task_id) else {
            return false;
        };
        if entry.record.status.is_terminal() {
            return false;
        }
        entry.record.status = TaskStatus::Completed;
        entry.record.status_message = Some("Completed".to_string());
        entry.record.last_updated_at = iso_now;
        entry.record.last_updated_ms = wall_ms;
        entry.record.result_payload = Some(capped);
        entry.record.error_payload = None;
        entry.last_updated_mono_ms = now_mono;
        entry.update_seq = seq;
        entry.expires_at_mono_ms = now_mono.saturating_add(entry.record.ttl_ms);
        entry.cancel_hook = None;
        self.condvar.notify_all();
        true
    }

    /// Transition a working task to `Failed` with a scrubbed error message and optional JSON-RPC code.
    /// Returns `false` if the task is missing or already terminal.
    pub fn fail_task(
        &self,
        task_id: &str,
        message: impl Into<String>,
        error_code: Option<i64>,
    ) -> bool {
        let scrubbed_msg = redact_secret_patterns(&message.into());
        let code = error_code.unwrap_or(-32000);
        let now_mono = self.now_mono_ms();
        let (wall_ms, iso_now) = now_wall_ms_and_iso();

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let Some(entry) = inner.tasks.get_mut(task_id) else {
            return false;
        };
        if entry.record.status.is_terminal() {
            return false;
        }
        entry.record.status = TaskStatus::Failed;
        entry.record.status_message = Some(scrubbed_msg.clone());
        entry.record.last_updated_at = iso_now;
        entry.record.last_updated_ms = wall_ms;
        entry.record.result_payload = None;
        entry.record.error_payload = Some(json!({
            "code": code,
            "message": scrubbed_msg
        }));
        entry.last_updated_mono_ms = now_mono;
        entry.update_seq = seq;
        entry.expires_at_mono_ms = now_mono.saturating_add(entry.record.ttl_ms);
        entry.cancel_hook = None;
        self.condvar.notify_all();
        true
    }

    /// Fetch a typed `TaskRecord` snapshot strictly isolated to `owner_profile`.
    /// Cross-profile lookups return `Err(TaskStoreError::NotFound)` (zero existence oracle).
    pub fn get_task_record(
        &self,
        owner_profile: &str,
        task_id: &str,
    ) -> Result<TaskRecord, TaskStoreError> {
        let norm_owner = normalize_owner_profile(owner_profile);
        let now_mono = self.now_mono_ms();
        let (res, hooks) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let hooks = Self::evict_expired_locked(&mut inner, now_mono);
            let found = inner
                .tasks
                .get(task_id)
                .filter(|e| e.record.owner_profile == norm_owner)
                .map(|e| e.record.clone())
                .ok_or(TaskStoreError::NotFound);
            (found, hooks)
        };
        Self::run_hooks(hooks);
        res
    }

    /// Fetch a protocol-projected `tasks/get` JSON payload strictly isolated to `owner_profile`.
    pub fn get_task(
        &self,
        owner_profile: &str,
        task_id: &str,
        ver: McpProtocolVersion,
    ) -> Result<Value, TaskStoreError> {
        let rec = self.get_task_record(owner_profile, task_id)?;
        Ok(project_get_result(ver, &rec))
    }

    /// Retrieve the `2025-11-25` `tasks/result` payload, optionally waiting up to `wait_ms` for a
    /// working task to reach a terminal state. Attaches
    /// `_meta: { "io.modelcontextprotocol/related-task": { "taskId": ... } }`.
    pub fn get_task_result_payload(
        &self,
        owner_profile: &str,
        task_id: &str,
        wait_ms: u64,
    ) -> Result<Value, TaskStoreError> {
        let norm_owner = normalize_owner_profile(owner_profile);
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        let mut collected_hooks = Vec::new();

        let res = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                let now_mono = self.now_mono_ms();
                collected_hooks.extend(Self::evict_expired_locked(&mut inner, now_mono));

                let Some(entry) = inner
                    .tasks
                    .get(task_id)
                    .filter(|e| e.record.owner_profile == norm_owner)
                else {
                    break Err(TaskStoreError::NotFound);
                };

                match entry.record.status {
                    TaskStatus::Completed => {
                        let base = entry
                            .record
                            .result_payload
                            .clone()
                            .unwrap_or_else(|| json!({ "content": [] }));
                        break Ok(attach_related_task_meta(base, task_id));
                    }
                    TaskStatus::Failed => {
                        let base = if let Some(ref res_payload) = entry.record.result_payload {
                            res_payload.clone()
                        } else {
                            let msg = entry
                                .record
                                .status_message
                                .clone()
                                .unwrap_or_else(|| "Task failed".to_string());
                            json!({
                                "isError": true,
                                "content": [{ "type": "text", "text": msg }]
                            })
                        };
                        break Ok(attach_related_task_meta(base, task_id));
                    }
                    TaskStatus::Cancelled => {
                        break Err(TaskStoreError::Cancelled);
                    }
                    status @ (TaskStatus::Working | TaskStatus::InputRequired) => {
                        let now = Instant::now();
                        if wait_ms == 0 || now >= deadline {
                            break Err(TaskStoreError::NotReady { status });
                        }
                        let remaining = deadline.saturating_duration_since(now);
                        let (guard, timeout_res) = self
                            .condvar
                            .wait_timeout(inner, remaining)
                            .unwrap_or_else(|e| e.into_inner());
                        inner = guard;
                        if timeout_res.timed_out() {
                            // Loop one final time to check if status changed right at timeout.
                            let final_mono = self.now_mono_ms();
                            collected_hooks.extend(Self::evict_expired_locked(&mut inner, final_mono));
                            if let Some(e) = inner
                                .tasks
                                .get(task_id)
                                .filter(|e| e.record.owner_profile == norm_owner)
                                && !e.record.status.is_terminal()
                            {
                                break Err(TaskStoreError::NotReady {
                                    status: e.record.status,
                                });
                            }
                        }
                    }
                }
            }
        };

        Self::run_hooks(collected_hooks);
        res
    }

    /// List tasks strictly filtered to `owner_profile` with cursor pagination (`2025-11-25` `tasks/list`).
    pub fn list_tasks(
        &self,
        owner_profile: &str,
        cursor: Option<&str>,
        page_size: usize,
    ) -> Value {
        let norm_owner = normalize_owner_profile(owner_profile);
        let now_mono = self.now_mono_ms();
        let offset = cursor
            .and_then(|c| c.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let limit = if page_size == 0 {
            25
        } else {
            page_size.clamp(1, MAX_TASK_LIST_PAGE_SIZE)
        };

        let (records, hooks) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let hooks = Self::evict_expired_locked(&mut inner, now_mono);
            let mut owned: Vec<(u64, TaskRecord)> = inner
                .tasks
                .values()
                .filter(|e| e.record.owner_profile == norm_owner)
                .map(|e| (e.created_seq, e.record.clone()))
                .collect();
            owned.sort_by(|(seq_a, rec_a), (seq_b, rec_b)| {
                seq_b
                    .cmp(seq_a)
                    .then_with(|| rec_a.task_id.cmp(&rec_b.task_id))
            });
            let records: Vec<TaskRecord> = owned.into_iter().map(|(_, r)| r).collect();
            (records, hooks)
        };

        Self::run_hooks(hooks);

        let total = records.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let tasks_json: Vec<Value> = records[start..end]
            .iter()
            .map(|r| project_task_object(McpProtocolVersion::V2025_11_25, r))
            .collect();

        let mut out = Map::new();
        out.insert("tasks".to_string(), Value::Array(tasks_json));
        if end < total {
            out.insert("nextCursor".to_string(), Value::String(end.to_string()));
        }
        Value::Object(out)
    }

    /// Cooperatively cancel a non-terminal task strictly owned by `owner_profile`.
    /// Fires any registered `cancel_hook` outside the store mutex.
    pub fn cancel_task(
        &self,
        owner_profile: &str,
        task_id: &str,
        ver: McpProtocolVersion,
    ) -> Result<Value, TaskStoreError> {
        let norm_owner = normalize_owner_profile(owner_profile);
        let now_mono = self.now_mono_ms();
        let (wall_ms, iso_now) = now_wall_ms_and_iso();

        let (res, hooks) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut hooks = Self::evict_expired_locked(&mut inner, now_mono);
            let seq = inner.bump_seq();

            let outcome = match inner
                .tasks
                .get_mut(task_id)
                .filter(|e| e.record.owner_profile == norm_owner)
            {
                None => Err(TaskStoreError::NotFound),
                Some(entry) if entry.record.status.is_terminal() => {
                    Err(TaskStoreError::AlreadyTerminal {
                        status: entry.record.status,
                    })
                }
                Some(entry) => {
                    entry.cancelled_flag.store(true, Ordering::SeqCst);
                    if let Some(h) = entry.cancel_hook.take() {
                        hooks.push(h);
                    }
                    entry.record.status = TaskStatus::Cancelled;
                    entry.record.status_message = Some("Cancelled by client".to_string());
                    entry.record.last_updated_at = iso_now;
                    entry.record.last_updated_ms = wall_ms;
                    entry.last_updated_mono_ms = now_mono;
                    entry.update_seq = seq;
                    entry.expires_at_mono_ms = now_mono.saturating_add(entry.record.ttl_ms);
                    let projected = project_get_result(ver, &entry.record);
                    self.condvar.notify_all();
                    Ok(projected)
                }
            };
            (outcome, hooks)
        };

        Self::run_hooks(hooks);
        res
    }

    /// Handle `2026-07-28` `tasks/update` with strict `owner_profile` isolation.
    /// Local polyfill tasks never pause in `input_required`, so owned tasks return
    /// `Err(TaskStoreError::NotAwaitingInput)` (`-32602`) while foreign/missing tasks return
    /// `Err(TaskStoreError::NotFound)` (`-32602`, zero existence oracle).
    pub fn update_task(
        &self,
        owner_profile: &str,
        task_id: &str,
        _input: &Value,
        _ver: McpProtocolVersion,
    ) -> Result<Value, TaskStoreError> {
        let rec = self.get_task_record(owner_profile, task_id)?;
        if rec.status != TaskStatus::InputRequired {
            return Err(TaskStoreError::NotAwaitingInput);
        }
        Err(TaskStoreError::NotAwaitingInput)
    }

    /// Cooperatively cancel every active task across all profiles (for clean daemon shutdown).
    /// Returns the number of active tasks cancelled.
    pub fn cancel_all(&self) -> usize {
        let now_mono = self.now_mono_ms();
        let (wall_ms, iso_now) = now_wall_ms_and_iso();

        let (cancelled_count, hooks) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let seq = inner.bump_seq();
            let mut hooks = Vec::new();
            let mut count = 0usize;
            for entry in inner.tasks.values_mut() {
                if !entry.record.status.is_terminal() {
                    entry.cancelled_flag.store(true, Ordering::SeqCst);
                    if let Some(h) = entry.cancel_hook.take() {
                        hooks.push(h);
                    }
                    entry.record.status = TaskStatus::Cancelled;
                    entry.record.status_message = Some("Cancelled on daemon shutdown".to_string());
                    entry.record.last_updated_at = iso_now.clone();
                    entry.record.last_updated_ms = wall_ms;
                    entry.last_updated_mono_ms = now_mono;
                    entry.update_seq = seq;
                    count += 1;
                }
            }
            if count > 0 {
                self.condvar.notify_all();
            }
            (count, hooks)
        };

        Self::run_hooks(hooks);
        cancelled_count
    }

    pub fn active_count(&self) -> usize {
        let now_mono = self.now_mono_ms();
        let (count, hooks) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let hooks = Self::evict_expired_locked(&mut inner, now_mono);
            let active = inner
                .tasks
                .values()
                .filter(|e| !e.record.status.is_terminal())
                .count();
            (active, hooks)
        };
        Self::run_hooks(hooks);
        count
    }

    pub fn stored_count(&self) -> usize {
        let now_mono = self.now_mono_ms();
        let (count, hooks) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let hooks = Self::evict_expired_locked(&mut inner, now_mono);
            (inner.tasks.len(), hooks)
        };
        Self::run_hooks(hooks);
        count
    }
}

// ============================================================================
// 8. Comprehensive Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::thread;

    #[test]
    fn protocol_version_ordering_parsing_and_feature_matrix() {
        assert!(McpProtocolVersion::V2024_11_05 < McpProtocolVersion::V2025_03_26);
        assert!(McpProtocolVersion::V2025_03_26 < McpProtocolVersion::V2025_06_18);
        assert!(McpProtocolVersion::V2025_06_18 < McpProtocolVersion::V2025_11_25);
        assert!(McpProtocolVersion::V2025_11_25 < McpProtocolVersion::V2026_07_28);

        for &v in McpProtocolVersion::ALL {
            assert_eq!(McpProtocolVersion::parse(v.as_str()), Some(v));
            let serialized = serde_json::to_string(&v).unwrap();
            assert_eq!(serialized, format!("\"{}\"", v.as_str()));
            let roundtrip: McpProtocolVersion = serde_json::from_str(&serialized).unwrap();
            assert_eq!(roundtrip, v);
        }
        assert_eq!(McpProtocolVersion::parse("2020-01-01"), None);

        assert!(!McpProtocolVersion::V2024_11_05.supports_annotations());
        assert!(McpProtocolVersion::V2025_03_26.supports_annotations());
        assert!(!McpProtocolVersion::V2025_03_26.supports_structured_output());
        assert!(McpProtocolVersion::V2025_06_18.supports_structured_output());
        assert!(!McpProtocolVersion::V2025_06_18.supports_icons());
        assert!(McpProtocolVersion::V2025_11_25.supports_icons());
        assert!(McpProtocolVersion::V2025_11_25.supports_tasks_2025());
        assert!(!McpProtocolVersion::V2025_11_25.supports_tasks_2026());
        assert!(!McpProtocolVersion::V2025_11_25.supports_stateless_discover());
        assert!(!McpProtocolVersion::V2026_07_28.supports_tasks_2025());
        assert!(McpProtocolVersion::V2026_07_28.supports_tasks_2026());
        assert!(McpProtocolVersion::V2026_07_28.supports_stateless_discover());
    }

    #[test]
    fn protocol_version_negotiation_echoes_supported_and_caps_at_max() {
        assert_eq!(
            McpProtocolVersion::negotiate(Some("2024-11-05"), McpProtocolVersion::V2026_07_28),
            McpProtocolVersion::V2024_11_05
        );
        assert_eq!(
            McpProtocolVersion::negotiate(Some("2025-11-25"), McpProtocolVersion::V2026_07_28),
            McpProtocolVersion::V2025_11_25
        );
        assert_eq!(
            McpProtocolVersion::negotiate(Some("2026-07-28"), McpProtocolVersion::V2025_11_25),
            McpProtocolVersion::V2025_11_25
        );
        assert_eq!(
            McpProtocolVersion::negotiate(Some("2099-01-01"), McpProtocolVersion::V2025_06_18),
            McpProtocolVersion::V2025_06_18
        );
        assert_eq!(
            McpProtocolVersion::negotiate(None, McpProtocolVersion::V2026_07_28),
            McpProtocolVersion::V2026_07_28
        );
    }

    #[test]
    fn downstream_capabilities_extracts_tasks_flags_and_sanitizes_server_icons() {
        let init_2025 = json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {
                "tools": { "listChanged": true },
                "tasks": { "list": {}, "cancel": {} }
            },
            "serverInfo": {
                "name": "modern-srv",
                "version": "1.2.3",
                "icons": [
                    { "src": "javascript:alert(1)" },
                    { "src": "file:///etc/passwd" },
                    { "src": "data:image/png;base64,iVBORw0KGgo=", "mimeType": "image/png" }
                ]
            }
        });
        let caps = DownstreamCapabilities::from_initialize_result(
            &init_2025,
            McpProtocolVersion::V2024_11_05,
        );
        assert_eq!(caps.protocol_version, McpProtocolVersion::V2025_11_25);
        assert!(caps.native_tasks_2025);
        assert!(!caps.native_tasks_2026);
        assert!(caps.native_tools_list_changed);
        assert_eq!(caps.server_icons.len(), 1);
        assert!(caps.server_icons[0].src.starts_with("data:image/png;base64,"));

        let init_2026 = json!({
            "protocolVersion": "unknown-version",
            "capabilities": {
                "extensions": {
                    "io.modelcontextprotocol/tasks": {}
                }
            }
        });
        let caps_26 = DownstreamCapabilities::from_initialize_result(
            &init_2026,
            McpProtocolVersion::V2026_07_28,
        );
        assert_eq!(caps_26.protocol_version, McpProtocolVersion::V2026_07_28);
        assert!(!caps_26.native_tasks_2025);
        assert!(caps_26.native_tasks_2026);
    }

    #[test]
    fn polyfill_config_serde_defaults_aliases_and_deny_unknown_fields() {
        let def = GatewayPolyfillConfig::default();
        assert!(def.is_default());
        assert_eq!(def.upstream_max_version, McpProtocolVersion::V2026_07_28);
        assert_eq!(def.async_tasks.default_ttl_ms, 300_000);
        assert_eq!(def.structured_output.max_lift_bytes, 262_144);
        assert_eq!(def.icons.max_icon_bytes, 32_768);

        let full_json = json!({
            "upstreamMaxVersion": "2025-11-25",
            "protocolBridge": "on",
            "asyncTasks": {
                "mode": "force",
                "defaultTtlMs": 120000,
                "pollIntervalMs": 500,
                "maxConcurrent": 8,
                "maxStored": 64,
                "autoPromoteMs": 2000
            },
            "structuredOutput": {
                "mode": "auto",
                "maxLiftBytes": 65536,
                "wrapArrayKey": "items"
            },
            "annotations": { "mode": "on" },
            "icons": {
                "mode": "off",
                "maxIconBytes": 16384,
                "stripRemoteIcons": true
            },
            "toolOverrides": [
                {
                    "service": "legacy-db",
                    "tool": "drop_*",
                    "annotations": { "destructiveHint": true, "readOnlyHint": false },
                    "taskSupport": "optional",
                    "iconPath": "~/icons/postgres.png",
                    "outputSchema": { "type": "object", "required": ["rows"] },
                    "timeoutMs": 60000
                }
            ]
        });

        let parsed: GatewayPolyfillConfig = serde_json::from_value(full_json).unwrap();
        assert!(!parsed.is_default());
        assert_eq!(parsed.protocol_bridge, PolyfillMode::Force);
        assert_eq!(parsed.annotations.mode, PolyfillMode::Force);
        assert_eq!(parsed.icons.mode, PolyfillMode::Off);
        assert!(parsed.icons.strip_remote_icons);
        assert_eq!(parsed.tool_overrides.len(), 1);
        assert_eq!(parsed.effective_timeout_override_ms("legacy-db", "drop_table"), Some(60_000));

        // Unknown fields must be rejected strictly.
        let bad = json!({ "unknownField": true });
        assert!(serde_json::from_value::<GatewayPolyfillConfig>(bad).is_err());
        let bad_ann = json!({ "readOnlyHint": true, "bogusHint": false });
        assert!(serde_json::from_value::<ToolAnnotations>(bad_ann).is_err());
    }

    #[test]
    fn initialize_capabilities_and_server_discover_and_stateless_meta() {
        let cfg = GatewayPolyfillConfig::default();

        let caps_24 = build_initialize_capabilities(McpProtocolVersion::V2024_11_05, &cfg);
        assert!(caps_24.get("tasks").is_none());
        assert!(caps_24.get("extensions").is_none());

        let caps_25 = build_initialize_capabilities(McpProtocolVersion::V2025_11_25, &cfg);
        assert!(caps_25["tasks"]["requests"]["tools"]["call"].is_object());
        assert!(caps_25.get("extensions").is_none());

        let caps_26 = build_initialize_capabilities(McpProtocolVersion::V2026_07_28, &cfg);
        assert!(caps_26.get("tasks").is_none());
        assert!(caps_26["extensions"][MCP_TASKS_EXTENSION_ID].is_object());

        let mut off_cfg = cfg.clone();
        off_cfg.async_tasks.mode = PolyfillMode::Off;
        let caps_off = build_initialize_capabilities(McpProtocolVersion::V2026_07_28, &off_cfg);
        assert!(caps_off.get("extensions").is_none());

        let mut strip_cfg = cfg.clone();
        strip_cfg.icons.strip_remote_icons = true;
        let discover = build_server_discover_result(
            "feather-hub",
            "0.1.0",
            &strip_cfg,
            &[
                McpIcon {
                    src: "https://example.com/remote.png".to_string(),
                    mime_type: Some("image/png".to_string()),
                    sizes: None,
                    theme: None,
                },
                McpIcon {
                    src: "data:image/png;base64,iVBORw0KGgo=".to_string(),
                    mime_type: Some("image/png".to_string()),
                    sizes: Some(vec!["64x64".to_string()]),
                    theme: Some("dark".to_string()),
                },
            ],
        );
        assert_eq!(discover["protocolVersion"], "2026-07-28");
        assert_eq!(discover["serverInfo"]["name"], "feather-hub");
        assert_eq!(discover["serverInfo"]["icons"].as_array().unwrap().len(), 1);
        assert!(discover["capabilities"]["extensions"][MCP_TASKS_EXTENSION_ID].is_object());

        let params = json!({
            "name": "ping",
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {
                    "extensions": { "io.modelcontextprotocol/tasks": {} }
                }
            }
        });
        let (ver, client_caps) = extract_stateless_meta(&params);
        assert_eq!(ver, Some(McpProtocolVersion::V2026_07_28));
        assert!(client_supports_tasks_2026(client_caps.as_ref()));
    }

    #[test]
    fn enrich_tool_meta_auto_force_off_passthrough_and_glob_overrides() {
        let cache = IconDataUriCache::with_cache_dir(std::env::temp_dir().join("fh_test_noop_cache"));
        let legacy_ds = DownstreamCapabilities::default();
        let mut cfg = GatewayPolyfillConfig::default();
        cfg.tool_overrides.push(ToolPolyfillOverride {
            service: "db-*".to_string(),
            tool: "drop_?".to_string(),
            annotations: Some(ToolAnnotations {
                title: Some("Drop Target".to_string()),
                read_only_hint: Some(false),
                destructive_hint: Some(true),
                idempotent_hint: None,
                open_world_hint: None,
            }),
            task_support: Some(TaskSupportMode::Forbidden),
            icon_path: None,
            output_schema: Some(json!({ "type": "object", "required": ["dropped"] })),
            timeout_ms: Some(15_000),
        });

        // Auto mode: preserves native downstream fields, fills missing ones, and sanitizes icons.
        let mut meta = GatewayToolMeta {
            title: Some("Native Title".to_string()),
            output_schema: Some(json!({ "type": "object", "required": ["native"] })),
            annotations: Some(ToolAnnotations {
                title: None,
                read_only_hint: Some(true), // native value preserved in Auto!
                destructive_hint: None,     // filled from override!
                idempotent_hint: None,
                open_world_hint: None,
            }),
            icons: vec![McpIcon {
                src: "javascript:alert(1)".to_string(),
                mime_type: None,
                sizes: None,
                theme: None,
            }],
            execution: None,
        };
        enrich_tool_meta(
            McpProtocolVersion::V2025_11_25,
            "db-prod",
            "drop_x",
            None,
            &legacy_ds,
            &cfg,
            &mut meta,
            &cache,
        );
        assert_eq!(meta.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(meta.annotations.as_ref().unwrap().destructive_hint, Some(true));
        assert_eq!(meta.annotations.as_ref().unwrap().title.as_deref(), Some("Drop Target"));
        assert_eq!(meta.output_schema.as_ref().unwrap()["required"][0], "native");
        assert_eq!(meta.execution.as_ref().unwrap().task_support, Some(TaskSupportMode::Forbidden));
        assert!(meta.icons.is_empty());

        // Force mode: overrides native annotations & outputSchema.
        cfg.annotations.mode = PolyfillMode::Force;
        cfg.structured_output.mode = PolyfillMode::Force;
        enrich_tool_meta(
            McpProtocolVersion::V2025_11_25,
            "db-prod",
            "drop_x",
            None,
            &legacy_ds,
            &cfg,
            &mut meta,
            &cache,
        );
        assert_eq!(meta.annotations.as_ref().unwrap().read_only_hint, Some(false));
        assert_eq!(meta.output_schema.as_ref().unwrap()["required"][0], "dropped");

        // Never auto-guess readOnlyHint from tool name prefixes like `get_users`.
        let mut get_meta = GatewayToolMeta::default();
        enrich_tool_meta(
            McpProtocolVersion::V2025_11_25,
            "other-srv",
            "get_users",
            None,
            &legacy_ds,
            &GatewayPolyfillConfig::default(),
            &mut get_meta,
            &cache,
        );
        assert!(get_meta.annotations.is_none());
        assert_eq!(get_meta.execution.as_ref().unwrap().task_support, Some(TaskSupportMode::Optional));

        // Off mode: injects nothing, yet STILL strips unsafe downstream icons!
        let mut off_cfg = GatewayPolyfillConfig::default();
        off_cfg.annotations.mode = PolyfillMode::Off;
        off_cfg.structured_output.mode = PolyfillMode::Off;
        off_cfg.async_tasks.mode = PolyfillMode::Off;
        off_cfg.icons.mode = PolyfillMode::Off;
        let mut off_meta = GatewayToolMeta {
            icons: vec![
                McpIcon {
                    src: "file:///etc/hosts".to_string(),
                    mime_type: None,
                    sizes: None,
                    theme: None,
                },
                McpIcon {
                    src: "data:image/png;base64,iVBORw0KGgo=".to_string(),
                    mime_type: Some("image/png".to_string()),
                    sizes: None,
                    theme: None,
                },
            ],
            ..Default::default()
        };
        enrich_tool_meta(
            McpProtocolVersion::V2025_11_25,
            "db-prod",
            "drop_x",
            None,
            &legacy_ds,
            &off_cfg,
            &mut off_meta,
            &cache,
        );
        assert!(off_meta.annotations.is_none());
        assert!(off_meta.execution.is_none());
        assert_eq!(off_meta.icons.len(), 1);
        assert!(off_meta.icons[0].src.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn enrich_tool_meta_strips_fields_for_older_protocol_versions() {
        let cache = IconDataUriCache::with_cache_dir(std::env::temp_dir().join("fh_test_strip_cache"));
        let legacy_ds = DownstreamCapabilities::default();
        let cfg = GatewayPolyfillConfig::default();

        let make_full = || GatewayToolMeta {
            title: Some("Demo".to_string()),
            output_schema: Some(json!({ "type": "object" })),
            annotations: Some(ToolAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            }),
            icons: vec![McpIcon {
                src: "data:image/png;base64,iVBORw0KGgo=".to_string(),
                mime_type: Some("image/png".to_string()),
                sizes: None,
                theme: None,
            }],
            execution: Some(ToolExecution {
                task_support: Some(TaskSupportMode::Optional),
            }),
        };

        let mut m24 = make_full();
        enrich_tool_meta(McpProtocolVersion::V2024_11_05, "s", "t", None, &legacy_ds, &cfg, &mut m24, &cache);
        assert!(m24.is_empty());

        let mut m25_03 = make_full();
        enrich_tool_meta(McpProtocolVersion::V2025_03_26, "s", "t", None, &legacy_ds, &cfg, &mut m25_03, &cache);
        assert!(m25_03.annotations.is_some());
        assert!(m25_03.output_schema.is_none());
        assert!(m25_03.title.is_none());
        assert!(m25_03.icons.is_empty());
        assert!(m25_03.execution.is_none());

        let mut m25_06 = make_full();
        enrich_tool_meta(McpProtocolVersion::V2025_06_18, "s", "t", None, &legacy_ds, &cfg, &mut m25_06, &cache);
        assert!(m25_06.annotations.is_some());
        assert!(m25_06.output_schema.is_some());
        assert!(m25_06.title.is_some());
        assert!(m25_06.icons.is_empty());
        assert!(m25_06.execution.is_none());

        let mut m25_11 = make_full();
        enrich_tool_meta(McpProtocolVersion::V2025_11_25, "s", "t", None, &legacy_ds, &cfg, &mut m25_11, &cache);
        assert!(m25_11.annotations.is_some());
        assert!(m25_11.output_schema.is_some());
        assert_eq!(m25_11.icons.len(), 1);
        assert!(m25_11.execution.is_some());
    }

    #[test]
    fn decide_call_execution_handles_auto_force_off_and_task_support_rules() {
        let legacy_ds = DownstreamCapabilities::default();
        let native_25_ds = DownstreamCapabilities {
            protocol_version: McpProtocolVersion::V2025_11_25,
            native_tasks_2025: true,
            ..Default::default()
        };
        let mut cfg = GatewayPolyfillConfig::default();

        assert_eq!(
            decide_call_execution(
                McpProtocolVersion::V2025_11_25,
                "svc",
                "run",
                &legacy_ds,
                &cfg,
                true,
                false,
            ),
            CallDecision::SpawnPolyfillTask
        );
        assert_eq!(
            decide_call_execution(
                McpProtocolVersion::V2025_11_25,
                "svc",
                "run",
                &native_25_ds,
                &cfg,
                true,
                false,
            ),
            CallDecision::PassthroughNativeTask
        );

        cfg.async_tasks.mode = PolyfillMode::Force;
        assert_eq!(
            decide_call_execution(
                McpProtocolVersion::V2025_11_25,
                "svc",
                "run",
                &native_25_ds,
                &cfg,
                true,
                false,
            ),
            CallDecision::SpawnPolyfillTask
        );

        cfg.async_tasks.mode = PolyfillMode::Auto;
        cfg.tool_overrides.push(ToolPolyfillOverride {
            service: "svc".to_string(),
            tool: "fast".to_string(),
            annotations: None,
            task_support: Some(TaskSupportMode::Forbidden),
            icon_path: None,
            output_schema: None,
            timeout_ms: None,
        });
        cfg.tool_overrides.push(ToolPolyfillOverride {
            service: "svc".to_string(),
            tool: "slow".to_string(),
            annotations: None,
            task_support: Some(TaskSupportMode::Required),
            icon_path: None,
            output_schema: None,
            timeout_ms: None,
        });

        assert_eq!(
            decide_call_execution(
                McpProtocolVersion::V2025_11_25,
                "svc",
                "fast",
                &legacy_ds,
                &cfg,
                true,
                false,
            ),
            CallDecision::RejectTaskForbidden
        );
        assert_eq!(
            decide_call_execution(
                McpProtocolVersion::V2025_11_25,
                "svc",
                "slow",
                &legacy_ds,
                &cfg,
                false,
                false,
            ),
            CallDecision::RejectTaskRequired
        );
        assert_eq!(
            decide_call_execution(
                McpProtocolVersion::V2026_07_28,
                "svc",
                "slow",
                &legacy_ds,
                &cfg,
                false,
                true,
            ),
            CallDecision::SpawnPolyfillTask
        );
    }

    #[test]
    fn base64_encoder_matches_rfc4648_test_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_base64(b"\x89PNG\r\n\x1a\n"), "iVBORw0KGgo=");
    }

    #[test]
    fn sanitize_mcp_icons_blocks_unsafe_uris_and_respects_strip_remote() {
        let icons = vec![
            McpIcon {
                src: "file:///Users/me/secret.png".to_string(),
                mime_type: Some("image/png".to_string()),
                sizes: None,
                theme: None,
            },
            McpIcon {
                src: "javascript:alert(document.domain)".to_string(),
                mime_type: None,
                sizes: None,
                theme: None,
            },
            McpIcon {
                src: "http://example.com/insecure.png".to_string(),
                mime_type: None,
                sizes: None,
                theme: None,
            },
            McpIcon {
                src: "data:image/svg+xml,<svg onload=alert(1)/>".to_string(),
                mime_type: Some("image/svg+xml".to_string()),
                sizes: None,
                theme: None,
            },
            McpIcon {
                src: "data:text/html;base64,PHNjcmlwdD4=".to_string(),
                mime_type: Some("text/html".to_string()),
                sizes: None,
                theme: None,
            },
            McpIcon {
                src: "https://cdn.example.com/logo.png".to_string(),
                mime_type: Some("image/png".to_string()),
                sizes: Some(vec!["64x64".to_string()]),
                theme: Some("LIGHT".to_string()),
            },
            McpIcon {
                src: "data:image/png;base64,iVBORw0KGgo=".to_string(),
                mime_type: Some("image/png".to_string()),
                sizes: Some(vec!["64x64".to_string(), "bad\nsize".to_string()]),
                theme: Some("bogus".to_string()),
            },
        ];

        let keep_remote = sanitize_mcp_icons(icons.clone(), false);
        assert_eq!(keep_remote.len(), 2);
        assert_eq!(keep_remote[0].src, "https://cdn.example.com/logo.png");
        assert_eq!(keep_remote[0].theme.as_deref(), Some("light"));
        assert_eq!(keep_remote[1].src, "data:image/png;base64,iVBORw0KGgo=");
        assert_eq!(keep_remote[1].sizes, Some(vec!["64x64".to_string()]));
        assert_eq!(keep_remote[1].theme, None);

        let stripped_remote = sanitize_mcp_icons(icons, true);
        assert_eq!(stripped_remote.len(), 1);
        assert_eq!(stripped_remote[0].src, "data:image/png;base64,iVBORw0KGgo=");
    }

    #[test]
    fn icon_data_uri_cache_encodes_local_png_and_rasterizes_svg_offline() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "feather_hub_polyfill_icon_test_{}_{}",
            std::process::id(),
            nanos
        ));
        let cache_dir = dir.join("cache");
        fs::create_dir_all(&dir).unwrap();

        // Minimal 1x1 PNG file (valid header + IHDR + IDAT + IEND)
        let png_path = dir.join("tiny.png");
        let tiny_png: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, // signature
            0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R', // IHDR len + type
            0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, // 1x1
            0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, // depth/color/crc
            0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
        ];
        fs::write(&png_path, tiny_png).unwrap();

        let svg_path = dir.join("badge.svg");
        fs::write(
            &svg_path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="28" fill="#10b981"/></svg>"##,
        )
        .unwrap();

        let cache = IconDataUriCache::with_cache_dir(cache_dir.clone());

        // Remote URLs rejected before touching disk.
        assert!(cache.encode_local_icon("https://example.com/a.png", DEFAULT_MAX_ICON_BYTES).is_err());

        // Small local PNG encodes directly with exact dimensions from IHDR.
        let png_icon = cache
            .encode_local_icon(&png_path.to_string_lossy(), DEFAULT_MAX_ICON_BYTES)
            .expect("encode local png");
        assert!(png_icon.src.starts_with("data:image/png;base64,"));
        assert_eq!(png_icon.mime_type.as_deref(), Some("image/png"));
        assert_eq!(png_icon.sizes, Some(vec!["1x1".to_string()]));

        // Cache hit returns identical icon.
        let png_icon2 = cache
            .encode_local_icon(&png_path.to_string_lossy(), DEFAULT_MAX_ICON_BYTES)
            .expect("cached png hit");
        assert_eq!(png_icon, png_icon2);

        // SVG rasterizes offline to PNG (eliminating raw SVG XSS risk!).
        let svg_icon = cache
            .encode_local_icon(&svg_path.to_string_lossy(), DEFAULT_MAX_ICON_BYTES)
            .expect("rasterize svg offline via qlmanage");
        assert!(svg_icon.src.starts_with("data:image/png;base64,"));
        assert_eq!(svg_icon.mime_type.as_deref(), Some("image/png"));
        assert!(
            fs::read_dir(&cache_dir)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("mcp64_"))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrub_json_value_secrets_recursively_redacts_nested_content_and_structured() {
        let exact = vec!["my_super_keychain_secret_99".to_string()];
        let mut payload = json!({
            "content": [
                {
                    "type": "text",
                    "text": "leaked=my_super_keychain_secret_99 token=ghp_abcdef1234567890"
                }
            ],
            "structuredContent": {
                "auth": "Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig",
                "nested": [
                    { "key": "sk-proj-secret1234567890", "exact": "prefix my_super_keychain_secret_99 suffix" }
                ],
                "count": 42
            }
        });

        scrub_json_value_secrets(&mut payload, &exact, true);

        let text = payload["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("my_super_keychain_secret_99"));
        assert!(!text.contains("ghp_abcdef1234567890"));
        assert!(text.contains("[REDACTED_SECRET]"));
        assert!(text.contains("[REDACTED]"));

        let auth = payload["structuredContent"]["auth"].as_str().unwrap();
        assert!(!auth.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(auth.contains("[REDACTED]"));

        let nested_key = payload["structuredContent"]["nested"][0]["key"].as_str().unwrap();
        assert_eq!(nested_key, "[REDACTED]");
        let nested_exact = payload["structuredContent"]["nested"][0]["exact"].as_str().unwrap();
        assert!(!nested_exact.contains("my_super_keychain_secret_99"));
        assert_eq!(payload["structuredContent"]["count"], 42);
    }

    #[test]
    fn transform_call_tool_result_lifts_json_object_scrubs_first_and_preserves_content() {
        let cfg = GatewayPolyfillConfig::default();
        let exact = vec!["vault_secret_xyz123".to_string()];
        let mut res = json!({
            "content": [
                {
                    "type": "text",
                    "text": "{\"ok\": true, \"secret\": \"vault_secret_xyz123\", \"pat\": \"ghp_1234567890abcdef\"}"
                }
            ]
        });

        transform_call_tool_result(
            McpProtocolVersion::V2025_11_25,
            &cfg,
            None,
            &exact,
            true,
            &mut res,
        );

        // content[] MUST be preserved alongside structuredContent, and secrets scrubbed BEFORE lifting!
        assert_eq!(res["content"].as_array().unwrap().len(), 1);
        assert!(!res["content"][0]["text"].as_str().unwrap().contains("vault_secret_xyz123"));
        assert_eq!(res["structuredContent"]["ok"], true);
        assert_eq!(res["structuredContent"]["secret"], "[REDACTED_SECRET]");
        assert_eq!(res["structuredContent"]["pat"], "[REDACTED]");
    }

    #[test]
    fn transform_call_tool_result_array_wrap_key_fences_and_max_lift_bytes() {
        let mut cfg = GatewayPolyfillConfig::default();

        // Top-level array MUST NOT lift without wrapArrayKey on 2025-06-18 / 2025-11-25.
        let mut arr_res = json!({
            "content": [{ "type": "text", "text": "[1, 2, 3]" }]
        });
        transform_call_tool_result(McpProtocolVersion::V2025_11_25, &cfg, None, &[], false, &mut arr_res);
        assert!(arr_res.get("structuredContent").is_none());

        // With wrapArrayKey configured, wraps array into a valid JSON Object.
        cfg.structured_output.wrap_array_key = Some("items".to_string());
        transform_call_tool_result(McpProtocolVersion::V2025_11_25, &cfg, None, &[], false, &mut arr_res);
        assert_eq!(arr_res["structuredContent"], json!({ "items": [1, 2, 3] }));

        // Markdown-fenced JSON must NOT be stripped or lifted.
        let mut fenced = json!({
            "content": [{ "type": "text", "text": "```json\n{\"a\": 1}\n```" }]
        });
        transform_call_tool_result(McpProtocolVersion::V2025_11_25, &cfg, None, &[], false, &mut fenced);
        assert!(fenced.get("structuredContent").is_none());

        // Payloads exceeding maxLiftBytes must NOT be lifted.
        cfg.structured_output.max_lift_bytes = 16;
        let mut large = json!({
            "content": [{ "type": "text", "text": "{\"long_key\": \"exceeds_limit\"}" }]
        });
        transform_call_tool_result(McpProtocolVersion::V2025_11_25, &cfg, None, &[], false, &mut large);
        assert!(large.get("structuredContent").is_none());
    }

    #[test]
    fn transform_call_tool_result_is_error_bypass_and_output_schema_validation() {
        let cfg = GatewayPolyfillConfig::default();

        // isError == true MUST bypass lifting, while STILL scrubbing secrets!
        let mut err_res = json!({
            "isError": true,
            "content": [{ "type": "text", "text": "{\"error\": \"sk-secret1234567890\"}" }]
        });
        transform_call_tool_result(McpProtocolVersion::V2025_11_25, &cfg, None, &[], true, &mut err_res);
        assert!(err_res.get("structuredContent").is_none());
        assert!(!err_res["content"][0]["text"].as_str().unwrap().contains("sk-secret1234567890"));

        // outputSchema with required keys accepts conforming objects and omits non-conforming ones.
        let schema = json!({
            "type": "object",
            "required": ["id", "status"]
        });
        let mut missing_key = json!({
            "content": [{ "type": "text", "text": "{\"id\": 7}" }]
        });
        transform_call_tool_result(
            McpProtocolVersion::V2025_11_25,
            &cfg,
            Some(&schema),
            &[],
            false,
            &mut missing_key,
        );
        assert!(missing_key.get("structuredContent").is_none());

        let mut valid_obj = json!({
            "content": [{ "type": "text", "text": "{\"id\": 7, \"status\": \"ok\"}" }]
        });
        transform_call_tool_result(
            McpProtocolVersion::V2025_11_25,
            &cfg,
            Some(&schema),
            &[],
            false,
            &mut valid_obj,
        );
        assert_eq!(valid_obj["structuredContent"], json!({ "id": 7, "status": "ok" }));
    }

    #[test]
    fn transform_call_tool_result_downgrades_pre_2025_06_18_and_synthesizes_content() {
        let cfg = GatewayPolyfillConfig::default();
        let exact = vec!["downgrade_secret_42".to_string()];

        // Downstream sent structuredContent only (empty content) -> downgrade synthesizes text block.
        let mut res = json!({
            "content": [],
            "structuredContent": {
                "status": "ok",
                "token": "downgrade_secret_42"
            }
        });
        transform_call_tool_result(
            McpProtocolVersion::V2024_11_05,
            &cfg,
            None,
            &exact,
            true,
            &mut res,
        );
        assert!(res.get("structuredContent").is_none());
        let blocks = res["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        let text = blocks[0]["text"].as_str().unwrap();
        assert!(text.contains("\"status\": \"ok\""));
        assert!(!text.contains("downgrade_secret_42"));
        assert!(text.contains("[REDACTED_SECRET]"));
    }

    #[test]
    fn transform_call_tool_result_respects_auto_force_and_off_modes() {
        let mut cfg = GatewayPolyfillConfig::default();

        // Auto preserves native structuredContent without overwriting.
        let mut auto_res = json!({
            "content": [{ "type": "text", "text": "{\"from\": \"text\"}" }],
            "structuredContent": { "from": "native" }
        });
        transform_call_tool_result(McpProtocolVersion::V2025_11_25, &cfg, None, &[], false, &mut auto_res);
        assert_eq!(auto_res["structuredContent"]["from"], "native");

        // Force lifts from text, overriding native structuredContent.
        cfg.structured_output.mode = PolyfillMode::Force;
        transform_call_tool_result(McpProtocolVersion::V2025_11_25, &cfg, None, &[], false, &mut auto_res);
        assert_eq!(auto_res["structuredContent"]["from"], "text");

        // Off never lifts, yet still scrubs secrets.
        cfg.structured_output.mode = PolyfillMode::Off;
        let mut off_res = json!({
            "content": [{ "type": "text", "text": "{\"token\": \"ghp_offmode12345678\"}" }]
        });
        transform_call_tool_result(McpProtocolVersion::V2025_11_25, &cfg, None, &[], true, &mut off_res);
        assert!(off_res.get("structuredContent").is_none());
        assert!(!off_res["content"][0]["text"].as_str().unwrap().contains("ghp_offmode12345678"));
    }

    #[test]
    fn task_store_lifecycle_and_dual_2025_vs_2026_wire_projections() {
        let store = PolyfillTaskStore::new();
        let (rec, _flag) = store
            .create_task("claude-code", "legacy-db", "backup", Some(60_000), None)
            .expect("create task");

        // Opaque CSPRNG ID: fht_<32-hex>
        assert!(rec.task_id.starts_with("fht_"));
        assert_eq!(rec.task_id.len(), 36);
        assert!(rec.task_id[4..].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(rec.status, TaskStatus::Working);
        assert_eq!(rec.ttl_ms, 60_000);

        // Dual create wire projection: 2025-11-25 vs 2026-07-28.
        let create_25 = project_create_result(McpProtocolVersion::V2025_11_25, &rec);
        assert_eq!(create_25["task"]["taskId"], rec.task_id);
        assert_eq!(create_25["task"]["status"], "working");
        assert_eq!(create_25["task"]["ttl"], 60_000);
        assert_eq!(create_25["task"]["pollInterval"], DEFAULT_TASK_POLL_INTERVAL_MS);

        let create_26 = project_create_result(McpProtocolVersion::V2026_07_28, &rec);
        assert_eq!(create_26["resultType"], "task");
        assert_eq!(create_26["taskId"], rec.task_id);
        assert_eq!(create_26["ttlMs"], 60_000);
        assert_eq!(create_26["pollIntervalMs"], DEFAULT_TASK_POLL_INTERVAL_MS);
        assert!(create_26.get("task").is_none());

        // While working, non-blocking result returns NotReady (-32002).
        let err = store
            .get_task_result_payload("claude-code", &rec.task_id, 0)
            .unwrap_err();
        assert_eq!(err, TaskStoreError::NotReady { status: TaskStatus::Working });
        assert_eq!(err.json_rpc_code(), -32002);

        // Complete task and verify dual get/result wire shapes.
        assert!(store.complete_task(
            &rec.task_id,
            json!({
                "content": [{ "type": "text", "text": "{\"rows\": 10}" }],
                "structuredContent": { "rows": 10 }
            })
        ));

        let get_25 = store
            .get_task("claude-code", &rec.task_id, McpProtocolVersion::V2025_11_25)
            .unwrap();
        assert_eq!(get_25["status"], "completed");
        assert!(get_25.get("result").is_none());

        let res_25 = store
            .get_task_result_payload("claude-code", &rec.task_id, 0)
            .unwrap();
        assert_eq!(res_25["structuredContent"]["rows"], 10);
        assert_eq!(res_25["_meta"][MCP_META_RELATED_TASK]["taskId"], rec.task_id);

        let get_26 = store
            .get_task("claude-code", &rec.task_id, McpProtocolVersion::V2026_07_28)
            .unwrap();
        assert_eq!(get_26["status"], "completed");
        assert_eq!(get_26["result"]["structuredContent"]["rows"], 10);
    }

    #[test]
    fn task_store_failed_projection_and_result_size_cap() {
        let store = PolyfillTaskStore::new();
        let (rec_fail, _) = store
            .create_task("default", "svc", "boom", None, None)
            .unwrap();
        assert!(store.fail_task(&rec_fail.task_id, "auth failed with sk-secret1234567890", Some(-32050)));

        let get_26 = store
            .get_task("default", &rec_fail.task_id, McpProtocolVersion::V2026_07_28)
            .unwrap();
        assert_eq!(get_26["status"], "failed");
        assert_eq!(get_26["error"]["code"], -32050);
        assert!(!get_26["error"]["message"].as_str().unwrap().contains("sk-secret1234567890"));

        let res_25 = store
            .get_task_result_payload("default", &rec_fail.task_id, 0)
            .unwrap();
        assert_eq!(res_25["isError"], true);
        assert_eq!(res_25["_meta"][MCP_META_RELATED_TASK]["taskId"], rec_fail.task_id);

        // Oversized >512 KiB result payload is cleanly bounded to <= MAX_TASK_RESULT_BYTES.
        let (rec_big, _) = store
            .create_task("default", "svc", "huge", None, None)
            .unwrap();
        let huge_text = "x".repeat(MAX_TASK_RESULT_BYTES + 40_000);
        assert!(store.complete_task(
            &rec_big.task_id,
            json!({ "content": [{ "type": "text", "text": huge_text }] })
        ));
        let stored_res = store
            .get_task_result_payload("default", &rec_big.task_id, 0)
            .unwrap();
        let raw_bytes = serde_json::to_vec(&stored_res).unwrap();
        assert!(raw_bytes.len() <= MAX_TASK_RESULT_BYTES + 256);
        assert!(stored_res["content"][0]["text"].as_str().unwrap().contains("[truncated:"));
    }

    #[test]
    fn task_store_enforces_strict_owner_profile_tenant_isolation() {
        let store = PolyfillTaskStore::new();
        let (rec_a, _) = store
            .create_task("alpha", "svc", "job_a", None, None)
            .unwrap();
        let (rec_b, _) = store
            .create_task("beta", "svc", "job_b", None, None)
            .unwrap();

        // Cross-profile get/result/cancel/update MUST all return NotFound (-32602), zero oracle!
        let err_get = store
            .get_task("beta", &rec_a.task_id, McpProtocolVersion::V2025_11_25)
            .unwrap_err();
        assert_eq!(err_get, TaskStoreError::NotFound);
        assert_eq!(err_get.json_rpc_code(), -32602);

        assert_eq!(
            store.get_task_result_payload("beta", &rec_a.task_id, 0).unwrap_err(),
            TaskStoreError::NotFound
        );
        assert_eq!(
            store
                .cancel_task("beta", &rec_a.task_id, McpProtocolVersion::V2025_11_25)
                .unwrap_err(),
            TaskStoreError::NotFound
        );
        assert_eq!(
            store
                .update_task("beta", &rec_a.task_id, &json!({}), McpProtocolVersion::V2026_07_28)
                .unwrap_err(),
            TaskStoreError::NotFound
        );
        // Owned update returns NotAwaitingInput (-32602).
        assert_eq!(
            store
                .update_task("alpha", &rec_a.task_id, &json!({}), McpProtocolVersion::V2026_07_28)
                .unwrap_err(),
            TaskStoreError::NotAwaitingInput
        );

        // list_tasks strictly isolates per owner_profile!
        let list_a = store.list_tasks("alpha", None, 20);
        assert_eq!(list_a["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(list_a["tasks"][0]["taskId"], rec_a.task_id);

        let list_b = store.list_tasks("beta", None, 20);
        assert_eq!(list_b["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(list_b["tasks"][0]["taskId"], rec_b.task_id);

        let list_c = store.list_tasks("gamma", None, 20);
        assert!(list_c["tasks"].as_array().unwrap().is_empty());
    }

    #[test]
    fn task_store_cancel_fires_hook_race_free_and_blocks_late_complete() {
        let store = PolyfillTaskStore::new();
        let (rec, flag) = store
            .create_task("antigravity", "svc", "long", None, None)
            .unwrap();

        let hook_fired = Arc::new(AtomicUsize::new(0));
        let hook_clone = Arc::clone(&hook_fired);
        assert!(store.register_cancel_hook(
            &rec.task_id,
            Box::new(move || {
                hook_clone.fetch_add(1, Ordering::SeqCst);
            })
        ));

        let cancelled = store
            .cancel_task("antigravity", &rec.task_id, McpProtocolVersion::V2025_11_25)
            .unwrap();
        assert_eq!(cancelled["status"], "cancelled");
        assert!(flag.load(Ordering::SeqCst));
        assert_eq!(hook_fired.load(Ordering::SeqCst), 1);

        // Second cancel returns AlreadyTerminal (-32602).
        let err = store
            .cancel_task("antigravity", &rec.task_id, McpProtocolVersion::V2025_11_25)
            .unwrap_err();
        assert_eq!(err, TaskStoreError::AlreadyTerminal { status: TaskStatus::Cancelled });
        assert_eq!(err.json_rpc_code(), -32602);

        // Late complete_task after cancel is ignored.
        assert!(!store.complete_task(&rec.task_id, json!({ "content": [] })));

        // Registering a cancel hook AFTER task is already cancelled fires immediately (race-free!).
        let late_hook_fired = Arc::new(AtomicUsize::new(0));
        let late_clone = Arc::clone(&late_hook_fired);
        assert!(!store.register_cancel_hook(
            &rec.task_id,
            Box::new(move || {
                late_clone.fetch_add(1, Ordering::SeqCst);
            })
        ));
        assert_eq!(late_hook_fired.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn task_store_enforces_concurrency_limit_and_max_stored_eviction() {
        let cfg = AsyncTasksPolyfillConfig {
            max_concurrent: 2,
            max_stored: 3,
            ..Default::default()
        };
        let store = PolyfillTaskStore::from_config(&cfg);

        let (t1, _) = store.create_task("p", "s", "t1", None, None).unwrap();
        let (t2, _) = store.create_task("p", "s", "t2", None, None).unwrap();
        assert_eq!(store.active_count(), 2);

        // 3rd concurrent active task hits ConcurrencyLimitReached.
        let err = store.create_task("p", "s", "t3", None, None).unwrap_err();
        assert_eq!(err, TaskStoreError::ConcurrencyLimitReached { max_concurrent: 2 });

        // Completing t1 frees a concurrency slot.
        assert!(store.complete_task(&t1.task_id, json!({ "content": [] })));
        let (t3, _) = store.create_task("p", "s", "t3", None, None).unwrap();
        assert!(store.complete_task(&t2.task_id, json!({ "content": [] })));
        assert_eq!(store.stored_count(), 3);

        // Creating t4 evicts oldest terminal task (t1) so stored_count stays <= 3!
        let (_t4, _) = store.create_task("p", "s", "t4", None, None).unwrap();
        assert_eq!(store.stored_count(), 3);
        assert_eq!(
            store.get_task_record("p", &t1.task_id).unwrap_err(),
            TaskStoreError::NotFound
        );
        assert!(store.get_task_record("p", &t3.task_id).is_ok());
    }

    #[test]
    fn task_store_ttl_clamping_lazy_eviction_pagination_and_cancel_all() {
        let store = PolyfillTaskStore::new();

        // TTL clamped to [5_000, 3_600_000].
        let (short, _) = store.create_task("owner", "s", "a", Some(100), None).unwrap();
        assert_eq!(short.ttl_ms, MIN_TASK_TTL_MS);
        let (long, _) = store
            .create_task("owner", "s", "b", Some(99_999_999), None)
            .unwrap();
        assert_eq!(long.ttl_ms, MAX_TASK_TTL_MS);
        let (mid, _) = store.create_task("owner", "s", "c", Some(30_000), None).unwrap();

        // Register hook on short task so we verify TTL eviction cleans up active hooks too!
        let short_hook_hits = Arc::new(AtomicUsize::new(0));
        let sh_clone = Arc::clone(&short_hook_hits);
        store.register_cancel_hook(
            &short.task_id,
            Box::new(move || {
                sh_clone.fetch_add(1, Ordering::SeqCst);
            }),
        );

        // Pagination check (page_size = 2 across 3 tasks).
        let page1 = store.list_tasks("owner", None, 2);
        assert_eq!(page1["tasks"].as_array().unwrap().len(), 2);
        let cursor = page1["nextCursor"].as_str().unwrap().to_string();
        let page2 = store.list_tasks("owner", Some(&cursor), 2);
        assert_eq!(page2["tasks"].as_array().unwrap().len(), 1);
        assert!(page2.get("nextCursor").is_none());

        // Advance deterministic clock past 5_000ms: `short` lazily evicts on next op!
        store.advance_clock_ms(6_000);
        assert_eq!(
            store.get_task_record("owner", &short.task_id).unwrap_err(),
            TaskStoreError::NotFound
        );
        assert_eq!(short_hook_hits.load(Ordering::SeqCst), 1);
        assert!(store.get_task_record("owner", &mid.task_id).is_ok());

        // cancel_all cancels remaining active tasks and fires their hooks.
        let shutdown_hits = Arc::new(AtomicUsize::new(0));
        let sd1 = Arc::clone(&shutdown_hits);
        let sd2 = Arc::clone(&shutdown_hits);
        store.register_cancel_hook(&long.task_id, Box::new(move || { sd1.fetch_add(1, Ordering::SeqCst); }));
        store.register_cancel_hook(&mid.task_id, Box::new(move || { sd2.fetch_add(1, Ordering::SeqCst); }));

        let cancelled_n = store.cancel_all();
        assert_eq!(cancelled_n, 2);
        assert_eq!(shutdown_hits.load(Ordering::SeqCst), 2);
        assert_eq!(store.active_count(), 0);
    }

    #[test]
    fn task_store_blocking_result_wait_wakes_immediately_on_completion() {
        let store = Arc::new(PolyfillTaskStore::new());
        let (rec, _) = store
            .create_task("codex", "svc", "async_op", None, None)
            .unwrap();

        let store_bg = Arc::clone(&store);
        let tid_bg = rec.task_id.clone();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            store_bg.complete_task(
                &tid_bg,
                json!({ "content": [{ "type": "text", "text": "done" }] }),
            );
        });

        let payload = store
            .get_task_result_payload("codex", &rec.task_id, 2_000)
            .expect("should wake on completion");
        handle.join().unwrap();

        assert_eq!(payload["content"][0]["text"], "done");
        assert_eq!(payload["_meta"][MCP_META_RELATED_TASK]["taskId"], rec.task_id);
    }

    #[test]
    fn iso8601_utc_formatter_handles_epoch_leap_year_and_modern_dates() {
        assert_eq!(format_unix_secs_iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_secs_iso8601(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(format_unix_secs_iso8601(1_735_689_599), "2024-12-31T23:59:59Z");
    }

    #[test]
    fn virtual_http_method_annotations_and_gateway_tool_meta_json_roundtrip() {
        let get_ann = ToolAnnotations::from_virtual_http_method("GET");
        assert_eq!(get_ann.read_only_hint, Some(true));
        assert_eq!(get_ann.idempotent_hint, Some(true));
        assert_eq!(get_ann.destructive_hint, Some(false));

        let del_ann = ToolAnnotations::from_virtual_http_method("delete");
        assert_eq!(del_ann.read_only_hint, Some(false));
        assert_eq!(del_ann.destructive_hint, Some(true));

        let raw_tool = json!({
            "name": "fetch",
            "title": "Fetch Item",
            "outputSchema": { "type": "object" },
            "annotations": { "readOnlyHint": true, "futureVendorField": 123 },
            "icons": [{ "src": "data:image/png;base64,iVBORw0KGgo=", "mimeType": "image/png" }],
            "execution": { "taskSupport": "optional", "futureExecField": true }
        });
        let parsed = GatewayToolMeta::from_tool_json(&raw_tool);
        assert_eq!(parsed.title.as_deref(), Some("Fetch Item"));
        assert_eq!(parsed.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(parsed.icons.len(), 1);
        assert_eq!(parsed.execution.as_ref().unwrap().task_support, Some(TaskSupportMode::Optional));

        let mut target = Map::new();
        target.insert("name".to_string(), json!("fetch"));
        parsed.apply_to_tool_json(&mut target);
        assert_eq!(target["title"], "Fetch Item");
        assert_eq!(target["execution"]["taskSupport"], "optional");

        // Applying an empty meta strips downgraded keys cleanly.
        GatewayToolMeta::default().apply_to_tool_json(&mut target);
        assert!(!target.contains_key("title"));
        assert!(!target.contains_key("outputSchema"));
        assert!(!target.contains_key("annotations"));
        assert!(!target.contains_key("icons"));
        assert!(!target.contains_key("execution"));
    }
}
