//! Declarative MCP Gateway ACL Policy Protocol, JSON Schema Draft 2020-12 Generator,
//! Real-Time Line/Column Parser & Semantic Validator, IAM/Cedar-style Deny-Overrides-Allow
//! Evaluator, and Atomic `0600` Persistence for TachyonHub.
//!
//! Pure-Rust, zero-FFI, `#[forbid(unsafe_code)]`, zero external crates beyond `std`, `serde`,
//! and `serde_json`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{AgentApiConfig, AgentProfile, config_dir, policies_dropin_dir};
use crate::icons::validate_local_icon_path;
use crate::mcp_polyfill::{
    DEFAULT_MAX_CONCURRENT_TASKS, DEFAULT_MAX_ICON_BYTES, DEFAULT_MAX_LIFT_BYTES,
    DEFAULT_MAX_STORED_TASKS, DEFAULT_TASK_POLL_INTERVAL_MS, DEFAULT_TASK_TTL_MS,
    GatewayPolyfillConfig, MAX_TASK_TTL_MS, MIN_TASK_TTL_MS, McpProtocolVersion,
};

// ============================================================================
// 1. Constants, Paths & Standards-Compliant JSON Schema Draft 2020-12
// ============================================================================

#[allow(dead_code)]
pub const GATEWAY_POLICY_SCHEMA_VERSION: &str = "tachyonhub.gateway.policy/v1";
#[allow(dead_code)]
pub const LEGACY_GATEWAY_POLICY_SCHEMA_VERSION: &str = "featherhub.gateway.policy/v1";
#[allow(dead_code)]
pub const GATEWAY_POLICY_FILENAME: &str = "gateway-policy.json";
#[allow(dead_code)]
pub const GATEWAY_POLICY_SCHEMA_FILENAME: &str = "gateway-policy.schema.json";

const GATEWAY_POLICY_SCHEMA_REF: &str = "./gateway-policy.schema.json";
const GATEWAY_POLICY_SCHEMA_URI: &str = "https://json-schema.org/draft/2020-12/schema";
const GATEWAY_POLICY_SCHEMA_ID: &str = "https://tachyonhub.local/schemas/gateway-policy-v1.json";
const CLIENT_SLUG_PATTERN: &str = "^[a-z0-9][a-z0-9_-]{0,63}$";
const NONE_ALLOWED_SENTINEL: &str = "__none__";
const MAX_POLICY_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_GLOB_PATTERN_BYTES: usize = 128;
const MAX_JSON_INDEX_DEPTH: usize = 64;
const MIN_POLYFILL_POLL_INTERVAL_MS: u64 = 100;
const MAX_POLYFILL_POLL_INTERVAL_MS: u64 = 60_000;
const MIN_POLYFILL_MAX_CONCURRENT: usize = 1;
const MAX_POLYFILL_MAX_CONCURRENT: usize = 64;
const MIN_POLYFILL_MAX_STORED: usize = 1;
const MAX_POLYFILL_MAX_STORED: usize = 512;
const MAX_POLYFILL_LIFT_BYTES: usize = 2 * 1024 * 1024;
const MIN_POLYFILL_ICON_BYTES: usize = 1024;
const MAX_POLYFILL_ICON_BYTES: usize = 256 * 1024;
const MIN_POLYFILL_TOOL_TIMEOUT_MS: u64 = 1_000;
const MAX_POLYFILL_TOOL_TIMEOUT_MS: u64 = 1_800_000;

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[allow(dead_code)]
pub fn gateway_policy_path() -> PathBuf {
    config_dir().join(GATEWAY_POLICY_FILENAME)
}

#[allow(dead_code)]
pub fn gateway_policy_schema_path() -> PathBuf {
    config_dir().join(GATEWAY_POLICY_SCHEMA_FILENAME)
}

/// Generate the complete JSON Schema Draft 2020-12 document describing TachyonHub's
/// declarative MCP Gateway ACL policy (`gateway-policy.json`).
#[allow(dead_code)]
pub fn gateway_policy_json_schema() -> Value {
    json!({
        "$schema": GATEWAY_POLICY_SCHEMA_URI,
        "$id": GATEWAY_POLICY_SCHEMA_ID,
        "title": "TachyonHub MCP Gateway ACL Policy (v1)",
        "description": "Declarative, fail-closed IAM/Cedar-style access control policy governing TachyonHub's local MCP Gateway.",
        "type": "object",
        "additionalProperties": false,
        "required": ["schemaVersion", "clients"],
        "properties": {
            "$schema": {
                "type": "string",
                "default": GATEWAY_POLICY_SCHEMA_REF,
                "description": "Relative or canonical reference to the TachyonHub gateway policy JSON Schema."
            },
            "schemaVersion": {
                "type": "string",
                "enum": [GATEWAY_POLICY_SCHEMA_VERSION, LEGACY_GATEWAY_POLICY_SCHEMA_VERSION],
                "default": GATEWAY_POLICY_SCHEMA_VERSION,
                "description": "Policy protocol version identifier ('tachyonhub.gateway.policy/v1', or legacy alias 'featherhub.gateway.policy/v1')."
            },
            "gatewayEnabled": {
                "type": "boolean",
                "default": false,
                "description": "Master fail-closed toggle for the unified MCP Gateway (false by default)."
            },
            "authMode": {
                "type": "string",
                "enum": ["unix_socket", "dpop", "bearer_legacy"],
                "default": "unix_socket",
                "description": "Client authentication transport mode: 'unix_socket' (local 0600 + getpeereid, recommended), 'dpop' (sender-constrained proof-of-possession), or 'bearer_legacy' (deprecated)."
            },
            "defaults": {
                "type": "object",
                "additionalProperties": false,
                "description": "Default fallback ACL decision when no explicit rule matches. Must stay fail-closed ('deny').",
                "properties": {
                    "effect": {
                        "type": "string",
                        "enum": ["allow", "deny"],
                        "const": "deny",
                        "default": "deny",
                        "description": "Fallback ACL effect when no explicit rule matches (must be 'deny')."
                    }
                }
            },
            "clients": {
                "type": "object",
                "description": "Per-client ACL pairing policies keyed by lowercase client slug (e.g. 'default', 'antigravity', 'claude-code', 'codex').",
                "additionalProperties": false,
                "patternProperties": {
                    "^[a-z0-9][a-z0-9_-]{0,63}$": {
                        "$ref": "#/$defs/ClientPolicy"
                    }
                }
            },
            "polyfills": {
                "type": "object",
                "additionalProperties": false,
                "description": "Optional declarative MCP protocol polyfill settings bridging legacy and modern MCP versions (2024-11-05 through 2026-07-28).",
                "properties": {
                    "upstreamMaxVersion": {
                        "type": "string",
                        "enum": ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25", "2026-07-28"],
                        "default": McpProtocolVersion::V2026_07_28.as_str(),
                        "description": "Maximum MCP protocol version advertised to upstream clients."
                    },
                    "protocolBridge": {
                        "type": "string",
                        "enum": ["auto", "force", "on", "off"],
                        "default": "auto",
                        "description": "Protocol version and stateless/stateful session bridge mode ('on' is an alias for 'force')."
                    },
                    "asyncTasks": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Bounded in-process async task supervisor settings for MCP 2025-11-25 and 2026-07-28.",
                        "properties": {
                            "mode": {
                                "type": "string",
                                "enum": ["auto", "force", "on", "off"],
                                "default": "auto",
                                "description": "Async tasks polyfill mode: 'auto' (passthrough native tasks), 'force'/'on' (always polyfill), or 'off'."
                            },
                            "defaultTtlMs": {
                                "type": "integer",
                                "minimum": MIN_TASK_TTL_MS,
                                "maximum": MAX_TASK_TTL_MS,
                                "default": DEFAULT_TASK_TTL_MS,
                                "description": "Default task result retention TTL in milliseconds (5,000..=3,600,000)."
                            },
                            "pollIntervalMs": {
                                "type": "integer",
                                "minimum": MIN_POLYFILL_POLL_INTERVAL_MS,
                                "maximum": MAX_POLYFILL_POLL_INTERVAL_MS,
                                "default": DEFAULT_TASK_POLL_INTERVAL_MS,
                                "description": "Suggested client polling interval in milliseconds (100..=60,000)."
                            },
                            "maxConcurrent": {
                                "type": "integer",
                                "minimum": MIN_POLYFILL_MAX_CONCURRENT,
                                "maximum": MAX_POLYFILL_MAX_CONCURRENT,
                                "default": DEFAULT_MAX_CONCURRENT_TASKS,
                                "description": "Maximum number of concurrently executing polyfill tasks (1..=64)."
                            },
                            "maxStored": {
                                "type": "integer",
                                "minimum": MIN_POLYFILL_MAX_STORED,
                                "maximum": MAX_POLYFILL_MAX_STORED,
                                "default": DEFAULT_MAX_STORED_TASKS,
                                "description": "Maximum number of stored active and terminal task records (1..=512)."
                            },
                            "autoPromoteMs": {
                                "type": ["integer", "null"],
                                "minimum": 0,
                                "default": null,
                                "description": "Optional grace window in milliseconds before promoting a slow tool call to an async task."
                            }
                        }
                    },
                    "structuredOutput": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Structured output auto-lifting and outputSchema validation polyfill settings.",
                        "properties": {
                            "mode": {
                                "type": "string",
                                "enum": ["auto", "force", "on", "off"],
                                "default": "auto",
                                "description": "Structured output polyfill mode ('on' is an alias for 'force')."
                            },
                            "maxLiftBytes": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": MAX_POLYFILL_LIFT_BYTES,
                                "default": DEFAULT_MAX_LIFT_BYTES,
                                "description": "Maximum text payload size in bytes eligible for automatic structuredContent lifting (1..=2,097,152)."
                            },
                            "wrapArrayKey": {
                                "type": ["string", "null"],
                                "minLength": 1,
                                "default": null,
                                "description": "Optional JSON object key used to wrap top-level arrays when lifting structuredContent for 2025-06-18/2025-11-25 clients."
                            }
                        }
                    },
                    "annotations": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Declarative MCP tool annotations polyfill settings.",
                        "properties": {
                            "mode": {
                                "type": "string",
                                "enum": ["auto", "force", "on", "off"],
                                "default": "auto",
                                "description": "Tool annotations merge mode: 'auto' (fill missing hints), 'force'/'on' (override downstream hints), or 'off'."
                            }
                        }
                    },
                    "icons": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Offline SEP-973 local icon encoder and URI sanitizer settings.",
                        "properties": {
                            "mode": {
                                "type": "string",
                                "enum": ["auto", "force", "on", "off"],
                                "default": "auto",
                                "description": "Icon injection mode ('on' is an alias for 'force'). Unsafe URI sanitization always runs even when 'off'."
                            },
                            "maxIconBytes": {
                                "type": "integer",
                                "minimum": MIN_POLYFILL_ICON_BYTES,
                                "maximum": MAX_POLYFILL_ICON_BYTES,
                                "default": DEFAULT_MAX_ICON_BYTES,
                                "description": "Maximum encoded icon size budget in bytes (1,024..=262,144)."
                            },
                            "stripRemoteIcons": {
                                "type": "boolean",
                                "default": false,
                                "description": "When true, strip downstream https:// icon URIs in addition to always-blocked unsafe schemes."
                            }
                        }
                    },
                    "toolOverrides": {
                        "type": "array",
                        "default": [],
                        "description": "Ordered per-service and per-tool declarative polyfill overrides using '*' and '?' glob matching.",
                        "items": {
                            "$ref": "#/$defs/ToolPolyfillOverride"
                        }
                    }
                }
            }
        },
        "$defs": {
            "ClientPolicy": {
                "type": "object",
                "additionalProperties": false,
                "description": "Access control policy and tool isolation rules for a single AI agent client.",
                "properties": {
                    "enabled": {
                        "type": "boolean",
                        "default": true,
                        "description": "Whether this paired client is allowed to connect to TachyonHub."
                    },
                    "icon": {
                        "type": "string",
                        "default": "",
                        "description": "Emoji or short glyph displayed next to this client in TachyonHub Settings."
                    },
                    "iconPath": {
                        "type": ["string", "null"],
                        "description": "Optional local filesystem path to a custom icon (.svg, .png, .jpg, .webp, .icns, .pdf, .app). Remote URIs are forbidden."
                    },
                    "allowNativeTools": {
                        "type": "boolean",
                        "default": true,
                        "description": "Permit this client to call TachyonHub's built-in macOS Activity, Tasks, Disk, Clipboard, Shots, and Jobs tools."
                    },
                    "allowGatewayTools": {
                        "type": "boolean",
                        "default": true,
                        "description": "Permit this client to discover and invoke federated MCP Gateway tools according to its ACL rules."
                    },
                    "rules": {
                        "type": "array",
                        "default": [],
                        "description": "Ordered list of IAM/Cedar-style ACL rules. Any matching 'deny' rule always overrides any matching 'allow' rule.",
                        "items": {
                            "$ref": "#/$defs/AclRule"
                        }
                    }
                }
            },
            "AclRule": {
                "type": "object",
                "additionalProperties": false,
                "required": ["effect", "service", "tools"],
                "description": "Single service/tool ACL rule using '*' and '?' glob matching.",
                "properties": {
                    "effect": {
                        "type": "string",
                        "enum": ["allow", "deny"],
                        "default": "deny",
                        "description": "Rule effect: 'allow' grants matching tools unless overridden by any 'deny' rule; 'deny' unconditionally blocks matching tools."
                    },
                    "service": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Target MCP service job ID or glob pattern (e.g. '*', 'github-mcp', 'git-*')."
                    },
                    "tools": {
                        "type": "array",
                        "minItems": 1,
                        "description": "One or more MCP tool names or glob patterns (e.g. ['*'], ['get_*', 'list_*'], ['drop_*']).",
                        "items": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 128
                        }
                    },
                    "note": {
                        "type": ["string", "null"],
                        "description": "Optional human-readable rationale for this rule."
                    }
                }
            },
            "ToolPolyfillOverride": {
                "type": "object",
                "additionalProperties": false,
                "required": ["service", "tool"],
                "description": "Declarative per-tool polyfill override matched by service and tool glob patterns.",
                "properties": {
                    "service": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Target MCP service job ID or glob pattern (e.g. '*', 'legacy-db', 'git-*')."
                    },
                    "tool": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Target MCP tool name or glob pattern (e.g. '*', 'drop_*', 'get_?')."
                    },
                    "annotations": {
                        "description": "Optional MCP ToolAnnotations hints applied to matching tools.",
                        "oneOf": [
                            { "$ref": "#/$defs/ToolAnnotations" },
                            { "type": "null" }
                        ]
                    },
                    "taskSupport": {
                        "type": ["string", "null"],
                        "enum": ["optional", "required", "forbidden", null],
                        "description": "Optional execution.taskSupport override ('optional', 'required', or 'forbidden')."
                    },
                    "iconPath": {
                        "type": ["string", "null"],
                        "description": "Optional local filesystem path to a custom tool icon (.svg, .png, .jpg, .webp, .icns, .pdf, .app). Remote URIs are forbidden."
                    },
                    "outputSchema": {
                        "type": ["object", "null"],
                        "description": "Optional JSON Schema object describing structuredContent returned by matching tools."
                    },
                    "timeoutMs": {
                        "type": ["integer", "null"],
                        "minimum": MIN_POLYFILL_TOOL_TIMEOUT_MS,
                        "maximum": MAX_POLYFILL_TOOL_TIMEOUT_MS,
                        "description": "Optional per-tool execution timeout override in milliseconds (1,000..=1,800,000)."
                    }
                }
            },
            "ToolAnnotations": {
                "type": "object",
                "additionalProperties": false,
                "description": "MCP ToolAnnotations hints (2025-03-26+).",
                "properties": {
                    "title": {
                        "type": ["string", "null"],
                        "description": "Optional human-readable display title for the tool."
                    },
                    "readOnlyHint": {
                        "type": ["boolean", "null"],
                        "description": "If true, indicates the tool does not modify its environment."
                    },
                    "destructiveHint": {
                        "type": ["boolean", "null"],
                        "description": "If true, indicates the tool may perform destructive updates."
                    },
                    "idempotentHint": {
                        "type": ["boolean", "null"],
                        "description": "If true, repeated calls with the same arguments have no additional effect."
                    },
                    "openWorldHint": {
                        "type": ["boolean", "null"],
                        "description": "If true, indicates the tool interacts with external entities beyond a closed domain."
                    }
                }
            }
        }
    })
}

