//! Pure application-logic safety guards shared across all 4 Tachyon Suite apps:
//! - TachyonHub: Trash path guard, process termination guard, integer-safe window snap bounds
//! - TachyonNotch: Display-sleep policy guard, low-battery awake suppression, compact priority
//! - TachyonMixer: NaN/bounds-safe volume gain clamping and mute zeroing

/// Critical macOS system processes that must never be terminated by the Task Manager.
pub const PROTECTED_PROCESS_NAMES: &[&str] = &[
    "Finder",
    "Dock",
    "WindowServer",
    "loginwindow",
    "SystemUIServer",
    "ControlCenter",
    "launchd",
];

/// Returns `true` iff `name` matches a critical macOS system process.
pub fn is_critical_system_process(name: &str) -> bool {
    PROTECTED_PROCESS_NAMES.contains(&name)
}

/// Fail-closed path guard before moving an item to macOS Trash in TachyonHub's
/// Disk Explorer.
///
/// Rejects:
/// - empty or non-absolute paths, control characters, `.` or `..` segments
/// - `/` and protected system roots (`/System`, `/Applications`, `/Library`,
///   `/usr`, `/bin`, `/sbin`, `/etc`, `/var`, `/private`, `/Volumes`, `/Users`,
///   `/tmp`, `/dev`, `/cores`)
/// - every path inside immutable OS trees (`/System`, `/usr`, `/bin`, `/sbin`,
///   `/etc`, `/private/etc`, `/dev`)
/// - `home_dir` itself, ancestors of `home_dir`, and critical top-level user
///   directories inside `home_dir`
pub fn is_safe_to_trash_path(path: &str, home_dir: &str) -> bool {
    if path.is_empty() || !path.starts_with('/') || path.chars().any(|c| c.is_control()) {
        return false;
    }
    if home_dir.is_empty()
        || !home_dir.starts_with('/')
        || home_dir.chars().any(|c| c.is_control())
    {
        return false;
    }

    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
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

    if normalized == norm_home || norm_home.starts_with(&format!("{normalized}/")) {
        return false;
    }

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

/// Process termination safety guard for TachyonHub's Task Manager.
///
/// Strictly refuses terminating kernel/init (`pid <= 1`), TachyonHub itself
/// (`pid == self_pid`), or any critical macOS system process.
#[inline]
pub const fn is_safe_to_terminate(pid: i32, self_pid: i32, is_critical_system: bool) -> bool {
    pid > 1 && pid != self_pid && !is_critical_system
}

/// TachyonNotch Screen-Off guard: immediate display sleep is permitted iff
/// `allow_display_sleep == true` (`allow_display_sleep == false => false`).
#[inline]
pub const fn can_trigger_display_sleep(allow_display_sleep: bool) -> bool {
    allow_display_sleep
}

/// TachyonNotch Keep Awake assertion guard: IOKit sleep-prevention assertions
/// are held iff low-battery suppression is inactive AND either manual Keep
/// Awake or Pomodoro-linked Keep Awake is active.
///
/// Invariant: `low_battery_suppressed => false`.
#[inline]
pub const fn should_hold_awake_assertions(
    user_awake: bool,
    pomodoro_linked: bool,
    low_battery_suppressed: bool,
) -> bool {
    !low_battery_suppressed && (user_awake || pomodoro_linked)
}

/// Closed-notch compact status indicator priority.
///
/// Declaration order defines the strict total order:
/// `Pomodoro > Timer > Awake > None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CompactPriority {
    None,
    Awake,
    Timer,
    Pomodoro,
}

/// Resolves which indicator occupies TachyonNotch's closed compact view using
/// the proven total priority order `Pomodoro > Timer > Awake > None`.
#[inline]
pub const fn resolve_compact_priority(
    pomo_active: bool,
    timer_active: bool,
    awake_active: bool,
) -> CompactPriority {
    if pomo_active {
        CompactPriority::Pomodoro
    } else if timer_active {
        CompactPriority::Timer
    } else if awake_active {
        CompactPriority::Awake
    } else {
        CompactPriority::None
    }
}

/// Integer screen or window bounding rectangle in display coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SnapBounds {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

