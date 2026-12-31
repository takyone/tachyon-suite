#!/usr/bin/env bash
# Sync AgentMixer live working set (pending asks, running tasks, active rooms,
# and recent threads) into a TachyonHub Activity Provider v1 snapshot.
#
# Output: "$HOME/.config/tachyon-hub/providers/agentmixer.json" (mode 0600)
# Usage:
#   ./examples/providers/agentmixer-sync.sh
# Optional environment variables:
#   AMX_HOME            Override AgentMixer state dir (default: "$HOME/.agentmixer")
#   AMX_APP_BUNDLE_ID   Optional macOS bundle ID to activate on Enter instead of copy
#   AMX_TTL_SECS        Snapshot TTL in seconds (default: 600)

set -euo pipefail
umask 077

AMX_HOME="${AMX_HOME:-$HOME/.agentmixer}"
AMX_DB="$AMX_HOME/host/amx.db"
AMX_THREADS_DIR="$AMX_HOME/threads"
PROVIDERS_DIR="$HOME/.config/tachyon-hub/providers"
OUT_FILE="$PROVIDERS_DIR/agentmixer.json"
TTL_SECS="${AMX_TTL_SECS:-600}"
AMX_APP_BUNDLE_ID="${AMX_APP_BUNDLE_ID:-}"

if [ -L "$PROVIDERS_DIR" ]; then
    echo "Refusing symlink providers directory: $PROVIDERS_DIR" >&2
    exit 1
fi
mkdir -p -m 700 "$PROVIDERS_DIR"
chmod 700 "$PROVIDERS_DIR"
TMP_FILE="$(mktemp "$PROVIDERS_DIR/.agentmixer.json.tmp.XXXXXX")"
cleanup() {
    rm -f "$TMP_FILE"
}
trap cleanup EXIT

ASKS_JSON="[]"
TASKS_JSON="[]"
ROOMS_JSON="[]"

if [ -f "$AMX_DB" ] && [ -x /usr/bin/sqlite3 ]; then
    ASKS_JSON="$(
        /usr/bin/sqlite3 -init /dev/null -readonly -json "$AMX_DB" \
            "SELECT a.id, a.room_id, COALESCE(r.name, a.room_id) AS room_name,
                    a.agent, a.question, a.status, a.created_at
             FROM asks a
             LEFT JOIN rooms r ON r.id = a.room_id
             WHERE a.status != 'answered'
             ORDER BY a.created_at DESC
             LIMIT 100;" 2>/dev/null || echo "[]"
    )"
    [ -n "$ASKS_JSON" ] || ASKS_JSON="[]"

    TASKS_JSON="$(
        /usr/bin/sqlite3 -init /dev/null -readonly -json "$AMX_DB" \
            "SELECT t.id, t.room_id, COALESCE(r.name, t.room_id) AS room_name,
                    t.agent, t.model, COALESCE(t.title, '') AS title,
                    t.brief, t.cwd, t.status,
                    COALESCE(t.started_at, t.created_at) AS ts
             FROM tasks t
             LEFT JOIN rooms r ON r.id = t.room_id
             WHERE t.status IN ('running', 'in_progress', 'queued', 'pending')
             ORDER BY ts DESC
             LIMIT 100;" 2>/dev/null || echo "[]"
    )"
    [ -n "$TASKS_JSON" ] || TASKS_JSON="[]"

    ROOMS_JSON="$(
        /usr/bin/sqlite3 -init /dev/null -readonly -json "$AMX_DB" \
            "SELECT id, name, cwd, COALESCE(goal, '') AS goal,
                    lifecycle_state, created_at, closed_at
             FROM rooms
             WHERE lifecycle_state = 'active' AND closed_at IS NULL
             ORDER BY created_at DESC
             LIMIT 200;" 2>/dev/null || echo "[]"
    )"
    [ -n "$ROOMS_JSON" ] || ROOMS_JSON="[]"
fi

export ASKS_JSON TASKS_JSON ROOMS_JSON AMX_THREADS_DIR TTL_SECS AMX_APP_BUNDLE_ID

python3 - <<'PY' > "$TMP_FILE"
import glob
import json
import os
import time

