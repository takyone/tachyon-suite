# Developer & Contributor Guide

<p>
  <a href="DEVELOPMENT.md"><strong>English</strong></a> · <a href="DEVELOPMENT.ja.md">日本語</a> · <a href="../README.md">Back to README</a> · <a href="VERIFICATION_PLAN.md">Verification Plan</a> · <a href="E2E_TESTING.md">E2E Testing</a> · <a href="CONFIG_PROTOCOL.md">Config Protocol</a> · <a href="RELEASE_SETUP.md">Release Setup</a>
</p>

This guide covers building Tachyon Suite from source, workspace architecture, Shift-Left formal verification (`sTLA+` + `Verus`), binary zero-telemetry audits, Japanese UI/docs linting, and independent per-app releases.

---

## Requirements

- macOS 14.2 Sonoma or newer (macOS 26 Tahoe or newer for `TachyonBar`)
- Rust stable toolchain (`cargo`, `rustup`)
- Xcode Command Line Tools (`xcode-select --install`)

---

## Build & Install Locally from Source

```bash
git clone https://github.com/takyone/tachyon-suite.git
cd tachyon-suite

# Run all workspace unit tests (warnings denied)
RUSTFLAGS="-D warnings" cargo test --workspace --locked

# Build, bundle, sign locally, and install a single app (hub | notch | bar | mixer)
./scripts/bundle.sh hub --install

# Or build and install all four apps into /Applications/ (+ ~/.local/bin/tyhub)
./scripts/bundle.sh all --install
```

---

## Workspace Structure

```text
tachyon-suite/
├── crates/
│   ├── tachyon-policy/   # Pure std, #![forbid(unsafe_code)], 44 Verus/PDD formal proofs
│   ├── tachyon-core/     # Atomic 0600 storage, TCC helpers, opt-in updater, IPC contract
│   ├── tachyon-i18n/     # Compile-time checked EN/JA/System localization via NSLocale
│   └── tachyon-ui/       # Shared dark-glass AppKit tokens, widgets, VolumeSlider & offline icons
├── apps/
│   ├── tachyon-hub/      # TachyonHub.app + tyhub CLI / MCP Gateway + standalone README
│   ├── tachyon-notch/    # TachyonNotch.app + standalone README
│   ├── tachyon-bar/      # TachyonBar.app + standalone README
│   └── tachyon-mixer/    # TachyonMixer.app + standalone README
├── schemas/              # service.schema.json / provider.schema.json (JSON Schema 2020-12)
├── specs/                # 7 sTLA+ formal state-machine specifications (.tla + .cfg)
├── entitlements/         # Per-app Hardened Runtime entitlements plists
├── homebrew/Casks/       # Cask templates synced automatically to github.com/takyone/homebrew-tap
├── tools/
│   ├── ja-lint/          # Isolated textlint + preset-ai-writing + prh configuration
│   └── e2e/              # Isolated macOS visual & functional E2E suite (e2e + @e2e-dev/desktop)
├── scripts/              # bundle.sh, release.sh, run-e2e.sh, verify_no_telemetry.sh, lint-ja.sh, setup-release-secrets.sh
└── .githooks/            # Shift-Left pre-commit & pre-push local CI gates
```

---

## Shift-Left Formal Verification & Local-First CI

Because the codebase is 100% vibe-coded, safety invariants and zero-telemetry boundaries are verified automatically in fast local Git hooks (`pre-commit` / `pre-push`) and GitHub Actions CI:

| Layer | Tool | What It Proves / Checks | Cadence |
|---|---|---|---|
| **1. State-Machine Models** | **sTLA+** (`stla tlc`, zero Java) | 7 bounded `.tla` specs in [`specs/`](../specs/) proving `NoImplicitUpdateCheck`, `NoIncognitoLeak`, TCC consent boundaries, Gateway IAM & Polyfill tasks, Notch Keep Awake & media states, Bar backup-before-write, and Mixer tap lifecycle | Staged specs on `pre-commit`; all 7 on `pre-push` & CI (`ubuntu-latest`) |
| **2. Pure Rust Proofs** | **PDD Kit / Verus** (`verus --crate-type=lib`) | 44 machine-checked proofs (`0` `admit()`/`assume()`) in [`crates/tachyon-policy`](../crates/tachyon-policy) (`#![forbid(unsafe_code)]`, zero deps) proving loopback-only network guards, explicit-only update checks, IAM deny-precedence, task monotonicity, bounds clamping, and volume guards | `crates/tachyon-policy` on `pre-commit`, `pre-push` & CI (`ubuntu-latest`) |
| **3. Fast Unit Tests** | `cargo test --workspace --locked` | Policy edge cases, URL/header sanitization, secret scrubbing, `0600` atomic storage, drop-in config loading, i18n, and app integration tests | `tachyon-policy` on `pre-commit` (<1s); full workspace on `pre-push` & CI |
| **4. Zero-Telemetry Static & Binary Audit** | [`scripts/verify_no_telemetry.sh`](../scripts/verify_no_telemetry.sh) | Confirms zero HTTP/TLS crates in `Cargo.lock`, zero telemetry URLs or `UdpSocket` in source, strict loopback `TcpStream` / bounded `curl` confinement, and Mach-O `otool -L` / `nm -u` linkage free of `CFNetwork`, `NSURLSession`, `libcurl`, and `Network.framework` | Every `pre-commit`, `pre-push`, CI & release build |
| **5. Japanese Documentation & UI Lint** | [`scripts/lint-ja.sh`](../scripts/lint-ja.sh) | `textlint` (`preset-ja-technical-writing` + `@textlint-ja/preset-ai-writing` + `prh`), extracted UI string terminology audit, and `yomiyasu_lint.py` | Local & CI (`ubuntu-latest`) |

