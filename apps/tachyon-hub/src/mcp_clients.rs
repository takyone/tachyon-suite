//! Pure, zero-new-dependency local MCP client detection, snippet generation, and safe
//! 1-click install/remove engine for TachyonHub's stdio MCP server on macOS.
//!
//! Supported clients:
//! - Antigravity (`~/.gemini/config/mcp_config.json`)
//! - Claude Code (`~/.claude.json`)
//! - Codex (`~/.codex/config.toml` — surgical line-based TOML editing)
//! - Claude Desktop (`~/Library/Application Support/Claude/claude_desktop_config.json`)
//! - Cursor (`~/.cursor/mcp.json`)
//! - Generic (universal JSON / TOML / stdio command instructions)
//!
//! Security guarantees:
//! - Zero `unsafe` code, zero network calls, zero extra crate dependencies (`std` + `serde_json`).
//! - Resolves `$HOME/.local/bin/tyhub` to an absolute path (never `~` inside JSON/TOML).
//! - Refuses symlinks on the target config file, its parent/ancestor directory, and its backup file.
//! - Creates `<file>.tachyonhub.bak` before modifying any existing config file.
//! - Writes atomically via a `0600` sibling temporary file + `fs::rename`.
//! - Never blindly overwrites malformed JSON.

#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};

const MCP_SERVER_KEY: &str = "tachyon-hub";
const MCP_SERVER_ARG: &str = "--mcp";
const CLAUDE_CODE_CLI_COMMAND: &str =
    "claude mcp add --scope user tachyon-hub -- ~/.local/bin/tyhub --mcp";
const MAX_CONFIG_BYTES: u64 = 32 * 1024 * 1024;

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpClientKind {
    Antigravity,
    ClaudeCode,
    Codex,
    ClaudeDesktop,
    Cursor,
    Generic,
}

