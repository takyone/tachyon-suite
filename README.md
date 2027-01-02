<div align="center">
  <h1>Tachyon Suite</h1>
  <p>Four small, fast personal macOS utilities written in pure Rust &amp; native AppKit — built for everyday desktop tasks and local AI agent workflows, with zero telemetry.</p>
  <p>
    <a href="README.md"><strong>English</strong></a> · <a href="README.ja.md">日本語</a> · <a href="docs/DEVELOPMENT.md">For Developers</a> · <a href="SECURITY.md">Security</a> · <a href="docs/CONFIG_PROTOCOL.md">Config Protocol</a> · <a href="https://bsky.app/profile/takyone.bsky.social">Bluesky</a> · <a href="https://github.com/sponsors/takyone">Sponsor</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-14.2%2B%20%7C%20Bar%2026%2B-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 14.2+ (Bar: macOS 26 Tahoe)" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/Size-6.2%20MB%20Combined-0f766e?style=flat-square" alt="6.2 MB combined across all 4 apps" />
    <img src="https://img.shields.io/badge/Zero%20Telemetry-sTLA%2B%20%2F%20Verus%20Verified-0f766e?style=flat-square" alt="Zero Telemetry verified by sTLA+ and Verus" />
    <a href="https://github.com/sponsors/takyone"><img src="https://img.shields.io/badge/Sponsor-GitHub%20Sponsors-ea4aaa?style=flat-square&logo=githubsponsors&logoColor=white" alt="GitHub Sponsors" /></a>
    <img src="https://img.shields.io/badge/License-MIT-0f766e?style=flat-square" alt="MIT License" />
  </p>
  <br />
  <img src="docs/assets/tachyon-suite-overview.png" width="840" alt="Tachyon Suite overview: TachyonHub launcher and task manager, TachyonNotch keep-awake and media HUD, TachyonBar one-row menu bar drawer, and TachyonMixer per-app volume" />
</div>

<br />

