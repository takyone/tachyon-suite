## TachyonHub hub-v0.1.2-beta.1 (2026-12-31)

### Install or Upgrade Beta via Homebrew

> **Pre-release (`beta` channel)**: Published to the opt-in `@beta` Cask; stable Casks are unaffected. Switch back anytime with `tyhub update --app hub --channel stable`.

```bash
brew tap takyone/tap
brew install --cask tachyon-hub@beta
# Or via CLI:
tyhub update --app hub --channel beta
```

### Verification Summary
- **sTLA+**: All 7 state-machine specs verified (`stla tlc`)
- **Verus**: Pure Rust policy proofs verified (`verus --crate-type=lib crates/tachyon-policy/src/verus_specs.rs`, 0 `admit()`/`assume()`)
- **Zero-Telemetry Audit**: `./scripts/verify_no_telemetry.sh --workspace --require-binary` passed

### Features & Improvements
- fix(update): read sibling app versions from Info.plist, trim root READMEs, add AGENTS.md (#3) (`b52dc54`)
