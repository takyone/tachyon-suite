import { expect } from 'e2e';
import { describe, test, type DesktopContext, type DesktopScreen } from '@e2e-dev/desktop';
import {
  assertRowControlsNotClipped,
  findOpenWindowScreen,
  runTyhub,
} from './helpers.js';

/**
 * Opens the TachyonHub launcher panel from the menu bar status item
 * (`NSStatusItem` with accessibility description `"TachyonHub"` or fallback `"⌘"`).
 */
async function openHubLauncher(
  context: DesktopContext,
  screen: DesktopScreen,
): Promise<DesktopScreen> {
  const existingSearch = screen
    .getByRole('textbox', /Search apps|検索/i)
    .or(screen.getByRole('textbox').first());

  if (await existingSearch.isVisible()) {
    return screen;
  }

  const statusItem = screen
    .getByRole('menuitem', /TachyonHub|⌘/i)
    .or(screen.getByRole('menubar').getByRole('menuitem').first());
  await expect(statusItem).toBeVisible();
  await statusItem.tap();

  const openMenuItem = screen.getByRole('menuitem', /Open TachyonHub|TachyonHub を開く/i);
  await expect(openMenuItem).toBeVisible();

  const launcher = await context.waitForScreen(() => openMenuItem.tap());
  await launcher.activate();
  return launcher;
}

describe('TachyonHub CLI & Desktop E2E', { tags: ['hub', 'smoke', 'visual'] }, () => {
  test('tyhub CLI version and live daemon ping succeed', async ({ app, context }) => {
    const versionRun = runTyhub(['version', '--json']);
    const versionJson = JSON.parse(versionRun.stdout) as {
      cli?: string;
      app?: string;
      version?: string;
    };
    expect(versionJson.cli).toBe('tyhub');
    expect(versionJson.app).toBe('TachyonHub');
    expect(typeof versionJson.version).toBe('string');
    expect((versionJson.version ?? '').length).toBeGreaterThan(0);

    await app.open();
    expect(context.platform).toBe('macos');
    expect(context.metadata.driverVersion.length).toBeGreaterThan(0);

    // Wait briefly for TachyonHub's Unix-domain IPC daemon to accept `tyhub ping --json`.
    await expect(async () => {
      const pingRun = runTyhub(['ping', '--json']);
      const pingJson = JSON.parse(pingRun.stdout) as {
        version?: string;
        protocol?: string;
        pid?: number;
      };
      expect(pingJson.protocol).toContain('tachyonhub.ipc');
      expect(typeof pingJson.pid).toBe('number');
    }).toPass({ timeout: 8_000, intervals: [250, 500, 1_000] });
  });

  test('Launcher 4-tab navigation (All / Services / Context / System) & search field', async ({
    app,
    context,
    screen,
  }) => {
    await app.open();
    const launcher = await openHubLauncher(context, screen);

    const searchField = launcher
      .getByRole('textbox', /Search apps|検索/i)
      .or(launcher.getByRole('textbox').first());
    await expect(searchField).toBeVisible();

    // Exercise deterministic typing and clearing in the borderless launcher search bar.
    await searchField.fill('permissions');
    await expect(searchField).toHaveValue('permissions');
    await searchField.clear();

    // Verify all 4 top-domain tabs exist, stay non-overlapping, and switch cleanly.
    const tabNames = ['All', 'Services', 'Context', 'System'] as const;
    const tabControls = tabNames.map((label) => ({
      label,
      locator: launcher.getByRole('button', label),
    }));

    for (const { locator } of tabControls) {
      await expect(locator).toBeVisible();
    }
    await assertRowControlsNotClipped(tabControls, { maxWidth: 740 });

    for (const { locator } of tabControls) {
      await locator.tap();
      await expect(locator).toBeVisible();
    }

    // Return to All before capturing baseline visual regression snapshot.
    await launcher.getByRole('button', 'All').tap();
    await expect(launcher).toHaveScreenshot('hub-launcher-all.png', {
      maxDiffPixelRatio: 0.025,
    });
  });

  test('Clipboard & Shots popup (⇧⌘V) opens cleanly with visual layout check', async ({
    app,
    context,
    screen,
  }) => {
    await app.open();
    const launcher = await openHubLauncher(context, screen);

    // Open the unified Clipboard & Shots drawer via the header ⇧⌘V pill (or shortcut).
    const drawerToggleBtn = launcher.getByRole('button', '⇧⌘V');
    if (await drawerToggleBtn.isVisible()) {
      await drawerToggleBtn.tap();
    } else {
      await launcher.keyboard.press('ControlOrMeta+Shift+v');
    }

    const activeWindow = await findOpenWindowScreen(context, launcher);
    const clipboardTab = activeWindow.getByRole('button', 'Clipboard');
    const shotsTab = activeWindow.getByRole('button', 'Shots');

    await expect(clipboardTab).toBeVisible();
    await expect(shotsTab).toBeVisible();
    await assertRowControlsNotClipped(
      [
        { label: 'Clipboard', locator: clipboardTab },
        { label: 'Shots', locator: shotsTab },
      ],
      { maxWidth: 740 },
    );

    // Switch into Shots vault and verify the `+ Shot` action button renders without clipping.
    await shotsTab.tap();
    const captureShotBtn = activeWindow.getByRole('button', '+ Shot');
    await expect(captureShotBtn).toBeVisible();

    await expect(activeWindow).toHaveScreenshot('hub-clipboard-shots.png', {
      maxDiffPixelRatio: 0.025,
    });

    await activeWindow.keyboard.press('Escape');
  });
});
