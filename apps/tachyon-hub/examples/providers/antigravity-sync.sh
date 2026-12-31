#!/usr/bin/env bash
# Sync Antigravity conversations (running + idle) into a TachyonHub Activity Provider v1 snapshot
# using Antigravity's documented local Connect HTTP+JSON ConversationService API.
#
# Requires ANTIGRAVITY_LS_ADDRESS and ANTIGRAVITY_CSRF_TOKEN (provided inside Antigravity shells,
# hooks, plugins, and automations — never probes undocumented ports or private storage).
#
# Output: "$HOME/.config/tachyon-hub/providers/antigravity.json" (mode 0600)
# Optional environment variables:
#   AGY_APP_BUNDLE_ID   macOS bundle ID to activate (default: "com.google.antigravity")
#   AGY_MAX_ITEMS       Max conversations to export (default: 500)
#   AGY_TTL_SECS        Freshness TTL for active status downgrade (default: 600)

set -euo pipefail
umask 077

if [ -z "${ANTIGRAVITY_LS_ADDRESS:-}" ] || [ -z "${ANTIGRAVITY_CSRF_TOKEN:-}" ]; then
    echo "ANTIGRAVITY_LS_ADDRESS and ANTIGRAVITY_CSRF_TOKEN are required (run inside an Antigravity shell/automation)." >&2
    exit 1
fi

PROVIDERS_DIR="$HOME/.config/tachyon-hub/providers"
OUT_FILE="$PROVIDERS_DIR/antigravity.json"
AGY_APP_BUNDLE_ID="${AGY_APP_BUNDLE_ID:-com.google.antigravity}"
AGY_MAX_ITEMS="${AGY_MAX_ITEMS:-500}"
AGY_TTL_SECS="${AGY_TTL_SECS:-600}"

if [ -L "$PROVIDERS_DIR" ]; then
    echo "Refusing symlink providers directory: $PROVIDERS_DIR" >&2
    exit 1
fi
mkdir -p -m 700 "$PROVIDERS_DIR"
chmod 700 "$PROVIDERS_DIR"

TMP_FILE="$(mktemp "$PROVIDERS_DIR/.antigravity.json.tmp.XXXXXX")"
cleanup() {
    rm -f "$TMP_FILE"
}
trap cleanup EXIT

export AGY_APP_BUNDLE_ID AGY_MAX_ITEMS AGY_TTL_SECS

python3 - <<'PY' > "$TMP_FILE"
import datetime
import json
import os
import sys
import time
import urllib.request

addr = os.environ["ANTIGRAVITY_LS_ADDRESS"].strip()
csrf = os.environ["ANTIGRAVITY_CSRF_TOKEN"].strip()
bundle_id = os.environ.get("AGY_APP_BUNDLE_ID", "com.google.antigravity").strip() or "com.google.antigravity"
try:
    max_items = max(1, min(5000, int(os.environ.get("AGY_MAX_ITEMS", "500"))))
except ValueError:
    max_items = 500
try:
    ttl_secs = max(0, int(os.environ.get("AGY_TTL_SECS", "600")))
except ValueError:
    ttl_secs = 600

now = int(time.time())
endpoint = f"http://{addr}/product.v1.ConversationService/ListConversations"


def parse_rfc3339(ts_str: str) -> int:
    if not ts_str:
        return now
    try:
        dt = datetime.datetime.fromisoformat(ts_str.replace("Z", "+00:00"))
        return max(0, int(dt.timestamp()))
    except Exception:
        return now


def clean_line(text: str, limit: int) -> str:
    s = " ".join((text or "").split())
    if len(s) <= limit:
        return s
    return s[: max(0, limit - 1)].rstrip() + "…"


conversations = []
page_token = ""
for _ in range(10):
    if len(conversations) >= max_items:
        break
    body = {"pageSize": min(100, max_items - len(conversations)), "includeArchived": False}
    if page_token:
        body["pageToken"] = page_token
    req = urllib.request.Request(
        endpoint,
        data=json.dumps(body).encode("utf-8"),
        headers={
            "Content-Type": "application/json",
            "Connect-Protocol-Version": "1",
            "x-antigravity-csrf-token": csrf,
        },
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=5) as resp:
        data = json.loads(resp.read().decode("utf-8"))
    batch = data.get("conversations") or []
    conversations.extend(batch)
    page_token = (data.get("nextPageToken") or "").strip()
    if not page_token or not batch:
        break

items = []
seen = set()
for conv in conversations[:max_items]:
    cid = str(conv.get("id") or "").strip()
    if not cid or cid in seen:
        continue
    seen.add(cid)

    ann = conv.get("annotations") or {}
    meta = conv.get("metadata") or {}
    st = conv.get("state") or {}

    title_raw = str(ann.get("title") or "").strip()
    summary_raw = str(st.get("summary") or "").strip()
    title = clean_line(title_raw or summary_raw or f"Conversation {cid[:8]}", 180)
    summary_sub = clean_line(summary_raw, 180) if title_raw and summary_raw and summary_raw != title_raw else ""

    run_state = str(st.get("runState") or "RUN_STATE_IDLE")
    if run_state == "RUN_STATE_RUNNING":
        status, label, active = "active", "Running", True
    elif run_state == "RUN_STATE_CANCELLING":
        status, label, active = "active", "Cancelling", True
    else:
        status, label, active = "idle", "Idle", False

    tags = []
    for t in (ann.get("tags") or []) + (meta.get("tags") or []):
        t_clean = clean_line(str(t), 32)
        if t_clean and t_clean not in tags:
            tags.append(t_clean)

    sub_parts = ["Antigravity"]
    if ann.get("pinned"):
        sub_parts.append("Pinned")
    if tags:
        sub_parts.append(" ".join(f"#{t}" for t in tags[:4]))
    if summary_sub:
        sub_parts.append(summary_sub)

    updated_at = parse_rfc3339(str(st.get("updateTime") or meta.get("createTime") or ""))
    keywords = ["antigravity", "agy", "thread", "conversation", cid[:12]] + tags[:10]

    items.append({
        "id": f"conv:{cid}",
        "title": title,
        "subtitle": clean_line(" · ".join(sub_parts), 260),
        "keywords": keywords[:20],
        "badge": "Antigravity",
        "icon": {"bundle_id": bundle_id, "symbol": "sparkles"},
        "state": {
            "status": status,
            "label": label,
            "active": active,
            "updated_at": updated_at,
        },
        "action": {"type": "activate_app", "bundle_id": bundle_id},
        "copy_text": f"conversation://{cid}",
        "updated_at": updated_at,
    })

snapshot = {
    "protocol": "tachyonhub.provider/v1",
    "provider": {
        "id": "antigravity",
        "name": "Antigravity",
        "prefix": "agy",
        "bundle_id": bundle_id,
        "updated_at": now,
        "ttl_secs": ttl_secs,
    },
    "items": items,
}
json.dump(snapshot, sys.stdout, ensure_ascii=False, indent=2)
sys.stdout.write("\n")
PY

chmod 600 "$TMP_FILE"
mv -f "$TMP_FILE" "$OUT_FILE"
trap - EXIT
