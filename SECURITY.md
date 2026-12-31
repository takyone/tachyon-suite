# Security & Privacy Notes

Tachyon Suite (`TachyonHub`, `TachyonNotch`, `TachyonBar`, `TachyonMixer`) is designed as a local-first set of personal macOS utilities. Alongside unit tests, local Git hooks and CI run four automated verification layers on changes — see [`docs/VERIFICATION_PLAN.md`](docs/VERIFICATION_PLAN.md) for the full technical matrix.

---

## Automated Verification Layers

1. **sTLA+ State-Machine Models (`specs/`, 7 specifications)**:
   - Exhaustively checked via [sTLA+](https://github.com/vjeux/stlaplus) (`stla tlc`, zero Java) across shared permissions/network (`CommonPermissionsAndNetwork.tla`), Hub privacy/consent (`HubPrivacyAndConsent.tla`), Hub Gateway IAM & Polyfill task lifecycle (`HubGatewayAndPolyfillTasks.tla`), Notch media & Keep Awake/Screen-Off safety (`NotchPrivacyAndMediaState.tla`, `NotchAwakeAndScreenOff.tla`), Bar backup-before-write (`BarConsentAndBackup.tla`), and Mixer tap lifecycle (`MixerTapSafetyAndPrivacy.tla`).
2. **Pure Verified Policy Core (`crates/tachyon-policy`, `#![forbid(unsafe_code)]`)**:
   - Dependency-free Rust policy crate verified with [Verus](https://github.com/verus-lang/verus) (`pdd-kit`, `#[cfg(verus_only)] mod verus_specs`, checked for zero `admit()` / `assume()` escapes) covering IAM deny-overrides-allow, fail-closed IPC defaults, task terminal-state immutability, loopback endpoint & HTTP header validation, secret scrubbing, and system/process/volume safety guards.
3. **Static & Compiled Binary Audit (`scripts/verify_no_telemetry.sh`)**:
   - Verifies `Cargo.lock` stays free of HTTP/TLS client crates (`reqwest`, `hyper`, `ureq`, `rustls`, `native-tls`, `openssl-sys`, `curl-sys`, etc.).
   - Inspects compiled release Mach-O binaries (`otool -L` and `nm -u`) to confirm zero linkage to `CFNetwork`, `NSURLSession`, `libcurl`, or `Network.framework`, plus zero private `MediaRemote` linkage in `TachyonNotch`.
   - Audits `TcpStream` call sites (strictly loopback-guarded in `TachyonHub`) and confirms `/usr/bin/curl` appears only in two audited paths: loopback-validated local embeddings (`apps/tachyon-hub/src/fuzzy.rs`) and bounded read-only public album artwork/oEmbed fetches while media plays (`apps/tachyon-notch/src/media.rs`).
4. **Hardened Runtime & Apple Developer ID Notarization**:
   - Release builds are signed with `--options runtime --timestamp`, minimal per-app entitlements in [`entitlements/`](entitlements/), submitted via `xcrun notarytool submit --wait`, stapled (`xcrun stapler staple`), and assessed with `spctl --assess --type execute -vv` before packaging.

---

## Per-App Trust Boundaries

### TachyonHub (`dev.takyone.tachyon-hub`, CLI `tyhub`)
- **Local IPC & MCP Socket**: Created at `~/Library/Application Support/TachyonHub/ipc.sock` inside a `0700` directory with `0600` permissions, verified by `getpeereid()`, bounded request size, timeouts, and concurrency caps.
- **IAM Gateway & Secret Scrubbing**: Per-agent ACL profiles evaluate explicit deny before allow and fail closed on unknown methods. Secrets stored in macOS Keychain are injected only for authorized targets and scrubbed (`[REDACTED]`) before output leaves the gateway.
- **Loopback-Only Local Probing & Optional Embeddings**: Local job health probes, Virtual Services, and optional local semantic embeddings are gated by `validate_loopback_endpoint` / `validate_loopback_http_request` (`127.0.0.1`, `[::1]`, `localhost` only).
- **Offline Vision OCR & Clipboard Filtering**: OCR runs locally via macOS `Vision.framework` (`VNRecognizeTextRequest`). Clipboard history skips standard password-manager concealed/transient pasteboard markers.
- **Atomic `0600` Storage**: Configuration and state files are written atomically via `O_CREAT | O_EXCL` (`0600`) sibling temp files with symlink rejection (`crates/tachyon-core/src/fs_safe.rs`).

### TachyonNotch (`dev.takyone.tachyon-notch`)
- **Public macOS APIs**: Uses AppKit, CoreAnimation, CoreAudio, IOKit power assertions, Apple Events, and `NSSharingService`.
- **Bounded Read-Only Artwork Lookup**: While media is actively playing, `apps/tachyon-notch/src/media.rs` (`fetch_https_bytes`) invokes `/usr/bin/curl` with a 2s connect / 4s total timeout over HTTPS for public artwork/oEmbed endpoints (`youtube.com/oembed`, `itunes.apple.com/search`, `i.ytimg.com`, and Spotify artwork URLs).
- **Companion Sync**: Local `NSDistributedNotificationCenter` messages (`dev.takyone.tachyon-mixer.{stateChanged,setVolume}`) exchange per-app volume state strictly on the local machine.

### TachyonBar (`dev.takyone.tachyon-bar`)
- **Explicit File Selection & Pre-Write Backup**: Reads and updates `group.com.apple.controlcenter.plist` only after explicit user selection via `NSOpenPanel` (Security-Scoped Bookmark), saving a backup to `~/Library/Application Support/TachyonBar/group.com.apple.controlcenter.backup.plist` before its first write.
- **Protected Core Items**: Keeps `TachyonBar` itself and essential macOS system items (Clock, Control Center) visible.

### TachyonMixer (`dev.takyone.tachyon-mixer`)
- **In-Memory Audio Scaling**: Uses Apple's Core Audio Process Tap API (`AudioHardwareCreateProcessTap`, `com.apple.security.device.audio-input` entitlement under Hardened Runtime) to scale audio buffers in memory during playback; taps are created on demand when an app is adjusted or muted and released when reset to `100%`.

---

## Reporting a Security Issue

If you discover a security or privacy issue in Tachyon Suite, please report it privately via **GitHub Security Advisories** on [`github.com/takyone/tachyon-suite`](https://github.com/takyone/tachyon-suite) with reproduction steps and your macOS version.
