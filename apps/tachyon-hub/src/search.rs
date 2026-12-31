use std::collections::{HashMap, HashSet};

use crate::apps::AppEntry;
use crate::clipboard::ClipboardItem;
use crate::config::FrecencyStore;
use crate::fuzzy::{eval_math_expression, format_math_result, fuzzy_score};
use crate::jobs::{
    unix_to_local, GatewayExposeMode, JobDef, JobKind, JobRunState, JobRuntimeStatus, McpTransport,
};
use crate::provider::{
    extract_incomplete_app_token, parse_activity_query, rank_activities, suggest_activity_apps,
    ActivityItem, ActivityStatus, RankedActivity,
};
use crate::screenshot::CaptureKind;
use crate::search_engine::{
    tokenize_stemmed_words, HybridSearchIndex, ScoringPreset, SearchDoc, SearchGroup,
    SearchQueryOptions,
};
use crate::settings::{all_system_settings, DynamicSettingItem, SystemSettingItem};
use crate::window_mgr::{all_snap_commands, SnapAction, WindowSnapCommand};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TopDomain {
    #[default]
    All,
    Services,
    Context,
    System,
}

impl TopDomain {
    pub fn all_domains() -> &'static [TopDomain] {
        &[
            TopDomain::All,
            TopDomain::Services,
            TopDomain::Context,
            TopDomain::System,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            TopDomain::All => "All",
            TopDomain::Services => "Services",
            TopDomain::Context => "Context",
            TopDomain::System => "System",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label.trim().to_ascii_lowercase().as_str() {
            "all" => Some(TopDomain::All),
            "services" | "jobs" | "scripts" => Some(TopDomain::Services),
            "context" | "activity" | "clipboard" | "shots" => Some(TopDomain::Context),
            "system" | "procs" | "tasks" | "disk" | "apps" | "window" | "settings" => {
                Some(TopDomain::System)
            }
            _ => None,
        }
    }

    /// Resolve a user-customized top-domain order, keeping `All` pinned at index 0,
    /// transparently migrating legacy 9-tab `tab_order` configs without duplicates,
    /// and appending any missing domains from `all_domains()`.
    pub fn resolved_domains(saved: &[String]) -> Vec<TopDomain> {
        let mut out = vec![TopDomain::All];
        for name in saved {
            if let Some(domain) = Self::from_label(name) {
                if domain != TopDomain::All && !out.contains(&domain) {
                    out.push(domain);
                }
            }
        }
        for &domain in Self::all_domains() {
            if !out.contains(&domain) {
                out.push(domain);
            }
        }
        out
    }

    pub fn next_in(self, order: &[TopDomain]) -> Self {
        let list = if order.is_empty() {
            Self::all_domains()
        } else {
            order
        };
        let idx = list.iter().position(|&d| d == self).unwrap_or(0);
        list[(idx + 1) % list.len()]
    }

