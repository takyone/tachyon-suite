<div align="center">
  <img src="assets/TachyonMixer.png" width="96" height="96" alt="TachyonMixer app icon" />
  <h1>TachyonMixer</h1>
  <p>A driverless macOS Master &amp; per-app (<code>0%–150%</code>) volume mixer built on Apple's native Core Audio Process Tap API — written in pure Rust &amp; native AppKit.</p>
  <p>
    <a href="README.md"><strong>English</strong></a> · <a href="README.ja.md">日本語</a> · <a href="../../README.md">Tachyon Suite</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-14.2%2B-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 14.2+" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/Standalone-Single%20App-0f766e?style=flat-square" alt="Standalone app" />
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="assets/demo.gif" width="720" alt="TachyonMixer demo showing call audio staying at 100% while Safari is dragged to 45% and Slack is muted without a virtual audio driver" />
</div>

<br />

> [!NOTE]
> **About TachyonMixer (100% Vibe-Coded)**
>
> TachyonMixer is a small personal macOS utility written **100% through vibe coding (AI-assisted authoring)** so you can turn down a noisy browser or background music without touching your call volume — and without installing any virtual audio driver. With genuine respect for the many mature macOS audio mixers built by dedicated developers, this app is simply a lightweight personal tool tailored to my own everyday setup.
>
> It installs and runs completely standalone. Audio samples are scaled strictly in memory and are never saved to disk or sent over the network. Each change is checked with [sTLA+](https://github.com/vjeux/stlaplus) state-machine models in [`specs/`](../../specs/) (`MixerTapSafetyAndPrivacy.tla`, `CommonPermissionsAndNetwork.tla`), [Verus](https://github.com/verus-lang/verus) (`pdd-kit`) proofs in [`crates/tachyon-policy`](../../crates/tachyon-policy), and [`scripts/verify_no_telemetry.sh`](../../scripts/verify_no_telemetry.sh).

---

## Preview

<div align="center">
  <img src="assets/preview.png" width="560" alt="TachyonMixer popover showing Sound Output, Master Volume, and per-app volume sliders" /><br />
  <sub><b>Master &amp; Per-App Mixer</b> — Output device switcher, Master Volume, and on-demand per-app gain (<code>0%–150%</code>)</sub>
</div>

---

## Key Features

- **Driverless Core Audio Process Tap API**: Adjusts per-app audio gain (`0%–150%`) and per-app mute directly through Apple's macOS 14.2+ Process Tap API (`AudioHardwareCreateProcessTap`), with pure in-memory DSP scaling and soft clip protection.
- **On-Demand Tap Lifecycle (0% Idle Overhead)**: Allocates a Process Tap only when an app's volume is changed away from `100%` or muted, and immediately releases it when reset to `100%`. Untouched apps stay on the native macOS audio path.
- **Master Volume & Sound Output Switcher**: Adjusts system Master Volume (`0%–100%`), toggles system mute, and switches output devices immediately from the popover.
- **Active & Recent Audio Apps**: Lists currently playing apps and recently active audio apps with quick scroll/drag sliders and one-click mute toggles.
- **Optional TachyonNotch Volume Sync**: Synchronizes per-app volume state locally with [TachyonNotch](../tachyon-notch/README.md) when both apps are installed.
- **Bilingual UI**: Built-in **English / 日本語 / System** switching shared via `~/.config/tachyon/language.json`.

---

## Install & Update

### Install via Homebrew (Apple Silicon, Developer ID Signed & Notarized)

```bash
brew tap takyone/tap
brew install --cask tachyon-mixer
```

### Updating

- **GUI menu**: Click the TachyonMixer menu bar icon, open the **Options** menu, and select **Check for Updates…**. Update checks run strictly on explicit user action against GitHub Releases (on-demand only, with zero background polling).
- **CLI**:

```bash
# Upgrade directly with Homebrew
brew upgrade --cask tachyon-mixer

# Or, if TachyonHub (tyhub) is also installed:
tyhub update --check
tyhub update
```

### Build from Source

Requirements: macOS 14.2 Sonoma or newer, Rust toolchain (`cargo`), and Xcode Command Line Tools.

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite
./scripts/bundle.sh mixer --install
```

---

## Configuration & Optional Sibling Integration

| Path | Purpose |
|---|---|
| `~/Library/Application Support/TachyonMixer/config.json` | Saved per-app volume and mute settings (stores only apps modified from `100%` or muted) |
| `~/.config/tachyon/language.json` | Shared **English / 日本語 / System** language preference across Tachyon Suite apps |

- **Optional TachyonNotch Sync**: TachyonMixer works standalone. If [TachyonNotch](../tachyon-notch/README.md) is also installed, both apps exchange local `NSDistributedNotificationCenter` updates (`dev.takyone.tachyon-mixer.*`) so TachyonNotch can control per-app volumes directly in the notch while TachyonMixer remains the sole owner of Core Audio Process Taps.

---

## Controls & Gestures

| Action | Result |
|---|---|
| **Click** TachyonMixer menu bar icon | Open or close the volume mixer popover |
| **Drag or scroll** Master slider | Adjust system Master Volume (`0%–100%`) |
| **Drag or scroll** App slider | Adjust per-app volume (`0%–150%`) |
| **Double-click** App slider | Reset that app to `100%` and release its Process Tap |
| **Click** speaker icon | Mute or unmute system output or an individual app |
| **Reset** / **Reset All Apps to 100%** | Reset all per-app adjustments and release every active Process Tap |

---

## Permissions

Master Volume and Sound Output switching work immediately on launch. Per-app volume control uses macOS System Audio Recording permission:

| Permission | Scope | Used For | System Settings Path |
|---|---|---|---|
| **System Audio Recording** | For per-app taps | Scaling per-app audio buffers (`0%–150%`) and per-app mute via Apple's Core Audio Process Tap API | Privacy & Security → **Screen & System Audio Recording** |

---

<div align="center">
  <p>
    Part of <a href="../../README.md"><strong>Tachyon Suite</strong></a> ·
    <a href="../tachyon-hub/README.md">TachyonHub</a> ·
    <a href="../tachyon-notch/README.md">TachyonNotch</a> ·
    <a href="../tachyon-bar/README.md">TachyonBar</a> ·
    <a href="../../SECURITY.md">Security</a> ·
    <a href="../../LICENSE">MIT License</a>
  </p>
</div>
