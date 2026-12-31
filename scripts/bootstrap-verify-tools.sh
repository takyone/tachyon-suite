#!/usr/bin/env bash
set -euo pipefail

# Pinned default tool versions (override via env vars when upgrading)
STLA_TAG="${STLA_TAG:-latest}"
VERUS_VERSION="${VERUS_VERSION:-0.2026.12.20.7c69201}"
VERUS_TAG="${VERUS_TAG:-release/${VERUS_VERSION}}"
INSTALL_PREFIX="${INSTALL_PREFIX:-$HOME/.local}"
BIN_DIR="$INSTALL_PREFIX/bin"
OPT_DIR="$INSTALL_PREFIX/opt"

detect_platform() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "${os}:${arch}" in
    Darwin:arm64)
      STLA_ASSET="stla-macos-arm64.tar.gz"
      VERUS_PLATFORM="arm64-macos"
      ;;
    Darwin:x86_64)
      STLA_ASSET="stla-macos-x86_64.tar.gz"
      VERUS_PLATFORM="x86-macos"
      ;;
    Linux:x86_64)
      STLA_ASSET="stla-linux-x86_64.tar.gz"
      VERUS_PLATFORM="x86-linux"
      ;;
    Linux:aarch64|Linux:arm64)
      STLA_ASSET="stla-linux-arm64.tar.gz"
      VERUS_PLATFORM="arm64-linux"
      ;;
    *)
      echo "Unsupported platform: ${os}/${arch}" >&2
      exit 1
      ;;
  esac
}

find_tool() {
  local name="$1"
  if command -v "$name" >/dev/null 2>&1; then
    command -v "$name"
  elif [[ -x "$BIN_DIR/$name" ]]; then
    echo "$BIN_DIR/$name"
  else
    return 1
  fi
}

print_status() {
  detect_platform
  echo "=== Tachyon Suite Formal Verification Tools Status ==="
  echo "Platform: $(uname -s) $(uname -m) (stla: $STLA_ASSET, verus: $VERUS_PLATFORM)"
  echo ""

  if stla_bin="$(find_tool stla)"; then
    echo "  [OK] stla        : $stla_bin ($("$stla_bin" --version 2>/dev/null || echo 'installed'))"
  else
    echo "  [--] stla        : not installed (sTLA+ zero-Java model checker, vjeux/stlaplus)"
  fi

  if verus_bin="$(find_tool verus)"; then
    echo "  [OK] verus       : $verus_bin"
  else
    echo "  [--] verus       : not installed (Verus / PDD Kit Rust verifier, verus-lang/verus)"
  fi

  echo ""
  echo "Quick install commands (macOS Apple Silicon / Linux):"
  echo "  ./scripts/bootstrap-verify-tools.sh --install-stla"
  echo "  ./scripts/bootstrap-verify-tools.sh --install-verus"
  echo "  ./scripts/bootstrap-verify-tools.sh --install-all"
  echo ""
  echo "Optional PDD Kit workflow (githubnext/pdd-kit):"
  echo "  Ensure '$BIN_DIR' is on your PATH, then run:"
  echo "    verus --crate-type=lib crates/tachyon-policy/src/verus_specs.rs"
  echo "  For strict local hooks that require both tools:"
  echo "    export TACHYON_STRICT_FORMAL=1"
}

install_stla() {
  detect_platform
  mkdir -p "$BIN_DIR" "$OPT_DIR/stla"
  local url
  if [[ "$STLA_TAG" == "latest" ]]; then
    url="https://github.com/vjeux/stlaplus/releases/latest/download/${STLA_ASSET}"
  else
    url="https://github.com/vjeux/stlaplus/releases/download/${STLA_TAG}/${STLA_ASSET}"
  fi

  echo "==> Downloading sTLA+ from $url..."
  local tmp_dir
  tmp_dir="$(mktemp -d)"
  trap 'rm -rf "$tmp_dir"' RETURN

  curl -fsSL "$url" | tar xz -C "$tmp_dir"
  local found
  found="$(find "$tmp_dir" -type f -name stla -perm -111 | head -n 1 || true)"
  if [[ -z "$found" ]]; then
    echo "Error: stla binary not found inside archive" >&2
    exit 1
  fi

  rm -rf "$OPT_DIR/stla"
  mkdir -p "$OPT_DIR/stla"
  cp -R "$(dirname "$found")/." "$OPT_DIR/stla/"
  ln -sf "$OPT_DIR/stla/stla" "$BIN_DIR/stla"
  chmod +x "$BIN_DIR/stla"

  echo "  ✓ Installed stla -> $BIN_DIR/stla ($("$BIN_DIR/stla" --version 2>/dev/null || echo 'ready'))"
}

