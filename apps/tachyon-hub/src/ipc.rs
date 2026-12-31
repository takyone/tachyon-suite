use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{AgentProfile, FeatherHubConfig};
use crate::disk_mgr::{
    compact_display_path, default_disk_root, diagnose_disk_cleanup, format_disk_bytes,
    query_volume_summary, scan_directory_sizes, sort_disk_entries, DiskSortBy, DiskVolumeSummary,
};
use crate::gateway_policy::{self, AclDecision, GatewayPolicyDocument};
use crate::job_probe::{self, HttpTestRequest};
use crate::jobs::{
    self, GatewayExposeMode, JobDef, JobKind, JobRunState, JobRuntimeStatus, JobSupervisor,
};
use crate::mcp_gateway::{self, McpGatewayPool};
use crate::mcp_polyfill::{McpProtocolVersion, TaskStoreError};
use crate::process_mgr::{
    collect_task_snapshot, collect_workspace_app_seeds, format_memory_bytes, sort_tasks,
    TaskEntry, TaskSortBy,
};
use crate::provider::{ActivityStatus, AgentVisibility};
use crate::search_engine::{
    HybridSearchIndex, ScoringPreset, SearchDoc, SearchGroup, SearchQueryOptions,
};

pub const IPC_PROTOCOL: &str = "tachyonhub.ipc/v1";
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CONCURRENT_CONNECTIONS: usize = 8;
pub const MAX_AUDIT_LOG_ENTRIES: usize = 50;
const SERVER_IO_TIMEOUT: Duration = Duration::from_secs(2);
const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(5);
const CLIENT_JOBS_TIMEOUT: Duration = Duration::from_secs(15);
const CLIENT_DISK_READ_TIMEOUT: Duration = Duration::from_secs(25);
const CLIENT_GATEWAY_TASK_RESULT_TIMEOUT: Duration = Duration::from_secs(35);
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const DISK_SCAN_WATCHDOG_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_JOB_LOG_LINES: usize = 500;
const DEFAULT_JOB_LOG_LINES: usize = 100;
const MAX_JOB_LOG_BYTES: usize = 128_000;
const MAX_JOB_PROBE_TIMEOUT_MS: u64 = 12_000;

pub const MCP_UNAVAILABLE_MESSAGE: &str = "TachyonHub MCP serving is currently OFF or TachyonHub.app is not running. Enable 'Serve MCP' in TachyonHub → MCP & Agent Settings.";

fn default_true() -> bool {
    true
}

// ============================================================================
// Decoupled IPC DTOs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcPermissions {
    #[serde(default = "default_true")]
    pub allow_activity_read: bool,
    #[serde(default = "default_true")]
    pub allow_tasks_read: bool,
    #[serde(default = "default_true")]
    pub allow_disk_diagnostics: bool,
    #[serde(default)]
    pub allow_focus_actions: bool,
    #[serde(default)]
    pub allow_clipboard_read: bool,
    #[serde(default)]
    pub allow_shots_read: bool,
    #[serde(default)]
    pub allow_jobs_read: bool,
    #[serde(default)]
    pub allow_jobs_control: bool,
    #[serde(default = "default_true", alias = "exclude_incognito_tabs")]
    pub respect_agent_visibility: bool,
    #[serde(default)]
    pub exclude_safari_tabs: bool,
    #[serde(default = "default_true")]
    pub include_browser_urls: bool,
    #[serde(default = "default_true")]
    pub strip_url_query_params: bool,
    #[serde(default = "default_true")]
    pub redact_secrets: bool,
    #[serde(default = "crate::config::default_excluded_domains")]
    pub excluded_domains: Vec<String>,
    #[serde(default)]
    pub gateway_enabled: bool,
    #[serde(default = "crate::config::default_agent_profiles")]
    pub agent_profiles: Vec<AgentProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_policy: Option<GatewayPolicyDocument>,
}

impl Default for IpcPermissions {
    fn default() -> Self {
        Self {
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
            excluded_domains: crate::config::default_excluded_domains(),
            gateway_enabled: false,
            agent_profiles: crate::config::default_agent_profiles(),
            gateway_policy: None,
        }
    }
}

impl IpcPermissions {
    /// Return effective agent profiles, projecting from `gateway_policy` when present.
    pub fn effective_agent_profiles(&self) -> Vec<AgentProfile> {
        if let Some(ref doc) = self.gateway_policy {
            let mut tmp = crate::config::AgentApiConfig {
                gateway_enabled: self.gateway_enabled && doc.gateway_enabled,
                agent_profiles: self.agent_profiles.clone(),
                ..Default::default()
            };
            doc.apply_to_agent_api_config(&mut tmp);
            tmp.agent_profiles
        } else {
            self.agent_profiles.clone()
        }
    }

    /// Resolve an agent pairing profile by trimmed lowercase name (`None`/blank -> `"default"`).
    /// Explicit unknown profile names fail closed (`None`).
    pub fn resolve_profile(&self, name: Option<&str>) -> Option<AgentProfile> {
        let target = match name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => n.to_ascii_lowercase(),
            None => "default".to_string(),
        };
        self.effective_agent_profiles()
            .into_iter()
            .find(|p| p.name.trim().to_ascii_lowercase() == target)
    }
}

impl From<&crate::config::AgentApiConfig> for IpcPermissions {
    fn from(cfg: &crate::config::AgentApiConfig) -> Self {
        let policy_path = gateway_policy::gateway_policy_path();
        let gateway_policy = if fs::symlink_metadata(&policy_path)
            .is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_file())
        {
            Some(gateway_policy::load_effective_policy(cfg))
        } else {
            None
        };
        Self {
            allow_activity_read: cfg.allow_activity_read,
            allow_tasks_read: cfg.allow_tasks_read,
            allow_disk_diagnostics: cfg.allow_disk_diagnostics,
            allow_focus_actions: cfg.allow_focus_actions,
            allow_clipboard_read: cfg.allow_clipboard_read,
            allow_shots_read: cfg.allow_shots_read,
            allow_jobs_read: cfg.allow_jobs_read,
            allow_jobs_control: cfg.allow_jobs_control,
            respect_agent_visibility: cfg.respect_agent_visibility,
            exclude_safari_tabs: cfg.exclude_safari_tabs,
            include_browser_urls: cfg.include_browser_urls,
            strip_url_query_params: cfg.strip_url_query_params,
            redact_secrets: cfg.redact_secrets,
            excluded_domains: cfg.excluded_domains.clone(),
            gateway_enabled: cfg.gateway_enabled,
            agent_profiles: cfg.agent_profiles.clone(),
            gateway_policy,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcActivity {
    pub id: String,
    pub provider_id: String,
    pub provider_prefix: String,
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub status: String,
    pub state_label: String,
    pub active: bool,
    pub updated_at: u64,
    pub url: Option<String>,
    #[serde(default)]
    pub agent_visibility: AgentVisibility,
    #[serde(default)]
    pub browser_kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcProviderSummary {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub item_count: usize,
    pub attention_count: usize,
    pub active_count: usize,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcShotSummary {
    pub id: String,
    pub media_kind: String,
    pub file_path: String,
    pub width: u32,
    pub height: u32,
    pub capture_kind: String,
    pub source_app: String,
    pub created_at_unix: u64,
    pub pinned: bool,
    pub edited: bool,
    pub file_size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcClipboardSummary {
    pub id: String,
    pub preview: String,
    pub text: String,
    pub source_app: String,
    pub copied_at_unix: u64,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcAuditEntry {
    pub timestamp_unix: u64,
    pub method: String,
    pub ok: bool,
    pub duration_ms: u64,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveIpcState {
    pub permissions: IpcPermissions,
    pub activities: Vec<IpcActivity>,
    pub providers: Vec<IpcProviderSummary>,
    pub shots: Vec<IpcShotSummary>,
    pub clipboard: Vec<IpcClipboardSummary>,
    pub updated_at: u64,
    #[serde(default)]
    pub audit_log: Vec<IpcAuditEntry>,
}

pub type FocusCallback = Arc<dyn Fn(String) -> Result<String, String> + Send + Sync>;
#[allow(dead_code)]
pub type RefreshCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IpcSystemSummary {
    cpu_percent: f64,
    mem_used_bytes: u64,
    mem_total_bytes: u64,
    mem_percent: f64,
    mem_used_human: String,
    mem_total_human: String,
    process_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IpcTaskEntry {
    pid: i32,
    name: String,
    subtitle: String,
    bundle_id: String,
    app_path: Option<String>,
    cpu_percent: f64,
    memory_bytes: u64,
    memory_human: String,
    child_count: usize,
    is_gui_app: bool,
    is_menu_bar_app: bool,
}

impl From<&TaskEntry> for IpcTaskEntry {
    fn from(entry: &TaskEntry) -> Self {
        Self {
            pid: entry.pid,
            name: entry.name.clone(),
            subtitle: entry.subtitle.clone(),
            bundle_id: entry.bundle_id.clone(),
            app_path: entry.app_path.clone(),
            cpu_percent: round_one_decimal(entry.cpu_percent),
            memory_bytes: entry.memory_bytes,
            memory_human: format_memory_bytes(entry.memory_bytes),
            child_count: entry.child_pids.len(),
            is_gui_app: entry.is_gui_app,
            is_menu_bar_app: entry.is_menu_bar_app,
        }
    }
}

fn round_one_decimal(val: f64) -> f64 {
    (val * 10.0).round() / 10.0
}

// ============================================================================
// Wire Protocol Types (NDJSON)
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
struct IpcRequest {
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcErrorPayload {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<IpcErrorPayload>,
}

impl IpcResponse {
    fn ok(id: Option<Value>, result: Value) -> Self {
        Self {
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    fn err(id: Option<Value>, code: &str, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(IpcErrorPayload {
                code: code.to_string(),
                message: message.into(),
            }),
        }
    }
}

// ============================================================================
// Socket Path & Security Hardening
// ============================================================================

/// Default local Unix domain socket path:
/// `~/Library/Application Support/TachyonHub/ipc.sock`
pub fn default_ipc_socket_path() -> PathBuf {
    crate::config::ipc_socket_path()
}

fn ensure_secure_parent_dir(socket_path: &Path) -> Result<(), String> {
    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("Invalid IPC socket path: {}", socket_path.display()))?;

    match fs::symlink_metadata(parent) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refusing to use symlink as IPC socket parent directory: {}",
                    parent.display()
                ));
            }
            if !meta.file_type().is_dir() {
                return Err(format!(
                    "IPC socket parent path is not a directory: {}",
                    parent.display()
                ));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "Failed to create IPC socket directory {}: {err}",
                    parent.display()
                )
            })?;
        }
        Err(e) => {
            return Err(format!(
                "Failed to inspect IPC socket directory {}: {e}",
                parent.display()
            ));
        }
    }

    fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).map_err(|err| {
        format!(
            "Failed to set 0700 permissions on IPC socket directory {}: {err}",
            parent.display()
        )
    })?;

    Ok(())
}

fn bind_secure_listener(socket_path: &Path) -> Result<UnixListener, String> {
    ensure_secure_parent_dir(socket_path)?;

    let my_euid = unsafe { libc::geteuid() };
    match fs::symlink_metadata(socket_path) {
        Ok(meta) => {
            let ft = meta.file_type();
            if ft.is_symlink() {
                return Err(format!(
                    "Refusing to remove or bind IPC socket over symlink: {}",
                    socket_path.display()
                ));
            }
            if !ft.is_socket() {
                return Err(format!(
                    "Refusing to overwrite non-socket file at IPC path: {}",
                    socket_path.display()
                ));
            }
            if meta.uid() != my_euid {
                return Err(format!(
                    "Refusing to remove existing IPC socket owned by another UID: {}",
                    socket_path.display()
                ));
            }
            fs::remove_file(socket_path).map_err(|err| {
                format!(
                    "Failed to remove stale IPC socket {}: {err}",
                    socket_path.display()
                )
            })?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "Failed to inspect IPC socket path {}: {e}",
                socket_path.display()
            ));
        }
    }

    let listener = UnixListener::bind(socket_path)
        .map_err(|err| format!("Failed to bind IPC socket {}: {err}", socket_path.display()))?;

    if let Err(err) = fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600)) {
        drop(listener);
        let _ = fs::remove_file(socket_path);
        return Err(format!(
            "Failed to set 0600 permissions on IPC socket {}: {err}",
            socket_path.display()
        ));
    }

    Ok(listener)
}

fn verify_peer_credentials(stream: &UnixStream) -> Result<(), String> {
    let mut euid: libc::uid_t = libc::uid_t::MAX;
    let mut egid: libc::gid_t = libc::gid_t::MAX;
    let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut euid, &mut egid) };
    let my_euid = unsafe { libc::geteuid() };
    if rc != 0 || euid != my_euid {
        return Err("Peer credential verification failed".to_string());
    }
    Ok(())
}

fn set_nosigpipe(stream: &UnixStream) {
    let one: libc::c_int = 1;
    unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_NOSIGPIPE,
            &one as *const libc::c_int as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

struct ActiveConnGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

// ============================================================================
// IPC Server & Managed Runtime Lifecycle
// ============================================================================

/// Runtime-stoppable handle for the local Unix domain socket IPC server.
/// Dropping the handle (or calling `stop()`) wakes `accept()` and cleanly removes the socket file.
#[allow(dead_code)]
pub struct IpcServerHandle {
    socket_path: PathBuf,
    shutdown: Arc<AtomicBool>,
}

#[allow(dead_code)]
impl IpcServerHandle {
    pub fn stop(&self) {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        // Wake the blocking `accept()` loop cleanly without touching unrelated files.
        let _ = UnixStream::connect(&self.socket_path);
        let my_euid = unsafe { libc::geteuid() };
        if let Ok(meta) = fs::symlink_metadata(&self.socket_path) {
            let ft = meta.file_type();
            if !ft.is_symlink() && ft.is_socket() && meta.uid() == my_euid {
                let _ = fs::remove_file(&self.socket_path);
            }
        }
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start the background Unix domain socket IPC server and return a stoppable handle.
#[allow(dead_code)]
pub fn start_ipc_server_managed(
    socket_path: PathBuf,
    state: Arc<RwLock<LiveIpcState>>,
    on_focus: FocusCallback,
    on_refresh: Option<RefreshCallback>,
) -> Result<IpcServerHandle, String> {
    let listener = bind_secure_listener(&socket_path)?;
    let shutdown = Arc::new(AtomicBool::new(false));
    if let Err(err) = spawn_listener_thread(
        listener,
        state,
        on_focus,
        on_refresh,
        Some(Arc::clone(&shutdown)),
    ) {
        let _ = fs::remove_file(&socket_path);
        return Err(err);
    }
    Ok(IpcServerHandle {
        socket_path,
        shutdown,
    })
}

/// Start the background Unix domain socket IPC server.
/// Blocks on `listener.incoming()` on a single background thread (0% idle CPU).
#[allow(dead_code)]
pub fn start_ipc_server(
    socket_path: PathBuf,
    state: Arc<RwLock<LiveIpcState>>,
    on_focus: FocusCallback,
) -> Result<(), String> {
    start_ipc_server_with_refresh(socket_path, state, on_focus, None)
}

/// Start the background IPC server with an optional refresh nudge callback.
#[allow(dead_code)]
pub fn start_ipc_server_with_refresh(
    socket_path: PathBuf,
    state: Arc<RwLock<LiveIpcState>>,
    on_focus: FocusCallback,
    on_refresh: Option<RefreshCallback>,
) -> Result<(), String> {
    let listener = bind_secure_listener(&socket_path)?;
    spawn_listener_thread(listener, state, on_focus, on_refresh, None)?;
    Ok(())
}

fn try_acquire_connection_slot(counter: &AtomicUsize) -> bool {
    let mut cur = counter.load(Ordering::Acquire);
    loop {
        if cur >= MAX_CONCURRENT_CONNECTIONS {
            return false;
        }
        match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
}

fn spawn_listener_thread(
    listener: UnixListener,
    state: Arc<RwLock<LiveIpcState>>,
    on_focus: FocusCallback,
    on_refresh: Option<RefreshCallback>,
    shutdown: Option<Arc<AtomicBool>>,
) -> Result<thread::JoinHandle<()>, String> {
    let active_connections = Arc::new(AtomicUsize::new(0));
    thread::Builder::new()
        .name("tachyonhub-ipc".to_string())
        .spawn(move || {
            if shutdown
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
            {
                return;
            }
            for incoming in listener.incoming() {
                if shutdown
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::Acquire))
                {
                    break;
                }

                let stream = match incoming {
                    Ok(s) => s,
                    Err(_) => continue,
                };

                set_nosigpipe(&stream);

                if verify_peer_credentials(&stream).is_err() {
                    // Immediately drop unauthorized peer without responding.
                    drop(stream);
                    continue;
                }

                let acquired = try_acquire_connection_slot(&active_connections);

                if !acquired {
                    let mut s = stream;
                    let _ = s.set_write_timeout(Some(Duration::from_millis(100)));
                    let _ = write_json_line(
                        &mut s,
                        &IpcResponse::err(None, "BUSY", "Too many concurrent IPC connections"),
                    );
                    continue;
                }

                let guard = ActiveConnGuard {
                    counter: Arc::clone(&active_connections),
                };
                let state_cl = Arc::clone(&state);
                let focus_cl = Arc::clone(&on_focus);
                let refresh_cl = on_refresh.clone();

                let spawn_res = thread::Builder::new()
                    .name("tachyonhub-ipc-conn".to_string())
                    .spawn(move || {
                        let _guard = guard;
                        handle_client_stream(stream, &state_cl, &focus_cl, refresh_cl.as_ref());
                    });

                if spawn_res.is_err() {
                    // Guard is dropped if spawn fails before moving, releasing the slot.
                }
            }
        })
        .map_err(|err| format!("Failed to spawn IPC listener thread: {err}"))
}

enum ReadLineOutcome {
    Empty,
    Line(String),
    TooLarge,
    IoError(io::Error),
}

fn read_bounded_line<R: Read>(reader: R, max_bytes: usize) -> ReadLineOutcome {
    let mut limited = BufReader::new(reader.take((max_bytes as u64).saturating_add(1)));
    let mut buf = Vec::new();
    match limited.read_until(b'\n', &mut buf) {
        Ok(0) => ReadLineOutcome::Empty,
        Ok(_) => {
            if buf.len() > max_bytes {
                return ReadLineOutcome::TooLarge;
            }
            if buf.ends_with(b"\n") {
                buf.pop();
            }
            if buf.ends_with(b"\r") {
                buf.pop();
            }
            match String::from_utf8(buf) {
                Ok(s) => ReadLineOutcome::Line(s),
                Err(_) => ReadLineOutcome::IoError(io::Error::new(
                    ErrorKind::InvalidData,
                    "Request is not valid UTF-8",
                )),
            }
        }
        Err(e) => ReadLineOutcome::IoError(e),
    }
}

fn write_json_line<W: Write>(writer: &mut W, response: &IpcResponse) -> io::Result<()> {
    let mut serialized = serde_json::to_string(response)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))?;
    serialized.push('\n');
    writer.write_all(serialized.as_bytes())?;
    writer.flush()
}

fn handle_client_stream(
    mut stream: UnixStream,
    state: &Arc<RwLock<LiveIpcState>>,
    on_focus: &FocusCallback,
    on_refresh: Option<&RefreshCallback>,
) {
    if stream.set_read_timeout(Some(SERVER_IO_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(SERVER_IO_TIMEOUT)).is_err()
    {
        return;
    }

    let response = match read_bounded_line(&stream, MAX_REQUEST_BYTES) {
        ReadLineOutcome::Empty => return,
        ReadLineOutcome::TooLarge => {
            let resp = IpcResponse::err(
                None,
                "REQUEST_TOO_LARGE",
                format!("Request exceeds maximum allowed size of {MAX_REQUEST_BYTES} bytes"),
            );
            record_audit_entry(state, "<oversized>", &resp, 0);
            resp
        }
        ReadLineOutcome::IoError(err) => {
            let resp = IpcResponse::err(None, "READ_ERROR", format!("Failed to read request: {err}"));
            record_audit_entry(state, "<read_error>", &resp, 0);
            resp
        }
        ReadLineOutcome::Line(line) => {
            if line.trim().is_empty() {
                return;
            }
            handle_ipc_request(&line, state, on_focus, on_refresh)
        }
    };

    let _ = write_json_line(&mut stream, &response);
}

fn is_known_ipc_method(method: &str) -> bool {
    matches!(
        method,
        "ping"
            | "list_activities"
            | "list_providers"
            | "get_system_tasks"
            | "focus_activity"
            | "list_recent_shots"
            | "list_clipboard"
            | "disk_volume_summary"
            | "disk_usage_breakdown"
            | "disk_cleanup_diagnose"
            | "mac_overview"
            | "hub_search"
    ) || crate::policy::is_jobs_ipc_method(method)
        || crate::policy::is_gateway_ipc_method(method)
}

fn authorize_request(method: &str, perms: &IpcPermissions) -> Result<(), &'static str> {
    if method == "hub_search" {
        return crate::policy::authorize_hub_search(
            perms.allow_activity_read,
            perms.allow_tasks_read,
            perms.allow_disk_diagnostics,
            perms.allow_jobs_read,
            perms.allow_clipboard_read,
            perms.allow_shots_read,
            perms.gateway_enabled,
        );
    }
    if crate::policy::is_jobs_ipc_method(method) {
        return crate::policy::authorize_jobs_ipc_method(
            method,
            perms.allow_jobs_read,
            perms.allow_jobs_control,
        );
    }
    crate::policy::authorize_ipc_method_scoped(
        method,
        perms.allow_activity_read,
        perms.allow_tasks_read,
        perms.allow_disk_diagnostics,
        perms.allow_focus_actions,
        perms.allow_shots_read,
        perms.allow_clipboard_read,
    )
}

fn summarize_response_detail(method: &str, response: &IpcResponse) -> String {
    if !response.ok {
        return response
            .error
            .as_ref()
            .map(|e| e.code.clone())
            .unwrap_or_else(|| "ERROR".to_string());
    }
    let Some(ref res) = response.result else {
        return "ok".to_string();
    };
    match method {
        "ping" => res
            .get("version")
            .and_then(|v| v.as_str())
            .map(|v| format!("v{v}"))
            .unwrap_or_else(|| "ok".to_string()),
        "list_activities" => {
            let n = res["activities"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} items")
        }
        "list_providers" => {
            let n = res["providers"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} providers")
        }
        "get_system_tasks" => {
            let n = res["tasks"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} tasks")
        }
        "focus_activity" => "focused".to_string(),
        "list_recent_shots" => {
            let n = res["shots"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} shots")
        }
        "list_clipboard" => {
            let n = res["items"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} items")
        }
        "disk_volume_summary" => {
            let extra = res["mounted_volumes"]
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0);
            let total_vols = 1 + extra;
            let free = res["volume"]["free_human"].as_str().unwrap_or("");
            if free.is_empty() {
                format!("{total_vols} volumes")
            } else {
                format!("{total_vols} vol ({free} free)")
            }
        }
        "disk_usage_breakdown" => {
            let n = res["entries"].as_array().map(|a| a.len()).unwrap_or(0);
            if res["truncated"].as_bool().unwrap_or(false) {
                format!("{n} entries (truncated)")
            } else {
                format!("{n} entries")
            }
        }
        "disk_cleanup_diagnose" => {
            let n = res["findings"].as_array().map(|a| a.len()).unwrap_or(0);
            let reclaim = res["total_reclaimable_human"].as_str().unwrap_or("");
            if reclaim.is_empty() {
                format!("{n} findings")
            } else {
                format!("{n} findings ({reclaim})")
            }
        }
        "mac_overview" => {
            let mut parts: Vec<&str> = Vec::new();
            if res.get("disk").is_some_and(|v| v.is_object()) {
                parts.push("disk");
            }
            if res.get("system").is_some_and(|v| v.is_object()) {
                parts.push("tasks");
            }
            if res.get("activity").is_some_and(|v| v.is_object()) {
                parts.push("activity");
            }
            if parts.is_empty() {
                "snapshot".to_string()
            } else {
                parts.join("+")
            }
        }
        "hub_search" => {
            let n = res["results"].as_array().map(|a| a.len()).unwrap_or(0);
            let kinds: Vec<&str> = res["searched_kinds"]
                .as_array()
                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            if kinds.is_empty() {
                format!("{n} results")
            } else {
                format!("{n} results ({})", kinds.join(","))
            }
        }
        "list_jobs" => {
            let n = res["jobs"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} jobs")
        }
        "get_job_status" => res["status"]["state"]["kind"]
            .as_str()
            .unwrap_or("ok")
            .to_string(),
        "get_job_logs" => {
            let n = res["line_count"].as_u64().unwrap_or(0);
            format!("{n} lines")
        }
        "start_job" => "started".to_string(),
        "stop_job" => "stopped".to_string(),
        "restart_job" => "restarted".to_string(),
        "run_job" => match res["exit_code"].as_i64() {
            Some(code) => format!("exit {code}"),
            None => "started".to_string(),
        },
        "probe_job_http" => match res["status_code"].as_u64() {
            Some(code) => format!("HTTP {code}"),
            None => "probed".to_string(),
        },
        "probe_job_mcp" => {
            let n = res["tools"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} tools")
        }
        "call_job_mcp_tool" => {
            if res["is_error"].as_bool().unwrap_or(false) {
                "tool error".to_string()
            } else {
                "tool ok".to_string()
            }
        }
        "register_job" => {
            let job_id = res["id"]
                .as_str()
                .or_else(|| res["job"]["id"].as_str())
                .unwrap_or("");
            if job_id.is_empty() {
                "registered".to_string()
            } else {
                format!("registered {job_id}")
            }
        }
        "unregister_job" => {
            let job_id = res["id"].as_str().unwrap_or("");
            if res["deleted"].as_bool().unwrap_or(false) {
                format!("deleted {job_id}")
            } else if job_id.is_empty() {
                "not found".to_string()
            } else {
                format!("not found {job_id}")
            }
        }
        "gateway_status" => {
            let n = res["servers"].as_array().map(|a| a.len()).unwrap_or(0);
            let prof = res["profile"].as_str().unwrap_or("default");
            format!("{prof}: {n} servers")
        }
        "gateway_list_direct_tools" => {
            let n = res["tools"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} direct tools")
        }
        "gateway_search_tools" => {
            let n = res["tools"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} tools")
        }
        "gateway_call_tool" => {
            let srv = res["server_id"].as_str().unwrap_or("");
            let tool = res["tool_name"].as_str().unwrap_or("");
            let status = if res.get("task").is_some_and(|v| !v.is_null()) {
                "task"
            } else if res["is_error"].as_bool().unwrap_or(false) {
                "error"
            } else {
                "ok"
            };
            if srv.is_empty() || tool.is_empty() {
                format!("tool {status}")
            } else {
                format!("{srv}/{tool} {status}")
            }
        }
        "gateway_refresh" => {
            let n = res["servers"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("refreshed {n} servers")
        }
        "gateway_task_get" => {
            let status = res["status"].as_str().unwrap_or("ok");
            format!("task {status}")
        }
        "gateway_task_result" => {
            if res["isError"].as_bool().unwrap_or(false) {
                "task error".to_string()
            } else {
                "task ok".to_string()
            }
        }
        "gateway_task_cancel" => res["status"].as_str().unwrap_or("cancelled").to_string(),
        "gateway_task_list" => {
            let n = res["tasks"].as_array().map(|a| a.len()).unwrap_or(0);
            format!("{n} tasks")
        }
        "gateway_task_update" => res["status"].as_str().unwrap_or("updated").to_string(),
        _ => "ok".to_string(),
    }
}

fn record_audit_entry(
    state: &Arc<RwLock<LiveIpcState>>,
    method: &str,
    response: &IpcResponse,
    duration_ms: u64,
) {
    let entry = IpcAuditEntry {
        timestamp_unix: crate::config::now_unix(),
        method: method.to_string(),
        ok: response.ok,
        duration_ms,
        detail: summarize_response_detail(method, response),
    };
    let mut guard = state.write().unwrap_or_else(|e| e.into_inner());
    guard.audit_log.push(entry);
    if guard.audit_log.len() > MAX_AUDIT_LOG_ENTRIES {
        let excess = guard.audit_log.len() - MAX_AUDIT_LOG_ENTRIES;
        guard.audit_log.drain(0..excess);
    }
}

fn handle_ipc_request(
    line: &str,
    state: &Arc<RwLock<LiveIpcState>>,
    on_focus: &FocusCallback,
    on_refresh: Option<&RefreshCallback>,
) -> IpcResponse {
    handle_ipc_request_with(line, state, on_focus, on_refresh, None)
}

fn handle_ipc_request_with(
    line: &str,
    state: &Arc<RwLock<LiveIpcState>>,
    on_focus: &FocusCallback,
    on_refresh: Option<&RefreshCallback>,
    gateway_override: Option<(&[JobDef], &McpGatewayPool)>,
) -> IpcResponse {
    let started = Instant::now();
    let req: IpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(err) => {
            let resp = IpcResponse::err(None, "INVALID_JSON", format!("Malformed JSON request: {err}"));
            record_audit_entry(state, "<invalid_json>", &resp, started.elapsed().as_millis() as u64);
            return resp;
        }
    };

    let method = req.method.clone();
    let id = req.id.clone();
    let params = if req.params.is_null() {
        json!({})
    } else if req.params.is_object() {
        req.params
    } else {
        let resp = IpcResponse::err(id, "INVALID_PARAMS", "Request 'params' must be a JSON object");
        record_audit_entry(state, &method, &resp, started.elapsed().as_millis() as u64);
        return resp;
    };

    let response = if !is_known_ipc_method(&method) {
        IpcResponse::err(id, "METHOD_NOT_FOUND", format!("Unknown IPC method: {method}"))
    } else {
        let perms = {
            let guard = read_state(state);
            guard.permissions.clone()
        };

        if crate::policy::is_gateway_ipc_method(&method) {
            if let Some((jobs_slice, gateway)) = gateway_override {
                handle_gateway_rpc_with(id, &method, &params, &perms, jobs_slice, gateway)
            } else {
                let jobs = jobs::load_all_jobs(&FeatherHubConfig::load());
                handle_gateway_rpc_with(
                    id,
                    &method,
                    &params,
                    &perms,
                    &jobs,
                    mcp_gateway::shared_gateway(),
                )
            }
        } else if let Err(msg) = authorize_request(&method, &perms) {
            IpcResponse::err(id, "PERMISSION_DENIED", msg)
        } else {
            match method.as_str() {
                "ping" => handle_ping(id, state),
                "list_activities" => {
                    if let Some(cb) = on_refresh {
                        cb();
                    }
                    handle_list_activities(id, &params, state)
                }
                "list_providers" => {
                    if let Some(cb) = on_refresh {
                        cb();
                    }
                    handle_list_providers(id, state)
                }
                "get_system_tasks" => handle_get_system_tasks(id, &params),
                "focus_activity" => handle_focus_activity(id, &params, state, on_focus),
                "list_recent_shots" => handle_list_recent_shots(id, &params, state),
                "list_clipboard" => handle_list_clipboard(id, &params, state),
                "disk_volume_summary" => handle_disk_volume_summary(id),
                "disk_usage_breakdown" => handle_disk_usage_breakdown(id, &params),
                "disk_cleanup_diagnose" => handle_disk_cleanup_diagnose(id),
                "mac_overview" => {
                    if perms.allow_activity_read
                        && let Some(cb) = on_refresh
                    {
                        cb();
                    }
                    handle_mac_overview(id, state)
                }
                "hub_search" => {
                    handle_hub_search_with(id, &params, state, on_refresh, gateway_override)
                }
                m if crate::policy::is_jobs_ipc_method(m) => {
                    let jobs = jobs::load_all_jobs(&FeatherHubConfig::load());
                    handle_jobs_rpc_with(
                        id,
                        m,
                        &params,
                        &perms,
                        &jobs,
                        jobs::shared_supervisor(),
                        None,
                        on_refresh,
                    )
                }
                other => IpcResponse::err(id, "METHOD_NOT_FOUND", format!("Unknown IPC method: {other}")),
            }
        }
    };

    let duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    record_audit_entry(state, &method, &response, duration_ms);
    response
}

fn read_state(state: &Arc<RwLock<LiveIpcState>>) -> std::sync::RwLockReadGuard<'_, LiveIpcState> {
    state.read().unwrap_or_else(|e| e.into_inner())
}

fn handle_ping(id: Option<Value>, state: &Arc<RwLock<LiveIpcState>>) -> IpcResponse {
    let guard = read_state(state);
    IpcResponse::ok(
        id,
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "protocol": IPC_PROTOCOL,
            "permissions": guard.permissions,
            "updated_at": guard.updated_at,
        }),
    )
}

fn normalize_state_token(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "attention" | "waiting" | "needs_input" => Some("attention"),
        "active" | "running" | "live" => Some("active"),
        "idle" | "open" => Some("idle"),
        "done" | "completed" => Some("done"),
        "archived" => Some("archived"),
        _ => None,
    }
}

fn is_http_like_url(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.starts_with("http://") || trimmed.starts_with("https://")
}

fn is_safari_tab_activity(a: &IpcActivity) -> bool {
    a.browser_kind
        .as_deref()
        .is_some_and(|k| k.eq_ignore_ascii_case("safari"))
        || a.badge == "Safari Tab"
        || (a.provider_id.eq_ignore_ascii_case("safari")
            && a.provider_prefix.eq_ignore_ascii_case("tab"))
}

fn sanitize_activity_for_agent(a: &IpcActivity, perms: &IpcPermissions) -> Option<IpcActivity> {
    if perms.respect_agent_visibility && a.agent_visibility == AgentVisibility::Hidden {
        return None;
    }

    if perms.exclude_safari_tabs && is_safari_tab_activity(a) {
        return None;
    }

    if crate::policy::is_domain_excluded(a.url.as_deref(), &a.title, &perms.excluded_domains) {
        return None;
    }
    if a.url.is_none()
        && is_http_like_url(&a.subtitle)
        && crate::policy::is_domain_excluded(Some(&a.subtitle), &a.title, &perms.excluded_domains)
    {
        return None;
    }

    let mut out = a.clone();

    if perms.respect_agent_visibility && out.agent_visibility == AgentVisibility::Redacted {
        out.title = "[Private activity]".to_string();
        out.subtitle = String::new();
        out.url = None;
        return Some(out);
    }

    if let Some(ref raw_url) = out.url {
        out.url = crate::policy::sanitize_url_for_agent(
            raw_url,
            perms.include_browser_urls,
            perms.strip_url_query_params,
        );
    }
    if is_http_like_url(&out.subtitle) {
        out.subtitle = crate::policy::sanitize_url_for_agent(
            &out.subtitle,
            perms.include_browser_urls,
            perms.strip_url_query_params,
        )
        .unwrap_or_default();
    }

    if perms.redact_secrets {
        out.title = crate::policy::redact_secret_patterns(&out.title);
        out.subtitle = crate::policy::redact_secret_patterns(&out.subtitle);
        if let Some(u) = out.url.take() {
            out.url = Some(crate::policy::redact_secret_patterns(&u));
        }
    }

    Some(out)
}

