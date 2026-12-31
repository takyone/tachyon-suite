//! Pure, zero-FFI, `#[forbid(unsafe_code)]` security & data-integrity policy core for TachyonHub.
//!
//! Core fail-closed validators, secret scrubbers, system guards, and ACL gates delegate directly
//! to the Verus-verified `tachyon-policy` workspace crate so TachyonHub executes the exact
//! mathematically verified policy core.

#[allow(unused_imports)]
pub use tachyon_policy::{
    BLOCKED_URL_SCHEMES, MAX_URL_BYTES, PROTECTED_PROCESS_NAMES, authorize_exec_provider,
    authorize_gateway_ipc_method, authorize_hub_search, authorize_ipc_method_scoped,
    authorize_jobs_ipc_method, glob_match, is_gateway_ipc_method, is_jobs_ipc_method,
    is_safe_to_trash_path, redact_secret_patterns, scrub_exact_secret_values,
};

/// Validate a URL before passing it to `/usr/bin/open` (never through a shell).
pub fn validate_safe_url(url: &str) -> Result<(), String> {
    tachyon_policy::validate_safe_url(url).map_err(str::to_string)
}

/// Fail-closed authorization gate for local Unix socket IPC / MCP RPC methods.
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
                Err("Focus actions are disabled by default. To opt in, set `agent_api.allow_focus_actions` to `true` in `~/.config/tachyon-hub/config.json` and restart TachyonHub.")
            }
        }
        "list_recent_shots" => {
            if allow_shots {
                Ok(())
            } else {
                Err("Reading recent shots is disabled by default. To opt in, set `agent_api.allow_shots_read` to `true` in `~/.config/tachyon-hub/config.json` and restart TachyonHub.")
            }
        }
        "list_clipboard" => {
            if allow_clipboard {
                Ok(())
            } else {
                Err("Reading clipboard history is disabled by default. To opt in, set `agent_api.allow_clipboard_read` to `true` in `~/.config/tachyon-hub/config.json` and restart TachyonHub.")
            }
        }
        _ => Err("Unknown IPC method"),
    }
}

/// Fail-closed authorization gate checking whether a specific MCP job is accessible via the Gateway
/// for an agent profile's `allowed_mcp_jobs` list (delegates directly to `tachyon_policy::authorize_gateway_job`).
#[allow(dead_code)]
pub fn authorize_gateway_job(
    job_id: &str,
    expose_mode_str: &str,
    allowed_mcp_jobs: &[String],
) -> bool {
    let expose_off = !matches!(expose_mode_str, "lazy" | "direct");
    tachyon_policy::authorize_gateway_job(job_id, expose_off, allowed_mcp_jobs).is_ok()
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
#[allow(dead_code)]
pub fn format_gateway_direct_tool_name(job_id: &str, tool_name: &str) -> String {
    let safe_job = sanitize_mcp_tool_segment(job_id, true);
    let safe_tool = sanitize_mcp_tool_segment(tool_name, false);
    format!("gw__{safe_job}__{safe_tool}")
}

/// Parse a gateway direct tool name `gw__<job_id>__<tool_name>` back into `(job_id, tool_name)`.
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

/// Scrub known Keychain secret values AND apply pattern-based secret redaction
/// (delegates directly to `tachyon_policy::scrub_all_secrets`).
#[allow(dead_code)]
pub fn scrub_secret_values(text: &str, secret_values: &[String]) -> String {
    tachyon_policy::scrub_all_secrets(text, secret_values)
}

/// Check whether an Activity item matches any excluded domain/keyword pattern (case-insensitive).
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

/// Fail-closed validation for read-only disk diagnostic path arguments.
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

/// Process termination safety guard for the Task Manager
/// (delegates directly to `tachyon_policy::is_safe_to_terminate`).
pub fn is_safe_to_terminate(
    pid: i32,
    self_pid: i32,
    proc_uid: u32,
    my_uid: u32,
    name: &str,
) -> bool {
    proc_uid == my_uid
        && tachyon_policy::is_safe_to_terminate(
            pid,
            self_pid,
            tachyon_policy::is_critical_system_process(name),
        )
}

/// Auto-deletion retention policy for temporary screenshots & recordings (`Shots` vault).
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

/// Strictly validate that a local semantic-embeddings endpoint targets ONLY loopback HTTP
/// (delegates directly to `tachyon_policy::validate_loopback_endpoint`).
pub fn validate_loopback_endpoint(url: &str) -> Result<(), String> {
    tachyon_policy::validate_loopback_endpoint(url).map_err(str::to_string)
}

/// Strictly validate a loopback HTTP probe request target (`port`, `method`, `path`)
/// (delegates directly to `tachyon_policy::validate_loopback_http_request`).
#[allow(dead_code)]
pub fn validate_loopback_http_request(
    port: u16,
    method: &str,
    path: &str,
) -> Result<String, String> {
    tachyon_policy::validate_loopback_http_request(port, method, path).map_err(str::to_string)
}

/// Strictly validate an HTTP request header `(name, value)` pair against CRLF/header injection
/// (delegates directly to `tachyon_policy::validate_http_header`).
#[allow(dead_code)]
pub fn validate_http_header(name: &str, value: &str) -> Result<(), String> {
    tachyon_policy::validate_http_header(name, value).map_err(str::to_string)
}

/// Explicit user-consent gate mirroring the sTLA+ `NoImplicitSystemWrite` invariant.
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
        assert!(validate_safe_url("https://github.com/takyone/tachyon-suite").is_ok());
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
        assert!(focus_err.contains("~/.config/tachyon-hub/config.json"));
        assert!(focus_err.contains("TachyonHub"));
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
        assert!(!is_safe_to_terminate(500, 500, 501, 501, "tachyon-hub"));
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
            "abc".to_string(), // 3 chars -> ignored (< 4 chars)
            "my-super-secret-value".to_string(),
            "my-super-secret-value-extended".to_string(),
            "".to_string(),
        ];

        let raw = "abc ok, val1=my-super-secret-value-extended val2=my-super-secret-value tok=ghp_1234567890abcdef1234";
        let exact_only = scrub_exact_secret_values(raw, &secrets);
        assert!(exact_only.contains("abc ok"));
        assert!(!exact_only.contains("my-super-secret-value"));
        assert!(!exact_only.contains("-extended"));
        assert_eq!(
            exact_only,
            "abc ok, val1=[REDACTED] val2=[REDACTED] tok=ghp_1234567890abcdef1234"
        );

        let full = scrub_secret_values(raw, &secrets);
        assert_eq!(
            full,
            "abc ok, val1=[REDACTED] val2=[REDACTED] tok=[REDACTED]"
        );
        assert_eq!(scrub_secret_values("", &secrets), "");
    }

    #[test]
    fn policy_hub_search_requires_at_least_one_read_capability() {
        // All 7 disabled -> fail closed naming read capability and TachyonHub
        let err = authorize_hub_search(false, false, false, false, false, false, false)
            .expect_err("all-false hub_search must fail closed");
        assert!(
            err.contains("read capability") && err.contains("TachyonHub"),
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
