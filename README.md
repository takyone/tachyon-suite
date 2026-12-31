<div align="center">
  <h1>Tachyon Suite</h1>
  <p>Four small, lightweight personal macOS utilities written in pure Rust &amp; native AppKit — built to make everyday macOS work comfortable for both humans and AI agents.</p>
  <p>
    <a href="README.md"><strong>English</strong></a> · <a href="README.ja.md">日本語</a> · <a href="SECURITY.md">Security</a> · <a href="docs/VERIFICATION_PLAN.md">Verification Plan</a>
  </p>
  <p>
    <img src="https://img.shields.io/badge/macOS-14.2%2B%20%7C%20Bar%2026%2B-111827?style=flat-square&logo=apple&logoColor=white" alt="macOS 14.2+ (Bar: macOS 26 Tahoe)" />
    <img src="https://img.shields.io/badge/Rust-Native%20AppKit%20(objc2)-1f2937?style=flat-square&logo=rust&logoColor=white" alt="Rust + Native AppKit" />
    <img src="https://img.shields.io/badge/External%20Crates-23%20Total-0f766e?style=flat-square" alt="23 external crates total" />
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
> Alongside unit tests, local Git hooks and CI run three lightweight checks on each change: [sTLA+](https://github.com/vjeux/stlaplus) state-machine model checks (7 specs in [`specs/`](specs/)), [Verus](https://github.com/verus-lang/verus) (`pdd-kit`) proofs on pure Rust policy helpers ([`crates/tachyon-policy`](crates/tachyon-policy)), and a dependency/source/Mach-O linkage check ([`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh)) to keep local-first boundaries tidy.

---

## The Four Apps

All four apps live in one Rust workspace, share four internal foundation crates (`tachyon-policy`, `tachyon-core`, `tachyon-i18n`, `tachyon-ui`), and stay lightweight together — **23 external Cargo crates total**, **`6.2 MB` combined across all 4 release binaries**, native AppKit (`objc2`), near-zero idle CPU, and built-in **English / 日本語 / System** language switching. **Every app runs completely standalone**, so you can install just the one(s) you want.

| App | Bundle ID | macOS | CLI | Role |
|---|---|---|---|---|
| **[TachyonHub](apps/tachyon-hub/README.md)** | `dev.takyone.tachyon-hub` | 14.2+ | `tyhub` | Agent-First launcher (`⌘Space`), 3-domain (`Services` / `Context` / `System`) unified search, Disk / Procs / Shots / Vision OCR / Window hub, and local MCP Polyfill Gateway |
| **[TachyonNotch](apps/tachyon-notch/README.md)** | `dev.takyone.tachyon-notch` | 14.2+ | — | Compact MacBook Dynamic Notch for Now Playing, optional TachyonMixer volume sync, Keep Awake / Pomodoro / Timer, and File Shelf / AirDrop |
| **[TachyonBar](apps/tachyon-bar/README.md)** | `dev.takyone.tachyon-bar` | 26.0+ (Tahoe) | — | Minimal menu bar organizer with a single toggle icon, frosted floating bar, and pre-write plist backup |
| **[TachyonMixer](apps/tachyon-mixer/README.md)** | `dev.takyone.tachyon-mixer` | 14.2+ | — | Master & per-app (`0%–150%`) volume mixer built on Apple's Core Audio Process Tap API |

> Each app has its own standalone README (`apps/tachyon-{hub,notch,bar,mixer}/README.md`) and independent version/release tag (`hub-v*`, `notch-v*`, `bar-v*`, `mixer-v*`, plus optional coordinated suite tags `v*`).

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

## TachyonHub: An Agent-First App Launcher

`TachyonHub` treats local machine resources and MCP servers as one shared layer so **humans** (`⌘Space` unified **BM25F + RRF** search) and **AI agents** (`tyhub` CLI and `hub_search` over local `0600` Unix socket MCP) work from the same up-to-date view of your Mac:

- **Shared Resource Layer (`Services` / `Context` / `System`)**: Local dev servers and MCP endpoints (`Services`), open browser tabs, windows, clipboard, temporary shots, and external activity providers (`Context`), plus disk diagnostics, processes, and macOS settings (`System`).
- **Unified BM25F + RRF Ranking**: Multi-field Okapi BM25F, CJK/ASCII N-grams, hierarchical group matching, fuzzy matching, and optional loopback-only local embeddings fused with Reciprocal Rank Fusion (`k = 60`).
- **Local MCP Gateway with IAM ACL**: Per-agent profiles (`allow` / `deny` rules where explicit deny always wins and unknown actions fail closed), `agent_visibility` (`default` / `hidden` / `redacted`), Keychain-backed secret injection, and output scrubbing.
- **MCP 2024–2026 Protocol Polyfill**: Bridges existing `2024-11-05`..`2025-11-25` upstream MCP servers to `2026-07-28` clients with bounded async `PolyfillTaskStore` lifecycles, structured output lifting, and offline icon validation.
- **Non-MCP Virtual Services**: Declaratively expose loopback HTTP services and local jobs as scoped virtual MCP tools behind strict `validate_loopback_http_request` checks.

```mermaid
flowchart LR
    Human["Human (⌘Space Launcher · EN/JA)"] --> Ranker["Unified BM25F + RRF Search"]
    Agent["AI Agents (tyhub CLI · MCP stdio)"] --> Socket["0600 Local Unix Socket (getpeereid)"]
    Socket --> Gateway["IAM Gateway ACL & Secret Scrubbing"]
    Gateway --> Ranker
    Gateway --> Polyfill["MCP 2024-2026 Polyfill & Virtual Services"]

    Ranker --> Services["Services (Local MCP & Dev Jobs)"]
    Ranker --> Context["Context (Tabs · Windows · Shots · Providers)"]
    Ranker --> System["System (Disk · Processes · Settings)"]
    Polyfill --> Services
```

---

## Quick Install

### Option 1: Homebrew Tap (Apple Silicon, Developer ID Signed & Notarized)

Each app is published as an independent Cask and runs standalone — install just one app or any combination you like:

```bash
brew tap takyone/tap

# Install a single app (example: TachyonHub only, or TachyonNotch only)
brew install --cask tachyon-hub
# brew install --cask tachyon-notch
# brew install --cask tachyon-bar
# brew install --cask tachyon-mixer

# Or install all four together
brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer
```

Installing `tachyon-hub` also links the **`tyhub`** CLI automatically:

```bash
tyhub ping
tyhub version
tyhub search "clock" --scope services
tyhub config init && tyhub config validate
tyhub update --check --app all
tyhub update --app hub
# MCP stdio server command: tyhub --mcp
```

### Declarative Dotfiles Customization (`services.d/`, `providers/`, `policies.d/`)

After installing `tachyon-hub` standalone via Homebrew, drop regular `*.json` files into `~/.config/tachyon-hub/services.d/`, `~/.config/tachyon-hub/providers/`, or `~/.config/tachyon-hub/policies.d/` to customize your environment declaratively without touching GUI-managed files. See [`docs/CONFIG_PROTOCOL.md`](docs/CONFIG_PROTOCOL.md) and [`schemas/`](schemas/).

### Opt-In Updates & Independent Per-App Releases

- **Explicit updates only**: Every app offers **Check for Updates…** in its menu, and the CLI supports `tyhub update --check` / `tyhub update --app <hub|notch|bar|mixer|all>`. Nothing runs on startup or in the background.
- **Per-app release automation**: Cut an independent app release (e.g. `./scripts/release.sh --app bar --bump 0.1.1 --notes --tag`) or a coordinated suite release (`--app all`).

*(Note: `tachyon-bar` requires macOS 26 Tahoe; `tachyon-hub`, `tachyon-notch`, and `tachyon-mixer` run on macOS 14.2 Sonoma or newer.)*

### Option 2: Build & Install Locally from Source

Requirements: macOS 14.2+ (macOS 26+ for `TachyonBar`), Rust toolchain (`cargo`), Xcode Command Line Tools.

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite

# Run all workspace unit tests
RUSTFLAGS="-D warnings" cargo test --workspace --locked

# Build & install a single app (hub | notch | bar | mixer)
./scripts/bundle.sh hub --install

# Or build, bundle, sign locally, and install all four apps
./scripts/bundle.sh all --install
```

> **Migrating from `Feather*` apps:** On first launch, `tachyon-core` performs a one-time lossless migration from legacy `~/.config/feather-hub` / `~/.config/feather-cast` and `~/Library/Application Support/Feather{Hub,Notch,Bar,Mixer}` into the canonical `Tachyon*` directories (leaving existing target files intact and skipping stale sockets or symlinks).

---

## Shift-Left Formal Verification & Local-First CI

Because the codebase is 100% vibe-coded, Tachyon Suite shifts safety and state-machine verification left into fast local Git hooks so everyday commits stay quick while subtle invariants stay checked:

| Layer | Tool | What It Checks | Cadence |
|---|---|---|---|
| **1. State-Machine Models** | **sTLA+** (`stla tlc`, zero Java) | 7 bounded `.tla` specs in [`specs/`](specs/) covering TCC consent, Gateway IAM & Polyfill tasks, Notch Keep Awake & media states, Bar backup-before-write, and Mixer tap lifecycle | Staged specs on `pre-commit`; all 7 on `pre-push` & CI (`ubuntu-latest`) |
| **2. Pure Rust Proofs** | **PDD Kit / Verus** (`verus --crate-type=lib`) | Machine-checked proofs (39 verified) in [`crates/tachyon-policy`](crates/tachyon-policy) (`#![forbid(unsafe_code)]`, zero deps) for IAM precedence, task monotonicity, bounds clamping, snap containment, and process/volume guards | `crates/tachyon-policy` on `pre-commit`, `pre-push` & CI (`ubuntu-latest`) |
| **3. Fast Unit Tests** | `cargo test --workspace --locked` | Policy edge cases, URL/header sanitization, secret scrubbing, `0600` atomic storage, i18n, and app integration tests | `tachyon-policy` on `pre-commit` (<1s); full workspace on `pre-push` & CI |
| **4. Static & Binary Audit** | [`scripts/verify_no_telemetry.sh`](scripts/verify_no_telemetry.sh) | `Cargo.lock` dependency check, workspace source audit, loopback `TcpStream` & `curl` confinement, and Mach-O `otool -L` / `nm -u` linkage inspection | Every `pre-commit`, `pre-push`, CI & release build |

Enable the local Git hooks and inspect optional formal verification tools:

```bash
# Activate .githooks/pre-commit and .githooks/pre-push
./scripts/install-hooks.sh

# Check or install sTLA+ (zero-Java) and Verus for macOS Apple Silicon / Linux
./scripts/bootstrap-verify-tools.sh

# Run static & binary checks manually
./scripts/verify_no_telemetry.sh --workspace
```

See [`docs/VERIFICATION_PLAN.md`](docs/VERIFICATION_PLAN.md) and [`SECURITY.md`](SECURITY.md) for the full verification matrix and boundaries.

---

## Permissions Guide

Each app requests macOS permissions only when you trigger a feature that needs it, and displays live status (`Granted` / `Open Settings…`) inside its own **Permissions** menu:

| App | Permission | Used For | System Settings Path |
|---|---|---|---|
| **TachyonHub** | Accessibility *(optional)* | Window snapping, window focus, auto-paste (`⌘V`), scrolling capture | Privacy & Security → **Accessibility** |
| **TachyonHub** | Screen Recording *(optional)* | Area, full-screen, and scrolling screenshots | Privacy & Security → **Screen & System Audio Recording** |
| **TachyonHub** | Automation *(optional)* | Listing & switching open Safari / Chrome / Brave / Arc tabs | Privacy & Security → **Automation** |
| **TachyonNotch** | Automation *(recommended)* | Reading playback metadata & controlling Music, Spotify, Safari, Chrome | Privacy & Security → **Automation** |
| **TachyonNotch** | Accessibility *(optional)* | Reading YouTube / YouTube Music Web App controls in Safari | Privacy & Security → **Accessibility** |
| **TachyonBar** | Menu Bar App List *(required)* | Explicit `NSOpenPanel` selection of `group.com.apple.controlcenter.plist` (with automatic backup before first write) | Native macOS file picker |
| **TachyonBar** | Accessibility *(required for drag/click)* | `⌘/⌥+drag` stowing and clicking hidden menu bar icons | Privacy & Security → **Accessibility** |
| **TachyonMixer** | System Audio Recording *(for per-app taps)* | Per-app volume (`0%–150%`) via Apple's Core Audio Process Tap *(Master Volume works immediately)* | Privacy & Security → **Screen & System Audio Recording** |

---

## Workspace Structure

```text
tachyon-suite/
├── crates/
│   ├── tachyon-policy/   # Pure std, #![forbid(unsafe_code)], Verus/PDD formal proofs
│   ├── tachyon-core/     # Atomic 0600 storage, legacy Feather* migration, TCC, IPC constants
│   ├── tachyon-i18n/     # Compile-time EN/JA/System localization via NSLocale
│   └── tachyon-ui/       # Shared dark-glass AppKit tokens, widgets, VolumeSlider & offline icons
├── apps/
│   ├── tachyon-hub/      # TachyonHub.app + tyhub CLI / MCP Gateway
│   ├── tachyon-notch/    # TachyonNotch.app
│   ├── tachyon-bar/      # TachyonBar.app
│   └── tachyon-mixer/    # TachyonMixer.app
├── specs/                # 7 sTLA+ formal state-machine specifications (.tla + .cfg)
├── entitlements/         # Per-app Hardened Runtime entitlements plists
├── homebrew/Casks/       # Cask definitions synced to github.com/takyone/homebrew-tap
├── scripts/              # bundle.sh, verify_no_telemetry.sh, hooks & release helpers
└── .githooks/            # Shift-Left pre-commit & pre-push local CI gates
```

## License

MIT — see [`LICENSE`](LICENSE). Tachyon Suite is an independent personal open-source project.