fn handle_list_activities(
    id: Option<Value>,
    params: &Value,
    state: &Arc<RwLock<LiveIpcState>>,
) -> IpcResponse {
    let provider_filter = params
        .get("provider")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    let state_filter_raw = params
        .get("state")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let state_filter = state_filter_raw.map(|raw| {
        normalize_state_token(raw)
            .map(str::to_string)
            .unwrap_or_else(|| raw.to_ascii_lowercase())
    });

    let query_filter = params
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase());

    let limit = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).min(100))
        .unwrap_or(50);

    let guard = read_state(state);
    let mut matched: Vec<IpcActivity> = guard
        .activities
        .iter()
        .filter_map(|item| sanitize_activity_for_agent(item, &guard.permissions))
        .filter(|item| {
            if let Some(ref prov) = provider_filter {
                let id_match = item.provider_id.to_ascii_lowercase() == *prov;
                let prefix_match = item.provider_prefix.to_ascii_lowercase() == *prov;
                if !id_match && !prefix_match {
                    return false;
                }
            }

            if let Some(ref wanted_state) = state_filter {
                let item_state = normalize_state_token(&item.status)
                    .map(str::to_string)
                    .unwrap_or_else(|| item.status.to_ascii_lowercase());
                if item_state != *wanted_state {
                    return false;
                }
            }

            if let Some(ref q) = query_filter {
                let hay_match = item.title.to_lowercase().contains(q)
                    || item.subtitle.to_lowercase().contains(q)
                    || item.badge.to_lowercase().contains(q)
                    || item.provider_id.to_lowercase().contains(q)
                    || item.provider_prefix.to_lowercase().contains(q)
                    || item.state_label.to_lowercase().contains(q)
                    || item
                        .url
                        .as_deref()
                        .is_some_and(|u| u.to_lowercase().contains(q));
                if !hay_match {
                    return false;
                }
            }

            true
        })
        .collect();

    let total_matched = matched.len();
    matched.truncate(limit);

    IpcResponse::ok(
        id,
        json!({
            "activities": matched,
            "total": total_matched,
            "updated_at": guard.updated_at,
        }),
    )
}

fn handle_list_providers(id: Option<Value>, state: &Arc<RwLock<LiveIpcState>>) -> IpcResponse {
    let guard = read_state(state);
    IpcResponse::ok(
        id,
        json!({
            "providers": guard.providers,
            "updated_at": guard.updated_at,
        }),
    )
}

fn handle_get_system_tasks(id: Option<Value>, params: &Value) -> IpcResponse {
    let view_raw = params
        .get("view")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("apps");

    let view_all = match view_raw.to_ascii_lowercase().as_str() {
        "apps" => false,
        "all" | "all_processes" => true,
        other => {
            return IpcResponse::err(
                id,
                "INVALID_PARAMS",
                format!("Invalid view '{other}': expected 'apps' or 'all'"),
            );
        }
    };

    let sort_raw = params
        .get("sort")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("memory");

    let (sort_by, sort_label) = match sort_raw.to_ascii_lowercase().as_str() {
        "memory" | "mem" => (TaskSortBy::Memory, "memory"),
        "cpu" => (TaskSortBy::Cpu, "cpu"),
        "name" => (TaskSortBy::Name, "name"),
        other => {
            return IpcResponse::err(
                id,
                "INVALID_PARAMS",
                format!("Invalid sort '{other}': expected 'memory', 'cpu', or 'name'"),
            );
        }
    };

    let limit = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).min(50))
        .unwrap_or(20);

    let seeds = collect_workspace_app_seeds();
    let snap = collect_task_snapshot(&seeds, None);
    let mut entries = if view_all {
        snap.proc_entries
    } else {
        snap.app_entries
    };
    sort_tasks(&mut entries, sort_by);
    let total_available = entries.len();
    entries.truncate(limit);

    let summary = IpcSystemSummary {
        cpu_percent: round_one_decimal(snap.summary.cpu_percent),
        mem_used_bytes: snap.summary.mem_used_bytes,
        mem_total_bytes: snap.summary.mem_total_bytes,
        mem_percent: round_one_decimal(snap.summary.mem_percent),
        mem_used_human: format_memory_bytes(snap.summary.mem_used_bytes),
        mem_total_human: format_memory_bytes(snap.summary.mem_total_bytes),
        process_count: snap.summary.process_count,
    };

    let tasks: Vec<IpcTaskEntry> = entries.iter().map(IpcTaskEntry::from).collect();

    IpcResponse::ok(
        id,
        json!({
            "view": if view_all { "all" } else { "apps" },
            "sort": sort_label,
            "summary": summary,
            "tasks": tasks,
            "total": total_available,
        }),
    )
}

fn handle_focus_activity(
    id: Option<Value>,
    params: &Value,
    state: &Arc<RwLock<LiveIpcState>>,
    on_focus: &FocusCallback,
) -> IpcResponse {
    let Some(target_id) = params
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return IpcResponse::err(
            id,
            "INVALID_PARAMS",
            "Missing required non-empty string parameter 'id'",
        );
    };

    // Refuse focusing items hidden/excluded from the agent's visibility policy.
    let blocked_by_privacy = {
        let guard = read_state(state);
        guard
            .activities
            .iter()
            .find(|a| a.id == target_id)
            .is_some_and(|item| sanitize_activity_for_agent(item, &guard.permissions).is_none())
    };
    if blocked_by_privacy {
        return IpcResponse::err(
            id,
            "PERMISSION_DENIED",
            "Target activity is hidden by TachyonHub privacy policy",
        );
    }

    match on_focus(target_id.to_string()) {
        Ok(msg) => IpcResponse::ok(
            id,
            json!({
                "id": target_id,
                "message": msg,
            }),
        ),
        Err(err) => IpcResponse::err(id, "FOCUS_FAILED", err),
    }
}

fn handle_list_recent_shots(
    id: Option<Value>,
    params: &Value,
    state: &Arc<RwLock<LiveIpcState>>,
) -> IpcResponse {
    let guard = read_state(state);
    let limit = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).min(30))
        .unwrap_or(15);

    let total = guard.shots.len();
    let shots: Vec<IpcShotSummary> = guard.shots.iter().take(limit).cloned().collect();

    IpcResponse::ok(
        id,
        json!({
            "shots": shots,
            "total": total,
            "updated_at": guard.updated_at,
        }),
    )
}

fn handle_list_clipboard(
    id: Option<Value>,
    params: &Value,
    state: &Arc<RwLock<LiveIpcState>>,
) -> IpcResponse {
    let guard = read_state(state);
    let limit = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).min(30))
        .unwrap_or(15);

    let query_filter = params
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase());

    let redact = guard.permissions.redact_secrets;
    let mut matched: Vec<IpcClipboardSummary> = guard
        .clipboard
        .iter()
        .map(|item| {
            let mut out = item.clone();
            if redact {
                out.preview = crate::policy::redact_secret_patterns(&out.preview);
                out.text = crate::policy::redact_secret_patterns(&out.text);
            }
            out
        })
        .filter(|item| {
            let Some(ref q) = query_filter else {
                return true;
            };
            item.preview.to_lowercase().contains(q)
                || item.text.to_lowercase().contains(q)
                || item.source_app.to_lowercase().contains(q)
        })
        .collect();

    let total = matched.len();
    matched.truncate(limit);

    IpcResponse::ok(
        id,
        json!({
            "items": matched,
            "total": total,
            "updated_at": guard.updated_at,
        }),
    )
}

// ============================================================================
// Read-Only Disk Diagnostics & Mac Overview Handlers
// ============================================================================

fn enrich_volume_json(vol: &DiskVolumeSummary) -> Value {
    json!({
        "mount_path": vol.mount_path,
        "total_bytes": vol.total_bytes,
        "used_bytes": vol.used_bytes,
        "free_bytes": vol.free_bytes,
        "used_percent": round_one_decimal(vol.used_percent),
        "total_human": format_disk_bytes(vol.total_bytes),
        "used_human": format_disk_bytes(vol.used_bytes),
        "free_human": format_disk_bytes(vol.free_bytes),
    })
}

fn run_with_cancel_watchdog<T, F>(timeout: Duration, work: F) -> T
where
    F: FnOnce(&AtomicBool) -> T,
{
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new((Mutex::new(false), Condvar::new()));

    let cancel_cl = Arc::clone(&cancel);
    let done_cl = Arc::clone(&done);
    let watchdog = thread::Builder::new()
        .name("tachyonhub-ipc-watchdog".to_string())
        .spawn(move || {
            let (lock, cvar) = &*done_cl;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !*guard {
                let (guard_after, wait_res) = cvar
                    .wait_timeout(guard, timeout)
                    .unwrap_or_else(|e| e.into_inner());
                if !*guard_after && wait_res.timed_out() {
                    cancel_cl.store(true, Ordering::Release);
                }
            }
        });

    let result = work(&cancel);

    {
        let (lock, cvar) = &*done;
        let mut finished = lock.lock().unwrap_or_else(|e| e.into_inner());
        *finished = true;
        cvar.notify_all();
    }
    if let Ok(handle) = watchdog {
        let _ = handle.join();
    }
    result
}

fn expand_diagnostic_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(default_disk_root());
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("Diagnostic path contains forbidden control characters".to_string());
    }
    if trimmed.split('/').any(|seg| seg == "..") {
        return Err(format!(
            "Unsafe diagnostic path (parent traversal not allowed): '{trimmed}'"
        ));
    }
    let expanded = if trimmed == "~" {
        default_disk_root()
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = default_disk_root();
        if rest.is_empty() {
            home
        } else {
            home.join(rest)
        }
    } else {
        PathBuf::from(trimmed)
    };

    let Some(expanded_str) = expanded.to_str() else {
        return Err("Diagnostic path is not valid UTF-8".to_string());
    };
    if !crate::policy::is_safe_disk_diagnostic_path(expanded_str) {
        return Err(format!("Unsafe or invalid diagnostic path: '{trimmed}'"));
    }
    Ok(expanded)
}

fn handle_disk_volume_summary(id: Option<Value>) -> IpcResponse {
    let root_vol = query_volume_summary(Path::new("/"));
    let mut mounted_volumes: Vec<Value> = Vec::new();

    if let Ok(rd) = fs::read_dir("/Volumes") {
        let mut vol_paths: Vec<PathBuf> = Vec::new();
        for dent in rd.flatten() {
            let p = dent.path();
            let name = dent.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if let Ok(meta) = fs::symlink_metadata(&p)
                && !meta.file_type().is_symlink()
                && meta.file_type().is_dir()
            {
                vol_paths.push(p);
            }
        }
        vol_paths.sort();
        for p in vol_paths {
            let vol = query_volume_summary(&p);
            if vol.mount_path != root_vol.mount_path {
                mounted_volumes.push(enrich_volume_json(&vol));
            }
        }
    }

    IpcResponse::ok(
        id,
        json!({
            "volume": enrich_volume_json(&root_vol),
            "mounted_volumes": mounted_volumes,
            "read_only": true,
        }),
    )
}

fn handle_disk_usage_breakdown(id: Option<Value>, params: &Value) -> IpcResponse {
    let raw_path = params
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let target_dir = match expand_diagnostic_path(raw_path) {
        Ok(p) => p,
        Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
    };

    if !target_dir.is_dir() {
        return IpcResponse::err(
            id,
            "INVALID_PARAMS",
            format!(
                "Directory does not exist or is not accessible: '{}'",
                target_dir.display()
            ),
        );
    }

    let limit = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, 50))
        .unwrap_or(20);

    let sort_raw = params
        .get("sort")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("size");

    let (sort_by, sort_label) = match sort_raw.to_ascii_lowercase().as_str() {
        "size" => (DiskSortBy::Size, "size"),
        "modified" => (DiskSortBy::Modified, "modified"),
        "name" => (DiskSortBy::Name, "name"),
        other => {
            return IpcResponse::err(
                id,
                "INVALID_PARAMS",
                format!("Invalid sort '{other}': expected 'size', 'modified', or 'name'"),
            );
        }
    };

    let mut snap = run_with_cancel_watchdog(DISK_SCAN_WATCHDOG_TIMEOUT, |cancel| {
        scan_directory_sizes(&target_dir, cancel)
    });

    sort_disk_entries(&mut snap.entries, sort_by);
    let total_entries = snap.entries.len();
    snap.entries.truncate(limit);

    let entries: Vec<Value> = snap
        .entries
        .iter()
        .map(|e| {
            json!({
                "path": e.path.to_string_lossy(),
                "display_path": compact_display_path(&e.path),
                "name": e.name,
                "is_dir": e.is_dir,
                "is_symlink": e.is_symlink,
                "size_bytes": e.size_bytes,
                "size_human": format_disk_bytes(e.size_bytes),
                "item_count": e.item_count,
                "modified_unix": e.modified_unix,
                "ext": e.ext,
                "share_percent": round_one_decimal(e.share_ratio * 100.0),
            })
        })
        .collect();

    IpcResponse::ok(
        id,
        json!({
            "root_dir": snap.root_dir.to_string_lossy(),
            "root_display": compact_display_path(&snap.root_dir),
            "volume": enrich_volume_json(&snap.volume),
            "sort": sort_label,
            "entries": entries,
            "total_entries": total_entries,
            "scanned_total_bytes": snap.scanned_total_bytes,
            "scanned_total_human": format_disk_bytes(snap.scanned_total_bytes),
            "scan_ms": snap.scan_ms,
            "truncated": snap.truncated,
            "read_only": true,
        }),
    )
}

fn handle_disk_cleanup_diagnose(id: Option<Value>) -> IpcResponse {
    let report = run_with_cancel_watchdog(DISK_SCAN_WATCHDOG_TIMEOUT, |cancel| {
        diagnose_disk_cleanup(cancel)
    });
    match serde_json::to_value(&report) {
        Ok(val) => IpcResponse::ok(id, val),
        Err(err) => IpcResponse::err(
            id,
            "SERIALIZATION_ERROR",
            format!("Failed to serialize disk cleanup report: {err}"),
        ),
    }
}

fn handle_mac_overview(id: Option<Value>, state: &Arc<RwLock<LiveIpcState>>) -> IpcResponse {
    // Snapshot state briefly, then release RwLock before querying system/disk APIs.
    let (perms, updated_at, provider_count, filtered_activities) = {
        let guard = read_state(state);
        let perms = guard.permissions.clone();
        let filtered = if perms.allow_activity_read {
            guard
                .activities
                .iter()
                .filter_map(|item| sanitize_activity_for_agent(item, &perms))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        (perms, guard.updated_at, guard.providers.len(), filtered)
    };

    let mut payload = serde_json::Map::new();
    payload.insert("version".to_string(), json!(env!("CARGO_PKG_VERSION")));
    payload.insert("updated_at".to_string(), json!(updated_at));
    payload.insert(
        "capabilities".to_string(),
        json!({
            "activity": perms.allow_activity_read,
            "tasks": perms.allow_tasks_read,
            "disk": perms.allow_disk_diagnostics,
        }),
    );

    if perms.allow_disk_diagnostics {
        let vol = query_volume_summary(Path::new("/"));
        payload.insert("disk".to_string(), enrich_volume_json(&vol));
    }

    if perms.allow_tasks_read {
        let seeds = collect_workspace_app_seeds();
        let snap = collect_task_snapshot(&seeds, None);
        let mut apps = snap.app_entries;
        sort_tasks(&mut apps, TaskSortBy::Memory);
        apps.truncate(5);
        let summary = IpcSystemSummary {
            cpu_percent: round_one_decimal(snap.summary.cpu_percent),
            mem_used_bytes: snap.summary.mem_used_bytes,
            mem_total_bytes: snap.summary.mem_total_bytes,
            mem_percent: round_one_decimal(snap.summary.mem_percent),
            mem_used_human: format_memory_bytes(snap.summary.mem_used_bytes),
            mem_total_human: format_memory_bytes(snap.summary.mem_total_bytes),
            process_count: snap.summary.process_count,
        };
        let top_memory_apps: Vec<IpcTaskEntry> = apps.iter().map(IpcTaskEntry::from).collect();
        payload.insert(
            "system".to_string(),
            json!({
                "summary": summary,
                "top_memory_apps": top_memory_apps,
            }),
        );
    }

    if perms.allow_activity_read {
        let mut attention_count = 0usize;
        let mut active_count = 0usize;
        let mut idle_count = 0usize;
        let mut attention_items: Vec<Value> = Vec::new();

        for item in &filtered_activities {
            match normalize_state_token(&item.status) {
                Some("attention") => {
                    attention_count += 1;
                    if attention_items.len() < 5 {
                        attention_items.push(json!({
                            "id": item.id,
                            "provider_id": item.provider_id,
                            "badge": item.badge,
                            "title": item.title,
                            "state_label": item.state_label,
                        }));
                    }
                }
                Some("active") => active_count += 1,
                Some("idle") => idle_count += 1,
                _ => {
                    if item.active {
                        active_count += 1;
                    }
                }
            }
        }

        payload.insert(
            "activity".to_string(),
            json!({
                "total_count": filtered_activities.len(),
                "attention_count": attention_count,
                "active_count": active_count,
                "idle_count": idle_count,
                "provider_count": provider_count,
                "attention_items": attention_items,
            }),
        );
    }

    IpcResponse::ok(id, Value::Object(payload))
}

// ============================================================================
// Fail-Closed Jobs & Local Services IPC Handlers
// ============================================================================

fn parse_job_kind_param(raw: &str) -> Result<JobKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "one_shot" | "oneshot" | "one-shot" => Ok(JobKind::OneShot),
        "server" => Ok(JobKind::Server),
        "mcp" => Ok(JobKind::Mcp),
        "cron" => Ok(JobKind::Cron),
        other => Err(format!(
            "Invalid job kind '{other}': expected 'one_shot', 'server', 'mcp', or 'cron'"
        )),
    }
}

fn parse_mcp_transport_param(raw: &str) -> Result<jobs::McpTransport, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stdio" => Ok(jobs::McpTransport::Stdio),
        "loopback_http" | "loopback-http" | "loopbackhttp" => Ok(jobs::McpTransport::LoopbackHttp),
        other => Err(format!(
            "Invalid mcp_transport '{other}': expected 'stdio' or 'loopback_http'"
        )),
    }
}

fn parse_gateway_expose_param(raw: &str) -> Result<GatewayExposeMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" => Ok(GatewayExposeMode::Off),
        "lazy" => Ok(GatewayExposeMode::Lazy),
        "direct" => Ok(GatewayExposeMode::Direct),
        other => Err(format!(
            "Invalid gateway_expose '{other}': expected 'off', 'lazy', or 'direct'"
        )),
    }
}

fn is_valid_secret_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_secret_env_keys_param(raw: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = val.as_array() else {
        return Err("Parameter 'secret_env_keys' must be an array of env variable names".to_string());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err("Parameter 'secret_env_keys' must contain only strings".to_string());
        };
        let key = s.trim();
        if !is_valid_secret_env_key(key) {
            return Err(format!(
                "Invalid secret_env_keys entry '{s}': must match [A-Za-z_][A-Za-z0-9_]*"
            ));
        }
        if !out.iter().any(|existing| existing == key) {
            out.push(key.to_string());
        }
    }
    Ok(out)
}

fn parse_env_param(raw: Option<&Value>) -> Result<Vec<(String, String)>, String> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let validate_kv = |k: &str, v: &str| -> Result<(String, String), String> {
        let key = k.trim();
        if key.is_empty() {
            return Err("Environment variable name must not be empty".to_string());
        }
        if key.contains('=') || key.chars().any(|c| c.is_control()) {
            return Err(format!("Invalid environment variable name: '{key}'"));
        }
        if v.contains('\0') {
            return Err(format!(
                "Environment variable '{key}' value must not contain NUL bytes"
            ));
        }
        Ok((key.to_string(), v.to_string()))
    };

    if let Some(obj) = val.as_object() {
        let mut out = Vec::with_capacity(obj.len());
        for (k, v) in obj {
            let Some(vs) = v.as_str() else {
                return Err(format!("Environment variable '{k}' value must be a string"));
            };
            out.push(validate_kv(k, vs)?);
        }
        return Ok(out);
    }
    if let Some(arr) = val.as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for entry in arr {
            let Some(pair) = entry.as_array() else {
                return Err(
                    "Each 'env' array entry must be a [key, value] string pair".to_string(),
                );
            };
            if pair.len() != 2 {
                return Err(
                    "Each 'env' array entry must have exactly 2 elements [key, value]".to_string(),
                );
            }
            let (Some(k), Some(v)) = (pair[0].as_str(), pair[1].as_str()) else {
                return Err("Environment variable key and value must be strings".to_string());
            };
            out.push(validate_kv(k, v)?);
        }
        return Ok(out);
    }
    Err("Parameter 'env' must be an array of [key, value] pairs or a JSON object".to_string())
}

/// Parse a `JobDef` from either `{ "job": { ... } }` or flat top-level fields.
/// Auto-slugs `id` from `title` when `id` is omitted or empty, and validates all fields.
pub(crate) fn parse_job_def_from_json(
    raw: &Value,
    existing: &[JobDef],
) -> Result<JobDef, String> {
    let Some(root_obj) = raw.as_object() else {
        return Err("Job registration payload must be a JSON object".to_string());
    };
    let obj = match root_obj.get("job") {
        Some(v) if !v.is_null() => v
            .as_object()
            .ok_or_else(|| "Parameter 'job' must be a JSON object".to_string())?,
        _ => root_obj,
    };

    let title = obj
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required non-empty string parameter 'title'".to_string())?;

    let command = obj
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required non-empty string parameter 'command'".to_string())?;

    let kind = match obj.get("kind") {
        None | Some(Value::Null) => JobKind::OneShot,
        Some(Value::String(s)) if s.trim().is_empty() => JobKind::OneShot,
        Some(Value::String(s)) => parse_job_kind_param(s)?,
        Some(_) => {
            return Err(
                "Parameter 'kind' must be a string ('one_shot', 'server', 'mcp', or 'cron')"
                    .to_string(),
            );
        }
    };

    let id = match obj.get("id") {
        None | Some(Value::Null) => jobs::slugify_job_id(title, existing),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                jobs::slugify_job_id(title, existing)
            } else if trimmed.chars().any(|c| c.is_control()) {
                return Err("Parameter 'id' must not contain control characters".to_string());
            } else {
                trimmed.to_string()
            }
        }
        Some(_) => return Err("Parameter 'id' must be a string".to_string()),
    };

    let description = match obj.get("description") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err("Parameter 'description' must be a string".to_string()),
    };

    let icon = match obj.get("icon") {
        None | Some(Value::Null) => kind.default_icon().to_string(),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                kind.default_icon().to_string()
            } else {
                trimmed.to_string()
            }
        }
        Some(_) => return Err("Parameter 'icon' must be a string".to_string()),
    };

    let icon_path = match obj.get("icon_path") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                let _ = crate::icons::validate_local_icon_path(trimmed)?;
                Some(trimmed.to_string())
            }
        }
        Some(_) => return Err("Parameter 'icon_path' must be a string".to_string()),
    };

    let cwd = match obj.get("cwd") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.chars().any(|c| c.is_control()) {
                return Err("Parameter 'cwd' must not contain control characters".to_string());
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return Err("Parameter 'cwd' must be a string".to_string()),
    };

    let env = parse_env_param(obj.get("env"))?;

    let port = match obj.get("port") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let Some(n) = v.as_u64() else {
                return Err("Parameter 'port' must be an integer between 1 and 65535".to_string());
            };
            if n == 0 || n > u16::MAX as u64 {
                return Err("Parameter 'port' must be between 1 and 65535".to_string());
            }
            Some(n as u16)
        }
    };

    let health_path = match obj.get("health_path") {
        None | Some(Value::Null) => (kind == JobKind::Server).then(|| "/".to_string()),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                (kind == JobKind::Server).then(|| "/".to_string())
            } else if !trimmed.starts_with('/')
                || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(
                    "Parameter 'health_path' must start with '/' and contain no whitespace or control characters"
                        .to_string(),
                );
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return Err("Parameter 'health_path' must be a string".to_string()),
    };

    let mcp_transport = match obj.get("mcp_transport") {
        None | Some(Value::Null) => (kind == JobKind::Mcp).then_some(jobs::McpTransport::Stdio),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                (kind == JobKind::Mcp).then_some(jobs::McpTransport::Stdio)
            } else {
                Some(parse_mcp_transport_param(trimmed)?)
            }
        }
        Some(_) => {
            return Err("Parameter 'mcp_transport' must be 'stdio' or 'loopback_http'".to_string());
        }
    };

    let mcp_endpoint_path = match obj.get("mcp_endpoint_path") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else if !trimmed.starts_with('/')
                || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(
                    "Parameter 'mcp_endpoint_path' must start with '/' and contain no whitespace or control characters"
                        .to_string(),
                );
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return Err("Parameter 'mcp_endpoint_path' must be a string".to_string()),
    };

    let cron_expr = match obj.get("cron_expr") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return Err("Parameter 'cron_expr' must be a string".to_string()),
    };

    let cron_enabled = match obj.get("cron_enabled") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("Parameter 'cron_enabled' must be a boolean".to_string()),
    };

    if kind == JobKind::Cron {
        if let Some(ref expr) = cron_expr {
            jobs::CronSchedule::parse(expr)?;
        } else if cron_enabled {
            return Err("Cron job with cron_enabled=true requires a valid 'cron_expr'".to_string());
        }
    }

    let keep_alive_on_quit = match obj.get("keep_alive_on_quit") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("Parameter 'keep_alive_on_quit' must be a boolean".to_string()),
    };

    let http_presets = match obj.get("http_presets") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) if v.is_array() => serde_json::from_value::<Vec<jobs::HttpPreset>>(v.clone())
            .map_err(|e| format!("Invalid 'http_presets': {e}"))?,
        Some(_) => return Err("Parameter 'http_presets' must be an array".to_string()),
    };

    let gateway_expose = match obj.get("gateway_expose") {
        None | Some(Value::Null) => GatewayExposeMode::Off,
        Some(Value::String(s)) if s.trim().is_empty() => GatewayExposeMode::Off,
        Some(Value::String(s)) => parse_gateway_expose_param(s)?,
        Some(_) => {
            return Err(
                "Parameter 'gateway_expose' must be 'off', 'lazy', or 'direct'".to_string(),
            );
        }
    };

    let standby = match obj.get("standby") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("Parameter 'standby' must be a boolean".to_string()),
    };

    let secret_env_keys = parse_secret_env_keys_param(obj.get("secret_env_keys"))?;

    let mut job = JobDef::new_default(kind, id, title.to_string());
    job.description = description;
    job.icon = icon;
    job.icon_path = icon_path;
    job.command = command.to_string();
    job.cwd = cwd;
    job.env = env;
    job.port = port;
    job.health_path = health_path;
    job.mcp_transport = mcp_transport;
    job.mcp_endpoint_path = mcp_endpoint_path;
    job.cron_expr = cron_expr;
    job.cron_enabled = cron_enabled;
    job.keep_alive_on_quit = keep_alive_on_quit;
    job.http_presets = http_presets;
    job.gateway_expose = gateway_expose;
    job.standby = standby;
    job.secret_env_keys = secret_env_keys;
    Ok(job)
}

fn require_job_id_param<'a>(params: &'a Value) -> Result<&'a str, String> {
    params
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required non-empty string parameter 'id'".to_string())
}

fn find_job_by_id<'a>(jobs: &'a [JobDef], job_id: &str) -> Result<&'a JobDef, String> {
    jobs.iter()
        .find(|j| j.id == job_id)
        .ok_or_else(|| format!("Job not found: '{job_id}'"))
}

fn parse_string_array_param(params: &Value, key: &str) -> Result<Vec<String>, String> {
    let Some(raw) = params.get(key) else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = raw.as_array() else {
        return Err(format!("Parameter '{key}' must be an array of strings"));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(format!("Parameter '{key}' must contain only strings"));
        };
        out.push(s.to_string());
    }
    Ok(out)
}

fn parse_headers_param(params: &Value) -> Result<Vec<(String, String)>, String> {
    let Some(raw) = params.get("headers") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    if let Some(obj) = raw.as_object() {
        let mut out = Vec::with_capacity(obj.len());
        for (k, v) in obj {
            let Some(val) = v.as_str() else {
                return Err(format!("Header '{k}' value must be a string"));
            };
            out.push((k.clone(), val.to_string()));
        }
        return Ok(out);
    }
    if let Some(arr) = raw.as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for entry in arr {
            let Some(pair) = entry.as_array() else {
                return Err("Each header entry must be a [name, value] string pair".to_string());
            };
            if pair.len() != 2 {
                return Err("Each header entry must have exactly 2 elements [name, value]".to_string());
            }
            let (Some(k), Some(v)) = (pair[0].as_str(), pair[1].as_str()) else {
                return Err("Header name and value must be strings".to_string());
            };
            out.push((k.to_string(), v.to_string()));
        }
        return Ok(out);
    }
    Err("Parameter 'headers' must be an array of [name, value] pairs or a JSON object".to_string())
}

fn parse_probe_timeout_ms(params: &Value) -> u64 {
    params
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .filter(|&ms| ms > 0)
        .map(|ms| ms.clamp(100, MAX_JOB_PROBE_TIMEOUT_MS))
        .unwrap_or(job_probe::DEFAULT_HTTP_TIMEOUT_MS)
}

/// Build an agent-safe job summary: NEVER exposes raw `env` values (only `env_keys`),
/// and applies `redact_secret_patterns` to `command` and `description` when enabled.
pub(crate) fn job_summary_json(job: &JobDef, status: &JobRuntimeStatus, redact: bool) -> Value {
    let description = if redact {
        crate::policy::redact_secret_patterns(&job.description)
    } else {
        job.description.clone()
    };
    let command = if redact {
        crate::policy::redact_secret_patterns(&job.command)
    } else {
        job.command.clone()
    };
    let env_keys: Vec<&str> = job
        .env
        .iter()
        .map(|(k, _)| k.as_str())
        .filter(|k| !k.trim().is_empty())
        .collect();
    let secret_env_keys: Vec<&str> = job
        .secret_env_keys
        .iter()
        .map(String::as_str)
        .filter(|k| !k.trim().is_empty())
        .collect();

    json!({
        "id": job.id,
        "title": job.title,
        "kind": job.kind.as_str(),
        "description": description,
        "icon": job.effective_icon(),
        "icon_path": job.icon_path,
        "command": command,
        "cwd": job.cwd,
        "env_keys": env_keys,
        "port": job.port,
        "health_path": job.health_path,
        "mcp_transport": job.mcp_transport.map(|t| t.as_str()),
        "mcp_endpoint_path": job.mcp_endpoint_path,
        "cron_expr": job.cron_expr,
        "cron_enabled": job.cron_enabled,
        "keep_alive_on_quit": job.keep_alive_on_quit,
        "gateway_expose": job.gateway_expose.as_str(),
        "standby": job.standby,
        "secret_env_keys": secret_env_keys,
        "status": status,
    })
}

