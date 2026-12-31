#![forbid(unsafe_code)]

//! Pure, zero-FFI, zero-dependency policy and application-logic verification
//! core for Tachyon Suite.
//!
//! Every module in this crate is deterministic, side-effect-free, and relies
//! strictly on the Rust standard library (`std`). Formal proofs verified with
//! PDD Kit / Verus live in `#[cfg(verus_only)] pub mod verus_specs;` so
//! normal builds remain zero-overhead and warning-free while `cargo verus verify`
//! checks the mathematical contracts directly.

pub mod acl;
pub mod network;
pub mod secrets;
pub mod system_guards;
pub mod tasks;
pub mod updates;

#[cfg(verus_only)]
pub mod verus_specs;

pub use acl::{
    AccessDecision, RuleEffect, authorize_exec_provider, authorize_gateway_ipc_method,
    authorize_gateway_job, authorize_hub_search, authorize_ipc_method_scoped,
    authorize_jobs_ipc_method, evaluate_acl_rules, evaluate_iam_access, glob_match,
    is_gateway_ipc_method, is_jobs_ipc_method,
};
pub use network::{
    BLOCKED_URL_SCHEMES, MAX_URL_BYTES, validate_http_header, validate_loopback_endpoint,
    validate_loopback_http_request, validate_safe_url, validate_virtual_path_segment,
};
pub use secrets::{
    MIN_EXACT_SECRET_CHARS, REDACTED_MARKER, redact_secret_patterns, scrub_all_secrets,
    scrub_exact_secret_values,
};
pub use system_guards::{
    CompactPriority, PROTECTED_PROCESS_NAMES, SnapBounds, can_trigger_display_sleep,
    clamp_volume_pct, clamp_volume_scalar, compute_snap_bounds, effective_volume_gain,
    effective_volume_pct, is_critical_system_process, is_safe_to_terminate, is_safe_to_trash_path,
    resolve_compact_priority, should_hold_awake_assertions,
};
pub use tasks::{
    MAX_TASK_TTL_MS, MIN_TASK_TTL_MS, TaskLifecycleState, can_spawn_task, can_transition_task,
    clamp_task_ttl_ms, eviction_needed, is_terminal_state,
};
pub use updates::{
    GITHUB_RELEASES_API_URL, GITHUB_RELEASES_WEB_PREFIX, SimpleSemVer, is_update_available,
    is_update_check_permitted, parse_app_release_tag, parse_semver_tag, validate_release_api_url,
    validate_release_page_url,
};
