#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
REQUIRE_BINARY=0
TARGET_RELEASE_DIR=""

for arg in "$@"; do
  case "$arg" in
    --workspace) ;;
    --require-binary) REQUIRE_BINARY=1 ;;
    --target-dir=*) TARGET_RELEASE_DIR="${arg#*=}" ;;
    -h|--help)
      echo "Usage: $0 [--workspace] [--require-binary] [--target-dir=<release-dir>]"
      exit 0
      ;;
    *)
      echo "Usage: $0 [--workspace] [--require-binary] [--target-dir=<release-dir>]" >&2
      exit 2
      ;;
  esac
done

FAILURES=0

pass() { printf '[PASS] %s\n' "$1"; }
fail() { printf '[FAIL] %s\n' "$1" >&2; FAILURES=$((FAILURES + 1)); }
skip() { printf '[SKIP] %s\n' "$1"; }

echo "=== Tachyon Suite Zero-Telemetry & Boundary Verification ==="

# ---------------------------------------------------------------------------
# 1. Cargo.lock: verify ZERO banned HTTP / TLS / network client crates
# ---------------------------------------------------------------------------
CARGO_LOCK="$REPO_ROOT/Cargo.lock"
if [[ ! -f "$CARGO_LOCK" ]]; then
  fail "Cargo.lock not found at $CARGO_LOCK"
else
  BANNED_CRATES='^name = "(reqwest|hyper|hyper-util|ureq|surf|isahc|attohttpc|curl|curl-sys|rustls|native-tls|openssl-sys|h2|http-body|tokio-rustls|async-tungstenite|tungstenite|tokio-tungstenite)"$'
  if MATCH="$(grep -nE "$BANNED_CRATES" "$CARGO_LOCK" || true)" && [[ -n "$MATCH" ]]; then
    fail "Forbidden HTTP/TLS/network crate found in Cargo.lock:"
    printf '%s\n' "$MATCH" >&2
  else
    pass "Cargo.lock contains zero banned HTTP/TLS/network crates"
  fi
fi

# ---------------------------------------------------------------------------
# 2. Release binaries: verify ZERO forbidden frameworks or symbols (otool -L / nm -u)
# ---------------------------------------------------------------------------
EXPECTED_BINS=(tachyon-hub tachyon-notch tachyon-bar tachyon-mixer)

resolve_release_dir() {
  if [[ -n "$TARGET_RELEASE_DIR" ]]; then
    echo "$TARGET_RELEASE_DIR"
    return
  fi
  if [[ -x "$REPO_ROOT/target/release/tachyon-hub" || -x "$REPO_ROOT/target/release/tachyon-notch" || -x "$REPO_ROOT/target/release/tachyon-bar" || -x "$REPO_ROOT/target/release/tachyon-mixer" ]]; then
    echo "$REPO_ROOT/target/release"
    return
  fi
  if [[ -x "$REPO_ROOT/target/aarch64-apple-darwin/release/tachyon-hub" ]]; then
    echo "$REPO_ROOT/target/aarch64-apple-darwin/release"
    return
  fi
  echo "$REPO_ROOT/target/release"
}

REL_DIR="$(resolve_release_dir)"
FOUND_BINS=0
MISSING_BINS=()

for bin_name in "${EXPECTED_BINS[@]}"; do
  bin_path="$REL_DIR/$bin_name"
  if [[ -f "$bin_path" && -x "$bin_path" ]]; then
    FOUND_BINS=$((FOUND_BINS + 1))

    if ! command -v otool >/dev/null 2>&1 || ! command -v nm >/dev/null 2>&1; then
      if [[ "$REQUIRE_BINARY" -eq 1 ]]; then
        fail "otool/nm unavailable to inspect $bin_name (--require-binary set)"
      else
        skip "otool/nm unavailable on this platform; skipping Mach-O check for $bin_name"
      fi
      continue
    fi

    OTOOL_PATTERN='CFNetwork|NSURLSession|libcurl|Network\.framework'
    NM_PATTERN='CFNetwork|NSURLSession|URLSession|libcurl|curl_easy|Network\.framework|nw_connection'
    LABEL="CFNetwork / NSURLSession / libcurl / Network.framework"

    if [[ "$bin_name" == "tachyon-notch" ]]; then
      OTOOL_PATTERN="${OTOOL_PATTERN}|MediaRemote"
      NM_PATTERN="${NM_PATTERN}|MediaRemote"
      LABEL="${LABEL} / MediaRemote"
    fi

    if OTOOL_HITS="$(otool -L "$bin_path" | grep -iE "$OTOOL_PATTERN" || true)" && [[ -n "$OTOOL_HITS" ]]; then
      fail "Forbidden framework linked in $bin_name (otool -L):"
      printf '%s\n' "$OTOOL_HITS" >&2
    else
      pass "$bin_name otool -L: zero $LABEL"
    fi

    if NM_HITS="$(nm -u "$bin_path" | grep -iE "$NM_PATTERN" || true)" && [[ -n "$NM_HITS" ]]; then
      fail "Forbidden symbol imported in $bin_name (nm -u):"
      printf '%s\n' "$NM_HITS" >&2
    else
      pass "$bin_name nm -u: zero $LABEL symbols"
    fi
  else
    MISSING_BINS+=("$bin_name")
  fi
