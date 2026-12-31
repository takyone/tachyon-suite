//! Native, zero-idle-CPU macOS Disk Usage & Spotlight File Search backend for FeatherHub.
//!
//! - Volume statistics via `libc::statvfs` + `libc::statfs` (`< 0.1ms`).
//! - Iterative directory size scanning (`st_blocks * 512`, hardlink deduplication by `(st_dev, st_ino)`,
//!   strict `st_dev` filesystem boundary, no symlink target traversal, instant `AtomicBool` cancellation,
//!   and bounded safety entry cap).
//! - Fast file search via macOS native Spotlight (`/usr/bin/mdfind -onlyin <dir> -name <query>`),
//!   invoked directly with zero shell interpolation.
//! - Fail-closed Trash safety guard + native `NSFileManager.trashItemAtURL:resultingItemURL:error:`.

use std::collections::HashSet;
use std::ffi::{c_void, CStr, CString};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::{NSError, NSNumber, NSString, NSURL};
use serde::{Deserialize, Serialize};

/// Upper bound on visited filesystem entries per directory scan so even `/` completes
/// across `/Users`, `/Applications`, `/Library`, and `/System` without premature truncation.
const MAX_SCAN_ENTRIES: u64 = 5_000_000;
/// Maximum number of `mdfind` paths stat'd per search query.
const MAX_SEARCH_STAT_PATHS: usize = 400;
/// Fallback result cap when a caller passes `limit == 0`.
const DEFAULT_SEARCH_LIMIT: usize = 60;
/// Check the cancellation flag every N visited entries inside the tight inner scan loop.
const CANCEL_CHECK_STRIDE: u64 = 64;
/// Maximum parallel directory worker threads (bounded to stay gentle on thermals/RAM).
const MAX_SCAN_WORKERS: usize = 10;
/// Reusable buffer size per worker for `getattrlistbulk(2)` (256 KiB for minimal syscalls).
const BULK_ATTR_BUF_SIZE: usize = 256 * 1024;
/// Progressive UI emission interval while a large folder is still scanning.
const STREAM_EMIT_INTERVAL_MS: u128 = 220;

// macOS `<sys/attr.h>` & `<sys/vnode.h>` constants for `getattrlistbulk(2)`
const ATTR_BIT_MAP_COUNT: u16 = 5;
const ATTR_CMN_NAME: u32 = 0x0000_0001;
const ATTR_CMN_DEVID: u32 = 0x0000_0002;
const ATTR_CMN_OBJTYPE: u32 = 0x0000_0008;
const ATTR_CMN_FILEID: u32 = 0x0200_0000;
const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;
const ATTR_FILE_LINKCOUNT: u32 = 0x0000_0001;
const ATTR_FILE_ALLOCSIZE: u32 = 0x0000_0004;
const FSOPT_NOFOLLOW: u64 = 0x0000_0001;
const VREG: u32 = 1;
const VDIR: u32 = 2;
const VLNK: u32 = 5;

