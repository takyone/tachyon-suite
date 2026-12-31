# Tachyon Suite — Declarative Config Directory Protocol

Install any Tachyon Suite app standalone via Homebrew (`brew install --cask tachyon-hub`, etc.), then customize your environment declaratively by placing version-controlled JSON files inside the canonical config directories.

This layout works cleanly with `chezmoi`, GNU Stow, Nix/home-manager, plain dotfiles repositories, or AI coding agents (`tyhub config init` + `tyhub config validate`).

---

## Canonical Directory Map

Run `tyhub config paths` (or `tyhub config paths --json`) at any time to inspect the active paths on your Mac:

```text
~/.config/
├── tachyon/
│   └── language.json             # Shared suite language ("system" | "en" | "ja", 0600)
└── tachyon-hub/
    ├── config.json               # Hotkeys, privacy filters, opt-in capabilities (0600)
    ├── jobs.json                 # GUI-managed services (0600)
    ├── services.d/               # Drop-in declarative services (*.json, never clobbered by GUI)
    │   ├── 10-dev-servers.json
    │   └── 20-mcp-servers.json
    ├── providers/                # Drop-in Activity provider snapshots (tachyonhub.provider/v1)
    │   └── my-agent.json
    ├── gateway-policy.json       # Base IAM ACL policy (tachyonhub.gateway.policy/v1)
    └── policies.d/               # Drop-in IAM ACL fragments (*.json, fail-closed merge)
        └── 10-claude-code.json

~/Library/Application Support/
├── TachyonHub/                   # Local IPC socket (ipc.sock, 0600), job logs, inbox
├── TachyonNotch/                 # power.json, shelf.json
├── TachyonBar/                   # config.json, controlcenter.bookmark, pre-write backup plist
└── TachyonMixer/                 # config.json (per-app volume preferences)
```

Initialize all `0700` drop-in directories and copy the local JSON Schemas for editor autocomplete in one command:

```bash
tyhub config init
tyhub config validate
```

---

## 1. Services Drop-ins (`~/.config/tachyon-hub/services.d/*.json`)

- **Protocol**: `tachyonhub.service/v1` (JSON Schema: [`schemas/service.schema.json`](../schemas/service.schema.json))
- **Examples**: [`apps/tachyon-hub/examples/services.d/`](../apps/tachyon-hub/examples/services.d/)
- **Loading & precedence**:
  - Regular, non-symlink `*.json` files (`<= 512 KiB`) are loaded in lexicographical filename order (`10-*.json`, `20-*.json`, ...).
  - Each file may define either a single service object or a bundle (`{ "schemaVersion": "tachyonhub.service/v1", "services": [ ... ] }`).
  - Drop-in entries merge on top of `jobs.json` by `id`. Saving changes from the GUI keeps unmodified drop-in services out of `jobs.json` so dotfile-managed definitions stay cleanly separated.
- **Security boundaries**:
  - Symlinks and dotfiles (`.hidden.json`) are skipped.
  - All HTTP health probes and `loopback_http` MCP endpoints are confined to loopback (`127.0.0.1` / `localhost` / `[::1]`).
  - Secret environment variables stay in macOS Keychain rather than plaintext JSON.

---

## 2. Activity Provider Snapshots (`~/.config/tachyon-hub/providers/*.json`)

- **Protocol**: `tachyonhub.provider/v1` (JSON Schema: [`schemas/provider.schema.json`](../schemas/provider.schema.json))
- **Full specification**: [`docs/PROVIDER_PROTOCOL.md`](PROVIDER_PROTOCOL.md)
- Any external tool, cron script, or agent can atomically write `<provider>.json` into `~/.config/tachyon-hub/providers/` to surface live sessions in `TachyonHub → Context / Activity` and `tyhub activity list`.
- Items carrying `"agent_visibility": "hidden"` or `"redacted"` are filtered automatically before responses reach AI agents over MCP/IPC.

---

## 3. Gateway IAM Policy Drop-ins (`~/.config/tachyon-hub/policies.d/*.json`)

- **Protocol**: `tachyonhub.gateway.policy/v1` (generate schema with `tyhub gateway policy schema --write`)
- Regular, non-symlink `*.json` files in `policies.d/` are merged lexicographically onto `gateway-policy.json` using **fail-closed composition**:
  - Default effect always remains `deny`.
  - Explicit `deny` rules accumulate across files and always override `allow` rules.
  - Setting `"enabled": false` for a client in any fragment disables that client across the merged policy.

---

## 4. Validating Everything in Dotfiles CI or Pre-Reload

```bash
# Validate config.json, jobs.json, services.d/*.json, providers/*.json, gateway-policy.json & policies.d/*.json
tyhub config validate

# Machine-readable JSON validation report for scripts or AI agents
tyhub config validate --json
```
