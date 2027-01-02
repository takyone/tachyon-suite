## TachyonHub hub-v0.1.2 (2027-01-02)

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
- fix(update): read sibling app versions from Info.plist, trim root READMEs, add AGENTS.md (#3) (`b52dc54`)

### Documentation & Assets
- docs: refresh EN/JA READMEs and replace demo GIFs & UI previews (#8) (`c9f5411`)

### Other
- release(hub): prepare beta hub-v0.1.2-beta.1 (#5) (`b6240cc`)
