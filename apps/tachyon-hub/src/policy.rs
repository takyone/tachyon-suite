//! Pure, zero-FFI, `#[forbid(unsafe_code)]` security & data-integrity policy core for FeatherHub.
//!
//! Designed as the **Functional Core** target for Proof-Driven Development (`githubnext/pdd-kit` + Verus):
//! every function here is deterministic, side-effect-free, and declares explicit preconditions and
//! fail-closed invariants separated cleanly from AppKit / `libc` OS trust boundaries.

pub const MAX_URL_BYTES: usize = 2048;

pub const BLOCKED_URL_SCHEMES: &[&str] = &[
    "file",
    "javascript",
    "data",
    "vbscript",
    "smb",
    "cifs",
    "afp",
    "nfs",
    "webdav",
    "webdavs",
    "ftp",
    "ftps",
    "sftp",
    "applescript",
    "scripteditor",
    "automator",
    "shortcuts",
    "x-man-page",
    "ssh",
    "telnet",
    "vnc",
    "rdp",
    "shell",
    "sh",
    "bash",
    "zsh",
    "osascript",
    "itms-services",
    "blob",
    "about",
];

pub const PROTECTED_PROCESS_NAMES: &[&str] = &[
    "Finder",
    "Dock",
    "WindowServer",
    "loginwindow",
    "SystemUIServer",
    "ControlCenter",
    "launchd",
];

/// Validate a URL before passing it to `/usr/bin/open` (never through a shell).
///
/// Formal contract (PDD / Verus target):
/// - Rejects empty strings, lengths > `MAX_URL_BYTES`, leading/trailing whitespace, and any control chars.
/// - Requires an RFC 3986-style ASCII scheme (`[a-z][a-z0-9+.-]*`, 1..=64 bytes).
/// - Rejects every scheme in `BLOCKED_URL_SCHEMES` (case-insensitively).
/// - Requires a non-empty target after `:`, and for `http`/`https` requires `://` plus non-empty authority.
pub fn validate_safe_url(url: &str) -> Result<(), String> {
    if url.is_empty() {
        return Err("URL must not be empty".to_string());
    }
    if url.len() > MAX_URL_BYTES {
        return Err(format!("URL exceeds maximum length ({MAX_URL_BYTES} bytes)"));
    }
    if url != url.trim() {
        return Err("URL must not contain leading or trailing whitespace".to_string());
    }
    if url.chars().any(|c| c.is_control()) {
        return Err("URL contains forbidden control characters or newlines".to_string());
    }

    let Some((scheme, rest)) = url.split_once(':') else {
        return Err("URL is missing a scheme".to_string());
    };
    if scheme.is_empty() || scheme.len() > 64 {
        return Err("URL scheme is empty or too long".to_string());
    }

    let scheme_lc = scheme.to_ascii_lowercase();
    let mut chars = scheme_lc.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    let rest_ok = chars
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '.' | '-'));
    if !first_ok || !rest_ok {
        return Err(format!("Invalid URL scheme: '{scheme}'"));
    }

    if BLOCKED_URL_SCHEMES.contains(&scheme_lc.as_str()) {
        return Err(format!("Blocked URL scheme: '{scheme_lc}'"));
    }

    if rest.is_empty() {
        return Err("URL target after scheme is empty".to_string());
    }

    if matches!(scheme_lc.as_str(), "http" | "https") {
        let Some(after_slashes) = rest.strip_prefix("//") else {
            return Err(format!(
                "'{scheme_lc}' URL must start with '{scheme_lc}://'"
            ));
        };
        let authority = after_slashes
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        if authority.is_empty() {
            return Err(format!("'{scheme_lc}' URL is missing a host"));
        }
    }

    Ok(())
}

/// Fail-closed authorization for external Activity Provider `exec` actions.
///
/// Formal contract (PDD / Verus target):
/// - Returns `true` iff `provider_id` is non-empty AND appears verbatim in `allowed_exec_providers`.
pub fn authorize_exec_provider(provider_id: &str, allowed_exec_providers: &[String]) -> bool {
    !provider_id.is_empty() && allowed_exec_providers.iter().any(|p| p == provider_id)
}

/// Fail-closed authorization gate for local Unix socket IPC / MCP RPC methods.
///
/// Formal contract (PDD / Verus target):
/// - Read-only metadata methods (`ping`, `list_activities`, `list_providers`, `get_system_tasks`) are allowed.
/// - Sensitive / mutating methods (`focus_activity`, `list_recent_shots`, `list_clipboard`) return `Ok(())`
///   iff their corresponding opt-in flag is `true`.
/// - Unknown methods fail closed (`Err`).
#[allow(dead_code)]
pub fn authorize_ipc_method(
    method: &str,
    allow_focus: bool,
    allow_shots: bool,
    allow_clipboard: bool,
) -> Result<(), &'static str> {
    match method {
        "ping" | "list_activities" | "list_providers" | "get_system_tasks" => Ok(()),
        "focus_activity" => {
            if allow_focus {
                Ok(())
            } else {
                Err("Focus actions are disabled by default. To opt in, set `agent_api.allow_focus_actions` to `true` in `~/.config/feather-hub/config.json` and restart FeatherHub.")
            }
        }
        "list_recent_shots" => {
            if allow_shots {
                Ok(())
            } else {
                Err("Reading recent shots is disabled by default. To opt in, set `agent_api.allow_shots_read` to `true` in `~/.config/feather-hub/config.json` and restart FeatherHub.")
            }
        }
        "list_clipboard" => {
            if allow_clipboard {
                Ok(())
            } else {
                Err("Reading clipboard history is disabled by default. To opt in, set `agent_api.allow_clipboard_read` to `true` in `~/.config/feather-hub/config.json` and restart FeatherHub.")
            }
        }
        _ => Err("Unknown IPC method"),
    }
}

/// Fine-grained, fail-closed capability gate for all local Unix socket IPC / MCP RPC methods.
///
/// Formal contract (PDD / Verus target):
/// - `"ping"` is always permitted.
/// - Every read or action method requires its explicit capability flag (`allow_activity`,
///   `allow_tasks`, `allow_disk`, `allow_focus`, `allow_shots`, `allow_clipboard`).
/// - `"mac_overview"` requires at least one read capability (`allow_activity || allow_tasks || allow_disk`).
/// - Unknown methods fail closed (`Err("Unknown IPC method")`).
#[allow(dead_code)]
pub fn authorize_ipc_method_scoped(
    method: &str,
    allow_activity: bool,
    allow_tasks: bool,
    allow_disk: bool,
    allow_focus: bool,
    allow_shots: bool,
    allow_clipboard: bool,
) -> Result<(), &'static str> {
    match method {
        "ping" => Ok(()),
        "list_activities" | "list_providers" => {
            if allow_activity {
                Ok(())
            } else {
                Err("Activity read access is disabled. Enable `agent_api.allow_activity_read` in FeatherHub MCP & Agent Settings.")
            }
        }
        "get_system_tasks" => {
            if allow_tasks {
                Ok(())
            } else {
                Err("System tasks read access is disabled. Enable `agent_api.allow_tasks_read` in FeatherHub MCP & Agent Settings.")
            }
        }
        "disk_volume_summary" | "disk_usage_breakdown" | "disk_cleanup_diagnose" => {
            if allow_disk {
                Ok(())
            } else {
                Err("Disk diagnostics are disabled. Enable `agent_api.allow_disk_diagnostics` in FeatherHub MCP & Agent Settings.")
            }
        }
        "mac_overview" => {
            if allow_activity || allow_tasks || allow_disk {
                Ok(())
            } else {
                Err("Mac overview requires at least one read capability (Activity, Tasks, or Disk Diagnostics) to be enabled in FeatherHub MCP & Agent Settings.")
            }
        }
        "focus_activity" => {
            if allow_focus {
                Ok(())
            } else {
                Err("Focus actions are disabled by default. To opt in, enable `agent_api.allow_focus_actions` in FeatherHub MCP & Agent Settings or `~/.config/feather-hub/config.json`.")
            }
        }
        "list_recent_shots" => {
            if allow_shots {
                Ok(())
            } else {
                Err("Reading recent shots is disabled by default. To opt in, enable `agent_api.allow_shots_read` in FeatherHub MCP & Agent Settings or `~/.config/feather-hub/config.json`.")
            }
        }
        "list_clipboard" => {
            if allow_clipboard {
                Ok(())
            } else {
                Err("Reading clipboard history is disabled by default. To opt in, enable `agent_api.allow_clipboard_read` in FeatherHub MCP & Agent Settings or `~/.config/feather-hub/config.json`.")
            }
        }
        _ => Err("Unknown IPC method"),
    }
}

