#!/usr/bin/env bash
set -euo pipefail

REPO="${REPO:-takyone/tachyon-suite}"

usage() {
  cat <<'EOF'
Usage: ./scripts/setup-release-secrets.sh [options]

Checks or interactively uploads the 7 GitHub Actions Secrets required for
Apple Developer ID signing, notarization (notarytool), and automatic
github.com/takyone/homebrew-tap Cask updates.

Secrets are streamed directly to `gh secret set` and never written to git.

Options:
  --check              Show which of the 7 required secrets are currently set
  --set-tap-token      Prompt and upload HOMEBREW_TAP_TOKEN only
  --set-apple          Prompt for Developer ID .p12 + App Store Connect .p8
                       and upload all 6 APPLE_* secrets
  --set-all            Run both --set-apple and --set-tap-token
  -h, --help           Show this help message
EOF
}

REQUIRED_SECRETS=(
  APPLE_CERT_P12_BASE64
  APPLE_CERT_PASSWORD
  APPLE_SIGNING_IDENTITY
  APPLE_API_KEY_ID
  APPLE_API_ISSUER_ID
  APPLE_API_PRIVATE_KEY_P8
  HOMEBREW_TAP_TOKEN
)

require_gh() {
  if ! command -v gh >/dev/null 2>&1; then
    echo "Error: gh CLI is required (brew install gh && gh auth login)." >&2
    exit 1
  fi
}

check_status() {
  require_gh
  echo "=== GitHub Actions Secrets Status (${REPO}) ==="
  local existing
  existing="$(gh secret list -R "$REPO" --json name --jq '.[].name' 2>/dev/null || true)"
  local missing=0
  for name in "${REQUIRED_SECRETS[@]}"; do
    if printf '%s\n' "$existing" | grep -Fxq "$name"; then
      echo "  [OK] $name"
    else
      echo "  [--] $name (not set)"
      missing=$((missing + 1))
    fi
  done
  echo ""
  echo "=== Local Keychain Developer ID Identities ==="
  local dev_ids
  dev_ids="$(security find-identity -v -p codesigning 2>/dev/null | grep 'Developer ID Application:' || true)"
  if [[ -n "$dev_ids" ]]; then
    printf '%s\n' "$dev_ids"
  else
    echo "  [--] No 'Developer ID Application:' certificate found in local Keychain yet."
    echo "       Enroll in Apple Developer Program (\$99/yr), then create one in:"
    echo "       Xcode → Settings → Accounts → Manage Certificates → + → Developer ID Application"
  fi
  echo ""
  if [[ "$missing" -eq 0 ]]; then
    echo "✓ All 7 release secrets are configured! Ready to tag & publish."
  else
    echo "Missing ${missing}/7 secret(s). See docs/RELEASE_SETUP.md for step-by-step instructions."
  fi
}

set_tap_token() {
  require_gh
  echo "==> Setting HOMEBREW_TAP_TOKEN on ${REPO}"
  echo "    Create a Fine-grained PAT at: https://github.com/settings/personal-access-tokens/new"
  echo "    Scope: Repository 'takyone/homebrew-tap' ONLY → Permissions: Contents (Read and write)"
  read -r -s -p "Paste Fine-grained PAT (input hidden): " pat
  echo ""
  if [[ -z "$pat" ]]; then
    echo "Error: empty token." >&2
    exit 1
  fi
  printf '%s' "$pat" | gh secret set HOMEBREW_TAP_TOKEN -R "$REPO"
  unset pat
  echo "✓ Uploaded HOMEBREW_TAP_TOKEN"
}

set_apple_secrets() {
  require_gh
  echo "==> Configuring Apple Developer ID signing & App Store Connect notarization secrets on ${REPO}"
  echo ""

  local detected_id
  detected_id="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Developer ID Application:/ {print $2; exit}' || true)"
  if [[ -n "$detected_id" ]]; then
    echo "Detected local identity: $detected_id"
  fi

  read -r -p "APPLE_SIGNING_IDENTITY [${detected_id:-Developer ID Application: Name (TEAMID)}]: " sign_id
  sign_id="${sign_id:-$detected_id}"
  if [[ "$sign_id" != Developer\ ID\ Application:* ]]; then
    echo "Error: identity must start with 'Developer ID Application:'" >&2
    exit 1
  fi

  read -r -p "Path to exported Developer ID .p12 file: " p12_path
  p12_path="${p12_path/#\~/$HOME}"
  p12_path="${p12_path%"${p12_path##*[![:space:]]}"}"
  if [[ ! -f "$p12_path" ]]; then
    echo "Error: .p12 file not found: $p12_path" >&2
    exit 1
  fi
  local p12_b64
  if ! p12_b64="$(base64 < "$p12_path" | tr -d '\n')" || [[ -z "$p12_b64" ]]; then
    echo "Error: could not read .p12 file (check macOS Files & Folders permission for Terminal, or move the file out of ~/Downloads): $p12_path" >&2
    exit 1
  fi

  read -r -s -p "Password for .p12 file (input hidden): " p12_pass
  echo ""
  if [[ -z "$p12_pass" ]]; then
    echo "Error: .p12 password cannot be empty." >&2
    exit 1
  fi

  read -r -p "App Store Connect API Key ID (e.g. AB12CD34EF): " key_id
  read -r -p "App Store Connect Issuer ID (UUID): " issuer_id
  read -r -p "Path to AuthKey_<KeyID>.p8 file: " p8_path
  p8_path="${p8_path/#\~/$HOME}"
  p8_path="${p8_path%"${p8_path##*[![:space:]]}"}"
  if [[ ! -f "$p8_path" ]]; then
    echo "Error: .p8 file not found: $p8_path" >&2
    exit 1
  fi
  local p8_content
  if ! p8_content="$(cat "$p8_path")" || [[ -z "$p8_content" ]]; then
    echo "Error: could not read .p8 file (check macOS Files & Folders permission for Terminal, or move the file out of ~/Downloads): $p8_path" >&2
    exit 1
  fi

  echo "==> Uploading 6 APPLE_* secrets to ${REPO}..."
  printf '%s' "$p12_b64" | gh secret set APPLE_CERT_P12_BASE64 -R "$REPO"
  printf '%s' "$p12_pass" | gh secret set APPLE_CERT_PASSWORD -R "$REPO"
  printf '%s' "$sign_id" | gh secret set APPLE_SIGNING_IDENTITY -R "$REPO"
  printf '%s' "$key_id" | gh secret set APPLE_API_KEY_ID -R "$REPO"
  printf '%s' "$issuer_id" | gh secret set APPLE_API_ISSUER_ID -R "$REPO"
  printf '%s\n' "$p8_content" | gh secret set APPLE_API_PRIVATE_KEY_P8 -R "$REPO"
  unset p12_pass p12_b64 p8_content

  echo "✓ Uploaded all 6 APPLE_* signing & notarization secrets."
}

case "${1:---check}" in
  --check|--status) check_status ;;
  --set-tap-token)  set_tap_token ;;
  --set-apple)      set_apple_secrets ;;
  --set-all)        set_apple_secrets; set_tap_token; check_status ;;
  -h|--help)        usage ;;
  *)                echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
esac