#[repr(C)]
#[derive(Clone, Copy)]
struct AttrList {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AttributeSet {
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

#[link(name = "System", kind = "dylib")]
unsafe extern "C" {
    fn getattrlistbulk(
        dirfd: libc::c_int,
        alist: *mut AttrList,
        attribute_buffer: *mut c_void,
        buffer_size: libc::size_t,
        options: u64,
    ) -> libc::c_int;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskViewMode {
    /// Folder size drill-down (largest entries first).
    Browse,
    /// Fast Spotlight (`mdfind`) file search with exact allocated file sizes.
    Files,
}

impl DiskViewMode {
    pub fn toggle(self) -> Self {
        match self {
            DiskViewMode::Browse => DiskViewMode::Files,
            DiskViewMode::Files => DiskViewMode::Browse,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DiskViewMode::Browse => "Browse",
            DiskViewMode::Files => "Files",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskSortBy {
    Size,
    Modified,
    Name,
}

impl DiskSortBy {
    pub fn next(self) -> Self {
        match self {
            DiskSortBy::Size => DiskSortBy::Modified,
            DiskSortBy::Modified => DiskSortBy::Name,
            DiskSortBy::Name => DiskSortBy::Size,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DiskSortBy::Size => "Size ↓",
            DiskSortBy::Modified => "Modified ↓",
            DiskSortBy::Name => "Name",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskVolumeSummary {
    pub mount_path: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub free_bytes: u64,
    pub used_percent: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskEntry {
    pub path: PathBuf,
    pub name: String,
    pub parent_display: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size_bytes: u64,
    pub item_count: u64,
    pub modified_unix: u64,
    pub ext: String,
    pub share_ratio: f64,
    pub can_trash: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupSafety {
    SafeCache,
    Rebuildable,
    ReviewNeeded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskCleanupFinding {
    pub category: String,
    pub label: String,
    pub path: String,
    pub size_bytes: u64,
    pub size_human: String,
    pub item_count: u64,
    pub safety: CleanupSafety,
    pub suggested_action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskCleanupReport {
    pub volume: DiskVolumeSummary,
    pub findings: Vec<DiskCleanupFinding>,
    pub safe_cache_bytes: u64,
    pub safe_cache_human: String,
    pub rebuildable_bytes: u64,
    pub rebuildable_human: String,
    pub review_needed_bytes: u64,
    pub review_needed_human: String,
    pub total_reclaimable_bytes: u64,
    pub total_reclaimable_human: String,
    pub scan_ms: u64,
    pub read_only_note: String,
}

const CLEANUP_MIN_FINDING_BYTES: u64 = 1_000_000;
const LARGE_DOWNLOAD_MIN_BYTES: u64 = 100_000_000;
const MAX_LARGE_DOWNLOAD_FINDINGS: usize = 5;
const DIAGNOSE_MAX_ENTRIES_PER_TARGET: u64 = 400_000;
const READ_ONLY_CLEANUP_NOTE: &str =
    "Read-only diagnostic report. FeatherHub MCP never deletes or trashes files automatically.";

#[derive(Debug, Clone)]
pub struct DiskScanSnapshot {
    pub root_dir: PathBuf,
    pub volume: DiskVolumeSummary,
    pub entries: Vec<DiskEntry>,
    pub scanned_total_bytes: u64,
    pub scan_ms: u64,
    pub truncated: bool,
}

/// Query macOS Finder / System Settings Storage capacity (`NSURLVolumeTotalCapacityKey` &
/// `NSURLVolumeAvailableCapacityForImportantUsageKey`, which includes purgeable space so totals
/// match macOS System Settings -> Storage precisely).
fn query_nsurl_volume_capacity(path: &Path) -> Option<(u64, u64)> {
    let path_str = path.to_str()?;
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path_str));
        let read_u64_key = |key_name: &str| -> Option<u64> {
            let key = NSString::from_str(key_name);
            let mut val: *mut AnyObject = std::ptr::null_mut();
            let mut err: *mut NSError = std::ptr::null_mut();
            let ok: bool = unsafe {
                msg_send![
                    &*url,
                    getResourceValue: &mut val as *mut *mut AnyObject,
                    forKey: &*key,
                    error: &mut err as *mut *mut NSError
                ]
            };
            if !ok || val.is_null() {
                return None;
            }
            let num: &NSNumber = unsafe { &*(val as *const NSNumber) };
            let signed = num.longLongValue();
            (signed >= 0).then_some(signed as u64)
        };

        let total = read_u64_key("NSURLVolumeTotalCapacityKey")?;
        let avail = read_u64_key("NSURLVolumeAvailableCapacityForImportantUsageKey")
            .or_else(|| read_u64_key("NSURLVolumeAvailableCapacityKey"))?;
        if total > 0 {
            Some((total, avail.min(total)))
        } else {
            None
        }
    })
}

/// Query filesystem volume capacity and usage for the mount backing `path`.
/// Uses macOS `NSURLVolumeAvailableCapacityForImportantUsageKey` (matching System Settings -> Storage)
/// with `libc::statvfs` fallback.
pub fn query_volume_summary(path: &Path) -> DiskVolumeSummary {
    let mut probe_candidates: Vec<&Path> = path.ancestors().collect();
    if probe_candidates.last().copied() != Some(Path::new("/")) {
        probe_candidates.push(Path::new("/"));
    }

    for candidate in probe_candidates {
        let Ok(c_path) = CString::new(candidate.as_os_str().as_bytes()) else {
            continue;
        };

        let (total_bytes, free_bytes) = if let Some((t, f)) = query_nsurl_volume_capacity(candidate)
        {
            (t, f)
        } else {
            let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(c_path.as_ptr(), &mut vfs) } != 0 {
                continue;
            }
            let block_unit = if vfs.f_frsize > 0 {
                vfs.f_frsize as u64
            } else {
                vfs.f_bsize as u64
            };
            (
                block_unit.saturating_mul(vfs.f_blocks as u64),
                block_unit.saturating_mul(vfs.f_bavail as u64),
            )
        };

        let used_bytes = total_bytes.saturating_sub(free_bytes);
        let used_percent = if total_bytes > 0 {
            ((used_bytes as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        let mut mount_path = String::new();
        let mut sfs: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c_path.as_ptr(), &mut sfs) } == 0 {
            let mnt = unsafe { CStr::from_ptr(sfs.f_mntonname.as_ptr()) };
            mount_path = mnt.to_string_lossy().into_owned();
        }
        if mount_path.is_empty() {
            mount_path = compact_display_path(candidate);
        }

        return DiskVolumeSummary {
            mount_path,
            total_bytes,
            used_bytes,
            free_bytes,
            used_percent,
        };
    }

    DiskVolumeSummary {
        mount_path: "/".to_string(),
        ..Default::default()
    }
}

/// Return the user's `$HOME` directory, falling back to `/` if unset.
pub fn default_disk_root() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// A single clickable breadcrumb segment in the Disk Explorer path bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathCrumb {
    pub label: String,
    pub path: PathBuf,
}

/// Split `dir` into clickable breadcrumb segments.
///
/// Paths inside `$HOME` start at `~` (e.g. `~` → `Library` → `Caches`); paths outside `$HOME`
/// start at `/` (e.g. `/` → `Applications` → `Utilities`).
pub fn path_breadcrumbs(dir: &Path) -> Vec<PathCrumb> {
    let home = default_disk_root();
    if home != Path::new("/") && !home.as_os_str().is_empty() {
        if let Ok(rel) = dir.strip_prefix(&home) {
            let mut crumbs = vec![PathCrumb {
                label: "~".to_string(),
                path: home.clone(),
            }];
            let mut acc = home;
            for comp in rel.components() {
                if let Component::Normal(seg) = comp {
                    acc = acc.join(seg);
                    crumbs.push(PathCrumb {
                        label: seg.to_string_lossy().into_owned(),
                        path: acc.clone(),
                    });
                }
            }
            return crumbs;
        }
    }

    let mut crumbs = vec![PathCrumb {
        label: "/".to_string(),
        path: PathBuf::from("/"),
    }];
    let mut acc = PathBuf::from("/");
    for comp in dir.components() {
        if let Component::Normal(seg) = comp {
            acc = acc.join(seg);
            crumbs.push(PathCrumb {
                label: seg.to_string_lossy().into_owned(),
                path: acc.clone(),
            });
        }
    }
    crumbs
}

/// Curated quick-jump folders & mounted external volumes for the Disk path dropdown menu.
pub fn disk_quick_locations() -> Vec<(String, PathBuf)> {
    let home = default_disk_root();
    let mut out: Vec<(String, PathBuf)> = vec![
        ("Macintosh HD  (/)".to_string(), PathBuf::from("/")),
        ("Home  (~)".to_string(), home.clone()),
    ];
    let optional_places = [
        ("Desktop", home.join("Desktop")),
        ("Downloads", home.join("Downloads")),
        ("Documents", home.join("Documents")),
        ("Applications", PathBuf::from("/Applications")),
        ("Library / Caches", home.join("Library").join("Caches")),
    ];
    for (label, path) in optional_places {
        if path.is_dir() && !out.iter().any(|(_, p)| p == &path) {
            out.push((label.to_string(), path));
        }
    }
    // Append mounted external / secondary volumes under `/Volumes` (skipping the `/` symlink).
    if let Ok(rd) = fs::read_dir("/Volumes") {
        let mut vols: Vec<(String, PathBuf)> = Vec::new();
        for dent in rd.flatten() {
            let p = dent.path();
            if let Ok(meta) = fs::symlink_metadata(&p)
                && !meta.file_type().is_symlink()
                && meta.file_type().is_dir()
                && !out.iter().any(|(_, existing)| existing == &p)
            {
                let name = dent.file_name().to_string_lossy().into_owned();
                if !name.starts_with('.') {
                    vols.push((format!("Volume: {name}"), p));
                }
            }
        }
        vols.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
        out.extend(vols);
    }
    out
}

/// Expand a user-typed path query (starting with `/` or `~`) into live directory jump candidates.
///
/// Returned `DiskEntry` items carry `ext == "jump"` so the UI can style them cleanly as instant
/// folder navigation targets without misleading `0 B` labels or Trash buttons.
pub fn resolve_path_query_candidates(query: &str, limit: usize) -> Vec<DiskEntry> {
    let trimmed = query.trim();
    if trimmed.is_empty() || !(trimmed.starts_with('/') || trimmed.starts_with('~')) {
        return Vec::new();
    }
    let cap = limit.max(1);
    let home = default_disk_root();

    let expanded_str = if trimmed == "~" {
        home.to_string_lossy().into_owned()
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        format!("{}/{rest}", home.to_string_lossy().trim_end_matches('/'))
    } else {
        trimmed.to_string()
    };

    let ends_with_sep = trimmed.ends_with('/') || trimmed == "~";
    let candidate_path = PathBuf::from(&expanded_str);

    let make_jump_entry = |path: PathBuf| -> DiskEntry {
        let compact = compact_display_path(&path);
        let name = if compact == "/" {
            "/".to_string()
        } else {
            compact.clone()
        };
        DiskEntry {
            name,
            parent_display: "Go to folder · ↩ Open in Disk Explorer".to_string(),
            is_dir: true,
            is_symlink: false,
            size_bytes: 0,
            item_count: 0,
            modified_unix: 0,
            ext: "jump".to_string(),
            share_ratio: 0.0,
            can_trash: false,
            path,
        }
    };

    let mut out: Vec<DiskEntry> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    // 1. Exact directory match comes first (e.g. typing `/` or `~` or `~/Downloads`).
    if candidate_path.is_dir() && seen.insert(candidate_path.clone()) {
        out.push(make_jump_entry(candidate_path.clone()));
    }

    // 2. Suggest child directories matching the current prefix (or all children after a trailing `/`).
    let (search_dir, needle_lower): (Option<PathBuf>, String) = if ends_with_sep {
        (Some(candidate_path.clone()), String::new())
    } else {
        let parent = candidate_path
            .parent()
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty());
        let fname = candidate_path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        (parent, fname)
    };

    if let Some(dir) = search_dir
        && let Ok(rd) = fs::read_dir(&dir)
    {
        let show_hidden = needle_lower.starts_with('.');
        let mut prefix_hits: Vec<(String, PathBuf)> = Vec::new();
        let mut substr_hits: Vec<(String, PathBuf)> = Vec::new();

        for dent in rd.flatten() {
            let p = dent.path();
            if seen.contains(&p) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                continue;
            }
            let fname = dent.file_name().to_string_lossy().into_owned();
            if !show_hidden && fname.starts_with('.') {
                continue;
            }
            let lower = fname.to_ascii_lowercase();
            if needle_lower.is_empty() || lower.starts_with(&needle_lower) {
                prefix_hits.push((lower, p));
            } else if lower.contains(&needle_lower) {
                substr_hits.push((lower, p));
            }
        }
        prefix_hits.sort_by(|a, b| a.0.cmp(&b.0));
        substr_hits.sort_by(|a, b| a.0.cmp(&b.0));

        for (_, p) in prefix_hits.into_iter().chain(substr_hits.into_iter()) {
            if out.len() >= cap {
                break;
            }
            if seen.insert(p.clone()) {
                out.push(make_jump_entry(p));
            }
        }
    }

    out.truncate(cap);
    out
}

/// Standard quick-jump root directories for the Disk tab.
#[allow(dead_code)]
pub fn quick_disk_roots() -> Vec<(&'static str, PathBuf)> {
    let home = default_disk_root();
    vec![
        ("Home (~)", home.clone()),
        ("Downloads", home.join("Downloads")),
        ("Library/Caches", home.join("Library").join("Caches")),
        ("Documents", home.join("Documents")),
        ("Applications", PathBuf::from("/Applications")),
    ]
}

/// Scan direct children of `dir` and compute recursive allocated disk sizes in parallel
/// using macOS `getattrlistbulk(2)` (falling back to `read_dir` when unsupported).
#[allow(dead_code)]
pub fn scan_directory_sizes(dir: &Path, cancel: &AtomicBool) -> DiskScanSnapshot {
    scan_directory_sizes_streaming(dir, cancel, |_| {})
}

/// Streaming variant of `scan_directory_sizes`: invokes `on_progress` periodically (~220ms)
/// with live intermediate snapshots while large trees are scanning, then returns the final snapshot.
///
/// - Never follows symlinks (`FSOPT_NOFOLLOW`).
/// - Handles APFS System + Data firmlinked volumes accurately when scanning `/` while skipping
///   `/System/Volumes`, `/Volumes`, `/dev`, `/net`, and `/home` to prevent double counting.
/// - Deduplicates multi-link files (`nlink > 1`) by `(st_dev, st_ino)`.
/// - Aborts promptly when `cancel` is set.
pub fn scan_directory_sizes_streaming<F>(
    dir: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> DiskScanSnapshot
where
    F: Fn(DiskScanSnapshot) + Sync,
{
    let started = Instant::now();
    let volume = query_volume_summary(dir);

    if cancel.load(Ordering::Relaxed) {
        return DiskScanSnapshot {
            root_dir: dir.to_path_buf(),
            volume,
            entries: Vec::new(),
            scanned_total_bytes: 0,
            scan_ms: elapsed_ms(started),
            truncated: true,
        };
    }

    let Ok(root_meta) = fs::metadata(dir) else {
        return DiskScanSnapshot {
            root_dir: dir.to_path_buf(),
            volume,
            entries: Vec::new(),
            scanned_total_bytes: 0,
            scan_ms: elapsed_ms(started),
            truncated: false,
        };
    };

    let Ok(read_dir) = fs::read_dir(dir) else {
        return DiskScanSnapshot {
            root_dir: dir.to_path_buf(),
            volume,
            entries: Vec::new(),
            scanned_total_bytes: 0,
            scan_ms: elapsed_ms(started),
            truncated: false,
        };
    };

    let root_dev = root_meta.dev();
    let data_dev = if dir == Path::new("/") {
        fs::metadata("/System/Volumes/Data")
            .ok()
            .map(|m| m.dev())
            .filter(|&d| d != root_dev)
    } else {
        None
    };
    let inside_data_volume = dir.starts_with("/System/Volumes/Data");
    let parent_display = compact_display_path(dir);

    // Step 1: Collect ALL direct children upfront so no top-level folder (like `/Users`) is ever skipped!
    let mut entries: Vec<DiskEntry> = Vec::new();
    let mut dir_seeds: Vec<(usize, PathBuf, u8)> = Vec::new();
    let mut seen_top_dirs: HashSet<(u64, u64)> = HashSet::new();
    seen_top_dirs.insert((root_dev, root_meta.ino()));
    let mut seen_hardlinks_init: HashSet<(u64, u64)> = HashSet::new();

    for dent_res in read_dir {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(dent) = dent_res else {
            continue;
        };
        let child_path = dent.path();
        let Ok(meta) = fs::symlink_metadata(&child_path) else {
            continue;
        };
        let ft = meta.file_type();
        let is_symlink = ft.is_symlink();
        let is_dir = !is_symlink && ft.is_dir();

        let (initial_bytes, initial_items) = if is_symlink {
            (account_non_dir_bytes(&meta, &mut seen_hardlinks_init), 1)
        } else if is_dir {
            let dev = meta.dev();
            let dev_allowed = dev == root_dev || data_dev == Some(dev);
            if !dev_allowed
                || is_skipped_virtual_or_mirror(&child_path, inside_data_volume)
                || !seen_top_dirs.insert((dev, meta.ino()))
            {
                (0, 0)
            } else {
                let idx = entries.len();
                dir_seeds.push((idx, child_path.clone(), 0));
                (meta.blocks().saturating_mul(512), 0)
            }
        } else {
            (account_non_dir_bytes(&meta, &mut seen_hardlinks_init), 1)
        };

        entries.push(DiskEntry {
            name: entry_name(&child_path),
            parent_display: parent_display.clone(),
            is_dir,
            is_symlink,
            size_bytes: initial_bytes,
            item_count: initial_items,
            modified_unix: metadata_modified_unix(&meta),
            ext: entry_ext(&child_path, is_dir),
            share_ratio: 0.0,
            can_trash: is_safe_to_trash(&child_path),
            path: child_path,
        });
    }

    let build_snapshot = |base: &[DiskEntry],
                          tb: &[AtomicU64],
                          ti: &[AtomicU64],
                          is_trunc: bool|
     -> DiskScanSnapshot {
        let mut snap_entries = base.to_vec();
        for (i, e) in snap_entries.iter_mut().enumerate() {
            e.size_bytes = tb[i].load(Ordering::Relaxed);
            e.item_count = ti[i].load(Ordering::Relaxed);
        }
        let scanned_total_bytes = snap_entries
            .iter()
            .fold(0u64, |acc, entry| acc.saturating_add(entry.size_bytes));
        if scanned_total_bytes > 0 {
            let denom = scanned_total_bytes as f64;
            for entry in &mut snap_entries {
                entry.share_ratio = (entry.size_bytes as f64 / denom).clamp(0.0, 1.0);
            }
        }
        sort_disk_entries(&mut snap_entries, DiskSortBy::Size);
        DiskScanSnapshot {
            root_dir: dir.to_path_buf(),
            volume: volume.clone(),
            entries: snap_entries,
            scanned_total_bytes,
            scan_ms: elapsed_ms(started),
            truncated: is_trunc,
        }
    };

    // Step 2: Scan all queued subdirectories in parallel across Apple Silicon cores via `getattrlistbulk(2)`!
    let top_bytes: Vec<AtomicU64> = entries.iter().map(|e| AtomicU64::new(e.size_bytes)).collect();
    let top_items: Vec<AtomicU64> = entries.iter().map(|e| AtomicU64::new(e.item_count)).collect();
    let visited_entries = AtomicU64::new(entries.len() as u64);
    let truncated = AtomicBool::new(cancel.load(Ordering::Relaxed));

    if !dir_seeds.is_empty() && !cancel.load(Ordering::Relaxed) {
        let queue_pair = (Mutex::new(dir_seeds), Condvar::new());
        let active_workers = AtomicUsize::new(0);
        let seen_hardlinks = Mutex::new(seen_hardlinks_init);
        let last_emit = Mutex::new(Instant::now());

        let worker_count = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(4, MAX_SCAN_WORKERS);

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| {
                    let mut bulk_buf = vec![0u8; BULK_ATTR_BUF_SIZE];
                    let mut local_stack: Vec<(usize, PathBuf, u8)> = Vec::with_capacity(64);
                    let mut dirs_since_emit: u32 = 0;

                    loop {
                        if cancel.load(Ordering::Relaxed)
                            || visited_entries.load(Ordering::Relaxed) >= MAX_SCAN_ENTRIES
                        {
                            truncated.store(true, Ordering::Relaxed);
                            queue_pair.1.notify_all();
                            break;
                        }

                        let task = if let Some(t) = local_stack.pop() {
                            Some(t)
                        } else {
                            let (lock, cvar) = &queue_pair;
                            let mut q = lock.lock().unwrap();
                            loop {
                                if cancel.load(Ordering::Relaxed)
                                    || visited_entries.load(Ordering::Relaxed) >= MAX_SCAN_ENTRIES
                                {
                                    truncated.store(true, Ordering::Relaxed);
                                    cvar.notify_all();
                                    break None;
                                }
                                if let Some(item) = q.pop() {
                                    active_workers.fetch_add(1, Ordering::AcqRel);
                                    break Some(item);
                                }
                                if active_workers.load(Ordering::Acquire) == 0 {
                                    cvar.notify_all();
                                    break None;
                                }
                                q = cvar.wait(q).unwrap();
                            }
                        };

                        let Some((top_idx, cur_dir, depth)) = task else {
                            break;
                        };

                        let mut dir_bytes: u64 = 0;
                        let mut dir_items: u64 = 0;
                        let mut subdirs: Vec<PathBuf> = Vec::new();

                        let ok = scan_single_dir_bulk(
                            &cur_dir,
                            root_dev,
                            data_dev,
                            inside_data_volume,
                            cancel,
                            &visited_entries,
                            &seen_hardlinks,
                            &mut bulk_buf,
                            &mut dir_bytes,
                            &mut dir_items,
                            &mut subdirs,
                        );
                        if !ok {
                            scan_single_dir_fallback(
                                &cur_dir,
                                root_dev,
                                data_dev,
                                inside_data_volume,
                                cancel,
                                &visited_entries,
                                &seen_hardlinks,
                                &mut dir_bytes,
                                &mut dir_items,
                                &mut subdirs,
                            );
                        }

                        if dir_bytes > 0 {
                            top_bytes[top_idx].fetch_add(dir_bytes, Ordering::Relaxed);
                        }
                        if dir_items > 0 {
                            top_items[top_idx].fetch_add(dir_items, Ordering::Relaxed);
                        }

                        dirs_since_emit = dirs_since_emit.wrapping_add(1);
                        if (dirs_since_emit & 31) == 0 && !cancel.load(Ordering::Relaxed) {
                            if let Ok(mut last) = last_emit.try_lock() {
                                if last.elapsed().as_millis() >= STREAM_EMIT_INTERVAL_MS {
                                    *last = Instant::now();
                                    drop(last);
                                    on_progress(build_snapshot(
                                        &entries,
                                        &top_bytes,
                                        &top_items,
                                        false,
                                    ));
                                }
                            }
                        }

                        let next_depth = depth.saturating_add(1);
                        if !subdirs.is_empty() && !cancel.load(Ordering::Relaxed) {
                            let share_work = next_depth <= 3 || local_stack.len() >= 16;
                            if share_work {
                                let (lock, cvar) = &queue_pair;
                                let mut q = lock.lock().unwrap();
                                for sub in subdirs {
                                    q.push((top_idx, sub, next_depth));
                                }
                                cvar.notify_all();
                            } else {
                                for sub in subdirs {
                                    local_stack.push((top_idx, sub, next_depth));
                                }
                            }
                        }

                        if local_stack.is_empty() {
                            if active_workers.fetch_sub(1, Ordering::AcqRel) == 1 {
                                queue_pair.1.notify_all();
                            }
                        }
                    }

                    if !local_stack.is_empty() {
                        if active_workers.fetch_sub(1, Ordering::AcqRel) == 1 {
                            queue_pair.1.notify_all();
                        }
                    }
                });
            }
        });
    }

    build_snapshot(
        &entries,
        &top_bytes,
        &top_items,
        truncated.load(Ordering::Relaxed),
    )
}

struct CleanupCandidateSpec {
    category: &'static str,
    label: &'static str,
    rel_path: &'static str,
    safety: CleanupSafety,
    suggested_action: &'static str,
}

const CLEANUP_CANDIDATES: &[CleanupCandidateSpec] = &[
    // SafeCache
    CleanupCandidateSpec {
        category: "user_caches",
        label: "User Library Caches",
        rel_path: "Library/Caches",
        safety: CleanupSafety::SafeCache,
        suggested_action: "Safe to inspect and clear cache files",
    },
    CleanupCandidateSpec {
        category: "xdg_cache",
        label: "User .cache Directory",
        rel_path: ".cache",
        safety: CleanupSafety::SafeCache,
        suggested_action: "Safe to inspect and clear cache files",
    },
    CleanupCandidateSpec {
        category: "homebrew_cache",
        label: "Homebrew Cache",
        rel_path: "Library/Caches/Homebrew",
        safety: CleanupSafety::SafeCache,
        suggested_action: "Safe to inspect and clear cache files (e.g. brew cleanup)",
    },
    CleanupCandidateSpec {
        category: "npm_cache",
        label: "npm Cache",
        rel_path: ".npm",
        safety: CleanupSafety::SafeCache,
        suggested_action: "Safe to inspect and clear cache files (e.g. npm cache clean)",
    },
    CleanupCandidateSpec {
        category: "pnpm_store",
        label: "pnpm Store",
        rel_path: ".pnpm-store",
        safety: CleanupSafety::SafeCache,
        suggested_action: "Safe to inspect and clear cache files (e.g. pnpm store prune)",
    },
    CleanupCandidateSpec {
        category: "user_logs",
        label: "User Application Logs",
        rel_path: "Library/Logs",
        safety: CleanupSafety::SafeCache,
        suggested_action: "Safe to inspect and clear cache files",
    },
    // Rebuildable
    CleanupCandidateSpec {
        category: "xcode_derived_data",
        label: "Xcode DerivedData",
        rel_path: "Library/Developer/Xcode/DerivedData",
        safety: CleanupSafety::Rebuildable,
        suggested_action: "Rebuildable via Xcode / cargo / package manager",
    },
    CleanupCandidateSpec {
        category: "xcode_archives",
        label: "Xcode Archives",
        rel_path: "Library/Developer/Xcode/Archives",
        safety: CleanupSafety::Rebuildable,
        suggested_action: "Rebuildable via Xcode / cargo / package manager",
    },
    CleanupCandidateSpec {
        category: "ios_simulators",
        label: "Xcode CoreSimulator Devices",
        rel_path: "Library/Developer/CoreSimulator/Devices",
        safety: CleanupSafety::Rebuildable,
        suggested_action: "Rebuildable via Xcode / cargo / package manager",
    },
    CleanupCandidateSpec {
        category: "cargo_registry",
        label: "Cargo Registry Cache",
        rel_path: ".cargo/registry",
        safety: CleanupSafety::Rebuildable,
        suggested_action: "Rebuildable via Xcode / cargo / package manager",
    },
    CleanupCandidateSpec {
        category: "cargo_git",
        label: "Cargo Git Checkouts",
        rel_path: ".cargo/git",
        safety: CleanupSafety::Rebuildable,
        suggested_action: "Rebuildable via Xcode / cargo / package manager",
    },
    CleanupCandidateSpec {
        category: "rustup_toolchains",
        label: "Rustup Toolchains",
        rel_path: ".rustup/toolchains",
        safety: CleanupSafety::Rebuildable,
        suggested_action: "Rebuildable via Xcode / cargo / package manager",
    },
    CleanupCandidateSpec {
        category: "chrome_service_worker",
        label: "Chrome Service Worker Cache",
        rel_path: "Library/Application Support/Google/Chrome/Default/Service Worker",
        safety: CleanupSafety::Rebuildable,
        suggested_action: "Rebuildable via Xcode / cargo / package manager",
    },
    // ReviewNeeded
    CleanupCandidateSpec {
        category: "docker_data",
        label: "Docker Desktop Data",
        rel_path: "Library/Application Support/Docker",
        safety: CleanupSafety::ReviewNeeded,
        suggested_action: "Review personal files before removing",
    },
    CleanupCandidateSpec {
        category: "downloads",
        label: "Downloads",
        rel_path: "Downloads",
        safety: CleanupSafety::ReviewNeeded,
        suggested_action: "Review personal files before removing",
    },
    CleanupCandidateSpec {
        category: "movies",
        label: "Movies",
        rel_path: "Movies",
        safety: CleanupSafety::ReviewNeeded,
        suggested_action: "Review personal files before removing",
    },
    CleanupCandidateSpec {
        category: "trash",
        label: "Trash",
        rel_path: ".Trash",
        safety: CleanupSafety::ReviewNeeded,
        suggested_action: "Review personal files before removing",
    },
];

/// Read-only diagnostic scan of standard macOS caches, rebuildable developer artifacts, and
/// review-needed folders (Downloads, Movies, Docker, Trash). Never deletes or trashes files.
#[allow(dead_code)]
pub fn diagnose_disk_cleanup(cancel: &AtomicBool) -> DiskCleanupReport {
    let home = default_disk_root();
    diagnose_disk_cleanup_for_home(
        &home,
        cancel,
        CLEANUP_MIN_FINDING_BYTES,
        LARGE_DOWNLOAD_MIN_BYTES,
    )
}

fn measure_directory_tree_bounded(
    dir: &Path,
    skip_subdir: Option<&Path>,
    cancel: &AtomicBool,
    max_entries: u64,
) -> (u64, u64) {
    if cancel.load(Ordering::Relaxed) {
        return (0, 0);
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return (0, 0);
    }

    let root_dev = meta.dev();
    let visited = AtomicU64::new(0);
    let seen_hardlinks = Mutex::new(HashSet::<(u64, u64)>::new());
    let mut bulk_buf = vec![0u8; BULK_ATTR_BUF_SIZE];
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    let mut total_bytes: u64 = 0;
    let mut total_items: u64 = 0;

    while let Some(cur_dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || visited.load(Ordering::Relaxed) >= max_entries {
            break;
        }
        if skip_subdir.is_some_and(|skip| cur_dir == skip) {
            continue;
        }

        let mut dir_bytes: u64 = 0;
        let mut dir_items: u64 = 0;
        let mut subdirs: Vec<PathBuf> = Vec::new();

        let ok = scan_single_dir_bulk(
            &cur_dir,
            root_dev,
            None,
            false,
            cancel,
            &visited,
            &seen_hardlinks,
            &mut bulk_buf,
            &mut dir_bytes,
            &mut dir_items,
            &mut subdirs,
        );
        if !ok {
            scan_single_dir_fallback(
                &cur_dir,
                root_dev,
                None,
                false,
                cancel,
                &visited,
                &seen_hardlinks,
                &mut dir_bytes,
                &mut dir_items,
                &mut subdirs,
            );
        }

        total_bytes = total_bytes.saturating_add(dir_bytes);
        total_items = total_items.saturating_add(dir_items);
        for sub in subdirs {
            if skip_subdir.is_some_and(|skip| sub == skip) {
                continue;
            }
            stack.push(sub);
        }
    }

    (total_bytes, total_items)
}

fn build_cleanup_report(
    volume: DiskVolumeSummary,
    mut findings: Vec<DiskCleanupFinding>,
    min_finding_bytes: u64,
    scan_ms: u64,
) -> DiskCleanupReport {
    findings.retain(|f| f.size_bytes >= min_finding_bytes);
    findings.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut safe_cache_bytes: u64 = 0;
    let mut rebuildable_bytes: u64 = 0;
    let mut review_needed_bytes: u64 = 0;

    for f in &findings {
        match f.safety {
            CleanupSafety::SafeCache => {
                safe_cache_bytes = safe_cache_bytes.saturating_add(f.size_bytes);
            }
            CleanupSafety::Rebuildable => {
                rebuildable_bytes = rebuildable_bytes.saturating_add(f.size_bytes);
            }
            CleanupSafety::ReviewNeeded => {
                review_needed_bytes = review_needed_bytes.saturating_add(f.size_bytes);
            }
        }
    }

    let total_reclaimable_bytes = safe_cache_bytes
        .saturating_add(rebuildable_bytes)
        .saturating_add(review_needed_bytes);

    DiskCleanupReport {
        volume,
        findings,
        safe_cache_bytes,
        safe_cache_human: format_disk_bytes(safe_cache_bytes),
        rebuildable_bytes,
        rebuildable_human: format_disk_bytes(rebuildable_bytes),
        review_needed_bytes,
        review_needed_human: format_disk_bytes(review_needed_bytes),
        total_reclaimable_bytes,
        total_reclaimable_human: format_disk_bytes(total_reclaimable_bytes),
        scan_ms,
        read_only_note: READ_ONLY_CLEANUP_NOTE.to_string(),
    }
}

fn format_cleanup_path(path: &Path, home: &Path) -> String {
    if home != Path::new("/")
        && !home.as_os_str().is_empty()
        && let Ok(rel) = path.strip_prefix(home)
    {
        if rel.as_os_str().is_empty() {
            return "~".to_string();
        }
        return format!("~/{}", rel.to_string_lossy());
    }
    compact_display_path(path)
}

fn diagnose_disk_cleanup_for_home(
    home: &Path,
    cancel: &AtomicBool,
    min_finding_bytes: u64,
    large_download_min_bytes: u64,
) -> DiskCleanupReport {
    let started = Instant::now();
    let volume = query_volume_summary(home);
    if cancel.load(Ordering::Relaxed) {
        return build_cleanup_report(volume, Vec::new(), min_finding_bytes, elapsed_ms(started));
    }

    let homebrew_dir = home.join("Library/Caches/Homebrew");
    let has_homebrew = fs::symlink_metadata(&homebrew_dir)
        .is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_dir());

    // Prepare existing non-symlink candidate directories upfront.
    let existing_targets: Vec<(&CleanupCandidateSpec, PathBuf, Option<PathBuf>)> = CLEANUP_CANDIDATES
        .iter()
        .filter_map(|spec| {
            let full = home.join(spec.rel_path);
            let meta = fs::symlink_metadata(&full).ok()?;
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return None;
            }
            let skip = if spec.category == "user_caches" && has_homebrew {
                Some(homebrew_dir.clone())
            } else {
                None
            };
            Some((spec, full, skip))
        })
        .collect();

