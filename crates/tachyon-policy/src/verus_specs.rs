//! Verus / PDD Kit formal specifications and machine-checked proofs for
//! `tachyon-policy`.
//!
//! Compiled and verified exclusively under `cargo verus verify`
//! (`#[cfg(verus_only)]`), while keeping normal `cargo build` / `cargo test`
//! builds zero-dependency and warning-free.

use vstd::prelude::*;

verus! {

// ============================================================================
// 1. IAM Deny-Overrides-Allow & Fail-Closed Default
// ============================================================================

#[derive(PartialEq, Eq)]
pub enum VerifiedAccessDecision {
    Allowed,
    DeniedImplicit,
    DeniedExplicit,
}

pub open spec fn spec_evaluate_iam_access(
    explicit_deny: bool,
    explicit_allow: bool,
    default_allow: bool,
) -> VerifiedAccessDecision {
    if explicit_deny {
        VerifiedAccessDecision::DeniedExplicit
    } else if explicit_allow {
        VerifiedAccessDecision::Allowed
    } else if default_allow {
        VerifiedAccessDecision::Allowed
    } else {
        VerifiedAccessDecision::DeniedImplicit
    }
}

pub fn verified_evaluate_iam_access(
    explicit_deny: bool,
    explicit_allow: bool,
    default_allow: bool,
) -> (decision: VerifiedAccessDecision)
    ensures
        decision == spec_evaluate_iam_access(explicit_deny, explicit_allow, default_allow),
        explicit_deny ==> decision == VerifiedAccessDecision::DeniedExplicit,
        (!explicit_deny && explicit_allow) ==> decision == VerifiedAccessDecision::Allowed,
        (!explicit_deny && !explicit_allow && !default_allow)
            ==> decision == VerifiedAccessDecision::DeniedImplicit,
{
    if explicit_deny {
        VerifiedAccessDecision::DeniedExplicit
    } else if explicit_allow {
        VerifiedAccessDecision::Allowed
    } else if default_allow {
        VerifiedAccessDecision::Allowed
    } else {
        VerifiedAccessDecision::DeniedImplicit
    }
}

pub proof fn lemma_iam_deny_always_overrides_allow(explicit_allow: bool, default_allow: bool)
    ensures
        spec_evaluate_iam_access(true, explicit_allow, default_allow)
            == VerifiedAccessDecision::DeniedExplicit,
{
}

pub proof fn lemma_iam_fail_closed_when_default_deny()
    ensures
        spec_evaluate_iam_access(false, false, false)
            == VerifiedAccessDecision::DeniedImplicit,
{
}

// ============================================================================
// 2. Async Polyfill Task State Machine, TTL Clamping & Capacity Bounds
// ============================================================================

pub const VERIFIED_MIN_TASK_TTL_MS: u64 = 5_000;
pub const VERIFIED_MAX_TASK_TTL_MS: u64 = 3_600_000;

#[derive(PartialEq, Eq)]
pub enum VerifiedTaskState {
    Working,
    InputRequired,
    Completed,
    Failed,
    Cancelled,
}

pub open spec fn spec_is_terminal(s: VerifiedTaskState) -> bool {
    match s {
        VerifiedTaskState::Completed
        | VerifiedTaskState::Failed
        | VerifiedTaskState::Cancelled => true,
        VerifiedTaskState::Working | VerifiedTaskState::InputRequired => false,
    }
}

pub fn verified_is_terminal_state(s: VerifiedTaskState) -> (terminal: bool)
    ensures
        terminal == spec_is_terminal(s),
{
    match s {
        VerifiedTaskState::Completed
        | VerifiedTaskState::Failed
        | VerifiedTaskState::Cancelled => true,
        VerifiedTaskState::Working | VerifiedTaskState::InputRequired => false,
    }
}

pub fn verified_can_transition_task(
    from: VerifiedTaskState,
    to: VerifiedTaskState,
) -> (ok: bool)
    ensures
        spec_is_terminal(from) ==> !ok,
        !spec_is_terminal(from) ==> ok,
{
    if verified_is_terminal_state(from) {
        false
    } else {
        let _ = to;
        true
    }
}

pub fn verified_clamp_task_ttl_ms(raw_ms: u64) -> (clamped: u64)
    ensures
        VERIFIED_MIN_TASK_TTL_MS <= clamped && clamped <= VERIFIED_MAX_TASK_TTL_MS,
        (VERIFIED_MIN_TASK_TTL_MS <= raw_ms && raw_ms <= VERIFIED_MAX_TASK_TTL_MS)
            ==> clamped == raw_ms,
        raw_ms < VERIFIED_MIN_TASK_TTL_MS ==> clamped == VERIFIED_MIN_TASK_TTL_MS,
        raw_ms > VERIFIED_MAX_TASK_TTL_MS ==> clamped == VERIFIED_MAX_TASK_TTL_MS,
{
    if raw_ms < VERIFIED_MIN_TASK_TTL_MS {
        VERIFIED_MIN_TASK_TTL_MS
    } else if raw_ms > VERIFIED_MAX_TASK_TTL_MS {
        VERIFIED_MAX_TASK_TTL_MS
    } else {
        raw_ms
    }
}

pub fn verified_can_spawn_task(active: usize, max_concurrent: usize) -> (ok: bool)
    ensures
        ok <==> active < max_concurrent,
        ok ==> active + 1 <= max_concurrent,
{
    active < max_concurrent
}

pub fn verified_eviction_needed(stored: usize, max_stored: usize) -> (evict: usize)
    ensures
        evict <= stored,
        stored - evict <= max_stored,
        stored <= max_stored ==> evict == 0,
{
    if stored > max_stored {
        stored - max_stored
    } else {
        0
    }
}

// ============================================================================
// 3. Notch Display-Sleep Guard, Low-Battery Release & Compact Priority
// ============================================================================

#[derive(PartialEq, Eq)]
pub enum VerifiedCompactPriority {
    None,
    Awake,
    Timer,
    Pomodoro,
}

pub open spec fn spec_priority_rank(p: VerifiedCompactPriority) -> nat {
    match p {
        VerifiedCompactPriority::None => 0,
        VerifiedCompactPriority::Awake => 1,
        VerifiedCompactPriority::Timer => 2,
        VerifiedCompactPriority::Pomodoro => 3,
    }
}

pub fn verified_can_trigger_display_sleep(allow_display_sleep: bool) -> (allowed: bool)
    ensures
        !allow_display_sleep ==> !allowed,
        allowed == allow_display_sleep,
{
    allow_display_sleep
}

pub fn verified_should_hold_awake_assertions(
    user_awake: bool,
    pomodoro_linked: bool,
    low_battery_suppressed: bool,
) -> (hold: bool)
    ensures
        low_battery_suppressed ==> !hold,
        (!user_awake && !pomodoro_linked) ==> !hold,
        (!low_battery_suppressed && (user_awake || pomodoro_linked)) ==> hold,
{
    !low_battery_suppressed && (user_awake || pomodoro_linked)
}

pub fn verified_resolve_compact_priority(
    pomo_active: bool,
    timer_active: bool,
    awake_active: bool,
) -> (prio: VerifiedCompactPriority)
    ensures
        pomo_active ==> prio == VerifiedCompactPriority::Pomodoro,
        (!pomo_active && timer_active) ==> prio == VerifiedCompactPriority::Timer,
        (!pomo_active && !timer_active && awake_active) ==> prio == VerifiedCompactPriority::Awake,
        (!pomo_active && !timer_active && !awake_active) ==> prio == VerifiedCompactPriority::None,
{
    if pomo_active {
        VerifiedCompactPriority::Pomodoro
    } else if timer_active {
        VerifiedCompactPriority::Timer
    } else if awake_active {
        VerifiedCompactPriority::Awake
    } else {
        VerifiedCompactPriority::None
    }
}

pub proof fn lemma_compact_priority_total_order()
    ensures
        spec_priority_rank(VerifiedCompactPriority::Pomodoro)
            > spec_priority_rank(VerifiedCompactPriority::Timer),
        spec_priority_rank(VerifiedCompactPriority::Timer)
            > spec_priority_rank(VerifiedCompactPriority::Awake),
        spec_priority_rank(VerifiedCompactPriority::Awake)
            > spec_priority_rank(VerifiedCompactPriority::None),
{
}

// ============================================================================
// 4. Window Snap Bounds Strict Containment Within Screen
// ============================================================================

pub struct VerifiedSnapBounds {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

proof fn lemma_fraction_floor_sum_contained(
    span: int,
    a_num: int,
    a_den: int,
    b_num: int,
    b_den: int,
)
    requires
        span >= 0,
        a_den > 0,
        b_den > 0,
        0 <= a_num && a_num <= a_den,
        0 <= b_num && b_num <= b_den,
        a_num * b_den + b_num * a_den <= a_den * b_den,
    ensures
        0 <= (span * a_num) / a_den,
        0 <= (span * b_num) / b_den,
        (span * a_num) / a_den + (span * b_num) / b_den <= span,
{
    let da = (span * a_num) / a_den;
    let db = (span * b_num) / b_den;
    assert(0 <= da) by (nonlinear_arith)
        requires span >= 0, a_num >= 0, a_den > 0, da == (span * a_num) / a_den;
    assert(0 <= db) by (nonlinear_arith)
        requires span >= 0, b_num >= 0, b_den > 0, db == (span * b_num) / b_den;
    assert(da * a_den <= span * a_num) by (nonlinear_arith)
        requires span >= 0, a_num >= 0, a_den > 0, da == (span * a_num) / a_den;
    assert(db * b_den <= span * b_num) by (nonlinear_arith)
        requires span >= 0, b_num >= 0, b_den > 0, db == (span * b_num) / b_den;
    assert((da + db) * (a_den * b_den) <= span * (a_den * b_den)) by (nonlinear_arith)
        requires
            span >= 0,
            a_den > 0,
            b_den > 0,
            da * a_den <= span * a_num,
            db * b_den <= span * b_num,
            a_num * b_den + b_num * a_den <= a_den * b_den;
    assert(da + db <= span) by (nonlinear_arith)
        requires
            a_den > 0,
            b_den > 0,
            (da + db) * (a_den * b_den) <= span * (a_den * b_den);
}

#[allow(clippy::too_many_arguments)]
pub fn verified_compute_snap_bounds(
    screen: VerifiedSnapBounds,
    x_num: i64,
    x_den: i64,
    w_num: i64,
    w_den: i64,
    y_num: i64,
    y_den: i64,
    h_num: i64,
    h_den: i64,
) -> (result: Option<VerifiedSnapBounds>)
    ensures
        match result {
            Some(out) => {
                out.w >= 0
                    && out.h >= 0
                    && out.x >= screen.x
                    && out.y >= screen.y
                    && (out.x as int) + (out.w as int) <= (screen.x as int) + (screen.w as int)
                    && (out.y as int) + (out.h as int) <= (screen.y as int) + (screen.h as int)
            }
            None => true,
        },
{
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
    if screen.x > i64::MAX - screen.w || screen.y > i64::MAX - screen.h {
        return None;
    }

    assert((x_num as int) * (w_den as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= x_num && x_num <= i64::MAX, 0 <= w_den && w_den <= i64::MAX;
    assert((w_num as int) * (x_den as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= w_num && w_num <= i64::MAX, 0 <= x_den && x_den <= i64::MAX;
    assert((x_den as int) * (w_den as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= x_den && x_den <= i64::MAX, 0 <= w_den && w_den <= i64::MAX;

    let x_lhs: i128 = (x_num as i128) * (w_den as i128) + (w_num as i128) * (x_den as i128);
    let x_rhs: i128 = (x_den as i128) * (w_den as i128);
    if x_lhs > x_rhs {
        return None;
    }

    assert((y_num as int) * (h_den as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= y_num && y_num <= i64::MAX, 0 <= h_den && h_den <= i64::MAX;
    assert((h_num as int) * (y_den as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= h_num && h_num <= i64::MAX, 0 <= y_den && y_den <= i64::MAX;
    assert((y_den as int) * (h_den as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= y_den && y_den <= i64::MAX, 0 <= h_den && h_den <= i64::MAX;

    let y_lhs: i128 = (y_num as i128) * (h_den as i128) + (h_num as i128) * (y_den as i128);
    let y_rhs: i128 = (y_den as i128) * (h_den as i128);
    if y_lhs > y_rhs {
        return None;
    }

    assert((screen.w as int) * (x_num as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= screen.w && screen.w <= i64::MAX, 0 <= x_num && x_num <= i64::MAX;
    assert((screen.w as int) * (w_num as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= screen.w && screen.w <= i64::MAX, 0 <= w_num && w_num <= i64::MAX;
    assert((screen.h as int) * (y_num as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= screen.h && screen.h <= i64::MAX, 0 <= y_num && y_num <= i64::MAX;
    assert((screen.h as int) * (h_num as int) <= (i64::MAX as int) * (i64::MAX as int))
        by (nonlinear_arith)
        requires 0 <= screen.h && screen.h <= i64::MAX, 0 <= h_num && h_num <= i64::MAX;

    proof {
        lemma_fraction_floor_sum_contained(
            screen.w as int,
            x_num as int,
            x_den as int,
            w_num as int,
            w_den as int,
        );
        lemma_fraction_floor_sum_contained(
            screen.h as int,
            y_num as int,
            y_den as int,
            h_num as int,
            h_den as int,
        );
    }

    let dx_128: i128 = ((screen.w as i128) * (x_num as i128)) / (x_den as i128);
    let w_128: i128 = ((screen.w as i128) * (w_num as i128)) / (w_den as i128);
    let dy_128: i128 = ((screen.h as i128) * (y_num as i128)) / (y_den as i128);
    let h_128: i128 = ((screen.h as i128) * (h_num as i128)) / (h_den as i128);

    let dx: i64 = dx_128 as i64;
    let w: i64 = w_128 as i64;
    let dy: i64 = dy_128 as i64;
    let h: i64 = h_128 as i64;

    Some(VerifiedSnapBounds {
        x: screen.x + dx,
        y: screen.y + dy,
        w,
        h,
    })
}

// ============================================================================
// 5. Process Termination Guard
// ============================================================================

pub fn verified_is_safe_to_terminate(
    pid: i32,
    self_pid: i32,
    is_critical_system: bool,
) -> (safe: bool)
    ensures
        (pid <= 1 || pid == self_pid || is_critical_system) ==> !safe,
        safe <==> (pid > 1 && pid != self_pid && !is_critical_system),
{
    pid > 1 && pid != self_pid && !is_critical_system
}

// ============================================================================
// 6. Volume Mute Zeroing & Integer Gain Clamping (0..=200)
// ============================================================================

pub const VERIFIED_MAX_GAIN_PCT: u32 = 200;

pub fn verified_clamp_volume_pct(raw_pct: u32) -> (clamped: u32)
    ensures
        clamped <= VERIFIED_MAX_GAIN_PCT,
        raw_pct <= VERIFIED_MAX_GAIN_PCT ==> clamped == raw_pct,
        raw_pct > VERIFIED_MAX_GAIN_PCT ==> clamped == VERIFIED_MAX_GAIN_PCT,
{
    if raw_pct > VERIFIED_MAX_GAIN_PCT {
        VERIFIED_MAX_GAIN_PCT
    } else {
        raw_pct
    }
}

pub fn verified_effective_volume_pct(raw_pct: u32, muted: bool) -> (effective: u32)
    ensures
        muted ==> effective == 0,
        effective <= VERIFIED_MAX_GAIN_PCT,
        (!muted && raw_pct <= VERIFIED_MAX_GAIN_PCT) ==> effective == raw_pct,
{
    if muted {
        0
    } else {
        verified_clamp_volume_pct(raw_pct)
    }
}

// ============================================================================
// 7. SemVer 2.0 Ordering, Release Channels & Explicit-Trigger Update Gate
// ============================================================================

#[derive(PartialEq, Eq)]
pub enum VerifiedPreRelease {
    Alpha(u32),
    Beta(u32),
    Rc(u32),
}

#[derive(PartialEq, Eq)]
pub enum VerifiedUpdateChannel {
    Stable,
    Beta,
}

#[derive(PartialEq, Eq)]
pub struct VerifiedSemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub pre: Option<VerifiedPreRelease>,
}

pub open spec fn spec_prerelease_stage_rank(p: VerifiedPreRelease) -> nat {
    match p {
        VerifiedPreRelease::Alpha(_) => 0,
        VerifiedPreRelease::Beta(_) => 1,
        VerifiedPreRelease::Rc(_) => 2,
    }
}

pub open spec fn spec_prerelease_num(p: VerifiedPreRelease) -> nat {
    match p {
        VerifiedPreRelease::Alpha(n) => n as nat,
        VerifiedPreRelease::Beta(n) => n as nat,
        VerifiedPreRelease::Rc(n) => n as nat,
    }
}

pub open spec fn spec_is_prerelease(v: VerifiedSemVer) -> bool {
    match v.pre {
        Some(_) => true,
        None => false,
    }
}

pub open spec fn spec_prerelease_lt(
    a: Option<VerifiedPreRelease>,
    b: Option<VerifiedPreRelease>,
) -> bool {
    match (a, b) {
        (None, None) => false,
        (None, Some(_)) => false,
        (Some(_), None) => true,
        (Some(pa), Some(pb)) => {
            (spec_prerelease_stage_rank(pa) < spec_prerelease_stage_rank(pb))
                || (spec_prerelease_stage_rank(pa) == spec_prerelease_stage_rank(pb)
                    && spec_prerelease_num(pa) < spec_prerelease_num(pb))
        }
    }
}

pub open spec fn spec_semver_lt(a: VerifiedSemVer, b: VerifiedSemVer) -> bool {
    (a.major < b.major)
        || (a.major == b.major && a.minor < b.minor)
        || (a.major == b.major && a.minor == b.minor && a.patch < b.patch)
        || (a.major == b.major
            && a.minor == b.minor
            && a.patch == b.patch
            && spec_prerelease_lt(a.pre, b.pre))
}

pub open spec fn spec_release_eligible_for_channel(
    is_prerelease: bool,
    channel: VerifiedUpdateChannel,
) -> bool {
    match channel {
        VerifiedUpdateChannel::Stable => !is_prerelease,
        VerifiedUpdateChannel::Beta => true,
    }
}

pub fn verified_prerelease_stage_rank(p: &VerifiedPreRelease) -> (rank: u8)
    ensures
        (rank as nat) == spec_prerelease_stage_rank(*p),
{
    match p {
        VerifiedPreRelease::Alpha(_) => 0,
        VerifiedPreRelease::Beta(_) => 1,
        VerifiedPreRelease::Rc(_) => 2,
    }
}

pub fn verified_prerelease_num(p: &VerifiedPreRelease) -> (num: u32)
    ensures
        (num as nat) == spec_prerelease_num(*p),
{
    match p {
        VerifiedPreRelease::Alpha(n) => *n,
        VerifiedPreRelease::Beta(n) => *n,
        VerifiedPreRelease::Rc(n) => *n,
    }
}

pub fn verified_is_update_available(
    current: VerifiedSemVer,
    latest: VerifiedSemVer,
) -> (available: bool)
    ensures
        available == spec_semver_lt(current, latest),
        current == latest ==> !available,
{
    if latest.major != current.major {
        latest.major > current.major
    } else if latest.minor != current.minor {
        latest.minor > current.minor
    } else if latest.patch != current.patch {
        latest.patch > current.patch
    } else {
        match (&current.pre, &latest.pre) {
            (None, None) => false,
            (None, Some(_)) => false,
            (Some(_), None) => true,
            (Some(cur_pre), Some(lat_pre)) => {
                let cur_rank = verified_prerelease_stage_rank(cur_pre);
                let lat_rank = verified_prerelease_stage_rank(lat_pre);
                if lat_rank != cur_rank {
                    lat_rank > cur_rank
                } else {
                    verified_prerelease_num(lat_pre) > verified_prerelease_num(cur_pre)
                }
            }
        }
    }
}

pub fn verified_is_release_eligible_for_channel(
    is_prerelease: bool,
    channel: VerifiedUpdateChannel,
) -> (eligible: bool)
    ensures
        eligible == spec_release_eligible_for_channel(is_prerelease, channel),
        (channel == VerifiedUpdateChannel::Stable && is_prerelease) ==> !eligible,
        (channel == VerifiedUpdateChannel::Beta) ==> eligible,
{
    match channel {
        VerifiedUpdateChannel::Stable => !is_prerelease,
        VerifiedUpdateChannel::Beta => true,
    }
}

pub fn verified_is_update_check_permitted(explicit_user_trigger: bool) -> (permitted: bool)
    ensures
        !explicit_user_trigger ==> !permitted,
        permitted == explicit_user_trigger,
{
    explicit_user_trigger
}

pub proof fn lemma_semver_strict_order(a: VerifiedSemVer, b: VerifiedSemVer, c: VerifiedSemVer)
    ensures
        !spec_semver_lt(a, a),
        spec_semver_lt(a, b) ==> !spec_semver_lt(b, a),
        (spec_semver_lt(a, b) && spec_semver_lt(b, c)) ==> spec_semver_lt(a, c),
{
}

pub proof fn lemma_stable_never_admits_prerelease(v: VerifiedSemVer)
    ensures
        !spec_release_eligible_for_channel(true, VerifiedUpdateChannel::Stable),
        spec_is_prerelease(v)
            ==> !spec_release_eligible_for_channel(
                spec_is_prerelease(v),
                VerifiedUpdateChannel::Stable,
            ),
{
}

pub proof fn lemma_beta_admits_prerelease_and_promotes_to_stable(
    major: u32,
    minor: u32,
    patch: u32,
    pre: VerifiedPreRelease,
)
    ensures
        spec_release_eligible_for_channel(true, VerifiedUpdateChannel::Beta),
        spec_release_eligible_for_channel(false, VerifiedUpdateChannel::Beta),
        spec_semver_lt(
            VerifiedSemVer { major, minor, patch, pre: Some(pre) },
            VerifiedSemVer { major, minor, patch, pre: None },
        ),
{
}

pub proof fn lemma_prerelease_stage_ordering(
    major: u32,
    minor: u32,
    patch: u32,
    a: u32,
    b: u32,
    c: u32,
)
    ensures
        spec_semver_lt(
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Alpha(a)) },
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Beta(b)) },
        ),
        spec_semver_lt(
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Beta(b)) },
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Rc(c)) },
        ),
        spec_semver_lt(
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Rc(c)) },
            VerifiedSemVer { major, minor, patch, pre: None },
        ),
        a < b ==> spec_semver_lt(
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Alpha(a)) },
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Alpha(b)) },
        ),
        a < b ==> spec_semver_lt(
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Beta(a)) },
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Beta(b)) },
        ),
        a < b ==> spec_semver_lt(
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Rc(a)) },
            VerifiedSemVer { major, minor, patch, pre: Some(VerifiedPreRelease::Rc(b)) },
        ),
{
}

