//! Pure, deterministic access-control evaluation and linear glob matching
//! for Tachyon Suite's local IPC and MCP Gateway surfaces.
//!
//! All decision functions are side-effect-free and fail closed whenever an
//! explicit capability flag is disabled or an identifier is unrecognized.

/// Effect of a declarative IAM/Cedar-style access-control rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleEffect {
    Allow,
    Deny,
}

/// Outcome of evaluating a request against explicit deny/allow rules and a
/// default fallback posture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessDecision {
    Allowed,
    DeniedImplicit,
    DeniedExplicit,
}

impl AccessDecision {
    /// Returns `true` iff access is granted.
    #[inline]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

/// Bounded iterative glob matcher supporting `*` (0 or more chars) and `?`
/// (exactly 1 char).
///
/// Uses a two-pointer scan with a single backtrack marker (`star_idx`), so
/// worst-case work is strictly bounded without recursion or exponential
/// backtracking even on pathological patterns such as `"a*a*a*a*a*b"`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx: usize = 0;

    while t < txt.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == txt[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star_idx = Some(p);
            match_idx = t;
            p += 1;
        } else if let Some(star) = star_idx {
            p = star + 1;
            match_idx += 1;
            t = match_idx;
        } else {
            return false;
        }
    }

    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }

    p == pat.len()
}

/// Evaluates IAM/Cedar-style access precedence:
/// - `explicit_deny == true` always yields `AccessDecision::DeniedExplicit`
///   (explicit deny overrides explicit allow and default allow).
/// - `!explicit_deny && explicit_allow` yields `AccessDecision::Allowed`.
/// - Otherwise, `default_allow == true` yields `AccessDecision::Allowed` and
///   `default_allow == false` fails closed with `AccessDecision::DeniedImplicit`.
#[inline]
pub const fn evaluate_iam_access(
    explicit_deny: bool,
    explicit_allow: bool,
    default_allow: bool,
) -> AccessDecision {
    if explicit_deny {
        AccessDecision::DeniedExplicit
    } else if explicit_allow || default_allow {
        AccessDecision::Allowed
    } else {
        AccessDecision::DeniedImplicit
    }
}

/// Evaluates a slice of `(RuleEffect, service_pattern, tool_pattern)` rules
/// against a `(service, tool)` pair using `glob_match` and `evaluate_iam_access`.
pub fn evaluate_acl_rules(
    rules: &[(RuleEffect, &str, &str)],
    service: &str,
    tool: &str,
    default_allow: bool,
) -> AccessDecision {
    let mut explicit_deny = false;
    let mut explicit_allow = false;

    for &(effect, service_pat, tool_pat) in rules {
        if glob_match(service_pat, service) && glob_match(tool_pat, tool) {
            match effect {
                RuleEffect::Deny => explicit_deny = true,
                RuleEffect::Allow => explicit_allow = true,
            }
        }
    }

    evaluate_iam_access(explicit_deny, explicit_allow, default_allow)
}

/// Fine-grained, fail-closed capability gate for local Unix socket IPC / MCP
/// RPC methods exposed by TachyonHub.
///
/// - `"ping"` is always allowed for liveness checks.
/// - Every read or mutating method requires its corresponding opt-in flag.
/// - `"mac_overview"` requires at least one read capability (`allow_activity`,
///   `allow_tasks`, or `allow_disk`).
/// - Unknown methods always fail closed.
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
                Err("Activity read access is disabled in TachyonHub MCP & Agent Settings.")
            }
        }
        "get_system_tasks" => {
            if allow_tasks {
                Ok(())
            } else {
                Err("System tasks read access is disabled in TachyonHub MCP & Agent Settings.")
            }
        }
        "disk_volume_summary" | "disk_usage_breakdown" | "disk_cleanup_diagnose" => {
            if allow_disk {
                Ok(())
            } else {
                Err("Disk diagnostics are disabled in TachyonHub MCP & Agent Settings.")
            }
        }
        "mac_overview" => {
            if allow_activity || allow_tasks || allow_disk {
                Ok(())
            } else {
                Err("Mac overview requires at least one read capability (Activity, Tasks, or Disk Diagnostics).")
            }
        }
        "focus_activity" => {
            if allow_focus {
                Ok(())
            } else {
                Err("Focus actions are disabled by default in TachyonHub MCP & Agent Settings.")
            }
        }
        "list_recent_shots" => {
            if allow_shots {
                Ok(())
            } else {
                Err("Reading recent shots is disabled by default in TachyonHub MCP & Agent Settings.")
            }
        }
        "list_clipboard" => {
            if allow_clipboard {
                Ok(())
            } else {
                Err("Reading clipboard history is disabled by default in TachyonHub MCP & Agent Settings.")
            }
        }
        _ => Err("Unknown IPC method"),
    }
}

