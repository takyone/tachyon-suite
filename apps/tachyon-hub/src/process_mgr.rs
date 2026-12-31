use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication,
    NSWorkspace,
};

// === macOS Mach / libproc / sysctl FFI (documented system APIs, zero polling when closed) ===
const RUSAGE_INFO_V4: i32 = 4;
const HOST_VM_INFO64: i32 = 4;
const HOST_CPU_LOAD_INFO: i32 = 3;
const HOST_VM_INFO64_COUNT: u32 = 38;
const HOST_CPU_LOAD_INFO_COUNT: u32 = 4;

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct RUsageInfoV4 {
    ri_uuid: [u8; 16],
    ri_user_time: u64,
    ri_system_time: u64,
    ri_pkg_idle_wkups: u64,
    ri_interrupt_wkups: u64,
    ri_pageins: u64,
    ri_wired_size: u64,
    ri_resident_size: u64,
    ri_phys_footprint: u64,
    ri_proc_start_abstime: u64,
    ri_proc_exit_abstime: u64,
    ri_child_user_time: u64,
    ri_child_system_time: u64,
    ri_child_pkg_idle_wkups: u64,
    ri_child_interrupt_wkups: u64,
    ri_child_pageins: u64,
    ri_child_elapsed_abstime: u64,
    ri_diskio_bytesread: u64,
    ri_diskio_byteswritten: u64,
    ri_cpu_time_qos_default: u64,
    ri_cpu_time_qos_maintenance: u64,
    ri_cpu_time_qos_background: u64,
    ri_cpu_time_qos_utility: u64,
    ri_cpu_time_qos_legacy: u64,
    ri_cpu_time_qos_user_initiated: u64,
    ri_cpu_time_qos_user_interactive: u64,
    ri_billed_system_time: u64,
    ri_serviced_system_time: u64,
    ri_logical_writes: u64,
    ri_lifetime_max_phys_footprint: u64,
    ri_instructions: u64,
    ri_cycles: u64,
    ri_billed_energy: u64,
    ri_serviced_energy: u64,
    ri_interval_max_phys_footprint: u64,
    ri_runnable_time: u64,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct HostCpuLoadInfoData {
    cpu_ticks: [u32; 4], // USER, SYSTEM, IDLE, NICE
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct VmStatistics64Data {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
}

#[link(name = "System", kind = "dylib")]
unsafe extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut c_void) -> i32;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
    fn mach_host_self() -> u32;
    fn host_statistics(
        host_priv: u32,
        flavor: i32,
        host_info_out: *mut i32,
        host_info_out_cnt: *mut u32,
    ) -> i32;
    fn host_statistics64(
        host_priv: u32,
        flavor: i32,
        host_info_out: *mut i32,
        host_info_out_cnt: *mut u32,
    ) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskSortBy {
    Memory,
    Cpu,
    Name,
}

impl TaskSortBy {
    pub fn next(self) -> Self {
        match self {
            TaskSortBy::Memory => TaskSortBy::Cpu,
            TaskSortBy::Cpu => TaskSortBy::Name,
            TaskSortBy::Name => TaskSortBy::Memory,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TaskSortBy::Memory => "Mem ↓",
            TaskSortBy::Cpu => "CPU ↓",
            TaskSortBy::Name => "Name",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskViewMode {
    Apps,
    AllProcesses,
}

impl TaskViewMode {
    pub fn toggle(self) -> Self {
        match self {
            TaskViewMode::Apps => TaskViewMode::AllProcesses,
            TaskViewMode::AllProcesses => TaskViewMode::Apps,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TaskViewMode::Apps => "Apps",
            TaskViewMode::AllProcesses => "All Procs",
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CpuTicksSample {
    pub user: u32,
    pub system: u32,
    pub idle: u32,
    pub nice: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemSummary {
    pub cpu_percent: f64,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub mem_percent: f64,
    pub process_count: usize,
}

#[derive(Debug, Clone)]
pub struct WorkspaceAppSeed {
    pub pid: i32,
    pub name: String,
    pub bundle_id: String,
    pub bundle_path: String,
    pub is_regular: bool,
    pub is_accessory: bool,
}

#[derive(Debug, Clone)]
pub struct TaskEntry {
    pub pid: i32,
    pub name: String,
    pub subtitle: String,
    pub bundle_id: String,
    pub app_path: Option<String>,
    pub cpu_percent: f64,
    pub memory_bytes: u64,
    pub child_pids: Vec<i32>,
    pub is_gui_app: bool,
    pub is_menu_bar_app: bool,
    pub can_terminate: bool,
}

#[derive(Debug, Clone)]
pub struct TaskSnapshot {
    pub summary: SystemSummary,
    pub app_entries: Vec<TaskEntry>,
    pub proc_entries: Vec<TaskEntry>,
    pub cpu_ticks: CpuTicksSample,
    pub proc_cpu_ns: HashMap<i32, u64>,
    pub sampled_at: Instant,
}

#[derive(Debug, Clone)]
pub struct PrevSampleState {
    pub cpu_ticks: CpuTicksSample,
    pub proc_cpu_ns: HashMap<i32, u64>,
    pub sampled_at: Instant,
}

struct RawProc {
    pid: i32,
    ppid: i32,
    uid: u32,
    ps_cpu: f64,
    rss_bytes: u64,
    mem_bytes: u64,
    cpu_ns: Option<u64>,
    comm: String,
    short_name: String,
}

/// Capture lightweight metadata of currently running `NSRunningApplication` instances on main thread.
pub fn collect_workspace_app_seeds() -> Vec<WorkspaceAppSeed> {
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    let mut out = Vec::with_capacity(apps.len());
    for app in apps.iter() {
        let pid = app.processIdentifier();
        if pid <= 0 {
            continue;
        }
        let policy = app.activationPolicy();
        let is_regular = policy == NSApplicationActivationPolicy::Regular;
        let is_accessory = policy == NSApplicationActivationPolicy::Accessory;
        let name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let bundle_id = app
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let bundle_path = app
            .bundleURL()
            .and_then(|u| u.path())
            .map(|p| p.to_string())
            .unwrap_or_default();
        if name.is_empty() && bundle_id.is_empty() {
            continue;
        }
        out.push(WorkspaceAppSeed {
            pid,
            name,
            bundle_id,
            bundle_path,
            is_regular,
            is_accessory,
        });
    }
    out
}

fn timebase_to_ns_ratio() -> (u64, u64) {
    let mut tb = MachTimebaseInfo { numer: 1, denom: 1 };
    unsafe {
        mach_timebase_info(&mut tb);
    }
    (tb.numer.max(1) as u64, tb.denom.max(1) as u64)
}

fn read_cpu_ticks() -> CpuTicksSample {
    let mut info = HostCpuLoadInfoData::default();
    let mut count = HOST_CPU_LOAD_INFO_COUNT;
    let kr = unsafe {
        host_statistics(
            mach_host_self(),
            HOST_CPU_LOAD_INFO,
            &mut info as *mut HostCpuLoadInfoData as *mut i32,
            &mut count,
        )
    };
    if kr == 0 {
        CpuTicksSample {
            user: info.cpu_ticks[0],
            system: info.cpu_ticks[1],
            idle: info.cpu_ticks[2],
            nice: info.cpu_ticks[3],
        }
    } else {
        CpuTicksSample::default()
    }
}

fn read_system_memory() -> (u64, u64) {
    let mut total_mem: u64 = 0;
    let mut sz = std::mem::size_of::<u64>();
    let mut mib = [libc::CTL_HW, libc::HW_MEMSIZE];
    unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            &mut total_mem as *mut u64 as *mut c_void,
            &mut sz,
            std::ptr::null_mut(),
            0,
        );
    }

    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
    let mut vm = VmStatistics64Data::default();
    let mut count = HOST_VM_INFO64_COUNT;
    let kr = unsafe {
        host_statistics64(
            mach_host_self(),
            HOST_VM_INFO64,
            &mut vm as *mut VmStatistics64Data as *mut i32,
            &mut count,
        )
    };
    if kr != 0 || total_mem == 0 {
        return (0, total_mem);
    }

    // Matches Activity Monitor's "Memory Used": App Memory (internal - purgeable) + Wired + Compressed
    let app_pages = (vm.internal_page_count as u64).saturating_sub(vm.purgeable_count as u64);
    let wired_pages = vm.wire_count as u64;
    let compressed_pages = vm.compressor_page_count as u64;
    let used = (app_pages + wired_pages + compressed_pages).saturating_mul(page_size);
    (used.min(total_mem), total_mem)
}

fn compute_cpu_percent(prev: Option<CpuTicksSample>, cur: CpuTicksSample, fallback: f64) -> f64 {
    let Some(p) = prev else {
        return fallback.clamp(0.0, 100.0);
    };
    let du = cur.user.wrapping_sub(p.user) as u64;
    let ds = cur.system.wrapping_sub(p.system) as u64;
    let di = cur.idle.wrapping_sub(p.idle) as u64;
    let dn = cur.nice.wrapping_sub(p.nice) as u64;
    let total = du + ds + di + dn;
    if total == 0 {
        return fallback.clamp(0.0, 100.0);
    }
    (((du + ds + dn) as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
}

fn logical_cpu_count() -> f64 {
    let n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    if n > 0 {
        n as f64
    } else {
        8.0
    }
}

fn read_all_raw_procs() -> Vec<RawProc> {
    let Ok(out) = Command::new("/bin/ps")
        .args(["-Ao", "pid=,ppid=,uid=,%cpu=,rss=,comm="])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }

    let (numer, denom) = timebase_to_ns_ratio();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut procs = Vec::with_capacity(512);

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        let Some(ppid) = parts.next().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        let Some(uid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let ps_cpu = parts
            .next()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        let rss_kb = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let comm = parts.collect::<Vec<_>>().join(" ");
        if pid <= 0 || comm.is_empty() {
            continue;
        }

        let rss_bytes = rss_kb.saturating_mul(1024);
        let mut ru = RUsageInfoV4::default();
        let rc = unsafe {
            proc_pid_rusage(
                pid,
                RUSAGE_INFO_V4,
                &mut ru as *mut RUsageInfoV4 as *mut c_void,
            )
        };
        let (mem_bytes, cpu_ns) = if rc == 0 {
            let fp = if ru.ri_phys_footprint > 0 {
                ru.ri_phys_footprint
            } else if ru.ri_resident_size > 0 {
                ru.ri_resident_size
            } else {
                rss_bytes
            };
            let raw_ticks = ru.ri_user_time.saturating_add(ru.ri_system_time);
            let ns = ((raw_ticks as u128 * numer as u128) / denom as u128) as u64;
            (fp, Some(ns))
        } else {
            (rss_bytes, None)
        };

        let short_name = Path::new(&comm)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&comm)
            .to_string();

        procs.push(RawProc {
            pid,
            ppid,
            uid,
            ps_cpu,
            rss_bytes,
            mem_bytes,
            cpu_ns,
            comm,
            short_name,
        });
    }
    procs
}

fn app_bundle_root(path: &str) -> Option<&str> {
    let idx = path.find(".app/")?;
    Some(&path[..idx + 4])
}

/// Take a fast, Activity Monitor-accurate snapshot of system CPU/RAM, grouped running apps,
/// and individual processes. Runs on a background thread (typically 8–18 ms).
pub fn collect_task_snapshot(
    workspace_apps: &[WorkspaceAppSeed],
    prev: Option<&PrevSampleState>,
) -> TaskSnapshot {
    let now = Instant::now();
    let cur_ticks = read_cpu_ticks();
    let (mem_used, mem_total) = read_system_memory();
    let raw_procs = read_all_raw_procs();
    let my_uid = unsafe { libc::getuid() };
    let self_pid = std::process::id() as i32;

    let elapsed_ns = prev
        .map(|p| now.saturating_duration_since(p.sampled_at).as_nanos() as f64)
        .filter(|&ns| ns >= 200_000_000.0);

    // Build pid -> ppid map and effective per-process CPU% map
    let mut ppid_map: HashMap<i32, i32> = HashMap::with_capacity(raw_procs.len());
    let mut proc_cpu_ns: HashMap<i32, u64> = HashMap::with_capacity(raw_procs.len());
    let mut proc_cpu_pct: HashMap<i32, f64> = HashMap::with_capacity(raw_procs.len());

    let mut total_ps_cpu = 0.0f64;
    for p in &raw_procs {
        ppid_map.insert(p.pid, p.ppid);
        total_ps_cpu += p.ps_cpu;
        let pct = match (p.cpu_ns, elapsed_ns, prev.and_then(|st| st.proc_cpu_ns.get(&p.pid))) {
            (Some(cur_ns), Some(dt_ns), Some(&prev_ns)) if cur_ns >= prev_ns => {
                proc_cpu_ns.insert(p.pid, cur_ns);
                ((cur_ns - prev_ns) as f64 / dt_ns) * 100.0
            }
            (Some(cur_ns), _, _) => {
                proc_cpu_ns.insert(p.pid, cur_ns);
                p.ps_cpu
            }
            _ => p.ps_cpu,
        };
        proc_cpu_pct.insert(p.pid, pct);
    }

    let fallback_sys_cpu = (total_ps_cpu / logical_cpu_count()).clamp(0.0, 100.0);
    let sys_cpu = compute_cpu_percent(prev.map(|p| p.cpu_ticks), cur_ticks, fallback_sys_cpu);

    // Index all workspace apps (both top-level Regular/Accessory apps and helper Prohibited entries)
    let mut ws_by_pid: HashMap<i32, &WorkspaceAppSeed> = HashMap::new();
    let mut top_apps_by_pid: HashMap<i32, &WorkspaceAppSeed> = HashMap::new();
    let mut top_apps_by_bundle_path: HashMap<String, i32> = HashMap::new();
    let mut safari_pid: Option<i32> = None;

    for a in workspace_apps {
        ws_by_pid.insert(a.pid, a);
        if a.is_regular || a.is_accessory {
            top_apps_by_pid.insert(a.pid, a);
            if !a.bundle_path.is_empty() {
                top_apps_by_bundle_path.insert(a.bundle_path.clone(), a.pid);
            }
            if a.bundle_id == "com.apple.Safari" {
                safari_pid = Some(a.pid);
            }
        }
    }

    // Build top-level App buckets and attribute child/helper/WebKit processes to their owning app
    struct AppAccum {
        seed: WorkspaceAppSeed,
        cpu: f64,
        mem: u64,
        child_pids: Vec<i32>,
    }

    let mut buckets: HashMap<i32, AppAccum> = HashMap::new();
    for (&pid, &seed) in &top_apps_by_pid {
        buckets.insert(
            pid,
            AppAccum {
                seed: seed.clone(),
                cpu: 0.0,
                mem: 0,
                child_pids: Vec::new(),
            },
        );
    }

    let mut attributed_pids: HashSet<i32> = HashSet::new();
    for p in &raw_procs {
        let cpu = *proc_cpu_pct.get(&p.pid).unwrap_or(&p.ps_cpu);
        let mut owner_pid: Option<i32> = None;

        if top_apps_by_pid.contains_key(&p.pid) {
            owner_pid = Some(p.pid);
        }

        // 1. Walk ppid chain up to 6 hops to catch Electron/Chromium/Java/Helper children
        if owner_pid.is_none() {
            let mut cur = p.ppid;
            for _ in 0..6 {
                if cur <= 1 {
                    break;
                }
                if top_apps_by_pid.contains_key(&cur) {
                    owner_pid = Some(cur);
                    break;
                }
                match ppid_map.get(&cur).copied() {
                    Some(next) if next != cur => cur = next,
                    _ => break,
                }
            }
        }

        // 2. Match `.app` bundle path prefix (catches launchd-spawned XPCServices inside the app bundle)
        if owner_pid.is_none() {
            if let Some(root) = app_bundle_root(&p.comm) {
                if let Some(&ap) = top_apps_by_bundle_path.get(root) {
                    owner_pid = Some(ap);
                }
            }
        }

        // 3. Attribute Safari WebKit XPC helpers (`Safariのウェブコンテンツ`, `Safari Graphics and Media`, etc.)
        if owner_pid.is_none() {
            if let Some(spid) = safari_pid {
                if let Some(ws) = ws_by_pid.get(&p.pid) {
                    let low_name = ws.name.to_lowercase();
                    if (ws.bundle_id.starts_with("com.apple.WebKit.")
                        || ws.bundle_id.starts_with("com.apple.Safari."))
                        && low_name.contains("safari")
                    {
                        owner_pid = Some(spid);
                    }
                }
            }
        }

        if let Some(opid) = owner_pid {
            if let Some(acc) = buckets.get_mut(&opid) {
                acc.cpu += cpu;
                acc.mem = acc.mem.saturating_add(p.mem_bytes);
                if p.pid != opid {
                    acc.child_pids.push(p.pid);
                }
                attributed_pids.insert(p.pid);
            }
        }
    }

    // Build App Entries list
    let mut app_entries: Vec<TaskEntry> = Vec::with_capacity(buckets.len() + 16);
    for (pid, acc) in buckets {
        // Skip dead/zero-memory zombie entries unless they are active regular GUI apps
        if acc.mem == 0 && !acc.seed.is_regular {
            continue;
        }
        let kind_lbl = if acc.seed.is_regular {
            "App"
        } else {
            "Menu Bar"
        };
        let proc_cnt = 1 + acc.child_pids.len();
        let subtitle = if proc_cnt > 1 {
            format!("{kind_lbl} · PID {pid} · {proc_cnt} procs")
        } else {
            format!("{kind_lbl} · PID {pid}")
        };
        let can_terminate = is_safe_to_terminate(pid, self_pid, my_uid, my_uid, &acc.seed.name);
        app_entries.push(TaskEntry {
            pid,
            name: if acc.seed.name.is_empty() {
                acc.seed.bundle_id.clone()
            } else {
                acc.seed.name.clone()
            },
            subtitle,
            bundle_id: acc.seed.bundle_id.clone(),
            app_path: (!acc.seed.bundle_path.is_empty()).then_some(acc.seed.bundle_path),
            cpu_percent: acc.cpu,
            memory_bytes: acc.mem,
            child_pids: acc.child_pids,
            is_gui_app: acc.seed.is_regular,
            is_menu_bar_app: acc.seed.is_accessory,
            can_terminate,
        });
    }

    // Also surface heavy standalone user background/CLI processes in Apps view (e.g. lean, nvim, bun, node, WebContent from PWAs)
    // so the user never misses a 400 MB runaway process!
    for p in &raw_procs {
        if attributed_pids.contains(&p.pid) || p.uid != my_uid {
            continue;
        }
        let cpu = *proc_cpu_pct.get(&p.pid).unwrap_or(&p.ps_cpu);
        let is_notable = p.mem_bytes >= 64 * 1024 * 1024 || cpu >= 4.0;
        if !is_notable {
            continue;
        }
        // Skip Apple system background daemons in Apps view (they are still visible in All Procs!)
        if p.comm.starts_with("/System/Library/")
            || p.comm.starts_with("/usr/libexec/")
            || p.comm.starts_with("/usr/sbin/")
        {
            continue;
        }
        let (display_name, bid) = if let Some(ws) = ws_by_pid.get(&p.pid) {
            (
                if ws.name.is_empty() {
                    p.short_name.clone()
                } else {
                    ws.name.clone()
                },
                ws.bundle_id.clone(),
            )
        } else {
            (p.short_name.clone(), String::new())
        };
        let can_terminate = is_safe_to_terminate(p.pid, self_pid, p.uid, my_uid, &display_name);
        app_entries.push(TaskEntry {
            pid: p.pid,
            name: display_name,
            subtitle: format!("Background · PID {}", p.pid),
            bundle_id: bid,
            app_path: app_bundle_root(&p.comm).map(|s| s.to_string()),
            cpu_percent: cpu,
            memory_bytes: p.mem_bytes,
            child_pids: Vec::new(),
            is_gui_app: false,
            is_menu_bar_app: false,
            can_terminate,
        });
    }

    // Build All Processes list (every real process with >= 2 MB or >= 0.1% CPU)
    let mut proc_entries: Vec<TaskEntry> = Vec::with_capacity(raw_procs.len());
    for p in &raw_procs {
        let cpu = *proc_cpu_pct.get(&p.pid).unwrap_or(&p.ps_cpu);
        if p.mem_bytes < 2 * 1024 * 1024 && cpu < 0.1 && !top_apps_by_pid.contains_key(&p.pid) {
            continue;
        }
        let ws = ws_by_pid.get(&p.pid).copied();
        let display_name = ws
            .filter(|w| !w.name.is_empty())
            .map(|w| w.name.clone())
            .unwrap_or_else(|| p.short_name.clone());
        let bid = ws.map(|w| w.bundle_id.clone()).unwrap_or_default();
        let app_path = ws
            .filter(|w| !w.bundle_path.is_empty())
            .map(|w| w.bundle_path.clone())
            .or_else(|| app_bundle_root(&p.comm).map(|s| s.to_string()));
        let owner_tag = if p.uid == 0 {
            "System"
        } else if ws.is_some_and(|w| w.is_regular) {
            "App"
        } else if ws.is_some_and(|w| w.is_accessory) {
            "Menu Bar"
        } else {
            "Process"
        };
        let can_terminate = is_safe_to_terminate(p.pid, self_pid, p.uid, my_uid, &display_name);
        proc_entries.push(TaskEntry {
            pid: p.pid,
            name: display_name,
            subtitle: format!("{owner_tag} · PID {} · PPID {}", p.pid, p.ppid),
            bundle_id: bid,
            app_path,
            cpu_percent: cpu,
            memory_bytes: p.mem_bytes.max(p.rss_bytes.min(p.mem_bytes)),
            child_pids: Vec::new(),
            is_gui_app: ws.is_some_and(|w| w.is_regular),
            is_menu_bar_app: ws.is_some_and(|w| w.is_accessory),
            can_terminate,
        });
    }

    let mem_percent = if mem_total > 0 {
        (mem_used as f64 / mem_total as f64) * 100.0
    } else {
        0.0
    };

    let summary = SystemSummary {
        cpu_percent: sys_cpu,
        mem_used_bytes: mem_used,
        mem_total_bytes: mem_total,
        mem_percent,
        process_count: raw_procs.len(),
    };

    TaskSnapshot {
        summary,
        app_entries,
        proc_entries,
        cpu_ticks: cur_ticks,
        proc_cpu_ns,
        sampled_at: now,
    }
}

fn is_safe_to_terminate(pid: i32, self_pid: i32, proc_uid: u32, my_uid: u32, name: &str) -> bool {
    crate::policy::is_safe_to_terminate(pid, self_pid, proc_uid, my_uid, name)
}

pub fn sort_tasks(items: &mut [TaskEntry], sort_by: TaskSortBy) {
    match sort_by {
        TaskSortBy::Memory => items.sort_by(|a, b| {
            b.memory_bytes
                .cmp(&a.memory_bytes)
                .then_with(|| b.cpu_percent.total_cmp(&a.cpu_percent))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        TaskSortBy::Cpu => items.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        TaskSortBy::Name => items.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
        }),
    }
}

pub fn focus_task(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        let _ = app.unhide();
        return app.activateWithOptions(NSApplicationActivationOptions::empty());
    }
    false
}

/// Gracefully quit an app (`NSRunningApplication::terminate`) or send `SIGTERM` for CLI processes.
pub fn quit_task(pid: i32) -> Result<&'static str, String> {
    let self_pid = std::process::id() as i32;
    if pid <= 1 || pid == self_pid {
        return Err("Protected process".to_string());
    }
    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        if app.terminate() {
            return Ok("Quit sent");
        }
    }
    let rc = unsafe { libc::kill(pid, libc::SIGTERM) };
    if rc == 0 {
        Ok("SIGTERM sent")
    } else {
        Err("Permission denied or exited".to_string())
    }
}

/// Force-terminate an app (`forceTerminate`) and send `SIGKILL` to the process + attributed child helpers.
pub fn force_kill_task(pid: i32, child_pids: &[i32]) -> Result<&'static str, String> {
    let self_pid = std::process::id() as i32;
    if pid <= 1 || pid == self_pid {
        return Err("Protected process".to_string());
    }
    let mut killed_any = false;

    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        if app.forceTerminate() {
            killed_any = true;
        }
    }
    if unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
        killed_any = true;
    }
    for &cpid in child_pids {
        if cpid > 1 && cpid != self_pid {
            if unsafe { libc::kill(cpid, libc::SIGKILL) } == 0 {
                killed_any = true;
            }
        }
    }

    if killed_any {
        Ok("Force killed")
    } else {
        Err("Permission denied or already exited".to_string())
    }
}