/// Atomically write the pretty-printed JSON Schema Draft 2020-12 file (`gateway-policy.schema.json`)
/// into `dir` so local editors (VS Code, Cursor, Zed, Antigravity) provide instant autocomplete
/// and inline validation diagnostics.
#[allow(dead_code)]
pub fn ensure_schema_file_written_in(dir: &Path) -> Result<PathBuf, String> {
    ensure_real_directory(dir)?;
    let schema_path = dir.join(GATEWAY_POLICY_SCHEMA_FILENAME);
    let mut rendered = serde_json::to_string_pretty(&gateway_policy_json_schema())
        .map_err(|e| format!("Failed to serialize gateway policy JSON Schema: {e}"))?;
    rendered.push('\n');

    if let Some(existing) = read_regular_file_no_symlink(&schema_path)?
        && existing == rendered
    {
        return Ok(schema_path);
    }

    atomic_write_file_0600(&schema_path, rendered.as_bytes())?;
    Ok(schema_path)
}

/// Write `gateway-policy.schema.json` into `~/.config/tachyon-hub/`.
#[allow(dead_code)]
pub fn ensure_schema_file_written() -> Result<PathBuf, String> {
    ensure_schema_file_written_in(&config_dir())
}

// ============================================================================
// 2. Strict Serde Data Model (#[serde(deny_unknown_fields)] everywhere)
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    UnixSocket,
    Dpop,
    BearerLegacy,
}

#[allow(dead_code)]
impl AuthMode {
    pub fn as_str(self) -> &'static str {
        match self {
            AuthMode::UnixSocket => "unix_socket",
            AuthMode::Dpop => "dpop",
            AuthMode::BearerLegacy => "bearer_legacy",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AuthMode::UnixSocket => "Unix Socket (0600 + getpeereid)",
            AuthMode::Dpop => "DPoP (Proof-of-Possession)",
            AuthMode::BearerLegacy => "Bearer Token (Legacy / Deprecated)",
        }
    }

    pub fn is_deprecated(self) -> bool {
        matches!(self, AuthMode::BearerLegacy)
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleEffect {
    Allow,
    #[default]
    Deny,
}

#[allow(dead_code)]
impl RuleEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            RuleEffect::Allow => "allow",
            RuleEffect::Deny => "deny",
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyDefaults {
    #[serde(default)]
    pub effect: RuleEffect,
}

impl Default for PolicyDefaults {
    fn default() -> Self {
        Self {
            effect: RuleEffect::Deny,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AclRule {
    pub effect: RuleEffect,
    pub service: String,
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[allow(dead_code)]
fn default_true() -> bool {
    true
}

#[allow(dead_code)]
fn default_schema_ref() -> String {
    GATEWAY_POLICY_SCHEMA_REF.to_string()
}

#[allow(dead_code)]
fn default_schema_version() -> String {
    GATEWAY_POLICY_SCHEMA_VERSION.to_string()
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ClientPolicy {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub icon: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_path: Option<String>,
    #[serde(default = "default_true")]
    pub allow_native_tools: bool,
    #[serde(default = "default_true")]
    pub allow_gateway_tools: bool,
    #[serde(default)]
    pub rules: Vec<AclRule>,
}

impl Default for ClientPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            icon: String::new(),
            icon_path: None,
            allow_native_tools: true,
            allow_gateway_tools: true,
            rules: Vec::new(),
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GatewayPolicyDocument {
    #[serde(rename = "$schema", default = "default_schema_ref")]
    pub schema_ref: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    #[serde(default)]
    pub gateway_enabled: bool,
    #[serde(default)]
    pub auth_mode: AuthMode,
    #[serde(default)]
    pub defaults: PolicyDefaults,
    #[serde(default)]
    pub clients: BTreeMap<String, ClientPolicy>,
    #[serde(
        default,
        skip_serializing_if = "crate::mcp_polyfill::GatewayPolyfillConfig::is_default"
    )]
    pub polyfills: GatewayPolyfillConfig,
}

impl Default for GatewayPolicyDocument {
    fn default() -> Self {
        Self {
            schema_ref: default_schema_ref(),
            schema_version: default_schema_version(),
            gateway_enabled: false,
            auth_mode: AuthMode::UnixSocket,
            defaults: PolicyDefaults::default(),
            clients: BTreeMap::new(),
            polyfills: GatewayPolyfillConfig::default(),
        }
    }
}

// ============================================================================
// 3. Pure Glob Matcher & IAM/Cedar Fail-Closed Evaluator
// ============================================================================

/// Bounded iterative O(N*M) glob matcher supporting `*` (0+ chars) and `?` (1 char).
///
/// Delegates directly to `tachyon_policy::glob_match`.
#[allow(dead_code)]
pub fn glob_match(pattern: &str, text: &str) -> bool {
    tachyon_policy::glob_match(pattern, text)
}

fn is_universal_glob(pattern: &str) -> bool {
    !pattern.is_empty() && pattern.chars().all(|c| c == '*')
}

fn has_glob_chars(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?')
}

/// Validates a lowercase client slug matching `^[a-z0-9][a-z0-9_-]{0,63}$`.
#[allow(dead_code)]
pub fn is_valid_client_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..].iter().all(|&b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'
    })
}

fn is_valid_service_glob(pattern: &str) -> bool {
    if pattern.is_empty() || pattern.len() > MAX_GLOB_PATTERN_BYTES {
        return false;
    }
    pattern.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '*' | '?')
    })
}

fn is_valid_tool_glob(pattern: &str) -> bool {
    if pattern.is_empty() || pattern.len() > MAX_GLOB_PATTERN_BYTES {
        return false;
    }
    pattern.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/' | '*' | '?')
    })
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AclDecision {
    Allow,
    Deny(&'static str),
}

#[allow(dead_code)]
impl AclDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, AclDecision::Allow)
    }
}

fn resolve_client_policy<'a>(
    doc: &'a GatewayPolicyDocument,
    client_name: Option<&str>,
) -> Option<&'a ClientPolicy> {
    let target = match client_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => name.to_ascii_lowercase(),
        None => "default".to_string(),
    };
    if let Some(exact) = doc.clients.get(&target) {
        return Some(exact);
    }
    doc.clients
        .iter()
        .find(|(k, _)| k.trim().to_ascii_lowercase() == target)
        .map(|(_, v)| v)
}

fn rule_matches_tool(rule: &AclRule, service_id: &str, tool_name: &str) -> bool {
    if rule.service.trim().is_empty() || !glob_match(&rule.service, service_id) {
        return false;
    }
    rule.tools
        .iter()
        .any(|tool_pat| !tool_pat.trim().is_empty() && glob_match(tool_pat, tool_name))
}

fn deny_shadows_allow(deny_rule: &AclRule, allow_rule: &AclRule) -> bool {
    if deny_rule.effect != RuleEffect::Deny || allow_rule.effect != RuleEffect::Allow {
        return false;
    }
    if !deny_rule.tools.iter().any(|t| is_universal_glob(t)) {
        return false;
    }
    if is_universal_glob(&deny_rule.service) || deny_rule.service == allow_rule.service {
        return true;
    }
    !has_glob_chars(&allow_rule.service) && glob_match(&deny_rule.service, &allow_rule.service)
}

/// IAM/Cedar-style fail-closed ACL evaluator for a single `(client, service, tool)` request.
///
/// Invariants:
/// 1. Fails closed if `!doc.gateway_enabled`.
/// 2. Resolves client by trimmed lowercase name (default `"default"`); fails closed if missing,
///    disabled, or `!allow_gateway_tools`.
/// 3. Fails closed if `expose_mode == "off"` (or not `"lazy"` / `"direct"`), or if `service_id`
///    or `tool_name` is empty/whitespace.
/// 4. **Explicit Deny Overrides Allow**: any matching `Deny` rule unconditionally wins regardless
///    of rule order; else any matching `Allow` rule permits; else denied by default.
#[allow(dead_code)]
pub fn evaluate_tool_access(
    doc: &GatewayPolicyDocument,
    client_name: Option<&str>,
    service_id: &str,
    expose_mode: &str,
    tool_name: &str,
) -> AclDecision {
    if !doc.gateway_enabled {
        return AclDecision::Deny("MCP Gateway is disabled in gateway policy");
    }

    let Some(client) = resolve_client_policy(doc, client_name) else {
        return AclDecision::Deny("Unknown client profile (fail-closed)");
    };
    if !client.enabled {
        return AclDecision::Deny("Client profile is disabled in gateway policy");
    }
    if !client.allow_gateway_tools {
        return AclDecision::Deny("Gateway tools are disabled for this client profile");
    }

    if expose_mode == "off" {
        return AclDecision::Deny("Service is not exposed via MCP Gateway (expose mode is off)");
    }
    if !matches!(expose_mode, "lazy" | "direct") {
        return AclDecision::Deny("Service has an unrecognized gateway expose mode");
    }
    if service_id.trim().is_empty() || tool_name.trim().is_empty() {
        return AclDecision::Deny("Service ID and tool name must not be empty");
    }

    // Pass 1: Explicit Deny always overrides Allow (IAM / Cedar invariant).
    if client
        .rules
        .iter()
        .any(|rule| rule.effect == RuleEffect::Deny && rule_matches_tool(rule, service_id, tool_name))
    {
        return AclDecision::Deny("Explicitly denied by client ACL rule");
    }

    // Pass 2: Explicit Allow.
    if client
        .rules
        .iter()
        .any(|rule| rule.effect == RuleEffect::Allow && rule_matches_tool(rule, service_id, tool_name))
    {
        return AclDecision::Allow;
    }

    // Pass 3: Fail-closed default deny.
    AclDecision::Deny("Denied by default (no matching allow rule)")
}

/// Evaluate whether an MCP service should be visible to a client in discovery/status views.
///
/// Returns `false` if gateway/client/expose is disabled, if a `Deny` rule matches `service_id`
/// with a universal tool glob (`"*"`), or if zero `Allow` rules match `service_id`.
#[allow(dead_code)]
pub fn evaluate_service_visible(
    doc: &GatewayPolicyDocument,
    client_name: Option<&str>,
    service_id: &str,
    expose_mode: &str,
) -> bool {
    if !doc.gateway_enabled {
        return false;
    }
    let Some(client) = resolve_client_policy(doc, client_name) else {
        return false;
    };
    if !client.enabled || !client.allow_gateway_tools {
        return false;
    }
    if expose_mode == "off" || !matches!(expose_mode, "lazy" | "direct") {
        return false;
    }
    if service_id.trim().is_empty() {
        return false;
    }

    // Unconditional service deny (`tools` includes `"*"`) hides the entire service.
    let unconditionally_denied = client.rules.iter().any(|rule| {
        rule.effect == RuleEffect::Deny
            && !rule.service.trim().is_empty()
            && glob_match(&rule.service, service_id)
            && rule.tools.iter().any(|t| is_universal_glob(t))
    });
    if unconditionally_denied {
        return false;
    }

    // At least one non-empty Allow rule must match `service_id`.
    client.rules.iter().any(|rule| {
        rule.effect == RuleEffect::Allow
            && !rule.service.trim().is_empty()
            && glob_match(&rule.service, service_id)
            && rule.tools.iter().any(|t| !t.trim().is_empty())
    })
}

