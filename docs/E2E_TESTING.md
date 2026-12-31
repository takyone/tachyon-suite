# macOS Visual & Functional E2E Testing Guide

<p>
  <a href="DEVELOPMENT.md">Developer Guide</a> · <a href="DEVELOPMENT.ja.md">開発者ガイド (日本語)</a> · <a href="RELEASE_SETUP.md">Release Setup</a> · <a href="VERIFICATION_PLAN.md">Verification Plan</a>
</p>

Tachyon Suite includes a git-managed, isolated macOS desktop E2E visual and functional test suite under [`tools/e2e/`](../tools/e2e/) powered by [`e2e`](https://github.com/e2e-inc/e2e) and `@e2e-dev/desktop`.

It is designed for the **Remote Dev -> Beta Release -> Local Mac Visual Verification -> Promote to Stable** workflow while keeping the Rust workspace (`Cargo.toml` / `Cargo.lock`) and shipped `.app` binaries 100% untouched and zero-telemetry.

---

## Architecture & Zero-Telemetry Isolation

- **Complete Rust Workspace Isolation**: All Node/TypeScript tooling lives solely under `tools/e2e/` with its own `package.json` and `package-lock.json`. Zero npm or HTTP crates touch `Cargo.toml`, `Cargo.lock`, or any Tachyon binary.
- **Explicit CLI Telemetry Opt-Out**:
  - [`tools/e2e/e2e.config.ts`](../tools/e2e/e2e.config.ts) sets `telemetry: false` so every `e2e` command loading the project config sends zero usage telemetry.
  - [`scripts/run-e2e.sh`](../scripts/run-e2e.sh) additionally exports `E2E_TELEMETRY_DISABLED=1`, `DO_NOT_TRACK=1`, and `E2E_UPDATE_CHECK_DISABLED=1` so even commands that do not load `e2e.config.ts` never phone home.
- **No Paid API Keys Required**: Every checked-in test runs locally and deterministically using macOS Accessibility locators, bounding-box layout assertions, and pixel-level `toHaveScreenshot` visual regression checks. No model login or paid API key is required or committed to git.
- **Exact Experimental Desktop Pin**: `@e2e-dev/desktop` is pinned to exact `0.2.0-beta.2` (paired with `e2e@0.27.0-beta.2`) because macOS `NSStatusItem` (menu bar accessory app) support is required to drive `TachyonHub`, `TachyonBar`, and `TachyonMixer`.

---

## Prerequisites on Your Local Mac

1. **macOS**: macOS 14.2 Sonoma or newer (macOS 26 Tahoe or newer for `TachyonBar` native menu bar hiding; the `TachyonBar` test skips cleanly with an explanatory reason on earlier macOS versions).
2. **Node.js**: Node.js `>=22.22.3` or `>=24.8.0` with `npm`.
3. **Installed Tachyon Apps**: Either built locally (`./scripts/bundle.sh all --install`) or installed via the beta channel (`tyhub update --app <app> --channel beta` / `brew install --cask tachyon-<app>@beta`) under `/Applications/Tachyon*.app`.
4. **macOS Privacy & Security Permissions** granted to the terminal or IDE executing `./scripts/run-e2e.sh`:
   - **System Settings -> Privacy & Security -> Accessibility** (required to read and drive the Accessibility tree).
   - **System Settings -> Privacy & Security -> Screen & System Audio Recording** (required for `toHaveScreenshot` visual regression captures).

Run the preflight check before your first test run:

```bash
./scripts/run-e2e.sh --check
```

This verifies TypeScript strict compilation (`tsc --noEmit`), confirms zero-telemetry enforcement (`e2e telemetry`), runs `e2e doctor` across all 4 desktop targets (driver, Accessibility, Screen Recording, `/Applications/Tachyon*.app`), and lists all discovered tests.

---

## Remote Dev -> Beta Install -> Local E2E -> Promote Workflow

This workflow lets you develop and ship changes remotely (for example, from a Linux/cloud agent or mobile device) and perform real visual verification on your Mac before stable users receive an update:

### 1. Cut a Notarized Beta Release Remotely

Run the **Release Management** GitHub Actions workflow ([`.github/workflows/release-manage.yml`](../.github/workflows/release-manage.yml)):

1. Dispatch `action: prepare-beta-branch` with `app: hub` (or `notch` / `bar` / `mixer` / `all`) and a prerelease version such as `0.2.0-beta.1`.
2. Open and merge the generated `release/<tag>` PR into `main` (stable Casks are never modified for prerelease versions).
3. Dispatch `action: tag-release` to push the prerelease tag and trigger notarized builds + GitHub Pre-release + `tachyon-<app>@beta` Cask publication.

### 2. Install the Beta Build on Your Mac

```bash
# Check what beta release is available (explicit user action; zero background polling)
tyhub update --check --app hub --channel beta

# Switch cleanly to the @beta Cask and install the notarized beta build
tyhub update --app hub --channel beta

# Or install directly via Homebrew
brew install --cask tachyon-hub@beta
```

### 3. Run Local macOS Visual & Functional E2E Verification

> [!NOTE]
> By default, `@e2e-dev/desktop` launches an isolated copy of each app. If a single-instance app is already running, either quit it first or pass `--attach` (`TACHYON_E2E_ATTACH=1`) to test against the running copy.

```bash
# Validate setup, permissions, telemetry opt-out, and test list
./scripts/run-e2e.sh --check

# Run tests for one app or all 4 apps
./scripts/run-e2e.sh --app hub
./scripts/run-e2e.sh --app notch
./scripts/run-e2e.sh --app bar
./scripts/run-e2e.sh --app mixer
./scripts/run-e2e.sh --app all

# First run or intentional UI updates: capture / refresh visual baselines
./scripts/run-e2e.sh --app all --update-snapshots

# Run functional + layout checks without pixel snapshot comparison
./scripts/run-e2e.sh --app all --ignore-snapshots

# Enforce strict replay cache (zero external model calls even with local ACP config)
./scripts/run-e2e.sh --app all --strict-cache

# List discovered tests without launching any app
./scripts/run-e2e.sh --list
```

When a `toHaveScreenshot` visual assertion fails, `e2e` writes `-expected.png`, `-actual.png`, and `-diff.png` images under `tools/e2e/.e2e/results/` (gitignored) so you can inspect every pixel change locally.

### 4. Promote to Stable

Once visual and functional checks pass on your Mac:

1. Dispatch `.github/workflows/release-manage.yml` with `action: promote-stable-branch` and the final stable version (for example `0.2.0`).
2. Merge the generated PR into `main` and dispatch `action: tag-release`.
3. Switch your local Mac back to the stable channel whenever desired:

```bash
tyhub update --app hub --channel stable
```

---

## Test Suite Coverage

| Target (`--app`) | Test File | Bundle ID | What It Verifies |
|---|---|---|---|
| `hub` | [`tools/e2e/tests/tachyon-hub.e2e.ts`](../tools/e2e/tests/tachyon-hub.e2e.ts) | `dev.takyone.tachyon-hub` | `tyhub version --json` & live daemon `tyhub ping --json`; Launcher 4-tab navigation (`All`, `Services`, `Context`, `System`) & search field; Clipboard/Shots popup (`⇧⌘V`), `+ Shot` visibility, row non-clipping & screenshot baselines |
| `notch` | [`tools/e2e/tests/tachyon-notch.e2e.ts`](../tools/e2e/tests/tachyon-notch.e2e.ts) | `dev.takyone.tachyon-notch` | Notch expansion; top-level `Media \| Focus (Tools) \| Shelf` tab navigation; `Timer \| Pomodoro \| Awake` sub-tabs; `Allow Display Sleep` <-> `Screen Off` disable coupling safety invariant; 468×208pt clipping/overflow checks & screenshot baselines |
| `bar` | [`tools/e2e/tests/tachyon-bar.e2e.ts`](../tools/e2e/tests/tachyon-bar.e2e.ts) | `dev.takyone.tachyon-bar` | Menu bar status item toggle, floating bar panel layout & settings gear geometry, visual screenshot baseline, clean close toggle (auto-skips gracefully on macOS < 26) |
| `mixer` | [`tools/e2e/tests/tachyon-mixer.e2e.ts`](../tools/e2e/tests/tachyon-mixer.e2e.ts) | `dev.takyone.tachyon-mixer` | Status item popover open, `Master Volume` header & mute control, per-app list / empty-state rendering, footer `Reset` layout bounds, and visual screenshot baseline |

---

## Environment Overrides

| Variable | Default | Purpose |
|---|---|---|
| `TACHYON_APP_DIR` | `/Applications` | Override directory containing `Tachyon*.app` bundles (for example `./dist`) |
| `TACHYON_HUB_APP`, `TACHYON_NOTCH_APP`, `TACHYON_BAR_APP`, `TACHYON_MIXER_APP` | unset | Override a single app's `.app` bundle path |
| `TACHYON_TYHUB_BIN` | auto-detected | Override path to the `tyhub` CLI binary |
| `TACHYON_E2E_ATTACH` | `0` | Set to `1` (or pass `--attach`) to attach to already-running Tachyon apps on macOS |
| `TACHYON_E2E_PHYSICAL_INPUT` | `1` | Set to `0` to disable physical pointer/keyboard mode |
| `E2E_STRICT_CACHE` | `0` | Set to `1` (or pass `--strict-cache`) to disallow any model call during agent replay |

---

## Optional: Opt-In ACP Coding Agent Providers (Local Only)

Default runs require **zero** AI accounts or API keys. If you want to experiment locally with `agent.act()` or `agent.assert()` visual checks using a coding agent you already use over ACP (Antigravity, Claude Code, or Codex):

1. Install `@e2e-dev/acp` locally inside `tools/e2e/` (do not commit credentials or local overrides):

```bash
cd tools/e2e
E2E_TELEMETRY_DISABLED=1 DO_NOT_TRACK=1 npm install --no-save @e2e-dev/acp
```

2. Create a gitignored `tools/e2e/e2e.local.config.ts`:

```ts
import type { E2EConfig } from 'e2e';
import { antigravity, claudeCode, codex } from '@e2e-dev/acp';
import baseConfig from './e2e.config.js';

// Pick your already-authenticated local ACP coding agent via E2E_ACP_PROVIDER:
// - antigravity: `agy acp --login`
// - claude-code: `claude` CLI login
// - codex: `codex login`
const provider = process.env.E2E_ACP_PROVIDER ?? 'antigravity';
const executor =
  provider === 'claude-code'
    ? claudeCode()
    : provider === 'codex'
      ? codex()
      : antigravity();

export default {
  ...baseConfig,
  telemetry: false,
  agents: {
    default: { executor },
  },
} satisfies E2EConfig;
```

3. Run with `--config`:

```bash
E2E_ACP_PROVIDER=antigravity ./scripts/run-e2e.sh --config tools/e2e/e2e.local.config.ts --app notch
```

> [!WARNING]
> Never commit `tools/e2e/e2e.local.config.ts` or any API keys. Both root `.gitignore` and `tools/e2e/.gitignore` ignore `e2e.local.config.*` automatically. To replay previously recorded `.replay.yaml` agent traces offline with zero model calls, run `./scripts/run-e2e.sh --strict-cache`.