/// Fail-closed authorization gate for unified `hub_search` across all 3 resource domains:
/// - `Services`: `allow_jobs_read`, `gateway_enabled`
/// - `Context`: `allow_activity`, `allow_clipboard`, `allow_shots`
/// - `System`: `allow_tasks`, `allow_disk`
///
/// Formal contract (PDD / Verus target):
/// - Returns `Ok(())` iff at least ONE of the 7 read capabilities is `true`.
/// - Fails closed (`Err`) when all 7 capabilities are `false`.
#[allow(dead_code)]
pub fn authorize_hub_search(
    allow_activity: bool,
    allow_tasks: bool,
    allow_disk: bool,
    allow_jobs_read: bool,
    allow_clipboard: bool,
    allow_shots: bool,
    gateway_enabled: bool,
) -> Result<(), &'static str> {
    if allow_activity
        || allow_tasks
        || allow_disk
        || allow_jobs_read
        || allow_clipboard
        || allow_shots
        || gateway_enabled
    {
        Ok(())
    } else {
        Err("Unified hub search requires at least one read capability across Services (Jobs Read, MCP Gateway), Context (Activity, Clipboard, Shots), or System (Procs/Tasks, Disk Diagnostics) to be enabled in FeatherHub MCP & Agent Settings.")
    }
}

/// Check whether an IPC method name belongs to the Jobs & Services capability surface.
#[allow(dead_code)]
pub fn is_jobs_ipc_method(method: &str) -> bool {
    matches!(
        method,
        "list_jobs"
            | "get_job_status"
            | "get_job_logs"
            | "start_job"
            | "stop_job"
            | "restart_job"
            | "run_job"
            | "probe_job_http"
            | "probe_job_mcp"
            | "call_job_mcp_tool"
            | "register_job"
            | "unregister_job"
    )
}

/// Fail-closed authorization gate for Jobs & Services local IPC / MCP RPC methods.
///
/// Formal contract (PDD / Verus target):
/// - Read-only methods (`list_jobs`, `get_job_status`, `get_job_logs`) require `allow_jobs_read == true`.
/// - Control / execution / probing / registration methods (`start_job`, `stop_job`, `restart_job`,
///   `run_job`, `probe_job_http`, `probe_job_mcp`, `call_job_mcp_tool`, `register_job`,
///   `unregister_job`) require `allow_jobs_control == true`.
/// - Unknown methods always fail closed (`Err("Unknown IPC method")`).
#[allow(dead_code)]
pub fn authorize_jobs_ipc_method(
    method: &str,
    allow_jobs_read: bool,
    allow_jobs_control: bool,
) -> Result<(), &'static str> {
    match method {
        "list_jobs" | "get_job_status" | "get_job_logs" => {
            if allow_jobs_read {
                Ok(())
            } else {
                Err("Jobs read access is disabled by default. To opt in, enable `agent_api.allow_jobs_read` in FeatherHub MCP & Agent Settings or `~/.config/feather-hub/config.json`.")
            }
        }
        "start_job"
        | "stop_job"
        | "restart_job"
        | "run_job"
        | "probe_job_http"
        | "probe_job_mcp"
        | "call_job_mcp_tool"
        | "register_job"
        | "unregister_job" => {
            if allow_jobs_control {
                Ok(())
            } else {
                Err("Jobs control access is disabled by default. To opt in, enable `agent_api.allow_jobs_control` in FeatherHub MCP & Agent Settings or `~/.config/feather-hub/config.json`.")
            }
        }
        _ => Err("Unknown IPC method"),
    }
}

/// Check whether an IPC method name belongs to the MCP Gateway surface.
#[allow(dead_code)]
pub fn is_gateway_ipc_method(method: &str) -> bool {
    matches!(
        method,
        "gateway_status"
            | "gateway_list_direct_tools"
            | "gateway_search_tools"
            | "gateway_call_tool"
            | "gateway_refresh"
            | "gateway_task_get"
            | "gateway_task_result"
            | "gateway_task_cancel"
            | "gateway_task_list"
            | "gateway_task_update"
    )
}

/// Fail-closed authorization gate for MCP Gateway IPC / RPC methods.
///
/// Formal contract (PDD / Verus target):
/// - Unknown methods always fail closed (`Err("Unknown IPC method")`).
/// - Requires `gateway_enabled && profile_enabled` for every gateway method.
/// - `"gateway_status"` is allowed whenever `gateway_enabled && profile_enabled`.
/// - All other gateway methods (`gateway_list_direct_tools`, `gateway_search_tools`,
///   `gateway_call_tool`, `gateway_refresh`, `gateway_task_get`, `gateway_task_result`,
///   `gateway_task_cancel`, `gateway_task_list`, `gateway_task_update`) additionally require
///   `allow_gateway_tools == true`.
#[allow(dead_code)]
pub fn authorize_gateway_ipc_method(
    method: &str,
    gateway_enabled: bool,
    profile_enabled: bool,
    allow_gateway_tools: bool,
) -> Result<(), &'static str> {
    if !is_gateway_ipc_method(method) {
        return Err("Unknown IPC method");
    }
    if !gateway_enabled {
        return Err("MCP Gateway is disabled by default. To opt in, enable `agent_api.gateway_enabled` in FeatherHub MCP & Agent Settings or `~/.config/feather-hub/config.json`.");
    }
    if !profile_enabled {
        return Err("This agent pairing profile is disabled or unknown in FeatherHub MCP & Agent Settings.");
    }
    if method == "gateway_status" {
        return Ok(());
    }
    if allow_gateway_tools {
        Ok(())
    } else {
        Err("Gateway tool access is disabled for this agent pairing profile in FeatherHub MCP & Agent Settings.")
    }
}

/// Fail-closed authorization gate checking whether a specific MCP job is accessible via the Gateway
/// for an agent profile's `allowed_mcp_jobs` list.
///
/// Formal contract (PDD / Verus target):
/// - Returns `false` if `job_id` is empty/whitespace or `expose_mode_str` is `"off"` (or unrecognized).
/// - Accepts `"lazy"` and `"direct"` only.
/// - If `allowed_mcp_jobs` is empty, all exposed (`"lazy"` / `"direct"`) jobs are permitted.
/// - Otherwise returns `true` iff `allowed_mcp_jobs` contains `job_id` verbatim.
#[allow(dead_code)]
pub fn authorize_gateway_job(
    job_id: &str,
    expose_mode_str: &str,
    allowed_mcp_jobs: &[String],
) -> bool {
    if job_id.trim().is_empty() {
        return false;
    }
    if !matches!(expose_mode_str, "lazy" | "direct") {
        return false;
    }
    if allowed_mcp_jobs.is_empty() {
        return true;
    }
    allowed_mcp_jobs.iter().any(|allowed| allowed == job_id)
}