/// Computes integer-safe window snap bounds strictly contained inside `screen`.
///
/// Returns `None` if `screen` has non-positive dimensions, any denominator is
/// non-positive, any numerator is outside `0..=den`, the horizontal or vertical
/// fractions sum above `1` (`x_num/x_den + w_num/w_den > 1` or
/// `y_num/y_den + h_num/h_den > 1`), or coordinate addition would overflow `i64`.
///
/// When `Some(out)` is returned, it is guaranteed that:
/// - `out.w >= 0 && out.h >= 0`
/// - `out.x >= screen.x && out.x + out.w <= screen.x + screen.w`
/// - `out.y >= screen.y && out.y + out.h <= screen.y + screen.h`
#[allow(clippy::too_many_arguments)]
pub fn compute_snap_bounds(
    screen: SnapBounds,
    x_num: i64,
    x_den: i64,
    w_num: i64,
    w_den: i64,
    y_num: i64,
    y_den: i64,
    h_num: i64,
    h_den: i64,
) -> Option<SnapBounds> {
    if screen.w <= 0 || screen.h <= 0 {
        return None;
    }
    if x_den <= 0 || w_den <= 0 || y_den <= 0 || h_den <= 0 {
        return None;
    }
    if x_num < 0 || x_num > x_den || w_num < 0 || w_num > w_den {
        return None;
    }
    if y_num < 0 || y_num > y_den || h_num < 0 || h_num > h_den {
        return None;
    }

    // Ensure screen extents themselves do not overflow i64.
    screen.x.checked_add(screen.w)?;
    screen.y.checked_add(screen.h)?;

    let x_lhs = (x_num as i128) * (w_den as i128) + (w_num as i128) * (x_den as i128);
    let x_rhs = (x_den as i128) * (w_den as i128);
    if x_lhs > x_rhs {
        return None;
    }

    let y_lhs = (y_num as i128) * (h_den as i128) + (h_num as i128) * (y_den as i128);
    let y_rhs = (y_den as i128) * (h_den as i128);
    if y_lhs > y_rhs {
        return None;
    }

    let dx = (((screen.w as i128) * (x_num as i128)) / (x_den as i128)) as i64;
    let w = (((screen.w as i128) * (w_num as i128)) / (w_den as i128)) as i64;
    let dy = (((screen.h as i128) * (y_num as i128)) / (y_den as i128)) as i64;
    let h = (((screen.h as i128) * (h_num as i128)) / (h_den as i128)) as i64;

    let x = screen.x.checked_add(dx)?;
    let y = screen.y.checked_add(dy)?;

    Some(SnapBounds { x, y, w, h })
}

/// Clamps a raw floating-point audio volume scalar safely into `[0.0, max_gain]`.
///
/// Any non-finite (`NaN`, `±inf`) or negative `raw` value fails safely to `0.0`.
/// If `max_gain` is non-finite or `<= 0.0`, returns `0.0`.
#[inline]
pub fn clamp_volume_scalar(raw: f64, max_gain: f64) -> f64 {
    if !max_gain.is_finite() || max_gain <= 0.0 {
        return 0.0;
    }
    if !raw.is_finite() || raw <= 0.0 {
        return 0.0;
    }
    if raw > max_gain {
        max_gain
    } else {
        raw
    }
}

/// Computes the effective audio gain scalar given `gain` and `muted`.
///
/// Invariant: `muted == true` always yields `0.0`; non-finite or negative gain
/// also fails safely to `0.0`.
#[inline]
pub fn effective_volume_gain(gain: f64, muted: bool) -> f64 {
    if muted || !gain.is_finite() || gain <= 0.0 {
        0.0
    } else {
        gain
    }
}

/// Integer percentage gain clamp (`0..=max_pct`, e.g. `0..=200` for 0%..200%).
#[inline]
pub const fn clamp_volume_pct(raw_pct: u32, max_pct: u32) -> u32 {
    if raw_pct > max_pct {
        max_pct
    } else {
        raw_pct
    }
}