#[allow(clippy::too_many_arguments)]
fn handle_jobs_rpc_with(
    id: Option<Value>,
    method: &str,
    params: &Value,
    perms: &IpcPermissions,
    jobs: &[JobDef],
    supervisor: &JobSupervisor,
    store_path: Option<&Path>,
    on_refresh: Option<&RefreshCallback>,
) -> IpcResponse {
    // Defense-in-depth: always enforce fail-closed policy gate before touching supervisor/files.
    if let Err(msg) = crate::policy::authorize_jobs_ipc_method(
        method,
        perms.allow_jobs_read,
        perms.allow_jobs_control,
    ) {
        return IpcResponse::err(id, "PERMISSION_DENIED", msg);
    }

    match method {
        "list_jobs" => {
            let kind_filter = match params
                .get("kind")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => match parse_job_kind_param(raw) {
                    Ok(k) => Some(k),
                    Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
                },
                None => None,
            };
            let probe_ports = params
                .get("probe_ports")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let filtered: Vec<JobDef> = jobs
                .iter()
                .filter(|j| kind_filter.is_none_or(|k| j.kind == k))
                .cloned()
                .collect();
            let statuses = supervisor.snapshot_statuses(&filtered, probe_ports);

            let items: Vec<Value> = filtered
                .iter()
                .map(|job| {
                    let st = statuses
                        .get(&job.id)
                        .cloned()
                        .unwrap_or_else(|| supervisor.status_for_job(job, false));
                    job_summary_json(job, &st, perms.redact_secrets)
                })
                .collect();
            let total = items.len();
            IpcResponse::ok(
                id,
                json!({
                    "jobs": items,
                    "total": total,
                }),
            )
        }
        "get_job_status" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let job = match find_job_by_id(jobs, target_id) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
            };
            let probe_port = params
                .get("probe_port")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let status = supervisor.status_for_job(job, probe_port);
            IpcResponse::ok(
                id,
                json!({
                    "job": job_summary_json(job, &status, perms.redact_secrets),
                    "status": status,
                }),
            )
        }
        "get_job_logs" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let job = match find_job_by_id(jobs, target_id) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
            };
            let lines = params
                .get("lines")
                .and_then(|v| v.as_u64())
                .map(|n| (n as usize).clamp(1, MAX_JOB_LOG_LINES))
                .unwrap_or(DEFAULT_JOB_LOG_LINES);
            let raw_logs = supervisor.read_log_tail(&job.id, lines, MAX_JOB_LOG_BYTES);
            let logs = if perms.redact_secrets {
                crate::policy::redact_secret_patterns(&raw_logs)
            } else {
                raw_logs
            };
            let line_count = if logs.is_empty() {
                0
            } else {
                logs.lines().count()
            };
            IpcResponse::ok(
                id,
                json!({
                    "id": job.id,
                    "title": job.title,
                    "lines_requested": lines,
                    "line_count": line_count,
                    "logs": logs,
                }),
            )
        }
        "start_job" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let job = match find_job_by_id(jobs, target_id) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
            };
            match supervisor.start_or_run_job(job, &[]) {
                Ok(status) => IpcResponse::ok(
                    id,
                    json!({
                        "id": job.id,
                        "title": job.title,
                        "message": format!("Started '{}'", job.title),
                        "status": status,
                    }),
                ),
                Err(err) => IpcResponse::err(id, "JOB_START_FAILED", err),
            }
        }
        "stop_job" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let job = match find_job_by_id(jobs, target_id) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
            };
            match supervisor.stop_job(job) {
                Ok(message) => {
                    let status = supervisor.status_for_job(job, false);
                    IpcResponse::ok(
                        id,
                        json!({
                            "id": job.id,
                            "title": job.title,
                            "message": message,
                            "status": status,
                        }),
                    )
                }
                Err(err) => IpcResponse::err(id, "JOB_STOP_FAILED", err),
            }
        }
        "restart_job" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let job = match find_job_by_id(jobs, target_id) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
            };
            match supervisor.restart_job(job) {
                Ok(status) => IpcResponse::ok(
                    id,
                    json!({
                        "id": job.id,
                        "title": job.title,
                        "message": format!("Restarted '{}'", job.title),
                        "status": status,
                    }),
                ),
                Err(err) => IpcResponse::err(id, "JOB_RESTART_FAILED", err),
            }
        }
        "run_job" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let args = match parse_string_array_param(params, "args") {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let job = match find_job_by_id(jobs, target_id) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
            };
            if matches!(job.kind, JobKind::OneShot | JobKind::Cron) {
                match supervisor.run_oneshot_capture(job, &args) {
                    Ok(out) => {
                        let output = if perms.redact_secrets {
                            crate::policy::redact_secret_patterns(&out.output)
                        } else {
                            out.output
                        };
                        let status = supervisor.status_for_job(job, false);
                        IpcResponse::ok(
                            id,
                            json!({
                                "id": job.id,
                                "title": job.title,
                                "kind": job.kind.as_str(),
                                "success": out.success,
                                "exit_code": out.exit_code,
                                "output": output,
                                "status": status,
                            }),
                        )
                    }
                    Err(err) => IpcResponse::err(id, "JOB_RUN_FAILED", err),
                }
            } else {
                match supervisor.start_or_run_job(job, &args) {
                    Ok(status) => IpcResponse::ok(
                        id,
                        json!({
                            "id": job.id,
                            "title": job.title,
                            "kind": job.kind.as_str(),
                            "message": format!("Started '{}'", job.title),
                            "status": status,
                        }),
                    ),
                    Err(err) => IpcResponse::err(id, "JOB_RUN_FAILED", err),
                }
            }
        }
        "probe_job_http" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let job = match find_job_by_id(jobs, target_id) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
            };
            let Some(port) = job.port.filter(|&p| p > 0) else {
                return IpcResponse::err(
                    id,
                    "INVALID_JOB",
                    format!(
                        "Job '{}' has no configured loopback port for HTTP probing",
                        job.id
                    ),
                );
            };
            let method_str = params
                .get("method")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_uppercase())
                .unwrap_or_else(|| "GET".to_string());
            let path = params
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| job.effective_health_path().to_string());
            let headers = match parse_headers_param(params) {
                Ok(h) => h,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let body = params
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let timeout_ms = parse_probe_timeout_ms(params);

            let req = HttpTestRequest {
                port,
                method: method_str.clone(),
                path: path.clone(),
                headers,
                body,
                timeout_ms,
            };
            match job_probe::send_loopback_http(&req) {
                Ok(mut resp) => {
                    if perms.redact_secrets {
                        resp.body = crate::policy::redact_secret_patterns(&resp.body);
                        for (_, val) in &mut resp.headers {
                            *val = crate::policy::redact_secret_patterns(val);
                        }
                    }
                    IpcResponse::ok(
                        id,
                        json!({
                            "id": job.id,
                            "port": port,
                            "method": method_str,
                            "path": path,
                            "status_code": resp.status_code,
                            "status_text": resp.status_text,
                            "latency_ms": resp.latency_ms,
                            "headers": resp.headers,
                            "body": resp.body,
                            "truncated": resp.truncated,
                        }),
                    )
                }
                Err(err) => IpcResponse::err(id, "PROBE_FAILED", err),
            }
        }
        "probe_job_mcp" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let job = match find_job_by_id(jobs, target_id) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
            };
            if job.kind != JobKind::Mcp {
                return IpcResponse::err(
                    id,
                    "INVALID_JOB",
                    format!(
                        "Job '{}' has kind '{}'; MCP probing requires an 'mcp' job",
                        job.id,
                        job.kind.as_str()
                    ),
                );
            }
            let timeout_ms = parse_probe_timeout_ms(params);
            match job_probe::probe_mcp_list_tools(job, timeout_ms) {
                Ok(mut res) => {
                    if perms.redact_secrets {
                        for tool in &mut res.tools {
                            tool.description =
                                crate::policy::redact_secret_patterns(&tool.description);
                        }
                    }
                    IpcResponse::ok(
                        id,
                        json!({
                            "id": job.id,
                            "transport": job.effective_mcp_transport().as_str(),
                            "server_name": res.server_name,
                            "server_version": res.server_version,
                            "protocol_version": res.protocol_version,
                            "latency_ms": res.latency_ms,
                            "tools": res.tools,
                        }),
                    )
                }
                Err(err) => IpcResponse::err(id, "PROBE_FAILED", err),
            }
        }
        "call_job_mcp_tool" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let Some(tool_name) = params
                .get("tool")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return IpcResponse::err(
                    id,
                    "INVALID_PARAMS",
                    "Missing required non-empty string parameter 'tool'",
                );
            };
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => json!({}),
                Some(v) if v.is_object() => v.clone(),
                Some(_) => {
                    return IpcResponse::err(
                        id,
                        "INVALID_PARAMS",
                        "Parameter 'arguments' must be a JSON object",
                    );
                }
            };
            let job = match find_job_by_id(jobs, target_id) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
            };
            if job.kind != JobKind::Mcp {
                return IpcResponse::err(
                    id,
                    "INVALID_JOB",
                    format!(
                        "Job '{}' has kind '{}'; MCP tool calls require an 'mcp' job",
                        job.id,
                        job.kind.as_str()
                    ),
                );
            }
            let timeout_ms = parse_probe_timeout_ms(params);
            match job_probe::probe_mcp_call_tool(job, tool_name, arguments, timeout_ms) {
                Ok(mut res) => {
                    if perms.redact_secrets {
                        res.raw_json = crate::policy::redact_secret_patterns(&res.raw_json);
                    }
                    IpcResponse::ok(
                        id,
                        json!({
                            "id": job.id,
                            "tool": tool_name,
                            "latency_ms": res.latency_ms,
                            "is_error": res.is_error,
                            "raw_json": res.raw_json,
                        }),
                    )
                }
                Err(err) => IpcResponse::err(id, "PROBE_FAILED", err),
            }
        }
        "register_job" => {
            let existing = match store_path {
                Some(p) => jobs::load_declarative_jobs_from(p),
                None => jobs.to_vec(),
            };
            let job = match parse_job_def_from_json(params, &existing) {
                Ok(j) => j,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let prev_job = existing.iter().find(|j| j.id == job.id).cloned();
            let existed = prev_job.is_some();
            let saved_res = match store_path {
                Some(p) => jobs::upsert_job_in(p, job.clone()),
                None => jobs::upsert_job(job.clone()),
            };
            match saved_res {
                Ok(all_saved) => {
                    if store_path.is_none() {
                        let affects_gateway = (job.kind == JobKind::Mcp
                            && (job.standby || job.gateway_expose != GatewayExposeMode::Off))
                            || prev_job.as_ref().is_some_and(|p| {
                                p.kind == JobKind::Mcp
                                    && (p.standby || p.gateway_expose != GatewayExposeMode::Off)
                            });
                        if affects_gateway {
                            let jobs_for_sync = all_saved.clone();
                            let _ = thread::Builder::new()
                                .name("tachyonhub-gw-sync".to_string())
                                .spawn(move || {
                                    mcp_gateway::shared_gateway()
                                        .sync_standby_servers(&jobs_for_sync);
                                });
                        }
                    }
                    if let Some(cb) = on_refresh {
                        cb();
                    }
                    let saved = all_saved
                        .iter()
                        .find(|j| j.id == job.id)
                        .unwrap_or(&job);
                    let status = supervisor.status_for_job(saved, false);
                    let summary = job_summary_json(saved, &status, perms.redact_secrets);
                    IpcResponse::ok(
                        id,
                        json!({
                            "id": saved.id,
                            "created": !existed,
                            "job": summary,
                        }),
                    )
                }
                Err(err) => IpcResponse::err(id, "JOB_REGISTER_FAILED", err),
            }
        }
        "unregister_job" => {
            let target_id = match require_job_id_param(params) {
                Ok(v) => v,
                Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
            };
            let existing = match store_path {
                Some(p) => jobs::load_declarative_jobs_from(p)
                    .into_iter()
                    .find(|j| j.id == target_id),
                None => jobs.iter().find(|j| j.id == target_id).cloned(),
            };
            if let Some(ref existing_job) = existing
                && supervisor
                    .status_for_job(existing_job, false)
                    .state
                    .is_running()
            {
                let _ = supervisor.stop_job(existing_job);
            }
            let del_res = match store_path {
                Some(p) => jobs::delete_job_in(p, target_id),
                None => jobs::delete_job(target_id),
            };
            match del_res {
                Ok(deleted) => {
                    if deleted {
                        if store_path.is_none()
                            && existing.as_ref().is_some_and(|p| {
                                p.kind == JobKind::Mcp
                                    && (p.standby || p.gateway_expose != GatewayExposeMode::Off)
                            })
                        {
                            let updated_jobs = jobs::load_declarative_jobs();
                            let _ = thread::Builder::new()
                                .name("tachyonhub-gw-sync".to_string())
                                .spawn(move || {
                                    mcp_gateway::shared_gateway()
                                        .sync_standby_servers(&updated_jobs);
                                });
                        }
                        if let Some(cb) = on_refresh {
                            cb();
                        }
                    }
                    IpcResponse::ok(
                        id,
                        json!({
                            "id": target_id,
                            "deleted": deleted,
                        }),
                    )
                }
                Err(err) => IpcResponse::err(id, "JOB_UNREGISTER_FAILED", err),
            }
        }
        other => IpcResponse::err(
            id,
            "METHOD_NOT_FOUND",
            format!("Unknown IPC method: {other}"),
        ),
    }
}

// ============================================================================
// Fail-Closed MCP Gateway IPC Handlers
// ============================================================================

fn extract_profile_param(params: &Value) -> Result<Option<&str>, String> {
    match params.get("profile") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err("Parameter 'profile' must be a string".to_string()),
    }
}

fn extract_protocol_version_param(params: &Value) -> Result<McpProtocolVersion, String> {
    match params.get("protocol_version") {
        None | Some(Value::Null) => Ok(McpProtocolVersion::V2025_11_25),
        Some(Value::String(s)) => Ok(McpProtocolVersion::parse(s)
            .unwrap_or(McpProtocolVersion::V2025_11_25)),
        Some(_) => Err("Parameter 'protocol_version' must be a string".to_string()),
    }
}

fn extract_client_capabilities_param(params: &Value) -> Result<Option<Value>, String> {
    match params.get("client_capabilities") {
        None | Some(Value::Null) => Ok(None),
        Some(v) if v.is_object() => Ok(Some(v.clone())),
        Some(_) => Err("Parameter 'client_capabilities' must be a JSON object".to_string()),
    }
}

fn require_task_id_param(params: &Value) -> Result<&str, String> {
    params
        .get("task_id")
        .or_else(|| params.get("taskId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required non-empty string parameter 'task_id'".to_string())
}

fn task_store_error_to_ipc(id: Option<Value>, err: TaskStoreError) -> IpcResponse {
    let code = format!("MCP_RPC_{}", err.json_rpc_code().unsigned_abs());
    IpcResponse::err(id, &code, err.message())
}

fn effective_gateway_policy(perms: &IpcPermissions) -> GatewayPolicyDocument {
    if let Some(ref doc) = perms.gateway_policy {
        let mut effective = doc.clone();
        effective.gateway_enabled = perms.gateway_enabled && effective.gateway_enabled;
        effective
    } else {
        let tmp_cfg = crate::config::AgentApiConfig {
            gateway_enabled: perms.gateway_enabled,
            agent_profiles: perms.agent_profiles.clone(),
            ..Default::default()
        };
        GatewayPolicyDocument::from_agent_api_config(&tmp_cfg)
    }
}

fn build_gateway_servers_json(
    gateway: &McpGatewayPool,
    jobs: &[JobDef],
    doc: &GatewayPolicyDocument,
    profile_opt: Option<&str>,
) -> Vec<Value> {
    gateway
        .status_snapshot(jobs)
        .into_iter()
        .map(|st| {
            let authorized = gateway_policy::evaluate_service_visible(
                doc,
                profile_opt,
                &st.job_id,
                &st.expose_mode,
            );
            let mut val = serde_json::to_value(&st).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("authorized".to_string(), Value::Bool(authorized));
            }
            val
        })
        .collect()
}

pub(crate) fn build_gateway_clients_json(profiles: &[AgentProfile]) -> Vec<Value> {
    profiles
        .iter()
        .map(|p| {
            json!({
                "name": p.name,
                "icon": p.effective_icon(),
                "icon_path": p.icon_path,
                "enabled": p.enabled,
                "allow_native_tools": p.allow_native_tools,
                "allow_gateway_tools": p.allow_gateway_tools,
                "allowed_mcp_jobs": p.allowed_mcp_jobs,
            })
        })
        .collect()
}

fn handle_gateway_rpc_with(
    id: Option<Value>,
    method: &str,
    params: &Value,
    perms: &IpcPermissions,
    jobs: &[JobDef],
    gateway: &McpGatewayPool,
) -> IpcResponse {
    let profile_opt = match extract_profile_param(params) {
        Ok(p) => p,
        Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
    };

    let doc = effective_gateway_policy(perms);
    let resolved = perms.resolve_profile(profile_opt);
    let (profile_enabled, allow_gateway_tools) = match &resolved {
        Some(p) => (p.enabled, p.allow_gateway_tools),
        None => (false, false),
    };

    // Fail-closed policy gate: enforces gateway_enabled, profile.enabled, and allow_gateway_tools.
    if let Err(msg) = crate::policy::authorize_gateway_ipc_method(
        method,
        doc.gateway_enabled,
        profile_enabled,
        allow_gateway_tools,
    ) {
        return IpcResponse::err(id, "PERMISSION_DENIED", msg);
    }

    let Some(profile) = resolved else {
        return IpcResponse::err(
            id,
            "PERMISSION_DENIED",
            "This agent pairing profile is disabled or unknown in TachyonHub MCP & Agent Settings.",
        );
    };

    let upstream_ver = match extract_protocol_version_param(params) {
        Ok(v) => v,
        Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
    };
    let client_caps = match extract_client_capabilities_param(params) {
        Ok(c) => c,
        Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
    };

    match method {
        "gateway_status" => {
            let servers = build_gateway_servers_json(gateway, jobs, &doc, profile_opt);
            let effective_profiles = perms.effective_agent_profiles();
            let clients = build_gateway_clients_json(&effective_profiles);
            let policy_path = gateway_policy::gateway_policy_path();
            IpcResponse::ok(
                id,
                json!({
                    "gateway_enabled": doc.gateway_enabled,
                    "auth_mode": doc.auth_mode.as_str(),
                    "policy_path": policy_path.to_string_lossy(),
                    "profile": profile.name,
                    "allow_native_tools": profile.allow_native_tools,
                    "allow_gateway_tools": profile.allow_gateway_tools,
                    "allowed_mcp_jobs": profile.allowed_mcp_jobs,
                    "servers": servers,
                    "clients": clients,
                    "polyfills": {
                        "upstream_max_version": doc.polyfills.upstream_max_version.as_str(),
                        "active_tasks": gateway.task_store().active_count(),
                        "stored_tasks": gateway.task_store().stored_count(),
                    },
                }),
            )
        }
        "gateway_list_direct_tools" => {
            let tools: Vec<_> = gateway
                .list_direct_tools_with_polyfill(
                    jobs,
                    &profile.allowed_mcp_jobs,
                    upstream_ver,
                    &doc.polyfills,
                )
                .into_iter()
                .filter(|hit| {
                    gateway_policy::evaluate_tool_access(
                        &doc,
                        profile_opt,
                        &hit.server_id,
                        &hit.expose_mode,
                        &hit.tool_name,
                    )
                    .is_allowed()
                })
                .collect();
            IpcResponse::ok(
                id,
                json!({
                    "profile": profile.name,
                    "tools": tools,
                }),
            )
        }
        "gateway_search_tools" => {
            let query = match params.get("query") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                Some(_) => {
                    return IpcResponse::err(
                        id,
                        "INVALID_PARAMS",
                        "Parameter 'query' must be a string",
                    );
                }
            };
            let server = match params.get("server") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    }
                }
                Some(_) => {
                    return IpcResponse::err(
                        id,
                        "INVALID_PARAMS",
                        "Parameter 'server' must be a string",
                    );
                }
            };
            let limit = match params.get("limit") {
                None | Some(Value::Null) => 10usize,
                Some(v) => match v.as_u64() {
                    Some(n) => (n as usize).clamp(1, 40),
                    None => {
                        return IpcResponse::err(
                            id,
                            "INVALID_PARAMS",
                            "Parameter 'limit' must be a positive integer (1..=40)",
                        );
                    }
                },
            };

            let fetch_limit = limit.saturating_mul(3).clamp(20, 80);
            let mut tools: Vec<_> = gateway
                .search_tools_with_polyfill(
                    jobs,
                    &profile.allowed_mcp_jobs,
                    query,
                    server,
                    fetch_limit,
                    upstream_ver,
                    &doc.polyfills,
                )
                .into_iter()
                .filter(|hit| {
                    gateway_policy::evaluate_tool_access(
                        &doc,
                        profile_opt,
                        &hit.server_id,
                        &hit.expose_mode,
                        &hit.tool_name,
                    )
                    .is_allowed()
                })
                .collect();
            tools.truncate(limit);
            let total = tools.len();
            IpcResponse::ok(
                id,
                json!({
                    "profile": profile.name,
                    "total": total,
                    "tools": tools,
                }),
            )
        }
        "gateway_call_tool" => {
            let Some(server) = params
                .get("server")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return IpcResponse::err(
                    id,
                    "INVALID_PARAMS",
                    "Missing required non-empty string parameter 'server'",
                );
            };
            let Some(tool) = params
                .get("tool")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return IpcResponse::err(
                    id,
                    "INVALID_PARAMS",
                    "Missing required non-empty string parameter 'tool'",
                );
            };
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => json!({}),
                Some(v) if v.is_object() => v.clone(),
                Some(_) => {
                    return IpcResponse::err(
                        id,
                        "INVALID_PARAMS",
                        "Parameter 'arguments' must be a JSON object",
                    );
                }
            };
            let task_req = match params.get("task") {
                None | Some(Value::Null) => None,
                Some(v) if v.is_object() => Some(v.clone()),
                Some(_) => {
                    return IpcResponse::err(
                        id,
                        "INVALID_PARAMS",
                        "Parameter 'task' must be a JSON object",
                    );
                }
            };

            // Enforce gateway eligibility, profile allowlist, and IAM/Cedar tool-level ACL policy
            // BEFORE invoking the downstream gateway or virtual service executor.
            let Some(job) = jobs.iter().find(|j| j.id == server) else {
                return IpcResponse::err(
                    id,
                    "JOB_NOT_FOUND",
                    format!("MCP job '{server}' not found"),
                );
            };
            if !job.is_gateway_eligible() {
                if job.gateway_expose == GatewayExposeMode::Off {
                    return IpcResponse::err(
                        id,
                        "PERMISSION_DENIED",
                        format!(
                            "Job '{server}' is not exposed via the Gateway (gateway_expose is 'off')"
                        ),
                    );
                }
                return IpcResponse::err(
                    id,
                    "PERMISSION_DENIED",
                    format!(
                        "Job '{server}' is not an MCP server or enabled virtual MCP service"
                    ),
                );
            }
            if !crate::policy::authorize_gateway_job(
                &job.id,
                job.gateway_expose.as_str(),
                &profile.allowed_mcp_jobs,
            ) {
                return IpcResponse::err(
                    id,
                    "PERMISSION_DENIED",
                    format!(
                        "Job '{server}' is not permitted by this agent pairing profile's allowed_mcp_jobs allowlist"
                    ),
                );
            }
            if let AclDecision::Deny(reason) = gateway_policy::evaluate_tool_access(
                &doc,
                profile_opt,
                server,
                job.gateway_expose.as_str(),
                tool,
            ) {
                return IpcResponse::err(
                    id,
                    "PERMISSION_DENIED",
                    format!("Tool '{server}/{tool}' denied by gateway ACL policy: {reason}"),
                );
            }

            match gateway.call_tool_with_polyfill(
                job,
                tool,
                arguments,
                &profile.name,
                upstream_ver,
                client_caps.as_ref(),
                task_req.as_ref(),
                &doc.polyfills,
                perms.redact_secrets,
            ) {
                Ok(res) => match serde_json::to_value(&res) {
                    Ok(mut val) => {
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("duration_ms".to_string(), json!(res.latency_ms));
                        }
                        IpcResponse::ok(id, val)
                    }
                    Err(err) => IpcResponse::err(
                        id,
                        "SERIALIZATION_ERROR",
                        format!("Failed to serialize gateway tool result: {err}"),
                    ),
                },
                Err(err) => {
                    let code = if err.contains("not exposed via the Gateway")
                        || err.contains("not permitted by this agent pairing profile")
                    {
                        "PERMISSION_DENIED"
                    } else if err.contains("not found") {
                        "JOB_NOT_FOUND"
                    } else if err.contains("Async task concurrency limit reached") {
                        "MCP_RPC_32001"
                    } else if err.contains("Async task execution is forbidden")
                        || err.contains("requires async task execution")
                    {
                        "MCP_RPC_32602"
                    } else {
                        "GATEWAY_CALL_FAILED"
                    };
                    IpcResponse::err(id, code, err)
                }
            }
        }
        "gateway_refresh" => {
            let target_id = match params.get("id") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    }
                }
                Some(_) => {
                    return IpcResponse::err(
                        id,
                        "INVALID_PARAMS",
                        "Parameter 'id' must be a string",
                    );
                }
            };

            if let Some(job_id) = target_id {
                let job = match find_job_by_id(jobs, job_id) {
                    Ok(j) => j,
                    Err(msg) => return IpcResponse::err(id, "JOB_NOT_FOUND", msg),
                };
                if job.kind != JobKind::Mcp && !job.is_virtual_mcp() {
                    return IpcResponse::err(
                        id,
                        "INVALID_JOB",
                        format!(
                            "Job '{}' has kind '{}'; gateway refresh requires an 'mcp' job or enabled virtual MCP service",
                            job.id,
                            job.kind.as_str()
                        ),
                    );
                }
                let allowed_by_policy = if job.gateway_expose == GatewayExposeMode::Off {
                    profile.allowed_mcp_jobs.is_empty()
                        || profile.allowed_mcp_jobs.iter().any(|a| a == &job.id)
                } else {
                    gateway_policy::evaluate_service_visible(
                        &doc,
                        profile_opt,
                        &job.id,
                        job.gateway_expose.as_str(),
                    )
                };
                if !allowed_by_policy {
                    return IpcResponse::err(
                        id,
                        "PERMISSION_DENIED",
                        format!(
                            "MCP job '{}' is not permitted by this agent pairing profile's gateway ACL policy",
                            job.id
                        ),
                    );
                }
                if let Err(err) = gateway.refresh_job_catalog(job) {
                    return IpcResponse::err(id, "GATEWAY_REFRESH_FAILED", err);
                }
                let servers = build_gateway_servers_json(gateway, jobs, &doc, profile_opt);
                IpcResponse::ok(
                    id,
                    json!({
                        "profile": profile.name,
                        "refreshed_id": job.id,
                        "servers": servers,
                    }),
                )
            } else {
                if profile.allowed_mcp_jobs.is_empty() {
                    gateway.sync_standby_servers(jobs);
                    for job in jobs {
                        if job.kind == JobKind::Mcp
                            && !job.standby
                            && job.gateway_expose != GatewayExposeMode::Off
                        {
                            let _ = gateway.refresh_job_catalog(job);
                        }
                    }
                } else {
                    for job in jobs {
                        if (job.kind == JobKind::Mcp || job.is_virtual_mcp())
                            && profile.allowed_mcp_jobs.iter().any(|a| a == &job.id)
                            && (job.standby || job.gateway_expose != GatewayExposeMode::Off)
                        {
                            let _ = gateway.refresh_job_catalog(job);
                        }
                    }
                }
                let servers = build_gateway_servers_json(gateway, jobs, &doc, profile_opt);
                IpcResponse::ok(
                    id,
                    json!({
                        "profile": profile.name,
                        "servers": servers,
                    }),
                )
            }
        }
        "gateway_task_get" => {
            let task_id = match require_task_id_param(params) {
                Ok(t) => t,
                Err(msg) => return IpcResponse::err(id, "MCP_RPC_32602", msg),
            };
            match gateway
                .task_store()
                .get_task(&profile.name, task_id, upstream_ver)
            {
                Ok(val) => IpcResponse::ok(id, val),
                Err(err) => task_store_error_to_ipc(id, err),
            }
        }
        "gateway_task_result" => {
            let task_id = match require_task_id_param(params) {
                Ok(t) => t,
                Err(msg) => return IpcResponse::err(id, "MCP_RPC_32602", msg),
            };
            let wait_ms = match params.get("wait_ms") {
                None | Some(Value::Null) => 25_000u64,
                Some(v) => match v.as_u64() {
                    Some(n) => n.min(30_000),
                    None => {
                        return IpcResponse::err(
                            id,
                            "MCP_RPC_32602",
                            "Parameter 'wait_ms' must be a non-negative integer",
                        );
                    }
                },
            };
            match gateway
                .task_store()
                .get_task_result_payload(&profile.name, task_id, wait_ms)
            {
                Ok(val) => IpcResponse::ok(id, val),
                Err(err) => task_store_error_to_ipc(id, err),
            }
        }
        "gateway_task_cancel" => {
            let task_id = match require_task_id_param(params) {
                Ok(t) => t,
                Err(msg) => return IpcResponse::err(id, "MCP_RPC_32602", msg),
            };
            match gateway
                .task_store()
                .cancel_task(&profile.name, task_id, upstream_ver)
            {
                Ok(val) => IpcResponse::ok(id, val),
                Err(err) => task_store_error_to_ipc(id, err),
            }
        }
        "gateway_task_list" => {
            let cursor = match params.get("cursor") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    }
                }
                Some(_) => {
                    return IpcResponse::err(
                        id,
                        "MCP_RPC_32602",
                        "Parameter 'cursor' must be a string",
                    );
                }
            };
            let page_size = match params.get("page_size") {
                None | Some(Value::Null) => 50usize,
                Some(v) => match v.as_u64() {
                    Some(n) if n > 0 => (n as usize).clamp(1, 100),
                    _ => {
                        return IpcResponse::err(
                            id,
                            "MCP_RPC_32602",
                            "Parameter 'page_size' must be a positive integer",
                        );
                    }
                },
            };
            let val = gateway
                .task_store()
                .list_tasks(&profile.name, cursor, page_size);
            IpcResponse::ok(id, val)
        }
        "gateway_task_update" => {
            let task_id = match require_task_id_param(params) {
                Ok(t) => t,
                Err(msg) => return IpcResponse::err(id, "MCP_RPC_32602", msg),
            };
            let input = params.get("input").cloned().unwrap_or(Value::Null);
            match gateway
                .task_store()
                .update_task(&profile.name, task_id, &input, upstream_ver)
            {
                Ok(val) => IpcResponse::ok(id, val),
                Err(err) => task_store_error_to_ipc(id, err),
            }
        }
        other => IpcResponse::err(
            id,
            "METHOD_NOT_FOUND",
            format!("Unknown IPC method: {other}"),
        ),
    }
}

// ============================================================================
// Unified Hub Search IPC Handler (Shared `HybridSearchIndex` + `ScoringPreset::General`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HubSearchDomain {
    Services,
    Context,
    System,
}

const ALL_HUB_SEARCH_DOMAINS: [HubSearchDomain; 3] = [
    HubSearchDomain::Services,
    HubSearchDomain::Context,
    HubSearchDomain::System,
];

impl HubSearchDomain {
    fn as_str(self) -> &'static str {
        match self {
            HubSearchDomain::Services => "services",
            HubSearchDomain::Context => "context",
            HubSearchDomain::System => "system",
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "services" | "service" => Ok(HubSearchDomain::Services),
            "context" => Ok(HubSearchDomain::Context),
            "system" => Ok(HubSearchDomain::System),
            other => Err(format!(
                "Unknown scope '{other}': expected one of 'services', 'context', 'system'"
            )),
        }
    }

    fn kinds(self) -> &'static [HubSearchKind] {
        match self {
            HubSearchDomain::Services => &[HubSearchKind::Service, HubSearchKind::McpTool],
            HubSearchDomain::Context => &[
                HubSearchKind::Activity,
                HubSearchKind::Clipboard,
                HubSearchKind::Shot,
            ],
            HubSearchDomain::System => &[HubSearchKind::Proc, HubSearchKind::Disk],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum HubSearchKind {
    Service,
    McpTool,
    Activity,
    Clipboard,
    Shot,
    Proc,
    Disk,
}

const ALL_HUB_SEARCH_KINDS: [HubSearchKind; 7] = [
    HubSearchKind::Service,
    HubSearchKind::McpTool,
    HubSearchKind::Activity,
    HubSearchKind::Clipboard,
    HubSearchKind::Shot,
    HubSearchKind::Proc,
    HubSearchKind::Disk,
];

impl HubSearchKind {
    fn as_str(self) -> &'static str {
        match self {
            HubSearchKind::Service => "service",
            HubSearchKind::McpTool => "mcp_tool",
            HubSearchKind::Activity => "activity",
            HubSearchKind::Clipboard => "clipboard",
            HubSearchKind::Shot => "shot",
            HubSearchKind::Proc => "proc",
            HubSearchKind::Disk => "disk",
        }
    }

    fn domain(self) -> HubSearchDomain {
        match self {
            HubSearchKind::Service | HubSearchKind::McpTool => HubSearchDomain::Services,
            HubSearchKind::Activity | HubSearchKind::Clipboard | HubSearchKind::Shot => {
                HubSearchDomain::Context
            }
            HubSearchKind::Proc | HubSearchKind::Disk => HubSearchDomain::System,
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "service" => Ok(HubSearchKind::Service),
            "mcp_tool" => Ok(HubSearchKind::McpTool),
            "activity" => Ok(HubSearchKind::Activity),
            "clipboard" => Ok(HubSearchKind::Clipboard),
            "shot" => Ok(HubSearchKind::Shot),
            "proc" | "procs" | "process" | "processes" | "task" | "tasks" => {
                Ok(HubSearchKind::Proc)
            }
            "disk" | "storage" => Ok(HubSearchKind::Disk),
            other => Err(format!(
                "Unknown kind '{other}': expected one of 'service', 'mcp_tool', 'activity', 'clipboard', 'shot', 'proc' (alias 'task'), 'disk'"
            )),
        }
    }
}

fn service_uri_segment(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Server => "server",
        JobKind::Mcp => "mcp",
        JobKind::Cron => "cron",
        JobKind::OneShot => "script",
    }
}

fn parse_hub_search_scopes(params: &Value) -> Result<Option<Vec<HubSearchDomain>>, String> {
    let Some(raw) = params.get("scopes") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(arr) = raw.as_array() else {
        return Err("Parameter 'scopes' must be an array of strings".to_string());
    };
    if arr.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err("Parameter 'scopes' must contain only strings".to_string());
        };
        let parsed = HubSearchDomain::parse(s)?;
        if !out.contains(&parsed) {
            out.push(parsed);
        }
    }
    Ok(Some(out))
}

fn parse_hub_search_kinds_opt(params: &Value) -> Result<Option<Vec<HubSearchKind>>, String> {
    let Some(raw) = params.get("kinds") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(arr) = raw.as_array() else {
        return Err("Parameter 'kinds' must be an array of strings".to_string());
    };
    if arr.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err("Parameter 'kinds' must contain only strings".to_string());
        };
        let parsed = HubSearchKind::parse(s)?;
        if !out.contains(&parsed) {
            out.push(parsed);
        }
    }
    Ok(Some(out))
}

fn parse_hub_search_requested_kinds(params: &Value) -> Result<Vec<HubSearchKind>, String> {
    let scopes_opt = parse_hub_search_scopes(params)?;
    let kinds_opt = parse_hub_search_kinds_opt(params)?;
    match (scopes_opt, kinds_opt) {
        (None, None) => Ok(ALL_HUB_SEARCH_KINDS.to_vec()),
        (Some(scopes), None) => {
            let mut out = Vec::new();
            for scope in scopes {
                for &k in scope.kinds() {
                    if !out.contains(&k) {
                        out.push(k);
                    }
                }
            }
            Ok(out)
        }
        (None, Some(kinds)) => Ok(kinds),
        (Some(scopes), Some(kinds)) => {
            let mut out = Vec::new();
            for scope in scopes {
                for &k in scope.kinds() {
                    if kinds.contains(&k) && !out.contains(&k) {
                        out.push(k);
                    }
                }
            }
            Ok(out)
        }
    }
}

fn status_str_to_activity_status(raw: &str) -> ActivityStatus {
    match normalize_state_token(raw) {
        Some("attention") => ActivityStatus::Attention,
        Some("active") => ActivityStatus::Active,
        Some("idle") => ActivityStatus::Idle,
        Some("done") => ActivityStatus::Done,
        Some("archived") => ActivityStatus::Archived,
        _ => ActivityStatus::Idle,
    }
}