fn is_valid_mcp_tool_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn sanitize_mcp_tool_segment(raw: &str, collapse_double_underscore: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        let mapped = if is_valid_mcp_tool_name_char(c) {
            c
        } else {
            '_'
        };
        if collapse_double_underscore && mapped == '_' && out.ends_with('_') {
            continue;
        }
        out.push(mapped);
    }
    if collapse_double_underscore {
        while out.ends_with('_') && out.len() > 1 {
            out.pop();
        }
    }
    out
}

/// Deterministically format a valid MCP direct tool name (`[a-zA-Z0-9_-]`) as `gw__<job_id>__<tool_name>`.
///
/// Formal contract (PDD / Verus target):
/// - Every emitted character is strictly in `[a-zA-Z0-9_-]`.
/// - For standard job slugs (`[a-z0-9-]`) and valid MCP tool names (`[a-zA-Z0-9_-]`),
///   `parse_gateway_direct_tool_name(&format_gateway_direct_tool_name(job_id, tool_name))`
///   round-trips losslessly to `Some((job_id, tool_name))`.
#[allow(dead_code)]
pub fn format_gateway_direct_tool_name(job_id: &str, tool_name: &str) -> String {
    let safe_job = sanitize_mcp_tool_segment(job_id, true);
    let safe_tool = sanitize_mcp_tool_segment(tool_name, false);
    format!("gw__{safe_job}__{safe_tool}")
}

/// Parse a gateway direct tool name `gw__<job_id>__<tool_name>` back into `(job_id, tool_name)`.
///
/// Rejects missing prefix, missing separator, empty parts, or characters outside `[a-zA-Z0-9_-]`.
#[allow(dead_code)]
pub fn parse_gateway_direct_tool_name(full: &str) -> Option<(&str, &str)> {
    let rest = full.strip_prefix("gw__")?;
    let (job_id, tool_name) = rest.split_once("__")?;
    if job_id.is_empty() || tool_name.is_empty() {
        return None;
    }
    if !job_id.chars().all(is_valid_mcp_tool_name_char)
        || !tool_name.chars().all(is_valid_mcp_tool_name_char)
    {
        return None;
    }
    Some((job_id, tool_name))
}

/// Scrub exact known secret values (>= 6 characters) into `"[REDACTED_SECRET]"`, longest-first
/// so overlapping secrets never leave trailing fragments unredacted.
#[allow(dead_code)]
pub fn scrub_exact_secret_values(text: &str, secret_values: &[String]) -> String {
    if text.is_empty() || secret_values.is_empty() {
        return text.to_string();
    }
    let mut needles: Vec<&str> = secret_values
        .iter()
        .map(String::as_str)
        .filter(|s| s.chars().count() >= 6)
        .collect();
    if needles.is_empty() {
        return text.to_string();
    }
    needles.sort_by(|a, b| b.len().cmp(&a.len()));
    needles.dedup();

    let mut out = text.to_string();
    for secret in needles {
        if out.contains(secret) {
            out = out.replace(secret, "[REDACTED_SECRET]");
        }
    }
    out
}

/// Scrub known Keychain secret values (>= 6 chars -> `"[REDACTED_SECRET]"`) AND apply
/// pattern-based secret redaction (`redact_secret_patterns`).
#[allow(dead_code)]
pub fn scrub_secret_values(text: &str, secret_values: &[String]) -> String {
    if text.is_empty() {
        return String::new();
    }
    let exact_scrubbed = scrub_exact_secret_values(text, secret_values);
    redact_secret_patterns(&exact_scrubbed)
}

/// Check whether an Activity item matches any excluded domain/keyword pattern (case-insensitive).
///
/// Formal contract (PDD / Verus target):
/// - Matches non-empty patterns against both `url` (if `Some`, covering host and full URL) and `title`.
/// - Ignores empty or whitespace-only entries in `excluded_domains`.
#[allow(dead_code)]
pub fn is_domain_excluded(url: Option<&str>, title: &str, excluded_domains: &[String]) -> bool {
    if excluded_domains.is_empty() {
        return false;
    }
    let title_lc = title.to_ascii_lowercase();
    let url_lc = url.map(|u| u.to_ascii_lowercase());
    for raw in excluded_domains {
        let needle = raw.trim().to_ascii_lowercase();
        if needle.is_empty() {
            continue;
        }
        if url_lc.as_deref().is_some_and(|u| u.contains(&needle)) || title_lc.contains(&needle) {
            return true;
        }
    }
    false
}

/// Sanitize a browser/activity URL before returning it to an AI agent.
///
/// Formal contract (PDD / Verus target):
/// - Returns `None` whenever `!include_url` or `url.trim().is_empty()`.
/// - When `strip_query` is `true`, truncates at the first `?` or `#`, preserving scheme + host + path.
#[allow(dead_code)]
pub fn sanitize_url_for_agent(url: &str, include_url: bool, strip_query: bool) -> Option<String> {
    if !include_url {
        return None;
    }
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if strip_query {
        let stripped = match trimmed.find(['?', '#']) {
            Some(idx) => &trimmed[..idx],
            None => trimmed,
        };
        if stripped.is_empty() {
            None
        } else {
            Some(stripped.to_string())
        }
    } else {
        Some(trimmed.to_string())
    }
}

fn is_token_boundary_before(bytes: &[u8], idx: usize, disallow_dash: bool) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    if prev.is_ascii_alphanumeric() || prev == b'_' {
        return false;
    }
    if disallow_dash && prev == b'-' {
        return false;
    }
    true
}

fn is_bearer_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b':')
}

fn scan_ascii_run(bytes: &[u8], start: usize, allow_dash: bool, allow_underscore: bool) -> usize {
    let mut end = start;
    while end < bytes.len() {
        let b = bytes[end];
        let ok = b.is_ascii_alphanumeric()
            || (allow_dash && b == b'-')
            || (allow_underscore && b == b'_');
        if !ok {
            break;
        }
        end += 1;
    }
    end
}

fn match_pem_private_key_block(s: &str) -> Option<usize> {
    if !s.starts_with("-----BEGIN ") {
        return None;
    }
    let first_line_end = s.find('\n').unwrap_or(s.len());
    let header_line = &s[..first_line_end];
    if header_line.len() > 96 || !header_line.contains("PRIVATE KEY-----") {
        return None;
    }
    let search_from = first_line_end;
    let mut pos = search_from;
    while let Some(rel_end) = s[pos..].find("-----END ") {
        let end_line_start = pos + rel_end;
        let end_line_len = s[end_line_start..]
            .find('\n')
            .unwrap_or(s.len() - end_line_start);
        let end_line = &s[end_line_start..end_line_start + end_line_len];
        if let Some(pk_pos) = end_line.find("PRIVATE KEY-----") {
            return Some(end_line_start + pk_pos + "PRIVATE KEY-----".len());
        }
        pos = end_line_start + "-----END ".len();
    }
    // Fail-closed: redact truncated private key blocks (e.g. clipped clipboard previews) to end of string.
    Some(s.len())
}

fn match_prefixed_secret(bytes: &[u8], idx: usize) -> Option<usize> {
    let rest = &bytes[idx..];
    // (prefix, min_suffix_len, disallow_dash_before, allow_dash_in_body, allow_underscore_in_body)
    const RULES: &[(&[u8], usize, bool, bool, bool)] = &[
        (b"github_pat_", 8, false, false, true),
        (b"ghp_", 8, false, false, true),
        (b"gho_", 8, false, false, true),
        (b"sk-", 8, true, true, true),
        (b"AIza", 8, false, true, true),
        (b"AKIA", 8, false, false, false),
        (b"xoxb-", 8, true, true, true),
        (b"xoxp-", 8, true, true, true),
        (b"glpat-", 8, true, true, true),
    ];

    for &(prefix, min_suffix, disallow_dash_before, allow_dash, allow_underscore) in RULES {
        if rest.starts_with(prefix) && is_token_boundary_before(bytes, idx, disallow_dash_before) {
            let body_start = idx + prefix.len();
            let body_end = scan_ascii_run(bytes, body_start, allow_dash, allow_underscore);
            if body_end - body_start >= min_suffix {
                return Some(body_end);
            }
        }
    }
    None
}