done

if [[ "$REQUIRE_BINARY" -eq 1 && "${#MISSING_BINS[@]}" -gt 0 ]]; then
  fail "Missing release binaries in $REL_DIR (--require-binary set): ${MISSING_BINS[*]}"
elif [[ "$FOUND_BINS" -eq 0 ]]; then
  skip "No release binaries found in $REL_DIR (run 'cargo build --release --workspace' to check Mach-O linkage)"
elif [[ "${#MISSING_BINS[@]}" -gt 0 ]]; then
  skip "Partial release build in $REL_DIR (not yet built: ${MISSING_BINS[*]})"
fi

# ---------------------------------------------------------------------------
# 3. Source tree (crates/*/src and apps/*/src): ZERO analytics/telemetry URLs or code
# ---------------------------------------------------------------------------
SRC_DIRS=()
for d in "$REPO_ROOT"/crates/*/src "$REPO_ROOT"/apps/*/src; do
  if [[ -d "$d" ]]; then
    SRC_DIRS+=("$d")
  fi
done

if [[ "${#SRC_DIRS[@]}" -eq 0 ]]; then
  fail "No crates/*/src or apps/*/src directories found"
else
  TELEM_URLS='google-analytics|segment\.|mixpanel|sentry\.io|posthog|amplitude|datadoghq|https?://[^[:space:]"]*(telemetry|analytics)'
  if TELEM_URL_HITS="$(grep -rn -iE "$TELEM_URLS" "${SRC_DIRS[@]}" || true)" && [[ -n "$TELEM_URL_HITS" ]]; then
    fail "Analytics/telemetry URL or vendor reference found in workspace src/:"
    printf '%s\n' "$TELEM_URL_HITS" >&2
  elif TELEM_CODE_HITS="$(grep -rn -iE 'telemetry' "${SRC_DIRS[@]}" | grep -vE '^[^:]+:[0-9]+:[[:space:]]*//' || true)" && [[ -n "$TELEM_CODE_HITS" ]]; then
    fail "Telemetry reference found in executable workspace src/ code:"
    printf '%s\n' "$TELEM_CODE_HITS" >&2
  else
    pass "Workspace crates/ and apps/ src/ contain zero telemetry/analytics URLs or telemetry code"
  fi
fi

# ---------------------------------------------------------------------------
# 4. TcpStream / UdpSocket loopback audit
# ---------------------------------------------------------------------------
if UDP_HITS="$(grep -rn 'UdpSocket' "${SRC_DIRS[@]}" || true)" && [[ -n "$UDP_HITS" ]]; then
  fail "Unexpected UdpSocket reference found in workspace src/:"
  printf '%s\n' "$UDP_HITS" >&2
else
  pass "Zero UdpSocket usage across crates/ and apps/"
fi

# TcpStream may only appear in TachyonHub's loopback-guarded modules (and test mock in mcp_gateway.rs)
TCP_HITS="$(grep -rn 'TcpStream' "${SRC_DIRS[@]}" || true)"
UNEXPECTED_TCP="$(printf '%s\n' "$TCP_HITS" | grep -vE '^$|apps/tachyon-hub/src/(job_probe|jobs|mcp_gateway)\.rs:' || true)"
if [[ -n "$UNEXPECTED_TCP" ]]; then
  fail "Unexpected TcpStream usage outside audited TachyonHub loopback modules:"
  printf '%s\n' "$UNEXPECTED_TCP" >&2
else
  pass "TcpStream usage confined strictly to audited TachyonHub loopback modules"