### Local Verification Setup

```bash
# Activate .githooks/pre-commit and .githooks/pre-push
./scripts/install-hooks.sh

# Check or install sTLA+ (zero-Java) and Verus for Apple Silicon / Linux
./scripts/bootstrap-verify-tools.sh

# Run static & binary zero-telemetry checks manually
./scripts/verify_no_telemetry.sh --workspace --require-binary

# Run Japanese README & UI terminology lint (STRICT_YOMIYASU=1 fails on warnings too)
STRICT_YOMIYASU=1 ./scripts/lint-ja.sh
```

See [`docs/VERIFICATION_PLAN.md`](VERIFICATION_PLAN.md) and [`SECURITY.md`](../SECURITY.md) for the full threat model and verification matrix.

---

## Declarative Config Directories & Schemas

TachyonHub loads declarative JSON files from `~/.config/tachyon-hub/` without overwriting them during GUI saves:

- `services.d/*.json` — Local dev servers, MCP servers, Cron, and One-shot jobs (`tachyonhub.service/v1`, schema: [`schemas/service.schema.json`](../schemas/service.schema.json))
- `providers/*.json` — External activity snapshots (`tachyonhub.provider/v1`, schema: [`schemas/provider.schema.json`](../schemas/provider.schema.json))
- `policies.d/*.json` — Additive gateway IAM ACL rules merged fail-closed (explicit deny wins across all files)
- `~/.config/tachyon/language.json` — Shared display language (`system` / `en` / `ja`)

```bash
tyhub config init
tyhub config validate
```

See [`docs/CONFIG_PROTOCOL.md`](CONFIG_PROTOCOL.md) and [`docs/PROVIDER_PROTOCOL.md`](PROVIDER_PROTOCOL.md) for the complete protocol specification.

---

## Independent Per-App Releases & Apple Notarization

Each app crate (`apps/tachyon-{hub,notch,bar,mixer}/Cargo.toml`) maintains its own SemVer version and independent release tag (`hub-v*`, `notch-v*`, `bar-v*`, `mixer-v*`), alongside optional coordinated suite tags (`v*`):

```bash
# Single-app release (example: TachyonBar 0.1.1)
./scripts/release.sh --app bar --bump 0.1.1 --notes
git add apps/tachyon-bar/Cargo.toml Cargo.lock homebrew/Casks/tachyon-bar.rb CHANGELOG.md docs/release-drafts/
git commit -m "release(bar): bar-v0.1.1"
./scripts/release.sh --app bar --tag --push

# Coordinated full-suite release
./scripts/release.sh --app all --bump 0.2.0 --notes
```

Pushing a matching tag triggers [`.github/workflows/release.yml`](../.github/workflows/release.yml) to run formal preflight checks, build & Hardened-Runtime sign arm64 bundles, submit to Apple notarization (`xcrun notarytool`), staple & verify Gatekeeper acceptance (`spctl --assess`), publish GitHub Release assets + `SHA256SUMS.txt`, and update affected Casks in `github.com/takyone/homebrew-tap`. See [`docs/RELEASE_SETUP.md`](RELEASE_SETUP.md) for certificate and secret setup.

---

## Beta Channel & macOS Visual E2E Verification

Prerelease builds (`*-beta.*`) are published as GitHub Pre-releases and synced to separate `tachyon-<app>@beta` Homebrew Casks without touching stable Casks. Install a beta build locally via `tyhub update --app <app> --channel beta`, then run the isolated macOS visual & functional E2E suite under [`tools/e2e/`](../tools/e2e/):

```bash
# Switch one app to the beta channel and install its notarized build
tyhub update --app hub --channel beta

# Preflight: TypeScript typecheck, zero-telemetry check, e2e doctor, and test list
./scripts/run-e2e.sh --check

# Run visual & functional E2E tests against installed /Applications/Tachyon*.app
./scripts/run-e2e.sh --app all
```

`tools/e2e/` is completely isolated from `Cargo.toml` / `Cargo.lock`, enforces `telemetry: false` plus `E2E_TELEMETRY_DISABLED=1 DO_NOT_TRACK=1`, and requires no paid API keys by default. See [`docs/E2E_TESTING.md`](E2E_TESTING.md) for macOS permissions, snapshot updates (`--update-snapshots`), `--strict-cache`, and optional local ACP agent setup.