/// Pure-Rust, zero-regex secret scrubber for agent-visible text and clipboard entries.
///
/// Masks PEM private key blocks, `Bearer <tok>`, and common API token prefixes
/// (`sk-`, `ghp_`, `gho_`, `github_pat_`, `AIza`, `AKIA`, `xoxb-`, `xoxp-`, `glpat-`) into `[REDACTED]`.
#[allow(dead_code)]
pub fn redact_secret_patterns(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'-'
            && let Some(consumed) = match_pem_private_key_block(&text[i..])
        {
            out.push_str("[REDACTED]");
            i += consumed;
            continue;
        }

        if bytes.len() - i >= 7
            && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer")
            && is_token_boundary_before(bytes, i, false)
            && matches!(bytes[i + 6], b' ' | b'\t')
        {
            let mut ws_end = i + 6;
            while ws_end < bytes.len() && matches!(bytes[ws_end], b' ' | b'\t') {
                ws_end += 1;
            }
            let mut tok_end = ws_end;
            while tok_end < bytes.len() && is_bearer_token_byte(bytes[tok_end]) {
                tok_end += 1;
            }
            if tok_end - ws_end >= 6 {
                out.push_str(&text[i..ws_end]);
                out.push_str("[REDACTED]");
                i = tok_end;
                continue;
            }
        }

        if let Some(end) = match_prefixed_secret(bytes, i) {
            out.push_str("[REDACTED]");
            i = end;
            continue;
        }

        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Fail-closed validation for read-only disk diagnostic path arguments.
///
/// Formal contract (PDD / Verus target):
/// - Rejects empty paths, NUL or any control characters, relative paths (must start with `/`),
///   and any `..` path traversal component.
#[allow(dead_code)]
pub fn is_safe_disk_diagnostic_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 4096 || !path.starts_with('/') {
        return false;
    }
    if path.chars().any(|c| c.is_control()) {
        return false;
    }
    if path.split('/').any(|seg| seg == "..") {
        return false;
    }
    true
}

/// Process termination safety guard for the Task Manager.
///
/// Formal contract (PDD / Verus target):
/// - Never permits terminating PID <= 1, self PID, another user's UID, or any name in `PROTECTED_PROCESS_NAMES`.
pub fn is_safe_to_terminate(
    pid: i32,
    self_pid: i32,
    proc_uid: u32,
    my_uid: u32,
    name: &str,
) -> bool {
    if pid <= 1 || pid == self_pid || proc_uid != my_uid {
        return false;
    }
    !PROTECTED_PROCESS_NAMES.contains(&name)
}

/// Auto-deletion retention policy for temporary screenshots & recordings (`Shots` vault).
///
/// Formal contract (PDD / Verus target):
/// - If `pinned == true`, ALWAYS returns `true` (pinned items are never auto-deleted).
/// - Otherwise returns `true` iff `age_secs < max_age_secs` AND `unpinned_rank_1based <= max_unpinned`.
pub fn should_keep_shot_on_purge(
    pinned: bool,
    age_secs: u64,
    max_age_secs: u64,
    unpinned_rank_1based: usize,
    max_unpinned: usize,
) -> bool {
    if pinned {
        return true;
    }
    age_secs < max_age_secs && unpinned_rank_1based <= max_unpinned
}

fn validate_port(port_str: &str) -> Result<(), String> {
    if port_str.is_empty() || port_str.len() > 5 || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid loopback port: '{port_str}'"));
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("Loopback port out of range: '{port_str}'"))?;
    if port == 0 {
        return Err("Loopback port must be >= 1".to_string());
    }
    Ok(())
}

/// Strictly validate that a local semantic-embeddings endpoint targets ONLY loopback HTTP:
/// `http://127.0.0.1[:port][/...]`, `http://localhost[:port][/...]`, or `http://[::1][:port][/...]`.
///
/// Formal contract (PDD / sTLA+ `NoRemoteTelemetry` / Verus target):
/// - Rejects empty strings, lengths > `MAX_URL_BYTES`, whitespace, control chars, backslashes, and userinfo (`@`).
/// - Rejects every non-`http://` scheme (including `https://`) and every remote / non-loopback authority
///   (including spoofing attempts such as `http://127.0.0.1.evil.com` or `http://localhost@evil.com`).
pub fn validate_loopback_endpoint(url: &str) -> Result<(), String> {
    if url.is_empty() {
        return Err("Loopback endpoint must not be empty".to_string());
    }
    if url.len() > MAX_URL_BYTES {
        return Err(format!(
            "Loopback endpoint exceeds maximum length ({MAX_URL_BYTES} bytes)"
        ));
    }
    if url != url.trim() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Loopback endpoint contains forbidden whitespace or control characters".to_string());
    }
    if url.contains('\\') {
        return Err("Loopback endpoint must not contain backslashes".to_string());
    }

    let Some(after_scheme) = url.strip_prefix("http://") else {
        return Err("Loopback endpoint must use plain 'http://' loopback URL".to_string());
    };
    if after_scheme.is_empty() {
        return Err("Loopback endpoint is missing a host".to_string());
    }

    let (authority, rest) = match after_scheme.find(['/', '?', '#']) {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, ""),
    };

    if !rest.is_empty() && !rest.starts_with('/') {
        return Err("Loopback endpoint authority must be followed by '/' if a path is present".to_string());
    }
    if authority.is_empty() {
        return Err("Loopback endpoint is missing an authority".to_string());
    }
    if authority.contains('@') {
        return Err("Loopback endpoint must not contain userinfo ('@')".to_string());
    }

    if let Some(after_v6) = authority.strip_prefix("[::1]") {
        if !after_v6.is_empty() {
            let Some(port_str) = after_v6.strip_prefix(':') else {
                return Err(format!("Invalid IPv6 loopback authority: '{authority}'"));
            };
            validate_port(port_str)?;
        }
        return Ok(());
    }

    let (host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };

    if host != "127.0.0.1" && !host.eq_ignore_ascii_case("localhost") {
        return Err(format!(
            "Refusing non-loopback endpoint host '{host}' (only 127.0.0.1, localhost, or [::1] allowed)"
        ));
    }

    if let Some(port_str) = port_opt {
        validate_port(port_str)?;
    }

    Ok(())
}

/// Strictly validate a loopback HTTP probe request target (`port`, `method`, `path`).
///
/// Formal contract (PDD / sTLA+ `NoRemoteTelemetry` / Verus target):
/// - Rejects `port == 0`.
/// - Rejects empty, whitespace/CRLF-containing, or unsupported HTTP methods (only uppercase
///   `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`, `OPTIONS` are permitted).
/// - Rejects empty paths, paths not starting with `'/'`, and any whitespace, control chars,
///   CR/LF, or backslashes in `path`.
/// - Constructs `http://127.0.0.1:{port}{path}` and validates it via `validate_loopback_endpoint`.
#[allow(dead_code)]
pub fn validate_loopback_http_request(
    port: u16,
    method: &str,
    path: &str,
) -> Result<String, String> {
    if port == 0 {
        return Err("Loopback HTTP port must be >= 1".to_string());
    }
    if method.is_empty()
        || method.chars().any(|c| c.is_control() || c.is_whitespace())
        || !matches!(
            method,
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
        )
    {
        return Err(format!(
            "Unsupported or invalid HTTP method: '{method}' (allowed: GET, POST, PUT, PATCH, DELETE, HEAD, OPTIONS)"
        ));
    }
    if path.is_empty() || !path.starts_with('/') {
        return Err("Loopback HTTP request path must start with '/'".to_string());
    }
    if path.chars().any(|c| c.is_control() || c.is_whitespace()) || path.contains('\\') {
        return Err(
            "Loopback HTTP request path contains forbidden whitespace, control chars, or backslashes"
                .to_string(),
        );
    }

    let url = format!("http://127.0.0.1:{port}{path}");
    validate_loopback_endpoint(&url)?;
    Ok(url)
}