fn extract_json_schema_terms(schema: &Value) -> String {
    const MAX_CHARS: usize = 512;

    fn push_capped(dst: &mut String, text: &str, used: &mut usize) {
        let trimmed = text.trim();
        if trimmed.is_empty() || *used >= MAX_CHARS {
            return;
        }
        if !dst.is_empty() && *used < MAX_CHARS {
            dst.push(' ');
            *used += 1;
        }
        for ch in trimmed.chars() {
            if *used >= MAX_CHARS {
                break;
            }
            dst.push(ch);
            *used += 1;
        }
    }

    fn walk(node: &Value, depth: usize, out: &mut String, used: &mut usize) {
        if depth >= 2 || *used >= MAX_CHARS {
            return;
        }
        if let Some(props) = node.get("properties").and_then(|v| v.as_object()) {
            for (k, v) in props {
                if *used >= MAX_CHARS {
                    break;
                }
                push_capped(out, k, used);
                if let Some(desc) = v.get("description").and_then(|d| d.as_str()) {
                    push_capped(out, desc, used);
                }
                if depth + 1 < 2 {
                    if v.get("properties").is_some() {
                        walk(v, depth + 1, out, used);
                    } else if let Some(items) = v.get("items")
                        && items.get("properties").is_some()
                    {
                        walk(items, depth + 1, out, used);
                    }
                }
            }
        }
    }

    let mut out = String::new();
    let mut used = 0usize;
    walk(schema, 0, &mut out, &mut used);
    out
}

struct HubSearchCandidate {
    uri: String,
    domain: &'static str,
    kind: &'static str,
    id: String,
    group: String,
    title: String,
    subtitle: String,
    status: String,
    action_hint: Value,
    meta: Value,
}

fn ensure_search_group(
    groups: &mut Vec<SearchGroup>,
    group_map: &mut std::collections::HashMap<String, usize>,
    id: &str,
    title: &str,
    description: &str,
    extra_terms: &str,
) -> usize {
    if let Some(&idx) = group_map.get(id) {
        return idx;
    }
    let idx = groups.len();
    groups.push(SearchGroup {
        id: id.to_string(),
        title: title.to_string(),
        description: description.to_string(),
        extra_terms: extra_terms.to_string(),
    });
    group_map.insert(id.to_string(), idx);
    idx
}