// ============================================================================
// 4. Real-Time Parser & Semantic Validator (Line/Column + JSON Path Diagnostics)
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDiagnostic {
    pub severity: DiagnosticSeverity,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub path: String,
    pub message: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyValidationReport {
    pub valid: bool,
    #[serde(skip)]
    pub document: Option<GatewayPolicyDocument>,
    pub diagnostics: Vec<PolicyDiagnostic>,
    pub client_count: usize,
    pub rule_count: usize,
}

fn json_child_path(parent: &str, key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '$'))
    {
        format!("{parent}.{key}")
    } else {
        let escaped = serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""));
        format!("{parent}[{escaped}]")
    }
}

/// Lightweight single-pass recursive-descent JSON path -> `(1-based line, 1-based column)` indexer
/// for pinpointing semantic diagnostics in editor buffers without external crates.
struct JsonLocationScanner<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> JsonLocationScanner<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.src.get(self.pos..)?.chars().next()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.advance_char();
            } else {
                break;
            }
        }
    }

    fn scan_string(&mut self) -> Option<String> {
        if self.peek() != Some(b'"') {
            return None;
        }
        let start = self.pos;
        self.advance_char(); // opening '"'
        while let Some(ch) = self.advance_char() {
            if ch == '\\' {
                self.advance_char()?;
            } else if ch == '"' {
                let literal = &self.src[start..self.pos];
                return serde_json::from_str::<String>(literal).ok();
            }
        }
        None
    }

    fn scan_primitive(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                break;
            }
            self.advance_char();
        }
    }

    fn scan_value(
        &mut self,
        path: &str,
        depth: usize,
        out: &mut HashMap<String, (usize, usize)>,
    ) {
        if depth > MAX_JSON_INDEX_DEPTH {
            return;
        }
        self.skip_ws();
        out.entry(path.to_string()).or_insert((self.line, self.col));

        match self.peek() {
            Some(b'{') => {
                self.advance_char();
                loop {
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        self.advance_char();
                        break;
                    }
                    let key_loc = (self.line, self.col);
                    let Some(key) = self.scan_string() else {
                        break;
                    };
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        break;
                    }
                    self.advance_char();
                    let child_path = json_child_path(path, &key);
                    out.entry(child_path.clone()).or_insert(key_loc);
                    self.scan_value(&child_path, depth + 1, out);
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => {
                            self.advance_char();
                        }
                        Some(b'}') => {
                            self.advance_char();
                            break;
                        }
                        _ => break,
                    }
                }
            }
            Some(b'[') => {
                self.advance_char();
                let mut idx = 0usize;
                loop {
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        self.advance_char();
                        break;
                    }
                    let item_path = format!("{path}[{idx}]");
                    self.scan_value(&item_path, depth + 1, out);
                    idx += 1;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => {
                            self.advance_char();
                        }
                        Some(b']') => {
                            self.advance_char();
                            break;
                        }
                        _ => break,
                    }
                }
            }
            Some(b'"') => {
                let _ = self.scan_string();
            }
            Some(_) => self.scan_primitive(),
            None => {}
        }
    }
}

fn index_json_locations(raw_json: &str) -> HashMap<String, (usize, usize)> {
    let mut out = HashMap::new();
    let mut scanner = JsonLocationScanner::new(raw_json);
    scanner.scan_value("$", 0, &mut out);
    out
}

fn lookup_location(
    locations: &HashMap<String, (usize, usize)>,
    path: &str,
    fallback_path: Option<&str>,
) -> (Option<usize>, Option<usize>) {
    if let Some(&(line, col)) = locations.get(path) {
        return (Some(line), Some(col));
    }
    if let Some(fb) = fallback_path
        && let Some(&(line, col)) = locations.get(fb)
    {
        return (Some(line), Some(col));
    }
    if let Some(&(line, col)) = locations.get("$") {
        return (Some(line), Some(col));
    }
    (None, None)
}

fn push_diagnostic(
    diagnostics: &mut Vec<PolicyDiagnostic>,
    locations: &HashMap<String, (usize, usize)>,
    severity: DiagnosticSeverity,
    path: String,
    fallback_path: Option<&str>,
    message: String,
) {
    let (line, column) = lookup_location(locations, &path, fallback_path);
    diagnostics.push(PolicyDiagnostic {
        severity,
        line,
        column,
        path,
        message,
    });
}

/// Parse and semantically validate a raw JSON gateway policy buffer, producing exact 1-based
/// line/column and JSON path diagnostics for both syntax/schema errors and semantic issues.
#[allow(dead_code)]
pub fn parse_and_validate_policy_text(
    raw_json: &str,
    known_service_ids: &[String],
) -> PolicyValidationReport {
    let doc: GatewayPolicyDocument = match serde_json::from_str(raw_json) {
        Ok(parsed) => parsed,
        Err(err) => {
            let line = (err.line() > 0).then_some(err.line());
            let column = (err.column() > 0).then_some(err.column());
            return PolicyValidationReport {
                valid: false,
                document: None,
                diagnostics: vec![PolicyDiagnostic {
                    severity: DiagnosticSeverity::Error,
                    line,
                    column,
                    path: "$".to_string(),
                    message: format!("Invalid gateway policy JSON: {err}"),
                }],
                client_count: 0,
                rule_count: 0,
            };
        }
    };

    let locations = index_json_locations(raw_json);
    let mut diagnostics = Vec::new();

    // --- Top-level semantic checks ---
    if doc.schema_version != GATEWAY_POLICY_SCHEMA_VERSION
        && doc.schema_version != LEGACY_GATEWAY_POLICY_SCHEMA_VERSION
    {
        push_diagnostic(
            &mut diagnostics,
            &locations,
            DiagnosticSeverity::Error,
            "$.schemaVersion".to_string(),
            Some("$"),
            format!(
                "Unsupported schemaVersion '{}'; expected '{}' (or legacy '{}')",
                doc.schema_version,
                GATEWAY_POLICY_SCHEMA_VERSION,
                LEGACY_GATEWAY_POLICY_SCHEMA_VERSION
            ),
        );
    }

    if doc.defaults.effect != RuleEffect::Deny {
        push_diagnostic(
            &mut diagnostics,
            &locations,
            DiagnosticSeverity::Error,
            "$.defaults.effect".to_string(),
            Some("$.defaults"),
            "defaults.effect must be 'deny' (fail-closed gateway policy invariant)".to_string(),
        );
    }

    if doc.auth_mode.is_deprecated() {
        push_diagnostic(
            &mut diagnostics,
            &locations,
            DiagnosticSeverity::Warning,
            "$.authMode".to_string(),
            Some("$"),
            "authMode 'bearer_legacy' is deprecated; prefer 'unix_socket' (0600 + getpeereid) or 'dpop'"
                .to_string(),
        );
    }

    let known_set: HashSet<&str> = known_service_ids.iter().map(String::as_str).collect();

    // --- Per-client & per-rule semantic checks ---
    for (client_name, client) in &doc.clients {
        let client_path = json_child_path("$.clients", client_name);

        if !is_valid_client_name(client_name) {
            push_diagnostic(
                &mut diagnostics,
                &locations,
                DiagnosticSeverity::Error,
                client_path.clone(),
                Some("$.clients"),
                format!(
                    "Invalid client slug '{client_name}': must match {CLIENT_SLUG_PATTERN}"
                ),
            );
        }

        if let Some(ref raw_icon_path) = client.icon_path
            && let Err(err) = validate_local_icon_path(raw_icon_path)
        {
            push_diagnostic(
                &mut diagnostics,
                &locations,
                DiagnosticSeverity::Error,
                json_child_path(&client_path, "iconPath"),
                Some(&client_path),
                format!("Invalid iconPath: {err}"),
            );
        }

        let mut seen_rules: HashSet<(RuleEffect, &str, &[String])> = HashSet::new();
        let mut has_allow_rule = false;

        for (rule_idx, rule) in client.rules.iter().enumerate() {
            let rule_path = format!("{client_path}.rules[{rule_idx}]");

            if rule.effect == RuleEffect::Allow {
                has_allow_rule = true;
            }

            let service_valid = is_valid_service_glob(&rule.service);
            if !service_valid {
                push_diagnostic(
                    &mut diagnostics,
                    &locations,
                    DiagnosticSeverity::Error,
                    format!("{rule_path}.service"),
                    Some(&rule_path),
                    format!(
                        "Invalid rule service pattern '{}': must be 1..={MAX_GLOB_PATTERN_BYTES} ASCII chars in [a-zA-Z0-9_.-*?] with no whitespace or control characters",
                        rule.service
                    ),
                );
            } else if !known_set.is_empty()
                && !has_glob_chars(&rule.service)
                && !known_set.contains(rule.service.as_str())
            {
                push_diagnostic(
                    &mut diagnostics,
                    &locations,
                    DiagnosticSeverity::Warning,
                    format!("{rule_path}.service"),
                    Some(&rule_path),
                    format!(
                        "Service '{}' was not found in registered MCP service IDs",
                        rule.service
                    ),
                );
            }

            if rule.tools.is_empty() {
                push_diagnostic(
                    &mut diagnostics,
                    &locations,
                    DiagnosticSeverity::Error,
                    format!("{rule_path}.tools"),
                    Some(&rule_path),
                    "Rule 'tools' array must contain at least one tool name or glob pattern"
                        .to_string(),
                );
            } else {
                for (tool_idx, tool_pat) in rule.tools.iter().enumerate() {
                    if !is_valid_tool_glob(tool_pat) {
                        push_diagnostic(
                            &mut diagnostics,
                            &locations,
                            DiagnosticSeverity::Error,
                            format!("{rule_path}.tools[{tool_idx}]"),
                            Some(&format!("{rule_path}.tools")),
                            format!(
                                "Invalid tool glob '{}': must be 1..={MAX_GLOB_PATTERN_BYTES} ASCII chars in [a-zA-Z0-9_.:/*?-] with no whitespace or control characters",
                                tool_pat
                            ),
                        );
                    }
                }
            }

            let rule_key = (rule.effect, rule.service.as_str(), rule.tools.as_slice());
            if !seen_rules.insert(rule_key) {
                push_diagnostic(
                    &mut diagnostics,
                    &locations,
                    DiagnosticSeverity::Warning,
                    rule_path.clone(),
                    Some(&client_path),
                    format!(
                        "Duplicate identical '{}' rule for service '{}' in client '{client_name}'",
                        rule.effect.as_str(),
                        rule.service
                    ),
                );
            }

            if rule.effect == RuleEffect::Allow
                && service_valid
                && client
                    .rules
                    .iter()
                    .any(|other| deny_shadows_allow(other, rule))
            {
                push_diagnostic(
                    &mut diagnostics,
                    &locations,
                    DiagnosticSeverity::Warning,
                    rule_path.clone(),
                    Some(&client_path),
                    format!(
                        "Allow rule for service '{}' is completely shadowed by an unconditional deny rule (deny always overrides allow)",
                        rule.service
                    ),
                );
            }
        }

        if client.enabled && client.allow_gateway_tools && !has_allow_rule {
            push_diagnostic(
                &mut diagnostics,
                &locations,
                DiagnosticSeverity::Warning,
                client_path.clone(),
                Some("$.clients"),
                format!(
                    "Enabled client '{client_name}' has allowGatewayTools=true but zero 'allow' rules; all gateway tools will be denied by default"
                ),
            );
        }
    }

    // --- Declarative MCP polyfills semantic checks ---
    validate_polyfills_config(&doc.polyfills, &known_set, &locations, &mut diagnostics);

    let client_count = doc.clients.len();
    let rule_count = doc.clients.values().map(|c| c.rules.len()).sum();
    let valid = !diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error);

    PolicyValidationReport {
        valid,
        document: valid.then_some(doc),
        diagnostics,
        client_count,
        rule_count,
    }
}