impl McpClientKind {
    pub fn all() -> &'static [McpClientKind] {
        &[
            McpClientKind::Antigravity,
            McpClientKind::ClaudeCode,
            McpClientKind::Codex,
            McpClientKind::ClaudeDesktop,
            McpClientKind::Cursor,
            McpClientKind::Generic,
        ]
    }

    pub fn display_name(self) -> &'static str {
        match self {
            McpClientKind::Antigravity => "Antigravity",
            McpClientKind::ClaudeCode => "Claude Code",
            McpClientKind::Codex => "Codex",
            McpClientKind::ClaudeDesktop => "Claude Desktop",
            McpClientKind::Cursor => "Cursor",
            McpClientKind::Generic => "Generic",
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpClientStatus {
    pub kind: McpClientKind,
    pub display_name: String,
    pub config_path: Option<PathBuf>,
    pub config_exists: bool,
    pub connected: bool,
    pub supports_auto_install: bool,
    pub snippet: String,
    pub instructions: String,
    pub cli_command: Option<String>,
}

/// Resolve the absolute path to TachyonHub's installed CLI/MCP binary (`$HOME/.local/bin/tyhub`).
/// Never returns a `~`-relative path because many MCP clients do not perform tilde expansion.
pub fn featherhub_binary_path() -> String {
    if let Some(home) = home_dir() {
        return home
            .join(".local")
            .join("bin")
            .join("tyhub")
            .to_string_lossy()
            .into_owned();
    }
    "/usr/local/bin/tyhub".to_string()
}

/// Inspect a specific macOS MCP client's config presence, connection status, and setup instructions.
pub fn inspect_client(kind: McpClientKind) -> McpClientStatus {
    let bin = featherhub_binary_path();
    let config_path = client_config_path(kind);

    let config_exists = config_path.as_deref().is_some_and(|path| {
        validate_parent_dir(path, false).is_ok()
            && fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
    });

    let connected = match (kind, config_path.as_deref()) {
        (McpClientKind::Generic, _) | (_, None) => false,
        (McpClientKind::Codex, Some(path)) => inspect_toml_mcp(path).unwrap_or(false),
        (
            McpClientKind::Antigravity
            | McpClientKind::ClaudeCode
            | McpClientKind::ClaudeDesktop
            | McpClientKind::Cursor,
            Some(path),
        ) => inspect_json_mcp(path).unwrap_or(false),
    };

    let supports_auto_install = kind != McpClientKind::Generic && config_path.is_some();
    let snippet = build_snippet(kind, &bin);
    let instructions = build_instructions(kind);
    let cli_command = match kind {
        McpClientKind::ClaudeCode => Some(CLAUDE_CODE_CLI_COMMAND.to_string()),
        _ => None,
    };

    McpClientStatus {
        kind,
        display_name: kind.display_name().to_string(),
        config_path,
        config_exists,
        connected,
        supports_auto_install,
        snippet,
        instructions,
        cli_command,
    }
}

/// Safely register FeatherHub's local stdio MCP server in the given client's config file.
pub fn install_client(kind: McpClientKind) -> Result<String, String> {
    if kind == McpClientKind::Generic {
        return Err(
            "Generic MCP clients do not support automatic installation. Copy the configuration snippet into your agent's MCP config."
                .to_string(),
        );
    }

    let path = client_config_path(kind)
        .ok_or_else(|| "Could not determine user $HOME directory for config path".to_string())?;
    let bin = featherhub_binary_path();

    match kind {
        McpClientKind::Codex => upsert_toml_mcp(&path, &bin),
        McpClientKind::Antigravity
        | McpClientKind::ClaudeCode
        | McpClientKind::ClaudeDesktop
        | McpClientKind::Cursor => upsert_json_mcp(&path, &bin),
        McpClientKind::Generic => unreachable!(),
    }
}

/// Safely remove FeatherHub's local stdio MCP server entry from the given client's config file.
pub fn remove_client(kind: McpClientKind) -> Result<String, String> {
    if kind == McpClientKind::Generic {
        return Err(
            "Generic MCP clients do not support automatic removal. Remove the 'tachyon-hub' entry from your agent's MCP config manually."
                .to_string(),
        );
    }

    let path = client_config_path(kind)
        .ok_or_else(|| "Could not determine user $HOME directory for config path".to_string())?;

    match kind {
        McpClientKind::Codex => remove_toml_mcp(&path),
        McpClientKind::Antigravity
        | McpClientKind::ClaudeCode
        | McpClientKind::ClaudeDesktop
        | McpClientKind::Cursor => remove_json_mcp(&path),
        McpClientKind::Generic => unreachable!(),
    }
}

// ============================================================================
// Path-explicit JSON & TOML MCP helpers (directly testable without $HOME)
// ============================================================================

/// Inspect a JSON MCP configuration file (`mcpServers.featherhub`).
/// Refuses symlinks on the file or its parent/ancestor directory.
pub fn inspect_json_mcp(path: &Path) -> Result<bool, String> {
    if !validate_parent_dir(path, false)? {
        return Ok(false);
    }
    let Some(content) = read_regular_file_no_symlink(path)? else {
        return Ok(false);
    };
    if content.trim().is_empty() {
        return Ok(false);
    }
    let root: Value = serde_json::from_str(&content).map_err(|e| {
        format!(
            "Existing JSON config at {} could not be parsed: {e}",
            path.display()
        )
    })?;
    let Some(root_obj) = root.as_object() else {
        return Err(format!(
            "Existing JSON config at {} must be a JSON object",
            path.display()
        ));
    };
    let Some(servers) = root_obj.get("mcpServers") else {
        return Ok(false);
    };
    let Some(servers_obj) = servers.as_object() else {
        return Err(format!(
            "Existing \"mcpServers\" field in {} is not a JSON object",
            path.display()
        ));
    };
    let connected = servers_obj
        .get(MCP_SERVER_KEY)
        .and_then(Value::as_object)
        .and_then(|entry| entry.get("command"))
        .and_then(Value::as_str)
        .is_some_and(|cmd| !cmd.trim().is_empty());
    Ok(connected)
}

/// Insert or update `mcpServers.featherhub` in a JSON MCP config file.
/// Creates a `.featherhub.bak` backup before modifying an existing file, writes atomically
/// via a `0600` sibling temp file, and refuses malformed JSON or symlinks.
pub fn upsert_json_mcp(path: &Path, binary_path: &str) -> Result<String, String> {
    validate_binary_path(binary_path)?;
    validate_parent_dir(path, true)?;

    let existing = read_regular_file_no_symlink(path)?;
    let existed = existing.is_some();

    let mut root_obj = match existing.as_deref() {
        Some(raw) if raw.trim().is_empty() => Map::new(),
        Some(raw) => {
            let parsed: Value = serde_json::from_str(raw).map_err(|e| {
                format!(
                    "Existing JSON config at {} could not be parsed ({e}). Refusing to overwrite so your config is not lost.",
                    path.display()
                )
            })?;
            match parsed {
                Value::Object(map) => map,
                _ => {
                    return Err(format!(
                        "Existing JSON config at {} is not a top-level JSON object. Refusing to overwrite.",
                        path.display()
                    ));
                }
            }
        }
        None => Map::new(),
    };

    let servers_val = root_obj
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(servers_obj) = servers_val.as_object_mut() else {
        return Err(format!(
            "Existing \"mcpServers\" field in {} is not a JSON object. Refusing to overwrite.",
            path.display()
        ));
    };

    servers_obj.insert(
        MCP_SERVER_KEY.to_string(),
        json!({
            "command": binary_path,
            "args": [MCP_SERVER_ARG],
        }),
    );

    let mut serialized = serde_json::to_string_pretty(&Value::Object(root_obj))
        .map_err(|e| format!("Failed to serialize JSON config: {e}"))?;
    serialized.push('\n');

    let backup_note = if let Some(ref original) = existing {
        let bak = write_backup_no_symlink(path, original.as_bytes())?;
        format!(" (backup saved to {})", bak.display())
    } else {
        String::new()
    };

    atomic_write_file(path, serialized.as_bytes())?;

    let verb = if existed { "Updated" } else { "Installed" };
    Ok(format!(
        "{verb} TachyonHub MCP server in {}{backup_note}",
        path.display()
    ))
}

/// Remove `mcpServers.featherhub` from a JSON MCP config file while preserving all other
/// servers and top-level fields. Creates a `.featherhub.bak` backup before modifying.
pub fn remove_json_mcp(path: &Path) -> Result<String, String> {
    if !validate_parent_dir(path, false)? {
        return Ok(format!(
            "TachyonHub MCP server is not configured (no file at {}).",
            path.display()
        ));
    }

    let Some(existing) = read_regular_file_no_symlink(path)? else {
        return Ok(format!(
            "TachyonHub MCP server is not configured (no file at {}).",
            path.display()
        ));
    };
    if existing.trim().is_empty() {
        return Ok(format!(
            "TachyonHub MCP server is not configured (empty file at {}).",
            path.display()
        ));
    }

    let parsed: Value = serde_json::from_str(&existing).map_err(|e| {
        format!(
            "Existing JSON config at {} could not be parsed ({e}). Refusing to modify so your config is not lost.",
            path.display()
        )
    })?;
    let mut root_obj = match parsed {
        Value::Object(map) => map,
        _ => {
            return Err(format!(
                "Existing JSON config at {} is not a top-level JSON object. Refusing to modify.",
                path.display()
            ));
        }
    };

    let removed = match root_obj.get_mut("mcpServers") {
        None => false,
        Some(Value::Object(servers_obj)) => servers_obj.remove(MCP_SERVER_KEY).is_some(),
        Some(_) => {
            return Err(format!(
                "Existing \"mcpServers\" field in {} is not a JSON object. Refusing to modify.",
                path.display()
            ));
        }
    };

    if !removed {
        return Ok(format!(
            "TachyonHub MCP server was not present in {}.",
            path.display()
        ));
    }

    let mut serialized = serde_json::to_string_pretty(&Value::Object(root_obj))
        .map_err(|e| format!("Failed to serialize JSON config: {e}"))?;
    serialized.push('\n');

    let bak = write_backup_no_symlink(path, existing.as_bytes())?;
    atomic_write_file(path, serialized.as_bytes())?;

    Ok(format!(
        "Removed TachyonHub MCP server from {} (backup saved to {})",
        path.display(),
        bak.display()
    ))
}

/// Inspect a TOML MCP configuration file (e.g. `~/.codex/config.toml`) for
/// `[mcp_servers.featherhub]` or `[mcp_servers."featherhub"]`.
pub fn inspect_toml_mcp(path: &Path) -> Result<bool, String> {
    if !validate_parent_dir(path, false)? {
        return Ok(false);
    }
    let Some(content) = read_regular_file_no_symlink(path)? else {
        return Ok(false);
    };
    Ok(toml_contains_featherhub(&content))
}

/// Surgically insert or replace `[mcp_servers.featherhub]` in a TOML config file while
/// preserving 100% of existing comments, formatting, and sibling sections.
pub fn upsert_toml_mcp(path: &Path, binary_path: &str) -> Result<String, String> {
    validate_binary_path(binary_path)?;
    validate_parent_dir(path, true)?;

    let existing = read_regular_file_no_symlink(path)?;
    let existed = existing.is_some();

    let updated = match existing.as_deref() {
        Some(raw) => toml_upsert_content(raw, binary_path),
        None => render_toml_section(binary_path, "\n"),
    };

    let backup_note = if let Some(ref original) = existing {
        let bak = write_backup_no_symlink(path, original.as_bytes())?;
        format!(" (backup saved to {})", bak.display())
    } else {
        String::new()
    };

    atomic_write_file(path, updated.as_bytes())?;

    let verb = if existed { "Updated" } else { "Installed" };
    Ok(format!(
        "{verb} TachyonHub MCP server in {}{backup_note}",
        path.display()
    ))
}

/// Surgically remove `[mcp_servers.featherhub]` and any `[mcp_servers.featherhub.*]`
/// subsections from a TOML config file while preserving everything else verbatim.
pub fn remove_toml_mcp(path: &Path) -> Result<String, String> {
    if !validate_parent_dir(path, false)? {
        return Ok(format!(
            "TachyonHub MCP server is not configured (no file at {}).",
            path.display()
        ));
    }

    let Some(existing) = read_regular_file_no_symlink(path)? else {
        return Ok(format!(
            "TachyonHub MCP server is not configured (no file at {}).",
            path.display()
        ));
    };
    if existing.trim().is_empty() {
        return Ok(format!(
            "TachyonHub MCP server is not configured (empty file at {}).",
            path.display()
        ));
    }

    let (updated, removed) = toml_remove_content(&existing);
    if !removed {
        return Ok(format!(
            "TachyonHub MCP server was not present in {}.",
            path.display()
        ));
    }

    let bak = write_backup_no_symlink(path, existing.as_bytes())?;
    atomic_write_file(path, updated.as_bytes())?;

    Ok(format!(
        "Removed TachyonHub MCP server from {} (backup saved to {})",
        path.display(),
        bak.display()
    ))
}

// ============================================================================
// Client paths, snippets, and instructions
// ============================================================================

fn home_dir() -> Option<PathBuf> {
    let raw = env::var_os("HOME")?;
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        Some(path)
    } else {
        None
    }
}

fn client_config_path_for_home(kind: McpClientKind, home: &Path) -> Option<PathBuf> {
    match kind {
        McpClientKind::Antigravity => Some(home.join(".gemini").join("config").join("mcp_config.json")),
        McpClientKind::ClaudeCode => Some(home.join(".claude.json")),
        McpClientKind::Codex => Some(home.join(".codex").join("config.toml")),
        McpClientKind::ClaudeDesktop => Some(
            home.join("Library")
                .join("Application Support")
                .join("Claude")
                .join("claude_desktop_config.json"),
        ),
        McpClientKind::Cursor => Some(home.join(".cursor").join("mcp.json")),
        McpClientKind::Generic => None,
    }
}

fn client_config_path(kind: McpClientKind) -> Option<PathBuf> {
    let home = home_dir()?;
    client_config_path_for_home(kind, &home)
}