    let results: Vec<Mutex<Option<(u64, u64)>>> =
        (0..existing_targets.len()).map(|_| Mutex::new(None)).collect();
    let next_idx = AtomicUsize::new(0);

    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, MAX_SCAN_WORKERS)
        .min(existing_targets.len().max(1));

    if !existing_targets.is_empty() {
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| {
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        if idx >= existing_targets.len() {
                            break;
                        }
                        let (_, ref path, ref skip) = existing_targets[idx];
                        let measured = measure_directory_tree_bounded(
                            path,
                            skip.as_deref(),
                            cancel,
                            DIAGNOSE_MAX_ENTRIES_PER_TARGET,
                        );
                        *results[idx].lock().unwrap() = Some(measured);
                    }
                });
            }
        });
    }

    let mut findings: Vec<DiskCleanupFinding> = Vec::new();
    for (idx, (spec, path, _)) in existing_targets.iter().enumerate() {
        let Some((mut size_bytes, mut item_count)) = *results[idx].lock().unwrap() else {
            continue;
        };

        if spec.category == "downloads" && !cancel.load(Ordering::Relaxed) {
            // Surface top large direct files (>= 100 MB) in ~/Downloads without double-counting totals.
            let mut large_files: Vec<(PathBuf, String, u64)> = Vec::new();
            if let Ok(rd) = fs::read_dir(path) {
                for dent in rd.flatten() {
                    let fpath = dent.path();
                    let Ok(meta) = fs::symlink_metadata(&fpath) else {
                        continue;
                    };
                    if meta.file_type().is_file() {
                        let sz = entry_allocated_bytes(&meta);
                        if sz >= large_download_min_bytes {
                            large_files.push((fpath.clone(), entry_name(&fpath), sz));
                        }
                    }
                }
            }
            large_files.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));
            large_files.truncate(MAX_LARGE_DOWNLOAD_FINDINGS);

            let mut subtracted_bytes: u64 = 0;
            let mut subtracted_items: u64 = 0;
            for (fpath, fname, sz) in &large_files {
                subtracted_bytes = subtracted_bytes.saturating_add(*sz);
                subtracted_items = subtracted_items.saturating_add(1);
                findings.push(DiskCleanupFinding {
                    category: "downloads_large_file".to_string(),
                    label: format!("Large Download: {fname}"),
                    path: format_cleanup_path(fpath, home),
                    size_bytes: *sz,
                    size_human: format_disk_bytes(*sz),
                    item_count: 1,
                    safety: CleanupSafety::ReviewNeeded,
                    suggested_action: "Review personal files before removing".to_string(),
                });
            }

            if !large_files.is_empty() {
                size_bytes = size_bytes.saturating_sub(subtracted_bytes);
                item_count = item_count.saturating_sub(subtracted_items);
                if size_bytes >= min_finding_bytes {
                    findings.push(DiskCleanupFinding {
                        category: spec.category.to_string(),
                        label: "Downloads (other items)".to_string(),
                        path: format_cleanup_path(path, home),
                        size_bytes,
                        size_human: format_disk_bytes(size_bytes),
                        item_count,
                        safety: spec.safety,
                        suggested_action: spec.suggested_action.to_string(),
                    });
                }
                continue;
            }
        }

        if size_bytes >= min_finding_bytes {
            findings.push(DiskCleanupFinding {
                category: spec.category.to_string(),
                label: spec.label.to_string(),
                path: format_cleanup_path(path, home),
                size_bytes,
                size_human: format_disk_bytes(size_bytes),
                item_count,
                safety: spec.safety,
                suggested_action: spec.suggested_action.to_string(),
            });
        }
    }

    build_cleanup_report(volume, findings, min_finding_bytes, elapsed_ms(started))
}

