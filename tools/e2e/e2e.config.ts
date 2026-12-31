import path from 'node:path';
import type { E2EConfig } from 'e2e';
import { desktop, type DesktopAppOptions } from '@e2e-dev/desktop';

const appRootDir = process.env.TACHYON_APP_DIR ?? '/Applications';

/**
 * Set `TACHYON_E2E_ATTACH=1` to attach to an already-running copy on macOS
 * instead of launching an isolated instance. Note that `@e2e-dev/desktop`
 * forbids passing `launchArguments` when attaching to a running copy.
 */
const attachToRunning = process.env.TACHYON_E2E_ATTACH === '1';

/**
 * Physical input (`physicalInput: true`) brings windows forward and enables
 * point taps (`screen.tapAt`), `screen.mouse`, and global/window keyboard
 * shortcuts (`ControlOrMeta+Shift+v`). Set `TACHYON_E2E_PHYSICAL_INPUT=0` to
 * run in background Accessibility-only mode where supported.
 */
const physicalInput = process.env.TACHYON_E2E_PHYSICAL_INPUT !== '0';

/**
 * Strict replay cache mode (`--strict-cache` or `E2E_STRICT_CACHE=1`):
 * guarantees zero external model calls even if a local ACP override adds
 * `agent.act` steps.
 */
const strictCache = process.env.E2E_STRICT_CACHE === '1';

function buildAppOptions(
  bundleId: string,
  appBundleName: string,
  overrideEnvVar: string,
): DesktopAppOptions {
  const overridePath = process.env[overrideEnvVar]?.trim();
  const appPath = overridePath && overridePath.length > 0
    ? overridePath
    : path.join(appRootDir, appBundleName);

  // Force English user defaults during isolated launches so Accessibility
  // labels remain deterministic; omit launchArguments when `attach: true`.
  const launchArguments = attachToRunning
    ? undefined
    : { AppleLanguages: ['en'] };

  return {
    bundleId,
    appPath,
    launchArguments,
  };
}

function desktopTarget(
  name: string,
  bundleId: string,
  appBundleName: string,
  overrideEnvVar: string,
  testFile: string,
) {
  return {
    name,
    appIdentity: bundleId,
    tests: [testFile],
    engine: desktop({
      app: buildAppOptions(bundleId, appBundleName, overrideEnvVar),
      snapshot: 'full',
      physicalInput,
      attach: attachToRunning,
      maxDepth: 32,
      settle: 150,
    }),
  };
}

/**
 * Tachyon Suite macOS visual & functional E2E configuration.
 *
 * Security & privacy invariants:
 * - Zero telemetry: `telemetry: false` disables e2e CLI usage telemetry for
 *   every command loading this config (also enforced by `scripts/run-e2e.sh`
 *   via `E2E_TELEMETRY_DISABLED=1 DO_NOT_TRACK=1`).
 * - Zero hardcoded API keys or model logins: default runs are 100% local and
 *   deterministic using macOS Accessibility locators and `toHaveScreenshot`.
 * - Optional ACP agent providers (Antigravity / Claude Code / Codex) can be
 *   layered via a gitignored `tools/e2e/e2e.local.config.ts` (see
 *   `docs/E2E_TESTING.md`).
 */
export default {
  projectId: 'tachyon-suite-e2e',
  telemetry: false,
  workers: 1,
  retries: 0,
  timeout: 120_000,
  launchTimeout: 30_000,
  actionTimeout: 15_000,
  expect: {
    timeout: 8_000,
    toHaveScreenshot: {
      // Dark-glass NSVisualEffectView vibrancy can shift slightly across
      // macOS wallpapers and subpixel antialiasing.
      maxDiffPixelRatio: 0.02,
      threshold: 0.2,
    },
  },
  output: '.e2e',
  snapshotPathTemplate: '__snapshots__/{testFileName}/{arg}-{target}-{platform}{ext}',
  trace: 'retain-on-failure',
  video: 'off',
  reporters: ['list'],
  cache: {
    mode: process.env.CI ? 'read-only' : 'read-write',
    dir: '.e2e/cache',
    ...(strictCache ? { strict: true } : {}),
  },
  targets: [
    desktopTarget(
      'hub',
      'dev.takyone.tachyon-hub',
      'TachyonHub.app',
      'TACHYON_HUB_APP',
      'tests/tachyon-hub.e2e.ts',
    ),
    desktopTarget(
      'notch',
      'dev.takyone.tachyon-notch',
      'TachyonNotch.app',
      'TACHYON_NOTCH_APP',
      'tests/tachyon-notch.e2e.ts',
    ),
    desktopTarget(
      'bar',
      'dev.takyone.tachyon-bar',
      'TachyonBar.app',
      'TACHYON_BAR_APP',
      'tests/tachyon-bar.e2e.ts',
    ),
    desktopTarget(
      'mixer',
      'dev.takyone.tachyon-mixer',
      'TachyonMixer.app',
      'TACHYON_MIXER_APP',
      'tests/tachyon-mixer.e2e.ts',
    ),
  ],
} satisfies E2EConfig;
