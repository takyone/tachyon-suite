<div align="center">
  <img src="assets/TachyonHub.png" width="96" height="96" alt="TachyonHub app icon" />
  <h1>TachyonHub</h1>
  <p>A lightweight, local-first macOS launcher, task manager, disk cleaner, clipboard history hub, and local MCP gateway written in pure Rust &amp; native AppKit.</p>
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
  <img src="assets/demo.gif" width="760" alt="TachyonHub demo showing unified search, Procs task manager, Disk Explorer, and throwaway OCR screenshots" />
</div>

<br />

> [!NOTE]
> **About TachyonHub (100% Vibe-Coded)**
>
> TachyonHub is a small personal macOS utility written **100% through vibe coding (AI-assisted authoring)** to bring daily macOS tasks and local AI-agent tools under one roof. With genuine respect for the many mature macOS launchers built by dedicated developers, this app is simply a lightweight personal tool (~37 MB RSS, 0.0% idle CPU) tailored to my own daily habits.
>
> It installs and runs completely standalone. Alongside unit tests, each change is checked with [sTLA+](https://github.com/vjeux/stlaplus) state-machine models in [`specs/`](../../specs/) (`HubPrivacyAndConsent.tla`, `HubGatewayAndPolyfillTasks.tla`, `CommonPermissionsAndNetwork.tla`), [Verus](https://github.com/verus-lang/verus) (`pdd-kit`) proofs in [`crates/tachyon-policy`](../../crates/tachyon-policy), and [`scripts/verify_no_telemetry.sh`](../../scripts/verify_no_telemetry.sh).

---

## Gallery

<table>
  <tr>
    <td align="center" width="50%">
      <img src="assets/preview-launcher.png" alt="TachyonHub Launcher and unified Activity search" /><br />
      <sub><b>1. Unified Search (`⌥Space`)</b> — Apps, browser tabs, windows, services &amp; external providers</sub>
    </td>
    <td align="center" width="50%">
      <img src="assets/preview-procs.png" alt="TachyonHub System Procs task manager" /><br />
      <sub><b>2. Task Manager (`⌃⇧⎋` Procs)</b> — Spot CPU / <code>phys_footprint</code> RAM hogs &amp; quit or kill safely</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="assets/preview-disk.png" alt="TachyonHub Disk Explorer" /><br />
      <sub><b>3. Disk Explorer (`System › Disk`)</b> — Parallel <code>getattrlistbulk(2)</code> drill-down &amp; cache cleanup</sub>
    </td>
    <td align="center" width="50%">
      <img src="assets/preview-shots.png" alt="TachyonHub Shots editor with offline Vision OCR" /><br />
      <sub><b>4. Clipboard &amp; Shots (`⇧⌘V` / `⇧⌘2`)</b> — Clipboard history, throwaway shots, redaction &amp; Vision OCR</sub>
    </td>
  </tr>
</table>

---

## Key Features

- **Unified Cross-Search (`⌥Space` — `Services` / `Context` / `System`)**: Ranks installed apps, open browser tabs (Safari, Chrome, Brave, Arc), windows, clipboard items, local dev servers, MCP tools, external providers, processes, and settings using Okapi BM25F, CJK/ASCII N-grams, fuzzy matching, and Reciprocal Rank Fusion (`k = 60`).
- **Task Manager (`⌃⇧⎋` `System › Procs`)**: Lists running apps and child processes sorted by CPU or `phys_footprint` RAM, letting you **Quit** (`⌘Q`) or **Force Kill** (`⌘⌫`) runaway builds and browser tabs while protecting `Self` and critical OS processes.
- **Disk Explorer (`System › Disk`)**: Drills into folder sizes using parallel `getattrlistbulk(2)` scans, searches Spotlight files, diagnoses reclaimable caches (Xcode, Cargo, Homebrew, npm), and moves unneeded folders safely to Trash.
- **Clipboard History (`⇧⌘V`)**: Keeps searchable text and image clipboard history locally with quick paste and automatic retention expiry.
- **Window Snapping**: Moves and resizes the active window across halves, quarters, thirds, maximize, center, restore, and multiple displays via Carbon global hotkeys.
- **Temporary Screenshots & Offline Vision OCR (`⇧⌘2` `Shots`)**: Captures auto-expiring screenshots without cluttering Desktop, with spotlight/redact/arrow annotations, sticky-header scrolling capture, and offline Apple Vision OCR.
- **Jobs, Services & Local MCP Gateway (`tyhub --mcp`)**: Manages One-Shot scripts, local Dev Servers, Cron tasks, and downstream MCP servers behind a single `0600` Unix socket (`getpeereid`-verified) and `tyhub --mcp` stdio endpoint.
- **Bilingual UI**: Built-in **English / 日本語 / System** switching shared via `~/.config/tachyon/language.json`.

---

## Local MCP Gateway

<div align="center">
  <img src="assets/demo-mcp.gif" width="760" alt="TachyonHub local MCP gateway demo showing multi-agent consolidation, lazy tool discovery, and per-client ACL" />
</div>

<br />

Point every AI client (Claude Code, Antigravity, Codex, Gemini CLI) to one shared entry instead of maintaining separate configs and API keys per client:

```json
{
  "mcpServers": {
    "tachyonhub": {
      "command": "/opt/homebrew/bin/tyhub",
      "args": ["--mcp"]
    }
  }
}
```

- **Per-server exposure modes (`gateway_expose`)**: `lazy` (exposes only `gateway_search_tools` & `gateway_call_tool` so initial context stays constant), `direct` (`gw__<server>__<tool>`), or `off`.
- **Security & Polyfill**: Per-client IAM ACLs in `~/.config/tachyon-hub/policies.d/` (explicit deny wins, fail-closed), macOS Keychain secret injection with `[REDACTED]` output scrubbing, Non-MCP Virtual Services (loopback HTTP/CLI wrappers), and MCP `2024-11-05`–`2026-07-28` polyfill tasks.
- **Measured overhead & accuracy (Apple M5, Rust release build)**:

| Metric | Direct Connection | Via TachyonHub | Notes |
|---|---|---|---|
| Initial `tools/list` (5 servers / 40 tools) | 17,577 B (~4,395 tok) | **1,453 B (~364 tok)** | **-91.7%** in `lazy` mode (O(1) constant) |
| 3 AI clients × 5 servers downstream RSS | 204.98 MB (15 procs) | **68.33 MB (5 procs)** | **-66.7%** via shared Standby pool |
| Steady-state call latency p50 (Stdio / HTTP) | 0.03 ms / 0.23 ms | **0.16 ms / 0.34 ms** | +0.14 ms / +0.12 ms E2E IPC overhead |
| Public LiveMCPBench (69 servers / 525 tools, Step-Level) | 43.6% Recall@1 (BM25) | **52.1% Recall@1** | +8.5 pt offline hybrid search (`65 µs` p50) |

Reproduce locally without touching your existing config:

```bash
cargo test --release -p tachyon-hub bench_gateway_vs_direct_comprehensive -- --ignored --nocapture
```

---

## Install & Update

### Install via Homebrew (Apple Silicon, Developer ID Signed & Notarized)

```bash
brew tap takyone/tap
brew install --cask tachyon-hub
```

Installing the Cask also links the **`tyhub`** CLI automatically:

```bash
tyhub ping
tyhub search "clock" --scope services
tyhub procs --limit 10
tyhub disk diagnose
tyhub activity list --state active --json
# MCP stdio server: tyhub --mcp
```

### Updating

- **GUI menu**: Click the TachyonHub menu bar icon and select **Check for Updates…**. Update checks run strictly on explicit user action against GitHub Releases (on-demand only, with zero background polling).
- **CLI**:

```bash
# Check latest release on demand
tyhub update --check

# Upgrade installed Homebrew Cask(s)
tyhub update

# Or upgrade directly with Homebrew
brew upgrade --cask tachyon-hub
```

### Build from Source

Requirements: macOS 14.2 Sonoma or newer, Rust toolchain (`cargo`), and Xcode Command Line Tools.

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite
./scripts/bundle.sh hub --install
```

---

## Declarative Config Directory Protocol

TachyonHub keeps its configuration in human-readable JSON files under `~/.config/tachyon-hub/` (`0700` directory, `0600` atomic writes), alongside drop-in folders designed for Git dotfiles, scripts, and external tools:

| Path | Purpose |
|---|---|
| `~/.config/tachyon-hub/config.json` | Core hotkeys, clipboard/shots retention, optional local embeddings, and Agent API settings |
| `~/.config/tachyon-hub/jobs.json` | Jobs & Services managed through the TachyonHub GUI |
| `~/.config/tachyon-hub/services.d/*.json` | Drop-in declarative service definitions (`tachyonhub.service/v1`) merged into Services without being overwritten by GUI edits |
| `~/.config/tachyon-hub/providers/*.json` | External Activity Provider JSON snapshots (`tachyonhub.provider/v1`) watched live with macOS `kqueue` (`EVFILT_VNODE`) |
| `~/.config/tachyon-hub/policies.d/*.json` | Drop-in IAM Gateway ACL policy fragments (`tachyonhub.gateway.policy/v1`) merged fail-closed over `gateway-policy.json` (explicit deny wins) |
| `~/.config/tachyon/language.json` | Shared **English / 日本語 / System** language preference across Tachyon Suite apps |

Inspect, scaffold, and validate the config directories from the CLI:

```bash
tyhub config paths
tyhub config init
tyhub config validate
```

See [`docs/CONFIG_PROTOCOL.md`](../../docs/CONFIG_PROTOCOL.md) for the drop-in `services.d/` and `policies.d/` schemas, and [`docs/PROVIDER_PROTOCOL.md`](../../docs/PROVIDER_PROTOCOL.md) for the `tachyonhub.provider/v1` Activity snapshot protocol.

---

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `⌥Space` *(default; switchable to `⌘Space`)* | Toggle Launcher |
| `⌃⇧⎋` | Open System Processes (`Procs` Task Manager) |
| `⇧⌘V` | Open Clipboard & Shots Drawer |
| `⇧⌘2` | Quick Area Screenshot & Annotation Editor |
| `⌘,` | Open Settings |
| `⌘E` | Open Jobs & Services Manager |
| `⌘G` | Open MCP Gateway Settings |
| `⌃⌥←` / `→` / `↑` / `↓` | Snap window to left / right / top / bottom half |
| `⌃⌥↩` / `⌃⌥C` / `⌃⌥⌫` | Maximize / Center / Restore window |
| `⌃⌥U` / `I` / `J` / `K` | Snap window to top-left / top-right / bottom-left / bottom-right quarter |
| `⌃⌥⌘←` / `→` | Move window to previous / next display |

---

## Permissions

TachyonHub prompts for each macOS permission only when you use a feature that relies on it, and shows live status inside its **Permissions** menu:

| Permission | Scope | Used For | System Settings Path |
|---|---|---|---|
| **Accessibility** | Optional | Window snapping, window focus, clipboard auto-paste (`⌘V`), scrolling capture | Privacy & Security → **Accessibility** |
| **Screen Recording** | Optional | Area, full-screen, and scrolling screenshots | Privacy & Security → **Screen & System Audio Recording** |
| **Automation** | Optional | Listing and switching open Safari / Chrome / Brave / Arc tabs | Privacy & Security → **Automation** |

---

<div align="center">
  <p>
    Part of <a href="../../README.md"><strong>Tachyon Suite</strong></a> ·
    <a href="../tachyon-notch/README.md">TachyonNotch</a> ·
    <a href="../tachyon-bar/README.md">TachyonBar</a> ·
    <a href="../tachyon-mixer/README.md">TachyonMixer</a> ·
    <a href="../../SECURITY.md">Security</a> ·
    <a href="../../LICENSE">MIT License</a>
  </p>
</div>
