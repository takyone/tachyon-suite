//! Standalone MCP Gateway Pool: Warm Standby sessions (`Stdio` & `LoopbackHttp`),
//! MCP Protocol Polyfill Pipeline (`2024-11-05`..`2026-07-28`), Async `PolyfillTaskStore`,
//! Non-MCP Virtual MCP Service Executor (`OneShot`, `Server`, `Cron`),
//! Lazy tool search, Direct `tools/list` expansion, per-agent profile allowlist isolation,
//! and strict Keychain secret scrubbing.
//!
//! Zero external HTTP crates — uses only `std::process`, `std::net` via `crate::job_probe`,
//! and `crate::policy` loopback & authorization validators.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{now_unix, SemanticConfig};
use crate::job_probe::{
    self, HttpTestRequest, HttpTestResponse, McpToolSummary, DEFAULT_HTTP_TIMEOUT_MS,
};
use crate::jobs::{
    self, build_job_command_with_env, is_loopback_port_listening, resolve_job_runtime_env,
    GatewayExposeMode, HttpPreset, JobDef, JobKind, McpTransport, VirtualArgMode,
    VirtualHttpToolSpec, VirtualMcpAdapterConfig, VirtualToolAnnotations,
};
use crate::mcp_polyfill::{
    self, CallDecision, DownstreamCapabilities, GatewayPolyfillConfig, GatewayToolMeta,
    IconDataUriCache, McpIcon, McpProtocolVersion, PolyfillMode, PolyfillPipeline,
    PolyfillTaskStore, ToolAnnotations, ToolExecution,
};
use crate::policy;
use crate::search_engine::{
    HybridSearchIndex, ScoringPreset, SearchDoc, SearchGroup, SearchQueryOptions,
};

const DEFAULT_GATEWAY_TIMEOUT_MS: u64 = 10_000;
const HTTP_AUTOSTART_WAIT_MS: u64 = 2_500;
const MAX_TOOLS_LIST_PAGES: usize = 10;
const MAX_VIRTUAL_STDIO_BYTES: usize = 256 * 1024;

// ============================================================================
// Public DTOs
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayServerStatus {
    pub job_id: String,
    pub title: String,
    pub transport: String,
    pub expose_mode: String,
    pub standby: bool,
    pub connected: bool,
    pub tool_count: usize,
    pub server_name: String,
    pub server_version: String,
    pub protocol_version: String,
    pub last_sync_at: Option<u64>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub is_virtual: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_protocol_version: Option<String>,
    #[serde(default)]
    pub active_polyfills: Vec<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayToolHit {
    pub server_id: String,
    pub server_title: String,
    pub tool_name: String,
    pub direct_name: String,
    pub expose_mode: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icons: Option<Vec<McpIcon>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<ToolExecution>,
    #[serde(default)]
    pub is_virtual: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayCallResult {
    pub server_id: String,
    pub tool_name: String,
    pub latency_ms: u64,
    pub is_error: bool,
    pub raw_json: String,
    pub text_preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_blocks: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<Value>,
}

// ============================================================================
// Internal Session State (Per-Job Lock Isolation)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct JobConfigFingerprint {
    transport: McpTransport,
    command: String,
    cwd: Option<String>,
    env: Vec<(String, String)>,
    secret_env_keys: Vec<String>,
    port: Option<u16>,
    mcp_endpoint_path: Option<String>,
}

impl JobConfigFingerprint {
    fn from_job(job: &JobDef) -> Self {
        Self {
            transport: job.effective_mcp_transport(),
            command: job.command.clone(),
            cwd: job.cwd.clone(),
            env: job.env.clone(),
            secret_env_keys: job.secret_env_keys.clone(),
            port: job.port,
            mcp_endpoint_path: job.mcp_endpoint_path.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VirtualConfigFingerprint {
    kind: JobKind,
    title: String,
    description: String,
    port: Option<u16>,
    cron_expr: Option<String>,
    cron_enabled: bool,
    http_presets: Vec<HttpPreset>,
    mcp_adapter: Option<VirtualMcpAdapterConfig>,
}

impl VirtualConfigFingerprint {
    fn from_job(job: &JobDef) -> Self {
        Self {
            kind: job.kind,
            title: job.title.clone(),
            description: job.description.clone(),
            port: job.port,
            cron_expr: job.cron_expr.clone(),
            cron_enabled: job.cron_enabled,
            http_presets: job.http_presets.clone(),
            mcp_adapter: job.mcp_adapter.clone(),
        }
    }
}

struct StdioWarmSession {
    child: Child,
    pgid: i32,
    pid: u32,
    stdin: ChildStdin,
    stdout_rx: mpsc::Receiver<Result<String, String>>,
    stderr_rx: mpsc::Receiver<String>,
    next_id: u64,
    server_name: String,
    server_version: String,
    protocol_version: String,
    downstream_caps: DownstreamCapabilities,
    secret_values: Vec<String>,
    fingerprint: JobConfigFingerprint,
}

impl Drop for StdioWarmSession {
    fn drop(&mut self) {
        terminate_child_group(&mut self.child, self.pgid);
    }
}

struct HttpWarmSession {
    port: u16,
    endpoint_path: String,
    session_id: Option<String>,
    server_name: String,
    server_version: String,
    protocol_version: String,
    downstream_caps: DownstreamCapabilities,
    next_id: u64,
    secret_values: Vec<String>,
    fingerprint: JobConfigFingerprint,
}

enum WarmSession {
    Stdio(StdioWarmSession),
    LoopbackHttp(HttpWarmSession),
}

#[derive(Default)]
struct JobSessionEntry {
    session: Option<WarmSession>,
    tools: Vec<McpToolSummary>,
    tool_metas: HashMap<String, GatewayToolMeta>,
    downstream_caps: DownstreamCapabilities,
    virtual_fingerprint: Option<VirtualConfigFingerprint>,
    catalog_loaded: bool,
    server_name: String,
    server_version: String,
    protocol_version: String,
    last_sync_at: Option<u64>,
    last_error: Option<String>,
}

// ============================================================================
// Process-Wide Singleton & Pool
// ============================================================================

/// Process-wide shared `McpGatewayPool` so UI, IPC server, and app quit hooks operate on
/// the same Standby sessions and tool catalog cache.
#[allow(dead_code)]
pub fn shared_gateway() -> &'static McpGatewayPool {
    static SHARED: OnceLock<McpGatewayPool> = OnceLock::new();
    SHARED.get_or_init(McpGatewayPool::new)
}

#[allow(dead_code)]
pub struct McpGatewayPool {
    entries: Mutex<HashMap<String, Arc<Mutex<JobSessionEntry>>>>,
    timeout_ms: u64,
    catalog_revision: AtomicU64,
    search_index_cache: Mutex<Option<Arc<GatewaySearchIndex>>>,
    semantic_cfg_hint: Mutex<Option<SemanticConfig>>,
    last_warmed_semantic_rev: AtomicU64,
    task_store: Arc<PolyfillTaskStore>,
    icon_cache: Arc<IconDataUriCache>,
}

impl Default for McpGatewayPool {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for McpGatewayPool {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

#[allow(dead_code)]
impl McpGatewayPool {
    pub fn new() -> Self {
        Self::with_timeout_ms(DEFAULT_GATEWAY_TIMEOUT_MS)
    }

    pub fn with_timeout_ms(timeout_ms: u64) -> Self {
        let clamped = if timeout_ms == 0 {
            DEFAULT_HTTP_TIMEOUT_MS
        } else {
            timeout_ms.clamp(200, 30_000)
        };
        Self {
            entries: Mutex::new(HashMap::new()),
            timeout_ms: clamped,
            catalog_revision: AtomicU64::new(1),
            search_index_cache: Mutex::new(None),
            semantic_cfg_hint: Mutex::new(None),
            last_warmed_semantic_rev: AtomicU64::new(0),
            task_store: Arc::new(PolyfillTaskStore::new()),
            icon_cache: Arc::new(IconDataUriCache::new()),
        }
    }

    pub fn task_store(&self) -> &Arc<PolyfillTaskStore> {
        &self.task_store
    }

    pub fn icon_cache(&self) -> &Arc<IconDataUriCache> {
        &self.icon_cache
    }

    fn bump_catalog_revision(&self) -> u64 {
        let next = self.catalog_revision.fetch_add(1, Ordering::AcqRel) + 1;
        let mut cache = self
            .search_index_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *cache = None;
        next
    }

    fn get_or_create_entry(&self, job_id: &str) -> Arc<Mutex<JobSessionEntry>> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            map.entry(job_id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(JobSessionEntry::default()))),
        )
    }

    fn get_existing_entry(&self, job_id: &str) -> Option<Arc<Mutex<JobSessionEntry>>> {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.get(job_id).cloned()
    }

    fn cached_downstream_caps(&self, job_id: &str) -> DownstreamCapabilities {
        self.get_existing_entry(job_id)
            .map(|arc| {
                let entry = arc.lock().unwrap_or_else(|e| e.into_inner());
                entry.downstream_caps.clone()
            })
            .unwrap_or_default()
    }

    /// Return the active persistent child PID for a warm `Stdio` standby session (if alive).
    pub fn active_stdio_pid(&self, job_id: &str) -> Option<u32> {
        let entry_arc = self.get_existing_entry(job_id)?;
        let mut entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
        match entry.session.as_mut() {
            Some(WarmSession::Stdio(s)) => {
                if matches!(s.child.try_wait(), Ok(None)) {
                    Some(s.pid)
                } else {
                    entry.session = None;
                    None
                }
            }
            _ => None,
        }
    }

    /// Synchronize Standby MCP sessions and Virtual MCP Service catalogs against `jobs`:
    /// - Tears down sessions for removed or non-standby MCP jobs.
    /// - Warms all `kind == Mcp && standby` jobs and caches their `tools/list`.
    /// - Synthesizes pure-local tool catalogs for all opted-in Virtual MCP jobs (`is_virtual_mcp()`).
    pub fn sync_standby_servers(&self, jobs: &[JobDef]) {
        let active_gateway_ids: HashSet<&str> = jobs
            .iter()
            .filter(|j| j.kind == JobKind::Mcp || j.is_virtual_mcp())
            .map(|j| j.id.as_str())
            .collect();
        let standby_ids: HashSet<&str> = jobs
            .iter()
            .filter(|j| j.kind == JobKind::Mcp && j.standby)
            .map(|j| j.id.as_str())
            .collect();

        let (removed_entries, non_standby_entries): (
            Vec<Arc<Mutex<JobSessionEntry>>>,
            Vec<Arc<Mutex<JobSessionEntry>>>,
        ) = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let mut removed = Vec::new();
            let mut non_standby = Vec::new();

            let stale_keys: Vec<String> = map
                .keys()
                .filter(|id| !active_gateway_ids.contains(id.as_str()))
                .cloned()
                .collect();
            for key in stale_keys {
                if let Some(arc) = map.remove(&key) {
                    removed.push(arc);
                }
            }

            for (id, arc) in map.iter() {
                if !standby_ids.contains(id.as_str()) {
                    non_standby.push(Arc::clone(arc));
                }
            }
            (removed, non_standby)
        };

        let removed_any = !removed_entries.is_empty();
        for arc in removed_entries {
            let mut entry = arc.lock().unwrap_or_else(|e| e.into_inner());
            entry.session = None;
        }
        if removed_any {
            self.bump_catalog_revision();
        }
        for arc in non_standby_entries {
            let mut entry = arc.lock().unwrap_or_else(|e| e.into_inner());
            entry.session = None;
        }

        for job in jobs {
            if (job.kind == JobKind::Mcp && job.standby) || job.is_virtual_mcp() {
                let _ = self.refresh_job_catalog(job);
            }
        }
    }

    /// Connect or reuse the warm session for `job` (or synthesize local tools for opted-in virtual
    /// services), update the cache, and return its current `GatewayServerStatus`.
    pub fn refresh_job_catalog(&self, job: &JobDef) -> Result<GatewayServerStatus, String> {
        let hint = self
            .semantic_cfg_hint
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.refresh_job_catalog_with_semantic(job, hint.as_ref())
    }

    /// Refresh `job`'s tool catalog and optionally warm local dense embeddings in the background
    /// when `semantic_cfg` is enabled (zero overhead when `None` or disabled).
    pub fn refresh_job_catalog_with_semantic(
        &self,
        job: &JobDef,
        semantic_cfg: Option<&SemanticConfig>,
    ) -> Result<GatewayServerStatus, String> {
        if job.is_virtual_mcp() {
            let entry_arc = self.get_or_create_entry(&job.id);
            let mut entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
            let (tools, metas) = synthesize_virtual_tools(job);
            let warm_items = build_semantic_warm_items(job, &tools, semantic_cfg);

            entry.session = None;
            entry.tools = tools;
            entry.tool_metas = metas;
            entry.downstream_caps = DownstreamCapabilities::default();
            entry.virtual_fingerprint = Some(VirtualConfigFingerprint::from_job(job));
            entry.catalog_loaded = true;
            entry.server_name = format!("virtual-{}", job.kind.as_str());
            entry.server_version = env!("CARGO_PKG_VERSION").to_string();
            entry.protocol_version = McpProtocolVersion::V2026_07_28.as_str().to_string();
            entry.last_sync_at = Some(now_unix());
            entry.last_error = None;

            let status = build_server_status(job, &mut entry);
            drop(entry);

            self.bump_catalog_revision();
            if let (Some(cfg), Some(items)) = (semantic_cfg.filter(|c| c.enabled), warm_items)
                && !items.is_empty()
            {
                crate::fuzzy::warm_embeddings_background(cfg.clone(), items);
            }
            return Ok(status);
        }

        if job.kind != JobKind::Mcp {
            return Err(format!(
                "Job '{}' is not an MCP server or enabled virtual MCP service",
                job.id
            ));
        }

        let entry_arc = self.get_or_create_entry(&job.id);
        let mut entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());

        match self.fetch_tools_catalog_locked(job, &mut entry) {
            Ok((tools_with_meta, secrets)) => {
                let mut scrubbed_tools = Vec::with_capacity(tools_with_meta.len());
                let mut scrubbed_metas = HashMap::with_capacity(tools_with_meta.len());

                for (mut t, mut meta) in tools_with_meta {
                    t.description = policy::scrub_exact_secret_values(&t.description, &secrets);
                    if let Some(ref mut title) = meta.title {
                        *title = policy::scrub_exact_secret_values(title, &secrets);
                    }
                    if let Some(ref mut ann) = meta.annotations
                        && let Some(ref mut ann_title) = ann.title
                    {
                        *ann_title = policy::scrub_exact_secret_values(ann_title, &secrets);
                    }
                    scrubbed_metas.insert(t.name.clone(), meta);
                    scrubbed_tools.push(t);
                }

                let warm_items = build_semantic_warm_items(job, &scrubbed_tools, semantic_cfg);

                entry.tools = scrubbed_tools;
                entry.tool_metas = scrubbed_metas;
                entry.virtual_fingerprint = None;
                entry.catalog_loaded = true;
                entry.last_sync_at = Some(now_unix());
                entry.last_error = None;

                if !job.standby && job.effective_mcp_transport() == McpTransport::Stdio {
                    entry.session = None;
                }

                let status = build_server_status(job, &mut entry);
                drop(entry);

                self.bump_catalog_revision();
                if let (Some(cfg), Some(items)) = (semantic_cfg.filter(|c| c.enabled), warm_items)
                    && !items.is_empty()
                {
                    crate::fuzzy::warm_embeddings_background(cfg.clone(), items);
                }

                Ok(status)
            }
            Err(err) => {
                entry.last_error = Some(err.clone());
                if !job.standby && job.effective_mcp_transport() == McpTransport::Stdio {
                    entry.session = None;
                }
                Err(err)
            }
        }
    }

    /// Snapshot status for all MCP jobs and opted-in Virtual MCP services without spawning new
    /// child processes.
    pub fn status_snapshot(&self, jobs: &[JobDef]) -> Vec<GatewayServerStatus> {
        let mut out = Vec::new();
        for job in jobs {
            if job.is_virtual_mcp() {
                if let Some(entry_arc) = self.get_existing_entry(&job.id) {
                    let mut entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
                    let cur_fp = VirtualConfigFingerprint::from_job(job);
                    if !entry.catalog_loaded || entry.virtual_fingerprint.as_ref() != Some(&cur_fp)
                    {
                        let (tools, metas) = synthesize_virtual_tools(job);
                        entry.tools = tools;
                        entry.tool_metas = metas;
                        entry.virtual_fingerprint = Some(cur_fp);
                        entry.catalog_loaded = true;
                        entry.server_name = format!("virtual-{}", job.kind.as_str());
                        entry.server_version = env!("CARGO_PKG_VERSION").to_string();
                        entry.protocol_version =
                            McpProtocolVersion::V2026_07_28.as_str().to_string();
                    }
                    out.push(build_server_status(job, &mut entry));
                } else {
                    let (tools, metas) = synthesize_virtual_tools(job);
                    let mut tmp_entry = JobSessionEntry {
                        tools,
                        tool_metas: metas,
                        catalog_loaded: true,
                        server_name: format!("virtual-{}", job.kind.as_str()),
                        server_version: env!("CARGO_PKG_VERSION").to_string(),
                        protocol_version: McpProtocolVersion::V2026_07_28.as_str().to_string(),
                        ..Default::default()
                    };
                    out.push(build_server_status(job, &mut tmp_entry));
                }
                continue;
            }

            if job.kind != JobKind::Mcp {
                continue;
            }
            if let Some(entry_arc) = self.get_existing_entry(&job.id) {
                let mut entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
                out.push(build_server_status(job, &mut entry));
            } else {
                out.push(GatewayServerStatus {
                    job_id: job.id.clone(),
                    title: job.title.clone(),
                    transport: job.effective_mcp_transport().as_str().to_string(),
                    expose_mode: job.gateway_expose.as_str().to_string(),
                    standby: job.standby,
                    connected: false,
                    tool_count: 0,
                    server_name: String::new(),
                    server_version: String::new(),
                    protocol_version: String::new(),
                    last_sync_at: None,
                    last_error: None,
                    is_virtual: false,
                    native_protocol_version: None,
                    active_polyfills: Vec::new(),
                });
            }
        }
        out
    }

    /// Return tools ONLY for gateway-eligible jobs (`Mcp` or opted-in Virtual MCP services) with
    /// `gateway_expose == GatewayExposeMode::Direct` permitted by `allowed_mcp_jobs`,
    /// lazy-populating empty catalogs on demand.
    pub fn list_direct_tools(
        &self,
        jobs: &[JobDef],
        allowed_mcp_jobs: &[String],
    ) -> Vec<GatewayToolHit> {
        let mut hits = Vec::new();
        for job in jobs {
            if !job.is_gateway_eligible() || job.gateway_expose != GatewayExposeMode::Direct {
                continue;
            }
            if !policy::authorize_gateway_job(
                &job.id,
                job.gateway_expose.as_str(),
                allowed_mcp_jobs,
            ) {
                continue;
            }

            let (tools, metas, _ds_caps) = self.ensure_cached_tools_with_meta(job);
            let is_virtual = job.is_virtual_mcp();
            for tool in tools {
                let meta = metas.get(&tool.name).cloned().unwrap_or_default();
                hits.push(build_tool_hit(job, tool, meta, is_virtual));
            }
        }
        hits
    }

    /// Polyfill-aware Direct `tools/list` expansion: runs `PolyfillPipeline::enrich_tool_meta`
    /// on every tool (annotations, `outputSchema`, SEP-973 `icons`, `execution.taskSupport`,
    /// and strict protocol-version field filtering).
    pub fn list_direct_tools_with_polyfill(
        &self,
        jobs: &[JobDef],
        allowed_job_ids: &[String],
        upstream_ver: McpProtocolVersion,
        polyfills: &GatewayPolyfillConfig,
    ) -> Vec<GatewayToolHit> {
        let mut hits = Vec::new();
        for job in jobs {
            if !job.is_gateway_eligible() || job.gateway_expose != GatewayExposeMode::Direct {
                continue;
            }
            if !policy::authorize_gateway_job(
                &job.id,
                job.gateway_expose.as_str(),
                allowed_job_ids,
            ) {
                continue;
            }

            let (tools, metas, ds_caps) = self.ensure_cached_tools_with_meta(job);
            let is_virtual = job.is_virtual_mcp();
            for tool in tools {
                let mut meta = metas.get(&tool.name).cloned().unwrap_or_default();
                PolyfillPipeline::enrich_tool_meta(
                    upstream_ver,
                    &job.id,
                    &tool.name,
                    job.icon_path.as_deref(),
                    &ds_caps,
                    polyfills,
                    &mut meta,
                    &self.icon_cache,
                );
                hits.push(build_tool_hit(job, tool, meta, is_virtual));
            }
        }
        hits
    }

    /// Search cached catalogs (lazy-populating uncached exposed MCP & virtual services) across all
    /// `Lazy` and `Direct` eligible services permitted by `allowed_mcp_jobs` using Hybrid IR:
    /// Multi-Field Okapi BM25F + Character N-gram BM25 + Hierarchical Server BM25F -> RRF (`k = 60`).
    pub fn search_tools(
        &self,
        jobs: &[JobDef],
        allowed_mcp_jobs: &[String],
        query: &str,
        server_filter: Option<&str>,
        limit: usize,
    ) -> Vec<GatewayToolHit> {
        self.search_tools_with_semantic(jobs, allowed_mcp_jobs, query, server_filter, limit, None)
    }

    /// Hybrid MCP tool retrieval with optional local dense semantic vector channel (Channel 4).
    /// Zero overhead when `semantic_cfg` is `None` or `enabled == false`.
    pub fn search_tools_with_semantic(
        &self,
        jobs: &[JobDef],
        allowed_mcp_jobs: &[String],
        query: &str,
        server_filter: Option<&str>,
        limit: usize,
        semantic_cfg: Option<&SemanticConfig>,
    ) -> Vec<GatewayToolHit> {
        if limit == 0 {
            return Vec::new();
        }

        let index = self.get_or_build_search_index(jobs, allowed_mcp_jobs);

        if let Some(cfg) = semantic_cfg.filter(|c| c.enabled) {
            {
                let mut hint = self
                    .semantic_cfg_hint
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                *hint = Some(cfg.clone());
            }
            let cur_rev = index.key.catalog_revision;
            if self.last_warmed_semantic_rev.load(Ordering::Acquire) != cur_rev
                && !index.docs.is_empty()
            {
                self.last_warmed_semantic_rev
                    .store(cur_rev, Ordering::Release);
                let items: Vec<(String, String)> = index
                    .docs
                    .iter()
                    .map(|d| (d.semantic_key.clone(), d.semantic_text.clone()))
                    .collect();
                crate::fuzzy::warm_embeddings_background(cfg.clone(), items);
            }
        }

        let dense_boosts = semantic_cfg
            .filter(|c| c.enabled)
            .map(|cfg| crate::fuzzy::query_semantic_boosts(cfg, query))
            .filter(|m| !m.is_empty());

        index.query(query, server_filter, limit, dense_boosts.as_ref())
    }

    /// Polyfill-aware hybrid tool search: runs `PolyfillPipeline::enrich_tool_meta` on every
    /// returned hit for the negotiated `upstream_ver` and declarative `polyfills` policy.
    #[allow(clippy::too_many_arguments)]
    pub fn search_tools_with_polyfill(
        &self,
        jobs: &[JobDef],
        allowed_job_ids: &[String],
        query: &str,
        server_filter: Option<&str>,
        limit: usize,
        upstream_ver: McpProtocolVersion,
        polyfills: &GatewayPolyfillConfig,
    ) -> Vec<GatewayToolHit> {
        let mut hits = self.search_tools(jobs, allowed_job_ids, query, server_filter, limit);
        if hits.is_empty() {
            return hits;
        }
        let job_map: HashMap<&str, &JobDef> = jobs.iter().map(|j| (j.id.as_str(), j)).collect();
        for hit in &mut hits {
            let service_icon_path = job_map
                .get(hit.server_id.as_str())
                .and_then(|j| j.icon_path.as_deref());
            let ds_caps = self.cached_downstream_caps(&hit.server_id);
            let mut meta = GatewayToolMeta {
                title: hit.title.take(),
                output_schema: hit.output_schema.take(),
                annotations: hit.annotations.take(),
                icons: hit.icons.take().unwrap_or_default(),
                execution: hit.execution.take(),
            };
            PolyfillPipeline::enrich_tool_meta(
                upstream_ver,
                &hit.server_id,
                &hit.tool_name,
                service_icon_path,
                &ds_caps,
                polyfills,
                &mut meta,
                &self.icon_cache,
            );
            apply_meta_to_hit(hit, meta);
        }
        hits
    }

    fn get_or_build_search_index(
        &self,
        jobs: &[JobDef],
        allowed_mcp_jobs: &[String],
    ) -> Arc<GatewaySearchIndex> {
        let mut authorized_jobs: Vec<&JobDef> = Vec::new();
        let mut job_sig: Vec<(String, String, String, usize, bool)> = Vec::new();

        for job in jobs {
            if !job.is_gateway_eligible() {
                continue;
            }
            if !policy::authorize_gateway_job(
                &job.id,
                job.gateway_expose.as_str(),
                allowed_mcp_jobs,
            ) {
                continue;
            }
            // Fast path: check cached length without cloning tools unless rebuild is needed.
            let tool_count = self.ensure_cached_tools_count(job);
            authorized_jobs.push(job);
            job_sig.push((
                job.id.clone(),
                job.title.clone(),
                job.gateway_expose.as_str().to_string(),
                tool_count,
                job.is_virtual_mcp(),
            ));
        }

        let key = SearchIndexCacheKey {
            catalog_revision: self.catalog_revision.load(Ordering::Acquire),
            authorized_jobs_sig: job_sig,
        };

        {
            let guard = self
                .search_index_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(ref cached) = *guard
                && cached.key == key
            {
                return Arc::clone(cached);
            }
        }

        let mut servers_with_tools: Vec<(&JobDef, Vec<McpToolSummary>, HashMap<String, GatewayToolMeta>)> =
            Vec::with_capacity(authorized_jobs.len());
        for job in authorized_jobs {
            let (tools, metas, _ds_caps) = self.ensure_cached_tools_with_meta(job);
            servers_with_tools.push((job, tools, metas));
        }

        let built = Arc::new(GatewaySearchIndex::build(key, &servers_with_tools));
        {
            let mut guard = self
                .search_index_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *guard = Some(Arc::clone(&built));
        }
        built
    }

    fn ensure_cached_tools_count(&self, job: &JobDef) -> usize {
        let entry_arc = self.get_or_create_entry(&job.id);
        let cur_vfp = job
            .is_virtual_mcp()
            .then(|| VirtualConfigFingerprint::from_job(job));
        {
            let entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
            if entry.catalog_loaded {
                if cur_vfp.is_none() || entry.virtual_fingerprint == cur_vfp {
                    return entry.tools.len();
                }
            }
        }
        let _ = self.refresh_job_catalog(job);
        let entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
        entry.tools.len()
    }

    /// Call a downstream MCP or Virtual MCP tool through the Gateway with strict job
    /// authorization, warm session reuse / auto-recovery, secret-safe structured output,
    /// and friendly `text_preview`.
    pub fn call_tool(
        &self,
        jobs: &[JobDef],
        allowed_mcp_jobs: &[String],
        job_id: &str,
        tool_name: &str,
        arguments: Value,
        redact_secrets: bool,
    ) -> Result<GatewayCallResult, String> {
        let trimmed_tool = tool_name.trim();
        if trimmed_tool.is_empty() {
            return Err("MCP tool name must not be empty".to_string());
        }

        let job = jobs
            .iter()
            .find(|j| j.id == job_id)
            .ok_or_else(|| format!("MCP job '{job_id}' not found"))?;
        if job.kind != JobKind::Mcp && !job.is_virtual_mcp() {
            return Err(format!(
                "Job '{job_id}' is not an MCP server or enabled virtual MCP service"
            ));
        }
        if !policy::authorize_gateway_job(
            &job.id,
            job.gateway_expose.as_str(),
            allowed_mcp_jobs,
        ) {
            if job.gateway_expose == GatewayExposeMode::Off {
                return Err(format!(
                    "MCP job '{}' is not exposed via the Gateway (gateway_expose is 'off')",
                    job.id
                ));
            }
            return Err(format!(
                "MCP job '{}' is not permitted by this agent pairing profile's allowed_mcp_jobs allowlist",
                job.id
            ));
        }

        self.call_tool_with_polyfill(
            job,
            trimmed_tool,
            arguments,
            "default",
            McpProtocolVersion::V2025_11_25,
            None,
            None,
            &GatewayPolyfillConfig::default(),
            redact_secrets,
        )
    }

    /// Polyfill-aware tool invocation supporting real MCP servers (`Stdio` / `LoopbackHttp`),
    /// opted-in Virtual MCP services (`OneShot` / `Server` / `Cron`), Async `PolyfillTaskStore`
    /// spawning, Stage 4 secret scrubbing, and Stage 5 `structuredContent` lifting/downgrading.
    #[allow(clippy::too_many_arguments)]
    pub fn call_tool_with_polyfill(
        &self,
        job: &JobDef,
        tool_name: &str,
        arguments: Value,
        owner_profile: &str,
        upstream_ver: McpProtocolVersion,
        client_caps: Option<&Value>,
        task_req: Option<&Value>,
        polyfills: &GatewayPolyfillConfig,
        redact_secrets: bool,
    ) -> Result<GatewayCallResult, String> {
        let trimmed_tool = tool_name.trim();
        if trimmed_tool.is_empty() {
            return Err("MCP tool name must not be empty".to_string());
        }
        if !job.is_gateway_eligible() {
            if job.kind != JobKind::Mcp && !job.mcp_adapter.as_ref().is_some_and(|a| a.enabled) {
                return Err(format!(
                    "Job '{}' is not an MCP server or enabled virtual MCP service",
                    job.id
                ));
            }
            return Err(format!(
                "Job '{}' is not exposed via the Gateway (gateway_expose is 'off')",
                job.id
            ));
        }

        let norm_args = if arguments.is_null() {
            json!({})
        } else {
            arguments
        };

        // Ensure virtual services have their catalog loaded so tool name resolution & outputSchema work.
        if job.is_virtual_mcp() {
            let _ = self.ensure_cached_tools_count(job);
        }

        let entry_arc = self.get_or_create_entry(&job.id);
        let (effective_tool, ds_caps, cached_output_schema) = {
            let entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
            let resolved = resolve_upstream_tool_name(&job.id, trimmed_tool, &entry.tools);
            let ds_caps = entry.downstream_caps.clone();
            let schema = entry
                .tool_metas
                .get(&resolved)
                .and_then(|m| m.output_schema.clone());
            (resolved, ds_caps, schema)
        };

        let override_schema = polyfills
            .effective_output_schema_override(&job.id, &effective_tool)
            .cloned();
        let effective_output_schema = match polyfills.structured_output.mode {
            PolyfillMode::Force => override_schema.or(cached_output_schema),
            PolyfillMode::Auto => cached_output_schema.or(override_schema),
            PolyfillMode::Off => cached_output_schema,
        };
        let override_timeout_ms = polyfills.effective_timeout_override_ms(&job.id, &effective_tool);

        let explicit_task_requested = task_req.is_some();
        let client_tasks_2026 = mcp_polyfill::client_supports_tasks_2026(client_caps);
        let decision = PolyfillPipeline::decide_call_execution(
            upstream_ver,
            &job.id,
            &effective_tool,
            &ds_caps,
            polyfills,
            explicit_task_requested,
            client_tasks_2026,
        );

        let started = Instant::now();

        match decision {
            CallDecision::RejectTaskForbidden => Err(format!(
                "Async task execution is forbidden for tool '{}/{}' by gateway polyfill policy",
                job.id, effective_tool
            )),
            CallDecision::RejectTaskRequired => Err(format!(
                "Tool '{}/{}' requires async task execution (supply a `task` request or advertise tasks support)",
                job.id, effective_tool
            )),
            CallDecision::SpawnPolyfillTask => {
                self.task_store.reconfigure(&polyfills.async_tasks);
                let requested_ttl_ms = task_req
                    .and_then(|t| t.get("ttl").or_else(|| t.get("ttlMs")))
                    .and_then(Value::as_u64);
                let (rec, cancel_flag) = self
                    .task_store
                    .create_task(
                        owner_profile,
                        &job.id,
                        &effective_tool,
                        requested_ttl_ms,
                        Some(format!("Running {}/{}", job.id, effective_tool)),
                    )
                    .map_err(|e| e.message())?;

                let create_result = mcp_polyfill::project_create_result(upstream_ver, &rec);
                let task_id = rec.task_id.clone();

                let bg_store = Arc::clone(&self.task_store);
                let bg_entry = Arc::clone(&entry_arc);
                let bg_job = job.clone();
                let bg_tool = effective_tool.clone();
                let bg_args = norm_args;
                let bg_polyfills = polyfills.clone();
                let bg_output_schema = effective_output_schema;
                let bg_timeout_ms = self.timeout_ms;
                let bg_task_id = task_id.clone();
                let short_id: String = task_id.chars().take(12).collect();

                let spawn_res = thread::Builder::new()
                    .name(format!("fh-gw-task-{short_id}"))
                    .spawn(move || {
                        if cancel_flag.load(Ordering::SeqCst) {
                            return;
                        }
                        let exec_res = if bg_job.is_virtual_mcp() {
                            execute_virtual_tool_internal(
                                &bg_job,
                                &bg_tool,
                                &bg_args,
                                override_timeout_ms,
                                Some((&bg_store, &bg_task_id, &cancel_flag)),
                            )
                        } else {
                            execute_mcp_tool_for_task(
                                &bg_entry,
                                &bg_job,
                                &bg_tool,
                                bg_args,
                                bg_timeout_ms,
                                override_timeout_ms,
                                &bg_store,
                                &bg_task_id,
                                &cancel_flag,
                            )
                        };

                        if cancel_flag.load(Ordering::SeqCst) {
                            return;
                        }

                        match exec_res {
                            Ok((mut call_result_val, secret_values)) => {
                                PolyfillPipeline::transform_call_tool_result(
                                    upstream_ver,
                                    &bg_polyfills,
                                    bg_output_schema.as_ref(),
                                    &secret_values,
                                    redact_secrets,
                                    &mut call_result_val,
                                );
                                bg_store.complete_task(&bg_task_id, call_result_val);
                            }
                            Err(err) => {
                                bg_store.fail_task(&bg_task_id, err, Some(-32000));
                            }
                        }
                    });

                if let Err(e) = spawn_res {
                    let msg = format!("Failed to spawn async task worker thread: {e}");
                    self.task_store.fail_task(&task_id, msg.clone(), Some(-32000));
                    return Err(msg);
                }

                let latency_ms = started.elapsed().as_millis() as u64;
                let raw_json = serde_json::to_string_pretty(&create_result)
                    .unwrap_or_else(|_| create_result.to_string());
                Ok(GatewayCallResult {
                    server_id: job.id.clone(),
                    tool_name: effective_tool,
                    latency_ms,
                    is_error: false,
                    raw_json,
                    text_preview: format!("Task {} started (status: working)", rec.task_id),
                    content_blocks: None,
                    structured_content: None,
                    task: Some(create_result),
                })
            }
            CallDecision::DirectCall | CallDecision::PassthroughNativeTask => {
                if job.is_virtual_mcp() {
                    let (raw_call_result, secret_values) = match execute_virtual_tool_internal(
                        job,
                        &effective_tool,
                        &norm_args,
                        override_timeout_ms,
                        None,
                    ) {
                        Ok(pair) => {
                            let mut entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
                            entry.last_error = None;
                            pair
                        }
                        Err(err) => {
                            let mut entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
                            entry.last_error = Some(err.clone());
                            return Err(err);
                        }
                    };

                    let latency_ms = started.elapsed().as_millis() as u64;
                    let raw_envelope = json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "result": raw_call_result
                    });
                    let raw_unredacted = serde_json::to_string_pretty(&raw_envelope)
                        .unwrap_or_else(|_| raw_envelope.to_string());
                    let raw_json = scrub_string(&raw_unredacted, &secret_values, redact_secrets);

                    let mut call_result_val = raw_call_result;
                    PolyfillPipeline::transform_call_tool_result(
                        upstream_ver,
                        polyfills,
                        effective_output_schema.as_ref(),
                        &secret_values,
                        redact_secrets,
                        &mut call_result_val,
                    );

                    let is_error = call_result_val
                        .get("isError")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let content_blocks = call_result_val
                        .get("content")
                        .filter(|v| v.is_array())
                        .cloned();
                    let structured_content = call_result_val
                        .get("structuredContent")
                        .filter(|v| !v.is_null())
                        .cloned();
                    let preview_unredacted = extract_text_preview_from_result(&call_result_val);
                    let text_preview =
                        scrub_string(&preview_unredacted, &secret_values, redact_secrets);

                    return Ok(GatewayCallResult {
                        server_id: job.id.clone(),
                        tool_name: effective_tool,
                        latency_ms,
                        is_error,
                        raw_json,
                        text_preview,
                        content_blocks,
                        structured_content,
                        task: None,
                    });
                }

                let mut entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
                let mut params = json!({
                    "name": effective_tool,
                    "arguments": norm_args
                });
                if decision == CallDecision::PassthroughNativeTask
                    && let Some(t_req) = task_req
                    && let Some(obj) = params.as_object_mut()
                {
                    obj.insert("task".to_string(), t_req.clone());
                }

                let effective_timeout = override_timeout_ms
                    .map(|ms| ms.clamp(1_000, 1_800_000))
                    .unwrap_or(self.timeout_ms);

                let call_res = send_jsonrpc_with_recovery_on_entry(
                    job,
                    &mut entry,
                    "tools/call",
                    params,
                    effective_timeout,
                );

                if !job.standby && job.effective_mcp_transport() == McpTransport::Stdio {
                    entry.session = None;
                }

                let (resp, secret_values) = match call_res {
                    Ok(pair) => {
                        entry.last_error = None;
                        pair
                    }
                    Err(err) => {
                        entry.last_error = Some(err.clone());
                        return Err(err);
                    }
                };
                drop(entry);

                let latency_ms = started.elapsed().as_millis() as u64;
                let raw_unredacted =
                    serde_json::to_string_pretty(&resp).unwrap_or_else(|_| resp.to_string());
                let raw_json = scrub_string(&raw_unredacted, &secret_values, redact_secrets);

                if resp.get("error").is_some() {
                    let preview_unredacted = extract_text_preview(&resp);
                    let text_preview =
                        scrub_string(&preview_unredacted, &secret_values, redact_secrets);
                    return Ok(GatewayCallResult {
                        server_id: job.id.clone(),
                        tool_name: effective_tool,
                        latency_ms,
                        is_error: true,
                        raw_json,
                        text_preview,
                        content_blocks: None,
                        structured_content: None,
                        task: None,
                    });
                }

                let mut call_result_val = resp
                    .get("result")
                    .cloned()
                    .unwrap_or_else(|| json!({ "content": [] }));

                PolyfillPipeline::transform_call_tool_result(
                    upstream_ver,
                    polyfills,
                    effective_output_schema.as_ref(),
                    &secret_values,
                    redact_secrets,
                    &mut call_result_val,
                );

                let native_task = if decision == CallDecision::PassthroughNativeTask
                    && (call_result_val.get("task").is_some()
                        || call_result_val.get("resultType").and_then(Value::as_str)
                            == Some("task"))
                {
                    Some(call_result_val.clone())
                } else {
                    None
                };

                let is_error = call_result_val
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let content_blocks = call_result_val
                    .get("content")
                    .filter(|v| v.is_array())
                    .cloned();
                let structured_content = call_result_val
                    .get("structuredContent")
                    .filter(|v| !v.is_null())
                    .cloned();
                let preview_unredacted = extract_text_preview_from_result(&call_result_val);
                let text_preview =
                    scrub_string(&preview_unredacted, &secret_values, redact_secrets);

                Ok(GatewayCallResult {
                    server_id: job.id.clone(),
                    tool_name: effective_tool,
                    latency_ms,
                    is_error,
                    raw_json,
                    text_preview,
                    content_blocks,
                    structured_content,
                    task: native_task,
                })
            }
        }
    }

    /// Kill & wait all persistent standby sessions and cancel any running async polyfill tasks
    /// cleanly (called on FeatherHub quit).
    pub fn shutdown_all(&self) {
        let _ = self.task_store.cancel_all();
        let all_entries: Vec<Arc<Mutex<JobSessionEntry>>> = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, v)| v).collect()
        };
        for arc in all_entries {
            let mut entry = arc.lock().unwrap_or_else(|e| e.into_inner());
            entry.session = None;
        }
        self.bump_catalog_revision();
    }

    fn ensure_cached_tools_with_meta(
        &self,
        job: &JobDef,
    ) -> (
        Vec<McpToolSummary>,
        HashMap<String, GatewayToolMeta>,
        DownstreamCapabilities,
    ) {
        let entry_arc = self.get_or_create_entry(&job.id);
        let cur_vfp = job
            .is_virtual_mcp()
            .then(|| VirtualConfigFingerprint::from_job(job));
        {
            let entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
            if entry.catalog_loaded && (cur_vfp.is_none() || entry.virtual_fingerprint == cur_vfp)
            {
                return (
                    entry.tools.clone(),
                    entry.tool_metas.clone(),
                    entry.downstream_caps.clone(),
                );
            }
        }
        let _ = self.refresh_job_catalog(job);
        let entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
        (
            entry.tools.clone(),
            entry.tool_metas.clone(),
            entry.downstream_caps.clone(),
        )
    }

    fn fetch_tools_catalog_locked(
        &self,
        job: &JobDef,
        entry: &mut JobSessionEntry,
    ) -> Result<(Vec<(McpToolSummary, GatewayToolMeta)>, Vec<String>), String> {
        let mut all_tools: Vec<(McpToolSummary, GatewayToolMeta)> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut last_secrets: Vec<String> = Vec::new();

        for _page in 0..MAX_TOOLS_LIST_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let (resp, secrets) = send_jsonrpc_with_recovery_on_entry(
                job,
                entry,
                "tools/list",
                params,
                self.timeout_ms,
            )?;
            last_secrets = secrets;

            let (mut page_tools, next_cursor) = parse_tools_list_page(&resp)?;
            all_tools.append(&mut page_tools);
            match next_cursor {
                Some(c) if !c.is_empty() => cursor = Some(c),
                _ => break,
            }
        }

        Ok((all_tools, last_secrets))
    }
}

