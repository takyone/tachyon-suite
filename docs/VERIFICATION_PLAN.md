# Tachyon Suite — Verification Plan

Tachyon Suite (`TachyonHub`, `TachyonNotch`, `TachyonBar`, `TachyonMixer`) is a personal collection of local-first macOS utilities written in Rust and AppKit. Because the codebase is largely AI-authored through iterative vibe coding, we use a **Shift-Left formal verification** workflow as a calm, repeatable guardrail: critical safety rules, access-control boundaries, and state machines are checked mathematically alongside fast local builds and binary audits.

---

## Shift-Left Architecture Overview

Rather than scaling up brittle combinatorial unit-test matrices to chase edge cases across four separate apps, we factor pure decision logic into a single dependency-free Rust crate (`crates/tachyon-policy`) and pair four complementary verification layers:

| Layer | Tooling | What It Verifies | Where It Runs |
|---|---|---|---|
| **1. State-Machine Models** | **sTLA+** (`stla tlc`, native binary, zero Java) | Reachability of all 7 multi-step state machines across permissions, IPC/gateway tasks, power assertions, backups, and audio taps | On-demand (`make verify`) and CI (`ubuntu-latest`, a few seconds total) |
| **2. Pure Rust Proofs** | **PDD Kit / Verus** (`verus --crate-type=lib`) on `crates/tachyon-policy` | Mathematical postconditions (39 verified proofs) on pure Rust functions (IAM precedence, task monotonicity, bounds clamping, snap containment, process/volume guards) | On-demand and CI (`ubuntu-latest`) via `crates/tachyon-policy/src/verus_specs.rs` |
| **3. Fast Unit Tests** | `RUSTFLAGS="-D warnings" cargo test --workspace --locked` | Concrete edge cases, string/URL/header parsing, secret scrubbing, and serialization round-trips | Local `pre-commit` / `pre-push` and CI (sub-second for `tachyon-policy`) |
| **4. Static & Binary Audit** | `scripts/verify_no_telemetry.sh` (`Cargo.lock`, source scan, `otool -L`, `nm -u`) | Dependency hygiene, loopback-only network boundaries, and linked macOS frameworks in compiled release binaries | Local `make verify` and release CI (`macos-15`) |

Separating proofs and state-space exploration from everyday unit tests keeps local `pre-commit` / `pre-push` checks fast while retaining exhaustive coverage over subtle state transitions and integer bounds.

---

## Layer 1: sTLA+ Specifications (`specs/`)

All 7 specifications use bounded finite domains so `stla tlc` completes exhaustive model checking quickly with zero Java runtime:

| Specification | Scope | Checked Safety Invariants |
|---|---|---|
| [`CommonPermissionsAndNetwork.tla`](../specs/CommonPermissionsAndNetwork.tla) | Shared across all 4 apps | `NoImplicitTccPrompt` (prompts only after explicit user trigger), `LoopbackOnlyWhenEnabled`, `ZeroRemoteEgress`, `NoSymlinkOverwrite` |
| [`HubPrivacyAndConsent.tla`](../specs/HubPrivacyAndConsent.tla) | `TachyonHub` permissions, IPC, embeddings & Shots vault | `NoImplicitPermission`, `NoImplicitSystemWrite`, `NoUnauthorizedIpc`, `NoUnauthorizedExec`, `NoRemoteTelemetry`, `LoopbackOnlyWhenOptedIn`, `PinnedShotsNeverPurged` |
| [`HubGatewayAndPolyfillTasks.tla`](../specs/HubGatewayAndPolyfillTasks.tla) | `TachyonHub` MCP Gateway ACL & `PolyfillTaskStore` | `ActiveWithinConcurrencyBound`, `StoredWithinCapacityBound`, `ConcurrencyWithinStorageBound`, `OwnerMatchesOccupancy`, `TerminalStatesNeverRevert`, `TenantIsolationHolds`, `IamDenyOverridesAllow`, `IamFailClosedByDefault`, `NoRawSecretEmitted` |
| [`NotchPrivacyAndMediaState.tla`](../specs/NotchPrivacyAndMediaState.tla) | `TachyonNotch` media sessions & animation lifecycle | `IdleHaltsAnimation` (0% idle CPU when paused), `PinnedSessionsPreserved`, `PinnedSubsetOfActive`, `PublicApisOnly`, `ZeroNetworkCapability` |
| [`NotchAwakeAndScreenOff.tla`](../specs/NotchAwakeAndScreenOff.tla) | `TachyonNotch` Keep Awake (IOKit), Screen-Off & compact priority | `DisplaySleepPolicyRespected`, `LowBatteryReleasesAssertions`, `QuitReleasesAllAssertions`, `AssertionsMatchActiveState`, `CompactPriorityTotalOrder` (`Pomodoro > Timer > Awake > None`) |
| [`BarConsentAndBackup.tla`](../specs/BarConsentAndBackup.tla) | `TachyonBar` `NSOpenPanel` grant & plist backup | `BackupBeforeModify`, `SelfAndSystemNeverHidden`, `ZeroNetworkCapability` |
| [`MixerTapSafetyAndPrivacy.tla`](../specs/MixerTapSafetyAndPrivacy.tla) | `TachyonMixer` Core Audio Process Tap lifecycle | `ZeroOverheadAtUnityGain`, `NoAudioPersisted`, `ZeroNetworkCapability` |

Run all 7 specifications with:

```bash
for spec in specs/*.tla; do
    cfg="${spec%.tla}.cfg"
    stla tlc -cleanup -config "$cfg" "$spec"
done
```

