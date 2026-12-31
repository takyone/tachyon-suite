# TachyonHub Activity Provider Protocol (`tachyonhub.provider/v1`)

TachyonHub unifies live macOS context—built-in adapters (open browser tabs, running app windows) and external tools (agent sessions, tasks, music players, editors, issue trackers)—into a single zero-CPU **Activity** stream.

External apps push compact JSON snapshots to `~/.config/tachyon-hub/providers/<provider-id>.json`. TachyonHub watches that directory with macOS `kqueue` (`EVFILT_VNODE`) so idle CPU stays at **0.0%** with zero polling.

> **Backwards compatibility:** TachyonHub's loader uses `"tachyonhub.provider/v1"` as the canonical protocol identifier and continues to accept legacy `"featherhub.provider/v1"` and `"feathercast.provider/v1"` snapshots seamlessly during transition.

---

## Capacity & Display Capping (Filter-First UX)

TachyonHub separates **in-memory filterable capacity** from **initial display density** so idle conversation/thread histories stay searchable without cluttering the default view:

| Limit | Value | Scope |
|---|---|---|
| Per-provider filterable cap | **5,000 items** | Per provider snapshot (sorted by urgency + recency before truncation) |
| Max snapshot file size | **8 MiB** | Per `.json` file |
| Max provider files | **64 files** | Directory scan cap |
| Initial / broad diversity cap | **6 items / provider** | Empty & broad queries (automatically relaxed when filtering by `app:<name>`, provider prefix, or strong text match) |

---

## Snapshot Location & Atomic Writes

Write snapshots to:

```text
~/.config/tachyon-hub/providers/<provider-id>.json
```

Requirements for producers:

1. Ensure `~/.config/tachyon-hub/providers` is a regular directory (not a symlink) owned by the current user (`chmod 700`).
2. Write to a hidden temp file in the **same directory** using `mktemp` (`O_CREAT|O_EXCL`; dotfiles are ignored by the loader), set permissions to `0600`, then atomically rename into place:
   ```sh
   dir="$HOME/.config/tachyon-hub/providers"
   mkdir -p -m 700 "$dir" && chmod 700 "$dir"
   tmp="$(mktemp "$dir/.my-tool.json.tmp.XXXXXX")"
   # write JSON to "$tmp"
   chmod 600 "$tmp"
   mv -f "$tmp" "$dir/my-tool.json"
   ```
3. TachyonHub's `kqueue` watcher coalesces rapid updates over a **120ms debounce window** before reloading.

---

## JSON Schema (`tachyonhub.provider/v1`)

```json
{
  "protocol": "tachyonhub.provider/v1",
  "provider": {
    "id": "agentmixer",
    "name": "AgentMixer",
    "prefix": "amx",
    "bundle_id": "com.apple.Terminal",
    "pid": 12345,
    "updated_at": 1750000000,
    "ttl_secs": 300
  },
  "items": [
    {
      "id": "ask:a1b2c3",
      "title": "Approve database migration plan",
      "subtitle": "Room: checkout-refactor · agent: claude",
      "keywords": ["ask", "approval", "checkout-refactor"],
      "badge": "AgentMixer",
      "icon": {
        "bundle_id": "com.apple.Terminal",
        "symbol": "bolt.circle.fill"
      },
      "state": {
        "status": "attention",
        "label": "Needs Input",
        "active": true,
        "updated_at": 1750000000
      },
      "action": {
        "type": "copy",
        "text": "amx room checkout-refactor"
      },
      "copy_text": "amx room checkout-refactor",
      "updated_at": 1750000000
    }
  ]
}
```

### `provider` Metadata

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | Yes | Unique provider identifier (`[A-Za-z0-9._-]`, max 64 chars, no leading `.` or `..`). |
| `name` | `string` | Yes | Human-readable display name (max 80 chars). |
| `prefix` | `string` | No | Short query prefix (e.g. `"amx"`, `"lin"`, `"sp"`, max 16 chars, lowercase `[a-z0-9_-]`). |
| `bundle_id` | `string` | No | Default macOS bundle ID used for item icons if an item omits `icon.bundle_id`. |
| `pid` | `integer` | No | Optional PID of the live daemon/app (`> 1`). Checked via `kill(pid, 0)`. |
| `updated_at` | `integer` | No | Snapshot timestamp in Unix seconds (falls back to file `mtime` if omitted or `0`). |
| `ttl_secs` | `integer` | No | Freshness TTL in seconds for `attention`/`active` liveness (default `300`; set `0` to disable staleness). |
| `expire_after_secs` | `integer` | No | Optional hard expiry in seconds (`0` = keep idle items searchable indefinitely; `> 0` drops all items past threshold). |