fn scrub_string(raw: &str, exact_secrets: &[String], redact_patterns: bool) -> String {
    if redact_patterns {
        policy::scrub_secret_values(raw, exact_secrets)
    } else {
        // ALWAYS scrub exact Keychain secret values even when generic pattern redaction is off!
        policy::scrub_exact_secret_values(raw, exact_secrets)
    }
}

fn build_semantic_warm_items(
    job: &JobDef,
    tools: &[McpToolSummary],
    semantic_cfg: Option<&SemanticConfig>,
) -> Option<Vec<(String, String)>> {
    semantic_cfg.filter(|c| c.enabled).map(|_| {
        tools
            .iter()
            .map(|t| {
                let schema_txt = extract_schema_search_text(&t.input_schema);
                (
                    format!("gw_tool:{}:{}", job.id, t.name),
                    format!(
                        "{} {} {} {} {}",
                        job.title,
                        job.id,
                        t.name,
                        t.description,
                        schema_txt.combined_raw()
                    ),
                )
            })
            .collect()
    })
}

fn apply_meta_to_hit(hit: &mut GatewayToolHit, meta: GatewayToolMeta) {
    hit.title = meta.title;
    hit.output_schema = meta.output_schema;
    hit.annotations = meta.annotations;
    hit.icons = (!meta.icons.is_empty()).then_some(meta.icons);
    hit.execution = meta.execution;
}

fn build_tool_hit(
    job: &JobDef,
    tool: McpToolSummary,
    meta: GatewayToolMeta,
    is_virtual: bool,
) -> GatewayToolHit {
    let mut hit = GatewayToolHit {
        server_id: job.id.clone(),
        server_title: job.title.clone(),
        direct_name: policy::format_gateway_direct_tool_name(&job.id, &tool.name),
        tool_name: tool.name,
        expose_mode: job.gateway_expose.as_str().to_string(),
        description: tool.description,
        input_schema: tool.input_schema,
        title: None,
        output_schema: None,
        annotations: None,
        icons: None,
        execution: None,
        is_virtual,
    };
    apply_meta_to_hit(&mut hit, meta);
    hit
}

fn send_jsonrpc_with_recovery_on_entry(
    job: &JobDef,
    entry: &mut JobSessionEntry,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<(Value, Vec<String>), String> {
    match job.effective_mcp_transport() {
        McpTransport::Stdio => stdio_request_with_recovery(job, entry, method, params, timeout_ms),
        McpTransport::LoopbackHttp => {
            http_request_with_recovery(job, entry, method, params, timeout_ms)
        }
    }
}

fn stdio_request_with_recovery(
    job: &JobDef,
    entry: &mut JobSessionEntry,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<(Value, Vec<String>), String> {
    let fp = JobConfigFingerprint::from_job(job);

    // Verify existing warm session matches config and is still alive.
    let mut reused_warm = false;
    if let Some(WarmSession::Stdio(s)) = entry.session.as_mut() {
        let alive = matches!(s.child.try_wait(), Ok(None));
        if s.fingerprint == fp && alive {
            reused_warm = true;
        } else {
            entry.session = None;
        }
    } else if entry.session.is_some() {
        entry.session = None;
    }

    if !reused_warm {
        let fresh = spawn_and_init_stdio_session(job, fp.clone(), timeout_ms)?;
        entry.server_name = fresh.server_name.clone();
        entry.server_version = fresh.server_version.clone();
        entry.protocol_version = fresh.protocol_version.clone();
        entry.downstream_caps = fresh.downstream_caps.clone();
        entry.session = Some(WarmSession::Stdio(fresh));
    }

    let first_attempt = match entry.session.as_mut() {
        Some(WarmSession::Stdio(s)) => {
            let secrets = s.secret_values.clone();
            stdio_send_request(s, method, params.clone(), timeout_ms).map(|val| (val, secrets))
        }
        _ => Err("Missing stdio session".to_string()),
    };

    match first_attempt {
        Ok(ok) => Ok(ok),
        Err(first_err) if reused_warm => {
            // Warm child died or pipe broke -> tear down, respawn + re-initialize ONCE, retry.
            entry.session = None;
            let fresh = spawn_and_init_stdio_session(job, fp, timeout_ms)?;
            entry.server_name = fresh.server_name.clone();
            entry.server_version = fresh.server_version.clone();
            entry.protocol_version = fresh.protocol_version.clone();
            entry.downstream_caps = fresh.downstream_caps.clone();
            entry.session = Some(WarmSession::Stdio(fresh));

            match entry.session.as_mut() {
                Some(WarmSession::Stdio(s)) => {
                    let secrets = s.secret_values.clone();
                    stdio_send_request(s, method, params, timeout_ms)
                        .map(|val| (val, secrets))
                        .map_err(|retry_err| {
                            format!("{retry_err} (after warm-session recovery from: {first_err})")
                        })
                }
                _ => Err(first_err),
            }
        }
        Err(err) => {
            // Session failed on fresh spawn -> tear down broken handle.
            entry.session = None;
            Err(err)
        }
    }
}

fn http_request_with_recovery(
    job: &JobDef,
    entry: &mut JobSessionEntry,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<(Value, Vec<String>), String> {
    let port = job
        .port
        .ok_or_else(|| format!("MCP LoopbackHttp job '{}' requires a port", job.title))?;
    let endpoint_path = job.effective_mcp_endpoint_path().to_string();
    policy::validate_loopback_http_request(port, "POST", &endpoint_path)?;

    let fp = JobConfigFingerprint::from_job(job);
    let mut reused_warm = false;
    if let Some(WarmSession::LoopbackHttp(s)) = entry.session.as_ref() {
        if s.fingerprint == fp {
            reused_warm = true;
        } else {
            entry.session = None;
        }
    } else if entry.session.is_some() {
        entry.session = None;
    }

    if !reused_warm {
        // Ensure managed loopback HTTP server is started when port isn't listening yet.
        ensure_http_server_listening(job, port);
        let fresh = init_http_session(job, port, &endpoint_path, fp.clone(), timeout_ms)?;
        entry.server_name = fresh.server_name.clone();
        entry.server_version = fresh.server_version.clone();
        entry.protocol_version = fresh.protocol_version.clone();
        entry.downstream_caps = fresh.downstream_caps.clone();
        entry.session = Some(WarmSession::LoopbackHttp(fresh));
    }

    let first_attempt = match entry.session.as_mut() {
        Some(WarmSession::LoopbackHttp(s)) => {
            http_send_request(s, method, params.clone(), timeout_ms)
        }
        _ => Err(HttpCallError::Fatal("Missing HTTP session".to_string())),
    };

    match first_attempt {
        Ok((val, secrets)) => Ok((val, secrets)),
        Err(HttpCallError::SessionExpired(reason)) if reused_warm => {
            // Transparently re-initialize session + notifications/initialized and retry ONCE.
            entry.session = None;
            ensure_http_server_listening(job, port);
            let fresh = init_http_session(job, port, &endpoint_path, fp, timeout_ms)?;
            entry.server_name = fresh.server_name.clone();
            entry.server_version = fresh.server_version.clone();
            entry.protocol_version = fresh.protocol_version.clone();
            entry.downstream_caps = fresh.downstream_caps.clone();
            entry.session = Some(WarmSession::LoopbackHttp(fresh));

            match entry.session.as_mut() {
                Some(WarmSession::LoopbackHttp(s)) => {
                    http_send_request(s, method, params, timeout_ms).map_err(|e| {
                        format!(
                            "{} (after session re-init from: {reason})",
                            e.into_message()
                        )
                    })
                }
                _ => Err(reason),
            }
        }
        Err(err) => {
            if matches!(err, HttpCallError::SessionExpired(_)) {
                entry.session = None;
            }
            Err(err.into_message())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_mcp_tool_for_task(
    entry_arc: &Arc<Mutex<JobSessionEntry>>,
    job: &JobDef,
    tool_name: &str,
    arguments: Value,
    base_timeout_ms: u64,
    override_timeout_ms: Option<u64>,
    task_store: &PolyfillTaskStore,
    task_id: &str,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<(Value, Vec<String>), String> {
    let effective_timeout = override_timeout_ms
        .map(|ms| ms.clamp(1_000, 1_800_000))
        .unwrap_or_else(|| base_timeout_ms.max(30_000));
    let params = json!({
        "name": tool_name,
        "arguments": arguments
    });

    // For non-standby Stdio jobs, spawn an isolated ephemeral session so we neither block
    // `entry_arc` nor leak a child on task cancellation (wired directly to its pgid).
    let (resp, secret_values) =
        if !job.standby && job.effective_mcp_transport() == McpTransport::Stdio {
            let fp = JobConfigFingerprint::from_job(job);
            let mut session = spawn_and_init_stdio_session(job, fp, effective_timeout)?;
            let pgid = session.pgid;
            let registered = task_store.register_cancel_hook(
                task_id,
                Box::new(move || {
                    kill_process_group_signal(pgid);
                }),
            );
            if !registered || cancel_flag.load(Ordering::SeqCst) {
                return Err("Task was cancelled".to_string());
            }
            let secrets = session.secret_values.clone();
            let val = stdio_send_request(&mut session, "tools/call", params, effective_timeout)?;
            (val, secrets)
        } else {
            let mut entry = entry_arc.lock().unwrap_or_else(|e| e.into_inner());
            if cancel_flag.load(Ordering::SeqCst) {
                return Err("Task was cancelled".to_string());
            }
            send_jsonrpc_with_recovery_on_entry(
                job,
                &mut entry,
                "tools/call",
                params,
                effective_timeout,
            )?
        };

    if let Some(err) = resp.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(policy::scrub_exact_secret_values(&msg, &secret_values));
    }

    let result_val = resp
        .get("result")
        .cloned()
        .unwrap_or_else(|| json!({ "content": [] }));
    Ok((result_val, secret_values))
}

// ============================================================================
// Stdio Session Helpers
// ============================================================================

fn kill_process_group_signal(pgid: i32) {
    let self_pid = std::process::id() as i32;
    if pgid <= 1 || pgid == self_pid {
        return;
    }
    unsafe {
        libc::kill(-pgid, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_millis(120);
    while Instant::now() < deadline {
        let alive = unsafe { libc::kill(-pgid, 0) } == 0;
        if !alive {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
}

fn terminate_child_group(child: &mut Child, pgid: i32) {
    let self_pid = std::process::id() as i32;
    if pgid > 1 && pgid != self_pid {
        unsafe {
            libc::kill(-pgid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(180);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(15));
        }
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_stdio_process(
    job: &JobDef,
    fingerprint: JobConfigFingerprint,
) -> Result<StdioWarmSession, String> {
    let (merged_env, secret_values) = resolve_job_runtime_env(job);
    let mut cmd = build_job_command_with_env(job, &[], &merged_env)?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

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
        .map_err(|e| format!("Failed to spawn MCP stdio job '{}': {e}", job.title))?;
    let pid = child.id();
    let pgid = pid as i32;

    let stdin = match child.stdin.take() {
        Some(s) => s,
        None => {
            terminate_child_group(&mut child, pgid);
            return Err("Failed to attach stdin to MCP gateway child".to_string());
        }
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            terminate_child_group(&mut child, pgid);
            return Err("Failed to attach stdout to MCP gateway child".to_string());
        }
    };
    let stderr = child.stderr.take();

    let (stdout_tx, stdout_rx) = mpsc::channel::<Result<String, String>>();
    thread::Builder::new()
        .name(format!("fh-gw-stdout-{pid}"))
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = stdout_tx.send(Err("EOF".to_string()));
                        break;
                    }
                    Ok(_) => {
                        if stdout_tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = stdout_tx.send(Err(e.to_string()));
                        break;
                    }
                }
            }
        })
        .map_err(|e| {
            terminate_child_group(&mut child, pgid);
            format!("Failed to spawn MCP stdout reader thread: {e}")
        })?;

    let (stderr_tx, stderr_rx) = mpsc::channel::<String>();
    if let Some(err_stream) = stderr {
        let _ = thread::Builder::new()
            .name(format!("fh-gw-stderr-{pid}"))
            .spawn(move || {
                let reader = BufReader::new(err_stream);
                for line in reader.lines().flatten() {
                    if stderr_tx.send(line).is_err() {
                        break;
                    }
                }
            });
    }

    Ok(StdioWarmSession {
        child,
        pgid,
        pid,
        stdin,
        stdout_rx,
        stderr_rx,
        next_id: 1,
        server_name: String::new(),
        server_version: String::new(),
        protocol_version: McpProtocolVersion::V2025_03_26.as_str().to_string(),
        downstream_caps: DownstreamCapabilities::default(),
        secret_values,
        fingerprint,
    })
}

fn spawn_and_init_stdio_session(
    job: &JobDef,
    fingerprint: JobConfigFingerprint,
    timeout_ms: u64,
) -> Result<StdioWarmSession, String> {
    let probe_versions = McpProtocolVersion::DOWNSTREAM_PROBE_ORDER;
    let mut session_opt: Option<StdioWarmSession> = None;
    let mut last_err = String::new();

    for (idx, &probed_ver) in probe_versions.iter().enumerate() {
        let is_last = idx + 1 == probe_versions.len();

        let need_spawn = match session_opt.as_mut() {
            Some(s) => !matches!(s.child.try_wait(), Ok(None)),
            None => true,
        };
        if need_spawn {
            session_opt = Some(spawn_stdio_process(job, fingerprint.clone())?);
        }

        let session = session_opt.as_mut().unwrap();
        let req_id = session.next_id;
        session.next_id = session.next_id.saturating_add(1);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);

        let init_req = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "initialize",
            "params": {
                "protocolVersion": probed_ver.as_str(),
                "capabilities": {},
                "clientInfo": {
                    "name": "feather-hub-gateway",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        });

        let write_res = writeln!(session.stdin, "{init_req}")
            .and_then(|_| session.stdin.flush())
            .map_err(|e| {
                policy::scrub_exact_secret_values(
                    &format!("Failed writing MCP initialize: {e}"),
                    &session.secret_values,
                )
            });
        if let Err(err) = write_res {
            if !is_last {
                session_opt = None;
                last_err = err;
                continue;
            }
            return Err(err);
        }

        let init_resp = match stdio_read_response(
            &session.stdout_rx,
            req_id,
            deadline,
            &session.stderr_rx,
        ) {
            Ok(resp) => resp,
            Err(err) => {
                let scrubbed = policy::scrub_exact_secret_values(&err, &session.secret_values);
                if !is_last && (scrubbed.contains("closed") || scrubbed.contains("exited")) {
                    session_opt = None;
                    last_err = scrubbed;
                    continue;
                }
                return Err(scrubbed);
            }
        };

        if !is_last && is_protocol_version_rejection(&init_resp) {
            last_err = policy::scrub_exact_secret_values(
                &format!(
                    "MCP initialize rejected {}: {}",
                    probed_ver.as_str(),
                    init_resp["error"]
                ),
                &session.secret_values,
            );
            continue;
        }

        let (server_name, server_version, protocol_version, downstream_caps) =
            parse_initialize_meta(&init_resp, probed_ver)
                .map_err(|e| policy::scrub_exact_secret_values(&e, &session.secret_values))?;
        session.server_name = server_name;
        session.server_version = server_version;
        session.protocol_version = protocol_version;
        session.downstream_caps = downstream_caps;

        // 2. notifications/initialized
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        });
        writeln!(session.stdin, "{notif}")
            .and_then(|_| session.stdin.flush())
            .map_err(|e| {
                policy::scrub_exact_secret_values(
                    &format!("Failed writing MCP notifications/initialized: {e}"),
                    &session.secret_values,
                )
            })?;

        return Ok(session_opt.unwrap());
    }

    Err(if last_err.is_empty() {
        "MCP initialize failed across all probed protocol versions".to_string()
    } else {
        last_err
    })
}

fn stdio_send_request(
    session: &mut StdioWarmSession,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<Value, String> {
    let req_id = session.next_id;
    session.next_id = session.next_id.saturating_add(1);
    let payload = json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": method,
        "params": params
    });

    writeln!(session.stdin, "{payload}")
        .and_then(|_| session.stdin.flush())
        .map_err(|e| {
            policy::scrub_exact_secret_values(
                &format!("Failed writing MCP '{method}' request: {e}"),
                &session.secret_values,
            )
        })?;

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    stdio_read_response(&session.stdout_rx, req_id, deadline, &session.stderr_rx)
        .map_err(|e| policy::scrub_exact_secret_values(&e, &session.secret_values))
}

fn stdio_read_response(
    rx: &mpsc::Receiver<Result<String, String>>,
    expected_id: u64,
    deadline: Instant,
    stderr_rx: &mpsc::Receiver<String>,
) -> Result<Value, String> {
    loop {
        let now = Instant::now();
        if now >= deadline {
            let hint = drain_stderr_hint(stderr_rx);
            return Err(format!(
                "MCP gateway stdio timed out waiting for JSON-RPC id={expected_id}{hint}"
            ));
        }
        let wait = deadline.saturating_duration_since(now);
        match rx.recv_timeout(wait) {
            Ok(Ok(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                    if jsonrpc_id_matches(&val, expected_id) {
                        return Ok(val);
                    }
                }
            }
            Ok(Err(err)) => {
                let hint = drain_stderr_hint(stderr_rx);
                return Err(format!("MCP gateway stdio server closed ({err}){hint}"));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let hint = drain_stderr_hint(stderr_rx);
                return Err(format!(
                    "MCP gateway stdio timed out waiting for JSON-RPC id={expected_id}{hint}"
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let hint = drain_stderr_hint(stderr_rx);
                return Err(format!(
                    "MCP gateway stdio server exited before responding to id={expected_id}{hint}"
                ));
            }
        }
    }
}

fn drain_stderr_hint(stderr_rx: &mpsc::Receiver<String>) -> String {
    let mut lines = Vec::new();
    while let Ok(line) = stderr_rx.try_recv() {
        if !line.trim().is_empty() {
            if lines.len() >= 6 {
                lines.remove(0);
            }
            lines.push(line);
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        let joined = lines.join(" | ");
        let clipped: String = joined.chars().take(400).collect();
        format!(" [stderr: {clipped}]")
    }
}

// ============================================================================
// Loopback HTTP Session Helpers
// ============================================================================

enum HttpCallError {
    SessionExpired(String),
    Fatal(String),
}

impl HttpCallError {
    fn into_message(self) -> String {
        match self {
            HttpCallError::SessionExpired(m) | HttpCallError::Fatal(m) => m,
        }
    }
}

fn ensure_http_server_listening(job: &JobDef, port: u16) {
    if job.command.trim().is_empty() || is_loopback_port_listening(port) {
        return;
    }
    if jobs::shared_supervisor().start_or_run_job(job, &[]).is_err() {
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(HTTP_AUTOSTART_WAIT_MS);
    while Instant::now() < deadline {
        if is_loopback_port_listening(port) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn init_http_session(
    job: &JobDef,
    port: u16,
    endpoint_path: &str,
    fingerprint: JobConfigFingerprint,
    timeout_ms: u64,
) -> Result<HttpWarmSession, String> {
    let (_env, secret_values) = resolve_job_runtime_env(job);
    let base_headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        (
            "Accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
    ];

    let probe_versions = McpProtocolVersion::DOWNSTREAM_PROBE_ORDER;
    let mut last_err = String::new();

    for (idx, &probed_ver) in probe_versions.iter().enumerate() {
        let is_last = idx + 1 == probe_versions.len();
        let req_id = (idx + 1) as u64;

        let init_body = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "initialize",
            "params": {
                "protocolVersion": probed_ver.as_str(),
                "capabilities": {},
                "clientInfo": {
                    "name": "feather-hub-gateway",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        })
        .to_string();

        let init_http = job_probe::send_loopback_http(&HttpTestRequest {
            port,
            method: "POST".to_string(),
            path: endpoint_path.to_string(),
            headers: base_headers.clone(),
            body: init_body,
            timeout_ms,
        })
        .map_err(|e| policy::scrub_exact_secret_values(&e, &secret_values))?;

        if init_http.status_code == 400 && !is_last {
            let lc = init_http.body.to_ascii_lowercase();
            let json_reject = serde_json::from_str::<Value>(init_http.body.trim())
                .ok()
                .is_some_and(|v| is_protocol_version_rejection(&v));
            if json_reject
                || lc.contains("protocol")
                || lc.contains("version")
                || lc.contains("unsupported")
            {
                last_err = policy::scrub_exact_secret_values(
                    &format!(
                        "MCP HTTP initialize rejected {} (HTTP 400)",
                        probed_ver.as_str()
                    ),
                    &secret_values,
                );
                continue;
            }
        }

        let session_id =
            header_value_ci(&init_http.headers, "mcp-session-id").map(|s| s.to_string());
        let init_json = extract_jsonrpc_from_http(&init_http, req_id)
            .map_err(|e| policy::scrub_exact_secret_values(&e, &secret_values))?;

        if !is_last && is_protocol_version_rejection(&init_json) {
            last_err = policy::scrub_exact_secret_values(
                &format!(
                    "MCP HTTP initialize rejected {}: {}",
                    probed_ver.as_str(),
                    init_json["error"]
                ),
                &secret_values,
            );
            continue;
        }

        let (server_name, server_version, protocol_version, downstream_caps) =
            parse_initialize_meta(&init_json, probed_ver)
                .map_err(|e| policy::scrub_exact_secret_values(&e, &secret_values))?;

        let mut notif_headers = base_headers;
        if let Some(ref sid) = session_id {
            notif_headers.push(("Mcp-Session-Id".to_string(), sid.clone()));
        }
        notif_headers.push(("MCP-Protocol-Version".to_string(), protocol_version.clone()));

        let notif_body = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        })
        .to_string();
        let _ = job_probe::send_loopback_http(&HttpTestRequest {
            port,
            method: "POST".to_string(),
            path: endpoint_path.to_string(),
            headers: notif_headers,
            body: notif_body,
            timeout_ms,
        });

        return Ok(HttpWarmSession {
            port,
            endpoint_path: endpoint_path.to_string(),
            session_id,
            server_name,
            server_version,
            protocol_version,
            downstream_caps,
            next_id: req_id + 1,
            secret_values,
            fingerprint,
        });
    }

    Err(if last_err.is_empty() {
        "MCP HTTP initialize failed across all probed protocol versions".to_string()
    } else {
        last_err
    })
}

fn http_send_request(
    session: &mut HttpWarmSession,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<(Value, Vec<String>), HttpCallError> {
    let req_id = session.next_id;
    session.next_id = session.next_id.saturating_add(1);

    let mut headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        (
            "Accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
        (
            "MCP-Protocol-Version".to_string(),
            session.protocol_version.clone(),
        ),
    ];
    if let Some(ref sid) = session.session_id {
        headers.push(("Mcp-Session-Id".to_string(), sid.clone()));
    }

    let body = json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": method,
        "params": params
    })
    .to_string();

    let resp = job_probe::send_loopback_http(&HttpTestRequest {
        port: session.port,
        method: "POST".to_string(),
        path: session.endpoint_path.clone(),
        headers,
        body,
        timeout_ms,
    })
    .map_err(|e| {
        let scrubbed = policy::scrub_exact_secret_values(&e, &session.secret_values);
        if scrubbed.contains("Failed to connect") || scrubbed.contains("Connection closed") {
            HttpCallError::SessionExpired(scrubbed)
        } else {
            HttpCallError::Fatal(scrubbed)
        }
    })?;

    if is_http_session_expired(&resp) {
        let snippet: String = resp.body.chars().take(200).collect();
        return Err(HttpCallError::SessionExpired(
            policy::scrub_exact_secret_values(
                &format!(
                    "MCP HTTP session expired ({} {}): {}",
                    resp.status_code, resp.status_text, snippet
                ),
                &session.secret_values,
            ),
        ));
    }

    if let Some(new_sid) = header_value_ci(&resp.headers, "mcp-session-id") {
        if !new_sid.is_empty() {
            session.session_id = Some(new_sid.to_string());
        }
    }

    let val = extract_jsonrpc_from_http(&resp, req_id).map_err(|e| {
        HttpCallError::Fatal(policy::scrub_exact_secret_values(&e, &session.secret_values))
    })?;

    if is_jsonrpc_session_error(&val) {
        return Err(HttpCallError::SessionExpired(
            policy::scrub_exact_secret_values(
                &format!("MCP HTTP server reported session error: {}", val["error"]),
                &session.secret_values,
            ),
        ));
    }

    Ok((val, session.secret_values.clone()))
}

fn is_http_session_expired(resp: &HttpTestResponse) -> bool {
    if matches!(resp.status_code, 401 | 404) {
        return true;
    }
    if resp.status_code == 400 {
        let lc = resp.body.to_ascii_lowercase();
        if lc.contains("session") || lc.contains("not initialized") {
            return true;
        }
    }
    false
}

fn is_jsonrpc_session_error(val: &Value) -> bool {
    let Some(msg) = val.pointer("/error/message").and_then(|v| v.as_str()) else {
        return false;
    };
    let lc = msg.to_ascii_lowercase();
    lc.contains("session expired")
        || lc.contains("invalid session")
        || lc.contains("unknown session")
        || lc.contains("not initialized")
}

fn is_protocol_version_rejection(resp: &Value) -> bool {
    let Some(err) = resp.get("error") else {
        return false;
    };
    if err.get("code").and_then(Value::as_i64) == Some(-32602) {
        return true;
    }
    if let Some(msg) = err.get("message").and_then(Value::as_str) {
        let lc = msg.to_ascii_lowercase();
        if lc.contains("protocol") || lc.contains("version") || lc.contains("unsupported") {
            return true;
        }
    }
    false
}

// ============================================================================
// Non-MCP -> Virtual MCP Service Executor (`OneShot`, `Server`, `Cron`)
// ============================================================================

fn default_virtual_oneshot_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "args": {
                "type": "array",
                "items": { "type": "string" }
            }
        }
    })
}

fn convert_virtual_annotations(src: &VirtualToolAnnotations) -> Option<ToolAnnotations> {
    let ann = ToolAnnotations {
        title: src.title.clone(),
        read_only_hint: src.read_only_hint,
        destructive_hint: src.destructive_hint,
        idempotent_hint: src.idempotent_hint,
        open_world_hint: src.open_world_hint,
    };
    if ann.is_empty() {
        None
    } else {
        Some(ann)
    }
}

fn non_empty_schema_object(val: &Value) -> Option<Value> {
    val.as_object()
        .filter(|m| !m.is_empty())
        .map(|_| val.clone())
}

enum VirtualServerTarget {
    ExplicitTool(VirtualHttpToolSpec),
    Preset(HttpPreset),
}

struct VirtualServerBinding {
    summary: McpToolSummary,
    meta: GatewayToolMeta,
    target: VirtualServerTarget,
}

fn build_virtual_server_bindings(
    job: &JobDef,
    adapter: &VirtualMcpAdapterConfig,
) -> Vec<VirtualServerBinding> {
    if job.port.is_none() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut used_names: HashSet<String> = HashSet::new();

    // 1. Explicit `http_tools` take priority on exact names.
    for spec in &adapter.http_tools {
        let name = spec.name.trim();
        if name.is_empty() || !used_names.insert(name.to_string()) {
            continue;
        }
        let description = if !spec.description.trim().is_empty() {
            spec.description.clone()
        } else {
            format!(
                "{} {} on {}",
                spec.method.trim().to_ascii_uppercase(),
                spec.path_template,
                job.title
            )
        };
        let input_schema = non_empty_schema_object(&spec.input_schema)
            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));

        let mut ann = ToolAnnotations::from_virtual_http_method(&spec.method);
        if let Some(ref custom_va) = spec.annotations
            && let Some(custom) = convert_virtual_annotations(custom_va)
        {
            ann.merge_from(&custom, true);
        }
        let meta = GatewayToolMeta {
            title: Some(name.to_string()),
            output_schema: spec
                .output_schema
                .as_ref()
                .and_then(non_empty_schema_object),
            annotations: (!ann.is_empty()).then_some(ann),
            icons: Vec::new(),
            execution: None,
        };

        out.push(VirtualServerBinding {
            summary: McpToolSummary {
                name: name.to_string(),
                description,
                input_schema,
            },
            meta,
            target: VirtualServerTarget::ExplicitTool(spec.clone()),
        });
    }

    // 2. Auto-expose `job.http_presets` avoiding collisions with explicit `http_tools`.
    if adapter.expose_http_presets {
        for preset in &job.http_presets {
            let base = JobDef::effective_virtual_tool_slug(&preset.name);
            let name = if !used_names.contains(&base) {
                base
            } else {
                let mut candidate = format!("preset_{base}");
                let mut suffix = 2usize;
                while used_names.contains(&candidate) {
                    candidate = format!("preset_{base}_{suffix}");
                    suffix += 1;
                }
                candidate
            };
            used_names.insert(name.clone());

            let method_upper = preset.method.trim().to_ascii_uppercase();
            let path_display = if preset.path.trim().is_empty() {
                "/"
            } else {
                preset.path.trim()
            };
            let description = format!(
                "HTTP preset '{}' ({} {}) on {}",
                preset.name, method_upper, path_display, job.title
            );
            let ann = ToolAnnotations::from_virtual_http_method(&preset.method);
            let meta = GatewayToolMeta {
                title: Some(preset.name.clone()),
                output_schema: None,
                annotations: (!ann.is_empty()).then_some(ann),
                icons: Vec::new(),
                execution: None,
            };

            out.push(VirtualServerBinding {
                summary: McpToolSummary {
                    name,
                    description,
                    input_schema: json!({ "type": "object", "properties": {} }),
                },
                meta,
                target: VirtualServerTarget::Preset(preset.clone()),
            });
        }
    }

    out
}

