import { expect } from 'e2e';
import { describe, test } from '@e2e-dev/desktop';
import { assertRowControlsNotClipped } from './helpers.js';

describe('TachyonMixer Desktop E2E', { tags: ['mixer', 'visual'] }, () => {
  test('Status item opens popover with Master Volume controls and per-app audio list', async ({
    app,
    context,
    screen,
  }) => {
    await app.open();
    expect(context.platform).toBe('macos');

    // TachyonMixer runs as an Accessory menu bar app with tooltip "TachyonMixer · ...".
    const statusItem = screen
      .getByRole('menuitem', /TachyonMixer/i)
      .or(screen.getByRole('menubar').getByRole('menuitem').first());
    await expect(statusItem).toBeVisible();

    // Tap the menu bar icon to open the floating HUD mixer popover (`KeyablePanel`).
    const popover = await context.waitForScreen(() => statusItem.tap());
    await popover.activate();

    // Verify Master Volume section (`MixerMsg::MasterVolume`) and mute toggle.
    const masterLabel = popover.getByText(/Master Volume|マスター音量/i).first();
    await expect(masterLabel).toBeVisible();

    const masterMuteBtn = popover
      .getByRole('button', /Mute \/ Unmute System Output|システム出力のミュート/i)
      .or(popover.getByRole('button').first());
    await expect(masterMuteBtn).toBeVisible();

    // Verify the per-app list area renders either active apps or the clean empty-state copy.
    const appsOrEmpty = popover
      .getByText(
        /^(Apps|アプリ|No active audio|再生中のオーディオなし|No audio apps detected|オーディオアプリが見つかりません)/i,
      )
      .first();
    await expect(appsOrEmpty).toBeVisible();

    // Verify footer status and Reset button stay inside the 320pt popover width.
    const resetBtn = popover.getByRole('button', /^(Reset|リセット)$/i);
    await expect(resetBtn).toBeVisible();

    await assertRowControlsNotClipped(
      [
        { label: 'Master Mute', locator: masterMuteBtn },
        { label: 'Reset', locator: resetBtn },
      ],
      { maxWidth: 340 },
    );

    await expect(popover).toHaveScreenshot('mixer-popover.png', {
      maxDiffPixelRatio: 0.025,
    });

    // Dismiss the popover cleanly.
    await popover.keyboard.press('Escape');
  });
});
