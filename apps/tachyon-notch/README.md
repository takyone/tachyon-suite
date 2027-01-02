<div align="center">
  <img src="assets/TachyonNotch.png" width="96" height="96" alt="TachyonNotch app icon" />
  <h1>TachyonNotch</h1>
  <p>A compact MacBook Dynamic Notch utility for Keep Awake (AC lid-closed &amp; Screen Off), Timers &amp; Pomodoro, Now Playing media, and a drag-and-drop File Shelf with AirDrop — written in pure Rust &amp; native AppKit.</p>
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
  <img src="assets/demo.gif" width="720" alt="TachyonNotch demo showing AC lid-closed Keep Awake, Screen Off, Now Playing controls, and AirDrop File Shelf" />
</div>

<br />

> [!NOTE]
> **About TachyonNotch (100% Vibe-Coded)**
>
> TachyonNotch is a small personal macOS utility written **100% through vibe coding (AI-assisted authoring)** to handle MacBook keep-awake sessions, focus timers, media controls, and temporary file staging right from the notch (~39 MB RSS, public APIs only, no root). With genuine respect for the many creative notch utilities built by dedicated developers, this app is simply a lightweight personal tool shaped around my own daily workflow.
>
> It installs and runs completely standalone. Alongside unit tests, each change is checked with [sTLA+](https://github.com/vjeux/stlaplus) state-machine models in [`specs/`](../../specs/) (`NotchPrivacyAndMediaState.tla`, `NotchAwakeAndScreenOff.tla`, `CommonPermissionsAndNetwork.tla`), [Verus](https://github.com/verus-lang/verus) (`pdd-kit`) proofs in [`crates/tachyon-policy`](../../crates/tachyon-policy), and [`scripts/verify_no_telemetry.sh`](../../scripts/verify_no_telemetry.sh).

---

## Gallery

<table>
  <tr>
    <td align="center" width="33%">
      <img src="assets/preview-awake.png" alt="TachyonNotch Stay Awake panel with Lid Closed AC and Screen Off controls" /><br />
      <sub><b>Keep Awake &amp; Screen Off</b> — Lid-closed AC mode, Screen Off, 20% auto-stop &amp; App Triggers (no root)</sub>
    </td>
    <td align="center" width="33%">
      <img src="assets/preview-media.png" alt="TachyonNotch expanded media controls" /><br />
      <sub><b>Now Playing &amp; Companion Volume</b> — Live visualizer &amp; optional TachyonMixer volume sync</sub>
    </td>
    <td align="center" width="33%">
      <img src="assets/preview-shelf.png" alt="TachyonNotch File Shelf and AirDrop drop zone" /><br />
      <sub><b>File Shelf &amp; AirDrop</b> — Hold files across Spaces or drop directly onto AirDrop</sub>
    </td>
  </tr>
</table>

---

## Key Features

- **Keep Awake (Caffeinate) & Screen Off**: Uses public IOKit power assertions (no root privileges) so long builds or AI agent runs continue with **Lid Closed (AC)** or **Screen Off**, with **Allow Display Sleep**, automatic stop below **20% battery**, **Keep Disk Awake**, and event-driven **App Triggers**.
- **Timer & Pomodoro Focus**: Built-in countdown timer and Pomodoro cycle (`Focus` / `Short Break` / `Long Break`) with **Auto Awake** during focus sessions and macOS completion notifications.
- **Now Playing Across Apps & Browsers**: Displays compact live playback status and a 4-bar visualizer, expanding to track controls for Apple Music, Spotify, Safari, Chrome, and Safari YouTube / YouTube Music Web Apps via public APIs. Private/incognito windows are never read, displayed, or queried for cover art.
- **File Shelf & Instant AirDrop**: Drag files onto the notch to stage them across macOS Spaces, drag them out into any app, click to reveal in Finder, or drop onto the AirDrop zone for immediate sharing.
- **Optional TachyonMixer Volume Sync**: When [TachyonMixer](../tachyon-mixer/README.md) is installed, displays synced `0%–150%` per-app volume sliders directly inside the Media tab.
- **Bilingual UI**: Built-in **English / 日本語 / System** switching shared via `~/.config/tachyon/language.json`.

---

## Install & Update

### Install via Homebrew (Apple Silicon, Developer ID Signed & Notarized)

```bash
brew tap takyone/tap
brew install --cask tachyon-notch
```

### Updating

- **GUI menu**: Expand the notch, open the options menu (`…`), and select **Check for Updates…**. Update checks run strictly on explicit user action against GitHub Releases (on-demand only, with zero background polling).
- **CLI**:

```bash
# Upgrade directly with Homebrew
brew upgrade --cask tachyon-notch

# Or, if TachyonHub (tyhub) is also installed:
tyhub update --check
tyhub update
```

### Build from Source

Requirements: macOS 14.2 Sonoma or newer, Rust toolchain (`cargo`), and Xcode Command Line Tools.

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite
./scripts/bundle.sh notch --install
```

---

## Configuration & Optional Sibling Integration

| Path | Purpose |
|---|---|
| `~/Library/Application Support/TachyonNotch/power.json` | Keep Awake policy, low-battery threshold, and App Trigger list |
| `~/Library/Application Support/TachyonNotch/shelf.json` | Persisted File Shelf item references |
| `~/.config/tachyon/language.json` | Shared **English / 日本語 / System** language preference across Tachyon Suite apps |

- **Optional TachyonMixer Sync**: TachyonNotch works standalone. If [TachyonMixer](../tachyon-mixer/README.md) is installed, TachyonNotch reads `~/Library/Application Support/TachyonMixer/config.json` and exchanges local `NSDistributedNotificationCenter` updates (`dev.takyone.tachyon-mixer.*`) so TachyonMixer remains the sole owner of Core Audio Process Taps.

---

## Keyboard Shortcuts

When the notch is expanded:

| Shortcut | Action |
|---|---|
| `Tab` / `⇧Tab` | Switch tabs (`Media` / `Focus` / `Shelf`) |
| `⌃Tab` / `⌥Tab` | Switch Focus sub-tabs (`Timer` / `Pomodoro` / `Stay Awake`) |
| `Space` | Play/Pause (Media), Start/Pause (Timer & Pomodoro), or Toggle (Stay Awake) |
| `S` | Skip current Pomodoro phase |
| `R` | Reset Timer or Pomodoro |
| `Esc` | Collapse the notch |

---

## Permissions

TachyonNotch requests permissions only when you use features that need them, and provides live status links inside its options menu (`…`):

| Permission | Scope | Used For | System Settings Path |
|---|---|---|---|
| **Automation** | Recommended | Reading playback metadata and controlling Music, Spotify, Safari, and Chrome | Privacy & Security → **Automation** |
| **Accessibility** | Optional | Reading track titles, cover art, and controls in Safari YouTube / YouTube Music Web Apps | Privacy & Security → **Accessibility** |
| **Notifications** | Optional | Timer, Pomodoro, and Keep Awake completion alerts | **Notifications** → **TachyonNotch** |

---

<div align="center">
  <p>
    Part of <a href="../../README.md"><strong>Tachyon Suite</strong></a> ·
    <a href="../tachyon-hub/README.md">TachyonHub</a> ·
    <a href="../tachyon-bar/README.md">TachyonBar</a> ·
    <a href="../tachyon-mixer/README.md">TachyonMixer</a> ·
    <a href="../../SECURITY.md">Security</a> ·
    <a href="../../LICENSE">MIT License</a>
  </p>
</div>