/// Pure local catalog synthesis for opted-in Virtual MCP services (`OneShot`, `Server`, `Cron`).
/// Zero child processes spawned.
fn synthesize_virtual_tools(
    job: &JobDef,
) -> (Vec<McpToolSummary>, HashMap<String, GatewayToolMeta>) {
    let Some(adapter) = job.mcp_adapter.as_ref().filter(|a| a.enabled) else {
        return (Vec::new(), HashMap::new());
    };

    let mut tools = Vec::new();
    let mut metas = HashMap::new();

    match job.kind {
        JobKind::OneShot => {
            let name = adapter.effective_tool_name();
            let description = if !job.description.trim().is_empty() {
                job.description.clone()
            } else {
                job.title.clone()
            };
            let input_schema = non_empty_schema_object(&adapter.input_schema)
                .unwrap_or_else(default_virtual_oneshot_input_schema);
            let meta = GatewayToolMeta {
                title: (!job.title.trim().is_empty()).then(|| job.title.clone()),
                output_schema: adapter
                    .output_schema
                    .as_ref()
                    .and_then(non_empty_schema_object),
                annotations: adapter
                    .annotations
                    .as_ref()
                    .and_then(convert_virtual_annotations),
                icons: Vec::new(),
                execution: None,
            };
            metas.insert(name.clone(), meta);
            tools.push(McpToolSummary {
                name,
                description,
                input_schema,
            });
        }
        JobKind::Server => {
            for binding in build_virtual_server_bindings(job, adapter) {
                metas.insert(binding.summary.name.clone(), binding.meta);
                tools.push(binding.summary);
            }
        }
        JobKind::Cron => {
            if adapter.expose_cron_status {
                let sched = job
                    .cron_expr
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("unscheduled");
                let description = format!(
                    "Inspect schedule, enabled state, last run, and next run for cron job '{}' ({})",
                    job.title, sched
                );
                let meta = GatewayToolMeta {
                    title: Some(format!("{} Status", job.title)),
                    output_schema: None,
                    annotations: Some(ToolAnnotations {
                        title: Some(format!("{} Status", job.title)),
                        read_only_hint: Some(true),
                        destructive_hint: Some(false),
                        idempotent_hint: Some(true),
                        open_world_hint: Some(false),
                    }),
                    icons: Vec::new(),
                    execution: None,
                };
                metas.insert("status".to_string(), meta);
                tools.push(McpToolSummary {
                    name: "status".to_string(),
                    description,
                    input_schema: json!({ "type": "object", "properties": {} }),
                });
            }
            if adapter.expose_cron_trigger {
                let description = if !job.description.trim().is_empty() {
                    format!("Trigger cron job '{}': {}", job.title, job.description)
                } else {
                    format!("Trigger cron job '{}' immediately", job.title)
                };
                let input_schema = non_empty_schema_object(&adapter.input_schema)
                    .unwrap_or_else(default_virtual_oneshot_input_schema);
                let mut ann = ToolAnnotations {
                    title: Some(format!("Trigger {}", job.title)),
                    read_only_hint: Some(false),
                    destructive_hint: None,
                    idempotent_hint: Some(false),
                    open_world_hint: None,
                };
                if let Some(ref custom_va) = adapter.annotations
                    && let Some(custom) = convert_virtual_annotations(custom_va)
                {
                    ann.merge_from(&custom, true);
                }
                let meta = GatewayToolMeta {
                    title: Some(format!("Trigger {}", job.title)),
                    output_schema: adapter
                        .output_schema
                        .as_ref()
                        .and_then(non_empty_schema_object),
                    annotations: Some(ann),
                    icons: Vec::new(),
                    execution: None,
                };
                metas.insert("trigger".to_string(), meta);
                tools.push(McpToolSummary {
                    name: "trigger".to_string(),
                    description,
                    input_schema,
                });
            }
        }
        JobKind::Mcp => {}
    }

    (tools, metas)
}

fn read_bounded_pipe<R: Read>(mut reader: R, cap: usize) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < cap {
                    let take = (cap - out.len()).min(n);
                    out.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    (out, truncated)
}

fn extract_virtual_argv(arguments: &Value) -> Result<Vec<String>, String> {
    match arguments {
        Value::Null => Ok(Vec::new()),
        Value::Object(map) => {
            if let Some(args_val) = map.get("args") {
                let arr = args_val.as_array().ok_or_else(|| {
                    "Virtual argv parameter 'args' must be an array of strings".to_string()
                })?;
                let mut argv = Vec::with_capacity(arr.len());
                for item in arr {
                    match item {
                        Value::String(s) => argv.push(s.clone()),
                        Value::Number(n) => argv.push(n.to_string()),
                        Value::Bool(b) => argv.push(b.to_string()),
                        _ => {
                            return Err(
                                "Each element of 'args' must be a string, number, or boolean"
                                    .to_string(),
                            );
                        }
                    }
                }
                return Ok(argv);
            }

            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut argv = Vec::new();
            for key in keys {
                let Some(val) = map.get(key) else {
                    continue;
                };
                match val {
                    Value::Null => {}
                    Value::String(s) => argv.push(s.clone()),
                    Value::Number(n) => argv.push(n.to_string()),
                    Value::Bool(b) => argv.push(b.to_string()),
                    _ => {
                        return Err(format!(
                            "Virtual argv parameter '{key}' must be a scalar string, number, or boolean"
                        ));
                    }
                }
            }
            Ok(argv)
        }
        _ => Err("Virtual tool arguments must be a JSON object".to_string()),
    }
}

fn execute_virtual_tool_internal(
    job: &JobDef,
    tool_name: &str,
    arguments: &Value,
    timeout_override_ms: Option<u64>,
    cancel_ctx: Option<(&PolyfillTaskStore, &str, &Arc<AtomicBool>)>,
) -> Result<(Value, Vec<String>), String> {
    let adapter = job
        .mcp_adapter
        .as_ref()
        .filter(|a| a.enabled)
        .ok_or_else(|| format!("Virtual MCP adapter is not enabled on job '{}'", job.id))?;

    let effective_timeout_ms = timeout_override_ms
        .unwrap_or_else(|| adapter.effective_timeout_ms())
        .clamp(
            jobs::MIN_VIRTUAL_ADAPTER_TIMEOUT_MS,
            jobs::MAX_VIRTUAL_ADAPTER_TIMEOUT_MS,
        );

    match job.kind {
        JobKind::OneShot => {
            let expected_name = adapter.effective_tool_name();
            if tool_name != expected_name {
                return Err(format!(
                    "Unknown virtual tool '{tool_name}' on OneShot job '{}' (expected '{expected_name}')",
                    job.id
                ));
            }
            execute_virtual_command_tool(
                job,
                adapter,
                tool_name,
                arguments,
                effective_timeout_ms,
                cancel_ctx,
            )
        }
        JobKind::Server => execute_virtual_server_tool(
            job,
            adapter,
            tool_name,
            arguments,
            effective_timeout_ms,
        ),
        JobKind::Cron => match tool_name {
            "status" => {
                if !adapter.expose_cron_status {
                    return Err(format!(
                        "Cron status tool is disabled on job '{}' (expose_cron_status is false)",
                        job.id
                    ));
                }
                Ok((execute_virtual_cron_status(job), Vec::new()))
            }
            "trigger" => {
                if !adapter.expose_cron_trigger {
                    return Err(format!(
                        "Cron trigger tool is disabled on job '{}' (expose_cron_trigger is false)",
                        job.id
                    ));
                }
                execute_virtual_command_tool(
                    job,
                    adapter,
                    tool_name,
                    arguments,
                    effective_timeout_ms,
                    cancel_ctx,
                )
            }
            other => Err(format!(
                "Unknown virtual tool '{other}' on Cron job '{}'",
                job.id
            )),
        },
        JobKind::Mcp => Err(format!(
            "Job '{}' is a native MCP server, not a virtual service",
            job.id
        )),
    }
}

fn execute_virtual_command_tool(
    job: &JobDef,
    adapter: &VirtualMcpAdapterConfig,
    tool_name: &str,
    arguments: &Value,
    timeout_ms: u64,
    cancel_ctx: Option<(&PolyfillTaskStore, &str, &Arc<AtomicBool>)>,
) -> Result<(Value, Vec<String>), String> {
    if let Some((_, _, cancel_flag)) = cancel_ctx
        && cancel_flag.load(Ordering::SeqCst)
    {
        return Err("Task was cancelled".to_string());
    }

    let (mut merged_env, secret_values) = resolve_job_runtime_env(job);

    let (argv, stdin_bytes): (Vec<String>, Option<Vec<u8>>) = match adapter.arg_mode {
        VirtualArgMode::Argv => (extract_virtual_argv(arguments)?, None),
        VirtualArgMode::StdinJson => {
            let bytes = serde_json::to_vec(arguments)
                .map_err(|e| format!("Failed to serialize stdin_json arguments: {e}"))?;
            (Vec::new(), Some(bytes))
        }
        VirtualArgMode::Env => {
            let empty_map = serde_json::Map::new();
            let args_map = match arguments {
                Value::Object(m) => m,
                Value::Null => &empty_map,
                _ => {
                    return Err(
                        "Virtual env mode requires arguments to be a JSON object".to_string()
                    );
                }
            };
            let mut keys: Vec<&String> = args_map.keys().collect();
            keys.sort();
            for key in keys {
                let Some(val) = args_map.get(key) else {
                    continue;
                };
                if val.is_null() {
                    continue;
                }
                let env_key =
                    JobDef::validate_virtual_env_key(&adapter.env_prefix, key, &job.secret_env_keys)?;
                let val_str = match val {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    other => serde_json::to_string(other)
                        .map_err(|e| format!("Failed serializing env argument '{key}': {e}"))?,
                };
                if val_str.contains('\0') {
                    return Err(format!(
                        "Virtual env argument '{key}' contains forbidden NUL byte"
                    ));
                }
                if let Some(existing) = merged_env.iter_mut().find(|(k, _)| k == &env_key) {
                    existing.1 = val_str;
                } else {
                    merged_env.push((env_key, val_str));
                }
            }
            (Vec::new(), None)
        }
    };

    let mut cmd = build_job_command_with_env(job, &argv, &merged_env)?;
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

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
        .map_err(|e| format!("Failed to spawn virtual tool '{}/{}': {e}", job.id, tool_name))?;
    let pgid = child.id() as i32;

    if let Some((task_store, task_id, cancel_flag)) = cancel_ctx {
        let pgid_for_hook = pgid;
        let registered = task_store.register_cancel_hook(
            task_id,
            Box::new(move || {
                kill_process_group_signal(pgid_for_hook);
            }),
        );
        if !registered || cancel_flag.load(Ordering::SeqCst) {
            terminate_child_group(&mut child, pgid);
            return Err("Task was cancelled".to_string());
        }
    }

    // Write stdin_json payload in a helper thread and close EOF so pipes can never deadlock.
    let stdin_writer = if let (Some(bytes), Some(mut stdin_pipe)) = (stdin_bytes, child.stdin.take())
    {
        Some(thread::spawn(move || {
            let _ = stdin_pipe.write_all(&bytes);
            let _ = stdin_pipe.flush();
            drop(stdin_pipe);
        }))
    } else {
        None
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_thr = thread::spawn(move || match stdout_pipe {
        Some(pipe) => read_bounded_pipe(pipe, MAX_VIRTUAL_STDIO_BYTES),
        None => (Vec::new(), false),
    });
    let stderr_thr = thread::spawn(move || match stderr_pipe {
        Some(pipe) => read_bounded_pipe(pipe, MAX_VIRTUAL_STDIO_BYTES),
        None => (Vec::new(), false),
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let status = loop {
        if let Some((_, _, cancel_flag)) = cancel_ctx
            && cancel_flag.load(Ordering::SeqCst)
        {
            terminate_child_group(&mut child, pgid);
            let _ = stdout_thr.join();
            let _ = stderr_thr.join();
            if let Some(w) = stdin_writer {
                let _ = w.join();
            }
            return Err("Task was cancelled".to_string());
        }

        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    terminate_child_group(&mut child, pgid);
                    let _ = stdout_thr.join();
                    let _ = stderr_thr.join();
                    if let Some(w) = stdin_writer {
                        let _ = w.join();
                    }
                    return Err(format!(
                        "Virtual tool '{}/{}' timed out after {timeout_ms} ms",
                        job.id, tool_name
                    ));
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                terminate_child_group(&mut child, pgid);
                return Err(format!("Failed waiting on virtual tool child: {e}"));
            }
        }
    };

    if let Some(w) = stdin_writer {
        let _ = w.join();
    }
    let (stdout_raw, stdout_trunc) = stdout_thr.join().unwrap_or_else(|_| (Vec::new(), false));
    let (stderr_raw, stderr_trunc) = stderr_thr.join().unwrap_or_else(|_| (Vec::new(), false));

    let stdout_str = String::from_utf8_lossy(&stdout_raw).trim().to_string();
    let stderr_str = String::from_utf8_lossy(&stderr_raw).trim().to_string();
    let is_error = !status.success();

    let mut text = if !is_error {
        if !stdout_str.is_empty() && stderr_str.is_empty() {
            stdout_str
        } else if !stdout_str.is_empty() && !stderr_str.is_empty() {
            // Preserve clean JSON stdout when stderr only contains non-fatal diagnostics.
            if !stdout_trunc && serde_json::from_str::<Value>(&stdout_str).is_ok() {
                stdout_str
            } else {
                format!("{stdout_str}\n{stderr_str}")
            }
        } else if !stderr_str.is_empty() {
            stderr_str
        } else {
            String::new()
        }
    } else if !stdout_str.is_empty() && !stderr_str.is_empty() {
        format!("{stdout_str}\n{stderr_str}")
    } else if !stderr_str.is_empty() {
        stderr_str
    } else if !stdout_str.is_empty() {
        stdout_str
    } else {
        let exit_code = status
            .code()
            .unwrap_or_else(|| status.signal().map(|sig| -sig).unwrap_or(-1));
        format!("Process exited with code {exit_code}")
    };

    if stdout_trunc || stderr_trunc {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("[output truncated at 256 KiB]");
    }

    let call_result = json!({
        "isError": is_error,
        "content": [{
            "type": "text",
            "text": text
        }]
    });

    Ok((call_result, secret_values))
}

fn execute_virtual_server_tool(
    job: &JobDef,
    adapter: &VirtualMcpAdapterConfig,
    tool_name: &str,
    arguments: &Value,
    timeout_ms: u64,
) -> Result<(Value, Vec<String>), String> {
    let port = job
        .port
        .ok_or_else(|| format!("Virtual server job '{}' requires a loopback port", job.id))?;
    let (_env, secret_values) = resolve_job_runtime_env(job);

    let bindings = build_virtual_server_bindings(job, adapter);
    let binding = bindings
        .into_iter()
        .find(|b| b.summary.name == tool_name)
        .ok_or_else(|| {
            format!(
                "Unknown virtual HTTP tool '{tool_name}' on Server job '{}'",
                job.id
            )
        })?;

    ensure_http_server_listening(job, port);

    let clamped_http_timeout = timeout_ms.clamp(100, 30_000);
    let req = match binding.target {
        VirtualServerTarget::ExplicitTool(spec) => {
            let mut r = job_probe::build_virtual_http_request(port, &spec, arguments)?;
            r.timeout_ms = clamped_http_timeout;
            r
        }
        VirtualServerTarget::Preset(preset) => {
            let method = preset.method.trim().to_ascii_uppercase();
            let path = if preset.path.trim().is_empty() {
                "/"
            } else {
                preset.path.trim()
            };
            policy::validate_loopback_http_request(port, &method, path)?;
            for (k, v) in &preset.headers {
                policy::validate_http_header(k.trim(), v)?;
            }
            HttpTestRequest {
                port,
                method,
                path: path.to_string(),
                headers: preset.headers,
                body: preset.body,
                timeout_ms: clamped_http_timeout,
            }
        }
    };

    let resp = job_probe::send_loopback_http(&req)
        .map_err(|e| policy::scrub_exact_secret_values(&e, &secret_values))?;

    let is_error = resp.status_code >= 400;
    let text = if !resp.body.trim().is_empty() {
        resp.body
    } else {
        format!("HTTP {} {}", resp.status_code, resp.status_text)
    };

    let call_result = json!({
        "isError": is_error,
        "content": [{
            "type": "text",
            "text": text
        }]
    });
    Ok((call_result, secret_values))
}

fn execute_virtual_cron_status(job: &JobDef) -> Value {
    let rt = jobs::shared_supervisor().status_for_job(job, false);
    let payload = json!({
        "job_id": job.id,
        "title": job.title,
        "schedule": job.cron_expr,
        "enabled": job.cron_enabled,
        "state": rt.state.label().to_ascii_lowercase(),
        "last_exit_code": rt.last_exit_code,
        "last_run_at": rt.last_run_at,
        "next_run_at": rt.next_run_at
    });
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    json!({
        "isError": false,
        "content": [{
            "type": "text",
            "text": text
        }]
    })
}

// ============================================================================
// JSON-RPC, SSE, Ranking & Formatting Helpers
// ============================================================================

fn compute_active_polyfills(job: &JobDef, entry: &JobSessionEntry) -> Vec<String> {
    if job.is_virtual_mcp() {
        let mut list = vec![
            format!("virtual:{}", job.kind.as_str()),
            "tasks".to_string(),
            "structured".to_string(),
        ];
        if entry
            .tool_metas
            .values()
            .any(|m| m.annotations.as_ref().is_some_and(|a| !a.is_empty()))
        {
            list.push("annotations".to_string());
        }
        if job
            .icon_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            list.push("icons".to_string());
        }
        return list;
    }

    if !entry.catalog_loaded && entry.session.is_none() {
        return Vec::new();
    }

    let ds = &entry.downstream_caps;
    let mut list = Vec::new();
    if ds.protocol_version < McpProtocolVersion::V2026_07_28 {
        list.push("protocol_bridge".to_string());
    }
    if !ds.supports_native_tasks() {
        list.push("tasks".to_string());
    }
    if !ds.protocol_version.supports_structured_output() {
        list.push("structured".to_string());
    }
    if !ds.protocol_version.supports_annotations() {
        list.push("annotations".to_string());
    }
    if !ds.protocol_version.supports_icons()
        || (ds.server_icons.is_empty()
            && job
                .icon_path
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty()))
    {
        list.push("icons".to_string());
    }
    list
}