fn validate_polyfills_config(
    polyfills: &GatewayPolyfillConfig,
    known_set: &HashSet<&str>,
    locations: &HashMap<String, (usize, usize)>,
    diagnostics: &mut Vec<PolicyDiagnostic>,
) {
    let async_tasks = &polyfills.async_tasks;
    if !(MIN_TASK_TTL_MS..=MAX_TASK_TTL_MS).contains(&async_tasks.default_ttl_ms) {
        push_diagnostic(
            diagnostics,
            locations,
            DiagnosticSeverity::Error,
            "$.polyfills.asyncTasks.defaultTtlMs".to_string(),
            Some("$.polyfills.asyncTasks"),
            format!(
                "Invalid polyfills.asyncTasks.defaultTtlMs {}: must be between {MIN_TASK_TTL_MS} and {MAX_TASK_TTL_MS} ms",
                async_tasks.default_ttl_ms
            ),
        );
    }
    if !(MIN_POLYFILL_POLL_INTERVAL_MS..=MAX_POLYFILL_POLL_INTERVAL_MS)
        .contains(&async_tasks.poll_interval_ms)
    {
        push_diagnostic(
            diagnostics,
            locations,
            DiagnosticSeverity::Error,
            "$.polyfills.asyncTasks.pollIntervalMs".to_string(),
            Some("$.polyfills.asyncTasks"),
            format!(
                "Invalid polyfills.asyncTasks.pollIntervalMs {}: must be between {MIN_POLYFILL_POLL_INTERVAL_MS} and {MAX_POLYFILL_POLL_INTERVAL_MS} ms",
                async_tasks.poll_interval_ms
            ),
        );
    }
    if !(MIN_POLYFILL_MAX_CONCURRENT..=MAX_POLYFILL_MAX_CONCURRENT)
        .contains(&async_tasks.max_concurrent)
    {
        push_diagnostic(
            diagnostics,
            locations,
            DiagnosticSeverity::Error,
            "$.polyfills.asyncTasks.maxConcurrent".to_string(),
            Some("$.polyfills.asyncTasks"),
            format!(
                "Invalid polyfills.asyncTasks.maxConcurrent {}: must be between {MIN_POLYFILL_MAX_CONCURRENT} and {MAX_POLYFILL_MAX_CONCURRENT}",
                async_tasks.max_concurrent
            ),
        );
    }
    if !(MIN_POLYFILL_MAX_STORED..=MAX_POLYFILL_MAX_STORED).contains(&async_tasks.max_stored) {
        push_diagnostic(
            diagnostics,
            locations,
            DiagnosticSeverity::Error,
            "$.polyfills.asyncTasks.maxStored".to_string(),
            Some("$.polyfills.asyncTasks"),
            format!(
                "Invalid polyfills.asyncTasks.maxStored {}: must be between {MIN_POLYFILL_MAX_STORED} and {MAX_POLYFILL_MAX_STORED}",
                async_tasks.max_stored
            ),
        );
    } else if (MIN_POLYFILL_MAX_CONCURRENT..=MAX_POLYFILL_MAX_CONCURRENT)
        .contains(&async_tasks.max_concurrent)
        && async_tasks.max_stored < async_tasks.max_concurrent
    {
        push_diagnostic(
            diagnostics,
            locations,
            DiagnosticSeverity::Warning,
            "$.polyfills.asyncTasks.maxStored".to_string(),
            Some("$.polyfills.asyncTasks"),
            format!(
                "polyfills.asyncTasks.maxStored ({}) is smaller than maxConcurrent ({}) and will be clamped up at runtime",
                async_tasks.max_stored, async_tasks.max_concurrent
            ),
        );
    }

    let structured = &polyfills.structured_output;
    if structured.max_lift_bytes == 0 || structured.max_lift_bytes > MAX_POLYFILL_LIFT_BYTES {
        push_diagnostic(
            diagnostics,
            locations,
            DiagnosticSeverity::Error,
            "$.polyfills.structuredOutput.maxLiftBytes".to_string(),
            Some("$.polyfills.structuredOutput"),
            format!(
                "Invalid polyfills.structuredOutput.maxLiftBytes {}: must be between 1 and {MAX_POLYFILL_LIFT_BYTES} bytes",
                structured.max_lift_bytes
            ),
        );
    }
    if let Some(ref wrap_key) = structured.wrap_array_key
        && wrap_key.trim().is_empty()
    {
        push_diagnostic(
            diagnostics,
            locations,
            DiagnosticSeverity::Warning,
            "$.polyfills.structuredOutput.wrapArrayKey".to_string(),
            Some("$.polyfills.structuredOutput"),
            "polyfills.structuredOutput.wrapArrayKey is empty/whitespace and will be ignored"
                .to_string(),
        );
    }

    let icons = &polyfills.icons;
    if !(MIN_POLYFILL_ICON_BYTES..=MAX_POLYFILL_ICON_BYTES).contains(&icons.max_icon_bytes) {
        push_diagnostic(
            diagnostics,
            locations,
            DiagnosticSeverity::Error,
            "$.polyfills.icons.maxIconBytes".to_string(),
            Some("$.polyfills.icons"),
            format!(
                "Invalid polyfills.icons.maxIconBytes {}: must be between {MIN_POLYFILL_ICON_BYTES} and {MAX_POLYFILL_ICON_BYTES} bytes",
                icons.max_icon_bytes
            ),
        );
    }

    for (override_idx, ov) in polyfills.tool_overrides.iter().enumerate() {
        let ov_path = format!("$.polyfills.toolOverrides[{override_idx}]");

        let service_valid = is_valid_service_glob(&ov.service);
        if !service_valid {
            push_diagnostic(
                diagnostics,
                locations,
                DiagnosticSeverity::Error,
                format!("{ov_path}.service"),
                Some(&ov_path),
                format!(
                    "Invalid polyfill toolOverride service pattern '{}': must be 1..={MAX_GLOB_PATTERN_BYTES} ASCII chars in [a-zA-Z0-9_.-*?] with no whitespace or control characters",
                    ov.service
                ),
            );
        } else if !known_set.is_empty()
            && !has_glob_chars(&ov.service)
            && !known_set.contains(ov.service.as_str())
        {
            push_diagnostic(
                diagnostics,
                locations,
                DiagnosticSeverity::Warning,
                format!("{ov_path}.service"),
                Some(&ov_path),
                format!(
                    "Polyfill toolOverride service '{}' was not found in registered MCP service IDs",
                    ov.service
                ),
            );
        }

        if !is_valid_tool_glob(&ov.tool) {
            push_diagnostic(
                diagnostics,
                locations,
                DiagnosticSeverity::Error,
                format!("{ov_path}.tool"),
                Some(&ov_path),
                format!(
                    "Invalid polyfill toolOverride tool glob '{}': must be 1..={MAX_GLOB_PATTERN_BYTES} ASCII chars in [a-zA-Z0-9_.:/*?-] with no whitespace or control characters",
                    ov.tool
                ),
            );
        }

        if let Some(ref raw_icon_path) = ov.icon_path
            && let Err(err) = validate_local_icon_path(raw_icon_path)
        {
            push_diagnostic(
                diagnostics,
                locations,
                DiagnosticSeverity::Error,
                format!("{ov_path}.iconPath"),
                Some(&ov_path),
                format!("Invalid polyfill toolOverride iconPath: {err}"),
            );
        }

        if let Some(ms) = ov.timeout_ms
            && !(MIN_POLYFILL_TOOL_TIMEOUT_MS..=MAX_POLYFILL_TOOL_TIMEOUT_MS).contains(&ms)
        {
            push_diagnostic(
                diagnostics,
                locations,
                DiagnosticSeverity::Error,
                format!("{ov_path}.timeoutMs"),
                Some(&ov_path),
                format!(
                    "Invalid polyfill toolOverride timeoutMs {ms}: must be between {MIN_POLYFILL_TOOL_TIMEOUT_MS} and {MAX_POLYFILL_TOOL_TIMEOUT_MS} ms"
                ),
            );
        }

        if let Some(ref schema) = ov.output_schema
            && !schema.is_object()
        {
            push_diagnostic(
                diagnostics,
                locations,
                DiagnosticSeverity::Error,
                format!("{ov_path}.outputSchema"),
                Some(&ov_path),
                "Invalid polyfill toolOverride outputSchema: must be a JSON object".to_string(),
            );
        }
    }
}

/// Format a `GatewayPolicyDocument` as canonical pretty-printed JSON with a trailing newline.
#[allow(dead_code)]
pub fn format_policy_pretty(doc: &GatewayPolicyDocument) -> Result<String, String> {
    let mut rendered = serde_json::to_string_pretty(doc)
        .map_err(|e| format!("Failed to serialize gateway policy document: {e}"))?;
    rendered.push('\n');
    Ok(rendered)
}

// ============================================================================
// 5. Bidirectional Sync & Atomic 0600 Persistence
// ============================================================================

#[allow(dead_code)]
impl GatewayPolicyDocument {
    /// Project an existing `AgentApiConfig` into a canonical declarative `GatewayPolicyDocument`.
    ///
    /// Mapping for `AgentProfile.allowed_mcp_jobs`:
    /// - `[]` (empty) -> `[allow service="*" tools=["*"]]`
    /// - `["__none__"]` -> `[]` (zero allow rules; fail-closed default deny)
    /// - concrete service IDs -> one `allow service="<id>" tools=["*"]` rule per unique ID
    pub fn from_agent_api_config(cfg: &AgentApiConfig) -> Self {
        let mut clients = BTreeMap::new();

        for profile in &cfg.agent_profiles {
            let slug = profile.name.trim().to_ascii_lowercase();
            if slug.is_empty() {
                continue;
            }

            let rules = if profile.allowed_mcp_jobs.is_empty() {
                vec![AclRule {
                    effect: RuleEffect::Allow,
                    service: "*".to_string(),
                    tools: vec!["*".to_string()],
                    note: None,
                }]
            } else {
                let mut concrete_ids = BTreeSet::new();
                for raw_id in &profile.allowed_mcp_jobs {
                    let trimmed = raw_id.trim();
                    if trimmed.is_empty() || trimmed == NONE_ALLOWED_SENTINEL {
                        continue;
                    }
                    concrete_ids.insert(trimmed.to_string());
                }
                concrete_ids
                    .into_iter()
                    .map(|service| AclRule {
                        effect: RuleEffect::Allow,
                        service,
                        tools: vec!["*".to_string()],
                        note: None,
                    })
                    .collect()
            };

            let icon_path = profile
                .icon_path
                .as_ref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            clients.insert(
                slug,
                ClientPolicy {
                    enabled: profile.enabled,
                    icon: profile.icon.clone(),
                    icon_path,
                    allow_native_tools: profile.allow_native_tools,
                    allow_gateway_tools: profile.allow_gateway_tools,
                    rules,
                },
            );
        }

        Self {
            schema_ref: default_schema_ref(),
            schema_version: default_schema_version(),
            gateway_enabled: cfg.gateway_enabled,
            auth_mode: AuthMode::UnixSocket,
            defaults: PolicyDefaults::default(),
            clients,
            polyfills: GatewayPolyfillConfig::default(),
        }
    }

    /// Synchronize this declarative policy back onto `AgentApiConfig` (`gateway_enabled` and
    /// `agent_profiles`), preserving `"default"` first and computing `allowed_mcp_jobs` accurately:
    /// - wildcard allow (`*` or glob) -> `[]`
    /// - specific allow services -> sorted deduplicated `Vec<String>`
    /// - zero effective allow services -> `vec!["__none__".to_string()]`
    pub fn apply_to_agent_api_config(&self, cfg: &mut AgentApiConfig) {
        cfg.gateway_enabled = self.gateway_enabled;

        let mut ordered_names: Vec<&String> = Vec::with_capacity(self.clients.len());
        if let Some((default_key, _)) = self.clients.get_key_value("default") {
            ordered_names.push(default_key);
        }
        for key in self.clients.keys() {
            if key != "default" {
                ordered_names.push(key);
            }
        }

        let mut profiles = Vec::with_capacity(ordered_names.len());
        for name in ordered_names {
            let client = &self.clients[name];
            let allowed_mcp_jobs = derive_allowed_mcp_jobs(&client.rules);
            let icon = if client.icon.trim().is_empty() {
                AgentProfile::default_emoji_for(name).to_string()
            } else {
                client.icon.clone()
            };
            let icon_path = client
                .icon_path
                .as_ref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            profiles.push(AgentProfile {
                name: name.clone(),
                icon,
                icon_path,
                enabled: client.enabled,
                allow_native_tools: client.allow_native_tools,
                allow_gateway_tools: client.allow_gateway_tools,
                allowed_mcp_jobs,
            });
        }

        cfg.agent_profiles = profiles;
    }
}

fn derive_allowed_mcp_jobs(rules: &[AclRule]) -> Vec<String> {
    let unconditional_denies: Vec<&AclRule> = rules
        .iter()
        .filter(|r| {
            r.effect == RuleEffect::Deny
                && !r.service.trim().is_empty()
                && r.tools.iter().any(|t| is_universal_glob(t))
        })
        .collect();

    if unconditional_denies
        .iter()
        .any(|d| is_universal_glob(&d.service))
    {
        return vec![NONE_ALLOWED_SENTINEL.to_string()];
    }

    let mut has_wildcard_allow = false;
    let mut concrete_services = BTreeSet::new();

    for rule in rules {
        if rule.effect != RuleEffect::Allow {
            continue;
        }
        if rule.service.trim().is_empty() || !rule.tools.iter().any(|t| !t.trim().is_empty()) {
            continue;
        }
        if unconditional_denies
            .iter()
            .any(|deny| deny_shadows_allow(deny, rule))
        {
            continue;
        }

        if has_glob_chars(&rule.service) {
            has_wildcard_allow = true;
        } else {
            concrete_services.insert(rule.service.clone());
        }
    }

    if has_wildcard_allow {
        Vec::new()
    } else if concrete_services.is_empty() {
        vec![NONE_ALLOWED_SENTINEL.to_string()]
    } else {
        concrete_services.into_iter().collect()
    }
}

/// Report from loading drop-in gateway ACL policy fragments in `policies.d/*.json`.
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct PoliciesDropInReport {
    pub documents: Vec<(PathBuf, GatewayPolicyDocument)>,
    pub errors: Vec<String>,
}

/// Load and validate all regular `*.json` drop-in gateway policy fragments in `dir`
/// sorted lexicographically by file name. Rejects symlinks and invalid documents.
#[allow(dead_code)]
pub fn load_policies_dropin_dir(dir: &Path) -> PoliciesDropInReport {
    let mut report = PoliciesDropInReport::default();
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return report;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        report.errors.push(format!(
            "{}: refusing symlinked or non-directory policies.d",
            dir.display()
        ));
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
        match read_regular_file_no_symlink(&path) {
            Ok(Some(raw)) => {
                let parsed = parse_and_validate_policy_text(&raw, &[]);
                if parsed.valid {
                    if let Some(doc) = parsed.document {
                        report.documents.push((path, doc));
                    }
                } else {
                    let errs: Vec<String> = parsed
                        .diagnostics
                        .iter()
                        .filter(|d| d.severity == DiagnosticSeverity::Error)
                        .map(|d| format!("{} ({})", d.message, d.path))
                        .collect();
                    report
                        .errors
                        .push(format!("{}: {}", path.display(), errs.join("; ")));
                }
            }
            Ok(None) => {}
            Err(e) => {
                report.errors.push(format!("{}: {e}", path.display()));
            }
        }
    }

    report
}