/// Strictly validate an HTTP request header `(name, value)` pair against CRLF/header injection.
///
/// Formal contract (PDD / Verus target):
/// - Header name must be non-empty, <= 256 bytes, and contain only RFC 9110 token characters.
/// - Header value must be <= 8192 bytes and contain zero CR (`\r`), LF (`\n`), or NUL (`\0`) bytes.
#[allow(dead_code)]
pub fn validate_http_header(name: &str, value: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 256 {
        return Err("HTTP header name must be 1..=256 bytes".to_string());
    }
    let valid_token = name.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    });
    if !valid_token {
        return Err(format!("Invalid HTTP header name: '{name}'"));
    }
    if value.len() > 8192 {
        return Err(format!("HTTP header '{name}' value exceeds 8192 bytes"));
    }
    if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(format!(
            "HTTP header '{name}' value contains forbidden CR/LF/NUL characters"
        ));
    }
    Ok(())
}

/// Fail-closed path guard before moving an item to macOS Trash in the Disk Explorer.
///
/// Formal contract (PDD / Verus target):
/// - Rejects empty paths, non-absolute paths, control chars, `.` / `..` traversal segments,
///   `/` and protected OS roots (`/System`, `/Library`, `/Applications`, `/usr`, `/bin`, `/sbin`,
///   `/var`, `/etc`, `/private`, `/Volumes`, `/Users`, `/tmp`, `/dev`, `/cores`),
///   everything inside immutable system trees (`/System`, `/usr`, `/bin`, `/sbin`, `/etc`,
///   `/private/etc`, `/dev`), `home_dir` itself (and its ancestors), and top-level protected
///   user directories (e.g. `home_dir/Library`, `home_dir/Downloads`, `home_dir/.ssh`).
#[allow(dead_code)]
pub fn is_safe_to_trash_path(path_str: &str, home_dir: &str) -> bool {
    if path_str.is_empty()
        || !path_str.starts_with('/')
        || path_str.chars().any(|c| c.is_control())
    {
        return false;
    }
    if home_dir.is_empty()
        || !home_dir.starts_with('/')
        || home_dir.chars().any(|c| c.is_control())
    {
        return false;
    }

    let segments: Vec<&str> = path_str.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() || segments.iter().any(|&s| s == ".." || s == ".") {
        return false;
    }
    let home_segments: Vec<&str> = home_dir.split('/').filter(|s| !s.is_empty()).collect();
    if home_segments.is_empty() || home_segments.iter().any(|&s| s == ".." || s == ".") {
        return false;
    }

    let normalized = format!("/{}", segments.join("/"));
    let norm_home = format!("/{}", home_segments.join("/"));

    const PROTECTED_EXACT_ROOTS: &[&str] = &[
        "/System",
        "/Library",
        "/Applications",
        "/usr",
        "/bin",
        "/sbin",
        "/var",
        "/etc",
        "/private",
        "/private/var",
        "/private/etc",
        "/private/tmp",
        "/Volumes",
        "/Users",
        "/tmp",
        "/dev",
        "/cores",
    ];
    if PROTECTED_EXACT_ROOTS.contains(&normalized.as_str()) {
        return false;
    }

    const IMMUTABLE_OS_TREES: &[&str] = &[
        "/System",
        "/usr",
        "/bin",
        "/sbin",
        "/etc",
        "/private/etc",
        "/dev",
    ];
    if IMMUTABLE_OS_TREES
        .iter()
        .any(|prefix| normalized.starts_with(&format!("{prefix}/")))
    {
        return false;
    }

    // Never allow trashing home_dir itself or any ancestor directory of home_dir (e.g. /Users).
    if normalized == norm_home || norm_home.starts_with(&format!("{normalized}/")) {
        return false;
    }

    // Protect critical top-level user directories inside home_dir themselves
    // (while still allowing trashing specific files/caches inside them).
    const PROTECTED_HOME_SUBDIRS: &[&str] = &[
        "Library",
        "Library/Caches",
        "Library/Application Support",
        "Library/Preferences",
        "Library/Keychains",
        "Desktop",
        "Documents",
        "Downloads",
        "Applications",
        "Pictures",
        "Movies",
        "Music",
        "Public",
        ".ssh",
        ".gnupg",
        ".config",
    ];
    for sub in PROTECTED_HOME_SUBDIRS {
        if normalized == format!("{norm_home}/{sub}") {
            return false;
        }
    }

    true
}