/// Fast macOS Spotlight file search via `/usr/bin/mdfind` with exact allocated sizes.
///
/// When `query` is empty or whitespace-only, returns direct files under `root_dir` sorted by
/// `sort_by` without invoking `mdfind`.
pub fn search_files_with_sizes(
    root_dir: &Path,
    query: &str,
    sort_by: DiskSortBy,
    limit: usize,
) -> Vec<DiskEntry> {
    let effective_limit = if limit == 0 {
        DEFAULT_SEARCH_LIMIT
    } else {
        limit
    };
    let trimmed = query.trim();
    if trimmed.bytes().any(|b| b == 0) || !root_dir.exists() {
        return Vec::new();
    }

    let mut entries: Vec<DiskEntry> = Vec::new();

    if trimmed.is_empty() {
        let Ok(read_dir) = fs::read_dir(root_dir) else {
            return Vec::new();
        };
        let parent_display = compact_display_path(root_dir);
        for dent_res in read_dir {
            if entries.len() >= MAX_SEARCH_STAT_PATHS {
                break;
            }
            let Ok(dent) = dent_res else {
                continue;
            };
            let path = dent.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_dir() && !ft.is_symlink() {
                continue;
            }
            let is_symlink = ft.is_symlink();
            entries.push(DiskEntry {
                name: entry_name(&path),
                parent_display: parent_display.clone(),
                is_dir: false,
                is_symlink,
                size_bytes: entry_allocated_bytes(&meta),
                item_count: 1,
                modified_unix: metadata_modified_unix(&meta),
                ext: entry_ext(&path, false),
                share_ratio: 0.0,
                can_trash: is_safe_to_trash(&path),
                path,
            });
        }
    } else {
        let root_str = root_dir.to_string_lossy().into_owned();
        let Ok(mut child) = Command::new("/usr/bin/mdfind")
            .args(["-onlyin", &root_str, "-name", trimmed])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return Vec::new();
        };

        let mut candidate_paths: Vec<PathBuf> = Vec::new();
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        let mut hit_cap = false;

        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line_res in reader.lines() {
                let Ok(line) = line_res else {
                    break;
                };
                if line.is_empty() {
                    continue;
                }
                let p = PathBuf::from(line);
                if seen_paths.insert(p.clone()) {
                    candidate_paths.push(p);
                    if candidate_paths.len() >= MAX_SEARCH_STAT_PATHS {
                        hit_cap = true;
                        break;
                    }
                }
            }
        }

        if hit_cap {
            let _ = child.kill();
        }
        let _ = child.wait();

        for path in candidate_paths {
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let ft = meta.file_type();
            let is_symlink = ft.is_symlink();
            let is_dir = !is_symlink && ft.is_dir();
            let parent_display = path
                .parent()
                .map(compact_display_path)
                .unwrap_or_else(|| "/".to_string());

            entries.push(DiskEntry {
                name: entry_name(&path),
                parent_display,
                is_dir,
                is_symlink,
                size_bytes: entry_allocated_bytes(&meta),
                item_count: if is_dir { 0 } else { 1 },
                modified_unix: metadata_modified_unix(&meta),
                ext: entry_ext(&path, is_dir),
                share_ratio: 0.0,
                can_trash: is_safe_to_trash(&path),
                path,
            });
        }
    }

    sort_disk_entries(&mut entries, sort_by);
    entries.truncate(effective_limit);

    let max_size = entries.iter().map(|e| e.size_bytes).max().unwrap_or(0);
    if max_size > 0 {
        let denom = max_size as f64;
        for entry in &mut entries {
            entry.share_ratio = (entry.size_bytes as f64 / denom).clamp(0.0, 1.0);
        }
    }

    entries
}

