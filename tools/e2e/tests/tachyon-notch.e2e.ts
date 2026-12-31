import { expect } from 'e2e';
import { describe, test, type DesktopScreen } from '@e2e-dev/desktop';
import { assertRowControlsNotClipped } from './helpers.js';

/**
 * Expands `TachyonNotch` from its compact hardware-notch state by clicking
 * the `NotchSurfaceView` center (`onNotchClicked:` -> `set_expanded(true)`),
 * then pins it open if the pin toggle is available so hover-exit never collapses
 * the panel mid-assertion.
 */
async function expandNotch(screen: DesktopScreen): Promise<void> {
  const mediaTab = screen.getByRole('button', /^(Media|メディア|再生|‹ All|‹ 全)/i);
  if (!(await mediaTab.isVisible())) {
    await screen.tapAt({ x: '50%', y: '50%' });
  }
  await expect(mediaTab).toBeVisible();

  const pinButton = screen.getByRole('button', /Keep notch expanded|ノッチを開いたまま固定/i);
  if (await pinButton.isVisible()) {
    await pinButton.tap();
  }
}

describe('TachyonNotch Desktop E2E', { tags: ['notch', 'visual'] }, () => {
  test('Notch expands and navigates Media | Focus (Tools) | Shelf tabs without clipping', async ({
    app,
    context,
    screen,
  }) => {
    await app.open();
    expect(context.platform).toBe('macos');

    await expandNotch(screen);

    const mediaTab = screen.getByRole('button', /^(Media|メディア|再生|‹ All|‹ 全)/i);
    // `NotchMsg::TabFocus` renders "Focus" in EN (tooltip "Timer, Pomodoro & Awake") and "ツール" in JA.
    const toolsTab = screen.getByRole('button', /^(Focus|Tools|ツール)$/i);
    const shelfTab = screen.getByRole('button', /^(Shelf|シェルフ|保管)/i);

    await expect(mediaTab).toBeVisible();
    await expect(toolsTab).toBeVisible();
    await expect(shelfTab).toBeVisible();

    // Expanded notch frame is 468 x 208pt; verify header tabs sit inside cleanly.
    await assertRowControlsNotClipped(
      [
        { label: 'Media', locator: mediaTab },
        { label: 'Focus/Tools', locator: toolsTab },
        { label: 'Shelf', locator: shelfTab },
      ],
      { maxWidth: 468, maxHeight: 208 },
    );

    await toolsTab.tap();
    await expect(screen.getByRole('button', /^(Timer|タイマー)$/i)).toBeVisible();

    await shelfTab.tap();
    await expect(screen.getByText(/AirDrop/i).first()).toBeVisible();

    await mediaTab.tap();
    await expect(screen).toHaveScreenshot('notch-expanded-media.png', {
      maxDiffPixelRatio: 0.025,
    });
  });

  test('Timer | Pomodoro | Awake sub-tabs and Allow Display Sleep <-> Screen Off coupling', async ({
    app,
    screen,
  }) => {
    await app.open();
    await expandNotch(screen);

    const toolsTab = screen.getByRole('button', /^(Focus|Tools|ツール)$/i);
    await toolsTab.tap();

    const timerSubTab = screen.getByRole('button', /^(Timer|タイマー)$/i);
    const pomodoroSubTab = screen.getByRole('button', /^(Pomodoro|ポモドーロ)$/i);
    const awakeSubTab = screen.getByRole('button', /^(Awake|Keep Awake|スリープ防止)$/i);

    await expect(timerSubTab).toBeVisible();
    await expect(pomodoroSubTab).toBeVisible();
    await expect(awakeSubTab).toBeVisible();

    await assertRowControlsNotClipped(
      [
        { label: 'Timer', locator: timerSubTab },
        { label: 'Pomodoro', locator: pomodoroSubTab },
        { label: 'Awake', locator: awakeSubTab },
      ],
      { maxWidth: 468, maxHeight: 208 },
    );

    // Cycle Timer -> Pomodoro -> Awake.
    await timerSubTab.tap();
    await expect(screen.getByRole('button', /^(Reset|リセット)$/i)).toBeVisible();

    await pomodoroSubTab.tap();
    await expect(screen.getByRole('button', /^(Skip|スキップ)$/i)).toBeVisible();

    await awakeSubTab.tap();

    const allowDisplaySleepBtn = screen.getByRole(
      'button',
      /Allow Display Sleep|画面スリープを許可/i,
    );
    const screenOffBtn = screen.getByRole('button', /Screen Off|画面オフ/i);

    await expect(allowDisplaySleepBtn).toBeVisible();
    await expect(screenOffBtn).toBeVisible();

    // Verify safety coupling invariant (`can_trigger_display_sleep(allow_display_sleep)`):
    // `Screen Off` is strictly enabled iff `Allow Display Sleep` is ON.
    const initiallyEnabled = await screenOffBtn.isEnabled();

    await allowDisplaySleepBtn.tap();
    if (initiallyEnabled) {
      await expect(screenOffBtn).toBeDisabled();
    } else {
      await expect(screenOffBtn).toBeEnabled();
    }

    // Toggle back to restore the user's original sleep policy cleanly.
    await allowDisplaySleepBtn.tap();
    if (initiallyEnabled) {
      await expect(screenOffBtn).toBeEnabled();
    } else {
      await expect(screenOffBtn).toBeDisabled();
    }

    // Check Awake policy row buttons fit cleanly inside the 468 x 208pt expanded notch
    // without horizontal clipping or overlap.
    const lidClosedBtn = screen.getByRole('button', /Lid Closed|閉じたまま/i);
    const lowBattBtn = screen.getByRole('button', /Stop < 20%|20%以下/i);
    await assertRowControlsNotClipped(
      [
        { label: 'Allow Display Sleep', locator: allowDisplaySleepBtn },
        { label: 'Lid Closed (AC)', locator: lidClosedBtn },
        { label: 'Stop < 20%', locator: lowBattBtn },
      ],
      { maxWidth: 468, maxHeight: 208 },
    );

    await expect(screen).toHaveScreenshot('notch-awake-subtab.png', {
      maxDiffPixelRatio: 0.025,
    });
  });
});
