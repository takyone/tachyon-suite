import { expect } from 'e2e';
import { describe, test } from '@e2e-dev/desktop';
import { assertRowControlsNotClipped, getMacOSVersion } from './helpers.js';

const macOS = getMacOSVersion();
const skipReason =
  macOS.major >= 26
    ? false
    : `TachyonBar requires macOS 26 Tahoe or newer for native ControlCenter menu bar hiding (detected macOS ${macOS.productVersion})`;

describe('TachyonBar Desktop E2E', { tags: ['bar', 'visual'], skip: skipReason }, () => {
  test('Menu bar toggle opens floating bar panel with clean layout and closes cleanly', async ({
    app,
    context,
    screen,
  }) => {
    await app.open();
    expect(context.platform).toBe('macos');

    // TachyonBar runs as an Accessory menu bar app with a single toggle status item.
    const toggleItem = screen
      .getByRole('menuitem', /TachyonBar/i)
      .or(screen.getByRole('menubar').getByRole('menuitem').first());
    await expect(toggleItem).toBeVisible();

    // Open the floating bar panel by tapping the status item.
    const floatingBar = await context.waitForScreen(() => toggleItem.tap());
    await floatingBar.activate();

    // Settings gear button (`BarMsg::GearA11yLabel`) is always present on the floating bar.
    const gearBtn = floatingBar.getByRole(
      'button',
      /Settings & Bulk Actions|設定と一括操作/i,
    );
    await expect(gearBtn).toBeVisible();

    await assertRowControlsNotClipped([
      { label: 'Settings & Bulk Actions', locator: gearBtn },
    ]);

    await expect(floatingBar).toHaveScreenshot('bar-floating-panel.png', {
      maxDiffPixelRatio: 0.025,
    });

    // Toggle the floating bar closed again via the menu bar status item.
    await toggleItem.tap();
    await expect.poll(() => floatingBar.isClosed(), { timeout: 5_000 }).toBe(true);
  });
});