/// Sort disk entries deterministically according to `sort_by`.
pub fn sort_disk_entries(entries: &mut [DiskEntry], sort_by: DiskSortBy) {
    match sort_by {
        DiskSortBy::Size => entries.sort_by(|a, b| {
            b.size_bytes
                .cmp(&a.size_bytes)
                .then_with(|| b.modified_unix.cmp(&a.modified_unix))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
                .then_with(|| a.path.cmp(&b.path))
        }),
        DiskSortBy::Modified => entries.sort_by(|a, b| {
            b.modified_unix
                .cmp(&a.modified_unix)
                .then_with(|| b.size_bytes.cmp(&a.size_bytes))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
                .then_with(|| a.path.cmp(&b.path))
        }),
        DiskSortBy::Name => entries.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| b.size_bytes.cmp(&a.size_bytes))
                .then_with(|| a.path.cmp(&b.path))
        }),
    }
}

/// Format a byte count into a crisp human-readable macOS disk string (SI 1000-based, matching Finder).
///
/// Examples: `"12.4 GB"`, `"482 MB"`, `"36 KB"`, `"512 B"`.
pub fn format_disk_bytes(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    const TB: f64 = 1_000_000_000_000.0;

    if bytes < 1_000 {
        return format!("{bytes} B");
    }

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        let v = b / GB;
        if v >= 100.0 {
            format!("{v:.0} GB")
        } else {
            format!("{v:.1} GB")
        }
    } else if b >= MB {
        let v = b / MB;
        if v >= 100.0 {
            format!("{v:.0} MB")
        } else {
            format!("{v:.1} MB")
        }
    } else {
        let v = b / KB;
        if v >= 10.0 {
            format!("{v:.0} KB")
        } else {
            format!("{v:.1} KB")
        }
    }
}

/// Compact a filesystem path for UI display by replacing the `$HOME` prefix with `~`.
pub fn compact_display_path(path: &Path) -> String {
    let home = default_disk_root();
    if home != Path::new("/")
        && !home.as_os_str().is_empty()
        && let Ok(rel) = path.strip_prefix(&home)
    {
        if rel.as_os_str().is_empty() {
            return "~".to_string();
        }
        return format!("~/{}", rel.to_string_lossy());
    }
    path.to_string_lossy().into_owned()
}

/// Fail-closed guard preventing accidental trashing of macOS system roots or `$HOME`.
///
/// Enforces both the pure `#[forbid(unsafe_code)]` formal policy in `crate::policy::is_safe_to_trash_path`
/// and macOS filesystem hardening (case-insensitive APFS root matching, mount/user root guards,
/// and canonicalized parent symlink verification).
pub fn is_safe_to_trash(path: &Path) -> bool {
    let Some(path_str) = path.to_str() else {
        return false;
    };
    let home = default_disk_root();
    let Some(home_str) = home.to_str() else {
        return false;
    };

    if !crate::policy::is_safe_to_trash_path(path_str, home_str) {
        return false;
    }

    let Some(normalized) = normalize_absolute_path(path) else {
        return false;
    };

    if is_protected_normalized(&normalized) {
        return false;
    }

    // If the target exists and is NOT a symlink, also validate its canonicalized path
    // so symlinks in parent directories (e.g. `/var` -> `/private/var`) cannot bypass protection.
    if let Ok(meta) = fs::symlink_metadata(&normalized)
        && !meta.file_type().is_symlink()
        && let Ok(canon) = fs::canonicalize(&normalized)
    {
        let Some(canon_str) = canon.to_str() else {
            return false;
        };
        if !crate::policy::is_safe_to_trash_path(canon_str, home_str)
            || is_protected_normalized(&canon)
        {
            return false;
        }
    }

    true
}

/// Reveal `path` in Finder by invoking `/usr/bin/open -R <path>` directly (no shell).
pub fn reveal_in_finder(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() || path.as_os_str().as_bytes().contains(&0) {
        return Err("Invalid path".to_string());
    }
    if fs::symlink_metadata(path).is_err() {
        return Err(format!(
            "Path does not exist: {}",
            compact_display_path(path)
        ));
    }

    let status = Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed to launch Finder reveal: {e}"))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("Finder reveal exited with status {status}"))
    }
}

/// Safely move `path` to the macOS Trash using `NSFileManager.trashItemAtURL:resultingItemURL:error:`.
///
/// Verifies `is_safe_to_trash(path)` first and never invokes a shell or permanent `rm`.
pub fn move_to_trash(path: &Path) -> Result<String, String> {
    if !is_safe_to_trash(path) {
        return Err(format!(
            "Refused to trash protected path: {}",
            compact_display_path(path)
        ));
    }
    if fs::symlink_metadata(path).is_err() {
        return Err(format!(
            "Path does not exist: {}",
            compact_display_path(path)
        ));
    }
    let Some(path_str) = path.to_str() else {
        return Err("Path contains invalid UTF-8".to_string());
    };

    objc2::rc::autoreleasepool(|_| {
        let Some(fm_cls) = AnyClass::get(c"NSFileManager") else {
            return Err("NSFileManager class unavailable".to_string());
        };
        let fm: Option<Retained<AnyObject>> = unsafe { msg_send![fm_cls, defaultManager] };
        let Some(fm) = fm else {
            return Err("Failed to acquire NSFileManager.defaultManager".to_string());
        };

        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);
        let mut out_url: *mut NSURL = std::ptr::null_mut();
        let mut out_err: *mut NSError = std::ptr::null_mut();

        let ok: bool = unsafe {
            msg_send![
                &*fm,
                trashItemAtURL: &*url,
                resultingItemURL: &mut out_url as *mut *mut NSURL,
                error: &mut out_err as *mut *mut NSError
            ]
        };

        if ok {
            if !out_url.is_null() {
                let trashed = unsafe { &*out_url }
                    .path()
                    .map(|p| compact_display_path(Path::new(&p.to_string())))
                    .unwrap_or_else(|| "Moved to Trash".to_string());
                Ok(trashed)
            } else {
                Ok("Moved to Trash".to_string())
            }
        } else if !out_err.is_null() {
            let desc = unsafe { &*out_err }.localizedDescription().to_string();
            Err(format!("Failed to move to Trash: {desc}"))
        } else {
            Err("Failed to move item to Trash".to_string())
        }
    })
}

// === Internal helpers ===

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u64::MAX as u128) as u64
}

fn entry_allocated_bytes(meta: &fs::Metadata) -> u64 {
    let alloc = meta.blocks().saturating_mul(512);
    if alloc > 0 {
        alloc
    } else if meta.file_type().is_file() {
        meta.len()
    } else {
        0
    }
}