/// Fail-closed authorization gate for unified `hub_search` across Services,
/// Context, and System domains.
///
/// Permits search iff at least one of the 7 read capabilities is enabled.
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
        Err("Unified hub search requires at least one read capability to be enabled in TachyonHub.")
    }
}

/// Returns `true` iff `method` belongs to TachyonHub's MCP Gateway surface.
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

/// Fail-closed authorization gate for TachyonHub MCP Gateway IPC methods.
///
/// - Unknown methods fail closed immediately.
/// - Every gateway method requires `gateway_enabled && profile_enabled`.
/// - `"gateway_status"` is permitted once `gateway_enabled && profile_enabled`.
/// - All remaining gateway methods additionally require `allow_gateway_tools`.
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
        return Err("MCP Gateway is disabled by default in TachyonHub.");
    }
    if !profile_enabled {
        return Err("This agent pairing profile is disabled or unrecognized in TachyonHub.");
    }
    if method == "gateway_status" {
        return Ok(());
    }
    if allow_gateway_tools {
        Ok(())
    } else {
        Err("Gateway tool access is disabled for this agent pairing profile.")
    }
}

/// Fail-closed authorization gate checking whether a specific MCP job is
/// accessible via the Gateway for an agent profile's `allowed_jobs` list.
///
/// - Rejects empty/whitespace job IDs and the reserved `"__none__"` sentinel.
/// - Rejects jobs whose exposure is turned off (`expose_off == true`).
/// - When `allowed_jobs` is empty, any exposed job is permitted.
/// - Otherwise permits `job_id` iff it appears verbatim in `allowed_jobs`.
pub fn authorize_gateway_job(
    job_id: &str,
    expose_off: bool,
    allowed_jobs: &[String],
) -> Result<(), &'static str> {
    if job_id.trim().is_empty() || job_id == "__none__" {
        return Err("Job identifier must be non-empty and not a reserved sentinel.");
    }
    if expose_off {
        return Err("Job is not exposed to the MCP Gateway.");
    }
    if allowed_jobs.is_empty() || allowed_jobs.iter().any(|allowed| allowed == job_id) {
        Ok(())
    } else {
        Err("Job is not in this profile's allowed job list.")
    }
}

/// Fail-closed authorization for external Activity Provider `exec` actions.
pub fn authorize_exec_provider(provider_id: &str, allowed_exec_providers: &[String]) -> bool {
    !provider_id.is_empty() && allowed_exec_providers.iter().any(|p| p == provider_id)
}

/// Returns `true` iff `method` belongs to TachyonHub's Jobs & Services surface.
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