### `items[]` Fields

| Field | Type | Required | Limit / Notes |
|---|---|---|---|
| `id` | `string` | Yes | Unique within provider; TachyonHub namespaces it as `<provider.id>:<id>` (unless already prefixed) and truncates to **160 chars**. |
| `title` | `string` | Yes | Primary row title (single-line, truncated to **200 chars**). |
| `subtitle` | `string` | No | Secondary detail line (single-line, truncated to **300 chars**). |
| `keywords` | `string[]` | No | Search aliases (max **20 entries**, 64 chars each). |
| `badge` | `string` | No | Right-side pill badge (defaults to `provider.name`, max 48 chars). |
| `icon` | `object` | No | `{ "bundle_id"?, "symbol"?, "app_path"? }` (SF Symbol or macOS app icon). |
| `state` | `object` | No | `{ "status", "label"?, "active"?, "updated_at"? }` (defaults to `idle`). |
| `action` | `object` | Yes | Tagged action object executed on `↩` (see **Action Types** below). |
| `copy_text` | `string` | No | Optional quick-copy payload (max 4,096 chars). |
| `updated_at` | `integer` | No | Item timestamp in Unix seconds (defaults to `provider.updated_at`). |
| `agent_visibility` | `string` | No | AI agent privacy level: `"default"` (normal), `"hidden"` (visible in TachyonHub Launcher, omitted from MCP/IPC), or `"redacted"` (metadata visible to agents with title masked to `"[Private activity]"` and URL cleared). Built-in browser adapters automatically mark Incognito / Private windows as `"hidden"`, and window adapters mark password managers (`1Password`, `Bitwarden`, `Keychain Access`) as `"hidden"`. |

---

## State Semantics, Staleness & Query Ranking

### Status Values

| `status` | Priority Rank | Score Boost | Meaning |
|---|---:|---:|---|
| `attention` | `4` | `+240` | Needs user input now (pending ask, approval, alert, failure). |
| `active` | `3` | `+130` | Running right now (focused tab/window, active agent task, playing media). |
| `idle` | `2` | `+20` | Open or recently touched working context. |
| `done` | `1` | `-40` | Completed task or closed thread kept briefly for reference. |
| `archived` | `0` | `-120` | Hidden from empty home views unless explicitly filtered (`@archived`). |

### Stale & Expired Lifecycle

TachyonHub prevents crashed or forgotten tools from pinning fake `"Attention"` items forever:

1. **Dead PID detection**: If `provider.pid > 1` and `kill(pid, 0)` returns `ESRCH`, the provider is marked `stale: true`.
2. **TTL staleness**: If `ttl_secs > 0` and `now - updated_at > ttl_secs`, the provider/item is marked stale.
3. **Graceful downgrade**: Stale `attention` and `active` items are automatically downgraded to `idle` (`active: false`, `label: "Stale"`), while `idle` / `done` items stay searchable.
4. **Optional hard expiration**: If `expire_after_secs > 0` and `now - updated_at > expire_after_secs`, ephemeral items are dropped completely.

### Query Filter Syntax

Users can filter unified Activity results in TachyonHub using:

- **App filter + live autocomplete**:
  - Type `app:` or `app:gem` / `app:anti` to see live autocomplete suggestions (`Tab` or `↩` completes `"app:<slug> "`).
  - Filter by app: `app:gemini`, `app:antigravity`, `app:safari`, `app:agentmixer`.
- **State tokens**:
  - `@attention`, `@waiting`, `@needs_input` -> `attention`
  - `@active`, `@running`, `@live` -> `active`
  - `@idle`, `@open` -> `idle`
  - `@done` -> `done`
  - `@archived` -> `archived`
- **Provider prefix**:
  - Leading prefix token: `amx deploy`, `agy refactor`, `tab github`, `win terminal`, `<prefix> <query>`
  - Explicit colon syntax: `amx:deploy`, `p:amx deploy`, `provider:agentmixer deploy`
- **Combined**: `@waiting amx review`, `app:antigravity portfolio`, `tab @active pull request`

---

## Action Types & Security Boundaries

Every item specifies a tagged `action` (`"type"` in `snake_case`):