fn json_snippet(bin: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "tachyon-hub": {
                "command": bin,
                "args": [MCP_SERVER_ARG],
            }
        }
    }))
    .unwrap_or_else(|_| {
        format!(
            "{{\n  \"mcpServers\": {{\n    \"tachyon-hub\": {{\n      \"command\": \"{}\",\n      \"args\": [\"--mcp\"]\n    }}\n  }}\n}}",
            escape_toml_basic_string(bin)
        )
    })
}

fn toml_snippet(bin: &str) -> String {
    format!(
        "[mcp_servers.tachyon-hub]\ncommand = \"{}\"\nargs = [\"--mcp\"]",
        escape_toml_basic_string(bin)
    )
}

fn build_snippet(kind: McpClientKind, bin: &str) -> String {
    match kind {
        McpClientKind::Antigravity
        | McpClientKind::ClaudeCode
        | McpClientKind::ClaudeDesktop
        | McpClientKind::Cursor => json_snippet(bin),
        McpClientKind::Codex => toml_snippet(bin),
        McpClientKind::Generic => format!(
            "# Stdio command:\n{bin} {MCP_SERVER_ARG}\n\n# JSON (mcpServers):\n{}\n\n# TOML (mcp_servers):\n{}",
            json_snippet(bin),
            toml_snippet(bin),
        ),
    }
}

fn build_instructions(kind: McpClientKind) -> String {
    match kind {
        McpClientKind::Antigravity => {
            "Click Install to add TachyonHub to ~/.gemini/config/mcp_config.json (creates a .tachyonhub.bak backup first), or copy the JSON snippet below. Reload MCP servers in Antigravity to connect."
                .to_string()
        }
        McpClientKind::ClaudeCode => format!(
            "Click Install to update ~/.claude.json, or run the CLI command:\n{CLAUDE_CODE_CLI_COMMAND}"
        ),
        McpClientKind::Codex => {
            "Click Install to add [mcp_servers.tachyon-hub] to ~/.codex/config.toml (preserving existing comments and sections), or append the TOML block below. Restart Codex to connect."
                .to_string()
        }
        McpClientKind::ClaudeDesktop => {
            "Click Install to update ~/Library/Application Support/Claude/claude_desktop_config.json, or paste the JSON snippet below. Quit and reopen Claude Desktop to connect."
                .to_string()
        }
        McpClientKind::Cursor => {
            "Click Install to update ~/.cursor/mcp.json, or paste the JSON snippet below. Reload MCP servers in Cursor Settings to connect."
                .to_string()
        }
        McpClientKind::Generic => {
            "Configure any MCP-compatible AI agent to launch TachyonHub over local stdio using the command, JSON (mcpServers), or TOML (mcp_servers) snippet below."
                .to_string()
        }
    }
}

// ============================================================================
// Safe filesystem primitives (no symlinks, backups, atomic 0600 writes)
// ============================================================================

fn validate_binary_path(binary_path: &str) -> Result<(), String> {
    if binary_path.is_empty() {
        return Err("TachyonHub binary path must not be empty".to_string());
    }
    if binary_path.starts_with('~') {
        return Err(
            "TachyonHub binary path must be an absolute path (never '~'-relative)".to_string(),
        );
    }
    if !Path::new(binary_path).is_absolute() {
        return Err(format!(
            "TachyonHub binary path must be an absolute path: '{binary_path}'"
        ));
    }
    if binary_path.chars().any(|c| c.is_control()) {
        return Err("TachyonHub binary path contains forbidden control characters".to_string());
    }
    Ok(())
}

fn backup_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tachyonhub.bak");
    PathBuf::from(os)
}

/// Verify that `path`'s parent directory (or nearest existing ancestor if missing) is a real
/// directory and NOT a symlink.
/// Returns `Ok(true)` if the parent directory exists (or was created), `Ok(false)` if it does
/// not exist and `create_if_missing == false`.
fn validate_parent_dir(path: &Path, create_if_missing: bool) -> Result<bool, String> {
    let Some(parent) = path.parent() else {
        return Err(format!(
            "Invalid config path (no parent directory): {}",
            path.display()
        ));
    };
    if parent.as_os_str().is_empty() {
        return Err(format!(
            "Invalid config path (empty parent directory): {}",
            path.display()
        ));
    }

    match fs::symlink_metadata(parent) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refusing to access symlinked parent directory: {}",
                    parent.display()
                ));
            }
            if !meta.file_type().is_dir() {
                return Err(format!(
                    "Config parent path is not a directory: {}",
                    parent.display()
                ));
            }
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            // Walk upward to the nearest existing ancestor and refuse if it is a symlink.
            let mut ancestor = parent.parent();
            while let Some(dir) = ancestor {
                if dir.as_os_str().is_empty() {
                    break;
                }
                match fs::symlink_metadata(dir) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err(format!(
                                "Refusing to access symlinked ancestor directory: {}",
                                dir.display()
                            ));
                        }
                        if !meta.file_type().is_dir() {
                            return Err(format!(
                                "Config ancestor path is not a directory: {}",
                                dir.display()
                            ));
                        }
                        break;
                    }
                    Err(err) if err.kind() == ErrorKind::NotFound => {
                        ancestor = dir.parent();
                    }
                    Err(err) => {
                        return Err(format!(
                            "Failed to inspect ancestor directory {}: {err}",
                            dir.display()
                        ));
                    }
                }
            }

            if !create_if_missing {
                return Ok(false);
            }

            fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "Failed to create config directory {}: {err}",
                    parent.display()
                )
            })?;

            // Re-verify after creation.
            let post_meta = fs::symlink_metadata(parent).map_err(|err| {
                format!(
                    "Failed to verify created config directory {}: {err}",
                    parent.display()
                )
            })?;
            if post_meta.file_type().is_symlink() || !post_meta.file_type().is_dir() {
                return Err(format!(
                    "Refusing to access non-directory or symlinked parent: {}",
                    parent.display()
                ));
            }
            Ok(true)
        }
        Err(e) => Err(format!(
            "Failed to inspect parent directory {}: {e}",
            parent.display()
        )),
    }
}

/// Read an existing UTF-8 regular file, refusing symlinks, non-files, oversized files,
/// and TOCTOU inode swaps between `lstat` and `open`.
/// Returns `Ok(None)` if the file does not exist.
fn read_regular_file_no_symlink(path: &Path) -> Result<Option<String>, String> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "Failed to inspect config file {}: {e}",
                path.display()
            ));
        }
    };

    if lmeta.file_type().is_symlink() {
        return Err(format!(
            "Refusing to read or modify symlinked config file: {}",
            path.display()
        ));
    }
    if !lmeta.file_type().is_file() {
        return Err(format!(
            "Config path is not a regular file: {}",
            path.display()
        ));
    }
    if lmeta.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "Config file {} exceeds maximum supported size ({MAX_CONFIG_BYTES} bytes)",
            path.display()
        ));
    }

    let file = File::open(path)
        .map_err(|e| format!("Failed to open config file {}: {e}", path.display()))?;
    let fmeta = file
        .metadata()
        .map_err(|e| format!("Failed to stat opened config file {}: {e}", path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != fmeta.dev() || lmeta.ino() != fmeta.ino() {
            return Err(format!(
                "Config file {} changed unexpectedly while opening; aborting safely",
                path.display()
            ));
        }
    }

    if fmeta.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "Config file {} exceeds maximum supported size ({MAX_CONFIG_BYTES} bytes)",
            path.display()
        ));
    }

    let mut content = String::new();
    let mut limited = file.take(MAX_CONFIG_BYTES + 1);
    limited
        .read_to_string(&mut content)
        .map_err(|e| format!("Failed to read UTF-8 config file {}: {e}", path.display()))?;
    if (content.len() as u64) > MAX_CONFIG_BYTES {
        return Err(format!(
            "Config file {} exceeds maximum supported size ({MAX_CONFIG_BYTES} bytes)",
            path.display()
        ));
    }

    Ok(Some(content))
}