fi

# Verify validate_loopback_endpoint exists in both tachyon-policy and tachyon-hub policy
if [[ -f "$REPO_ROOT/crates/tachyon-policy/src/network.rs" ]] && grep -q 'pub fn validate_loopback_endpoint' "$REPO_ROOT/crates/tachyon-policy/src/network.rs"; then
  pass "crates/tachyon-policy/src/network.rs defines pub fn validate_loopback_endpoint"
else
  fail "crates/tachyon-policy/src/network.rs is missing pub fn validate_loopback_endpoint"
fi

if [[ -f "$REPO_ROOT/apps/tachyon-hub/src/policy.rs" ]] && grep -q 'validate_loopback_endpoint' "$REPO_ROOT/apps/tachyon-hub/src/policy.rs"; then
  pass "apps/tachyon-hub/src/policy.rs provides validate_loopback_endpoint"
else
  fail "apps/tachyon-hub/src/policy.rs is missing validate_loopback_endpoint"
fi

JOB_PROBE_RS="$REPO_ROOT/apps/tachyon-hub/src/job_probe.rs"
JOBS_RS="$REPO_ROOT/apps/tachyon-hub/src/jobs.rs"
MCP_GATEWAY_RS="$REPO_ROOT/apps/tachyon-hub/src/mcp_gateway.rs"

if [[ -f "$JOB_PROBE_RS" ]] && grep -q 'validate_loopback_endpoint' "$JOB_PROBE_RS" && grep -q 'validate_loopback_http_request' "$JOB_PROBE_RS"; then
  pass "apps/tachyon-hub/src/job_probe.rs enforces validate_loopback_endpoint + validate_loopback_http_request"
else
  fail "apps/tachyon-hub/src/job_probe.rs is missing loopback validation guards"
fi

# Ensure production code in job_probe.rs and jobs.rs never calls arbitrary string TcpStream::connect(
if PROD_RAW_CONNECT="$(awk '/#\[cfg\(test\)\]/{exit} /TcpStream::connect[[:space:]]*\(/{print FILENAME ":" NR ":" $0}' "$JOB_PROBE_RS" "$JOBS_RS" 2>/dev/null || true)" && [[ -n "$PROD_RAW_CONNECT" ]]; then
  fail "Unchecked TcpStream::connect(...) found in production code:"
  printf '%s\n' "$PROD_RAW_CONNECT" >&2
else
  pass "Zero raw string TcpStream::connect(...) calls in TachyonHub production code"
fi

# Ensure jobs.rs only connects to literal IPv4/IPv6 loopback addresses
if [[ -f "$JOBS_RS" ]] && grep -q '\[127, 0, 0, 1\]' "$JOBS_RS" && grep -q '\[0, 0, 0, 0, 0, 0, 0, 1\]' "$JOBS_RS"; then
  pass "apps/tachyon-hub/src/jobs.rs port probe uses literal loopback addresses only (127.0.0.1 / ::1)"
else
  fail "apps/tachyon-hub/src/jobs.rs is missing explicit loopback address literals"
fi

# Ensure mcp_gateway.rs only mentions TcpStream inside #[cfg(test)]
if [[ -f "$MCP_GATEWAY_RS" ]]; then
  if GW_PROD_TCP="$(awk '/#\[cfg\(test\)\]/{exit} /TcpStream/{print FILENAME ":" NR ":" $0}' "$MCP_GATEWAY_RS" || true)" && [[ -n "$GW_PROD_TCP" ]]; then
    fail "TcpStream found in non-test code of apps/tachyon-hub/src/mcp_gateway.rs:"
    printf '%s\n' "$GW_PROD_TCP" >&2
  else
    pass "apps/tachyon-hub/src/mcp_gateway.rs uses TcpStream only in #[cfg(test)] fixtures"
  fi
fi

# ---------------------------------------------------------------------------
# 5. curl invocation confinement audit
# ---------------------------------------------------------------------------
CURL_HITS="$(grep -rn 'curl' "${SRC_DIRS[@]}" || true)"
UNEXPECTED_CURL="$(printf '%s\n' "$CURL_HITS" | grep -vE '^$|apps/tachyon-hub/src/fuzzy\.rs:|apps/tachyon-notch/src/media\.rs:|crates/tachyon-core/src/updater\.rs:' || true)"
if [[ -n "$UNEXPECTED_CURL" ]]; then
  fail "Unexpected curl reference outside fuzzy.rs / media.rs / updater.rs:"
  printf '%s\n' "$UNEXPECTED_CURL" >&2
