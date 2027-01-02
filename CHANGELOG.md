# Changelog

All notable changes to Tachyon Suite (`TachyonHub`, `TachyonNotch`, `TachyonBar`, `TachyonMixer`) are documented in this file.

## [hub-v0.1.2] - 2027-01-02

### Features & Improvements
- fix(update): read sibling app versions from Info.plist, trim root READMEs, add AGENTS.md (#3) (`b52dc54`)

### Documentation & Assets
- docs: refresh EN/JA READMEs and replace demo GIFs & UI previews (#8) (`c9f5411`)

### Other
- release(hub): prepare beta hub-v0.1.2-beta.1 (#5) (`b6240cc`)

## [hub-v0.1.2-beta.1] - 2026-12-31

### Features & Improvements
- fix(update): read sibling app versions from Info.plist, trim root READMEs, add AGENTS.md (#3) (`b52dc54`)

## [hub-v0.1.1] - 2026-12-31

### Features & Improvements
- feat: add beta release channel, remote release workflow, and isolated e2e macOS visual suite (#1) (`603c9be`)

## [v0.1.0] - 2026-12-31

### Initial Public Release
- **TachyonHub (`0.1.0`)**: Local-first 4-tab launcher (`All | Services | Context | System`), clipboard & screenshot history with on-demand OCR highlight copy, disk audit, Agent-First MCP gateway (Unix socket / DPoP / Bearer, BM25+routing, declarative ACL policies), `tyhub` CLI, and drop-in config directories (`services.d/`, `providers/`, `policies.d/`).
- **TachyonNotch (`0.1.0`)**: Dynamic Island-style macOS notch HUD with Media controls, Timer / Pomodoro / Keep-Awake (clamshell & battery threshold controls, screen-off trigger), and File Shelf.
- **TachyonBar (`0.1.0`)**: Native macOS 26+ menu bar icon organizer backed by Apple Control Center settings.
- **TachyonMixer (`0.1.0`)**: Driverless per-application volume mixer built on Core Audio Process Tap.
- **Independent Per-App Versioning & Opt-In Updates**: Independent `hub-v*` / `notch-v*` / `bar-v*` / `mixer-v*` tags, explicit-only GUI `Check for Updates…` and `tyhub update` commands, and per-app EN/JA READMEs.
- **Shift-Left Verification & Zero Telemetry**: 7 `sTLA+` state-machine specs, 44 `Verus` Rust policy proofs (`0` `admit()`/`assume()`), Mach-O binary telemetry audit, Japanese UX/terminology linting (`textlint` + `yomiyasu`), and automated Apple notarization + `takyone/homebrew-tap` Cask publishing.