install_verus() {
  detect_platform
  mkdir -p "$BIN_DIR" "$OPT_DIR"

  local zip_name="verus-${VERUS_VERSION}-${VERUS_PLATFORM}.zip"
  local url="https://github.com/verus-lang/verus/releases/download/${VERUS_TAG}/${zip_name}"

  echo "==> Downloading Verus (${VERUS_VERSION}) from $url..."
  local tmp_dir
  tmp_dir="$(mktemp -d)"
  trap 'rm -rf "$tmp_dir"' RETURN

  curl -fsSL "$url" -o "$tmp_dir/$zip_name"
  unzip -q "$tmp_dir/$zip_name" -d "$tmp_dir/extract"

  local extracted_root="$tmp_dir/extract/verus-${VERUS_PLATFORM}"
  if [[ ! -d "$extracted_root" ]]; then
    extracted_root="$(find "$tmp_dir/extract" -mindepth 1 -maxdepth 1 -type d | head -n 1 || true)"
  fi
  if [[ -z "$extracted_root" || ! -d "$extracted_root" ]]; then
    echo "Error: unexpected Verus archive structure" >&2
    exit 1
  fi

  rm -rf "$OPT_DIR/verus"
  mv "$extracted_root" "$OPT_DIR/verus"

  if [[ "$(uname -s)" == "Darwin" ]]; then
    if [[ -f "$OPT_DIR/verus/macos_allow_gatekeeper.sh" ]]; then
      (cd "$OPT_DIR/verus" && bash macos_allow_gatekeeper.sh) || true
    else
      xattr -dr com.apple.quarantine "$OPT_DIR/verus" 2>/dev/null || true
    fi
  fi

  for tool in verus cargo-verus rust_verify; do
    if [[ -x "$OPT_DIR/verus/$tool" ]]; then
      ln -sf "$OPT_DIR/verus/$tool" "$BIN_DIR/$tool"
    fi
  done

  if [[ -f "$OPT_DIR/verus/version.json" ]] && command -v rustup >/dev/null 2>&1; then
    local verus_rust
    verus_rust="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d["verus"]["toolchain"].split()[0])' "$OPT_DIR/verus/version.json" 2>/dev/null || true)"
    if [[ -n "$verus_rust" ]]; then
      echo "==> Ensuring Verus Rust toolchain ($verus_rust)..."
      rustup toolchain install "$verus_rust" --profile minimal >/dev/null || true
    fi
  fi

  echo "  ✓ Installed Verus -> $OPT_DIR/verus (linked in $BIN_DIR)"
  echo "  Ensure '$BIN_DIR' is on your PATH, then run: verus --crate-type=lib crates/tachyon-policy/src/verus_specs.rs"
}

usage() {
  cat <<'EOF'
Usage: ./scripts/bootstrap-verify-tools.sh [option]

Options:
  --status, --check   Show installed status & setup commands (default)
  --install-stla      Download and link sTLA+ (vjeux/stlaplus) into ~/.local/bin/stla
  --install-verus     Download and link pinned Verus + cargo-verus into ~/.local/bin
  --install-all       Install both sTLA+ and Verus
  -h, --help          Show this help message

Environment overrides:
  STLA_TAG            Default: latest
  VERUS_VERSION       Default: 0.2026.12.20.7c69201
  VERUS_TAG           Default: release/${VERUS_VERSION}
  INSTALL_PREFIX      Default: $HOME/.local
EOF
}

case "${1:---status}" in
  --status|--check)
    print_status
    ;;
  --install-stla)
    install_stla
    ;;
  --install-verus)
    install_verus
    ;;
  --install-all)
    install_stla
    install_verus
    ;;
  -h|--help)
    usage
    ;;
  *)
    echo "Unknown option: $1" >&2
    usage >&2
    exit 2
    ;;
esac