> [!NOTE]
> **About This Project (100% Vibe-Coded)**
>
> Tachyon Suite is a personal collection of four small macOS utilities built to keep everyday macOS work fast and quiet, written **100% through vibe coding (AI-assisted authoring)**. With genuine respect for the many mature macOS utilities created by dedicated developers and communities, these apps are small personal tools shaped around my own daily habits.
>
> Every app runs completely standalone (install just the one you want), totals **`6.2 MB` combined** across all four native binaries, and enforces **zero telemetry** backed by formal verification ([sTLA+](https://github.com/vjeux/stlaplus) + [Verus](https://github.com/verus-lang/verus)) and Mach-O binary linkage audits.

---

## Meet the Four Apps

All four apps are written in pure Rust + native AppKit (`objc2`) with built-in **English / 日本語 / System** language switching and near-zero idle CPU. Each app installs and updates independently via Homebrew.

| App | Bundle ID | macOS | What It Solves |
|---|---|---|---|
| **[TachyonHub](apps/tachyon-hub/README.md)** (`tyhub` CLI) | `dev.takyone.tachyon-hub` | 14.2+ | **Keyboard launcher (`⌥Space`) & local MCP hub**: search apps and browser tabs, kill runaway processes (`⌃⇧⎋`), clean disk caches, browse clipboard history, snap windows, take throwaway OCR shots, and unify local MCP servers for AI agents via `tyhub --mcp`. |
| **[TachyonNotch](apps/tachyon-notch/README.md)** | `dev.takyone.tachyon-notch` | 14.2+ | **MacBook Notch HUD**: keep builds or AI agents running lid-closed on AC power, turn off just the display from the notch, run timers/Pomodoro, control Now Playing media, and drag files onto an AirDrop Shelf. |
| **[TachyonBar](apps/tachyon-bar/README.md)** | `dev.takyone.tachyon-bar` | 26.0+ (Tahoe) | **Minimal menu bar drawer**: tuck hidden macOS 26 menu bar items behind a single toggle into a one-row frosted floating bar, with automatic pre-write plist backup. |
| **[TachyonMixer](apps/tachyon-mixer/README.md)** | `dev.takyone.tachyon-mixer` | 14.2+ | **Driverless per-app volume mixer**: adjust Master and per-app (`0%–150%`) volume using Apple's native Core Audio Process Tap API — no virtual audio driver, 0% idle overhead on untouched apps. |

---

## Everyday Use Cases

- **Switch tabs, kill a hot build, and reclaim disk space from one prompt (`TachyonHub`)**: Hit `⌥Space` to jump straight to a Safari or Chrome tab, press `⌃⇧⎋` to inspect CPU/RAM and kill a runaway `rustc` or `node` process safely, drill down into build caches under `System › Disk`, or pull back a copied snippet from `⇧⌘V`.
- **Unify local MCP servers across multiple AI agents (`TachyonHub` / `tyhub --mcp`)**: Point Claude Code, Antigravity, Codex, and Gemini CLI to one `tyhub --mcp` entry instead of duplicating configs and API keys. Across 5 local MCP servers (40 tools), `lazy` mode trims initial `tools/list` by **91.7%** (`17,577 B` → `1,453 B`, est. `4,395` → `364` tokens) and cuts shared 3-client RSS by **66.7%** (`205 MB` → `68 MB`). See [TachyonHub MCP Gateway](apps/tachyon-hub/README.md#local-mcp-gateway).
- **Close the lid while an agent or build keeps running (`TachyonNotch`)**: Enable **Lid Closed (AC)** or click **Screen Off** directly from the notch using public IOKit assertions (no root), with an automatic stop below 20% battery.
- **Reach hidden macOS 26 menu bar icons in one click (`TachyonBar`)**: Keep extra icons stowed behind one compact toggle and open them from a single-row floating bar instead of reopening System Settings.
- **Turn down the browser to 45% without touching your call (`TachyonMixer`)**: Drag Safari or Music down while leaving Zoom/Meet on the native macOS audio path, with zero virtual audio drivers and zero audio recording.

---

## Demos & Gallery

### TachyonHub — Launcher, Task Manager, Disk & Local MCP Gateway

<table>
  <tr>
    <td align="center" width="50%">
      <img src="apps/tachyon-hub/assets/demo.gif" alt="TachyonHub launcher, Procs task manager, Disk cleanup, and OCR demo" /><br />
      <sub><b>TachyonHub (`⌥Space` / `⌃⇧⎋`)</b> — Cross-search, Procs task manager, Disk cleanup &amp; throwaway shots</sub>
    </td>
    <td align="center" width="50%">
      <img src="apps/tachyon-hub/assets/demo-mcp.gif" alt="TachyonHub local MCP gateway demo" /><br />
      <sub><b>Local MCP Gateway (`tyhub --mcp`)</b> — One config across AI clients, lazy schema loading &amp; per-client ACL</sub>
    </td>
  </tr>
</table>

### TachyonNotch, TachyonBar & TachyonMixer

<table>
  <tr>
    <td align="center" width="33%">
      <img src="apps/tachyon-notch/assets/demo.gif" alt="TachyonNotch keep-awake, media, and file shelf demo" /><br />
      <sub><b>TachyonNotch</b> — AC lid-closed awake, Screen Off, media &amp; AirDrop shelf</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-bar/assets/demo.gif" alt="TachyonBar one-row floating menu bar demo" /><br />
      <sub><b>TachyonBar</b> (macOS 26+) — Single toggle &amp; one-row floating drawer</sub>
    </td>
    <td align="center" width="33%">
      <img src="apps/tachyon-mixer/assets/demo.gif" alt="TachyonMixer driverless per-app volume mixer demo" /><br />
      <sub><b>TachyonMixer</b> — Driverless Core Audio Process Tap per-app volume</sub>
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
tyhub procs --limit 10          # Inspect top CPU / RAM processes
tyhub disk diagnose             # Diagnose reclaimable build caches
tyhub update --check --app all  # Explicitly check GitHub Releases for updates
# AI agent MCP stdio command: tyhub --mcp
```

- **Explicit updates only**: Every app has a **Check for Updates…** menu item, and `tyhub update` checks GitHub Releases only when you ask. Nothing checks for updates on launch or in the background.
- **Dotfiles-friendly customization**: Drop JSON files into `~/.config/tachyon-hub/{services.d,providers,policies.d}` to manage services, external activity providers, and agent ACL rules declaratively. See [`docs/CONFIG_PROTOCOL.md`](docs/CONFIG_PROTOCOL.md).

*(Requirements: macOS 14.2 Sonoma or newer; `tachyon-bar` requires macOS 26 Tahoe or newer.)*

---

## How Zero Telemetry Is Verified

Rather than asking you to take "offline-first" on trust, every CI run checks four boundaries automatically:

1. **State-machine models (`sTLA+`, 7 specs)** — [`specs/`](specs/) exhaustively verifies invariants including `NoImplicitUpdateCheck` (updates run only on explicit user action) and `NoIncognitoLeak` (private/incognito contexts stay hidden from agents).
2. **Machine-checked Rust policy proofs (`Verus`, 54 proofs)** — [`crates/tachyon-policy`](crates/tachyon-policy) (`#![forbid(unsafe_code)]`, zero external dependencies, `0` `admit()`/`assume()`) proves loopback-only network guards, explicit update URL pinning, Stable/Beta channel gating, IAM deny-precedence, and volume/bounds safety.
3. **Dependency & Mach-O binary linkage audit** — [`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh) verifies zero HTTP/TLS crates in `Cargo.lock` and inspects compiled binaries with `otool -L` and `nm -u` to ensure none link `CFNetwork`, `NSURLSession`, `libcurl`, or `Network.framework`.
4. **Explicit allowlisted exceptions** — The only outbound calls are explicit user-triggered GitHub Release update checks, opt-in local loopback embeddings (`Ch4`, default off), and read-only media cover art lookups in `TachyonNotch` (disabled in private/incognito windows).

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

## Support

All four apps are free, MIT-licensed, and stay free of in-app nag screens or feature locks. If Tachyon Suite makes your daily Mac workflow a little nicer, optional tips via [GitHub Sponsors](https://github.com/sponsors/takyone) help cover the Apple Developer Program fee and ongoing maintenance.

## License

MIT — see [`LICENSE`](LICENSE). Tachyon Suite is an independent personal open-source project.
