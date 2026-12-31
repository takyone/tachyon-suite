<div align="center">
  <h1>Tachyon Suite</h1>
  <p>Four small, lightweight personal macOS utilities written in pure Rust &amp; native AppKit — built to keep everyday macOS work fast, private, and comfortable for both humans and AI agents.</p>
  <p>
    <a href="README.md"><strong>English</strong></a> · <a href="README.ja.md">日本語</a> · <a href="docs/DEVELOPMENT.md">For Developers</a> · <a href="SECURITY.md">Security</a> · <a href="docs/CONFIG_PROTOCOL.md">Config Protocol</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-14.2%2B%20%7C%20Bar%2026%2B-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 14.2+ (Bar: macOS 26 Tahoe)" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/Size-6.2%20MB%20Combined-0f766e?style=flat-square" alt="6.2 MB combined across all 4 apps" />
    <img src="https://img.shields.io/badge/Zero%20Telemetry-sTLA%2B%20%2F%20Verus%20Verified-0f766e?style=flat-square" alt="Zero Telemetry verified by sTLA+ and Verus" />
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="apps/tachyon-hub/assets/demo.gif" width="760" alt="TachyonHub interactive demo: unified Activity search, Disk Explorer, and Shots editor with offline Vision OCR" />
</div>

<br />

