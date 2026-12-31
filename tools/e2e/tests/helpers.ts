import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { Locator } from 'e2e';
import type { DesktopContext, DesktopScreen } from '@e2e-dev/desktop';

export interface BoundingBox {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

export interface MacOSVersionInfo {
  readonly productVersion: string;
  readonly major: number;
}

/**
 * Reads the macOS marketing version (`sw_vers -productVersion`), returning
 * `{ productVersion: '0.0', major: 0 }` on non-macOS platforms.
 */
export function getMacOSVersion(): MacOSVersionInfo {
  if (process.platform !== 'darwin') {
    return { productVersion: '0.0', major: 0 };
  }
  try {
    const raw = execFileSync('/usr/bin/sw_vers', ['-productVersion'], {
      encoding: 'utf8',
      timeout: 3_000,
    }).trim();
    const major = Number.parseInt(raw.split('.')[0] ?? '0', 10);
    return {
      productVersion: raw,
      major: Number.isFinite(major) ? major : 0,
    };
  } catch {
    return { productVersion: '0.0', major: 0 };
  }
}

/**
 * Locates the `tyhub` CLI executable (or embedded `TachyonHub.app` binary).
 */
export function resolveTyhubBinary(): string | null {
  const appDir = process.env.TACHYON_APP_DIR ?? '/Applications';
  const candidates = [
    process.env.TACHYON_TYHUB_BIN,
    path.join(os.homedir(), '.local', 'bin', 'tyhub'),
    '/opt/homebrew/bin/tyhub',
    '/usr/local/bin/tyhub',
    path.join(appDir, 'TachyonHub.app', 'Contents', 'MacOS', 'tachyon-hub'),
  ].filter((p): p is string => typeof p === 'string' && p.length > 0);

  for (const candidate of candidates) {
    try {
      fs.accessSync(candidate, fs.constants.X_OK);
      return candidate;
    } catch {
      // Try next candidate.
    }
  }
  return null;
}

/**
 * Runs a `tyhub` CLI subcommand synchronously and returns parsed stdout/stderr.
 */
export function runTyhub(args: readonly string[]): {
  readonly bin: string;
  readonly stdout: string;
} {
  const bin = resolveTyhubBinary();
  if (!bin) {
    throw new Error(
      'tyhub binary not found. Install TachyonHub (`./scripts/bundle.sh hub --install` or `brew install --cask tachyon-hub@beta`) or set TACHYON_TYHUB_BIN.',
    );
  }
  const stdout = execFileSync(bin, [...args], {
    encoding: 'utf8',
    timeout: 10_000,
  });
  return { bin, stdout };
}

/**
 * Picks the most relevant visible desktop window screen from `context.screens()`.
 * Falls back to the primary `screen` fixture when no separate window exists.
 */
export async function findOpenWindowScreen(
  context: DesktopContext,
  fallback: DesktopScreen,
): Promise<DesktopScreen> {
  const openScreens = await context.screens();
  for (const candidate of openScreens) {
    if (!(await candidate.isClosed())) {
      return candidate;
    }
  }
  return fallback;
}

/**
 * Asserts that each named locator renders with a positive bounding box and
 * does not clip past negative origin or overlap horizontally with its sibling
 * controls on the same row.
 */
export async function assertRowControlsNotClipped(
  controls: ReadonlyArray<{ readonly label: string; readonly locator: Locator }>,
  options: { readonly maxWidth?: number; readonly maxHeight?: number } = {},
): Promise<readonly { readonly label: string; readonly box: BoundingBox }[]> {
  const measured: { label: string; box: BoundingBox }[] = [];

  for (const { label, locator } of controls) {
    const box = await locator.boundingBox();
    if (!box) {
      throw new Error(`Expected visible bounding box for control "${label}", got null`);
    }
    if (box.width <= 0 || box.height <= 0) {
      throw new Error(
        `Control "${label}" collapsed to empty geometry: ${JSON.stringify(box)}`,
      );
    }
    if (box.x < -1 || box.y < -1) {
      throw new Error(
        `Control "${label}" clipped past window origin: ${JSON.stringify(box)}`,
      );
    }
    if (options.maxWidth !== undefined && box.x + box.width > options.maxWidth + 2) {
      throw new Error(
        `Control "${label}" overflows horizontal bound ${options.maxWidth}pt: ${JSON.stringify(box)}`,
      );
    }
    if (options.maxHeight !== undefined && box.y + box.height > options.maxHeight + 2) {
      throw new Error(
        `Control "${label}" overflows vertical bound ${options.maxHeight}pt: ${JSON.stringify(box)}`,
      );
    }
    measured.push({ label, box });
  }

  // Verify controls occupying the same vertical band do not overlap horizontally.
  const sorted = [...measured].sort((a, b) => a.box.x - b.box.x);
  for (let i = 1; i < sorted.length; i += 1) {
    const prev = sorted[i - 1]!;
    const curr = sorted[i]!;
    const verticalOverlap =
      Math.min(prev.box.y + prev.box.height, curr.box.y + curr.box.height) -
      Math.max(prev.box.y, curr.box.y);
    if (verticalOverlap > 4) {
      const horizontalOverlap = prev.box.x + prev.box.width - curr.box.x;
      if (horizontalOverlap > 2) {
        throw new Error(
          `Controls "${prev.label}" (${JSON.stringify(prev.box)}) and "${curr.label}" (${JSON.stringify(curr.box)}) overlap horizontally by ${horizontalOverlap.toFixed(1)}pt`,
        );
      }
    }
  }

  return measured;
}