/// Merge drop-in policy overlays onto `base` while strictly preserving fail-closed IAM
/// invariants (defaults stay `deny`, explicit `deny` rules accumulate and always override
/// `allow` rules, and `enabled: false` disables a client even if another file enables it).
#[allow(dead_code)]
pub fn merge_gateway_policies(
    mut base: GatewayPolicyDocument,
    overlays: &[GatewayPolicyDocument],
) -> GatewayPolicyDocument {
    for overlay in overlays {
        if overlay.gateway_enabled {
            base.gateway_enabled = true;
        }
        for (slug, overlay_client) in &overlay.clients {
            if let Some(existing) = base.clients.get_mut(slug) {
                existing.enabled = existing.enabled && overlay_client.enabled;
                existing.allow_native_tools =
                    existing.allow_native_tools && overlay_client.allow_native_tools;
                existing.allow_gateway_tools =
                    existing.allow_gateway_tools && overlay_client.allow_gateway_tools;
                if existing.icon.trim().is_empty() && !overlay_client.icon.trim().is_empty() {
                    existing.icon = overlay_client.icon.clone();
                }
                if existing.icon_path.is_none() {
                    existing.icon_path = overlay_client.icon_path.clone();
                }
                for rule in &overlay_client.rules {
                    if !existing.rules.contains(rule) {
                        existing.rules.push(rule.clone());
                    }
                }
            } else {
                base.clients.insert(slug.clone(), overlay_client.clone());
            }
        }
    }
    base
}

/// Load the effective `GatewayPolicyDocument` from `policy_path` if it exists and passes strict
/// parsing + semantic validation; otherwise safely derive it from `cfg`.
#[allow(dead_code)]
pub fn load_effective_policy_from(
    policy_path: &Path,
    cfg: &AgentApiConfig,
) -> GatewayPolicyDocument {
    if let Ok(Some(raw)) = read_regular_file_no_symlink(policy_path) {
        let report = parse_and_validate_policy_text(&raw, &[]);
        if let Some(doc) = report.document {
            return doc;
        }
    }
    GatewayPolicyDocument::from_agent_api_config(cfg)
}

/// Load the effective `GatewayPolicyDocument` from `~/.config/tachyon-hub/gateway-policy.json`
/// merged with any valid drop-in fragments in `~/.config/tachyon-hub/policies.d/*.json`
/// (falling back to `cfg` when missing or invalid).
#[allow(dead_code)]
pub fn load_effective_policy(cfg: &AgentApiConfig) -> GatewayPolicyDocument {
    let base = load_effective_policy_from(&gateway_policy_path(), cfg);
    let dropins = load_policies_dropin_dir(&policies_dropin_dir());
    if dropins.documents.is_empty() {
        base
    } else {
        let overlays: Vec<GatewayPolicyDocument> =
            dropins.documents.into_iter().map(|(_, doc)| doc).collect();
        merge_gateway_policies(base, &overlays)
    }
}

/// Validate, write `gateway-policy.schema.json` alongside `policy_path`, and atomically persist
/// `doc` to `policy_path` with strict `0600` permissions.
#[allow(dead_code)]
pub fn save_gateway_policy_to(
    policy_path: &Path,
    doc: &GatewayPolicyDocument,
) -> Result<PathBuf, String> {
    let rendered = format_policy_pretty(doc)?;
    let report = parse_and_validate_policy_text(&rendered, &[]);
    if !report.valid {
        let reasons: Vec<String> = report
            .diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .map(|d| format!("{}: {}", d.path, d.message))
            .collect();
        return Err(format!(
            "Refusing to save invalid gateway policy: {}",
            reasons.join("; ")
        ));
    }

    let parent = policy_path.parent().ok_or_else(|| {
        format!(
            "Invalid gateway policy path (no parent directory): {}",
            policy_path.display()
        )
    })?;
    if parent.as_os_str().is_empty() {
        return Err(format!(
            "Invalid gateway policy path (empty parent directory): {}",
            policy_path.display()
        ));
    }

    ensure_schema_file_written_in(parent)?;
    atomic_write_file_0600(policy_path, rendered.as_bytes())?;
    Ok(policy_path.to_path_buf())
}

/// Validate and atomically persist `doc` to `~/.config/tachyon-hub/gateway-policy.json` (`0600`)
/// along with `~/.config/tachyon-hub/gateway-policy.schema.json`.
#[allow(dead_code)]
pub fn save_gateway_policy(doc: &GatewayPolicyDocument) -> Result<PathBuf, String> {
    save_gateway_policy_to(&gateway_policy_path(), doc)
}

// ============================================================================
// Safe Filesystem Primitives (Zero Unsafe, No Symlinks, Atomic 0600 Writes)
// ============================================================================

fn ensure_real_directory(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refusing to access symlinked policy directory: {}",
                    dir.display()
                ));
            }
            if !meta.file_type().is_dir() {
                return Err(format!(
                    "Policy directory path is not a directory: {}",
                    dir.display()
                ));
            }
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|err| {
                format!(
                    "Failed to create policy directory {}: {err}",
                    dir.display()
                )
            })?;
            let meta = fs::symlink_metadata(dir).map_err(|err| {
                format!(
                    "Failed to verify created policy directory {}: {err}",
                    dir.display()
                )
            })?;
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(format!(
                    "Refusing to access non-directory or symlinked policy directory: {}",
                    dir.display()
                ));
            }
            Ok(())
        }
        Err(e) => Err(format!(
            "Failed to inspect policy directory {}: {e}",
            dir.display()
        )),
    }
}

fn read_regular_file_no_symlink(path: &Path) -> Result<Option<String>, String> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "Failed to inspect file {}: {e}",
                path.display()
            ));
        }
    };

    if lmeta.file_type().is_symlink() {
        return Err(format!(
            "Refusing to read symlinked policy file: {}",
            path.display()
        ));
    }
    if !lmeta.file_type().is_file() {
        return Err(format!(
            "Policy path is not a regular file: {}",
            path.display()
        ));
    }
    if lmeta.len() > MAX_POLICY_FILE_BYTES {
        return Err(format!(
            "Policy file {} exceeds maximum supported size ({MAX_POLICY_FILE_BYTES} bytes)",
            path.display()
        ));
    }

    let file = File::open(path)
        .map_err(|e| format!("Failed to open policy file {}: {e}", path.display()))?;
    let fmeta = file
        .metadata()
        .map_err(|e| format!("Failed to stat opened policy file {}: {e}", path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != fmeta.dev() || lmeta.ino() != fmeta.ino() {
            return Err(format!(
                "Policy file {} changed unexpectedly while opening; aborting safely",
                path.display()
            ));
        }
    }

    let mut content = String::new();
    let mut limited = file.take(MAX_POLICY_FILE_BYTES + 1);
    limited
        .read_to_string(&mut content)
        .map_err(|e| format!("Failed to read UTF-8 policy file {}: {e}", path.display()))?;
    if (content.len() as u64) > MAX_POLICY_FILE_BYTES {
        return Err(format!(
            "Policy file {} exceeds maximum supported size ({MAX_POLICY_FILE_BYTES} bytes)",
            path.display()
        ));
    }

    Ok(Some(content))
}

fn create_unique_sibling_temp(
    parent: &Path,
    file_name: &str,
    pid: u32,
) -> Result<(PathBuf, File), String> {
    for _ in 0..32 {
        let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{file_name}.tachyonhub.tmp.{pid}.{seq}");
        let tmp_path = parent.join(tmp_name);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        match opts.open(&tmp_path) {
            Ok(file) => return Ok((tmp_path, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "Failed to create sibling temp file {}: {e}",
                    tmp_path.display()
                ));
            }
        }
    }

    Err(format!(
        "Failed to allocate a unique temporary file in {}",
        parent.display()
    ))
}

fn atomic_write_file_0600(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("Invalid target path (no parent): {}", path.display()))?;
    ensure_real_directory(parent)?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("gateway-policy.json");

    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Refusing to overwrite symlinked file: {}",
                path.display()
            ));
        }
        if !meta.file_type().is_file() {
            return Err(format!(
                "Refusing to overwrite non-regular file: {}",
                path.display()
            ));
        }
    }

    let (tmp_path, mut tmp_file) = create_unique_sibling_temp(parent, file_name, std::process::id())?;

    let write_res = (|| -> Result<(), String> {
        tmp_file
            .write_all(bytes)
            .map_err(|e| format!("Failed to write temporary file {}: {e}", tmp_path.display()))?;
        tmp_file
            .flush()
            .map_err(|e| format!("Failed to flush temporary file {}: {e}", tmp_path.display()))?;
        tmp_file
            .sync_all()
            .map_err(|e| format!("Failed to sync temporary file {}: {e}", tmp_path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp_file
                .set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| {
                    format!(
                        "Failed to set 0600 permissions on temporary file {}: {e}",
                        tmp_path.display()
                    )
                })?;
        }

        Ok(())
    })();

    drop(tmp_file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.file_type().is_file())
    {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Refusing to replace symlink or non-regular file at {}",
            path.display()
        ));
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed to atomically replace {}: {e}",
            path.display()
        ));
    }

    Ok(())
}

