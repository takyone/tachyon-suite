# Tachyon Suite — Agent Development & Release Rules

This repository hosts four standalone pure-Rust + native AppKit (`objc2`) macOS utilities (`TachyonHub`, `TachyonNotch`, `TachyonBar`, `TachyonMixer`) with strict zero-telemetry and formal-verification guarantees.

## Standard Remote Development & Release Workflow

1. **Development (Gemini Task / AGY Remote / Local)**
   - Never commit or push directly to `main`. Repository protection (`protect-main`) requires a feature branch, a Pull Request, and all 4 required CI checks to pass before merging.
   - Required CI checks (`.github/workflows/ci.yml`):
     1. `sTLA+ Model Checks (7 Specs)` (`formal-stla`)
     2. `Verus Proofs (tachyon-policy)` (`formal-verus`)
     3. `macOS Build, Tests & Binary Telemetry Audit` (`rust-macos`, built with `RUSTFLAGS="-D warnings"`)
     4. `Japanese Docs & UI Terminology Lint` (`lint-ja`)
   - Open a PR against `main`, confirm all 4 checks are green, and leave the PR for the maintainer to review and merge (do not merge or trigger release workflows unless explicitly requested).

2. **Beta Distribution (GitHub Actions: `.github/workflows/release-manage.yml`)**
   - After feature PR(s) are merged into `main`:
     1. Run `release-manage.yml` with `action=prepare-beta-branch`, `app=<hub|notch|bar|mixer|all>`, `version=<X.Y.Z-beta.N>`.
     2. Open and merge the resulting `release/<tag>` PR after CI passes (beta branches must never touch stable `homebrew/Casks/tachyon-*.rb`).
     3. Run `release-manage.yml` with `action=tag-release` for the same `app` and `version`. This triggers `.github/workflows/release.yml` (~3 minutes for Hardened Runtime signing, Apple notarization, GitHub Pre-release, and `takyone/homebrew-tap` `tachyon-<app>@beta` Cask update).

3. **Local Mac Verification (Maintainer Machine)**
   - Install/switch to the notarized beta build and run the isolated visual/functional E2E suite:
     ```bash
     tyhub update --app <app> --channel beta
     git pull && ./scripts/run-e2e.sh --app <app>
     ```
   - If issues are found, fix via a normal feature PR and cut `X.Y.Z-beta.(N+1)`.

4. **Stable Promotion (GitHub Actions: `.github/workflows/release-manage.yml`)**
   - Once Mac E2E verification passes:
     1. Run `release-manage.yml` with `action=promote-stable-branch`, `app=<app>`, `version=<X.Y.Z>`.
     2. Open and merge the resulting `release/<tag>` PR after CI passes.
     3. Run `release-manage.yml` with `action=tag-release` for the stable version.
     4. On the local Mac, switch back to stable: `tyhub update --app <app> --channel stable`.

See `docs/RELEASE_SETUP.md` and `docs/DEVELOPMENT.md` for full details.

## Verification in Remote Linux Sandboxes

- The macOS AppKit crates (`tachyon-core`, `tachyon-i18n`, `tachyon-ui`, `apps/*`) require macOS frameworks and are compiled/tested on GitHub Actions `macos-15` (`rust-macos`).
- Before pushing from a Linux remote VM, always run every Linux-compatible check:
  - `RUSTFLAGS="-D warnings" cargo test -p tachyon-policy --locked`
  - `./scripts/verify_no_telemetry.sh --workspace`
  - `./scripts/lint-ja.sh` (required whenever Japanese READMEs or `i18n.rs` strings change)
  - `bash -n scripts/*.sh .githooks/*` (when shell scripts or hooks change)
- After opening the PR, monitor `gh pr checks <pr-number>` and fix any `rust-macos` or formal-check failures before handing back to the user.

## Core Safety & Documentation Invariants

- **Zero Telemetry**: Never add HTTP/TLS crates to `Cargo.lock`, never use `UdpSocket`, confine `TcpStream` strictly to audited loopback modules, and keep `/usr/bin/curl` confined to the 3 audited sites (`apps/tachyon-hub/src/fuzzy.rs`, `apps/tachyon-notch/src/media.rs`, `crates/tachyon-core/src/updater.rs` — exactly 1 site in `updater.rs`).
- **Explicit Opt-In Updates Only**: Never check for updates automatically at startup or in the background. Never pass `--zap` in Homebrew commands so user configs remain intact.
- **Formal Trust Gate**: Never introduce `admit()` or `assume()` in `crates/tachyon-policy/src/verus_specs.rs`.
- **Documentation Boundaries**: Keep root `README.md` / `README.ja.md` concise and suite-level; place per-app details and use cases in each app's standalone `apps/tachyon-*/README(.ja).md`. Keep Japanese copy compliant with `tools/ja-lint/.textlintrc.json` and `tools/ja-lint/prh.yml`.
- **Public Repository Hygiene**: Never commit personal local filesystem paths, tokens, or secrets.