MAX_ITEMS = 500
now = int(time.time())


def norm_ts(val) -> int:
    try:
        ts = int(val or 0)
    except (TypeError, ValueError):
        return now
    if ts <= 0:
        return now
    if ts >= 1_000_000_000_000:
        ts //= 1000
    return ts


def clean_line(text: str, limit: int) -> str:
    s = " ".join((text or "").split())
    if len(s) <= limit:
        return s
    return s[: max(0, limit - 1)].rstrip() + "…"


def parse_json_env(name: str):
    raw = os.environ.get(name, "[]").strip()
    if not raw:
        return []
    try:
        data = json.loads(raw)
        return data if isinstance(data, list) else []
    except Exception:
        return []


def make_action(copy_cmd: str, bundle_id: str):
    if bundle_id:
        return {"type": "activate_app", "bundle_id": bundle_id}
    return {"type": "copy", "text": copy_cmd}


bundle_id = os.environ.get("AMX_APP_BUNDLE_ID", "").strip()
try:
    ttl_secs = max(0, int(os.environ.get("TTL_SECS", "600")))
except ValueError:
    ttl_secs = 600

asks = parse_json_env("ASKS_JSON")
tasks = parse_json_env("TASKS_JSON")
rooms = parse_json_env("ROOMS_JSON")

items = []
seen_rooms = set()
seen_ids = set()


def add_item(item: dict):
    item_id = item["id"]
    if item_id in seen_ids:
        return
    seen_ids.add(item_id)
    items.append(item)


# 1. Pending asks -> attention (highest priority)
for row in asks:
    ask_id = str(row.get("id") or "").strip()
    room_id = str(row.get("room_id") or "").strip()
    room_name = clean_line(str(row.get("room_name") or room_id or "room"), 60)
    agent = clean_line(str(row.get("agent") or "agent"), 24)
    question = clean_line(str(row.get("question") or "Pending question"), 160)
    ts = norm_ts(row.get("created_at"))
    if not ask_id:
        continue
    copy_cmd = f"amx room {room_id}" if room_id else f"amx ask {ask_id}"
    add_item(
        {
            "id": f"ask:{ask_id}",
            "title": question,
            "subtitle": f"Ask from {agent} · {room_name}",
            "keywords": ["amx", "agentmixer", "ask", "waiting", agent, room_name, room_id],
            "badge": "AgentMixer",
            "icon": {
                "bundle_id": bundle_id or None,
                "symbol": "questionmark.circle.fill",
            },
            "state": {
                "status": "attention",
                "label": "Needs Input",
                "active": True,
                "updated_at": ts,
            },
            "action": make_action(copy_cmd, bundle_id),
            "copy_text": copy_cmd,
            "updated_at": ts,
        }
    )

# 2. Running tasks -> active
for row in tasks:
    task_id = str(row.get("id") or "").strip()
    room_id = str(row.get("room_id") or "").strip()
    room_name = clean_line(str(row.get("room_name") or room_id or "room"), 60)
    agent = clean_line(str(row.get("agent") or "worker"), 24)
    model = clean_line(str(row.get("model") or ""), 32)
    title_raw = str(row.get("title") or "").strip() or str(row.get("brief") or "").strip()
    title = clean_line(title_raw or f"{agent} task", 160)
    cwd_base = os.path.basename(str(row.get("cwd") or "").rstrip("/"))
    ts = norm_ts(row.get("ts"))
    if not task_id:
        continue
    if room_id:
        seen_rooms.add(room_id)
    sub_parts = [p for p in [agent, model, room_name, cwd_base] if p]
    copy_cmd = f"amx room {room_id}" if room_id else f"amx task {task_id}"
    add_item(
        {
            "id": f"task:{task_id}",
            "title": title,
            "subtitle": clean_line(" · ".join(sub_parts), 240),
            "keywords": [k for k in ["amx", "agentmixer", "task", "running", agent, room_name, cwd_base] if k],
            "badge": "AgentMixer",
            "icon": {
                "bundle_id": bundle_id or None,
                "symbol": "bolt.circle.fill",
            },
            "state": {
                "status": "active",
                "label": "Running",
                "active": True,
                "updated_at": ts,
            },
            "action": make_action(copy_cmd, bundle_id),
            "copy_text": copy_cmd,
            "updated_at": ts,
        }
    )