/// Write a backup `<file>.featherhub.bak` before modifying an existing file.
/// Refuses if the backup path already exists as a symlink or non-file.
fn write_backup_no_symlink(target: &Path, original_bytes: &[u8]) -> Result<PathBuf, String> {
    let bak = backup_path_for(target);
    match fs::symlink_metadata(&bak) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refusing to overwrite symlinked backup path: {}",
                    bak.display()
                ));
            }
            if !meta.file_type().is_file() {
                return Err(format!(
                    "Refusing to overwrite non-regular backup path: {}",
                    bak.display()
                ));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "Failed to inspect backup path {}: {e}",
                bak.display()
            ));
        }
    }

    atomic_write_file_with_mode(&bak, original_bytes, true)?;
    Ok(bak)
}

/// Atomically write `bytes` to `path` via a sibling temporary file + `fs::rename`.
/// Preserves existing permissions if `path` already exists; uses `0600` when creating a new file.
fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    atomic_write_file_with_mode(path, bytes, false)
}

fn atomic_write_file_with_mode(
    path: &Path,
    bytes: &[u8],
    force_0600: bool,
) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("Invalid target path (no parent): {}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");

    // Re-check target right before staging so we never clobber a symlink.
    let existing_perms = match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refusing to overwrite symlinked file: {}",
                    path.display()
                ));
            }
            if !meta.file_type().is_file() {
                return Err(format!(
                    "Refusing to overwrite non-regular file: {}",
                    path.display()
                ));
            }
            Some(meta.permissions())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => {
            return Err(format!("Failed to inspect {}: {e}", path.display()));
        }
    };

    let pid = std::process::id();
    let (tmp_path, mut tmp_file) = create_unique_sibling_temp(parent, file_name, pid)?;

    let write_res = (|| -> Result<(), String> {
        tmp_file
            .write_all(bytes)
            .map_err(|e| format!("Failed to write temporary file {}: {e}", tmp_path.display()))?;
        tmp_file
            .flush()
            .map_err(|e| format!("Failed to flush temporary file {}: {e}", tmp_path.display()))?;
        tmp_file
            .sync_all()
            .map_err(|e| format!("Failed to sync temporary file {}: {e}", tmp_path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = if force_0600 {
                fs::Permissions::from_mode(0o600)
            } else {
                existing_perms.unwrap_or_else(|| fs::Permissions::from_mode(0o600))
            };
            tmp_file.set_permissions(perms).map_err(|e| {
                format!(
                    "Failed to set permissions on temporary file {}: {e}",
                    tmp_path.display()
                )
            })?;
        }
        #[cfg(not(unix))]
        {
            let _ = (force_0600, existing_perms);
        }

        Ok(())
    })();

    drop(tmp_file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    // Final symlink check before rename.
    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.file_type().is_file())
    {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Refusing to replace symlink or non-regular file at {}",
            path.display()
        ));
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Failed to atomically replace {}: {e}",
            path.display()
        ));
    }

    Ok(())
}

fn create_unique_sibling_temp(
    parent: &Path,
    file_name: &str,
    pid: u32,
) -> Result<(PathBuf, File), String> {
    for _ in 0..32 {
        let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{file_name}.tachyonhub.tmp.{pid}.{seq}");
        let tmp_path = parent.join(tmp_name);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        match opts.open(&tmp_path) {
            Ok(file) => return Ok((tmp_path, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "Failed to create sibling temp file {}: {e}",
                    tmp_path.display()
                ));
            }
        }
    }

    Err(format!(
        "Failed to allocate a unique temporary file in {}",
        parent.display()
    ))
}

// ============================================================================
// Surgical line-based TOML parser / upserter / remover (zero external crates)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct RawLine<'a> {
    content: &'a str,
    raw: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TomlHeader {
    segments: Vec<String>,
    is_array: bool,
}

#[derive(Debug, Clone)]
struct HeaderPos {
    line_idx: usize,
    header: TomlHeader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MultilineState {
    None,
    Basic,
    Literal,
}

fn split_raw_lines(input: &str) -> Vec<RawLine<'_>> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let raw = &input[start..=i];
            let content = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw);
            out.push(RawLine { content, raw });
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        let raw = &input[start..];
        let content = raw.strip_suffix('\r').unwrap_or(raw);
        out.push(RawLine { content, raw });
    }
    out
}

fn is_blank_line(content: &str) -> bool {
    content.trim().is_empty()
}

fn is_comment_only_line(content: &str) -> bool {
    content.trim_start().starts_with('#')
}

fn detect_newline(input: &str) -> &'static str {
    if input.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn escape_toml_basic_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn render_toml_section(binary_path: &str, nl: &str) -> String {
    let escaped = escape_toml_basic_string(binary_path);
    format!("[mcp_servers.{MCP_SERVER_KEY}]{nl}command = \"{escaped}\"{nl}args = [\"{MCP_SERVER_ARG}\"]{nl}")
}

fn advance_multiline_state(line: &str, state: &mut MultilineState) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        match *state {
            MultilineState::Basic => {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if i + 2 < len && bytes[i] == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
                    i += 3;
                    // TOML allows up to 2 trailing quotes before the closing """ (""""" total).
                    let mut extra = 0;
                    while i < len && bytes[i] == b'"' && extra < 2 {
                        i += 1;
                        extra += 1;
                    }
                    *state = MultilineState::None;
                    continue;
                }
                i += 1;
            }
            MultilineState::Literal => {
                if i + 2 < len && bytes[i] == b'\'' && bytes[i + 1] == b'\'' && bytes[i + 2] == b'\''
                {
                    i += 3;
                    let mut extra = 0;
                    while i < len && bytes[i] == b'\'' && extra < 2 {
                        i += 1;
                        extra += 1;
                    }
                    *state = MultilineState::None;
                    continue;
                }
                i += 1;
            }
            MultilineState::None => {
                match bytes[i] {
                    b'#' => break,
                    b'"' => {
                        if i + 2 < len && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
                            *state = MultilineState::Basic;
                            i += 3;
                        } else {
                            // Single-line basic string
                            i += 1;
                            while i < len {
                                if bytes[i] == b'\\' {
                                    i += 2;
                                } else if bytes[i] == b'"' {
                                    i += 1;
                                    break;
                                } else {
                                    i += 1;
                                }
                            }
                        }
                    }
                    b'\'' => {
                        if i + 2 < len && bytes[i + 1] == b'\'' && bytes[i + 2] == b'\'' {
                            *state = MultilineState::Literal;
                            i += 3;
                        } else {
                            // Single-line literal string
                            i += 1;
                            while i < len {
                                if bytes[i] == b'\'' {
                                    i += 1;
                                    break;
                                }
                                i += 1;
                            }
                        }
                    }
                    _ => i += 1,
                }
            }
        }
    }
}

/// Parse a TOML table (`[a.b]`) or array-of-tables (`[[a.b]]`) header line.
/// Ignores surrounding whitespace and trailing `# ...` comments.
fn parse_toml_table_header(line: &str) -> Option<TomlHeader> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if !trimmed.starts_with('[') {
        return None;
    }

    let (is_array, mut rest) = if let Some(after) = trimmed.strip_prefix("[[") {
        (true, after)
    } else {
        (false, &trimmed[1..])
    };

    let mut segments = Vec::new();
    loop {
        rest = rest.trim_start_matches([' ', '\t']);
        let (seg, next_rest) = parse_toml_key_segment(rest)?;
        segments.push(seg);
        rest = next_rest.trim_start_matches([' ', '\t']);

        if let Some(after_dot) = rest.strip_prefix('.') {
            rest = after_dot;
            continue;
        }
        break;
    }

    let after_close = if is_array {
        rest.strip_prefix("]]")?
    } else {
        rest.strip_prefix(']')?
    };

    let trailing = after_close.trim_start_matches([' ', '\t']);
    if !trailing.is_empty() && !trailing.starts_with('#') {
        return None;
    }

    Some(TomlHeader { segments, is_array })
}

