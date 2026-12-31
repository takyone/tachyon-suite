#!/usr/bin/env bash
set -euo pipefail

# Enforce strict zero-telemetry and disable CLI npm update pings for every invocation.
export E2E_TELEMETRY_DISABLED=1
export DO_NOT_TRACK=1
export E2E_UPDATE_CHECK_DISABLED=1

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
E2E_DIR="$REPO_ROOT/tools/e2e"

APP="all"
MODE="run"
UPDATE_SNAPSHOTS=0
IGNORE_SNAPSHOTS=0
STRICT_CACHE=0
HEADED=0
ATTACH=0
APP_DIR="${TACHYON_APP_DIR:-/Applications}"
CONFIG_PATH=""
EXTRA_ARGS=()

usage() {
  cat <<'EOF'
Usage: ./scripts/run-e2e.sh [options] [-- <extra e2e args>]

Run Tachyon Suite's isolated macOS visual & functional E2E suite (tools/e2e).
Telemetry is always disabled (telemetry: false + E2E_TELEMETRY_DISABLED=1 DO_NOT_TRACK=1).

Options:
  --app <hub|notch|bar|mixer|all>  Select target app (default: all)
  --check                          Run tsc --noEmit, telemetry check, e2e doctor, and e2e list
  --list                           List matching tests without launching any app
  --update-snapshots               Create or overwrite toHaveScreenshot baseline PNGs
  --ignore-snapshots               Skip screenshot pixel comparisons (locators/layout only)
  --strict-cache                   Never invoke an AI model; replay cached steps or fail
  --headed                         Bring launched app windows to the foreground
  --attach                         Attach to already-running Tachyon apps on macOS
  --app-dir <dir>                  Directory containing Tachyon*.app bundles (default: /Applications)
  --config <path>                  Override config file (e.g. tools/e2e/e2e.local.config.ts)
  -h, --help                       Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --app)
      [[ $# -ge 2 ]] || { echo "Error: --app requires a value (hub|notch|bar|mixer|all)" >&2; exit 2; }
      APP="$2"
      shift 2
      ;;
    --app=*)
      APP="${1#*=}"
      shift
      ;;
    --check)
      MODE="check"
      shift
      ;;
    --list)
      MODE="list"
      shift
      ;;
    --update-snapshots)
      UPDATE_SNAPSHOTS=1
      shift
      ;;
    --ignore-snapshots)
      IGNORE_SNAPSHOTS=1
      shift
      ;;
    --strict-cache)
      STRICT_CACHE=1
      shift
      ;;
    --headed)
      HEADED=1
      shift
      ;;
    --attach)
      ATTACH=1
      shift
      ;;
    --app-dir)
      [[ $# -ge 2 ]] || { echo "Error: --app-dir requires a directory path" >&2; exit 2; }
      APP_DIR="$2"
      shift 2
      ;;
    --app-dir=*)
      APP_DIR="${1#*=}"
      shift
      ;;
    --config)
      [[ $# -ge 2 ]] || { echo "Error: --config requires a file path" >&2; exit 2; }
      CONFIG_PATH="$2"
      shift 2
      ;;
    --config=*)
      CONFIG_PATH="${1#*=}"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    --)
      shift
      EXTRA_ARGS+=("$@")
      break
      ;;
    *)
      echo "Error: unknown argument '$1'" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "$APP" in
  hub|notch|bar|mixer|all) ;;
  *)
    echo "Error: invalid --app '$APP' (expected: hub, notch, bar, mixer, or all)" >&2
    exit 2
    ;;
esac

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "Error: Tachyon Suite desktop E2E tests require macOS (detected: $(uname -s))." >&2
  exit 1
fi

if ! command -v node >/dev/null 2>&1 || ! command -v npm >/dev/null 2>&1; then
  echo "Error: Node.js (>=22.22.3 or >=24.8.0) and npm are required to run tools/e2e." >&2
  exit 1
fi

if [[ ! -f "$E2E_DIR/package.json" ]]; then
  echo "Error: tools/e2e/package.json not found at $E2E_DIR" >&2
  exit 1
fi

export TACHYON_APP_DIR="$APP_DIR"
if [[ "$ATTACH" -eq 1 ]]; then
  export TACHYON_E2E_ATTACH=1
fi
if [[ "$STRICT_CACHE" -eq 1 ]]; then
  export E2E_STRICT_CACHE=1
fi