else
  pass "curl invocations confined strictly to fuzzy.rs, media.rs, and opt-in updater.rs"
fi

FUZZY_RS="$REPO_ROOT/apps/tachyon-hub/src/fuzzy.rs"
if [[ -f "$FUZZY_RS" ]] && grep -q 'validate_loopback_endpoint' "$FUZZY_RS"; then
  pass "apps/tachyon-hub/src/fuzzy.rs guards optional embeddings curl via validate_loopback_endpoint"
else
  fail "apps/tachyon-hub/src/fuzzy.rs is missing validate_loopback_endpoint guard"
fi

MEDIA_RS="$REPO_ROOT/apps/tachyon-notch/src/media.rs"
if [[ -f "$MEDIA_RS" ]] \
  && grep -q 'fn fetch_https_bytes' "$MEDIA_RS" \
  && grep -q 'starts_with("https://")' "$MEDIA_RS" \
  && grep -q 'youtube\.com/oembed' "$MEDIA_RS" \
  && grep -q 'itunes\.apple\.com/search' "$MEDIA_RS" \
  && grep -q 'i\.ytimg\.com' "$MEDIA_RS"; then
  pass "apps/tachyon-notch/src/media.rs confines curl to bounded HTTPS read-only artwork/oEmbed allowlist"
else
  fail "apps/tachyon-notch/src/media.rs artwork allowlist check failed"
fi

# Verify no unexpected non-artwork https:// URLs are passed to fetch_https_bytes
if [[ -f "$MEDIA_RS" ]]; then
  MEDIA_CURL_COUNT="$(grep -c 'Command::new("/usr/bin/curl")' "$MEDIA_RS" || true)"
  if [[ "$MEDIA_CURL_COUNT" -ne 1 ]]; then
    fail "Expected exactly 1 /usr/bin/curl invocation site in apps/tachyon-notch/src/media.rs (found $MEDIA_CURL_COUNT)"
  else
    pass "apps/tachyon-notch/src/media.rs has exactly 1 bounded /usr/bin/curl helper site"
  fi
fi

UPDATER_RS="$REPO_ROOT/crates/tachyon-core/src/updater.rs"
if [[ -f "$UPDATER_RS" ]] \
  && grep -q 'is_update_check_permitted' "$UPDATER_RS" \
  && grep -q 'validate_release_api_url' "$UPDATER_RS" \
  && grep -q 'GITHUB_RELEASES_API_URL' "$UPDATER_RS"; then
  UPDATER_CURL_COUNT="$(grep -c 'Command::new("/usr/bin/curl")' "$UPDATER_RS" || true)"
  if [[ "$UPDATER_CURL_COUNT" -ne 1 ]]; then
    fail "Expected exactly 1 /usr/bin/curl invocation site in crates/tachyon-core/src/updater.rs (found $UPDATER_CURL_COUNT)"
  else
    pass "crates/tachyon-core/src/updater.rs confines explicit update check to 1 pinned GitHub Releases /usr/bin/curl site"
  fi
else
  fail "crates/tachyon-core/src/updater.rs is missing explicit-trigger or pinned URL guards"
fi

# ---------------------------------------------------------------------------
# 6. Formal proof trust-gate: verify zero admit()/assume() in Verus specs
# ---------------------------------------------------------------------------
VERUS_SPECS="$REPO_ROOT/crates/tachyon-policy/src/verus_specs.rs"
if [[ -f "$VERUS_SPECS" ]]; then
  if TRUST_HITS="$(grep -nE '\b(admit|assume)\s*\(' "$VERUS_SPECS" | grep -vE '^[0-9]+:[[:space:]]*//' || true)" && [[ -n "$TRUST_HITS" ]]; then
    fail "Unproven admit()/assume() found in crates/tachyon-policy/src/verus_specs.rs:"
    printf '%s\n' "$TRUST_HITS" >&2
  else
    pass "crates/tachyon-policy/src/verus_specs.rs contains zero admit()/assume() escapes"
  fi
fi

if [[ "$FAILURES" -ne 0 ]]; then
  echo "FAILED with $FAILURES error(s)." >&2
  exit 1
fi

echo "ALL ZERO-TELEMETRY & BOUNDARY CHECKS PASSED."