/// Fail-closed authorization gate for Jobs & Services IPC methods.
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
                Err("Jobs read access is disabled by default in TachyonHub.")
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
                Err("Jobs control access is disabled by default in TachyonHub.")
            }
        }
        _ => Err("Unknown IPC method"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_match_basic_and_pathological() {
        assert!(glob_match("*", "anything"));
        assert!(glob_match("gh_*", "gh_list_issues"));
        assert!(!glob_match("gh_*", "git_status"));
        assert!(glob_match("tool_?", "tool_1"));
        assert!(!glob_match("tool_?", "tool_12"));
        assert!(glob_match("a*b*c", "axxxbyyyc"));
        assert!(!glob_match("a*b*c", "axxxbyyy"));
        assert!(glob_match("", ""));
        assert!(!glob_match("", "x"));
        assert!(glob_match("***", ""));

        // Pathological pattern completes linearly without exponential blowup.
        let pat = "a*a*a*a*a*a*a*a*a*a*b";
        let txt = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert!(!glob_match(pat, txt));
    }

    #[test]
    fn iam_deny_overrides_allow_and_fails_closed() {
        assert_eq!(
            evaluate_iam_access(true, true, true),
            AccessDecision::DeniedExplicit
        );
        assert_eq!(
            evaluate_iam_access(true, false, true),
            AccessDecision::DeniedExplicit
        );
        assert_eq!(
            evaluate_iam_access(false, true, false),
            AccessDecision::Allowed
        );
        assert_eq!(
            evaluate_iam_access(false, false, false),
            AccessDecision::DeniedImplicit
        );
        assert_eq!(
            evaluate_iam_access(false, false, true),
            AccessDecision::Allowed
        );
        assert!(!AccessDecision::DeniedExplicit.is_allowed());
        assert!(!AccessDecision::DeniedImplicit.is_allowed());
        assert!(AccessDecision::Allowed.is_allowed());
    }

    #[test]
    fn evaluate_acl_rules_combines_globs_with_deny_precedence() {
        let rules = [
            (RuleEffect::Allow, "github", "*"),
            (RuleEffect::Deny, "github", "delete_*"),
        ];
        assert_eq!(
            evaluate_acl_rules(&rules, "github", "list_issues", false),
            AccessDecision::Allowed
        );
        assert_eq!(
            evaluate_acl_rules(&rules, "github", "delete_repo", false),
            AccessDecision::DeniedExplicit
        );
        assert_eq!(
            evaluate_acl_rules(&rules, "linear", "list_issues", false),
            AccessDecision::DeniedImplicit
        );
    }

    #[test]
    fn authorize_ipc_method_scoped_is_fail_closed() {
        assert!(authorize_ipc_method_scoped("ping", false, false, false, false, false, false).is_ok());
        assert!(authorize_ipc_method_scoped("list_activities", false, false, false, false, false, false).is_err());
        assert!(authorize_ipc_method_scoped("list_activities", true, false, false, false, false, false).is_ok());
        assert!(authorize_ipc_method_scoped("get_system_tasks", false, true, false, false, false, false).is_ok());
        assert!(authorize_ipc_method_scoped("disk_volume_summary", false, false, true, false, false, false).is_ok());
        assert!(authorize_ipc_method_scoped("mac_overview", false, false, false, false, false, false).is_err());
        assert!(authorize_ipc_method_scoped("mac_overview", false, false, true, false, false, false).is_ok());
        assert!(authorize_ipc_method_scoped("focus_activity", false, false, false, true, false, false).is_ok());
        assert!(authorize_ipc_method_scoped("list_recent_shots", false, false, false, false, true, false).is_ok());
        assert!(authorize_ipc_method_scoped("list_clipboard", false, false, false, false, false, true).is_ok());
        assert!(authorize_ipc_method_scoped("unknown_rpc", true, true, true, true, true, true).is_err());
    }

    #[test]
    fn authorize_hub_search_requires_any_read_capability() {
        assert!(authorize_hub_search(false, false, false, false, false, false, false).is_err());
        assert!(authorize_hub_search(false, false, false, false, false, false, true).is_ok());
        assert!(authorize_hub_search(true, false, false, false, false, false, false).is_ok());
    }

    #[test]
    fn authorize_gateway_ipc_and_job_gates() {
        assert!(authorize_gateway_ipc_method("gateway_status", false, true, true).is_err());
        assert!(authorize_gateway_ipc_method("gateway_status", true, false, true).is_err());
        assert!(authorize_gateway_ipc_method("gateway_status", true, true, false).is_ok());
        assert!(authorize_gateway_ipc_method("gateway_call_tool", true, true, false).is_err());
        assert!(authorize_gateway_ipc_method("gateway_call_tool", true, true, true).is_ok());
        assert!(authorize_gateway_ipc_method("not_a_method", true, true, true).is_err());

        let allowlist = vec!["github".to_string(), "linear".to_string()];
        assert!(authorize_gateway_job("", false, &[]).is_err());
        assert!(authorize_gateway_job("__none__", false, &[]).is_err());
        assert!(authorize_gateway_job("github", true, &[]).is_err());
        assert!(authorize_gateway_job("github", false, &[]).is_ok());
        assert!(authorize_gateway_job("github", false, &allowlist).is_ok());
        assert!(authorize_gateway_job("slack", false, &allowlist).is_err());
        assert!(authorize_gateway_job("github", false, &["__none__".to_string()]).is_err());
    }

    #[test]
    fn authorize_jobs_and_exec_provider_are_fail_closed() {
        assert!(is_jobs_ipc_method("list_jobs"));
        assert!(is_jobs_ipc_method("run_job"));
        assert!(!is_jobs_ipc_method("ping"));

        assert!(authorize_jobs_ipc_method("list_jobs", false, true).is_err());
        assert!(authorize_jobs_ipc_method("list_jobs", true, false).is_ok());
        assert!(authorize_jobs_ipc_method("run_job", true, false).is_err());
        assert!(authorize_jobs_ipc_method("run_job", false, true).is_ok());
        assert!(authorize_jobs_ipc_method("unknown", true, true).is_err());

        let allowed = vec!["agentmixer".to_string()];
        assert!(!authorize_exec_provider("", &allowed));
        assert!(!authorize_exec_provider("untrusted", &allowed));
        assert!(authorize_exec_provider("agentmixer", &allowed));
    }
}