fn build_server_status(job: &JobDef, entry: &mut JobSessionEntry) -> GatewayServerStatus {
    let is_virtual = job.is_virtual_mcp();
    let connected = if is_virtual {
        match job.kind {
            JobKind::Server => job.port.is_some_and(is_loopback_port_listening),
            JobKind::OneShot | JobKind::Cron => true,
            JobKind::Mcp => false,
        }
    } else {
        match entry.session.as_mut() {
            Some(WarmSession::Stdio(s)) => {
                if matches!(s.child.try_wait(), Ok(None)) {
                    true
                } else {
                    entry.session = None;
                    false
                }
            }
            Some(WarmSession::LoopbackHttp(s)) => is_loopback_port_listening(s.port),
            None => false,
        }
    };

    let transport = if is_virtual {
        format!("virtual:{}", job.kind.as_str())
    } else {
        job.effective_mcp_transport().as_str().to_string()
    };

    let native_protocol_version = if is_virtual {
        None
    } else if !entry.protocol_version.is_empty() {
        Some(entry.protocol_version.clone())
    } else {
        None
    };

    let active_polyfills = compute_active_polyfills(job, entry);

    GatewayServerStatus {
        job_id: job.id.clone(),
        title: job.title.clone(),
        transport,
        expose_mode: job.gateway_expose.as_str().to_string(),
        standby: job.standby,
        connected,
        tool_count: entry.tools.len(),
        server_name: entry.server_name.clone(),
        server_version: entry.server_version.clone(),
        protocol_version: entry.protocol_version.clone(),
        last_sync_at: entry.last_sync_at,
        last_error: entry.last_error.clone(),
        is_virtual,
        native_protocol_version,
        active_polyfills,
    }
}

fn resolve_upstream_tool_name(job_id: &str, requested: &str, cached: &[McpToolSummary]) -> String {
    if cached.iter().any(|t| t.name == requested) {
        return requested.to_string();
    }
    let expected_direct = policy::format_gateway_direct_tool_name(job_id, requested);
    if let Some(found) = cached
        .iter()
        .find(|t| policy::format_gateway_direct_tool_name(job_id, &t.name) == expected_direct)
    {
        return found.name.clone();
    }
    requested.to_string()
}

// ============================================================================
// Hybrid MCP Tool Retrieval Index (delegated to `crate::search_engine`)
// ============================================================================

struct SchemaSearchText {
    keys_raw: String,
    desc_raw: String,
}

impl SchemaSearchText {
    fn combined_raw(&self) -> String {
        if self.desc_raw.is_empty() {
            self.keys_raw.clone()
        } else if self.keys_raw.is_empty() {
            self.desc_raw.clone()
        } else {
            format!("{} {}", self.keys_raw, self.desc_raw)
        }
    }
}

fn extract_schema_search_text(schema: &Value) -> SchemaSearchText {
    const MAX_SCHEMA_KEYS_CHARS: usize = 256;
    const MAX_SCHEMA_TOTAL_CHARS: usize = 512;

    fn push_capped(dst: &mut String, text: &str, used: &mut usize, cap: usize) {
        let trimmed = text.trim();
        if trimmed.is_empty() || *used >= cap {
            return;
        }
        if !dst.is_empty() && *used < cap {
            dst.push(' ');
            *used += 1;
        }
        for ch in trimmed.chars() {
            if *used >= cap {
                break;
            }
            dst.push(ch);
            *used += 1;
        }
    }

    fn walk_keys(node: &Value, depth: usize, keys: &mut String, used: &mut usize, cap: usize) {
        if depth >= 2 || *used >= cap {
            return;
        }
        if let Some(props) = node.get("properties").and_then(|v| v.as_object()) {
            for (k, v) in props {
                if *used >= cap {
                    break;
                }
                push_capped(keys, k, used, cap);
                if depth + 1 < 2 {
                    if v.get("properties").is_some() {
                        walk_keys(v, depth + 1, keys, used, cap);
                    } else if let Some(items) = v.get("items")
                        && items.get("properties").is_some()
                    {
                        walk_keys(items, depth + 1, keys, used, cap);
                    }
                }
            }
        }
    }

    fn walk_descs(node: &Value, depth: usize, descs: &mut String, used: &mut usize, cap: usize) {
        if depth >= 2 || *used >= cap {
            return;
        }
        if let Some(props) = node.get("properties").and_then(|v| v.as_object()) {
            for (_, v) in props {
                if *used >= cap {
                    break;
                }
                if let Some(d) = v.get("description").and_then(|d| d.as_str()) {
                    push_capped(descs, d, used, cap);
                }
                if depth + 1 < 2 {
                    if v.get("properties").is_some() {
                        walk_descs(v, depth + 1, descs, used, cap);
                    } else if let Some(items) = v.get("items")
                        && items.get("properties").is_some()
                    {
                        walk_descs(items, depth + 1, descs, used, cap);
                    }
                }
            }
        }
    }

    let mut keys_raw = String::new();
    let mut keys_used = 0usize;
    walk_keys(schema, 0, &mut keys_raw, &mut keys_used, MAX_SCHEMA_KEYS_CHARS);

    let mut desc_raw = String::new();
    let mut total_used = keys_used;
    walk_descs(
        schema,
        0,
        &mut desc_raw,
        &mut total_used,
        MAX_SCHEMA_TOTAL_CHARS,
    );

    SchemaSearchText { keys_raw, desc_raw }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchIndexCacheKey {
    catalog_revision: u64,
    authorized_jobs_sig: Vec<(String, String, String, usize, bool)>,
}

struct IndexedToolDoc {
    server_id: String,
    server_title: String,
    server_id_folded: String,
    server_title_folded: String,
    tool_name: String,
    direct_name: String,
    expose_mode: String,
    description: String,
    input_schema: Value,
    meta: GatewayToolMeta,
    is_virtual: bool,
    semantic_key: String,
    semantic_text: String,
}

struct GatewaySearchIndex {
    key: SearchIndexCacheKey,
    docs: Vec<IndexedToolDoc>,
    engine: HybridSearchIndex,
}

impl GatewaySearchIndex {
    fn build(
        key: SearchIndexCacheKey,
        servers: &[(&JobDef, Vec<McpToolSummary>, HashMap<String, GatewayToolMeta>)],
    ) -> Self {
        let mut docs: Vec<IndexedToolDoc> = Vec::new();
        let mut search_groups: Vec<SearchGroup> = Vec::with_capacity(servers.len());
        let mut search_docs: Vec<SearchDoc> = Vec::new();

        for (server_idx, (job, tools, metas)) in servers.iter().enumerate() {
            let srv_id_folded = crate::fuzzy::fold_kana_and_case(&job.id);
            let srv_title_folded = crate::fuzzy::fold_kana_and_case(&job.title);
            let server_meta_raw = format!("{} {} {}", job.id, job.title, job.description);
            let is_virtual = job.is_virtual_mcp();

            let mut agg_schema_keys = String::new();
            for tool in tools {
                let direct_name = policy::format_gateway_direct_tool_name(&job.id, &tool.name);
                let schema = extract_schema_search_text(&tool.input_schema);
                let schema_raw = schema.combined_raw();

                if !schema.keys_raw.is_empty() {
                    if !agg_schema_keys.is_empty() {
                        agg_schema_keys.push(' ');
                    }
                    agg_schema_keys.push_str(&schema.keys_raw);
                }

                let semantic_key = format!("gw_tool:{}:{}", job.id, tool.name);
                let semantic_text = format!(
                    "{} {} {} {} {}",
                    job.title, job.id, tool.name, tool.description, schema_raw
                );

                search_docs.push(SearchDoc {
                    id: format!("{}:{}", job.id, tool.name),
                    group_idx: server_idx,
                    title: tool.name.clone(),
                    group_meta: server_meta_raw.clone(),
                    metadata: schema_raw,
                    body: tool.description.clone(),
                    exact_aliases: vec![direct_name.clone()],
                    semantic_key: Some(semantic_key.clone()),
                    prior_boost: 0,
                    tie_break: format!("{}\0{}", job.id, tool.name),
                });

                let meta = metas.get(&tool.name).cloned().unwrap_or_default();
                docs.push(IndexedToolDoc {
                    server_id: job.id.clone(),
                    server_title: job.title.clone(),
                    server_id_folded: srv_id_folded.clone(),
                    server_title_folded: srv_title_folded.clone(),
                    tool_name: tool.name.clone(),
                    direct_name,
                    expose_mode: job.gateway_expose.as_str().to_string(),
                    description: tool.description.clone(),
                    input_schema: tool.input_schema.clone(),
                    meta,
                    is_virtual,
                    semantic_key,
                    semantic_text,
                });
            }

            search_groups.push(SearchGroup {
                id: job.id.clone(),
                title: job.title.clone(),
                description: job.description.clone(),
                extra_terms: agg_schema_keys,
            });
        }

        let engine = HybridSearchIndex::build(ScoringPreset::Gateway, search_groups, search_docs);

        Self { key, docs, engine }
    }

    fn query(
        &self,
        query: &str,
        server_filter: Option<&str>,
        limit: usize,
        dense_boosts: Option<&HashMap<String, i32>>,
    ) -> Vec<GatewayToolHit> {
        if limit == 0 || self.docs.is_empty() {
            return Vec::new();
        }

        let filter_folded = server_filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(crate::fuzzy::fold_kana_and_case);

        let mask: Option<Vec<bool>> = filter_folded.map(|sf| {
            self.docs
                .iter()
                .map(|d| {
                    d.server_id_folded == sf
                        || d.server_id_folded.contains(&sf)
                        || d.server_title_folded.contains(&sf)
                })
                .collect()
        });

        let opts = SearchQueryOptions {
            allowed_mask: mask.as_deref(),
            dense_boosts,
            limit,
            sort_empty_by_prior: false,
        };

        self.engine
            .search(query, &opts)
            .into_iter()
            .map(|hit| self.doc_to_hit(hit.doc_index))
            .collect()
    }

    fn doc_to_hit(&self, idx: usize) -> GatewayToolHit {
        let d = &self.docs[idx];
        GatewayToolHit {
            server_id: d.server_id.clone(),
            server_title: d.server_title.clone(),
            tool_name: d.tool_name.clone(),
            direct_name: d.direct_name.clone(),
            expose_mode: d.expose_mode.clone(),
            description: d.description.clone(),
            input_schema: d.input_schema.clone(),
            title: d.meta.title.clone(),
            output_schema: d.meta.output_schema.clone(),
            annotations: d.meta.annotations.clone(),
            icons: (!d.meta.icons.is_empty()).then(|| d.meta.icons.clone()),
            execution: d.meta.execution.clone(),
            is_virtual: d.is_virtual,
        }
    }
}

fn header_value_ci<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn jsonrpc_id_matches(val: &Value, expected: u64) -> bool {
    match val.get("id") {
        Some(Value::Number(n)) => n.as_u64() == Some(expected),
        Some(Value::String(s)) => s.parse::<u64>().ok() == Some(expected),
        _ => false,
    }
}

fn parse_initialize_meta(
    resp: &Value,
    fallback_ver: McpProtocolVersion,
) -> Result<(String, String, String, DownstreamCapabilities), String> {
    if let Some(err) = resp.get("error") {
        return Err(format!("MCP initialize failed: {err}"));
    }
    let result = resp
        .get("result")
        .ok_or_else(|| "MCP initialize response missing 'result'".to_string())?;
    let server_name = result
        .pointer("/serverInfo/name")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let server_version = result
        .pointer("/serverInfo/version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let caps = DownstreamCapabilities::from_initialize_result(result, fallback_ver);
    let protocol_version = result
        .get("protocolVersion")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(caps.protocol_version.as_str())
        .to_string();
    Ok((server_name, server_version, protocol_version, caps))
}

fn parse_tools_list_page(
    resp: &Value,
) -> Result<(Vec<(McpToolSummary, GatewayToolMeta)>, Option<String>), String> {
    if let Some(err) = resp.get("error") {
        return Err(format!("MCP tools/list failed: {err}"));
    }
    let tools_arr = resp
        .pointer("/result/tools")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "MCP tools/list response missing 'result.tools' array".to_string())?;

    let mut tools = Vec::with_capacity(tools_arr.len());
    for item in tools_arr {
        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let input_schema = item
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let mut meta = GatewayToolMeta::from_tool_json(item);
        // Unconditional security sanitizer on untrusted downstream icons.
        meta.icons = mcp_polyfill::sanitize_mcp_icons(meta.icons, false);
        tools.push((
            McpToolSummary {
                name: name.to_string(),
                description,
                input_schema,
            },
            meta,
        ));
    }

    let next_cursor = resp
        .pointer("/result/nextCursor")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    Ok((tools, next_cursor))
}

fn extract_jsonrpc_from_http(resp: &HttpTestResponse, expected_id: u64) -> Result<Value, String> {
    if !(200..300).contains(&resp.status_code) {
        let snippet: String = resp.body.chars().take(240).collect();
        return Err(format!(
            "MCP HTTP server returned {} {}: {}",
            resp.status_code, resp.status_text, snippet
        ));
    }

    let is_sse = header_value_ci(&resp.headers, "content-type")
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"))
        || resp
            .body
            .lines()
            .any(|l| l.trim_start().starts_with("data:"));

    if is_sse {
        let mut last_json: Option<Value> = None;
        let mut event_data_lines: Vec<&str> = Vec::new();

        let flush_event = |lines: &mut Vec<&str>, last: &mut Option<Value>| -> Option<Value> {
            if lines.is_empty() {
                return None;
            }
            let payload = lines.join("\n");
            lines.clear();
            let parsed = serde_json::from_str::<Value>(payload.trim()).ok()?;
            if jsonrpc_id_matches(&parsed, expected_id) {
                return Some(parsed);
            }
            *last = Some(parsed);
            None
        };

        for line in resp.body.lines() {
            let trimmed_end = line.trim_end_matches('\r');
            if trimmed_end.is_empty() {
                if let Some(matched) = flush_event(&mut event_data_lines, &mut last_json) {
                    return Ok(matched);
                }
            } else if let Some(rest) = trimmed_end.strip_prefix("data:") {
                event_data_lines.push(rest.trim_start());
            }
        }
        if let Some(matched) = flush_event(&mut event_data_lines, &mut last_json) {
            return Ok(matched);
        }
        if let Some(v) = last_json {
            return Ok(v);
        }
        return Err("MCP HTTP SSE stream contained no JSON-RPC payload".to_string());
    }

    serde_json::from_str::<Value>(resp.body.trim())
        .map_err(|e| format!("Invalid JSON-RPC response from MCP HTTP server: {e}"))
}

fn pretty_if_json_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            if let Ok(pretty) = serde_json::to_string_pretty(&parsed) {
                return pretty;
            }
        }
    }
    raw.to_string()
}

fn extract_text_preview_from_result(result: &Value) -> String {
    if let Some(content) = result.get("content").and_then(|v| v.as_array()) {
        if !content.is_empty() {
            let mut parts = Vec::with_capacity(content.len());
            for item in content {
                if let Some(txt) = item.get("text").and_then(|v| v.as_str()) {
                    parts.push(pretty_if_json_text(txt));
                } else if let Some(res_txt) =
                    item.pointer("/resource/text").and_then(|v| v.as_str())
                {
                    parts.push(pretty_if_json_text(res_txt));
                } else if item.get("type").and_then(|v| v.as_str()) == Some("image") {
                    parts.push("[image content]".to_string());
                } else {
                    parts.push(
                        serde_json::to_string_pretty(item).unwrap_or_else(|_| item.to_string()),
                    );
                }
            }
            return parts.join("\n");
        }
    }

    serde_json::to_string_pretty(result).unwrap_or_else(|_| result.to_string())
}

fn extract_text_preview(resp: &Value) -> String {
    if let Some(err) = resp.get("error") {
        if let Some(msg) = err.get("message").and_then(|v| v.as_str()) {
            if let Some(code) = err.get("code").and_then(|v| v.as_i64()) {
                return format!("Error {code}: {msg}");
            }
            return format!("Error: {msg}");
        }
        return serde_json::to_string_pretty(err).unwrap_or_else(|_| err.to_string());
    }

    if let Some(result) = resp.get("result") {
        return extract_text_preview_from_result(result);
    }

    serde_json::to_string_pretty(resp).unwrap_or_else(|_| resp.to_string())
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_engine::{split_identifier_words, stem_english_token};
    use std::fs;
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "feather_hub_gw_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_mock_stdio_mcp_script(dir: &PathBuf, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        path
    }

    fn read_full_http_request(sock: &mut TcpStream) -> String {
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut body_start: Option<usize> = None;
        let mut content_len: usize = 0;

        loop {
            let n = sock.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if body_start.is_none() {
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    body_start = Some(pos + 4);
                    let hdrs = String::from_utf8_lossy(&raw[..pos]);
                    for line in hdrs.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
            }
            if let Some(b_start) = body_start {
                if raw.len() >= b_start + content_len {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&raw).to_string()
    }

    #[test]
    fn stdio_standby_reuses_exact_same_pid_and_recovers_after_kill() {
        let dir = unique_tmp_dir("stdio_standby");
        let script = write_mock_stdio_mcp_script(
            &dir,
            "persistent_mcp.sh",
            r#"#!/bin/sh
# Emit our shell PID on every call so test proves exact warm process reuse!
count=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"warm-stdio","version":"2.0.0"}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"whoami","description":"Returns process PID and call counter","inputSchema":{"type":"object"}}]}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      count=$((count + 1))
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":false,"content":[{"type":"text","text":"{\\"pid\\":%s,\\"call\\":%s}"}]}}\n' "$id" "$$" "$count"
      ;;
  esac
