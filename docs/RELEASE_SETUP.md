# Homebrew & Apple Notarization Release Setup Guide

Tachyon Suite publishes Apple Developer ID–signed, notarized, stapled `.app` bundles to GitHub Releases and updates [`github.com/takyone/homebrew-tap`](https://github.com/takyone/homebrew-tap) automatically for both **Stable** (`v0.1.0`, `hub-v0.1.1` → `tachyon-<app>`) and **Beta pre-release** (`v0.2.0-beta.1`, `hub-v0.1.1-beta.1` → `tachyon-<app>@beta`) channels.

---

## Step 1: Apple Developer Program & Developer ID Certificate

1. Enroll in the **Apple Developer Program** (US\$99/year): https://developer.apple.com/programs/enroll/
2. Create a **Developer ID Application** certificate (used to distribute notarized macOS apps outside the Mac App Store):
   - Open **Xcode → Settings → Accounts → Manage Certificates… → `+` → Developer ID Application**
   - Verify it appears locally:
     ```bash
     security find-identity -v -p codesigning | grep "Developer ID Application:"
     ```
3. Export the certificate + private key as a `.p12` file:
   - Open **Keychain Access** → **login** → **My Certificates**
   - Expand `Developer ID Application: ...`, select both the certificate and its private key, right-click → **Export 2 items…** → format **Personal Information Exchange (.p12)** and set a strong export password.
   - *(Keep this `.p12` outside any git repository and delete the temporary export file after uploading to GitHub Secrets.)*

---

## Step 2: App Store Connect API Key (for `xcrun notarytool`)

1. Open https://appstoreconnect.apple.com/access/integrations/api (Users and Access → Integrations → App Store Connect API → Team Keys).
2. Click **`+`** to generate a key:
   - Name: `tachyon-suite-notary`
   - Access: **Developer** (minimum privilege required for notarization)
3. Download the one-time `AuthKey_<KEY_ID>.p8` file, and copy both the **Key ID** and the **Issuer ID** shown at the top of the page.

---

## Step 3: Fine-Grained GitHub PAT (`HOMEBREW_TAP_TOKEN`)

1. Open https://github.com/settings/personal-access-tokens/new
2. Configure minimal scope:
   - Token name: `tachyon-suite-homebrew-tap`
   - Repository access: **Only select repositories** → select **`takyone/homebrew-tap`** only
   - Repository permissions → **Contents**: **Read and write** (and optionally **Pull requests**: **Read and write** if you ever use a non-admin token without bypass on `protect-main-pr-gate`)
3. Copy the generated token.

> **Repository Protection Compatibility**:
> - `takyone/tachyon-suite` enforces `protect-main` (PR + 4 required checks) and `protect-release-tags` (immutable release tags). Release preparation always pushes a `release/<tag>` branch for PR review and never pushes directly to `main`.
> - `takyone/homebrew-tap` enforces `protect-main-history` (no force-push/deletion) and `protect-main-pr-gate` (PR + `Ruby Syntax Check`, with repository-admin bypass so the owner's `HOMEBREW_TAP_TOKEN` can fast-forward push automated Cask updates; if a non-bypass token is used, `release.yml` automatically falls back to a `cask-update/<tag>` PR branch).

---

## Step 4: Upload All 7 GitHub Actions Secrets (1 Command)

Run the guided script (streams directly into `gh secret set` without storing secrets in the repository):

```bash
# Check current readiness
./scripts/setup-release-secrets.sh --check

# Upload HOMEBREW_TAP_TOKEN right away (can be done before Apple Developer approval)
./scripts/setup-release-secrets.sh --set-tap-token

# Upload all 6 APPLE_* secrets once Developer ID .p12 & .p8 are ready
./scripts/setup-release-secrets.sh --set-apple
```

---

## Step 5: Zero-Local-Clone Beta → E2E Verification → Stable Promotion Workflow (Recommended)

You can cut Beta pre-releases, verify them on your Mac, and promote them to Stable entirely from the GitHub Actions web UI (or `gh workflow run`) using **`.github/workflows/release-manage.yml`** (`Release Management`), without needing a local git checkout on your release machine.

### 1. Cut a Beta Pre-release Branch

In GitHub **Actions → Release Management (Prepare / Promote / Tag) → Run workflow** (or via CLI):

```bash
gh workflow run release-manage.yml \
  -f action=prepare-beta-branch \
  -f app=hub \
  -f version=0.1.1-beta.1
```

What this does:
- Runs `./scripts/release.sh --app hub --bump 0.1.1-beta.1 --notes` on a new `release/hub-v0.1.1-beta.1` branch off `main`.
- Updates `Cargo.toml`, `Cargo.lock`, `CHANGELOG.md`, and `docs/release-drafts/hub-v0.1.1-beta.1-notes.md`.
- **Never modifies stable `homebrew/Casks/tachyon-*.rb`.**
- Pushes `release/hub-v0.1.1-beta.1` and prints a 1-click **Create Pull Request** link (`https://github.com/takyone/tachyon-suite/compare/main...release/hub-v0.1.1-beta.1?expand=1`) in the workflow run summary (required because `GITHUB_TOKEN` has `can_approve_pull_request_reviews: false` and cannot open PRs directly).

Open the PR from that summary link, wait for all 4 `protect-main` required checks to pass, and merge into `main`.

### 2. Tag & Publish the Notarized Beta Release

After the beta PR is merged into `main`, run **Release Management** with `action=tag-release`:

```bash
gh workflow run release-manage.yml \
  -f action=tag-release \
  -f app=hub \
  -f version=0.1.1-beta.1
```

What this does:
- Verifies `main` `HEAD` matches `0.1.1-beta.1`.
- Creates and pushes the immutable annotated tag `hub-v0.1.1-beta.1`.
- Explicitly dispatches `.github/workflows/release.yml` via `gh workflow run release.yml -f tag=hub-v0.1.1-beta.1` (because tag pushes from `GITHUB_TOKEN` do not auto-trigger `on: push: tags:`).
- `release.yml` runs:
  1. `preflight-formal` (`stla tlc` all 7 specs + Verus proofs)
  2. `build-notarize-release` (builds arm64, derives numeric `CFBundleVersion` like `0.1.1.1` while keeping `CFBundleShortVersionString` at `0.1.1-beta.1` for Apple `notarytool` hygiene, signs with Hardened Runtime, notarizes & staples, verifies with `spctl`, and publishes a GitHub **Pre-release** with `--prerelease`)
  3. `update-homebrew-tap` (generates/updates `takyone/homebrew-tap/Casks/tachyon-hub@beta.rb` with `conflicts_with cask: "tachyon-hub"` and prerelease `livecheck` regex, leaving stable `tachyon-hub.rb` completely untouched).

### 3. Verify Beta on Local Mac (E2E Visual & Functional Suite)

Once `Release` turns green, install the notarized Beta build on your Mac and run the visual E2E suite (see [`docs/E2E_TESTING.md`](E2E_TESTING.md)):

```bash
# Install or switch to the Beta channel via CLI (safely swaps casks without --zap):
tyhub update --app hub --channel beta

# Or directly via Homebrew:
brew tap takyone/tap
brew install --cask tachyon-hub@beta

# Run the local macOS visual & functional E2E suite:
./scripts/run-e2e.sh --app hub
```

If you find an issue during verification, fix it via a normal PR, then cut `0.1.1-beta.2` using the same flow.

### 4. Promote Beta to Stable

Once E2E verification passes, run **Release Management** with `action=promote-stable-branch`:

```bash
gh workflow run release-manage.yml \
  -f action=promote-stable-branch \
  -f app=hub \
  -f version=0.1.1
```

What this does:
- Bumps `apps/tachyon-hub/Cargo.toml`, `Cargo.lock`, **and** stable `homebrew/Casks/tachyon-hub.rb` to `0.1.1`.
- Generates stable release notes comparing against the previous **stable** tag (rolling up all changes since the last stable release).
- Pushes `release/hub-v0.1.1` and prints a 1-click **Create Pull Request** link in the workflow summary.

Merge the PR into `main` once CI passes, then tag & publish Stable:

```bash
gh workflow run release-manage.yml \
  -f action=tag-release \
  -f app=hub \
  -f version=0.1.1
```

`release.yml` publishes the notarized Stable GitHub Release (without `--prerelease`) and updates `takyone/homebrew-tap/Casks/tachyon-hub.rb`.

### 5. Switch Back to Stable on Local Mac (Optional)

```bash
tyhub update --app hub --channel stable
```

Anyone on Apple Silicon macOS can install Stable at any time:

```bash
brew tap takyone/tap
brew install --cask tachyon-hub    # single app (+ tyhub CLI)
# or all 4:
brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer
```

---

## Step 6: Local CLI Release Workflow (Alternative)

If you prefer preparing a release branch locally before opening a PR:

```bash
# Example: prepare a Beta pre-release for TachyonHub (`hub-v0.1.1-beta.1`)
git checkout main && git pull --ff-only
git checkout -b release/hub-v0.1.1-beta.1
./scripts/release.sh --app hub --bump 0.1.1-beta.1 --notes
git add apps/tachyon-hub/Cargo.toml Cargo.lock CHANGELOG.md docs/release-drafts/
git commit -m "release(hub): prepare beta hub-v0.1.1-beta.1"
git push -u origin release/hub-v0.1.1-beta.1
# Open & merge PR into main, then tag merged main:
git checkout main && git pull --ff-only
./scripts/release.sh --app hub --tag --push
```

For a Stable single-app release (e.g., `TachyonBar` `bar-v0.1.1`), include `homebrew/Casks/tachyon-bar.rb` in the PR commit:

```bash
git checkout main && git pull --ff-only
git checkout -b release/bar-v0.1.1
./scripts/release.sh --app bar --bump 0.1.1 --notes
git add apps/tachyon-bar/Cargo.toml Cargo.lock homebrew/Casks/tachyon-bar.rb CHANGELOG.md docs/release-drafts/
git commit -m "release(bar): promote stable bar-v0.1.1"
git push -u origin release/bar-v0.1.1
# Open & merge PR into main, then tag merged main:
git checkout main && git pull --ff-only
./scripts/release.sh --app bar --tag --push
```
