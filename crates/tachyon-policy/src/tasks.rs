//! Pure state-machine rules and bounded-capacity invariants for TachyonHub's
//! MCP Async Polyfill Task Store.

/// Minimum retained TTL for an async polyfill task (5 seconds).
pub const MIN_TASK_TTL_MS: u64 = 5_000;

/// Maximum retained TTL for an async polyfill task (1 hour).
pub const MAX_TASK_TTL_MS: u64 = 3_600_000;

/// Lifecycle state of a bounded MCP async polyfill task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskLifecycleState {
    Working,
    InputRequired,
    Completed,
    Failed,
    Cancelled,
}

/// Returns `true` iff `s` is a terminal task state (`Completed`, `Failed`, or
/// `Cancelled`).
#[inline]
pub const fn is_terminal_state(s: TaskLifecycleState) -> bool {
    matches!(
        s,
        TaskLifecycleState::Completed
            | TaskLifecycleState::Failed
            | TaskLifecycleState::Cancelled
    )
}

/// Returns `true` iff transitioning a task from `from` to `to` is permitted.
///
/// Invariant: terminal states are strictly immutable and never transition to
/// any state (neither back to an active state nor to another terminal state).
#[inline]
pub const fn can_transition_task(from: TaskLifecycleState, to: TaskLifecycleState) -> bool {
    if is_terminal_state(from) {
        return false;
    }
    matches!(
        (from, to),
        (
            TaskLifecycleState::Working | TaskLifecycleState::InputRequired,
            TaskLifecycleState::Working
                | TaskLifecycleState::InputRequired
                | TaskLifecycleState::Completed
                | TaskLifecycleState::Failed
                | TaskLifecycleState::Cancelled
        )
    )
}

/// Clamps a requested task retention TTL strictly into
/// `MIN_TASK_TTL_MS..=MAX_TASK_TTL_MS` (`5_000..=3_600_000`).
#[inline]
pub const fn clamp_task_ttl_ms(raw_ms: u64) -> u64 {
    if raw_ms < MIN_TASK_TTL_MS {
        MIN_TASK_TTL_MS
    } else if raw_ms > MAX_TASK_TTL_MS {
        MAX_TASK_TTL_MS
    } else {
        raw_ms
    }
}

/// Returns `true` iff another concurrent async task may be spawned without
/// exceeding `max_concurrent`.
#[inline]
pub const fn can_spawn_task(active: usize, max_concurrent: usize) -> bool {
    active < max_concurrent
}

/// Returns the minimum number of stored task entries that must be evicted so
/// the stored count does not exceed `max_stored`.
///
/// Always satisfies:
/// - `eviction_needed(stored, max_stored) <= stored`
/// - `stored - eviction_needed(stored, max_stored) <= max_stored`
#[inline]
pub const fn eviction_needed(stored: usize, max_stored: usize) -> usize {
    stored.saturating_sub(max_stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_states_never_transition() {
        let all = [
            TaskLifecycleState::Working,
            TaskLifecycleState::InputRequired,
            TaskLifecycleState::Completed,
            TaskLifecycleState::Failed,
            TaskLifecycleState::Cancelled,
        ];
        for from in all {
            for to in all {
                if is_terminal_state(from) {
                    assert!(!can_transition_task(from, to));
                } else {
                    assert!(can_transition_task(from, to));
                }
            }
        }
    }

    #[test]
    fn ttl_clamping_stays_within_bounds() {
        assert_eq!(clamp_task_ttl_ms(0), MIN_TASK_TTL_MS);
        assert_eq!(clamp_task_ttl_ms(4_999), MIN_TASK_TTL_MS);
        assert_eq!(clamp_task_ttl_ms(5_000), 5_000);
        assert_eq!(clamp_task_ttl_ms(300_000), 300_000);
        assert_eq!(clamp_task_ttl_ms(3_600_000), MAX_TASK_TTL_MS);
        assert_eq!(clamp_task_ttl_ms(u64::MAX), MAX_TASK_TTL_MS);
    }

    #[test]
    fn concurrency_and_eviction_bounds() {
        assert!(!can_spawn_task(0, 0));
        assert!(can_spawn_task(0, 16));
        assert!(can_spawn_task(15, 16));
        assert!(!can_spawn_task(16, 16));
        assert!(!can_spawn_task(20, 16));

        assert_eq!(eviction_needed(0, 0), 0);
        assert_eq!(eviction_needed(10, 128), 0);
        assert_eq!(eviction_needed(128, 128), 0);
        assert_eq!(eviction_needed(129, 128), 1);
        assert_eq!(eviction_needed(135, 128), 7);
    }
}