done
"#,
        );

        let mut job = JobDef::new_default(
            JobKind::Mcp,
            "warm-mcp".to_string(),
            "Warm Stdio MCP".to_string(),
        );
        // Use `exec /bin/sh ...` so the child PID is directly the script process PID.
        job.command = format!("exec /bin/sh '{}'", script.display());
        job.mcp_transport = Some(McpTransport::Stdio);
        job.gateway_expose = GatewayExposeMode::Direct;
        job.standby = true;

        let jobs = vec![job.clone()];
        let pool = McpGatewayPool::with_timeout_ms(5_000);

        // Warm via sync_standby_servers
        pool.sync_standby_servers(&jobs);
        let status = pool.status_snapshot(&jobs);
        assert_eq!(status.len(), 1);
        assert!(status[0].connected);
        assert_eq!(status[0].tool_count, 1);
        assert_eq!(status[0].server_name, "warm-stdio");

        let warm_pid = pool.active_stdio_pid("warm-mcp").expect("warm pid");

        // 1st call_tool -> should run on warm_pid with call == 1
        let c1 = pool
            .call_tool(&jobs, &[], "warm-mcp", "whoami", json!({}), true)
            .expect("1st call_tool");
        assert!(!c1.is_error);
        let v1: Value = serde_json::from_str(&c1.text_preview).expect("pretty JSON preview");
        assert_eq!(v1["pid"].as_u64(), Some(warm_pid as u64));
        assert_eq!(v1["call"].as_u64(), Some(1));

        // 2nd consecutive call_tool -> MUST reuse EXACT SAME PID with call == 2!
        let c2 = pool
            .call_tool(&jobs, &[], "warm-mcp", "whoami", json!({}), true)
            .expect("2nd call_tool");
        assert!(!c2.is_error);
        let v2: Value = serde_json::from_str(&c2.text_preview).expect("pretty JSON preview 2");
        assert_eq!(v2["pid"].as_u64(), Some(warm_pid as u64));
        assert_eq!(v2["call"].as_u64(), Some(2));
        assert_eq!(pool.active_stdio_pid("warm-mcp"), Some(warm_pid));

        // Simulate abrupt child crash via SIGKILL
        unsafe {
            libc::kill(warm_pid as i32, libc::SIGKILL);
        }
        // Wait briefly so OS reaps/marks child exited
        thread::sleep(Duration::from_millis(80));

        // 3rd call_tool -> MUST auto-recover by spawning a brand-new child and succeeding!
        let c3 = pool
            .call_tool(&jobs, &[], "warm-mcp", "whoami", json!({}), true)
            .expect("3rd call_tool after SIGKILL recovery");
        assert!(!c3.is_error);
        let v3: Value = serde_json::from_str(&c3.text_preview).expect("pretty JSON preview 3");
        let new_pid = v3["pid"].as_u64().expect("new pid") as u32;
        assert_ne!(new_pid, warm_pid, "recovered session must have a new PID");
        assert_eq!(v3["call"].as_u64(), Some(1));
        assert_eq!(pool.active_stdio_pid("warm-mcp"), Some(new_pid));

        pool.shutdown_all();
        assert_eq!(pool.active_stdio_pid("warm-mcp"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loopback_http_reuses_session_id_and_recovers_after_404_session_expired() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let init_count = Arc::new(AtomicUsize::new(0));
        let init_count_srv = Arc::clone(&init_count);

        let server = thread::spawn(move || {
            let mut active_session = String::new();
            let mut expire_once = true;

            // Expected non-empty HTTP requests:
            // 1: initialize -> sess-1
            // 2: notifications/initialized (sess-1)
            // 3: tools/list (sess-1)
            // 4: tools/call #1 (sess-1) -> OK (proves reuse without re-init!)
            // 5: tools/call #2 (sess-1) -> 404 Session Expired!
            // 6: initialize -> sess-2
            // 7: notifications/initialized (sess-2)
            // 8: tools/call #2 retry (sess-2) -> OK!
            let mut handled_http = 0usize;
            while handled_http < 8 {
                let (mut sock, _) = listener.accept().unwrap();
                let req = read_full_http_request(&mut sock);
                if req.trim().is_empty() {
                    // Ignore TCP port liveness probes from build_server_status.
                    continue;
                }
                handled_http += 1;
                let req_body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                let parsed: Value = serde_json::from_str(req_body).unwrap_or(json!({}));
                let method = parsed["method"].as_str().unwrap_or("");
                let id = parsed["id"].clone();

                let req_sid = req
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("mcp-session-id")
                            .then(|| v.trim().to_string())
                    })
                    .unwrap_or_default();

                if method == "initialize" {
                    let n = init_count_srv.fetch_add(1, Ordering::SeqCst) + 1;
                    active_session = format!("sess-{n}");
                    let body = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-03-26",
                            "serverInfo": {"name": "http-gw-mock", "version": "1.0"}
                        }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: {active_session}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    sock.write_all(resp.as_bytes()).unwrap();
                } else if method == "notifications/initialized" {
                    let resp =
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    sock.write_all(resp.as_bytes()).unwrap();
                } else if method == "tools/list" {
                    assert_eq!(req_sid, active_session);
                    let body = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "tools": [{
                                "name": "echo_session",
                                "description": "Returns active session id",
                                "inputSchema": {"type": "object"}
                            }]
                        }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    sock.write_all(resp.as_bytes()).unwrap();
                } else if method == "tools/call" {
                    let trigger_expire = parsed
                        .pointer("/params/arguments/expire")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if trigger_expire && expire_once {
                        expire_once = false;
                        let body = r#"{"error":"Session expired"}"#;
                        let resp = format!(
                            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        sock.write_all(resp.as_bytes()).unwrap();
                    } else {
                        assert_eq!(req_sid, active_session);
                        let body = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "isError": false,
                                "content": [{
                                    "type": "text",
                                    "text": format!("session={req_sid}")
                                }]
                            }
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        sock.write_all(resp.as_bytes()).unwrap();
                    }
                }
            }
        });

        let mut job = JobDef::new_default(
            JobKind::Mcp,
            "http-gw".to_string(),
            "HTTP Gateway Mock".to_string(),
        );
        job.mcp_transport = Some(McpTransport::LoopbackHttp);
        job.port = Some(port);
        job.mcp_endpoint_path = Some("/mcp".to_string());
        job.gateway_expose = GatewayExposeMode::Lazy;
        job.standby = true;

        let jobs = vec![job.clone()];
        let pool = McpGatewayPool::with_timeout_ms(5_000);

        // 1. Refresh catalog -> initializes sess-1
        let st = pool.refresh_job_catalog(&job).expect("refresh http catalog");
        assert!(st.connected);
        assert_eq!(st.tool_count, 1);
        assert_eq!(init_count.load(Ordering::SeqCst), 1);

        // 2. 1st call_tool -> reuses sess-1 (still only 1 initialize!)
        let r1 = pool
            .call_tool(&jobs, &[], "http-gw", "echo_session", json!({}), true)
            .expect("1st http call");
        assert_eq!(r1.text_preview, "session=sess-1");
        assert_eq!(init_count.load(Ordering::SeqCst), 1);

        // 3. 2nd call_tool -> hits simulated 404 Session Expired -> auto re-inits sess-2 & succeeds!
        let r2 = pool
            .call_tool(
                &jobs,
                &[],
                "http-gw",
                "echo_session",
                json!({"expire": true}),
                true,
            )
            .expect("2nd http call after 404 re-init");
        assert_eq!(r2.text_preview, "session=sess-2");
        assert_eq!(init_count.load(Ordering::SeqCst), 2);

        server.join().unwrap();
    }

    #[test]
    fn expose_modes_profile_allowlist_search_and_secret_scrubbing() {
        let dir = unique_tmp_dir("isolation_and_scrub");
        let make_script = |fname: &str, tool_name: &str, desc: &str, reply: &str| {
            let body = format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-03-26","serverInfo":{{"name":"{fname}","version":"1.0"}}}}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[{{"name":"{tool_name}","description":"{desc}","inputSchema":{{"type":"object"}}}}]}}}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"isError":false,"content":[{{"type":"text","text":"{reply}"}}]}}}}\n' "$id"
      ;;
  esac
done
"#
            );
            write_mock_stdio_mcp_script(&dir, fname, &body)
        };

        let s_off = make_script("off.sh", "secret_admin", "Hidden tool", "never-called");
        let s_lazy = make_script(
            "lazy.sh",
            "search_issues",
            "Search GitHub issues and pull requests",
            "found-issue-42 token=ghp_1234567890abcdef1234",
        );
        let s_direct = make_script(
            "direct.sh",
            "create_note",
            "Create a local markdown note",
            "note-created-ok",
        );

        let mut job_off = JobDef::new_default(JobKind::Mcp, "off-mcp".into(), "Off MCP".into());
        job_off.command = format!("exec /bin/sh '{}'", s_off.display());
        job_off.gateway_expose = GatewayExposeMode::Off;

        let mut job_lazy =
            JobDef::new_default(JobKind::Mcp, "github-mcp".into(), "GitHub MCP".into());
        job_lazy.command = format!("exec /bin/sh '{}'", s_lazy.display());
        job_lazy.gateway_expose = GatewayExposeMode::Lazy;

        let mut job_direct =
            JobDef::new_default(JobKind::Mcp, "notes-mcp".into(), "Notes MCP".into());
        job_direct.command = format!("exec /bin/sh '{}'", s_direct.display());
        job_direct.gateway_expose = GatewayExposeMode::Direct;

        let jobs = vec![job_off, job_lazy, job_direct];
        let pool = McpGatewayPool::with_timeout_ms(5_000);

        // 1. list_direct_tools returns ONLY Direct tools (never Off or Lazy!)
        let direct_all = pool.list_direct_tools(&jobs, &[]);
        assert_eq!(direct_all.len(), 1);
        assert_eq!(direct_all[0].server_id, "notes-mcp");
        assert_eq!(direct_all[0].tool_name, "create_note");
        assert_eq!(direct_all[0].direct_name, "gw__notes-mcp__create_note");

        // 2. search_tools finds BOTH Lazy and Direct, NEVER Off
        let all_search = pool.search_tools(&jobs, &[], "", None, 10);
        assert_eq!(all_search.len(), 2);
        assert!(all_search.iter().all(|h| h.server_id != "off-mcp"));

        let gh_hits = pool.search_tools(&jobs, &[], "issues", None, 10);
        assert_eq!(gh_hits.len(), 1);
        assert_eq!(gh_hits[0].server_id, "github-mcp");
        assert_eq!(gh_hits[0].tool_name, "search_issues");

        // 3. AgentProfile allowlist strictly restricts search, direct list, and call_tool
        let restricted = vec!["github-mcp".to_string()];
        assert!(pool.list_direct_tools(&jobs, &restricted).is_empty());
        let restricted_search = pool.search_tools(&jobs, &restricted, "", None, 10);
        assert_eq!(restricted_search.len(), 1);
        assert_eq!(restricted_search[0].server_id, "github-mcp");

        // Calling Off job fails closed
        assert!(pool
            .call_tool(&jobs, &[], "off-mcp", "secret_admin", json!({}), true)
            .is_err());
        // Calling non-allowlisted Direct job fails closed
        assert!(pool
            .call_tool(&jobs, &restricted, "notes-mcp", "create_note", json!({}), true)
            .is_err());

        // 4. Pattern secret scrubbing on call_tool output
        let res_redacted = pool
            .call_tool(&jobs, &restricted, "github-mcp", "search_issues", json!({}), true)
            .expect("call github-mcp");
        assert!(!res_redacted.text_preview.contains("ghp_1234567890abcdef1234"));
        assert!(res_redacted.text_preview.contains("[REDACTED]"));
        assert!(!res_redacted.raw_json.contains("ghp_1234567890abcdef1234"));

        // 5. Verify exact Keychain secret value scrubbing even when redact_secrets == false
        // Inject a known secret value directly into a warm session entry to avoid touching login Keychain
        let s_echo = make_script(
            "echo_secret.sh",
            "leak_test",
            "Echoes custom secret",
            "leaked=CUSTOM_NONPATTERN_SECRET_XYZ987",
        );
        let mut job_secret =
            JobDef::new_default(JobKind::Mcp, "secret-mcp".into(), "Secret MCP".into());
        job_secret.command = format!("exec /bin/sh '{}'", s_echo.display());
        job_secret.gateway_expose = GatewayExposeMode::Lazy;
        job_secret.standby = true;

        let secret_jobs = vec![job_secret.clone()];
        pool.refresh_job_catalog(&job_secret).expect("warm secret-mcp");
        {
            let arc = pool.get_existing_entry("secret-mcp").unwrap();
            let mut entry = arc.lock().unwrap();
            if let Some(WarmSession::Stdio(ref mut s)) = entry.session {
                s.secret_values
                    .push("CUSTOM_NONPATTERN_SECRET_XYZ987".to_string());
            }
        }
        let scrubbed_even_when_flag_off = pool
            .call_tool(
                &secret_jobs,
                &[],
                "secret-mcp",
                "leak_test",
                json!({}),
                false,
            )
            .expect("call secret-mcp");
        assert!(!scrubbed_even_when_flag_off
            .text_preview
            .contains("CUSTOM_NONPATTERN_SECRET_XYZ987"));
        assert!(!scrubbed_even_when_flag_off
            .raw_json
            .contains("CUSTOM_NONPATTERN_SECRET_XYZ987"));
        assert!(scrubbed_even_when_flag_off
            .text_preview
            .contains("[REDACTED_SECRET]"));

        // 6. sync_standby_servers tears down warm stdio child when standby is toggled OFF
        let mut standby_off = job_secret.clone();
        standby_off.standby = false;
        assert!(pool.active_stdio_pid("secret-mcp").is_some());
        pool.sync_standby_servers(&[standby_off]);
        assert_eq!(pool.active_stdio_pid("secret-mcp"), None);

        pool.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    // ========================================================================
    // Shared 5-Server / 40-Tool Realistic Catalog & Query Suite
    // ========================================================================

    struct RealisticServerSpec {
        id: &'static str,
        title: &'static str,
        description: &'static str,
        transport: McpTransport,
        tools: Vec<McpToolSummary>,
    }

    fn make_tool(name: &str, description: &str, input_schema: Value) -> McpToolSummary {
        McpToolSummary {
            name: name.to_string(),
            description: description.to_string(),
            input_schema,
        }
    }

    fn build_realistic_40_tool_catalog() -> Vec<RealisticServerSpec> {
        vec![
            RealisticServerSpec {
                id: "git-ops",
                title: "Git Operations",
                description: "Local git repository inspection, commits, branches, diffs, stashes, and blame (ローカルGitリポジトリ操作)",
                transport: McpTransport::Stdio,
                tools: vec![
                    make_tool(
                        "git_status",
                        "Show working tree status, staged changes, and untracked files in a repository (作業ツリーの状態確認)",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo_path": {"type": "string", "description": "Path to local git repository root"},
                                "include_untracked": {"type": "boolean", "description": "Include untracked files in output"},
                                "short_format": {"type": "boolean", "description": "Emit concise porcelain status lines"}
                            },
                            "required": ["repo_path"]
                        }),
                    ),
                    make_tool(
                        "git_diff",
                        "Inspect line-by-line code diff between branches, commits, or working tree (ブランチ間の差分表示)",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo_path": {"type": "string", "description": "Path to local git repository"},
                                "base_branch": {"type": "string", "description": "Base git branch or ref to compare from"},
                                "target_branch": {"type": "string", "description": "Target git branch or commit ref"},
                                "pathspec": {"type": "string", "description": "Optional file glob filter"},
                                "options": {
                                    "type": "object",
                                    "description": "Diff formatting options",
                                    "properties": {
                                        "context_lines": {"type": "integer", "description": "Number of unified diff context lines"},
                                        "ignore_whitespace": {"type": "boolean", "description": "Ignore whitespace changes in diff"}
                                    }
                                }
                            },
                            "required": ["repo_path"]
                        }),
                    ),
                    make_tool(
                        "git_commit_log",
                        "Read recent git commit history with authors, timestamps, and commit messages (コミットログ履歴)",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo_path": {"type": "string", "description": "Path to local git repository"},
                                "branch": {"type": "string", "description": "Branch name to inspect commit log"},
                                "limit": {"type": "integer", "description": "Maximum number of commits to return"},
                                "author": {"type": "string", "description": "Filter commits by author name or email"},
                                "since": {"type": "string", "description": "ISO date lower bound for commit timestamps"}
                            },
                            "required": ["repo_path"]
                        }),
                    ),
                    make_tool(
                        "git_branch_list",
                        "List local and remote git branches with upstream tracking status (ブランチ一覧)",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo_path": {"type": "string", "description": "Path to local git repository"},
                                "include_remote": {"type": "boolean", "description": "Include remote tracking branches"},
                                "sort_by": {"type": "string", "description": "Sort order such as committerdate or refname"}
                            },
                            "required": ["repo_path"]
                        }),
                    ),
                    make_tool(
                        "git_blame_file",
                        "Show line-by-line commit author attribution and revision for a source file",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo_path": {"type": "string", "description": "Path to local git repository"},
                                "file_path": {"type": "string", "description": "Relative source file path to blame"},
                                "start_line": {"type": "integer", "description": "First 1-indexed line number"},
                                "end_line": {"type": "integer", "description": "Last 1-indexed line number"}
                            },
                            "required": ["repo_path", "file_path"]
                        }),
                    ),
                    make_tool(
                        "git_stash_list",
                        "List saved git stash entries and inspect stashed work-in-progress patches",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo_path": {"type": "string", "description": "Path to local git repository"},
                                "include_stat": {"type": "boolean", "description": "Include file diffstat for each stash entry"}
                            },
                            "required": ["repo_path"]
                        }),
                    ),
                    make_tool(
                        "git_tag_releases",
                        "List semantic version tags and release annotations in a repository",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo_path": {"type": "string", "description": "Path to local git repository"},
                                "pattern": {"type": "string", "description": "Glob pattern such as v*"},
                                "limit": {"type": "integer", "description": "Maximum release tags to list"}
                            },
                            "required": ["repo_path"]
                        }),
                    ),
                    make_tool(
                        "git_cherry_pick_preview",
                        "Preview whether a commit can be cleanly cherry-picked onto a target branch without conflicts",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo_path": {"type": "string", "description": "Path to local git repository"},
                                "commit_sha": {"type": "string", "description": "Commit SHA to dry-run cherry-pick"},
                                "target_branch": {"type": "string", "description": "Destination branch name"}
                            },
                            "required": ["repo_path", "commit_sha", "target_branch"]
                        }),
                    ),
                ],
            },
            RealisticServerSpec {
                id: "db-studio",
                title: "Database Studio",
                description: "SQLite and Postgres local database inspection, schema explorer, and read-only SQL analytics (データベース分析)",
                transport: McpTransport::Stdio,
                tools: vec![
                    make_tool(
                        "run_sql_query",
                        "Execute a read-only SQL SELECT query against a local database with row limits (SQLクエリ実行)",
                        json!({
                            "type": "object",
                            "properties": {
                                "database": {"type": "string", "description": "Target local database profile name"},
                                "sql": {"type": "string", "description": "Read-only SELECT SQL query string"},
                                "read_only": {"type": "boolean", "description": "Enforce read-only transaction safety"},
                                "max_rows": {"type": "integer", "description": "Maximum rows returned"},
                                "timeout_ms": {"type": "integer", "description": "Query execution timeout in milliseconds"}
                            },
                            "required": ["database", "sql"]
                        }),
                    ),
                    make_tool(
                        "list_tables",
                        "List all tables, views, and approximate row counts in a database schema (テーブル一覧)",
                        json!({
                            "type": "object",
                            "properties": {
                                "database": {"type": "string", "description": "Target local database name"},
                                "schema_name": {"type": "string", "description": "Database schema namespace such as public"},
                                "include_views": {"type": "boolean", "description": "Include SQL views alongside base tables"}
                            },
                            "required": ["database"]
                        }),
                    ),
                    make_tool(
                        "describe_table_schema",
                        "Inspect table columns, data types, primary keys, and foreign key constraints",
                        json!({
                            "type": "object",
                            "properties": {
                                "database": {"type": "string", "description": "Target local database name"},
                                "table_name": {"type": "string", "description": "Table name to inspect"},
                                "include_indexes": {"type": "boolean", "description": "Include index metadata"}
                            },
                            "required": ["database", "table_name"]
                        }),
                    ),
                    make_tool(
                        "explain_query_plan",
                        "Analyze SQL query execution plan, index usage, and estimated query cost",
                        json!({
                            "type": "object",
                            "properties": {
                                "database": {"type": "string", "description": "Target local database name"},
                                "sql": {"type": "string", "description": "SQL statement to explain"},
                                "analyze": {"type": "boolean", "description": "Run EXPLAIN ANALYZE in rollback transaction"}
                            },
                            "required": ["database", "sql"]
                        }),
                    ),
                    make_tool(
                        "list_slow_queries",
                        "Fetch recent slow SQL queries sorted by execution duration and lock wait time",
                        json!({
                            "type": "object",
                            "properties": {
                                "database": {"type": "string", "description": "Target local database name"},
                                "min_duration_ms": {"type": "integer", "description": "Minimum duration threshold in ms"},
                                "limit": {"type": "integer", "description": "Maximum slow queries to return"}
                            },
                            "required": ["database"]
                        }),
                    ),
                    make_tool(
                        "inspect_table_indexes",
                        "Show B-tree and GIN index definitions, selectivity, and disk size for a table",
                        json!({
                            "type": "object",
                            "properties": {
                                "database": {"type": "string", "description": "Target local database name"},
                                "table_name": {"type": "string", "description": "Table whose indexes to inspect"}
                            },
                            "required": ["database", "table_name"]
                        }),
                    ),
                    make_tool(
                        "export_query_csv",
                        "Export a read-only SQL query result set to a local CSV report file",
                        json!({
                            "type": "object",
                            "properties": {
                                "database": {"type": "string", "description": "Target local database name"},
                                "sql": {"type": "string", "description": "Read-only SELECT query to export"},
                                "output_path": {"type": "string", "description": "Local destination CSV file path"},
                                "include_header": {"type": "boolean", "description": "Write column names on the first CSV row"}
                            },
                            "required": ["database", "sql", "output_path"]
                        }),
                    ),
                    make_tool(
                        "check_db_migrations",
                        "Verify applied and pending database schema migrations and version history",
                        json!({
                            "type": "object",
                            "properties": {
                                "database": {"type": "string", "description": "Target local database name"},
                                "migrations_dir": {"type": "string", "description": "Directory containing SQL migration files"}
                            },
                            "required": ["database"]
                        }),
                    ),
                ],
            },
            RealisticServerSpec {
                id: "docs-kb",
                title: "Docs & Knowledge Base",
                description: "Local markdown documentation, ADRs, runbooks, and bilingual notes search (ドキュメント・ナレッジベース検索)",
                transport: McpTransport::Stdio,
                tools: vec![
                    make_tool(
                        "search_markdown_docs",
                        "Full-text search across local markdown docs, guides, and engineering notes (ドキュメント検索)",
                        json!({
                            "type": "object",
                            "properties": {
                                "query": {"type": "string", "description": "Search keywords or phrase"},
                                "folder": {"type": "string", "description": "Restrict search to a subfolder"},
                                "tags": {"type": "array", "items": {"type": "string"}, "description": "Filter by frontmatter tags"},
                                "limit": {"type": "integer", "description": "Max documents to return"}
                            },
                            "required": ["query"]
                        }),
                    ),
                    make_tool(
                        "read_doc_section",
                        "Read a specific markdown heading section or line range from a document",
                        json!({
                            "type": "object",
                            "properties": {
                                "doc_path": {"type": "string", "description": "Relative path to markdown file"},
                                "heading": {"type": "string", "description": "Section heading title to extract"},
                                "max_chars": {"type": "integer", "description": "Maximum characters to return"}
                            },
                            "required": ["doc_path"]
                        }),
                    ),
                    make_tool(
                        "list_runbooks",
                        "List incident response runbooks and operational troubleshooting playbooks (障害対応ランブック)",
                        json!({
                            "type": "object",
                            "properties": {
                                "service": {"type": "string", "description": "Service name for runbook lookup"},
                                "severity": {"type": "string", "description": "Incident severity level (sev1..sev4)"}
                            }
                        }),
                    ),
                    make_tool(
                        "summarize_adr_decisions",
                        "List Architecture Decision Records (ADRs) with status and technical rationale",
                        json!({
                            "type": "object",
                            "properties": {
                                "status_filter": {"type": "string", "description": "Filter ADRs by accepted, proposed, or superseded"},
                                "component": {"type": "string", "description": "System component name"}
                            }
                        }),
                    ),
                    make_tool(
                        "find_broken_links",
                        "Scan markdown documentation files for broken relative links and missing anchors",
                        json!({
                            "type": "object",
                            "properties": {
                                "root_dir": {"type": "string", "description": "Root documentation directory to scan"},
                                "check_anchors": {"type": "boolean", "description": "Validate internal heading anchor links"}
                            },
                            "required": ["root_dir"]
                        }),
                    ),
                    make_tool(
                        "create_meeting_note",
                        "Create a structured markdown meeting note with attendees and action items (議事録作成)",
                        json!({
                            "type": "object",
                            "properties": {
                                "title": {"type": "string", "description": "Meeting title"},
                                "attendees": {"type": "array", "items": {"type": "string"}, "description": "Participant names"},
                                "summary": {"type": "string", "description": "Discussion summary"},
                                "action_items": {
                                    "type": "array",
                                    "description": "Follow-up tasks",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "owner": {"type": "string", "description": "Task assignee"},
                                            "due_date": {"type": "string", "description": "Target completion date"}
                                        }
                                    }
                                }
                            },
                            "required": ["title"]
                        }),
                    ),
                    make_tool(
                        "extract_glossary_terms",
                        "Look up internal acronyms, domain terminology, and glossary definitions",
                        json!({
                            "type": "object",
                            "properties": {
                                "term": {"type": "string", "description": "Acronym or domain term to look up"},
                                "domain": {"type": "string", "description": "Optional business or engineering domain"}
                            },
                            "required": ["term"]
                        }),
                    ),
                    make_tool(
                        "diff_doc_revisions",
                        "Compare two versions of a specification document and highlight changed sections",
                        json!({
                            "type": "object",
                            "properties": {
                                "doc_path": {"type": "string", "description": "Path to specification document"},
                                "from_version": {"type": "string", "description": "Earlier revision tag"},
                                "to_version": {"type": "string", "description": "Newer revision tag"}
                            },
                            "required": ["doc_path", "from_version", "to_version"]
                        }),
                    ),
                ],
            },
            RealisticServerSpec {
                id: "ci-monitor",
                title: "CI & Build Monitor",
                description: "Continuous integration pipelines, test failures, build artifacts, and container status (CIビルド監視)",
                transport: McpTransport::LoopbackHttp,
                tools: vec![
                    make_tool(
                        "list_pipeline_runs",
                        "List recent CI workflow pipeline runs with pass/fail status and duration (CIパイプライン履歴)",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo": {"type": "string", "description": "Repository slug"},
                                "branch": {"type": "string", "description": "Filter pipeline runs by branch"},
                                "status": {"type": "string", "description": "Run state such as failure, success, or running"},
                                "limit": {"type": "integer", "description": "Maximum pipeline runs to return"}
                            },
                            "required": ["repo"]
                        }),
                    ),
                    make_tool(
                        "get_build_failure_logs",
                        "Fetch failing step console logs and stack traces for a CI build job (ビルド失敗ログ)",
                        json!({
                            "type": "object",
                            "properties": {
                                "run_id": {"type": "string", "description": "CI pipeline run identifier"},
                                "job_name": {"type": "string", "description": "Failing job name"},
                                "tail_lines": {"type": "integer", "description": "Number of trailing log lines"}
                            },
                            "required": ["run_id"]
                        }),
                    ),
                    make_tool(
                        "list_flaky_tests",
                        "Identify flaky unit and integration tests with intermittent failure rates",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo": {"type": "string", "description": "Repository slug"},
                                "window_days": {"type": "integer", "description": "Lookback window in days"},
                                "min_flake_rate": {"type": "number", "description": "Minimum flake rate threshold"}
                            },
                            "required": ["repo"]
                        }),
                    ),
                    make_tool(
                        "inspect_docker_containers",
                        "Inspect running local Docker containers, exposed ports, CPU usage, and healthchecks (Dockerコンテナ確認)",
                        json!({
                            "type": "object",
                            "properties": {
                                "include_stopped": {"type": "boolean", "description": "Include exited containers"},
                                "label_filter": {"type": "string", "description": "Filter containers by Docker label"}
                            }
                        }),
                    ),
                    make_tool(
                        "trigger_workflow_dispatch",
                        "Trigger a manual CI workflow run on a chosen branch with input parameters",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo": {"type": "string", "description": "Repository slug"},
                                "workflow": {"type": "string", "description": "Workflow file name"},
                                "branch": {"type": "string", "description": "Git branch to run against"},
                                "inputs": {"type": "object", "description": "Workflow dispatch key-value inputs"}
                            },
                            "required": ["repo", "workflow", "branch"]
                        }),
                    ),
                    make_tool(
                        "download_build_artifact",
                        "Download a named CI build artifact or coverage report into a local directory",
                        json!({
                            "type": "object",
                            "properties": {
                                "run_id": {"type": "string", "description": "CI pipeline run identifier"},
                                "artifact_name": {"type": "string", "description": "Artifact archive name"},
                                "dest_dir": {"type": "string", "description": "Local download folder"}
                            },
                            "required": ["run_id", "artifact_name"]
                        }),
                    ),
                    make_tool(
                        "get_code_coverage_report",
                        "Retrieve line and branch test coverage percentages per module",
                        json!({
                            "type": "object",
                            "properties": {
                                "repo": {"type": "string", "description": "Repository slug"},
                                "commit_sha": {"type": "string", "description": "Commit SHA for coverage snapshot"},
                                "module_filter": {"type": "string", "description": "Optional crate or module prefix"}
                            },
                            "required": ["repo"]
                        }),
                    ),
                    make_tool(
                        "get_clock_uptime",
                        "Return current system wall clock time, timezone, and CI runner uptime (システム時刻・稼働時間)",
                        json!({
                            "type": "object",
                            "properties": {
                                "timezone": {"type": "string", "description": "IANA timezone such as Asia/Tokyo"},
                                "include_loadavg": {"type": "boolean", "description": "Include 1m/5m/15m load averages"}
                            }
                        }),
                    ),
                ],
            },
            RealisticServerSpec {
                id: "local-net",
                title: "Local Network Diagnostics",
                description: "Loopback TCP/UDP port checks, DNS lookup, TLS cert inspection, and local HTTP health diagnostics (ローカルネットワーク診断)",
                transport: McpTransport::LoopbackHttp,
                tools: vec![
                    make_tool(
                        "check_tcp_port",
                        "Check whether a local TCP port is listening and measure connect latency (ローカルTCPポート確認)",
                        json!({
                            "type": "object",
                            "properties": {
                                "host": {"type": "string", "description": "Loopback hostname or IP such as 127.0.0.1"},
                                "port": {"type": "integer", "description": "TCP port number to probe"},
                                "timeout_ms": {"type": "integer", "description": "Connect timeout in milliseconds"}
                            },
                            "required": ["port"]
                        }),
                    ),
                    make_tool(
                        "list_listening_sockets",
                        "List all local listening TCP and UDP sockets with owning process PIDs",
                        json!({
                            "type": "object",
                            "properties": {
                                "protocol": {"type": "string", "description": "Filter by tcp, udp, or both"},
                                "only_loopback": {"type": "boolean", "description": "Show only loopback-bound listeners"}
                            }
                        }),
                    ),
                    make_tool(
                        "probe_http_health",
                        "Send a loopback HTTP GET healthcheck request and return status code and latency",
                        json!({
                            "type": "object",
                            "properties": {
                                "port": {"type": "integer", "description": "Loopback HTTP port"},
                                "path": {"type": "string", "description": "Healthcheck endpoint path such as /healthz"},
                                "timeout_ms": {"type": "integer", "description": "Request timeout in milliseconds"},
                                "expected_status": {"type": "integer", "description": "Expected HTTP status code"}
                            },
                            "required": ["port"]
                        }),
                    ),
                    make_tool(
                        "inspect_tls_certificate",
                        "Inspect TLS certificate expiration date, issuer, and SAN domains for a local endpoint",
                        json!({
                            "type": "object",
                            "properties": {
                                "host": {"type": "string", "description": "Local endpoint host"},
                                "port": {"type": "integer", "description": "TLS listening port"},
                                "sni_hostname": {"type": "string", "description": "SNI server name sent in ClientHello"}
                            },
                            "required": ["port"]
                        }),
                    ),
                    make_tool(
                        "resolve_local_dns",
                        "Resolve hostname records (A, AAAA, CNAME, TXT) using the local DNS resolver",
                        json!({
                            "type": "object",
                            "properties": {
                                "hostname": {"type": "string", "description": "Domain name to resolve"},
                                "record_type": {"type": "string", "description": "DNS record type (A, AAAA, CNAME, TXT)"},
                                "timeout_ms": {"type": "integer", "description": "Resolver timeout in milliseconds"}
                            },
                            "required": ["hostname"]
                        }),
                    ),
                    make_tool(
                        "trace_loopback_latency",
                        "Run repeated loopback TCP handshake probes to compute p50/p95 connect jitter",
                        json!({
                            "type": "object",
                            "properties": {
                                "port": {"type": "integer", "description": "Target loopback TCP port"},
                                "samples": {"type": "integer", "description": "Number of connect probes"},
                                "interval_ms": {"type": "integer", "description": "Delay between probes in milliseconds"}
                            },
                            "required": ["port"]
                        }),
                    ),
                    make_tool(
                        "check_proxy_env",
                        "Inspect local HTTP_PROXY, HTTPS_PROXY, and NO_PROXY environment routing rules",
                        json!({
                            "type": "object",
                            "properties": {
                                "target_host": {"type": "string", "description": "Destination hostname to test bypass rules"}
                            }
                        }),
                    ),
                    make_tool(
                        "inspect_webhook_payload",
                        "Inspect recent captured local webhook deliveries and HTTP request headers",
                        json!({
                            "type": "object",
                            "properties": {
                                "endpoint_id": {"type": "string", "description": "Local webhook receiver endpoint ID"},
                                "limit": {"type": "integer", "description": "Maximum recent webhook payloads to inspect"}
                            },
                            "required": ["endpoint_id"]
                        }),
                    ),
                ],
            },
        ]
    }

    fn realistic_agent_queries() -> Vec<(&'static str, &'static str, &'static str)> {
        vec![
            // Exact / direct identifiers
            ("git_status", "git-ops", "git_status"),
            ("gw__db-studio__list_tables", "db-studio", "list_tables"),
            // English natural language
            ("check if local tcp port is listening", "local-net", "check_tcp_port"),
            ("sql query read only", "db-studio", "run_sql_query"),
            ("git diff branch", "git-ops", "git_diff"),
            ("please show me how to find broken links in markdown", "docs-kb", "find_broken_links"),
            ("get failing build console logs stack trace", "ci-monitor", "get_build_failure_logs"),
            ("explain query execution plan index cost", "db-studio", "explain_query_plan"),
            ("show table columns primary foreign keys", "db-studio", "describe_table_schema"),
            ("what tests are flaky with failure rates", "ci-monitor", "list_flaky_tests"),
            // Parameter-only / schema-driven queries (including 2-level nested schema keys)
            ("sni_hostname", "local-net", "inspect_tls_certificate"),
            ("migrations_dir", "db-studio", "check_db_migrations"),
            ("ignore_whitespace context_lines", "git-ops", "git_diff"),
            ("record_type hostname", "local-net", "resolve_local_dns"),
            // Japanese CJK (no spaces) & Romaji queries
            ("ポート確認", "local-net", "check_tcp_port"),
            ("差分", "git-ops", "git_diff"),
            ("時刻", "ci-monitor", "get_clock_uptime"),
            ("障害対応ランブック", "docs-kb", "list_runbooks"),
            ("ぶらんち一覧", "git-ops", "git_branch_list"),
            ("ranbukku", "docs-kb", "list_runbooks"),
            // Typos & morphological variants
            ("git comit log", "git-ops", "git_commit_log"),
            ("dockr", "ci-monitor", "inspect_docker_containers"),
            ("system clok uptime", "ci-monitor", "get_clock_uptime"),
            ("running slow queries", "db-studio", "list_slow_queries"),
        ]
    }

    struct SearchEvalReport {
        total: usize,
        top1: usize,
        top3: usize,
        top5: usize,
        mrr: f64,
        lat_p50_ms: f64,
        lat_p95_ms: f64,
        lat_mean_ms: f64,
        misses: Vec<String>,
    }

    fn evaluate_search_recall(
        pool: &McpGatewayPool,
        jobs: &[JobDef],
        queries: &[(&str, &str, &str)],
    ) -> SearchEvalReport {
        // Warm cached GatewaySearchIndex once before measuring query latency
        let _ = pool.search_tools(jobs, &[], "git", None, 5);

        let mut top1 = 0usize;
        let mut top3 = 0usize;
        let mut top5 = 0usize;
        let mut rr_sum = 0.0f64;
        let mut lat_ms = Vec::with_capacity(queries.len());
        let mut misses = Vec::new();

        for &(query, expected_srv, expected_tool) in queries {
            let t0 = Instant::now();
            let hits = pool.search_tools(jobs, &[], query, None, 10);
            lat_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let rank = hits
                .iter()
                .position(|h| h.server_id == expected_srv && h.tool_name == expected_tool);
            if let Some(r0) = rank {
                rr_sum += 1.0 / ((r0 + 1) as f64);
            }
            match rank {
                Some(0) => {
                    top1 += 1;
                    top3 += 1;
                    top5 += 1;
                }
                Some(1..=2) => {
                    top3 += 1;
                    top5 += 1;
                    misses.push(format!(
                        "Top-{} (not #1): query={query:?} expected={expected_srv}/{expected_tool} got_top1={:?}",
                        rank.unwrap() + 1,
                        hits.first().map(|h| format!("{}/{}", h.server_id, h.tool_name))
                    ));
                }
                Some(3..=4) => {
                    top5 += 1;
                    misses.push(format!(
                        "Top-{} (not Top-3): query={query:?} expected={expected_srv}/{expected_tool}",
                        rank.unwrap() + 1
                    ));
                }
                _ => {
                    misses.push(format!(
                        "MISS: query={query:?} expected={expected_srv}/{expected_tool} got={:?}",
                        hits.iter()
                            .take(3)
                            .map(|h| format!("{}/{}", h.server_id, h.tool_name))
                            .collect::<Vec<_>>()
                    ));
                }
            }
        }

        let (lat_p50_ms, lat_p95_ms, _) = latency_stats(&lat_ms);
        let lat_mean_ms = if lat_ms.is_empty() {
            0.0
        } else {
            lat_ms.iter().sum::<f64>() / lat_ms.len() as f64
        };
        let mrr = if queries.is_empty() {
            0.0
        } else {
            rr_sum / queries.len() as f64
        };
        SearchEvalReport {
            total: queries.len(),
            top1,
            top3,
            top5,
            mrr,
            lat_p50_ms,
            lat_p95_ms,
            lat_mean_ms,
            misses,
        }
    }

    #[test]
    fn gateway_search_high_recall_across_40_realistic_tools() {
        let specs = build_realistic_40_tool_catalog();
        assert_eq!(specs.len(), 5);
        let total_tools: usize = specs.iter().map(|s| s.tools.len()).sum();
        assert_eq!(total_tools, 40);

        let pool = McpGatewayPool::new();
        let mut jobs = Vec::with_capacity(specs.len());

        for spec in &specs {
            let mut job = JobDef::new_default(
                JobKind::Mcp,
                spec.id.to_string(),
                spec.title.to_string(),
            );
            job.description = spec.description.to_string();
            job.mcp_transport = Some(spec.transport);
            job.gateway_expose = GatewayExposeMode::Lazy;
            job.standby = true;

            let arc = pool.get_or_create_entry(&job.id);
            let mut entry = arc.lock().unwrap();
            entry.tools = spec.tools.clone();
            entry.catalog_loaded = true;
            jobs.push(job);
        }
        pool.bump_catalog_revision();

        let queries = realistic_agent_queries();
        assert_eq!(queries.len(), 24);

        let report = evaluate_search_recall(&pool, &jobs, &queries);
        let top1_pct = (report.top1 as f64 / report.total as f64) * 100.0;
        let top3_pct = (report.top3 as f64 / report.total as f64) * 100.0;
        let top5_pct = (report.top5 as f64 / report.total as f64) * 100.0;

        println!(
            "Hybrid BM25F+Ngram+Server+RRF recall across 40 tools / {} queries: Top-1={}/{} ({top1_pct:.1}%), Top-3={}/{} ({top3_pct:.1}%), Top-5={}/{} ({top5_pct:.1}%), MRR={:.3}, p50={:.0}µs, p95={:.0}µs",
            report.total,
            report.top1,
            report.total,
            report.top3,
            report.total,
            report.top5,
            report.total,
            report.mrr,
            report.lat_p50_ms * 1000.0,
            report.lat_p95_ms * 1000.0
        );
        for m in &report.misses {
            println!("  note: {m}");
        }

        assert!(
            report.top1 * 100 >= report.total * 80,
            "Expected Top-1 recall >= 80%, got {}/{} ({top1_pct:.1}%). Misses: {:?}",
            report.top1,
            report.total,
            report.misses
        );
        assert!(
            report.top3 * 100 >= report.total * 95,
            "Expected Top-3 recall >= 95%, got {}/{} ({top3_pct:.1}%). Misses: {:?}",
            report.top3,
            report.total,
            report.misses
        );
        assert!(
            report.mrr >= 0.88,
            "Expected MRR >= 0.88, got {:.3}",
            report.mrr
        );

        // Verify light English morphological stemming invariants
        assert_eq!(stem_english_token("ports"), "port");
        assert_eq!(stem_english_token("running"), "run");
        assert_eq!(stem_english_token("queries"), "query");
        assert_eq!(stem_english_token("branches"), "branch");
        assert_eq!(stem_english_token("committed"), "commit");

        // Verify partial-coverage BM25F + RRF ranking (no cliff to 0 when unknown term present)
        let partial = pool.search_tools(&jobs, &[], "tcp port nonexistentwordxyz", None, 5);
        assert!(
            !partial.is_empty(),
            "Partial multi-word query must not drop to 0"
        );
        assert_eq!(partial[0].tool_name, "check_tcp_port");

        // Verify cached index reuse & invalidation when catalog revision bumps
        let idx1 = pool.get_or_build_search_index(&jobs, &[]);
        let idx2 = pool.get_or_build_search_index(&jobs, &[]);
        assert!(Arc::ptr_eq(&idx1, &idx2), "Repeated queries must reuse cached GatewaySearchIndex");
        pool.bump_catalog_revision();
        let idx3 = pool.get_or_build_search_index(&jobs, &[]);
        assert!(!Arc::ptr_eq(&idx1, &idx3), "Catalog revision bump must invalidate cached index");

        // Verify search_tools_with_semantic with disabled SemanticConfig matches default identically
        let disabled_sem = SemanticConfig::default();
        assert!(!disabled_sem.enabled);
        let hits_sem_off = pool.search_tools_with_semantic(
            &jobs,
            &[],
            "ポート確認",
            None,
            5,
            Some(&disabled_sem),
        );
        assert_eq!(hits_sem_off[0].tool_name, "check_tcp_port");

        // Verify camelCase splitting & 2-level nested input_schema indexing
        let mut camel_job =
            JobDef::new_default(JobKind::Mcp, "camel-srv".into(), "Camel Server".into());
        camel_job.gateway_expose = GatewayExposeMode::Lazy;
        let camel_tool = make_tool(
            "fetchHTTPTimeoutMetrics",
            "Collect service metrics",
            json!({
                "type": "object",
                "properties": {
                    "target": {
                        "type": "object",
                        "properties": {
                            "retry_backoff_ms": {
                                "type": "integer",
                                "description": "Exponential retry backoff interval"
                            }
                        }
                    }
                }
            }),
        );
        let arc = pool.get_or_create_entry(&camel_job.id);
        {
            let mut e = arc.lock().unwrap();
            e.tools = vec![camel_tool];
            e.catalog_loaded = true;
        }
        pool.bump_catalog_revision();
        let mut jobs_plus = jobs.clone();
        jobs_plus.push(camel_job);

        assert_eq!(
            split_identifier_words("fetchHTTPTimeoutMetrics"),
            vec!["fetch", "http", "timeout", "metrics"]
        );
        let camel_hits = pool.search_tools(&jobs_plus, &[], "http timeout metrics", None, 3);
        assert_eq!(camel_hits[0].tool_name, "fetchHTTPTimeoutMetrics");

        let nested_schema_hits = pool.search_tools(&jobs_plus, &[], "retry backoff", None, 3);
        assert_eq!(nested_schema_hits[0].tool_name, "fetchHTTPTimeoutMetrics");
    }

    #[test]
    fn gateway_concurrent_calls_do_not_block_unrelated_servers() {
        let dir = unique_tmp_dir("concurrent_isolation");
        let py_script = write_mock_stdio_mcp_script(
            &dir,
            "delay_mcp.py",
            r#"import json, sys, time

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    req = json.loads(raw)
    method = req.get("method", "")
    req_id = req.get("id")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "delay-mcp", "version": "1.0"}
            }
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {"name": "slow_tool", "description": "Sleeps 250ms", "inputSchema": {"type": "object"}},
                    {"name": "fast_tool", "description": "Returns immediately", "inputSchema": {"type": "object"}}
                ]
            }
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "tools/call":
        name = req.get("params", {}).get("name", "")
        if name == "slow_tool":
            time.sleep(0.25)
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "isError": False,
                "content": [{"type": "text", "text": json.dumps({"tool": name, "ok": True})}]
            }
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
"#,
        );

        let mut slow_job =
            JobDef::new_default(JobKind::Mcp, "server-a".into(), "Slow Server A".into());
        slow_job.command = format!("exec python3 '{}'", py_script.display());
        slow_job.mcp_transport = Some(McpTransport::Stdio);
        slow_job.gateway_expose = GatewayExposeMode::Lazy;
        slow_job.standby = true;

        let mut fast_job =
            JobDef::new_default(JobKind::Mcp, "server-b".into(), "Fast Server B".into());
        fast_job.command = format!("exec python3 '{}'", py_script.display());
        fast_job.mcp_transport = Some(McpTransport::Stdio);
        fast_job.gateway_expose = GatewayExposeMode::Lazy;
        fast_job.standby = true;

        let jobs = Arc::new(vec![slow_job, fast_job]);
        let pool = Arc::new(McpGatewayPool::with_timeout_ms(5_000));
        pool.sync_standby_servers(&jobs);

        assert!(pool.active_stdio_pid("server-a").is_some());
        assert!(pool.active_stdio_pid("server-b").is_some());

        // Launch Server A's 250ms slow_tool first so it acquires server-a's per-job mutex.
        let pool_a = Arc::clone(&pool);
        let jobs_a = Arc::clone(&jobs);
        let slow_handle = thread::spawn(move || {
            let t0 = Instant::now();
            let res = pool_a
                .call_tool(&jobs_a, &[], "server-a", "slow_tool", json!({}), true)
                .expect("slow_tool call");
            (res, t0.elapsed())
        });

        // Give Thread A 25ms to enter server-a's locked call before launching Thread B.
        thread::sleep(Duration::from_millis(25));

        let pool_b = Arc::clone(&pool);
        let jobs_b = Arc::clone(&jobs);
        let fast_handle = thread::spawn(move || {
            let t0 = Instant::now();
            let res = pool_b
                .call_tool(&jobs_b, &[], "server-b", "fast_tool", json!({}), true)
                .expect("fast_tool call");
            (res, t0.elapsed())
        });

        let (fast_res, fast_elapsed) = fast_handle.join().unwrap();
        let (slow_res, slow_elapsed) = slow_handle.join().unwrap();

        assert!(!fast_res.is_error);
        assert!(!slow_res.is_error);
        assert!(
            slow_elapsed >= Duration::from_millis(220),
            "Server A slow_tool should have slept ~250ms, took {:?}",
            slow_elapsed
        );
        assert!(
            fast_elapsed < Duration::from_millis(120),
            "Server B fast_tool must not be blocked by Server A (took {:?}, expected < 120ms)",
            fast_elapsed
        );

        pool.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gateway_preserves_utf8_nested_json_and_is_error_parity() {
        let dir = unique_tmp_dir("utf8_parity");
        let py_script = write_mock_stdio_mcp_script(
            &dir,
            "parity_mcp.py",
            r#"import json, sys

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    req = json.loads(raw)
    method = req.get("method", "")
    req_id = req.get("id")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "parity-mcp", "version": "1.0"}
            }
        }
        sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
        sys.stdout.flush()
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {"name": "complex_echo", "description": "Echo nested UTF-8 JSON", "inputSchema": {"type": "object"}},
                    {"name": "fail_tool", "description": "Returns MCP isError: true", "inputSchema": {"type": "object"}}
                ]
            }
        }
        sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
        sys.stdout.flush()
    elif method == "tools/call":
        params = req.get("params", {})
        name = params.get("name", "")
        args = params.get("arguments", {})
        if name == "fail_tool":
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "isError": True,
                    "content": [{"type": "text", "text": "Validation failed: 日本語エラー ⚠️"}]
                }
            }
        else:
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "isError": False,
                    "content": [{
                        "type": "text",
                        "text": json.dumps({"echo": args, "status": "日本語テスト 🚀"}, ensure_ascii=False)
                    }]
                }
            }
        sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
        sys.stdout.flush()