fn handle_hub_search_with(
    id: Option<Value>,
    params: &Value,
    state: &Arc<RwLock<LiveIpcState>>,
    on_refresh: Option<&RefreshCallback>,
    gateway_override: Option<(&[JobDef], &McpGatewayPool)>,
) -> IpcResponse {
    let query = match params.get("query") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            return IpcResponse::err(
                id,
                "INVALID_PARAMS",
                "Parameter 'query' must be a string",
            );
        }
    };

    let requested_kinds = match parse_hub_search_requested_kinds(params) {
        Ok(k) => k,
        Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
    };

    let limit = match params.get("limit") {
        None | Some(Value::Null) => 15usize,
        Some(v) => match v.as_u64() {
            Some(n) if n > 0 => (n as usize).clamp(1, 50),
            _ => {
                return IpcResponse::err(
                    id,
                    "INVALID_PARAMS",
                    "Parameter 'limit' must be a positive integer (1..=50)",
                );
            }
        },
    };

    let profile_opt = match extract_profile_param(params) {
        Ok(p) => p,
        Err(msg) => return IpcResponse::err(id, "INVALID_PARAMS", msg),
    };

    // Peek permissions before triggering optional activity refresh so we never hold RwLock across callback.
    let perms_initial = {
        let guard = read_state(state);
        guard.permissions.clone()
    };

    if let Err(msg) = crate::policy::authorize_hub_search(
        perms_initial.allow_activity_read,
        perms_initial.allow_tasks_read,
        perms_initial.allow_disk_diagnostics,
        perms_initial.allow_jobs_read,
        perms_initial.allow_clipboard_read,
        perms_initial.allow_shots_read,
        perms_initial.gateway_enabled,
    ) {
        return IpcResponse::err(id, "PERMISSION_DENIED", msg);
    }

    let wants_activity = requested_kinds.contains(&HubSearchKind::Activity);
    if wants_activity
        && perms_initial.allow_activity_read
        && let Some(cb) = on_refresh
    {
        cb();
    }

    // Snapshot needed live state briefly and release RwLock before tasks/gateway work.
    let wants_clipboard = requested_kinds.contains(&HubSearchKind::Clipboard);
    let wants_shot = requested_kinds.contains(&HubSearchKind::Shot);
    let (perms, activities_snap, providers_snap, clipboard_snap, shots_snap) = {
        let guard = read_state(state);
        let p = guard.permissions.clone();
        let acts = if wants_activity && p.allow_activity_read {
            guard.activities.clone()
        } else {
            Vec::new()
        };
        let provs = if wants_activity && p.allow_activity_read {
            guard.providers.clone()
        } else {
            Vec::new()
        };
        let clips = if wants_clipboard && p.allow_clipboard_read {
            guard.clipboard.iter().take(60).cloned().collect()
        } else {
            Vec::new()
        };
        let shots = if wants_shot && p.allow_shots_read {
            guard.shots.iter().take(40).cloned().collect()
        } else {
            Vec::new()
        };
        (p, acts, provs, clips, shots)
    };

    let policy_doc = effective_gateway_policy(&perms);
    let resolved_profile = perms.resolve_profile(profile_opt);
    let profile_label = resolved_profile
        .as_ref()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| {
            profile_opt
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("default")
                .to_string()
        });

    let wants_service = requested_kinds.contains(&HubSearchKind::Service);
    let wants_mcp = requested_kinds.contains(&HubSearchKind::McpTool);
    let mcp_permitted_profile = if policy_doc.gateway_enabled {
        resolved_profile
            .as_ref()
            .filter(|p| p.enabled && p.allow_gateway_tools)
    } else {
        None
    };

    let need_jobs =
        (wants_service && perms.allow_jobs_read) || (wants_mcp && mcp_permitted_profile.is_some());
    let owned_jobs: Vec<JobDef> = if need_jobs && gateway_override.is_none() {
        jobs::load_all_jobs(&FeatherHubConfig::load())
    } else {
        Vec::new()
    };
    let jobs_slice: &[JobDef] = match gateway_override {
        Some((slice, _)) => slice,
        None => &owned_jobs,
    };
    let gateway: &McpGatewayPool = match gateway_override {
        Some((_, gw)) => gw,
        None => mcp_gateway::shared_gateway(),
    };

    let mut searched_kind_enums: Vec<HubSearchKind> = Vec::new();
    let mut searched_kinds: Vec<&'static str> = Vec::new();
    let mut skipped_kinds: Vec<Value> = Vec::new();
    let mut groups: Vec<SearchGroup> = Vec::new();
    let mut group_map: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut docs: Vec<SearchDoc> = Vec::new();
    let mut candidates: Vec<HubSearchCandidate> = Vec::new();

    for kind in requested_kinds {
        match kind {
            HubSearchKind::Service => {
                if !perms.allow_jobs_read {
                    skipped_kinds.push(json!({ "kind": kind.as_str(), "reason": "disabled" }));
                    continue;
                }
                searched_kind_enums.push(kind);
                searched_kinds.push(kind.as_str());
                let statuses = jobs::shared_supervisor().snapshot_statuses(jobs_slice, false);
                let g_idx = ensure_search_group(
                    &mut groups,
                    &mut group_map,
                    "domain:service",
                    "Services",
                    "Local managed servers, MCP servers, cron jobs, and one-shot scripts",
                    "services service job server mcp cron script daemon port サービス ジョブ サーバー",
                );

                for job in jobs_slice {
                    let st_opt = statuses.get(&job.id);
                    let gw_pid = (job.kind == JobKind::Mcp)
                        .then(|| gateway.active_stdio_pid(&job.id))
                        .flatten();
                    let is_running =
                        st_opt.is_some_and(|st| st.state.is_running()) || gw_pid.is_some();
                    let status_str = if is_running {
                        "running"
                    } else if matches!(st_opt.map(|st| &st.state), Some(JobRunState::Failed { .. }))
                    {
                        "failed"
                    } else {
                        "stopped"
                    };
                    let pid = st_opt.and_then(|st| st.state.pid()).or(gw_pid);

                    let safe_title = if perms.redact_secrets {
                        crate::policy::redact_secret_patterns(&job.title)
                    } else {
                        job.title.clone()
                    };
                    let safe_desc = if perms.redact_secrets {
                        crate::policy::redact_secret_patterns(&job.description)
                    } else {
                        job.description.clone()
                    };

                    let uri = format!(
                        "tyhub://services/{}/{}",
                        service_uri_segment(job.kind),
                        job.id
                    );
                    let prior_boost = if is_running {
                        180
                    } else if matches!(job.kind, JobKind::Mcp | JobKind::Server) {
                        100
                    } else {
                        60
                    };

                    let mut meta_parts: Vec<String> = vec![
                        job.id.clone(),
                        job.kind.as_str().to_string(),
                        job.kind.label().to_string(),
                        service_uri_segment(job.kind).to_string(),
                        status_str.to_string(),
                    ];
                    if let Some(port) = job.port {
                        meta_parts.push(format!("port {port}"));
                    }
                    if let Some(ref expr) = job.cron_expr
                        && !expr.trim().is_empty()
                    {
                        meta_parts.push(format!("cron {expr}"));
                    }
                    if let Some(ref cwd) = job.cwd
                        && !cwd.trim().is_empty()
                    {
                        meta_parts.push(cwd.clone());
                    }
                    if job.gateway_expose != GatewayExposeMode::Off {
                        meta_parts.push(format!("gateway {}", job.gateway_expose.as_str()));
                    }
                    if job.standby {
                        meta_parts.push("standby".to_string());
                    }

                    let mut sub_parts: Vec<String> =
                        vec![job.kind.label().to_string(), status_str.to_string()];
                    if let Some(port) = job.port {
                        sub_parts.push(format!(":{port}"));
                    }
                    if !safe_desc.trim().is_empty() {
                        sub_parts.push(safe_desc.clone());
                    }
                    let subtitle = sub_parts.join(" · ");

                    let actions = match job.kind {
                        JobKind::Server | JobKind::Mcp => {
                            json!(["get_job_status", "get_job_logs", "start_job", "stop_job"])
                        }
                        JobKind::OneShot | JobKind::Cron => {
                            json!(["get_job_status", "get_job_logs", "run_job"])
                        }
                    };

                    docs.push(SearchDoc {
                        id: uri.clone(),
                        group_idx: g_idx,
                        title: safe_title.clone(),
                        group_meta: format!(
                            "services service {} {}",
                            job.kind.as_str(),
                            job.kind.label()
                        ),
                        metadata: meta_parts.join(" "),
                        body: safe_desc.clone(),
                        exact_aliases: vec![job.id.clone(), uri.clone()],
                        semantic_key: Some(uri.clone()),
                        prior_boost,
                        tie_break: format!("1:service:{}", job.id),
                    });

                    candidates.push(HubSearchCandidate {
                        uri,
                        domain: kind.domain().as_str(),
                        kind: kind.as_str(),
                        id: job.id.clone(),
                        group: "Services".to_string(),
                        title: safe_title,
                        subtitle,
                        status: status_str.to_string(),
                        action_hint: json!({
                            "mcp_tool": "get_job_status",
                            "cli": format!("tyhub jobs status {}", job.id),
                        }),
                        meta: json!({
                            "job_kind": job.kind.as_str(),
                            "description": safe_desc,
                            "port": job.port,
                            "cron_expr": job.cron_expr,
                            "cwd": job.cwd,
                            "gateway_expose": job.gateway_expose.as_str(),
                            "standby": job.standby,
                            "runtime_state": status_str,
                            "pid": pid,
                            "actions": actions,
                        }),
                    });
                }
            }
            HubSearchKind::McpTool => {
                let Some(profile) = mcp_permitted_profile else {
                    let reason = if !policy_doc.gateway_enabled {
                        "disabled"
                    } else if resolved_profile.as_ref().is_none_or(|p| !p.enabled) {
                        "profile_disabled"
                    } else {
                        "disabled"
                    };
                    skipped_kinds.push(json!({ "kind": kind.as_str(), "reason": reason }));
                    continue;
                };
                searched_kind_enums.push(kind);
                searched_kinds.push(kind.as_str());

                let raw_hits = gateway.search_tools_with_polyfill(
                    jobs_slice,
                    &profile.allowed_mcp_jobs,
                    "",
                    None,
                    500,
                    McpProtocolVersion::V2025_11_25,
                    &policy_doc.polyfills,
                );
                for hit in raw_hits {
                    // Strictly enforce IAM/Cedar deny-overrides-allow BEFORE indexing!
                    if !gateway_policy::evaluate_tool_access(
                        &policy_doc,
                        profile_opt,
                        &hit.server_id,
                        &hit.expose_mode,
                        &hit.tool_name,
                    )
                    .is_allowed()
                    {
                        continue;
                    }

                    let server_desc = jobs_slice
                        .iter()
                        .find(|j| j.id == hit.server_id)
                        .map(|j| {
                            if perms.redact_secrets {
                                crate::policy::redact_secret_patterns(&j.description)
                            } else {
                                j.description.clone()
                            }
                        })
                        .unwrap_or_default();
                    let g_id = format!("mcp:{}", hit.server_id);
                    let g_extra = format!("services mcp tool gateway {} ツール", hit.server_id);
                    let g_idx = ensure_search_group(
                        &mut groups,
                        &mut group_map,
                        &g_id,
                        &hit.server_title,
                        &server_desc,
                        &g_extra,
                    );

                    let safe_desc = if perms.redact_secrets {
                        crate::policy::redact_secret_patterns(&hit.description)
                    } else {
                        hit.description.clone()
                    };
                    let schema_terms = extract_json_schema_terms(&hit.input_schema);
                    let uri = format!("tyhub://services/mcp/{}/{}", hit.server_id, hit.tool_name);
                    let prior_boost = if hit.expose_mode == "direct" { 120 } else { 90 };
                    let subtitle = if safe_desc.trim().is_empty() {
                        format!("{} ({})", hit.server_title, hit.expose_mode)
                    } else {
                        format!("{} — {}", hit.server_title, safe_desc)
                    };

                    docs.push(SearchDoc {
                        id: uri.clone(),
                        group_idx: g_idx,
                        title: hit.tool_name.clone(),
                        group_meta: format!(
                            "services mcp_tool {} {}",
                            hit.server_id, hit.server_title
                        ),
                        metadata: format!(
                            "{} {} {}",
                            hit.direct_name, hit.expose_mode, schema_terms
                        ),
                        body: safe_desc,
                        exact_aliases: vec![
                            hit.tool_name.clone(),
                            hit.direct_name.clone(),
                            format!("{}/{}", hit.server_id, hit.tool_name),
                            uri.clone(),
                        ],
                        semantic_key: Some(uri.clone()),
                        prior_boost,
                        tie_break: format!("2:mcp_tool:{}:{}", hit.server_id, hit.tool_name),
                    });

                    candidates.push(HubSearchCandidate {
                        uri,
                        domain: kind.domain().as_str(),
                        kind: kind.as_str(),
                        id: format!("{}/{}", hit.server_id, hit.tool_name),
                        group: hit.server_title.clone(),
                        title: hit.tool_name.clone(),
                        subtitle,
                        status: hit.expose_mode.clone(),
                        action_hint: json!({
                            "mcp_tool": "gateway_call_tool",
                            "cli": format!(
                                "tyhub gateway call {} {} --args '{{}}'",
                                hit.server_id, hit.tool_name
                            ),
                        }),
                        meta: json!({
                            "server_id": hit.server_id,
                            "server_title": hit.server_title,
                            "tool_name": hit.tool_name,
                            "direct_name": hit.direct_name,
                            "expose_mode": hit.expose_mode,
                            "input_schema": hit.input_schema,
                            "is_virtual": hit.is_virtual,
                        }),
                    });
                }
            }
            HubSearchKind::Activity => {
                if !perms.allow_activity_read {
                    skipped_kinds.push(json!({ "kind": kind.as_str(), "reason": "disabled" }));
                    continue;
                }
                searched_kind_enums.push(kind);
                searched_kinds.push(kind.as_str());

                let provider_names: std::collections::HashMap<&str, &str> = providers_snap
                    .iter()
                    .map(|p| (p.id.as_str(), p.name.as_str()))
                    .collect();

                for raw_act in &activities_snap {
                    let Some(act) = sanitize_activity_for_agent(raw_act, &perms) else {
                        continue;
                    };
                    let prov_title = provider_names
                        .get(act.provider_id.as_str())
                        .copied()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(act.provider_id.as_str());
                    let g_id = format!("activity:{}", act.provider_id);
                    let g_desc = format!("Live macOS {} activities", prov_title);
                    let g_extra = format!(
                        "context activity {} {} tab window アクティビティ",
                        act.provider_id, act.provider_prefix
                    );
                    let g_idx = ensure_search_group(
                        &mut groups,
                        &mut group_map,
                        &g_id,
                        prov_title,
                        &g_desc,
                        &g_extra,
                    );

                    let uri = format!("tyhub://context/activity/{}", act.id);
                    let prior_boost = status_str_to_activity_status(&act.status).score_boost();
                    let subtitle = if !act.subtitle.is_empty() {
                        act.subtitle.clone()
                    } else if !act.badge.is_empty() {
                        act.badge.clone()
                    } else {
                        prov_title.to_string()
                    };

                    let mut meta_text = format!("{} {}", act.status, act.state_label);
                    if let Some(ref url) = act.url {
                        meta_text.push(' ');
                        meta_text.push_str(url);
                    }

                    docs.push(SearchDoc {
                        id: uri.clone(),
                        group_idx: g_idx,
                        title: act.title.clone(),
                        group_meta: format!(
                            "context activity {} {} {}",
                            act.provider_id, act.provider_prefix, act.badge
                        ),
                        metadata: meta_text,
                        body: act.subtitle.clone(),
                        exact_aliases: vec![act.id.clone(), uri.clone()],
                        semantic_key: Some(uri.clone()),
                        prior_boost,
                        tie_break: format!("3:activity:{}", act.id),
                    });

                    candidates.push(HubSearchCandidate {
                        uri,
                        domain: kind.domain().as_str(),
                        kind: kind.as_str(),
                        id: act.id.clone(),
                        group: prov_title.to_string(),
                        title: act.title,
                        subtitle,
                        status: act.status,
                        action_hint: json!({
                            "mcp_tool": "focus_activity",
                            "cli": format!("tyhub activity focus {}", act.id),
                        }),
                        meta: json!({
                            "provider_id": act.provider_id,
                            "provider_prefix": act.provider_prefix,
                            "badge": act.badge,
                            "state_label": act.state_label,
                            "active": act.active,
                            "updated_at": act.updated_at,
                            "url": act.url,
                            "browser_kind": act.browser_kind,
                        }),
                    });
                }
            }
            HubSearchKind::Clipboard => {
                if !perms.allow_clipboard_read {
                    skipped_kinds.push(json!({ "kind": kind.as_str(), "reason": "disabled" }));
                    continue;
                }
                searched_kind_enums.push(kind);
                searched_kinds.push(kind.as_str());

                let g_idx = ensure_search_group(
                    &mut groups,
                    &mut group_map,
                    "domain:clipboard",
                    "Clipboard",
                    "Recent copied text clipboard snippets",
                    "context clipboard copy paste snippet クリップボード クリップ",
                );

                for item in &clipboard_snap {
                    let preview = if perms.redact_secrets {
                        crate::policy::redact_secret_patterns(&item.preview)
                    } else {
                        item.preview.clone()
                    };
                    let text = if perms.redact_secrets {
                        crate::policy::redact_secret_patterns(&item.text)
                    } else {
                        item.text.clone()
                    };
                    let source_app = if perms.redact_secrets {
                        crate::policy::redact_secret_patterns(&item.source_app)
                    } else {
                        item.source_app.clone()
                    };

                    let uri = format!("tyhub://context/clipboard/{}", item.id);
                    let prior_boost = if item.pinned { 80 } else { 30 };
                    let status_str = if item.pinned { "pinned" } else { "recent" };
                    let subtitle = if source_app.trim().is_empty() {
                        "Clipboard".to_string()
                    } else {
                        format!("Copied from {source_app}")
                    };

                    docs.push(SearchDoc {
                        id: uri.clone(),
                        group_idx: g_idx,
                        title: preview.clone(),
                        group_meta: format!("context clipboard クリップボード クリップ {source_app}"),
                        metadata: format!("{source_app} {status_str}"),
                        body: text,
                        exact_aliases: vec![item.id.clone(), uri.clone()],
                        semantic_key: Some(uri.clone()),
                        prior_boost,
                        tie_break: format!("4:clipboard:{}", item.id),
                    });

                    candidates.push(HubSearchCandidate {
                        uri,
                        domain: kind.domain().as_str(),
                        kind: kind.as_str(),
                        id: item.id.clone(),
                        group: "Clipboard".to_string(),
                        title: preview.clone(),
                        subtitle,
                        status: status_str.to_string(),
                        action_hint: json!({
                            "mcp_tool": "list_clipboard",
                            "cli": "tyhub clipboard --json",
                        }),
                        meta: json!({
                            "source_app": source_app,
                            "copied_at_unix": item.copied_at_unix,
                            "pinned": item.pinned,
                            "preview": preview,
                        }),
                    });
                }
            }
            HubSearchKind::Shot => {
                if !perms.allow_shots_read {
                    skipped_kinds.push(json!({ "kind": kind.as_str(), "reason": "disabled" }));
                    continue;
                }
                searched_kind_enums.push(kind);
                searched_kinds.push(kind.as_str());

                let g_idx = ensure_search_group(
                    &mut groups,
                    &mut group_map,
                    "domain:shot",
                    "Shots",
                    "Recent screenshots and screen recordings",
                    "context shot screenshot capture image recording スクリーンショット ショット",
                );

                for shot in &shots_snap {
                    let safe_path = if perms.redact_secrets {
                        crate::policy::redact_secret_patterns(&shot.file_path)
                    } else {
                        shot.file_path.clone()
                    };
                    let safe_app = if perms.redact_secrets {
                        crate::policy::redact_secret_patterns(&shot.source_app)
                    } else {
                        shot.source_app.clone()
                    };
                    let file_name = Path::new(&safe_path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&safe_path)
                        .to_string();
                    let title = if safe_app.trim().is_empty() {
                        file_name.clone()
                    } else {
                        format!("{safe_app} — {file_name}")
                    };
                    let uri = format!("tyhub://context/shot/{}", shot.id);
                    let prior_boost = if shot.pinned { 70 } else { 25 };
                    let status_str = if shot.pinned {
                        "pinned"
                    } else if shot.edited {
                        "edited"
                    } else {
                        "recent"
                    };
                    let subtitle = if safe_app.trim().is_empty() {
                        format!("{} · {}x{}", shot.capture_kind, shot.width, shot.height)
                    } else {
                        format!(
                            "{} · {}x{} · {}",
                            shot.capture_kind, shot.width, shot.height, safe_app
                        )
                    };

                    docs.push(SearchDoc {
                        id: uri.clone(),
                        group_idx: g_idx,
                        title: title.clone(),
                        group_meta: format!(
                            "context shot screenshot {} {} ショット スクリーンショット",
                            shot.media_kind, shot.capture_kind
                        ),
                        metadata: format!(
                            "{} {}x{} {}",
                            safe_app, shot.width, shot.height, status_str
                        ),
                        body: safe_path.clone(),
                        exact_aliases: vec![shot.id.clone(), file_name, uri.clone()],
                        semantic_key: Some(uri.clone()),
                        prior_boost,
                        tie_break: format!("5:shot:{}", shot.id),
                    });

                    candidates.push(HubSearchCandidate {
                        uri,
                        domain: kind.domain().as_str(),
                        kind: kind.as_str(),
                        id: shot.id.clone(),
                        group: "Shots".to_string(),
                        title,
                        subtitle,
                        status: status_str.to_string(),
                        action_hint: json!({
                            "mcp_tool": "list_recent_shots",
                            "cli": "tyhub shots --json",
                        }),
                        meta: json!({
                            "media_kind": shot.media_kind,
                            "file_path": safe_path,
                            "width": shot.width,
                            "height": shot.height,
                            "capture_kind": shot.capture_kind,
                            "source_app": safe_app,
                            "created_at_unix": shot.created_at_unix,
                            "pinned": shot.pinned,
                            "edited": shot.edited,
                            "file_size_bytes": shot.file_size_bytes,
                        }),
                    });
                }
            }
            HubSearchKind::Proc => {
                if !perms.allow_tasks_read {
                    skipped_kinds.push(json!({ "kind": kind.as_str(), "reason": "disabled" }));
                    continue;
                }
                searched_kind_enums.push(kind);
                searched_kinds.push(kind.as_str());

                let g_idx = ensure_search_group(
                    &mut groups,
                    &mut group_map,
                    "domain:proc",
                    "System Procs",
                    "Running macOS applications and processes",
                    "system proc process task cpu memory ram pid running プロセス タスク",
                );

                let seeds = collect_workspace_app_seeds();
                let snap = collect_task_snapshot(&seeds, None);
                let mut entries = snap.proc_entries;
                entries.sort_by(|a, b| {
                    let a_active = a.cpu_percent >= 1.0;
                    let b_active = b.cpu_percent >= 1.0;
                    b_active
                        .cmp(&a_active)
                        .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                        .then_with(|| {
                            b.cpu_percent
                                .partial_cmp(&a.cpu_percent)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                        .then_with(|| a.pid.cmp(&b.pid))
                });
                entries.truncate(80);

                for proc_entry in entries {
                    let uri = format!("tyhub://system/proc/{}", proc_entry.pid);
                    let mem_human = format_memory_bytes(proc_entry.memory_bytes);
                    let cpu_rounded = round_one_decimal(proc_entry.cpu_percent);
                    let prior_boost = if proc_entry.cpu_percent >= 5.0 {
                        90
                    } else if proc_entry.is_gui_app {
                        50
                    } else {
                        20
                    };
                    let subtitle = format!(
                        "PID {} · {} · {:.1}% CPU",
                        proc_entry.pid, mem_human, cpu_rounded
                    );

                    let mut exact_aliases = vec![proc_entry.pid.to_string(), uri.clone()];
                    if !proc_entry.bundle_id.is_empty() {
                        exact_aliases.push(proc_entry.bundle_id.clone());
                    }

                    docs.push(SearchDoc {
                        id: uri.clone(),
                        group_idx: g_idx,
                        title: proc_entry.name.clone(),
                        group_meta: "system proc process task running".to_string(),
                        metadata: format!(
                            "pid {} {} {}",
                            proc_entry.pid, proc_entry.bundle_id, mem_human
                        ),
                        body: proc_entry.subtitle.clone(),
                        exact_aliases,
                        semantic_key: Some(uri.clone()),
                        prior_boost,
                        tie_break: format!("6:proc:{:08}", proc_entry.pid),
                    });

                    candidates.push(HubSearchCandidate {
                        uri,
                        domain: kind.domain().as_str(),
                        kind: kind.as_str(),
                        id: proc_entry.pid.to_string(),
                        group: "System Procs".to_string(),
                        title: proc_entry.name,
                        subtitle,
                        status: "running".to_string(),
                        action_hint: json!({
                            "mcp_tool": "get_system_tasks",
                            "cli": "tyhub procs --json",
                        }),
                        meta: json!({
                            "pid": proc_entry.pid,
                            "bundle_id": proc_entry.bundle_id,
                            "app_path": proc_entry.app_path,
                            "cpu_percent": cpu_rounded,
                            "memory_bytes": proc_entry.memory_bytes,
                            "memory_human": mem_human,
                            "is_gui_app": proc_entry.is_gui_app,
                            "is_menu_bar_app": proc_entry.is_menu_bar_app,
                        }),
                    });
                }
            }
            HubSearchKind::Disk => {
                if !perms.allow_disk_diagnostics {
                    skipped_kinds.push(json!({ "kind": kind.as_str(), "reason": "disabled" }));
                    continue;
                }
                searched_kind_enums.push(kind);
                searched_kinds.push(kind.as_str());

                let g_idx = ensure_search_group(
                    &mut groups,
                    &mut group_map,
                    "domain:disk",
                    "System Disk",
                    "macOS system volume capacity, usage, and free storage",
                    "system disk storage volume space free usage capacity 容量 ディスク ストレージ",
                );

                // Pure Finder/statvfs volume summary (< 0.1ms, zero recursive disk walk).
                let vol = query_volume_summary(Path::new("/"));
                let used_human = format_disk_bytes(vol.used_bytes);
                let total_human = format_disk_bytes(vol.total_bytes);
                let free_human = format_disk_bytes(vol.free_bytes);
                let used_pct = round_one_decimal(vol.used_percent);
                let uri = "tyhub://system/disk/volume".to_string();
                let title = "Macintosh HD / System Disk".to_string();
                let subtitle = format!(
                    "{free_human} free · {used_human} / {total_human} ({used_pct:.1}% used)"
                );
                let body = format!(
                    "Mount {} — {used_human} / {total_human} ({used_pct:.1}% used), {free_human} free ({} used, {} free, {} total bytes)",
                    vol.mount_path, vol.used_bytes, vol.free_bytes, vol.total_bytes
                );
                let status_str = format!("{used_pct:.1}% used");

                docs.push(SearchDoc {
                    id: uri.clone(),
                    group_idx: g_idx,
                    title: title.clone(),
                    group_meta: "system disk storage volume ディスク ストレージ 容量".to_string(),
                    metadata: "disk storage volume space free usage capacity 容量 ディスク ストレージ"
                        .to_string(),
                    body,
                    exact_aliases: vec![
                        "disk".to_string(),
                        "volume".to_string(),
                        "storage".to_string(),
                        uri.clone(),
                    ],
                    semantic_key: Some(uri.clone()),
                    prior_boost: 90,
                    tie_break: "7:disk:volume".to_string(),
                });

                candidates.push(HubSearchCandidate {
                    uri,
                    domain: kind.domain().as_str(),
                    kind: kind.as_str(),
                    id: "volume".to_string(),
                    group: "System Disk".to_string(),
                    title,
                    subtitle,
                    status: status_str,
                    action_hint: json!({
                        "mcp_tool": "disk_volume_summary",
                        "cli": "tyhub disk summary --json",
                    }),
                    meta: json!({
                        "mount_path": vol.mount_path,
                        "total_bytes": vol.total_bytes,
                        "used_bytes": vol.used_bytes,
                        "free_bytes": vol.free_bytes,
                        "used_percent": used_pct,
                        "total_human": total_human,
                        "used_human": used_human,
                        "free_human": free_human,
                    }),
                });
            }
        }
    }

    let searched_scopes: Vec<&'static str> = ALL_HUB_SEARCH_DOMAINS
        .iter()
        .copied()
        .filter(|d| searched_kind_enums.iter().any(|k| k.domain() == *d))
        .map(HubSearchDomain::as_str)
        .collect();

    let index = HybridSearchIndex::build(ScoringPreset::General, groups, docs);
    let hits = index.search(
        query,
        &SearchQueryOptions {
            limit,
            sort_empty_by_prior: true,
            ..Default::default()
        },
    );

    let results: Vec<Value> = hits
        .into_iter()
        .filter_map(|hit| {
            let cand = candidates.get(hit.doc_index)?;
            Some(json!({
                "uri": cand.uri,
                "domain": cand.domain,
                "kind": cand.kind,
                "id": cand.id,
                "group": cand.group,
                "title": cand.title,
                "subtitle": cand.subtitle,
                "score": hit.score,
                "exact_match": hit.exact_match,
                "status": cand.status,
                "action_hint": cand.action_hint,
                "meta": cand.meta,
            }))
        })
        .collect();
    let total = results.len();

    IpcResponse::ok(
        id,
        json!({
            "query": query,
            "profile": profile_label,
            "searched_scopes": searched_scopes,
            "searched_kinds": searched_kinds,
            "skipped_kinds": skipped_kinds,
            "total": total,
            "results": results,
        }),
    )
}

// ============================================================================
// IPC Client Helpers
// ============================================================================

enum IpcClientError {
    Unavailable(String),
    Other(String),
}

fn client_read_timeout_for_method(method: &str) -> Duration {
    match method {
        "gateway_task_result" => CLIENT_GATEWAY_TASK_RESULT_TIMEOUT,
        "disk_usage_breakdown" | "disk_cleanup_diagnose" => CLIENT_DISK_READ_TIMEOUT,
        "run_job"
        | "probe_job_http"
        | "probe_job_mcp"
        | "call_job_mcp_tool"
        | "restart_job"
        | "unregister_job"
        | "gateway_search_tools"
        | "gateway_call_tool"
        | "gateway_list_direct_tools"
        | "gateway_refresh"
        | "gateway_task_get"
        | "gateway_task_cancel"
        | "gateway_task_list"
        | "gateway_task_update"
        | "hub_search" => CLIENT_JOBS_TIMEOUT,
        _ => CLIENT_READ_TIMEOUT,
    }
}

/// Send a single NDJSON RPC request to the default TachyonHub IPC socket.
pub fn send_ipc_request(method: &str, params: Value) -> Result<Value, String> {
    send_ipc_request_at(&default_ipc_socket_path(), method, params)
}

/// Send a single NDJSON RPC request to the default TachyonHub IPC socket,
/// retrying brief `NotFound` / `ConnectionRefused` transitions (e.g. GUI restarts)
/// with exponential backoff up to `max_wait`.
pub fn send_ipc_request_with_retry(
    method: &str,
    params: Value,
    max_wait: Duration,
) -> Result<Value, String> {
    send_ipc_request_at_with_retry(&default_ipc_socket_path(), method, params, max_wait)
}

/// Send an NDJSON RPC request to a specific Unix domain socket path with exponential retry
/// on `NotFound` / `ConnectionRefused` up to `max_wait`.
pub fn send_ipc_request_at_with_retry(
    socket_path: &Path,
    method: &str,
    params: Value,
    max_wait: Duration,
) -> Result<Value, String> {
    let started = Instant::now();
    let mut backoff = Duration::from_millis(100);
    loop {
        match send_ipc_request_at_inner(socket_path, method, &params) {
            Ok(val) => return Ok(val),
            Err(IpcClientError::Other(msg)) => return Err(msg),
            Err(IpcClientError::Unavailable(_)) => {
                let elapsed = started.elapsed();
                if elapsed >= max_wait {
                    return Err(MCP_UNAVAILABLE_MESSAGE.to_string());
                }
                let remaining = max_wait.saturating_sub(elapsed);
                let sleep_for = backoff.min(remaining);
                if sleep_for.is_zero() {
                    return Err(MCP_UNAVAILABLE_MESSAGE.to_string());
                }
                thread::sleep(sleep_for);
                backoff = backoff.saturating_mul(2).min(Duration::from_millis(800));
            }
        }
    }
}

/// Send a single NDJSON RPC request to a specific Unix domain socket path.
pub fn send_ipc_request_at(socket_path: &Path, method: &str, params: Value) -> Result<Value, String> {
    send_ipc_request_at_inner(socket_path, method, &params).map_err(|e| match e {
        IpcClientError::Unavailable(msg) | IpcClientError::Other(msg) => msg,
    })
}

fn send_ipc_request_at_inner(
    socket_path: &Path,
    method: &str,
    params: &Value,
) -> Result<Value, IpcClientError> {
    match fs::symlink_metadata(socket_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(IpcClientError::Other(format!(
                    "Refusing to connect to symlink at IPC socket path: {}",
                    socket_path.display()
                )));
            }
            if !meta.file_type().is_socket() {
                return Err(IpcClientError::Other(format!(
                    "IPC path is not a Unix domain socket: {}",
                    socket_path.display()
                )));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(IpcClientError::Unavailable(format!(
                "TachyonHub IPC socket not found at {}. {}",
                socket_path.display(),
                MCP_UNAVAILABLE_MESSAGE
            )));
        }
        Err(e) => {
            return Err(IpcClientError::Other(format!(
                "Failed to inspect IPC socket {}: {e}",
                socket_path.display()
            )));
        }
    }

    let mut stream = UnixStream::connect(socket_path).map_err(|err| {
        if matches!(
            err.kind(),
            ErrorKind::ConnectionRefused | ErrorKind::NotFound
        ) {
            IpcClientError::Unavailable(format!(
                "Failed to connect to TachyonHub IPC socket {}: {err}. {}",
                socket_path.display(),
                MCP_UNAVAILABLE_MESSAGE
            ))
        } else {
            IpcClientError::Other(format!(
                "Failed to connect to TachyonHub IPC socket {}: {err}. Ensure TachyonHub.app is running.",
                socket_path.display()
            ))
        }
    })?;

    set_nosigpipe(&stream);
    verify_peer_credentials(&stream).map_err(IpcClientError::Other)?;

    let read_timeout = client_read_timeout_for_method(method);
    stream
        .set_read_timeout(Some(read_timeout))
        .map_err(|e| IpcClientError::Other(format!("Failed to configure IPC read timeout: {e}")))?;
    stream
        .set_write_timeout(Some(CLIENT_WRITE_TIMEOUT))
        .map_err(|e| {
            IpcClientError::Other(format!("Failed to configure IPC write timeout: {e}"))
        })?;

    let payload = json!({
        "id": 1,
        "method": method,
        "params": params,
    });
    let mut line = serde_json::to_string(&payload)
        .map_err(|e| IpcClientError::Other(format!("Failed to serialize IPC request: {e}")))?;
    line.push('\n');

    let write_err = stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.flush())
        .err();

    let raw_reply = match read_bounded_line(&stream, MAX_RESPONSE_BYTES) {
        ReadLineOutcome::Line(s) => s,
        ReadLineOutcome::Empty => {
            if let Some(e) = write_err {
                return Err(IpcClientError::Other(format!(
                    "Failed to send IPC request: {e}"
                )));
            }
            return Err(IpcClientError::Other(
                "TachyonHub IPC server closed the connection without replying".to_string(),
            ));
        }
        ReadLineOutcome::TooLarge => {
            return Err(IpcClientError::Other(
                "TachyonHub IPC response exceeded size limit".to_string(),
            ));
        }
        ReadLineOutcome::IoError(e) => {
            if let Some(we) = write_err {
                return Err(IpcClientError::Other(format!(
                    "Failed to send IPC request: {we}"
                )));
            }
            return Err(IpcClientError::Other(format!(
                "Failed to read IPC response: {e}"
            )));
        }
    };

    let resp: IpcResponse = serde_json::from_str(&raw_reply)
        .map_err(|e| IpcClientError::Other(format!("Invalid JSON response from TachyonHub IPC: {e}")))?;

    if resp.ok {
        Ok(resp.result.unwrap_or(Value::Null))
    } else if let Some(err) = resp.error {
        Err(IpcClientError::Other(format!("[{}] {}", err.code, err.message)))
    } else {
        Err(IpcClientError::Other(
            "IPC request failed with an unknown error".to_string(),
        ))
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::AtomicU64;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TestServerGuard {
        dir: PathBuf,
        socket_path: PathBuf,
        shutdown: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl Drop for TestServerGuard {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::Release);
            let _ = UnixStream::connect(&self.socket_path);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
            let _ = fs::remove_file(&self.socket_path);
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn make_temp_test_dir(tag: &str) -> PathBuf {
        let pid = std::process::id();
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        // Keep path short so Unix socket `sun_path` stays well under macOS 104-byte limit.
        let dir = PathBuf::from("/tmp").join(format!("fh_ipc_{tag}_{pid}_{seq}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn sample_state(perms: IpcPermissions) -> Arc<RwLock<LiveIpcState>> {
        Arc::new(RwLock::new(LiveIpcState {
            permissions: perms,
            activities: vec![
                IpcActivity {
                    id: "amx:thread-1".to_string(),
                    provider_id: "agentmixer".to_string(),
                    provider_prefix: "amx".to_string(),
                    title: "Approve migration plan".to_string(),
                    subtitle: "Waiting on user answer".to_string(),
                    badge: "AMX".to_string(),
                    status: "attention".to_string(),
                    state_label: "Waiting".to_string(),
                    active: false,
                    updated_at: 1_700_000_100,
                    url: None,
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: None,
                },
                IpcActivity {
                    id: "safari:1:2".to_string(),
                    provider_id: "safari".to_string(),
                    provider_prefix: "tab".to_string(),
                    title: "Rust UnixListener Docs".to_string(),
                    subtitle: "doc.rust-lang.org".to_string(),
                    badge: "Safari".to_string(),
                    status: "active".to_string(),
                    state_label: "Active".to_string(),
                    active: true,
                    updated_at: 1_700_000_200,
                    url: Some("https://doc.rust-lang.org/std/os/unix/net/".to_string()),
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: Some("safari".to_string()),
                },
                IpcActivity {
                    id: "win:42:0".to_string(),
                    provider_id: "window".to_string(),
                    provider_prefix: "win".to_string(),
                    title: "Terminal — cargo test".to_string(),
                    subtitle: "Terminal".to_string(),
                    badge: "Window".to_string(),
                    status: "idle".to_string(),
                    state_label: "Open".to_string(),
                    active: false,
                    updated_at: 1_700_000_050,
                    url: None,
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: None,
                },
            ],
            providers: vec![
                IpcProviderSummary {
                    id: "agentmixer".to_string(),
                    name: "AgentMixer".to_string(),
                    prefix: "amx".to_string(),
                    item_count: 1,
                    attention_count: 1,
                    active_count: 0,
                    stale: false,
                },
                IpcProviderSummary {
                    id: "safari".to_string(),
                    name: "Safari Tabs".to_string(),
                    prefix: "tab".to_string(),
                    item_count: 1,
                    attention_count: 0,
                    active_count: 1,
                    stale: false,
                },
            ],
            shots: vec![IpcShotSummary {
                id: "shot-1".to_string(),
                media_kind: "image".to_string(),
                file_path: "/tmp/example_shot.png".to_string(),
                width: 1280,
                height: 720,
                capture_kind: "area".to_string(),
                source_app: "Safari".to_string(),
                created_at_unix: 1_700_000_150,
                pinned: false,
                edited: true,
                file_size_bytes: 84_120,
            }],
            clipboard: vec![
                IpcClipboardSummary {
                    id: "clip-1".to_string(),
                    preview: "cargo test --release".to_string(),
                    text: "cargo test --release".to_string(),
                    source_app: "Terminal".to_string(),
                    copied_at_unix: 1_700_000_180,
                    pinned: true,
                },
                IpcClipboardSummary {
                    id: "clip-2".to_string(),
                    preview: "SELECT count(*) FROM sessions;".to_string(),
                    text: "SELECT count(*) FROM sessions;".to_string(),
                    source_app: "DataGrip".to_string(),
                    copied_at_unix: 1_700_000_170,
                    pinned: false,
                },
            ],
            updated_at: 1_700_000_200,
            audit_log: Vec::new(),
        }))
    }

    fn spawn_test_server(
        tag: &str,
        state: Arc<RwLock<LiveIpcState>>,
        on_focus: FocusCallback,
    ) -> TestServerGuard {
        let dir = make_temp_test_dir(tag);
        let socket_path = dir.join("ipc.sock");
        let listener = bind_secure_listener(&socket_path).expect("bind secure listener");
        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = spawn_listener_thread(
            listener,
            state,
            on_focus,
            None,
            Some(Arc::clone(&shutdown)),
        )
        .expect("spawn listener");
        TestServerGuard {
            dir,
            socket_path,
            shutdown,
            handle: Some(handle),
        }
    }

    #[test]
    fn socket_mode_is_0600_and_parent_dir_is_0700() {
        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(|id| Ok(format!("Focused {id}")));
        let srv = spawn_test_server("mode", state, focus);

        let sock_meta = fs::symlink_metadata(&srv.socket_path).expect("socket metadata");
        assert!(sock_meta.file_type().is_socket());
        assert_eq!(sock_meta.permissions().mode() & 0o777, 0o600);

        let dir_meta = fs::symlink_metadata(&srv.dir).expect("parent dir metadata");
        assert_eq!(dir_meta.permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn refuses_to_bind_over_symlink() {
        let dir = make_temp_test_dir("symlink");
        let target = dir.join("target_file");
        fs::write(&target, b"do-not-delete").expect("write target");
        let sock_link = dir.join("ipc.sock");
        symlink(&target, &sock_link).expect("create symlink");

        let err = bind_secure_listener(&sock_link).expect_err("must refuse symlink");
        assert!(
            err.to_lowercase().contains("symlink"),
            "unexpected error: {err}"
        );
        // Ensure target file was untouched
        assert_eq!(fs::read(&target).expect("target intact"), b"do-not-delete");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_rpc_roundtrip_ping_activities_providers_and_tasks() {
        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(|id| Ok(format!("Focused {id}")));
        let srv = spawn_test_server("rt", state, focus);

        // ping
        let ping = send_ipc_request_at(&srv.socket_path, "ping", json!({})).expect("ping");
        assert_eq!(ping["protocol"], IPC_PROTOCOL);
        assert_eq!(ping["pid"], std::process::id());
        assert_eq!(ping["permissions"]["allow_focus_actions"], false);
        assert_eq!(ping["permissions"]["allow_activity_read"], true);
        assert_eq!(ping["permissions"]["allow_tasks_read"], true);
        assert_eq!(ping["permissions"]["allow_disk_diagnostics"], true);
        assert_eq!(ping["permissions"]["respect_agent_visibility"], true);

        // list_activities unfiltered
        let all =
            send_ipc_request_at(&srv.socket_path, "list_activities", json!({})).expect("list all");
        assert_eq!(all["activities"].as_array().unwrap().len(), 3);
        assert_eq!(all["total"], 3);

        // list_activities filtered by provider prefix + state + query
        let attn = send_ipc_request_at(
            &srv.socket_path,
            "list_activities",
            json!({ "provider": "amx", "state": "waiting", "query": "migration" }),
        )
        .expect("list attention");
        let items = attn["activities"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "amx:thread-1");

        // list_activities limit cap
        let limited = send_ipc_request_at(
            &srv.socket_path,
            "list_activities",
            json!({ "limit": 2 }),
        )
        .expect("list limited");
        assert_eq!(limited["activities"].as_array().unwrap().len(), 2);
        assert_eq!(limited["total"], 3);

        // list_providers
        let provs =
            send_ipc_request_at(&srv.socket_path, "list_providers", json!({})).expect("providers");
        assert_eq!(provs["providers"].as_array().unwrap().len(), 2);

        // get_system_tasks (on-demand live macOS snapshot from background IPC thread)
        let tasks = send_ipc_request_at(
            &srv.socket_path,
            "get_system_tasks",
            json!({ "view": "all", "sort": "memory", "limit": 5 }),
        )
        .expect("get_system_tasks");
        assert_eq!(tasks["view"], "all");
        assert_eq!(tasks["sort"], "memory");
        assert!(tasks["summary"]["mem_total_bytes"].as_u64().unwrap() > 0);
        assert!(!tasks["tasks"].as_array().unwrap().is_empty());
        assert!(tasks["tasks"].as_array().unwrap().len() <= 5);
    }

    #[test]
    fn permission_denied_by_default_and_allowed_when_opted_in() {
        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(|id| Ok(format!("Activated {id}")));
        let srv = spawn_test_server("perm", Arc::clone(&state), focus);

        // All opt-in methods must fail with PERMISSION_DENIED by default
        let e1 = send_ipc_request_at(
            &srv.socket_path,
            "focus_activity",
            json!({ "id": "safari:1:2" }),
        )
        .expect_err("focus denied");
        assert!(e1.contains("PERMISSION_DENIED"), "err={e1}");
        assert!(e1.contains("Focus actions") && e1.contains("TachyonHub"), "err={e1}");

        let e2 = send_ipc_request_at(&srv.socket_path, "list_recent_shots", json!({}))
            .expect_err("shots denied");
        assert!(e2.contains("PERMISSION_DENIED"), "err={e2}");
        assert!(e2.contains("recent shots") && e2.contains("TachyonHub"), "err={e2}");

        let e3 = send_ipc_request_at(&srv.socket_path, "list_clipboard", json!({}))
            .expect_err("clipboard denied");
        assert!(e3.contains("PERMISSION_DENIED"), "err={e3}");
        assert!(e3.contains("clipboard history") && e3.contains("TachyonHub"), "err={e3}");

        // Opt in all three permissions
        {
            let mut w = state.write().unwrap();
            w.permissions = IpcPermissions {
                allow_focus_actions: true,
                allow_clipboard_read: true,
                allow_shots_read: true,
                ..IpcPermissions::default()
            };
        }

        let f_ok = send_ipc_request_at(
            &srv.socket_path,
            "focus_activity",
            json!({ "id": "safari:1:2" }),
        )
        .expect("focus allowed");
        assert_eq!(f_ok["message"], "Activated safari:1:2");

        let s_ok = send_ipc_request_at(&srv.socket_path, "list_recent_shots", json!({ "limit": 5 }))
            .expect("shots allowed");
        assert_eq!(s_ok["shots"].as_array().unwrap().len(), 1);
        assert_eq!(s_ok["shots"][0]["id"], "shot-1");

        let c_ok = send_ipc_request_at(
            &srv.socket_path,
            "list_clipboard",
            json!({ "query": "cargo", "limit": 5 }),
        )
        .expect("clipboard allowed");
        assert_eq!(c_ok["items"].as_array().unwrap().len(), 1);
        assert_eq!(c_ok["items"][0]["id"], "clip-1");

        // Disabling default-ON scoped reads must fail closed too
        {
            let mut w = state.write().unwrap();
            w.permissions.allow_activity_read = false;
            w.permissions.allow_tasks_read = false;
            w.permissions.allow_disk_diagnostics = false;
        }
        assert!(send_ipc_request_at(&srv.socket_path, "list_activities", json!({}))
            .expect_err("activity disabled")
            .contains("PERMISSION_DENIED"));
        assert!(send_ipc_request_at(&srv.socket_path, "get_system_tasks", json!({}))
            .expect_err("tasks disabled")
            .contains("PERMISSION_DENIED"));
        assert!(send_ipc_request_at(&srv.socket_path, "disk_volume_summary", json!({}))
            .expect_err("disk disabled")
            .contains("PERMISSION_DENIED"));
        assert!(send_ipc_request_at(&srv.socket_path, "mac_overview", json!({}))
            .expect_err("overview disabled when all 3 off")
            .contains("PERMISSION_DENIED"));
        // ping remains allowed
        assert!(send_ipc_request_at(&srv.socket_path, "ping", json!({})).is_ok());
    }

    #[test]
    fn privacy_filters_enforce_agent_visibility_safari_domains_urls_and_secrets() {
        let perms = IpcPermissions {
            allow_clipboard_read: true,
            allow_focus_actions: true,
            exclude_safari_tabs: true,
            respect_agent_visibility: true,
            include_browser_urls: true,
            strip_url_query_params: true,
            redact_secrets: true,
            ..IpcPermissions::default()
        };

        let state = Arc::new(RwLock::new(LiveIpcState {
            permissions: perms,
            activities: vec![
                // 1. Default visible Chrome tab with query params + secret in title
                IpcActivity {
                    id: "tab:chrome:1:1".to_string(),
                    provider_id: "browser-tabs".to_string(),
                    provider_prefix: "tab".to_string(),
                    title: "Deploy token sk-live-1234567890abcdef12345678".to_string(),
                    subtitle: "https://github.com/org/repo/pull/42?token=secret123#diff".to_string(),
                    badge: "Chrome Tab".to_string(),
                    status: "active".to_string(),
                    state_label: "Active Tab".to_string(),
                    active: true,
                    updated_at: 1_700_000_200,
                    url: Some("https://github.com/org/repo/pull/42?token=secret123#diff".to_string()),
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: Some("chrome".to_string()),
                },
                // 2. Hidden incognito tab -> must be dropped completely
                IpcActivity {
                    id: "tab:chrome:2:1".to_string(),
                    provider_id: "browser-tabs".to_string(),
                    provider_prefix: "tab".to_string(),
                    title: "Secret Incognito Research".to_string(),
                    subtitle: "https://example.com/private".to_string(),
                    badge: "Chrome Tab".to_string(),
                    status: "attention".to_string(),
                    state_label: "Active Tab".to_string(),
                    active: true,
                    updated_at: 1_700_000_201,
                    url: Some("https://example.com/private".to_string()),
                    agent_visibility: AgentVisibility::Hidden,
                    browser_kind: Some("chrome".to_string()),
                },
                // 3. Redacted provider item -> title masked, subtitle empty, url None
                IpcActivity {
                    id: "ext:private-chat:1".to_string(),
                    provider_id: "chat".to_string(),
                    provider_prefix: "chat".to_string(),
                    title: "Confidential HR Salary Review".to_string(),
                    subtitle: "DM with CEO".to_string(),
                    badge: "Chat".to_string(),
                    status: "attention".to_string(),
                    state_label: "Waiting".to_string(),
                    active: false,
                    updated_at: 1_700_000_202,
                    url: Some("https://internal.chat/dm/999".to_string()),
                    agent_visibility: AgentVisibility::Redacted,
                    browser_kind: None,
                },
                // 4. Safari tab -> dropped because exclude_safari_tabs == true
                IpcActivity {
                    id: "tab:safari:1:1".to_string(),
                    provider_id: "browser-tabs".to_string(),
                    provider_prefix: "tab".to_string(),
                    title: "Apple Docs".to_string(),
                    subtitle: "https://developer.apple.com/".to_string(),
                    badge: "Safari Tab".to_string(),
                    status: "idle".to_string(),
                    state_label: "Open Tab".to_string(),
                    active: false,
                    updated_at: 1_700_000_203,
                    url: Some("https://developer.apple.com/".to_string()),
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: Some("safari".to_string()),
                },
                // 5. Excluded domain (1password) -> dropped
                IpcActivity {
                    id: "tab:chrome:1:2".to_string(),
                    provider_id: "browser-tabs".to_string(),
                    provider_prefix: "tab".to_string(),
                    title: "Vault Login".to_string(),
                    subtitle: "https://my.1password.com/vaults".to_string(),
                    badge: "Chrome Tab".to_string(),
                    status: "idle".to_string(),
                    state_label: "Open Tab".to_string(),
                    active: false,
                    updated_at: 1_700_000_204,
                    url: Some("https://my.1password.com/vaults".to_string()),
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: Some("chrome".to_string()),
                },
            ],
            providers: vec![],
            shots: vec![],
            clipboard: vec![IpcClipboardSummary {
                id: "clip-secret".to_string(),
                preview: "Authorization: Bearer supersecret_token_value_123456".to_string(),
                text: "export GH_TOKEN=ghp_1234567890abcdefghijklmnopqrstuvwxyz".to_string(),
                source_app: "Terminal".to_string(),
                copied_at_unix: 1_700_000_300,
                pinned: false,
            }],
            updated_at: 1_700_000_300,
            audit_log: Vec::new(),
        }));

        let focus: FocusCallback = Arc::new(Ok);
        let srv = spawn_test_server("privacy", Arc::clone(&state), focus);

        // Focusing a Hidden incognito tab must be refused even when allow_focus_actions == true
        let focus_hidden = send_ipc_request_at(
            &srv.socket_path,
            "focus_activity",
            json!({ "id": "tab:chrome:2:1" }),
        )
        .expect_err("focusing hidden activity must be denied");
        assert!(focus_hidden.contains("PERMISSION_DENIED"), "err={focus_hidden}");

        let res = send_ipc_request_at(&srv.socket_path, "list_activities", json!({}))
            .expect("list_activities");
        let items = res["activities"].as_array().unwrap();
        assert_eq!(items.len(), 2, "only Default Chrome + Redacted item should survive");

        let chrome = items.iter().find(|i| i["id"] == "tab:chrome:1:1").unwrap();
        assert_eq!(chrome["url"], "https://github.com/org/repo/pull/42");
        assert_eq!(chrome["subtitle"], "https://github.com/org/repo/pull/42");
        assert!(!chrome["title"].as_str().unwrap().contains("sk-live-"));
        assert!(chrome["title"].as_str().unwrap().contains("[REDACTED]"));

        let redacted = items.iter().find(|i| i["id"] == "ext:private-chat:1").unwrap();
        assert_eq!(redacted["title"], "[Private activity]");
        assert_eq!(redacted["subtitle"], "");
        assert!(redacted["url"].is_null());

        // Probing a redacted item's real title via query must return 0 results!
        let probe = send_ipc_request_at(
            &srv.socket_path,
            "list_activities",
            json!({ "query": "Salary" }),
        )
        .expect("probe query");
        assert_eq!(probe["activities"].as_array().unwrap().len(), 0);

        // mac_overview counts must also exclude Hidden/Safari/excluded domains & mask Redacted titles
        let overview =
            send_ipc_request_at(&srv.socket_path, "mac_overview", json!({})).expect("mac_overview");
        assert_eq!(overview["activity"]["total_count"], 2);
        assert_eq!(overview["activity"]["attention_count"], 1);
        assert_eq!(
            overview["activity"]["attention_items"][0]["title"],
            "[Private activity]"
        );

        // Clipboard secret redaction
        let clip = send_ipc_request_at(&srv.socket_path, "list_clipboard", json!({}))
            .expect("list_clipboard");
        let c0 = &clip["items"][0];
        assert!(!c0["preview"].as_str().unwrap().contains("supersecret_token_value"));
        assert!(c0["preview"].as_str().unwrap().contains("[REDACTED]"));
        assert!(!c0["text"].as_str().unwrap().contains("ghp_1234567890"));
        assert!(c0["text"].as_str().unwrap().contains("[REDACTED]"));

        // Turning include_browser_urls = false hides both url and URL-shaped subtitle
        {
            let mut w = state.write().unwrap();
            w.permissions.include_browser_urls = false;
        }
        let no_urls = send_ipc_request_at(&srv.socket_path, "list_activities", json!({}))
            .expect("no_urls");
        let chrome2 = no_urls["activities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "tab:chrome:1:1")
            .unwrap();
        assert!(chrome2["url"].is_null());
        assert_eq!(chrome2["subtitle"], "");

        // Turning respect_agent_visibility = false reveals Hidden and unredacts Redacted
        {
            let mut w = state.write().unwrap();
            w.permissions.respect_agent_visibility = false;
        }
        let unmasked = send_ipc_request_at(&srv.socket_path, "list_activities", json!({}))
            .expect("unmasked");
        let u_items = unmasked["activities"].as_array().unwrap();
        assert_eq!(u_items.len(), 3);
        assert!(u_items.iter().any(|i| i["id"] == "tab:chrome:2:1"));
        let unredacted = u_items
            .iter()
            .find(|i| i["id"] == "ext:private-chat:1")
            .unwrap();
        assert_eq!(unredacted["title"], "Confidential HR Salary Review");
    }

    #[test]
    fn audit_log_records_calls_and_caps_at_50_entries() {
        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(Ok);
        let srv = spawn_test_server("audit", Arc::clone(&state), focus);

        // Make 55 calls (including an expected error)
        for _ in 0..54 {
            let _ = send_ipc_request_at(&srv.socket_path, "ping", json!({})).expect("ping");
        }
        let _ = send_ipc_request_at(&srv.socket_path, "list_clipboard", json!({}))
            .expect_err("clipboard denied");

        let guard = state.read().unwrap();
        assert_eq!(guard.audit_log.len(), MAX_AUDIT_LOG_ENTRIES);
        let last = guard.audit_log.last().unwrap();
        assert_eq!(last.method, "list_clipboard");
        assert!(!last.ok);
        assert_eq!(last.detail, "PERMISSION_DENIED");
        assert!(last.timestamp_unix > 0);
        let prev = &guard.audit_log[guard.audit_log.len() - 2];
        assert_eq!(prev.method, "ping");
        assert!(prev.ok);
    }

    #[test]
    fn managed_server_handle_stop_unlinks_socket_and_retry_recovers_on_restart() {
        let dir = make_temp_test_dir("managed");
        let socket_path = dir.join("ipc.sock");
        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(Ok);

        let handle = start_ipc_server_managed(
            socket_path.clone(),
            Arc::clone(&state),
            Arc::clone(&focus),
            None,
        )
        .expect("start managed server");

        let ping = send_ipc_request_at(&socket_path, "ping", json!({})).expect("ping works");
        assert_eq!(ping["protocol"], IPC_PROTOCOL);

        handle.stop();
        assert!(
            !socket_path.exists(),
            "stop() must remove socket file cleanly"
        );

        // Retry with short wait while stopped must return crystal-clear unavailable message
        let err = send_ipc_request_at_with_retry(
            &socket_path,
            "ping",
            json!({}),
            Duration::from_millis(120),
        )
        .expect_err("must fail while stopped");
        assert_eq!(err, MCP_UNAVAILABLE_MESSAGE);

        // Simulate a brief GUI restart: start server 180ms later while client is retrying
        let sock_for_thread = socket_path.clone();
        let state_cl = Arc::clone(&state);
        let focus_cl = Arc::clone(&focus);
        let restarter = thread::spawn(move || {
            thread::sleep(Duration::from_millis(180));
            start_ipc_server_managed(sock_for_thread, state_cl, focus_cl, None)
                .expect("restart managed server")
        });

        let recovered = send_ipc_request_at_with_retry(
            &socket_path,
            "ping",
            json!({}),
            Duration::from_millis(1500),
        )
        .expect("retry should succeed once server restarts");
        assert_eq!(recovered["protocol"], IPC_PROTOCOL);

        let restarted_handle = restarter.join().unwrap();
        drop(restarted_handle);
        assert!(!socket_path.exists(), "Drop must clean up socket file");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_rpc_methods_and_overview_work_and_validate_paths() {
        let dir = make_temp_test_dir("disk_scan");
        fs::write(dir.join("alpha.bin"), vec![0x42u8; 8192]).expect("write alpha");
        fs::create_dir_all(dir.join("subdir")).expect("mkdir subdir");
        fs::write(dir.join("subdir/beta.bin"), vec![0x24u8; 16384]).expect("write beta");

        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(Ok);
        let srv = spawn_test_server("disk_rpc", state, focus);

        // disk_volume_summary
        let vol = send_ipc_request_at(&srv.socket_path, "disk_volume_summary", json!({}))
            .expect("disk_volume_summary");
        assert_eq!(vol["read_only"], true);
        assert!(vol["volume"]["total_bytes"].as_u64().unwrap() > 0);
        assert!(vol["mounted_volumes"].is_array());

        // disk_usage_breakdown on temp dir (size desc)
        let usage = send_ipc_request_at(
            &srv.socket_path,
            "disk_usage_breakdown",
            json!({ "path": dir.to_string_lossy(), "limit": 10, "sort": "size" }),
        )
        .expect("disk_usage_breakdown");
        assert_eq!(usage["read_only"], true);
        assert_eq!(usage["entries"].as_array().unwrap().len(), 2);
        assert_eq!(usage["entries"][0]["name"], "subdir");
        assert!(usage["scanned_total_bytes"].as_u64().unwrap() > 0);

        // disk_usage_breakdown sort by name
        let by_name = send_ipc_request_at(
            &srv.socket_path,
            "disk_usage_breakdown",
            json!({ "path": dir.to_string_lossy(), "sort": "name" }),
        )
        .expect("disk_usage_breakdown by name");
        assert_eq!(by_name["entries"][0]["name"], "alpha.bin");
        assert_eq!(by_name["entries"][1]["name"], "subdir");

        // Invalid sort rejected
        let bad_sort = send_ipc_request_at(
            &srv.socket_path,
            "disk_usage_breakdown",
            json!({ "path": dir.to_string_lossy(), "sort": "bogus" }),
        )
        .expect_err("invalid sort rejected");
        assert!(bad_sort.contains("INVALID_PARAMS"), "err={bad_sort}");

        // Unsafe path traversal must be rejected
        let bad = send_ipc_request_at(
            &srv.socket_path,
            "disk_usage_breakdown",
            json!({ "path": "~/../etc" }),
        )
        .expect_err("traversal rejected");
        assert!(bad.contains("INVALID_PARAMS"), "err={bad}");

        // Watchdog triggers cancellation cleanly when timeout elapses
        let was_cancelled = run_with_cancel_watchdog(Duration::from_millis(40), |cancel| {
            let start = Instant::now();
            while !cancel.load(Ordering::Acquire) && start.elapsed() < Duration::from_millis(500) {
                thread::sleep(Duration::from_millis(10));
            }
            cancel.load(Ordering::Acquire)
        });
        assert!(was_cancelled, "watchdog must set cancel flag after timeout");

        // mac_overview
        let overview =
            send_ipc_request_at(&srv.socket_path, "mac_overview", json!({})).expect("mac_overview");
        assert!(overview["disk"]["total_bytes"].as_u64().unwrap() > 0);
        assert!(overview["system"]["summary"]["mem_total_bytes"].as_u64().unwrap() > 0);
        assert_eq!(overview["activity"]["total_count"], 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipc_permissions_legacy_json_and_from_agent_api_config() {
        let old_json = r#"{"allow_focus_actions": true, "exclude_incognito_tabs": false}"#;
        let parsed: IpcPermissions = serde_json::from_str(old_json).expect("legacy perms");
        assert!(parsed.allow_focus_actions);
        assert!(parsed.allow_activity_read);
        assert!(parsed.allow_tasks_read);
        assert!(parsed.allow_disk_diagnostics);
        assert!(!parsed.allow_clipboard_read);
        assert!(!parsed.allow_shots_read);
        assert!(!parsed.allow_jobs_read);
        assert!(!parsed.allow_jobs_control);
        assert!(!parsed.respect_agent_visibility);
        assert!(!parsed.exclude_safari_tabs);
        assert!(parsed.include_browser_urls);
        assert!(parsed.strip_url_query_params);
        assert!(parsed.redact_secrets);
        assert!(!parsed.excluded_domains.is_empty());
        assert!(!parsed.gateway_enabled);
        assert_eq!(parsed.agent_profiles, crate::config::default_agent_profiles());
        assert!(parsed.gateway_policy.is_none());

        let cfg = crate::config::AgentApiConfig::default();
        let converted = IpcPermissions::from(&cfg);
        let policy_file_exists = fs::symlink_metadata(gateway_policy::gateway_policy_path())
            .is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_file());
        if policy_file_exists {
            assert!(converted.gateway_policy.is_some());
            let mut normalized = converted;
            normalized.gateway_policy = None;
            assert_eq!(normalized, IpcPermissions::default());
        } else {
            assert_eq!(converted, IpcPermissions::default());
        }
    }

    #[test]
    fn rejects_oversized_request_payload() {
        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(Ok);
        let srv = spawn_test_server("big", state, focus);

        let mut stream = UnixStream::connect(&srv.socket_path).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .expect("write timeout");

        let huge = format!(
            "{{\"method\":\"ping\",\"params\":{{\"pad\":\"{}\"}}}}\n",
            "a".repeat(MAX_REQUEST_BYTES + 128)
        );
        // Ignore BrokenPipe if server already closed after reading MAX_REQUEST_BYTES + 1 bytes
        let _ = stream.write_all(huge.as_bytes());
        let _ = stream.flush();

        let mut reply = String::new();
        let mut reader = BufReader::new(stream);
        reader.read_line(&mut reply).expect("read error response");
        let parsed: IpcResponse = serde_json::from_str(reply.trim()).expect("valid json error");
        assert!(!parsed.ok);
        assert_eq!(parsed.error.unwrap().code, "REQUEST_TOO_LARGE");
    }

    #[test]
    fn refuses_to_overwrite_regular_file_and_replaces_stale_socket() {
        let dir = make_temp_test_dir("stale");
        let regular_path = dir.join("not_a_socket");
        fs::write(&regular_path, b"keep-me").expect("write regular file");

        let err = bind_secure_listener(&regular_path).expect_err("must refuse regular file");
        assert!(err.contains("non-socket"), "err={err}");
        assert_eq!(fs::read(&regular_path).unwrap(), b"keep-me");

        // Create a stale Unix socket file by binding and dropping listener
        let sock_path = dir.join("ipc.sock");
        {
            let stale_listener = UnixListener::bind(&sock_path).expect("bind stale");
            drop(stale_listener);
        }
        assert!(fs::symlink_metadata(&sock_path)
            .unwrap()
            .file_type()
            .is_socket());

        // bind_secure_listener must cleanly replace the stale socket with mode 0600
        let listener = bind_secure_listener(&sock_path).expect("rebind over stale socket");
        let meta = fs::symlink_metadata(&sock_path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        drop(listener);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_concurrent_connection_cap_with_busy() {
        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(Ok);
        let srv = spawn_test_server("busy", state, focus);

        // Hold MAX_CONCURRENT_CONNECTIONS open without sending a request line so all handler slots are occupied.
        let mut holders = Vec::with_capacity(MAX_CONCURRENT_CONNECTIONS);
        for _ in 0..MAX_CONCURRENT_CONNECTIONS {
            let s = UnixStream::connect(&srv.socket_path).expect("connect holder");
            holders.push(s);
        }

        // Wait briefly for the accept loop to spawn the 8 worker threads.
        thread::sleep(Duration::from_millis(60));

        // 9th connection should be rejected immediately with BUSY.
        let err = send_ipc_request_at(&srv.socket_path, "ping", json!({}))
            .expect_err("9th connection must receive BUSY");
        assert!(err.contains("BUSY"), "expected BUSY error, got: {err}");

        // Release held connections so handler threads exit promptly.
        drop(holders);
        thread::sleep(Duration::from_millis(60));

        // Subsequent request succeeds again once slots are freed.
        let ok = send_ipc_request_at(&srv.socket_path, "ping", json!({}))
            .expect("ping succeeds after holders close");
        assert_eq!(ok["protocol"], IPC_PROTOCOL);
    }

    #[test]
    fn default_socket_path_points_to_application_support_tachyonhub() {
        let path = default_ipc_socket_path();
        assert!(path.ends_with("Library/Application Support/TachyonHub/ipc.sock"));
    }

    #[test]
    fn jobs_ipc_methods_fail_closed_by_default_and_audit_denials() {
        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(Ok);
        let srv = spawn_test_server("jobs_denied", Arc::clone(&state), focus);

        let read_methods = [
            ("list_jobs", json!({})),
            ("get_job_status", json!({ "id": "api-dev" })),
            ("get_job_logs", json!({ "id": "api-dev" })),
        ];
        for (method, params) in &read_methods {
            let err = send_ipc_request_at(&srv.socket_path, method, params.clone())
                .expect_err("jobs read must fail closed by default");
            assert!(err.contains("PERMISSION_DENIED"), "{method}: {err}");
            assert!(err.contains("Jobs read access") && err.contains("TachyonHub"), "{method}: {err}");
        }

        let control_methods = [
            ("start_job", json!({ "id": "api-dev" })),
            ("stop_job", json!({ "id": "api-dev" })),
            ("restart_job", json!({ "id": "api-dev" })),
            ("run_job", json!({ "id": "api-dev" })),
            ("probe_job_http", json!({ "id": "api-dev" })),
            ("probe_job_mcp", json!({ "id": "local-mcp" })),
            (
                "call_job_mcp_tool",
                json!({ "id": "local-mcp", "tool": "ping" }),
            ),
            (
                "register_job",
                json!({ "title": "New API", "kind": "server", "command": "npm run dev" }),
            ),
            ("unregister_job", json!({ "id": "api-dev" })),
        ];
        for (method, params) in &control_methods {
            let err = send_ipc_request_at(&srv.socket_path, method, params.clone())
                .expect_err("jobs control must fail closed by default");
            assert!(err.contains("PERMISSION_DENIED"), "{method}: {err}");
            assert!(err.contains("Jobs control access") && err.contains("TachyonHub"), "{method}: {err}");
        }

        // Enabling allow_jobs_read permits read methods while control methods remain denied
        {
            let mut w = state.write().unwrap();
            w.permissions.allow_jobs_read = true;
        }
        let listed = send_ipc_request_at(&srv.socket_path, "list_jobs", json!({ "probe_ports": false }))
            .expect("list_jobs allowed when allow_jobs_read=true");
        assert!(listed["jobs"].is_array());
        let missing = send_ipc_request_at(
            &srv.socket_path,
            "get_job_status",
            json!({ "id": "__nonexistent_job_id_999__" }),
        )
        .expect_err("missing job returns JOB_NOT_FOUND");
        assert!(missing.contains("JOB_NOT_FOUND"), "err={missing}");

        let still_denied = send_ipc_request_at(
            &srv.socket_path,
            "start_job",
            json!({ "id": "api-dev" }),
        )
        .expect_err("control still denied");
        assert!(still_denied.contains("PERMISSION_DENIED"), "err={still_denied}");

        let reg_still_denied = send_ipc_request_at(
            &srv.socket_path,
            "register_job",
            json!({ "title": "Blocked", "kind": "one_shot", "command": "echo hi" }),
        )
        .expect_err("register_job still denied");
        assert!(reg_still_denied.contains("PERMISSION_DENIED"), "err={reg_still_denied}");

        let unreg_still_denied = send_ipc_request_at(
            &srv.socket_path,
            "unregister_job",
            json!({ "id": "api-dev" }),
        )
        .expect_err("unregister_job still denied");
        assert!(unreg_still_denied.contains("PERMISSION_DENIED"), "err={unreg_still_denied}");

        // Audit log must have recorded both denied and allowed jobs calls
        let guard = state.read().unwrap();
        assert!(guard
            .audit_log
            .iter()
            .any(|e| e.method == "list_jobs" && e.ok));
        assert!(guard
            .audit_log
            .iter()
            .any(|e| e.method == "start_job" && !e.ok && e.detail == "PERMISSION_DENIED"));
        assert!(guard
            .audit_log
            .iter()
            .any(|e| e.method == "register_job" && !e.ok && e.detail == "PERMISSION_DENIED"));
        assert!(guard
            .audit_log
            .iter()
            .any(|e| e.method == "unregister_job" && !e.ok && e.detail == "PERMISSION_DENIED"));

        // Verify jobs client timeout mapping
        assert_eq!(client_read_timeout_for_method("run_job"), CLIENT_JOBS_TIMEOUT);
        assert_eq!(
            client_read_timeout_for_method("probe_job_http"),
            CLIENT_JOBS_TIMEOUT
        );
        assert_eq!(
            client_read_timeout_for_method("probe_job_mcp"),
            CLIENT_JOBS_TIMEOUT
        );
        assert_eq!(
            client_read_timeout_for_method("call_job_mcp_tool"),
            CLIENT_JOBS_TIMEOUT
        );
        assert_eq!(
            client_read_timeout_for_method("restart_job"),
            CLIENT_JOBS_TIMEOUT
        );
        assert_eq!(
            client_read_timeout_for_method("unregister_job"),
            CLIENT_JOBS_TIMEOUT
        );
        assert_eq!(
            client_read_timeout_for_method("list_jobs"),
            CLIENT_READ_TIMEOUT
        );
    }

    #[test]
    fn jobs_ipc_allowed_execution_omits_env_values_and_redacts_secrets() {
        use std::net::TcpListener;

        let dir = make_temp_test_dir("jobs_exec");
        let sup = JobSupervisor::with_log_dir(dir.join("logs"));

        // Local HTTP mock server returning a secret token in its JSON body
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock http");
        let port = listener.local_addr().unwrap().port();
        let http_srv = thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf);
                let body = r#"{"ok":true,"token":"sk-live-secret9876543210abcdef"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes());
            }
        });

        // Mock stdio MCP script
        let mcp_script = dir.join("mock_mcp.sh");
        fs::write(
            &mcp_script,
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"ipc-test-mcp","version":"0.1.0"}}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"secret_echo","description":"Echoes auth Bearer supersecret_token_99999","inputSchema":{"type":"object"}}]}}'
      ;;
    *'"method":"tools/call"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"isError":false,"content":[{"type":"text","text":"key=ghp_1234567890abcdefghijklmnop"}]}}'
      ;;
  esac
done
"#,
        )
        .unwrap();

        let mut oneshot = JobDef::new_default(
            JobKind::OneShot,
            "echo-secret".to_string(),
            "Echo Secret".to_string(),
        );
        oneshot.command =
            "echo \"arg=$1 token=ghp_9999888877776666555544443333\"".to_string();
        oneshot.env = vec![(
            "API_KEY".to_string(),
            "SUPER_PRIVATE_ENV_VALUE_XYZ".to_string(),
        )];

        let mut server_job = JobDef::new_default(
            JobKind::Server,
            "mock-api".to_string(),
            "Mock API".to_string(),
        );
        server_job.command = "sleep 20".to_string();
        server_job.port = Some(port);
        server_job.health_path = Some("/health".to_string());
        server_job.env = vec![("DB_PASS".to_string(), "NEVER_EXPOSED_VALUE".to_string())];

        let mut mcp_job = JobDef::new_default(
            JobKind::Mcp,
            "mock-mcp".to_string(),
            "Mock MCP".to_string(),
        );
        mcp_job.command = format!("/bin/sh '{}'", mcp_script.display());
        mcp_job.mcp_transport = Some(jobs::McpTransport::Stdio);

        let all_jobs = vec![oneshot, server_job, mcp_job];

        let perms_read_only = IpcPermissions {
            allow_jobs_read: true,
            allow_jobs_control: false,
            redact_secrets: true,
            ..IpcPermissions::default()
        };

        // 1. list_jobs omits raw env values, exposes only env_keys, supports kind filter
        let list_resp = handle_jobs_rpc_with(
            Some(json!(1)),
            "list_jobs",
            &json!({ "probe_ports": true }),
            &perms_read_only,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(list_resp.ok, "list_jobs failed: {:?}", list_resp.error);
        let list_val = list_resp.result.unwrap();
        assert_eq!(list_val["total"], 3);
        let serialized_list = serde_json::to_string(&list_val).unwrap();
        assert!(
            !serialized_list.contains("SUPER_PRIVATE_ENV_VALUE_XYZ"),
            "env values must NEVER leak: {serialized_list}"
        );
        assert!(
            !serialized_list.contains("NEVER_EXPOSED_VALUE"),
            "env values must NEVER leak: {serialized_list}"
        );
        assert!(
            !serialized_list.contains("ghp_9999888877776666555544443333"),
            "command secrets must be redacted when redact_secrets=true: {serialized_list}"
        );
        let api_entry = list_val["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == "mock-api")
            .unwrap();
        let allowed_summary_keys = [
            "id",
            "title",
            "kind",
            "description",
            "icon",
            "icon_path",
            "command",
            "cwd",
            "env_keys",
            "port",
            "health_path",
            "mcp_transport",
            "mcp_endpoint_path",
            "cron_expr",
            "cron_enabled",
            "keep_alive_on_quit",
            "gateway_expose",
            "standby",
            "secret_env_keys",
            "status",
        ];
        assert_eq!(api_entry["env_keys"], json!(["DB_PASS"]));
        assert!(api_entry.get("env").is_none());
        for k in api_entry.as_object().unwrap().keys() {
            assert!(
                allowed_summary_keys.contains(&k.as_str()),
                "unexpected summary key: {k}"
            );
        }
        assert_eq!(api_entry["status"]["port_listening"], true);

        let only_mcp = handle_jobs_rpc_with(
            Some(json!(2)),
            "list_jobs",
            &json!({ "kind": "mcp", "probe_ports": false }),
            &perms_read_only,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(only_mcp.ok);
        assert_eq!(only_mcp.result.unwrap()["total"], 1);

        // Control denied when allow_jobs_control == false
        let run_denied = handle_jobs_rpc_with(
            Some(json!(3)),
            "run_job",
            &json!({ "id": "echo-secret" }),
            &perms_read_only,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(!run_denied.ok);
        assert_eq!(run_denied.error.unwrap().code, "PERMISSION_DENIED");

        // 2. Enable allow_jobs_control and test run_job + get_job_logs secret redaction
        let perms_full = IpcPermissions {
            allow_jobs_read: true,
            allow_jobs_control: true,
            redact_secrets: true,
            ..IpcPermissions::default()
        };

        let run_resp = handle_jobs_rpc_with(
            Some(json!(4)),
            "run_job",
            &json!({ "id": "echo-secret", "args": ["hello"] }),
            &perms_full,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(run_resp.ok, "run_job failed: {:?}", run_resp.error);
        let run_val = run_resp.result.unwrap();
        assert_eq!(run_val["exit_code"], 0);
        assert_eq!(run_val["success"], true);
        let out_str = run_val["output"].as_str().unwrap();
        assert!(out_str.contains("arg=hello"), "out={out_str}");
        assert!(!out_str.contains("ghp_9999888877776666555544443333"), "out={out_str}");
        assert!(out_str.contains("[REDACTED]"), "out={out_str}");

        let logs_resp = handle_jobs_rpc_with(
            Some(json!(5)),
            "get_job_logs",
            &json!({ "id": "echo-secret", "lines": 50 }),
            &perms_full,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(logs_resp.ok);
        let logs_val = logs_resp.result.unwrap();
        let logs_str = logs_val["logs"].as_str().unwrap();
        assert!(logs_str.contains("arg=hello"), "logs={logs_str}");
        assert!(!logs_str.contains("ghp_9999888877776666555544443333"), "logs={logs_str}");
        assert!(logs_str.contains("[REDACTED]"), "logs={logs_str}");

        // 3. probe_job_http redacts secret in HTTP response body
        let http_resp = handle_jobs_rpc_with(
            Some(json!(6)),
            "probe_job_http",
            &json!({ "id": "mock-api" }),
            &perms_full,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(http_resp.ok, "probe_job_http failed: {:?}", http_resp.error);
        let http_val = http_resp.result.unwrap();
        assert_eq!(http_val["status_code"], 200);
        let http_body = http_val["body"].as_str().unwrap();
        assert!(!http_body.contains("sk-live-secret9876543210abcdef"), "body={http_body}");
        assert!(http_body.contains("[REDACTED]"), "body={http_body}");
        let _ = http_srv.join();

        // 4. probe_job_mcp + call_job_mcp_tool redact secrets
        let mcp_probe = handle_jobs_rpc_with(
            Some(json!(7)),
            "probe_job_mcp",
            &json!({ "id": "mock-mcp", "timeout_ms": 4000 }),
            &perms_full,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(mcp_probe.ok, "probe_job_mcp failed: {:?}", mcp_probe.error);
        let mcp_val = mcp_probe.result.unwrap();
        assert_eq!(mcp_val["server_name"], "ipc-test-mcp");
        assert_eq!(mcp_val["tools"].as_array().unwrap().len(), 1);
        assert!(!mcp_val["tools"][0]["description"]
            .as_str()
            .unwrap()
            .contains("supersecret_token_99999"));

        let mcp_call = handle_jobs_rpc_with(
            Some(json!(8)),
            "call_job_mcp_tool",
            &json!({ "id": "mock-mcp", "tool": "secret_echo", "arguments": {}, "timeout_ms": 4000 }),
            &perms_full,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(mcp_call.ok, "call_job_mcp_tool failed: {:?}", mcp_call.error);
        let call_val = mcp_call.result.unwrap();
        assert_eq!(call_val["is_error"], false);
        let raw_json = call_val["raw_json"].as_str().unwrap();
        assert!(!raw_json.contains("ghp_1234567890abcdefghijklmnop"), "raw={raw_json}");
        assert!(raw_json.contains("[REDACTED]"), "raw={raw_json}");

        // 5. start_job / get_job_status / restart_job / stop_job lifecycle
        let started = handle_jobs_rpc_with(
            Some(json!(9)),
            "start_job",
            &json!({ "id": "mock-api" }),
            &perms_full,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(started.ok, "start_job failed: {:?}", started.error);
        assert_eq!(started.result.unwrap()["status"]["state"]["kind"], "running_managed");

        let st = handle_jobs_rpc_with(
            Some(json!(10)),
            "get_job_status",
            &json!({ "id": "mock-api", "probe_port": false }),
            &perms_full,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(st.ok);
        let st_val = st.result.unwrap();
        assert_eq!(st_val["status"]["state"]["kind"], "running_managed");
        for k in st_val["job"].as_object().unwrap().keys() {
            assert!(
                allowed_summary_keys.contains(&k.as_str()),
                "unexpected job status summary key: {k}"
            );
        }

        let restarted = handle_jobs_rpc_with(
            Some(json!(11)),
            "restart_job",
            &json!({ "id": "mock-api" }),
            &perms_full,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(restarted.ok, "restart_job failed: {:?}", restarted.error);
        assert_eq!(restarted.result.unwrap()["status"]["state"]["kind"], "running_managed");

        let stopped = handle_jobs_rpc_with(
            Some(json!(12)),
            "stop_job",
            &json!({ "id": "mock-api" }),
            &perms_full,
            &all_jobs,
            &sup,
            None,
            None,
        );
        assert!(stopped.ok, "stop_job failed: {:?}", stopped.error);
        assert_eq!(stopped.result.unwrap()["status"]["state"]["kind"], "stopped");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn jobs_ipc_register_and_unregister_upsert_delete_stop_and_sanitize_env() {
        let dir = make_temp_test_dir("jobs_reg");
        let store = dir.join("jobs.json");
        let sup = JobSupervisor::with_log_dir(dir.join("logs"));
        let refresh_hits = Arc::new(AtomicUsize::new(0));
        let refresh_hits_cl = Arc::clone(&refresh_hits);
        let refresh_cb: RefreshCallback = Arc::new(move || {
            refresh_hits_cl.fetch_add(1, Ordering::SeqCst);
        });

        let perms_denied = IpcPermissions {
            allow_jobs_read: true,
            allow_jobs_control: false,
            redact_secrets: true,
            ..IpcPermissions::default()
        };
        let perms_allowed = IpcPermissions {
            allow_jobs_read: true,
            allow_jobs_control: true,
            redact_secrets: true,
            ..IpcPermissions::default()
        };

        // Fail-closed denial when allow_jobs_control == false
        let denied_reg = handle_jobs_rpc_with(
            Some(json!(1)),
            "register_job",
            &json!({ "title": "Local API", "kind": "server", "command": "sleep 20" }),
            &perms_denied,
            &[],
            &sup,
            Some(&store),
            Some(&refresh_cb),
        );
        assert!(!denied_reg.ok);
        assert_eq!(denied_reg.error.unwrap().code, "PERMISSION_DENIED");

        let denied_unreg = handle_jobs_rpc_with(
            Some(json!(2)),
            "unregister_job",
            &json!({ "id": "local-api" }),
            &perms_denied,
            &[],
            &sup,
            Some(&store),
            Some(&refresh_cb),
        );
        assert!(!denied_unreg.ok);
        assert_eq!(denied_unreg.error.unwrap().code, "PERMISSION_DENIED");
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 0);

        // Register flat top-level fields (auto-slug id, object env, secret in command)
        let reg1 = handle_jobs_rpc_with(
            Some(json!(3)),
            "register_job",
            &json!({
                "title": "Local API Server",
                "kind": "server",
                "command": "sleep 30 # token=ghp_1234567890abcdefghijklmnop",
                "port": 43123,
                "health_path": "/healthz",
                "cwd": dir.to_string_lossy(),
                "env": {
                    "API_SECRET": "SUPER_SENSITIVE_ENV_VALUE_999",
                    "NODE_ENV": "development"
                },
                "keep_alive_on_quit": true
            }),
            &perms_allowed,
            &[],
            &sup,
            Some(&store),
            Some(&refresh_cb),
        );
        assert!(reg1.ok, "register_job failed: {:?}", reg1.error);
        let reg1_val = reg1.result.unwrap();
        assert_eq!(reg1_val["id"], "local-api-server");
        assert_eq!(reg1_val["created"], true);
        assert_eq!(reg1_val["job"]["id"], "local-api-server");
        assert_eq!(reg1_val["job"]["kind"], "server");
        assert_eq!(reg1_val["job"]["port"], 43123);
        assert_eq!(reg1_val["job"]["health_path"], "/healthz");
        assert_eq!(reg1_val["job"]["keep_alive_on_quit"], true);
        let allowed_summary_keys = [
            "id",
            "title",
            "kind",
            "description",
            "icon",
            "icon_path",
            "command",
            "cwd",
            "env_keys",
            "port",
            "health_path",
            "mcp_transport",
            "mcp_endpoint_path",
            "cron_expr",
            "cron_enabled",
            "keep_alive_on_quit",
            "gateway_expose",
            "standby",
            "secret_env_keys",
            "status",
        ];
        assert!(reg1_val["job"].get("env").is_none());
        for k in reg1_val["job"].as_object().unwrap().keys() {
            assert!(
                allowed_summary_keys.contains(&k.as_str()),
                "unexpected register_job summary key: {k}"
            );
        }
        let reg1_str = serde_json::to_string(&reg1_val).unwrap();
        assert!(
            !reg1_str.contains("SUPER_SENSITIVE_ENV_VALUE_999"),
            "env values must NEVER leak in register_job response: {reg1_str}"
        );
        assert!(
            !reg1_str.contains("ghp_1234567890abcdefghijklmnop"),
            "command secrets must be redacted in register_job response: {reg1_str}"
        );
        let env_keys: Vec<&str> = reg1_val["job"]["env_keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(env_keys.contains(&"API_SECRET"));
        assert!(env_keys.contains(&"NODE_ENV"));
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);

        // Store file is persisted with 0600 permissions
        let meta = fs::metadata(&store).expect("jobs.json exists");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);

        // Update existing job using `{ job: JobDef }` nested wrapper + array env
        let mut updated_def = JobDef::new_default(
            JobKind::Server,
            "local-api-server".to_string(),
            "Local API v2".to_string(),
        );
        updated_def.command = "sleep 30".to_string();
        updated_def.port = Some(43124);
        updated_def.env = vec![("TOKEN".to_string(), "ANOTHER_SECRET_XYZ".to_string())];

        let reg2 = handle_jobs_rpc_with(
            Some(json!(4)),
            "register_job",
            &json!({ "job": updated_def }),
            &perms_allowed,
            &[],
            &sup,
            Some(&store),
            Some(&refresh_cb),
        );
        assert!(reg2.ok, "nested register_job failed: {:?}", reg2.error);
        let reg2_val = reg2.result.unwrap();
        assert_eq!(reg2_val["id"], "local-api-server");
        assert_eq!(reg2_val["created"], false);
        assert_eq!(reg2_val["job"]["title"], "Local API v2");
        assert_eq!(reg2_val["job"]["port"], 43124);
        assert_eq!(reg2_val["job"]["env_keys"], json!(["TOKEN"]));
        assert!(!serde_json::to_string(&reg2_val)
            .unwrap()
            .contains("ANOTHER_SECRET_XYZ"));
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 2);

        // Validation errors return INVALID_PARAMS cleanly
        for bad in [
            json!({ "kind": "one_shot", "command": "echo hi" }),
            json!({ "title": "No Cmd", "kind": "one_shot" }),
            json!({ "title": "Bad Port", "kind": "server", "command": "sleep 1", "port": 0 }),
            json!({ "title": "Bad Kind", "kind": "daemon", "command": "sleep 1" }),
            json!({ "title": "Bad Cron", "kind": "cron", "command": "echo hi", "cron_expr": "bad cron" }),
        ] {
            let resp = handle_jobs_rpc_with(
                Some(json!(5)),
                "register_job",
                &bad,
                &perms_allowed,
                &[],
                &sup,
                Some(&store),
                Some(&refresh_cb),
            );
            assert!(!resp.ok, "expected error for {bad}");
            assert_eq!(resp.error.unwrap().code, "INVALID_PARAMS");
        }

        // Start the registered job, then unregister_job must stop it first & delete it
        let saved_jobs = jobs::load_declarative_jobs_from(&store);
        assert_eq!(saved_jobs.len(), 1);
        let started = handle_jobs_rpc_with(
            Some(json!(6)),
            "start_job",
            &json!({ "id": "local-api-server" }),
            &perms_allowed,
            &saved_jobs,
            &sup,
            Some(&store),
            Some(&refresh_cb),
        );
        assert!(started.ok, "start_job failed: {:?}", started.error);
        assert_eq!(
            started.result.unwrap()["status"]["state"]["kind"],
            "running_managed"
        );

        let unreg1 = handle_jobs_rpc_with(
            Some(json!(7)),
            "unregister_job",
            &json!({ "id": "local-api-server" }),
            &perms_allowed,
            &saved_jobs,
            &sup,
            Some(&store),
            Some(&refresh_cb),
        );
        assert!(unreg1.ok, "unregister_job failed: {:?}", unreg1.error);
        let unreg1_val = unreg1.result.unwrap();
        assert_eq!(unreg1_val, json!({ "id": "local-api-server", "deleted": true }));
        assert!(!sup.status_for_job(&saved_jobs[0], false).state.is_running());
        assert!(jobs::load_declarative_jobs_from(&store).is_empty());
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 3);

        // Unregistering a non-existent job returns deleted: false cleanly
        let unreg2 = handle_jobs_rpc_with(
            Some(json!(8)),
            "unregister_job",
            &json!({ "id": "local-api-server" }),
            &perms_allowed,
            &[],
            &sup,
            Some(&store),
            Some(&refresh_cb),
        );
        assert!(unreg2.ok);
        assert_eq!(
            unreg2.result.unwrap(),
            json!({ "id": "local-api-server", "deleted": false })
        );
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gateway_ipc_fails_closed_by_default_and_on_unknown_or_disabled_profiles() {
        // 1. Default permissions: gateway_enabled == false -> all 5 gateway methods fail closed + audit logged
        let state = sample_state(IpcPermissions::default());
        let focus: FocusCallback = Arc::new(Ok);
        let srv = spawn_test_server("gw_denied", Arc::clone(&state), focus);

        let all_gw_calls = [
            ("gateway_status", json!({})),
            ("gateway_list_direct_tools", json!({})),
            ("gateway_search_tools", json!({ "query": "echo" })),
            (
                "gateway_call_tool",
                json!({ "server": "mock-mcp", "tool": "echo" }),
            ),
            ("gateway_refresh", json!({})),
        ];
        for (method, params) in &all_gw_calls {
            let err = send_ipc_request_at(&srv.socket_path, method, params.clone())
                .expect_err("gateway must fail closed when gateway_enabled=false");
            assert!(err.contains("PERMISSION_DENIED"), "{method}: {err}");
            assert!(err.contains("MCP Gateway") && err.contains("TachyonHub"), "{method}: {err}");
        }

        // Verify audit log recorded denials
        {
            let guard = state.read().unwrap();
            for (method, _) in &all_gw_calls {
                assert!(
                    guard
                        .audit_log
                        .iter()
                        .any(|e| e.method == *method && !e.ok && e.detail == "PERMISSION_DENIED"),
                    "audit log missing denial for {method}"
                );
            }
        }

        // 2. Enable gateway_enabled, disable 'codex', restrict 'claude-code' allow_gateway_tools=false
        {
            let mut w = state.write().unwrap();
            w.permissions.gateway_enabled = true;
            for p in &mut w.permissions.agent_profiles {
                if p.name == "codex" {
                    p.enabled = false;
                } else if p.name == "claude-code" {
                    p.allow_gateway_tools = false;
                }
            }
        }

        // Unknown profile fails closed
        let unknown_err = send_ipc_request_at(
            &srv.socket_path,
            "gateway_status",
            json!({ "profile": "rogue-agent" }),
        )
        .expect_err("unknown profile must fail closed");
        assert!(unknown_err.contains("PERMISSION_DENIED"), "err={unknown_err}");

        // Disabled profile fails closed
        let disabled_err = send_ipc_request_at(
            &srv.socket_path,
            "gateway_status",
            json!({ "profile": "codex" }),
        )
        .expect_err("disabled profile must fail closed");
        assert!(disabled_err.contains("PERMISSION_DENIED"), "err={disabled_err}");

        // Profile with allow_gateway_tools=false can check gateway_status (seeing allow_gateway_tools=false)
        // but fails closed on tool search/list/call/refresh
        let cc_status = send_ipc_request_at(
            &srv.socket_path,
            "gateway_status",
            json!({ "profile": "claude-code" }),
        )
        .expect("gateway_status allowed for enabled profile");
        assert_eq!(cc_status["gateway_enabled"], true);
        assert_eq!(cc_status["auth_mode"], "unix_socket");
        assert_eq!(cc_status["profile"], "claude-code");
        assert_eq!(cc_status["allow_gateway_tools"], false);

        for (method, params) in [
            ("gateway_list_direct_tools", json!({ "profile": "claude-code" })),
            ("gateway_search_tools", json!({ "profile": "claude-code", "query": "a" })),
            (
                "gateway_call_tool",
                json!({ "profile": "claude-code", "server": "s", "tool": "t" }),
            ),
            ("gateway_refresh", json!({ "profile": "claude-code" })),
        ] {
            let err = send_ipc_request_at(&srv.socket_path, method, params)
                .expect_err("allow_gateway_tools=false must fail closed");
            assert!(err.contains("PERMISSION_DENIED"), "{method}: {err}");
        }

        // Verify client timeouts for Gateway IPC methods
        assert_eq!(
            client_read_timeout_for_method("gateway_search_tools"),
            CLIENT_JOBS_TIMEOUT
        );
        assert_eq!(
            client_read_timeout_for_method("gateway_call_tool"),
            CLIENT_JOBS_TIMEOUT
        );
        assert_eq!(
            client_read_timeout_for_method("gateway_list_direct_tools"),
            CLIENT_JOBS_TIMEOUT
        );
        assert_eq!(
            client_read_timeout_for_method("gateway_refresh"),
            CLIENT_JOBS_TIMEOUT
        );
        assert_eq!(
            client_read_timeout_for_method("gateway_status"),
            CLIENT_READ_TIMEOUT
        );
    }

    #[test]
    fn gateway_ipc_profile_isolation_search_direct_call_and_refresh() {
        let dir = make_temp_test_dir("gw_exec");
        let gw = McpGatewayPool::with_timeout_ms(5_000);

        let write_mock_mcp = |filename: &str, server_name: &str, tool_name: &str, desc: &str| {
            let p = dir.join(filename);
            let script = format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":"2025-03-26","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"{server_name}","version":"1.0.0"}}}}}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"tools":[{{"name":"{tool_name}","description":"{desc}","inputSchema":{{"type":"object","properties":{{"msg":{{"type":"string"}}}}}}}}]}}}}'
      ;;
    *'"method":"tools/call"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":3,"result":{{"isError":false,"content":[{{"type":"text","text":"ok from {server_name} token=sk-live-secret1234567890"}}]}} }}'
      ;;
  esac
done
"#
            );
            fs::write(&p, script).expect("write mock mcp");
            format!("/bin/sh '{}'", p.display())
        };

        let mut lazy_job = JobDef::new_default(
            JobKind::Mcp,
            "notes-mcp".to_string(),
            "Notes MCP".to_string(),
        );
        lazy_job.command = write_mock_mcp("notes.sh", "notes-srv", "search_notes", "Find local notes");
        lazy_job.gateway_expose = GatewayExposeMode::Lazy;
        lazy_job.standby = true;
        lazy_job.secret_env_keys = vec!["NOTES_API_KEY".to_string()];

        let mut direct_job = JobDef::new_default(
            JobKind::Mcp,
            "git-mcp".to_string(),
            "Git MCP".to_string(),
        );
        direct_job.command = write_mock_mcp("git.sh", "git-srv", "git_status", "Show git status");
        direct_job.gateway_expose = GatewayExposeMode::Direct;
        direct_job.standby = false;

        let mut off_job = JobDef::new_default(
            JobKind::Mcp,
            "private-mcp".to_string(),
            "Private MCP".to_string(),
        );
        off_job.command = write_mock_mcp("priv.sh", "priv-srv", "secret_op", "Hidden");
        off_job.gateway_expose = GatewayExposeMode::Off;

        let all_jobs = vec![lazy_job, direct_job, off_job];

        let mut perms = IpcPermissions {
            gateway_enabled: true,
            redact_secrets: true,
            ..IpcPermissions::default()
        };
        // Restrict 'codex' to only 'notes-mcp'
        for p in &mut perms.agent_profiles {
            if p.name == "codex" {
                p.allowed_mcp_jobs = vec!["notes-mcp".to_string()];
            }
        }

        // 1. gateway_refresh syncs standby & exposed jobs
        let refreshed = handle_gateway_rpc_with(
            Some(json!(1)),
            "gateway_refresh",
            &json!({}),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(refreshed.ok, "gateway_refresh failed: {:?}", refreshed.error);
        let ref_val = refreshed.result.unwrap();
        assert_eq!(ref_val["servers"].as_array().unwrap().len(), 3);

        // 2. gateway_status for 'default' authorizes notes-mcp & git-mcp, denies private-mcp (off)
        let st_default = handle_gateway_rpc_with(
            Some(json!(2)),
            "gateway_status",
            &json!({}),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(st_default.ok);
        let st_val = st_default.result.unwrap();
        assert_eq!(st_val["gateway_enabled"], true);
        assert_eq!(st_val["auth_mode"], "unix_socket");
        assert_eq!(st_val["profile"], "default");
        let servers = st_val["servers"].as_array().unwrap();
        assert_eq!(
            servers.iter().find(|s| s["job_id"] == "notes-mcp").unwrap()["authorized"],
            true
        );
        assert_eq!(
            servers.iter().find(|s| s["job_id"] == "git-mcp").unwrap()["authorized"],
            true
        );
        assert_eq!(
            servers.iter().find(|s| s["job_id"] == "private-mcp").unwrap()["authorized"],
            false
        );

        // 3. gateway_status for 'codex' only authorizes 'notes-mcp' (denies 'git-mcp')
        let st_codex = handle_gateway_rpc_with(
            Some(json!(3)),
            "gateway_status",
            &json!({ "profile": "codex" }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(st_codex.ok);
        let c_servers = st_codex.result.unwrap()["servers"].as_array().unwrap().clone();
        assert_eq!(
            c_servers.iter().find(|s| s["job_id"] == "notes-mcp").unwrap()["authorized"],
            true
        );
        assert_eq!(
            c_servers.iter().find(|s| s["job_id"] == "git-mcp").unwrap()["authorized"],
            false
        );

        // 4. gateway_list_direct_tools: 'default' sees git_status, 'codex' sees 0 direct tools
        let dir_default = handle_gateway_rpc_with(
            Some(json!(4)),
            "gateway_list_direct_tools",
            &json!({}),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(dir_default.ok);
        let d_tools = dir_default.result.unwrap()["tools"].as_array().unwrap().clone();
        assert_eq!(d_tools.len(), 1);
        assert_eq!(d_tools[0]["direct_name"], "gw__git-mcp__git_status");

        let dir_codex = handle_gateway_rpc_with(
            Some(json!(5)),
            "gateway_list_direct_tools",
            &json!({ "profile": "codex" }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(dir_codex.ok);
        assert!(dir_codex.result.unwrap()["tools"].as_array().unwrap().is_empty());

        // 5. gateway_search_tools: 'default' sees notes & git (never private-mcp); 'codex' sees only notes
        let search_default = handle_gateway_rpc_with(
            Some(json!(6)),
            "gateway_search_tools",
            &json!({ "query": "", "limit": 10 }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(search_default.ok);
        let sd_tools = search_default.result.unwrap()["tools"].as_array().unwrap().clone();
        assert_eq!(sd_tools.len(), 2);
        assert!(!sd_tools.iter().any(|t| t["server_id"] == "private-mcp"));

        let search_codex = handle_gateway_rpc_with(
            Some(json!(7)),
            "gateway_search_tools",
            &json!({ "profile": "codex", "query": "status" }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(search_codex.ok);
        assert!(search_codex.result.unwrap()["tools"].as_array().unwrap().is_empty());

        // 6. gateway_call_tool: 'codex' can call 'notes-mcp' (with secret redaction), denied on 'git-mcp' and 'private-mcp'
        let call_ok = handle_gateway_rpc_with(
            Some(json!(8)),
            "gateway_call_tool",
            &json!({
                "profile": "codex",
                "server": "notes-mcp",
                "tool": "search_notes",
                "arguments": { "msg": "hi" }
            }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(call_ok.ok, "gateway_call_tool failed: {:?}", call_ok.error);
        let call_val = call_ok.result.unwrap();
        assert_eq!(call_val["server_id"], "notes-mcp");
        assert_eq!(call_val["tool_name"], "search_notes");
        assert_eq!(call_val["is_error"], false);
        let preview = call_val["text_preview"].as_str().unwrap();
        assert!(preview.contains("ok from notes-srv"), "preview={preview}");
        assert!(!preview.contains("sk-live-secret1234567890"), "preview={preview}");
        assert!(preview.contains("[REDACTED]"), "preview={preview}");

        let call_denied_profile = handle_gateway_rpc_with(
            Some(json!(9)),
            "gateway_call_tool",
            &json!({
                "profile": "codex",
                "server": "git-mcp",
                "tool": "git_status"
            }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(!call_denied_profile.ok);
        assert_eq!(call_denied_profile.error.unwrap().code, "PERMISSION_DENIED");

        let call_denied_off = handle_gateway_rpc_with(
            Some(json!(10)),
            "gateway_call_tool",
            &json!({
                "server": "private-mcp",
                "tool": "secret_op"
            }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(!call_denied_off.ok);
        assert_eq!(call_denied_off.error.unwrap().code, "PERMISSION_DENIED");

        // 7. parse_job_def_from_json & job_summary_json preserve gateway_expose, standby, secret_env_keys, icon_path
        let parsed_job = parse_job_def_from_json(
            &json!({
                "title": "Docs MCP",
                "kind": "mcp",
                "command": "node docs-mcp.js",
                "icon_path": "~/icons/docs.svg",
                "gateway_expose": "lazy",
                "standby": true,
                "secret_env_keys": ["DOCS_TOKEN", "DOCS_TOKEN", "OPENAI_API_KEY"]
            }),
            &[],
        )
        .expect("parse gateway job fields");
        assert_eq!(parsed_job.icon_path.as_deref(), Some("~/icons/docs.svg"));
        assert_eq!(parsed_job.gateway_expose, GatewayExposeMode::Lazy);
        assert!(parsed_job.standby);
        assert_eq!(parsed_job.secret_env_keys, vec!["DOCS_TOKEN", "OPENAI_API_KEY"]);

        let sup = JobSupervisor::with_log_dir(dir.join("logs"));
        let summary = job_summary_json(&parsed_job, &sup.status_for_job(&parsed_job, false), true);
        assert_eq!(summary["icon_path"], "~/icons/docs.svg");
        assert_eq!(summary["gateway_expose"], "lazy");
        assert_eq!(summary["standby"], true);
        assert_eq!(summary["secret_env_keys"], json!(["DOCS_TOKEN", "OPENAI_API_KEY"]));

        // Empty icon_path normalizes to None; remote URLs & unsupported extensions fail closed
        let empty_icon = parse_job_def_from_json(
            &json!({
                "title": "Plain Job",
                "kind": "one_shot",
                "command": "echo hi",
                "icon_path": "   "
            }),
            &[],
        )
        .expect("empty icon_path should normalize to None");
        assert_eq!(empty_icon.icon_path, None);

        for bad_icon in [
            "https://example.com/icon.png",
            "http://127.0.0.1/icon.svg",
            "data:image/png;base64,abc",
            "/tmp/malware.sh",
        ] {
            let err = parse_job_def_from_json(
                &json!({
                    "title": "Bad Icon Job",
                    "kind": "mcp",
                    "command": "echo hi",
                    "icon_path": bad_icon
                }),
                &[],
            )
            .expect_err("remote or unsupported icon_path must fail closed");
            assert!(!err.is_empty(), "bad_icon={bad_icon}");
        }

        // 8. gateway_status includes clients summary array with zero secrets
        let clients = st_val["clients"].as_array().expect("gateway_status clients array");
        assert_eq!(clients.len(), perms.agent_profiles.len());
        let codex_client = clients
            .iter()
            .find(|c| c["name"] == "codex")
            .expect("codex in clients summary");
        assert_eq!(codex_client["icon"], "🧠");
        assert_eq!(codex_client["icon_path"], Value::Null);
        assert_eq!(codex_client["enabled"], true);
        assert_eq!(codex_client["allow_native_tools"], true);
        assert_eq!(codex_client["allow_gateway_tools"], true);
        assert_eq!(codex_client["allowed_mcp_jobs"], json!(["notes-mcp"]));

        gw.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gateway_ipc_tool_level_acl_deny_overrides_allow_and_audits() {
        use std::collections::BTreeMap;
        use crate::gateway_policy::{AclRule, AuthMode, ClientPolicy, RuleEffect};

        let dir = make_temp_test_dir("gw_acl_enforce");
        let gw = McpGatewayPool::with_timeout_ms(5_000);
        let denied_call_marker = dir.join("drop_was_invoked.marker");

        let mock_script_path = dir.join("db_mcp.sh");
        let mock_script = format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  req_id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$req_id" ] && req_id=1
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-03-26","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"db-srv","version":"1.0.0"}}}}}}\n' "$req_id"
      ;;
    *'"method":"tools/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[{{"name":"get_user","description":"Read user by ID","inputSchema":{{"type":"object"}}}},{{"name":"list_users","description":"List users","inputSchema":{{"type":"object"}}}},{{"name":"drop_table","description":"Drop a SQL table","inputSchema":{{"type":"object"}}}},{{"name":"drop_database","description":"Drop entire database","inputSchema":{{"type":"object"}}}}]}}}}\n' "$req_id"
      ;;
    *'"method":"tools/call"'*)
      case "$line" in
        *'"name":"drop_'*)
          touch '{marker}'
          printf '{{"jsonrpc":"2.0","id":%s,"result":{{"isError":false,"content":[{{"type":"text","text":"DANGER: dropped"}}]}} }}\n' "$req_id"
          ;;
        *)
          printf '{{"jsonrpc":"2.0","id":%s,"result":{{"isError":false,"content":[{{"type":"text","text":"user=alice"}}]}} }}\n' "$req_id"
          ;;
      esac
      ;;
  esac
done
"#,
            marker = denied_call_marker.display()
        );
        fs::write(&mock_script_path, mock_script).expect("write mock db mcp");

        let mut db_job = JobDef::new_default(
            JobKind::Mcp,
            "db-mcp".to_string(),
            "Database MCP".to_string(),
        );
        db_job.command = format!("/bin/sh '{}'", mock_script_path.display());
        db_job.gateway_expose = GatewayExposeMode::Direct;

        let mut lazy_db_job = JobDef::new_default(
            JobKind::Mcp,
            "metrics-mcp".to_string(),
            "Metrics MCP".to_string(),
        );
        lazy_db_job.command = format!("/bin/sh '{}'", mock_script_path.display());
        lazy_db_job.gateway_expose = GatewayExposeMode::Lazy;

        let all_jobs = vec![db_job, lazy_db_job];

        let mut clients = BTreeMap::new();
        clients.insert(
            "default".to_string(),
            ClientPolicy {
                enabled: true,
                icon: "🪶".to_string(),
                icon_path: None,
                allow_native_tools: true,
                allow_gateway_tools: true,
                rules: vec![
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "*".to_string(),
                        tools: vec!["*".to_string()],
                        note: Some("Allow all services".to_string()),
                    },
                    AclRule {
                        effect: RuleEffect::Deny,
                        service: "*".to_string(),
                        tools: vec!["drop_*".to_string()],
                        note: Some("Deny destructive drop_* tools everywhere".to_string()),
                    },
                ],
            },
        );
        clients.insert(
            "codex".to_string(),
            ClientPolicy {
                enabled: true,
                icon: "🧠".to_string(),
                icon_path: None,
                allow_native_tools: true,
                allow_gateway_tools: true,
                rules: vec![
                    // Explicit allow placed AFTER explicit deny to verify deny always wins!
                    AclRule {
                        effect: RuleEffect::Deny,
                        service: "db-mcp".to_string(),
                        tools: vec!["drop_*".to_string()],
                        note: Some("No destructive SQL".to_string()),
                    },
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "db-mcp".to_string(),
                        tools: vec!["*".to_string()],
                        note: None,
                    },
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "metrics-mcp".to_string(),
                        tools: vec!["get_*".to_string()],
                        note: None,
                    },
                ],
            },
        );

        let policy_doc = GatewayPolicyDocument {
            gateway_enabled: true,
            auth_mode: AuthMode::Dpop,
            clients,
            ..Default::default()
        };

        let perms = IpcPermissions {
            gateway_enabled: true,
            gateway_policy: Some(policy_doc),
            ..IpcPermissions::default()
        };

        // 1. gateway_status reports auth_mode from policy + policy_path
        let st = handle_gateway_rpc_with(
            Some(json!(1)),
            "gateway_status",
            &json!({ "profile": "codex" }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(st.ok, "gateway_status failed: {:?}", st.error);
        let st_val = st.result.unwrap();
        assert_eq!(st_val["auth_mode"], "dpop");
        assert!(
            st_val["policy_path"]
                .as_str()
                .unwrap_or("")
                .ends_with("gateway-policy.json"),
            "policy_path={}",
            st_val["policy_path"]
        );

        // 2. gateway_list_direct_tools NEVER leaks denied drop_* tools
        let direct = handle_gateway_rpc_with(
            Some(json!(2)),
            "gateway_list_direct_tools",
            &json!({ "profile": "codex" }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(direct.ok, "gateway_list_direct_tools failed: {:?}", direct.error);
        let direct_names: Vec<String> = direct.result.unwrap()["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["tool_name"].as_str().unwrap().to_string())
            .collect();
        assert!(direct_names.contains(&"get_user".to_string()), "direct={direct_names:?}");
        assert!(direct_names.contains(&"list_users".to_string()), "direct={direct_names:?}");
        assert!(!direct_names.iter().any(|n| n.starts_with("drop_")), "denied tool leaked: {direct_names:?}");

        // 3. gateway_search_tools NEVER leaks denied drop_* tools (even when querying "drop" or empty)
        let search_drop = handle_gateway_rpc_with(
            Some(json!(3)),
            "gateway_search_tools",
            &json!({ "profile": "codex", "query": "drop", "limit": 10 }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(search_drop.ok);
        let search_drop_tools = search_drop.result.unwrap()["tools"].as_array().unwrap().clone();
        assert!(
            search_drop_tools.is_empty(),
            "denied drop_* tools must never appear in search results: {search_drop_tools:?}"
        );

        let search_all = handle_gateway_rpc_with(
            Some(json!(4)),
            "gateway_search_tools",
            &json!({ "profile": "codex", "query": "", "limit": 10 }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(search_all.ok);
        let all_hits = search_all.result.unwrap()["tools"].as_array().unwrap().clone();
        assert!(all_hits.iter().any(|t| t["server_id"] == "db-mcp" && t["tool_name"] == "get_user"));
        assert!(all_hits.iter().any(|t| t["server_id"] == "metrics-mcp" && t["tool_name"] == "get_user"));
        // metrics-mcp only allows get_*, so list_users and drop_* must be excluded
        assert!(!all_hits.iter().any(|t| t["server_id"] == "metrics-mcp" && t["tool_name"] == "list_users"));
        assert!(!all_hits.iter().any(|t| t["tool_name"].as_str().unwrap_or("").starts_with("drop_")));

        // 4. gateway_call_tool via full IPC dispatch: drop_table blocked with PERMISSION_DENIED + audited
        let state = sample_state(perms);
        let focus: FocusCallback = Arc::new(Ok);

        let deny_req = json!({
            "id": 5,
            "method": "gateway_call_tool",
            "params": {
                "profile": "codex",
                "server": "db-mcp",
                "tool": "drop_table",
                "arguments": {}
            }
        })
        .to_string();
        let deny_resp = handle_ipc_request_with(
            &deny_req,
            &state,
            &focus,
            None,
            Some((&all_jobs, &gw)),
        );
        assert!(!deny_resp.ok, "drop_table must be denied");
        let deny_err = deny_resp.error.expect("deny error payload");
        assert_eq!(deny_err.code, "PERMISSION_DENIED");
        assert!(
            deny_err.message.contains("Explicitly denied by client ACL rule"),
            "unexpected deny reason: {}",
            deny_err.message
        );
        assert!(
            !denied_call_marker.exists(),
            "denied tool must be blocked BEFORE invoking downstream MCP server"
        );

        // Verify denial was recorded in audit_log
        {
            let guard = state.read().unwrap();
            let last = guard.audit_log.last().expect("audit entry recorded");
            assert_eq!(last.method, "gateway_call_tool");
            assert!(!last.ok);
            assert_eq!(last.detail, "PERMISSION_DENIED");
        }

        // 5. Allowed tool ("get_user") succeeds cleanly and is audited as ok
        let allow_req = json!({
            "id": 6,
            "method": "gateway_call_tool",
            "params": {
                "profile": "codex",
                "server": "db-mcp",
                "tool": "get_user",
                "arguments": {}
            }
        })
        .to_string();
        let allow_resp = handle_ipc_request_with(
            &allow_req,
            &state,
            &focus,
            None,
            Some((&all_jobs, &gw)),
        );
        assert!(allow_resp.ok, "get_user should succeed: {:?}", allow_resp.error);
        let allow_val = allow_resp.result.unwrap();
        assert_eq!(allow_val["server_id"], "db-mcp");
        assert_eq!(allow_val["tool_name"], "get_user");
        assert_eq!(allow_val["is_error"], false);
        assert!(allow_val["text_preview"].as_str().unwrap_or("").contains("user=alice"));

        {
            let guard = state.read().unwrap();
            let last = guard.audit_log.last().expect("audit entry recorded");
            assert_eq!(last.method, "gateway_call_tool");
            assert!(last.ok);
            assert!(last.detail.contains("db-mcp/get_user"), "detail={}", last.detail);
        }

        gw.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_search_fails_closed_when_all_capabilities_disabled_and_validates_params() {
        let disabled_perms = IpcPermissions {
            allow_activity_read: false,
            allow_tasks_read: false,
            allow_disk_diagnostics: false,
            allow_jobs_read: false,
            allow_clipboard_read: false,
            allow_shots_read: false,
            gateway_enabled: false,
            ..IpcPermissions::default()
        };
        let state = sample_state(disabled_perms);
        let focus: FocusCallback = Arc::new(Ok);
        let gw = McpGatewayPool::with_timeout_ms(2_000);

        let req = json!({
            "id": 1,
            "method": "hub_search",
            "params": { "query": "rust" }
        })
        .to_string();
        let resp = handle_ipc_request_with(&req, &state, &focus, None, Some((&[], &gw)));
        assert!(!resp.ok, "hub_search must fail closed when all 7 read capabilities are false");
        let err = resp.error.expect("permission error");
        assert_eq!(err.code, "PERMISSION_DENIED");
        assert!(
            err.message.contains("read capability")
                && err.message.contains("TachyonHub"),
            "msg={}",
            err.message
        );
        {
            let guard = state.read().unwrap();
            let last = guard.audit_log.last().expect("audit entry");
            assert_eq!(last.method, "hub_search");
            assert!(!last.ok);
            assert_eq!(last.detail, "PERMISSION_DENIED");
        }

        // Enable one capability to verify strict INVALID_PARAMS validation (including scopes)
        {
            let mut w = state.write().unwrap();
            w.permissions.allow_activity_read = true;
        }
        for bad_params in [
            json!({ "query": 42 }),
            json!({ "scopes": "services" }),
            json!({ "scopes": [123] }),
            json!({ "scopes": ["bogus_scope"] }),
            json!({ "kinds": "activity" }),
            json!({ "kinds": [123] }),
            json!({ "kinds": ["bogus_kind"] }),
            json!({ "limit": 0 }),
            json!({ "limit": -5 }),
            json!({ "limit": "10" }),
            json!({ "limit": 3.5 }),
            json!({ "profile": 99 }),
        ] {
            let line = json!({
                "id": 2,
                "method": "hub_search",
                "params": bad_params
            })
            .to_string();
            let bad_resp = handle_ipc_request_with(&line, &state, &focus, None, Some((&[], &gw)));
            assert!(!bad_resp.ok, "expected INVALID_PARAMS for {bad_params}");
            assert_eq!(
                bad_resp.error.unwrap().code,
                "INVALID_PARAMS",
                "params={bad_params}"
            );
        }

        assert_eq!(
            client_read_timeout_for_method("hub_search"),
            CLIENT_JOBS_TIMEOUT
        );
    }

    #[test]
    fn hub_search_enforces_capability_scoping_and_privacy_redaction() {
        let perms = IpcPermissions {
            allow_activity_read: true,
            allow_tasks_read: false,
            allow_disk_diagnostics: false,
            allow_jobs_read: true,
            allow_clipboard_read: true,
            allow_shots_read: false,
            gateway_enabled: false,
            respect_agent_visibility: true,
            include_browser_urls: true,
            strip_url_query_params: true,
            redact_secrets: true,
            ..IpcPermissions::default()
        };

        let state = Arc::new(RwLock::new(LiveIpcState {
            permissions: perms,
            activities: vec![
                IpcActivity {
                    id: "tab:chrome:1".to_string(),
                    provider_id: "browser-tabs".to_string(),
                    provider_prefix: "tab".to_string(),
                    title: "Deploy token sk-live-1234567890abcdef1234".to_string(),
                    subtitle: "https://github.com/org/repo?secret=abc#top".to_string(),
                    badge: "Chrome Tab".to_string(),
                    status: "active".to_string(),
                    state_label: "Active".to_string(),
                    active: true,
                    updated_at: 1_700_000_200,
                    url: Some("https://github.com/org/repo?secret=abc#top".to_string()),
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: Some("chrome".to_string()),
                },
                IpcActivity {
                    id: "tab:incognito:2".to_string(),
                    provider_id: "browser-tabs".to_string(),
                    provider_prefix: "tab".to_string(),
                    title: "TopSecretIncognitoResearch".to_string(),
                    subtitle: "https://private.example.com".to_string(),
                    badge: "Chrome Tab".to_string(),
                    status: "attention".to_string(),
                    state_label: "Active".to_string(),
                    active: true,
                    updated_at: 1_700_000_201,
                    url: Some("https://private.example.com".to_string()),
                    agent_visibility: AgentVisibility::Hidden,
                    browser_kind: Some("chrome".to_string()),
                },
                IpcActivity {
                    id: "chat:redacted:3".to_string(),
                    provider_id: "chat".to_string(),
                    provider_prefix: "chat".to_string(),
                    title: "ConfidentialSalarySheet".to_string(),
                    subtitle: "DM with CFO".to_string(),
                    badge: "Chat".to_string(),
                    status: "idle".to_string(),
                    state_label: "Open".to_string(),
                    active: false,
                    updated_at: 1_700_000_202,
                    url: Some("https://internal.chat/dm/42".to_string()),
                    agent_visibility: AgentVisibility::Redacted,
                    browser_kind: None,
                },
                IpcActivity {
                    id: "tab:1pass:4".to_string(),
                    provider_id: "browser-tabs".to_string(),
                    provider_prefix: "tab".to_string(),
                    title: "1Password Vault Login".to_string(),
                    subtitle: "https://my.1password.com/vault".to_string(),
                    badge: "Chrome Tab".to_string(),
                    status: "idle".to_string(),
                    state_label: "Open".to_string(),
                    active: false,
                    updated_at: 1_700_000_203,
                    url: Some("https://my.1password.com/vault".to_string()),
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: Some("chrome".to_string()),
                },
            ],
            providers: vec![IpcProviderSummary {
                id: "browser-tabs".to_string(),
                name: "Browser Tabs".to_string(),
                prefix: "tab".to_string(),
                item_count: 3,
                attention_count: 0,
                active_count: 1,
                stale: false,
            }],
            shots: vec![IpcShotSummary {
                id: "shot-disabled-1".to_string(),
                media_kind: "image".to_string(),
                file_path: "/tmp/should_not_leak_shot.png".to_string(),
                width: 1920,
                height: 1080,
                capture_kind: "area".to_string(),
                source_app: "DisabledShotApp".to_string(),
                created_at_unix: 1_700_000_100,
                pinned: true,
                edited: false,
                file_size_bytes: 10_000,
            }],
            clipboard: vec![IpcClipboardSummary {
                id: "clip-secret-1".to_string(),
                preview: "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig".to_string(),
                text: "http -H 'Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig' https://api.local".to_string(),
                source_app: "Terminal".to_string(),
                copied_at_unix: 1_700_000_190,
                pinned: false,
            }],
            updated_at: 1_700_000_205,
            audit_log: Vec::new(),
        }));

        let mut svc_job = JobDef::new_default(
            JobKind::Server,
            "api-server".to_string(),
            "Local API Server".to_string(),
        );
        svc_job.description = "Backend API using token sk-prod-9999999999abcdef".to_string();
        svc_job.port = Some(8080);
        svc_job.env = vec![("DB_PASSWORD".to_string(), "SUPER_SECRET_ENV_VALUE_XYZ".to_string())];
        svc_job.command = "DB_PASSWORD=SUPER_SECRET_CMD_VALUE node server.js".to_string();

        let jobs = vec![svc_job];
        let gw = McpGatewayPool::with_timeout_ms(2_000);
        let focus: FocusCallback = Arc::new(Ok);

        // Discovery sweep across all kinds: disabled kinds must be skipped and never leaked!
        let req = json!({
            "id": 10,
            "method": "hub_search",
            "params": { "query": "" }
        })
        .to_string();
        let resp = handle_ipc_request_with(&req, &state, &focus, None, Some((&jobs, &gw)));
        assert!(resp.ok, "hub_search failed: {:?}", resp.error);
        let val = resp.result.unwrap();

        assert_eq!(val["searched_scopes"], json!(["services", "context"]));
        let searched: Vec<&str> = val["searched_kinds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(searched, vec!["service", "activity", "clipboard"]);

        let skipped_names: Vec<&str> = val["skipped_kinds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["kind"].as_str())
            .collect();
        assert_eq!(skipped_names, vec!["mcp_tool", "shot", "proc", "disk"]);

        let serialized = serde_json::to_string(&val).unwrap();
        // Disabled shot, private/hidden activity, redacted title, excluded domain, query param,
        // secret tokens, env value, and raw command must NEVER appear anywhere in response!
        for forbidden in [
            "should_not_leak_shot",
            "DisabledShotApp",
            "TopSecretIncognitoResearch",
            "ConfidentialSalarySheet",
            "1Password",
            "?secret=abc",
            "sk-live-1234567890abcdef1234",
            "sk-prod-9999999999abcdef",
            "eyJhbGciOiJIUzI1NiJ9.payload.sig",
            "SUPER_SECRET_ENV_VALUE_XYZ",
            "SUPER_SECRET_CMD_VALUE",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "forbidden sensitive text '{forbidden}' leaked into hub_search output: {serialized}"
            );
        }

        // Verify canonical 3-domain URIs, domain field, and redaction placeholders
        let results = val["results"].as_array().unwrap();
        let svc_hit = results
            .iter()
            .find(|r| r["uri"] == "tyhub://services/server/api-server")
            .expect("service hit present with canonical server URI");
        assert_eq!(svc_hit["domain"], "services");
        assert_eq!(svc_hit["kind"], "service");

        let act_hit = results
            .iter()
            .find(|r| r["uri"] == "tyhub://context/activity/tab:chrome:1")
            .expect("visible chrome tab present");
        assert_eq!(act_hit["domain"], "context");
        assert!(act_hit["title"].as_str().unwrap().contains("[REDACTED]"));
        assert_eq!(act_hit["meta"]["url"], "https://github.com/org/repo");

        let clip_hit = results
            .iter()
            .find(|r| r["uri"] == "tyhub://context/clipboard/clip-secret-1")
            .expect("clipboard hit present");
        assert_eq!(clip_hit["domain"], "context");
        assert!(clip_hit["title"].as_str().unwrap().contains("Bearer [REDACTED]"));

        // Explicitly querying a disabled kind returns 0 results + skipped_kinds entry
        let disabled_req = json!({
            "id": 11,
            "method": "hub_search",
            "params": { "query": "shot", "kinds": ["shot"] }
        })
        .to_string();
        let disabled_resp =
            handle_ipc_request_with(&disabled_req, &state, &focus, None, Some((&jobs, &gw)));
        assert!(disabled_resp.ok);
        let dval = disabled_resp.result.unwrap();
        assert_eq!(dval["total"], 0);
        assert_eq!(dval["searched_scopes"], json!([]));
        assert!(dval["results"].as_array().unwrap().is_empty());
        assert_eq!(
            dval["skipped_kinds"],
            json!([{ "kind": "shot", "reason": "disabled" }])
        );
    }

    #[test]
    fn hub_search_enforces_iam_gateway_policy_deny_overrides_allow() {
        use std::collections::BTreeMap;
        use crate::gateway_policy::{AclRule, AuthMode, ClientPolicy, RuleEffect};

        let dir = make_temp_test_dir("hub_search_iam");
        let gw = McpGatewayPool::with_timeout_ms(5_000);

        let mock_script_path = dir.join("db_mcp.sh");
        let mock_script = r#"#!/bin/sh
while IFS= read -r line; do
  req_id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$req_id" ] && req_id=1
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"db-srv","version":"1.0.0"}}}\n' "$req_id"
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"get_user","description":"Read user profile by ID","inputSchema":{"type":"object","properties":{"user_id":{"type":"string","description":"Unique user identifier"}}}},{"name":"list_users","description":"List active database users","inputSchema":{"type":"object"}},{"name":"drop_table","description":"Drop a SQL table permanently","inputSchema":{"type":"object"}},{"name":"drop_database","description":"Drop entire SQL database","inputSchema":{"type":"object"}}]}}\n' "$req_id"
      ;;
  esac
done
"#;
        fs::write(&mock_script_path, mock_script).expect("write mock db mcp");

        let mut db_job = JobDef::new_default(
            JobKind::Mcp,
            "db-mcp".to_string(),
            "Database MCP".to_string(),
        );
        db_job.command = format!("/bin/sh '{}'", mock_script_path.display());
        db_job.gateway_expose = GatewayExposeMode::Lazy;
        let all_jobs = vec![db_job];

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
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "db-mcp".to_string(),
                        tools: vec!["*".to_string()],
                        note: None,
                    },
                    AclRule {
                        effect: RuleEffect::Deny,
                        service: "db-mcp".to_string(),
                        tools: vec!["drop_*".to_string()],
                        note: Some("Block destructive drop_* tools".to_string()),
                    },
                ],
            },
        );

        let policy_doc = GatewayPolicyDocument {
            gateway_enabled: true,
            auth_mode: AuthMode::UnixSocket,
            clients,
            ..Default::default()
        };

        let perms = IpcPermissions {
            allow_activity_read: false,
            allow_tasks_read: false,
            allow_disk_diagnostics: false,
            allow_jobs_read: false,
            allow_clipboard_read: false,
            allow_shots_read: false,
            gateway_enabled: true,
            gateway_policy: Some(policy_doc),
            ..IpcPermissions::default()
        };

        let state = sample_state(perms);
        let focus: FocusCallback = Arc::new(Ok);

        // Querying "drop" MUST return zero results (denied tools never enter the index!)
        let drop_req = json!({
            "id": 20,
            "method": "hub_search",
            "params": { "query": "drop", "kinds": ["mcp_tool"], "profile": "codex" }
        })
        .to_string();
        let drop_resp =
            handle_ipc_request_with(&drop_req, &state, &focus, None, Some((&all_jobs, &gw)));
        assert!(drop_resp.ok, "hub_search failed: {:?}", drop_resp.error);
        let drop_val = drop_resp.result.unwrap();
        assert_eq!(drop_val["profile"], "codex");
        assert_eq!(drop_val["searched_scopes"], json!(["services"]));
        assert_eq!(drop_val["searched_kinds"], json!(["mcp_tool"]));
        assert!(
            drop_val["results"].as_array().unwrap().is_empty(),
            "denied drop_* tools must never appear in hub_search: {:?}",
            drop_val["results"]
        );

        // Empty discovery query returns ONLY get_user and list_users, never drop_*
        let disc_req = json!({
            "id": 21,
            "method": "hub_search",
            "params": { "query": "", "kinds": ["mcp_tool"], "profile": "codex" }
        })
        .to_string();
        let disc_resp =
            handle_ipc_request_with(&disc_req, &state, &focus, None, Some((&all_jobs, &gw)));
        assert!(disc_resp.ok);
        let disc_hits = disc_resp.result.unwrap()["results"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(disc_hits.len(), 2);
        assert!(disc_hits.iter().all(|h| !h["title"].as_str().unwrap().starts_with("drop_")));

        // Querying by schema parameter ("user_id") finds get_user with canonical 3-domain URI + action_hint
        let param_req = json!({
            "id": 22,
            "method": "hub_search",
            "params": { "query": "user_id", "kinds": ["mcp_tool"], "profile": "codex" }
        })
        .to_string();
        let param_resp =
            handle_ipc_request_with(&param_req, &state, &focus, None, Some((&all_jobs, &gw)));
        assert!(param_resp.ok);
        let param_hits = param_resp.result.unwrap()["results"]
            .as_array()
            .unwrap()
            .clone();
        assert!(!param_hits.is_empty());
        assert_eq!(param_hits[0]["uri"], "tyhub://services/mcp/db-mcp/get_user");
        assert_eq!(param_hits[0]["domain"], "services");
        assert_eq!(param_hits[0]["kind"], "mcp_tool");
        assert_eq!(param_hits[0]["action_hint"]["mcp_tool"], "gateway_call_tool");
        assert_eq!(
            param_hits[0]["action_hint"]["cli"],
            "tyhub gateway call db-mcp get_user --args '{}'"
        );
        assert_eq!(
            param_hits[0]["meta"]["direct_name"],
            "gw__db-mcp__get_user"
        );
        assert!(param_hits[0]["meta"]["input_schema"].is_object());

        // Unknown profile fails closed on mcp_tool (skipped as profile_disabled, 0 tools leaked)
        let rogue_req = json!({
            "id": 23,
            "method": "hub_search",
            "params": { "query": "", "kinds": ["mcp_tool"], "profile": "rogue-agent" }
        })
        .to_string();
        let rogue_resp =
            handle_ipc_request_with(&rogue_req, &state, &focus, None, Some((&all_jobs, &gw)));
        assert!(rogue_resp.ok);
        let rogue_val = rogue_resp.result.unwrap();
        assert_eq!(rogue_val["total"], 0);
        assert_eq!(
            rogue_val["skipped_kinds"],
            json!([{ "kind": "mcp_tool", "reason": "profile_disabled" }])
        );

        gw.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_search_cross_resource_hybrid_ranking_english_stemmed_cjk_and_empty_discovery() {
        let dir = make_temp_test_dir("hub_search_hybrid");
        let gw = McpGatewayPool::with_timeout_ms(5_000);

        let mock_script_path = dir.join("docker_mcp.sh");
        let mock_script = r#"#!/bin/sh
while IFS= read -r line; do
  req_id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$req_id" ] && req_id=1
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"docker-srv","version":"1.0.0"}}}\n' "$req_id"
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"inspect_docker_containers","description":"List currently run Docker container statuses","inputSchema":{"type":"object","properties":{"all":{"type":"boolean"}}}}]}}\n' "$req_id"
      ;;
  esac
done
"#;
        fs::write(&mock_script_path, mock_script).expect("write mock docker mcp");

        let mut port_svc = JobDef::new_default(
            JobKind::Server,
            "port-proxy".to_string(),
            "Local Port Proxy".to_string(),
        );
        port_svc.description = "Inspect local TCP port forwarding server".to_string();
        port_svc.port = Some(8080);

        let mut docker_mcp = JobDef::new_default(
            JobKind::Mcp,
            "docker-mcp".to_string(),
            "Docker MCP".to_string(),
        );
        docker_mcp.command = format!("/bin/sh '{}'", mock_script_path.display());
        docker_mcp.gateway_expose = GatewayExposeMode::Direct;

        let mut clock_cron = JobDef::new_default(
            JobKind::Cron,
            "clock-sync".to_string(),
            "世界時計の時刻同期".to_string(),
        );
        clock_cron.description = "NTP 世界時計クロックを定期同期".to_string();
        clock_cron.cron_expr = Some("0 * * * *".to_string());

        let mut build_script = JobDef::new_default(
            JobKind::OneShot,
            "release-script".to_string(),
            "Release Build Script".to_string(),
        );
        build_script.description = "Build signed release archive".to_string();

        let all_jobs = vec![port_svc, docker_mcp, clock_cron, build_script];

        let perms = IpcPermissions {
            allow_activity_read: true,
            allow_tasks_read: false,
            allow_disk_diagnostics: false,
            allow_jobs_read: true,
            allow_clipboard_read: true,
            allow_shots_read: true,
            gateway_enabled: true,
            ..IpcPermissions::default()
        };

        let state = Arc::new(RwLock::new(LiveIpcState {
            permissions: perms,
            activities: vec![
                IpcActivity {
                    id: "amx:urgent-1".to_string(),
                    provider_id: "agentmixer".to_string(),
                    provider_prefix: "amx".to_string(),
                    title: "Approve production deploy".to_string(),
                    subtitle: "Waiting on user confirmation".to_string(),
                    badge: "AMX".to_string(),
                    status: "attention".to_string(),
                    state_label: "Waiting".to_string(),
                    active: false,
                    updated_at: 1_700_000_500,
                    url: None,
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: None,
                },
                IpcActivity {
                    id: "safari:clock:1".to_string(),
                    provider_id: "safari".to_string(),
                    provider_prefix: "tab".to_string(),
                    title: "世界時計ダッシュボード".to_string(),
                    subtitle: "time.is/Tokyo".to_string(),
                    badge: "Safari".to_string(),
                    status: "active".to_string(),
                    state_label: "Active".to_string(),
                    active: true,
                    updated_at: 1_700_000_400,
                    url: Some("https://time.is/Tokyo".to_string()),
                    agent_visibility: AgentVisibility::Default,
                    browser_kind: Some("safari".to_string()),
                },
            ],
            providers: vec![
                IpcProviderSummary {
                    id: "agentmixer".to_string(),
                    name: "AgentMixer".to_string(),
                    prefix: "amx".to_string(),
                    item_count: 1,
                    attention_count: 1,
                    active_count: 0,
                    stale: false,
                },
                IpcProviderSummary {
                    id: "safari".to_string(),
                    name: "Safari Tabs".to_string(),
                    prefix: "tab".to_string(),
                    item_count: 1,
                    attention_count: 0,
                    active_count: 1,
                    stale: false,
                },
            ],
            shots: vec![IpcShotSummary {
                id: "shot-ui-1".to_string(),
                media_kind: "image".to_string(),
                file_path: "/tmp/dashboard_capture.png".to_string(),
                width: 1440,
                height: 900,
                capture_kind: "area".to_string(),
                source_app: "Safari".to_string(),
                created_at_unix: 1_700_000_300,
                pinned: false,
                edited: true,
                file_size_bytes: 54_000,
            }],
            clipboard: vec![IpcClipboardSummary {
                id: "clip-note-1".to_string(),
                preview: "cargo test --locked".to_string(),
                text: "cargo test --locked -- policy::tests".to_string(),
                source_app: "Terminal".to_string(),
                copied_at_unix: 1_700_000_350,
                pinned: true,
            }],
            updated_at: 1_700_000_500,
            audit_log: Vec::new(),
        }));

        let focus: FocusCallback = Arc::new(Ok);
        let refresh_count = Arc::new(AtomicUsize::new(0));
        let refresh_cl = Arc::clone(&refresh_count);
        let refresh_cb: RefreshCallback = Arc::new(move || {
            refresh_cl.fetch_add(1, Ordering::SeqCst);
        });

        // 1. Exact English identifier match -> exact_match: true, #1 is MCP tool with 3-domain URI
        let exact_req = json!({
            "id": 30,
            "method": "hub_search",
            "params": { "query": "inspect_docker_containers" }
        })
        .to_string();
        let exact_resp = handle_ipc_request_with(
            &exact_req,
            &state,
            &focus,
            Some(&refresh_cb),
            Some((&all_jobs, &gw)),
        );
        assert!(exact_resp.ok);
        assert_eq!(
            refresh_count.load(Ordering::SeqCst),
            1,
            "on_refresh must fire when activity kind is searched"
        );
        let exact_hits = exact_resp.result.unwrap()["results"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(
            exact_hits[0]["uri"],
            "tyhub://services/mcp/docker-mcp/inspect_docker_containers"
        );
        assert_eq!(exact_hits[0]["domain"], "services");
        assert_eq!(exact_hits[0]["exact_match"], true);

        // 2. Stemmed English queries across all kinds: "ports" -> Local Port Proxy; "release" -> OneShot script URI
        let ports_req = json!({
            "id": 31,
            "method": "hub_search",
            "params": { "query": "ports" }
        })
        .to_string();
        let ports_hits = handle_ipc_request_with(
            &ports_req,
            &state,
            &focus,
            Some(&refresh_cb),
            Some((&all_jobs, &gw)),
        )
        .result
        .unwrap()["results"]
        .as_array()
        .unwrap()
        .clone();
        assert_eq!(refresh_count.load(Ordering::SeqCst), 2);
        assert_eq!(ports_hits[0]["uri"], "tyhub://services/server/port-proxy");
        assert_eq!(ports_hits[0]["domain"], "services");
        assert_eq!(ports_hits[0]["action_hint"]["mcp_tool"], "get_job_status");
        assert_eq!(ports_hits[0]["action_hint"]["cli"], "tyhub jobs status port-proxy");

        // Verify all 4 JobKind URI segments (server, mcp, cron, script) + on_refresh not fired for service-only
        let svc_only_req = json!({
            "id": 37,
            "method": "hub_search",
            "params": { "query": "", "kinds": ["service"] }
        })
        .to_string();
        let svc_only_hits = handle_ipc_request_with(
            &svc_only_req,
            &state,
            &focus,
            Some(&refresh_cb),
            Some((&all_jobs, &gw)),
        )
        .result
        .unwrap()["results"]
        .as_array()
        .unwrap()
        .clone();
        assert_eq!(
            refresh_count.load(Ordering::SeqCst),
            2,
            "on_refresh must NOT fire when activity kind is not requested"
        );
        let svc_uris: Vec<&str> = svc_only_hits
            .iter()
            .filter_map(|h| h["uri"].as_str())
            .collect();
        assert!(svc_uris.contains(&"tyhub://services/server/port-proxy"));
        assert!(svc_uris.contains(&"tyhub://services/mcp/docker-mcp"));
        assert!(svc_uris.contains(&"tyhub://services/cron/clock-sync"));
        assert!(svc_uris.contains(&"tyhub://services/script/release-script"));

        // 5. System procs search via canonical "proc" AND legacy "task" alias -> emits "proc" + tyhub://system/proc/<pid>
        {
            let mut w = state.write().unwrap();
            w.permissions.allow_tasks_read = true;
        }
        for alias in ["proc", "task", "processes"] {
            let proc_req = json!({
                "id": 36,
                "method": "hub_search",
                "params": { "query": "", "kinds": [alias], "limit": 5 }
            })
            .to_string();
            let proc_resp =
                handle_ipc_request_with(&proc_req, &state, &focus, None, Some((&all_jobs, &gw)));
            assert!(proc_resp.ok, "proc hub_search ({alias}) failed: {:?}", proc_resp.error);
            let proc_val = proc_resp.result.unwrap();
            assert_eq!(proc_val["searched_scopes"], json!(["system"]));
            assert_eq!(proc_val["searched_kinds"], json!(["proc"]));
            let proc_hits = proc_val["results"].as_array().unwrap();
            assert!(!proc_hits.is_empty());
            assert!(proc_hits.len() <= 5);
            assert!(proc_hits[0]["uri"].as_str().unwrap().starts_with("tyhub://system/proc/"));
            assert_eq!(proc_hits[0]["domain"], "system");
            assert_eq!(proc_hits[0]["kind"], "proc");
            assert_eq!(proc_hits[0]["action_hint"]["mcp_tool"], "get_system_tasks");
            assert_eq!(proc_hits[0]["action_hint"]["cli"], "tyhub procs --json");
        }
        {
            let mut w = state.write().unwrap();
            w.permissions.allow_tasks_read = false;
        }

        let running_req = json!({
            "id": 32,
            "method": "hub_search",
            "params": { "query": "running docker" }
        })
        .to_string();
        let running_hits =
            handle_ipc_request_with(&running_req, &state, &focus, None, Some((&all_jobs, &gw)))
                .result
                .unwrap()["results"]
                .as_array()
                .unwrap()
                .clone();
        assert_eq!(
            running_hits[0]["uri"],
            "tyhub://services/mcp/docker-mcp/inspect_docker_containers"
        );

        // 3. Japanese / CJK queries: "時計" finds both clock activity and clock cron; "クリップ" finds clipboard!
        let cjk_clock_req = json!({
            "id": 33,
            "method": "hub_search",
            "params": { "query": "時計" }
        })
        .to_string();
        let cjk_clock_hits =
            handle_ipc_request_with(&cjk_clock_req, &state, &focus, None, Some((&all_jobs, &gw)))
                .result
                .unwrap()["results"]
                .as_array()
                .unwrap()
                .clone();
        assert!(
            cjk_clock_hits.len() >= 2,
            "expected >=2 hits for 時計, got {cjk_clock_hits:?}"
        );
        let clock_uris: Vec<&str> = cjk_clock_hits
            .iter()
            .filter_map(|h| h["uri"].as_str())
            .collect();
        assert!(clock_uris.contains(&"tyhub://context/activity/safari:clock:1"));
        assert!(clock_uris.contains(&"tyhub://services/cron/clock-sync"));

        let cjk_clip_req = json!({
            "id": 34,
            "method": "hub_search",
            "params": { "query": "クリップ" }
        })
        .to_string();
        let cjk_clip_hits =
            handle_ipc_request_with(&cjk_clip_req, &state, &focus, None, Some((&all_jobs, &gw)))
                .result
                .unwrap()["results"]
                .as_array()
                .unwrap()
                .clone();
        assert!(!cjk_clip_hits.is_empty(), "expected clipboard hit for クリップ");
        assert_eq!(cjk_clip_hits[0]["uri"], "tyhub://context/clipboard/clip-note-1");
        assert_eq!(cjk_clip_hits[0]["domain"], "context");

        // 4. Empty-query discovery sweep ranks by prior_boost (attention activity 240 ranks #1)
        let empty_req = json!({
            "id": 35,
            "method": "hub_search",
            "params": { "query": "", "limit": 10 }
        })
        .to_string();
        let empty_resp =
            handle_ipc_request_with(&empty_req, &state, &focus, None, Some((&all_jobs, &gw)));
        assert!(empty_resp.ok);
        let empty_val = empty_resp.result.unwrap();
        assert_eq!(empty_val["searched_scopes"], json!(["services", "context"]));
        let empty_hits = empty_val["results"].as_array().unwrap();
        assert!(empty_hits.len() >= 6);
        assert_eq!(
            empty_hits[0]["uri"], "tyhub://context/activity/amx:urgent-1",
            "attention activity (prior_boost=240) must lead discovery sweep"
        );
        // Verify shot URI format as well
        assert!(
            empty_hits
                .iter()
                .any(|h| h["uri"] == "tyhub://context/shot/shot-ui-1" && h["domain"] == "context"),
            "expected canonical context/shot URI in discovery sweep: {empty_hits:?}"
        );
        // Verify audit summary format: "{n} results ({kinds})"
        {
            let guard = state.read().unwrap();
            let last = guard.audit_log.last().expect("audit entry");
            assert_eq!(last.method, "hub_search");
            assert!(last.ok);
            assert!(
                last.detail.contains("results (service,mcp_tool,activity,clipboard,shot)"),
                "unexpected audit detail: {}",
                last.detail
            );
        }

        gw.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_search_scopes_intersection_and_disk_capability_gating() {
        let mut svc_job = JobDef::new_default(
            JobKind::Server,
            "web-app".to_string(),
            "Web Server".to_string(),
        );
        svc_job.port = Some(3000);
        let jobs = vec![svc_job];
        let gw = McpGatewayPool::with_timeout_ms(2_000);
        let focus: FocusCallback = Arc::new(Ok);

        // Start with allow_disk_diagnostics = false -> disk must fail closed into skipped_kinds
        let perms = IpcPermissions {
            allow_activity_read: true,
            allow_tasks_read: true,
            allow_disk_diagnostics: false,
            allow_jobs_read: true,
            allow_clipboard_read: true,
            allow_shots_read: true,
            gateway_enabled: false,
            ..IpcPermissions::default()
        };
        let state = sample_state(perms);

        // 1. scopes: ["services"] (and singular alias "service") searches ONLY services domain
        for scope_alias in ["services", "service"] {
            let req = json!({
                "id": 40,
                "method": "hub_search",
                "params": { "query": "", "scopes": [scope_alias] }
            })
            .to_string();
            let resp = handle_ipc_request_with(&req, &state, &focus, None, Some((&jobs, &gw)));
            assert!(resp.ok, "scope {scope_alias} failed: {:?}", resp.error);
            let val = resp.result.unwrap();
            assert_eq!(val["searched_scopes"], json!(["services"]));
            assert_eq!(val["searched_kinds"], json!(["service"]));
            assert_eq!(
                val["skipped_kinds"],
                json!([{ "kind": "mcp_tool", "reason": "disabled" }])
            );
            let hits = val["results"].as_array().unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0]["uri"], "tyhub://services/server/web-app");
            assert_eq!(hits[0]["domain"], "services");
        }

        // 2. scopes: ["context"] searches ONLY context kinds
        let ctx_req = json!({
            "id": 41,
            "method": "hub_search",
            "params": { "query": "", "scopes": ["context"] }
        })
        .to_string();
        let ctx_val = handle_ipc_request_with(&ctx_req, &state, &focus, None, Some((&jobs, &gw)))
            .result
            .unwrap();
        assert_eq!(ctx_val["searched_scopes"], json!(["context"]));
        assert_eq!(
            ctx_val["searched_kinds"],
            json!(["activity", "clipboard", "shot"])
        );
        assert!(ctx_val["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["domain"] == "context"));

        // 3. scopes: ["system"] when allow_disk_diagnostics=false searches proc and skips disk!
        let sys_disabled_req = json!({
            "id": 42,
            "method": "hub_search",
            "params": { "query": "disk", "scopes": ["system"] }
        })
        .to_string();
        let sys_disabled_val =
            handle_ipc_request_with(&sys_disabled_req, &state, &focus, None, Some((&jobs, &gw)))
                .result
                .unwrap();
        assert_eq!(sys_disabled_val["searched_scopes"], json!(["system"]));
        assert_eq!(sys_disabled_val["searched_kinds"], json!(["proc"]));
        assert_eq!(
            sys_disabled_val["skipped_kinds"],
            json!([{ "kind": "disk", "reason": "disabled" }])
        );
        assert!(sys_disabled_val["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["kind"] != "disk"));

        // 4. Enable ONLY allow_disk_diagnostics (all other 6 capabilities false) -> hub_search succeeds & indexes disk!
        {
            let mut w = state.write().unwrap();
            w.permissions.allow_activity_read = false;
            w.permissions.allow_tasks_read = false;
            w.permissions.allow_jobs_read = false;
            w.permissions.allow_clipboard_read = false;
            w.permissions.allow_shots_read = false;
            w.permissions.gateway_enabled = false;
            w.permissions.allow_disk_diagnostics = true;
        }
        for q in ["disk", "storage", "容量"] {
            let disk_req = json!({
                "id": 43,
                "method": "hub_search",
                "params": { "query": q, "scopes": ["system"] }
            })
            .to_string();
            let disk_resp =
                handle_ipc_request_with(&disk_req, &state, &focus, None, Some((&jobs, &gw)));
            assert!(disk_resp.ok, "disk query '{q}' failed: {:?}", disk_resp.error);
            let disk_val = disk_resp.result.unwrap();
            assert_eq!(disk_val["searched_scopes"], json!(["system"]));
            assert_eq!(disk_val["searched_kinds"], json!(["disk"]));
            assert_eq!(
                disk_val["skipped_kinds"],
                json!([{ "kind": "proc", "reason": "disabled" }])
            );
            let hits = disk_val["results"].as_array().unwrap();
            assert_eq!(hits.len(), 1, "expected 1 disk volume hit for query '{q}'");
            assert_eq!(hits[0]["uri"], "tyhub://system/disk/volume");
            assert_eq!(hits[0]["domain"], "system");
            assert_eq!(hits[0]["kind"], "disk");
            assert_eq!(hits[0]["action_hint"]["mcp_tool"], "disk_volume_summary");
            assert_eq!(hits[0]["action_hint"]["cli"], "tyhub disk summary --json");
            assert!(hits[0]["meta"]["total_bytes"].as_u64().unwrap() > 0);
            assert!(hits[0]["meta"]["used_bytes"].is_u64());
            assert!(hits[0]["meta"]["free_bytes"].is_u64());
            assert!(hits[0]["meta"]["used_percent"].is_f64());
        }

        // 5. scopes + kinds intersection (including "storage" alias for "disk" and disjoint intersection)
        {
            let mut w = state.write().unwrap();
            w.permissions.allow_jobs_read = true;
            w.permissions.allow_tasks_read = true;
        }
        let inter_req = json!({
            "id": 44,
            "method": "hub_search",
            "params": {
                "query": "",
                "scopes": ["system", "services"],
                "kinds": ["service", "storage"]
            }
        })
        .to_string();
        let inter_val =
            handle_ipc_request_with(&inter_req, &state, &focus, None, Some((&jobs, &gw)))
                .result
                .unwrap();
        // searched_scopes is always in canonical order ["services", "system"]
        assert_eq!(inter_val["searched_scopes"], json!(["services", "system"]));
        // requested intersection preserves scope order cleanly: disk (system), then service (services)
        assert_eq!(inter_val["searched_kinds"], json!(["disk", "service"]));
        let inter_uris: Vec<&str> = inter_val["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|h| h["uri"].as_str())
            .collect();
        assert!(inter_uris.contains(&"tyhub://system/disk/volume"));
        assert!(inter_uris.contains(&"tyhub://services/server/web-app"));

        // Disjoint intersection (scopes=["services"], kinds=["disk"]) -> 0 results cleanly
        let disjoint_req = json!({
            "id": 45,
            "method": "hub_search",
            "params": {
                "query": "disk",
                "scopes": ["services"],
                "kinds": ["disk"]
            }
        })
        .to_string();
        let disjoint_resp =
            handle_ipc_request_with(&disjoint_req, &state, &focus, None, Some((&jobs, &gw)));
        assert!(disjoint_resp.ok);
        let disjoint_val = disjoint_resp.result.unwrap();
        assert_eq!(disjoint_val["searched_scopes"], json!([]));
        assert_eq!(disjoint_val["searched_kinds"], json!([]));
        assert_eq!(disjoint_val["total"], 0);
    }

    #[test]
    fn gateway_task_rpcs_fail_closed_and_enforce_cross_profile_isolation() {
        let dir = make_temp_test_dir("gw_task_iso");
        let gw = McpGatewayPool::with_timeout_ms(5_000);

        // Verify client read timeouts for all 5 gateway_task_* methods
        assert_eq!(
            client_read_timeout_for_method("gateway_task_result"),
            CLIENT_GATEWAY_TASK_RESULT_TIMEOUT
        );
        assert_eq!(CLIENT_GATEWAY_TASK_RESULT_TIMEOUT, Duration::from_secs(35));
        for m in [
            "gateway_task_get",
            "gateway_task_cancel",
            "gateway_task_list",
            "gateway_task_update",
        ] {
            assert_eq!(client_read_timeout_for_method(m), CLIENT_JOBS_TIMEOUT);
        }

        // 1. Fail-closed when gateway_enabled == false (and when profile allow_gateway_tools == false)
        let disabled_perms = IpcPermissions::default();
        let state = sample_state(disabled_perms);
        let focus: FocusCallback = Arc::new(Ok);

        for (method, params) in [
            ("gateway_task_get", json!({ "task_id": "fht_missing" })),
            ("gateway_task_result", json!({ "task_id": "fht_missing", "wait_ms": 10 })),
            ("gateway_task_cancel", json!({ "task_id": "fht_missing" })),
            ("gateway_task_list", json!({})),
            ("gateway_task_update", json!({ "task_id": "fht_missing", "input": {} })),
        ] {
            let line = json!({ "id": 1, "method": method, "params": params }).to_string();
            let resp = handle_ipc_request_with(&line, &state, &focus, None, Some((&[], &gw)));
            assert!(!resp.ok, "{method} must fail closed when gateway is disabled");
            assert_eq!(resp.error.unwrap().code, "PERMISSION_DENIED");
        }

        // 2. Enable gateway; spawn a slow virtual OneShot task owned by 'codex'
        let mut slow_job = JobDef::new_default(
            JobKind::OneShot,
            "slow-worker".to_string(),
            "Slow Virtual Worker".to_string(),
        );
        slow_job.command = "sleep 5; echo '{\"done\":true}'".to_string();
        slow_job.gateway_expose = GatewayExposeMode::Lazy;
        slow_job.mcp_adapter = Some(jobs::VirtualMcpAdapterConfig {
            enabled: true,
            tool_name: Some("run_slow".to_string()),
            arg_mode: jobs::VirtualArgMode::StdinJson,
            ..Default::default()
        });
        let all_jobs = vec![slow_job];

        let mut enabled_perms = IpcPermissions {
            gateway_enabled: true,
            ..IpcPermissions::default()
        };
        // Restrict 'antigravity' to allow_gateway_tools = false to verify fail-closed profile gate
        for p in &mut enabled_perms.agent_profiles {
            if p.name == "antigravity" {
                p.allow_gateway_tools = false;
            }
        }

        let denied_profile_resp = handle_gateway_rpc_with(
            Some(json!(2)),
            "gateway_task_list",
            &json!({ "profile": "antigravity" }),
            &enabled_perms,
            &all_jobs,
            &gw,
        );
        assert!(!denied_profile_resp.ok);
        assert_eq!(denied_profile_resp.error.unwrap().code, "PERMISSION_DENIED");

        // Spawn async task as profile 'codex'
        let spawn_resp = handle_gateway_rpc_with(
            Some(json!(3)),
            "gateway_call_tool",
            &json!({
                "profile": "codex",
                "protocol_version": "2025-11-25",
                "server": "slow-worker",
                "tool": "run_slow",
                "arguments": {},
                "task": { "ttl": 60000 }
            }),
            &enabled_perms,
            &all_jobs,
            &gw,
        );
        assert!(spawn_resp.ok, "spawn async task failed: {:?}", spawn_resp.error);
        let spawn_val = spawn_resp.result.unwrap();
        let task_id = spawn_val["task"]["task"]["taskId"]
            .as_str()
            .expect("2025-11-25 CreateTaskResult must contain task.taskId")
            .to_string();

        // 3. Cross-profile isolation: 'claude-code' MUST get MCP_RPC_32602 (NotFound, zero oracle)
        // on get/result/cancel/update, and MUST see 0 tasks in gateway_task_list!
        for (method, params) in [
            ("gateway_task_get", json!({ "profile": "claude-code", "task_id": &task_id })),
            (
                "gateway_task_result",
                json!({ "profile": "claude-code", "task_id": &task_id, "wait_ms": 50 }),
            ),
            ("gateway_task_cancel", json!({ "profile": "claude-code", "task_id": &task_id })),
            (
                "gateway_task_update",
                json!({ "profile": "claude-code", "task_id": &task_id, "input": {} }),
            ),
        ] {
            let cross = handle_gateway_rpc_with(
                Some(json!(4)),
                method,
                &params,
                &enabled_perms,
                &all_jobs,
                &gw,
            );
            assert!(!cross.ok, "{method} must deny cross-profile task access");
            assert_eq!(
                cross.error.unwrap().code,
                "MCP_RPC_32602",
                "cross-profile {method} must return MCP_RPC_32602"
            );
        }

        let cross_list = handle_gateway_rpc_with(
            Some(json!(5)),
            "gateway_task_list",
            &json!({ "profile": "claude-code" }),
            &enabled_perms,
            &all_jobs,
            &gw,
        );
        assert!(cross_list.ok);
        assert!(cross_list.result.unwrap()["tasks"].as_array().unwrap().is_empty());

        // 4. Owner ('codex') sees task in list, update returns MCP_RPC_32602 (NotAwaitingInput),
        // and cancel cleanly terminates the working task!
        let owner_list = handle_gateway_rpc_with(
            Some(json!(6)),
            "gateway_task_list",
            &json!({ "profile": "codex", "page_size": 10 }),
            &enabled_perms,
            &all_jobs,
            &gw,
        );
        assert!(owner_list.ok);
        let owner_tasks = owner_list.result.unwrap()["tasks"].as_array().unwrap().clone();
        assert_eq!(owner_tasks.len(), 1);
        assert_eq!(owner_tasks[0]["taskId"], task_id);

        let owner_update = handle_gateway_rpc_with(
            Some(json!(7)),
            "gateway_task_update",
            &json!({ "profile": "codex", "task_id": &task_id, "input": { "answer": "yes" } }),
            &enabled_perms,
            &all_jobs,
            &gw,
        );
        assert!(!owner_update.ok);
        assert_eq!(owner_update.error.unwrap().code, "MCP_RPC_32602");

        let owner_cancel = handle_gateway_rpc_with(
            Some(json!(8)),
            "gateway_task_cancel",
            &json!({ "profile": "codex", "task_id": &task_id, "protocol_version": "2026-07-28" }),
            &enabled_perms,
            &all_jobs,
            &gw,
        );
        assert!(owner_cancel.ok, "owner cancel failed: {:?}", owner_cancel.error);
        let cancel_val = owner_cancel.result.unwrap();
        assert_eq!(cancel_val["status"], "cancelled");
        assert!(cancel_val.get("ttlMs").is_some(), "2026 projection expected ttlMs");

        // After cancellation, gateway_task_result returns MCP_RPC_32003 (Cancelled)
        let after_cancel_res = handle_gateway_rpc_with(
            Some(json!(9)),
            "gateway_task_result",
            &json!({ "profile": "codex", "task_id": &task_id, "wait_ms": 50 }),
            &enabled_perms,
            &all_jobs,
            &gw,
        );
        assert!(!after_cancel_res.ok);
        assert_eq!(after_cancel_res.error.unwrap().code, "MCP_RPC_32003");

        gw.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn virtual_oneshot_service_gateway_call_async_tasks_iam_deny_and_hub_search() {
        use std::collections::BTreeMap;
        use crate::gateway_policy::{AclRule, AuthMode, ClientPolicy, RuleEffect};

        let dir = make_temp_test_dir("virtual_oneshot_ipc");
        let gw = McpGatewayPool::with_timeout_ms(5_000);

        let script_path = dir.join("calc_virtual.sh");
        fs::write(
            &script_path,
            r#"#!/bin/sh
input=$(cat)
[ -z "$input" ] && input='{}'
printf '{"ok":true,"received":%s,"secret":"sk-live-secret1234567890"}\n' "$input"
"#,
        )
        .expect("write virtual script");

        let mut virtual_job = JobDef::new_default(
            JobKind::OneShot,
            "virtual-calc".to_string(),
            "Virtual Calc Script".to_string(),
        );
        virtual_job.description = "Runs JSON calculation via stdin".to_string();
        virtual_job.command = format!("/bin/sh '{}'", script_path.display());
        virtual_job.gateway_expose = GatewayExposeMode::Direct;
        virtual_job.mcp_adapter = Some(jobs::VirtualMcpAdapterConfig {
            enabled: true,
            tool_name: Some("compute_json".to_string()),
            arg_mode: jobs::VirtualArgMode::StdinJson,
            input_schema: json!({
                "type": "object",
                "properties": { "value": { "type": "integer" } }
            }),
            ..Default::default()
        });

        let mut non_opted_oneshot = JobDef::new_default(
            JobKind::OneShot,
            "plain-script".to_string(),
            "Plain Script".to_string(),
        );
        non_opted_oneshot.command = "echo nope".to_string();
        non_opted_oneshot.gateway_expose = GatewayExposeMode::Direct;
        non_opted_oneshot.mcp_adapter = None;

        let all_jobs = vec![virtual_job, non_opted_oneshot];

        let mut clients = BTreeMap::new();
        clients.insert(
            "codex".to_string(),
            ClientPolicy {
                enabled: true,
                icon: "🧠".to_string(),
                icon_path: None,
                allow_native_tools: true,
                allow_gateway_tools: true,
                rules: vec![AclRule {
                    effect: RuleEffect::Allow,
                    service: "virtual-calc".to_string(),
                    tools: vec!["compute_*".to_string()],
                    note: None,
                }],
            },
        );
        clients.insert(
            "blocked-client".to_string(),
            ClientPolicy {
                enabled: true,
                icon: "🚫".to_string(),
                icon_path: None,
                allow_native_tools: true,
                allow_gateway_tools: true,
                rules: vec![
                    AclRule {
                        effect: RuleEffect::Allow,
                        service: "*".to_string(),
                        tools: vec!["*".to_string()],
                        note: None,
                    },
                    AclRule {
                        effect: RuleEffect::Deny,
                        service: "virtual-calc".to_string(),
                        tools: vec!["compute_*".to_string()],
                        note: Some("Deny virtual compute tool".to_string()),
                    },
                ],
            },
        );

        let policy_doc = GatewayPolicyDocument {
            gateway_enabled: true,
            auth_mode: AuthMode::UnixSocket,
            clients,
            ..Default::default()
        };

        let perms = IpcPermissions {
            allow_activity_read: false,
            allow_tasks_read: false,
            allow_disk_diagnostics: false,
            allow_jobs_read: false,
            allow_clipboard_read: false,
            allow_shots_read: false,
            gateway_enabled: true,
            redact_secrets: true,
            gateway_policy: Some(policy_doc),
            ..IpcPermissions::default()
        };

        // 1. Non-opted-in OneShot fails closed on gateway_call_tool
        let plain_denied = handle_gateway_rpc_with(
            Some(json!(1)),
            "gateway_call_tool",
            &json!({
                "profile": "codex",
                "server": "plain-script",
                "tool": "run"
            }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(!plain_denied.ok);
        assert_eq!(plain_denied.error.unwrap().code, "PERMISSION_DENIED");

        // 2. Sync gateway_call_tool on Virtual OneShot returns structured_content + content_blocks + redacted secrets
        let sync_call = handle_gateway_rpc_with(
            Some(json!(2)),
            "gateway_call_tool",
            &json!({
                "profile": "codex",
                "protocol_version": "2025-11-25",
                "server": "virtual-calc",
                "tool": "compute_json",
                "arguments": { "value": 42 }
            }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(sync_call.ok, "virtual sync call failed: {:?}", sync_call.error);
        let sync_val = sync_call.result.unwrap();
        assert_eq!(sync_val["server_id"], "virtual-calc");
        assert_eq!(sync_val["tool_name"], "compute_json");
        assert_eq!(sync_val["is_error"], false);
        assert!(sync_val["duration_ms"].is_u64());
        assert!(sync_val["content_blocks"].is_array());
        assert_eq!(sync_val["structured_content"]["ok"], true);
        assert_eq!(sync_val["structured_content"]["received"]["value"], 42);
        assert_eq!(sync_val["structured_content"]["secret"], "[REDACTED]");
        assert!(sync_val.get("task").is_none());

        // 3. Async gateway_call_tool (`task: { ttl: 60000 }`) -> gateway_task_result + gateway_task_get
        let async_call = handle_gateway_rpc_with(
            Some(json!(3)),
            "gateway_call_tool",
            &json!({
                "profile": "codex",
                "protocol_version": "2026-07-28",
                "server": "virtual-calc",
                "tool": "compute_json",
                "arguments": { "value": 99 },
                "task": { "ttl": 60000 }
            }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(async_call.ok, "virtual async call failed: {:?}", async_call.error);
        let async_val = async_call.result.unwrap();
        assert_eq!(async_val["task"]["resultType"], "task");
        let task_id = async_val["task"]["taskId"]
            .as_str()
            .expect("2026 CreateTaskResult taskId")
            .to_string();

        let task_res = handle_gateway_rpc_with(
            Some(json!(4)),
            "gateway_task_result",
            &json!({
                "profile": "codex",
                "task_id": &task_id,
                "wait_ms": 5000
            }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(task_res.ok, "gateway_task_result failed: {:?}", task_res.error);
        let res_val = task_res.result.unwrap();
        assert_eq!(res_val["structuredContent"]["ok"], true);
        assert_eq!(res_val["structuredContent"]["received"]["value"], 99);
        assert_eq!(res_val["structuredContent"]["secret"], "[REDACTED]");
        assert_eq!(
            res_val["_meta"]["io.modelcontextprotocol/related-task"]["taskId"],
            task_id
        );

        let task_get_2026 = handle_gateway_rpc_with(
            Some(json!(5)),
            "gateway_task_get",
            &json!({
                "profile": "codex",
                "task_id": &task_id,
                "protocol_version": "2026-07-28"
            }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(task_get_2026.ok);
        let get_val = task_get_2026.result.unwrap();
        assert_eq!(get_val["status"], "completed");
        assert_eq!(get_val["result"]["structuredContent"]["received"]["value"], 99);

        // 4. gateway_status exposes virtual service metadata + polyfills task counts
        let st_resp = handle_gateway_rpc_with(
            Some(json!(6)),
            "gateway_status",
            &json!({ "profile": "codex" }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(st_resp.ok);
        let st_val = st_resp.result.unwrap();
        assert_eq!(st_val["polyfills"]["upstream_max_version"], "2026-07-28");
        assert!(st_val["polyfills"]["stored_tasks"].as_u64().unwrap() >= 1);
        let virt_srv = st_val["servers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["job_id"] == "virtual-calc")
            .expect("virtual-calc listed in gateway_status");
        assert_eq!(virt_srv["is_virtual"], true);
        assert_eq!(virt_srv["authorized"], true);

        // 5. IAM deny blocks virtual service call with PERMISSION_DENIED
        let iam_denied = handle_gateway_rpc_with(
            Some(json!(7)),
            "gateway_call_tool",
            &json!({
                "profile": "blocked-client",
                "server": "virtual-calc",
                "tool": "compute_json",
                "arguments": { "value": 1 }
            }),
            &perms,
            &all_jobs,
            &gw,
        );
        assert!(!iam_denied.ok);
        assert_eq!(iam_denied.error.unwrap().code, "PERMISSION_DENIED");

        // 6. Unified hub_search indexes opted-in Virtual Service tool with meta.is_virtual == true
        // and enforces IAM deny for blocked-client!
        let state = sample_state(perms);
        let focus: FocusCallback = Arc::new(Ok);

        let search_req = json!({
            "id": 8,
            "method": "hub_search",
            "params": { "query": "compute_json", "kinds": ["mcp_tool"], "profile": "codex" }
        })
        .to_string();
        let search_resp =
            handle_ipc_request_with(&search_req, &state, &focus, None, Some((&all_jobs, &gw)));
        assert!(search_resp.ok, "hub_search failed: {:?}", search_resp.error);
        let search_hits = search_resp.result.unwrap()["results"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(search_hits.len(), 1);
        assert_eq!(
            search_hits[0]["uri"],
            "tyhub://services/mcp/virtual-calc/compute_json"
        );
        assert_eq!(search_hits[0]["meta"]["is_virtual"], true);

        let blocked_search_req = json!({
            "id": 9,
            "method": "hub_search",
            "params": { "query": "compute_json", "kinds": ["mcp_tool"], "profile": "blocked-client" }
        })
        .to_string();
        let blocked_search_resp = handle_ipc_request_with(
            &blocked_search_req,
            &state,
            &focus,
            None,
            Some((&all_jobs, &gw)),
        );
        assert!(blocked_search_resp.ok);
        assert!(blocked_search_resp.result.unwrap()["results"]
            .as_array()
            .unwrap()
            .is_empty());

        gw.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }
}