fn parse_toml_key_segment(input: &str) -> Option<(String, &str)> {
    let first = input.as_bytes().first().copied()?;
    match first {
        b'"' => {
            // Basic quoted key
            let mut out = String::new();
            let mut chars = input[1..].char_indices();
            while let Some((idx, ch)) = chars.next() {
                match ch {
                    '\\' => {
                        let (_, esc) = chars.next()?;
                        match esc {
                            '"' => out.push('"'),
                            '\\' => out.push('\\'),
                            'n' => out.push('\n'),
                            'r' => out.push('\r'),
                            't' => out.push('\t'),
                            'b' => out.push('\u{0008}'),
                            'f' => out.push('\u{000C}'),
                            other => out.push(other),
                        }
                    }
                    '"' => {
                        let rest = &input[1 + idx + 1..];
                        return Some((out, rest));
                    }
                    c => out.push(c),
                }
            }
            None
        }
        b'\'' => {
            // Literal quoted key (no escapes)
            let end_rel = input[1..].find('\'')?;
            let key = input[1..1 + end_rel].to_string();
            let rest = &input[1 + end_rel + 1..];
            Some((key, rest))
        }
        _ => {
            // Bare key: [A-Za-z0-9_-]+
            let end = input
                .bytes()
                .take_while(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                .count();
            if end == 0 {
                return None;
            }
            Some((input[..end].to_string(), &input[end..]))
        }
    }
}

fn scan_toml_headers(lines: &[RawLine<'_>]) -> Vec<HeaderPos> {
    let mut headers = Vec::new();
    let mut state = MultilineState::None;

    for (idx, line) in lines.iter().enumerate() {
        if state == MultilineState::None
            && let Some(header) = parse_toml_table_header(line.content)
        {
            headers.push(HeaderPos {
                line_idx: idx,
                header,
            });
        }
        advance_multiline_state(line.content, &mut state);
    }

    headers
}

fn is_featherhub_root(header: &TomlHeader) -> bool {
    !header.is_array
        && header.segments.len() == 2
        && header.segments[0] == "mcp_servers"
        && header.segments[1] == MCP_SERVER_KEY
}

fn is_featherhub_section_or_sub(header: &TomlHeader) -> bool {
    header.segments.len() >= 2
        && header.segments[0] == "mcp_servers"
        && header.segments[1] == MCP_SERVER_KEY
}

/// Find the end index (exclusive) of a section's own body within `start..next_hdr`,
/// excluding trailing blank lines and any comment block separated by a blank line that
/// immediately introduces the next section header.
fn section_content_end(lines: &[RawLine<'_>], start: usize, next_hdr: usize) -> usize {
    if next_hdr <= start + 1 {
        return next_hdr;
    }

    let mut end = next_hdr;
    while end > start + 1 && is_blank_line(lines[end - 1].content) {
        end -= 1;
    }

    if next_hdr < lines.len() {
        let mut comment_start = end;
        while comment_start > start + 1 && is_comment_only_line(lines[comment_start - 1].content) {
            comment_start -= 1;
        }
        if comment_start < end
            && comment_start > start + 1
            && is_blank_line(lines[comment_start - 1].content)
        {
            let mut before_blanks = comment_start;
            while before_blanks > start + 1 && is_blank_line(lines[before_blanks - 1].content) {
                before_blanks -= 1;
            }
            end = before_blanks;
        }
    }

    end
}

fn toml_contains_featherhub(input: &str) -> bool {
    let lines = split_raw_lines(input);
    let headers = scan_toml_headers(&lines);
    headers.iter().any(|h| is_featherhub_root(&h.header))
}

fn toml_upsert_content(existing: &str, binary_path: &str) -> String {
    let nl = detect_newline(existing);
    let section = render_toml_section(binary_path, nl);

    if existing.trim().is_empty() {
        return section;
    }

    let lines = split_raw_lines(existing);
    let headers = scan_toml_headers(&lines);

    if let Some((h_pos, hdr)) = headers
        .iter()
        .enumerate()
        .find(|(_, h)| is_featherhub_root(&h.header))
    {
        let start = hdr.line_idx;
        let next_hdr = headers
            .get(h_pos + 1)
            .map_or(lines.len(), |next| next.line_idx);
        let end = section_content_end(&lines, start, next_hdr);

        let mut out = String::with_capacity(existing.len() + section.len());
        for line in &lines[..start] {
            out.push_str(line.raw);
        }
        out.push_str(&section);
        for line in &lines[end..] {
            out.push_str(line.raw);
        }
        return out;
    }

    // Append cleanly with a single blank line separator while preserving 100% of existing text.
    let mut out = String::with_capacity(existing.len() + section.len() + 4);
    out.push_str(existing);
    if existing.ends_with("\r\n\r\n") || existing.ends_with("\n\n") {
        // Already ends with a blank line separator.
    } else if existing.ends_with("\r\n") || existing.ends_with('\n') {
        out.push_str(nl);
    } else {
        out.push_str(nl);
        out.push_str(nl);
    }
    out.push_str(&section);
    out
}

fn toml_remove_content(existing: &str) -> (String, bool) {
    let lines = split_raw_lines(existing);
    let headers = scan_toml_headers(&lines);

    let mut removed_line = vec![false; lines.len()];
    let mut found = false;

    for (h_pos, hdr) in headers.iter().enumerate() {
        if is_featherhub_section_or_sub(&hdr.header) {
            found = true;
            let start = hdr.line_idx;
            let next_hdr = headers
                .get(h_pos + 1)
                .map_or(lines.len(), |next| next.line_idx);
            let end = section_content_end(&lines, start, next_hdr);
            for flag in &mut removed_line[start..end] {
                *flag = true;
            }
        }
    }

    if !found {
        return (existing.to_string(), false);
    }

    // Merge blank-only gaps sandwiched directly between two removed featherhub sections
    // (e.g. between `[mcp_servers.featherhub]` and `[mcp_servers.featherhub.env]`).
    let mut i = 0;
    while i < lines.len() {
        if !removed_line[i] && is_blank_line(lines[i].content) {
            let gap_start = i;
            while i < lines.len() && !removed_line[i] && is_blank_line(lines[i].content) {
                i += 1;
            }
            let gap_end = i;
            let left_removed = gap_start > 0 && removed_line[gap_start - 1];
            let right_removed = gap_end < lines.len() && removed_line[gap_end];
            if left_removed && right_removed {
                for flag in &mut removed_line[gap_start..gap_end] {
                    *flag = true;
                }
            }
        } else {
            i += 1;
        }
    }

    // Tidy blank lines bordering each maximal removed span so we never leave doubled blank
    // lines in the middle or dangling blank lines at start/end of the file.
    let mut final_remove = removed_line.clone();
    let mut idx = 0;
    while idx < lines.len() {
        if !removed_line[idx] {
            idx += 1;
            continue;
        }
        let r_start = idx;
        while idx < lines.len() && removed_line[idx] {
            idx += 1;
        }
        let r_end = idx;

        let mut bl_start = r_start;
        while bl_start > 0
            && !final_remove[bl_start - 1]
            && is_blank_line(lines[bl_start - 1].content)
        {
            bl_start -= 1;
        }

        let mut br_end = r_end;
        while br_end < lines.len()
            && !final_remove[br_end]
            && is_blank_line(lines[br_end].content)
        {
            br_end += 1;
        }

        let has_before = (0..bl_start)
            .any(|k| !final_remove[k] && !is_blank_line(lines[k].content));
        let has_after = (br_end..lines.len())
            .any(|k| !final_remove[k] && !is_blank_line(lines[k].content));

        match (has_before, has_after) {
            (false, false) | (false, true) | (true, false) => {
                for flag in &mut final_remove[bl_start..br_end] {
                    *flag = true;
                }
            }
            (true, true) => {
                if bl_start < r_start && r_end < br_end {
                    for flag in &mut final_remove[r_end..br_end] {
                        *flag = true;
                    }
                }
            }
        }
    }

    let mut out = String::with_capacity(existing.len());
    for (k, line) in lines.iter().enumerate() {
        if !final_remove[k] {
            out.push_str(line.raw);
        }
    }

    (out, true)
}

// ============================================================================
// Unit tests (100% isolated in temporary directories; never touches $HOME)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = env::temp_dir().join(format!(
                "featherhub_mcp_clients_test_{label}_{}_{}",
                std::process::id(),
                seq
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create isolated test dir");
            Self { path: dir }
        }

        fn join(&self, rel: &str) -> PathBuf {
            self.path.join(rel)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    const TEST_BIN: &str = "/Users/tester/.local/bin/tyhub";

    #[test]
    fn client_kind_all_and_display_names() {
        assert_eq!(
            McpClientKind::all(),
            &[
                McpClientKind::Antigravity,
                McpClientKind::ClaudeCode,
                McpClientKind::Codex,
                McpClientKind::ClaudeDesktop,
                McpClientKind::Cursor,
                McpClientKind::Generic,
            ]
        );
        assert_eq!(McpClientKind::Antigravity.display_name(), "Antigravity");
        assert_eq!(McpClientKind::ClaudeCode.display_name(), "Claude Code");
        assert_eq!(McpClientKind::Codex.display_name(), "Codex");
        assert_eq!(McpClientKind::ClaudeDesktop.display_name(), "Claude Desktop");
        assert_eq!(McpClientKind::Cursor.display_name(), "Cursor");
        assert_eq!(McpClientKind::Generic.display_name(), "Generic");
    }

    #[test]
    fn binary_path_is_absolute_and_never_uses_tilde() {
        let bin = featherhub_binary_path();
        assert!(!bin.starts_with('~'), "binary path must not start with ~: {bin}");
        assert!(Path::new(&bin).is_absolute(), "binary path must be absolute: {bin}");
        assert!(bin.ends_with("/tyhub"), "unexpected binary path: {bin}");
    }

    #[test]
    fn generic_client_status_and_refusal() {
        let status = inspect_client(McpClientKind::Generic);
        assert_eq!(status.kind, McpClientKind::Generic);
        assert_eq!(status.display_name, "Generic");
        assert_eq!(status.config_path, None);
        assert!(!status.config_exists);
        assert!(!status.connected);
        assert!(!status.supports_auto_install);
        assert_eq!(status.cli_command, None);
        assert!(status.snippet.contains("mcpServers"));
        assert!(status.snippet.contains("[mcp_servers.tachyon-hub]"));
        assert!(status.snippet.contains("--mcp"));
        assert!(!status.snippet.contains("\"command\": \"~"));
        assert!(!status.snippet.contains("command = \"~"));
        assert!(install_client(McpClientKind::Generic).is_err());
        assert!(remove_client(McpClientKind::Generic).is_err());
    }

    #[test]
    fn claude_code_status_has_expected_cli_command_and_path() {
        let status = inspect_client(McpClientKind::ClaudeCode);
        assert_eq!(
            status.cli_command.as_deref(),
            Some("claude mcp add --scope user tachyon-hub -- ~/.local/bin/tyhub --mcp")
        );
        if let Some(p) = &status.config_path {
            assert!(p.ends_with(".claude.json"));
        }
        assert!(status.snippet.contains("\"mcpServers\""));
        assert!(!status.snippet.contains("\"command\": \"~"));
    }

    #[test]
    fn json_create_new_sets_0600_and_roundtrips() {
        let dir = TestDir::new("json_new");
        let cfg = dir.join("nested/dir/mcp_config.json");

        assert!(!inspect_json_mcp(&cfg).unwrap());

        let msg = upsert_json_mcp(&cfg, TEST_BIN).unwrap();
        assert!(msg.contains("Installed"));
        assert!(inspect_json_mcp(&cfg).unwrap());
        assert!(!backup_path_for(&cfg).exists(), "no backup for brand-new file");

        #[cfg(unix)]
        {
            let mode = fs::metadata(&cfg).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "newly created config must have 0600 permissions");
        }

        let parsed: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(parsed["mcpServers"]["tachyon-hub"]["command"], TEST_BIN);
        assert_eq!(parsed["mcpServers"]["tachyon-hub"]["args"], json!(["--mcp"]));
    }

    #[test]
    fn json_upsert_and_remove_preserve_all_sibling_keys_and_write_backup() {
        let dir = TestDir::new("json_preserve");
        let cfg = dir.join(".claude.json");
        let original = r#"{
  "numStartups": 42,
  "projects": {
    "/Users/tester/app": { "allowedTools": ["Read"] }
  },
  "mcpServers": {
    "github": {
      "command": "/opt/homebrew/bin/gh-mcp",
      "args": ["serve"]
    }
  }
}
"#;
        fs::write(&cfg, original).unwrap();

        assert!(!inspect_json_mcp(&cfg).unwrap());
        upsert_json_mcp(&cfg, TEST_BIN).unwrap();
        assert!(inspect_json_mcp(&cfg).unwrap());

        // Backup must match original verbatim
        let bak = backup_path_for(&cfg);
        assert_eq!(fs::read_to_string(&bak).unwrap(), original);

        let after_install: Value =
            serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(after_install["numStartups"], 42);
        assert_eq!(
            after_install["projects"]["/Users/tester/app"]["allowedTools"],
            json!(["Read"])
        );
        assert_eq!(
            after_install["mcpServers"]["github"]["command"],
            "/opt/homebrew/bin/gh-mcp"
        );
        assert_eq!(after_install["mcpServers"]["tachyon-hub"]["command"], TEST_BIN);

        // Remove only tachyon-hub
        remove_json_mcp(&cfg).unwrap();
        assert!(!inspect_json_mcp(&cfg).unwrap());

        let after_remove: Value =
            serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(after_remove["numStartups"], 42);
        assert!(after_remove["mcpServers"].get("tachyon-hub").is_none());
        assert_eq!(
            after_remove["mcpServers"]["github"]["command"],
            "/opt/homebrew/bin/gh-mcp"
        );
    }

    #[test]
    fn json_refuses_malformed_and_non_object_without_overwriting() {
        let dir = TestDir::new("json_malformed");

        let broken = dir.join("broken.json");
        let broken_text = "{ \"mcpServers\": { invalid json ";
        fs::write(&broken, broken_text).unwrap();
        assert!(inspect_json_mcp(&broken).is_err());
        assert!(upsert_json_mcp(&broken, TEST_BIN).is_err());
        assert!(remove_json_mcp(&broken).is_err());
        assert_eq!(fs::read_to_string(&broken).unwrap(), broken_text);
        assert!(!backup_path_for(&broken).exists());

        let array_root = dir.join("array.json");
        fs::write(&array_root, "[1, 2, 3]\n").unwrap();
        assert!(upsert_json_mcp(&array_root, TEST_BIN).is_err());
        assert!(remove_json_mcp(&array_root).is_err());
        assert_eq!(fs::read_to_string(&array_root).unwrap(), "[1, 2, 3]\n");

        let bad_servers = dir.join("bad_servers.json");
        let bad_servers_text = r#"{"mcpServers": ["not-an-object"]}"#;
        fs::write(&bad_servers, bad_servers_text).unwrap();
        assert!(upsert_json_mcp(&bad_servers, TEST_BIN).is_err());
        assert!(remove_json_mcp(&bad_servers).is_err());
        assert_eq!(fs::read_to_string(&bad_servers).unwrap(), bad_servers_text);
    }

    #[test]
    fn json_rejects_tilde_and_relative_binary_paths() {
        let dir = TestDir::new("json_rel_bin");
        let cfg = dir.join("mcp.json");
        assert!(upsert_json_mcp(&cfg, "~/.local/bin/featherhub").is_err());
        assert!(upsert_json_mcp(&cfg, "featherhub").is_err());
        assert!(upsert_json_mcp(&cfg, "").is_err());
        assert!(!cfg.exists());
    }

    #[test]
    fn json_remove_is_noop_when_missing_or_unconfigured() {
        let dir = TestDir::new("json_noop");
        let missing = dir.join("does_not_exist.json");
        assert!(remove_json_mcp(&missing).is_ok());
        assert!(!missing.exists());

        let other = dir.join("other.json");
        let raw = "{\"mcpServers\":{\"other\":{\"command\":\"/bin/echo\"}}}\n";
        fs::write(&other, raw).unwrap();
        assert!(remove_json_mcp(&other).is_ok());
        assert_eq!(fs::read_to_string(&other).unwrap(), raw);
        assert!(!backup_path_for(&other).exists());
    }

    #[test]
    fn toml_create_new_sets_0600_and_roundtrips() {
        let dir = TestDir::new("toml_new");
        let cfg = dir.join(".codex/config.toml");

        assert!(!inspect_toml_mcp(&cfg).unwrap());
        upsert_toml_mcp(&cfg, TEST_BIN).unwrap();
        assert!(inspect_toml_mcp(&cfg).unwrap());
        assert!(!backup_path_for(&cfg).exists());

        #[cfg(unix)]
        {
            let mode = fs::metadata(&cfg).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let content = fs::read_to_string(&cfg).unwrap();
        assert_eq!(
            content,
            format!("[mcp_servers.tachyon-hub]\ncommand = \"{TEST_BIN}\"\nargs = [\"--mcp\"]\n")
        );
    }

    #[test]
    fn toml_append_preserves_comments_formatting_and_siblings_verbatim() {
        let dir = TestDir::new("toml_append");
        let cfg = dir.join("config.toml");
        let original = concat!(
            "# Top-level Codex config\n",
            "model = \"gpt-5\" # inline comment\n",
            "\n",
            "# GitHub MCP server\n",
            "[mcp_servers.github]\n",
            "command = \"/opt/homebrew/bin/gh-mcp\"\n",
            "args = [\"stdio\"]\n",
        );
        fs::write(&cfg, original).unwrap();

        assert!(!inspect_toml_mcp(&cfg).unwrap());
        upsert_toml_mcp(&cfg, TEST_BIN).unwrap();
        assert!(inspect_toml_mcp(&cfg).unwrap());

        assert_eq!(fs::read_to_string(backup_path_for(&cfg)).unwrap(), original);

        let updated = fs::read_to_string(&cfg).unwrap();
        let expected = format!(
            "{original}\n[mcp_servers.tachyon-hub]\ncommand = \"{TEST_BIN}\"\nargs = [\"--mcp\"]\n"
        );
        assert_eq!(updated, expected);
    }

    #[test]
    fn toml_detects_quoted_header_and_replaces_only_that_section() {
        let dir = TestDir::new("toml_quoted_replace");
        let cfg = dir.join("config.toml");
        let original = concat!(
            "# Header comment\n",
            "model = \"o3\"\n",
            "\n",
            "[ mcp_servers . \"tachyon-hub\" ] # user comment\n",
            "command = \"/old/path/tyhub\"\n",
            "args = [\"mcp\"]\n",
            "\n",
            "[mcp_servers.tachyon-hub.env]\n",
            "RUST_LOG = \"debug\"\n",
            "\n",
            "# Filesystem server\n",
            "[mcp_servers.filesystem]\n",
            "command = \"/usr/local/bin/fs-mcp\"\n",
        );
        fs::write(&cfg, original).unwrap();

        assert!(inspect_toml_mcp(&cfg).unwrap());
        upsert_toml_mcp(&cfg, TEST_BIN).unwrap();

        let updated = fs::read_to_string(&cfg).unwrap();
        let expected = format!(
            concat!(
                "# Header comment\n",
                "model = \"o3\"\n",
                "\n",
                "[mcp_servers.tachyon-hub]\n",
                "command = \"{bin}\"\n",
                "args = [\"--mcp\"]\n",
                "\n",
                "[mcp_servers.tachyon-hub.env]\n",
                "RUST_LOG = \"debug\"\n",
                "\n",
                "# Filesystem server\n",
                "[mcp_servers.filesystem]\n",
                "command = \"/usr/local/bin/fs-mcp\"\n",
            ),
            bin = TEST_BIN
        );
        assert_eq!(updated, expected);
    }

    #[test]
    fn toml_remove_removes_section_and_subsections_preserving_everything_else() {
        let dir = TestDir::new("toml_remove_sub");
        let cfg = dir.join("config.toml");
        let original = concat!(
            "# Global\n",
            "model = \"gpt-5\"\n",
            "\n",
            "[mcp_servers.alpha]\n",
            "command = \"alpha\"\n",
            "\n",
            "[mcp_servers.\"tachyon-hub\"]\n",
            "command = \"/Users/tester/.local/bin/tyhub\"\n",
            "args = [\"--mcp\"]\n",
            "\n",
            "[mcp_servers.tachyon-hub.env]\n",
            "FOO = \"bar\"\n",
            "\n",
            "# Beta comment must survive\n",
            "[mcp_servers.beta]\n",
            "command = \"beta\"\n",
            "\n",
            "[mcp_servers.featherhub_extra]\n",
            "command = \"must-not-be-removed\"\n",
        );
        fs::write(&cfg, original).unwrap();

        assert!(inspect_toml_mcp(&cfg).unwrap());
        remove_toml_mcp(&cfg).unwrap();
        assert!(!inspect_toml_mcp(&cfg).unwrap());

        let updated = fs::read_to_string(&cfg).unwrap();
        let expected = concat!(
            "# Global\n",
            "model = \"gpt-5\"\n",
            "\n",
            "[mcp_servers.alpha]\n",
            "command = \"alpha\"\n",
            "\n",
            "# Beta comment must survive\n",
            "[mcp_servers.beta]\n",
            "command = \"beta\"\n",
            "\n",
            "[mcp_servers.featherhub_extra]\n",
            "command = \"must-not-be-removed\"\n",
        );
        assert_eq!(updated, expected);
    }

    #[test]
    fn toml_ignores_commented_out_and_multiline_string_headers() {
        let dir = TestDir::new("toml_false_positives");
        let cfg = dir.join("config.toml");
        let original = concat!(
            "# [mcp_servers.tachyon-hub]\n",
            "# command = \"/fake\"\n",
            "instructions = \"\"\"\n",
            "[mcp_servers.tachyon-hub]\n",
            "command = \"/inside/multiline\"\n",
            "\"\"\"\n",
            "literal_doc = '''\n",
            "[mcp_servers.\"tachyon-hub\"]\n",
            "'''\n",
        );
        fs::write(&cfg, original).unwrap();

        assert!(!inspect_toml_mcp(&cfg).unwrap());

        // Remove must be a no-op
        remove_toml_mcp(&cfg).unwrap();
        assert_eq!(fs::read_to_string(&cfg).unwrap(), original);
        assert!(!backup_path_for(&cfg).exists());

        // Upsert must append rather than clobbering the multiline string
        upsert_toml_mcp(&cfg, TEST_BIN).unwrap();
        assert!(inspect_toml_mcp(&cfg).unwrap());
        let after_upsert = fs::read_to_string(&cfg).unwrap();
        assert!(after_upsert.starts_with(original));

        // Remove must restore exact original content
        remove_toml_mcp(&cfg).unwrap();
        assert!(!inspect_toml_mcp(&cfg).unwrap());
        assert_eq!(fs::read_to_string(&cfg).unwrap(), original);
    }

    #[test]
    fn toml_remove_from_top_bottom_and_only_section() {
        let dir = TestDir::new("toml_positions");

        // Top of file
        let top = dir.join("top.toml");
        fs::write(
            &top,
            "[mcp_servers.tachyon-hub]\ncommand = \"/bin/fh\"\nargs = [\"--mcp\"]\n\n[other]\nk = 1\n",
        )
        .unwrap();
        remove_toml_mcp(&top).unwrap();
        assert_eq!(fs::read_to_string(&top).unwrap(), "[other]\nk = 1\n");

        // Bottom of file
        let bottom = dir.join("bottom.toml");
        fs::write(
            &bottom,
            "[other]\nk = 1\n\n[mcp_servers.tachyon-hub]\ncommand = \"/bin/fh\"\nargs = [\"--mcp\"]\n",
        )
        .unwrap();
        remove_toml_mcp(&bottom).unwrap();
        assert_eq!(fs::read_to_string(&bottom).unwrap(), "[other]\nk = 1\n");

        // Only section in file
        let only = dir.join("only.toml");
        fs::write(
            &only,
            "[mcp_servers.tachyon-hub]\ncommand = \"/bin/fh\"\nargs = [\"--mcp\"]\n",
        )
        .unwrap();
        remove_toml_mcp(&only).unwrap();
        assert_eq!(fs::read_to_string(&only).unwrap(), "");
    }

    #[test]
    fn toml_escapes_special_characters_in_binary_path() {
        let dir = TestDir::new("toml_escape");
        let cfg = dir.join("config.toml");
        let weird_bin = "/Users/O\"Reilly\\Dev/bin/featherhub";
        upsert_toml_mcp(&cfg, weird_bin).unwrap();
        let raw = fs::read_to_string(&cfg).unwrap();
        assert!(raw.contains(r#"command = "/Users/O\"Reilly\\Dev/bin/featherhub""#));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks_on_config_file_parent_dir_and_backup() {
        let dir = TestDir::new("symlinks");

        // 1. Symlinked JSON & TOML config files (both valid target and dangling)
        let real_json = dir.join("real.json");
        fs::write(&real_json, "{}\n").unwrap();
        let link_json = dir.join("link.json");
        symlink(&real_json, &link_json).unwrap();

        assert!(inspect_json_mcp(&link_json).is_err());
        assert!(upsert_json_mcp(&link_json, TEST_BIN).is_err());
        assert!(remove_json_mcp(&link_json).is_err());
        assert_eq!(fs::read_to_string(&real_json).unwrap(), "{}\n");

        let real_toml = dir.join("real.toml");
        fs::write(&real_toml, "model = \"o3\"\n").unwrap();
        let link_toml = dir.join("link.toml");
        symlink(&real_toml, &link_toml).unwrap();

        assert!(inspect_toml_mcp(&link_toml).is_err());
        assert!(upsert_toml_mcp(&link_toml, TEST_BIN).is_err());
        assert!(remove_toml_mcp(&link_toml).is_err());
        assert_eq!(fs::read_to_string(&real_toml).unwrap(), "model = \"o3\"\n");

        // Dangling symlink at config path
        let dangling = dir.join("dangling.json");
        symlink(dir.join("nonexistent_target"), &dangling).unwrap();
        assert!(inspect_json_mcp(&dangling).is_err());
        assert!(upsert_json_mcp(&dangling, TEST_BIN).is_err());
        assert!(remove_json_mcp(&dangling).is_err());

        // 2. Symlinked parent directory
        let real_dir = dir.join("real_dir");
        fs::create_dir(&real_dir).unwrap();
        let link_dir = dir.join("link_dir");
        symlink(&real_dir, &link_dir).unwrap();

        let under_link_json = link_dir.join("mcp.json");
        assert!(inspect_json_mcp(&under_link_json).is_err());
        assert!(upsert_json_mcp(&under_link_json, TEST_BIN).is_err());
        assert!(remove_json_mcp(&under_link_json).is_err());
        assert!(!real_dir.join("mcp.json").exists());

        let nested_under_link = link_dir.join("sub/config.toml");
        assert!(inspect_toml_mcp(&nested_under_link).is_err());
        assert!(upsert_toml_mcp(&nested_under_link, TEST_BIN).is_err());

        // 3. Symlinked backup path must be refused and target left untouched
        let victim = dir.join("victim.txt");
        fs::write(&victim, "KEEP_ME").unwrap();
        let cfg = dir.join("cursor.json");
        fs::write(&cfg, "{}\n").unwrap();
        let bak = backup_path_for(&cfg);
        symlink(&victim, &bak).unwrap();

        assert!(upsert_json_mcp(&cfg, TEST_BIN).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "KEEP_ME");
        assert_eq!(fs::read_to_string(&cfg).unwrap(), "{}\n");
    }

    #[test]
    fn client_config_paths_match_exact_macos_locations() {
        let home = Path::new("/Users/tester");
        assert_eq!(
            client_config_path_for_home(McpClientKind::Antigravity, home),
            Some(PathBuf::from("/Users/tester/.gemini/config/mcp_config.json"))
        );
        assert_eq!(
            client_config_path_for_home(McpClientKind::ClaudeCode, home),
            Some(PathBuf::from("/Users/tester/.claude.json"))
        );
        assert_eq!(
            client_config_path_for_home(McpClientKind::Codex, home),
            Some(PathBuf::from("/Users/tester/.codex/config.toml"))
        );
        assert_eq!(
            client_config_path_for_home(McpClientKind::ClaudeDesktop, home),
            Some(PathBuf::from(
                "/Users/tester/Library/Application Support/Claude/claude_desktop_config.json"
            ))
        );
        assert_eq!(
            client_config_path_for_home(McpClientKind::Cursor, home),
            Some(PathBuf::from("/Users/tester/.cursor/mcp.json"))
        );
        assert_eq!(client_config_path_for_home(McpClientKind::Generic, home), None);
    }

    #[test]
    fn toml_handles_array_of_tables_crlf_and_idempotent_reinstall() {
        let dir = TestDir::new("toml_array_crlf");
        let cfg = dir.join("config.toml");
        let original = "model = \"gpt-5\"\r\n\r\n[mcp_servers.'tachyon-hub']\r\ncommand = \"/old/fh\"\r\nargs = [\"--mcp\"]\r\n\r\n[[profiles]]\r\nname = \"work\"\r\n";
        fs::write(&cfg, original).unwrap();

        assert!(inspect_toml_mcp(&cfg).unwrap());
        upsert_toml_mcp(&cfg, TEST_BIN).unwrap();
        let after_first = fs::read_to_string(&cfg).unwrap();
        assert_eq!(
            after_first,
            format!(
                "model = \"gpt-5\"\r\n\r\n[mcp_servers.tachyon-hub]\r\ncommand = \"{TEST_BIN}\"\r\nargs = [\"--mcp\"]\r\n\r\n[[profiles]]\r\nname = \"work\"\r\n"
            )
        );

        // Idempotent second upsert must not duplicate the section
        upsert_toml_mcp(&cfg, TEST_BIN).unwrap();
        assert_eq!(fs::read_to_string(&cfg).unwrap(), after_first);
        assert_eq!(after_first.matches("[mcp_servers.tachyon-hub]").count(), 1);

        // Remove leaves [[profiles]] intact
        remove_toml_mcp(&cfg).unwrap();
        assert_eq!(
            fs::read_to_string(&cfg).unwrap(),
            "model = \"gpt-5\"\r\n\r\n[[profiles]]\r\nname = \"work\"\r\n"
        );
    }

    #[test]
    fn refuses_directory_at_config_or_backup_and_leaves_no_temp_files() {
        let dir = TestDir::new("dir_and_cleanup");

        let cfg_is_dir = dir.join("mcp.json");
        fs::create_dir(&cfg_is_dir).unwrap();
        assert!(inspect_json_mcp(&cfg_is_dir).is_err());
        assert!(upsert_json_mcp(&cfg_is_dir, TEST_BIN).is_err());
        assert!(remove_json_mcp(&cfg_is_dir).is_err());

        let cfg = dir.join("real.json");
        fs::write(&cfg, "{}\n").unwrap();
        fs::create_dir(backup_path_for(&cfg)).unwrap();
        assert!(upsert_json_mcp(&cfg, TEST_BIN).is_err());
        assert_eq!(fs::read_to_string(&cfg).unwrap(), "{}\n");

        // Perform a clean install and verify no stray .featherhub.tmp.* files remain
        let clean_cfg = dir.join("clean.json");
        upsert_json_mcp(&clean_cfg, TEST_BIN).unwrap();
        upsert_json_mcp(&clean_cfg, "/Users/tester/.local/bin/featherhub-v2").unwrap();

        #[cfg(unix)]
        {
            let bak_mode = fs::metadata(backup_path_for(&clean_cfg))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(bak_mode, 0o600, "backup file must have 0600 permissions");
        }

        let entries: Vec<String> = fs::read_dir(&dir.path)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !entries.iter().any(|name| name.contains(".tachyonhub.tmp.")),
            "leftover temp files found: {entries:?}"
        );
    }

    #[test]
    fn json_empty_file_is_treated_as_empty_object() {
        let dir = TestDir::new("json_empty");
        let path = dir.join("mcp_config.json");
        fs::write(&path, "").unwrap();
        assert!(!inspect_json_mcp(&path).unwrap());
        upsert_json_mcp(&path, TEST_BIN).unwrap();
        assert!(inspect_json_mcp(&path).unwrap());
        remove_json_mcp(&path).unwrap();
        assert!(!inspect_json_mcp(&path).unwrap());
    }
}
