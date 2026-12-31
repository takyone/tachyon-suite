## TachyonHub hub-v0.1.1 (2026-12-31)

### Install or Upgrade via Homebrew

```bash
brew tap takyone/tap
brew upgrade --cask tachyon-hub
# Or via CLI:
tyhub update --app hub
```

### Verification Summary
- **sTLA+**: All 7 state-machine specs verified (`stla tlc`)
- **Verus**: Pure Rust policy proofs verified (`verus --crate-type=lib crates/tachyon-policy/src/verus_specs.rs`, 0 `admit()`/`assume()`)
- **Zero-Telemetry Audit**: `./scripts/verify_no_telemetry.sh --workspace --require-binary` passed

### Features & Improvements
- feat: add beta release channel, remote release workflow, and isolated e2e macOS visual suite (#1) (`603c9be`)