/// Explicit user-consent gate mirroring the sTLA+ `NoImplicitSystemWrite` invariant.
///
/// Formal contract (PDD / sTLA+ / Verus target):
/// - Returns `true` iff the system setting change was directly initiated by an explicit user action.
#[allow(dead_code)]
pub fn can_modify_system_setting(explicit_user_action: bool) -> bool {
    explicit_user_action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_url_validator_blocks_all_dangerous_schemes_and_control_chars() {
        for scheme in BLOCKED_URL_SCHEMES {
            let sample = format!("{scheme}://example.local/payload");
            assert!(
                validate_safe_url(&sample).is_err(),
                "expected scheme {scheme} to be blocked"
            );
            let upper = format!("{}://example.local/payload", scheme.to_ascii_uppercase());
            assert!(
                validate_safe_url(&upper).is_err(),
                "expected uppercase scheme {scheme} to be blocked"
            );
        }
        assert!(validate_safe_url("https://github.com/takyone/feather-hub").is_ok());
        assert!(validate_safe_url("obsidian://open?vault=notes").is_ok());
        assert!(validate_safe_url("https://example.com\nmalicious").is_err());
        assert!(validate_safe_url("https://").is_err());
    }

    #[test]
    fn policy_exec_and_ipc_gates_fail_closed_by_default() {
        assert!(!authorize_exec_provider("agentmixer", &[]));
        assert!(!authorize_exec_provider("", &["agentmixer".to_string()]));
        assert!(authorize_exec_provider(
            "agentmixer",
            &["agentmixer".to_string()]
        ));

        assert!(authorize_ipc_method("ping", false, false, false).is_ok());
        assert!(authorize_ipc_method("list_activities", false, false, false).is_ok());
        let focus_err = authorize_ipc_method("focus_activity", false, false, false).unwrap_err();
        assert!(focus_err.contains("~/.config/feather-hub/config.json"));
        assert!(focus_err.contains("FeatherHub"));
        assert!(authorize_ipc_method("list_recent_shots", false, false, false).is_err());
        assert!(authorize_ipc_method("list_clipboard", false, false, false).is_err());
        assert!(authorize_ipc_method("unknown_op", true, true, true).is_err());

        assert!(authorize_ipc_method("focus_activity", true, false, false).is_ok());
        assert!(authorize_ipc_method("list_recent_shots", false, true, false).is_ok());
        assert!(authorize_ipc_method("list_clipboard", false, false, true).is_ok());
    }

    #[test]
    fn policy_process_guard_and_shot_purge_preserve_invariants() {
        assert!(!is_safe_to_terminate(1, 500, 501, 501, "Safari"));
        assert!(!is_safe_to_terminate(500, 500, 501, 501, "feather-hub"));
        assert!(!is_safe_to_terminate(999, 500, 0, 501, "Safari"));
        for &sys in PROTECTED_PROCESS_NAMES {
            assert!(!is_safe_to_terminate(1234, 500, 501, 501, sys));
        }
        assert!(is_safe_to_terminate(1234, 500, 501, 501, "Safari"));

        // Pinned items are ALWAYS kept regardless of age or rank
        assert!(should_keep_shot_on_purge(true, u64::MAX, 3600, 9999, 10));
        // Unpinned within TTL and cap kept; past TTL or cap dropped
        assert!(should_keep_shot_on_purge(false, 3599, 3600, 10, 10));
        assert!(!should_keep_shot_on_purge(false, 3600, 3600, 1, 10));
        assert!(!should_keep_shot_on_purge(false, 100, 3600, 11, 10));
    }

    #[test]
    fn policy_loopback_endpoint_blocks_all_remote_and_spoofed_urls() {
        // Strictly allowed loopback forms
        for ok in [
            "http://127.0.0.1",
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/v1/embeddings",
            "http://127.0.0.1/v1/embeddings",
            "http://localhost",
            "http://localhost:11434/v1/embeddings",
            "http://LOCALHOST:8080/embed",
            "http://[::1]",
            "http://[::1]:8080",
            "http://[::1]:8080/v1/embeddings",
            "http://[::1]/v1/embeddings",
        ] {
            assert!(
                validate_loopback_endpoint(ok).is_ok(),
                "expected loopback endpoint to be accepted: {ok}"
            );
        }

        // Rejected remote, spoofed, userinfo, scheme, port, and control-char forms
        for bad in [
            "",
            " ",
            "https://127.0.0.1:8080/v1/embeddings",
            "https://evil.com/v1/embeddings",
            "http://evil.com/v1/embeddings",
            "http://127.0.0.1.evil.com/v1/embeddings",
            "http://localhost.evil.com:8080/v1/embeddings",
            "http://127.0.0.1@evil.com/v1/embeddings",
            "http://user@127.0.0.1:8080/v1/embeddings",
            "http://127.0.0.1\\@evil.com/v1/embeddings",
            "http://0.0.0.0:8080/v1/embeddings",
            "http://192.168.1.5:8080/v1/embeddings",
            "http://[::2]:8080/v1/embeddings",
            "http://[::1]evil.com/v1/embeddings",
            "http://127.0.0.1:/v1/embeddings",
            "http://127.0.0.1:0/v1/embeddings",
            "http://127.0.0.1:65536/v1/embeddings",
            "http://127.0.0.1:8080:9090/v1/embeddings",
            "http://127.0.0.1:8080/v1\n--output /tmp/pwn",
            "http://127.0.0.1:8080/v1 -o /tmp/pwn",
            "http://127.0.0.1?evil=1",
            "http://localhost#@evil.com",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_loopback_endpoint(bad).is_err(),
                "expected non-loopback/invalid endpoint to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn policy_trash_guard_protects_os_and_home_roots() {
        let home = "/Users/demo";

        for blocked in [
            "",
            "relative/path.txt",
            "Downloads/temp.zip",
            "/",
            "///",
            "/System",
            "/System/Library/CoreServices/Finder.app",
            "/Library",
            "/Applications",
            "/usr",
            "/usr/bin/env",
            "/bin",
            "/bin/sh",
            "/sbin",
            "/var",
            "/etc",
            "/etc/hosts",
            "/private",
            "/private/etc/passwd",
            "/private/var",
            "/Volumes",
            "/Users",
            "/Users/demo",
            "/Users/demo/",
            "/Users/demo/Library",
            "/Users/demo/Library/",
            "/Users/demo/Library/Caches",
            "/Users/demo/Library/Application Support",
            "/Users/demo/Downloads",
            "/Users/demo/Documents",
            "/Users/demo/.ssh",
            "/Users/demo/Downloads/../Documents/secret.txt",
            "/Users/demo/Library/.",
            "/Users/demo/Downloads/bad\nname.zip",
        ] {
            assert!(
                !is_safe_to_trash_path(blocked, home),
                "expected path to be blocked from trashing: {blocked}"
            );
        }

        // Empty or invalid home_dir fails closed
        assert!(!is_safe_to_trash_path("/Users/demo/Downloads/a.zip", ""));
        assert!(!is_safe_to_trash_path("/Users/demo/Downloads/a.zip", "relative"));

        // Safe user files & cache subdirs are permitted
        for allowed in [
            "/Users/demo/Downloads/temp.zip",
            "/Users/demo/Documents/scratch/old.log",
            "/Users/demo/Library/Caches/com.example.stale-cache",
            "/Applications/UnusedApp.app",
        ] {
            assert!(
                is_safe_to_trash_path(allowed, home),
                "expected path to be safe to trash: {allowed}"
            );
        }
    }

    #[test]
    fn policy_system_setting_gate_requires_explicit_user_action() {
        assert!(!can_modify_system_setting(false));
        assert!(can_modify_system_setting(true));
    }

    #[test]
    fn policy_scoped_ipc_authorization_enforces_every_capability_flag() {
        // ping always succeeds even when all capabilities are false
        assert!(authorize_ipc_method_scoped("ping", false, false, false, false, false, false).is_ok());

        // Activity read
        assert!(authorize_ipc_method_scoped("list_activities", false, true, true, true, true, true).is_err());
        assert!(authorize_ipc_method_scoped("list_providers", false, true, true, true, true, true).is_err());
        assert!(authorize_ipc_method_scoped("list_activities", true, false, false, false, false, false).is_ok());
        assert!(authorize_ipc_method_scoped("list_providers", true, false, false, false, false, false).is_ok());

        // Tasks read
        assert!(authorize_ipc_method_scoped("get_system_tasks", true, false, true, true, true, true).is_err());
        assert!(authorize_ipc_method_scoped("get_system_tasks", false, true, false, false, false, false).is_ok());

        // Disk diagnostics
        for m in [
            "disk_volume_summary",
            "disk_usage_breakdown",
            "disk_cleanup_diagnose",
        ] {
            assert!(authorize_ipc_method_scoped(m, true, true, false, true, true, true).is_err());
            assert!(authorize_ipc_method_scoped(m, false, false, true, false, false, false).is_ok());
        }

        // mac_overview requires at least one of activity / tasks / disk
        assert!(authorize_ipc_method_scoped("mac_overview", false, false, false, true, true, true).is_err());
        assert!(authorize_ipc_method_scoped("mac_overview", true, false, false, false, false, false).is_ok());
        assert!(authorize_ipc_method_scoped("mac_overview", false, true, false, false, false, false).is_ok());
        assert!(authorize_ipc_method_scoped("mac_overview", false, false, true, false, false, false).is_ok());

        // Sensitive opt-in capabilities
        assert!(authorize_ipc_method_scoped("focus_activity", true, true, true, false, true, true).is_err());
        assert!(authorize_ipc_method_scoped("focus_activity", false, false, false, true, false, false).is_ok());

        assert!(authorize_ipc_method_scoped("list_recent_shots", true, true, true, true, false, true).is_err());
        assert!(authorize_ipc_method_scoped("list_recent_shots", false, false, false, false, true, false).is_ok());

        assert!(authorize_ipc_method_scoped("list_clipboard", true, true, true, true, true, false).is_err());
        assert!(authorize_ipc_method_scoped("list_clipboard", false, false, false, false, false, true).is_ok());

        // Unknown fails closed
        assert_eq!(
            authorize_ipc_method_scoped("delete_disk_file", true, true, true, true, true, true),
            Err("Unknown IPC method")
        );
    }

    #[test]
    fn policy_domain_exclusion_and_url_sanitization_work() {
        let excluded = vec![
            "".to_string(),
            "   ".to_string(),
            "1password".to_string(),
            "accounts.google".to_string(),
            "bank".to_string(),
        ];

        assert!(is_domain_excluded(
            Some("https://my.1PASSWORD.com/vaults"),
            "Vault",
            &excluded
        ));
        assert!(is_domain_excluded(
            Some("https://accounts.google.com/signin"),
            "Sign in",
            &excluded
        ));
        assert!(is_domain_excluded(
            None,
            "My Online Bank Statement",
            &excluded
        ));
        assert!(!is_domain_excluded(
            Some("https://doc.rust-lang.org/std/"),
            "Rust Standard Library",
            &excluded
        ));
        assert!(!is_domain_excluded(
            Some("https://example.com"),
            "Example",
            &["".to_string(), "  ".to_string()]
        ));

        // URL sanitization
        assert_eq!(
            sanitize_url_for_agent("https://example.com/path?token=abc#sec", false, true),
            None
        );
        assert_eq!(
            sanitize_url_for_agent("https://example.com/path?token=abc#sec", false, false),
            None
        );
        assert_eq!(
            sanitize_url_for_agent("https://example.com/path?token=abc#sec", true, true),
            Some("https://example.com/path".to_string())
        );
        assert_eq!(
            sanitize_url_for_agent("https://example.com/path#frag?k=v", true, true),
            Some("https://example.com/path".to_string())
        );
        assert_eq!(
            sanitize_url_for_agent("https://example.com/path?token=abc#sec", true, false),
            Some("https://example.com/path?token=abc#sec".to_string())
        );
        assert_eq!(
            sanitize_url_for_agent("https://example.com/clean", true, true),
            Some("https://example.com/clean".to_string())
        );
        assert_eq!(sanitize_url_for_agent("   ", true, true), None);
    }

    #[test]
    fn policy_secret_redactor_masks_all_patterns_without_corrupting_utf8() {
        let pem = "prefix\n-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAsecretdata\n-----END RSA PRIVATE KEY-----\nsuffix";
        assert_eq!(redact_secret_patterns(pem), "prefix\n[REDACTED]\nsuffix");

        let truncated_pem = "key:\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAA";
        assert_eq!(redact_secret_patterns(truncated_pem), "key:\n[REDACTED]");

        let bearer = "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig done";
        let redacted_bearer = redact_secret_patterns(bearer);
        assert_eq!(redacted_bearer, "Authorization: Bearer [REDACTED] done");
        // Idempotent on second pass
        assert_eq!(redact_secret_patterns(&redacted_bearer), redacted_bearer);

        let tokens = [
            "sk-proj-1234567890abcdef",
            "ghp_1234567890abcdef1234",
            "gho_abcdef1234567890",
            "github_pat_11ABCDEF0123456789_xyz",
            "AIzaSyD-1234567890abcdef",
            "AKIAIOSFODNN7EXAMPLE",
            "xoxb-1234567890-abcdef",
            "xoxp-9876543210-zyxwvu",
            "glpat-abcdef1234567890",
        ];
        for tok in tokens {
            let input = format!("日本語テスト token={tok} 🚀");
            let out = redact_secret_patterns(&input);
            assert!(
                !out.contains(tok),
                "expected token {tok} to be redacted in '{out}'"
            );
            assert_eq!(out, "日本語テスト token=[REDACTED] 🚀");
        }

        // Normal prose and non-secret hyphenated words remain untouched
        let safe_prose = "Bearer of good news: ask-me about disk-space and task-12345678 in 日本語";
        assert_eq!(redact_secret_patterns(safe_prose), safe_prose);
    }

    #[test]
    fn policy_disk_diagnostic_path_validates_strictly() {
        for ok in [
            "/",
            "/Users/demo",
            "/Users/demo/Library/Caches",
            "/Applications",
            "/Users/demo/my..folder",
        ] {
            assert!(
                is_safe_disk_diagnostic_path(ok),
                "expected diagnostic path to be accepted: {ok}"
            );
        }

        for bad in [
            "",
            "relative/path",
            "./local",
            "~/Downloads",
            "/Users/demo/../etc",
            "/Users/demo/..",
            "/../etc/passwd",
            "/Users/demo/bad\0path",
            "/Users/demo/bad\npath",
            "/Users/demo/bad\tpath",
        ] {
            assert!(
                !is_safe_disk_diagnostic_path(bad),
                "expected diagnostic path to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn policy_jobs_ipc_authorization_is_fail_closed_by_default() {
        let read_methods = ["list_jobs", "get_job_status", "get_job_logs"];
        let control_methods = [
            "start_job",
            "stop_job",
            "restart_job",
            "run_job",
            "probe_job_http",
            "probe_job_mcp",
            "call_job_mcp_tool",
            "register_job",
            "unregister_job",
        ];

        for m in read_methods {
            assert!(is_jobs_ipc_method(m));
            assert!(authorize_jobs_ipc_method(m, false, false).is_err());
            assert!(authorize_jobs_ipc_method(m, false, true).is_err());
            assert!(authorize_jobs_ipc_method(m, true, false).is_ok());
            assert!(authorize_jobs_ipc_method(m, true, true).is_ok());
        }

        for m in control_methods {
            assert!(is_jobs_ipc_method(m));
            assert!(authorize_jobs_ipc_method(m, false, false).is_err());
            assert!(authorize_jobs_ipc_method(m, true, false).is_err());
            assert!(authorize_jobs_ipc_method(m, false, true).is_ok());
            assert!(authorize_jobs_ipc_method(m, true, true).is_ok());
        }

        assert!(!is_jobs_ipc_method("delete_job"));
        assert!(!is_jobs_ipc_method("ping"));
        assert_eq!(
            authorize_jobs_ipc_method("delete_job", true, true),
            Err("Unknown IPC method")
        );
    }

    #[test]
    fn policy_loopback_http_request_and_header_validation_block_injection() {
        assert_eq!(
            validate_loopback_http_request(8080, "GET", "/health").unwrap(),
            "http://127.0.0.1:8080/health"
        );
        assert_eq!(
            validate_loopback_http_request(3000, "POST", "/mcp?v=1").unwrap(),
            "http://127.0.0.1:3000/mcp?v=1"
        );
        for m in ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"] {
            assert!(validate_loopback_http_request(8000, m, "/").is_ok());
        }

        // Port 0 rejected
        assert!(validate_loopback_http_request(0, "GET", "/").is_err());
        // Invalid or CRLF methods rejected
        for bad_method in ["", "get", "TRACE", "CONNECT", "GET\r\nHost: evil.com", "GET /"] {
            assert!(
                validate_loopback_http_request(8080, bad_method, "/").is_err(),
                "expected method '{bad_method}' to be rejected"
            );
        }
        // Invalid, relative, whitespace, backslash, or CRLF paths rejected
        for bad_path in [
            "",
            "health",
            "http://evil.com/x",
            "/health HTTP/1.1",
            "/health\r\nX-Injected: 1",
            "/health\nfoo",
            "/a\\b",
        ] {
            assert!(
                validate_loopback_http_request(8080, "GET", bad_path).is_err(),
                "expected path '{bad_path}' to be rejected"
            );
        }

        // Header validation
        assert!(validate_http_header("Content-Type", "application/json").is_ok());
        assert!(validate_http_header("Mcp-Session-Id", "abc-123").is_ok());
        assert!(validate_http_header("", "val").is_err());
        assert!(validate_http_header("Bad Name", "val").is_err());
        assert!(validate_http_header("X-Bad:Colon", "val").is_err());
        assert!(validate_http_header("X-Test", "ok\r\nInjected: yes").is_err());
        assert!(validate_http_header("X-Test", "ok\nInjected: yes").is_err());
        assert!(validate_http_header("X-Test", "ok\0nul").is_err());
    }

    #[test]
    fn policy_gateway_ipc_authorization_is_fail_closed() {
        let all_methods = [
            "gateway_status",
            "gateway_list_direct_tools",
            "gateway_search_tools",
            "gateway_call_tool",
            "gateway_refresh",
        ];
        for m in all_methods {
            assert!(is_gateway_ipc_method(m));
            // Gateway disabled -> always denied
            assert!(authorize_gateway_ipc_method(m, false, true, true).is_err());
            // Profile disabled/unknown -> always denied
            assert!(authorize_gateway_ipc_method(m, true, false, true).is_err());
            // All enabled -> allowed
            assert!(authorize_gateway_ipc_method(m, true, true, true).is_ok());
        }

        // gateway_status is allowed whenever gateway_enabled && profile_enabled, even if allow_gateway_tools is false
        assert!(authorize_gateway_ipc_method("gateway_status", true, true, false).is_ok());
        for m in [
            "gateway_list_direct_tools",
            "gateway_search_tools",
            "gateway_call_tool",
            "gateway_refresh",
        ] {
            assert!(authorize_gateway_ipc_method(m, true, true, false).is_err());
        }

        // Unknown methods fail closed
        assert!(!is_gateway_ipc_method("gateway_delete_secret"));
        assert!(!is_gateway_ipc_method("ping"));
        assert_eq!(
            authorize_gateway_ipc_method("gateway_delete_secret", true, true, true),
            Err("Unknown IPC method")
        );
    }

    #[test]
    fn policy_gateway_task_ipc_methods_are_recognized_and_fail_closed() {
        let task_methods = [
            "gateway_task_get",
            "gateway_task_result",
            "gateway_task_cancel",
            "gateway_task_list",
            "gateway_task_update",
        ];

        for m in task_methods {
            assert!(
                is_gateway_ipc_method(m),
                "expected {m} to be recognized as a gateway IPC method"
            );
            // Default / all-false fails closed
            assert!(authorize_gateway_ipc_method(m, false, false, false).is_err());
            // Gateway disabled -> denied
            assert!(authorize_gateway_ipc_method(m, false, true, true).is_err());
            // Profile disabled -> denied
            assert!(authorize_gateway_ipc_method(m, true, false, true).is_err());
            // Profile gateway tools disabled -> denied (just like gateway_call_tool)
            assert!(authorize_gateway_ipc_method(m, true, true, false).is_err());
            // All three flags enabled -> allowed
            assert!(authorize_gateway_ipc_method(m, true, true, true).is_ok());
        }

        assert!(!is_gateway_ipc_method("gateway_task_delete"));
        assert_eq!(
            authorize_gateway_ipc_method("gateway_task_delete", true, true, true),
            Err("Unknown IPC method")
        );
    }

    #[test]
    fn policy_gateway_job_authorization_and_direct_tool_namespacing() {
        // Off / empty / unknown expose mode always denied
        assert!(!authorize_gateway_job("github-mcp", "off", &[]));
        assert!(!authorize_gateway_job("github-mcp", "", &[]));
        assert!(!authorize_gateway_job("github-mcp", "unknown", &[]));
        assert!(!authorize_gateway_job("", "direct", &[]));
        assert!(!authorize_gateway_job("   ", "lazy", &[]));

        // Empty allowlist permits all Lazy & Direct exposed jobs
        assert!(authorize_gateway_job("github-mcp", "lazy", &[]));
        assert!(authorize_gateway_job("github-mcp", "direct", &[]));

        // Non-empty allowlist restricts strictly to listed IDs
        let allow = vec!["github-mcp".to_string(), "linear-mcp".to_string()];
        assert!(authorize_gateway_job("github-mcp", "lazy", &allow));
        assert!(authorize_gateway_job("linear-mcp", "direct", &allow));
        assert!(!authorize_gateway_job("slack-mcp", "direct", &allow));
        assert!(!authorize_gateway_job("github-mcp", "off", &allow));

        // Direct tool name formatting & unambiguous parsing
        let direct = format_gateway_direct_tool_name("github-mcp", "create_issue");
        assert_eq!(direct, "gw__github-mcp__create_issue");
        assert_eq!(
            parse_gateway_direct_tool_name(&direct),
            Some(("github-mcp", "create_issue"))
        );

        // Preserves double underscore inside tool_name cleanly
        let nested = format_gateway_direct_tool_name("db-mcp", "sql__query");
        assert_eq!(nested, "gw__db-mcp__sql__query");
        assert_eq!(
            parse_gateway_direct_tool_name(&nested),
            Some(("db-mcp", "sql__query"))
        );

        // Sanitizes invalid MCP chars into valid [a-zA-Z0-9_-]
        let sanitized = format_gateway_direct_tool_name("my.mcp/1", "fs.read:file");
        assert_eq!(sanitized, "gw__my_mcp_1__fs_read_file");
        assert!(sanitized
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
        assert_eq!(
            parse_gateway_direct_tool_name(&sanitized),
            Some(("my_mcp_1", "fs_read_file"))
        );

        // Rejects malformed direct tool names
        for bad in [
            "",
            "gw__",
            "gw____tool",
            "gw__job__",
            "gw__onlyone",
            "other__job__tool",
            "gw__job__bad tool",
            "gw__bad.job__tool",
        ] {
            assert_eq!(
                parse_gateway_direct_tool_name(bad),
                None,
                "expected malformed direct name to be rejected: '{bad}'"
            );
        }
    }

    #[test]
    fn policy_scrub_secret_values_redacts_exact_and_pattern_secrets() {
        let secrets = vec![
            "short".to_string(), // 5 chars -> ignored (< 6 chars)
            "my-super-secret-value".to_string(),
            "my-super-secret-value-extended".to_string(),
            "".to_string(),
        ];

        let raw = "short ok, val1=my-super-secret-value-extended val2=my-super-secret-value tok=ghp_1234567890abcdef1234";
        let exact_only = scrub_exact_secret_values(raw, &secrets);
        assert!(exact_only.contains("short ok"));
        assert!(!exact_only.contains("my-super-secret-value"));
        assert!(!exact_only.contains("-extended"));
        assert_eq!(
            exact_only,
            "short ok, val1=[REDACTED_SECRET] val2=[REDACTED_SECRET] tok=ghp_1234567890abcdef1234"
        );

        let full = scrub_secret_values(raw, &secrets);
        assert_eq!(
            full,
            "short ok, val1=[REDACTED_SECRET] val2=[REDACTED_SECRET] tok=[REDACTED]"
        );
        assert_eq!(scrub_secret_values("", &secrets), "");
    }

    #[test]
    fn policy_hub_search_requires_at_least_one_read_capability() {
        // All 7 disabled -> fail closed naming all 3 domains and settings guidance
        let err = authorize_hub_search(false, false, false, false, false, false, false)
            .expect_err("all-false hub_search must fail closed");
        assert!(
            err.contains("Services")
                && err.contains("Context")
                && err.contains("System")
                && err.contains("FeatherHub MCP & Agent Settings"),
            "unexpected error message: {err}"
        );

        // Enabling any single capability across Services, Context, or System allows hub_search
        assert!(authorize_hub_search(true, false, false, false, false, false, false).is_ok());
        assert!(authorize_hub_search(false, true, false, false, false, false, false).is_ok());
        assert!(authorize_hub_search(false, false, true, false, false, false, false).is_ok());
        assert!(authorize_hub_search(false, false, false, true, false, false, false).is_ok());
        assert!(authorize_hub_search(false, false, false, false, true, false, false).is_ok());
        assert!(authorize_hub_search(false, false, false, false, false, true, false).is_ok());
        assert!(authorize_hub_search(false, false, false, false, false, false, true).is_ok());

        // All enabled -> allowed
        assert!(authorize_hub_search(true, true, true, true, true, true, true).is_ok());
    }
}