# 3. Active rooms -> active
for row in rooms:
    room_id = str(row.get("id") or "").strip()
    if not room_id or room_id in seen_rooms:
        continue
    seen_rooms.add(room_id)
    name = clean_line(str(row.get("name") or room_id), 120)
    goal = clean_line(str(row.get("goal") or ""), 160)
    cwd_base = os.path.basename(str(row.get("cwd") or "").rstrip("/"))
    ts = norm_ts(row.get("created_at"))
    sub_parts = [p for p in [cwd_base, goal] if p]
    copy_cmd = f"amx room {room_id}"
    add_item(
        {
            "id": f"room:{room_id}",
            "title": name,
            "subtitle": clean_line(" · ".join(sub_parts) if sub_parts else "Active room", 240),
            "keywords": [k for k in ["amx", "agentmixer", "room", "active", name, cwd_base, room_id] if k],
            "badge": "AgentMixer",
            "icon": {
                "bundle_id": bundle_id or None,
                "symbol": "bubble.left.and.bubble.right.fill",
            },
            "state": {
                "status": "active",
                "label": "Active Room",
                "active": True,
                "updated_at": ts,
            },
            "action": make_action(copy_cmd, bundle_id),
            "copy_text": copy_cmd,
            "updated_at": ts,
        }
    )

# 4. Recent threads from $HOME/.agentmixer/threads/*/thread.json -> idle
threads_dir = os.environ.get("AMX_THREADS_DIR", "")
thread_entries = []
if threads_dir and os.path.isdir(threads_dir):
    for path in glob.glob(os.path.join(threads_dir, "*", "thread.json")):
        try:
            if os.path.islink(path):
                continue
            with open(path, "r", encoding="utf-8") as f:
                data = json.load(f)
            room_id = str(data.get("roomId") or os.path.basename(os.path.dirname(path))).strip()
            name = clean_line(str(data.get("name") or room_id), 120)
            ts = norm_ts(data.get("lastWriteAt") or data.get("createdAt"))
            segs = data.get("segments")
            seg_count = len(segs) if isinstance(segs, list) else 0
            thread_entries.append((ts, room_id, name, seg_count))
        except Exception:
            continue

thread_entries.sort(key=lambda x: x[0], reverse=True)
for ts, room_id, name, seg_count in thread_entries:
    if not room_id or room_id in seen_rooms:
        continue
    seen_rooms.add(room_id)
    copy_cmd = f"amx room {room_id}"
    seg_word = "segment" if seg_count == 1 else "segments"
    sub = f"Thread {room_id}" + (f" · {seg_count} {seg_word}" if seg_count else "")
    add_item(
        {
            "id": f"thread:{room_id}",
            "title": name,
            "subtitle": clean_line(sub, 240),
            "keywords": [k for k in ["amx", "agentmixer", "thread", name, room_id] if k],
            "badge": "AgentMixer",
            "icon": {
                "bundle_id": bundle_id or None,
                "symbol": "text.bubble",
            },
            "state": {
                "status": "idle",
                "label": "Recent Thread",
                "active": False,
                "updated_at": ts,
            },
            "action": make_action(copy_cmd, bundle_id),
            "copy_text": copy_cmd,
            "updated_at": ts,
        }
    )

priority = {"attention": 3, "active": 2, "idle": 1, "done": 0}
items.sort(
    key=lambda it: (priority.get(it["state"]["status"], 0), it.get("updated_at", 0)),
    reverse=True,
)
items = items[:MAX_ITEMS]

snapshot = {
    "protocol": "tachyonhub.provider/v1",
    "provider": {
        "id": "agentmixer",
        "name": "AgentMixer",
        "prefix": "amx",
        "bundle_id": bundle_id or None,
        "updated_at": now,
        "ttl_secs": ttl_secs,
    },
    "items": items,
}

json.dump(snapshot, fp=__import__("sys").stdout, ensure_ascii=False, indent=2)
print()
PY

chmod 600 "$TMP_FILE"
mv -f "$TMP_FILE" "$OUT_FILE"