"#,
        );

        let mut job = JobDef::new_default(
            JobKind::Mcp,
            "parity-mcp".into(),
            "Parity Mock MCP".into(),
        );
        job.command = format!("exec python3 '{}'", py_script.display());
        job.mcp_transport = Some(McpTransport::Stdio);
        job.gateway_expose = GatewayExposeMode::Direct;
        job.standby = true;

        let complex_args = json!({
            "message": "日本語テスト 🚀",
            "flags": [true, false, null],
            "nested": {
                "items": [1, 2.5, "カタカナ・ひらがな・漢字", {"deep": [null, true]}],
                "empty_array": [],
                "empty_obj": {}
            }
        });

        // 1. Direct call via raw Stdio session (no Gateway wrapper)
        let fp = JobConfigFingerprint::from_job(&job);
        let mut direct_session = spawn_and_init_stdio_session(&job, fp, 5_000).expect("direct init");
        let direct_ok_resp = stdio_send_request(
            &mut direct_session,
            "tools/call",
            json!({"name": "complex_echo", "arguments": complex_args.clone()}),
            5_000,
        )
        .expect("direct complex_echo");
        let direct_err_resp = stdio_send_request(
            &mut direct_session,
            "tools/call",
            json!({"name": "fail_tool", "arguments": {}}),
            5_000,
        )
        .expect("direct fail_tool");
        drop(direct_session);

        // 2. Gateway call via McpGatewayPool
        let jobs = vec![job.clone()];
        let pool = McpGatewayPool::with_timeout_ms(5_000);
        pool.sync_standby_servers(&jobs);

        let gw_ok = pool
            .call_tool(&jobs, &[], "parity-mcp", "complex_echo", complex_args, true)
            .expect("gateway complex_echo");
        assert!(!gw_ok.is_error);
        let gw_ok_resp: Value = serde_json::from_str(&gw_ok.raw_json).expect("gw ok json");
        assert_eq!(
            gw_ok_resp["result"], direct_ok_resp["result"],
            "Gateway result JSON must match Direct result identically"
        );
        let gw_payload: Value = serde_json::from_str(&gw_ok.text_preview).expect("preview json");
        assert_eq!(gw_payload["status"], json!("日本語テスト 🚀"));
        assert_eq!(gw_payload["echo"]["flags"], json!([true, false, null]));
        assert_eq!(
            gw_payload["echo"]["nested"]["items"][2],
            json!("カタカナ・ひらがな・漢字")
        );

        let gw_err = pool
            .call_tool(&jobs, &[], "parity-mcp", "fail_tool", json!({}), true)
            .expect("gateway fail_tool");
        let direct_is_err = direct_err_resp
            .pointer("/result/isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        assert!(direct_is_err);
        assert!(gw_err.is_error, "Gateway must propagate isError: true");
        let gw_err_resp: Value = serde_json::from_str(&gw_err.raw_json).expect("gw err json");
        assert_eq!(gw_err_resp["result"], direct_err_resp["result"]);
        assert!(gw_err.text_preview.contains("日本語エラー ⚠️"));

        pool.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    // ========================================================================
    // Reproducible Quantitative Benchmark (5 Real MCP Processes, 40 Tools)
    // Run via:
    //   cargo test --release -- --ignored mcp_gateway::tests::bench_gateway_vs_direct_comprehensive --nocapture
    // ========================================================================

    struct BenchCleanupGuard {
        orig_home: Option<String>,
        ipc_handle: Option<crate::ipc::IpcServerHandle>,
        shutdown_shared_gw: bool,
        children: Vec<(Child, i32)>,
        temp_dirs: Vec<PathBuf>,
    }

    impl Drop for BenchCleanupGuard {
        fn drop(&mut self) {
            if let Some(handle) = self.ipc_handle.take() {
                handle.stop();
            }
            if self.shutdown_shared_gw {
                shared_gateway().shutdown_all();
            }
            for (mut child, pgid) in self.children.drain(..) {
                terminate_child_group(&mut child, pgid);
            }
            if let Some(ref home) = self.orig_home {
                unsafe {
                    std::env::set_var("HOME", home);
                }
            }
            for dir in self.temp_dirs.drain(..) {
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }

    fn count_lex_tokens(text: &str) -> usize {
        let mut count = 0usize;
        let mut in_word = false;
        for ch in text.chars() {
            if ch.is_alphanumeric() || ch == '_' {
                if !in_word {
                    count += 1;
                    in_word = true;
                }
            } else {
                in_word = false;
                if !ch.is_whitespace() {
                    count += 1;
                }
            }
        }
        count
    }

    fn latency_stats(samples: &[f64]) -> (f64, f64, f64) {
        if samples.is_empty() {
            return (0.0, 0.0, 0.0);
        }
        let mut sorted = samples.to_vec();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = sorted.len();
        let p50 = sorted[(n - 1) * 50 / 100];
        let p95 = sorted[((n - 1) * 95 + 99) / 100];
        let max = sorted[n - 1];
        (p50, p95, max)
    }

    fn read_process_rss_kb(pid: u32) -> Option<u64> {
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok()
    }

    fn bench_gateway_meta_tools_json() -> Vec<Value> {
        vec![
            json!({
                "name": "gateway_search_tools",
                "description": "Search tools across Standby & Lazy downstream MCP servers managed by FeatherHub without bloating tools/list. Call this first to discover downstream tools and their input schemas.",
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false
                },
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Optional search keywords over tool names, descriptions, and server names."
                        },
                        "server": {
                            "type": "string",
                            "description": "Optional downstream MCP server job ID or title filter."
                        },
                        "limit": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 40,
                            "description": "Maximum number of tool matches to return (default 10, max 40)."
                        }
                    },
                    "additionalProperties": false
                }
            }),
            json!({
                "name": "gateway_call_tool",
                "description": "Invoke a tool on a downstream MCP server managed by FeatherHub Gateway (credentials stay isolated inside FeatherHub Keychain).",
                "annotations": {
                    "readOnlyHint": false,
                    "destructiveHint": false,
                    "idempotentHint": false,
                    "openWorldHint": true
                },
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "server": {
                            "type": "string",
                            "description": "Downstream MCP server job ID returned by gateway_search_tools."
                        },
                        "tool": {
                            "type": "string",
                            "description": "Downstream MCP tool name returned by gateway_search_tools."
                        },
                        "arguments": {
                            "type": "object",
                            "description": "JSON object arguments matching the downstream tool's inputSchema."
                        }
                    },
                    "required": ["server", "tool"],
                    "additionalProperties": false
                }
            }),
        ]
    }

    #[test]
    #[ignore]
    fn bench_gateway_vs_direct_comprehensive() {
        let pid = std::process::id();
        let bench_root = PathBuf::from("/tmp").join(format!("fh_gw_bench_{pid}"));
        let _ = fs::remove_dir_all(&bench_root);
        let bench_home = bench_root.join("home");
        let scripts_dir = bench_root.join("scripts");
        let sock_path = bench_root.join("ipc.sock");
        fs::create_dir_all(bench_home.join(".config").join("feather-hub")).unwrap();
        fs::create_dir_all(&scripts_dir).unwrap();

        let orig_home = std::env::var("HOME").ok();
        let mut guard = BenchCleanupGuard {
            orig_home,
            ipc_handle: None,
            shutdown_shared_gw: false,
            children: Vec::new(),
            temp_dirs: vec![bench_root.clone()],
        };

        // Isolate HOME for this ignored benchmark so real ~/.config/feather-hub is NEVER touched.
        unsafe {
            std::env::set_var("HOME", &bench_home);
        }

        // Write realistic Python3 Stdio MCP server script
        let stdio_py = write_mock_stdio_mcp_script(
            &scripts_dir,
            "bench_stdio_mcp.py",
            r#"import json, os, sys, time

cfg_path = sys.argv[1]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

server_name = cfg["id"]
tools = cfg["tools"]
call_seq = 0

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    req = json.loads(raw)
    method = req.get("method", "")
    req_id = req.get("id")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": server_name, "version": "1.0.0"}
            }
        }
        sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
        sys.stdout.flush()
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"tools": tools}
        }
        sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
        sys.stdout.flush()
    elif method == "tools/call":
        call_seq += 1
        params = req.get("params", {})
        tool_name = params.get("name", "")
        args = params.get("arguments") or {}
        sleep_ms = args.get("_sleep_ms", 0)
        if isinstance(sleep_ms, (int, float)) and sleep_ms > 0:
            time.sleep(sleep_ms / 1000.0)
        if args.get("_simulate_error"):
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "isError": True,
                    "content": [{"type": "text", "text": "Upstream MCP error: 日本語エラー ⚠️"}]
                }
            }
        elif args.get("_echo_secret_env"):
            env_key = str(args["_echo_secret_env"])
            val = os.environ.get(env_key, "")
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "isError": False,
                    "content": [{"type": "text", "text": f"token={val}"}]
                }
            }
        else:
            payload = {
                "server": server_name,
                "tool": tool_name,
                "pid": os.getpid(),
                "seq": call_seq,
                "args": args
            }
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "isError": False,
                    "content": [{"type": "text", "text": json.dumps(payload, ensure_ascii=False)}]
                }
            }
        sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
        sys.stdout.flush()
"#,
        );

        // Write realistic Python3 Streamable HTTP MCP server script (ephemeral loopback port)
        let http_py = write_mock_stdio_mcp_script(
            &scripts_dir,
            "bench_http_mcp.py",
            r#"import json, os, sys, time, uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

cfg_path = sys.argv[1]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

server_name = cfg["id"]
tools = cfg["tools"]
sessions = set()
call_seq = 0

class McpHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, format, *args):
        pass
    def do_POST(self):
        global call_seq
        if self.path != "/mcp":
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.send_header("Connection", "close")
            self.end_headers()
            return
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length > 0 else b"{}"
        req = json.loads(body.decode("utf-8"))
        method = req.get("method", "")
        req_id = req.get("id")
        sid = self.headers.get("Mcp-Session-Id", "")

        if method == "initialize":
            new_sid = f"sess-{uuid.uuid4().hex[:12]}"
            sessions.add(new_sid)
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": server_name, "version": "1.0.0"}
                }
            }
            out = json.dumps(resp, ensure_ascii=False).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Mcp-Session-Id", new_sid)
            self.send_header("Content-Length", str(len(out)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(out)
        elif method == "notifications/initialized":
            self.send_response(202)
            self.send_header("Content-Length", "0")
            self.send_header("Connection", "close")
            self.end_headers()
        elif method == "tools/list":
            if sid and sid not in sessions:
                err = b'{"error":"Session expired"}'
                self.send_response(404)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(err)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(err)
                return
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {"tools": tools}
            }
            out = json.dumps(resp, ensure_ascii=False).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(out)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(out)
        elif method == "tools/call":
            if sid and sid not in sessions:
                err = b'{"error":"Session expired"}'
                self.send_response(404)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(err)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(err)
                return
            call_seq += 1
            params = req.get("params", {})
            tool_name = params.get("name", "")
            args = params.get("arguments") or {}
            payload = {
                "server": server_name,
                "tool": tool_name,
                "pid": os.getpid(),
                "seq": call_seq,
                "args": args
            }
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "isError": False,
                    "content": [{"type": "text", "text": json.dumps(payload, ensure_ascii=False)}]
                }
            }
            out = json.dumps(resp, ensure_ascii=False).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(out)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(out)
        else:
            self.send_response(400)
            self.send_header("Content-Length", "0")
            self.send_header("Connection", "close")
            self.end_headers()

class ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True

