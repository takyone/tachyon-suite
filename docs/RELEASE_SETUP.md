# Homebrew & Apple Notarization Release Setup Guide

Tachyon Suite publishes Apple Developer ID–signed, notarized, stapled `.app` bundles to GitHub Releases and updates [`github.com/takyone/homebrew-tap`](https://github.com/takyone/homebrew-tap) automatically whenever you push a release tag (`v0.1.0`, `hub-v0.1.1`, `bar-v0.1.1`, etc.).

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
   - Repository permissions → **Contents**: **Read and write**
3. Copy the generated token.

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

## Step 5: Cut Your First Notarized Homebrew Release

### Initial Full Suite Release (`v0.1.0`)

```bash
./scripts/release.sh --app all --notes
git add CHANGELOG.md docs/release-drafts/
git commit -m "chore: prepare v0.1.0 changelog and release notes"
./scripts/release.sh --app all --tag --push
```

### Independent Single-App Release Later (Example: `TachyonBar` `bar-v0.1.1`)

```bash
./scripts/release.sh --app bar --bump 0.1.1 --notes
git add apps/tachyon-bar/Cargo.toml Cargo.lock homebrew/Casks/tachyon-bar.rb CHANGELOG.md docs/release-drafts/
git commit -m "release(bar): bar-v0.1.1"
./scripts/release.sh --app bar --tag --push
```

Pushing the tag triggers `.github/workflows/release.yml`, which automatically runs:
1. `preflight-formal` (`stla tlc` all 7 specs + Verus 44 proofs)
2. `build-notarize-release` (macOS arm64 release build, Hardened Runtime codesign, `xcrun notarytool submit --wait`, `xcrun stapler staple`, `spctl --assess`, `SHA256SUMS.txt`, GitHub Release upload)
3. `update-homebrew-tap` (updates version, tag URL, and SHA-256 in `takyone/homebrew-tap`!)

After the workflow turns green, anyone on Apple Silicon macOS can run:

```bash
brew tap takyone/tap
brew install --cask tachyon-hub    # single app (+ tyhub CLI)
# or all 4:
brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer
```