---

## Layer 2: Pure Verified Policy Core (`crates/tachyon-policy`)

`crates/tachyon-policy` isolates pure decision logic from AppKit and `libc`:

- `#![forbid(unsafe_code)]`
- Zero external crates (`std` only) and zero `objc2` / macOS FFI
- `[package.metadata.verus] verify = true`
- `#[cfg(verus_only)] pub mod verus_specs;` paired with workspace `check-cfg` so normal `RUSTFLAGS="-D warnings" cargo test` builds emit zero warnings and carry zero runtime overhead, while `cargo verus verify` checks the formal specifications directly.

### Verified Modules & Contracts

| Module | Key Functions | Verified Properties |
|---|---|---|
| [`acl.rs`](../crates/tachyon-policy/src/acl.rs) | `glob_match`, `evaluate_iam_access`, `evaluate_acl_rules`, `authorize_ipc_method_scoped`, `authorize_hub_search`, `authorize_gateway_ipc_method`, `authorize_gateway_job`, `authorize_jobs_ipc_method`, `authorize_exec_provider` | Iterative linear `*`/`?` matching; explicit deny overrides allow; fail-closed default deny; unknown IPC methods always rejected |
| [`tasks.rs`](../crates/tachyon-policy/src/tasks.rs) | `is_terminal_state`, `can_transition_task`, `clamp_task_ttl_ms`, `can_spawn_task`, `eviction_needed` | Terminal states (`Completed`, `Failed`, `Cancelled`) never transition; TTL clamped strictly to `5_000..=3_600_000` ms; concurrency and storage eviction bounds |
| [`network.rs`](../crates/tachyon-policy/src/network.rs) | `validate_loopback_endpoint`, `validate_loopback_http_request`, `validate_safe_url`, `validate_http_header`, `validate_virtual_path_segment` | Strict loopback-only HTTP (`127.0.0.1`, `[::1]`, `localhost`) rejecting userinfo `@`, `https://`, remote hosts, and CRLF; safe URL scheme allow/block checks; RFC 7230/9110 header token validation; traversal-free path segments |
| [`secrets.rs`](../crates/tachyon-policy/src/secrets.rs) | `scrub_exact_secret_values`, `redact_secret_patterns`, `scrub_all_secrets` | Longest-first exact scrubbing (`>= 4` chars -> `[REDACTED]`) and zero-regex redaction of PEM private keys, `Bearer` tokens, and common API key prefixes |
| [`system_guards.rs`](../crates/tachyon-policy/src/system_guards.rs) | `is_safe_to_trash_path`, `is_safe_to_terminate`, `can_trigger_display_sleep`, `should_hold_awake_assertions`, `resolve_compact_priority`, `compute_snap_bounds`, `clamp_volume_scalar`, `effective_volume_gain`, `clamp_volume_pct`, `effective_volume_pct` | Protected OS/home path guard; init/self/critical-process termination guard; Notch display-sleep and low-battery release guards; total compact priority order; overflow-safe window snap containment within screen bounds; NaN-safe volume clamping and mute zeroing |
| [`verus_specs.rs`](../crates/tachyon-policy/src/verus_specs.rs) | `verus! { ... }` proof module (`#[cfg(verus_only)]`) | Machine-checked Verus proofs for: (1) IAM deny-overrides-allow & fail-closed default, (2) task terminal immutability, TTL bounds & concurrency/eviction bounds, (3) Notch display-sleep guard, low-battery assertion release & compact priority totality, (4) integer `compute_snap_bounds` screen containment via nonlinear arithmetic lemmas, (5) process termination guard, (6) volume mute zeroing & `0..=200` integer gain clamping |

---

## Layer 3: Static Source & Binary Audit (`scripts/verify_no_telemetry.sh`)

Formal models reason about designs and pure functions; the static audit inspects the actual artifacts shipped to macOS:

1. **Dependency audit (`Cargo.lock`)**: confirms the workspace links no HTTP client or tracking crates.
2. **Source boundary audit**: verifies local socket and network call sites stay behind loopback validation guards and documented read-only artwork paths.
3. **Compiled binary audit (`otool -L` / `nm -u`)**: inspects the release Mach-O binaries in `target/release/` to confirm only expected Apple system frameworks are linked.

---

## Scope & Trust Boundaries

Each verification layer covers a specific part of the stack so we remain transparent about what is checked and how the remaining surface is validated:

- **Formally modeled / proven**: State-machine transitions in `specs/*.tla` and pure policy logic in `crates/tachyon-policy` (including `verus_specs.rs`).
- **Validated via unit tests**: String parsing, glob matching, URL/header sanitization, secret redaction, atomic `0600` symlink-safe config writes, and bilingual i18n formatting across `crates/tachyon-{policy,core,i18n,ui}`.
- **Validated via macOS build, static audit, and hands-on testing**: Objective-C / AppKit UI lifecycle (`objc2`), Core Audio Process Taps (`AudioHardwareCreateProcessTap`), IOKit power assertions (`IOPMAssertionCreateWithName`), Accessibility (`AXUIElement`), Hardened Runtime entitlements, and Apple Developer notarization.

---

## Running Verification Locally

```bash
# Fast policy unit tests (zero warnings)
RUSTFLAGS="-D warnings" cargo test -p tachyon-policy --locked

# Full workspace check, unit tests, static audit, and sTLA+ checks (when `stla` is installed)
make verify

# Verus proof verification (when Verus is installed)
verus --crate-type=lib crates/tachyon-policy/src/verus_specs.rs
```