    pub fn prev_in(self, order: &[TopDomain]) -> Self {
        let list = if order.is_empty() {
            Self::all_domains()
        } else {
            order
        };
        let idx = list.iter().position(|&d| d == self).unwrap_or(0);
        list[(idx + list.len() - 1) % list.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContextSubTab {
    #[default]
    Activity,
    Clipboard,
    Shots,
}

impl ContextSubTab {
    pub fn all_tabs() -> &'static [ContextSubTab] {
        &[
            ContextSubTab::Activity,
            ContextSubTab::Clipboard,
            ContextSubTab::Shots,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            ContextSubTab::Activity => "Activity",
            ContextSubTab::Clipboard => "Clipboard",
            ContextSubTab::Shots => "Shots",
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            ContextSubTab::Activity => "activity",
            ContextSubTab::Clipboard => "clipboard",
            ContextSubTab::Shots => "shots",
        }
    }

    pub fn from_tag(tag: &str) -> Self {
        match tag.trim().to_ascii_lowercase().as_str() {
            "clipboard" => ContextSubTab::Clipboard,
            "shots" => ContextSubTab::Shots,
            _ => ContextSubTab::Activity,
        }
    }

    pub fn next(self) -> Self {
        let tabs = Self::all_tabs();
        let idx = tabs.iter().position(|&t| t == self).unwrap_or(0);
        tabs[(idx + 1) % tabs.len()]
    }

    pub fn prev(self) -> Self {
        let tabs = Self::all_tabs();
        let idx = tabs.iter().position(|&t| t == self).unwrap_or(0);
        tabs[(idx + tabs.len() - 1) % tabs.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SystemSubTab {
    #[default]
    Procs,
    Disk,
    Apps,
    Window,
    Settings,
}

impl SystemSubTab {
    pub fn all_tabs() -> &'static [SystemSubTab] {
        &[
            SystemSubTab::Procs,
            SystemSubTab::Disk,
            SystemSubTab::Apps,
            SystemSubTab::Window,
            SystemSubTab::Settings,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            SystemSubTab::Procs => "Procs",
            SystemSubTab::Disk => "Disk",
            SystemSubTab::Apps => "Apps",
            SystemSubTab::Window => "Window",
            SystemSubTab::Settings => "Settings",
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            SystemSubTab::Procs => "procs",
            SystemSubTab::Disk => "disk",
            SystemSubTab::Apps => "apps",
            SystemSubTab::Window => "window",
            SystemSubTab::Settings => "settings",
        }
    }

    pub fn from_tag(tag: &str) -> Self {
        match tag.trim().to_ascii_lowercase().as_str() {
            "disk" => SystemSubTab::Disk,
            "apps" => SystemSubTab::Apps,
            "window" => SystemSubTab::Window,
            "settings" => SystemSubTab::Settings,
            _ => SystemSubTab::Procs,
        }
    }

    pub fn next(self) -> Self {
        let tabs = Self::all_tabs();
        let idx = tabs.iter().position(|&t| t == self).unwrap_or(0);
        tabs[(idx + 1) % tabs.len()]
    }

    pub fn prev(self) -> Self {
        let tabs = Self::all_tabs();
        let idx = tabs.iter().position(|&t| t == self).unwrap_or(0);
        tabs[(idx + tabs.len() - 1) % tabs.len()]
    }

    pub fn to_category(self) -> FilterCategory {
        match self {
            SystemSubTab::Procs => FilterCategory::Tasks,
            SystemSubTab::Disk => FilterCategory::Disk,
            SystemSubTab::Apps => FilterCategory::Apps,
            SystemSubTab::Window => FilterCategory::Window,
            SystemSubTab::Settings => FilterCategory::Settings,
        }
    }

    pub fn from_category(cat: FilterCategory) -> Option<Self> {
        match cat {
            FilterCategory::Tasks => Some(SystemSubTab::Procs),
            FilterCategory::Disk => Some(SystemSubTab::Disk),
            FilterCategory::Apps => Some(SystemSubTab::Apps),
            FilterCategory::Window => Some(SystemSubTab::Window),
            FilterCategory::Settings => Some(SystemSubTab::Settings),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterCategory {
    All,
    Apps,
    Activity,
    Settings,
    Window,
    Scripts,
    Clipboard,
    Tasks,
    Disk,
}

impl FilterCategory {
    pub fn top_domain(self) -> TopDomain {
        match self {
            FilterCategory::All => TopDomain::All,
            FilterCategory::Scripts => TopDomain::Services,
            FilterCategory::Activity | FilterCategory::Clipboard => TopDomain::Context,
            FilterCategory::Tasks
            | FilterCategory::Disk
            | FilterCategory::Apps
            | FilterCategory::Window
            | FilterCategory::Settings => TopDomain::System,
        }
    }

    #[allow(dead_code)]
    pub fn all_tabs() -> &'static [FilterCategory] {
        &[
            FilterCategory::All,
            FilterCategory::Scripts,
            FilterCategory::Activity,
            FilterCategory::Apps,
            FilterCategory::Disk,
            FilterCategory::Tasks,
            FilterCategory::Window,
            FilterCategory::Clipboard,
            FilterCategory::Settings,
        ]
    }

    #[allow(dead_code)]
    pub fn from_label(label: &str) -> Option<Self> {
        let trimmed = label.trim();
        // Preserve seamless migration for saved configs containing legacy `"Scripts"` or `"Jobs"` entries.
        if trimmed.eq_ignore_ascii_case("scripts")
            || trimmed.eq_ignore_ascii_case("jobs")
            || trimmed.eq_ignore_ascii_case("services")
        {
            return Some(FilterCategory::Scripts);
        }
        // Accept both `"Procs"` and legacy `"Tasks"` labels.
        if trimmed.eq_ignore_ascii_case("procs") || trimmed.eq_ignore_ascii_case("tasks") {
            return Some(FilterCategory::Tasks);
        }
        Self::all_tabs()
            .iter()
            .copied()
            .find(|c| c.label().eq_ignore_ascii_case(trimmed))
    }

    /// Resolve a user-customized tab order, keeping `All` pinned at index 0 and guaranteeing
    /// every known tab appears exactly once.
    #[allow(dead_code)]
    pub fn resolved_tabs(saved: &[String]) -> Vec<FilterCategory> {
        let mut out = vec![FilterCategory::All];
        for name in saved {
            if let Some(cat) = Self::from_label(name) {
                if cat != FilterCategory::All && !out.contains(&cat) {
                    out.push(cat);
                }
            }
        }
        for &cat in Self::all_tabs() {
            if !out.contains(&cat) {
                out.push(cat);
            }
        }
        out
    }

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            FilterCategory::All => "All",
            FilterCategory::Apps => "Apps",
            FilterCategory::Activity => "Activity",
            FilterCategory::Settings => "Settings",
            FilterCategory::Window => "Window",
            FilterCategory::Scripts => "Services",
            FilterCategory::Clipboard => "Clipboard",
            FilterCategory::Tasks => "Procs",
            FilterCategory::Disk => "Disk",
        }
    }

    #[allow(dead_code)]
    pub fn next_in(self, order: &[FilterCategory]) -> Self {
        let list = if order.is_empty() {
            Self::all_tabs()
        } else {
            order
        };
        let idx = list.iter().position(|&c| c == self).unwrap_or(0);
        list[(idx + 1) % list.len()]
    }

    #[allow(dead_code)]
    pub fn prev_in(self, order: &[FilterCategory]) -> Self {
        let list = if order.is_empty() {
            Self::all_tabs()
        } else {
            order
        };
        let idx = list.iter().position(|&c| c == self).unwrap_or(0);
        list[(idx + list.len() - 1) % list.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JobSubFilter {
    #[default]
    All,
    Server,
    Mcp,
    Cron,
    OneShot,
}

impl JobSubFilter {
    pub fn all_tabs() -> &'static [JobSubFilter] {
        &[
            JobSubFilter::All,
            JobSubFilter::Server,
            JobSubFilter::Mcp,
            JobSubFilter::Cron,
            JobSubFilter::OneShot,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            JobSubFilter::All => "All",
            JobSubFilter::Server => "Server",
            JobSubFilter::Mcp => "MCP",
            JobSubFilter::Cron => "Cron",
            JobSubFilter::OneShot => "One-shot",
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            JobSubFilter::All => "all",
            JobSubFilter::Server => "server",
            JobSubFilter::Mcp => "mcp",
            JobSubFilter::Cron => "cron",
            JobSubFilter::OneShot => "one_shot",
        }
    }

    pub fn from_tag(tag: &str) -> Self {
        match tag {
            "server" => JobSubFilter::Server,
            "mcp" => JobSubFilter::Mcp,
            "cron" => JobSubFilter::Cron,
            "one_shot" => JobSubFilter::OneShot,
            _ => JobSubFilter::All,
        }
    }

    pub fn next(self) -> Self {
        let tabs = Self::all_tabs();
        let idx = tabs.iter().position(|&t| t == self).unwrap_or(0);
        tabs[(idx + 1) % tabs.len()]
    }

    pub fn prev(self) -> Self {
        let tabs = Self::all_tabs();
        let idx = tabs.iter().position(|&t| t == self).unwrap_or(0);
        tabs[(idx + tabs.len() - 1) % tabs.len()]
    }

    pub fn matches(self, kind: JobKind) -> bool {
        match self {
            JobSubFilter::All => true,
            JobSubFilter::Server => kind == JobKind::Server,
            JobSubFilter::Mcp => kind == JobKind::Mcp,
            JobSubFilter::Cron => kind == JobKind::Cron,
            JobSubFilter::OneShot => kind == JobKind::OneShot,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ItemPayload {
    Calculator { result: String },
    App { path: String },
    Activity(ActivityItem),
    ApplyQueryPrefix { text: String },
    SystemSetting { url: String },
    WindowSnap(SnapAction),
    Job {
        job: JobDef,
        args: Vec<String>,
    },
    Clipboard { id: String },
    OpenScriptManager {
        focus_id: Option<String>,
        initial_tab: Option<u8>,
    },
    OpenSettings,
    OpenMcpSettings,
    OpenGatewaySettings,
    OpenProvidersFolder,
    ReloadIndex,
    OpenConfigFile,
    OpenPermissionSettings { pane: &'static str },
    OpenClipboardDrawer,
    OpenShotsDrawer,
    OpenTaskManager,
    OpenDiskExplorer,
    CaptureScreenshot(CaptureKind),
    CaptureScrollingScreenshot,
    ToggleMacOSHandoff,
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub shortcut_hint: String,
    pub icon_app_path: Option<String>,
    pub icon_bundle_id: Option<String>,
    pub icon_symbol: &'static str,
    pub status: Option<ActivityStatus>,
    pub state_label: Option<String>,
    pub score: i32,
    pub payload: ItemPayload,
}

pub struct SearchContext<'a> {
    pub apps: &'a [AppEntry],
    pub activities: &'a [ActivityItem],
    pub dynamic_settings: &'a [DynamicSettingItem],
    pub jobs: &'a [JobDef],
    pub job_statuses: &'a HashMap<String, JobRuntimeStatus>,
    pub job_sub_filter: JobSubFilter,
    pub clipboard_items: &'a [ClipboardItem],
    pub frecency: &'a FrecencyStore,
    pub semantic_boosts: &'a HashMap<String, i32>,
}

fn job_icon_symbol(job: &JobDef) -> &'static str {
    match job.kind {
        JobKind::Server => "server.rack",
        JobKind::Mcp => "bolt.horizontal.circle.fill",
        JobKind::Cron => "clock.fill",
        JobKind::OneShot => "terminal.fill",
    }
}

fn format_compact_next_run(next_unix: u64) -> String {
    match unix_to_local(next_unix) {
        Some(dt) => {
            let now_dt = unix_to_local(crate::config::now_unix());
            let same_day = now_dt.is_some_and(|n| {
                n.year == dt.year && n.month == dt.month && n.day == dt.day
            });
            if same_day {
                format!("{:02}:{:02}", dt.hour, dt.minute)
            } else {
                format!("{:02}/{:02} {:02}:{:02}", dt.month, dt.day, dt.hour, dt.minute)
            }
        }
        None => next_unix.to_string(),
    }
}

fn job_detail_snippet(job: &JobDef) -> String {
    if !job.description.trim().is_empty() {
        return job.description.trim().to_string();
    }
    let cmd = job.command.trim().to_string();
    if let Some(ref cwd) = job.cwd {
        let c = cwd.trim();
        if !c.is_empty() {
            if !cmd.is_empty() {
                return format!("{c} · {cmd}");
            }
            return c.to_string();
        }
    }
    cmd
}

fn job_to_search_result(
    job: &JobDef,
    status: Option<&JobRuntimeStatus>,
    pass_args: Vec<String>,
    score: i32,
    in_jobs_tab: bool,
) -> SearchResult {
    let run_state = status.map(|s| &s.state);
    let is_running = run_state.is_some_and(JobRunState::is_running);
    let is_failed = matches!(run_state, Some(JobRunState::Failed { .. }));

    let badge = match job.kind {
        JobKind::Server => {
            if is_running {
                if let Some(port) = job.port {
                    format!("● :{port}")
                } else {
                    "● Running".to_string()
                }
            } else if is_failed {
                "✗ Failed".to_string()
            } else if let Some(port) = job.port {
                format!(":{port}")
            } else {
                "Server".to_string()
            }
        }
        JobKind::Mcp => match job.effective_mcp_transport() {
            McpTransport::Stdio => {
                if is_running {
                    "● MCP · stdio".to_string()
                } else {
                    "MCP · stdio".to_string()
                }
            }
            McpTransport::LoopbackHttp => {
                if is_running {
                    if let Some(port) = job.port {
                        format!("● MCP :{port}")
                    } else {
                        "● MCP".to_string()
                    }
                } else if let Some(port) = job.port {
                    format!("MCP :{port}")
                } else {
                    "MCP · HTTP".to_string()
                }
            }
        },
        JobKind::Cron => {
            if is_running {
                "● Cron".to_string()
            } else if is_failed {
                "✗ Cron".to_string()
            } else if job.cron_enabled {
                "Cron ON".to_string()
            } else {
                "Cron OFF".to_string()
            }
        }
        JobKind::OneShot => {
            if is_running {
                "● Running".to_string()
            } else if is_failed {
                "✗ Failed".to_string()
            } else {
                "One-shot".to_string()
            }
        }
    };

    let detail = job_detail_snippet(job);
    let mut subtitle = if !pass_args.is_empty() {
        format!("Args: {} · {}", pass_args.join(" "), detail)
    } else {
        match run_state {
            Some(JobRunState::RunningManaged { pid, .. }) => {
                if detail.is_empty() {
                    format!("PID {pid}")
                } else {
                    format!("PID {pid} · {detail}")
                }
            }
            Some(JobRunState::RunningExternal { pid }) => {
                let prefix = match pid {
                    Some(p) => format!("Ext PID {p}"),
                    None => "Ext listening".to_string(),
                };
                if detail.is_empty() {
                    prefix
                } else {
                    format!("{prefix} · {detail}")
                }
            }
            Some(JobRunState::Failed { exit_code, .. }) => {
                if detail.is_empty() {
                    format!("Failed (exit {exit_code})")
                } else {
                    format!("Exit {exit_code} · {detail}")
                }
            }
            _ => match job.kind {
                JobKind::Cron => {
                    let expr = job.cron_expr.as_deref().unwrap_or("* * * * *");
                    let next_part = status
                        .and_then(|s| s.next_run_at)
                        .map(|ts| format!(" · Next: {}", format_compact_next_run(ts)))
                        .unwrap_or_else(|| {
                            if job.cron_enabled {
                                String::new()
                            } else {
                                " · Paused".to_string()
                            }
                        });
                    if detail.is_empty() {
                        format!("{expr}{next_part}")
                    } else {
                        format!("{expr}{next_part} · {detail}")
                    }
                }
                _ => detail,
            },
        }
    };

    if job.kind == JobKind::Mcp {
        let mut gw_tags: Vec<&str> = Vec::new();
        match job.gateway_expose {
            GatewayExposeMode::Lazy => gw_tags.push("GW:Lazy"),
            GatewayExposeMode::Direct => gw_tags.push("GW:Direct"),
            GatewayExposeMode::Off => {}
        }
        if job.standby {
            gw_tags.push("Standby");
        }
        if !gw_tags.is_empty() {
            let suffix = gw_tags.join(" · ");
            if subtitle.is_empty() {
                subtitle = suffix;
            } else {
                subtitle.push_str(" · ");
                subtitle.push_str(&suffix);
            }
        }
    }

    let shortcut_hint = match job.kind {
        JobKind::Server => {
            if is_running {
                "⌘↩ Stop".to_string()
            } else {
                "↩ Start".to_string()
            }
        }
        JobKind::Mcp => match job.effective_mcp_transport() {
            McpTransport::Stdio => "↩ Probe".to_string(),
            McpTransport::LoopbackHttp => {
                if is_running {
                    "⌘↩ Stop".to_string()
                } else {
                    "↩ Start".to_string()
                }
            }
        },
        JobKind::Cron => "↩ Run".to_string(),
        JobKind::OneShot => {
            if in_jobs_tab {
                "↩ Run".to_string()
            } else {
                String::new()
            }
        }
    };

    let dot_status = if is_running {
        Some(ActivityStatus::Active)
    } else if is_failed {
        Some(ActivityStatus::Attention)
    } else {
        None
    };

    let icon = job.effective_icon();
    SearchResult {
        id: job.id.clone(),
        title: if icon.is_empty() {
            job.title.clone()
        } else {
            format!("{icon} {}", job.title)
        },
        subtitle,
        badge,
        shortcut_hint,
        icon_app_path: None,
        icon_bundle_id: None,
        icon_symbol: job_icon_symbol(job),
        status: dot_status,
        state_label: None,
        score,
        payload: ItemPayload::Job {
            job: job.clone(),
            args: pass_args,
        },
    }
}

fn activity_icon_symbol(item: &ActivityItem) -> &'static str {
    match item.icon.symbol.as_deref() {
        Some("globe") => "globe",
        Some("macwindow") => "macwindow",
        Some("terminal.fill") => "terminal.fill",
        Some("bubble.left.and.bubble.right.fill" | "message.fill") => {
            "bubble.left.and.bubble.right.fill"
        }
        Some("doc.text.fill") => "doc.text.fill",
        Some("envelope.fill") => "envelope.fill",
        Some("bolt.fill") => "bolt.fill",
        Some("sparkles") => "sparkles",
        _ => "dot.radiowaves.left.and.right",
    }
}

fn ranked_activity_to_result(ranked: RankedActivity) -> SearchResult {
    let item = ranked.item;
    let status = item.state.status;
    let state_label = if matches!(status, ActivityStatus::Attention | ActivityStatus::Active)
        || item
            .state
            .label
            .as_deref()
            .is_some_and(|l| !l.trim().is_empty())
    {
        Some(item.state.display_label().to_string())
    } else {
        None
    };
    let icon_symbol = activity_icon_symbol(&item);
    SearchResult {
        id: item.id.clone(),
        title: item.title.clone(),
        subtitle: item.subtitle.clone(),
        badge: item.badge.clone(),
        shortcut_hint: String::new(),
        icon_app_path: item.icon.app_path.clone(),
        icon_bundle_id: item.icon.bundle_id.clone(),
        icon_symbol,
        status: Some(status),
        state_label,
        score: ranked.score,
        payload: ItemPayload::Activity(item),
    }
}

fn truncate_search_text(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        s.chars().take(max_chars).collect()
    }
}

fn job_matches_all_query_tokens(
    query: &str,
    job: &JobDef,
    sub_search: &str,
    kw: &str,
) -> bool {
    if fuzzy_score(query, &job.title, sub_search, kw).is_some() {
        return true;
    }
    let q_stemmed = tokenize_stemmed_words(query);
    if q_stemmed.is_empty() {
        return true;
    }
    let combined = format!("{} {} {} {} {}", job.title, job.id, sub_search, kw, job.command);
    let doc_stemmed: HashSet<String> = tokenize_stemmed_words(&combined).into_iter().collect();
    q_stemmed.iter().all(|t| doc_stemmed.contains(t))
}

enum LauncherCandidate<'a> {
    App {
        app: &'a AppEntry,
        id: String,
    },
    Window(&'static WindowSnapCommand),
    SystemSetting(&'static SystemSettingItem),
    DynamicSetting(&'a DynamicSettingItem),
    Job(&'a JobDef),
    Clipboard(&'a ClipboardItem),
    Builtin {
        id: &'static str,
        title: &'static str,
        subtitle: &'static str,
        shortcut_hint: &'static str,
        icon_symbol: &'static str,
        payload: ItemPayload,
    },
    Permission {
        id: &'static str,
        title: &'static str,
        subtitle: String,
        shortcut_hint: &'static str,
        icon_symbol: &'static str,
        pane: &'static str,
    },
}

/// Build the ranked list of results for the Launcher palette.
pub fn run_search(
    raw_query: &str,
    category: FilterCategory,
    ctx: &SearchContext<'_>,
) -> Vec<SearchResult> {
    let mut query = raw_query.trim();
    let mut active_cat = category;

    // Handy quick prefixes:
    // - `cb ...` -> Clipboard
    // - `@active` / `@waiting` / `@attention` / `@idle` or known provider prefix (e.g. `amx ...`, `tab ...`, `win ...`) -> Activity!
    if active_cat == FilterCategory::All {
        if let Some(rest) = query.strip_prefix("cb ") {
            active_cat = FilterCategory::Clipboard;
            query = rest.trim();
        } else if query.eq_ignore_ascii_case("cb") {
            active_cat = FilterCategory::Clipboard;
            query = "";
        } else if !query.is_empty() {
            let mut known_prefixes: Vec<&str> = ctx
                .activities
                .iter()
                .map(|a| a.provider_prefix.as_str())
                .filter(|p| !p.is_empty())
                .collect();
            known_prefixes.sort_unstable();
            known_prefixes.dedup();
            let parsed = crate::provider::parse_activity_query_with_prefixes(query, &known_prefixes);
            if parsed.status_filter.is_some()
                || parsed.provider_prefix.is_some()
                || parsed.app_filter.is_some()
                || extract_incomplete_app_token(query).is_some()
            {
                active_cat = FilterCategory::Activity;
            }
        }
    }

    let mut out: Vec<SearchResult> = Vec::new();

    // 0. Instant inline math calculator (zero overhead, pinned at top)
    if !query.is_empty() && active_cat == FilterCategory::All {
        if let Some(val) = eval_math_expression(query) {
            let formatted = format_math_result(val);
            out.push(SearchResult {
                id: format!("calc:{formatted}"),
                title: formatted.clone(),
                subtitle: format!("{query}  —  Press ↩ to copy result"),
                badge: "Calc".to_string(),
                shortcut_hint: "↩ Copy".to_string(),
                icon_app_path: None,
                icon_bundle_id: None,
                icon_symbol: "equal.square.fill",
                status: None,
                state_label: None,
                score: 10_000,
                payload: ItemPayload::Calculator { result: formatted },
            });
        }
    }

    // Empty-query Smart Home view
    if query.is_empty() {
        return build_empty_home(active_cat, ctx);
    }

    let include = |c: FilterCategory| active_cat == FilterCategory::All || active_cat == c;

    // 1. Unified Live Activities (Browser Tabs + App Windows + External Push Providers)
    // Uses HybridSearchIndex(ScoringPreset::General) inside `rank_activities`, sharing the exact
    // same score scale (~1000..7500) so `All` blends smoothly with Apps, Services, Settings, etc.
    if include(FilterCategory::Activity) {
        let is_activity_only = active_cat == FilterCategory::Activity;

        // Live `app:` autocomplete suggestions pinned above Activity matches
        if let Some((lead, partial)) = extract_incomplete_app_token(query) {
            let sugs = suggest_activity_apps(ctx.activities, &partial);
            for (idx, sug) in sugs.into_iter().enumerate() {
                let completed = format!("{lead}app:{} ", sug.slug);
                let state_note = if sug.attention_count > 0 {
                    format!(" · {} waiting", sug.attention_count)
                } else if sug.active_count > 0 {
                    format!(" · {} active", sug.active_count)
                } else {
                    String::new()
                };
                let count_noun = if sug.item_count == 1 { "item" } else { "items" };
                let sym = match sug.symbol.as_deref() {
                    Some("globe") => "globe",
                    Some("macwindow") => "macwindow",
                    Some("terminal.fill") => "terminal.fill",
                    Some("sparkles") => "sparkles",
                    _ => "line.3.horizontal.decrease.circle.fill",
                };
                out.push(SearchResult {
                    id: format!("suggest:app:{}", sug.slug),
                    title: format!("app:{}", sug.slug),
                    subtitle: format!(
                        "{} · {} {}{} — Press Tab / ↩ to filter",
                        sug.display_name, sug.item_count, count_noun, state_note
                    ),
                    badge: "Filter".to_string(),
                    shortcut_hint: "Tab / ↩".to_string(),
                    icon_app_path: sug.app_path,
                    icon_bundle_id: sug.bundle_id,
                    icon_symbol: sym,
                    status: if sug.attention_count > 0 {
                        Some(ActivityStatus::Attention)
                    } else if sug.active_count > 0 {
                        Some(ActivityStatus::Active)
                    } else {
                        None
                    },
                    state_label: None,
                    score: 9_000 - (idx as i32 * 10),
                    payload: ItemPayload::ApplyQueryPrefix { text: completed },
                });
            }
        }

        let parsed = parse_activity_query(query);
        let per_provider_cap = if is_activity_only { 10 } else { 4 };
        let limit = if is_activity_only { 40 } else { 14 };
        for ranked in rank_activities(ctx.activities, query, ctx.frecency, per_provider_cap, limit)
        {
            let mut sr = ranked_activity_to_result(ranked);
            // Keep Activity items cleanly balanced in `All` unless explicitly filtered by state/prefix/app
            if !is_activity_only
                && parsed.status_filter.is_none()
                && parsed.provider_prefix.is_none()
                && parsed.app_filter.is_none()
            {
                sr.score = sr.score.saturating_sub(20);
            }
            out.push(sr);
        }
    }

    // 2. Unified HybridSearchIndex across Apps, Window, Settings, Services (Jobs), Clipboard & Builtins
    let mut groups: Vec<SearchGroup> = Vec::with_capacity(9);
    let mut docs: Vec<SearchDoc> = Vec::new();
    let mut candidates: Vec<LauncherCandidate<'_>> = Vec::new();

    let push_group = |groups: &mut Vec<SearchGroup>,
                      id: &str,
                      title: &str,
                      description: &str,
                      extra_terms: &str|
     -> usize {
        let idx = groups.len();
        groups.push(SearchGroup {
            id: id.to_string(),
            title: title.to_string(),
            description: description.to_string(),
            extra_terms: extra_terms.to_string(),
        });
        idx
    };

    // 2a. Installed Applications
    if include(FilterCategory::Apps) && !ctx.apps.is_empty() {
        let grp_apps = push_group(
            &mut groups,
            "apps",
            "Apps",
            "Installed macOS applications",
            "app application launch open アプリ 起動",
        );
        for app in ctx.apps {
            let id = format!("app:{}", app.path);
            let prior_boost = 140 + ctx.frecency.boost(&id);
            let exact_aliases = if app.bundle_id.is_empty() {
                Vec::new()
            } else {
                vec![app.bundle_id.clone()]
            };
            docs.push(SearchDoc {
                id: id.clone(),
                group_idx: grp_apps,
                title: app.name.clone(),
                group_meta: "App".to_string(),
                metadata: format!("{} {}", app.bundle_id, app.keywords),
                body: app.path.clone(),
                exact_aliases,
                semantic_key: Some(id.clone()),
                prior_boost,
                tie_break: format!("0:{}", app.name.to_lowercase()),
            });
            candidates.push(LauncherCandidate::App { app, id });
        }
    }

    // 2b. Windows-style Window Snapping & Tiling commands
    if include(FilterCategory::Window) {
        let grp_window = push_group(
            &mut groups,
            "window",
            "Window",
            "Window snapping, tiling, and display management",
            "window snap tile resize split half maximize center display ウィンドウ 整列 配置 分割",
        );
        for cmd in all_snap_commands() {
            let prior_boost = 110 + ctx.frecency.boost(cmd.id);
            docs.push(SearchDoc {
                id: cmd.id.to_string(),
                group_idx: grp_window,
                title: cmd.title.to_string(),
                group_meta: "Window Snap".to_string(),
                metadata: cmd.keywords.to_string(),
                body: cmd.subtitle.to_string(),
                exact_aliases: vec![cmd.id.to_string()],
                semantic_key: Some(cmd.id.to_string()),
                prior_boost,
                tie_break: format!("3:{}", cmd.title.to_lowercase()),
            });
            candidates.push(LauncherCandidate::Window(cmd));
        }
    }

    // 2c. macOS System Settings Deep Panes (55+ curated deep anchors + dynamic ExtensionKit controls)
    if include(FilterCategory::Settings) {
        let grp_settings = push_group(
            &mut groups,
            "settings",
            "Settings",
            "macOS System Settings panes and preferences",
            "settings system preferences privacy security pane 設定 環境設定 システム設定",
        );
        for st in all_system_settings() {
            let prior_boost = 108 + ctx.frecency.boost(st.id);
            docs.push(SearchDoc {
                id: st.id.to_string(),
                group_idx: grp_settings,
                title: st.title.to_string(),
                group_meta: "Settings".to_string(),
                metadata: st.keywords.to_string(),
                body: st.subtitle.to_string(),
                exact_aliases: vec![st.id.to_string()],
                semantic_key: Some(st.id.to_string()),
                prior_boost,
                tie_break: format!("4:{}", st.title.to_lowercase()),
            });
            candidates.push(LauncherCandidate::SystemSetting(st));
        }

        // Dynamic macOS setting controls extracted from ExtensionKit `.loctable`s (>= 2 chars)
        if query.chars().count() >= 2 && !ctx.dynamic_settings.is_empty() {
            for ds in ctx.dynamic_settings {
                let prior_boost = 82 + ctx.frecency.boost(&ds.id);
                docs.push(SearchDoc {
                    id: ds.id.clone(),
                    group_idx: grp_settings,
                    title: ds.title.clone(),
                    group_meta: String::new(),
                    metadata: ds.keywords.clone(),
                    body: String::new(),
                    exact_aliases: Vec::new(),
                    semantic_key: None,
                    prior_boost,
                    tie_break: format!("5:{}", ds.title.to_lowercase()),
                });
                candidates.push(LauncherCandidate::DynamicSetting(ds));
            }
        }
    }

    // 2d. Unified Services / Jobs (Servers, MCPs, Crons, One-Shot — preserves inline positional args!)
    let in_jobs_tab = active_cat == FilterCategory::Scripts;
    let query_words: Vec<&str> = query.split_whitespace().collect();
    let first_tok = query_words.first().copied().unwrap_or("");
    let rest_args: Vec<String> = query_words.iter().skip(1).map(|s| (*s).to_string()).collect();
    let mut inline_args_by_doc: HashMap<usize, (Vec<String>, String)> = HashMap::new();

    if include(FilterCategory::Scripts) && !ctx.jobs.is_empty() {
        let mut grp_server: Option<usize> = None;
        let mut grp_mcp: Option<usize> = None;
        let mut grp_cron: Option<usize> = None;
        let mut grp_oneshot: Option<usize> = None;

        for job in ctx.jobs {
            if in_jobs_tab && !ctx.job_sub_filter.matches(job.kind) {
                continue;
            }
            let group_idx = match job.kind {
                JobKind::Server => *grp_server.get_or_insert_with(|| {
                    push_group(
                        &mut groups,
                        "services:server",
                        "Services: Server",
                        "Local development servers and background daemons",
                        "job jobs service server daemon port http dev ジョブ サーバー",
                    )
                }),
                JobKind::Mcp => *grp_mcp.get_or_insert_with(|| {
                    push_group(
                        &mut groups,
                        "services:mcp",
                        "Services: MCP",
                        "Model Context Protocol servers and Gateway tools",
                        "job jobs service mcp gateway stdio http tools agent ジョブ",
                    )
                }),
                JobKind::Cron => *grp_cron.get_or_insert_with(|| {
                    push_group(
                        &mut groups,
                        "services:cron",
                        "Services: Cron",
                        "Scheduled recurring cron jobs and automations",
                        "job jobs service cron schedule timer recurring ジョブ",
                    )
                }),
                JobKind::OneShot => *grp_oneshot.get_or_insert_with(|| {
                    push_group(
                        &mut groups,
                        "services:oneshot",
                        "Services: One-shot",
                        "One-shot shell commands and scripts",
                        "job jobs service oneshot one-shot script command run ジョブ コマンド スクリプト",
                    )
                }),
            };

            let port_kw = job
                .port
                .map(|p| format!(":{p} {p}"))
                .unwrap_or_default();
            let cron_kw = job.cron_expr.as_deref().unwrap_or("");
            let cwd_kw = job.cwd.as_deref().unwrap_or("");
            let kind_kw = match job.kind {
                JobKind::Server => "server daemon サーバー",
                JobKind::Mcp => "mcp gateway tools",
                JobKind::Cron => "cron schedule recurring",
                JobKind::OneShot => "oneshot one-shot script command コマンド",
            };
            let gw_kw = if job.kind == JobKind::Mcp {
                let mode_kw = match job.gateway_expose {
                    GatewayExposeMode::Off => "",
                    GatewayExposeMode::Lazy => "gateway gw lazy search",
                    GatewayExposeMode::Direct => "gateway gw direct tools",
                };
                if job.standby {
                    format!("{mode_kw} standby warm")
                } else {
                    mode_kw.to_string()
                }
            } else {
                String::new()
            };
            let kw = format!(
                "job jobs service ジョブ サービス {} {} {} {} {} {} {}",
                job.kind.label(),
                kind_kw,
                job.id,
                port_kw,
                cron_kw,
                gw_kw,
                cwd_kw
            );
            let sub_search = job_detail_snippet(job);
            let body = if job.command.trim().is_empty() {
                sub_search.clone()
            } else if sub_search.is_empty() {
                job.command.clone()
            } else {
                format!("{sub_search} {}", job.command)
            };

            let st = ctx.job_statuses.get(&job.id);
            let running_boost = if st.is_some_and(|s| s.state.is_running()) {
                if in_jobs_tab { 70 } else { 35 }
            } else {
                0
            };
            let prior_boost = 125 + running_boost + ctx.frecency.boost(&job.id);

            let doc_idx = docs.len();
            docs.push(SearchDoc {
                id: job.id.clone(),
                group_idx,
                title: job.title.clone(),
                group_meta: format!("Service {}", job.kind.label()),
                metadata: format!("{kw} {sub_search}"),
                body,
                exact_aliases: vec![job.id.clone()],
                semantic_key: Some(job.id.clone()),
                prior_boost,
                tie_break: format!("1:{}", job.title.to_lowercase()),
            });
            candidates.push(LauncherCandidate::Job(job));

            // Preserve inline positional args for OneShot / Cron services when multi-word query
            // extends past a job's title words or `job.id` / first token.
            if query_words.len() >= 2
                && matches!(job.kind, JobKind::OneShot | JobKind::Cron)
                && !job_matches_all_query_tokens(query, job, &sub_search, &kw)
            {
                let title_words: Vec<&str> = job.title.split_whitespace().collect();
                if !title_words.is_empty()
                    && query_words.len() > title_words.len()
                    && query_words
                        .iter()
                        .zip(title_words.iter())
                        .all(|(q, t)| q.eq_ignore_ascii_case(t))
                {
                    let args = query_words[title_words.len()..]
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect();
                    inline_args_by_doc.insert(doc_idx, (args, job.title.clone()));
                } else if job.id.eq_ignore_ascii_case(first_tok)
                    || (first_tok.chars().count() >= 2
                        && fuzzy_score(first_tok, &job.title, &job.id, "").is_some())
                {
                    inline_args_by_doc.insert(doc_idx, (rest_args.clone(), first_tok.to_string()));
                }
            }
        }
    }

    // 2e. Clipboard History items
    if include(FilterCategory::Clipboard) && !ctx.clipboard_items.is_empty() {
        let grp_clipboard = push_group(
            &mut groups,
            "clipboard",
            "Clipboard",
            "Recent clipboard history snippets and copied items",
            "clipboard paste copy history snippet クリップボード 履歴 コピー 貼り付け",
        );
        for (idx, item) in ctx.clipboard_items.iter().take(60).enumerate() {
            let recency_bonus = (60usize.saturating_sub(idx) as i32) / 2;
            let pin_bonus = if item.pinned { 40 } else { 0 };
            let prior_boost = 65 + recency_bonus + pin_bonus;
            let group_meta = if item.source_app.is_empty() {
                "Clipboard".to_string()
            } else {
                format!("Clipboard {}", item.source_app)
            };
            docs.push(SearchDoc {
                id: item.id.clone(),
                group_idx: grp_clipboard,
                title: item.single_line_title(),
                group_meta,
                metadata: format!("clipboard paste copy クリップボード {}", item.source_app),
                body: truncate_search_text(item.search_text(), 4096),
                exact_aliases: Vec::new(),
                semantic_key: None,
                prior_boost,
                tie_break: format!("6:{:04}", idx),
            });
            candidates.push(LauncherCandidate::Clipboard(item));
        }
    }

    // 2f. Built-in FeatherHub Utility & Permission Commands
    if active_cat == FilterCategory::All
        || active_cat == FilterCategory::Scripts
        || active_cat == FilterCategory::Clipboard
    {
        let grp_commands = push_group(
            &mut groups,
            "hub-commands",
            "Hub Commands",
            "FeatherHub built-in commands, permissions, and tools",
            "command builtin featherhub permission gateway settings manager コマンド 権限 管理",
        );
        let builtins: [(&str, &str, &str, &str, &str, &'static str, ItemPayload); 16] = [
            (
                "builtin:disk-explorer",
                "Disk: Storage & File Size Explorer",
                "フォルダ容量の大きい順ツリー・Spotlight ファイル検索・ゴミ箱移動",
                "",
                "disk storage usage size space file search finder trash clean 容量 ディスク ストレージ ファイル検索 掃除 ゴミ箱",
                "internaldrive.fill",
                ItemPayload::OpenDiskExplorer,
            ),
            (
                "builtin:shots-vault",
                "Shots & Recordings Vault (Auto-delete)",
                "一時保存スクショ＆画面収録の一覧・編集・OCR・MP4圧縮・自動削除管理 (⇧⌘V → Tab)",
                "⇧⌘V",
                "shots vault screenshot recording video movie history gallery temp auto delete ocr スクショ スクリーンショット 収録 録画 動画 一覧 履歴 一時保存 自動削除",
                "photo.stack.fill",
                ItemPayload::OpenShotsDrawer,
            ),
            (
                "builtin:toggle-macos-handoff",
                "Screenshot: Toggle macOS ⌘⇧5 / ⌘⇧4 Intercept (Opt-in)",
                "macOS 標準の ⌘⇧5 / ⌘⇧4 / ⌘⇧3（スクショ・画面収録）の FeatherHub 引き継ぎを ON/OFF",
                "",
                "screenshot handoff intercept opt-in toggle macos recording ⌘⇧5 スクショ 収録 連携 オン オフ 切り替え",
                "switch.2",
                ItemPayload::ToggleMacOSHandoff,
            ),
            (
                "builtin:screenshot-area",
                "Screenshot: Capture Area (Annotate & OCR)",
                "画面の範囲を選択して撮影し、矢印・モザイク・OCR・ぼかしで注釈編集 (⇧⌘2)",
                "⇧⌘2",
                "screenshot capture area region snip ocr annotate redact spotlight スクショ スクリーンショット 範囲 キャプチャ 撮影",
                "camera.viewfinder",
                ItemPayload::CaptureScreenshot(CaptureKind::Area),
            ),
            (
                "builtin:screenshot-scroll",
                "Screenshot: Scrolling Capture (Long Page)",
                "選択範囲を自動スクロール撮影し、固定ヘッダ対応で縦長 PNG に自動結合",
                "",
                "screenshot scroll scrolling long page stitch capture スクショ スクロール 縦長 連結 ページ全体",
                "arrow.up.and.down.square.fill",
                ItemPayload::CaptureScrollingScreenshot,
            ),
            (
                "builtin:screenshot-fullscreen",
                "Screenshot: Capture Full Screen",
                "全画面を撮影して注釈エディタで開く（自動保存しないエフェメラル編集）",
                "",
                "screenshot fullscreen display スクショ 全画面 画面キャプチャ",
                "rectangle.dashed.badge.record",
                ItemPayload::CaptureScreenshot(CaptureKind::FullScreen),
            ),
            (
                "builtin:screenshot-clipboard",
                "Screenshot: Annotate Clipboard Image",
                "クリップボードの画像を注釈エディタで開いて編集・OCR・コピー",
                "",
                "screenshot clipboard edit annotate blur mosaic arrow ocr クリップボード 画像 編集 モザイク 矢印",
                "pencil.and.outline",
                ItemPayload::CaptureScreenshot(CaptureKind::Clipboard),
            ),
            (
                "builtin:task-manager",
                "Procs: System Processes (CPU / Memory / Force Quit)",
                "起動中のアプリ・プロセスの CPU/メモリ監視と強制終了 — System Processes (Procs) (⌃⇧⎋)",
                "",
                "procs proc task tasks manager monitor activity cpu memory ram kill force quit process タスクマネージャ リソース 強制終了 プロセス メモリ アクティビティモニタ",
                "gauge.with.dots.needle.67percent",
                ItemPayload::OpenTaskManager,
            ),
            (
                "builtin:script-manager",
                "Jobs: Manage Jobs & Services…",
                "ローカルサーバー・MCP・Cron・One-shot ジョブの作成・起動・ログ・HTTP/MCPテスト管理画面を開く (⌘E)",
                "⌘E",
                "jobs services server mcp cron oneshot manager edit icon logs test http ジョブ サーバー 管理 編集 ログ テスト",
                "wrench.and.screwdriver.fill",
                ItemPayload::OpenScriptManager {
                    focus_id: None,
                    initial_tab: None,
                },
            ),
            (
                "builtin:gateway-settings",
                "MCP Gateway: Clients × Services…",
                "AIクライアント別のMCPサービス許可・アイコン・接続コマンド・Gateway ON/OFFを管理 (⌘G)",
                "⌘G",
                "gateway clients services pairing mcp allowlist profile claude codex cursor antigravity gemini ゲートウェイ クライアント 接続 許可 ペアリング",
                "network",
                ItemPayload::OpenGatewaySettings,
            ),
            (
                "builtin:clipboard-drawer",
                "Clipboard & Shots Drawer",
                "クリップボード履歴と一時スクショ保管庫を開く",
                "⇧⌘V",
                "clipboard history クリップボード 履歴 コピー",
                "doc.on.clipboard.fill",
                ItemPayload::OpenClipboardDrawer,
            ),
            (
                "builtin:featherhub-settings",
                "Settings: FeatherHub Preferences (General / MCP / Clipboard / Permissions)",
                "FeatherHub のマルチタブ設定画面を開く（⌘, または右上の歯車アイコン）",
                "⌘,",
                "settings preferences config gear options hotkeys mcp permissions 設定 歯車 環境設定",
                "gearshape.fill",
                ItemPayload::OpenSettings,
            ),
            (
                "builtin:mcp-settings",
                "MCP & Agent Settings (Serve Toggle / Connect / Privacy)",
                "MCP サーバー ON/OFF・主要エージェントへの接続設定・秘匿フィルタ・監査ログを開く",
                "",
                "mcp agent serve connect claude codex cursor antigravity incognito privacy disk diagnose audit エージェント 連携 プライバシー 秘匿 接続",
                "bolt.horizontal.circle.fill",
                ItemPayload::OpenMcpSettings,
            ),
            (
                "builtin:open-providers",
                "Activity: Open Providers Folder",
                "~/.config/feather-hub/providers を Finder で開く（外部アプリ JSON プロバイダ置き場）",
                "",
                "activity provider protocol json folder agentmixer プロバイダ 連携 フォルダ",
                "dot.radiowaves.left.and.right",
                ItemPayload::OpenProvidersFolder,
            ),
            (
                "builtin:reload-index",
                "FeatherHub: Reload Apps & Jobs",
                "アプリ一覧と登録ジョブ・外部プロバイダを再スキャン",
                "",
                "reload refresh rescan jobs 更新 リロード",
                "arrow.clockwise",
                ItemPayload::ReloadIndex,
            ),
            (
                "builtin:open-config",
                "FeatherHub: Edit Config (Hotkeys, Agent API & Providers)",
                "~/.config/feather-hub/config.json を開く",
                "",
                "config json settings hotkey semantic embedding agent mcp api 設定",
                "slider.horizontal.3",
                ItemPayload::OpenConfigFile,
            ),
        ];
        for (id, title, sub, hint, kw, sym, payload) in builtins {
            docs.push(SearchDoc {
                id: id.to_string(),
                group_idx: grp_commands,
                title: title.to_string(),
                group_meta: "Command".to_string(),
                metadata: kw.to_string(),
                body: sub.to_string(),
                exact_aliases: Vec::new(),
                semantic_key: Some(id.to_string()),
                prior_boost: 100,
                tie_break: format!("2:{}", title.to_lowercase()),
            });
            candidates.push(LauncherCandidate::Builtin {
                id,
                title,
                subtitle: sub,
                shortcut_hint: hint,
                icon_symbol: sym,
                payload,
            });
        }

        // Live Permission status commands (always searchable by `permissions` / `権限` / `accessibility` etc.)
        let ax_ok = crate::window_mgr::is_accessibility_trusted();
        let sr_ok = crate::window_mgr::is_screen_recording_granted();
        let perm_items: [(&str, &str, String, &str, &str, &'static str, &'static str); 3] = [
            (
                "builtin:perm-accessibility",
                "Permissions: Accessibility (Window Snap / Auto-Paste / Scroll)",
                if ax_ok {
                    "✓ Granted — ↩ Open Privacy & Security → Accessibility".to_string()
                } else {
                    "⚠ Not Granted — ↩ Open Privacy & Security → Accessibility".to_string()
                },
                if ax_ok { "✓" } else { "⚠" },
                "permission permissions grant accessibility privacy settings 権限 許可 アクセシビリティ 整列 自動貼付",
                "hand.raised.fill",
                "Privacy_Accessibility",
            ),
            (
                "builtin:perm-screen-recording",
                "Permissions: Screen Recording (Screenshots / Scroll Capture)",
                if sr_ok {
                    "✓ Granted — ↩ Open Privacy & Security → Screen & System Audio Recording".to_string()
                } else {
                    "⚠ Not Granted — ↩ Open Privacy & Security → Screen & System Audio Recording".to_string()
                },
                if sr_ok { "✓" } else { "⚠" },
                "permission permissions grant screen recording capture privacy settings 権限 許可 画面収録 スクショ",
                "rectangle.dashed.badge.record",
                "Privacy_ScreenCapture",
            ),
            (
                "builtin:perm-automation",
                "Permissions: Automation (Browser Tabs — Safari / Chrome / Brave / Arc)",
                "→ Optional — ↩ Open Privacy & Security → Automation".to_string(),
                "→",
                "permission permissions grant automation apple events browser tabs privacy settings 権限 許可 オートメーション タブ",
                "gearshape.2.fill",
                "Privacy_Automation",
            ),
        ];
        for (id, title, sub, hint, kw, sym, pane) in perm_items {
            docs.push(SearchDoc {
                id: id.to_string(),
                group_idx: grp_commands,
                title: title.to_string(),
                group_meta: "Permission".to_string(),
                metadata: kw.to_string(),
                body: sub.clone(),
                exact_aliases: Vec::new(),
                semantic_key: Some(id.to_string()),
                prior_boost: 130,
                tie_break: format!("2:{}", title.to_lowercase()),
            });
            candidates.push(LauncherCandidate::Permission {
                id,
                title,
                subtitle: sub,
                shortcut_hint: hint,
                icon_symbol: sym,
                pane,
            });
        }
    }

    if !docs.is_empty() {
        let index = HybridSearchIndex::build(ScoringPreset::General, groups, docs);
        let dense_boosts = (!ctx.semantic_boosts.is_empty()).then_some(ctx.semantic_boosts);
        let opts = SearchQueryOptions {
            allowed_mask: None,
            dense_boosts,
            limit: index.doc_count(),
            sort_empty_by_prior: false,
        };
        let main_hits = index.search(query, &opts);

        let scored_entries: Vec<(usize, i32, Vec<String>)> = if inline_args_by_doc.is_empty() {
            main_hits
                .into_iter()
                .map(|h| (h.doc_index, h.score, Vec::new()))
                .collect()
        } else {
            let mut by_doc: HashMap<usize, (i32, Vec<String>)> = main_hits
                .into_iter()
                .map(|h| (h.doc_index, (h.score, Vec::new())))
                .collect();

            let mut prefix_scores: HashMap<String, HashMap<usize, i32>> = HashMap::new();
            for (_, prefix) in inline_args_by_doc.values() {
                if !prefix_scores.contains_key(prefix) {
                    let phits = index.search(prefix, &opts);
                    let score_map: HashMap<usize, i32> =
                        phits.into_iter().map(|h| (h.doc_index, h.score)).collect();
                    prefix_scores.insert(prefix.clone(), score_map);
                }
            }

            for (doc_idx, (args, prefix)) in inline_args_by_doc {
                if let Some(ps) = prefix_scores
                    .get(&prefix)
                    .and_then(|m| m.get(&doc_idx))
                    .copied()
                {
                    by_doc
                        .entry(doc_idx)
                        .and_modify(|(sc, existing_args)| {
                            if ps > *sc {
                                *sc = ps;
                            }
                            *existing_args = args.clone();
                        })
                        .or_insert((ps, args));
                } else if let Some((_, existing_args)) = by_doc.get_mut(&doc_idx) {
                    *existing_args = args;
                }
            }

            let mut merged: Vec<(usize, i32, Vec<String>)> = by_doc
                .into_iter()
                .map(|(doc_idx, (score, args))| (doc_idx, score, args))
                .collect();
            merged.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            merged
        };

        let mut dyn_per_pane: HashMap<&str, usize> = HashMap::new();
        let mut dyn_total = 0usize;
        let mut materialized = 0usize;

        for (doc_idx, score, pass_args) in scored_entries {
            if materialized >= 40 {
                break;
            }
            match &candidates[doc_idx] {
                LauncherCandidate::App { app, id } => {
                    out.push(SearchResult {
                        id: id.clone(),
                        title: app.name.clone(),
                        subtitle: app.path.clone(),
                        badge: "App".to_string(),
                        shortcut_hint: String::new(),
                        icon_app_path: Some(app.path.clone()),
                        icon_bundle_id: None,
                        icon_symbol: "app.fill",
                        status: None,
                        state_label: None,
                        score,
                        payload: ItemPayload::App {
                            path: app.path.clone(),
                        },
                    });
                    materialized += 1;
                }
                LauncherCandidate::Window(cmd) => {
                    out.push(SearchResult {
                        id: cmd.id.to_string(),
                        title: cmd.title.to_string(),
                        subtitle: cmd.subtitle.to_string(),
                        badge: "Snap".to_string(),
                        shortcut_hint: cmd.shortcut.to_string(),
                        icon_app_path: None,
                        icon_bundle_id: None,
                        icon_symbol: snap_symbol(cmd.action),
                        status: None,
                        state_label: None,
                        score,
                        payload: ItemPayload::WindowSnap(cmd.action),
                    });
                    materialized += 1;
                }
                LauncherCandidate::SystemSetting(st) => {
                    out.push(SearchResult {
                        id: st.id.to_string(),
                        title: st.title.to_string(),
                        subtitle: st.subtitle.to_string(),
                        badge: "Settings".to_string(),
                        shortcut_hint: String::new(),
                        icon_app_path: None,
                        icon_bundle_id: None,
                        icon_symbol: "gearshape.fill",
                        status: None,
                        state_label: None,
                        score,
                        payload: ItemPayload::SystemSetting {
                            url: st.url.to_string(),
                        },
                    });
                    materialized += 1;
                }
                LauncherCandidate::DynamicSetting(ds) => {
                    if dyn_total >= 18 {
                        continue;
                    }
                    let cnt = dyn_per_pane.entry(ds.pane_id.as_str()).or_insert(0);
                    if *cnt >= 3 {
                        continue;
                    }
                    *cnt += 1;
                    dyn_total += 1;
                    out.push(SearchResult {
                        id: ds.id.clone(),
                        title: ds.title.clone(),
                        subtitle: ds.subtitle.clone(),
                        badge: "Setting".to_string(),
                        shortcut_hint: String::new(),
                        icon_app_path: None,
                        icon_bundle_id: None,
                        icon_symbol: "slider.horizontal.3",
                        status: None,
                        state_label: None,
                        score,
                        payload: ItemPayload::SystemSetting {
                            url: ds.url.clone(),
                        },
                    });
                    materialized += 1;
                }
                LauncherCandidate::Job(job) => {
                    let st = ctx.job_statuses.get(&job.id);
                    out.push(job_to_search_result(job, st, pass_args, score, in_jobs_tab));
                    materialized += 1;
                }
                LauncherCandidate::Clipboard(item) => {
                    out.push(SearchResult {
                        id: item.id.clone(),
                        title: item.single_line_title(),
                        subtitle: format!(
                            "{}{} · {}",
                            if item.pinned { "📌 " } else { "" },
                            if item.source_app.is_empty() {
                                "Clipboard"
                            } else {
                                item.source_app.as_str()
                            },
                            crate::clipboard::format_relative_time(item.copied_at_unix)
                        ),
                        badge: "Clipboard".to_string(),
                        shortcut_hint: "↩ Paste".to_string(),
                        icon_app_path: None,
                        icon_bundle_id: (!item.source_bundle_id.is_empty())
                            .then(|| item.source_bundle_id.clone()),
                        icon_symbol: "doc.on.clipboard.fill",
                        status: None,
                        state_label: None,
                        score,
                        payload: ItemPayload::Clipboard {
                            id: item.id.clone(),
                        },
                    });
                    materialized += 1;
                }
                LauncherCandidate::Builtin {
                    id,
                    title,
                    subtitle,
                    shortcut_hint,
                    icon_symbol,
                    payload,
                } => {
                    out.push(SearchResult {
                        id: (*id).to_string(),
                        title: (*title).to_string(),
                        subtitle: (*subtitle).to_string(),
                        badge: "Command".to_string(),
                        shortcut_hint: (*shortcut_hint).to_string(),
                        icon_app_path: None,
                        icon_bundle_id: None,
                        icon_symbol,
                        status: None,
                        state_label: None,
                        score,
                        payload: payload.clone(),
                    });
                    materialized += 1;
                }
                LauncherCandidate::Permission {
                    id,
                    title,
                    subtitle,
                    shortcut_hint,
                    icon_symbol,
                    pane,
                } => {
                    out.push(SearchResult {
                        id: (*id).to_string(),
                        title: (*title).to_string(),
                        subtitle: subtitle.clone(),
                        badge: "Permission".to_string(),
                        shortcut_hint: (*shortcut_hint).to_string(),
                        icon_app_path: None,
                        icon_bundle_id: None,
                        icon_symbol,
                        status: None,
                        state_label: None,
                        score,
                        payload: ItemPayload::OpenPermissionSettings { pane },
                    });
                    materialized += 1;
                }
            }
        }
    }

    out.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    out.truncate(40);
    out
}

fn build_empty_home(category: FilterCategory, ctx: &SearchContext<'_>) -> Vec<SearchResult> {
    let mut out = Vec::new();
    match category {
        FilterCategory::All => {
            // 1. Urgent / Active Activities first (up to 4 diverse working-set highlights)
            let top_activities = rank_activities(ctx.activities, "", ctx.frecency, 2, 4);
            let mut urgent_acts = Vec::new();
            let mut regular_acts = Vec::new();
            for ra in top_activities {
                if ra.item.state.status == ActivityStatus::Attention {
                    urgent_acts.push(ra);
                } else {
                    regular_acts.push(ra);
                }
            }
            for ra in urgent_acts {
                out.push(ranked_activity_to_result(ra));
            }
            // 2. Top frecency Apps (up to 4)
            let mut apps_ranked: Vec<(&AppEntry, i32)> = ctx
                .apps
                .iter()
                .map(|a| {
                    let id = format!("app:{}", a.path);
                    (a, ctx.frecency.boost(&id))
                })
                .collect();
            apps_ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
            for (app, _) in apps_ranked.into_iter().take(4) {
                out.push(SearchResult {
                    id: format!("app:{}", app.path),
                    title: app.name.clone(),
                    subtitle: app.path.clone(),
                    badge: "App".to_string(),
                    shortcut_hint: String::new(),
                    icon_app_path: Some(app.path.clone()),
                    icon_bundle_id: None,
                    icon_symbol: "app.fill",
                    status: None,
                    state_label: None,
                    score: 100,
                    payload: ItemPayload::App {
                        path: app.path.clone(),
                    },
                });
            }
            // 3. Active & Recent Activities (balanced across Safari / Windows / External Providers)
            for ra in regular_acts {
                out.push(ranked_activity_to_result(ra));
            }
            // 4. Top 3 Window Snap shortcuts (Left / Right / Maximize)
            for cmd in all_snap_commands().iter().take(3) {
                out.push(SearchResult {
                    id: cmd.id.to_string(),
                    title: cmd.title.to_string(),
                    subtitle: cmd.subtitle.to_string(),
                    badge: "Snap".to_string(),
                    shortcut_hint: cmd.shortcut.to_string(),
                    icon_app_path: None,
                    icon_bundle_id: None,
                    icon_symbol: snap_symbol(cmd.action),
                    status: None,
                    state_label: None,
                    score: 80,
                    payload: ItemPayload::WindowSnap(cmd.action),
                });
            }
            // 5. Quick access to Clipboard Drawer + Top Jobs (running servers first, then frecency)
            out.push(SearchResult {
                id: "builtin:clipboard-drawer".to_string(),
                title: "Clipboard & Shots Drawer".to_string(),
                subtitle: format!("{} items saved · Instant paste with ↩ or ⌘1-9", ctx.clipboard_items.len()),
                badge: "Clipboard".to_string(),
                shortcut_hint: "⇧⌘V".to_string(),
                icon_app_path: None,
                icon_bundle_id: None,
                icon_symbol: "doc.on.clipboard.fill",
                status: None,
                state_label: None,
                score: 75,
                payload: ItemPayload::OpenClipboardDrawer,
            });
            let mut home_jobs: Vec<(&JobDef, i32)> = ctx
                .jobs
                .iter()
                .map(|j| {
                    let running = ctx
                        .job_statuses
                        .get(&j.id)
                        .is_some_and(|s| s.state.is_running());
                    let prio = if running { 500 } else { 0 } + ctx.frecency.boost(&j.id);
                    (j, prio)
                })
                .collect();
            home_jobs.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| a.0.title.to_lowercase().cmp(&b.0.title.to_lowercase()))
            });
            for (job, _) in home_jobs.into_iter().take(2) {
                let st = ctx.job_statuses.get(&job.id);
                out.push(job_to_search_result(job, st, Vec::new(), 70, false));
            }
        }
        FilterCategory::Apps => {
            let mut apps_ranked: Vec<(&AppEntry, i32)> = ctx
                .apps
                .iter()
                .map(|a| (a, ctx.frecency.boost(&format!("app:{}", a.path))))
                .collect();
            apps_ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
            for (app, _) in apps_ranked.into_iter().take(30) {
                out.push(SearchResult {
                    id: format!("app:{}", app.path),
                    title: app.name.clone(),
                    subtitle: app.path.clone(),
                    badge: "App".to_string(),
                    shortcut_hint: String::new(),
                    icon_app_path: Some(app.path.clone()),
                    icon_bundle_id: None,
                    icon_symbol: "app.fill",
                    status: None,
                    state_label: None,
                    score: 100,
                    payload: ItemPayload::App {
                        path: app.path.clone(),
                    },
                });
            }
        }
        FilterCategory::Activity => {
            // Working Set dashboard: Attention -> Active -> Recent Idle, capped per provider so one app never floods!
            for ra in rank_activities(
                ctx.activities,
                "",
                ctx.frecency,
                crate::provider::DEFAULT_PER_PROVIDER_CAP,
                30,
            ) {
                out.push(ranked_activity_to_result(ra));
            }
        }
        FilterCategory::Settings => {
            for st in all_system_settings().iter().take(30) {
                out.push(SearchResult {
                    id: st.id.to_string(),
                    title: st.title.to_string(),
                    subtitle: st.subtitle.to_string(),
                    badge: "Settings".to_string(),
                    shortcut_hint: String::new(),
                    icon_app_path: None,
                    icon_bundle_id: None,
                    icon_symbol: "gearshape.fill",
                    status: None,
                    state_label: None,
                    score: 100,
                    payload: ItemPayload::SystemSetting {
                        url: st.url.to_string(),
                    },
                });
            }
        }
        FilterCategory::Window => {
            for cmd in all_snap_commands() {
                out.push(SearchResult {
                    id: cmd.id.to_string(),
                    title: cmd.title.to_string(),
                    subtitle: cmd.subtitle.to_string(),
                    badge: "Snap".to_string(),
                    shortcut_hint: cmd.shortcut.to_string(),
                    icon_app_path: None,
                    icon_bundle_id: None,
                    icon_symbol: snap_symbol(cmd.action),
                    status: None,
                    state_label: None,
                    score: 100,
                    payload: ItemPayload::WindowSnap(cmd.action),
                });
            }
        }
        FilterCategory::Scripts => {
            // Rank running Servers & MCPs at the top, followed by active Crons, stopped Servers/MCPs, then One-Shot jobs
            let mut ranked_jobs: Vec<(&JobDef, i32)> = ctx
                .jobs
                .iter()
                .filter(|job| ctx.job_sub_filter.matches(job.kind))
                .map(|job| {
                    let st = ctx.job_statuses.get(&job.id);
                    let is_running = st.is_some_and(|s| s.state.is_running());
                    let is_failed = st.is_some_and(|s| matches!(s.state, JobRunState::Failed { .. }));
                    let kind_rank = match job.kind {
                        JobKind::Server => {
                            if is_running {
                                400
                            } else if is_failed {
                                240
                            } else {
                                180
                            }
                        }
                        JobKind::Mcp => {
                            if is_running {
                                380
                            } else {
                                170
                            }
                        }
                        JobKind::Cron => {
                            if is_running {
                                360
                            } else if job.cron_enabled {
                                160
                            } else {
                                120
                            }
                        }
                        JobKind::OneShot => {
                            if is_running {
                                350
                            } else {
                                110
                            }
                        }
                    };
                    (job, kind_rank + ctx.frecency.boost(&job.id).min(40))
                })
                .collect();
            ranked_jobs.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| a.0.title.to_lowercase().cmp(&b.0.title.to_lowercase()))
            });

            let has_running = ranked_jobs
                .iter()
                .any(|(j, _)| ctx.job_statuses.get(&j.id).is_some_and(|s| s.state.is_running()));

            let manage_item = SearchResult {
                id: "builtin:script-manager".to_string(),
                title: "Manage Jobs & Services…".to_string(),
                subtitle: "Dev Server・MCP・Cron・One-shot ジョブの作成・ログ・HTTP/MCPテスト管理画面".to_string(),
                badge: "Command".to_string(),
                shortcut_hint: "⌘E".to_string(),
                icon_app_path: None,
                icon_bundle_id: None,
                icon_symbol: "wrench.and.screwdriver.fill",
                status: None,
                state_label: None,
                score: 210,
                payload: ItemPayload::OpenScriptManager {
                    focus_id: None,
                    initial_tab: None,
                },
            };

            let gateway_item = SearchResult {
                id: "builtin:gateway-settings".to_string(),
                title: "MCP Gateway: Clients × Services…".to_string(),
                subtitle: "AIクライアント別のMCPアクセス許可・アイコン・接続コマンドを管理".to_string(),
                badge: "Gateway".to_string(),
                shortcut_hint: "⌘G".to_string(),
                icon_app_path: None,
                icon_bundle_id: None,
                icon_symbol: "network",
                status: None,
                state_label: None,
                score: 205,
                payload: ItemPayload::OpenGatewaySettings,
            };

            if !has_running {
                out.push(manage_item.clone());
                out.push(gateway_item.clone());
            }

            let mut inserted_manage_after_running = !has_running;
            for (job, score) in ranked_jobs {
                let st = ctx.job_statuses.get(&job.id);
                let is_running = st.is_some_and(|s| s.state.is_running());
                if !inserted_manage_after_running && !is_running {
                    out.push(manage_item.clone());
                    out.push(gateway_item.clone());
                    inserted_manage_after_running = true;
                }
                out.push(job_to_search_result(job, st, Vec::new(), score, true));
            }
            if !inserted_manage_after_running {
                out.push(manage_item);
                out.push(gateway_item);
            }
        }
        FilterCategory::Clipboard => {
            for item in ctx.clipboard_items.iter().take(25) {
                out.push(SearchResult {
                    id: item.id.clone(),
                    title: item.single_line_title(),
                    subtitle: format!(
                        "{}{} · {}",
                        if item.pinned { "📌 " } else { "" },
                        if item.source_app.is_empty() {
                            "Clipboard"
                        } else {
                            item.source_app.as_str()
                        },
                        crate::clipboard::format_relative_time(item.copied_at_unix)
                    ),
                    badge: "Clipboard".to_string(),
                    shortcut_hint: "↩ Paste".to_string(),
                    icon_app_path: None,
                    icon_bundle_id: (!item.source_bundle_id.is_empty())
                        .then(|| item.source_bundle_id.clone()),
                    icon_symbol: "doc.on.clipboard.fill",
                    status: None,
                    state_label: None,
                    score: 100,
                    payload: ItemPayload::Clipboard {
                        id: item.id.clone(),
                    },
                });
            }
        }
        FilterCategory::Tasks | FilterCategory::Disk => {}
    }
    out
}

fn snap_symbol(action: SnapAction) -> &'static str {
    match action {
        SnapAction::LeftHalf | SnapAction::LeftTwoThirds | SnapAction::LeftThird => {
            "rectangle.lefthalf.filled"
        }
        SnapAction::RightHalf | SnapAction::RightTwoThirds | SnapAction::RightThird => {
            "rectangle.righthalf.filled"
        }
        SnapAction::TopHalf => "rectangle.tophalf.filled",
        SnapAction::BottomHalf => "rectangle.bottomhalf.filled",
        SnapAction::Maximize => "arrow.up.left.and.arrow.down.right",
        SnapAction::Center | SnapAction::CenterThird => "rectangle.center.inset.filled",
        SnapAction::Restore => "arrow.uturn.backward",
        SnapAction::TopLeft
        | SnapAction::TopRight
        | SnapAction::BottomLeft
        | SnapAction::BottomRight => "square.grid.2x2.fill",
        SnapAction::NextDisplay | SnapAction::PrevDisplay => "display.2",
    }
}

/// Collect static items (`(id, text)`) for optional local semantic embeddings indexing.
pub fn collect_semantic_corpus(apps: &[AppEntry], jobs: &[JobDef]) -> Vec<(String, String)> {
    let mut items = Vec::new();
    for app in apps {
        items.push((
            format!("app:{}", app.path),
            format!("{} {}", app.name, app.keywords),
        ));
    }
    for st in all_system_settings() {
        items.push((
            st.id.to_string(),
            format!("{} {} {}", st.title, st.subtitle, st.keywords),
        ));
    }
    for cmd in all_snap_commands() {
        items.push((
            cmd.id.to_string(),
            format!("{} {} {}", cmd.title, cmd.subtitle, cmd.keywords),
        ));
    }
    for job in jobs {
        items.push((
            job.id.clone(),
            format!(
                "{} {} {} {}",
                job.title,
                job.description,
                job.kind.label(),
                job.command
            ),
        ));
    }
    items
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{
        run_search, ContextSubTab, FilterCategory, ItemPayload, JobSubFilter, SearchContext,
        SystemSubTab, TopDomain,
    };
    use crate::config::FrecencyStore;
    use crate::jobs::{
        GatewayExposeMode, JobDef, JobKind, JobRunState, JobRuntimeStatus, McpTransport,
    };

    #[test]
    fn resolved_tabs_keeps_all_first_and_preserves_custom_order() {
        let saved = vec![
            "Disk".to_string(),
            "All".to_string(),
            "Tasks".to_string(),
            "Disk".to_string(),
            "UnknownTab".to_string(),
            "apps".to_string(),
        ];
        let tabs = FilterCategory::resolved_tabs(&saved);
        assert_eq!(tabs[0], FilterCategory::All);
        assert_eq!(tabs[1], FilterCategory::Disk);
        assert_eq!(tabs[2], FilterCategory::Tasks);
        assert_eq!(tabs[3], FilterCategory::Apps);
        assert_eq!(tabs.len(), FilterCategory::all_tabs().len());
        for &cat in FilterCategory::all_tabs() {
            assert_eq!(tabs.iter().filter(|&&c| c == cat).count(), 1);
        }
    }

    #[test]
    fn legacy_scripts_label_migrates_seamlessly_to_services() {
        assert_eq!(FilterCategory::all_tabs()[0], FilterCategory::All);
        assert_eq!(FilterCategory::all_tabs()[1], FilterCategory::Scripts);
        assert_eq!(FilterCategory::Scripts.label(), "Services");
        assert_eq!(FilterCategory::from_label("Services"), Some(FilterCategory::Scripts));
        assert_eq!(FilterCategory::from_label("services"), Some(FilterCategory::Scripts));
        assert_eq!(FilterCategory::from_label("Jobs"), Some(FilterCategory::Scripts));
        assert_eq!(FilterCategory::from_label("jobs"), Some(FilterCategory::Scripts));
        assert_eq!(FilterCategory::from_label("Scripts"), Some(FilterCategory::Scripts));
        assert_eq!(FilterCategory::from_label("scripts"), Some(FilterCategory::Scripts));

        let saved = vec![
            "Scripts".to_string(),
            "Apps".to_string(),
            "Jobs".to_string(),
            "Services".to_string(),
        ];
        let tabs = FilterCategory::resolved_tabs(&saved);
        assert_eq!(tabs[0], FilterCategory::All);
        assert_eq!(tabs[1], FilterCategory::Scripts);
        assert_eq!(tabs[1].label(), "Services");
        assert_eq!(tabs[2], FilterCategory::Apps);
        assert_eq!(
            tabs.iter().filter(|&&c| c == FilterCategory::Scripts).count(),
            1
        );
    }

    #[test]
    fn tab_cycling_follows_custom_order() {
        let order = vec![
            FilterCategory::All,
            FilterCategory::Disk,
            FilterCategory::Activity,
        ];
        assert_eq!(FilterCategory::All.next_in(&order), FilterCategory::Disk);
        assert_eq!(FilterCategory::Activity.next_in(&order), FilterCategory::All);
        assert_eq!(FilterCategory::All.prev_in(&order), FilterCategory::Activity);
        assert_eq!(FilterCategory::Disk.prev_in(&order), FilterCategory::All);
    }

    #[test]
    fn jobs_tab_ranks_running_servers_first_and_formats_badges_and_inline_args() {
        let mut srv_running = JobDef::new_default(
            JobKind::Server,
            "api-dev".to_string(),
            "API Server".to_string(),
        );
        srv_running.port = Some(3000);
        srv_running.command = "npm run dev".to_string();
        srv_running.cwd = Some("~/app".to_string());

        let mut srv_stopped = JobDef::new_default(
            JobKind::Server,
            "web-dev".to_string(),
            "Web Server".to_string(),
        );
        srv_stopped.port = Some(5173);
        srv_stopped.command = "vite".to_string();

        let mut mcp_stdio = JobDef::new_default(
            JobKind::Mcp,
            "fs-mcp".to_string(),
            "Filesystem MCP".to_string(),
        );
        mcp_stdio.mcp_transport = Some(McpTransport::Stdio);
        mcp_stdio.command = "npx mcp-fs".to_string();

        let mut cron_on = JobDef::new_default(
            JobKind::Cron,
            "backup-cron".to_string(),
            "Nightly Backup".to_string(),
        );
        cron_on.cron_expr = Some("*/5 * * * *".to_string());
        cron_on.cron_enabled = true;

        let mut mcp_http = JobDef::new_default(
            JobKind::Mcp,
            "http-mcp".to_string(),
            "Local HTTP MCP".to_string(),
        );
        mcp_http.mcp_transport = Some(McpTransport::LoopbackHttp);
        mcp_http.port = Some(8080);
        mcp_http.command = "node mcp-http.js".to_string();

        let mut cron_off = JobDef::new_default(
            JobKind::Cron,
            "weekly-clean".to_string(),
            "Weekly Clean".to_string(),
        );
        cron_off.cron_expr = Some("0 9 * * 1".to_string());
        cron_off.cron_enabled = false;

        let mut oneshot = JobDef::new_default(
            JobKind::OneShot,
            "deploy".to_string(),
            "Deploy App".to_string(),
        );
        oneshot.command = "./deploy.sh \"$1\" \"$2\"".to_string();
        oneshot.description = "Deploy to target env".to_string();

        let jobs = vec![
            srv_stopped.clone(),
            oneshot.clone(),
            cron_on.clone(),
            cron_off.clone(),
            mcp_stdio.clone(),
            mcp_http.clone(),
            srv_running.clone(),
        ];

        let mut statuses = HashMap::new();
        statuses.insert(
            srv_running.id.clone(),
            JobRuntimeStatus {
                id: srv_running.id.clone(),
                state: JobRunState::RunningManaged {
                    pid: 4321,
                    pgid: 4321,
                    started_at: 1_700_000_000,
                },
                port_listening: true,
                last_run_at: Some(1_700_000_000),
                last_exit_code: None,
                next_run_at: None,
            },
        );
        statuses.insert(
            cron_on.id.clone(),
            JobRuntimeStatus {
                id: cron_on.id.clone(),
                state: JobRunState::Stopped,
                port_listening: false,
                last_run_at: None,
                last_exit_code: None,
                next_run_at: Some(1_800_000_000),
            },
        );

        let frec = FrecencyStore::default();
        let sem = HashMap::new();
        let ctx = SearchContext {
            apps: &[],
            activities: &[],
            dynamic_settings: &[],
            jobs: &jobs,
            job_statuses: &statuses,
            job_sub_filter: JobSubFilter::All,
            clipboard_items: &[],
            frecency: &frec,
            semantic_boosts: &sem,
        };

        // Empty Jobs tab puts running server at index 0, plus Manage action (no legacy import)
        let home = run_search("", FilterCategory::Scripts, &ctx);
        assert_eq!(home[0].id, "api-dev");
        assert_eq!(home[0].badge, "● :3000");
        assert!(home[0].subtitle.contains("PID 4321"));
        assert!(home.iter().any(|r| r.id == "builtin:script-manager"));
        assert!(!home.iter().any(|r| r.id == "builtin:import-jobs"));

        let stopped_row = home.iter().find(|r| r.id == "web-dev").unwrap();
        assert_eq!(stopped_row.badge, ":5173");

        let mcp_row = home.iter().find(|r| r.id == "fs-mcp").unwrap();
        assert_eq!(mcp_row.badge, "MCP · stdio");

        let mcp_http_row = home.iter().find(|r| r.id == "http-mcp").unwrap();
        assert_eq!(mcp_http_row.badge, "MCP :8080");

        let cron_row = home.iter().find(|r| r.id == "backup-cron").unwrap();
        assert_eq!(cron_row.badge, "Cron ON");
        assert!(cron_row.subtitle.contains("*/5 * * * *"));
        assert!(cron_row.subtitle.contains("Next:"));

        let cron_off_row = home.iter().find(|r| r.id == "weekly-clean").unwrap();
        assert_eq!(cron_off_row.badge, "Cron OFF");

        let oneshot_row = home.iter().find(|r| r.id == "deploy").unwrap();
        assert_eq!(oneshot_row.badge, "One-shot");

        // Inline positional arguments work with both full multi-word title and short token/ID
        let arg_hits = run_search("Deploy App staging prod", FilterCategory::Scripts, &ctx);
        let hit = arg_hits
            .iter()
            .find(|r| r.id == "deploy")
            .expect("deploy inline arg match");
        match &hit.payload {
            ItemPayload::Job { args, .. } => {
                assert_eq!(args, &vec!["staging".to_string(), "prod".to_string()])
            }
            other => panic!("expected ItemPayload::Job, got {other:?}"),
        }

        let short_hits = run_search("deploy staging", FilterCategory::Scripts, &ctx);
        let short_hit = short_hits
            .iter()
            .find(|r| r.id == "deploy")
            .expect("deploy short token arg match");
        match &short_hit.payload {
            ItemPayload::Job { args, .. } => assert_eq!(args, &vec!["staging".to_string()]),
            other => panic!("expected ItemPayload::Job, got {other:?}"),
        }
    }

    #[test]
    fn job_sub_filter_cycles_and_filters_jobs_and_surfaces_gateway_standby() {
        // Cycling forward & backward
        assert_eq!(JobSubFilter::All.next(), JobSubFilter::Server);
        assert_eq!(JobSubFilter::Server.next(), JobSubFilter::Mcp);
        assert_eq!(JobSubFilter::Mcp.next(), JobSubFilter::Cron);
        assert_eq!(JobSubFilter::Cron.next(), JobSubFilter::OneShot);
        assert_eq!(JobSubFilter::OneShot.next(), JobSubFilter::All);

        assert_eq!(JobSubFilter::All.prev(), JobSubFilter::OneShot);
        assert_eq!(JobSubFilter::OneShot.prev(), JobSubFilter::Cron);
        assert_eq!(JobSubFilter::Cron.prev(), JobSubFilter::Mcp);
        assert_eq!(JobSubFilter::Mcp.prev(), JobSubFilter::Server);
        assert_eq!(JobSubFilter::Server.prev(), JobSubFilter::All);

        assert_eq!(
            JobSubFilter::all_tabs()
                .iter()
                .map(|t| t.label())
                .collect::<Vec<_>>(),
            vec!["All", "Server", "MCP", "Cron", "One-shot"]
        );

        assert!(JobSubFilter::All.matches(JobKind::Server));
        assert!(JobSubFilter::Server.matches(JobKind::Server));
        assert!(!JobSubFilter::Server.matches(JobKind::Mcp));
        assert!(JobSubFilter::Mcp.matches(JobKind::Mcp));
        assert!(JobSubFilter::Cron.matches(JobKind::Cron));
        assert!(JobSubFilter::OneShot.matches(JobKind::OneShot));

        let mut srv = JobDef::new_default(JobKind::Server, "srv-1".into(), "Alpha Server".into());
        srv.command = "npm run dev".into();

        let mut mcp_lazy = JobDef::new_default(JobKind::Mcp, "mcp-lazy".into(), "Alpha Lazy MCP".into());
        mcp_lazy.command = "npx mcp-lazy".into();
        mcp_lazy.gateway_expose = GatewayExposeMode::Lazy;
        mcp_lazy.standby = true;

        let mut mcp_direct =
            JobDef::new_default(JobKind::Mcp, "mcp-direct".into(), "Alpha Direct MCP".into());
        mcp_direct.command = "npx mcp-direct".into();
        mcp_direct.gateway_expose = GatewayExposeMode::Direct;
        mcp_direct.standby = false;

        let mut mcp_off = JobDef::new_default(JobKind::Mcp, "mcp-off".into(), "Alpha Plain MCP".into());
        mcp_off.command = "npx mcp-plain".into();

        let mut cron = JobDef::new_default(JobKind::Cron, "cron-1".into(), "Alpha Cron".into());
        cron.command = "echo hi".into();
        cron.cron_expr = Some("*/5 * * * *".into());

        let mut oneshot =
            JobDef::new_default(JobKind::OneShot, "os-1".into(), "Alpha OneShot".into());
        oneshot.command = "echo once".into();

        let jobs = vec![srv, mcp_lazy, mcp_direct, mcp_off, cron, oneshot];
        let statuses = HashMap::new();
        let frec = FrecencyStore::default();
        let sem = HashMap::new();

        let make_ctx = |sub: JobSubFilter| SearchContext {
            apps: &[],
            activities: &[],
            dynamic_settings: &[],
            jobs: &jobs,
            job_statuses: &statuses,
            job_sub_filter: sub,
            clipboard_items: &[],
            frecency: &frec,
            semantic_boosts: &sem,
        };

        let job_ids = |res: &[super::SearchResult]| -> Vec<String> {
            res.iter()
                .filter(|r| matches!(r.payload, ItemPayload::Job { .. }))
                .map(|r| r.id.clone())
                .collect()
        };

        // Empty query filtering across all sub-tabs
        assert_eq!(
            job_ids(&run_search("", FilterCategory::Scripts, &make_ctx(JobSubFilter::All))).len(),
            6
        );
        assert_eq!(
            job_ids(&run_search("", FilterCategory::Scripts, &make_ctx(JobSubFilter::Server))),
            vec!["srv-1"]
        );
        let mcp_home = run_search("", FilterCategory::Scripts, &make_ctx(JobSubFilter::Mcp));
        assert_eq!(job_ids(&mcp_home).len(), 3);
        assert_eq!(
            job_ids(&run_search("", FilterCategory::Scripts, &make_ctx(JobSubFilter::Cron))),
            vec!["cron-1"]
        );
        assert_eq!(
            job_ids(&run_search("", FilterCategory::Scripts, &make_ctx(JobSubFilter::OneShot))),
            vec!["os-1"]
        );

        // Non-empty query respects sub-filter in Jobs tab
        let query_mcp = run_search("Alpha", FilterCategory::Scripts, &make_ctx(JobSubFilter::Mcp));
        assert_eq!(job_ids(&query_mcp).len(), 3);
        assert!(job_ids(&query_mcp).iter().all(|id| id.starts_with("mcp-")));

        let query_srv = run_search(
            "Alpha",
            FilterCategory::Scripts,
            &make_ctx(JobSubFilter::Server),
        );
        assert_eq!(job_ids(&query_srv), vec!["srv-1"]);

        // Gateway & Standby state surfaced cleanly in MCP subtitles
        let lazy_row = mcp_home.iter().find(|r| r.id == "mcp-lazy").unwrap();
        assert!(
            lazy_row.subtitle.contains("GW:Lazy") && lazy_row.subtitle.contains("Standby"),
            "unexpected lazy subtitle: {}",
            lazy_row.subtitle
        );
        let direct_row = mcp_home.iter().find(|r| r.id == "mcp-direct").unwrap();
        assert!(
            direct_row.subtitle.contains("GW:Direct") && !direct_row.subtitle.contains("Standby"),
            "unexpected direct subtitle: {}",
            direct_row.subtitle
        );
        let plain_row = mcp_home.iter().find(|r| r.id == "mcp-off").unwrap();
        assert!(
            !plain_row.subtitle.contains("GW:") && !plain_row.subtitle.contains("Standby"),
            "unexpected plain subtitle: {}",
            plain_row.subtitle
        );

        // All top-level tab ignores job_sub_filter
        let all_tab_hits = run_search("Alpha", FilterCategory::All, &make_ctx(JobSubFilter::Cron));
        assert_eq!(job_ids(&all_tab_hits).len(), 6);
    }

    #[test]
    fn gateway_command_surfaces_in_jobs_tab_and_all_tab_queries() {
        let statuses = HashMap::new();
        let frec = FrecencyStore::default();
        let sem = HashMap::new();
        let ctx = SearchContext {
            apps: &[],
            activities: &[],
            dynamic_settings: &[],
            jobs: &[],
            job_statuses: &statuses,
            job_sub_filter: JobSubFilter::All,
            clipboard_items: &[],
            frecency: &frec,
            semantic_boosts: &sem,
        };

        // Empty Jobs tab surfaces Manage Jobs (⌘E) and MCP Gateway (⌘G) side-by-side
        let jobs_home = run_search("", FilterCategory::Scripts, &ctx);
        assert!(jobs_home.iter().any(|r| r.id == "builtin:script-manager" && r.shortcut_hint == "⌘E"));
        let gw_home = jobs_home
            .iter()
            .find(|r| r.id == "builtin:gateway-settings")
            .expect("gateway command in Jobs empty home");
        assert_eq!(gw_home.shortcut_hint, "⌘G");
        assert!(matches!(gw_home.payload, ItemPayload::OpenGatewaySettings));

        // Searching gateway / clients / pairing / mcp in All tab surfaces OpenGatewaySettings
        for q in ["gateway", "clients", "pairing", "mcp"] {
            let hits = run_search(q, FilterCategory::All, &ctx);
            let gw = hits
                .iter()
                .find(|r| matches!(r.payload, ItemPayload::OpenGatewaySettings))
                .unwrap_or_else(|| panic!("expected OpenGatewaySettings for query '{q}'"));
            assert_eq!(gw.shortcut_hint, "⌘G");
        }
    }

    #[test]
    fn hybrid_launcher_search_unifies_stemming_identifiers_kana_romaji_prefixes_acronyms_typos_and_caps() {
        use crate::apps::AppEntry;
        use crate::clipboard::{ClipboardContent, ClipboardItem};
        use crate::settings::DynamicSettingItem;

        let apps = vec![
            AppEntry {
                name: "Safari".to_string(),
                path: "/Applications/Safari.app".to_string(),
                bundle_id: "com.apple.Safari".to_string(),
                keywords: "browser web".to_string(),
            },
            AppEntry {
                name: "Slack".to_string(),
                path: "/Applications/Slack.app".to_string(),
                bundle_id: "com.tinyspeck.slackmacgap".to_string(),
                keywords: "chat messaging".to_string(),
            },
            AppEntry {
                name: "Visual Studio Code".to_string(),
                path: "/Applications/Visual Studio Code.app".to_string(),
                bundle_id: "com.microsoft.VSCode".to_string(),
                keywords: "editor ide".to_string(),
            },
        ];

        let mut port_job = JobDef::new_default(
            JobKind::Server,
            "port-fwd".to_string(),
            "Port Forwarding".to_string(),
        );
        port_job.port = Some(8080);
        port_job.command = "ssh -L 8080:localhost:8080 dev".to_string();

        let mut dock_job = JobDef::new_default(
            JobKind::OneShot,
            "dock_reset_util".to_string(),
            "dockResetUtility".to_string(),
        );
        dock_job.command = "killall Dock".to_string();

        let mut crm_job = JobDef::new_default(
            JobKind::Mcp,
            "colab-rt".to_string(),
            "Colab Runtime Manager".to_string(),
        );
        crm_job.command = "python colab_mcp.py".to_string();

        let mut copy_ip = JobDef::new_default(
            JobKind::OneShot,
            "copy-local-ip".to_string(),
            "Copy Local IP".to_string(),
        );
        copy_ip.command = "ipconfig getifaddr en0".to_string();

        let jobs = vec![port_job, dock_job, crm_job, copy_ip];

        let clipboard_items = vec![ClipboardItem {
            id: "clip:1".to_string(),
            hash: 1,
            content: ClipboardContent::Text {
                text: "クリップボード共有メモ docker_compose_up".to_string(),
            },
            source_app: "Notes".to_string(),
            source_bundle_id: "com.apple.Notes".to_string(),
            copied_at_unix: 1_750_000_000,
            pinned: true,
        }];

        // 5 dynamic items in the same pane to verify max-3-per-pane cap
        let dynamic_settings: Vec<DynamicSettingItem> = (0..5)
            .map(|i| DynamicSettingItem {
                id: format!("dynsys:com.apple.Dock-Settings:item-{i}"),
                title: format!("Dock Option {i}"),
                subtitle: "Desktop & Dock · System Settings".to_string(),
                pane_id: "com.apple.Dock-Settings".to_string(),
                url: "x-apple.systempreferences:com.apple.Dock-Settings".to_string(),
                keywords: "dock desktop settings 設定".to_string(),
            })
            .collect();

        let statuses = HashMap::new();
        let mut frec = FrecencyStore::default();
        // Give Slack high frecency; direct prefix "sa" must still rank Safari #1!
        for _ in 0..10 {
            frec.record("app:/Applications/Slack.app");
        }
        let empty_sem = HashMap::new();
        let ctx = SearchContext {
            apps: &apps,
            activities: &[],
            dynamic_settings: &dynamic_settings,
            jobs: &jobs,
            job_statuses: &statuses,
            job_sub_filter: JobSubFilter::All,
            clipboard_items: &clipboard_items,
            frecency: &frec,
            semantic_boosts: &empty_sem,
        };

        // 1. Inline math calculator stays pinned at #1 (score 10_000)
        let calc = run_search("12 * 8 + 4", FilterCategory::All, &ctx);
        assert_eq!(calc[0].badge, "Calc");
        assert_eq!(calc[0].title, "100");
        assert_eq!(calc[0].score, 10_000);

        // 2. English stemming: "ports" -> "Port Forwarding"
        let ports = run_search("ports", FilterCategory::All, &ctx);
        assert_eq!(ports[0].id, "port-fwd");

        // 3. camelCase & snake_case: "dock reset" and "dockReset" -> dock_reset_util
        let dr1 = run_search("dock reset", FilterCategory::Scripts, &ctx);
        assert_eq!(dr1[0].id, "dock_reset_util");
        let dr2 = run_search("dockReset", FilterCategory::Scripts, &ctx);
        assert_eq!(dr2[0].id, "dock_reset_util");

        // 4. Japanese Hiragana / Romaji / Katakana -> Clipboard / Drawer items
        for q in ["くりっぷ", "kurippu", "クリップボード"] {
            let jp = run_search(q, FilterCategory::All, &ctx);
            assert!(
                jp.iter().any(|r| r.id == "clip:1" || r.id == "builtin:clipboard-drawer"),
                "expected Japanese/Romaji query '{q}' to find clipboard item/drawer"
            );
        }

        // 5. Short prefix: "sa" -> Safari beats high-frecency Slack
        let sa = run_search("sa", FilterCategory::Apps, &ctx);
        assert_eq!(sa[0].title, "Safari");

        // 6. Acronym: "crm" -> Colab Runtime Manager
        let crm = run_search("crm", FilterCategory::All, &ctx);
        assert_eq!(crm[0].id, "colab-rt");

        // 7. Typo tolerance: "dockr" -> matches docker_compose_up in Clipboard
        let typo = run_search("dockr", FilterCategory::Clipboard, &ctx);
        assert_eq!(typo[0].id, "clip:1");

        // 8. Inline positional args by job.id: "copy-local-ip extra"
        let ip_args = run_search("copy-local-ip extra", FilterCategory::All, &ctx);
        let ip_hit = ip_args
            .iter()
            .find(|r| r.id == "copy-local-ip")
            .expect("copy-local-ip inline args hit");
        match &ip_hit.payload {
            ItemPayload::Job { args, .. } => assert_eq!(args, &vec!["extra".to_string()]),
            other => panic!("expected Job payload, got {other:?}"),
        }

        // 9. Dynamic Settings per-pane cap (max 3 per pane)
        let dyn_res = run_search("Dock Option", FilterCategory::Settings, &ctx);
        let dyn_count = dyn_res
            .iter()
            .filter(|r| r.id.starts_with("dynsys:com.apple.Dock-Settings:"))
            .count();
        assert_eq!(dyn_count, 3, "dynamic settings must cap at 3 per pane");

        // 10. Dense semantic channel fuses cleanly via ctx.semantic_boosts
        let mut sem = HashMap::new();
        sem.insert("app:/Applications/Visual Studio Code.app".to_string(), 650);
        let sem_ctx = SearchContext {
            semantic_boosts: &sem,
            ..ctx
        };
        let dense_only = run_search("completely unrelated semantic probe", FilterCategory::Apps, &sem_ctx);
        assert_eq!(dense_only[0].title, "Visual Studio Code");

        // 11. All-tab Activity blending, quick prefixes (`cb `, `@waiting`), and `app:` autocomplete pinning
        use crate::provider::{
            ActivityAction, ActivityIcon, ActivityItem, ActivityState, ActivityStatus,
            AgentVisibility,
        };
        let activities = vec![
            ActivityItem {
                id: "tab:safari:1:1".into(),
                provider_id: "browser-tabs".into(),
                provider_prefix: "tab".into(),
                title: "Pull Request #99 — FeatherHub".into(),
                subtitle: "https://github.com/example/feather-hub/pull/99".into(),
                keywords: vec!["safari".into(), "tab".into()],
                badge: "Safari".into(),
                icon: ActivityIcon::default(),
                state: ActivityState {
                    status: ActivityStatus::Active,
                    label: Some("Active Tab".into()),
                    active: true,
                    updated_at: Some(1_750_000_000),
                },
                action: ActivityAction::FocusBrowserTab {
                    browser: "safari".into(),
                    window_index: 1,
                    tab_index: 1,
                },
                copy_text: None,
                updated_at: 1_750_000_000,
                agent_visibility: AgentVisibility::Default,
            },
            ActivityItem {
                id: "agentmixer:ask-1".into(),
                provider_id: "agentmixer".into(),
                provider_prefix: "amx".into(),
                title: "Approve release checklist".into(),
                subtitle: "feat/release".into(),
                keywords: vec!["amx".into(), "release".into()],
                badge: "AgentMixer".into(),
                icon: ActivityIcon::default(),
                state: ActivityState {
                    status: ActivityStatus::Attention,
                    label: Some("Needs Input".into()),
                    active: true,
                    updated_at: Some(1_750_000_000),
                },
                action: ActivityAction::Copy {
                    text: "ask-1".into(),
                },
                copy_text: None,
                updated_at: 1_750_000_000,
                agent_visibility: AgentVisibility::Default,
            },
        ];
        let act_ctx = SearchContext {
            activities: &activities,
            ..ctx
        };

        // Exact App "Safari" ranks above Safari browser tab in All tab while both blend cleanly
        let safari_all = run_search("safari", FilterCategory::All, &act_ctx);
        assert_eq!(safari_all[0].title, "Safari");
        assert_eq!(safari_all[0].badge, "App");
        assert!(safari_all.iter().any(|r| r.id == "tab:safari:1:1"));

        // `app:` autocomplete stays pinned at #1 (score 9_000) above Activity matches
        let app_sug = run_search("app:saf", FilterCategory::All, &act_ctx);
        assert_eq!(app_sug[0].id, "suggest:app:safari");
        assert_eq!(app_sug[0].score, 9_000);

        // Quick prefixes `cb ` and `@waiting` work seamlessly from All tab
        let cb_quick = run_search("cb dockr", FilterCategory::All, &act_ctx);
        assert_eq!(cb_quick[0].id, "clip:1");
        let waiting_quick = run_search("@waiting", FilterCategory::All, &act_ctx);
        assert_eq!(waiting_quick.len(), 1);
        assert_eq!(waiting_quick[0].id, "agentmixer:ask-1");
    }

    #[test]
    fn top_domain_labels_aliases_and_legacy_tab_order_migration() {
        assert_eq!(
            TopDomain::all_domains(),
            &[
                TopDomain::All,
                TopDomain::Services,
                TopDomain::Context,
                TopDomain::System,
            ]
        );
        assert_eq!(TopDomain::All.label(), "All");
        assert_eq!(TopDomain::Services.label(), "Services");
        assert_eq!(TopDomain::Context.label(), "Context");
        assert_eq!(TopDomain::System.label(), "System");

        // All current & legacy alias mappings
        assert_eq!(TopDomain::from_label("All"), Some(TopDomain::All));
        for s in ["services", "Services", "jobs", "Scripts"] {
            assert_eq!(TopDomain::from_label(s), Some(TopDomain::Services), "alias {s}");
        }
        for s in ["context", "Activity", "clipboard", "Shots"] {
            assert_eq!(TopDomain::from_label(s), Some(TopDomain::Context), "alias {s}");
        }
        for s in [
            "system", "procs", "Tasks", "Disk", "Apps", "Window", "Settings",
        ] {
            assert_eq!(TopDomain::from_label(s), Some(TopDomain::System), "alias {s}");
        }
        assert_eq!(TopDomain::from_label("unknown-tab"), None);

        // Transparently migrates legacy 9-tab `cfg.tab_order` without duplicates, keeping All first
        let legacy_saved = vec![
            "Disk".to_string(),
            "All".to_string(),
            "Tasks".to_string(),
            "Activity".to_string(),
            "Clipboard".to_string(),
            "Scripts".to_string(),
            "Apps".to_string(),
            "Unknown".to_string(),
        ];
        assert_eq!(
            TopDomain::resolved_domains(&legacy_saved),
            vec![
                TopDomain::All,
                TopDomain::System,
                TopDomain::Context,
                TopDomain::Services,
            ]
        );
        assert_eq!(
            TopDomain::resolved_domains(&[]),
            TopDomain::all_domains().to_vec()
        );

        // Cycling honors custom domain order
        let custom = vec![
            TopDomain::All,
            TopDomain::System,
            TopDomain::Context,
            TopDomain::Services,
        ];
        assert_eq!(TopDomain::All.next_in(&custom), TopDomain::System);
        assert_eq!(TopDomain::Services.next_in(&custom), TopDomain::All);
        assert_eq!(TopDomain::All.prev_in(&custom), TopDomain::Services);
        assert_eq!(TopDomain::System.prev_in(&custom), TopDomain::All);

        // FilterCategory -> TopDomain mapping
        assert_eq!(FilterCategory::All.top_domain(), TopDomain::All);
        assert_eq!(FilterCategory::Scripts.top_domain(), TopDomain::Services);
        assert_eq!(FilterCategory::Activity.top_domain(), TopDomain::Context);
        assert_eq!(FilterCategory::Clipboard.top_domain(), TopDomain::Context);
        for cat in [
            FilterCategory::Tasks,
            FilterCategory::Disk,
            FilterCategory::Apps,
            FilterCategory::Window,
            FilterCategory::Settings,
        ] {
            assert_eq!(cat.top_domain(), TopDomain::System);
        }
    }

    #[test]
    fn context_and_system_subtabs_and_procs_label_aliases() {
        // Procs label & legacy Tasks alias
        assert_eq!(FilterCategory::Tasks.label(), "Procs");
        assert_eq!(FilterCategory::from_label("Procs"), Some(FilterCategory::Tasks));
        assert_eq!(FilterCategory::from_label("procs"), Some(FilterCategory::Tasks));
        assert_eq!(FilterCategory::from_label("Tasks"), Some(FilterCategory::Tasks));
        assert_eq!(FilterCategory::from_label("tasks"), Some(FilterCategory::Tasks));

        // ContextSubTab
        assert_eq!(ContextSubTab::default(), ContextSubTab::Activity);
        assert_eq!(
            ContextSubTab::all_tabs()
                .iter()
                .map(|t| t.label())
                .collect::<Vec<_>>(),
            vec!["Activity", "Clipboard", "Shots"]
        );
        assert_eq!(ContextSubTab::Activity.next(), ContextSubTab::Clipboard);
        assert_eq!(ContextSubTab::Clipboard.next(), ContextSubTab::Shots);
        assert_eq!(ContextSubTab::Shots.next(), ContextSubTab::Activity);
        assert_eq!(ContextSubTab::Activity.prev(), ContextSubTab::Shots);
        assert_eq!(ContextSubTab::Shots.prev(), ContextSubTab::Clipboard);
        for &sub in ContextSubTab::all_tabs() {
            assert_eq!(ContextSubTab::from_tag(sub.tag()), sub);
        }

        // SystemSubTab
        assert_eq!(SystemSubTab::default(), SystemSubTab::Procs);
        assert_eq!(
            SystemSubTab::all_tabs()
                .iter()
                .map(|t| t.label())
                .collect::<Vec<_>>(),
            vec!["Procs", "Disk", "Apps", "Window", "Settings"]
        );
        assert_eq!(SystemSubTab::Procs.next(), SystemSubTab::Disk);
        assert_eq!(SystemSubTab::Settings.next(), SystemSubTab::Procs);
        assert_eq!(SystemSubTab::Procs.prev(), SystemSubTab::Settings);
        for &sub in SystemSubTab::all_tabs() {
            assert_eq!(SystemSubTab::from_tag(sub.tag()), sub);
            assert_eq!(SystemSubTab::from_category(sub.to_category()), Some(sub));
        }
        assert_eq!(SystemSubTab::from_category(FilterCategory::All), None);
        assert_eq!(SystemSubTab::from_category(FilterCategory::Activity), None);

        // Searching legacy "task" and new "procs" both surface the Procs built-in
        let statuses = HashMap::new();
        let frec = FrecencyStore::default();
        let sem = HashMap::new();
        let ctx = SearchContext {
            apps: &[],
            activities: &[],
            dynamic_settings: &[],
            jobs: &[],
            job_statuses: &statuses,
            job_sub_filter: JobSubFilter::All,
            clipboard_items: &[],
            frecency: &frec,
            semantic_boosts: &sem,
        };
        for q in ["task", "procs"] {
            let hits = run_search(q, FilterCategory::All, &ctx);
            let hit = hits
                .iter()
                .find(|r| r.id == "builtin:task-manager")
                .unwrap_or_else(|| panic!("expected builtin:task-manager hit for '{q}'"));
            assert!(hit.title.contains("Procs"), "unexpected title: {}", hit.title);
        }
    }
}