| `type` | Fields | Behavior |
|---|---|---|
| `url` | `url` | Validated by `validate_safe_url`, opened directly via `/usr/bin/open <url>` (no shell). |
| `activate_app` | `bundle_id` | Activates running app via `NSWorkspace` or `/usr/bin/open -b <bundle_id>`. |
| `focus_browser_tab` | `browser`, `window_index`, `tab_index` | Focuses a Safari, Chrome, Brave, or Arc tab. |
| `focus_app_window` | `pid`, `window_index`, `app_name`, `bundle_id` | Raises the window via Accessibility (`AXRaise`) and activates the app. |
| `copy` | `text` | Copies `text` to the macOS general pasteboard. |
| `exec` | `cmd` (`string[]`) | **Blocked by default.** Executes `cmd[0]` directly with `cmd[1..]` (**never** `/bin/sh -c`) only if `provider.id` is explicitly listed in `allowed_exec_providers`. |

### Security Invariants

1. **Filesystem hardening**:
   - Uses `symlink_metadata` + `O_NOFOLLOW` + post-open `fstat` verification.
   - Rejects symlinks, directories/FIFOs/sockets, files larger than 8 MiB, files not owned by `geteuid()`, and world-writable files (`mode & 0o002 != 0`).
2. **URL scheme validation**:
   - Allows `http`, `https`, `x-apple.systempreferences`, and custom app deep-link schemes matching `[a-z][a-z0-9+.-]*`.
   - Strictly blocks: `file`, `javascript`, `data`, `vbscript`, `smb`, `cifs`, `afp`, `nfs`, `webdav`, `webdavs`, `ftp`, `ftps`, `sftp`, `applescript`, `scripteditor`, `automator`, `shortcuts`, `x-man-page`, `ssh`, `telnet`, `vnc`, `rdp`, `shell`, `sh`, `bash`, `zsh`, `osascript`, `itms-services`, `blob`, `about`.
   - Rejects all ASCII control characters, newlines, and missing `http(s)` hosts.
3. **Opt-in `exec` boundary**:
   - External `exec` actions fail closed unless the user explicitly adds the provider ID to `~/.config/tachyon-hub/config.json`:
     ```json
     {
       "allowed_exec_providers": ["my-trusted-provider"]
     }
     ```
   - Arguments are passed directly as an `argv` array; TachyonHub never invokes a shell interpreter.

---

## Adding a Provider or Built-In Adapter

### 1. External Push Provider (Any Language)

Write a small script or hook in your app that atomically writes `~/.config/tachyon-hub/providers/<id>.json`:

```sh
#!/usr/bin/env sh
set -eu
dir="$HOME/.config/tachyon-hub/providers"
mkdir -p -m 700 "$dir" && chmod 700 "$dir"
tmp="$(mktemp "$dir/.demo.json.tmp.XXXXXX")"
now="$(date +%s)"

cat > "$tmp" <<EOF
{
  "protocol": "tachyonhub.provider/v1",
  "provider": {
    "id": "demo",
    "name": "Demo Tool",
    "prefix": "demo",
    "updated_at": $now,
    "ttl_secs": 300
  },
  "items": [
    {
      "id": "deploy-1",
      "title": "Staging deploy awaiting confirmation",
      "subtitle": "release/v1.2",
      "state": { "status": "attention", "label": "Needs Approval", "active": true },
      "action": { "type": "url", "url": "https://example.com/deploys/1" }
    }
  ]
}
EOF

chmod 600 "$tmp"
mv -f "$tmp" "$dir/demo.json"
```

See [`apps/tachyon-hub/examples/providers/agentmixer-sync.sh`](../apps/tachyon-hub/examples/providers/agentmixer-sync.sh) and [`apps/tachyon-hub/examples/providers/antigravity-sync.sh`](../apps/tachyon-hub/examples/providers/antigravity-sync.sh) for complete push adapters.

You can run a sync script from an app hook, a `launchd` `WatchPaths` agent (zero polling), or on demand.

### 2. Built-In Rust Adapter

Built-in adapters convert live macOS state directly into `Vec<ActivityItem>` in `src/provider.rs`:

- `browser_tabs_to_activities(&[BrowserTab]) -> Vec<ActivityItem>` (`provider_id = "browser-tabs"`, `prefix = "tab"`)
- `app_windows_to_activities(&[AppWindowEntry]) -> Vec<ActivityItem>` (`provider_id = "app-windows"`, `prefix = "win"`)

To add a new built-in adapter, produce `ActivityItem` entries with a unique `provider_id`, short `provider_prefix`, accurate `ActivityStatus`, and a matching `ActivityAction`, then summarize them with `summarize_provider_items(...)`.