pub proof fn lemma_concrete_semver_beta_progression()
    ensures
        spec_semver_lt(
            VerifiedSemVer { major: 0, minor: 2, patch: 0, pre: Some(VerifiedPreRelease::Alpha(1)) },
            VerifiedSemVer { major: 0, minor: 2, patch: 0, pre: Some(VerifiedPreRelease::Beta(1)) },
        ),
        spec_semver_lt(
            VerifiedSemVer { major: 0, minor: 2, patch: 0, pre: Some(VerifiedPreRelease::Beta(1)) },
            VerifiedSemVer { major: 0, minor: 2, patch: 0, pre: Some(VerifiedPreRelease::Beta(2)) },
        ),
        spec_semver_lt(
            VerifiedSemVer { major: 0, minor: 2, patch: 0, pre: Some(VerifiedPreRelease::Beta(2)) },
            VerifiedSemVer { major: 0, minor: 2, patch: 0, pre: Some(VerifiedPreRelease::Rc(1)) },
        ),
        spec_semver_lt(
            VerifiedSemVer { major: 0, minor: 2, patch: 0, pre: Some(VerifiedPreRelease::Rc(1)) },
            VerifiedSemVer { major: 0, minor: 2, patch: 0, pre: None },
        ),
{
}

} // verus!
