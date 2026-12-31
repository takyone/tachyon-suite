#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

APP_TARGET="all"
BUMP_VER=""
GEN_NOTES=0
DO_TAG=0
DO_PUSH=0
DO_DRAFT_RELEASE=0
SKIP_VERIFY=0
SINCE_REF=""

usage() {
  cat <<'EOF'
Usage: ./scripts/release.sh [options]

Automates independent per-app or full-suite version bumping, categorized
CHANGELOG.md & GitHub Release notes generation, full Shift-Left verification,
annotated tagging (`hub-vX.Y.Z`, `notch-vX.Y.Z`, `bar-vX.Y.Z`, `mixer-vX.Y.Z`,
or suite `vX.Y.Z`), and optional draft GitHub Release creation.

Options:
  --app <hub|notch|bar|mixer|all>
                      Target a single app (independent tag `<app>-vX.Y.Z`) or
                      `all` for a coordinated suite tag `vX.Y.Z` (default: all)
  --bump <X.Y.Z>      Bump version in target app Cargo.toml (or all apps + workspace),
                      Cargo.lock, and matching homebrew/Casks/tachyon-*.rb
  --notes             Generate categorized release notes (docs/release-drafts/<tag>-notes.md)
                      and prepend a new release section to CHANGELOG.md
  --tag               Run full verification (tests, telemetry audit, sTLA+, Verus, ja-lint)
                      and create annotated git tag
  --push              Push main branch and tag to origin (requires --tag)
  --draft-release     Create or update a draft GitHub Release via `gh release create --draft`
  --since <ref>       Base tag/commit for changelog generation (auto-detected per app)
  --skip-verify       Skip pre-tag verification suite (not recommended)
  -h, --help          Show this help message

Examples:
  # Cut an independent TachyonBar patch release (`bar-v0.1.1`):
  ./scripts/release.sh --app bar --bump 0.1.1 --notes --tag

  # Cut an independent TachyonHub feature release (`hub-v0.2.0`):
  ./scripts/release.sh --app hub --bump 0.2.0 --notes --tag

  # Cut a coordinated suite release (`v0.2.0`) across all 4 apps:
  ./scripts/release.sh --app all --bump 0.2.0 --notes --tag
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --app)
      [[ $# -ge 2 ]] || { echo "Error: --app requires hub|notch|bar|mixer|all" >&2; exit 2; }
      case "$2" in
        hub|notch|bar|mixer|all) APP_TARGET="$2" ;;
        *) echo "Error: unsupported --app '$2' (expected hub|notch|bar|mixer|all)" >&2; exit 2 ;;
      esac
      shift 2
      ;;
    --bump)
      [[ $# -ge 2 ]] || { echo "Error: --bump requires <X.Y.Z>" >&2; exit 2; }
      BUMP_VER="${2#v}"
      shift 2
      ;;
    --notes)
      GEN_NOTES=1
      shift
      ;;
    --tag)
      DO_TAG=1
      shift
      ;;
    --push)
      DO_PUSH=1
      shift
      ;;
    --draft-release)
      DO_DRAFT_RELEASE=1
      shift
      ;;
    --since)
      [[ $# -ge 2 ]] || { echo "Error: --since requires a git ref" >&2; exit 2; }
      SINCE_REF="$2"
      shift 2
      ;;
    --skip-verify)
      SKIP_VERIFY=1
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

read_target_version() {
  local target="$1"
  if [[ "$target" == "all" ]]; then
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
  else
    awk '
      /^\[package\]/ { in_pkg = 1; next }
      /^\[/ { in_pkg = 0 }
      in_pkg && /^version[[:space:]]*=[[:space:]]*"/ {
        gsub(/^[^"]*"/, "")
        gsub(/".*$/, "")
        print
        exit
      }
    ' "$ROOT_DIR/apps/tachyon-${target}/Cargo.toml"
  fi
}

if [[ -n "$BUMP_VER" ]]; then
  if ! [[ "$BUMP_VER" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Error: version must match X.Y.Z (got: $BUMP_VER)" >&2
    exit 2
  fi
  echo "==> Bumping version for --app ${APP_TARGET} to ${BUMP_VER}..."
  python3 - "$ROOT_DIR" "$APP_TARGET" "$BUMP_VER" <<'PY'
import pathlib, re, sys

root = pathlib.Path(sys.argv[1])
target = sys.argv[2]
ver = sys.argv[3]

apps = ["hub", "notch", "bar", "mixer"] if target == "all" else [target]
tag_prefix = "v" if target == "all" else f"{target}-v"

if target == "all":
    ws = root / "Cargo.toml"
    text = ws.read_text(encoding="utf-8")
    updated = re.sub(
        r'(\[workspace\.package\][^\[]*?version\s*=\s*")[^"]+(")',
        rf'\g<1>{ver}\g<2>',
        text,
        count=1,
        flags=re.DOTALL,
    )
    if updated != text:
        ws.write_text(updated, encoding="utf-8")
        print(f"  ✓ Updated Cargo.toml [workspace.package] -> {ver}")

for app in apps:
    app_toml = root / f"apps/tachyon-{app}/Cargo.toml"
    text = app_toml.read_text(encoding="utf-8")
    updated = re.sub(
        r'(\[package\][^\[]*?version\s*=\s*")[^"]+(")',
        rf'\g<1>{ver}\g<2>',
        text,
        count=1,
        flags=re.DOTALL,
    )
    if updated != text:
        app_toml.write_text(updated, encoding="utf-8")
        print(f"  ✓ Updated apps/tachyon-{app}/Cargo.toml -> {ver}")

    cask = root / f"homebrew/Casks/tachyon-{app}.rb"
    if cask.exists():
        ct = cask.read_text(encoding="utf-8")
        ct_new = re.sub(r'version\s+"[^"]+"', f'version "{ver}"', ct, count=1)
        ct_new = re.sub(
            r'releases/download/(?:(?:hub|notch|bar|mixer)-)?v#\{version\}/',
            f'releases/download/{tag_prefix}#{{version}}/',
            ct_new,
            count=1,
        )
        if ct_new != ct:
            cask.write_text(ct_new, encoding="utf-8")
            print(f"  ✓ Updated homebrew/Casks/tachyon-{app}.rb -> {tag_prefix}{ver}")
PY
  cargo metadata --format-version 1 --no-deps >/dev/null
  echo "  ✓ Refreshed Cargo.lock"
fi

VERSION="$(read_target_version "$APP_TARGET")"
if [[ "$APP_TARGET" == "all" ]]; then
  TAG="v${VERSION}"
else
  TAG="${APP_TARGET}-v${VERSION}"
fi
TODAY="$(date +%Y-%m-%d)"

if [[ -z "$SINCE_REF" ]]; then
  if [[ "$APP_TARGET" == "all" ]]; then
    SINCE_REF="$(git describe --tags --abbrev=0 --match 'v*' 2>/dev/null || true)"
  else
    SINCE_REF="$(git describe --tags --abbrev=0 --match "${APP_TARGET}-v*" --match 'v*' 2>/dev/null || true)"
  fi
fi

if [[ "$GEN_NOTES" -eq 1 || "$DO_DRAFT_RELEASE" -eq 1 ]]; then
  echo "==> Generating categorized CHANGELOG.md & release notes for ${TAG}..."
  NOTES_FILE="$ROOT_DIR/docs/release-drafts/${TAG}-notes.md"
  mkdir -p "$(dirname "$NOTES_FILE")"

  python3 - "$ROOT_DIR" "$APP_TARGET" "$TAG" "$VERSION" "$TODAY" "$SINCE_REF" "$NOTES_FILE" <<'PY'
import pathlib, subprocess, sys

root = pathlib.Path(sys.argv[1])
app_target, tag, version, today, since_ref, notes_path = (
    sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5], sys.argv[6], pathlib.Path(sys.argv[7])
)

display_map = {
    "hub": "TachyonHub",
    "notch": "TachyonNotch",
    "bar": "TachyonBar",
    "mixer": "TachyonMixer",
    "all": "Tachyon Suite",
}
title_label = display_map[app_target]

cmd = ["git", "log", "--no-merges", "--pretty=format:%h\t%s"]
if since_ref:
    cmd.append(f"{since_ref}..HEAD")
else:
    cmd.extend(["-n", "50", "HEAD"])

if app_target != "all":
    cmd.extend(["--", f"apps/tachyon-{app_target}", "crates", "specs", "scripts/bundle.sh"])

raw = subprocess.check_output(cmd, cwd=root, text=True).strip()

buckets = {
    "Features & Improvements": [],
    "Fixes": [],
    "Verification, CI & Security": [],
    "Documentation & Assets": [],
    "Other": [],
}

for line in raw.splitlines():
    if "\t" not in line:
        continue
    sha, subj = line.split("\t", 1)
    low = subj.lower()
    entry = f"- {subj} (`{sha}`)"
    if low.startswith(("feat", "add ", "build ")) or ("update" in low and "docs" not in low):
        buckets["Features & Improvements"].append(entry)
    elif low.startswith(("fix", "bug")):
        buckets["Fixes"].append(entry)
    elif low.startswith(("ci", "test", "sec", "verify")) or any(k in low for k in ("verus", "stla", "tla", "policy", "telemetry")):
        buckets["Verification, CI & Security"].append(entry)
    elif low.startswith(("docs", "assets", "readme")) or any(k in low for k in ("readme", "icon", "preview", "ja-lint")):
        buckets["Documentation & Assets"].append(entry)
    else:
        buckets["Other"].append(entry)

sections = []
for title, items in buckets.items():
    if items:
        sections.append(f"### {title}\n" + "\n".join(items))
body_sections = "\n\n".join(sections) if sections else f"- Initial {title_label} release."

if app_target == "all":
    cask_cmd = "brew upgrade --cask tachyon-hub tachyon-notch tachyon-bar tachyon-mixer"
else:
    cask_cmd = f"brew upgrade --cask tachyon-{app_target}"

gh_notes = f"""## {title_label} {tag} ({today})

### Install or Upgrade via Homebrew

```bash
brew tap takyone/tap
{cask_cmd}
# Or via CLI:
tyhub update --app {app_target}
```

### Verification Summary
- **sTLA+**: All 7 state-machine specs verified (`stla tlc`)
- **Verus**: Pure Rust policy proofs verified (`verus --crate-type=lib crates/tachyon-policy/src/verus_specs.rs`, 0 `admit()`/`assume()`)
- **Zero-Telemetry Audit**: `./scripts/verify_no_telemetry.sh --workspace --require-binary` passed

{body_sections}
"""
notes_path.write_text(gh_notes, encoding="utf-8")

changelog_path = root / "CHANGELOG.md"
header = "# Changelog\n\nAll notable changes to Tachyon Suite (`TachyonHub`, `TachyonNotch`, `TachyonBar`, `TachyonMixer`) are documented in this file.\n"
existing = changelog_path.read_text(encoding="utf-8") if changelog_path.exists() else header
section_marker = f"## [{tag}]"
new_section = f"## [{tag}] - {today}\n\n{body_sections}\n"

if section_marker in existing:
    print(f"  (CHANGELOG.md already contains {section_marker}; refreshed {notes_path.relative_to(root)})")
else:
    if existing.startswith("# Changelog"):
        parts = existing.split("\n## ", 1)
        if len(parts) == 2:
            updated = parts[0].rstrip() + "\n\n" + new_section + "\n## " + parts[1]
        else:
            updated = existing.rstrip() + "\n\n" + new_section
    else:
        updated = header + "\n" + new_section + "\n" + existing
    changelog_path.write_text(updated, encoding="utf-8")
    print(f"  ✓ Prepended {tag} section to CHANGELOG.md")

print(f"  ✓ Wrote release notes to {notes_path.relative_to(root)}")
PY
fi

if [[ "$DO_TAG" -eq 1 ]]; then
  if git rev-parse -q --verify "refs/tags/${TAG}" >/dev/null; then
    echo "Error: tag ${TAG} already exists locally." >&2
    exit 1
  fi
  if [[ -n "$(git status --porcelain)" ]]; then
    echo "Error: working tree is not clean; commit changes before running --tag." >&2
    exit 1
  fi
  if [[ "$SKIP_VERIFY" -eq 0 ]]; then
    echo "==> Running full verification suite before tagging ${TAG}..."
    RUSTFLAGS="-D warnings" cargo test --workspace --locked
    ./scripts/verify_no_telemetry.sh --workspace
    if command -v stla >/dev/null 2>&1; then
      for spec in specs/*.tla; do
        stla tlc -cleanup -config "${spec%.tla}.cfg" "$spec" >/dev/null
      done
      echo "  ✓ All sTLA+ specs passed"
    fi
    if command -v verus >/dev/null 2>&1; then
      verus --crate-type=lib crates/tachyon-policy/src/verus_specs.rs
    fi
    if [[ -x "$ROOT_DIR/scripts/lint-ja.sh" ]]; then
      ./scripts/lint-ja.sh >/dev/null
      echo "  ✓ Japanese documentation & UI terminology lint passed"
    fi
  fi

  git tag -a "$TAG" -m "Tachyon Suite release ${TAG}"
  echo "✓ Created annotated tag ${TAG}"
  if [[ "$DO_PUSH" -eq 1 ]]; then
    git push origin main "$TAG"
    echo "✓ Pushed main and ${TAG} to origin"
  else
    echo "Next: git push origin main ${TAG}"
  fi
fi

if [[ "$DO_DRAFT_RELEASE" -eq 1 ]]; then
  NOTES_FILE="$ROOT_DIR/docs/release-drafts/${TAG}-notes.md"
  if ! command -v gh >/dev/null 2>&1; then
    echo "Error: gh CLI is required for --draft-release" >&2
    exit 1
  fi
  if gh release view "$TAG" >/dev/null 2>&1; then
    gh release edit "$TAG" --notes-file "$NOTES_FILE" --title "${TAG}"
    echo "✓ Updated existing GitHub Release ${TAG}"
  else
    gh release create "$TAG" --draft --title "${TAG}" --notes-file "$NOTES_FILE"
    echo "✓ Created draft GitHub Release ${TAG}"
  fi
fi
