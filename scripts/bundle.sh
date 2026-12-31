#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"

APP_TARGET="all"
RELEASE_CI=0
INSTALL_APPS=0
SKIP_BUILD=0
NO_SIGN=0
TARGET_TRIPLE=""
VERSION_OVERRIDE="${VERSION:-}"

usage() {
  cat <<'EOF'
Usage: ./scripts/bundle.sh [all|hub|notch|bar|mixer] [options]

Options:
  --release-ci        Require a Developer ID Application signing identity,
                      enable Hardened Runtime (--options runtime --timestamp),
                      attach app entitlements, and fail hard on any signing error.
  --install           Copy built .app bundle(s) to /Applications/ and symlink
                      ~/.local/bin/tyhub -> TachyonHub.app binary.
  --version <ver>     Override CFBundleShortVersionString (and derive numeric
                      CFBundleVersion for prerelease SemVer strings).
  --target <triple>   Rust target triple (e.g. aarch64-apple-darwin).
  --no-build          Reuse existing compiled release binaries in target/.
  --no-sign           Assemble .app bundle(s) without running codesign
                      (local tooling only; incompatible with --release-ci).
  -h, --help          Show this help message.

Environment:
  SIGN_IDENTITY       Signing identity (takes precedence over CODESIGN_IDENTITY).
  CODESIGN_IDENTITY   Fallback signing identity variable.
  UNIVERSAL=1         Build arm64 + x86_64 binaries and lipo into universal Mach-O.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    all|hub|notch|bar|mixer)
      APP_TARGET="$1"
      shift
      ;;
    --release-ci)
      RELEASE_CI=1
      shift
      ;;
    --install)
      INSTALL_APPS=1
      shift
      ;;
    --no-build)
      SKIP_BUILD=1
      shift
      ;;
    --no-sign)
      NO_SIGN=1
      shift
      ;;
    --version)
      [[ $# -ge 2 ]] || { echo "Error: --version requires an argument" >&2; exit 2; }
      VERSION_OVERRIDE="$2"
      shift 2
      ;;
    --target)
      [[ $# -ge 2 ]] || { echo "Error: --target requires an argument" >&2; exit 2; }
      TARGET_TRIPLE="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ "$RELEASE_CI" -eq 1 && "$NO_SIGN" -eq 1 ]]; then
  echo "Error: --no-sign cannot be combined with --release-ci" >&2
  exit 2
fi

read_workspace_version() {
  awk '
    /^\[workspace\.package\]/ { in_ws = 1; next }
    /^\[/ { in_ws = 0 }
    in_ws && /^version[[:space:]]*=/ {
      gsub(/^[^"]*"/, "")
      gsub(/".*$/, "")
      print
      exit
    }
  ' "$ROOT_DIR/Cargo.toml"
}

read_app_version() {
  local app="$1"
  local app_toml="$ROOT_DIR/apps/tachyon-${app}/Cargo.toml"
  local app_ver=""
  if [[ -f "$app_toml" ]]; then
    app_ver="$(awk '
      /^\[package\]/ { in_pkg = 1; next }
      /^\[/ { in_pkg = 0 }
      in_pkg && /^version[[:space:]]*=[[:space:]]*"/ {
        gsub(/^[^"]*"/, "")
        gsub(/".*$/, "")
        print
        exit
      }
    ' "$app_toml")"
  fi
  if [[ -n "$app_ver" ]]; then
    echo "$app_ver"
  else
    read_workspace_version
  fi
}

# Derive a strictly numeric dot-separated CFBundleVersion from SemVer so Apple
# notarytool and LaunchServices never reject prerelease suffixes (e.g.
# "0.2.0-beta.1" -> "0.2.0.1", while stable "0.1.0" stays "0.1.0").
derive_bundle_version() {
  local raw="${1%%+*}"
  local re_numeric='^[0-9]+(\.[0-9]+)*$'
  local re_prerelease_num='^([0-9]+(\.[0-9]+)*)-[^0-9]*([0-9]+)$'
  local re_prerelease_bare='^([0-9]+(\.[0-9]+)*)-'

  if [[ "$raw" =~ $re_numeric ]]; then
    echo "$raw"
  elif [[ "$raw" =~ $re_prerelease_num ]]; then
    echo "${BASH_REMATCH[1]}.${BASH_REMATCH[3]}"
  elif [[ "$raw" =~ $re_prerelease_bare ]]; then
    echo "${BASH_REMATCH[1]}.0"
  else
    echo "0.0.0"
  fi
}

VERSION="${VERSION_OVERRIDE:-$(read_workspace_version)}"
VERSION="${VERSION:-0.1.0}"

# Resolve signing identity
SIGN_ID="${SIGN_IDENTITY:-${CODESIGN_IDENTITY:-}}"
if [[ "$RELEASE_CI" -eq 1 ]]; then
  if [[ -z "$SIGN_ID" || "$SIGN_ID" == "-" ]]; then
    echo "Error: --release-ci requires SIGN_IDENTITY (or CODESIGN_IDENTITY) set to a Developer ID Application certificate." >&2
    exit 1
  fi
  if [[ "$SIGN_ID" != Developer\ ID\ Application:* ]]; then
    echo "Error: --release-ci requires a 'Developer ID Application: ...' identity (got: $SIGN_ID)." >&2
    exit 1
  fi
elif [[ "$NO_SIGN" -eq 0 ]]; then
  if [[ -z "$SIGN_ID" ]]; then
    SIGN_ID="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Apple Development:/ {print $2; exit}' || true)"
  fi
  if [[ -z "$SIGN_ID" ]]; then
    SIGN_ID="-"
  fi
fi

APPS=()
case "$APP_TARGET" in
  all)   APPS=(hub notch bar mixer) ;;
  hub)   APPS=(hub) ;;
  notch) APPS=(notch) ;;
  bar)   APPS=(bar) ;;
  mixer) APPS=(mixer) ;;
esac

mkdir -p "$DIST_DIR"

build_binaries() {
  if [[ "$SKIP_BUILD" -eq 1 ]]; then
    return 0
  fi

  local cargo_flags=(--release)
  if [[ "$RELEASE_CI" -eq 1 ]]; then
    cargo_flags+=(--locked)
  fi

  local pkg_args=()
  if [[ "$APP_TARGET" == "all" ]]; then
    pkg_args=(--workspace)
  else
    for app in "${APPS[@]}"; do
      pkg_args+=(-p "tachyon-$app")
    done
  fi

  if [[ "${UNIVERSAL:-0}" == "1" ]]; then
    echo "==> Building universal binaries (aarch64-apple-darwin + x86_64-apple-darwin)..."
    (cd "$ROOT_DIR" && RUSTFLAGS="-D warnings" cargo build "${cargo_flags[@]}" "${pkg_args[@]}" --target aarch64-apple-darwin)
    (cd "$ROOT_DIR" && RUSTFLAGS="-D warnings" cargo build "${cargo_flags[@]}" "${pkg_args[@]}" --target x86_64-apple-darwin)
  elif [[ -n "$TARGET_TRIPLE" ]]; then
    echo "==> Building release binaries for target $TARGET_TRIPLE..."
    (cd "$ROOT_DIR" && RUSTFLAGS="-D warnings" cargo build "${cargo_flags[@]}" "${pkg_args[@]}" --target "$TARGET_TRIPLE")
  else
    echo "==> Building release binaries..."
    (cd "$ROOT_DIR" && RUSTFLAGS="-D warnings" cargo build "${cargo_flags[@]}" "${pkg_args[@]}")
  fi
}

resolve_binary_into() {
  local bin_name="$1"
  local dest_path="$2"

  if [[ "${UNIVERSAL:-0}" == "1" ]]; then
    local arm_bin="$ROOT_DIR/target/aarch64-apple-darwin/release/$bin_name"
    local x64_bin="$ROOT_DIR/target/x86_64-apple-darwin/release/$bin_name"
    [[ -f "$arm_bin" && -f "$x64_bin" ]] || { echo "Error: missing universal build outputs for $bin_name" >&2; exit 1; }
    lipo -create -output "$dest_path" "$arm_bin" "$x64_bin"
  elif [[ -n "$TARGET_TRIPLE" ]]; then
    local src_bin="$ROOT_DIR/target/$TARGET_TRIPLE/release/$bin_name"
    [[ -f "$src_bin" ]] || { echo "Error: binary not found at $src_bin" >&2; exit 1; }
    cp "$src_bin" "$dest_path"
  else
    local src_bin="$ROOT_DIR/target/release/$bin_name"
    [[ -f "$src_bin" ]] || { echo "Error: binary not found at $src_bin" >&2; exit 1; }
    cp "$src_bin" "$dest_path"
  fi
  chmod +x "$dest_path"
}

find_icon_asset() {
  local app="$1"
  local display_name="$2"
  local assets_dir="$ROOT_DIR/apps/tachyon-$app/assets"
  local suffix="${display_name#Tachyon}"

  if [[ -f "$assets_dir/Tachyon${suffix}.icns" ]]; then
    echo "$assets_dir/Tachyon${suffix}.icns"
  elif [[ -f "$assets_dir/Feather${suffix}.icns" ]]; then
    echo "$assets_dir/Feather${suffix}.icns"
  else
    local first_icns
    first_icns="$(find "$assets_dir" -maxdepth 1 -name '*.icns' 2>/dev/null | head -n 1 || true)"
    echo "$first_icns"
  fi
}

bundle_one() {
  local app="$1"
  local display_name=""
  local bin_name="tachyon-$app"
  local bundle_id="dev.takyone.tachyon-$app"
  local app_version="${VERSION_OVERRIDE:-$(read_app_version "$app")}"
  app_version="${app_version:-$VERSION}"
  local bundle_version
  bundle_version="$(derive_bundle_version "$app_version")"
  local min_macos="14.2"
  local extra_plist=""
  local entitlements="$ROOT_DIR/entitlements/tachyon-${app}.plist"

  case "$app" in
    hub)
      display_name="TachyonHub"
      min_macos="14.2"
      extra_plist='    <key>NSAppleEventsUsageDescription</key>
    <string>TachyonHub uses Apple Events to list and switch open browser tabs in Safari, Chrome, Brave, and Arc.</string>'
      ;;
    notch)
      display_name="TachyonNotch"
      min_macos="14.2"
      extra_plist='    <key>NSAppleEventsUsageDescription</key>
    <string>TachyonNotch uses Apple Events to display and control playback in Apple Music, Spotify, and web browsers.</string>'
      ;;
    bar)
      display_name="TachyonBar"
      min_macos="26.0"
      extra_plist=""
      ;;
    mixer)
      display_name="TachyonMixer"
      min_macos="14.2"
      extra_plist='    <key>NSAudioCaptureUsageDescription</key>
    <string>TachyonMixer uses Apple Core Audio Process Tap to adjust per-application volume without installing a virtual audio driver.</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>TachyonMixer requests Core Audio Process Tap entitlement to adjust per-application audio volume in memory during playback.</string>'
      ;;
    *)
      echo "Error: unsupported app '$app'" >&2
      exit 2
      ;;
  esac

  if [[ ! -f "$entitlements" ]]; then
    echo "Error: missing entitlements file at $entitlements" >&2
    exit 1
  fi

  local app_dir="$DIST_DIR/${display_name}.app"
  rm -rf "$app_dir"
  mkdir -p "$app_dir/Contents/MacOS" "$app_dir/Contents/Resources"

  resolve_binary_into "$bin_name" "$app_dir/Contents/MacOS/$bin_name"

  local icon_plist=""
  local icon_src
  icon_src="$(find_icon_asset "$app" "$display_name")"
  if [[ -n "$icon_src" && -f "$icon_src" ]]; then
    cp "$icon_src" "$app_dir/Contents/Resources/AppIcon.icns"
    icon_plist='    <key>CFBundleIconFile</key>
    <string>AppIcon</string>'
  fi

  cat > "$app_dir/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleName</key>
    <string>${display_name}</string>
    <key>CFBundleDisplayName</key>
    <string>${display_name}</string>
    <key>CFBundleIdentifier</key>
    <string>${bundle_id}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleVersion</key>
    <string>${bundle_version}</string>
    <key>CFBundleShortVersionString</key>
    <string>${app_version}</string>
    <key>CFBundleExecutable</key>
    <string>${bin_name}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>LSMinimumSystemVersion</key>
    <string>${min_macos}</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