> [!NOTE]
> **About This Project (100% Vibe-Coded)**
>
> Tachyon Suite is a personal collection of four small macOS utilities built so I can enjoy using macOS comfortably every day, written **100% through vibe coding (AI-assisted authoring)**. There are many thoughtful, mature macOS utilities created by dedicated developers and communities; with genuine respect for their work, these apps are simply small personal tools tailored to my own daily habits.
>
> Every app runs completely standalone (install just the one you want), totals **`6.2 MB` combined** across all four native binaries, and enforces **zero telemetry** backed by formal verification ([sTLA+](https://github.com/vjeux/stlaplus) + [Verus](https://github.com/verus-lang/verus)) and Mach-O binary linkage audits.

---

## Meet the Four Apps

All four apps are written in pure Rust + native AppKit (`objc2`) with built-in **English / 日本語 / System** language switching and near-zero idle CPU. Each app installs and updates independently, so you can pick a single tool or run all four together.

| App | Bundle ID | macOS | What It Solves |
|---|---|---|---|
| **[TachyonHub](apps/tachyon-hub/README.md)** (`tyhub` CLI) | `dev.takyone.tachyon-hub` | 14.2+ | **Agent-First launcher (`⌘Space`)**: search apps, browser tabs, windows, dev servers, MCP tools, clipboard, temporary screenshots with offline OCR, and disk usage from one place — and share local MCP/resources safely with any AI agent via `tyhub --mcp`. |
| **[TachyonNotch](apps/tachyon-notch/README.md)** | `dev.takyone.tachyon-notch` | 14.2+ | **MacBook Notch HUD**: control Now Playing media (with optional TachyonMixer volume sync), run Timers / Pomodoro / Keep Awake (including AC clamshell mode & quick Screen Off), and stage files in a drag-and-drop AirDrop Shelf. |
| **[TachyonBar](apps/tachyon-bar/README.md)** | `dev.takyone.tachyon-bar` | 26.0+ (Tahoe) | **Minimal menu bar organizer**: tuck cluttered menu bar icons behind a single toggle into a frosted floating bar, backed by automatic pre-write plist backup. |
| **[TachyonMixer](apps/tachyon-mixer/README.md)** | `dev.takyone.tachyon-mixer` | 14.2+ | **Driverless per-app volume mixer**: adjust Master and per-app (`0%–150%`) volume directly with Apple's native Core Audio Process Tap API — no virtual audio driver required. |

---

## Everyday Use Cases

### 1. Manage MCP servers once and share them across all your AI agents (`TachyonHub`)
Instead of configuring and maintaining the same MCP servers separately in every AI client (Antigravity, Claude, Codex, Gemini, etc.), register local MCP servers and dev servers once inside **TachyonHub**, then connect each agent to `tyhub --mcp`.
- Per-client access control (`allow` / `deny` rules where explicit deny always wins) lets you scope which tools each client can call.
- API keys stay in macOS Keychain and are scrubbed from tool outputs; browser incognito tabs can be hidden from agents automatically.
- Older `2024-11-05`–`2025-11-25` MCP servers are bridged cleanly to `2026-07-28` clients, and plain local HTTP endpoints or scripts can be exposed as scoped virtual MCP tools.

### 2. Jump between apps, browser tabs, windows, and local dev servers with `⌘Space` (`TachyonHub`)
- Press `⌘Space` to search across **Services** (local dev servers, MCP servers, cron/one-shot jobs), **Context** (open Safari/Chrome/Brave/Arc tabs, windows, external agent sessions), and **System** (disk usage, running processes, macOS settings).
- Start, stop, inspect logs, or probe a local `localhost` endpoint without leaving the launcher.

### 3. Capture screenshots without cluttering your Desktop and copy just the text you need (`TachyonHub` Shots & Clipboard)
- Press `⌘⇧5` to capture an area, full screen, or scrolling page into an auto-expiring temporary shelf instead of piling files on the Desktop.
- Open the unified Clipboard & Shots popup (`⌘⇧V`), highlight just the lines you need using offline **Apple Vision OCR**, annotate/redact, or discard the shot immediately from the keyboard.

### 4. Reclaim disk space in seconds (`TachyonHub` Disk)
- When macOS storage runs low, drill into heavy folders and caches using parallel `getattrlistbulk(2)` scans and move unwanted caches safely to Trash.

### 5. Keep AI agents running with the lid closed, or run a Pomodoro right in the notch (`TachyonNotch`)
- Switch between **Media**, **Tools** (Timer / Pomodoro / Keep Awake), and **Shelf** from the MacBook notch.
- Turn on **Keep Awake** with **Lid Closed (AC)** + **Screen Off** when you want long-running builds or AI agents to continue while your MacBook is closed on power, with an automatic battery safety cutoff (`< 20%`).
- Drag files up to the notch to hold them temporarily across Spaces or send them straight to AirDrop.

### 6. Declutter your menu bar and balance app volumes during calls (`TachyonBar` & `TachyonMixer`)
- **TachyonBar** hides rarely-touched menu bar icons behind one compact button and reveals them in a clean frosted floating bar whenever you click it.
- **TachyonMixer** lets you lower browser or music volume to 25% during a meeting while keeping your call at 100%, with zero kernel extensions or virtual audio devices.

---

## Gallery

### TachyonHub — Launcher, Disk Explorer & Shots OCR Editor

<table>
  <tr>
    <td align="center" width="33%">
      <img src="apps/tachyon-hub/assets/preview-launcher.png" alt="TachyonHub Launcher and unified Activity tab" /><br />
      <sub><b>Launcher &amp; Activity</b> — Apps, browser tabs, windows, services &amp; external providers</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-hub/assets/preview-disk.png" alt="TachyonHub Disk Explorer" /><br />
      <sub><b>Disk Explorer</b> — Parallel <code>getattrlistbulk(2)</code> drill-down &amp; Spotlight files</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-hub/assets/preview-shots.png" alt="TachyonHub Shots editor with Vision OCR" /><br />
      <sub><b>Shots &amp; Offline OCR</b> — Spotlight, Redact, Scrolling Capture &amp; Apple Vision OCR</sub>
    </td>
  </tr>
</table>

### TachyonNotch, TachyonBar & TachyonMixer

<table>
  <tr>
    <td align="center" width="50%">
      <img src="apps/tachyon-notch/assets/demo.gif" alt="TachyonNotch demo" /><br />
      <sub><b>TachyonNotch</b> — Now Playing, Keep Awake, companion volume &amp; File Shelf</sub>
    </td>
    <td align="center" width="50%">
      <img src="apps/tachyon-notch/assets/preview-media.png" alt="TachyonNotch media controls" />
      <img src="apps/tachyon-notch/assets/preview-shelf.png" alt="TachyonNotch file shelf and AirDrop" /><br />
      <sub><b>Expanded Notch</b> — Media controls synced with TachyonMixer &amp; drag-to-AirDrop shelf</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="apps/tachyon-bar/assets/demo.gif" alt="TachyonBar floating menu bar organizer demo" /><br />
      <sub><b>TachyonBar</b> (macOS 26 Tahoe) — Single toggle icon &amp; frosted floating bar</sub>
    </td>
    <td align="center" width="50%">
      <img src="apps/tachyon-mixer/assets/demo.gif" alt="TachyonMixer per-app volume mixer demo" /><br />
      <sub><b>TachyonMixer</b> — System Master &amp; on-demand Core Audio Process Tap per-app volume</sub>
    </td>
  </tr>
</table>

---

## Install & Update (Homebrew)

All four apps are Apple Developer ID–signed, notarized, and distributed as independent Homebrew Casks for Apple Silicon Macs:

```bash
brew tap takyone/tap

# Install just the app(s) you want:
brew install --cask tachyon-hub
# brew install --cask tachyon-notch
# brew install --cask tachyon-bar
# brew install --cask tachyon-mixer

# Or install all four:
brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer
```

Installing `tachyon-hub` also links the **`tyhub`** CLI automatically:

```bash
tyhub ping                      # Check TachyonHub daemon
tyhub search "clock"            # Search across local Services / Context / System
tyhub update --check --app all  # Explicitly check GitHub Releases for updates
tyhub update --app hub          # Upgrade via Homebrew
# AI agent MCP stdio command: tyhub --mcp
```

- **Explicit updates only**: Every app has a **Check for Updates…** menu item, and `tyhub update` checks GitHub Releases only when you ask. Nothing checks for updates on launch or in the background.
- **Dotfiles-friendly customization**: Drop JSON files into `~/.config/tachyon-hub/{services.d,providers,policies.d}` to manage services, external activity providers, and agent ACL rules declaratively. See [`docs/CONFIG_PROTOCOL.md`](docs/CONFIG_PROTOCOL.md).

*(Requirements: macOS 14.2 Sonoma or newer; `tachyon-bar` requires macOS 26 Tahoe or newer.)*

---

## How Zero Telemetry Is Verified

Rather than asking you to take "offline-first" on trust, every release is checked automatically across three layers:

1. **No background network calls by design** — State-machine models in [`specs/`](specs/) (`sTLA+`, 7 specs) exhaustively verify invariants including `NoImplicitUpdateCheck` (updates run only on explicit user action) and `NoIncognitoLeak` (private/incognito contexts stay hidden from agents).
2. **Machine-checked Rust policy proofs** — [`crates/tachyon-policy`](crates/tachyon-policy) (`#![forbid(unsafe_code)]`, zero external dependencies) carries **44 Verus proofs** (`0` `admit()`/`assume()`) proving loopback-only network guards, explicit update URL pinning, IAM deny-precedence, and volume/bounds safety.
3. **Dependency & Mach-O binary linkage audit** — [`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh) verifies zero HTTP/TLS crates in `Cargo.lock` and inspects compiled binaries with `otool -L` and `nm -u` to ensure none link `CFNetwork`, `NSURLSession`, `libcurl`, or `Network.framework`.

---

## Permissions Guide

Each app requests macOS permissions only when you use a feature that needs it, and shows live status (`Granted` / `Open Settings…`) inside its own **Permissions** menu:

| App | Permission | Used For | System Settings Path |
|---|---|---|---|
| **TachyonHub** | Accessibility *(optional)* | Window snapping, window focus, auto-paste (`⌘V`), scrolling capture | Privacy & Security → **Accessibility** |
| **TachyonHub** | Screen Recording *(optional)* | Area, full-screen, and scrolling screenshots | Privacy & Security → **Screen & System Audio Recording** |
| **TachyonHub** | Automation *(optional)* | Listing & switching open Safari / Chrome / Brave / Arc tabs | Privacy & Security → **Automation** |
| **TachyonNotch** | Automation *(recommended)* | Reading playback metadata & controlling Music, Spotify, Safari, Chrome | Privacy & Security → **Automation** |
| **TachyonNotch** | Accessibility *(optional)* | Reading YouTube / YouTube Music Web App controls in Safari | Privacy & Security → **Accessibility** |
| **TachyonBar** | Menu Bar App List *(required)* | Explicit `NSOpenPanel` selection of `group.com.apple.controlcenter.plist` (with automatic backup before first write) | Native macOS file picker |
| **TachyonBar** | Accessibility *(for drag/click)* | `⌘/⌥+drag` stowing and clicking hidden menu bar icons | Privacy & Security → **Accessibility** |
| **TachyonMixer** | System Audio Recording *(for per-app taps)* | Per-app volume (`0%–150%`) via Apple's Core Audio Process Tap *(Master Volume works immediately)* | Privacy & Security → **Screen & System Audio Recording** |

---

## For Developers

Looking to build from source, explore the Rust workspace, run `sTLA+` / `Verus` / binary audits locally, or cut a release?

- **[Developer & Contributor Guide](docs/DEVELOPMENT.md)** ([日本語](docs/DEVELOPMENT.ja.md)) — source build, workspace layout, Shift-Left hooks, and per-app release scripts
- **[Verification Plan](docs/VERIFICATION_PLAN.md)** & **[Security Policy](SECURITY.md)** — full formal proof coverage and security boundaries
- **[Config Protocol](docs/CONFIG_PROTOCOL.md)** & **[Provider Protocol](docs/PROVIDER_PROTOCOL.md)** — declarative JSON schemas for `services.d/`, `providers/`, and `policies.d/`

## License

MIT — see [`LICENSE`](LICENSE). Tachyon Suite is an independent personal open-source project.
