#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

if [[ ! -d "$ROOT_DIR/.githooks" ]]; then
  echo "Error: .githooks directory not found in $ROOT_DIR" >&2
  exit 1
fi

chmod +x "$ROOT_DIR/.githooks/pre-commit" "$ROOT_DIR/.githooks/pre-push"
git config core.hooksPath .githooks

CONFIGURED="$(git config --get core.hooksPath || true)"
if [[ "$CONFIGURED" != ".githooks" ]]; then
  echo "Error: failed to activate git core.hooksPath (got: '$CONFIGURED')" >&2
  exit 1
fi

echo "✓ Activated local-first Shift-Left Git hooks (core.hooksPath = $CONFIGURED)"
echo "  - .githooks/pre-commit : fast static telemetry check + tachyon-policy tests (+ staged sTLA+/Verus)"
echo "  - .githooks/pre-push   : full workspace tests + telemetry check + all 7 sTLA+ specs + Verus"
echo ""
echo "Tip: Run './scripts/bootstrap-verify-tools.sh' to check or install optional sTLA+ and Verus."