${icon_plist}
${extra_plist}
</dict>
</plist>
EOF

  if [[ "$NO_SIGN" -eq 1 ]]; then
    echo "  ✓ Assembled $app_dir (unsigned: --no-sign)"
  elif [[ "$RELEASE_CI" -eq 1 ]]; then
    echo "==> Signing $display_name with Hardened Runtime ($SIGN_ID)..."
    codesign --force --options runtime --timestamp \
      --entitlements "$entitlements" \
      --sign "$SIGN_ID" \
      "$app_dir/Contents/MacOS/$bin_name"
    codesign --force --options runtime --timestamp \
      --entitlements "$entitlements" \
      --sign "$SIGN_ID" \
      "$app_dir"
    codesign --verify --deep --strict --verbose=2 "$app_dir"
    echo "  ✓ Signed & verified $app_dir (Hardened Runtime: $SIGN_ID)"
  else
    if ! codesign --force --deep --entitlements "$entitlements" --sign "$SIGN_ID" "$app_dir" >/dev/null 2>&1; then
      echo "  ! Local signing with '$SIGN_ID' unavailable; falling back to ad-hoc signing (-)" >&2
      SIGN_ID="-"
      codesign --force --deep --sign - "$app_dir"
    fi
    echo "  ✓ Created $app_dir (local signed: $SIGN_ID)"
  fi

  if [[ "$INSTALL_APPS" -eq 1 ]]; then
    pkill -x "$bin_name" 2>/dev/null || true
    rm -rf "/Applications/${display_name}.app"
    cp -R "$app_dir" "/Applications/${display_name}.app"
    echo "  ✓ Installed /Applications/${display_name}.app"

    if [[ "$app" == "hub" ]]; then
      mkdir -p "$HOME/.local/bin"
      ln -sf "/Applications/TachyonHub.app/Contents/MacOS/tachyon-hub" "$HOME/.local/bin/tyhub"
      echo "  ✓ Linked ~/.local/bin/tyhub -> /Applications/TachyonHub.app/Contents/MacOS/tachyon-hub"
    fi
  fi
}

build_binaries
for app in "${APPS[@]}"; do
  bundle_one "$app"
done
