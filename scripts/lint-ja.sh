#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

JA_LINT_DIR="$ROOT_DIR/tools/ja-lint"
TEXTLINT_BIN="$JA_LINT_DIR/node_modules/.bin/textlint"
YOMIYASU_LINT="${YOMIYASU_LINT:-$HOME/.agents/skills/yomiyasu/scripts/yomiyasu_lint.py}"
STRICT_YOMIYASU="${STRICT_YOMIYASU:-0}"

MD_FILES=()
if [[ -f "$ROOT_DIR/README.ja.md" ]]; then
  MD_FILES+=("$ROOT_DIR/README.ja.md")
fi
if [[ -f "$ROOT_DIR/docs/DEVELOPMENT.ja.md" ]]; then
  MD_FILES+=("$ROOT_DIR/docs/DEVELOPMENT.ja.md")
fi
for f in "$ROOT_DIR"/apps/*/README.ja.md; do
  [[ -f "$f" ]] && MD_FILES+=("$f")
done

if [[ "${#MD_FILES[@]}" -eq 0 ]]; then
  echo "No Japanese README files found."
  exit 0
fi

echo "=== 1/3 textlint (preset-ja-technical-writing + @textlint-ja/preset-ai-writing + prh) ==="
if [[ ! -x "$TEXTLINT_BIN" ]]; then
  echo "Installing isolated textlint dependencies in tools/ja-lint..."
  if command -v bun >/dev/null 2>&1; then
    (cd "$JA_LINT_DIR" && bun install --frozen-lockfile 2>/dev/null || bun install)
  elif command -v npm >/dev/null 2>&1; then
    (cd "$JA_LINT_DIR" && npm install --no-audit --no-fund)
  else
    echo "Error: neither bun nor npm is available to install textlint." >&2
    exit 1
  fi
fi

"$TEXTLINT_BIN" --config "$JA_LINT_DIR/.textlintrc.json" "${MD_FILES[@]}"

echo ""
echo "=== 2/3 UI Japanese string terminology audit (crates/tachyon-i18n & apps/*/src/i18n.rs) ==="
TMP_UI_MD="$(mktemp "${TMPDIR:-/tmp}/tachyon-ui-ja.XXXXXX.md")"
trap 'rm -f "$TMP_UI_MD"' EXIT

python3 - "$ROOT_DIR" "$TMP_UI_MD" <<'PY'
import pathlib, re, sys

root = pathlib.Path(sys.argv[1])
out_path = pathlib.Path(sys.argv[2])
files = [root / "crates/tachyon-i18n/src/lib.rs"] + sorted(root.glob("apps/*/src/i18n.rs"))

# Extract the Japanese second literal from `Variant => ("en", "ja")` tuples inside define_messages!
pair_re = re.compile(r'=>\s*\(\s*"(?:\\.|[^"\\])*"\s*,\s*"((?:\\.|[^"\\])*)"\s*\)', re.DOTALL)
lines = []
for f in files:
    if not f.exists():
        continue
    text = f.read_text(encoding="utf-8")
    test_idx = text.find("#[cfg(test)]")
    if test_idx != -1:
        text = text[:test_idx]
    for m in pair_re.finditer(text):
        ja = m.group(1).replace(r'\"', '"').replace(r'\n', ' ')
        # Skip single-word English-proper UI labels
        if any('\u3040' <= ch <= '\u9fff' for ch in ja):
            lines.append(f"- {ja}")

out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
print(f"Extracted {len(lines)} Japanese UI strings for terminology check.")
PY

# Run prh-only terminology consistency check on extracted UI strings
TMP_PRH_CFG="$(mktemp "${TMPDIR:-/tmp}/tachyon-ui-prh.XXXXXX.json")"
trap 'rm -f "$TMP_UI_MD" "$TMP_PRH_CFG"' EXIT
cat > "$TMP_PRH_CFG" <<EOF
{
  "rules": {
    "prh": {
      "rulePaths": ["$JA_LINT_DIR/prh.yml"]
    }
  }
}
EOF
"$TEXTLINT_BIN" --config "$TMP_PRH_CFG" "$TMP_UI_MD"

echo ""
echo "=== 3/3 yomiyasu_lint.py (nanaism/yomiyasu AI-writing & structure audit) ==="
if [[ -f "$YOMIYASU_LINT" ]] && command -v python3 >/dev/null 2>&1; then
  YOM_FAIL=0
  for f in "${MD_FILES[@]}"; do
    echo "-> Checking ${f#$ROOT_DIR/}..."
    if [[ "$STRICT_YOMIYASU" == "1" ]]; then
      python3 "$YOMIYASU_LINT" --doc-type manual --fail-on=warn "$f" || YOM_FAIL=1
    else
      python3 "$YOMIYASU_LINT" --doc-type manual --fail-on=error "$f" || YOM_FAIL=1
    fi
  done
  if [[ "$YOM_FAIL" -ne 0 ]]; then
    exit 1
  fi
else
  echo "Note: yomiyasu_lint.py not found at $YOMIYASU_LINT (optional; install nanaism/yomiyasu into ~/.agents/skills/yomiyasu)."
fi

echo ""
echo "✓ All Japanese documentation & UI terminology checks passed."