fn account_non_dir_bytes(meta: &fs::Metadata, seen_hardlinks: &mut HashSet<(u64, u64)>) -> u64 {
    if meta.nlink() > 1 && !seen_hardlinks.insert((meta.dev(), meta.ino())) {
        return 0;
    }
    entry_allocated_bytes(meta)
}

fn metadata_modified_unix(meta: &fs::Metadata) -> u64 {
    meta.mtime().max(0) as u64
}

fn entry_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn entry_ext(path: &Path, is_dir: bool) -> String {
    if is_dir {
        "dir".to_string()
    } else {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default()
    }
}

fn is_skipped_virtual_or_mirror(path: &Path, inside_data_volume: bool) -> bool {
    if !inside_data_volume
        && (path == Path::new("/System/Volumes") || path == Path::new("/System/Volumes/Data"))
    {
        return true;
    }
    matches!(
        path.to_str(),
        Some("/Volumes") | Some("/dev") | Some("/net") | Some("/home")
    )
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(bytes))
}

#[inline]
fn read_i32_le(buf: &[u8], off: usize) -> Option<i32> {
    let bytes: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(i32::from_ne_bytes(bytes))
}

#[inline]
fn read_u64_le(buf: &[u8], off: usize) -> Option<u64> {
    let bytes: [u8; 8] = buf.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_ne_bytes(bytes))
}

#[allow(clippy::too_many_arguments)]
fn scan_single_dir_bulk(
    dir: &Path,
    root_dev: u64,
    data_dev: Option<u64>,
    inside_data_volume: bool,
    cancel: &AtomicBool,
    visited_entries: &AtomicU64,
    seen_hardlinks: &Mutex<HashSet<(u64, u64)>>,
    bulk_buf: &mut [u8],
    out_bytes: &mut u64,
    out_items: &mut u64,
    out_subdirs: &mut Vec<PathBuf>,
) -> bool {
    let Ok(c_path) = CString::new(dir.as_os_str().as_bytes()) else {
        return true;
    };
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if fd < 0 {
        // Permission denied / vanished dir -> skip cleanly without fallback retry
        return true;
    }

    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }
    let _guard = FdGuard(fd);

    let mut alist = AttrList {
        bitmapcount: ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: ATTR_CMN_RETURNED_ATTRS
            | ATTR_CMN_NAME
            | ATTR_CMN_DEVID
            | ATTR_CMN_OBJTYPE
            | ATTR_CMN_FILEID,
        volattr: 0,
        dirattr: 0,
        fileattr: ATTR_FILE_LINKCOUNT | ATTR_FILE_ALLOCSIZE,
        forkattr: 0,
    };

    let mut batch_visited: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let ret = unsafe {
            getattrlistbulk(
                fd,
                &mut alist,
                bulk_buf.as_mut_ptr() as *mut c_void,
                bulk_buf.len(),
                FSOPT_NOFOLLOW,
            )
        };
        if ret == 0 {
            break;
        }
        if ret < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::ENOTSUP || err == libc::EINVAL {
                return false;
            }
            break;
        }

        let count = ret as usize;
        let mut offset = 0usize;
        for _ in 0..count {
            if offset + 4 > bulk_buf.len() {
                break;
            }
            let Some(entry_len_u32) = read_u32_le(bulk_buf, offset) else {
                break;
            };
            let entry_len = entry_len_u32 as usize;
            if entry_len < 24 || offset + entry_len > bulk_buf.len() {
                break;
            }
            let entry_end = offset + entry_len;
            let mut cursor = offset + 4;

            let Some(ret_cmn) = read_u32_le(bulk_buf, cursor) else {
                break;
            };
            let Some(ret_file) = read_u32_le(bulk_buf, cursor + 12) else {
                break;
            };
            cursor += std::mem::size_of::<AttributeSet>();

            let mut name_bytes: Option<&[u8]> = None;
            if (ret_cmn & ATTR_CMN_NAME) != 0 {
                if let (Some(rel_off), Some(max_len)) =
                    (read_i32_le(bulk_buf, cursor), read_u32_le(bulk_buf, cursor + 4))
                {
                    if rel_off >= 0 {
                        let start = cursor.saturating_add(rel_off as usize);
                        let end = start.saturating_add(max_len as usize).min(entry_end);
                        if start < end {
                            let raw = &bulk_buf[start..end];
                            let nul_pos = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                            name_bytes = Some(&raw[..nul_pos]);
                        }
                    }
                }
                cursor += 8;
            }

            let mut dev_id: u64 = root_dev;
            if (ret_cmn & ATTR_CMN_DEVID) != 0 {
                if let Some(d) = read_i32_le(bulk_buf, cursor) {
                    dev_id = d as u32 as u64;
                }
                cursor += 4;
            }

            let mut obj_type: u32 = 0;
            if (ret_cmn & ATTR_CMN_OBJTYPE) != 0 {
                if let Some(t) = read_u32_le(bulk_buf, cursor) {
                    obj_type = t;
                }
                cursor += 4;
            }

            let mut file_id: u64 = 0;
            if (ret_cmn & ATTR_CMN_FILEID) != 0 {
                if let Some(id) = read_u64_le(bulk_buf, cursor) {
                    file_id = id;
                }
                cursor += 8;
            }

            let mut link_count: u32 = 1;
            if (ret_file & ATTR_FILE_LINKCOUNT) != 0 {
                if let Some(lc) = read_u32_le(bulk_buf, cursor) {
                    link_count = lc;
                }
                cursor += 4;
            }

            let mut alloc_size: u64 = 0;
            if (ret_file & ATTR_FILE_ALLOCSIZE) != 0 {
                if let Some(sz) = read_u64_le(bulk_buf, cursor) {
                    alloc_size = sz;
                }
            }

            offset = entry_end;
            batch_visited += 1;

            if obj_type == VREG {
                *out_items = out_items.saturating_add(1);
                if link_count > 1 && file_id != 0 {
                    let mut hl = seen_hardlinks.lock().unwrap();
                    if !hl.insert((dev_id, file_id)) {
                        continue;
                    }
                }
                *out_bytes = out_bytes.saturating_add(alloc_size);
            } else if obj_type == VDIR {
                let dev_allowed = dev_id == root_dev || data_dev == Some(dev_id);
                if !dev_allowed {
                    continue;
                }
                let Some(nb) = name_bytes else {
                    continue;
                };
                if nb.is_empty() || nb == b"." || nb == b".." {
                    continue;
                }
                let child_os = std::ffi::OsString::from_vec(nb.to_vec());
                let child_path = dir.join(child_os);
                if is_skipped_virtual_or_mirror(&child_path, inside_data_volume) {
                    continue;
                }
                *out_items = out_items.saturating_add(1);
                out_subdirs.push(child_path);
            } else if obj_type == VLNK {
                *out_items = out_items.saturating_add(1);
            } else {
                *out_items = out_items.saturating_add(1);
                *out_bytes = out_bytes.saturating_add(alloc_size);
            }
        }

        if batch_visited >= 256 {
            let prev = visited_entries.fetch_add(batch_visited, Ordering::Relaxed);
            batch_visited = 0;
            if prev >= MAX_SCAN_ENTRIES {
                break;
            }
        }
    }

    if batch_visited > 0 {
        visited_entries.fetch_add(batch_visited, Ordering::Relaxed);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn scan_single_dir_fallback(
    dir: &Path,
    root_dev: u64,
    data_dev: Option<u64>,
    inside_data_volume: bool,
    cancel: &AtomicBool,
    visited_entries: &AtomicU64,
    seen_hardlinks: &Mutex<HashSet<(u64, u64)>>,
    out_bytes: &mut u64,
    out_items: &mut u64,
    out_subdirs: &mut Vec<PathBuf>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut local_count: u64 = 0;
    for dent_res in read_dir {
        if (local_count & (CANCEL_CHECK_STRIDE - 1)) == 0 && cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(dent) = dent_res else {
            continue;
        };
        local_count += 1;
        let path = dent.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            *out_items = out_items.saturating_add(1);
        } else if ft.is_dir() {
            let dev = meta.dev();
            let dev_allowed = dev == root_dev || data_dev == Some(dev);
            if !dev_allowed || is_skipped_virtual_or_mirror(&path, inside_data_volume) {
                continue;
            }
            *out_items = out_items.saturating_add(1);
            *out_bytes = out_bytes.saturating_add(meta.blocks().saturating_mul(512));
            out_subdirs.push(path);
        } else {
            *out_items = out_items.saturating_add(1);
            if meta.nlink() > 1 {
                if !seen_hardlinks.lock().unwrap().insert((meta.dev(), meta.ino())) {
                    continue;
                }
            }
            *out_bytes = out_bytes.saturating_add(meta.blocks().saturating_mul(512));
        }
    }
    if local_count > 0 {
        visited_entries.fetch_add(local_count, Ordering::Relaxed);
    }
}

fn normalize_absolute_path(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty()
        || !path.is_absolute()
        || path.as_os_str().as_bytes().contains(&0)
    {
        return None;
    }

    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if out != Path::new("/") {
                    out.pop();
                }
            }
            Component::Normal(seg) => out.push(seg),
            Component::Prefix(_) => return None,
        }
    }
    if out.as_os_str().is_empty() {
        return None;
    }
    Some(out)
}

