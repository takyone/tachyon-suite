<div align="center">
  <img src="assets/TachyonBar.png" width="96" height="96" alt="TachyonBar app icon" />
  <h1>TachyonBar</h1>
  <p>A minimal macOS 26 Tahoe menu bar drawer: tuck hidden icons behind a single toggle into a one-row frosted floating bar, backed by automatic pre-write plist backup — written in pure Rust &amp; native AppKit.</p>
  <p>
    <a href="README.md"><strong>English</strong></a> · <a href="README.ja.md">日本語</a> · <a href="../../README.md">Tachyon Suite</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-26.0%2B%20Tahoe-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 26.0+ Tahoe" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/Standalone-Single%20App-0f766e?style=flat-square" alt="Standalone app" />
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="assets/demo.gif" width="720" alt="TachyonBar demo showing single toggle icon, one-row frosted floating bar, and drag-to-stow interaction" />
</div>

<br />

> [!NOTE]
> **About TachyonBar (100% Vibe-Coded)**
>
> TachyonBar is a small personal macOS utility written **100% through vibe coding (AI-assisted authoring)** so hidden macOS 26 Tahoe menu bar items stay one click away instead of buried in System Settings (~32 MB RSS, 0.0% idle CPU). With genuine respect for the many thoughtful menu bar managers crafted by dedicated developers, this app is simply a compact personal tool tailored to my own desktop habits.
>
> It installs and runs completely standalone. Alongside unit tests, each change is checked with [sTLA+](https://github.com/vjeux/stlaplus) state-machine models in [`specs/`](../../specs/) (`BarConsentAndBackup.tla`, `CommonPermissionsAndNetwork.tla`), [Verus](https://github.com/verus-lang/verus) (`pdd-kit`) proofs in [`crates/tachyon-policy`](../../crates/tachyon-policy), and [`scripts/verify_no_telemetry.sh`](../../scripts/verify_no_telemetry.sh).

---

## Preview

<div align="center">
  <img src="assets/preview.png" width="720" alt="TachyonBar one-row floating drawer opening a hidden VPN menu bar item" /><br />
  <sub><b>One-Row Floating Drawer</b> — Click hidden menu bar items directly from the bar, or drag icons back up anytime</sub>
</div>

---

## Key Features

- **Native macOS 26 Visibility Toggle**: Uses Apple's built-in menu bar visibility configuration (`group.com.apple.controlcenter.plist`, the same switch exposed in System Settings → Menu Bar) after explicit file selection via `NSOpenPanel`.
- **Single Toggle Icon & One-Row Floating Drawer**: Replaces extra separator items with one compact capsule toggle (`•••›` / `•••⌄`) that opens a dark-glass floating bar for your hidden apps.
- **Drag-to-Stow & Drag-to-Restore**: Hold `⌘` or `⌥` and drag an icon down from the menu bar into the floating bar to stow it; drag any tile upward to restore it to the menu bar.
- **Bulk Actions & Auto-Hide New Apps**: Pick apps individually with **Select Apps to Hide…**, toggle **Hide All** / **Show All**, or turn on **Auto-Hide New Menu Bar Apps** to stow newly installed menu bar icons automatically while keeping existing visible apps untouched.
- **Automatic Pre-Write Backup & Protected Core Items**: Saves a backup of `group.com.apple.controlcenter.plist` before its first write and keeps TachyonBar, Clock, and Control Center safely visible.
- **Configurable Auto-Close & Bilingual UI**: Choose **Auto-Close Bar** (`Off` / `5s` / `10s` / `30s`) and switch between **English / 日本語 / System** via `~/.config/tachyon/language.json`.

---

## Install & Update

### Install via Homebrew (Apple Silicon, Developer ID Signed & Notarized)

Requires **macOS 26.0 Tahoe** or newer.

```bash
brew tap takyone/tap
brew install --cask tachyon-bar
```

### Updating

- **GUI menu**: Right-click the TachyonBar menu bar icon (or click `⚙` in the floating bar) and select **Check for Updates…**. Update checks run strictly on explicit user action against GitHub Releases (on-demand only, with zero background polling).
- **CLI**:

```bash
# Upgrade directly with Homebrew
brew upgrade --cask tachyon-bar

# Or, if TachyonHub (tyhub) is also installed:
tyhub update --check
tyhub update
```

### Build from Source

Requirements: macOS 26.0 Tahoe or newer, Rust toolchain (`cargo`), and Xcode Command Line Tools.

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite
./scripts/bundle.sh bar --install
```

---

## Configuration & Backup

| Path | Purpose |
|---|---|
| `~/Library/Application Support/TachyonBar/config.json` | Auto-close timeout, `auto_hide_new_apps`, known app list, and hidden app journal |
| `~/Library/Application Support/TachyonBar/controlcenter.bookmark` | Security-Scoped Bookmark created from your explicit `NSOpenPanel` selection |
| `~/Library/Application Support/TachyonBar/group.com.apple.controlcenter.backup.plist` | Automatic pre-write backup of macOS Control Center's menu bar list |
| `~/.config/tachyon/language.json` | Shared **English / 日本語 / System** language preference across Tachyon Suite apps |

TachyonBar runs completely standalone. When other Tachyon Suite apps are installed, they share only the optional `~/.config/tachyon/language.json` display language preference.

---

## Controls & Gestures

| Action | Result |
|---|---|
| **Click** TachyonBar menu bar icon | Toggle the frosted floating bar |
| **Right-click** icon (or click `⚙`) | Open settings, bulk actions, Permissions, Language, and Check for Updates |
| **`⌘/⌥` + drag down** from menu bar | Stow a menu bar icon into the floating bar |
| **Drag up** from floating bar to menu bar | Restore a hidden icon back to the menu bar |
| **Click** an app tile in the floating bar | Open that hidden app's menu bar menu |

---

## Permissions

TachyonBar displays live permission status inside its menu and floating-bar setup banner:

| Permission | Scope | Used For | System Settings Path |
|---|---|---|---|
| **Menu Bar App List** | Required | Explicit `NSOpenPanel` selection of `group.com.apple.controlcenter.plist` (automatic backup saved before first write) | Native macOS file picker |
| **Accessibility** | Required for drag & hidden click | `⌘/⌥+drag` stowing from the menu bar and clicking stowed icons in the floating bar | Privacy & Security → **Accessibility** |

---

<div align="center">
  <p>
    Part of <a href="../../README.md"><strong>Tachyon Suite</strong></a> ·
    <a href="../tachyon-hub/README.md">TachyonHub</a> ·
    <a href="../tachyon-notch/README.md">TachyonNotch</a> ·
    <a href="../tachyon-mixer/README.md">TachyonMixer</a> ·
    <a href="../../SECURITY.md">Security</a> ·
    <a href="../../LICENSE">MIT License</a>
  </p>
</div>