// ============================================================================
// Comprehensive Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "feather_hub_{prefix}_{}_{}_{}",
            std::process::id(),
            nanos,
            seq
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn json_schema_draft_2020_12_structure_and_strictness() {
        let schema = gateway_policy_json_schema();
        assert_eq!(
            schema["$schema"],
            json!("https://json-schema.org/draft/2020-12/schema")
        );
        assert_eq!(
            schema["$id"],
            json!("https://tachyonhub.local/schemas/gateway-policy-v1.json")
        );
        assert_eq!(schema["type"], json!("object"));
        assert_eq!(schema["additionalProperties"], json!(false));

        // Strict additionalProperties: false on defaults, clients, ClientPolicy, AclRule
        assert_eq!(
            schema["properties"]["defaults"]["additionalProperties"],
            json!(false)
        );
        assert_eq!(
            schema["properties"]["clients"]["additionalProperties"],
            json!(false)
        );
        assert_eq!(
            schema["$defs"]["ClientPolicy"]["additionalProperties"],
            json!(false)
        );
        assert_eq!(
            schema["$defs"]["AclRule"]["additionalProperties"],
            json!(false)
        );

        // Enums & patternProperties
        assert_eq!(
            schema["properties"]["authMode"]["enum"],
            json!(["unix_socket", "dpop", "bearer_legacy"])
        );
        assert_eq!(
            schema["$defs"]["AclRule"]["properties"]["effect"]["enum"],
            json!(["allow", "deny"])
        );
        assert_eq!(
            schema["properties"]["defaults"]["properties"]["effect"]["const"],
            json!("deny")
        );
        assert_eq!(
            schema["properties"]["clients"]["patternProperties"][CLIENT_SLUG_PATTERN]["$ref"],
            json!("#/$defs/ClientPolicy")
        );
        assert_eq!(
            schema["properties"]["schemaVersion"]["enum"],
            json!([
                GATEWAY_POLICY_SCHEMA_VERSION,
                LEGACY_GATEWAY_POLICY_SCHEMA_VERSION
            ])
        );
        assert_eq!(
            schema["properties"]["schemaVersion"]["default"],
            json!(GATEWAY_POLICY_SCHEMA_VERSION)
        );

        // Paths helper sanity
        assert!(gateway_policy_path().ends_with(".config/tachyon-hub/gateway-policy.json"));
        assert!(
            gateway_policy_schema_path()
                .ends_with(".config/tachyon-hub/gateway-policy.schema.json")
        );
    }

    #[test]
    fn auth_mode_and_rule_effect_metadata() {
        assert_eq!(AuthMode::default(), AuthMode::UnixSocket);
        assert_eq!(AuthMode::UnixSocket.as_str(), "unix_socket");
        assert!(!AuthMode::UnixSocket.is_deprecated());
        assert!(AuthMode::UnixSocket.label().contains("Unix Socket"));

        assert_eq!(AuthMode::Dpop.as_str(), "dpop");
        assert!(!AuthMode::Dpop.is_deprecated());
        assert!(AuthMode::Dpop.label().contains("DPoP"));

        assert_eq!(AuthMode::BearerLegacy.as_str(), "bearer_legacy");
        assert!(AuthMode::BearerLegacy.is_deprecated());
        assert!(AuthMode::BearerLegacy.label().contains("Deprecated"));

        assert_eq!(RuleEffect::default(), RuleEffect::Deny);
        assert_eq!(RuleEffect::Allow.as_str(), "allow");
        assert_eq!(RuleEffect::Deny.as_str(), "deny");
    }

    #[test]
    fn unknown_fields_rejected_with_exact_line_and_column() {
        // Root unknown field on line 3
        let root_bad = "{\n  \"schemaVersion\": \"featherhub.gateway.policy/v1\",\n  \"bogusRoot\": true\n}";
        let report = parse_and_validate_policy_text(root_bad, &[]);
        assert!(!report.valid);
        assert!(report.document.is_none());
        assert_eq!(report.diagnostics.len(), 1);
        assert_eq!(report.diagnostics[0].severity, DiagnosticSeverity::Error);
        assert_eq!(report.diagnostics[0].line, Some(3));
        assert!(report.diagnostics[0].column.is_some());
        assert!(report.diagnostics[0].message.contains("unknown field"));

        // Nested unknown field in defaults
        let defaults_bad = "{\n  \"defaults\": {\n    \"effect\": \"deny\",\n    \"extra\": 1\n  }\n}";
        let rep2 = parse_and_validate_policy_text(defaults_bad, &[]);
        assert!(!rep2.valid);
        assert_eq!(rep2.diagnostics[0].line, Some(4));

        // Nested unknown field in ClientPolicy
        let client_bad = "{\n  \"clients\": {\n    \"codex\": {\n      \"enabled\": true,\n      \"rogue\": 42\n    }\n  }\n}";
        let rep3 = parse_and_validate_policy_text(client_bad, &[]);
        assert!(!rep3.valid);
        assert_eq!(rep3.diagnostics[0].line, Some(5));

        // Nested unknown field in AclRule
        let rule_bad = "{\n  \"clients\": {\n    \"codex\": {\n      \"rules\": [\n        {\n          \"effect\": \"allow\",\n          \"service\": \"*\",\n          \"tools\": [\"*\"],\n          \"priority\": 99\n        }\n      ]\n    }\n  }\n}";
        let rep4 = parse_and_validate_policy_text(rule_bad, &[]);
        assert!(!rep4.valid);
        assert_eq!(rep4.diagnostics[0].line, Some(9));

        // Syntax error reports exact line/column
        let syntax_bad = "{\n  \"gatewayEnabled\": true,\n  \"clients\": {\n}";
        let rep5 = parse_and_validate_policy_text(syntax_bad, &[]);
        assert!(!rep5.valid);
        assert!(rep5.diagnostics[0].line.is_some());
        assert!(rep5.diagnostics[0].column.is_some());
    }

    #[test]
    fn glob_match_handles_wildcards_unicode_and_pathological_inputs() {
        assert!(glob_match("*", ""));
        assert!(glob_match("*", "anything_at_all"));
        assert!(glob_match("***", "abc"));
        assert!(glob_match("drop_*", "drop_table"));
        assert!(glob_match("drop_*", "drop_"));
        assert!(!glob_match("drop_*", "get_table"));
        assert!(glob_match("get_*", "get_user_by_id"));
        assert!(glob_match("git-?", "git-a"));
        assert!(!glob_match("git-?", "git-ab"));
        assert!(!glob_match("git-?", "git-"));
        assert!(glob_match("?_*_?", "a_middle_z"));
        assert!(glob_match("a*b*c", "axxxbyyyc"));
        assert!(!glob_match("a*b*c", "axxxbyyy"));
        assert!(glob_match("", ""));
        assert!(!glob_match("", "x"));
        assert!(glob_match("?", "🦀"));

        // Pathological backtracking input must finish instantaneously in O(N*M)
        let evil_pat = "*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*b";
        let evil_txt = "a".repeat(2000);
        assert!(!glob_match(evil_pat, &evil_txt));
    }

    #[test]
    fn iam_cedar_deny_overrides_allow_and_fail_closed_invariants() {
        let mut clients = BTreeMap::new();
        clients.insert(
            "codex".to_string(),
            ClientPolicy {
                enabled: true,
                icon: "🧠".to_string(),
                icon_path: None,
                allow_native_tools: true,
                allow_gateway_tools: true,
                rules: vec![
                    // Deny placed BEFORE allow AND after allow — deny must ALWAYS win!
                    AclRule {
                        effect: RuleEffect::Deny,
                        service: "postgres-*".to_string(),
                        tools: vec!["drop_*".to_string(), "truncate_?".to_string()],
                        note: Some("Block destructive SQL tools".to_string()),
                    },
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "postgres-*".to_string(),
                        tools: vec!["*".to_string()],
                        note: Some("Allow all other postgres tools".to_string()),
                    },
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "github-mcp".to_string(),
                        tools: vec!["get_*".to_string(), "list_*".to_string()],
                        note: None,
                    },
                    AclRule {
                        effect: RuleEffect::Deny,
                        service: "secrets-mcp".to_string(),
                        tools: vec!["*".to_string()],
                        note: Some("Never allow secrets service".to_string()),
                    },
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "secrets-mcp".to_string(),
                        tools: vec!["get_public".to_string()],
                        note: None,
                    },
                ],
            },
        );
        clients.insert(
            "default".to_string(),
            ClientPolicy {
                enabled: true,
                icon: "🪶".to_string(),
                icon_path: None,
                allow_native_tools: true,
                allow_gateway_tools: false,
                rules: vec![AclRule {
                    effect: RuleEffect::Allow,
                    service: "*".to_string(),
                    tools: vec!["*".to_string()],
                    note: None,
                }],
            },
        );
        clients.insert(
            "paused".to_string(),
            ClientPolicy {
                enabled: false,
                icon: "🤖".to_string(),
                icon_path: None,
                allow_native_tools: true,
                allow_gateway_tools: true,
                rules: vec![AclRule {
                    effect: RuleEffect::Allow,
                    service: "*".to_string(),
                    tools: vec!["*".to_string()],
                    note: None,
                }],
            },
        );

        let mut doc = GatewayPolicyDocument {
            gateway_enabled: true,
            clients,
            ..Default::default()
        };

        // Explicit deny overrides allow regardless of order
        assert!(!evaluate_tool_access(&doc, Some("codex"), "postgres-prod", "lazy", "drop_table").is_allowed());
        assert_eq!(
            evaluate_tool_access(&doc, Some("  CODEX "), "postgres-prod", "direct", "truncate_1"),
            AclDecision::Deny("Explicitly denied by client ACL rule")
        );
        assert!(evaluate_tool_access(&doc, Some("codex"), "postgres-prod", "lazy", "select_rows").is_allowed());
        assert!(evaluate_tool_access(&doc, Some("codex"), "github-mcp", "direct", "get_issue").is_allowed());
        assert!(evaluate_tool_access(&doc, Some("codex"), "github-mcp", "lazy", "list_prs").is_allowed());

        // Default deny when no allow matches
        assert_eq!(
            evaluate_tool_access(&doc, Some("codex"), "github-mcp", "lazy", "delete_repo"),
            AclDecision::Deny("Denied by default (no matching allow rule)")
        );
        assert!(!evaluate_tool_access(&doc, Some("codex"), "unknown-svc", "lazy", "get_any").is_allowed());

        // Unconditional deny overrides allow placed AFTER it
        assert!(!evaluate_tool_access(&doc, Some("codex"), "secrets-mcp", "lazy", "get_public").is_allowed());

        // Service visibility check
        assert!(evaluate_service_visible(&doc, Some("codex"), "postgres-prod", "lazy"));
        assert!(evaluate_service_visible(&doc, Some("codex"), "github-mcp", "direct"));
        assert!(!evaluate_service_visible(&doc, Some("codex"), "secrets-mcp", "lazy"));
        assert!(!evaluate_service_visible(&doc, Some("codex"), "unlisted-mcp", "lazy"));
        assert!(!evaluate_service_visible(&doc, Some("codex"), "github-mcp", "off"));

        // Client & expose & gateway fail-closed checks
        assert!(!evaluate_tool_access(&doc, None, "github-mcp", "lazy", "get_issue").is_allowed()); // default has allowGatewayTools=false
        assert!(!evaluate_tool_access(&doc, Some("paused"), "github-mcp", "lazy", "get_issue").is_allowed());
        assert!(!evaluate_tool_access(&doc, Some("rogue"), "github-mcp", "lazy", "get_issue").is_allowed());
        assert!(!evaluate_tool_access(&doc, Some("codex"), "github-mcp", "off", "get_issue").is_allowed());
        assert!(!evaluate_tool_access(&doc, Some("codex"), "", "lazy", "get_issue").is_allowed());
        assert!(!evaluate_tool_access(&doc, Some("codex"), "github-mcp", "lazy", "").is_allowed());

        // Master gateway switch OFF fails closed for everything
        doc.gateway_enabled = false;
        assert!(!evaluate_tool_access(&doc, Some("codex"), "github-mcp", "lazy", "get_issue").is_allowed());
        assert!(!evaluate_service_visible(&doc, Some("codex"), "github-mcp", "lazy"));
    }

    #[test]
    fn semantic_warnings_keep_document_valid_with_line_numbers() {
        let raw = r#"{
  "$schema": "./gateway-policy.schema.json",
  "schemaVersion": "featherhub.gateway.policy/v1",
  "gatewayEnabled": true,
  "authMode": "bearer_legacy",
  "defaults": {
    "effect": "deny"
  },
  "clients": {
    "codex": {
      "enabled": true,
      "allowGatewayTools": true,
      "rules": [
        {
          "effect": "deny",
          "service": "prod-db",
          "tools": ["*"]
        },
        {
          "effect": "allow",
          "service": "prod-db",
          "tools": ["read_*"]
        },
        {
          "effect": "allow",
          "service": "ghost-mcp",
          "tools": ["get_*"]
        },
        {
          "effect": "allow",
          "service": "ghost-mcp",
          "tools": ["get_*"]
        }
      ]
    },
    "empty-client": {
      "enabled": true,
      "allowGatewayTools": true,
      "rules": []
    }
  }
}"#;

        let known = vec!["prod-db".to_string(), "github-mcp".to_string()];
        let report = parse_and_validate_policy_text(raw, &known);
        assert!(report.valid, "warnings alone must not mark policy invalid");
        assert!(report.document.is_some());
        assert_eq!(report.client_count, 2);
        assert_eq!(report.rule_count, 4);
        assert!(report
            .diagnostics
            .iter()
            .all(|d| d.severity == DiagnosticSeverity::Warning));

        // 1. Bearer deprecation warning on line 5
        let bearer_w = report
            .diagnostics
            .iter()
            .find(|d| d.path == "$.authMode")
            .expect("bearer_legacy warning");
        assert_eq!(bearer_w.line, Some(5));

        // 2. Shadowed allow warning on rules[1]
        let shadow_w = report
            .diagnostics
            .iter()
            .find(|d| d.path == "$.clients.codex.rules[1]" && d.message.contains("shadowed"))
            .expect("shadowed allow warning");
        assert_eq!(shadow_w.line, Some(19));

        // 3. Unknown concrete service warning on ghost-mcp
        let unknown_w = report
            .diagnostics
            .iter()
            .find(|d| d.path == "$.clients.codex.rules[2].service")
            .expect("unknown service warning");
        assert_eq!(unknown_w.line, Some(26));

        // 4. Duplicate identical rule warning on rules[3]
        let dup_w = report
            .diagnostics
            .iter()
            .find(|d| d.path == "$.clients.codex.rules[3]" && d.message.contains("Duplicate"))
            .expect("duplicate rule warning");
        assert_eq!(dup_w.line, Some(29));

        // 5. Enabled client with allowGatewayTools=true and zero allow rules
        let empty_w = report
            .diagnostics
            .iter()
            .find(|d| d.path == "$.clients.empty-client")
            .expect("zero allow rules warning");
        assert_eq!(empty_w.line, Some(36));
    }

    #[test]
    fn semantic_errors_reject_unsafe_defaults_remote_icons_bad_slugs_and_bad_rules() {
        let raw = r#"{
  "schemaVersion": "featherhub.gateway.policy/v999",
  "gatewayEnabled": true,
  "defaults": {
    "effect": "allow"
  },
  "clients": {
    "Bad Client!": {
      "enabled": true,
      "iconPath": "https://attacker.example/evil.png",
      "rules": [
        {
          "effect": "allow",
          "service": "bad service",
          "tools": []
        },
        {
          "effect": "deny",
          "service": "github-mcp",
          "tools": ["good_*", "bad tool\n"]
        }
      ]
    }
  }
}"#;

        let report = parse_and_validate_policy_text(raw, &[]);
        assert!(!report.valid);
        assert!(report.document.is_none());
        assert_eq!(report.client_count, 1);
        assert_eq!(report.rule_count, 2);

        let errors: Vec<&PolicyDiagnostic> = report
            .diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .collect();

        // schemaVersion error
        assert!(errors
            .iter()
            .any(|d| d.path == "$.schemaVersion" && d.line == Some(2)));
        // defaults.effect = allow error
        assert!(errors
            .iter()
            .any(|d| d.path == "$.defaults.effect" && d.line == Some(5)));
        // invalid client slug error
        assert!(errors
            .iter()
            .any(|d| d.path.contains("Bad Client!") && d.line == Some(8)));
        // remote iconPath error
        assert!(errors
            .iter()
            .any(|d| d.path.ends_with(".iconPath") && d.line == Some(10)));
        // invalid service pattern error
        assert!(errors
            .iter()
            .any(|d| d.path.ends_with(".rules[0].service") && d.line == Some(14)));
        // empty tools array error
        assert!(errors
            .iter()
            .any(|d| d.path.ends_with(".rules[0].tools") && d.line == Some(15)));
        // invalid tool glob error
        assert!(errors
            .iter()
            .any(|d| d.path.ends_with(".rules[1].tools[1]") && d.line == Some(20)));
    }

    #[test]
    fn bidirectional_agent_api_config_roundtrip() {
        let mut cfg = AgentApiConfig {
            gateway_enabled: true,
            agent_profiles: vec![
                AgentProfile {
                    name: "default".to_string(),
                    icon: "🪶".to_string(),
                    icon_path: None,
                    enabled: true,
                    allow_native_tools: true,
                    allow_gateway_tools: true,
                    allowed_mcp_jobs: Vec::new(), // wildcard allow
                },
                AgentProfile {
                    name: "codex".to_string(),
                    icon: "🧠".to_string(),
                    icon_path: Some("~/icons/codex.svg".to_string()),
                    enabled: true,
                    allow_native_tools: false,
                    allow_gateway_tools: true,
                    allowed_mcp_jobs: vec!["notes-mcp".to_string(), "github-mcp".to_string()],
                },
                AgentProfile {
                    name: "locked-bot".to_string(),
                    icon: "🔒".to_string(),
                    icon_path: None,
                    enabled: true,
                    allow_native_tools: true,
                    allow_gateway_tools: true,
                    allowed_mcp_jobs: vec!["__none__".to_string()], // zero allow rules
                },
            ],
            ..Default::default()
        };

        let doc = GatewayPolicyDocument::from_agent_api_config(&cfg);
        assert!(doc.gateway_enabled);
        assert_eq!(doc.schema_version, GATEWAY_POLICY_SCHEMA_VERSION);
        assert_eq!(doc.defaults.effect, RuleEffect::Deny);

        // Verify projected rules
        assert_eq!(
            doc.clients["default"].rules,
            vec![AclRule {
                effect: RuleEffect::Allow,
                service: "*".to_string(),
                tools: vec!["*".to_string()],
                note: None,
            }]
        );
        assert_eq!(doc.clients["codex"].rules.len(), 2);
        assert_eq!(doc.clients["codex"].rules[0].service, "github-mcp");
        assert_eq!(doc.clients["codex"].rules[1].service, "notes-mcp");
        assert!(doc.clients["locked-bot"].rules.is_empty());

        // Round-trip back into AgentApiConfig
        let mut applied = AgentApiConfig::default();
        doc.apply_to_agent_api_config(&mut applied);
        assert!(applied.gateway_enabled);

        // "default" stays pinned first; concrete services sorted
        let names: Vec<&str> = applied
            .agent_profiles
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["default", "codex", "locked-bot"]);
        assert!(applied.agent_profiles[0].allowed_mcp_jobs.is_empty());
        assert_eq!(
            applied.agent_profiles[1].allowed_mcp_jobs,
            vec!["github-mcp".to_string(), "notes-mcp".to_string()]
        );
        assert_eq!(
            applied.agent_profiles[1].icon_path,
            Some("~/icons/codex.svg".to_string())
        );
        assert!(!applied.agent_profiles[1].allow_native_tools);
        assert_eq!(
            applied.agent_profiles[2].allowed_mcp_jobs,
            vec!["__none__".to_string()]
        );

        // Sort original codex allowed_mcp_jobs and verify full struct equality
        cfg.agent_profiles[1].allowed_mcp_jobs.sort();
        assert_eq!(applied.agent_profiles, cfg.agent_profiles);
    }

    #[test]
    fn atomic_0600_persistence_schema_write_and_effective_load() {
        let dir = make_temp_dir("policy_persist");
        let policy_path = dir.join(GATEWAY_POLICY_FILENAME);
        let schema_path = dir.join(GATEWAY_POLICY_SCHEMA_FILENAME);

        // Missing policy file falls back cleanly to AgentApiConfig
        let cfg = AgentApiConfig {
            gateway_enabled: true,
            ..Default::default()
        };
        let fallback_doc = load_effective_policy_from(&policy_path, &cfg);
        assert!(fallback_doc.gateway_enabled);
        assert!(fallback_doc.clients.contains_key("default"));
        assert!(fallback_doc.clients.contains_key("codex"));

        // Save policy atomically with 0600 perms and accompanying schema file
        let mut custom_doc = fallback_doc.clone();
        custom_doc.auth_mode = AuthMode::Dpop;
        custom_doc.clients.get_mut("codex").unwrap().rules.push(AclRule {
            effect: RuleEffect::Deny,
            service: "postgres-mcp".to_string(),
            tools: vec!["drop_*".to_string()],
            note: Some("Read-only SQL guard".to_string()),
        });

        let saved = save_gateway_policy_to(&policy_path, &custom_doc).expect("save policy");
        assert_eq!(saved, policy_path);
        assert!(policy_path.is_file());
        assert!(schema_path.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&policy_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "gateway-policy.json must have 0600 permissions");
            let schema_mode = fs::metadata(&schema_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                schema_mode, 0o600,
                "gateway-policy.schema.json must have 0600 permissions"
            );
        }

        // Schema file is valid JSON Schema Draft 2020-12
        let schema_text = fs::read_to_string(&schema_path).unwrap();
        let schema_json: Value = serde_json::from_str(&schema_text).unwrap();
        assert_eq!(schema_json, gateway_policy_json_schema());

        // Reload policy from disk overrides fallback config
        let reloaded = load_effective_policy_from(&policy_path, &AgentApiConfig::default());
        assert_eq!(reloaded, custom_doc);

        // Saving an invalid policy (fail-open defaults) is refused without clobbering disk
        let mut unsafe_doc = custom_doc.clone();
        unsafe_doc.defaults.effect = RuleEffect::Allow;
        assert!(save_gateway_policy_to(&policy_path, &unsafe_doc).is_err());
        assert_eq!(
            load_effective_policy_from(&policy_path, &AgentApiConfig::default()),
            custom_doc
        );

        // Corrupted file on disk falls back safely to AgentApiConfig
        fs::write(&policy_path, "{ not valid json").unwrap();
        let recovered = load_effective_policy_from(&policy_path, &cfg);
        assert_eq!(recovered, fallback_doc);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pretty_format_roundtrips_cleanly() {
        let doc = GatewayPolicyDocument::from_agent_api_config(&AgentApiConfig::default());
        let text = format_policy_pretty(&doc).expect("pretty format");
        assert!(text.contains("\"$schema\": \"./gateway-policy.schema.json\""));
        assert!(text.contains("\"schemaVersion\": \"tachyonhub.gateway.policy/v1\""));
        assert!(text.ends_with('\n'));
        let report = parse_and_validate_policy_text(&text, &[]);
        assert!(report.valid);
        assert_eq!(report.document, Some(doc));
    }

    #[test]
    fn symlinked_policy_paths_are_rejected_on_save_and_ignored_on_load() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let dir = make_temp_dir("policy_symlink");
            let decoy = dir.join("decoy.json");
            let decoy_doc = GatewayPolicyDocument {
                gateway_enabled: true,
                auth_mode: AuthMode::Dpop,
                ..Default::default()
            };
            fs::write(&decoy, format_policy_pretty(&decoy_doc).unwrap()).unwrap();

            let link_path = dir.join(GATEWAY_POLICY_FILENAME);
            symlink(&decoy, &link_path).unwrap();

            // Load must ignore symlink and fall back to cfg (gateway_enabled = false)
            let cfg = AgentApiConfig::default();
            let loaded = load_effective_policy_from(&link_path, &cfg);
            assert!(!loaded.gateway_enabled);
            assert_eq!(loaded.auth_mode, AuthMode::UnixSocket);

            // Save must refuse to overwrite symlink and keep decoy intact
            let save_res = save_gateway_policy_to(&link_path, &loaded);
            assert!(save_res.is_err());
            let decoy_after = fs::read_to_string(&decoy).unwrap();
            assert!(decoy_after.contains("\"dpop\""));

            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn apply_to_agent_api_config_handles_shadowed_and_partial_denies() {
        let mut clients = BTreeMap::new();
        clients.insert(
            "shadowed".to_string(),
            ClientPolicy {
                rules: vec![
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "secrets-mcp".to_string(),
                        tools: vec!["*".to_string()],
                        note: None,
                    },
                    AclRule {
                        effect: RuleEffect::Deny,
                        service: "secrets-mcp".to_string(),
                        tools: vec!["*".to_string()],
                        note: None,
                    },
                ],
                ..Default::default()
            },
        );
        clients.insert(
            "partial".to_string(),
            ClientPolicy {
                rules: vec![
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "postgres-mcp".to_string(),
                        tools: vec!["*".to_string()],
                        note: None,
                    },
                    AclRule {
                        effect: RuleEffect::Deny,
                        service: "postgres-mcp".to_string(),
                        tools: vec!["drop_*".to_string()],
                        note: None,
                    },
                ],
                ..Default::default()
            },
        );
        clients.insert(
            "globbed".to_string(),
            ClientPolicy {
                rules: vec![
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "git-*".to_string(),
                        tools: vec!["read_*".to_string()],
                        note: None,
                    },
                    AclRule {
                        effect: RuleEffect::Deny,
                        service: "git-prod".to_string(),
                        tools: vec!["*".to_string()],
                        note: None,
                    },
                ],
                ..Default::default()
            },
        );

        let doc = GatewayPolicyDocument {
            gateway_enabled: true,
            clients,
            ..Default::default()
        };

        // Globbed evaluator checks
        assert!(evaluate_service_visible(&doc, Some("globbed"), "git-dev", "lazy"));
        assert!(!evaluate_service_visible(&doc, Some("globbed"), "git-prod", "lazy"));
        assert!(evaluate_tool_access(&doc, Some("globbed"), "git-dev", "lazy", "read_file").is_allowed());
        assert!(!evaluate_tool_access(&doc, Some("globbed"), "git-prod", "lazy", "read_file").is_allowed());

        // Projection back to AgentApiConfig
        let mut cfg = AgentApiConfig::default();
        doc.apply_to_agent_api_config(&mut cfg);
        assert!(cfg.resolve_profile(Some("globbed")).unwrap().allowed_mcp_jobs.is_empty());
        assert_eq!(
            cfg.resolve_profile(Some("partial")).unwrap().allowed_mcp_jobs,
            vec!["postgres-mcp".to_string()]
        );
        assert_eq!(
            cfg.resolve_profile(Some("shadowed")).unwrap().allowed_mcp_jobs,
            vec!["__none__".to_string()]
        );
    }

    #[test]
    fn json_schema_includes_strict_polyfills_contract() {
        let schema = gateway_policy_json_schema();

        // Backward compatibility: "polyfills" is optional at root
        let required = schema["required"].as_array().expect("required array");
        assert!(!required.iter().any(|v| v == "polyfills"));

        let polyfills = &schema["properties"]["polyfills"];
        assert_eq!(polyfills["type"], json!("object"));
        assert_eq!(polyfills["additionalProperties"], json!(false));

        let props = &polyfills["properties"];
        assert_eq!(
            props["upstreamMaxVersion"]["enum"],
            json!([
                "2024-11-05",
                "2025-03-26",
                "2025-06-18",
                "2025-11-25",
                "2026-07-28"
            ])
        );
        assert_eq!(
            props["protocolBridge"]["enum"],
            json!(["auto", "force", "on", "off"])
        );

        // Nested polyfill section objects all enforce additionalProperties: false
        let async_tasks = &props["asyncTasks"];
        assert_eq!(async_tasks["additionalProperties"], json!(false));
        for key in [
            "mode",
            "defaultTtlMs",
            "pollIntervalMs",
            "maxConcurrent",
            "maxStored",
            "autoPromoteMs",
        ] {
            assert!(
                async_tasks["properties"].get(key).is_some(),
                "asyncTasks missing schema property '{key}'"
            );
        }

        let structured = &props["structuredOutput"];
        assert_eq!(structured["additionalProperties"], json!(false));
        for key in ["mode", "maxLiftBytes", "wrapArrayKey"] {
            assert!(
                structured["properties"].get(key).is_some(),
                "structuredOutput missing schema property '{key}'"
            );
        }

        let annotations = &props["annotations"];
        assert_eq!(annotations["additionalProperties"], json!(false));
        assert_eq!(
            annotations["properties"]["mode"]["enum"],
            json!(["auto", "force", "on", "off"])
        );

        let icons = &props["icons"];
        assert_eq!(icons["additionalProperties"], json!(false));
        for key in ["mode", "maxIconBytes", "stripRemoteIcons"] {
            assert!(
                icons["properties"].get(key).is_some(),
                "icons missing schema property '{key}'"
            );
        }

        assert_eq!(
            props["toolOverrides"]["items"]["$ref"],
            json!("#/$defs/ToolPolyfillOverride")
        );

        let tool_ov = &schema["$defs"]["ToolPolyfillOverride"];
        assert_eq!(tool_ov["additionalProperties"], json!(false));
        assert_eq!(tool_ov["required"], json!(["service", "tool"]));
        for key in [
            "service",
            "tool",
            "annotations",
            "taskSupport",
            "iconPath",
            "outputSchema",
            "timeoutMs",
        ] {
            assert!(
                tool_ov["properties"].get(key).is_some(),
                "ToolPolyfillOverride missing schema property '{key}'"
            );
        }
        assert_eq!(
            tool_ov["properties"]["taskSupport"]["enum"],
            json!(["optional", "required", "forbidden", null])
        );

        let tool_ann = &schema["$defs"]["ToolAnnotations"];
        assert_eq!(tool_ann["additionalProperties"], json!(false));
        for key in [
            "title",
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            assert!(
                tool_ann["properties"].get(key).is_some(),
                "ToolAnnotations missing schema property '{key}'"
            );
        }
    }

    #[test]
    fn legacy_policy_without_polyfills_roundtrips_without_emitting_polyfills() {
        let legacy_raw = r#"{
  "$schema": "./gateway-policy.schema.json",
  "schemaVersion": "featherhub.gateway.policy/v1",
  "gatewayEnabled": true,
  "authMode": "unix_socket",
  "defaults": {
    "effect": "deny"
  },
  "clients": {
    "codex": {
      "enabled": true,
      "icon": "🧠",
      "allowNativeTools": true,
      "allowGatewayTools": true,
      "rules": [
        {
          "effect": "allow",
          "service": "github-mcp",
          "tools": ["get_*"]
        }
      ]
    }
  }
}"#;

        let report = parse_and_validate_policy_text(legacy_raw, &[]);
        assert!(report.valid, "diagnostics: {:?}", report.diagnostics);
        assert!(report.diagnostics.is_empty());

        let doc = report.document.expect("parsed legacy doc");
        assert_eq!(doc.polyfills, GatewayPolyfillConfig::default());
        assert!(doc.polyfills.is_default());

        let serialized = format_policy_pretty(&doc).expect("serialize legacy doc");
        assert!(
            !serialized.contains("\"polyfills\""),
            "default polyfills must be omitted on serialization:\n{serialized}"
        );

        let reparsed = parse_and_validate_policy_text(&serialized, &[]);
        assert!(reparsed.valid);
        assert_eq!(reparsed.document, Some(doc));

        // Explicit empty "polyfills": {} also normalizes to default and omits key on serialize
        let empty_polyfills_raw = r#"{
  "schemaVersion": "featherhub.gateway.policy/v1",
  "clients": {},
  "polyfills": {}
}"#;
        let rep_empty = parse_and_validate_policy_text(empty_polyfills_raw, &[]);
        assert!(rep_empty.valid);
        let doc_empty = rep_empty.document.expect("empty polyfills doc");
        assert!(doc_empty.polyfills.is_default());
        let ser_empty = format_policy_pretty(&doc_empty).expect("serialize empty polyfills doc");
        assert!(!ser_empty.contains("\"polyfills\""));

        // Constructor from AgentApiConfig initializes default polyfills and omits key
        let from_cfg = GatewayPolicyDocument::from_agent_api_config(&AgentApiConfig::default());
        assert!(from_cfg.polyfills.is_default());
        let ser_cfg = format_policy_pretty(&from_cfg).expect("serialize from_agent_api_config");
        assert!(!ser_cfg.contains("\"polyfills\""));
    }

    #[test]
    fn rich_polyfills_block_parses_validates_and_roundtrips_cleanly() {
        use crate::mcp_polyfill::{PolyfillMode, TaskSupportMode};

        let raw = r#"{
  "$schema": "./gateway-policy.schema.json",
  "schemaVersion": "featherhub.gateway.policy/v1",
  "gatewayEnabled": true,
  "authMode": "unix_socket",
  "defaults": {
    "effect": "deny"
  },
  "clients": {
    "codex": {
      "enabled": true,
      "allowNativeTools": true,
      "allowGatewayTools": true,
      "rules": [
        {
          "effect": "allow",
          "service": "legacy-db",
          "tools": ["*"]
        }
      ]
    }
  },
  "polyfills": {
    "upstreamMaxVersion": "2025-11-25",
    "protocolBridge": "on",
    "asyncTasks": {
      "mode": "force",
      "defaultTtlMs": 120000,
      "pollIntervalMs": 500,
      "maxConcurrent": 8,
      "maxStored": 64,
      "autoPromoteMs": 2500
    },
    "structuredOutput": {
      "mode": "auto",
      "maxLiftBytes": 524288,
      "wrapArrayKey": "items"
    },
    "annotations": {
      "mode": "force"
    },
    "icons": {
      "mode": "auto",
      "maxIconBytes": 65536,
      "stripRemoteIcons": true
    },
    "toolOverrides": [
      {
        "service": "legacy-db",
        "tool": "drop_*",
        "annotations": {
          "title": "Drop Database Object",
          "readOnlyHint": false,
          "destructiveHint": true,
          "idempotentHint": false,
          "openWorldHint": false
        },
        "taskSupport": "optional",
        "iconPath": "~/icons/postgres.png",
        "outputSchema": {
          "type": "object",
          "properties": {
            "rows": { "type": "integer" }
          },
          "required": ["rows"]
        },
        "timeoutMs": 60000
      }
    ]
  }
}"#;

        let report = parse_and_validate_policy_text(raw, &["legacy-db".to_string()]);
        assert!(report.valid, "diagnostics: {:?}", report.diagnostics);
        assert!(report.diagnostics.is_empty());

        let doc = report.document.expect("rich polyfills doc");
        assert!(!doc.polyfills.is_default());
        assert_eq!(doc.polyfills.upstream_max_version, McpProtocolVersion::V2025_11_25);
        assert_eq!(doc.polyfills.protocol_bridge, PolyfillMode::Force);
        assert_eq!(doc.polyfills.async_tasks.mode, PolyfillMode::Force);
        assert_eq!(doc.polyfills.async_tasks.default_ttl_ms, 120_000);
        assert_eq!(doc.polyfills.async_tasks.poll_interval_ms, 500);
        assert_eq!(doc.polyfills.async_tasks.max_concurrent, 8);
        assert_eq!(doc.polyfills.async_tasks.max_stored, 64);
        assert_eq!(doc.polyfills.async_tasks.auto_promote_ms, Some(2_500));
        assert_eq!(doc.polyfills.structured_output.max_lift_bytes, 524_288);
        assert_eq!(
            doc.polyfills.structured_output.wrap_array_key.as_deref(),
            Some("items")
        );
        assert_eq!(doc.polyfills.annotations.mode, PolyfillMode::Force);
        assert_eq!(doc.polyfills.icons.max_icon_bytes, 65_536);
        assert!(doc.polyfills.icons.strip_remote_icons);
        assert_eq!(doc.polyfills.tool_overrides.len(), 1);
        let ov = &doc.polyfills.tool_overrides[0];
        assert_eq!(ov.service, "legacy-db");
        assert_eq!(ov.tool, "drop_*");
        assert_eq!(ov.task_support, Some(TaskSupportMode::Optional));
        assert_eq!(ov.icon_path.as_deref(), Some("~/icons/postgres.png"));
        assert_eq!(ov.timeout_ms, Some(60_000));
        assert!(ov.output_schema.as_ref().is_some_and(Value::is_object));
        let ann = ov.annotations.as_ref().expect("tool annotations");
        assert_eq!(ann.title.as_deref(), Some("Drop Database Object"));
        assert_eq!(ann.destructive_hint, Some(true));
        assert_eq!(ann.read_only_hint, Some(false));

        let serialized = format_policy_pretty(&doc).expect("serialize rich polyfills");
        assert!(serialized.contains("\"polyfills\""));
        let reparsed = parse_and_validate_policy_text(&serialized, &["legacy-db".to_string()]);
        assert!(reparsed.valid);
        assert_eq!(reparsed.document, Some(doc.clone()));

        // Verify disk save/load roundtrip preserves polyfills
        let dir = make_temp_dir("policy_polyfills_persist");
        let policy_path = dir.join(GATEWAY_POLICY_FILENAME);
        save_gateway_policy_to(&policy_path, &doc).expect("save rich polyfills policy");
        let reloaded = load_effective_policy_from(&policy_path, &AgentApiConfig::default());
        assert_eq!(reloaded, doc);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn polyfills_unknown_fields_and_semantic_errors_report_exact_line_and_column() {
        // 1. Unknown field inside polyfills root (line 4)
        let unknown_root = "{\n  \"schemaVersion\": \"featherhub.gateway.policy/v1\",\n  \"polyfills\": {\n    \"bogusPolyfill\": true\n  }\n}";
        let rep_unknown = parse_and_validate_policy_text(unknown_root, &[]);
        assert!(!rep_unknown.valid);
        assert!(rep_unknown.document.is_none());
        assert_eq!(rep_unknown.diagnostics.len(), 1);
        assert_eq!(rep_unknown.diagnostics[0].severity, DiagnosticSeverity::Error);
        assert_eq!(rep_unknown.diagnostics[0].line, Some(4));
        assert!(rep_unknown.diagnostics[0].column.is_some());
        assert!(rep_unknown.diagnostics[0].message.contains("unknown field"));

        // 2. Unknown field inside polyfills.toolOverrides[0] (line 8)
        let unknown_override = "{\n  \"schemaVersion\": \"featherhub.gateway.policy/v1\",\n  \"polyfills\": {\n    \"toolOverrides\": [\n      {\n        \"service\": \"db\",\n        \"tool\": \"*\",\n        \"rogueOpt\": 123\n      }\n    ]\n  }\n}";
        let rep_unknown_ov = parse_and_validate_policy_text(unknown_override, &[]);
        assert!(!rep_unknown_ov.valid);
        assert_eq!(rep_unknown_ov.diagnostics[0].line, Some(8));
        assert!(rep_unknown_ov.diagnostics[0].column.is_some());
        assert!(rep_unknown_ov.diagnostics[0].message.contains("unknown field"));

        // 3. Semantic errors across asyncTasks, structuredOutput, icons, and toolOverrides
        let invalid_semantic = r#"{
  "schemaVersion": "featherhub.gateway.policy/v1",
  "clients": {},
  "polyfills": {
    "asyncTasks": {
      "defaultTtlMs": 1000,
      "pollIntervalMs": 50,
      "maxConcurrent": 65,
      "maxStored": 513
    },
    "structuredOutput": {
      "maxLiftBytes": 0
    },
    "icons": {
      "maxIconBytes": 512
    },
    "toolOverrides": [
      {
        "service": "bad service",
        "tool": "bad tool\n",
        "iconPath": "https://attacker.example/evil.png",
        "timeoutMs": 500,
        "outputSchema": ["not", "an", "object"]
      },
      {
        "service": "legacy-db",
        "tool": "query_*",
        "iconPath": "javascript:alert(1)",
        "timeoutMs": 1900000,
        "outputSchema": "not-an-object"
      },
      {
        "service": "legacy-db",
        "tool": "fetch_*",
        "iconPath": "file:///etc/passwd"
      },
      {
        "service": "legacy-db",
        "tool": "read_*",
        "iconPath": "data:image/png;base64,AAAA"
      },
      {
        "service": "legacy-db",
        "tool": "ping_*",
        "iconPath": "http://127.0.0.1/icon.png"
      }
    ]
  }
}"#;

        let report = parse_and_validate_policy_text(invalid_semantic, &[]);
        assert!(!report.valid);
        assert!(report.document.is_none());

        let errors: Vec<&PolicyDiagnostic> = report
            .diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .collect();

        let assert_err = |path: &str, expected_line: usize, expected_col: usize| {
            let found = errors
                .iter()
                .find(|d| d.path == path)
                .unwrap_or_else(|| panic!("expected error at {path}; got {errors:?}"));
            assert_eq!(
                found.line,
                Some(expected_line),
                "line mismatch for {path}: {found:?}"
            );
            assert_eq!(
                found.column,
                Some(expected_col),
                "column mismatch for {path}: {found:?}"
            );
        };

        assert_err("$.polyfills.asyncTasks.defaultTtlMs", 6, 7);
        assert_err("$.polyfills.asyncTasks.pollIntervalMs", 7, 7);
        assert_err("$.polyfills.asyncTasks.maxConcurrent", 8, 7);
        assert_err("$.polyfills.asyncTasks.maxStored", 9, 7);
        assert_err("$.polyfills.structuredOutput.maxLiftBytes", 12, 7);
        assert_err("$.polyfills.icons.maxIconBytes", 15, 7);
        assert_err("$.polyfills.toolOverrides[0].service", 19, 9);
        assert_err("$.polyfills.toolOverrides[0].tool", 20, 9);
        assert_err("$.polyfills.toolOverrides[0].iconPath", 21, 9);
        assert_err("$.polyfills.toolOverrides[0].timeoutMs", 22, 9);
        assert_err("$.polyfills.toolOverrides[0].outputSchema", 23, 9);
        assert_err("$.polyfills.toolOverrides[1].iconPath", 28, 9);
        assert_err("$.polyfills.toolOverrides[1].timeoutMs", 29, 9);
        assert_err("$.polyfills.toolOverrides[1].outputSchema", 30, 9);
        assert_err("$.polyfills.toolOverrides[2].iconPath", 35, 9);
        assert_err("$.polyfills.toolOverrides[3].iconPath", 40, 9);
        assert_err("$.polyfills.toolOverrides[4].iconPath", 45, 9);

        // Upper-bound checks for maxLiftBytes and maxIconBytes
        let upper_bad = r#"{
  "schemaVersion": "featherhub.gateway.policy/v1",
  "clients": {},
  "polyfills": {
    "structuredOutput": {
      "maxLiftBytes": 2097153
    },
    "icons": {
      "maxIconBytes": 262145
    }
  }
}"#;
        let rep_upper = parse_and_validate_policy_text(upper_bad, &[]);
        assert!(!rep_upper.valid);
        assert!(rep_upper.diagnostics.iter().any(|d| {
            d.severity == DiagnosticSeverity::Error
                && d.path == "$.polyfills.structuredOutput.maxLiftBytes"
                && d.line == Some(6)
        }));
        assert!(rep_upper.diagnostics.iter().any(|d| {
            d.severity == DiagnosticSeverity::Error
                && d.path == "$.polyfills.icons.maxIconBytes"
                && d.line == Some(9)
        }));

        // Saving a policy with invalid polyfill settings is refused cleanly
        let dir = make_temp_dir("policy_polyfills_invalid_save");
        let policy_path = dir.join(GATEWAY_POLICY_FILENAME);
        let mut bad_doc = GatewayPolicyDocument::default();
        bad_doc.polyfills.icons.max_icon_bytes = 100;
        assert!(save_gateway_policy_to(&policy_path, &bad_doc).is_err());
        assert!(!policy_path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn policies_dropin_merge_preserves_fail_closed_deny_precedence() {
        let base_json = r#"{
            "schemaVersion": "tachyonhub.gateway.policy/v1",
            "gatewayEnabled": true,
            "clients": {
                "codex": {
                    "enabled": true,
                    "allowNativeTools": true,
                    "allowGatewayTools": true,
                    "rules": [
                        { "effect": "allow", "service": "db-mcp", "tools": ["*"] }
                    ]
                }
            }
        }"#;
        let overlay_json = r#"{
            "schemaVersion": "tachyonhub.gateway.policy/v1",
            "gatewayEnabled": true,
            "clients": {
                "codex": {
                    "enabled": true,
                    "allowNativeTools": true,
                    "allowGatewayTools": true,
                    "rules": [
                        { "effect": "deny", "service": "db-mcp", "tools": ["drop_*"] }
                    ]
                },
                "claude-code": {
                    "enabled": true,
                    "allowNativeTools": true,
                    "allowGatewayTools": true,
                    "rules": [
                        { "effect": "allow", "service": "demo-mcp", "tools": ["mac_clock"] }
                    ]
                }
            }
        }"#;

        let base = parse_and_validate_policy_text(base_json, &[]).document.unwrap();
        let overlay = parse_and_validate_policy_text(overlay_json, &[]).document.unwrap();
        let merged = merge_gateway_policies(base, &[overlay]);

        assert!(merged.clients.contains_key("codex"));
        assert!(merged.clients.contains_key("claude-code"));
        let allow_res = evaluate_tool_access(&merged, Some("codex"), "db-mcp", "lazy", "select_rows");
        assert!(allow_res.is_allowed());
        let deny_res = evaluate_tool_access(&merged, Some("codex"), "db-mcp", "lazy", "drop_table");
        assert!(!deny_res.is_allowed());
    }
}