# Verify installed .app bundles for the selected target(s).
app_bundle_for() {
  case "$1" in
    hub)   echo "TachyonHub.app" ;;
    notch) echo "TachyonNotch.app" ;;
    bar)   echo "TachyonBar.app" ;;
    mixer) echo "TachyonMixer.app" ;;
  esac
}

SELECTED_APPS=()
if [[ "$APP" == "all" ]]; then
  SELECTED_APPS=(hub notch bar mixer)
else
  SELECTED_APPS=("$APP")
fi

MISSING_APPS=()
for target_app in "${SELECTED_APPS[@]}"; do
  bundle_name="$(app_bundle_for "$target_app")"
  bundle_path="$APP_DIR/$bundle_name"
  if [[ ! -d "$bundle_path" ]]; then
    MISSING_APPS+=("$bundle_path")
  fi
done

if [[ "${#MISSING_APPS[@]}" -gt 0 ]]; then
  if [[ "$MODE" == "list" ]]; then
    echo "Warning: missing app bundle(s): ${MISSING_APPS[*]}" >&2
  else
    echo "Error: required Tachyon app bundle(s) not installed:" >&2
    for missing in "${MISSING_APPS[@]}"; do
      echo "  - $missing" >&2
    done
    echo "" >&2
    echo "Install from source or beta channel first:" >&2
    echo "  ./scripts/bundle.sh $APP --install" >&2
    echo "  # or: tyhub update --app $APP --channel beta" >&2
    exit 1
  fi
fi

# Install isolated tools/e2e dependencies cleanly if missing.
ensure_e2e_deps() {
  if [[ ! -x "$E2E_DIR/node_modules/.bin/e2e" || ! -x "$E2E_DIR/node_modules/.bin/tsc" ]]; then
    echo "Installing isolated E2E dependencies in tools/e2e..."
    if [[ -f "$E2E_DIR/package-lock.json" ]]; then
      (cd "$E2E_DIR" && npm ci --no-audit --no-fund)
    else
      (cd "$E2E_DIR" && npm install --no-audit --no-fund)
    fi
  fi
}

ensure_e2e_deps

COMMON_FLAGS=()
if [[ -n "$CONFIG_PATH" ]]; then
  if [[ "$CONFIG_PATH" != /* ]]; then
    CONFIG_PATH="$REPO_ROOT/$CONFIG_PATH"
  fi
  COMMON_FLAGS+=(--config "$CONFIG_PATH")
fi
if [[ "$APP" != "all" ]]; then
  COMMON_FLAGS+=(--target "$APP")
fi

cd "$E2E_DIR"

case "$MODE" in
  check)
    echo "=== 1/4 TypeScript check (tsc --noEmit) ==="
    ./node_modules/.bin/tsc --noEmit
    echo "PASS: TypeScript types verified."

    echo ""
    echo "=== 2/4 Zero-telemetry verification ==="
    ./node_modules/.bin/e2e telemetry

    echo ""
    echo "=== 3/4 macOS desktop engine & permissions doctor ==="
    ./node_modules/.bin/e2e doctor ${COMMON_FLAGS[@]+"${COMMON_FLAGS[@]}"}

    echo ""
    echo "=== 4/4 E2E test discovery ==="
    ./node_modules/.bin/e2e list ${COMMON_FLAGS[@]+"${COMMON_FLAGS[@]}"}
    ;;
  list)
    exec ./node_modules/.bin/e2e list ${COMMON_FLAGS[@]+"${COMMON_FLAGS[@]}"} ${EXTRA_ARGS[@]+"${EXTRA_ARGS[@]}"}
    ;;
  run)
    RUN_FLAGS=()
    if [[ "${#COMMON_FLAGS[@]}" -gt 0 ]]; then
      RUN_FLAGS+=("${COMMON_FLAGS[@]}")
    fi
    if [[ "$UPDATE_SNAPSHOTS" -eq 1 ]]; then
      RUN_FLAGS+=(--update-snapshots)
    fi
    if [[ "$IGNORE_SNAPSHOTS" -eq 1 ]]; then
      RUN_FLAGS+=(--ignore-snapshots)
    fi
    if [[ "$STRICT_CACHE" -eq 1 ]]; then
      RUN_FLAGS+=(--strict-cache)
    fi
    if [[ "$HEADED" -eq 1 ]]; then
      RUN_FLAGS+=(--headed)
    fi
    exec ./node_modules/.bin/e2e run ${RUN_FLAGS[@]+"${RUN_FLAGS[@]}"} ${EXTRA_ARGS[@]+"${EXTRA_ARGS[@]}"}
    ;;
esac