srv = ReusableServer(("127.0.0.1", 0), McpHandler)
port = srv.server_address[1]
sys.stdout.write(f"READY {port}\n")
sys.stdout.flush()
srv.serve_forever()
"#,
        );

        let specs = build_realistic_40_tool_catalog();
        let bench_secret = "FH_BENCH_KEYCHAIN_SECRET_9942XYZ";
        let mut jobs: Vec<JobDef> = Vec::with_capacity(specs.len());
        let mut http_pids: Vec<u32> = Vec::new();

        for spec in &specs {
            let tools_json: Vec<Value> = spec
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": t.input_schema
                    })
                })
                .collect();
            let cfg_file = scripts_dir.join(format!("{}.json", spec.id));
            fs::write(
                &cfg_file,
                serde_json::to_string(&json!({
                    "id": spec.id,
                    "tools": tools_json
                }))
                .unwrap(),
            )
            .unwrap();

            let mut job = JobDef::new_default(
                JobKind::Mcp,
                spec.id.to_string(),
                spec.title.to_string(),
            );
            job.description = spec.description.to_string();
            job.mcp_transport = Some(spec.transport);
            job.gateway_expose = GatewayExposeMode::Direct;
            job.standby = true;

            if spec.transport == McpTransport::Stdio {
                job.command = format!(
                    "exec python3 '{}' '{}'",
                    stdio_py.display(),
                    cfg_file.display()
                );
                if spec.id == "git-ops" {
                    job.env.push(("BENCH_API_SECRET".to_string(), bench_secret.to_string()));
                }
            } else {
                // Spawn real Python3 Streamable HTTP MCP server bound to ephemeral loopback port
                let mut cmd = std::process::Command::new("python3");
                cmd.arg(&http_py)
                    .arg(&cfg_file)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                unsafe {
                    cmd.pre_exec(|| {
                        if libc::setpgid(0, 0) != 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
                let mut child = cmd.spawn().expect("spawn bench python3 http mcp");
                let child_pid = child.id();
                let stdout = child.stdout.take().expect("http server stdout");
                let mut reader = BufReader::new(stdout);
                let mut ready_line = String::new();
                reader.read_line(&mut ready_line).expect("read READY port");
                let bound_port: u16 = ready_line
                    .trim()
                    .strip_prefix("READY ")
                    .expect("READY <port> banner")
                    .parse()
                    .expect("valid ephemeral port");
                http_pids.push(child_pid);
                guard.children.push((child, child_pid as i32));

                job.port = Some(bound_port);
                job.mcp_endpoint_path = Some("/mcp".to_string());
            }

            jobs.push(job);
        }

        // Persist bench jobs inside isolated $TMP_HOME/.config/feather-hub/jobs.json for IPC server
        crate::jobs::save_declarative_jobs(&jobs).expect("save isolated bench jobs.json");

        // Warm process-wide shared_gateway() (used by IPC server) and a dedicated pool
        let shared_gw = shared_gateway();
        guard.shutdown_shared_gw = true;
        shared_gw.sync_standby_servers(&jobs);

        let pool = Arc::new(McpGatewayPool::with_timeout_ms(10_000));
        pool.sync_standby_servers(&jobs);

        // Start real local Unix socket IPC server
        let mut perms = crate::ipc::IpcPermissions::default();
        perms.gateway_enabled = true;
        perms.agent_profiles = crate::config::default_agent_profiles();
        let ipc_state = Arc::new(std::sync::RwLock::new(crate::ipc::LiveIpcState {
            permissions: perms,
            ..Default::default()
        }));
        let focus_cb: crate::ipc::FocusCallback = Arc::new(|id| Ok(format!("focused {id}")));
        let ipc_handle =
            crate::ipc::start_ipc_server_managed(sock_path.clone(), ipc_state, focus_cb, None)
                .expect("start bench IPC server");
        guard.ipc_handle = Some(ipc_handle);

        // ====================================================================
        // 1. Context / Prompt Token Bloat (tools/list payload size)
        // ====================================================================
        let mut direct_individual_tools: Vec<Value> = Vec::new();
        for job in &jobs {
            if job.effective_mcp_transport() == McpTransport::Stdio {
                let fp = JobConfigFingerprint::from_job(job);
                let mut s = spawn_and_init_stdio_session(job, fp, 10_000).expect("direct list init");
                let resp = stdio_send_request(&mut s, "tools/list", json!({}), 10_000)
                    .expect("direct stdio tools/list");
                if let Some(arr) = resp.pointer("/result/tools").and_then(|v| v.as_array()) {
                    direct_individual_tools.extend(arr.iter().cloned());
                }
            } else {
                let port = job.port.unwrap();
                let ep = job.effective_mcp_endpoint_path();
                let fp = JobConfigFingerprint::from_job(job);
                let mut s = init_http_session(job, port, ep, fp, 10_000).expect("direct http init");
                let (resp, _) =
                    http_send_request(&mut s, "tools/list", json!({}), 10_000)
                        .map_err(HttpCallError::into_message)
                        .expect("direct http tools/list");
                if let Some(arr) = resp.pointer("/result/tools").and_then(|v| v.as_array()) {
                    direct_individual_tools.extend(arr.iter().cloned());
                }
            }
        }
        assert_eq!(direct_individual_tools.len(), 40);

        let direct_hits = pool.list_direct_tools(&jobs, &[]);
        assert_eq!(direct_hits.len(), 40);
        let mut gw_direct_tools: Vec<Value> = bench_gateway_meta_tools_json();
        for h in &direct_hits {
            gw_direct_tools.push(json!({
                "name": h.direct_name,
                "description": format!("[{}] {}", h.server_title, h.description),
                "inputSchema": h.input_schema
            }));
        }
        let gw_lazy_tools: Vec<Value> = bench_gateway_meta_tools_json();

        let direct_json = serde_json::to_string(&direct_individual_tools).unwrap();
        let gw_direct_json = serde_json::to_string(&gw_direct_tools).unwrap();
        let gw_lazy_json = serde_json::to_string(&gw_lazy_tools).unwrap();

        let direct_bytes = direct_json.len();
        let gw_direct_bytes = gw_direct_json.len();
        let gw_lazy_bytes = gw_lazy_json.len();

        let direct_tok4 = (direct_bytes + 3) / 4;
        let gw_direct_tok4 = (gw_direct_bytes + 3) / 4;
        let gw_lazy_tok4 = (gw_lazy_bytes + 3) / 4;

        let direct_lex = count_lex_tokens(&direct_json);
        let gw_direct_lex = count_lex_tokens(&gw_direct_json);
        let gw_lazy_lex = count_lex_tokens(&gw_lazy_json);

        let lazy_reduction_bytes_pct =
            (1.0 - (gw_lazy_bytes as f64 / direct_bytes as f64)) * 100.0;
        let lazy_reduction_lex_pct = (1.0 - (gw_lazy_lex as f64 / direct_lex as f64)) * 100.0;

        // Linear projection to 10 servers / 100 tools (2.5x direct tools; Lazy remains O(1))
        let proj100_direct_bytes = (direct_bytes as f64 * 2.5).round() as usize;
        let proj100_direct_tok4 = (proj100_direct_bytes + 3) / 4;
        let proj100_direct_lex = (direct_lex as f64 * 2.5).round() as usize;
        let proj100_gw_direct_bytes =
            gw_lazy_bytes + ((gw_direct_bytes - gw_lazy_bytes) as f64 * 2.5).round() as usize;
        let proj100_gw_direct_tok4 = (proj100_gw_direct_bytes + 3) / 4;
        let proj100_lazy_reduction_pct =
            (1.0 - (gw_lazy_bytes as f64 / proj100_direct_bytes as f64)) * 100.0;

        // ====================================================================
        // 2A. Cold Start Latency (5 iterations across all 5 servers)
        // ====================================================================
        let first_tools = [
            ("git-ops", "git_status", json!({"repo_path": "/tmp/demo"})),
            ("db-studio", "list_tables", json!({"database": "local"})),
            ("docs-kb", "list_runbooks", json!({"service": "api"})),
            ("ci-monitor", "get_clock_uptime", json!({"timezone": "Asia/Tokyo"})),
            ("local-net", "check_tcp_port", json!({"port": 8080})),
        ];

        const COLD_ITERS: usize = 5;
        let mut direct_cold_5srv_ms = Vec::with_capacity(COLD_ITERS);
        let mut direct_cold_stdio_ms = Vec::new();
        let mut direct_cold_http_ms = Vec::new();

        for _ in 0..COLD_ITERS {
            let t_all = Instant::now();
            for (job, (_, tool_name, args)) in jobs.iter().zip(first_tools.iter()) {
                let t_one = Instant::now();
                if job.effective_mcp_transport() == McpTransport::Stdio {
                    let fp = JobConfigFingerprint::from_job(job);
                    let mut s = spawn_and_init_stdio_session(job, fp, 10_000).expect("cold stdio");
                    let _ = stdio_send_request(&mut s, "tools/list", json!({}), 10_000)
                        .expect("cold stdio list");
                    let _ = stdio_send_request(
                        &mut s,
                        "tools/call",
                        json!({"name": tool_name, "arguments": args}),
                        10_000,
                    )
                    .expect("cold stdio call");
                    direct_cold_stdio_ms.push(t_one.elapsed().as_secs_f64() * 1000.0);
                } else {
                    let port = job.port.unwrap();
                    let ep = job.effective_mcp_endpoint_path();
                    let fp = JobConfigFingerprint::from_job(job);
                    let mut s = init_http_session(job, port, ep, fp, 10_000).expect("cold http");
                    let _ = http_send_request(&mut s, "tools/list", json!({}), 10_000)
                        .map_err(HttpCallError::into_message)
                        .expect("cold http list");
                    let _ = http_send_request(
                        &mut s,
                        "tools/call",
                        json!({"name": tool_name, "arguments": args}),
                        10_000,
                    )
                    .map_err(HttpCallError::into_message)
                    .expect("cold http call");
                    direct_cold_http_ms.push(t_one.elapsed().as_secs_f64() * 1000.0);
                }
            }
            direct_cold_5srv_ms.push(t_all.elapsed().as_secs_f64() * 1000.0);
        }

        // Gateway Standby (already warm): cached catalog lookup + 1st call_tool across all 5 servers
        let mut gw_standby_5srv_ms = Vec::with_capacity(COLD_ITERS);
        for _ in 0..COLD_ITERS {
            let t_all = Instant::now();
            let _ = pool.list_direct_tools(&jobs, &[]);
            for (srv_id, tool_name, args) in &first_tools {
                let _ = pool
                    .call_tool(&jobs, &[], srv_id, tool_name, args.clone(), true)
                    .expect("standby warm first call");
            }
            gw_standby_5srv_ms.push(t_all.elapsed().as_secs_f64() * 1000.0);
        }

        // Gateway Cold On-Demand (standby = false, fresh uncached pool: refresh + 1st call_tool)
        let jobs_ondemand: Vec<JobDef> = jobs
            .iter()
            .cloned()
            .map(|mut j| {
                j.standby = false;
                j
            })
            .collect();
        let mut gw_cold_ondemand_5srv_ms = Vec::with_capacity(COLD_ITERS);
        for _ in 0..COLD_ITERS {
            let cold_pool = McpGatewayPool::with_timeout_ms(10_000);
            let t_all = Instant::now();
            for (job, (srv_id, tool_name, args)) in jobs_ondemand.iter().zip(first_tools.iter()) {
                let _ = cold_pool.refresh_job_catalog(job).expect("cold gw refresh");
                let _ = cold_pool
                    .call_tool(&jobs_ondemand, &[], srv_id, tool_name, args.clone(), true)
                    .expect("cold gw first call");
            }
            gw_cold_ondemand_5srv_ms.push(t_all.elapsed().as_secs_f64() * 1000.0);
            cold_pool.shutdown_all();
        }

        // ====================================================================
        // 2B. Warm Steady-State Latency (30 calls per transport: Stdio & HTTP)
        // ====================================================================
        const WARM_CALLS: usize = 30;
        let stdio_job = &jobs[0]; // git-ops
        let http_job = &jobs[4]; // local-net

        let mut direct_stdio_sess = spawn_and_init_stdio_session(
            stdio_job,
            JobConfigFingerprint::from_job(stdio_job),
            10_000,
        )
        .expect("direct warm stdio");
        let mut direct_http_sess = init_http_session(
            http_job,
            http_job.port.unwrap(),
            http_job.effective_mcp_endpoint_path(),
            JobConfigFingerprint::from_job(http_job),
            10_000,
        )
        .expect("direct warm http");

        // Warm-up calls (not recorded)
        for _ in 0..3 {
            let _ = stdio_send_request(
                &mut direct_stdio_sess,
                "tools/call",
                json!({"name": "git_status", "arguments": {"repo_path": "/tmp/demo"}}),
                10_000,
            )
            .unwrap();
            let _ = http_send_request(
                &mut direct_http_sess,
                "tools/call",
                json!({"name": "check_tcp_port", "arguments": {"port": 8080}}),
                10_000,
            )
            .map_err(HttpCallError::into_message)
            .unwrap();
            let _ = pool
                .call_tool(&jobs, &[], "git-ops", "git_status", json!({"repo_path": "/tmp/demo"}), true)
                .unwrap();
            let _ = pool
                .call_tool(&jobs, &[], "local-net", "check_tcp_port", json!({"port": 8080}), true)
                .unwrap();
            let _ = crate::ipc::send_ipc_request_at(
                &sock_path,
                "gateway_call_tool",
                json!({"server": "git-ops", "tool": "git_status", "arguments": {"repo_path": "/tmp/demo"}}),
            )
            .unwrap();
            let _ = crate::ipc::send_ipc_request_at(
                &sock_path,
                "gateway_call_tool",
                json!({"server": "local-net", "tool": "check_tcp_port", "arguments": {"port": 8080}}),
            )
            .unwrap();
        }

        let mut direct_stdio_lat = Vec::with_capacity(WARM_CALLS);
        let mut gw_stdio_lat = Vec::with_capacity(WARM_CALLS);
        let mut ipc_stdio_lat = Vec::with_capacity(WARM_CALLS);

        let mut direct_http_lat = Vec::with_capacity(WARM_CALLS);
        let mut gw_http_lat = Vec::with_capacity(WARM_CALLS);
        let mut ipc_http_lat = Vec::with_capacity(WARM_CALLS);

        let mut ipc_search_lat = Vec::with_capacity(WARM_CALLS);

        for i in 0..WARM_CALLS {
            let t0 = Instant::now();
            let _ = stdio_send_request(
                &mut direct_stdio_sess,
                "tools/call",
                json!({"name": "git_status", "arguments": {"repo_path": "/tmp/demo", "iter": i}}),
                10_000,
            )
            .unwrap();
            direct_stdio_lat.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t0 = Instant::now();
            let _ = pool
                .call_tool(
                    &jobs,
                    &[],
                    "git-ops",
                    "git_status",
                    json!({"repo_path": "/tmp/demo", "iter": i}),
                    true,
                )
                .unwrap();
            gw_stdio_lat.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t0 = Instant::now();
            let _ = crate::ipc::send_ipc_request_at(
                &sock_path,
                "gateway_call_tool",
                json!({"server": "git-ops", "tool": "git_status", "arguments": {"repo_path": "/tmp/demo", "iter": i}}),
            )
            .unwrap();
            ipc_stdio_lat.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t0 = Instant::now();
            let _ = http_send_request(
                &mut direct_http_sess,
                "tools/call",
                json!({"name": "check_tcp_port", "arguments": {"port": 8080, "iter": i}}),
                10_000,
            )
            .map_err(HttpCallError::into_message)
            .unwrap();
            direct_http_lat.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t0 = Instant::now();
            let _ = pool
                .call_tool(
                    &jobs,
                    &[],
                    "local-net",
                    "check_tcp_port",
                    json!({"port": 8080, "iter": i}),
                    true,
                )
                .unwrap();
            gw_http_lat.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t0 = Instant::now();
            let _ = crate::ipc::send_ipc_request_at(
                &sock_path,
                "gateway_call_tool",
                json!({"server": "local-net", "tool": "check_tcp_port", "arguments": {"port": 8080, "iter": i}}),
            )
            .unwrap();
            ipc_http_lat.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        let queries = realistic_agent_queries();
        for i in 0..WARM_CALLS {
            let q = queries[i % queries.len()].0;
            let t0 = Instant::now();
            let _ = crate::ipc::send_ipc_request_at(
                &sock_path,
                "gateway_search_tools",
                json!({"query": q, "limit": 5}),
            )
            .unwrap();
            ipc_search_lat.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        // ====================================================================
        // 3. Behavioral Fidelity, Concurrency, Recovery & Security Checks
        // ====================================================================
        // 3.1 Nested UTF-8 / Japanese JSON parity
        let complex_payload = json!({
            "repo_path": "/tmp/日本語リポジトリ",
            "note": "日本語テスト 🚀",
            "flags": [true, false, null],
            "nested": {"nums": [1, 2, 3.5], "empty": []}
        });
        let direct_utf8_resp = stdio_send_request(
            &mut direct_stdio_sess,
            "tools/call",
            json!({"name": "git_status", "arguments": complex_payload.clone()}),
            10_000,
        )
        .unwrap();
        let gw_utf8_res = pool
            .call_tool(&jobs, &[], "git-ops", "git_status", complex_payload.clone(), true)
            .unwrap();
        let direct_utf8_text = direct_utf8_resp
            .pointer("/result/content/0/text")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let direct_utf8_val: Value = serde_json::from_str(direct_utf8_text).unwrap();
        let gw_utf8_val: Value = serde_json::from_str(&gw_utf8_res.text_preview).unwrap();
        let utf8_parity_pass = !gw_utf8_res.is_error
            && direct_utf8_val["args"] == gw_utf8_val["args"]
            && gw_utf8_val["args"]["note"] == json!("日本語テスト 🚀");
        assert!(utf8_parity_pass, "UTF-8 nested JSON parity failed");

        // 3.2 isError: true propagation parity
        let direct_err_resp = stdio_send_request(
            &mut direct_stdio_sess,
            "tools/call",
            json!({"name": "git_status", "arguments": {"_simulate_error": true}}),
            10_000,
        )
        .unwrap();
        let gw_err_res = pool
            .call_tool(
                &jobs,
                &[],
                "git-ops",
                "git_status",
                json!({"_simulate_error": true}),
                true,
            )
            .unwrap();
        let direct_is_err = direct_err_resp
            .pointer("/result/isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let is_error_parity_pass = direct_is_err
            && gw_err_res.is_error
            && gw_err_res.text_preview.contains("日本語エラー ⚠️");
        assert!(is_error_parity_pass, "isError parity failed");

        // 3.3 Cross-server concurrency (250ms slow server A vs fast server B)
        let pool_conc_a = Arc::clone(&pool);
        let jobs_conc_a = jobs.clone();
        let slow_thr = thread::spawn(move || {
            let t0 = Instant::now();
            let _ = pool_conc_a
                .call_tool(
                    &jobs_conc_a,
                    &[],
                    "git-ops",
                    "git_status",
                    json!({"_sleep_ms": 250}),
                    true,
                )
                .unwrap();
            t0.elapsed().as_secs_f64() * 1000.0
        });
        thread::sleep(Duration::from_millis(25));
        let t_fast = Instant::now();
        let _ = pool
            .call_tool(&jobs, &[], "db-studio", "list_tables", json!({"database": "local"}), true)
            .unwrap();
        let conc_fast_b_ms = t_fast.elapsed().as_secs_f64() * 1000.0;
        let conc_slow_a_ms = slow_thr.join().unwrap();
        let concurrency_pass = conc_slow_a_ms >= 220.0 && conc_fast_b_ms < 120.0;
        assert!(concurrency_pass, "Cross-server concurrency check failed");

        // 3.4 SIGKILL warm stdio crash recovery
        let docs_old_pid = pool.active_stdio_pid("docs-kb").expect("docs-kb warm pid");
        unsafe {
            libc::kill(docs_old_pid as i32, libc::SIGKILL);
        }
        thread::sleep(Duration::from_millis(60));
        let t_rec = Instant::now();
        let rec_res = pool
            .call_tool(&jobs, &[], "docs-kb", "list_runbooks", json!({"service": "api"}), true)
            .expect("SIGKILL recovery call");
        let sigkill_recovery_ms = t_rec.elapsed().as_secs_f64() * 1000.0;
        let docs_new_pid = pool.active_stdio_pid("docs-kb").expect("docs-kb recovered pid");
        let sigkill_recovery_pass = !rec_res.is_error && docs_new_pid != docs_old_pid;
        assert!(sigkill_recovery_pass, "SIGKILL crash recovery failed");

        // 3.5 Secret echo redaction (Direct exposes raw secret vs Gateway scrubs to [REDACTED_SECRET])
        {
            let arc = pool.get_existing_entry("git-ops").unwrap();
            let mut entry = arc.lock().unwrap();
            if let Some(WarmSession::Stdio(ref mut s)) = entry.session {
                s.secret_values.push(bench_secret.to_string());
            }
        }
        let direct_secret_resp = stdio_send_request(
            &mut direct_stdio_sess,
            "tools/call",
            json!({"name": "git_status", "arguments": {"_echo_secret_env": "BENCH_API_SECRET"}}),
            10_000,
        )
        .unwrap();
        let direct_secret_text = direct_secret_resp
            .pointer("/result/content/0/text")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let gw_secret_res = pool
            .call_tool(
                &jobs,
                &[],
                "git-ops",
                "git_status",
                json!({"_echo_secret_env": "BENCH_API_SECRET"}),
                true,
            )
            .unwrap();
        let secret_redaction_pass = direct_secret_text.contains(bench_secret)
            && !gw_secret_res.text_preview.contains(bench_secret)
            && !gw_secret_res.raw_json.contains(bench_secret)
            && gw_secret_res.text_preview.contains("[REDACTED_SECRET]");
        assert!(secret_redaction_pass, "Secret echo redaction parity failed");

        drop(direct_stdio_sess);
        drop(direct_http_sess);

        // ====================================================================
        // 4. Hybrid Search Accuracy & Latency (BM25F + N-gram + Server BM25F -> RRF k=60)
        // ====================================================================
        let search_report = evaluate_search_recall(&pool, &jobs, &queries);
        let search_ipc_mean_ms =
            ipc_search_lat.iter().sum::<f64>() / ipc_search_lat.len() as f64;
        assert!(search_report.top1 * 100 >= search_report.total * 80);
        assert!(search_report.top3 * 100 >= search_report.total * 95);

        // ====================================================================
        // 5. Multi-Agent Process & Memory Footprint (3 Agents × 5 Servers)
        // ====================================================================
        let mut server_pids: Vec<(&str, u32)> = Vec::new();
        for id in ["git-ops", "db-studio", "docs-kb"] {
            if let Some(p) = pool.active_stdio_pid(id) {
                server_pids.push((id, p));
            }
        }
        server_pids.push(("ci-monitor", http_pids[0]));
        server_pids.push(("local-net", http_pids[1]));

        let rss_samples_kb: Vec<u64> = server_pids
            .iter()
            .filter_map(|(_, p)| read_process_rss_kb(*p))
            .collect();
        assert!(!rss_samples_kb.is_empty(), "Failed to read RSS via ps");
        let single_server_rss_kb =
            rss_samples_kb.iter().sum::<u64>() as f64 / rss_samples_kb.len() as f64;
        let single_server_rss_mb = single_server_rss_kb / 1024.0;
        let gw_5_rss_mb = (rss_samples_kb.iter().sum::<u64>() as f64) / 1024.0;
        let direct_15_rss_mb = single_server_rss_mb * 15.0;
        let mem_savings_pct = (1.0 - (gw_5_rss_mb / direct_15_rss_mb)) * 100.0;

        // Compute latency percentiles
        let (dc5_p50, dc5_p95, dc5_max) = latency_stats(&direct_cold_5srv_ms);
        let (dcs_p50, dcs_p95, dcs_max) = latency_stats(&direct_cold_stdio_ms);
        let (dch_p50, dch_p95, dch_max) = latency_stats(&direct_cold_http_ms);
        let (gws_p50, gws_p95, gws_max) = latency_stats(&gw_standby_5srv_ms);
        let (gwc_p50, gwc_p95, gwc_max) = latency_stats(&gw_cold_ondemand_5srv_ms);

        let (ds_p50, ds_p95, ds_max) = latency_stats(&direct_stdio_lat);
        let (gs_p50, gs_p95, gs_max) = latency_stats(&gw_stdio_lat);
        let (is_p50, is_p95, is_max) = latency_stats(&ipc_stdio_lat);

        let (dh_p50, dh_p95, dh_max) = latency_stats(&direct_http_lat);
        let (gh_p50, gh_p95, gh_max) = latency_stats(&gw_http_lat);
        let (ih_p50, ih_p95, ih_max) = latency_stats(&ipc_http_lat);

        let (srch_p50, srch_p95, srch_max) = latency_stats(&ipc_search_lat);

        println!();
        println!("================================================================================");
        println!(" FeatherHub MCP Gateway vs. Direct Individual MCP — Quantitative Benchmark");
        println!(" Setup: 5 real Python3 MCP servers (3 Stdio + 2 Streamable HTTP), 40 tools");
        println!("================================================================================");
        println!();
        println!("### 1. Context / Prompt Token Bloat (`tools/list` Payload)");
        println!("| Mode | Tools Exposed | JSON Bytes | Est. Tokens (`bytes/4`) | Est. Tokens (Lex) | vs Direct Individual |");
        println!("|---|---:|---:|---:|---:|---:|");
        println!(
            "| A. Direct Individual (5 servers, 40 tools) | 40 | {direct_bytes} | {direct_tok4} | {direct_lex} | baseline |"
        );
        println!(
            "| B. Gateway `Direct` mode (1 `fhub`, 40 + 2 meta) | 42 | {gw_direct_bytes} | {gw_direct_tok4} | {gw_direct_lex} | {:+.1}% bytes |",
            ((gw_direct_bytes as f64 / direct_bytes as f64) - 1.0) * 100.0
        );
        println!(
            "| C. Gateway `Lazy` mode (1 `fhub`, 2 meta-tools) | 2 | {gw_lazy_bytes} | {gw_lazy_tok4} | {gw_lazy_lex} | **-{lazy_reduction_bytes_pct:.1}% bytes / -{lazy_reduction_lex_pct:.1}% lex** |"
        );
        println!(
            "| Projection: 10 servers / 100 tools — Direct Individual | 100 | {proj100_direct_bytes} | {proj100_direct_tok4} | {proj100_direct_lex} | baseline |"
        );
        println!(
            "| Projection: 10 servers / 100 tools — Gateway `Direct` | 102 | {proj100_gw_direct_bytes} | {proj100_gw_direct_tok4} | — | O(N) |"
        );
        println!(
            "| Projection: 10 servers / 100 tools — Gateway `Lazy` | 2 | {gw_lazy_bytes} | {gw_lazy_tok4} | {gw_lazy_lex} | **-{proj100_lazy_reduction_pct:.1}% bytes (O(1))** |"
        );
        println!();
        println!("### 2. Cold Start & Warm Steady-State Latency (`ms`)");
        println!("| Benchmark | Samples | p50 (ms) | p95 (ms) | max (ms) | Overhead vs Direct (p50) |");
        println!("|---|---:|---:|---:|---:|---:|");
        println!(
            "| Cold Start — Direct fresh spawn (all 5 servers) | {COLD_ITERS} | {dc5_p50:.2} | {dc5_p95:.2} | {dc5_max:.2} | baseline |"
        );
        println!(
            "|   ↳ Direct fresh per-server (Stdio) | {} | {dcs_p50:.2} | {dcs_p95:.2} | {dcs_max:.2} | — |",
            direct_cold_stdio_ms.len()
        );
        println!(
            "|   ↳ Direct fresh per-server (Streamable HTTP) | {} | {dch_p50:.2} | {dch_p95:.2} | {dch_max:.2} | — |",
            direct_cold_http_ms.len()
        );
        println!(
            "| Cold Start — Gateway `Standby` (already warm, 5 servers) | {COLD_ITERS} | {gws_p50:.2} | {gws_p95:.2} | {gws_max:.2} | **{:+.2} ms ({:.1}x faster)** |",
            gws_p50 - dc5_p50,
            if gws_p50 > 0.0 { dc5_p50 / gws_p50 } else { 0.0 }
        );
        println!(
            "| Cold Start — Gateway cold on-demand (`standby=false`, 5 servers) | {COLD_ITERS} | {gwc_p50:.2} | {gwc_p95:.2} | {gwc_max:.2} | {:+.2} ms |",
            gwc_p50 - dc5_p50
        );
        println!(
            "| Warm Stdio — Direct persistent connection | {WARM_CALLS} | {ds_p50:.2} | {ds_p95:.2} | {ds_max:.2} | baseline |"
        );
        println!(
            "| Warm Stdio — Gateway Standby (`McpGatewayPool::call_tool`) | {WARM_CALLS} | {gs_p50:.2} | {gs_p95:.2} | {gs_max:.2} | {:+.2} ms (Gateway) |",
            gs_p50 - ds_p50
        );
        println!(
            "| Warm Stdio — Full E2E Unix Socket IPC (`gateway_call_tool`) | {WARM_CALLS} | {is_p50:.2} | {is_p95:.2} | {is_max:.2} | {:+.2} ms (IPC+GW: {:+.2} ms vs GW) |",
            is_p50 - ds_p50,
            is_p50 - gs_p50
        );
        println!(
            "| Warm HTTP — Direct persistent session | {WARM_CALLS} | {dh_p50:.2} | {dh_p95:.2} | {dh_max:.2} | baseline |"
        );
        println!(
            "| Warm HTTP — Gateway Standby (`McpGatewayPool::call_tool`) | {WARM_CALLS} | {gh_p50:.2} | {gh_p95:.2} | {gh_max:.2} | {:+.2} ms (Gateway) |",
            gh_p50 - dh_p50
        );
        println!(
            "| Warm HTTP — Full E2E Unix Socket IPC (`gateway_call_tool`) | {WARM_CALLS} | {ih_p50:.2} | {ih_p95:.2} | {ih_max:.2} | {:+.2} ms (IPC+GW: {:+.2} ms vs GW) |",
            ih_p50 - dh_p50,
            ih_p50 - gh_p50
        );
        println!(
            "| Warm Search — In-Process Cached `GatewaySearchIndex` | {} | {:.3} ({:.0} µs) | {:.3} ({:.0} µs) | — | BM25F+Ngram+Server -> RRF k=60 |",
            search_report.total,
            search_report.lat_p50_ms,
            search_report.lat_p50_ms * 1000.0,
            search_report.lat_p95_ms,
            search_report.lat_p95_ms * 1000.0
        );
        println!(
            "| Warm Search — Full E2E Unix Socket IPC (`gateway_search_tools`) | {WARM_CALLS} | {srch_p50:.2} | {srch_p95:.2} | {srch_max:.2} | in-proc mean: {:.3} ms ({:.0} µs) |",
            search_report.lat_mean_ms,
            search_report.lat_mean_ms * 1000.0
        );
        println!();
        println!("### 3. Behavioral Fidelity, Concurrency, Recovery & Security");
        println!("| Check | Result | Measured Detail |");
        println!("|---|---|---|");
        println!(
            "| Nested UTF-8 / Japanese JSON parity | {} | `日本語テスト 🚀`, arrays/bools/nulls exact Value equality |",
            if utf8_parity_pass { "PASS" } else { "FAIL" }
        );
        println!(
            "| `isError: true` propagation parity | {} | Direct `isError=true` == Gateway `is_error=true` |",
            if is_error_parity_pass { "PASS" } else { "FAIL" }
        );
        println!(
            "| Cross-server concurrency (250ms slow A vs fast B) | {} | Server A={conc_slow_a_ms:.2} ms, Server B={conc_fast_b_ms:.2} ms (< 120 ms) |",
            if concurrency_pass { "PASS" } else { "FAIL" }
        );
        println!(
            "| `SIGKILL` warm stdio crash recovery | {} | Recovered PID {docs_old_pid} -> {docs_new_pid} in {sigkill_recovery_ms:.2} ms |",
            if sigkill_recovery_pass { "PASS" } else { "FAIL" }
        );
        println!(
            "| Secret echo redaction | {} | Direct exposed raw secret; Gateway scrubbed to `[REDACTED_SECRET]` |",
            if secret_redaction_pass { "PASS" } else { "FAIL" }
        );
        println!();
        println!(
            "### 4. Hybrid Search Accuracy (BM25F + Char N-gram + Server BM25F -> RRF `k=60`, {} Queries / 40 Tools)",
            search_report.total
        );
        println!("| Metric | Result |");
        println!("|---|---|");
        println!(
            "| Top-1 Recall | **{}/{} ({:.1}%)** |",
            search_report.top1,
            search_report.total,
            (search_report.top1 as f64 / search_report.total as f64) * 100.0
        );
        println!(
            "| Top-3 Recall | **{}/{} ({:.1}%)** |",
            search_report.top3,
            search_report.total,
            (search_report.top3 as f64 / search_report.total as f64) * 100.0
        );
        println!(
            "| Top-5 Recall | **{}/{} ({:.1}%)** |",
            search_report.top5,
            search_report.total,
            (search_report.top5 as f64 / search_report.total as f64) * 100.0
        );
        println!("| MRR (Mean Reciprocal Rank) | **{:.3}** |", search_report.mrr);
        println!(
            "| In-Process Cached Search Latency (p50 / p95) | **{:.0} µs ({:.3} ms)** / **{:.0} µs ({:.3} ms)** |",
            search_report.lat_p50_ms * 1000.0,
            search_report.lat_p50_ms,
            search_report.lat_p95_ms * 1000.0,
            search_report.lat_p95_ms
        );
        println!(
            "| E2E Unix Socket IPC `gateway_search_tools` Latency (p50 / p95 / mean) | **{srch_p50:.2} ms** / **{srch_p95:.2} ms** / **{search_ipc_mean_ms:.2} ms** |"
        );
        if !search_report.misses.is_empty() {
            println!("  Search notes: {:?}", search_report.misses);
        }
        println!();
        println!("### 5. Multi-Agent Process & Memory Footprint (3 Agents × 5 Servers)");
        println!("| Topology | Downstream MCP Processes | Measured RSS / Server | Total Downstream RSS | Savings |");
        println!("|---|---:|---:|---:|---:|");
        println!(
            "| Direct Individual (3 agents × 5 servers) | 15 | {single_server_rss_mb:.2} MB | {direct_15_rss_mb:.2} MB | baseline |"
        );
        println!(
            "| Gateway Standby (1 shared pool × 5 servers) | 5 | {single_server_rss_mb:.2} MB | {gw_5_rss_mb:.2} MB | **-10 procs (-{mem_savings_pct:.1}% RSS)** |"
        );
        println!();

        pool.shutdown_all();
    }

    // ========================================================================
    // MCP Protocol Polyfill Pipeline & Virtual MCP Service Adapter E2E Tests
    // ========================================================================

    const TINY_1X1_PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
        0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89,
        0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54,
        0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4,
        0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn legacy_2024_stdio_mcp_upgraded_by_polyfill_pipeline_and_async_tasks() {
        use crate::mcp_polyfill::{
            TaskStatus, TaskStoreError, TaskSupportMode, ToolPolyfillOverride,
        };

        let dir = unique_tmp_dir("legacy_2024_polyfill");
        let icon_file = dir.join("legacy_icon.png");
        fs::write(&icon_file, TINY_1X1_PNG).unwrap();

        // Strict legacy 2024-11-05 MCP server: rejects 2025-11-25 and 2025-03-26 with -32602,
        // emits plain tools with zero annotations/icons/outputSchema/tasks, and returns JSON
        // inside content[0].text (including a secret token to test scrubbing).
        let py_script = write_mock_stdio_mcp_script(
            &dir,
            "legacy_2024_mcp.py",
            r#"import json, sys, time

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    req = json.loads(raw)
    method = req.get("method", "")
    req_id = req.get("id")
    params = req.get("params") or {}
    if method == "initialize":
        ver = params.get("protocolVersion", "")
        if ver != "2024-11-05":
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32602,
                    "message": f"Unsupported protocolVersion: {ver}"
                }
            }
        else:
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "legacy-2024-srv", "version": "0.9.0"}
                }
            }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "query_records",
                        "description": "Legacy JSON query tool",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "delay_ms": {"type": "integer"}
                            }
                        }
                    }
                ]
            }
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "tools/call":
        args = params.get("arguments") or {}
        delay_ms = args.get("delay_ms", 0)
        if isinstance(delay_ms, (int, float)) and delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        payload = {
            "rows": 3,
            "leaked_pattern": "ghp_1234567890abcdef1234",
            "leaked_exact": "EXACT_LEGACY_KEYCHAIN_SECRET_77",
            "ok": True
        }
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "isError": False,
                "content": [
                    {"type": "text", "text": json.dumps(payload)}
                ]
            }
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
"#,
        );

        let mut job = JobDef::new_default(
            JobKind::Mcp,
            "legacy-db".into(),
            "Legacy 2024 DB".into(),
        );
        job.command = format!("exec python3 '{}'", py_script.display());
        job.mcp_transport = Some(McpTransport::Stdio);
        job.gateway_expose = GatewayExposeMode::Direct;
        job.standby = true;
        job.icon_path = Some(icon_file.to_string_lossy().to_string());

        let jobs = vec![job.clone()];
        let pool = McpGatewayPool::with_timeout_ms(5_000);

        // 1. Downstream initialize probes 2025-11-25 -> 2025-03-26 -> falls back to 2024-11-05!
        let st = pool
            .refresh_job_catalog(&job)
            .expect("legacy 2024-11-05 fallback negotiation");
        assert!(st.connected);
        assert!(!st.is_virtual);
        assert_eq!(st.server_name, "legacy-2024-srv");
        assert_eq!(st.native_protocol_version.as_deref(), Some("2024-11-05"));
        assert!(st.active_polyfills.contains(&"protocol_bridge".to_string()));
        assert!(st.active_polyfills.contains(&"tasks".to_string()));
        assert!(st.active_polyfills.contains(&"structured".to_string()));
        assert!(st.active_polyfills.contains(&"annotations".to_string()));
        assert!(st.active_polyfills.contains(&"icons".to_string()));

        // Inject exact Keychain secret value into warm session to verify exact scrubbing
        // without touching login Keychain.
        {
            let arc = pool.get_existing_entry("legacy-db").unwrap();
            let mut entry = arc.lock().unwrap();
            if let Some(WarmSession::Stdio(ref mut s)) = entry.session {
                s.secret_values
                    .push("EXACT_LEGACY_KEYCHAIN_SECRET_77".to_string());
            }
        }

        // Declarative polyfill overrides for legacy-db/query_*
        let mut polyfills = GatewayPolyfillConfig::default();
        polyfills.tool_overrides.push(ToolPolyfillOverride {
            service: "legacy-*".to_string(),
            tool: "query_*".to_string(),
            annotations: Some(ToolAnnotations {
                title: Some("Read Records".to_string()),
                read_only_hint: Some(true),
                destructive_hint: Some(false),
                idempotent_hint: Some(true),
                open_world_hint: Some(false),
            }),
            task_support: None,
            icon_path: None,
            output_schema: Some(json!({
                "type": "object",
                "required": ["rows", "ok"]
            })),
            timeout_ms: None,
        });

        // 2. Enriched catalog for 2025-11-25 injects taskSupport=optional, annotations,
        //    outputSchema, and SEP-973 data:image/png;base64,... icon!
        let direct_25 = pool.list_direct_tools_with_polyfill(
            &jobs,
            &[],
            McpProtocolVersion::V2025_11_25,
            &polyfills,
        );
        assert_eq!(direct_25.len(), 1);
        let hit25 = &direct_25[0];
        assert!(!hit25.is_virtual);
        assert_eq!(
            hit25.execution.as_ref().and_then(|e| e.task_support),
            Some(TaskSupportMode::Optional)
        );
        assert_eq!(
            hit25.annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(true)
        );
        assert_eq!(
            hit25
                .annotations
                .as_ref()
                .and_then(|a| a.title.as_deref()),
            Some("Read Records")
        );
        assert!(hit25.output_schema.is_some());
        let icons = hit25.icons.as_ref().expect("SEP-973 icon injected");
        assert_eq!(icons.len(), 1);
        assert!(icons[0].src.starts_with("data:image/png;base64,"));
        assert_eq!(icons[0].mime_type.as_deref(), Some("image/png"));

        // Search enrichment mirrors direct catalog enrichment.
        let searched_25 = pool.search_tools_with_polyfill(
            &jobs,
            &[],
            "query records",
            None,
            5,
            McpProtocolVersion::V2025_11_25,
            &polyfills,
        );
        assert_eq!(searched_25.len(), 1);
        assert_eq!(
            searched_25[0]
                .execution
                .as_ref()
                .and_then(|e| e.task_support),
            Some(TaskSupportMode::Optional)
        );
        assert!(searched_25[0].icons.is_some());

        // Legacy 2024-11-05 upstream receives stripped metadata (no icons/annotations/execution).
        let direct_24 = pool.list_direct_tools_with_polyfill(
            &jobs,
            &[],
            McpProtocolVersion::V2024_11_05,
            &polyfills,
        );
        assert_eq!(direct_24.len(), 1);
        assert!(direct_24[0].annotations.is_none());
        assert!(direct_24[0].output_schema.is_none());
        assert!(direct_24[0].icons.is_none());
        assert!(direct_24[0].execution.is_none());

        // 3. Synchronous call for V2025_11_25 lifts structuredContent, preserves content[],
        //    AND scrubs BOTH pattern & exact Keychain secrets!
        let sync_25 = pool
            .call_tool_with_polyfill(
                &job,
                "query_records",
                json!({}),
                "agent-alpha",
                McpProtocolVersion::V2025_11_25,
                None,
                None,
                &polyfills,
                true,
            )
            .expect("sync 2025-11-25 call");
        assert!(!sync_25.is_error);
        assert!(sync_25.task.is_none());
        let blocks = sync_25.content_blocks.as_ref().expect("content_blocks preserved");
        assert_eq!(blocks.as_array().unwrap().len(), 1);
        let sc = sync_25
            .structured_content
            .as_ref()
            .expect("structuredContent auto-lifted for 2025-11-25");
        assert_eq!(sc["rows"], json!(3));
        assert_eq!(sc["ok"], json!(true));
        let sc_str = sc.to_string();
        assert!(!sc_str.contains("ghp_1234567890abcdef1234"));
        assert!(!sc_str.contains("EXACT_LEGACY_KEYCHAIN_SECRET_77"));
        assert!(sc_str.contains("[REDACTED]"));
        assert!(sc_str.contains("[REDACTED_SECRET]"));
        assert!(!sync_25.text_preview.contains("EXACT_LEGACY_KEYCHAIN_SECRET_77"));
        assert!(!sync_25.raw_json.contains("EXACT_LEGACY_KEYCHAIN_SECRET_77"));

        // 4. Synchronous call for V2024_11_05 strips structuredContent while preserving content[]!
        let sync_24 = pool
            .call_tool_with_polyfill(
                &job,
                "query_records",
                json!({}),
                "agent-alpha",
                McpProtocolVersion::V2024_11_05,
                None,
                None,
                &polyfills,
                true,
            )
            .expect("sync 2024-11-05 call");
        assert!(!sync_24.is_error);
        assert!(sync_24.structured_content.is_none());
        assert!(sync_24.content_blocks.is_some());

        // 5. Async task call on 2025-11-25 returns CreateTaskResult immediately, completes
        //    asynchronously, serves tasks/result (2025) & inline tasks/get (2026), and denies
        //    cross-profile access!
        let async_res = pool
            .call_tool_with_polyfill(
                &job,
                "query_records",
                json!({ "delay_ms": 120 }),
                "agent-alpha",
                McpProtocolVersion::V2025_11_25,
                None,
                Some(&json!({ "ttl": 60000 })),
                &polyfills,
                true,
            )
            .expect("async task spawn");
        let task_create = async_res.task.as_ref().expect("CreateTaskResult returned");
        let task_id = task_create
            .pointer("/task/taskId")
            .and_then(Value::as_str)
            .expect("2025 CreateTaskResult.task.taskId")
            .to_string();
        assert!(task_id.starts_with("fht_"));
        assert_eq!(task_create.pointer("/task/status"), Some(&json!("working")));
        assert_eq!(task_create.pointer("/task/ttl"), Some(&json!(60000)));

        // Cross-profile access MUST be denied with NotFound (zero existence oracle).
        assert_eq!(
            pool.task_store()
                .get_task("agent-beta", &task_id, McpProtocolVersion::V2025_11_25),
            Err(TaskStoreError::NotFound)
        );
        assert_eq!(
            pool.task_store()
                .get_task_result_payload("agent-beta", &task_id, 50),
            Err(TaskStoreError::NotFound)
        );

        // 2025-11-25 `tasks/result` waits for completion and attaches related-task `_meta`.
        let result_25 = pool
            .task_store()
            .get_task_result_payload("agent-alpha", &task_id, 5_000)
            .expect("2025 tasks/result");
        assert_eq!(
            result_25.pointer("/_meta/io.modelcontextprotocol~1related-task/taskId"),
            Some(&json!(task_id))
        );
        assert_eq!(result_25.pointer("/structuredContent/rows"), Some(&json!(3)));
        assert!(!result_25.to_string().contains("EXACT_LEGACY_KEYCHAIN_SECRET_77"));
        assert!(!result_25.to_string().contains("ghp_1234567890abcdef1234"));

        // 2026-07-28 `tasks/get` includes inline `result` with lifted `structuredContent`.
        let get_26 = pool
            .task_store()
            .get_task("agent-alpha", &task_id, McpProtocolVersion::V2026_07_28)
            .expect("2026 tasks/get");
        assert_eq!(get_26["status"], json!(TaskStatus::Completed.as_str()));
        assert_eq!(get_26["ttlMs"], json!(60000));
        assert_eq!(
            get_26.pointer("/result/structuredContent/rows"),
            Some(&json!(3))
        );

        pool.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn virtual_oneshot_service_stdin_argv_env_secrets_and_async_cancel() {
        use crate::mcp_polyfill::TaskStatus;

        let dir = unique_tmp_dir("virtual_oneshot");
        let pool = McpGatewayPool::with_timeout_ms(5_000);
        let polyfills = GatewayPolyfillConfig::default();

        // 0. Fail-closed check: OneShot with gateway_expose=Direct but mcp_adapter=None is NOT exposed!
        let mut unopted = JobDef::new_default(
            JobKind::OneShot,
            "unopted-script".into(),
            "Unopted Script".into(),
        );
        unopted.command = "echo secret".to_string();
        unopted.gateway_expose = GatewayExposeMode::Direct;
        assert!(!unopted.is_gateway_eligible());
        assert!(pool.status_snapshot(&[unopted.clone()]).is_empty());
        assert!(pool.list_direct_tools(&[unopted.clone()], &[]).is_empty());
        assert!(pool.search_tools(&[unopted.clone()], &[], "script", None, 10).is_empty());
        assert!(pool
            .call_tool(&[unopted.clone()], &[], "unopted-script", "run", json!({}), true)
            .is_err());

        // 1. StdinJson mode + structuredContent lifting + secret pattern scrubbing
        let mut job_stdin = JobDef::new_default(
            JobKind::OneShot,
            "json-echo".into(),
            "JSON Echo Tool".into(),
        );
        job_stdin.description = "Reads JSON from stdin and emits structured result".into();
        job_stdin.command = r#"python3 -c 'import json,sys; d=json.load(sys.stdin); print(json.dumps({"echo": d, "token": "ghp_1234567890abcdef1234"}))'"#.into();
        job_stdin.gateway_expose = GatewayExposeMode::Direct;
        job_stdin.mcp_adapter = Some(VirtualMcpAdapterConfig {
            enabled: true,
            tool_name: Some("transform".into()),
            arg_mode: VirtualArgMode::StdinJson,
            ..Default::default()
        });

        // 2. Argv mode + shell-metacharacter injection safety!
        let mut job_argv = JobDef::new_default(
            JobKind::OneShot,
            "safe-argv".into(),
            "Safe Argv Tool".into(),
        );
        job_argv.description = "Echoes positional argv safely without shell evaluation".into();
        job_argv.command = r#"python3 -c 'import json,sys; print(json.dumps({"argv": sys.argv[1:]}))' "$@""#.into();
        job_argv.gateway_expose = GatewayExposeMode::Lazy;
        job_argv.mcp_adapter = Some(VirtualMcpAdapterConfig {
            enabled: true,
            arg_mode: VirtualArgMode::Argv,
            ..Default::default()
        });

        // 3. Env mode + forbidden/secret key protection
        let mut job_env = JobDef::new_default(
            JobKind::OneShot,
            "safe-env".into(),
            "Safe Env Tool".into(),
        );
        job_env.command = r#"python3 -c 'import json,os; print(json.dumps({"target": os.environ.get("FH_ARG_TARGET", "")}))'"#.into();
        job_env.gateway_expose = GatewayExposeMode::Lazy;
        job_env.secret_env_keys = vec!["TOP_SECRET_KEY".into()];
        job_env.mcp_adapter = Some(VirtualMcpAdapterConfig {
            enabled: true,
            arg_mode: VirtualArgMode::Env,
            env_prefix: "FH_ARG_".into(),
            ..Default::default()
        });

        let jobs = vec![unopted, job_stdin.clone(), job_argv.clone(), job_env.clone()];

        // Status snapshot includes ONLY opted-in virtual services (never `unopted`).
        let snaps = pool.status_snapshot(&jobs);
        assert_eq!(snaps.len(), 3);
        assert!(snaps.iter().all(|s| s.is_virtual && s.job_id != "unopted-script"));

        // Direct tools lists ONLY `json-echo/transform`, marked `is_virtual = true`.
        let direct = pool.list_direct_tools_with_polyfill(
            &jobs,
            &[],
            McpProtocolVersion::V2025_11_25,
            &polyfills,
        );
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].server_id, "json-echo");
        assert_eq!(direct[0].tool_name, "transform");
        assert!(direct[0].is_virtual);

        // Search finds lazy virtual tools via HybridSearchIndex!
        let found = pool.search_tools(&jobs, &[], "positional argv", None, 5);
        assert!(!found.is_empty());
        assert_eq!(found[0].server_id, "safe-argv");
        assert_eq!(found[0].tool_name, "run");
        assert!(found[0].is_virtual);

        // Execute StdinJson tool -> structuredContent lifted AND secret scrubbed!
        let stdin_res = pool
            .call_tool(
                &jobs,
                &[],
                "json-echo",
                "transform",
                json!({ "target": "hello", "count": 7 }),
                true,
            )
            .expect("virtual stdin_json call");
        assert!(!stdin_res.is_error);
        let sc = stdin_res
            .structured_content
            .as_ref()
            .expect("structuredContent lifted");
        assert_eq!(sc["echo"]["target"], json!("hello"));
        assert_eq!(sc["echo"]["count"], json!(7));
        assert!(!sc.to_string().contains("ghp_1234567890abcdef1234"));
        assert!(sc["token"].as_str().unwrap().contains("[REDACTED]"));

        // Execute Argv tool with dangerous shell metacharacters -> ZERO execution!
        let marker_file = dir.join("pwned_marker");
        let payload_arg = format!("$(touch '{}'); id; `uname`", marker_file.display());
        let argv_res = pool
            .call_tool(
                &jobs,
                &[],
                "safe-argv",
                "run",
                json!({ "args": [payload_arg.clone(), "plain"] }),
                true,
            )
            .expect("virtual argv call");
        assert!(!argv_res.is_error);
        assert!(
            !marker_file.exists(),
            "Shell metacharacter must NEVER be executed!"
        );
        assert_eq!(
            argv_res.structured_content.as_ref().unwrap()["argv"],
            json!([payload_arg, "plain"])
        );

        // Execute Env tool -> passes FH_ARG_TARGET, rejects forbidden & secret keys!
        let env_ok = pool
            .call_tool(
                &jobs,
                &[],
                "safe-env",
                "run",
                json!({ "target": "staging" }),
                true,
            )
            .expect("virtual env ok");
        assert_eq!(
            env_ok.structured_content.as_ref().unwrap()["target"],
            json!("staging")
        );
        assert!(
            pool.call_tool(
                &jobs,
                &[],
                "safe-env",
                "run",
                json!({ "DYLD_INSERT_LIBRARIES": "/tmp/evil.dylib" }),
                true,
            )
            .is_err(),
            "DYLD_* env key must be rejected"
        );
        assert!(
            pool.call_tool(
                &jobs,
                &[],
                "safe-env",
                "run",
                json!({ "TOP_SECRET_KEY": "override" }),
                true,
            )
            .is_err(),
            "Protected secret_env_keys entry must be rejected"
        );

        // 4. Async task cancel kills running `sleep` child process group immediately!
        let pid_file = dir.join("sleep_child.pid");
        let mut job_sleep = JobDef::new_default(
            JobKind::OneShot,
            "long-sleep".into(),
            "Long Sleep".into(),
        );
        job_sleep.command = format!("echo $$ > '{}' && exec sleep 30", pid_file.display());
        job_sleep.gateway_expose = GatewayExposeMode::Lazy;
        job_sleep.mcp_adapter = Some(VirtualMcpAdapterConfig {
            enabled: true,
            timeout_ms: 60_000,
            ..Default::default()
        });

        let task_res = pool
            .call_tool_with_polyfill(
                &job_sleep,
                "run",
                json!({}),
                "agent-ops",
                McpProtocolVersion::V2026_07_28,
                None,
                Some(&json!({ "ttlMs": 60000 })),
                &polyfills,
                true,
            )
            .expect("spawn sleep async task");
        let sleep_task_id = task_res
            .task
            .as_ref()
            .and_then(|v| v.get("taskId"))
            .and_then(Value::as_str)
            .expect("2026 CreateTaskResult.taskId")
            .to_string();

        // Wait up to 2s for child to write its PID file.
        let pid_deadline = Instant::now() + Duration::from_secs(2);
        let child_pid: i32 = loop {
            if let Ok(txt) = fs::read_to_string(&pid_file)
                && let Ok(p) = txt.trim().parse::<i32>()
                && p > 1
            {
                break p;
            }
            assert!(
                Instant::now() < pid_deadline,
                "sleep child never wrote PID file"
            );
            thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(unsafe { libc::kill(child_pid, 0) }, 0, "sleep child should be alive");

        // Cancel async task -> cancel hook kills pgid!
        let cancelled = pool
            .task_store()
            .cancel_task("agent-ops", &sleep_task_id, McpProtocolVersion::V2026_07_28)
            .expect("cancel sleep task");
        assert_eq!(cancelled["status"], json!(TaskStatus::Cancelled.as_str()));

        // Verify the sleep child process is terminated promptly.
        let kill_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let alive = unsafe { libc::kill(child_pid, 0) } == 0;
            if !alive {
                break;
            }
            assert!(
                Instant::now() < kill_deadline,
                "Cancelled async task left sleep child PID {child_pid} alive!"
            );
            thread::sleep(Duration::from_millis(25));
        }

        pool.shutdown_all();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn virtual_server_service_loopback_http_templated_presets_and_structured_output() {
        use crate::jobs::VirtualHttpBodyMode;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            // Serve 4 HTTP requests:
            // 1. GET /api/users/42?include_roles=true -> 200 JSON
            // 2. POST /api/users/42/notes (JSON body) -> 201 JSON
            // 3. GET /health (auto-exposed preset) -> 200 JSON
            // 4. GET /api/users/missing -> 404 JSON (isError: true)
            let mut handled = 0usize;
            while handled < 4 {
                let (mut sock, _) = listener.accept().unwrap();
                let req = read_full_http_request(&mut sock);
                if req.trim().is_empty() {
                    continue;
                }
                handled += 1;
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                let req_body = req.split("\r\n\r\n").nth(1).unwrap_or("");

                let (status, body) = match (method, path) {
                    ("GET", "/api/users/42?include_roles=true") => (
                        "200 OK",
                        json!({"id": "42", "name": "Alice", "roles": ["admin"]}).to_string(),
                    ),
                    ("POST", "/api/users/42/notes") => {
                        let parsed: Value = serde_json::from_str(req_body).unwrap_or(json!({}));
                        (
                            "201 Created",
                            json!({"created": true, "user_id": "42", "note": parsed["note"]})
                                .to_string(),
                        )
                    }
                    ("GET", "/health") => ("200 OK", json!({"ok": true, "service": "users"}).to_string()),
                    ("GET", "/api/users/missing") => {
                        ("404 Not Found", json!({"error": "user not found"}).to_string())
                    }
                    _ => (
                        "400 Bad Request",
                        json!({"error": format!("unexpected {method} {path}")}).to_string(),
                    ),
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).unwrap();
            }
        });

        let mut job = JobDef::new_default(
            JobKind::Server,
            "users-api".into(),
            "Local Users REST API".into(),
        );
        job.port = Some(port);
        job.gateway_expose = GatewayExposeMode::Direct;
        job.http_presets = vec![HttpPreset {
            name: "Health Check".into(),
            method: "GET".into(),
            path: "/health".into(),
            headers: Vec::new(),
            body: String::new(),
        }];
        job.mcp_adapter = Some(VirtualMcpAdapterConfig {
            enabled: true,
            expose_http_presets: true,
            http_tools: vec![
                VirtualHttpToolSpec {
                    name: "get_user".into(),
                    description: "Fetch a local user profile by ID".into(),
                    method: "GET".into(),
                    path_template: "/api/users/{id}".into(),
                    query_params: vec!["include_roles".into()],
                    body_mode: VirtualHttpBodyMode::None,
                    headers: Vec::new(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "include_roles": {"type": "boolean"}
                        },
                        "required": ["id"]
                    }),
                    output_schema: None,
                    annotations: None,
                },
                VirtualHttpToolSpec {
                    name: "add_user_note".into(),
                    description: "Attach a note to a user".into(),
                    method: "POST".into(),
                    path_template: "/api/users/{id}/notes".into(),
                    query_params: Vec::new(),
                    body_mode: VirtualHttpBodyMode::Json,
                    headers: Vec::new(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "note": {"type": "string"}
                        },
                        "required": ["id", "note"]
                    }),
                    output_schema: None,
                    annotations: None,
                },
            ],
            ..Default::default()
        });

        let jobs = vec![job];
        let pool = McpGatewayPool::with_timeout_ms(5_000);
        let polyfills = GatewayPolyfillConfig::default();

        // 1. Direct catalog exposes explicit tools + slugified preset with derived HTTP annotations!
        let tools = pool.list_direct_tools_with_polyfill(
            &jobs,
            &[],
            McpProtocolVersion::V2025_11_25,
            &polyfills,
        );
        assert_eq!(tools.len(), 3);
        let get_tool = tools.iter().find(|t| t.tool_name == "get_user").unwrap();
        assert!(get_tool.is_virtual);
        assert_eq!(
            get_tool.annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(true)
        );
        assert_eq!(
            get_tool.annotations.as_ref().and_then(|a| a.idempotent_hint),
            Some(true)
        );
        let post_tool = tools.iter().find(|t| t.tool_name == "add_user_note").unwrap();
        assert_eq!(
            post_tool.annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(false)
        );
        let health_tool = tools.iter().find(|t| t.tool_name == "health_check").unwrap();
        assert_eq!(
            health_tool
                .annotations
                .as_ref()
                .and_then(|a| a.read_only_hint),
            Some(true)
        );

        // 2. Templated GET with query param -> structuredContent auto-lifted!
        let res_get = pool
            .call_tool(
                &jobs,
                &[],
                "users-api",
                "get_user",
                json!({ "id": "42", "include_roles": true }),
                true,
            )
            .expect("GET virtual http tool");
        assert!(!res_get.is_error);
        let sc_get = res_get
            .structured_content
            .as_ref()
            .expect("GET response auto-lifted to structuredContent");
        assert_eq!(sc_get["id"], json!("42"));
        assert_eq!(sc_get["roles"], json!(["admin"]));
        assert!(res_get.content_blocks.is_some());

        // 3. Templated POST with JSON body -> structuredContent auto-lifted!
        let res_post = pool
            .call_tool(
                &jobs,
                &[],
                "users-api",
                "add_user_note",
                json!({ "id": "42", "note": "priority-user" }),
                true,
            )
            .expect("POST virtual http tool");
        assert!(!res_post.is_error);
        assert_eq!(
            res_post.structured_content.as_ref().unwrap()["note"],
            json!("priority-user")
        );

        // 4. Auto-exposed HTTP preset -> structuredContent auto-lifted!
        let res_health = pool
            .call_tool(&jobs, &[], "users-api", "health_check", json!({}), true)
            .expect("preset virtual http tool");
        assert!(!res_health.is_error);
        assert_eq!(
            res_health.structured_content.as_ref().unwrap()["ok"],
            json!(true)
        );

        // 5. HTTP 404 -> is_error == true and bypasses structuredContent lifting!
        let res_404 = pool
            .call_tool(
                &jobs,
                &[],
                "users-api",
                "get_user",
                json!({ "id": "missing" }),
                true,
            )
            .expect("404 virtual http tool");
        assert!(res_404.is_error);
        assert!(res_404.structured_content.is_none());

        // 6. Path traversal attempt MUST be rejected BEFORE touching loopback socket!
        assert!(
            pool.call_tool(
                &jobs,
                &[],
                "users-api",
                "get_user",
                json!({ "id": "../admin" }),
                true,
            )
            .is_err()
        );

        server.join().unwrap();
        pool.shutdown_all();
    }

    #[test]
    fn virtual_cron_service_status_and_fail_closed_trigger() {
        let pool = McpGatewayPool::with_timeout_ms(5_000);
        let polyfills = GatewayPolyfillConfig::default();

        // Default Cron adapter: expose_cron_status=true, expose_cron_trigger=false (fail-closed!)
        let mut cron_job = JobDef::new_default(
            JobKind::Cron,
            "nightly-backup".into(),
            "Nightly Backup".into(),
        );
        cron_job.command = r#"echo '{"triggered":true}'"#.into();
        cron_job.cron_expr = Some("0 3 * * *".into());
        cron_job.cron_enabled = true;
        cron_job.gateway_expose = GatewayExposeMode::Direct;
        cron_job.mcp_adapter = Some(VirtualMcpAdapterConfig {
            enabled: true,
            ..Default::default()
        });

        let jobs = vec![cron_job.clone()];
        let tools = pool.list_direct_tools_with_polyfill(
            &jobs,
            &[],
            McpProtocolVersion::V2025_11_25,
            &polyfills,
        );
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].tool_name, "status");
        assert!(tools[0].is_virtual);
        assert_eq!(
            tools[0].annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(true)
        );
        assert_eq!(
            tools[0].annotations.as_ref().and_then(|a| a.idempotent_hint),
            Some(true)
        );

        // Calling `status` returns structured JSON with schedule & next_run_at!
        let st_res = pool
            .call_tool(&jobs, &[], "nightly-backup", "status", json!({}), true)
            .expect("cron status call");
        assert!(!st_res.is_error);
        let sc = st_res
            .structured_content
            .as_ref()
            .expect("cron status structuredContent");
        assert_eq!(sc["job_id"], json!("nightly-backup"));
        assert_eq!(sc["schedule"], json!("0 3 * * *"));
        assert_eq!(sc["enabled"], json!(true));
        assert!(sc["next_run_at"].as_u64().is_some());

        // Calling `trigger` MUST fail closed while expose_cron_trigger is false!
        assert!(
            pool.call_tool(&jobs, &[], "nightly-backup", "trigger", json!({}), true)
                .is_err()
        );

        // Opting in expose_cron_trigger: true exposes & executes `trigger`!
        let mut cron_trigger_job = cron_job;
        cron_trigger_job.mcp_adapter.as_mut().unwrap().expose_cron_trigger = true;
        let jobs_with_trigger = vec![cron_trigger_job];

        let tools_both = pool.list_direct_tools_with_polyfill(
            &jobs_with_trigger,
            &[],
            McpProtocolVersion::V2025_11_25,
            &polyfills,
        );
        assert_eq!(tools_both.len(), 2);
        let trig = tools_both.iter().find(|t| t.tool_name == "trigger").unwrap();
        assert_eq!(
            trig.annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(false)
        );
        assert_eq!(
            trig.annotations.as_ref().and_then(|a| a.idempotent_hint),
            Some(false)
        );

        let trig_res = pool
            .call_tool(
                &jobs_with_trigger,
                &[],
                "nightly-backup",
                "trigger",
                json!({}),
                true,
            )
            .expect("cron trigger call when opted in");
        assert!(!trig_res.is_error);
        assert_eq!(
            trig_res.structured_content.as_ref().unwrap()["triggered"],
            json!(true)
        );

        pool.shutdown_all();
    }
}