fn lowercase_components(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

fn is_protected_normalized(normalized: &Path) -> bool {
    let comps = lowercase_components(normalized);

    // Root directory `/`
    if comps.is_empty() {
        return true;
    }

    let first = comps[0].as_str();

    // Immutable / core OS trees: reject the root and any descendant inside them.
    if matches!(first, "system" | "usr" | "bin" | "sbin" | "etc" | "dev") {
        return true;
    }
    if first == "private" && comps.get(1).is_some_and(|s| s == "etc") {
        return true;
    }

    // Protected top-level roots themselves (children such as `/Applications/Old.app` or
    // `/Library/Caches/foo` remain trashable where appropriate).
    if comps.len() == 1
        && matches!(
            first,
            "library"
                | "applications"
                | "var"
                | "private"
                | "volumes"
                | "users"
                | "tmp"
                | "cores"
                | "opt"
        )
    {
        return true;
    }

    // Protected two-level roots: `/private/var`, `/private/tmp`, `/Volumes/<mount>`, `/Users/<user>`.
    if comps.len() == 2 {
        if first == "private" && matches!(comps[1].as_str(), "var" | "tmp") {
            return true;
        }
        if matches!(first, "volumes" | "users") {
            return true;
        }
    }

    // Explicitly protect `$HOME` itself, any ancestor of `$HOME`, and `$HOME/Library` itself.
    let home = default_disk_root();
    if let Some(norm_home) = normalize_absolute_path(&home) {
        let home_comps = lowercase_components(&norm_home);
        if !home_comps.is_empty() {
            if comps == home_comps {
                return true;
            }
            if comps.len() < home_comps.len() && home_comps.starts_with(&comps) {
                return true;
            }
            if comps.len() == home_comps.len() + 1
                && comps.starts_with(&home_comps)
                && comps[home_comps.len()] == "library"
            {
                return true;
            }
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempTree {
        root: PathBuf,
    }

    impl TempTree {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let root = std::env::temp_dir().join(format!(
                "featherhub_disk_mgr_test_{label}_{}_{}",
                std::process::id(),
                nanos
            ));
            fs::create_dir_all(&root).expect("create temp test tree");
            Self { root }
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn write_bytes(path: &Path, size: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        let mut f = fs::File::create(path).expect("create test file");
        let chunk = vec![0x5Au8; 4096];
        let mut remaining = size;
        while remaining > 0 {
            let n = remaining.min(chunk.len());
            f.write_all(&chunk[..n]).expect("write test bytes");
            remaining -= n;
        }
        f.sync_all().expect("sync test file");
    }

    #[test]
    fn scan_directory_sizes_handles_nesting_symlinks_hardlinks_and_cancel() {
        let tree = TempTree::new("scan");
        let outside = TempTree::new("outside");

        // Outside large file (256 KB) that a symlink inside `tree` will point to.
        let outside_big = outside.root.join("huge_external.bin");
        write_bytes(&outside_big, 256 * 1024);

        // Nested subdir with 2 files + 1 hardlink (must NOT be double-counted!) + 1 symlink (must NOT be followed!).
        let sub_a = tree.root.join("alpha");
        let file_a1 = sub_a.join("deep/nested/file1.bin");
        let file_a2 = sub_a.join("file2.txt");
        write_bytes(&file_a1, 16 * 1024);
        write_bytes(&file_a2, 8 * 1024);

        let hardlink_a1 = sub_a.join("deep/hardlink_to_file1.bin");
        fs::hard_link(&file_a1, &hardlink_a1).expect("create hardlink");

        let symlink_to_outside = sub_a.join("link_to_huge.bin");
        symlink(&outside_big, &symlink_to_outside).expect("create symlink to outside file");

        let symlink_to_dir = sub_a.join("link_to_outside_dir");
        symlink(&outside.root, &symlink_to_dir).expect("create symlink to outside dir");

        // Direct regular file in root (64 KB).
        let direct_big = tree.root.join("zeta_large.dat");
        write_bytes(&direct_big, 64 * 1024);

        // Direct symlink in root pointing to outside huge file.
        let direct_symlink = tree.root.join("root_link.bin");
        symlink(&outside_big, &direct_symlink).expect("create direct symlink");

        let expected_a1 = entry_allocated_bytes(&fs::symlink_metadata(&file_a1).unwrap());
        let expected_a2 = entry_allocated_bytes(&fs::symlink_metadata(&file_a2).unwrap());
        let expected_direct = entry_allocated_bytes(&fs::symlink_metadata(&direct_big).unwrap());
        let expected_alpha_total = expected_a1 + expected_a2;

        let cancel = AtomicBool::new(false);
        let snap = scan_directory_sizes(&tree.root, &cancel);

        assert!(!snap.truncated);
        assert_eq!(snap.root_dir, tree.root);
        assert!(snap.volume.total_bytes > 0);
        assert_eq!(snap.entries.len(), 3);

        // Default sort is Size descending: zeta_large.dat (64 KB) > alpha (24 KB) > root_link.bin (0 B).
        assert_eq!(snap.entries[0].name, "zeta_large.dat");
        assert!(!snap.entries[0].is_dir);
        assert!(!snap.entries[0].is_symlink);
        assert_eq!(snap.entries[0].ext, "dat");
        assert_eq!(snap.entries[0].size_bytes, expected_direct);
        assert_eq!(snap.entries[0].item_count, 1);

        assert_eq!(snap.entries[1].name, "alpha");
        assert!(snap.entries[1].is_dir);
        assert!(!snap.entries[1].is_symlink);
        assert_eq!(snap.entries[1].ext, "dir");
        assert_eq!(
            snap.entries[1].size_bytes, expected_alpha_total,
            "hardlink must not be double-counted and symlinks must not be followed"
        );
        assert!(snap.entries[1].item_count >= 5);

        assert_eq!(snap.entries[2].name, "root_link.bin");
        assert!(!snap.entries[2].is_dir);
        assert!(snap.entries[2].is_symlink);
        assert!(
            snap.entries[2].size_bytes < 64 * 1024,
            "direct symlink must not report target file size"
        );

        assert_eq!(
            snap.scanned_total_bytes,
            expected_direct + expected_alpha_total + snap.entries[2].size_bytes
        );
        let ratio_sum: f64 = snap.entries.iter().map(|e| e.share_ratio).sum();
        assert!((ratio_sum - 1.0).abs() < 1e-6);
        for e in &snap.entries {
            assert!((0.0..=1.0).contains(&e.share_ratio));
        }

        // Pre-set cancellation flag aborts immediately with truncated == true.
        let cancelled = AtomicBool::new(true);
        let cancelled_snap = scan_directory_sizes(&tree.root, &cancelled);
        assert!(cancelled_snap.truncated);
        assert!(cancelled_snap.entries.is_empty());
    }

    #[test]
    fn is_safe_to_trash_protects_system_and_home_roots() {
        let home = default_disk_root();

        for protected in [
            "/",
            "/System",
            "/system",
            "/System/Library",
            "/Library",
            "/Applications",
            "/applications",
            "/usr",
            "/usr/bin",
            "/bin",
            "/sbin",
            "/var",
            "/etc",
            "/etc/hosts",
            "/private",
            "/private/etc/hosts",
            "/private/var",
            "/private/tmp",
            "/Volumes",
            "/Volumes/Macintosh HD",
            "/Users",
            "relative/path.txt",
            "",
        ] {
            assert!(
                !is_safe_to_trash(Path::new(protected)),
                "expected '{protected}' to be protected from trashing"
            );
        }

        assert!(!is_safe_to_trash(&home), "$HOME root must be protected");
        assert!(
            !is_safe_to_trash(&home.join("Downloads").join("..")),
            "parent traversal resolving to $HOME must be protected"
        );
        assert!(
            !is_safe_to_trash(&home.join("Library")),
            "$HOME/Library root must be protected"
        );
        assert!(
            !is_safe_to_trash(&home.join("Downloads")),
            "$HOME/Downloads root itself must be protected"
        );

        assert!(
            is_safe_to_trash(&home.join("Downloads").join("temp.zip")),
            "$HOME/Downloads/temp.zip should be permitted"
        );
        assert!(
            is_safe_to_trash(&home.join("Library/Caches/example-cache")),
            "cache subdirectories under $HOME/Library/Caches should be permitted"
        );
        assert!(
            is_safe_to_trash(Path::new("/Applications/ExampleUnused.app")),
            "individual app bundles under /Applications should be permitted"
        );

        // `move_to_trash` must refuse protected or missing paths cleanly without touching Trash.
        assert!(move_to_trash(Path::new("/")).is_err());
        assert!(move_to_trash(&home).is_err());
        assert!(
            move_to_trash(&std::env::temp_dir().join("featherhub_definitely_missing_file.tmp"))
                .is_err()
        );
        assert!(reveal_in_finder(Path::new("")).is_err());
        assert!(
            reveal_in_finder(&std::env::temp_dir().join("featherhub_definitely_missing_file.tmp"))
                .is_err()
        );
    }

    #[test]
    fn scan_directory_sizes_handles_deep_nesting_iteratively() {
        let tree = TempTree::new("deep");
        let mut cur = tree.root.clone();
        for i in 0..80 {
            cur.push(format!("lvl{i}"));
        }
        fs::create_dir_all(&cur).expect("create deep hierarchy");
        let leaf = cur.join("payload.bin");
        write_bytes(&leaf, 8192);
        let expected = entry_allocated_bytes(&fs::symlink_metadata(&leaf).unwrap());

        let snap = scan_directory_sizes(&tree.root, &AtomicBool::new(false));
        assert!(!snap.truncated);
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.entries[0].name, "lvl0");
        assert_eq!(snap.entries[0].size_bytes, expected);
        assert_eq!(snap.entries[0].item_count, 80); // 79 subdirs + 1 leaf file
    }

    #[test]
    fn format_disk_bytes_sort_entries_and_volume_summary_work() {
        assert_eq!(format_disk_bytes(0), "0 B");
        assert_eq!(format_disk_bytes(512), "512 B");
        assert_eq!(format_disk_bytes(36_000), "36 KB");
        assert_eq!(format_disk_bytes(482_000_000), "482 MB");
        assert_eq!(format_disk_bytes(12_400_000_000), "12.4 GB");
        assert_eq!(format_disk_bytes(1_500_000_000_000), "1.50 TB");

        assert_eq!(DiskViewMode::Browse.toggle(), DiskViewMode::Files);
        assert_eq!(DiskViewMode::Files.toggle(), DiskViewMode::Browse);
        assert_eq!(DiskSortBy::Size.next(), DiskSortBy::Modified);
        assert_eq!(DiskSortBy::Modified.next(), DiskSortBy::Name);
        assert_eq!(DiskSortBy::Name.next(), DiskSortBy::Size);

        let home = default_disk_root();
        if home != Path::new("/") {
            assert_eq!(compact_display_path(&home), "~");
            assert_eq!(
                compact_display_path(&home.join("Downloads/archive.zip")),
                "~/Downloads/archive.zip"
            );
        }
        assert_eq!(compact_display_path(Path::new("/Applications")), "/Applications");

        let mut items = vec![
            DiskEntry {
                path: PathBuf::from("/tmp/b.txt"),
                name: "b.txt".to_string(),
                parent_display: "/tmp".to_string(),
                is_dir: false,
                is_symlink: false,
                size_bytes: 200,
                item_count: 1,
                modified_unix: 1000,
                ext: "txt".to_string(),
                share_ratio: 0.0,
                can_trash: true,
            },
            DiskEntry {
                path: PathBuf::from("/tmp/A.log"),
                name: "A.log".to_string(),
                parent_display: "/tmp".to_string(),
                is_dir: false,
                is_symlink: false,
                size_bytes: 500,
                item_count: 1,
                modified_unix: 500,
                ext: "log".to_string(),
                share_ratio: 0.0,
                can_trash: true,
            },
            DiskEntry {
                path: PathBuf::from("/tmp/c.bin"),
                name: "c.bin".to_string(),
                parent_display: "/tmp".to_string(),
                is_dir: false,
                is_symlink: false,
                size_bytes: 100,
                item_count: 1,
                modified_unix: 2000,
                ext: "bin".to_string(),
                share_ratio: 0.0,
                can_trash: true,
            },
        ];

        sort_disk_entries(&mut items, DiskSortBy::Size);
        assert_eq!(
            items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
            vec!["A.log", "b.txt", "c.bin"]
        );

        sort_disk_entries(&mut items, DiskSortBy::Modified);
        assert_eq!(
            items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
            vec!["c.bin", "b.txt", "A.log"]
        );

        sort_disk_entries(&mut items, DiskSortBy::Name);
        assert_eq!(
            items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
            vec!["A.log", "b.txt", "c.bin"]
        );

        let vol = query_volume_summary(Path::new("/"));
        assert!(vol.total_bytes > 0, "root volume total bytes must be > 0");
        assert!(vol.free_bytes <= vol.total_bytes);
        assert_eq!(vol.used_bytes, vol.total_bytes - vol.free_bytes);
        assert!((0.0..=100.0).contains(&vol.used_percent));
        assert!(!vol.mount_path.is_empty());

        let roots = quick_disk_roots();
        assert_eq!(roots.len(), 5);
    }

    #[test]
    fn path_breadcrumbs_handles_home_nested_and_root_paths() {
        let home = default_disk_root();
        let root_crumbs = path_breadcrumbs(Path::new("/"));
        assert_eq!(root_crumbs.len(), 1);
        assert_eq!(root_crumbs[0].label, "/");
        assert_eq!(root_crumbs[0].path, PathBuf::from("/"));

        let app_crumbs = path_breadcrumbs(Path::new("/Applications/Utilities"));
        assert_eq!(
            app_crumbs.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            vec!["/", "Applications", "Utilities"]
        );
        assert_eq!(app_crumbs[1].path, PathBuf::from("/Applications"));

        if home != Path::new("/") {
            let nested = home.join("Library").join("Caches");
            let home_crumbs = path_breadcrumbs(&nested);
            assert_eq!(
                home_crumbs.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
                vec!["~", "Library", "Caches"]
            );
            assert_eq!(home_crumbs[0].path, home);
            assert_eq!(home_crumbs[1].path, home.join("Library"));
            assert_eq!(home_crumbs[2].path, nested);
        }

        let places = disk_quick_locations();
        assert!(places.iter().any(|(_, p)| p == Path::new("/")));
        assert!(places.iter().any(|(_, p)| p == &home));
    }

    #[test]
    fn resolve_path_query_candidates_completes_directories_and_ignores_plain_queries() {
        assert!(resolve_path_query_candidates("downloads", 10).is_empty());

        let tree = TempTree::new("path_jump");
        fs::create_dir_all(tree.root.join("Alpha")).expect("create Alpha");
        fs::create_dir_all(tree.root.join("Archive")).expect("create Archive");
        fs::create_dir_all(tree.root.join("Beta")).expect("create Beta");
        write_bytes(&tree.root.join("Almanac.txt"), 128);

        let partial = format!("{}/al", tree.root.display());
        let hits = resolve_path_query_candidates(&partial, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, tree.root.join("Alpha"));
        assert_eq!(hits[0].ext, "jump");

        let slash = format!("{}/", tree.root.display());
        let all_hits = resolve_path_query_candidates(&slash, 10);
        assert_eq!(all_hits[0].path, tree.root);
        assert!(all_hits.iter().any(|e| e.path == tree.root.join("Alpha")));
        assert!(all_hits.iter().any(|e| e.path == tree.root.join("Archive")));
        assert!(all_hits.iter().any(|e| e.path == tree.root.join("Beta")));
        assert!(!all_hits.iter().any(|e| e.path == tree.root.join("Almanac.txt")));
    }

    #[test]
    fn search_files_with_sizes_empty_query_lists_direct_files_cleanly() {
        let tree = TempTree::new("search_empty");
        write_bytes(&tree.root.join("small.txt"), 4096);
        write_bytes(&tree.root.join("big.bin"), 32 * 1024);
        fs::create_dir_all(tree.root.join("subdir")).expect("create subdir");

        let results = search_files_with_sizes(&tree.root, "", DiskSortBy::Size, 10);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].name, "big.bin");
        assert_eq!(results[1].name, "small.txt");
        assert!((results[0].share_ratio - 1.0).abs() < 1e-6);
        assert!(results[1].share_ratio > 0.0 && results[1].share_ratio < 1.0);
    }

    #[test]
    fn diagnose_disk_cleanup_groups_safety_buckets_totals_and_roundtrips_serde() {
        let home = TempTree::new("cleanup_diag");

        // SafeCache candidates (including Homebrew under Library/Caches — must not double-count!)
        write_bytes(&home.root.join("Library/Caches/app-cache/blob.dat"), 32 * 1024);
        write_bytes(
            &home.root.join("Library/Caches/Homebrew/bottle.tar.gz"),
            48 * 1024,
        );
        // Tiny cache below threshold should be excluded
        write_bytes(&home.root.join(".npm/tiny.json"), 512);

        // Rebuildable candidate
        write_bytes(
            &home.root.join(".cargo/registry/cache/crate.crate"),
            64 * 1024,
        );

        // ReviewNeeded: Downloads with one large direct file + remaining files
        write_bytes(&home.root.join("Downloads/installer.dmg"), 128 * 1024);
        write_bytes(&home.root.join("Downloads/notes/misc.bin"), 24 * 1024);

        let cancel = AtomicBool::new(false);
        // Use small thresholds (16 KB finding min, 96 KB large download min) for fast deterministic testing.
        let report = diagnose_disk_cleanup_for_home(&home.root, &cancel, 16 * 1024, 96 * 1024);

        assert_eq!(report.read_only_note, READ_ONLY_CLEANUP_NOTE);
        assert!(report.volume.total_bytes > 0);
        // Sorted descending by size_bytes
        for win in report.findings.windows(2) {
            assert!(win[0].size_bytes >= win[1].size_bytes);
        }

        let categories: Vec<&str> = report.findings.iter().map(|f| f.category.as_str()).collect();
        assert!(categories.contains(&"user_caches"));
        assert!(categories.contains(&"homebrew_cache"));
        assert!(categories.contains(&"cargo_registry"));
        assert!(categories.contains(&"downloads_large_file"));
        assert!(categories.contains(&"downloads"));
        assert!(!categories.contains(&"npm_cache"));

        // Verify exact non-double-counted bucket sums
        let sum_safe: u64 = report
            .findings
            .iter()
            .filter(|f| f.safety == CleanupSafety::SafeCache)
            .map(|f| f.size_bytes)
            .sum();
        let sum_rebuild: u64 = report
            .findings
            .iter()
            .filter(|f| f.safety == CleanupSafety::Rebuildable)
            .map(|f| f.size_bytes)
            .sum();
        let sum_review: u64 = report
            .findings
            .iter()
            .filter(|f| f.safety == CleanupSafety::ReviewNeeded)
            .map(|f| f.size_bytes)
            .sum();

        assert_eq!(report.safe_cache_bytes, sum_safe);
        assert_eq!(report.rebuildable_bytes, sum_rebuild);
        assert_eq!(report.review_needed_bytes, sum_review);
        assert_eq!(
            report.total_reclaimable_bytes,
            sum_safe + sum_rebuild + sum_review
        );

        // Verify user_caches did NOT double-count Homebrew cache
        let caches_sz = report
            .findings
            .iter()
            .find(|f| f.category == "user_caches")
            .unwrap()
            .size_bytes;
        let brew_sz = report
            .findings
            .iter()
            .find(|f| f.category == "homebrew_cache")
            .unwrap()
            .size_bytes;
        assert!(
            caches_sz < brew_sz,
            "user_caches ({caches_sz}) should exclude homebrew_cache ({brew_sz})"
        );

        // Serde roundtrip on DiskCleanupReport, DiskVolumeSummary, DiskEntry
        let json = serde_json::to_string(&report).expect("serialize DiskCleanupReport");
        assert!(json.contains("\"safe_cache\""));
        assert!(json.contains("\"rebuildable\""));
        assert!(json.contains("\"review_needed\""));
        let parsed: DiskCleanupReport =
            serde_json::from_str(&json).expect("deserialize DiskCleanupReport");
        assert_eq!(parsed.findings.len(), report.findings.len());
        assert_eq!(parsed.total_reclaimable_bytes, report.total_reclaimable_bytes);

        // Pre-cancelled report returns empty findings immediately
        let cancelled = AtomicBool::new(true);
        let empty = diagnose_disk_cleanup_for_home(&home.root, &cancelled, 16 * 1024, 96 * 1024);
        assert!(empty.findings.is_empty());
        assert_eq!(empty.total_reclaimable_bytes, 0);
    }

    #[test]
    #[ignore]
    fn live_benchmark_home_and_root() {
        let cancel = AtomicBool::new(false);
        for target in [default_disk_root(), PathBuf::from("/")] {
            let snap = scan_directory_sizes(&target, &cancel);
            eprintln!(
                "=== {} === scan_ms={}ms truncated={} scanned_total={} vol={}/{} ({:.1}% used, {} free)",
                compact_display_path(&target),
                snap.scan_ms,
                snap.truncated,
                format_disk_bytes(snap.scanned_total_bytes),
                format_disk_bytes(snap.volume.used_bytes),
                format_disk_bytes(snap.volume.total_bytes),
                snap.volume.used_percent,
                format_disk_bytes(snap.volume.free_bytes),
            );
            for e in snap.entries.iter().take(8) {
                eprintln!(
                    "  {:24} {:>10}  ({} items, {:.1}%)",
                    e.name,
                    format_disk_bytes(e.size_bytes),
                    e.item_count,
                    e.share_ratio * 100.0
                );
            }
        }
    }
}