/// Effective integer percentage gain (`muted == true => 0`).
#[inline]
pub const fn effective_volume_pct(pct: u32, muted: bool) -> u32 {
    if muted {
        0
    } else {
        pct
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_path_guard_blocks_system_roots_and_traversal() {
        let home = "/Users/alice";
        assert!(!is_safe_to_trash_path("/", home));
        assert!(!is_safe_to_trash_path(home, home));
        assert!(!is_safe_to_trash_path("/Users", home));
        assert!(!is_safe_to_trash_path("/System", home));
        assert!(!is_safe_to_trash_path("/System/Library/CoreServices", home));
        assert!(!is_safe_to_trash_path("/Applications", home));
        assert!(!is_safe_to_trash_path("/Library", home));
        assert!(!is_safe_to_trash_path("/usr/bin/ls", home));
        assert!(!is_safe_to_trash_path("/bin/sh", home));
        assert!(!is_safe_to_trash_path("/sbin/mount", home));
        assert!(!is_safe_to_trash_path("/etc/hosts", home));
        assert!(!is_safe_to_trash_path("/var", home));
        assert!(!is_safe_to_trash_path("/private", home));
        assert!(!is_safe_to_trash_path("/Users/alice/Downloads/../.ssh", home));
        assert!(!is_safe_to_trash_path("/Users/alice/Downloads", home));
        assert!(!is_safe_to_trash_path("relative/path", home));

        assert!(is_safe_to_trash_path("/Users/alice/Downloads/archive.zip", home));
        assert!(is_safe_to_trash_path("/Users/alice/Library/Caches/com.example.cache", home));
    }

    #[test]
    fn terminate_guard_blocks_init_self_and_critical_procs() {
        assert!(!is_safe_to_terminate(0, 500, false));
        assert!(!is_safe_to_terminate(1, 500, false));
        assert!(!is_safe_to_terminate(-10, 500, false));
        assert!(!is_safe_to_terminate(500, 500, false));
        assert!(!is_safe_to_terminate(600, 500, true));
        assert!(is_safe_to_terminate(600, 500, false));
        assert!(is_critical_system_process("WindowServer"));
        assert!(!is_critical_system_process("Calculator"));
    }

    #[test]
    fn notch_awake_display_sleep_and_compact_priority() {
        assert!(!can_trigger_display_sleep(false));
        assert!(can_trigger_display_sleep(true));

        assert!(!should_hold_awake_assertions(true, true, true));
        assert!(!should_hold_awake_assertions(false, false, false));
        assert!(should_hold_awake_assertions(true, false, false));
        assert!(should_hold_awake_assertions(false, true, false));

        assert!(CompactPriority::Pomodoro > CompactPriority::Timer);
        assert!(CompactPriority::Timer > CompactPriority::Awake);
        assert!(CompactPriority::Awake > CompactPriority::None);

        assert_eq!(resolve_compact_priority(true, true, true), CompactPriority::Pomodoro);
        assert_eq!(resolve_compact_priority(false, true, true), CompactPriority::Timer);
        assert_eq!(resolve_compact_priority(false, false, true), CompactPriority::Awake);
        assert_eq!(resolve_compact_priority(false, false, false), CompactPriority::None);
    }

    #[test]
    fn snap_bounds_containment_and_rejection() {
        let screen = SnapBounds {
            x: -1440,
            y: 25,
            w: 1440,
            h: 875,
        };
        // Right two-thirds
        let out = compute_snap_bounds(screen, 1, 3, 2, 3, 0, 1, 1, 1).unwrap();
        assert!(out.w >= 0 && out.h >= 0);
        assert!(out.x >= screen.x && out.x + out.w <= screen.x + screen.w);
        assert!(out.y >= screen.y && out.y + out.h <= screen.y + screen.h);
        assert_eq!(out.x, -960);
        assert_eq!(out.w, 960);

        // Overflowing fraction sums or invalid denominators fail cleanly
        assert!(compute_snap_bounds(screen, 2, 3, 2, 3, 0, 1, 1, 1).is_none());
        assert!(compute_snap_bounds(screen, 0, 0, 1, 2, 0, 1, 1, 1).is_none());
        assert!(compute_snap_bounds(
            SnapBounds { x: 0, y: 0, w: 0, h: 900 },
            0, 1, 1, 2, 0, 1, 1, 1
        ).is_none());
        // Extreme i64::MAX origin overflows checked_add and fails safely with None
        assert!(compute_snap_bounds(
            SnapBounds { x: i64::MAX, y: 0, w: 100, h: 100 },
            0, 1, 1, 2, 0, 1, 1, 1
        ).is_none());
        // Mixed denominators (1/3 + 1/2 = 5/6 <= 1) stay strictly contained
        let mixed = compute_snap_bounds(screen, 1, 3, 1, 2, 1, 4, 3, 4).unwrap();
        assert!(mixed.x >= screen.x && mixed.x + mixed.w <= screen.x + screen.w);
        assert!(mixed.y >= screen.y && mixed.y + mixed.h <= screen.y + screen.h);
    }

    #[test]
    fn volume_scalar_and_mute_guards() {
        assert_eq!(clamp_volume_scalar(f64::NAN, 1.5), 0.0);
        assert_eq!(clamp_volume_scalar(f64::INFINITY, 1.5), 0.0);
        assert_eq!(clamp_volume_scalar(f64::NEG_INFINITY, 1.5), 0.0);
        assert_eq!(clamp_volume_scalar(-0.5, 1.5), 0.0);
        assert_eq!(clamp_volume_scalar(0.75, 1.5), 0.75);
        assert_eq!(clamp_volume_scalar(2.5, 1.5), 1.5);
        assert_eq!(clamp_volume_scalar(0.5, -1.0), 0.0);

        assert_eq!(effective_volume_gain(1.25, true), 0.0);
        assert_eq!(effective_volume_gain(1.25, false), 1.25);
        assert_eq!(effective_volume_gain(f64::NAN, false), 0.0);

        assert_eq!(clamp_volume_pct(250, 200), 200);
        assert_eq!(clamp_volume_pct(100, 200), 100);
        assert_eq!(effective_volume_pct(150, true), 0);
        assert_eq!(effective_volume_pct(150, false), 150);
    }
}
