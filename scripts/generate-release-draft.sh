#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION_ARG=""
SINCE_REF=""
OUT_PATH=""
TO_STDOUT=0

usage() {
  cat <<'EOF'
Usage: ./scripts/generate-release-draft.sh [options]

Generates a human-editable release draft (GitHub Release EN/JA notes,
2-post Bluesky update draft, and optional Zenn memo bullets) from git log.
Posts are strictly human-reviewed and manually published (no auto-posting).

Options:
  --version <vX.Y.Z>  Release tag / version label (default: v<workspace.version>)
  --since <ref>       Base tag or commit for git log (default: previous v* tag)
  --out <path>        Output Markdown file (default: docs/release-drafts/<version>.md)
  --stdout            Print draft to stdout instead of writing a file
  -h, --help          Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      [[ $# -ge 2 ]] || { echo "Error: --version requires an argument" >&2; exit 2; }
      VERSION_ARG="$2"
      shift 2
      ;;
    --since)
      [[ $# -ge 2 ]] || { echo "Error: --since requires an argument" >&2; exit 2; }
      SINCE_REF="$2"
      shift 2
      ;;
    --out)
      [[ $# -ge 2 ]] || { echo "Error: --out requires an argument" >&2; exit 2; }
      OUT_PATH="$2"
      shift 2
      ;;
    --stdout)
      TO_STDOUT=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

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

if [[ -z "$VERSION_ARG" ]]; then
  VERSION_ARG="v$(read_workspace_version)"
fi
[[ "$VERSION_ARG" == v* ]] || VERSION_ARG="v${VERSION_ARG}"

if [[ -z "$SINCE_REF" ]]; then
  SINCE_REF="$(git describe --tags --abbrev=0 --match 'v*' HEAD^ 2>/dev/null || true)"
fi

if [[ -n "$SINCE_REF" ]]; then
  LOG_RANGE="${SINCE_REF}..HEAD"
  COMMIT_LIST="$(git log --no-merges --pretty=format:'- %s (`%h`)' "$LOG_RANGE" || true)"
else
  LOG_RANGE="HEAD (initial release)"
  COMMIT_LIST="$(git log --no-merges --pretty=format:'- %s (`%h`)' -n 30 HEAD || true)"
fi

if [[ -z "$COMMIT_LIST" ]]; then
  COMMIT_LIST="- (No commits recorded in range $LOG_RANGE)"
fi

TODAY="$(date +%Y-%m-%d)"
SHORT_VER="${VERSION_ARG#v}"

render_draft() {
  cat <<EOF
# Tachyon Suite ${VERSION_ARG} — Release & Post Draft (${TODAY})

> Human-in-the-loop draft generated from \`${LOG_RANGE}\`.
> Review tone, verify highlights, attach a 10–15s screen clip if UI changed, and publish manually.

---

## 1. GitHub Release Notes (EN)

### Highlights
- TODO: Summarize 2–3 user-visible improvements cleanly.

### Install / Upgrade via Homebrew
\`\`\`bash
brew tap takyone/tap
brew install --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer
# Or upgrade existing casks:
brew upgrade --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer
\`\`\`

- **TachyonHub** (CLI \`tyhub\`), **TachyonNotch**, **TachyonMixer**: macOS 14.2+ (Apple Silicon)
- **TachyonBar**: macOS 26.0+ Tahoe (Apple Silicon)
- All 4 bundles are Developer ID signed, Apple notarized, and stapled. Verification checksums are attached in \`SHA256SUMS.txt\`.

### Changes (${LOG_RANGE})
${COMMIT_LIST}

---

## 2. GitHub リリースノート（日本語）

### 主な変更点
- TODO: ユーザー目線の変更点を 2〜3 行でまとめる。

### Homebrew からのインストール／更新
\`\`\`bash
brew tap takyone/tap
brew upgrade --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer
\`\`\`

---

## 3. Bluesky Release Update Draft (2 Posts — Human-Approved)

### Post 1 (Visual / Summary)
> [JA]
> 個人用 macOS ツール群 Tachyon Suite ${VERSION_ARG} を出しました（100% バイブコーディング）。
> 今回の変更点：TODO（1〜2 行で簡潔に）。
> Apple 公証済みで Homebrew Tap から更新できます。
>
> [EN]
> Released Tachyon Suite ${VERSION_ARG} for macOS (Apple-notarized, 100% vibe-coded personal toolkit): TODO (1 short line).
>
> *(Attach 10–15s MP4/GIF if UI changed)*

### Post 2 (Upgrade & Links)
> \`brew upgrade --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer\`
>
> Release notes: https://github.com/takyone/tachyon-suite/releases/tag/${VERSION_ARG}
> (TachyonBar targets macOS 26 Tahoe; Hub / Notch / Mixer run on macOS 14.2+.)

---

## 4. Optional Zenn Scrap / Engineering Memo Bullets

- Release \`${VERSION_ARG}\` (${SHORT_VER}):
  - What changed in Rust / AppKit / \`tachyon-policy\` / \`specs/*.tla\`
  - Any sTLA+ or Verus invariants added or refined
  - Any macOS / Hardened Runtime / notarization lessons learned
EOF
}

if [[ "$TO_STDOUT" -eq 1 ]]; then
  render_draft
else
  if [[ -z "$OUT_PATH" ]]; then
    OUT_PATH="$ROOT_DIR/docs/release-drafts/${VERSION_ARG}.md"
  fi
  mkdir -p "$(dirname "$OUT_PATH")"
  render_draft > "$OUT_PATH"
  echo "✓ Wrote human-editable release draft to $OUT_PATH"
fi