pub fn format_memory_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= 100.0 * MB {
        format!("{:.0} MB", b / MB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.0} KB", (b / KB).max(1.0))
    }
}

pub fn format_cpu_percent(cpu: f64) -> String {
    if cpu >= 99.5 {
        format!("{:.0}%", cpu)
    } else if cpu >= 0.05 {
        format!("{:.1}%", cpu)
    } else {
        "0.0%".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_memory_and_process_snapshot_succeed() {
        let (used, total) = read_system_memory();
        assert!(total >= 1024 * 1024 * 1024, "total RAM should be >= 1 GB");
        assert!(used > 0 && used <= total);

        let snap = collect_task_snapshot(&[], None);
        assert!(snap.summary.process_count > 10);
        assert!(!snap.proc_entries.is_empty());
    }

    #[test]
    fn safety_guard_protects_self_and_system_processes() {
        let my_uid = unsafe { libc::getuid() };
        let self_pid = std::process::id() as i32;
        assert!(!is_safe_to_terminate(1, self_pid, 0, my_uid, "launchd"));
        assert!(!is_safe_to_terminate(self_pid, self_pid, my_uid, my_uid, "feather-hub"));
        assert!(!is_safe_to_terminate(418, self_pid, 0, my_uid, "WindowServer"));
        assert!(!is_safe_to_terminate(999, self_pid, my_uid, my_uid, "Finder"));
        assert!(is_safe_to_terminate(99999, self_pid, my_uid, my_uid, "Safari"));
    }

    #[test]
    fn memory_formatting_is_compact_and_readable() {
        assert_eq!(format_memory_bytes(512 * 1024), "512 KB");
        assert_eq!(format_memory_bytes(24 * 1024 * 1024), "24.0 MB");
        assert_eq!(format_memory_bytes(350 * 1024 * 1024), "350 MB");
        assert_eq!(format_memory_bytes(1_610_612_736), "1.50 GB");
    }
}
