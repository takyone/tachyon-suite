use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use tachyon_core::fs_safe::{ensure_private_dir, write_private_file_atomic};
use tachyon_core::paths::TachyonApp;
use tachyon_core::updater::{
    cask_name_for_channel, check_for_updates_explicit, detect_install_method,
    detect_installed_version, installed_homebrew_apps, open_validated_release_page,
    run_homebrew_channel_upgrade, InstallMethod, UpdateChannel, UpdateStatus,
};

use crate::config::{
    config_dir, config_path, jobs_store_path, policies_dropin_dir, providers_dir,
    services_dropin_dir, FeatherHubConfig,
};
use crate::gateway_policy::{
    self, AclDecision, DiagnosticSeverity, GatewayPolicyDocument, PolicyDiagnostic,
    PolicyValidationReport, GATEWAY_POLICY_SCHEMA_FILENAME,
};
use crate::ipc::{
    build_gateway_clients_json, default_ipc_socket_path, job_summary_json,
    parse_job_def_from_json, send_ipc_request, send_ipc_request_with_retry,
    MCP_UNAVAILABLE_MESSAGE,
};
use crate::jobs::{self, JobDef, JobKind, JobSupervisor};
use crate::mcp_polyfill::{GatewayPolyfillConfig, McpProtocolVersion, PolyfillPipeline};

#[allow(dead_code)]
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const MCP_RETRY_MAX_WAIT: Duration = Duration::from_millis(2500);
const MAX_CLI_POLICY_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Version {
        json: bool,
    },
    Update {
        check_only: bool,
        apps: Vec<TachyonApp>,
        channel: UpdateChannel,
        open_page: bool,
        json: bool,
    },
    ConfigPaths {
        json: bool,
    },
    ConfigInit {
        json: bool,
    },
    ConfigValidate {
        json: bool,
    },
    Status {
        json: bool,
    },
    Overview {
        json: bool,
    },
    Search {
        query: String,
        scopes: Vec<String>,
        kinds: Vec<String>,
        limit: Option<usize>,
        profile: Option<String>,
        json: bool,
    },
    ActivityList {
        provider: Option<String>,
        state: Option<String>,
        query: Option<String>,
        limit: Option<usize>,
        json: bool,
    },
    ActivityProviders {
        json: bool,
    },
    ActivityFocus {
        id: String,
        json: bool,
    },
    Tasks {
        all: bool,
        sort: Option<String>,
        limit: Option<usize>,
        json: bool,
    },
    DiskSummary {
        json: bool,
    },
    DiskUsage {
        path: Option<String>,
        limit: Option<usize>,
        sort: Option<String>,
        json: bool,
    },
    DiskDiagnose {
        json: bool,
    },
    Shots {
        limit: Option<usize>,
        json: bool,
    },
    Clipboard {
        query: Option<String>,
        limit: Option<usize>,
        json: bool,
    },
    JobsList {
        kind: Option<String>,
        probe_ports: bool,
        json: bool,
    },
    JobsStatus {
        id: String,
        probe_port: bool,
        json: bool,
    },
    JobsLogs {
        id: String,
        lines: Option<usize>,
        json: bool,
    },
    JobsStart {
        id: String,
        json: bool,
    },
    JobsStop {
        id: String,
        json: bool,
    },
    JobsRestart {
        id: String,
        json: bool,
    },
    JobsRun {
        id: String,
        args: Vec<String>,
        json: bool,
    },
    JobsTest {
        id: String,
        method: Option<String>,
        path: Option<String>,
        body: Option<String>,
        headers: Vec<(String, String)>,
        tool: Option<String>,
        args_json: Option<String>,
        timeout_ms: Option<u64>,
        json: bool,
    },
    JobsRegister {
        json_payload: Option<String>,
        from_stdin: bool,
        id: Option<String>,
        title: Option<String>,
        kind: Option<String>,
        command: Option<String>,
        cwd: Option<String>,
        port: Option<u16>,
        health_path: Option<String>,
        mcp_transport: Option<String>,
        mcp_endpoint_path: Option<String>,
        cron_expr: Option<String>,
        cron_enabled: bool,
        env: Vec<(String, String)>,
        icon: Option<String>,
        icon_path: Option<String>,
        description: Option<String>,
        keep_alive_on_quit: bool,
        gateway_expose: Option<String>,
        standby: bool,
        json_out: bool,
    },
    JobsUnregister {
        id: String,
        json: bool,
    },
    GatewayStatus {
        profile: Option<String>,
        json: bool,
    },
    GatewayClients {
        json: bool,
    },
    GatewayTools {
        query: Option<String>,
        server: Option<String>,
        limit: Option<usize>,
        profile: Option<String>,
        json: bool,
    },
    GatewayCall {
        server: String,
        tool: String,
        args_json: Option<String>,
        profile: Option<String>,
        json: bool,
    },
    GatewayRefresh {
        id: Option<String>,
        profile: Option<String>,
        json: bool,
    },
    GatewayPolicyShow {
        json: bool,
    },
    GatewayPolicySchema {
        write: bool,
    },
    GatewayPolicyValidate {
        file: Option<String>,
        from_stdin: bool,
        json: bool,
    },
    GatewayPolicyApply {
        file: Option<String>,
        from_stdin: bool,
        json: bool,
    },
    GatewayPolicyCheck {
        client: String,
        service: String,
        tool: String,
        policy_file: Option<String>,
        json: bool,
    },
    McpStdio {
        profile: Option<String>,
    },
}

/// Single headless CLI + MCP entrypoint.
/// Returns `None` when launched with no CLI args (or only macOS LaunchServices `-psn_*` args)
/// so the normal Cocoa GUI app launches unaffected.
pub fn try_run_cli_or_mcp(args: &[String]) -> Option<i32> {
    let parsed = parse_cli_command(args)?;
    let cmd = match parsed {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("error: {msg}\nRun with `--help` for usage.");
            return Some(2);
        }
    };

    Some(execute_cli_command(cmd))
}

/// Parse CLI arguments into a structured `CliCommand`.
/// Returns `None` if no CLI arguments were provided (normal GUI launch).
pub fn parse_cli_command(args: &[String]) -> Option<Result<CliCommand, String>> {
    let cli_args: Vec<&str> = args
        .iter()
        .skip(1)
        .map(|s| s.as_str())
        .filter(|arg| !arg.starts_with("-psn_"))
        .collect();

    if cli_args.is_empty() {
        return None;
    }

    Some(parse_cli_tokens(&cli_args))
}

fn next_flag_value<'a>(tokens: &[&'a str], idx: &mut usize, flag: &str) -> Result<&'a str, String> {
    if let Some((_, val)) = tokens[*idx].split_once('=') {
        if val.is_empty() {
            return Err(format!("Flag `{flag}` requires a non-empty value"));
        }
        return Ok(val);
    }
    *idx += 1;
    if *idx >= tokens.len() {
        return Err(format!("Flag `{flag}` requires a value"));
    }
    Ok(tokens[*idx])
}

fn parse_usize_flag(tokens: &[&str], idx: &mut usize, flag: &str) -> Result<usize, String> {
    let raw = next_flag_value(tokens, idx, flag)?;
    raw.parse::<usize>()
        .map_err(|_| format!("Invalid integer value for `{flag}`: '{raw}'"))
}

fn parse_u64_flag(tokens: &[&str], idx: &mut usize, flag: &str) -> Result<u64, String> {
    let raw = next_flag_value(tokens, idx, flag)?;
    raw.parse::<u64>()
        .map_err(|_| format!("Invalid integer value for `{flag}`: '{raw}'"))
}

fn parse_mcp_stdio_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let mut saw_mcp = false;
    let mut profile: Option<String> = None;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "--mcp" || tok == "mcp" {
            if saw_mcp {
                return Err("Flag `--mcp` was specified more than once".to_string());
            }
            saw_mcp = true;
        } else if tok == "--profile" || tok.starts_with("--profile=") {
            if profile.is_some() {
                return Err("Flag `--profile` was specified more than once".to_string());
            }
            let val = next_flag_value(tokens, &mut i, "--profile")?.trim();
            if val.is_empty() {
                return Err("Flag `--profile` requires a non-empty profile name".to_string());
            }
            profile = Some(val.to_string());
        } else if tok == "--help" || tok == "-h" {
            return Ok(CliCommand::Help);
        } else {
            return Err(format!("Unexpected argument for `--mcp`: '{tok}'"));
        }
        i += 1;
    }

    if !saw_mcp {
        return Err("Flag `--profile` at top level requires `--mcp`".to_string());
    }

    Ok(CliCommand::McpStdio { profile })
}

fn parse_cli_tokens(tokens: &[&str]) -> Result<CliCommand, String> {
    match tokens[0] {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "--version" | "-V" | "version" => {
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other => return Err(format!("Unknown flag for `version`: '{other}'")),
                }
            }
            Ok(CliCommand::Version { json: json_out })
        }
        "update" => parse_update_command(&tokens[1..]),
        "config" => parse_config_command(&tokens[1..]),
        "--mcp" | "mcp" => parse_mcp_stdio_command(tokens),
        tok if tok == "--profile" || tok.starts_with("--profile=") => {
            parse_mcp_stdio_command(tokens)
        }
        "status" | "ping" => {
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other => return Err(format!("Unknown flag for `status`: '{other}'")),
                }
            }
            Ok(CliCommand::Status { json: json_out })
        }
        "overview" => {
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other => return Err(format!("Unknown flag for `overview`: '{other}'")),
                }
            }
            Ok(CliCommand::Overview { json: json_out })
        }
        "search" => parse_search_command(&tokens[1..]),
        "activity" => parse_activity_command(&tokens[1..]),
        "procs" => parse_tasks_command(&tokens[1..], "procs"),
        "tasks" => parse_tasks_command(&tokens[1..], "tasks"),
        "disk" => parse_disk_command(&tokens[1..]),
        "shots" => parse_shots_command(&tokens[1..]),
        "clipboard" => parse_clipboard_command(&tokens[1..]),
        "jobs" => parse_jobs_command(&tokens[1..]),
        "gateway" => parse_gateway_command(&tokens[1..]),
        other => Err(format!("Unknown command: '{other}'")),
    }
}

fn parse_update_app_target(raw: &str) -> Result<Vec<TachyonApp>, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "hub" | "tachyon-hub" => Ok(vec![TachyonApp::Hub]),
        "notch" | "tachyon-notch" => Ok(vec![TachyonApp::Notch]),
        "bar" | "tachyon-bar" => Ok(vec![TachyonApp::Bar]),
        "mixer" | "tachyon-mixer" => Ok(vec![TachyonApp::Mixer]),
        "all" | "suite" => Ok(TachyonApp::ALL.to_vec()),
        other => Err(format!(
            "Invalid `--app` value '{other}': expected `hub`, `notch`, `bar`, `mixer`, or `all`"
        )),
    }
}

fn parse_update_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let mut check_only = false;
    let mut open_page = false;
    let mut json_out = false;
    let mut channel = UpdateChannel::Stable;
    let mut apps: Vec<TachyonApp> = Vec::new();

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "--help" || tok == "-h" || tok == "help" {
            return Ok(CliCommand::Help);
        } else if tok == "--check" || tok == "check" {
            check_only = true;
        } else if tok == "--open" {
            open_page = true;
        } else if tok == "--json" {
            json_out = true;
        } else if tok == "--all" {
            apps = TachyonApp::ALL.to_vec();
        } else if tok == "--channel" || tok.starts_with("--channel=") {
            let val = next_flag_value(tokens, &mut i, "--channel")?;
            channel = UpdateChannel::parse(val).ok_or_else(|| {
                format!("Invalid `--channel` value '{val}': expected `stable` or `beta`")
            })?;
        } else if tok == "--app" || tok.starts_with("--app=") {
            let val = next_flag_value(tokens, &mut i, "--app")?;
            for part in val.split(',') {
                for app in parse_update_app_target(part)? {
                    if !apps.contains(&app) {
                        apps.push(app);
                    }
                }
            }
        } else {
            return Err(format!("Unknown argument for `update`: '{tok}'"));
        }
        i += 1;
    }

    if apps.is_empty() {
        apps.push(TachyonApp::Hub);
    }

    Ok(CliCommand::Update {
        check_only,
        apps,
        channel,
        open_page,
        json: json_out,
    })
}

fn parse_config_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let Some(&sub) = tokens.first() else {
        return Err("Missing `config` subcommand (expected `paths`, `init`, or `validate`)".into());
    };
    let mut json_out = false;
    for &tok in &tokens[1..] {
        match tok {
            "--json" => json_out = true,
            "--help" | "-h" => return Ok(CliCommand::Help),
            other => return Err(format!("Unknown flag for `config {sub}`: '{other}'")),
        }
    }
    match sub {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "paths" => Ok(CliCommand::ConfigPaths { json: json_out }),
        "init" => Ok(CliCommand::ConfigInit { json: json_out }),
        "validate" => Ok(CliCommand::ConfigValidate { json: json_out }),
        other => Err(format!(
            "Unknown `config` subcommand '{other}': expected `paths`, `init`, or `validate`"
        )),
    }
}

fn normalize_hub_search_scope_flag(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "services" | "service" => Ok("services".to_string()),
        "context" => Ok("context".to_string()),
        "system" => Ok("system".to_string()),
        other => Err(format!(
            "Invalid `--scope` value '{other}': expected `services`, `context`, or `system`"
        )),
    }
}

fn normalize_hub_search_kind_flag(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "service" => Ok("service".to_string()),
        "mcp_tool" => Ok("mcp_tool".to_string()),
        "activity" => Ok("activity".to_string()),
        "clipboard" => Ok("clipboard".to_string()),
        "shot" => Ok("shot".to_string()),
        "proc" | "procs" | "process" | "processes" | "task" | "tasks" => Ok("proc".to_string()),
        "disk" | "storage" => Ok("disk".to_string()),
        other => Err(format!(
            "Invalid `--kind` value '{other}': expected `service`, `mcp_tool`, `activity`, `clipboard`, `shot`, `proc` (alias `task`), or `disk`"
        )),
    }
}

fn parse_search_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let mut query_words: Vec<&str> = Vec::new();
    let mut scopes: Vec<String> = Vec::new();
    let mut kinds: Vec<String> = Vec::new();
    let mut limit: Option<usize> = None;
    let mut profile: Option<String> = None;
    let mut json_out = false;

    let mut i = 0;
    let mut literal_rest = false;
    while i < tokens.len() {
        let tok = tokens[i];
        if literal_rest {
            query_words.push(tok);
            i += 1;
            continue;
        }
        if tok == "--" {
            literal_rest = true;
        } else if tok == "--json" {
            json_out = true;
        } else if tok == "--help" || tok == "-h" {
            return Ok(CliCommand::Help);
        } else if tok == "--scope"
            || tok.starts_with("--scope=")
            || tok == "-s"
            || tok.starts_with("-s=")
        {
            let flag = if tok.starts_with("-s") { "-s" } else { "--scope" };
            let raw_val = next_flag_value(tokens, &mut i, flag)?;
            for part in raw_val.split(',') {
                let norm = normalize_hub_search_scope_flag(part)?;
                if !scopes.contains(&norm) {
                    scopes.push(norm);
                }
            }
        } else if tok == "--kind"
            || tok.starts_with("--kind=")
            || tok == "-k"
            || tok.starts_with("-k=")
        {
            let flag = if tok.starts_with("-k") { "-k" } else { "--kind" };
            let raw_val = next_flag_value(tokens, &mut i, flag)?;
            for part in raw_val.split(',') {
                let norm = normalize_hub_search_kind_flag(part)?;
                if !kinds.contains(&norm) {
                    kinds.push(norm);
                }
            }
        } else if tok == "--limit"
            || tok.starts_with("--limit=")
            || tok == "-n"
            || tok.starts_with("-n=")
        {
            let flag = if tok.starts_with("-n") { "-n" } else { "--limit" };
            let n = parse_usize_flag(tokens, &mut i, flag)?;
            if n == 0 {
                return Err(format!("Flag `{flag}` must be >= 1"));
            }
            limit = Some(n);
        } else if tok == "--profile" || tok.starts_with("--profile=") {
            let val = next_flag_value(tokens, &mut i, "--profile")?.trim();
            if val.is_empty() {
                return Err("Flag `--profile` requires a non-empty value".to_string());
            }
            profile = Some(val.to_string());
        } else if tok.starts_with('-') {
            return Err(format!("Unknown flag for `search`: '{tok}'"));
        } else {
            query_words.push(tok);
        }
        i += 1;
    }

    Ok(CliCommand::Search {
        query: query_words.join(" "),
        scopes,
        kinds,
        limit,
        profile,
        json: json_out,
    })
}

fn parse_activity_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let Some(&sub) = tokens.first() else {
        return Err(
            "Missing `activity` subcommand (expected `list`, `providers`, or `focus <id>`)"
                .to_string(),
        );
    };

    match sub {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "list" => {
            let mut provider = None;
            let mut state = None;
            let mut query = None;
            let mut limit = None;
            let mut json_out = false;

            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--provider" || tok.starts_with("--provider=") {
                    provider = Some(next_flag_value(tokens, &mut i, "--provider")?.to_string());
                } else if tok == "--state" || tok.starts_with("--state=") {
                    state = Some(next_flag_value(tokens, &mut i, "--state")?.to_string());
                } else if tok == "--query" || tok.starts_with("--query=") {
                    query = Some(next_flag_value(tokens, &mut i, "--query")?.to_string());
                } else if tok == "--limit" || tok.starts_with("--limit=") {
                    limit = Some(parse_usize_flag(tokens, &mut i, "--limit")?);
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else {
                    return Err(format!("Unknown flag for `activity list`: '{tok}'"));
                }
                i += 1;
            }

            Ok(CliCommand::ActivityList {
                provider,
                state,
                query,
                limit,
                json: json_out,
            })
        }
        "providers" => {
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other => {
                        return Err(format!("Unknown flag for `activity providers`: '{other}'"));
                    }
                }
            }
            Ok(CliCommand::ActivityProviders { json: json_out })
        }
        "focus" => {
            let mut id: Option<String> = None;
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other if other.starts_with('-') => {
                        return Err(format!("Unknown flag for `activity focus`: '{other}'"));
                    }
                    val => {
                        if id.is_some() {
                            return Err(format!(
                                "Unexpected extra argument for `activity focus`: '{val}'"
                            ));
                        }
                        id = Some(val.to_string());
                    }
                }
            }
            let Some(target_id) = id.filter(|s| !s.trim().is_empty()) else {
                return Err("`activity focus` requires an activity `<id>`".to_string());
            };
            Ok(CliCommand::ActivityFocus {
                id: target_id,
                json: json_out,
            })
        }
        other => Err(format!(
            "Unknown `activity` subcommand: '{other}' (expected `list`, `providers`, or `focus`)"
        )),
    }
}

fn parse_tasks_command(tokens: &[&str], cmd_name: &str) -> Result<CliCommand, String> {
    let mut all = false;
    let mut sort = None;
    let mut limit = None;
    let mut json_out = false;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "--all" {
            all = true;
        } else if tok == "--json" {
            json_out = true;
        } else if tok == "--sort" || tok.starts_with("--sort=") {
            let val = next_flag_value(tokens, &mut i, "--sort")?;
            match val.to_ascii_lowercase().as_str() {
                "memory" | "cpu" | "name" => sort = Some(val.to_ascii_lowercase()),
                _ => {
                    return Err(format!(
                        "Invalid `--sort` value '{val}': expected `memory`, `cpu`, or `name`"
                    ));
                }
            }
        } else if tok == "--limit" || tok.starts_with("--limit=") {
            limit = Some(parse_usize_flag(tokens, &mut i, "--limit")?);
        } else if tok == "--help" || tok == "-h" {
            return Ok(CliCommand::Help);
        } else {
            return Err(format!("Unknown flag for `{cmd_name}`: '{tok}'"));
        }
        i += 1;
    }

    Ok(CliCommand::Tasks {
        all,
        sort,
        limit,
        json: json_out,
    })
}

fn parse_disk_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let Some(&sub) = tokens.first() else {
        return Err(
            "Missing `disk` subcommand (expected `summary`, `usage [path]`, or `diagnose`)"
                .to_string(),
        );
    };

    match sub {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "summary" => {
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other => return Err(format!("Unknown flag for `disk summary`: '{other}'")),
                }
            }
            Ok(CliCommand::DiskSummary { json: json_out })
        }
        "usage" => {
            let mut path: Option<String> = None;
            let mut limit = None;
            let mut sort = None;
            let mut json_out = false;

            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--limit" || tok.starts_with("--limit=") {
                    limit = Some(parse_usize_flag(tokens, &mut i, "--limit")?);
                } else if tok == "--sort" || tok.starts_with("--sort=") {
                    let val = next_flag_value(tokens, &mut i, "--sort")?;
                    match val.to_ascii_lowercase().as_str() {
                        "size" | "modified" | "name" => sort = Some(val.to_ascii_lowercase()),
                        _ => {
                            return Err(format!(
                                "Invalid `--sort` value '{val}': expected `size`, `modified`, or `name`"
                            ));
                        }
                    }
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else if tok.starts_with('-') {
                    return Err(format!("Unknown flag for `disk usage`: '{tok}'"));
                } else {
                    if path.is_some() {
                        return Err(format!(
                            "Unexpected extra positional argument for `disk usage`: '{tok}'"
                        ));
                    }
                    path = Some(tok.to_string());
                }
                i += 1;
            }

            Ok(CliCommand::DiskUsage {
                path,
                limit,
                sort,
                json: json_out,
            })
        }
        "diagnose" => {
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other => return Err(format!("Unknown flag for `disk diagnose`: '{other}'")),
                }
            }
            Ok(CliCommand::DiskDiagnose { json: json_out })
        }
        other => Err(format!(
            "Unknown `disk` subcommand: '{other}' (expected `summary`, `usage`, or `diagnose`)"
        )),
    }
}

fn parse_shots_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let mut limit = None;
    let mut json_out = false;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "--json" {
            json_out = true;
        } else if tok == "--limit" || tok.starts_with("--limit=") {
            limit = Some(parse_usize_flag(tokens, &mut i, "--limit")?);
        } else if tok == "--help" || tok == "-h" {
            return Ok(CliCommand::Help);
        } else {
            return Err(format!("Unknown flag for `shots`: '{tok}'"));
        }
        i += 1;
    }

    Ok(CliCommand::Shots {
        limit,
        json: json_out,
    })
}

fn parse_clipboard_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let mut query = None;
    let mut limit = None;
    let mut json_out = false;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "--json" {
            json_out = true;
        } else if tok == "--query" || tok.starts_with("--query=") {
            query = Some(next_flag_value(tokens, &mut i, "--query")?.to_string());
        } else if tok == "--limit" || tok.starts_with("--limit=") {
            limit = Some(parse_usize_flag(tokens, &mut i, "--limit")?);
        } else if tok == "--help" || tok == "-h" {
            return Ok(CliCommand::Help);
        } else {
            return Err(format!("Unknown flag for `clipboard`: '{tok}'"));
        }
        i += 1;
    }

    Ok(CliCommand::Clipboard {
        query,
        limit,
        json: json_out,
    })
}

fn normalize_job_kind_flag(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "server" => Ok("server".to_string()),
        "mcp" => Ok("mcp".to_string()),
        "cron" => Ok("cron".to_string()),
        "one_shot" | "oneshot" | "one-shot" => Ok("one_shot".to_string()),
        other => Err(format!(
            "Invalid `--kind` value '{other}': expected `server`, `mcp`, `cron`, or `one_shot`"
        )),
    }
}

fn parse_single_job_id_subcommand(
    tokens: &[&str],
    sub: &str,
) -> Result<Option<(String, bool)>, String> {
    let mut id: Option<String> = None;
    let mut json_out = false;
    for &tok in tokens {
        match tok {
            "--json" => json_out = true,
            "--help" | "-h" => return Ok(None),
            other if other.starts_with('-') => {
                return Err(format!("Unknown flag for `jobs {sub}`: '{other}'"));
            }
            val => {
                if id.is_some() {
                    return Err(format!(
                        "Unexpected extra argument for `jobs {sub}`: '{val}'"
                    ));
                }
                id = Some(val.to_string());
            }
        }
    }
    let Some(target_id) = id.filter(|s| !s.trim().is_empty()) else {
        return Err(format!("`jobs {sub}` requires a job `<id>`"));
    };
    Ok(Some((target_id, json_out)))
}

fn parse_jobs_register_subcommand(tokens: &[&str]) -> Result<CliCommand, String> {
    let mut json_payload: Option<String> = None;
    let mut from_stdin = false;
    let mut id: Option<String> = None;
    let mut title: Option<String> = None;
    let mut kind: Option<String> = None;
    let mut command: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut health_path: Option<String> = None;
    let mut mcp_transport: Option<String> = None;
    let mut mcp_endpoint_path: Option<String> = None;
    let mut cron_expr: Option<String> = None;
    let mut cron_enabled = false;
    let mut env: Vec<(String, String)> = Vec::new();
    let mut icon: Option<String> = None;
    let mut icon_path: Option<String> = None;
    let mut description: Option<String> = None;
    let mut keep_alive_on_quit = false;
    let mut gateway_expose: Option<String> = None;
    let mut standby = false;
    let mut json_out = false;

    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "--help" || tok == "-h" {
            return Ok(CliCommand::Help);
        } else if tok == "--json-out" {
            json_out = true;
        } else if let Some(val) = tok.strip_prefix("--json=") {
            if val.trim().is_empty() {
                return Err("Flag `--json=` requires a non-empty JSON object payload".to_string());
            }
            if json_payload.is_some() {
                return Err("Flag `--json` payload was specified more than once".to_string());
            }
            json_payload = Some(val.to_string());
        } else if tok == "--json" {
            let next_is_payload = json_payload.is_none()
                && tokens
                    .get(i + 1)
                    .is_some_and(|next| !next.starts_with('-'));
            if next_is_payload {
                i += 1;
                json_payload = Some(tokens[i].to_string());
            } else {
                json_out = true;
            }
        } else if tok == "--stdin" {
            from_stdin = true;
        } else if tok == "--id" || tok.starts_with("--id=") {
            let val = next_flag_value(tokens, &mut i, "--id")?.trim();
            if val.is_empty() {
                return Err("Flag `--id` requires a non-empty value".to_string());
            }
            id = Some(val.to_string());
        } else if tok == "--title" || tok.starts_with("--title=") {
            let val = next_flag_value(tokens, &mut i, "--title")?.trim();
            if val.is_empty() {
                return Err("Flag `--title` requires a non-empty value".to_string());
            }
            title = Some(val.to_string());
        } else if tok == "--command" || tok.starts_with("--command=") {
            let val = next_flag_value(tokens, &mut i, "--command")?.trim();
            if val.is_empty() {
                return Err("Flag `--command` requires a non-empty value".to_string());
            }
            command = Some(val.to_string());
        } else if tok == "--kind" || tok.starts_with("--kind=") {
            let val = next_flag_value(tokens, &mut i, "--kind")?;
            kind = Some(normalize_job_kind_flag(val)?);
        } else if tok == "--cwd" || tok.starts_with("--cwd=") {
            let val = next_flag_value(tokens, &mut i, "--cwd")?.trim();
            if val.is_empty() {
                return Err("Flag `--cwd` requires a non-empty value".to_string());
            }
            cwd = Some(val.to_string());
        } else if tok == "--port" || tok.starts_with("--port=") {
            let raw = next_flag_value(tokens, &mut i, "--port")?;
            let p = raw
                .parse::<u16>()
                .map_err(|_| format!("Invalid port value for `--port`: '{raw}'"))?;
            if p == 0 {
                return Err("Flag `--port` must be between 1 and 65535".to_string());
            }
            port = Some(p);
        } else if tok == "--health" || tok.starts_with("--health=") {
            let val = next_flag_value(tokens, &mut i, "--health")?.trim();
            if !val.starts_with('/') || val.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(format!(
                    "Invalid `--health` value '{val}': must start with '/' and contain no whitespace"
                ));
            }
            health_path = Some(val.to_string());
        } else if tok == "--transport" || tok.starts_with("--transport=") {
            let val = next_flag_value(tokens, &mut i, "--transport")?
                .trim()
                .to_ascii_lowercase();
            let norm = match val.as_str() {
                "stdio" => "stdio".to_string(),
                "loopback_http" | "loopback-http" | "loopbackhttp" => "loopback_http".to_string(),
                other => {
                    return Err(format!(
                        "Invalid `--transport` value '{other}': expected `stdio` or `loopback_http`"
                    ));
                }
            };
            mcp_transport = Some(norm);
        } else if tok == "--endpoint" || tok.starts_with("--endpoint=") {
            let val = next_flag_value(tokens, &mut i, "--endpoint")?.trim();
            if !val.starts_with('/') || val.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(format!(
                    "Invalid `--endpoint` value '{val}': must start with '/' and contain no whitespace"
                ));
            }
            mcp_endpoint_path = Some(val.to_string());
        } else if tok == "--cron" || tok.starts_with("--cron=") {
            let val = next_flag_value(tokens, &mut i, "--cron")?.trim();
            if val.is_empty() {
                return Err("Flag `--cron` requires a non-empty cron expression".to_string());
            }
            jobs::CronSchedule::parse(val)?;
            cron_expr = Some(val.to_string());
        } else if tok == "--enabled" {
            cron_enabled = true;
        } else if tok == "--env" || tok.starts_with("--env=") {
            let raw_kv = next_flag_value(tokens, &mut i, "--env")?;
            let Some((k, v)) = raw_kv.split_once('=') else {
                return Err(format!(
                    "Invalid `--env` value '{raw_kv}': expected `KEY=VALUE`"
                ));
            };
            let key = k.trim();
            if key.is_empty() || key.chars().any(|c| c.is_control()) {
                return Err(format!("Invalid `--env` variable name: '{k}'"));
            }
            env.push((key.to_string(), v.to_string()));
        } else if tok == "--icon" || tok.starts_with("--icon=") {
            let val = next_flag_value(tokens, &mut i, "--icon")?.trim();
            if val.is_empty() {
                return Err("Flag `--icon` requires a non-empty value".to_string());
            }
            icon = Some(val.to_string());
        } else if tok == "--icon-path" || tok.starts_with("--icon-path=") {
            let val = next_flag_value(tokens, &mut i, "--icon-path")?.trim();
            let _ = crate::icons::validate_local_icon_path(val)?;
            icon_path = Some(val.to_string());
        } else if tok == "--desc"
            || tok.starts_with("--desc=")
            || tok == "--description"
            || tok.starts_with("--description=")
        {
            let flag = if tok.starts_with("--description") {
                "--description"
            } else {
                "--desc"
            };
            let val = next_flag_value(tokens, &mut i, flag)?;
            description = Some(val.to_string());
        } else if tok == "--keep-alive" {
            keep_alive_on_quit = true;
        } else if tok == "--expose" || tok.starts_with("--expose=") {
            let val = next_flag_value(tokens, &mut i, "--expose")?
                .trim()
                .to_ascii_lowercase();
            match val.as_str() {
                "off" | "lazy" | "direct" => gateway_expose = Some(val),
                other => {
                    return Err(format!(
                        "Invalid `--expose` value '{other}': expected `off`, `lazy`, or `direct`"
                    ));
                }
            }
        } else if tok == "--standby" {
            standby = true;
        } else if tok.starts_with('-') {
            return Err(format!("Unknown flag for `jobs register`: '{tok}'"));
        } else {
            return Err(format!(
                "Unexpected positional argument for `jobs register`: '{tok}'"
            ));
        }
        i += 1;
    }

    if json_payload.is_some() && from_stdin {
        return Err("Cannot combine `--json <payload>` with `--stdin`".to_string());
    }

    if let Some(ref raw) = json_payload {
        let parsed: Value = serde_json::from_str(raw)
            .map_err(|e| format!("Invalid JSON for `--json`: {e}"))?;
        if !parsed.is_object() {
            return Err("Flag `--json` payload must be a JSON object".to_string());
        }
    } else if !from_stdin {
        if title.is_none() {
            return Err(
                "`jobs register` requires `--title <TITLE>` (or provide `--json '<json>'` / `--stdin`)"
                    .to_string(),
            );
        }
        if command.is_none() {
            return Err(
                "`jobs register` requires `--command <CMD>` (or provide `--json '<json>'` / `--stdin`)"
                    .to_string(),
            );
        }
        if cron_enabled && kind.as_deref() == Some("cron") && cron_expr.is_none() {
            return Err("`jobs register --kind cron --enabled` requires `--cron <EXPR>`".to_string());
        }
    }

    Ok(CliCommand::JobsRegister {
        json_payload,
        from_stdin,
        id,
        title,
        kind,
        command,
        cwd,
        port,
        health_path,
        mcp_transport,
        mcp_endpoint_path,
        cron_expr,
        cron_enabled,
        env,
        icon,
        icon_path,
        description,
        keep_alive_on_quit,
        gateway_expose,
        standby,
        json_out,
    })
}

fn parse_jobs_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let Some(&sub) = tokens.first() else {
        return Err(
            "Missing `jobs` subcommand (expected `list`, `status`, `logs`, `start`, `stop`, `restart`, `run`, `test`, `register`, or `unregister`)"
                .to_string(),
        );
    };

    match sub {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "list" => {
            let mut kind = None;
            let mut probe_ports = true;
            let mut json_out = false;

            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--no-probe" {
                    probe_ports = false;
                } else if tok == "--kind" || tok.starts_with("--kind=") {
                    let val = next_flag_value(tokens, &mut i, "--kind")?;
                    kind = Some(normalize_job_kind_flag(val)?);
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else {
                    return Err(format!("Unknown flag for `jobs list`: '{tok}'"));
                }
                i += 1;
            }

            Ok(CliCommand::JobsList {
                kind,
                probe_ports,
                json: json_out,
            })
        }
        "status" => {
            let mut id: Option<String> = None;
            let mut probe_port = true;
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--no-probe" => probe_port = false,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other if other.starts_with('-') => {
                        return Err(format!("Unknown flag for `jobs status`: '{other}'"));
                    }
                    val => {
                        if id.is_some() {
                            return Err(format!(
                                "Unexpected extra argument for `jobs status`: '{val}'"
                            ));
                        }
                        id = Some(val.to_string());
                    }
                }
            }
            let Some(target_id) = id.filter(|s| !s.trim().is_empty()) else {
                return Err("`jobs status` requires a job `<id>`".to_string());
            };
            Ok(CliCommand::JobsStatus {
                id: target_id,
                probe_port,
                json: json_out,
            })
        }
        "logs" => {
            let mut id: Option<String> = None;
            let mut lines = None;
            let mut json_out = false;
            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--lines"
                    || tok.starts_with("--lines=")
                    || tok == "-n"
                    || tok.starts_with("-n=")
                {
                    let flag = if tok.starts_with("-n") { "-n" } else { "--lines" };
                    lines = Some(parse_usize_flag(tokens, &mut i, flag)?);
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else if tok.starts_with('-') {
                    return Err(format!("Unknown flag for `jobs logs`: '{tok}'"));
                } else {
                    if id.is_some() {
                        return Err(format!(
                            "Unexpected extra argument for `jobs logs`: '{tok}'"
                        ));
                    }
                    id = Some(tok.to_string());
                }
                i += 1;
            }
            let Some(target_id) = id.filter(|s| !s.trim().is_empty()) else {
                return Err("`jobs logs` requires a job `<id>`".to_string());
            };
            Ok(CliCommand::JobsLogs {
                id: target_id,
                lines,
                json: json_out,
            })
        }
        "start" => match parse_single_job_id_subcommand(&tokens[1..], "start")? {
            None => Ok(CliCommand::Help),
            Some((id, json)) => Ok(CliCommand::JobsStart { id, json }),
        },
        "stop" => match parse_single_job_id_subcommand(&tokens[1..], "stop")? {
            None => Ok(CliCommand::Help),
            Some((id, json)) => Ok(CliCommand::JobsStop { id, json }),
        },
        "restart" => match parse_single_job_id_subcommand(&tokens[1..], "restart")? {
            None => Ok(CliCommand::Help),
            Some((id, json)) => Ok(CliCommand::JobsRestart { id, json }),
        },
        "run" => {
            let mut id: Option<String> = None;
            let mut args: Vec<String> = Vec::new();
            let mut json_out = false;
            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if id.is_none() {
                    if tok == "--help" || tok == "-h" {
                        return Ok(CliCommand::Help);
                    } else if tok == "--json" {
                        json_out = true;
                    } else if tok.starts_with('-') {
                        return Err(format!("Unknown flag for `jobs run`: '{tok}'"));
                    } else {
                        id = Some(tok.to_string());
                    }
                } else {
                    if tok == "--" && args.is_empty() {
                        i += 1;
                        while i < tokens.len() {
                            args.push(tokens[i].to_string());
                            i += 1;
                        }
                        break;
                    }
                    args.push(tok.to_string());
                }
                i += 1;
            }
            let Some(target_id) = id.filter(|s| !s.trim().is_empty()) else {
                return Err("`jobs run` requires a job `<id>`".to_string());
            };
            Ok(CliCommand::JobsRun {
                id: target_id,
                args,
                json: json_out,
            })
        }
        "test" => {
            let mut id: Option<String> = None;
            let mut method: Option<String> = None;
            let mut path: Option<String> = None;
            let mut body: Option<String> = None;
            let mut headers: Vec<(String, String)> = Vec::new();
            let mut tool: Option<String> = None;
            let mut args_json: Option<String> = None;
            let mut timeout_ms: Option<u64> = None;
            let mut json_out = false;

            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--method" || tok.starts_with("--method=") {
                    let val = next_flag_value(tokens, &mut i, "--method")?.to_ascii_uppercase();
                    if !matches!(
                        val.as_str(),
                        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
                    ) {
                        return Err(format!(
                            "Invalid `--method` value '{val}': expected GET, POST, PUT, PATCH, DELETE, HEAD, or OPTIONS"
                        ));
                    }
                    method = Some(val);
                } else if tok == "--path" || tok.starts_with("--path=") {
                    let val = next_flag_value(tokens, &mut i, "--path")?;
                    path = Some(val.to_string());
                } else if tok == "--body" || tok.starts_with("--body=") {
                    let val = next_flag_value(tokens, &mut i, "--body")?;
                    body = Some(val.to_string());
                } else if tok == "--header"
                    || tok.starts_with("--header=")
                    || tok == "-H"
                    || tok.starts_with("-H=")
                {
                    let flag = if tok.starts_with("-H") { "-H" } else { "--header" };
                    let raw_hdr = next_flag_value(tokens, &mut i, flag)?;
                    let Some((k, v)) = raw_hdr.split_once(':') else {
                        return Err(format!(
                            "Invalid `{flag}` value '{raw_hdr}': expected 'Name: Value'"
                        ));
                    };
                    let key = k.trim();
                    if key.is_empty() {
                        return Err(format!("Invalid `{flag}`: header name must not be empty"));
                    }
                    headers.push((key.to_string(), v.trim().to_string()));
                } else if tok == "--tool" || tok.starts_with("--tool=") {
                    let val = next_flag_value(tokens, &mut i, "--tool")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--tool` requires a non-empty MCP tool name".to_string());
                    }
                    tool = Some(val.to_string());
                } else if tok == "--args" || tok.starts_with("--args=") {
                    let raw = next_flag_value(tokens, &mut i, "--args")?;
                    let parsed: Value = serde_json::from_str(raw)
                        .map_err(|e| format!("Invalid JSON for `--args`: {e}"))?;
                    if !parsed.is_object() {
                        return Err("Flag `--args` must be a JSON object (e.g. '{\"key\":\"val\"}')".to_string());
                    }
                    args_json = Some(raw.to_string());
                } else if tok == "--timeout" || tok.starts_with("--timeout=") {
                    let ms = parse_u64_flag(tokens, &mut i, "--timeout")?;
                    if ms == 0 {
                        return Err("Flag `--timeout` must be >= 1 ms".to_string());
                    }
                    timeout_ms = Some(ms);
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else if tok.starts_with('-') {
                    return Err(format!("Unknown flag for `jobs test`: '{tok}'"));
                } else {
                    if id.is_some() {
                        return Err(format!(
                            "Unexpected extra argument for `jobs test`: '{tok}'"
                        ));
                    }
                    id = Some(tok.to_string());
                }
                i += 1;
            }
            let Some(target_id) = id.filter(|s| !s.trim().is_empty()) else {
                return Err("`jobs test` requires a job `<id>`".to_string());
            };
            Ok(CliCommand::JobsTest {
                id: target_id,
                method,
                path,
                body,
                headers,
                tool,
                args_json,
                timeout_ms,
                json: json_out,
            })
        }
        "register" => parse_jobs_register_subcommand(&tokens[1..]),
        "unregister" => match parse_single_job_id_subcommand(&tokens[1..], "unregister")? {
            None => Ok(CliCommand::Help),
            Some((id, json)) => Ok(CliCommand::JobsUnregister { id, json }),
        },
        other => Err(format!(
            "Unknown `jobs` subcommand: '{other}' (expected `list`, `status`, `logs`, `start`, `stop`, `restart`, `run`, `test`, `register`, or `unregister`)"
        )),
    }
}

fn parse_gateway_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let Some(&sub) = tokens.first() else {
        return Err(
            "Missing `gateway` subcommand (expected `status`, `clients`, `tools`, `call`, `refresh`, or `policy`)"
                .to_string(),
        );
    };

    match sub {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "clients" => {
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other => {
                        return Err(format!("Unknown argument for `gateway clients`: '{other}'"));
                    }
                }
            }
            Ok(CliCommand::GatewayClients { json: json_out })
        }
        "status" => {
            let mut profile = None;
            let mut json_out = false;
            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--profile" || tok.starts_with("--profile=") {
                    let val = next_flag_value(tokens, &mut i, "--profile")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--profile` requires a non-empty value".to_string());
                    }
                    profile = Some(val.to_string());
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else {
                    return Err(format!("Unknown argument for `gateway status`: '{tok}'"));
                }
                i += 1;
            }
            Ok(CliCommand::GatewayStatus {
                profile,
                json: json_out,
            })
        }
        "tools" => {
            let mut query: Option<String> = None;
            let mut server: Option<String> = None;
            let mut limit: Option<usize> = None;
            let mut profile: Option<String> = None;
            let mut json_out = false;

            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--server" || tok.starts_with("--server=") {
                    let val = next_flag_value(tokens, &mut i, "--server")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--server` requires a non-empty value".to_string());
                    }
                    server = Some(val.to_string());
                } else if tok == "--query" || tok.starts_with("--query=") {
                    query = Some(next_flag_value(tokens, &mut i, "--query")?.to_string());
                } else if tok == "--limit" || tok.starts_with("--limit=") {
                    let n = parse_usize_flag(tokens, &mut i, "--limit")?;
                    if n == 0 {
                        return Err("Flag `--limit` must be >= 1".to_string());
                    }
                    limit = Some(n);
                } else if tok == "--profile" || tok.starts_with("--profile=") {
                    let val = next_flag_value(tokens, &mut i, "--profile")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--profile` requires a non-empty value".to_string());
                    }
                    profile = Some(val.to_string());
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else if tok.starts_with('-') {
                    return Err(format!("Unknown flag for `gateway tools`: '{tok}'"));
                } else {
                    if query.is_some() {
                        return Err(format!(
                            "Unexpected extra argument for `gateway tools`: '{tok}'"
                        ));
                    }
                    query = Some(tok.to_string());
                }
                i += 1;
            }
            Ok(CliCommand::GatewayTools {
                query,
                server,
                limit,
                profile,
                json: json_out,
            })
        }
        "call" => {
            let mut server: Option<String> = None;
            let mut tool: Option<String> = None;
            let mut args_json: Option<String> = None;
            let mut profile: Option<String> = None;
            let mut json_out = false;

            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--args" || tok.starts_with("--args=") {
                    let raw = next_flag_value(tokens, &mut i, "--args")?;
                    let parsed: Value = serde_json::from_str(raw)
                        .map_err(|e| format!("Invalid JSON for `--args`: {e}"))?;
                    if !parsed.is_object() {
                        return Err(
                            "Flag `--args` must be a JSON object (e.g. '{\"key\":\"val\"}')"
                                .to_string(),
                        );
                    }
                    args_json = Some(raw.to_string());
                } else if tok == "--profile" || tok.starts_with("--profile=") {
                    let val = next_flag_value(tokens, &mut i, "--profile")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--profile` requires a non-empty value".to_string());
                    }
                    profile = Some(val.to_string());
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else if tok.starts_with('-') {
                    return Err(format!("Unknown flag for `gateway call`: '{tok}'"));
                } else if server.is_none() {
                    server = Some(tok.to_string());
                } else if tool.is_none() {
                    tool = Some(tok.to_string());
                } else {
                    return Err(format!(
                        "Unexpected extra argument for `gateway call`: '{tok}'"
                    ));
                }
                i += 1;
            }

            let Some(srv_id) = server.filter(|s| !s.trim().is_empty()) else {
                return Err("`gateway call` requires `<server_id> <tool>`".to_string());
            };
            let Some(tool_name) = tool.filter(|s| !s.trim().is_empty()) else {
                return Err("`gateway call` requires `<server_id> <tool>`".to_string());
            };

            Ok(CliCommand::GatewayCall {
                server: srv_id,
                tool: tool_name,
                args_json,
                profile,
                json: json_out,
            })
        }
        "refresh" => {
            let mut id: Option<String> = None;
            let mut profile: Option<String> = None;
            let mut json_out = false;

            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--profile" || tok.starts_with("--profile=") {
                    let val = next_flag_value(tokens, &mut i, "--profile")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--profile` requires a non-empty value".to_string());
                    }
                    profile = Some(val.to_string());
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else if tok.starts_with('-') {
                    return Err(format!("Unknown flag for `gateway refresh`: '{tok}'"));
                } else {
                    if id.is_some() {
                        return Err(format!(
                            "Unexpected extra argument for `gateway refresh`: '{tok}'"
                        ));
                    }
                    id = Some(tok.to_string());
                }
                i += 1;
            }

            Ok(CliCommand::GatewayRefresh {
                id,
                profile,
                json: json_out,
            })
        }
        "policy" => parse_gateway_policy_command(&tokens[1..]),
        other => Err(format!(
            "Unknown `gateway` subcommand: '{other}' (expected `status`, `clients`, `tools`, `call`, `refresh`, or `policy`)"
        )),
    }
}

fn parse_gateway_policy_command(tokens: &[&str]) -> Result<CliCommand, String> {
    let Some(&sub) = tokens.first() else {
        return Err(
            "Missing `gateway policy` subcommand (expected `show`, `schema`, `validate`, `apply`, or `check`)"
                .to_string(),
        );
    };

    match sub {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "show" => {
            let mut json_out = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other => {
                        return Err(format!(
                            "Unknown argument for `gateway policy show`: '{other}'"
                        ));
                    }
                }
            }
            Ok(CliCommand::GatewayPolicyShow { json: json_out })
        }
        "schema" => {
            let mut write = false;
            for &tok in &tokens[1..] {
                match tok {
                    "--write" => write = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other => {
                        return Err(format!(
                            "Unknown argument for `gateway policy schema`: '{other}'"
                        ));
                    }
                }
            }
            Ok(CliCommand::GatewayPolicySchema { write })
        }
        "validate" => {
            let mut file: Option<String> = None;
            let mut from_stdin = false;
            let mut json_out = false;

            for &tok in &tokens[1..] {
                match tok {
                    "--stdin" => from_stdin = true,
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "Unknown flag for `gateway policy validate`: '{other}'"
                        ));
                    }
                    val => {
                        if file.is_some() {
                            return Err(format!(
                                "Unexpected extra argument for `gateway policy validate`: '{val}'"
                            ));
                        }
                        let trimmed = val.trim();
                        if trimmed.is_empty() {
                            return Err(
                                "`gateway policy validate` file path must not be empty".to_string(),
                            );
                        }
                        file = Some(trimmed.to_string());
                    }
                }
            }

            if file.is_some() && from_stdin {
                return Err(
                    "Cannot combine a `<file>` path with `--stdin` for `gateway policy validate`"
                        .to_string(),
                );
            }

            Ok(CliCommand::GatewayPolicyValidate {
                file,
                from_stdin,
                json: json_out,
            })
        }
        "apply" => {
            let mut file: Option<String> = None;
            let mut from_stdin = false;
            let mut json_out = false;

            for &tok in &tokens[1..] {
                match tok {
                    "--stdin" => from_stdin = true,
                    "--json" => json_out = true,
                    "--help" | "-h" => return Ok(CliCommand::Help),
                    other if other.starts_with('-') => {
                        return Err(format!(
                            "Unknown flag for `gateway policy apply`: '{other}'"
                        ));
                    }
                    val => {
                        if file.is_some() {
                            return Err(format!(
                                "Unexpected extra argument for `gateway policy apply`: '{val}'"
                            ));
                        }
                        let trimmed = val.trim();
                        if trimmed.is_empty() {
                            return Err(
                                "`gateway policy apply` file path must not be empty".to_string(),
                            );
                        }
                        file = Some(trimmed.to_string());
                    }
                }
            }

            if file.is_some() && from_stdin {
                return Err(
                    "Cannot combine a `<file>` path with `--stdin` for `gateway policy apply`"
                        .to_string(),
                );
            }
            if file.is_none() && !from_stdin {
                return Err(
                    "`gateway policy apply` requires a `<file>` path or `--stdin`".to_string(),
                );
            }

            Ok(CliCommand::GatewayPolicyApply {
                file,
                from_stdin,
                json: json_out,
            })
        }
        "check" => {
            let mut client: Option<String> = None;
            let mut service: Option<String> = None;
            let mut tool: Option<String> = None;
            let mut policy_file: Option<String> = None;
            let mut json_out = false;

            let mut i = 1;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok == "--json" {
                    json_out = true;
                } else if tok == "--client" || tok.starts_with("--client=") {
                    let val = next_flag_value(tokens, &mut i, "--client")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--client` requires a non-empty value".to_string());
                    }
                    client = Some(val.to_string());
                } else if tok == "--service" || tok.starts_with("--service=") {
                    let val = next_flag_value(tokens, &mut i, "--service")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--service` requires a non-empty value".to_string());
                    }
                    service = Some(val.to_string());
                } else if tok == "--tool" || tok.starts_with("--tool=") {
                    let val = next_flag_value(tokens, &mut i, "--tool")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--tool` requires a non-empty value".to_string());
                    }
                    tool = Some(val.to_string());
                } else if tok == "--policy" || tok.starts_with("--policy=") {
                    let val = next_flag_value(tokens, &mut i, "--policy")?.trim();
                    if val.is_empty() {
                        return Err("Flag `--policy` requires a non-empty file path".to_string());
                    }
                    policy_file = Some(val.to_string());
                } else if tok == "--help" || tok == "-h" {
                    return Ok(CliCommand::Help);
                } else {
                    return Err(format!(
                        "Unknown argument for `gateway policy check`: '{tok}'"
                    ));
                }
                i += 1;
            }

            let Some(client_name) = client else {
                return Err("`gateway policy check` requires `--client <name>`".to_string());
            };
            let Some(service_id) = service else {
                return Err("`gateway policy check` requires `--service <id>`".to_string());
            };
            let Some(tool_name) = tool else {
                return Err("`gateway policy check` requires `--tool <tool>`".to_string());
            };

            Ok(CliCommand::GatewayPolicyCheck {
                client: client_name,
                service: service_id,
                tool: tool_name,
                policy_file,
                json: json_out,
            })
        }
        other => Err(format!(
            "Unknown `gateway policy` subcommand: '{other}' (expected `show`, `schema`, `validate`, `apply`, or `check`)"
        )),
    }
}

// ============================================================================
// CLI Execution & Output Formatting
// ============================================================================

fn execute_cli_command(cmd: CliCommand) -> i32 {
    match cmd {
        CliCommand::Help => {
            print!("{}", help_text());
            0
        }
        CliCommand::Version { json } => {
            let ver = env!("CARGO_PKG_VERSION");
            if json {
                let method = detect_install_method(TachyonApp::Hub);
                print_pretty_json(&json!({
                    "cli": "tyhub",
                    "app": "TachyonHub",
                    "version": ver,
                    "install_method": method,
                    "config_dir": config_dir(),
                    "services_dir": services_dropin_dir(),
                    "providers_dir": providers_dir(),
                    "policies_dir": policies_dropin_dir(),
                }));
            } else {
                println!("tyhub {ver}");
            }
            0
        }
        CliCommand::Update {
            check_only,
            apps,
            channel,
            open_page,
            json,
        } => execute_update_cli(check_only, &apps, channel, open_page, json),
        CliCommand::ConfigPaths { json } => execute_config_paths_cli(json),
        CliCommand::ConfigInit { json } => execute_config_init_cli(json),
        CliCommand::ConfigValidate { json } => execute_config_validate_cli(json),
        CliCommand::McpStdio { profile } => run_mcp_stdio_server(profile.as_deref()),
        CliCommand::Status { json } => match send_ipc_request("ping", json!({})) {
            Ok(val) => {
                if json {
                    print_pretty_json(&val);
                } else {
                    print_status_human(&val);
                }
                0
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        },
        CliCommand::Overview { json } => match send_ipc_request("mac_overview", json!({})) {
            Ok(val) => {
                if json {
                    print_pretty_json(&val);
                } else {
                    print_overview_human(&val);
                }
                0
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        },
        CliCommand::Search {
            query,
            scopes,
            kinds,
            limit,
            profile,
            json,
        } => {
            let mut params = serde_json::Map::new();
            params.insert("query".to_string(), Value::String(query));
            if !scopes.is_empty() {
                params.insert("scopes".to_string(), json!(scopes));
            }
            if !kinds.is_empty() {
                params.insert("kinds".to_string(), json!(kinds));
            }
            if let Some(n) = limit {
                params.insert("limit".to_string(), json!(n));
            }
            if let Some(p) = profile {
                params.insert("profile".to_string(), Value::String(p));
            }
            match send_ipc_request("hub_search", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_hub_search_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::ActivityList {
            provider,
            state,
            query,
            limit,
            json,
        } => {
            let mut params = serde_json::Map::new();
            if let Some(p) = provider {
                params.insert("provider".to_string(), Value::String(p));
            }
            if let Some(s) = state {
                params.insert("state".to_string(), Value::String(s));
            }
            if let Some(q) = query {
                params.insert("query".to_string(), Value::String(q));
            }
            if let Some(n) = limit {
                params.insert("limit".to_string(), json!(n));
            }
            match send_ipc_request("list_activities", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_activities_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::ActivityProviders { json } => {
            match send_ipc_request("list_providers", json!({})) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_providers_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::ActivityFocus { id, json } => {
            match send_ipc_request("focus_activity", json!({ "id": id })) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        let msg = val["message"].as_str().unwrap_or("Focused");
                        println!("{msg}");
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::Tasks {
            all,
            sort,
            limit,
            json,
        } => {
            let mut params = serde_json::Map::new();
            params.insert(
                "view".to_string(),
                Value::String(if all { "all" } else { "apps" }.to_string()),
            );
            if let Some(s) = sort {
                params.insert("sort".to_string(), Value::String(s));
            }
            if let Some(n) = limit {
                params.insert("limit".to_string(), json!(n));
            }
            match send_ipc_request("get_system_tasks", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_tasks_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::DiskSummary { json } => match send_ipc_request("disk_volume_summary", json!({}))
        {
            Ok(val) => {
                if json {
                    print_pretty_json(&val);
                } else {
                    print_disk_summary_human(&val);
                }
                0
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        },
        CliCommand::DiskUsage {
            path,
            limit,
            sort,
            json,
        } => {
            let mut params = serde_json::Map::new();
            if let Some(p) = path {
                params.insert("path".to_string(), Value::String(p));
            }
            if let Some(n) = limit {
                params.insert("limit".to_string(), json!(n));
            }
            if let Some(s) = sort {
                params.insert("sort".to_string(), Value::String(s));
            }
            match send_ipc_request("disk_usage_breakdown", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_disk_usage_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::DiskDiagnose { json } => {
            match send_ipc_request("disk_cleanup_diagnose", json!({})) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_disk_diagnose_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::Shots { limit, json } => {
            let mut params = serde_json::Map::new();
            if let Some(n) = limit {
                params.insert("limit".to_string(), json!(n));
            }
            match send_ipc_request("list_recent_shots", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_shots_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::Clipboard { query, limit, json } => {
            let mut params = serde_json::Map::new();
            if let Some(q) = query {
                params.insert("query".to_string(), Value::String(q));
            }
            if let Some(n) = limit {
                params.insert("limit".to_string(), json!(n));
            }
            match send_ipc_request("list_clipboard", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_clipboard_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::JobsList {
            kind,
            probe_ports,
            json,
        } => {
            let mut params = serde_json::Map::new();
            if let Some(ref k) = kind {
                params.insert("kind".to_string(), Value::String(k.clone()));
            }
            params.insert("probe_ports".to_string(), Value::Bool(probe_ports));
            match send_ipc_request("list_jobs", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_jobs_list_human(&val);
                    }
                    0
                }
                Err(err) if is_ipc_unavailable(&err) => {
                    if !json {
                        eprintln!(
                            "Note: TachyonHub.app is not running — showing local jobs registry & port probes."
                        );
                    }
                    let val = build_local_jobs_list_json(kind.as_deref(), probe_ports);
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_jobs_list_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::JobsStatus {
            id,
            probe_port,
            json,
        } => match send_ipc_request(
            "get_job_status",
            json!({ "id": id, "probe_port": probe_port }),
        ) {
            Ok(val) => {
                if json {
                    print_pretty_json(&val);
                } else {
                    print_job_status_human(&val);
                }
                0
            }
            Err(err) if is_ipc_unavailable(&err) => {
                if !json {
                    eprintln!(
                        "Note: TachyonHub.app is not running — showing local job config & port probe."
                    );
                }
                match build_local_job_status_json(&id, probe_port) {
                    Ok(val) => {
                        if json {
                            print_pretty_json(&val);
                        } else {
                            print_job_status_human(&val);
                        }
                        0
                    }
                    Err(msg) => {
                        eprintln!("{msg}");
                        1
                    }
                }
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        },
        CliCommand::JobsLogs { id, lines, json } => {
            let requested = lines.unwrap_or(100).clamp(1, 500);
            match send_ipc_request("get_job_logs", json!({ "id": id, "lines": requested })) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_job_logs_human(&val);
                    }
                    0
                }
                Err(err) if is_ipc_unavailable(&err) => {
                    if !json {
                        eprintln!(
                            "Note: TachyonHub.app is not running — reading local job log file directly."
                        );
                    }
                    match build_local_job_logs_json(&id, requested) {
                        Ok(val) => {
                            if json {
                                print_pretty_json(&val);
                            } else {
                                print_job_logs_human(&val);
                            }
                            0
                        }
                        Err(msg) => {
                            eprintln!("{msg}");
                            1
                        }
                    }
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::JobsStart { id, json } => {
            execute_job_control_ipc("start_job", json!({ "id": id }), json)
        }
        CliCommand::JobsStop { id, json } => {
            execute_job_control_ipc("stop_job", json!({ "id": id }), json)
        }
        CliCommand::JobsRestart { id, json } => {
            execute_job_control_ipc("restart_job", json!({ "id": id }), json)
        }
        CliCommand::JobsRun { id, args, json } => {
            match send_ipc_request("run_job", json!({ "id": id, "args": args })) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_job_run_human(&val);
                    }
                    if val.get("success").and_then(|v| v.as_bool()) == Some(false) {
                        1
                    } else {
                        0
                    }
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::JobsTest {
            id,
            method,
            path,
            body,
            headers,
            tool,
            args_json,
            timeout_ms,
            json,
        } => execute_job_test_cli(
            &id,
            method,
            path,
            body,
            headers,
            tool,
            args_json,
            timeout_ms,
            json,
        ),
        CliCommand::JobsRegister {
            json_payload,
            from_stdin,
            id,
            title,
            kind,
            command,
            cwd,
            port,
            health_path,
            mcp_transport,
            mcp_endpoint_path,
            cron_expr,
            cron_enabled,
            env,
            icon,
            icon_path,
            description,
            keep_alive_on_quit,
            gateway_expose,
            standby,
            json_out,
        } => {
            let raw_json = if from_stdin {
                let mut buf = String::new();
                if let Err(err) = io::stdin().read_to_string(&mut buf) {
                    eprintln!("error: failed to read JSON from stdin: {err}");
                    return 1;
                }
                if buf.trim().is_empty() {
                    eprintln!("error: no JSON input received on stdin");
                    return 1;
                }
                Some(buf)
            } else {
                json_payload
            };
            let payload = match build_register_job_payload(
                raw_json.as_deref(),
                id,
                title,
                kind,
                command,
                cwd,
                port,
                health_path,
                mcp_transport,
                mcp_endpoint_path,
                cron_expr,
                cron_enabled,
                env,
                icon,
                icon_path,
                description,
                keep_alive_on_quit,
                gateway_expose,
                standby,
            ) {
                Ok(v) => v,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return 1;
                }
            };
            execute_job_register_cli(payload, json_out)
        }
        CliCommand::JobsUnregister { id, json } => execute_job_unregister_cli(&id, json),
        CliCommand::GatewayClients { json } => execute_gateway_clients_cli(json),
        CliCommand::GatewayStatus { profile, json } => {
            let mut params = serde_json::Map::new();
            if let Some(p) = profile {
                params.insert("profile".to_string(), Value::String(p));
            }
            match send_ipc_request("gateway_status", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_gateway_status_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::GatewayTools {
            query,
            server,
            limit,
            profile,
            json,
        } => {
            let mut params = serde_json::Map::new();
            if let Some(q) = query {
                params.insert("query".to_string(), Value::String(q));
            }
            if let Some(s) = server {
                params.insert("server".to_string(), Value::String(s));
            }
            if let Some(n) = limit {
                params.insert("limit".to_string(), json!(n));
            }
            if let Some(p) = profile {
                params.insert("profile".to_string(), Value::String(p));
            }
            match send_ipc_request("gateway_search_tools", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_gateway_tools_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::GatewayCall {
            server,
            tool,
            args_json,
            profile,
            json,
        } => {
            let arguments = args_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_else(|| json!({}));
            let mut params = serde_json::Map::new();
            params.insert("server".to_string(), Value::String(server));
            params.insert("tool".to_string(), Value::String(tool));
            params.insert("arguments".to_string(), arguments);
            if let Some(p) = profile {
                params.insert("profile".to_string(), Value::String(p));
            }
            match send_ipc_request("gateway_call_tool", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_gateway_call_human(&val);
                    }
                    if val["is_error"].as_bool().unwrap_or(false) {
                        1
                    } else {
                        0
                    }
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::GatewayRefresh { id, profile, json } => {
            let mut params = serde_json::Map::new();
            if let Some(job_id) = id {
                params.insert("id".to_string(), Value::String(job_id));
            }
            if let Some(p) = profile {
                params.insert("profile".to_string(), Value::String(p));
            }
            match send_ipc_request("gateway_refresh", Value::Object(params)) {
                Ok(val) => {
                    if json {
                        print_pretty_json(&val);
                    } else {
                        print_gateway_refresh_human(&val);
                    }
                    0
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        CliCommand::GatewayPolicyShow { json } => execute_gateway_policy_show_cli(json),
        CliCommand::GatewayPolicySchema { write } => execute_gateway_policy_schema_cli(write),
        CliCommand::GatewayPolicyValidate {
            file,
            from_stdin,
            json,
        } => execute_gateway_policy_validate_cli(file.as_deref(), from_stdin, json),
        CliCommand::GatewayPolicyApply {
            file,
            from_stdin,
            json,
        } => execute_gateway_policy_apply_cli(file.as_deref(), from_stdin, json),
        CliCommand::GatewayPolicyCheck {
            client,
            service,
            tool,
            policy_file,
            json,
        } => execute_gateway_policy_check_cli(
            &client,
            &service,
            &tool,
            policy_file.as_deref(),
            json,
        ),
    }
}

fn is_ipc_unavailable(err: &str) -> bool {
    err.contains(MCP_UNAVAILABLE_MESSAGE)
}

fn parse_job_kind_str(raw: &str) -> Option<JobKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "one_shot" | "oneshot" | "one-shot" => Some(JobKind::OneShot),
        "server" => Some(JobKind::Server),
        "mcp" => Some(JobKind::Mcp),
        "cron" => Some(JobKind::Cron),
        _ => None,
    }
}

fn build_local_jobs_list_json(kind: Option<&str>, probe_ports: bool) -> Value {
    let cfg = FeatherHubConfig::load();
    let kind_filter = kind.and_then(parse_job_kind_str);
    let all_jobs: Vec<JobDef> = jobs::load_all_jobs(&cfg)
        .into_iter()
        .filter(|j| kind_filter.is_none_or(|k| j.kind == k))
        .collect();
    let sup = JobSupervisor::new();
    let statuses = sup.snapshot_statuses(&all_jobs, probe_ports);
    let redact = cfg.agent_api.redact_secrets;
    let items: Vec<Value> = all_jobs
        .iter()
        .map(|job| {
            let st = statuses
                .get(&job.id)
                .cloned()
                .unwrap_or_else(|| sup.status_for_job(job, false));
            job_summary_json(job, &st, redact)
        })
        .collect();
    let total = items.len();
    json!({
        "jobs": items,
        "total": total,
        "offline_fallback": true,
    })
}

fn build_local_job_status_json(id: &str, probe_port: bool) -> Result<Value, String> {
    let cfg = FeatherHubConfig::load();
    let all_jobs = jobs::load_all_jobs(&cfg);
    let job = all_jobs
        .iter()
        .find(|j| j.id == id)
        .ok_or_else(|| format!("Job not found: '{id}'"))?;
    let sup = JobSupervisor::new();
    let status = sup.status_for_job(job, probe_port);
    Ok(json!({
        "job": job_summary_json(job, &status, cfg.agent_api.redact_secrets),
        "status": status,
        "offline_fallback": true,
    }))
}

fn build_local_job_logs_json(id: &str, lines: usize) -> Result<Value, String> {
    let cfg = FeatherHubConfig::load();
    let all_jobs = jobs::load_all_jobs(&cfg);
    let job = all_jobs
        .iter()
        .find(|j| j.id == id)
        .ok_or_else(|| format!("Job not found: '{id}'"))?;
    let sup = JobSupervisor::new();
    let raw = sup.read_log_tail(&job.id, lines, 128_000);
    let logs = if cfg.agent_api.redact_secrets {
        crate::policy::redact_secret_patterns(&raw)
    } else {
        raw
    };
    let line_count = if logs.is_empty() {
        0
    } else {
        logs.lines().count()
    };
    Ok(json!({
        "id": job.id,
        "title": job.title,
        "lines_requested": lines,
        "line_count": line_count,
        "logs": logs,
        "offline_fallback": true,
    }))
}

fn execute_job_control_ipc(method: &str, params: Value, json_out: bool) -> i32 {
    match send_ipc_request(method, params) {
        Ok(val) => {
            if json_out {
                print_pretty_json(&val);
            } else {
                let msg = val["message"].as_str().unwrap_or("OK");
                let state = format_job_state_short(&val["status"]);
                println!("{msg}  [{state}]");
            }
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_job_test_cli(
    id: &str,
    method: Option<String>,
    path: Option<String>,
    body: Option<String>,
    headers: Vec<(String, String)>,
    tool: Option<String>,
    args_json: Option<String>,
    timeout_ms: Option<u64>,
    json_out: bool,
) -> i32 {
    if let Some(tool_name) = tool {
        let arguments = args_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or_else(|| json!({}));
        let mut params = serde_json::Map::new();
        params.insert("id".to_string(), Value::String(id.to_string()));
        params.insert("tool".to_string(), Value::String(tool_name));
        params.insert("arguments".to_string(), arguments);
        if let Some(ms) = timeout_ms {
            params.insert("timeout_ms".to_string(), json!(ms));
        }
        return match send_ipc_request("call_job_mcp_tool", Value::Object(params)) {
            Ok(val) => {
                if json_out {
                    print_pretty_json(&val);
                } else {
                    print_job_mcp_call_human(&val);
                }
                if val["is_error"].as_bool().unwrap_or(false) {
                    1
                } else {
                    0
                }
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        };
    }

    let explicit_http =
        method.is_some() || path.is_some() || body.is_some() || !headers.is_empty();
    let is_mcp = if explicit_http {
        false
    } else {
        let cfg = FeatherHubConfig::load();
        jobs::load_all_jobs(&cfg)
            .iter()
            .find(|j| j.id == id)
            .is_some_and(|j| j.kind == JobKind::Mcp)
    };

    if is_mcp {
        let mut params = serde_json::Map::new();
        params.insert("id".to_string(), Value::String(id.to_string()));
        if let Some(ms) = timeout_ms {
            params.insert("timeout_ms".to_string(), json!(ms));
        }
        match send_ipc_request("probe_job_mcp", Value::Object(params)) {
            Ok(val) => {
                if json_out {
                    print_pretty_json(&val);
                } else {
                    print_job_mcp_probe_human(&val);
                }
                0
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        }
    } else {
        let mut params = serde_json::Map::new();
        params.insert("id".to_string(), Value::String(id.to_string()));
        if let Some(m) = method {
            params.insert("method".to_string(), Value::String(m));
        }
        if let Some(p) = path {
            params.insert("path".to_string(), Value::String(p));
        }
        if let Some(b) = body {
            params.insert("body".to_string(), Value::String(b));
        }
        if !headers.is_empty() {
            params.insert("headers".to_string(), json!(headers));
        }
        if let Some(ms) = timeout_ms {
            params.insert("timeout_ms".to_string(), json!(ms));
        }
        match send_ipc_request("probe_job_http", Value::Object(params)) {
            Ok(val) => {
                if json_out {
                    print_pretty_json(&val);
                } else {
                    print_job_http_probe_human(&val);
                }
                0
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_register_job_payload(
    raw_json: Option<&str>,
    id: Option<String>,
    title: Option<String>,
    kind: Option<String>,
    command: Option<String>,
    cwd: Option<String>,
    port: Option<u16>,
    health_path: Option<String>,
    mcp_transport: Option<String>,
    mcp_endpoint_path: Option<String>,
    cron_expr: Option<String>,
    cron_enabled: bool,
    env: Vec<(String, String)>,
    icon: Option<String>,
    icon_path: Option<String>,
    description: Option<String>,
    keep_alive_on_quit: bool,
    gateway_expose: Option<String>,
    standby: bool,
) -> Result<Value, String> {
    let mut root: Value = if let Some(raw) = raw_json {
        let parsed: Value =
            serde_json::from_str(raw).map_err(|e| format!("Invalid JSON payload: {e}"))?;
        if !parsed.is_object() {
            return Err("Job registration payload must be a JSON object".to_string());
        }
        parsed
    } else {
        json!({})
    };

    let target_obj = if root.get("job").is_some_and(|v| v.is_object()) {
        root.get_mut("job").and_then(|v| v.as_object_mut()).unwrap()
    } else {
        root.as_object_mut().unwrap()
    };

    if let Some(v) = id {
        target_obj.insert("id".to_string(), Value::String(v));
    }
    if let Some(v) = title {
        target_obj.insert("title".to_string(), Value::String(v));
    }
    if let Some(v) = kind {
        target_obj.insert("kind".to_string(), Value::String(v));
    } else if raw_json.is_none() && !target_obj.contains_key("kind") {
        target_obj.insert("kind".to_string(), Value::String("one_shot".to_string()));
    }
    if let Some(v) = command {
        target_obj.insert("command".to_string(), Value::String(v));
    }
    if let Some(v) = cwd {
        target_obj.insert("cwd".to_string(), Value::String(v));
    }
    if let Some(p) = port {
        target_obj.insert("port".to_string(), json!(p));
    }
    if let Some(v) = health_path {
        target_obj.insert("health_path".to_string(), Value::String(v));
    }
    if let Some(v) = mcp_transport {
        target_obj.insert("mcp_transport".to_string(), Value::String(v));
    }
    if let Some(v) = mcp_endpoint_path {
        target_obj.insert("mcp_endpoint_path".to_string(), Value::String(v));
    }
    if let Some(v) = cron_expr {
        target_obj.insert("cron_expr".to_string(), Value::String(v));
    }
    if cron_enabled {
        target_obj.insert("cron_enabled".to_string(), Value::Bool(true));
    }
    if !env.is_empty() {
        let mut env_map = serde_json::Map::new();
        if let Some(existing_env) = target_obj.get("env") {
            if let Some(obj) = existing_env.as_object() {
                for (k, v) in obj {
                    env_map.insert(k.clone(), v.clone());
                }
            } else if let Some(arr) = existing_env.as_array() {
                for pair in arr {
                    if let Some(items) = pair.as_array()
                        && items.len() == 2
                        && let (Some(k), Some(v)) = (items[0].as_str(), items[1].as_str())
                    {
                        env_map.insert(k.to_string(), Value::String(v.to_string()));
                    }
                }
            }
        }
        for (k, v) in env {
            env_map.insert(k, Value::String(v));
        }
        target_obj.insert("env".to_string(), Value::Object(env_map));
    }
    if let Some(v) = icon {
        target_obj.insert("icon".to_string(), Value::String(v));
    }
    if let Some(v) = icon_path {
        target_obj.insert("icon_path".to_string(), Value::String(v));
    }
    if let Some(v) = description {
        target_obj.insert("description".to_string(), Value::String(v));
    }
    if keep_alive_on_quit {
        target_obj.insert("keep_alive_on_quit".to_string(), Value::Bool(true));
    }
    if let Some(v) = gateway_expose {
        target_obj.insert("gateway_expose".to_string(), Value::String(v));
    }
    if standby {
        target_obj.insert("standby".to_string(), Value::Bool(true));
    }

    // Validate shape upfront before contacting IPC or writing locally.
    let _ = parse_job_def_from_json(&root, &[])?;
    Ok(root)
}

fn register_job_locally_in(payload: &Value, store_path: &Path) -> Result<Value, String> {
    let existing = jobs::load_declarative_jobs_from(store_path);
    let job = parse_job_def_from_json(payload, &existing)?;
    let existed = existing.iter().any(|j| j.id == job.id);
    let saved_all = jobs::upsert_job_in(store_path, job.clone())?;
    let saved = saved_all.iter().find(|j| j.id == job.id).unwrap_or(&job);
    let sup = JobSupervisor::new();
    let status = sup.status_for_job(saved, false);
    let redact = FeatherHubConfig::load().agent_api.redact_secrets;
    Ok(json!({
        "id": saved.id,
        "created": !existed,
        "job": job_summary_json(saved, &status, redact),
        "offline_fallback": true,
    }))
}

fn unregister_job_locally_in(id: &str, store_path: &Path) -> Result<Value, String> {
    let deleted = jobs::delete_job_in(store_path, id)?;
    Ok(json!({
        "id": id,
        "deleted": deleted,
        "offline_fallback": true,
    }))
}

fn execute_job_register_cli(payload: Value, json_out: bool) -> i32 {
    match send_ipc_request("register_job", payload.clone()) {
        Ok(val) => {
            if json_out {
                print_pretty_json(&val);
            } else {
                print_job_register_human(&val);
            }
            0
        }
        Err(err) if is_ipc_unavailable(&err) => {
            if !json_out {
                eprintln!(
                    "Note: TachyonHub.app is not running — registering job directly in local jobs.json."
                );
            }
            match register_job_locally_in(&payload, &jobs::jobs_store_path()) {
                Ok(val) => {
                    if json_out {
                        print_pretty_json(&val);
                    } else {
                        print_job_register_human(&val);
                    }
                    0
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    1
                }
            }
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn execute_job_unregister_cli(id: &str, json_out: bool) -> i32 {
    match send_ipc_request("unregister_job", json!({ "id": id })) {
        Ok(val) => {
            if json_out {
                print_pretty_json(&val);
            } else {
                print_job_unregister_human(&val);
            }
            0
        }
        Err(err) if is_ipc_unavailable(&err) => {
            if !json_out {
                eprintln!(
                    "Note: TachyonHub.app is not running — removing job directly from local jobs.json."
                );
            }
            match unregister_job_locally_in(id, &jobs::jobs_store_path()) {
                Ok(val) => {
                    if json_out {
                        print_pretty_json(&val);
                    } else {
                        print_job_unregister_human(&val);
                    }
                    0
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    1
                }
            }
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn enrich_gateway_clients(raw_clients: Vec<Value>) -> Vec<Value> {
    raw_clients
        .into_iter()
        .map(|mut c| {
            let name = c["name"].as_str().unwrap_or("").to_string();
            if let Some(obj) = c.as_object_mut() {
                obj.insert(
                    "setup_command".to_string(),
                    Value::String(format!("tyhub --mcp --profile {name}")),
                );
            }
            c
        })
        .collect()
}

fn build_gateway_clients_from_ipc(val: &Value) -> Value {
    let raw_clients = val
        .get("clients")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let clients = enrich_gateway_clients(raw_clients);
    json!({
        "gateway_enabled": val["gateway_enabled"].as_bool().unwrap_or(false),
        "total": clients.len(),
        "clients": clients,
        "offline_fallback": false,
    })
}

fn build_local_gateway_clients_json(cfg: &FeatherHubConfig, offline_fallback: bool) -> Value {
    let clients = enrich_gateway_clients(build_gateway_clients_json(&cfg.agent_api.agent_profiles));
    json!({
        "gateway_enabled": cfg.agent_api.gateway_enabled,
        "total": clients.len(),
        "clients": clients,
        "offline_fallback": offline_fallback,
    })
}

fn execute_gateway_clients_cli(json_out: bool) -> i32 {
    match send_ipc_request("gateway_status", json!({})) {
        Ok(val) if val.get("clients").is_some_and(|v| v.is_array()) => {
            let payload = build_gateway_clients_from_ipc(&val);
            if json_out {
                print_pretty_json(&payload);
            } else {
                print_gateway_clients_human(&payload);
            }
            0
        }
        Ok(_) => {
            let cfg = FeatherHubConfig::load();
            let payload = build_local_gateway_clients_json(&cfg, false);
            if json_out {
                print_pretty_json(&payload);
            } else {
                print_gateway_clients_human(&payload);
            }
            0
        }
        Err(err) if is_ipc_unavailable(&err) => {
            if !json_out {
                eprintln!(
                    "Note: TachyonHub.app is not running — reading registered clients from local config.json."
                );
            }
            let cfg = FeatherHubConfig::load();
            let payload = build_local_gateway_clients_json(&cfg, true);
            if json_out {
                print_pretty_json(&payload);
            } else {
                print_gateway_clients_human(&payload);
            }
            0
        }
        Err(err) if err.contains("PERMISSION_DENIED") && err.contains("gateway_enabled") => {
            let cfg = FeatherHubConfig::load();
            let payload = build_local_gateway_clients_json(&cfg, false);
            if json_out {
                print_pretty_json(&payload);
            } else {
                print_gateway_clients_human(&payload);
            }
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn read_policy_text_from_reader<R: Read>(reader: R, label: &str) -> Result<String, String> {
    let mut content = String::new();
    let mut limited = reader.take(MAX_CLI_POLICY_BYTES + 1);
    limited
        .read_to_string(&mut content)
        .map_err(|e| format!("Failed to read policy JSON from {label}: {e}"))?;
    if (content.len() as u64) > MAX_CLI_POLICY_BYTES {
        return Err(format!(
            "Policy input from {label} exceeds maximum supported size ({MAX_CLI_POLICY_BYTES} bytes)"
        ));
    }
    if content.trim().is_empty() {
        return Err(format!("Policy input from {label} is empty"));
    }
    Ok(content)
}

fn read_policy_text_from_file(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|e| {
        format!(
            "Failed to access policy file '{}': {e}",
            path.display()
        )
    })?;
    if !meta.is_file() {
        return Err(format!(
            "Policy path '{}' is not a regular file",
            path.display()
        ));
    }
    if meta.len() > MAX_CLI_POLICY_BYTES {
        return Err(format!(
            "Policy file '{}' exceeds maximum supported size ({MAX_CLI_POLICY_BYTES} bytes)",
            path.display()
        ));
    }
    let file = File::open(path)
        .map_err(|e| format!("Failed to open policy file '{}': {e}", path.display()))?;
    read_policy_text_from_reader(file, &path.display().to_string())
}

fn resolve_cli_policy_path(raw: &str) -> PathBuf {
    crate::config::expand_tilde(raw.trim())
}

fn collect_known_mcp_service_ids(cfg: &FeatherHubConfig) -> Vec<String> {
    jobs::load_all_jobs(cfg)
        .into_iter()
        .filter(|j| j.kind == JobKind::Mcp)
        .map(|j| j.id)
        .collect()
}

fn resolve_effective_policy_with_source(
    policy_path: &Path,
    cfg: &FeatherHubConfig,
) -> (GatewayPolicyDocument, String, Option<String>) {
    let file_exists = fs::symlink_metadata(policy_path)
        .is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_file());
    if file_exists {
        match read_policy_text_from_file(policy_path) {
            Ok(raw) => {
                let report = gateway_policy::parse_and_validate_policy_text(&raw, &[]);
                if let Some(doc) = report.document {
                    return (doc, policy_path.display().to_string(), None);
                }
                let fallback = GatewayPolicyDocument::from_agent_api_config(&cfg.agent_api);
                let note = format!(
                    "Warning: {} failed validation — falling back to policy synthesized from config.json (run `tyhub gateway policy validate` for diagnostics).",
                    policy_path.display()
                );
                return (
                    fallback,
                    "synthesized from config.json (fallback)".to_string(),
                    Some(note),
                );
            }
            Err(err) => {
                let fallback = GatewayPolicyDocument::from_agent_api_config(&cfg.agent_api);
                let note = format!(
                    "Warning: {err} — falling back to policy synthesized from config.json."
                );
                return (
                    fallback,
                    "synthesized from config.json (fallback)".to_string(),
                    Some(note),
                );
            }
        }
    }

    let doc = gateway_policy::load_effective_policy_from(policy_path, &cfg.agent_api);
    let note = format!(
        "Note: {} not found — showing effective policy synthesized from config.json.",
        policy_path.display()
    );
    (doc, "synthesized from config.json".to_string(), Some(note))
}

fn run_gateway_policy_show_from(
    policy_path: &Path,
    cfg: &FeatherHubConfig,
) -> Result<(String, String, Option<String>), String> {
    let (doc, source, note) = resolve_effective_policy_with_source(policy_path, cfg);
    let pretty = gateway_policy::format_policy_pretty(&doc)?;
    Ok((pretty, source, note))
}

fn run_gateway_policy_schema_in(dir: &Path, write: bool) -> Result<String, String> {
    if write {
        let written = gateway_policy::ensure_schema_file_written_in(dir)?;
        Ok(format!("{}\n", written.display()))
    } else {
        let mut rendered = serde_json::to_string_pretty(&gateway_policy::gateway_policy_json_schema())
            .map_err(|e| format!("Failed to serialize gateway policy JSON Schema: {e}"))?;
        rendered.push('\n');
        Ok(rendered)
    }
}

fn format_policy_diagnostic_line(d: &PolicyDiagnostic) -> String {
    let sev = match d.severity {
        DiagnosticSeverity::Error => "ERROR",
        DiagnosticSeverity::Warning => "WARN",
    };
    let loc = match (d.line, d.column) {
        (Some(l), Some(c)) => format!(" Line {l}:{c}"),
        (Some(l), None) => format!(" Line {l}"),
        _ => String::new(),
    };
    format!("{sev}{loc} [{}] {}", d.path, d.message)
}

fn format_policy_validation_human(report: &PolicyValidationReport) -> String {
    let mut out = String::new();
    let mut errors = 0usize;
    let mut warnings = 0usize;

    for diag in &report.diagnostics {
        match diag.severity {
            DiagnosticSeverity::Error => errors += 1,
            DiagnosticSeverity::Warning => warnings += 1,
        }
        out.push_str(&format_policy_diagnostic_line(diag));
        out.push('\n');
    }

    if report.valid {
        if warnings > 0 {
            out.push_str(&format!(
                "✓ Valid policy ({} clients, {} rules, {} warning(s))\n",
                report.client_count, report.rule_count, warnings
            ));
        } else {
            out.push_str(&format!(
                "✓ Valid policy ({} clients, {} rules)\n",
                report.client_count, report.rule_count
            ));
        }
    } else {
        out.push_str(&format!(
            "✗ Invalid policy ({errors} error(s), {warnings} warning(s))\n"
        ));
    }

    out
}

fn validate_policy_text_cli(raw: &str, known_mcp_ids: &[String]) -> (i32, Value, String) {
    let report = gateway_policy::parse_and_validate_policy_text(raw, known_mcp_ids);
    let exit_code = if report.valid { 0 } else { 1 };
    let json_val = serde_json::to_value(&report).unwrap_or_else(|_| json!({ "valid": false }));
    let human = format_policy_validation_human(&report);
    (exit_code, json_val, human)
}

fn apply_gateway_policy_text_to(
    raw: &str,
    known_mcp_ids: &[String],
    policy_path: &Path,
    cfg: &mut FeatherHubConfig,
    hub_running: bool,
    save_cfg: &dyn Fn(&FeatherHubConfig),
) -> (i32, Value, String) {
    let report = gateway_policy::parse_and_validate_policy_text(raw, known_mcp_ids);
    let Some(doc) = (if report.valid {
        report.document.clone()
    } else {
        None
    }) else {
        let json_val = serde_json::to_value(&report).unwrap_or_else(|_| json!({ "valid": false }));
        let human = format_policy_validation_human(&report);
        return (1, json_val, human);
    };

    let saved_policy_path = match gateway_policy::save_gateway_policy_to(policy_path, &doc) {
        Ok(p) => p,
        Err(err) => {
            let json_val = json!({
                "applied": false,
                "valid": false,
                "error": err,
            });
            return (1, json_val, format!("error: {err}\n"));
        }
    };

    doc.apply_to_agent_api_config(&mut cfg.agent_api);
    save_cfg(cfg);

    let schema_path = saved_policy_path
        .parent()
        .map(|p| p.join(GATEWAY_POLICY_SCHEMA_FILENAME))
        .unwrap_or_else(gateway_policy::gateway_policy_schema_path);

    let reload_hint = if hub_running {
        "TachyonHub.app is running — reload MCP & Agent Settings or restart TachyonHub.app so the active IPC daemon picks up the updated policy."
    } else {
        "Takes effect immediately on next TachyonHub.app startup."
    };

    let json_val = json!({
        "applied": true,
        "valid": true,
        "policy_path": saved_policy_path.to_string_lossy(),
        "schema_path": schema_path.to_string_lossy(),
        "gateway_enabled": doc.gateway_enabled,
        "auth_mode": doc.auth_mode.as_str(),
        "client_count": report.client_count,
        "rule_count": report.rule_count,
        "diagnostics": report.diagnostics,
        "hub_running": hub_running,
        "reload_hint": reload_hint,
    });

    let mut human = String::new();
    for diag in &report.diagnostics {
        human.push_str(&format_policy_diagnostic_line(diag));
        human.push('\n');
    }
    human.push_str(&format!(
        "✓ Applied gateway policy ({} clients, {} rules, gatewayEnabled={}, authMode={})\n",
        report.client_count,
        report.rule_count,
        doc.gateway_enabled,
        doc.auth_mode.as_str()
    ));
    human.push_str(&format!(
        "  Policy: {} (0600)\n  Schema: {}\n  Config: synced agent_api to config.json\n  Note: {reload_hint}\n",
        saved_policy_path.display(),
        schema_path.display()
    ));

    (0, json_val, human)
}

fn simulate_gateway_policy_check(
    doc: &GatewayPolicyDocument,
    jobs: &[JobDef],
    client: &str,
    service: &str,
    tool: &str,
    policy_source: &str,
) -> (i32, Value, String) {
    let matched_job = jobs.iter().find(|j| j.id == service);
    let (job_exists, expose_mode) = match matched_job {
        Some(j) => (true, j.gateway_expose.as_str()),
        None => (false, "lazy"),
    };

    let decision = gateway_policy::evaluate_tool_access(
        doc,
        Some(client),
        service,
        expose_mode,
        tool,
    );

    let job_note = if job_exists {
        "registered in jobs.json"
    } else {
        "synthetic — not in jobs.json, simulated as lazy"
    };

    match decision {
        AclDecision::Allow => {
            let json_val = json!({
                "decision": "allow",
                "allowed": true,
                "reason": Value::Null,
                "client": client,
                "service": service,
                "tool": tool,
                "expose_mode": expose_mode,
                "job_exists": job_exists,
                "policy_source": policy_source,
                "gateway_enabled": doc.gateway_enabled,
                "auth_mode": doc.auth_mode.as_str(),
            });
            let human = format!(
                "ALLOW\n  client={client}  service={service}  tool={tool}\n  expose={expose_mode} ({job_note})  policy={policy_source}\n"
            );
            (0, json_val, human)
        }
        AclDecision::Deny(reason) => {
            let json_val = json!({
                "decision": "deny",
                "allowed": false,
                "reason": reason,
                "client": client,
                "service": service,
                "tool": tool,
                "expose_mode": expose_mode,
                "job_exists": job_exists,
                "policy_source": policy_source,
                "gateway_enabled": doc.gateway_enabled,
                "auth_mode": doc.auth_mode.as_str(),
            });
            let human = format!(
                "DENY: {reason}\n  client={client}  service={service}  tool={tool}\n  expose={expose_mode} ({job_note})  policy={policy_source}\n"
            );
            (1, json_val, human)
        }
    }
}

fn execute_gateway_policy_show_cli(json_out: bool) -> i32 {
    let cfg = FeatherHubConfig::load();
    let policy_path = gateway_policy::gateway_policy_path();
    match run_gateway_policy_show_from(&policy_path, &cfg) {
        Ok((pretty, _source, note)) => {
            if !json_out
                && let Some(msg) = note
            {
                eprintln!("{msg}");
            }
            print!("{pretty}");
            0
        }
        Err(err) => {
            eprintln!("error: {err}");
            1
        }
    }
}

fn execute_gateway_policy_schema_cli(write: bool) -> i32 {
    let dir = crate::config::config_dir();
    match run_gateway_policy_schema_in(&dir, write) {
        Ok(out) => {
            print!("{out}");
            0
        }
        Err(err) => {
            eprintln!("error: {err}");
            1
        }
    }
}

fn execute_gateway_policy_validate_cli(
    file: Option<&str>,
    from_stdin: bool,
    json_out: bool,
) -> i32 {
    let raw = if from_stdin {
        match read_policy_text_from_reader(io::stdin(), "<stdin>") {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return 1;
            }
        }
    } else {
        let target_path = file
            .map(resolve_cli_policy_path)
            .unwrap_or_else(gateway_policy::gateway_policy_path);
        match read_policy_text_from_file(&target_path) {
            Ok(s) => s,
            Err(err) => {
                if file.is_none() && !target_path.exists() {
                    eprintln!(
                        "error: {err}\nHint: run `tyhub gateway policy show > '{}'` to generate an initial policy file.",
                        target_path.display()
                    );
                } else {
                    eprintln!("error: {err}");
                }
                return 1;
            }
        }
    };

    let cfg = FeatherHubConfig::load();
    let known_mcp_ids = collect_known_mcp_service_ids(&cfg);
    let (code, json_val, human) = validate_policy_text_cli(&raw, &known_mcp_ids);
    if json_out {
        print_pretty_json(&json_val);
    } else {
        print!("{human}");
    }
    code
}

fn execute_gateway_policy_apply_cli(
    file: Option<&str>,
    from_stdin: bool,
    json_out: bool,
) -> i32 {
    let raw = if from_stdin {
        match read_policy_text_from_reader(io::stdin(), "<stdin>") {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return 1;
            }
        }
    } else if let Some(path_str) = file {
        let target_path = resolve_cli_policy_path(path_str);
        match read_policy_text_from_file(&target_path) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return 1;
            }
        }
    } else {
        eprintln!("error: `gateway policy apply` requires a `<file>` path or `--stdin`");
        return 1;
    };

    let mut cfg = FeatherHubConfig::load();
    let known_mcp_ids = collect_known_mcp_service_ids(&cfg);
    let policy_path = gateway_policy::gateway_policy_path();
    let hub_running = send_ipc_request("ping", json!({})).is_ok();

    let (code, json_val, human) = apply_gateway_policy_text_to(
        &raw,
        &known_mcp_ids,
        &policy_path,
        &mut cfg,
        hub_running,
        &|c| c.save(),
    );

    if json_out {
        print_pretty_json(&json_val);
    } else {
        print!("{human}");
    }
    code
}

fn execute_gateway_policy_check_cli(
    client: &str,
    service: &str,
    tool: &str,
    policy_file: Option<&str>,
    json_out: bool,
) -> i32 {
    let cfg = FeatherHubConfig::load();
    let all_jobs = jobs::load_all_jobs(&cfg);
    let known_mcp_ids: Vec<String> = all_jobs
        .iter()
        .filter(|j| j.kind == JobKind::Mcp)
        .map(|j| j.id.clone())
        .collect();

    let (doc, policy_source) = if let Some(path_str) = policy_file {
        let target_path = resolve_cli_policy_path(path_str);
        let raw = match read_policy_text_from_file(&target_path) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return 1;
            }
        };
        let report = gateway_policy::parse_and_validate_policy_text(&raw, &known_mcp_ids);
        match (report.valid, report.document.clone()) {
            (true, Some(parsed)) => (parsed, target_path.display().to_string()),
            _ => {
                if json_out {
                    let val = serde_json::to_value(&report)
                        .unwrap_or_else(|_| json!({ "valid": false }));
                    print_pretty_json(&val);
                } else {
                    eprint!("{}", format_policy_validation_human(&report));
                }
                return 1;
            }
        }
    } else {
        let (doc, source, note) =
            resolve_effective_policy_with_source(&gateway_policy::gateway_policy_path(), &cfg);
        if !json_out
            && let Some(msg) = note
            && msg.starts_with("Warning:")
        {
            eprintln!("{msg}");
        }
        (doc, source)
    };

    let (code, json_val, human) =
        simulate_gateway_policy_check(&doc, &all_jobs, client, service, tool, &policy_source);
    if json_out {
        print_pretty_json(&json_val);
    } else {
        print!("{human}");
    }
    code
}

fn resolve_current_version_for_cli(app: TachyonApp, hub_version: &str) -> Option<String> {
    if app == TachyonApp::Hub {
        Some(hub_version.to_string())
    } else {
        detect_installed_version(app)
    }
}

fn execute_update_cli(
    check_only: bool,
    apps: &[TachyonApp],
    channel: UpdateChannel,
    open_page: bool,
    json_out: bool,
) -> i32 {
    let primary = apps.first().copied().unwrap_or(TachyonApp::Hub);
    let hub_ver = env!("CARGO_PKG_VERSION");

    if check_only {
        let targets: Vec<(TachyonApp, Option<String>)> = apps
            .iter()
            .copied()
            .map(|app| (app, resolve_current_version_for_cli(app, hub_ver)))
            .collect();
        let mut results = Vec::with_capacity(apps.len());
        let mut had_error = false;
        match check_for_updates_explicit(&targets, channel, true) {
            Ok(checks) => {
                let mut opened_urls: Vec<String> = Vec::new();
                for (&app, res) in apps.iter().zip(checks) {
                    let target_cask = cask_name_for_channel(app, channel);
                    if open_page && !opened_urls.contains(&res.release_url) {
                        opened_urls.push(res.release_url.clone());
                        let _ = open_validated_release_page(&res.release_url);
                    }
                    results.push(json!({
                        "ok": true,
                        "channel": channel.as_str(),
                        "target_cask": target_cask,
                        "result": res,
                    }));
                }
            }
            Err(err) => {
                had_error = true;
                for &app in apps {
                    let target_cask = cask_name_for_channel(app, channel);
                    results.push(json!({
                        "ok": false,
                        "app": app.display_name(),
                        "channel": channel.as_str(),
                        "target_cask": target_cask,
                        "error": err,
                    }));
                }
            }
        }
        if json_out {
            if results.len() == 1 {
                print_pretty_json(&results[0]);
            } else {
                print_pretty_json(&json!({
                    "channel": channel.as_str(),
                    "checks": results,
                }));
            }
        } else {
            for item in &results {
                let ch = item
                    .get("channel")
                    .and_then(Value::as_str)
                    .unwrap_or(channel.as_str());
                let cask = item
                    .get("target_cask")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if item.get("ok").and_then(Value::as_bool) == Some(true) {
                    if let Some(res) = item.get("result") {
                        let app_name = res.get("app").and_then(Value::as_str).unwrap_or("Tachyon");
                        let cur = res
                            .get("current_version")
                            .and_then(Value::as_str)
                            .unwrap_or("?");
                        let latest = res.get("latest_version").and_then(Value::as_str);
                        let status = res
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        let cmd = res
                            .get("upgrade_command")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let url = res
                            .get("release_url")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        match status {
                            "update_available" => {
                                println!(
                                    "{app_name} [{ch} -> {cask}]: update available v{cur} -> v{}",
                                    latest.unwrap_or("?")
                                );
                                println!("  Upgrade: {cmd}");
                                println!("  Release: {url}");
                            }
                            "up_to_date" => {
                                println!("{app_name} [{ch} -> {cask}]: up to date (v{cur})");
                            }
                            "not_installed" => {
                                if let Some(lat) = latest {
                                    println!(
                                        "{app_name} [{ch} -> {cask}]: not installed (latest: v{lat})"
                                    );
                                    println!("  Install: {cmd}");
                                    println!("  Release: {url}");
                                } else {
                                    println!(
                                        "{app_name} [{ch} -> {cask}]: not installed (no matching release published yet for channel `{ch}`)"
                                    );
                                    println!("  Releases: {url}");
                                }
                            }
                            "no_release_published" => {
                                println!(
                                    "{app_name} [{ch} -> {cask}]: running v{cur} (no matching release published yet for channel `{ch}`)"
                                );
                                println!("  Releases: {url}");
                            }
                            _ => {
                                println!("{app_name} [{ch} -> {cask}]: v{cur} ({status})");
                            }
                        }
                    }
                } else {
                    let app_name = item.get("app").and_then(Value::as_str).unwrap_or("Tachyon");
                    let err = item
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error");
                    eprintln!("{app_name} [{ch} -> {cask}]: update check failed: {err}");
                }
            }
        }
        return if had_error { 1 } else { 0 };
    }

    // Active upgrade mode: check first, then run channel-aware Homebrew upgrade/switch for Homebrew-managed casks.
    let primary_ver = resolve_current_version_for_cli(primary, hub_ver);
    let check = match check_for_updates_explicit(&[(primary, primary_ver)], channel, true)
        .and_then(|mut list| {
            list.pop()
                .ok_or_else(|| "empty update check result".to_string())
        }) {
        Ok(res) => res,
        Err(err) => {
            if json_out {
                print_pretty_json(&json!({
                    "ok": false,
                    "channel": channel.as_str(),
                    "target_cask": cask_name_for_channel(primary, channel),
                    "error": err,
                }));
            } else {
                eprintln!(
                    "Update check failed [{} -> {}]: {err}",
                    channel.as_str(),
                    cask_name_for_channel(primary, channel)
                );
            }
            return 1;
        }
    };

    if open_page {
        let _ = open_validated_release_page(&check.release_url);
    }

    let brew_targets: Vec<TachyonApp> = if apps.len() == TachyonApp::ALL.len() {
        let installed = installed_homebrew_apps();
        if installed.is_empty() {
            Vec::new()
        } else {
            installed
        }
    } else {
        apps.iter()
            .copied()
            .filter(|&a| matches!(detect_install_method(a), InstallMethod::HomebrewCask { .. }))
            .collect()
    };

    if !brew_targets.is_empty() {
        let target_casks: Vec<&'static str> = brew_targets
            .iter()
            .map(|&a| cask_name_for_channel(a, channel))
            .collect();
        match run_homebrew_channel_upgrade(&brew_targets, channel) {
            Ok(out) => {
                if json_out {
                    print_pretty_json(&json!({
                        "ok": true,
                        "upgraded_via": "homebrew",
                        "channel": channel.as_str(),
                        "target_cask": check.cask_name,
                        "apps": brew_targets.iter().map(|a| a.slug()).collect::<Vec<_>>(),
                        "casks": target_casks,
                        "check": check,
                        "output": out,
                    }));
                } else {
                    println!(
                        "Channel: {} (target cask(s): {})",
                        channel.as_str(),
                        target_casks.join(", ")
                    );
                    println!("{out}");
                    println!("Restart updated Tachyon app(s) to apply the new version.");
                }
                0
            }
            Err(err) => {
                if json_out {
                    print_pretty_json(&json!({
                        "ok": false,
                        "channel": channel.as_str(),
                        "target_cask": check.cask_name,
                        "casks": target_casks,
                        "error": err,
                        "check": check,
                    }));
                } else {
                    eprintln!(
                        "Homebrew upgrade failed [{} -> {}]: {err}",
                        channel.as_str(),
                        target_casks.join(", ")
                    );
                }
                1
            }
        }
    } else {
        if json_out {
            print_pretty_json(&json!({
                "ok": true,
                "upgraded_via": "manual",
                "channel": channel.as_str(),
                "target_cask": check.cask_name,
                "check": check,
                "note": "App was not installed via Homebrew Cask; use Homebrew tap or rebuild from source.",
            }));
        } else {
            let cur = check.current_version.as_deref().unwrap_or("?");
            match check.status {
                UpdateStatus::UpdateAvailable => {
                    println!(
                        "Update available for {} [{} -> {}]: v{} -> v{}",
                        check.app,
                        channel.as_str(),
                        check.cask_name,
                        cur,
                        check.latest_version.as_deref().unwrap_or("?")
                    );
                }
                UpdateStatus::UpToDate => {
                    println!(
                        "{} v{} is up to date on channel `{}` (target cask: {}).",
                        check.app,
                        cur,
                        channel.as_str(),
                        check.cask_name
                    );
                }
                UpdateStatus::NotInstalled => {
                    if let Some(lat) = check.latest_version.as_deref() {
                        println!(
                            "{} is not installed (latest on `{}`: v{}, target cask: {}).",
                            check.app,
                            channel.as_str(),
                            lat,
                            check.cask_name
                        );
                    } else {
                        println!(
                            "{} is not installed (no matching GitHub Release published yet for channel `{}`, target cask: {}).",
                            check.app,
                            channel.as_str(),
                            check.cask_name
                        );
                    }
                }
                UpdateStatus::NoReleasePublished => {
                    println!(
                        "{} v{} — no matching GitHub Release published yet for channel `{}` (target cask: {}).",
                        check.app,
                        cur,
                        channel.as_str(),
                        check.cask_name
                    );
                }
            }
            println!("Channel: {} (target cask: {})", channel.as_str(), check.cask_name);
            println!("Install method: {}", check.install_method.label_en());
            println!(
                "To install/manage via Homebrew:\n  brew tap takyone/tap && {}",
                check.upgrade_command
            );
            println!("Releases: {}", check.release_url);
        }
        0
    }
}

fn execute_config_paths_cli(json_out: bool) -> i32 {
    let paths_json = json!({
        "suite_language": tachyon_i18n::shared_language_config_path(),
        "hub_config_dir": config_dir(),
        "config_file": config_path(),
        "jobs_file": jobs_store_path(),
        "services_dropin_dir": services_dropin_dir(),
        "providers_dir": providers_dir(),
        "gateway_policy_file": gateway_policy::gateway_policy_path(),
        "policies_dropin_dir": policies_dropin_dir(),
        "ipc_socket": default_ipc_socket_path(),
    });
    if json_out {
        print_pretty_json(&paths_json);
    } else {
        println!("Tachyon Suite Declarative Config Paths:");
        println!("  Language      : {}", tachyon_i18n::shared_language_config_path().display());
        println!("  Hub Config    : {}", config_path().display());
        println!("  Jobs Store    : {}", jobs_store_path().display());
        println!("  Services (d/) : {}", services_dropin_dir().display());
        println!("  Providers     : {}", providers_dir().display());
        println!("  Gateway ACL   : {}", gateway_policy::gateway_policy_path().display());
        println!("  Policies (d/) : {}", policies_dropin_dir().display());
        println!("  IPC Socket    : {}", default_ipc_socket_path().display());
    }
    0
}

fn execute_config_init_cli(json_out: bool) -> i32 {
    let dirs = [
        config_dir(),
        services_dropin_dir(),
        providers_dir(),
        policies_dropin_dir(),
    ];
    for dir in &dirs {
        if let Err(err) = ensure_private_dir(dir) {
            if json_out {
                print_pretty_json(&json!({ "ok": false, "error": err }));
            } else {
                eprintln!("Failed to initialize {}: {err}", dir.display());
            }
            return 1;
        }
    }

    let gw_schema_path = config_dir().join(GATEWAY_POLICY_SCHEMA_FILENAME);
    let gw_schema = serde_json::to_string_pretty(&gateway_policy::gateway_policy_json_schema())
        .unwrap_or_default();
    let _ = write_private_file_atomic(&gw_schema_path, format!("{gw_schema}\n").as_bytes());

    let svc_schema_path = config_dir().join("service.schema.json");
    let svc_schema = include_str!("../../../schemas/service.schema.json");
    let _ = write_private_file_atomic(&svc_schema_path, svc_schema.as_bytes());

    let prov_schema_path = config_dir().join("provider.schema.json");
    let prov_schema = include_str!("../../../schemas/provider.schema.json");
    let _ = write_private_file_atomic(&prov_schema_path, prov_schema.as_bytes());

    if json_out {
        print_pretty_json(&json!({
            "ok": true,
            "directories": dirs,
            "schemas": [gw_schema_path, svc_schema_path, prov_schema_path],
        }));
    } else {
        println!("✓ Initialized 0700 TachyonHub declarative config directories:");
        for d in &dirs {
            println!("  - {}", d.display());
        }
        println!("✓ Wrote local JSON Schemas:");
        println!("  - {}", svc_schema_path.display());
        println!("  - {}", prov_schema_path.display());
        println!("  - {}", gw_schema_path.display());
    }
    0
}

fn execute_config_validate_cli(json_out: bool) -> i32 {
    let mut errors: Vec<String> = Vec::new();
    let mut checks: Vec<Value> = Vec::new();

    // 1. config.json
    let cfg_file = config_path();
    if cfg_file.exists() {
        match fs::read_to_string(&cfg_file)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<FeatherHubConfig>(&s).map_err(|e| e.to_string()))
        {
            Ok(_) => checks.push(json!({ "target": cfg_file, "ok": true })),
            Err(e) => {
                errors.push(format!("{}: {e}", cfg_file.display()));
                checks.push(json!({ "target": cfg_file, "ok": false, "error": e }));
            }
        }
    }

    // 2. jobs.json
    let jobs_file = jobs_store_path();
    if jobs_file.exists() {
        match fs::read_to_string(&jobs_file) {
            Ok(s) => {
                if serde_json::from_str::<Value>(&s).is_ok() {
                    let count = jobs::load_declarative_jobs_from(&jobs_file).len();
                    checks.push(json!({ "target": jobs_file, "ok": true, "services": count }));
                } else {
                    let msg = "invalid JSON syntax".to_string();
                    errors.push(format!("{}: {msg}", jobs_file.display()));
                    checks.push(json!({ "target": jobs_file, "ok": false, "error": msg }));
                }
            }
            Err(e) => {
                errors.push(format!("{}: {e}", jobs_file.display()));
                checks.push(json!({ "target": jobs_file, "ok": false, "error": e.to_string() }));
            }
        }
    }

    // 3. services.d/*.json
    let svc_dir = services_dropin_dir();
    let svc_report = jobs::load_services_dropin_dir(&svc_dir);
    for err in &svc_report.errors {
        errors.push(err.clone());
    }
    checks.push(json!({
        "target": svc_dir,
        "ok": svc_report.errors.is_empty(),
        "files_loaded": svc_report.files_loaded,
        "services": svc_report.jobs.len(),
        "errors": svc_report.errors,
    }));

    // 4. providers/*.json
    let prov_dir = providers_dir();
    let mut prov_files = 0usize;
    let mut prov_errors: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&prov_dir) {
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|ent| ent.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.starts_with('.') && n.ends_with(".json"))
            })
            .collect();
        paths.sort();
        for p in paths {
            match fs::read_to_string(&p)
                .map_err(|e| e.to_string())
                .and_then(|raw| serde_json::from_str::<Value>(&raw).map_err(|e| e.to_string()))
            {
                Ok(v) => {
                    let has_provider_obj = v
                        .get("provider")
                        .and_then(Value::as_object)
                        .is_some_and(|obj| {
                            obj.get("id")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.trim().is_empty())
                                && obj
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .is_some_and(|s| !s.trim().is_empty())
                        });
                    let has_items = v.get("items").and_then(Value::as_array).is_some();
                    if has_provider_obj && has_items {
                        prov_files += 1;
                    } else {
                        let msg = format!(
                            "{}: expected `provider` object ({{id, name}}) and `items` array",
                            p.display()
                        );
                        prov_errors.push(msg.clone());
                        errors.push(msg);
                    }
                }
                Err(e) => {
                    let msg = format!("{}: {e}", p.display());
                    prov_errors.push(msg.clone());
                    errors.push(msg);
                }
            }
        }
    }
    checks.push(json!({
        "target": prov_dir,
        "ok": prov_errors.is_empty(),
        "files_loaded": prov_files,
        "errors": prov_errors,
    }));

    // 5. gateway-policy.json + policies.d/*.json
    let gw_file = gateway_policy::gateway_policy_path();
    if gw_file.exists() {
        if let Ok(raw) = fs::read_to_string(&gw_file) {
            let rep = gateway_policy::parse_and_validate_policy_text(&raw, &[]);
            if !rep.valid {
                for d in rep.diagnostics.iter().filter(|d| d.severity == DiagnosticSeverity::Error) {
                    errors.push(format!("{}: {} ({})", gw_file.display(), d.message, d.path));
                }
            }
            checks.push(json!({ "target": gw_file, "ok": rep.valid }));
        }
    }
    let pol_dir = policies_dropin_dir();
    let pol_report = gateway_policy::load_policies_dropin_dir(&pol_dir);
    for err in &pol_report.errors {
        errors.push(err.clone());
    }
    checks.push(json!({
        "target": pol_dir,
        "ok": pol_report.errors.is_empty(),
        "files_loaded": pol_report.documents.len(),
        "errors": pol_report.errors,
    }));

    let valid = errors.is_empty();
    if json_out {
        print_pretty_json(&json!({
            "valid": valid,
            "checks": checks,
            "errors": errors,
        }));
    } else if valid {
        println!("✓ All TachyonHub declarative configuration files are valid.");
        println!(
            "  services.d: {} file(s) ({} service(s)) | providers: {} file(s) | policies.d: {} file(s)",
            svc_report.files_loaded,
            svc_report.jobs.len(),
            prov_files,
            pol_report.documents.len()
        );
    } else {
        eprintln!("✗ Found {} configuration error(s):", errors.len());
        for err in &errors {
            eprintln!("  - {err}");
        }
    }
    if valid { 0 } else { 1 }
}

fn help_text() -> String {
    format!(
        "\
TachyonHub {} — Local macOS Launcher, Activity Hub, Disk Diagnostics, CLI & MCP Server

USAGE:
  tyhub                                         Launch GUI menu bar app
  tyhub status [--json]                         Check running TachyonHub IPC daemon
  tyhub ping [--json]                           Alias for status
  tyhub version [--json]                        Show installed version & install method
  tyhub update [OPTIONS]                        Explicit opt-in update check or Homebrew upgrade
      --check                                  Check GitHub Releases only (no install/upgrade)
      --channel <stable|beta>                  Release channel (default: stable; beta uses @beta cask)
      --app <hub|notch|bar|mixer|all>          Target app(s) (default: hub)
      --open                                   Open GitHub Release page in browser
      --json                                   Print JSON output
  tyhub config paths [--json]                   Show canonical config & drop-in directory paths
  tyhub config init [--json]                    Create 0700 drop-in dirs (services.d, providers, policies.d) & schemas
  tyhub config validate [--json]                Validate config.json, jobs.json, services.d/, providers/, policies.d/
  tyhub overview [--json]                       Compact Mac snapshot (disk, CPU/RAM, activity)
  tyhub --help                                  Show this help message

Unified Search:
  tyhub search [query...] [OPTIONS]             Unified hybrid search across services/, context/, and system/
      -s, --scope <services|context|system>    Filter by 3-domain scope (repeatable, comma-separated)
      -k, --kind <kind>                        Filter kind: service, mcp_tool, activity, clipboard, shot, proc, disk (alias: task)
      -n, --limit <n>                          Max results (default 15, up to 50)
      --profile <name>                         Agent pairing profile for Gateway MCP tools
      --json                                   Print JSON output

Services (Jobs & MCP Gateway):
  tyhub jobs list [OPTIONS]                     List configured Jobs, Servers, MCPs & Cron tasks
      --kind <server|mcp|cron|one_shot>        Filter by job kind
      --no-probe                               Skip loopback port checks
      --json                                   Print JSON output
  tyhub jobs status <id> [--no-probe] [--json]  Show job definition & live runtime status
  tyhub jobs logs <id> [--lines <n>] [--json]   Show recent log output (default 100, max 500)
  tyhub jobs start <id> [--json]                Start a managed Server or MCP job (opt-in)
  tyhub jobs stop <id> [--json]                 Stop a running job / port listener (opt-in)
  tyhub jobs restart <id> [--json]              Restart a managed job (opt-in)
  tyhub jobs run [--json] <id> [args...]        Run a One-Shot/Cron job or start a service (opt-in)
  tyhub jobs test <id> [OPTIONS]                Test local Server (HTTP) or MCP server (opt-in)
      --method <GET|POST|...>                  HTTP method (default GET)
      --path </health>                         Loopback HTTP path (default job health_path)
      --body '<json>'                          HTTP request body
      --header 'Name: Value'                   Add HTTP request header (repeatable)
      --tool <name>                            Call a specific MCP tool (`tools/call`)
      --args '<json>'                          JSON object arguments for `--tool`
      --timeout <ms>                           Probe timeout in ms (max 12000)
      --json                                   Print JSON output
  tyhub jobs register [OPTIONS]                 Register or update a Job in jobs.json (opt-in via IPC, offline fallback)
      --title <TITLE>                          Job title (required unless --json / --stdin)
      --command <CMD>                          Shell command to run (required unless --json / --stdin)
      --kind <server|mcp|cron|one_shot>        Job kind (default: one_shot)
      --id <ID>                                Explicit stable job ID (auto-slugged from title if omitted)
      --cwd <DIR>                              Working directory
      --port <PORT>                            Loopback port for Server / HTTP MCP jobs
      --health <PATH>                          HTTP health path (default: / for server jobs)
      --transport <stdio|loopback_http>        MCP transport (default: stdio for mcp jobs)
      --endpoint <PATH>                        HTTP MCP endpoint path (default: /mcp)
      --cron <EXPR>                            5-field cron schedule (or @hourly/@daily/@weekly/@monthly)
      --enabled                                Enable in-app cron scheduling
      --env <KEY=VALUE>                        Environment variable (repeatable, stored 0600)
      --icon <EMOJI>                           Custom emoji icon
      --icon-path <LOCAL_FILE>                 Custom local icon file (.svg/.png/.jpg/.webp/.icns/.app)
      --desc <TEXT>                            Short description
      --keep-alive                             Keep managed service running on TachyonHub quit
      --expose <off|lazy|direct>               MCP Gateway exposure mode (default: off)
      --standby                                Keep MCP server warm on standby in Gateway
      --json '<json>'                          Register from inline JSON object payload
      --stdin                                  Read JSON object payload from stdin
      --json-out                               Print JSON output (or bare --json when no payload)
  tyhub jobs unregister <id> [--json]           Stop (if running) and remove a Job from jobs.json
  tyhub gateway status [OPTIONS]                Show MCP Gateway servers, standby state & profile scope
      --profile <name>                         Agent pairing profile (default: default)
      --json                                   Print JSON output
  tyhub gateway clients [--json]                List registered AI clients, permissions & setup commands
  tyhub gateway tools [query] [OPTIONS]         Search exposed downstream MCP tools
      --server <id>                            Filter by downstream MCP server job ID or title
      --limit <n>                              Max tool hits (default 10, max 40)
      --profile <name>                         Agent pairing profile (default: default)
      --json                                   Print JSON output
  tyhub gateway call <server> <tool> [OPTIONS]  Call a downstream MCP tool through Gateway
      --args '<json>'                          JSON object arguments for the downstream tool
      --profile <name>                         Agent pairing profile (default: default)
      --json                                   Print JSON output
  tyhub gateway refresh [job_id] [OPTIONS]      Refresh one MCP catalog or sync all standby servers
      --profile <name>                         Agent pairing profile (default: default)
      --json                                   Print JSON output
  tyhub gateway policy show [--json]            Print effective MCP Gateway ACL policy JSON
  tyhub gateway policy schema [--write]         Print JSON Schema (Draft 2020-12) or write gateway-policy.schema.json
  tyhub gateway policy validate [<file>|--stdin] [--json]
                                               Validate a gateway policy with line/column diagnostics
  tyhub gateway policy apply <file|--stdin> [--json]
                                               Validate and atomically apply (0600) gateway-policy.json + sync config.json
  tyhub gateway policy check --client <name> --service <id> --tool <tool> [--policy <file>] [--json]
                                               Simulate IAM/Cedar tool access decision (ALLOW exit 0 / DENY exit 1)

Context (Activity, Clipboard, Shots):
  tyhub activity list [OPTIONS]                 List live Mac activities
      --provider <id|prefix>                   Filter by provider ID or prefix
      --state <attention|active|idle|done>     Filter by activity state
      --query <q>                              Case-insensitive text filter
      --limit <n>                              Max results (up to 100)
      --json                                   Print JSON output
  tyhub activity providers [--json]             List active Activity providers
  tyhub activity focus <id> [--json]            Focus an activity (opt-in)
  tyhub clipboard [OPTIONS]                     List recent text clipboard items (opt-in)
      --query <q>                              Case-insensitive text filter
      --limit <n>                              Max items (up to 30)
      --json                                   Print JSON output
  tyhub shots [--limit <n>] [--json]            List recent ephemeral shots (opt-in)

System (Procs & Disk):
  tyhub procs [OPTIONS]                         Snapshot CPU & phys_footprint RAM (alias: `tyhub tasks`)
      --all                                    Include all processes (default: apps)
      --sort <memory|cpu|name>                 Sort order (default: memory)
      --limit <n>                              Max rows (up to 50)
      --json                                   Print JSON output
  tyhub disk summary [--json]                   Show Finder-accurate volume capacity & free space
  tyhub disk usage [path] [OPTIONS]             Inspect folder size breakdown (read-only)
      --limit <n>                              Max entries (default 20, up to 50)
      --sort <size|modified|name>              Sort order (default: size)
      --json                                   Print JSON output
  tyhub disk diagnose [--json]                  Diagnose caches & reclaimable space (read-only)

MCP Server:
  tyhub --mcp [--profile <name>]                Run MCP JSON-RPC 2.0 server over stdio

SECURITY:
  IPC uses a local 0600 Unix domain socket with same-UID `getpeereid` verification:
    {}
  Disk diagnostics are strictly read-only (MCP never deletes or trashes files).
  HTTP & MCP job probes are strictly loopback-only (`127.0.0.1` / `localhost` / `[::1]`).
  Privacy filters (`respect_agent_visibility`, URL query stripping, domain exclusions,
  secret redaction) and opt-in capabilities (`allow_focus_actions`, `allow_shots_read`,
  `allow_clipboard_read`, `allow_jobs_read`, `allow_jobs_control`) are configurable in
  TachyonHub → MCP & Agent Settings or `~/.config/tachyon-hub/config.json`.
",
        env!("CARGO_PKG_VERSION"),
        default_ipc_socket_path().display()
    )
}

fn print_pretty_json(val: &Value) {
    match serde_json::to_string_pretty(val) {
        Ok(s) => println!("{s}"),
        Err(_) => println!("{val}"),
    }
}

fn print_status_human(val: &Value) {
    let version = val["version"].as_str().unwrap_or("unknown");
    let pid = val["pid"].as_u64().unwrap_or(0);
    let protocol = val["protocol"].as_str().unwrap_or("unknown");
    let perms = &val["permissions"];
    let allow_activity = perms["allow_activity_read"].as_bool().unwrap_or(true);
    let allow_tasks = perms["allow_tasks_read"].as_bool().unwrap_or(true);
    let allow_disk = perms["allow_disk_diagnostics"].as_bool().unwrap_or(true);
    let allow_focus = perms["allow_focus_actions"].as_bool().unwrap_or(false);
    let allow_shots = perms["allow_shots_read"].as_bool().unwrap_or(false);
    let allow_clip = perms["allow_clipboard_read"].as_bool().unwrap_or(false);
    let allow_jobs_read = perms["allow_jobs_read"].as_bool().unwrap_or(false);
    let allow_jobs_ctrl = perms["allow_jobs_control"].as_bool().unwrap_or(false);
    let gateway_enabled = perms["gateway_enabled"].as_bool().unwrap_or(false);
    println!("TachyonHub v{version} (PID {pid}) — {protocol}");
    println!("Socket: {}", default_ipc_socket_path().display());
    println!("Auth mode: Unix Socket (Local)");
    println!(
        "Read capabilities: activity={allow_activity}, tasks={allow_tasks}, disk={allow_disk}"
    );
    println!(
        "Opt-in permissions: focus={allow_focus}, shots={allow_shots}, clipboard={allow_clip}, jobs_read={allow_jobs_read}, jobs_control={allow_jobs_ctrl}, gateway={gateway_enabled}"
    );
}

fn print_overview_human(val: &Value) {
    if let Some(disk) = val.get("disk").filter(|v| v.is_object()) {
        let mount = disk["mount_path"].as_str().unwrap_or("/");
        let used = disk["used_human"].as_str().unwrap_or("0 B");
        let total = disk["total_human"].as_str().unwrap_or("0 B");
        let free = disk["free_human"].as_str().unwrap_or("0 B");
        let pct = disk["used_percent"].as_f64().unwrap_or(0.0);
        println!("Disk ({mount}): {used} / {total} ({pct:.1}% used, {free} free)");
    }

    if let Some(sys) = val.get("system").filter(|v| v.is_object()) {
        let sum = &sys["summary"];
        let cpu = sum["cpu_percent"].as_f64().unwrap_or(0.0);
        let mem_used = sum["mem_used_human"].as_str().unwrap_or("0 MB");
        let mem_total = sum["mem_total_human"].as_str().unwrap_or("0 MB");
        let mem_pct = sum["mem_percent"].as_f64().unwrap_or(0.0);
        let procs = sum["process_count"].as_u64().unwrap_or(0);
        println!("System: CPU {cpu:.1}% | RAM {mem_used} / {mem_total} ({mem_pct:.1}%) | {procs} processes");
        if let Some(apps) = sys["top_memory_apps"].as_array() {
            for app in apps {
                let name = app["name"].as_str().unwrap_or("");
                let mem = app["memory_human"].as_str().unwrap_or("0 KB");
                let tcpu = app["cpu_percent"].as_f64().unwrap_or(0.0);
                println!("  {mem:>9}  {tcpu:>5.1}%  {name}");
            }
        }
    }

    if let Some(act) = val.get("activity").filter(|v| v.is_object()) {
        let total = act["total_count"].as_u64().unwrap_or(0);
        let attn = act["attention_count"].as_u64().unwrap_or(0);
        let active = act["active_count"].as_u64().unwrap_or(0);
        let provs = act["provider_count"].as_u64().unwrap_or(0);
        println!(
            "Activity: {total} items ({attn} attention, {active} active) across {provs} providers"
        );
        if let Some(items) = act["attention_items"].as_array() {
            for item in items {
                let badge = item["badge"].as_str().unwrap_or("");
                let title = item["title"].as_str().unwrap_or("");
                let id = item["id"].as_str().unwrap_or("");
                println!("  [!] [{badge}] {title}  id={id}");
            }
        }
    }
}

fn format_hub_search_tag(domain: Option<&str>, kind: &str) -> String {
    let kind_lc = kind.trim().to_ascii_lowercase();
    let domain_label = domain
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_else(|| match kind_lc.as_str() {
            "service" | "mcp_tool" => "SERVICES".to_string(),
            "activity" | "clipboard" | "shot" => "CONTEXT".to_string(),
            "proc" | "task" | "disk" => "SYSTEM".to_string(),
            _ => String::new(),
        });
    let kind_label = match kind_lc.as_str() {
        "mcp_tool" => "MCP".to_string(),
        "service" => "SERVICE".to_string(),
        "activity" => "ACTIVITY".to_string(),
        "clipboard" => "CLIPBOARD".to_string(),
        "shot" => "SHOT".to_string(),
        "proc" | "task" => "PROC".to_string(),
        "disk" => "DISK".to_string(),
        _ => kind.to_ascii_uppercase(),
    };
    if domain_label.is_empty() {
        kind_label
    } else {
        format!("{domain_label}/{kind_label}")
    }
}

fn format_hub_search_human(val: &Value) -> String {
    let mut out = String::new();
    let query = val["query"].as_str().unwrap_or("");
    let total = val["total"]
        .as_u64()
        .or_else(|| val["results"].as_array().map(|a| a.len() as u64))
        .unwrap_or(0);
    let scopes: Vec<&str> = val["searched_scopes"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let searched: Vec<&str> = val["searched_kinds"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let header_scope = if !scopes.is_empty() && !searched.is_empty() {
        format!("{} | {}", scopes.join(", "), searched.join(", "))
    } else if !searched.is_empty() {
        searched.join(", ")
    } else if !scopes.is_empty() {
        scopes.join(", ")
    } else {
        "none".to_string()
    };

    out.push_str(&format!(
        "TachyonHub Search: \"{query}\" · {total} hit(s) [{header_scope}]\n"
    ));

    let results = val["results"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if results.is_empty() {
        out.push_str("No matching resources.\n");
    } else {
        for hit in results {
            let tag = format_hub_search_tag(
                hit["domain"].as_str(),
                hit["kind"].as_str().unwrap_or("item"),
            );
            let title = truncate_display(hit["title"].as_str().unwrap_or(""), 72);
            let status = hit["status"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let uri = hit["uri"].as_str().unwrap_or("");
            let subtitle = truncate_display(hit["subtitle"].as_str().unwrap_or(""), 96);
            let cli_hint = hit["action_hint"]["cli"].as_str().unwrap_or("");

            match status {
                Some(st) => out.push_str(&format!("[{tag}] {title} ({st})  {uri}\n")),
                None => out.push_str(&format!("[{tag}] {title}  {uri}\n")),
            }
            if !subtitle.is_empty() {
                out.push_str(&format!("  {subtitle}\n"));
            }
            if !cli_hint.is_empty() {
                out.push_str(&format!("  -> {cli_hint}\n"));
            }
        }
    }

    if let Some(skipped) = val["skipped_kinds"].as_array()
        && !skipped.is_empty()
    {
        let parts: Vec<String> = skipped
            .iter()
            .filter_map(|s| {
                let k = s["kind"].as_str()?;
                let r = s["reason"].as_str().unwrap_or("disabled");
                Some(format!("{k} ({r})"))
            })
            .collect();
        if !parts.is_empty() {
            out.push_str(&format!("Skipped: {}\n", parts.join(", ")));
        }
    }

    out
}

fn print_hub_search_human(val: &Value) {
    print!("{}", format_hub_search_human(val));
}

fn print_disk_summary_human(val: &Value) {
    let vol = &val["volume"];
    let mount = vol["mount_path"].as_str().unwrap_or("/");
    let used = vol["used_human"].as_str().unwrap_or("0 B");
    let total = vol["total_human"].as_str().unwrap_or("0 B");
    let free = vol["free_human"].as_str().unwrap_or("0 B");
    let pct = vol["used_percent"].as_f64().unwrap_or(0.0);
    println!("{mount}: {used} / {total} ({pct:.1}% used, {free} free)");

    if let Some(mounted) = val["mounted_volumes"].as_array() {
        for m in mounted {
            let mm = m["mount_path"].as_str().unwrap_or("");
            let mu = m["used_human"].as_str().unwrap_or("0 B");
            let mt = m["total_human"].as_str().unwrap_or("0 B");
            let mf = m["free_human"].as_str().unwrap_or("0 B");
            let mp = m["used_percent"].as_f64().unwrap_or(0.0);
            println!("{mm}: {mu} / {mt} ({mp:.1}% used, {mf} free)");
        }
    }
}

fn print_disk_usage_human(val: &Value) {
    let root = val["root_display"]
        .as_str()
        .or_else(|| val["root_dir"].as_str())
        .unwrap_or("~");
    let total = val["scanned_total_human"].as_str().unwrap_or("0 B");
    let ms = val["scan_ms"].as_u64().unwrap_or(0);
    let trunc = if val["truncated"].as_bool().unwrap_or(false) {
        " [truncated]"
    } else {
        ""
    };
    println!("{root} — {total} scanned in {ms}ms{trunc}");

    let Some(entries) = val["entries"].as_array() else {
        return;
    };
    for e in entries {
        let size = e["size_human"].as_str().unwrap_or("0 B");
        let pct = e["share_percent"].as_f64().unwrap_or(0.0);
        let kind = if e["is_symlink"].as_bool().unwrap_or(false) {
            "link"
        } else if e["is_dir"].as_bool().unwrap_or(false) {
            "dir "
        } else {
            "file"
        };
        let name = e["name"].as_str().unwrap_or("");
        println!("{size:>10}  {pct:>5.1}%  [{kind}]  {name}");
    }
}

fn print_disk_diagnose_human(val: &Value) {
    let safe_h = val["safe_cache_human"].as_str().unwrap_or("0 B");
    let rebuild_h = val["rebuildable_human"].as_str().unwrap_or("0 B");
    let review_h = val["review_needed_human"].as_str().unwrap_or("0 B");
    let total_h = val["total_reclaimable_human"].as_str().unwrap_or("0 B");
    let ms = val["scan_ms"].as_u64().unwrap_or(0);
    println!(
        "Disk Cleanup Diagnostic ({ms}ms) — Reclaimable total: {total_h} (safe_cache={safe_h}, rebuildable={rebuild_h}, review_needed={review_h})"
    );
    if let Some(findings) = val["findings"].as_array() {
        if findings.is_empty() {
            println!("No significant reclaimable caches or large review items found.");
        } else {
            for f in findings {
                let safety = f["safety"].as_str().unwrap_or("review_needed");
                let size = f["size_human"].as_str().unwrap_or("0 B");
                let label = f["label"].as_str().unwrap_or("");
                let path = f["path"].as_str().unwrap_or("");
                let action = f["suggested_action"].as_str().unwrap_or("");
                println!("[{safety:<13}] {size:>10}  {label} ({path}) — {action}");
            }
        }
    }
    if let Some(note) = val["read_only_note"].as_str() {
        println!("{note}");
    }
}

fn print_activities_human(val: &Value) {
    let Some(items) = val["activities"].as_array() else {
        println!("No activities.");
        return;
    };
    if items.is_empty() {
        println!("No matching activities.");
        return;
    }
    for item in items {
        let status = item["status"].as_str().unwrap_or("idle");
        let marker = match status {
            "attention" => "[!]",
            "active" => "[*]",
            "done" => "[v]",
            "archived" => "[-]",
            _ => "[ ]",
        };
        let badge = item["badge"].as_str().unwrap_or("");
        let title = item["title"].as_str().unwrap_or("");
        let subtitle = item["subtitle"].as_str().unwrap_or("");
        let state_label = item["state_label"].as_str().unwrap_or(status);
        let id = item["id"].as_str().unwrap_or("");
        if subtitle.is_empty() {
            println!("{marker} [{badge}] {title} ({state_label})  id={id}");
        } else {
            println!("{marker} [{badge}] {title} — {subtitle} ({state_label})  id={id}");
        }
    }
}

fn print_providers_human(val: &Value) {
    let Some(provs) = val["providers"].as_array() else {
        println!("No providers.");
        return;
    };
    if provs.is_empty() {
        println!("No active providers.");
        return;
    }
    for p in provs {
        let id = p["id"].as_str().unwrap_or("");
        let name = p["name"].as_str().unwrap_or(id);
        let prefix = p["prefix"].as_str().unwrap_or("");
        let items = p["item_count"].as_u64().unwrap_or(0);
        let attn = p["attention_count"].as_u64().unwrap_or(0);
        let active = p["active_count"].as_u64().unwrap_or(0);
        let stale = if p["stale"].as_bool().unwrap_or(false) {
            " [stale]"
        } else {
            ""
        };
        println!(
            "{name} (id={id}, prefix={prefix}): {items} items, {attn} attention, {active} active{stale}"
        );
    }
}

fn print_tasks_human(val: &Value) {
    let sum = &val["summary"];
    let cpu = sum["cpu_percent"].as_f64().unwrap_or(0.0);
    let mem_used = sum["mem_used_human"].as_str().unwrap_or("0 MB");
    let mem_total = sum["mem_total_human"].as_str().unwrap_or("0 MB");
    let mem_pct = sum["mem_percent"].as_f64().unwrap_or(0.0);
    let procs = sum["process_count"].as_u64().unwrap_or(0);
    println!("CPU {cpu:.1}% | Memory {mem_used} / {mem_total} ({mem_pct:.1}%) | {procs} processes");

    let Some(tasks) = val["tasks"].as_array() else {
        return;
    };
    for t in tasks {
        let pid = t["pid"].as_i64().unwrap_or(0);
        let mem = t["memory_human"].as_str().unwrap_or("0 KB");
        let tcpu = t["cpu_percent"].as_f64().unwrap_or(0.0);
        let name = t["name"].as_str().unwrap_or("");
        let sub = t["subtitle"].as_str().unwrap_or("");
        println!("{pid:>6}  {mem:>9}  {tcpu:>5.1}%  {name}  ({sub})");
    }
}

fn print_shots_human(val: &Value) {
    let Some(shots) = val["shots"].as_array() else {
        println!("No shots.");
        return;
    };
    if shots.is_empty() {
        println!("No recent shots.");
        return;
    }
    for s in shots {
        let id = s["id"].as_str().unwrap_or("");
        let kind = s["media_kind"].as_str().unwrap_or("image");
        let w = s["width"].as_u64().unwrap_or(0);
        let h = s["height"].as_u64().unwrap_or(0);
        let app = s["source_app"].as_str().unwrap_or("");
        let path = s["file_path"].as_str().unwrap_or("");
        let pin = if s["pinned"].as_bool().unwrap_or(false) {
            " [pinned]"
        } else {
            ""
        };
        println!("{id}  {kind} {w}x{h}  ({app}){pin}  {path}");
    }
}

fn print_clipboard_human(val: &Value) {
    let Some(items) = val["items"].as_array() else {
        println!("No clipboard items.");
        return;
    };
    if items.is_empty() {
        println!("No matching clipboard items.");
        return;
    }
    for item in items {
        let id = item["id"].as_str().unwrap_or("");
        let app = item["source_app"].as_str().unwrap_or("");
        let pin = if item["pinned"].as_bool().unwrap_or(false) {
            "[pin] "
        } else {
            ""
        };
        let preview = item["preview"]
            .as_str()
            .unwrap_or("")
            .replace('\n', " ↵ ");
        println!("{pin}{id} ({app}): {preview}");
    }
}

fn truncate_display(s: &str, max_chars: usize) -> String {
    let clean = s.replace(['\r', '\n'], " ");
    let count = clean.chars().count();
    if count <= max_chars {
        clean
    } else if max_chars <= 1 {
        "…".to_string()
    } else {
        let mut out: String = clean.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
}

fn format_job_state_short(status: &Value) -> String {
    let state = &status["state"];
    match state["kind"].as_str().unwrap_or("stopped") {
        "running_managed" => {
            if let Some(pid) = state["pid"].as_u64() {
                format!("Running (pid {pid})")
            } else {
                "Running".to_string()
            }
        }
        "running_external" => {
            if let Some(pid) = state["pid"].as_u64() {
                format!("External (pid {pid})")
            } else {
                "External".to_string()
            }
        }
        "failed" => {
            if let Some(code) = state["exit_code"].as_i64() {
                format!("Failed ({code})")
            } else {
                "Failed".to_string()
            }
        }
        _ => "Stopped".to_string(),
    }
}

fn format_job_state_cell(status: &Value) -> &'static str {
    match status["state"]["kind"].as_str().unwrap_or("stopped") {
        "running_managed" => "Running",
        "running_external" => "External",
        "failed" => "Failed",
        _ => "Stopped",
    }
}

fn print_jobs_list_human(val: &Value) {
    let Some(items) = val["jobs"].as_array() else {
        println!("No jobs configured.");
        return;
    };
    if items.is_empty() {
        println!("No matching jobs configured.");
        return;
    }

    println!(
        "{:<9} {:<8} {:<7} {:<20} {:<22} {}",
        "STATUS", "KIND", "PORT", "ID", "TITLE", "COMMAND / SCHEDULE"
    );
    for j in items {
        let status_cell = format_job_state_cell(&j["status"]);
        let kind = j["kind"].as_str().unwrap_or("one_shot");
        let port_cell = if let Some(p) = j["port"].as_u64() {
            let listening = j["status"]["port_listening"].as_bool().unwrap_or(false);
            if listening {
                format!(":{p}*")
            } else {
                format!(":{p}")
            }
        } else if kind == "mcp" {
            match j["mcp_transport"].as_str().unwrap_or("stdio") {
                "loopback_http" => "http".to_string(),
                _ => "stdio".to_string(),
            }
        } else {
            "-".to_string()
        };
        let id = truncate_display(j["id"].as_str().unwrap_or(""), 20);
        let title = truncate_display(j["title"].as_str().unwrap_or(""), 22);
        let cmd_or_sched = if kind == "cron" {
            let expr = j["cron_expr"].as_str().unwrap_or("-");
            let on_off = if j["cron_enabled"].as_bool().unwrap_or(false) {
                "on"
            } else {
                "off"
            };
            let cmd = j["command"].as_str().unwrap_or("");
            truncate_display(&format!("{expr} ({on_off})  {cmd}"), 48)
        } else {
            truncate_display(j["command"].as_str().unwrap_or(""), 48)
        };
        println!("{status_cell:<9} {kind:<8} {port_cell:<7} {id:<20} {title:<22} {cmd_or_sched}");
    }
}

fn print_job_status_human(val: &Value) {
    let job = &val["job"];
    let status = &val["status"];
    let id = job["id"].as_str().unwrap_or("");
    let title = job["title"].as_str().unwrap_or(id);
    let kind = job["kind"].as_str().unwrap_or("one_shot");
    let state = format_job_state_short(status);
    println!("{title} (id={id}, kind={kind}) — {state}");
    if let Some(cmd) = job["command"].as_str().filter(|s| !s.is_empty()) {
        println!("  Command: {cmd}");
    }
    if let Some(cwd) = job["cwd"].as_str().filter(|s| !s.is_empty()) {
        println!("  CWD:     {cwd}");
    }
    if let Some(port) = job["port"].as_u64() {
        let listening = status["port_listening"].as_bool().unwrap_or(false);
        let hp = job["health_path"].as_str().unwrap_or("/");
        println!(
            "  Port:    :{port} ({}, health={hp})",
            if listening { "listening" } else { "closed" }
        );
    }
    if kind == "mcp" {
        let tr = job["mcp_transport"].as_str().unwrap_or("stdio");
        let expose = job["gateway_expose"].as_str().unwrap_or("off");
        let standby = job["standby"].as_bool().unwrap_or(false);
        println!("  MCP:     transport={tr}, gateway_expose={expose}, standby={standby}");
    }
    if kind == "cron" {
        let expr = job["cron_expr"].as_str().unwrap_or("-");
        let enabled = job["cron_enabled"].as_bool().unwrap_or(false);
        println!("  Cron:    {expr} (enabled={enabled})");
        if let Some(next_ts) = status["next_run_at"].as_u64() {
            println!("  Next:    {}", jobs::format_local_timestamp(next_ts));
        }
    }
    if let Some(last_ts) = status["last_run_at"].as_u64() {
        let exit_str = status["last_exit_code"]
            .as_i64()
            .map(|c| format!(" (exit {c})"))
            .unwrap_or_default();
        println!(
            "  Last:    {}{exit_str}",
            jobs::format_local_timestamp(last_ts)
        );
    }
}

fn print_job_logs_human(val: &Value) {
    let logs = val["logs"].as_str().unwrap_or("");
    if logs.is_empty() {
        let id = val["id"].as_str().unwrap_or("");
        println!("No logs recorded yet for job '{id}'.");
    } else {
        println!("{logs}");
    }
}

fn print_job_run_human(val: &Value) {
    if let Some(code) = val["exit_code"].as_i64() {
        let title = val["title"].as_str().unwrap_or("Job");
        let output = val["output"].as_str().unwrap_or("");
        if !output.is_empty() {
            println!("{output}");
        }
        println!("--- {title} exited with code {code} ---");
    } else {
        let msg = val["message"].as_str().unwrap_or("Started");
        let state = format_job_state_short(&val["status"]);
        println!("{msg}  [{state}]");
    }
}

fn print_job_http_probe_human(val: &Value) {
    let method = val["method"].as_str().unwrap_or("GET");
    let port = val["port"].as_u64().unwrap_or(0);
    let path = val["path"].as_str().unwrap_or("/");
    let code = val["status_code"].as_u64().unwrap_or(0);
    let text = val["status_text"].as_str().unwrap_or("");
    let ms = val["latency_ms"].as_u64().unwrap_or(0);
    let trunc = if val["truncated"].as_bool().unwrap_or(false) {
        " [truncated]"
    } else {
        ""
    };
    println!("{method} http://127.0.0.1:{port}{path} -> {code} {text} ({ms}ms){trunc}");
    if let Some(body) = val["body"].as_str().filter(|s| !s.is_empty()) {
        println!("{body}");
    }
}

fn print_job_mcp_probe_human(val: &Value) {
    let name = val["server_name"].as_str().unwrap_or("unknown");
    let ver = val["server_version"].as_str().unwrap_or("");
    let proto = val["protocol_version"].as_str().unwrap_or("");
    let transport = val["transport"].as_str().unwrap_or("stdio");
    let ms = val["latency_ms"].as_u64().unwrap_or(0);
    println!("MCP {name} {ver} (protocol={proto}, transport={transport}, {ms}ms)");
    let Some(tools) = val["tools"].as_array() else {
        println!("No tools reported.");
        return;
    };
    if tools.is_empty() {
        println!("0 tools exposed.");
        return;
    }
    println!("Tools ({}):", tools.len());
    for t in tools {
        let tname = t["name"].as_str().unwrap_or("");
        let desc = truncate_display(t["description"].as_str().unwrap_or(""), 72);
        if desc.is_empty() {
            println!("  - {tname}");
        } else {
            println!("  - {tname}: {desc}");
        }
    }
}

fn print_job_mcp_call_human(val: &Value) {
    let tool = val["tool"].as_str().unwrap_or("");
    let ms = val["latency_ms"].as_u64().unwrap_or(0);
    let is_err = val["is_error"].as_bool().unwrap_or(false);
    println!(
        "MCP tools/call `{tool}` ({ms}ms) — {}",
        if is_err { "ERROR" } else { "OK" }
    );
    if let Some(raw) = val["raw_json"].as_str().filter(|s| !s.is_empty()) {
        println!("{raw}");
    }
}

fn print_job_register_human(val: &Value) {
    let job = &val["job"];
    let id = val["id"]
        .as_str()
        .or_else(|| job["id"].as_str())
        .unwrap_or("");
    let title = job["title"].as_str().unwrap_or(id);
    let kind = job["kind"].as_str().unwrap_or("one_shot");
    let verb = if val["created"].as_bool() == Some(false) {
        "Updated"
    } else {
        "Registered"
    };
    let port_suffix = job["port"]
        .as_u64()
        .map(|p| format!(" :{p}"))
        .unwrap_or_default();
    println!("{verb} job '{title}' (id={id}, kind={kind}{port_suffix})");
    if let Some(cmd) = job["command"].as_str().filter(|s| !s.is_empty()) {
        println!("  Command: {cmd}");
    }
    if let Some(cwd) = job["cwd"].as_str().filter(|s| !s.is_empty()) {
        println!("  CWD:     {cwd}");
    }
    if let Some(icon_path) = job["icon_path"].as_str().filter(|s| !s.is_empty()) {
        println!("  Icon:    {icon_path}");
    }
}

fn print_job_unregister_human(val: &Value) {
    let id = val["id"].as_str().unwrap_or("");
    if val["deleted"].as_bool().unwrap_or(false) {
        println!("Unregistered job '{id}'.");
    } else {
        println!("Job '{id}' was not found.");
    }
}

fn format_gateway_servers_table(servers: &[Value]) -> String {
    if servers.is_empty() {
        return "No MCP server jobs configured.\n".to_string();
    }
    let mut out = String::new();
    out.push_str(&format!(
        "{:<18} {:<16} {:<7} {:<8} {:<10} {:<6} {}\n",
        "SERVER ID", "TRANSPORT", "EXPOSE", "STANDBY", "CONNECTED", "TOOLS", "PROTOCOL / POLYFILLS / ERROR"
    ));
    for s in servers {
        let id = truncate_display(s["job_id"].as_str().unwrap_or(""), 18);
        let transport = truncate_display(s["transport"].as_str().unwrap_or("stdio"), 16);
        let expose = truncate_display(s["expose_mode"].as_str().unwrap_or("off"), 7);
        let standby = if s["standby"].as_bool().unwrap_or(false) {
            "yes"
        } else {
            "no"
        };
        let connected = if s["connected"].as_bool().unwrap_or(false) {
            "yes"
        } else {
            "no"
        };
        let tools = s["tool_count"].as_u64().unwrap_or(0);
        let is_virtual = s["is_virtual"].as_bool().unwrap_or(false);
        let active_polyfills: Vec<&str> = s["active_polyfills"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let proto_or_err = if let Some(err) = s["last_error"]
            .as_str()
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            if is_virtual {
                format!("[virtual] ERR: {}", truncate_display(err, 42))
            } else {
                format!("ERR: {}", truncate_display(err, 42))
            }
        } else {
            let native_proto = s["native_protocol_version"]
                .as_str()
                .map(str::trim)
                .filter(|p| !p.is_empty());
            let fallback_proto = s["protocol_version"]
                .as_str()
                .map(str::trim)
                .filter(|p| !p.is_empty());
            let proto = native_proto.or(fallback_proto);
            let sname = s["server_name"].as_str().unwrap_or("").trim();

            let mut parts: Vec<String> = Vec::new();
            if is_virtual {
                parts.push("[virtual]".to_string());
            }
            if let Some(p) = proto {
                parts.push(format!("proto {p}"));
            }
            if !sname.is_empty() {
                parts.push(format!("({sname})"));
            }
            if !active_polyfills.is_empty() {
                parts.push(format!("polyfills: {}", active_polyfills.join(", ")));
            }
            if s["authorized"].as_bool() == Some(false) {
                parts.push("[not allowed]".to_string());
            }
            if parts.is_empty() {
                "-".to_string()
            } else {
                parts.join(" ")
            }
        };
        out.push_str(&format!(
            "{id:<18} {transport:<16} {expose:<7} {standby:<8} {connected:<10} {tools:<6} {proto_or_err}\n"
        ));
    }
    out
}

fn print_gateway_servers_table(servers: &[Value]) {
    print!("{}", format_gateway_servers_table(servers));
}

fn format_gateway_status_human(val: &Value) -> String {
    let mut out = String::new();
    let enabled = val["gateway_enabled"].as_bool().unwrap_or(false);
    let auth_mode = val["auth_mode"].as_str().unwrap_or("unix_socket");
    let profile = val["profile"].as_str().unwrap_or("default");
    let native = val["allow_native_tools"].as_bool().unwrap_or(true);
    let gw_tools = val["allow_gateway_tools"].as_bool().unwrap_or(false);
    out.push_str(&format!(
        "MCP Gateway: enabled={enabled} | Auth mode: {auth_mode} | Profile: {profile} (native={native}, gateway_tools={gw_tools})\n"
    ));
    if let Some(policy_path) = val["policy_path"].as_str().filter(|s| !s.is_empty()) {
        out.push_str(&format!("Policy: {policy_path}\n"));
    }
    if let Some(polyfills) = val.get("polyfills").filter(|v| v.is_object()) {
        let active_tasks = polyfills["active_tasks"].as_u64().unwrap_or(0);
        let stored_tasks = polyfills["stored_tasks"].as_u64().unwrap_or(0);
        let max_ver = polyfills["upstream_max_version"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if active_tasks > 0 || stored_tasks > 0 {
            if let Some(ver) = max_ver {
                out.push_str(&format!(
                    "Polyfills: max_version={ver} | Async tasks: {active_tasks} active, {stored_tasks} stored\n"
                ));
            } else {
                out.push_str(&format!(
                    "Async tasks: {active_tasks} active, {stored_tasks} stored\n"
                ));
            }
        }
    }
    if let Some(servers) = val["servers"].as_array() {
        out.push_str(&format_gateway_servers_table(servers));
    }
    out
}

fn print_gateway_status_human(val: &Value) {
    print!("{}", format_gateway_status_human(val));
}

fn format_gateway_clients_human(val: &Value) -> String {
    let mut out = String::new();
    let enabled = val["gateway_enabled"].as_bool().unwrap_or(false);
    let clients = val["clients"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    out.push_str(&format!(
        "MCP Gateway: enabled={enabled} | Registered Clients ({})\n",
        clients.len()
    ));
    if clients.is_empty() {
        out.push_str("No agent clients configured.\n");
        return out;
    }
    out.push_str(&format!(
        "{:<16} {:<8} {:<8} {:<22} {:<18} {}\n",
        "NAME", "ENABLED", "GATEWAY", "ALLOWED SERVICES", "ICON", "SETUP CMD"
    ));
    for c in clients {
        let name = c["name"].as_str().unwrap_or("");
        let c_enabled = if c["enabled"].as_bool().unwrap_or(false) {
            "yes"
        } else {
            "no"
        };
        let allow_gw = c["allow_gateway_tools"].as_bool().unwrap_or(false);
        let gw_str = if allow_gw { "yes" } else { "no" };
        let allowed_arr: Vec<&str> = c["allowed_mcp_jobs"]
            .as_array()
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        let allowed_str = if !allow_gw {
            "Off".to_string()
        } else if allowed_arr.is_empty() {
            "All exposed".to_string()
        } else {
            allowed_arr.join(", ")
        };
        let icon_str = match c["icon_path"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(p) => p.to_string(),
            None => c["icon"].as_str().unwrap_or("🤖").to_string(),
        };
        let setup_cmd = c["setup_command"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| format!("tyhub --mcp --profile {name}"));
        out.push_str(&format!(
            "{:<16} {:<8} {:<8} {:<22} {:<18} {}\n",
            truncate_display(name, 16),
            c_enabled,
            gw_str,
            truncate_display(&allowed_str, 22),
            truncate_display(&icon_str, 18),
            setup_cmd
        ));
    }
    out
}

fn print_gateway_clients_human(val: &Value) {
    print!("{}", format_gateway_clients_human(val));
}

fn print_gateway_tools_human(val: &Value) {
    let profile = val["profile"].as_str().unwrap_or("default");
    let Some(tools) = val["tools"].as_array() else {
        println!("No matching Gateway tools (profile={profile}).");
        return;
    };
    if tools.is_empty() {
        println!("No matching Gateway tools (profile={profile}).");
        return;
    }
    println!("Gateway Tools ({}, profile={profile}):", tools.len());
    for hit in tools {
        let server_id = hit["server_id"].as_str().unwrap_or("");
        let tool_name = hit["tool_name"].as_str().unwrap_or("");
        let expose = hit["expose_mode"].as_str().unwrap_or("lazy");
        let direct = hit["direct_name"].as_str().unwrap_or("");
        let desc = truncate_display(hit["description"].as_str().unwrap_or(""), 72);
        if desc.is_empty() {
            println!("  - {server_id}/{tool_name}  [{expose}]  ({direct})");
        } else {
            println!("  - {server_id}/{tool_name}  [{expose}]  ({direct}) — {desc}");
        }
    }
}

fn print_gateway_call_human(val: &Value) {
    let server = val["server_id"].as_str().unwrap_or("");
    let tool = val["tool_name"].as_str().unwrap_or("");
    let ms = val["latency_ms"].as_u64().unwrap_or(0);
    let is_err = val["is_error"].as_bool().unwrap_or(false);
    println!(
        "Gateway call `{server}/{tool}` ({ms}ms) — {}",
        if is_err { "ERROR" } else { "OK" }
    );
    if let Some(preview) = val["text_preview"].as_str().filter(|s| !s.is_empty()) {
        println!("{preview}");
    }
}

fn print_gateway_refresh_human(val: &Value) {
    let profile = val["profile"].as_str().unwrap_or("default");
    if let Some(ref_id) = val["refreshed_id"].as_str() {
        println!("Refreshed MCP Gateway job '{ref_id}' (profile={profile}):");
    } else {
        println!("Synchronized MCP Gateway servers (profile={profile}):");
    }
    if let Some(servers) = val["servers"].as_array() {
        print_gateway_servers_table(servers);
    }
}

// ============================================================================
// MCP JSON-RPC 2.0 Server over stdio (2024-11-05 .. 2026-07-28 Polyfill Bridge)
// ============================================================================

#[derive(Debug, Clone)]
pub struct McpSessionContext {
    pub negotiated_version: McpProtocolVersion,
    pub client_capabilities: Option<Value>,
    pub default_profile: Option<String>,
}

impl Default for McpSessionContext {
    fn default() -> Self {
        Self {
            negotiated_version: McpProtocolVersion::V2025_11_25,
            client_capabilities: None,
            default_profile: None,
        }
    }
}

impl McpSessionContext {
    pub fn with_profile(profile: Option<&str>) -> Self {
        Self {
            default_profile: profile
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            ..Self::default()
        }
    }
}

fn run_mcp_stdio_server(profile: Option<&str>) -> i32 {
    let mut session = McpSessionContext::with_profile(profile);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return 0,
            Ok(_) => {
                if let Some(out) = handle_mcp_json_line_with_session(
                    &line,
                    &mut session,
                    |method, params| {
                        send_ipc_request_with_retry(method, params, MCP_RETRY_MAX_WAIT)
                    },
                ) && let Err(err) = writeln!(writer, "{out}").and_then(|_| writer.flush())
                {
                    eprintln!("tachyonhub-mcp stdout write error: {err}");
                    return 1;
                }
            }
            Err(err) => {
                eprintln!("tachyonhub-mcp stdin read error: {err}");
                return 1;
            }
        }
    }
}

fn mcp_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

fn mcp_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn readonly_annotations() -> Value {
    json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn focus_action_annotations() -> Value {
    json!({
        "readOnlyHint": false,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn job_control_annotations() -> Value {
    json!({
        "readOnlyHint": false,
        "destructiveHint": false,
        "idempotentHint": false,
        "openWorldHint": false
    })
}

fn job_register_annotations() -> Value {
    json!({
        "readOnlyHint": false,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn job_unregister_annotations() -> Value {
    json!({
        "readOnlyHint": false,
        "destructiveHint": true,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn mcp_tools_schema() -> Value {
    let ro = readonly_annotations();
    let job_ctrl = job_control_annotations();
    let job_reg = job_register_annotations();
    let job_unreg = job_unregister_annotations();
    json!([
        {
            "name": "mac_overview",
            "description": "Read-only 1-call compact snapshot of this Mac combining storage summary, CPU/RAM + top 5 memory apps, and privacy-filtered attention/active activity counts.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "hub_search",
            "description": "Read-only unified hybrid search (BM25F + N-gram + Fuzzy + RRF) across TachyonHub's 3 resource domains: services/ (local Server/MCP/Cron/Script services + downstream Gateway MCP tools), context/ (live macOS activities, clipboard history, recent shots), and system/ (running procs + fast volume disk summary). Returns canonical tyhub://{services,context,system}/... resource URIs, domain tags, and actionable action_hint metadata. Leave query empty for a priority-ranked discovery sweep.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Optional search query (English, camelCase/snake_case, Japanese/CJK, or Romaji). Omit or leave empty for a priority-ranked discovery sweep."
                    },
                    "scopes": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": ["services", "context", "system"]
                        },
                        "description": "Optional 3-domain scopes to search: 'services' (service, mcp_tool), 'context' (activity, clipboard, shot), 'system' (proc, disk). Intersects with 'kinds' when both are provided."
                    },
                    "kinds": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": ["service", "mcp_tool", "activity", "clipboard", "shot", "proc", "disk", "task"]
                        },
                        "description": "Optional resource kinds to search ('task' is accepted as a backward-compatible alias for 'proc'). Omit or pass empty array to search all permitted kinds in the selected scopes."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "description": "Maximum number of results to return (default 15, clamped 1..=50)."
                    },
                    "profile": {
                        "type": "string",
                        "description": "Optional agent pairing profile name used to scope downstream Gateway MCP tools (defaults to the active --profile or 'default')."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "list_activities",
            "description": "Read-only list of live macOS activities including open browser tabs, application windows, and external provider threads (such as AgentMixer). Respects privacy policy (agent_visibility, domain exclusions, URL query stripping, and secret redaction).",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "provider": {
                        "type": "string",
                        "description": "Filter by provider ID or prefix (e.g. 'browser-tabs', 'app-windows', 'agentmixer', 'tab', 'win', 'amx')."
                    },
                    "state": {
                        "type": "string",
                        "enum": ["attention", "active", "idle", "done", "archived"],
                        "description": "Filter by activity state ('attention', 'active', 'idle', 'done', or 'archived')."
                    },
                    "query": {
                        "type": "string",
                        "description": "Case-insensitive substring filter over title, subtitle, badge, URL, and provider."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Maximum number of activities to return (default 50, max 100)."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "list_providers",
            "description": "Read-only list of active TachyonHub Activity providers with total item, attention, and active counts plus staleness status.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "get_system_tasks",
            "description": "Read-only on-demand Activity Monitor-grade snapshot of macOS CPU usage, physical footprint RAM (phys_footprint), and running applications or processes.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "view": {
                        "type": "string",
                        "enum": ["apps", "all"],
                        "description": "Group by running apps ('apps', default) or list all individual processes ('all')."
                    },
                    "sort": {
                        "type": "string",
                        "enum": ["memory", "cpu", "name"],
                        "description": "Sort order ('memory' default, 'cpu', or 'name')."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "description": "Maximum number of entries to return (default 20, max 50)."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "disk_volume_summary",
            "description": "Read-only Finder-accurate macOS volume capacity, used bytes, and free space for '/' plus mounted non-symlink volumes under '/Volumes/*'. Never modifies files.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "disk_usage_breakdown",
            "description": "Read-only parallel folder size breakdown for a directory (default '~', bounded 15s scan, no symlink traversal). Never deletes or modifies files.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Directory path to analyze (default '~'; supports leading '~' expansion, no '..' traversal)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "description": "Maximum number of entries to return (default 20, max 50)."
                    },
                    "sort": {
                        "type": "string",
                        "enum": ["size", "modified", "name"],
                        "description": "Sort order ('size' default, 'modified', or 'name')."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "disk_cleanup_diagnose",
            "description": "Read-only macOS disk bloat diagnostic report scanning common caches, developer artifacts, and large user folders, grouped by safety tier (safe_cache, rebuildable, review_needed). Never deletes or trashes files.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "focus_activity",
            "description": "Opt-in action: switch macOS focus to a live activity (window, browser tab, or provider item) by its ID. Disabled by default until enabled in TachyonHub → MCP & Agent Settings.",
            "annotations": focus_action_annotations(),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Activity ID returned by list_activities."
                    }
                },
                "required": ["id"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_recent_shots",
            "description": "Opt-in read: list recent ephemeral screenshots and screen recordings captured in TachyonHub, including file paths and dimensions. Disabled by default until enabled in TachyonHub → MCP & Agent Settings.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 30,
                        "description": "Maximum number of recent shots to return (default 15, max 30)."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "list_clipboard",
            "description": "Opt-in read: list recent text clipboard history entries from TachyonHub (with automatic secret redaction when enabled). Disabled by default until enabled in TachyonHub → MCP & Agent Settings.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Optional case-insensitive substring filter over clipboard text and source app."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 30,
                        "description": "Maximum number of clipboard items to return (default 15, max 30)."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "list_jobs",
            "description": "Opt-in read: list configured TachyonHub Jobs (One-Shot scripts, local Dev Servers, local MCP servers, and Cron tasks) with live process & port status. Never returns raw environment variable values (only env_keys). Disabled by default until `allow_jobs_read` is enabled in TachyonHub → MCP & Agent Settings.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["one_shot", "server", "mcp", "cron"],
                        "description": "Optional filter by job kind."
                    },
                    "probe_ports": {
                        "type": "boolean",
                        "description": "Check listening loopback ports for configured server/MCP jobs (default true)."
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_job_logs",
            "description": "Opt-in read: read the recent output log tail for a configured TachyonHub job (with automatic secret redaction when enabled). Disabled by default until `allow_jobs_read` is enabled in TachyonHub → MCP & Agent Settings.",
            "annotations": ro,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Job ID returned by list_jobs."
                    },
                    "lines": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 500,
                        "description": "Maximum number of recent log lines to return (default 100, max 500)."
                    }
                },
                "required": ["id"],
                "additionalProperties": false
            }
        },
        {
            "name": "control_job",
            "description": "Opt-in control: start, stop, restart, or run a configured local TachyonHub Job / Dev Server / MCP server by ID. Disabled by default until `allow_jobs_control` is enabled in TachyonHub → MCP & Agent Settings.",
            "annotations": job_ctrl,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["start", "stop", "restart", "run"],
                        "description": "Lifecycle action to execute on the configured job."
                    },
                    "id": {
                        "type": "string",
                        "description": "Job ID returned by list_jobs."
                    },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional positional arguments when action is 'run'."
                    }
                },
                "required": ["action", "id"],
                "additionalProperties": false
            }
        },
        {
            "name": "probe_job",
            "description": "Opt-in loopback test: probe a configured local Dev Server via loopback HTTP (127.0.0.1 / [::1] only) or inspect/call tools on a configured local MCP server (`mcp_tools` or `mcp_call`). Disabled by default until `allow_jobs_control` is enabled in TachyonHub → MCP & Agent Settings.",
            "annotations": job_ctrl,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Job ID returned by list_jobs."
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["http", "mcp_tools", "mcp_call"],
                        "description": "Probe mode: 'http' (loopback HTTP request), 'mcp_tools' (MCP tools/list), or 'mcp_call' (MCP tools/call). Auto-inferred when omitted."
                    },
                    "method": {
                        "type": "string",
                        "enum": ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"],
                        "description": "HTTP method when mode is 'http' (default GET)."
                    },
                    "path": {
                        "type": "string",
                        "description": "HTTP path starting with '/' when mode is 'http' (default job health_path)."
                    },
                    "headers": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "Optional HTTP request headers map when mode is 'http'."
                    },
                    "body": {
                        "type": "string",
                        "description": "Optional HTTP request body when mode is 'http'."
                    },
                    "tool": {
                        "type": "string",
                        "description": "MCP tool name to invoke when mode is 'mcp_call'."
                    },
                    "arguments": {
                        "type": "object",
                        "description": "JSON arguments object for MCP tool call when mode is 'mcp_call'."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 100,
                        "maximum": 12000,
                        "description": "Probe timeout in milliseconds (default 5000, max 12000)."
                    }
                },
                "required": ["id"],
                "additionalProperties": false
            }
        },
        {
            "name": "register_job",
            "description": "Opt-in management: register or update a declarative TachyonHub Job (One-Shot command, local Dev Server, local MCP server, or Cron task) in ~/.config/tachyon-hub/jobs.json. Auto-slugs `id` from `title` when omitted. Never returns raw env values (only `env_keys`). Disabled by default until `allow_jobs_control` is enabled in TachyonHub → MCP & Agent Settings.",
            "annotations": job_reg,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Optional stable job ID (auto-slugged from title if omitted; passing an existing ID updates it in place)."
                    },
                    "title": {
                        "type": "string",
                        "description": "Human-readable job title displayed in TachyonHub Launcher and Jobs Manager."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["one_shot", "server", "mcp", "cron"],
                        "description": "Job kind: 'one_shot', 'server', 'mcp', or 'cron'."
                    },
                    "command": {
                        "type": "string",
                        "description": "Shell command executed via /bin/zsh -lc."
                    },
                    "description": {
                        "type": "string",
                        "description": "Optional short description of what this job does."
                    },
                    "icon": {
                        "type": "string",
                        "description": "Optional emoji icon (defaults to kind icon)."
                    },
                    "icon_path": {
                        "type": "string",
                        "description": "Optional local icon file path (.svg, .png, .jpg, .webp, .icns, .pdf, .app; supports leading '~'). Remote URLs are rejected."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional working directory (supports leading '~')."
                    },
                    "env": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "Optional environment variables map ({ KEY: VALUE }); stored locally with 0600 permissions and never exposed back in responses."
                    },
                    "port": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 65535,
                        "description": "Optional loopback TCP port for Server or HTTP MCP jobs."
                    },
                    "health_path": {
                        "type": "string",
                        "description": "Optional loopback HTTP health check path starting with '/' (default '/' for server jobs)."
                    },
                    "mcp_transport": {
                        "type": "string",
                        "enum": ["stdio", "loopback_http"],
                        "description": "Optional MCP transport when kind is 'mcp' ('stdio' default or 'loopback_http')."
                    },
                    "mcp_endpoint_path": {
                        "type": "string",
                        "description": "Optional HTTP endpoint path starting with '/' when mcp_transport is 'loopback_http' (default '/mcp')."
                    },
                    "cron_expr": {
                        "type": "string",
                        "description": "Optional 5-field cron expression (or @hourly/@daily/@weekly/@monthly) when kind is 'cron'."
                    },
                    "cron_enabled": {
                        "type": "boolean",
                        "description": "Whether the in-app cron schedule is active when kind is 'cron' (default false)."
                    },
                    "keep_alive_on_quit": {
                        "type": "boolean",
                        "description": "If true, keep managed service running when TachyonHub quits (default false)."
                    },
                    "gateway_expose": {
                        "type": "string",
                        "enum": ["off", "lazy", "direct"],
                        "description": "Optional MCP Gateway exposure mode for MCP jobs ('off' default, 'lazy', or 'direct')."
                    },
                    "standby": {
                        "type": "boolean",
                        "description": "Optional warm standby mode for MCP jobs in the Gateway (default false)."
                    },
                    "secret_env_keys": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of macOS Keychain secret env variable names injected at runtime (names only; never values)."
                    }
                },
                "required": ["title", "kind", "command"],
                "additionalProperties": false
            }
        },
        {
            "name": "unregister_job",
            "description": "Opt-in management: stop (if running) and remove a registered TachyonHub Job from ~/.config/tachyon-hub/jobs.json by ID. Disabled by default until `allow_jobs_control` is enabled in TachyonHub → MCP & Agent Settings.",
            "annotations": job_unreg,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Job ID to unregister (as returned by list_jobs or register_job)."
                    }
                },
                "required": ["id"],
                "additionalProperties": false
            }
        }
    ])
}

fn gateway_meta_tools_schema() -> Vec<Value> {
    vec![
        json!({
            "name": "gateway_search_tools",
            "description": "Search tools across Standby & Lazy downstream MCP servers managed by TachyonHub without bloating tools/list. Call this first to discover downstream tools and their input schemas.",
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Optional search keywords over tool names, descriptions, and server names."
                    },
                    "server": {
                        "type": "string",
                        "description": "Optional downstream MCP server job ID or title filter."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 40,
                        "description": "Maximum number of tool matches to return (default 10, max 40)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "gateway_call_tool",
            "description": "Invoke a tool on a downstream MCP server managed by TachyonHub Gateway (credentials stay isolated inside TachyonHub Keychain).",
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": true
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "server": {
                        "type": "string",
                        "description": "Downstream MCP server job ID returned by gateway_search_tools."
                    },
                    "tool": {
                        "type": "string",
                        "description": "Downstream MCP tool name returned by gateway_search_tools."
                    },
                    "arguments": {
                        "type": "object",
                        "description": "JSON object arguments matching the downstream tool's inputSchema."
                    }
                },
                "required": ["server", "tool"],
                "additionalProperties": false
            }
        }),
    ]
}

fn build_profile_ipc_params(profile: Option<&str>) -> Value {
    match profile.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => json!({ "profile": p }),
        None => json!({}),
    }
}

fn build_mcp_tools_list(
    profile: Option<&str>,
    effective_ver: McpProtocolVersion,
    dispatch: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Vec<Value> {
    let profile_params = build_profile_ipc_params(profile);
    let (allow_native_tools, gateway_enabled, allow_gateway_tools) =
        match dispatch("gateway_status", profile_params.clone()) {
            Ok(status) => (
                status["allow_native_tools"].as_bool().unwrap_or(true),
                status["gateway_enabled"].as_bool().unwrap_or(false),
                status["allow_gateway_tools"].as_bool().unwrap_or(false),
            ),
            Err(_) => (true, false, false),
        };

    let mut tools: Vec<Value> = Vec::new();
    if allow_native_tools
        && let Some(native) = mcp_tools_schema().as_array()
    {
        for tool in native {
            let mut t = tool.clone();
            if !effective_ver.supports_annotations()
                && let Some(obj) = t.as_object_mut()
            {
                obj.remove("annotations");
            }
            tools.push(t);
        }
    }

    if gateway_enabled && allow_gateway_tools {
        for mut meta_tool in gateway_meta_tools_schema() {
            if !effective_ver.supports_annotations()
                && let Some(obj) = meta_tool.as_object_mut()
            {
                obj.remove("annotations");
            }
            tools.push(meta_tool);
        }

        let mut direct_params = match profile_params {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        direct_params.insert(
            "protocol_version".to_string(),
            Value::String(effective_ver.as_str().to_string()),
        );

        if let Ok(direct_val) = dispatch("gateway_list_direct_tools", Value::Object(direct_params))
            && let Some(hits) = direct_val["tools"].as_array()
        {
            for hit in hits {
                let Some(direct_name) = hit["direct_name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if tools
                    .iter()
                    .any(|t| t["name"].as_str() == Some(direct_name))
                {
                    continue;
                }
                let server_title = hit["server_title"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| hit["server_id"].as_str().map(str::trim).filter(|s| !s.is_empty()))
                    .unwrap_or("MCP");
                let raw_desc = hit["description"].as_str().unwrap_or("").trim();
                let desc = if raw_desc.is_empty() {
                    format!("[{server_title}]")
                } else {
                    format!("[{server_title}] {raw_desc}")
                };
                let input_schema = hit
                    .get("input_schema")
                    .filter(|v| v.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));

                let mut tool_obj = serde_json::Map::new();
                tool_obj.insert("name".to_string(), Value::String(direct_name.to_string()));
                tool_obj.insert("description".to_string(), Value::String(desc));
                tool_obj.insert("inputSchema".to_string(), input_schema);

                if effective_ver.supports_structured_output() {
                    if let Some(title) = hit
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        tool_obj.insert("title".to_string(), Value::String(title.to_string()));
                    }
                    if let Some(output_schema) = hit
                        .get("output_schema")
                        .or_else(|| hit.get("outputSchema"))
                        .filter(|v| v.is_object())
                    {
                        tool_obj.insert("outputSchema".to_string(), output_schema.clone());
                    }
                }
                if effective_ver.supports_annotations()
                    && let Some(annotations) = hit.get("annotations").filter(|v| v.is_object())
                {
                    tool_obj.insert("annotations".to_string(), annotations.clone());
                }
                if effective_ver.supports_icons() {
                    if let Some(icons) = hit
                        .get("icons")
                        .and_then(Value::as_array)
                        .filter(|arr| !arr.is_empty())
                    {
                        tool_obj.insert("icons".to_string(), Value::Array(icons.clone()));
                    }
                    if let Some(execution) = hit.get("execution").filter(|v| v.is_object()) {
                        tool_obj.insert("execution".to_string(), execution.clone());
                    }
                }

                tools.push(Value::Object(tool_obj));
            }
        }
    }

    tools
}

fn is_known_mcp_tool(name: &str) -> bool {
    matches!(
        name,
        "mac_overview"
            | "hub_search"
            | "list_activities"
            | "list_providers"
            | "get_system_tasks"
            | "disk_volume_summary"
            | "disk_usage_breakdown"
            | "disk_cleanup_diagnose"
            | "focus_activity"
            | "list_recent_shots"
            | "list_clipboard"
            | "list_jobs"
            | "get_job_logs"
            | "control_job"
            | "probe_job"
            | "register_job"
            | "unregister_job"
    )
}

fn dispatch_mcp_tool_call(
    tool_name: &str,
    arguments: Value,
    dispatch: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Result<Result<Value, String>, String> {
    match tool_name {
        "control_job" => {
            let Some(id) = arguments
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err("Invalid params: `control_job` requires non-empty string 'id'".to_string());
            };
            let Some(action) = arguments
                .get("action")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err(
                    "Invalid params: `control_job` requires 'action' ('start', 'stop', 'restart', or 'run')"
                        .to_string(),
                );
            };
            let (ipc_method, ipc_params) = match action {
                "start" => ("start_job", json!({ "id": id })),
                "stop" => ("stop_job", json!({ "id": id })),
                "restart" => ("restart_job", json!({ "id": id })),
                "run" => {
                    let mut p = serde_json::Map::new();
                    p.insert("id".to_string(), Value::String(id.to_string()));
                    if let Some(args) = arguments.get("args")
                        && !args.is_null()
                    {
                        if !args.is_array() {
                            return Err(
                                "Invalid params: `control_job` field 'args' must be an array of strings"
                                    .to_string(),
                            );
                        }
                        p.insert("args".to_string(), args.clone());
                    }
                    ("run_job", Value::Object(p))
                }
                other => {
                    return Err(format!(
                        "Invalid params: unknown `control_job` action '{other}' (expected 'start', 'stop', 'restart', or 'run')"
                    ));
                }
            };
            Ok(dispatch(ipc_method, ipc_params))
        }
        "probe_job" => {
            let Some(id) = arguments
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err("Invalid params: `probe_job` requires non-empty string 'id'".to_string());
            };
            let mode = arguments
                .get("mode")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let tool = arguments
                .get("tool")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let timeout_ms = arguments.get("timeout_ms").cloned();

            let build_http_params = || {
                let mut p = serde_json::Map::new();
                p.insert("id".to_string(), Value::String(id.to_string()));
                for key in ["method", "path", "headers", "body", "timeout_ms"] {
                    if let Some(v) = arguments.get(key)
                        && !v.is_null()
                    {
                        p.insert(key.to_string(), v.clone());
                    }
                }
                Value::Object(p)
            };

            let build_mcp_list_params = || {
                let mut p = serde_json::Map::new();
                p.insert("id".to_string(), Value::String(id.to_string()));
                if let Some(ref ms) = timeout_ms
                    && !ms.is_null()
                {
                    p.insert("timeout_ms".to_string(), ms.clone());
                }
                Value::Object(p)
            };

            let build_mcp_call_params = |tool_name: &str| -> Result<Value, String> {
                let mut p = serde_json::Map::new();
                p.insert("id".to_string(), Value::String(id.to_string()));
                p.insert("tool".to_string(), Value::String(tool_name.to_string()));
                if let Some(args) = arguments.get("arguments")
                    && !args.is_null()
                {
                    if !args.is_object() {
                        return Err(
                            "Invalid params: `probe_job` field 'arguments' must be a JSON object"
                                .to_string(),
                        );
                    }
                    p.insert("arguments".to_string(), args.clone());
                }
                if let Some(ref ms) = timeout_ms
                    && !ms.is_null()
                {
                    p.insert("timeout_ms".to_string(), ms.clone());
                }
                Ok(Value::Object(p))
            };

            match mode {
                Some("http") => Ok(dispatch("probe_job_http", build_http_params())),
                Some("mcp_tools") => Ok(dispatch("probe_job_mcp", build_mcp_list_params())),
                Some("mcp_call") => {
                    let Some(t) = tool else {
                        return Err(
                            "Invalid params: `probe_job` with mode='mcp_call' requires non-empty string 'tool'"
                                .to_string(),
                        );
                    };
                    let params = build_mcp_call_params(t)?;
                    Ok(dispatch("call_job_mcp_tool", params))
                }
                Some(other) => Err(format!(
                    "Invalid params: unknown `probe_job` mode '{other}' (expected 'http', 'mcp_tools', or 'mcp_call')"
                )),
                None => {
                    if let Some(t) = tool {
                        let params = build_mcp_call_params(t)?;
                        Ok(dispatch("call_job_mcp_tool", params))
                    } else if arguments.get("method").is_some_and(|v| !v.is_null())
                        || arguments.get("path").is_some_and(|v| !v.is_null())
                        || arguments.get("body").is_some_and(|v| !v.is_null())
                        || arguments.get("headers").is_some_and(|v| !v.is_null())
                    {
                        Ok(dispatch("probe_job_http", build_http_params()))
                    } else {
                        // Default to HTTP probe; if job has no HTTP port (INVALID_JOB), fall back to MCP probe.
                        let res = dispatch("probe_job_http", build_http_params());
                        match res {
                            Err(ref e) if e.contains("[INVALID_JOB]") => {
                                Ok(dispatch("probe_job_mcp", build_mcp_list_params()))
                            }
                            other => Ok(other),
                        }
                    }
                }
            }
        }
        "register_job" => {
            let Some(kind_raw) = arguments
                .get("kind")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err(
                    "Invalid params: `register_job` requires non-empty string 'kind' ('one_shot', 'server', 'mcp', or 'cron')"
                        .to_string(),
                );
            };
            let _ = normalize_job_kind_flag(kind_raw)
                .map_err(|e| format!("Invalid params: {e}"))?;
            let _ = parse_job_def_from_json(&arguments, &[])
                .map_err(|e| format!("Invalid params: {e}"))?;
            Ok(dispatch("register_job", arguments))
        }
        "unregister_job" => {
            let Some(id) = arguments
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err(
                    "Invalid params: `unregister_job` requires non-empty string 'id'".to_string(),
                );
            };
            Ok(dispatch("unregister_job", json!({ "id": id })))
        }
        _ => Ok(dispatch(tool_name, arguments)),
    }
}

fn mcp_prompts_list() -> Value {
    json!([
        {
            "name": "diagnose_disk_space",
            "description": "Inspect macOS volume usage and caches via TachyonHub's read-only disk tools and produce a safe, prioritized cleanup plan without deleting anything automatically.",
            "arguments": [
                {
                    "name": "path",
                    "description": "Optional folder path to drill into with disk_usage_breakdown (e.g. '~', '~/Downloads', '~/Library').",
                    "required": false
                }
            ]
        },
        {
            "name": "diagnose_mac_performance",
            "description": "Analyze live macOS CPU, physical footprint RAM, and active tasks via mac_overview and get_system_tasks to identify performance hotspots.",
            "arguments": []
        }
    ])
}

fn resolve_mcp_prompt(name: &str, arguments: &Value) -> Result<Value, String> {
    match name {
        "diagnose_disk_space" => {
            let target_path = arguments
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let extra_step = match target_path {
                Some(p) => format!(
                    "3. Call `disk_usage_breakdown` on `{p}` to inspect its largest direct children."
                ),
                None => "3. Optionally call `disk_usage_breakdown` on `~` or the largest reported folders if more detail is helpful.".to_string(),
            };

            let prompt_text = format!(
                "Diagnose disk space on this Mac using TachyonHub's read-only tools:\n\
                 1. Call `disk_volume_summary` to check Finder-accurate free space and mounted volumes.\n\
                 2. Call `disk_cleanup_diagnose` to locate caches, rebuildable developer artifacts, and large user folders.\n\
                 {extra_step}\n\n\
                 Present a clear, prioritized cleanup plan grouped by safety tier (`safe_cache`, `rebuildable`, `review_needed`) with estimated reclaimable space and exact manual steps for the user to review. \
                 IMPORTANT: Never delete, unlink, or move any files to Trash automatically."
            );

            Ok(json!({
                "description": "Safe read-only macOS disk space diagnosis and prioritized cleanup plan.",
                "messages": [
                    {
                        "role": "user",
                        "content": {
                            "type": "text",
                            "text": prompt_text
                        }
                    }
                ]
            }))
        }
        "diagnose_mac_performance" => Ok(json!({
            "description": "Analyze live macOS CPU and physical footprint RAM hotspots.",
            "messages": [
                {
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": "Diagnose current performance on this Mac using TachyonHub's read-only tools:\n\
                                 1. Call `mac_overview` for a quick snapshot of CPU, RAM, storage, and active workload.\n\
                                 2. Call `get_system_tasks` (sorted by `memory` and, if CPU is elevated, also by `cpu` with `view: \"all\"`) to pinpoint the heaviest applications and background processes.\n\
                                 3. Summarize the top CPU and physical footprint RAM hotspots, explain likely causes, and suggest safe actions the user can take (never terminate processes automatically)."
                    }
                }
            ]
        })),
        other => Err(format!("Unknown prompt: {other}")),
    }
}

fn parse_ipc_mcp_rpc_error(err: &str) -> Option<(i64, String)> {
    let rest = err.strip_prefix("[MCP_RPC_")?;
    let (digits, msg) = rest.split_once(']')?;
    let abs_code: i64 = digits.parse().ok()?;
    if abs_code <= 0 {
        return None;
    }
    Some((-abs_code, msg.trim().to_string()))
}

fn map_task_ipc_error(req_id: Value, err: String) -> Value {
    if let Some((code, msg)) = parse_ipc_mcp_rpc_error(&err) {
        mcp_error(req_id, code, msg)
    } else if let Some(msg) = err.strip_prefix("[INVALID_PARAMS]") {
        mcp_error(req_id, -32602, msg.trim())
    } else {
        mcp_error(req_id, -32000, err)
    }
}

fn extract_mcp_task_id<'a>(
    params: &'a serde_json::Map<String, Value>,
    method: &str,
) -> Result<&'a str, String> {
    params
        .get("taskId")
        .or_else(|| params.get("task_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Invalid params: `{method}` requires non-empty string 'taskId'"))
}

/// Pure, testable MCP JSON-RPC 2.0 request handler for one NDJSON input line.
/// Returns `None` for blank lines and JSON-RPC notifications (e.g. `notifications/initialized`).
#[allow(dead_code)]
pub fn handle_mcp_json_line(
    line: &str,
    dispatch: &dyn Fn(&str, Value) -> Result<Value, String>,
) -> Option<Value> {
    handle_mcp_json_line_with_profile(line, None, dispatch)
}

/// Profile-aware MCP JSON-RPC 2.0 request handler for one NDJSON input line.
pub fn handle_mcp_json_line_with_profile(
    line: &str,
    profile: Option<&str>,
    dispatch: &dyn Fn(&str, Value) -> Result<Value, String>,
) -> Option<Value> {
    let mut session = McpSessionContext::with_profile(profile);
    let mut adapter = |m: &str, p: Value| dispatch(m, p);
    handle_mcp_json_line_value_with_session(line, &mut session, &mut adapter)
}

/// Session-aware MCP JSON-RPC 2.0 request handler (`2024-11-05` .. `2026-07-28`) returning a
/// serialized JSON line (or `None` for blank lines and notifications).
pub fn handle_mcp_json_line_with_session<F>(
    line: &str,
    session: &mut McpSessionContext,
    mut dispatch: F,
) -> Option<String>
where
    F: FnMut(&str, Value) -> Result<Value, String>,
{
    let resp = handle_mcp_json_line_value_with_session(line, session, &mut dispatch)?;
    serde_json::to_string(&resp).ok()
}

fn handle_mcp_json_line_value_with_session(
    line: &str,
    session: &mut McpSessionContext,
    dispatch: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Option<Value> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let msg: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(err) => {
            return Some(mcp_error(Value::Null, -32700, format!("Parse error: {err}")));
        }
    };

    let Some(obj) = msg.as_object() else {
        return Some(mcp_error(
            Value::Null,
            -32600,
            "Invalid Request: expected JSON object",
        ));
    };

    let id = obj.get("id").cloned();

    if let Some(version) = obj.get("jsonrpc")
        && version.as_str() != Some("2.0")
    {
        return Some(mcp_error(
            id.unwrap_or(Value::Null),
            -32600,
            "Invalid Request: jsonrpc version must be \"2.0\"",
        ));
    }

    let Some(method) = obj.get("method").and_then(|v| v.as_str()) else {
        return Some(mcp_error(
            id.unwrap_or(Value::Null),
            -32600,
            "Invalid Request: missing string 'method'",
        ));
    };

    // Notifications (no `id`, or explicit MCP notifications/*) produce no response.
    if method == "notifications/initialized" || id.is_none() {
        return None;
    }

    let req_id = id.unwrap_or(Value::Null);
    let raw_params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
    let (meta_ver, meta_caps) = PolyfillPipeline::extract_stateless_meta(&raw_params);
    let effective_ver = meta_ver.unwrap_or(session.negotiated_version);
    let effective_client_caps = meta_caps
        .as_ref()
        .or(session.client_capabilities.as_ref());
    let profile = session.default_profile.as_deref();

    match method {
        "initialize" => {
            let req_ver = raw_params
                .get("protocolVersion")
                .and_then(Value::as_str);
            let negotiated =
                McpProtocolVersion::negotiate(req_ver, McpProtocolVersion::V2026_07_28);
            session.negotiated_version = negotiated;
            session.client_capabilities = raw_params
                .get("capabilities")
                .filter(|v| v.is_object())
                .cloned();
            let capabilities = PolyfillPipeline::build_initialize_capabilities(
                negotiated,
                &GatewayPolyfillConfig::default(),
            );
            Some(mcp_ok(
                req_id,
                json!({
                    "protocolVersion": negotiated.as_str(),
                    "capabilities": capabilities,
                    "serverInfo": {
                        "name": "tachyon-hub",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            ))
        }
        "server/discover" => Some(mcp_ok(
            req_id,
            PolyfillPipeline::build_server_discover_result(
                "tachyon-hub",
                env!("CARGO_PKG_VERSION"),
                &GatewayPolyfillConfig::default(),
                &[],
            ),
        )),
        "ping" => Some(mcp_ok(req_id, json!({}))),
        "tools/list" => Some(mcp_ok(
            req_id,
            json!({
                "tools": build_mcp_tools_list(profile, effective_ver, dispatch)
            }),
        )),
        "prompts/list" => Some(mcp_ok(
            req_id,
            json!({
                "prompts": mcp_prompts_list()
            }),
        )),
        "prompts/get" => {
            let Some(params) = obj.get("params").and_then(|v| v.as_object()) else {
                return Some(mcp_error(
                    req_id,
                    -32602,
                    "Invalid params: expected object with 'name'",
                ));
            };

            let Some(prompt_name) = params
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            else {
                return Some(mcp_error(
                    req_id,
                    -32602,
                    "Invalid params: missing prompt 'name'",
                ));
            };

            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => json!({}),
                Some(v) if v.is_object() => v.clone(),
                Some(_) => {
                    return Some(mcp_error(
                        req_id,
                        -32602,
                        "Invalid params: 'arguments' must be a JSON object",
                    ));
                }
            };

            match resolve_mcp_prompt(prompt_name, &arguments) {
                Ok(result) => Some(mcp_ok(req_id, result)),
                Err(msg) => Some(mcp_error(req_id, -32602, msg)),
            }
        }
        "tasks/get" => {
            let Some(params) = obj.get("params").and_then(|v| v.as_object()) else {
                return Some(mcp_error(
                    req_id,
                    -32602,
                    "Invalid params: `tasks/get` requires object with 'taskId'",
                ));
            };
            let task_id = match extract_mcp_task_id(params, "tasks/get") {
                Ok(t) => t,
                Err(msg) => return Some(mcp_error(req_id, -32602, msg)),
            };
            let mut ipc_params = serde_json::Map::new();
            ipc_params.insert("task_id".to_string(), Value::String(task_id.to_string()));
            ipc_params.insert(
                "protocol_version".to_string(),
                Value::String(effective_ver.as_str().to_string()),
            );
            if let Some(p) = profile {
                ipc_params.insert("profile".to_string(), Value::String(p.to_string()));
            }
            match dispatch("gateway_task_get", Value::Object(ipc_params)) {
                Ok(res) => Some(mcp_ok(req_id, res)),
                Err(err) => Some(map_task_ipc_error(req_id, err)),
            }
        }
        "tasks/result" => {
            let Some(params) = obj.get("params").and_then(|v| v.as_object()) else {
                return Some(mcp_error(
                    req_id,
                    -32602,
                    "Invalid params: `tasks/result` requires object with 'taskId'",
                ));
            };
            let task_id = match extract_mcp_task_id(params, "tasks/result") {
                Ok(t) => t,
                Err(msg) => return Some(mcp_error(req_id, -32602, msg)),
            };
            let mut ipc_params = serde_json::Map::new();
            ipc_params.insert("task_id".to_string(), Value::String(task_id.to_string()));
            ipc_params.insert(
                "protocol_version".to_string(),
                Value::String(effective_ver.as_str().to_string()),
            );
            if let Some(wait_val) = params.get("waitMs").or_else(|| params.get("wait_ms"))
                && !wait_val.is_null()
            {
                let Some(wait_ms) = wait_val.as_u64() else {
                    return Some(mcp_error(
                        req_id,
                        -32602,
                        "Invalid params: `tasks/result` field 'waitMs' must be a non-negative integer",
                    ));
                };
                ipc_params.insert("wait_ms".to_string(), json!(wait_ms));
            }
            if let Some(p) = profile {
                ipc_params.insert("profile".to_string(), Value::String(p.to_string()));
            }
            match dispatch("gateway_task_result", Value::Object(ipc_params)) {
                Ok(res) => Some(mcp_ok(req_id, res)),
                Err(err) => Some(map_task_ipc_error(req_id, err)),
            }
        }
        "tasks/cancel" => {
            let Some(params) = obj.get("params").and_then(|v| v.as_object()) else {
                return Some(mcp_error(
                    req_id,
                    -32602,
                    "Invalid params: `tasks/cancel` requires object with 'taskId'",
                ));
            };
            let task_id = match extract_mcp_task_id(params, "tasks/cancel") {
                Ok(t) => t,
                Err(msg) => return Some(mcp_error(req_id, -32602, msg)),
            };
            let mut ipc_params = serde_json::Map::new();
            ipc_params.insert("task_id".to_string(), Value::String(task_id.to_string()));
            ipc_params.insert(
                "protocol_version".to_string(),
                Value::String(effective_ver.as_str().to_string()),
            );
            if let Some(p) = profile {
                ipc_params.insert("profile".to_string(), Value::String(p.to_string()));
            }
            match dispatch("gateway_task_cancel", Value::Object(ipc_params)) {
                Ok(res) => Some(mcp_ok(req_id, res)),
                Err(err) => Some(map_task_ipc_error(req_id, err)),
            }
        }
        "tasks/list" => {
            let params_opt = match obj.get("params") {
                None | Some(Value::Null) => None,
                Some(Value::Object(m)) => Some(m),
                Some(_) => {
                    return Some(mcp_error(
                        req_id,
                        -32602,
                        "Invalid params: `tasks/list` expects a JSON object",
                    ));
                }
            };
            let mut ipc_params = serde_json::Map::new();
            ipc_params.insert(
                "protocol_version".to_string(),
                Value::String(effective_ver.as_str().to_string()),
            );
            if let Some(params) = params_opt {
                if let Some(cursor) = params.get("cursor")
                    && !cursor.is_null()
                {
                    let Some(s) = cursor.as_str() else {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `tasks/list` field 'cursor' must be a string",
                        ));
                    };
                    if !s.trim().is_empty() {
                        ipc_params.insert("cursor".to_string(), Value::String(s.trim().to_string()));
                    }
                }
                if let Some(ps) = params.get("pageSize").or_else(|| params.get("page_size"))
                    && !ps.is_null()
                {
                    let Some(n) = ps.as_u64().filter(|&v| v > 0) else {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `tasks/list` field 'pageSize' must be a positive integer",
                        ));
                    };
                    ipc_params.insert("page_size".to_string(), json!(n));
                }
            }
            if let Some(p) = profile {
                ipc_params.insert("profile".to_string(), Value::String(p.to_string()));
            }
            match dispatch("gateway_task_list", Value::Object(ipc_params)) {
                Ok(res) => Some(mcp_ok(req_id, res)),
                Err(err) => Some(map_task_ipc_error(req_id, err)),
            }
        }
        "tasks/update" => {
            let Some(params) = obj.get("params").and_then(|v| v.as_object()) else {
                return Some(mcp_error(
                    req_id,
                    -32602,
                    "Invalid params: `tasks/update` requires object with 'taskId'",
                ));
            };
            let task_id = match extract_mcp_task_id(params, "tasks/update") {
                Ok(t) => t,
                Err(msg) => return Some(mcp_error(req_id, -32602, msg)),
            };
            let mut ipc_params = serde_json::Map::new();
            ipc_params.insert("task_id".to_string(), Value::String(task_id.to_string()));
            ipc_params.insert(
                "protocol_version".to_string(),
                Value::String(effective_ver.as_str().to_string()),
            );
            if let Some(input) = params.get("input") {
                ipc_params.insert("input".to_string(), input.clone());
            }
            if let Some(p) = profile {
                ipc_params.insert("profile".to_string(), Value::String(p.to_string()));
            }
            match dispatch("gateway_task_update", Value::Object(ipc_params)) {
                Ok(res) => Some(mcp_ok(req_id, res)),
                Err(err) => Some(map_task_ipc_error(req_id, err)),
            }
        }
        "tools/call" => {
            let Some(params) = obj.get("params").and_then(|v| v.as_object()) else {
                return Some(mcp_error(
                    req_id,
                    -32602,
                    "Invalid params: expected object with 'name'",
                ));
            };

            let Some(tool_name) = params
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            else {
                return Some(mcp_error(
                    req_id,
                    -32602,
                    "Invalid params: missing tool 'name'",
                ));
            };

            let direct_target = crate::policy::parse_gateway_direct_tool_name(tool_name);
            let is_gw_meta = matches!(tool_name, "gateway_search_tools" | "gateway_call_tool");

            if !is_known_mcp_tool(tool_name) && !is_gw_meta && direct_target.is_none() {
                return Some(mcp_error(
                    req_id,
                    -32602,
                    format!("Unknown tool: {tool_name}"),
                ));
            }

            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => json!({}),
                Some(v) if v.is_object() => v.clone(),
                Some(_) => {
                    return Some(mcp_error(
                        req_id,
                        -32602,
                        "Invalid params: 'arguments' must be a JSON object",
                    ));
                }
            };

            if tool_name == "hub_search" {
                let mut ipc_params = serde_json::Map::new();
                if let Some(q) = arguments.get("query")
                    && !q.is_null()
                {
                    if !q.is_string() {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `hub_search` field 'query' must be a string",
                        ));
                    }
                    ipc_params.insert("query".to_string(), q.clone());
                }
                if let Some(scopes) = arguments.get("scopes")
                    && !scopes.is_null()
                {
                    let Some(arr) = scopes.as_array() else {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `hub_search` field 'scopes' must be an array of strings",
                        ));
                    };
                    if arr.iter().any(|v| !v.is_string()) {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `hub_search` field 'scopes' must contain only strings",
                        ));
                    }
                    ipc_params.insert("scopes".to_string(), scopes.clone());
                }
                if let Some(kinds) = arguments.get("kinds")
                    && !kinds.is_null()
                {
                    let Some(arr) = kinds.as_array() else {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `hub_search` field 'kinds' must be an array of strings",
                        ));
                    };
                    if arr.iter().any(|v| !v.is_string()) {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `hub_search` field 'kinds' must contain only strings",
                        ));
                    }
                    ipc_params.insert("kinds".to_string(), kinds.clone());
                }
                if let Some(lim) = arguments.get("limit")
                    && !lim.is_null()
                {
                    if lim.as_u64().is_none_or(|n| n == 0) {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `hub_search` field 'limit' must be a positive integer",
                        ));
                    }
                    ipc_params.insert("limit".to_string(), lim.clone());
                }
                let explicit_profile = match arguments.get("profile") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => {
                        let trimmed = s.trim();
                        if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed.to_string())
                        }
                    }
                    Some(_) => {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `hub_search` field 'profile' must be a string",
                        ));
                    }
                };
                if let Some(p) = explicit_profile.or_else(|| {
                    profile
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                }) {
                    ipc_params.insert("profile".to_string(), Value::String(p));
                }
                return match dispatch("hub_search", Value::Object(ipc_params)) {
                    Ok(result) => {
                        let pretty = serde_json::to_string_pretty(&result)
                            .unwrap_or_else(|_| result.to_string());
                        Some(mcp_ok(
                            req_id,
                            json!({
                                "content": [{ "type": "text", "text": pretty }],
                                "isError": false
                            }),
                        ))
                    }
                    Err(err) => Some(mcp_ok(
                        req_id,
                        json!({
                            "content": [{ "type": "text", "text": err }],
                            "isError": true
                        }),
                    )),
                };
            }

            if tool_name == "gateway_search_tools" {
                let mut ipc_params = serde_json::Map::new();
                if let Some(q) = arguments.get("query")
                    && !q.is_null()
                {
                    if !q.is_string() {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `gateway_search_tools` field 'query' must be a string",
                        ));
                    }
                    ipc_params.insert("query".to_string(), q.clone());
                }
                if let Some(srv) = arguments.get("server")
                    && !srv.is_null()
                {
                    if !srv.is_string() {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `gateway_search_tools` field 'server' must be a string",
                        ));
                    }
                    ipc_params.insert("server".to_string(), srv.clone());
                }
                if let Some(lim) = arguments.get("limit")
                    && !lim.is_null()
                {
                    if lim.as_u64().is_none() {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `gateway_search_tools` field 'limit' must be an integer",
                        ));
                    }
                    ipc_params.insert("limit".to_string(), lim.clone());
                }
                if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
                    ipc_params.insert("profile".to_string(), Value::String(p.to_string()));
                }
                ipc_params.insert(
                    "protocol_version".to_string(),
                    Value::String(effective_ver.as_str().to_string()),
                );
                return match dispatch("gateway_search_tools", Value::Object(ipc_params)) {
                    Ok(result) => {
                        let pretty = serde_json::to_string_pretty(&result)
                            .unwrap_or_else(|_| result.to_string());
                        Some(mcp_ok(
                            req_id,
                            json!({
                                "content": [{ "type": "text", "text": pretty }],
                                "isError": false
                            }),
                        ))
                    }
                    Err(err) => Some(mcp_ok(
                        req_id,
                        json!({
                            "content": [{ "type": "text", "text": err }],
                            "isError": true
                        }),
                    )),
                };
            }

            if tool_name == "gateway_call_tool" || direct_target.is_some() {
                let task_req = match params.get("task") {
                    None | Some(Value::Null) => None,
                    Some(v) if v.is_object() => Some(v.clone()),
                    Some(_) => {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: 'task' must be a JSON object",
                        ));
                    }
                };

                let (server_id, upstream_tool, call_args) = if let Some((srv, t)) = direct_target {
                    (srv.to_string(), t.to_string(), arguments)
                } else {
                    let Some(srv) = arguments
                        .get("server")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `gateway_call_tool` requires non-empty string 'server'",
                        ));
                    };
                    let Some(t) = arguments
                        .get("tool")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return Some(mcp_error(
                            req_id,
                            -32602,
                            "Invalid params: `gateway_call_tool` requires non-empty string 'tool'",
                        ));
                    };
                    let inner_args = match arguments.get("arguments") {
                        None | Some(Value::Null) => json!({}),
                        Some(v) if v.is_object() => v.clone(),
                        Some(_) => {
                            return Some(mcp_error(
                                req_id,
                                -32602,
                                "Invalid params: `gateway_call_tool` field 'arguments' must be a JSON object",
                            ));
                        }
                    };
                    (srv.to_string(), t.to_string(), inner_args)
                };

                let mut ipc_params = serde_json::Map::new();
                ipc_params.insert("server".to_string(), Value::String(server_id));
                ipc_params.insert("tool".to_string(), Value::String(upstream_tool));
                ipc_params.insert("arguments".to_string(), call_args);
                ipc_params.insert(
                    "protocol_version".to_string(),
                    Value::String(effective_ver.as_str().to_string()),
                );
                if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
                    ipc_params.insert("profile".to_string(), Value::String(p.to_string()));
                }
                if let Some(caps) = effective_client_caps {
                    ipc_params.insert("client_capabilities".to_string(), caps.clone());
                }
                if let Some(t) = task_req {
                    ipc_params.insert("task".to_string(), t);
                }

                return match dispatch("gateway_call_tool", Value::Object(ipc_params)) {
                    Ok(result) => {
                        if let Some(task_val) = result.get("task").filter(|v| !v.is_null()) {
                            return Some(mcp_ok(req_id, task_val.clone()));
                        }

                        let content = result
                            .get("content_blocks")
                            .and_then(Value::as_array)
                            .filter(|arr| !arr.is_empty())
                            .cloned()
                            .map(Value::Array)
                            .unwrap_or_else(|| {
                                let text = result
                                    .get("text_preview")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| {
                                        serde_json::to_string_pretty(&result)
                                            .unwrap_or_else(|_| result.to_string())
                                    });
                                json!([{ "type": "text", "text": text }])
                            });
                        let is_error = result
                            .get("is_error")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let mut call_res = serde_json::Map::new();
                        call_res.insert("content".to_string(), content);
                        call_res.insert("isError".to_string(), Value::Bool(is_error));
                        if effective_ver.supports_structured_output()
                            && let Some(sc) =
                                result.get("structured_content").filter(|v| !v.is_null())
                        {
                            call_res.insert("structuredContent".to_string(), sc.clone());
                        }
                        Some(mcp_ok(req_id, Value::Object(call_res)))
                    }
                    Err(err) => {
                        if let Some((code, msg)) = parse_ipc_mcp_rpc_error(&err) {
                            Some(mcp_error(req_id, code, msg))
                        } else {
                            Some(mcp_ok(
                                req_id,
                                json!({
                                    "content": [{ "type": "text", "text": err }],
                                    "isError": true
                                }),
                            ))
                        }
                    }
                };
            }

            match dispatch_mcp_tool_call(tool_name, arguments, dispatch) {
                Err(param_err) => Some(mcp_error(req_id, -32602, param_err)),
                Ok(Ok(result)) => {
                    let pretty = serde_json::to_string_pretty(&result)
                        .unwrap_or_else(|_| result.to_string());
                    Some(mcp_ok(
                        req_id,
                        json!({
                            "content": [
                                {
                                    "type": "text",
                                    "text": pretty
                                }
                            ],
                            "isError": false
                        }),
                    ))
                }
                Ok(Err(err)) => Some(mcp_ok(
                    req_id,
                    json!({
                        "content": [
                            {
                                "type": "text",
                                "text": err
                            }
                        ],
                        "isError": true
                    }),
                )),
            }
        }
        other => Some(mcp_error(
            req_id,
            -32601,
            format!("Method not found: {other}"),
        )),
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn gui_launch_and_launchservices_psn_args_return_none() {
        assert!(parse_cli_command(&s(&["feather-hub"])).is_none());
        assert!(parse_cli_command(&s(&["feather-hub", "-psn_0_1234567"])).is_none());
        assert!(try_run_cli_or_mcp(&s(&["feather-hub", "-psn_0_999"])).is_none());
    }

    #[test]
    fn cli_arg_parsing_covers_all_commands_and_flags() {
        assert_eq!(
            parse_cli_command(&s(&["fc", "--help"])).unwrap().unwrap(),
            CliCommand::Help
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "ping", "--json"])).unwrap().unwrap(),
            CliCommand::Status { json: true }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "overview", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::Overview { json: true }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fc",
                "activity",
                "list",
                "--provider",
                "safari",
                "--state=active",
                "--query",
                "docs",
                "--limit",
                "10",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::ActivityList {
                provider: Some("safari".to_string()),
                state: Some("active".to_string()),
                query: Some("docs".to_string()),
                limit: Some(10),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "activity", "providers", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::ActivityProviders { json: true }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "activity", "focus", "safari:1:2"]))
                .unwrap()
                .unwrap(),
            CliCommand::ActivityFocus {
                id: "safari:1:2".to_string(),
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fc", "tasks", "--all", "--sort", "cpu", "--limit=15", "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::Tasks {
                all: true,
                sort: Some("cpu".to_string()),
                limit: Some(15),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "disk", "summary", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::DiskSummary { json: true }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fc",
                "disk",
                "usage",
                "~/Downloads",
                "--limit",
                "12",
                "--sort=modified",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::DiskUsage {
                path: Some("~/Downloads".to_string()),
                limit: Some(12),
                sort: Some("modified".to_string()),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "disk", "usage"]))
                .unwrap()
                .unwrap(),
            CliCommand::DiskUsage {
                path: None,
                limit: None,
                sort: None,
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "disk", "diagnose", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::DiskDiagnose { json: true }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "shots", "--limit", "5", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::Shots {
                limit: Some(5),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fc", "clipboard", "--query", "rust", "--limit", "8", "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::Clipboard {
                query: Some("rust".to_string()),
                limit: Some(8),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "--mcp"])).unwrap().unwrap(),
            CliCommand::McpStdio { profile: None }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "--mcp", "--profile", "codex"]))
                .unwrap()
                .unwrap(),
            CliCommand::McpStdio {
                profile: Some("codex".to_string())
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "--profile=claude-code", "--mcp"]))
                .unwrap()
                .unwrap(),
            CliCommand::McpStdio {
                profile: Some("claude-code".to_string())
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fc", "--profile", "antigravity", "mcp"]))
                .unwrap()
                .unwrap(),
            CliCommand::McpStdio {
                profile: Some("antigravity".to_string())
            }
        );
        assert!(parse_cli_command(&s(&["fc", "--profile", "codex"]))
            .unwrap()
            .is_err());

        // Invalid inputs produce clear Err
        assert!(parse_cli_command(&s(&["fc", "activity", "focus"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fc", "tasks", "--sort", "bogus"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fc", "disk"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fc", "disk", "delete"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fc", "disk", "usage", "--sort", "bogus"]))
            .unwrap()
            .is_err());
        assert!(parse_cli_command(&s(&["fc", "unknown-cmd"])).unwrap().is_err());

        // Help text documents new subcommands
        let help = help_text();
        assert!(help.contains("tyhub overview"));
        assert!(help.contains("tyhub disk summary"));
        assert!(help.contains("tyhub disk usage"));
        assert!(help.contains("tyhub disk diagnose"));
        assert!(help.contains("tyhub jobs list"));
        assert!(help.contains("tyhub jobs test"));
        assert!(help.contains("tyhub jobs register"));
        assert!(help.contains("tyhub jobs unregister"));
        assert!(help.contains("tyhub gateway status"));
        assert!(help.contains("tyhub gateway tools"));
        assert!(help.contains("tyhub gateway call"));
        assert!(help.contains("tyhub gateway refresh"));
        assert!(help.contains("tyhub --mcp [--profile <name>]"));
        assert!(!help.contains("launch.json"));
        assert!(!help.contains("Makefile"));
    }

    #[test]
    fn cli_arg_parsing_covers_all_jobs_subcommands_and_errors() {
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "list", "--kind", "server", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsList {
                kind: Some("server".to_string()),
                probe_ports: true,
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "list", "--kind=oneshot", "--no-probe"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsList {
                kind: Some("one_shot".to_string()),
                probe_ports: false,
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "status", "api-dev", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsStatus {
                id: "api-dev".to_string(),
                probe_port: true,
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "logs", "api-dev", "--lines", "250"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsLogs {
                id: "api-dev".to_string(),
                lines: Some(250),
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "start", "api-dev"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsStart {
                id: "api-dev".to_string(),
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "stop", "api-dev", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsStop {
                id: "api-dev".to_string(),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "restart", "api-dev"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsRestart {
                id: "api-dev".to_string(),
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "run", "deploy", "prod", "--fast"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsRun {
                id: "deploy".to_string(),
                args: vec!["prod".to_string(), "--fast".to_string()],
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "run", "--json", "deploy", "--", "--flag"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsRun {
                id: "deploy".to_string(),
                args: vec!["--flag".to_string()],
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "jobs",
                "test",
                "api-dev",
                "--method",
                "post",
                "--path",
                "/health",
                "--body",
                "{}",
                "-H",
                "Accept: application/json",
                "--timeout=3000",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::JobsTest {
                id: "api-dev".to_string(),
                method: Some("POST".to_string()),
                path: Some("/health".to_string()),
                body: Some("{}".to_string()),
                headers: vec![("Accept".to_string(), "application/json".to_string())],
                tool: None,
                args_json: None,
                timeout_ms: Some(3000),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "jobs",
                "test",
                "local-mcp",
                "--tool",
                "ping",
                "--args",
                "{\"echo\":true}"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::JobsTest {
                id: "local-mcp".to_string(),
                method: None,
                path: None,
                body: None,
                headers: Vec::new(),
                tool: Some("ping".to_string()),
                args_json: Some("{\"echo\":true}".to_string()),
                timeout_ms: None,
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "jobs",
                "register",
                "--title",
                "Web API",
                "--command",
                "npm run dev",
                "--kind",
                "server",
                "--id",
                "web-api",
                "--cwd",
                "~/proj/web",
                "--port",
                "3000",
                "--health",
                "/healthz",
                "--env",
                "NODE_ENV=development",
                "--env=API_KEY=secret=123",
                "--icon",
                "🚀",
                "--icon-path",
                "~/icons/web-api.svg",
                "--desc",
                "Local API dev server",
                "--keep-alive",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::JobsRegister {
                json_payload: None,
                from_stdin: false,
                id: Some("web-api".to_string()),
                title: Some("Web API".to_string()),
                kind: Some("server".to_string()),
                command: Some("npm run dev".to_string()),
                cwd: Some("~/proj/web".to_string()),
                port: Some(3000),
                health_path: Some("/healthz".to_string()),
                mcp_transport: None,
                mcp_endpoint_path: None,
                cron_expr: None,
                cron_enabled: false,
                env: vec![
                    ("NODE_ENV".to_string(), "development".to_string()),
                    ("API_KEY".to_string(), "secret=123".to_string()),
                ],
                icon: Some("🚀".to_string()),
                icon_path: Some("~/icons/web-api.svg".to_string()),
                description: Some("Local API dev server".to_string()),
                keep_alive_on_quit: true,
                gateway_expose: None,
                standby: false,
                json_out: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "jobs",
                "register",
                "--title",
                "Local MCP",
                "--command",
                "node server.js",
                "--kind",
                "mcp",
                "--transport",
                "loopback_http",
                "--endpoint",
                "/mcp",
                "--port",
                "8787",
                "--expose",
                "lazy",
                "--standby"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::JobsRegister {
                json_payload: None,
                from_stdin: false,
                id: None,
                title: Some("Local MCP".to_string()),
                kind: Some("mcp".to_string()),
                command: Some("node server.js".to_string()),
                cwd: None,
                port: Some(8787),
                health_path: None,
                mcp_transport: Some("loopback_http".to_string()),
                mcp_endpoint_path: Some("/mcp".to_string()),
                cron_expr: None,
                cron_enabled: false,
                env: Vec::new(),
                icon: None,
                icon_path: None,
                description: None,
                keep_alive_on_quit: false,
                gateway_expose: Some("lazy".to_string()),
                standby: true,
                json_out: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "jobs",
                "register",
                "--title",
                "Nightly Backup",
                "--command",
                "./backup.sh",
                "--kind",
                "cron",
                "--cron",
                "0 2 * * *",
                "--enabled"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::JobsRegister {
                json_payload: None,
                from_stdin: false,
                id: None,
                title: Some("Nightly Backup".to_string()),
                kind: Some("cron".to_string()),
                command: Some("./backup.sh".to_string()),
                cwd: None,
                port: None,
                health_path: None,
                mcp_transport: None,
                mcp_endpoint_path: None,
                cron_expr: Some("0 2 * * *".to_string()),
                cron_enabled: true,
                env: Vec::new(),
                icon: None,
                icon_path: None,
                description: None,
                keep_alive_on_quit: false,
                gateway_expose: None,
                standby: false,
                json_out: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "jobs",
                "register",
                "--json",
                "{\"title\":\"Quick\",\"command\":\"echo ok\"}",
                "--json-out"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::JobsRegister {
                json_payload: Some("{\"title\":\"Quick\",\"command\":\"echo ok\"}".to_string()),
                from_stdin: false,
                id: None,
                title: None,
                kind: None,
                command: None,
                cwd: None,
                port: None,
                health_path: None,
                mcp_transport: None,
                mcp_endpoint_path: None,
                cron_expr: None,
                cron_enabled: false,
                env: Vec::new(),
                icon: None,
                icon_path: None,
                description: None,
                keep_alive_on_quit: false,
                gateway_expose: None,
                standby: false,
                json_out: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "register", "--stdin", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsRegister {
                json_payload: None,
                from_stdin: true,
                id: None,
                title: None,
                kind: None,
                command: None,
                cwd: None,
                port: None,
                health_path: None,
                mcp_transport: None,
                mcp_endpoint_path: None,
                cron_expr: None,
                cron_enabled: false,
                env: Vec::new(),
                icon: None,
                icon_path: None,
                description: None,
                keep_alive_on_quit: false,
                gateway_expose: None,
                standby: false,
                json_out: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "jobs", "unregister", "web-api", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::JobsUnregister {
                id: "web-api".to_string(),
                json: true,
            }
        );

        // Invalid jobs subcommands / args fail cleanly
        assert!(parse_cli_command(&s(&["fhub", "jobs"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "bogus"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "import", "Makefile"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "list", "--kind", "bogus"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "status"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "logs"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "start"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "stop"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "restart"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "run"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "test"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "test", "api", "--method", "TRACE"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "test", "api", "--args", "[1,2]"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "register"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "register", "--title", "Only Title"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "register", "--command", "echo hi"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "register", "--title", "A", "--command", "echo", "--port", "0"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "register", "--title", "A", "--command", "echo", "--env", "NO_EQUALS"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "register", "--title", "A", "--command", "echo", "--transport", "ws"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "register", "--stdin", "--json", "{\"title\":\"A\",\"command\":\"echo\"}"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "register", "--json", "{not-json"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "jobs", "unregister"])).unwrap().is_err());
    }

    #[test]
    fn jobs_register_and_unregister_offline_helpers_upsert_and_delete() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "feather_hub_cli_reg_{}_{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = root.join("jobs.json");

        let payload = build_register_job_payload(
            None,
            None,
            Some("My Dev API".to_string()),
            Some("server".to_string()),
            Some("npm run dev".to_string()),
            Some("~/app".to_string()),
            Some(5173),
            Some("/health".to_string()),
            None,
            None,
            None,
            false,
            vec![("SECRET_KEY".to_string(), "DO_NOT_LEAK_ME".to_string())],
            None,
            Some("~/icons/vite.svg".to_string()),
            Some("Vite server".to_string()),
            true,
            Some("lazy".to_string()),
            true,
        )
        .expect("build payload");

        let reg = register_job_locally_in(&payload, &store).expect("offline register");
        assert_eq!(reg["id"], "my-dev-api");
        assert_eq!(reg["created"], true);
        assert_eq!(reg["offline_fallback"], true);
        assert_eq!(reg["job"]["port"], 5173);
        assert_eq!(reg["job"]["icon_path"], "~/icons/vite.svg");
        assert_eq!(reg["job"]["gateway_expose"], "lazy");
        assert_eq!(reg["job"]["standby"], true);
        assert_eq!(reg["job"]["env_keys"], json!(["SECRET_KEY"]));
        assert!(!serde_json::to_string(&reg)
            .unwrap()
            .contains("DO_NOT_LEAK_ME"));

        let saved = jobs::load_declarative_jobs_from(&store);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].id, "my-dev-api");

        let unreg = unregister_job_locally_in("my-dev-api", &store).expect("offline unregister");
        assert_eq!(unreg["id"], "my-dev-api");
        assert_eq!(unreg["deleted"], true);
        assert!(jobs::load_declarative_jobs_from(&store).is_empty());

        let unreg_again =
            unregister_job_locally_in("my-dev-api", &store).expect("offline unregister missing");
        assert_eq!(unreg_again["deleted"], false);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mcp_initialize_notification_ping_and_tools_list_with_annotations() {
        let noop = |_m: &str, _p: Value| -> Result<Value, String> { Ok(json!({})) };

        let init = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
            &noop,
        )
        .expect("initialize response");
        assert_eq!(init["jsonrpc"], "2.0");
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(init["result"]["serverInfo"]["name"], "tachyon-hub");
        assert_eq!(
            init["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert!(init["result"]["capabilities"]["tools"].is_object());
        assert!(init["result"]["capabilities"]["prompts"].is_object());

        let init_default = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":101,"method":"initialize","params":{}}"#,
            &noop,
        )
        .expect("initialize default response");
        assert_eq!(init_default["result"]["protocolVersion"], "2026-07-28");
        assert!(init_default["result"]["capabilities"]["tools"].is_object());
        assert!(init_default["result"]["capabilities"]["prompts"].is_object());

        // notifications/initialized MUST return None
        assert!(handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &noop
        )
        .is_none());

        // ping returns empty object
        let ping = handle_mcp_json_line(r#"{"jsonrpc":"2.0","id":"p1","method":"ping"}"#, &noop)
            .expect("ping response");
        assert_eq!(ping["id"], "p1");
        assert_eq!(ping["result"], json!({}));

        // tools/list declares all 17 tools with inputSchema and official MCP annotations
        let list =
            handle_mcp_json_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, &noop)
                .expect("tools/list response");
        let tools = list["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 17);
        let names: Vec<&str> = tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "mac_overview",
                "hub_search",
                "list_activities",
                "list_providers",
                "get_system_tasks",
                "disk_volume_summary",
                "disk_usage_breakdown",
                "disk_cleanup_diagnose",
                "focus_activity",
                "list_recent_shots",
                "list_clipboard",
                "list_jobs",
                "get_job_logs",
                "control_job",
                "probe_job",
                "register_job",
                "unregister_job",
            ]
        );
        // Zero destructive disk delete / trash tools must exist
        for name in &names {
            assert!(!name.contains("delete") && !name.contains("trash") && !name.contains("remove"));
        }
        for tool in tools {
            assert!(tool["description"].as_str().is_some_and(|d| !d.is_empty()));
            assert_eq!(tool["inputSchema"]["type"], "object");
            let ann = tool["annotations"]
                .as_object()
                .expect("every tool must include MCP annotations");
            assert_eq!(ann["openWorldHint"], false);
            match tool["name"].as_str().unwrap() {
                "focus_activity" => {
                    assert_eq!(ann["readOnlyHint"], false);
                    assert_eq!(ann["destructiveHint"], false);
                    assert_eq!(ann["idempotentHint"], true);
                }
                "control_job" | "probe_job" => {
                    assert_eq!(ann["readOnlyHint"], false);
                    assert_eq!(ann["destructiveHint"], false);
                    assert_eq!(ann["idempotentHint"], false);
                }
                "register_job" => {
                    assert_eq!(ann["readOnlyHint"], false);
                    assert_eq!(ann["destructiveHint"], false);
                    assert_eq!(ann["idempotentHint"], true);
                }
                "unregister_job" => {
                    assert_eq!(ann["readOnlyHint"], false);
                    assert_eq!(ann["destructiveHint"], true);
                    assert_eq!(ann["idempotentHint"], true);
                }
                _ => {
                    assert_eq!(ann["readOnlyHint"], true);
                    assert_eq!(ann["destructiveHint"], false);
                    assert_eq!(ann["idempotentHint"], true);
                }
            }
        }
    }

    #[test]
    fn mcp_prompts_list_and_get_work_cleanly() {
        let noop = |_m: &str, _p: Value| -> Result<Value, String> { Ok(json!({})) };

        let plist =
            handle_mcp_json_line(r#"{"jsonrpc":"2.0","id":20,"method":"prompts/list"}"#, &noop)
                .expect("prompts/list");
        let prompts = plist["result"]["prompts"].as_array().expect("prompts array");
        assert_eq!(prompts.len(), 2);
        let pnames: Vec<&str> = prompts
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            pnames,
            vec!["diagnose_disk_space", "diagnose_mac_performance"]
        );

        let p_disk = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":21,"method":"prompts/get","params":{"name":"diagnose_disk_space","arguments":{"path":"~/Downloads"}}}"#,
            &noop,
        )
        .expect("diagnose_disk_space prompt");
        let disk_text = p_disk["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap();
        assert!(disk_text.contains("disk_volume_summary"));
        assert!(disk_text.contains("disk_cleanup_diagnose"));
        assert!(disk_text.contains("disk_usage_breakdown"));
        assert!(disk_text.contains("~/Downloads"));

        let p_perf = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":22,"method":"prompts/get","params":{"name":"diagnose_mac_performance"}}"#,
            &noop,
        )
        .expect("diagnose_mac_performance prompt");
        let perf_text = p_perf["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap();
        assert!(perf_text.contains("mac_overview"));
        assert!(perf_text.contains("get_system_tasks"));

        let bad_prompt = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":23,"method":"prompts/get","params":{"name":"unknown_prompt"}}"#,
            &noop,
        )
        .expect("unknown prompt error");
        assert_eq!(bad_prompt["error"]["code"], -32602);
    }

    #[test]
    fn mcp_tools_call_success_new_disk_tools_and_permission_error() {
        let dispatcher = |method: &str, params: Value| -> Result<Value, String> {
            match method {
                "list_activities" => Ok(json!({
                    "activities": [{ "id": "tab:1", "title": "Docs" }],
                    "filter": params
                })),
                "mac_overview" => Ok(json!({
                    "disk": { "free_human": "240.0 GB" }
                })),
                "disk_volume_summary" => Ok(json!({
                    "volume": { "mount_path": "/" },
                    "read_only": true
                })),
                "disk_usage_breakdown" => Ok(json!({
                    "root_dir": params["path"],
                    "read_only": true
                })),
                "disk_cleanup_diagnose" => Ok(json!({
                    "findings": [],
                    "read_only_note": "Read-only"
                })),
                "focus_activity" => Err(
                    "[PERMISSION_DENIED] Focus actions are disabled by default.".to_string(),
                ),
                _ => Err("unexpected".to_string()),
            }
        };

        // Success case
        let ok_resp = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"list_activities","arguments":{"state":"active"}}}"#,
            &dispatcher,
        )
        .expect("ok tool response");
        assert_eq!(ok_resp["id"], 10);
        assert_eq!(ok_resp["result"]["isError"], false);
        let text = ok_resp["result"]["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).expect("pretty JSON text");
        assert_eq!(parsed["activities"][0]["id"], "tab:1");
        assert_eq!(parsed["filter"]["state"], "active");

        // New tools dispatch cleanly
        for (req_id, name, args) in [
            (12, "mac_overview", json!({})),
            (13, "disk_volume_summary", json!({})),
            (14, "disk_usage_breakdown", json!({"path": "~/Downloads"})),
            (15, "disk_cleanup_diagnose", json!({})),
        ] {
            let line = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            })
            .to_string();
            let resp = handle_mcp_json_line(&line, &dispatcher).expect("new tool resp");
            assert_eq!(resp["id"], req_id);
            assert_eq!(resp["result"]["isError"], false);
        }

        // Permission error case -> isError: true
        let err_resp = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"focus_activity","arguments":{"id":"tab:1"}}}"#,
            &dispatcher,
        )
        .expect("error tool response");
        assert_eq!(err_resp["id"], 11);
        assert_eq!(err_resp["result"]["isError"], true);
        let err_text = err_resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(err_text.contains("PERMISSION_DENIED"));
    }

    #[test]
    fn mcp_malformed_json_returns_parse_error_32700() {
        let noop = |_m: &str, _p: Value| -> Result<Value, String> { Ok(json!({})) };
        let resp = handle_mcp_json_line("{not valid json", &noop).expect("parse error response");
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], Value::Null);
        assert_eq!(resp["error"]["code"], -32700);
    }

    #[test]
    fn mcp_unknown_tool_and_method_errors() {
        let noop = |_m: &str, _p: Value| -> Result<Value, String> { Ok(json!({})) };

        let bad_tool = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"drop_database"}}"#,
            &noop,
        )
        .expect("unknown tool error");
        assert_eq!(bad_tool["error"]["code"], -32602);

        let bad_method = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":6,"method":"resources/read"}"#,
            &noop,
        )
        .expect("unknown method error");
        assert_eq!(bad_method["error"]["code"], -32601);
    }

    #[test]
    fn mcp_jobs_tools_dispatch_and_permission_denial() {
        let dispatcher = |method: &str, params: Value| -> Result<Value, String> {
            match method {
                "list_jobs" => Ok(json!({ "jobs": [{ "id": "api-dev", "kind": "server" }], "total": 1, "echo": params })),
                "get_job_logs" => Ok(json!({ "id": params["id"], "logs": "ready\n", "line_count": 1 })),
                "start_job" => Ok(json!({ "id": params["id"], "message": "Started" })),
                "stop_job" => Ok(json!({ "id": params["id"], "message": "Stopped" })),
                "restart_job" => Ok(json!({ "id": params["id"], "message": "Restarted" })),
                "run_job" => Ok(json!({ "id": params["id"], "args": params["args"], "exit_code": 0 })),
                "probe_job_http" => {
                    if params["id"] == "stdio-mcp" {
                        Err("[INVALID_JOB] Job 'stdio-mcp' has no configured loopback port".to_string())
                    } else {
                        Ok(json!({ "id": params["id"], "status_code": 200, "path": params["path"] }))
                    }
                }
                "probe_job_mcp" => Ok(json!({ "id": params["id"], "tools": [{ "name": "ping" }] })),
                "call_job_mcp_tool" => Ok(json!({ "id": params["id"], "tool": params["tool"], "is_error": false })),
                "register_job" => Ok(json!({
                    "id": params.get("id").and_then(|v| v.as_str()).unwrap_or("new-api"),
                    "created": true,
                    "job": {
                        "id": params.get("id").and_then(|v| v.as_str()).unwrap_or("new-api"),
                        "title": params["title"],
                        "kind": params["kind"],
                        "env_keys": ["TOKEN"]
                    }
                })),
                "unregister_job" => Ok(json!({ "id": params["id"], "deleted": true })),
                _ => Err(format!("unexpected IPC method: {method}")),
            }
        };

        // Read tools: list_jobs & get_job_logs
        let listed = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":30,"method":"tools/call","params":{"name":"list_jobs","arguments":{"kind":"server"}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(listed["result"]["isError"], false);
        assert!(listed["result"]["content"][0]["text"].as_str().unwrap().contains("api-dev"));

        let logs = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":31,"method":"tools/call","params":{"name":"get_job_logs","arguments":{"id":"api-dev","lines":50}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(logs["result"]["isError"], false);
        assert!(logs["result"]["content"][0]["text"].as_str().unwrap().contains("ready"));

        // control_job -> start/stop/restart/run
        for (req_id, action) in [(32, "start"), (33, "stop"), (34, "restart")] {
            let line = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": { "name": "control_job", "arguments": { "action": action, "id": "api-dev" } }
            })
            .to_string();
            let resp = handle_mcp_json_line(&line, &dispatcher).unwrap();
            assert_eq!(resp["result"]["isError"], false);
        }
        let run_resp = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":35,"method":"tools/call","params":{"name":"control_job","arguments":{"action":"run","id":"script-1","args":["a","b"]}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(run_resp["result"]["isError"], false);
        assert!(run_resp["result"]["content"][0]["text"].as_str().unwrap().contains("\"exit_code\": 0"));

        // probe_job -> http, mcp_tools, mcp_call, and auto-fallback for stdio MCP
        let http_probe = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":36,"method":"tools/call","params":{"name":"probe_job","arguments":{"id":"api-dev","mode":"http","method":"GET","path":"/health"}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(http_probe["result"]["isError"], false);
        assert!(http_probe["result"]["content"][0]["text"].as_str().unwrap().contains("200"));

        let mcp_probe = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":37,"method":"tools/call","params":{"name":"probe_job","arguments":{"id":"stdio-mcp"}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(mcp_probe["result"]["isError"], false);
        assert!(mcp_probe["result"]["content"][0]["text"].as_str().unwrap().contains("ping"));

        let mcp_call = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":38,"method":"tools/call","params":{"name":"probe_job","arguments":{"id":"stdio-mcp","mode":"mcp_call","tool":"ping","arguments":{"x":1}}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(mcp_call["result"]["isError"], false);
        assert!(mcp_call["result"]["content"][0]["text"].as_str().unwrap().contains("ping"));

        // Invalid params produce JSON-RPC -32602
        let bad_action = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":39,"method":"tools/call","params":{"name":"control_job","arguments":{"action":"nuke","id":"api-dev"}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(bad_action["error"]["code"], -32602);

        let missing_tool = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":40,"method":"tools/call","params":{"name":"probe_job","arguments":{"id":"stdio-mcp","mode":"mcp_call"}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(missing_tool["error"]["code"], -32602);

        // Permission denial surfaces cleanly as MCP tool isError: true
        let deny_all = |method: &str, _p: Value| -> Result<Value, String> {
            Err(format!(
                "[PERMISSION_DENIED] {method} is disabled by default."
            ))
        };
        let denied_read = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":41,"method":"tools/call","params":{"name":"list_jobs","arguments":{}}}"#,
            &deny_all,
        )
        .unwrap();
        assert_eq!(denied_read["result"]["isError"], true);
        assert!(denied_read["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PERMISSION_DENIED"));

        let denied_ctrl = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":42,"method":"tools/call","params":{"name":"control_job","arguments":{"action":"start","id":"api-dev"}}}"#,
            &deny_all,
        )
        .unwrap();
        assert_eq!(denied_ctrl["result"]["isError"], true);
        assert!(denied_ctrl["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PERMISSION_DENIED"));

        // register_job & unregister_job dispatch, validation, and permission denial
        let reg_ok = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":43,"method":"tools/call","params":{"name":"register_job","arguments":{"title":"New API","kind":"server","command":"npm run dev","port":3000,"env":{"TOKEN":"abc"}}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(reg_ok["result"]["isError"], false);
        assert!(reg_ok["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"new-api\""));

        let unreg_ok = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":44,"method":"tools/call","params":{"name":"unregister_job","arguments":{"id":"new-api"}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(unreg_ok["result"]["isError"], false);
        assert!(unreg_ok["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"deleted\": true"));

        let reg_bad = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":45,"method":"tools/call","params":{"name":"register_job","arguments":{"title":"Missing Kind","command":"echo hi"}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(reg_bad["error"]["code"], -32602);

        let unreg_bad = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":46,"method":"tools/call","params":{"name":"unregister_job","arguments":{"id":""}}}"#,
            &dispatcher,
        )
        .unwrap();
        assert_eq!(unreg_bad["error"]["code"], -32602);

        let reg_denied = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":47,"method":"tools/call","params":{"name":"register_job","arguments":{"title":"Denied","kind":"one_shot","command":"echo hi"}}}"#,
            &deny_all,
        )
        .unwrap();
        assert_eq!(reg_denied["result"]["isError"], true);
        assert!(reg_denied["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PERMISSION_DENIED"));

        let unreg_denied = handle_mcp_json_line(
            r#"{"jsonrpc":"2.0","id":48,"method":"tools/call","params":{"name":"unregister_job","arguments":{"id":"new-api"}}}"#,
            &deny_all,
        )
        .unwrap();
        assert_eq!(unreg_denied["result"]["isError"], true);
        assert!(unreg_denied["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PERMISSION_DENIED"));
    }

    #[test]
    fn cli_arg_parsing_covers_gateway_subcommands_and_register_expose_flags() {
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "status", "--profile", "codex", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayStatus {
                profile: Some("codex".to_string()),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "clients"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayClients { json: false }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "clients", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayClients { json: true }
        );
        assert!(parse_cli_command(&s(&["fhub", "gateway", "clients", "--bogus"]))
            .unwrap()
            .is_err());
        assert!(parse_cli_command(&s(&[
            "fhub",
            "jobs",
            "register",
            "--title",
            "Remote Icon",
            "--command",
            "node x.js",
            "--icon-path",
            "https://example.com/icon.svg"
        ]))
        .unwrap()
        .is_err());

        // Help text documents --icon-path and gateway clients
        let help = help_text();
        assert!(help.contains("--icon-path"));
        assert!(help.contains("tyhub gateway clients"));

        // Local fallback + human formatting for `fhub gateway clients`
        let mut cfg = FeatherHubConfig::default();
        cfg.agent_api.gateway_enabled = true;
        cfg.agent_api.agent_profiles.push(crate::config::AgentProfile {
            name: "cursor".to_string(),
            icon: "⌘".to_string(),
            icon_path: Some("~/icons/cursor.svg".to_string()),
            enabled: true,
            allow_native_tools: true,
            allow_gateway_tools: true,
            allowed_mcp_jobs: vec!["notes-mcp".to_string()],
        });
        let local_val = build_local_gateway_clients_json(&cfg, true);
        assert_eq!(local_val["gateway_enabled"], true);
        assert_eq!(local_val["offline_fallback"], true);
        assert_eq!(local_val["total"], 5);
        let clients_arr = local_val["clients"].as_array().unwrap();
        let cursor_c = clients_arr
            .iter()
            .find(|c| c["name"] == "cursor")
            .expect("cursor client present");
        assert_eq!(cursor_c["setup_command"], "tyhub --mcp --profile cursor");
        assert_eq!(cursor_c["icon_path"], "~/icons/cursor.svg");
        assert_eq!(cursor_c["allowed_mcp_jobs"], json!(["notes-mcp"]));

        let rendered = format_gateway_clients_human(&local_val);
        assert!(rendered.contains("SETUP CMD"));
        assert!(rendered.contains("tyhub --mcp --profile default"));
        assert!(rendered.contains("tyhub --mcp --profile cursor"));
        assert!(rendered.contains("notes-mcp"));
        assert!(rendered.contains("~/icons/cursor.svg"));

        // IPC response enrichment works identically
        let ipc_val = build_gateway_clients_from_ipc(&json!({
            "gateway_enabled": true,
            "clients": build_gateway_clients_json(&cfg.agent_api.agent_profiles),
        }));
        assert_eq!(ipc_val["offline_fallback"], false);
        assert_eq!(ipc_val["total"], 5);
        assert_eq!(
            ipc_val["clients"][0]["setup_command"],
            "tyhub --mcp --profile default"
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "gateway",
                "tools",
                "notes",
                "--server",
                "notes-mcp",
                "--limit=15",
                "--profile=claude-code",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::GatewayTools {
                query: Some("notes".to_string()),
                server: Some("notes-mcp".to_string()),
                limit: Some(15),
                profile: Some("claude-code".to_string()),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "gateway",
                "call",
                "notes-mcp",
                "search_notes",
                "--args",
                "{\"q\":\"rust\"}",
                "--profile",
                "antigravity",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::GatewayCall {
                server: "notes-mcp".to_string(),
                tool: "search_notes".to_string(),
                args_json: Some("{\"q\":\"rust\"}".to_string()),
                profile: Some("antigravity".to_string()),
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "refresh", "notes-mcp", "--profile", "default"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayRefresh {
                id: Some("notes-mcp".to_string()),
                profile: Some("default".to_string()),
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "refresh", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayRefresh {
                id: None,
                profile: None,
                json: true,
            }
        );

        // Error cases
        assert!(parse_cli_command(&s(&["fhub", "gateway"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "gateway", "bogus"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "gateway", "call", "only-server"]))
            .unwrap()
            .is_err());
        assert!(parse_cli_command(&s(&[
            "fhub",
            "gateway",
            "call",
            "srv",
            "tool",
            "--args",
            "[1,2]"
        ]))
        .unwrap()
        .is_err());
        assert!(parse_cli_command(&s(&[
            "fhub",
            "jobs",
            "register",
            "--title",
            "Bad Expose",
            "--command",
            "node x.js",
            "--expose",
            "public"
        ]))
        .unwrap()
        .is_err());
    }

    #[test]
    fn mcp_gateway_tools_list_and_call_support_profiles_lazy_and_direct_tools() {
        let dispatcher = |method: &str, params: Value| -> Result<Value, String> {
            match method {
                "gateway_status" => {
                    let prof = params
                        .get("profile")
                        .and_then(|v| v.as_str())
                        .unwrap_or("default");
                    let allow_native = prof != "gateway-only";
                    Ok(json!({
                        "gateway_enabled": true,
                        "auth_mode": "unix_socket",
                        "profile": prof,
                        "allow_native_tools": allow_native,
                        "allow_gateway_tools": true,
                        "allowed_mcp_jobs": [],
                        "servers": []
                    }))
                }
                "gateway_list_direct_tools" => Ok(json!({
                    "profile": params.get("profile").and_then(|v| v.as_str()).unwrap_or("default"),
                    "tools": [
                        {
                            "server_id": "git-mcp",
                            "server_title": "Git MCP",
                            "tool_name": "git_status",
                            "direct_name": "gw__git-mcp__git_status",
                            "expose_mode": "direct",
                            "description": "Show working tree status",
                            "input_schema": {
                                "type": "object",
                                "properties": { "repo": { "type": "string" } }
                            }
                        }
                    ]
                })),
                "gateway_search_tools" => Ok(json!({
                    "profile": params.get("profile").and_then(|v| v.as_str()).unwrap_or("default"),
                    "total": 1,
                    "tools": [
                        {
                            "server_id": "notes-mcp",
                            "server_title": "Notes MCP",
                            "tool_name": "search_notes",
                            "direct_name": "gw__notes-mcp__search_notes",
                            "expose_mode": "lazy",
                            "description": "Search local markdown notes",
                            "input_schema": { "type": "object" }
                        }
                    ],
                    "echo_query": params["query"]
                })),
                "gateway_call_tool" => {
                    let is_err = params["tool"] == "boom";
                    Ok(json!({
                        "server_id": params["server"],
                        "tool_name": params["tool"],
                        "latency_ms": 12,
                        "is_error": is_err,
                        "raw_json": "{}",
                        "text_preview": format!(
                            "called {}/{} profile={} args={}",
                            params["server"].as_str().unwrap_or(""),
                            params["tool"].as_str().unwrap_or(""),
                            params.get("profile").and_then(|v| v.as_str()).unwrap_or("none"),
                            params["arguments"]
                        )
                    }))
                }
                other => Err(format!("unexpected method: {other}")),
            }
        };

        // 1. tools/list with default profile: 17 native + 2 gateway meta + 1 direct = 20 tools
        let list_default = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":100,"method":"tools/list"}"#,
            Some("codex"),
            &dispatcher,
        )
        .expect("tools/list response");
        let tools = list_default["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 20);

        let search_tool = tools
            .iter()
            .find(|t| t["name"] == "gateway_search_tools")
            .expect("gateway_search_tools present");
        assert_eq!(search_tool["annotations"]["readOnlyHint"], true);
        assert_eq!(search_tool["annotations"]["idempotentHint"], true);

        let call_tool = tools
            .iter()
            .find(|t| t["name"] == "gateway_call_tool")
            .expect("gateway_call_tool present");
        assert_eq!(call_tool["annotations"]["readOnlyHint"], false);

        let direct_tool = tools
            .iter()
            .find(|t| t["name"] == "gw__git-mcp__git_status")
            .expect("direct tool present");
        assert_eq!(
            direct_tool["description"],
            "[Git MCP] Show working tree status"
        );
        assert_eq!(direct_tool["inputSchema"]["properties"]["repo"]["type"], "string");

        // 2. Profile with allow_native_tools=false exposes ONLY gateway meta + direct tools (3 tools)
        let list_gw_only = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":101,"method":"tools/list"}"#,
            Some("gateway-only"),
            &dispatcher,
        )
        .expect("gw-only tools/list");
        let gw_tools = list_gw_only["result"]["tools"].as_array().unwrap();
        assert_eq!(gw_tools.len(), 3);
        let gw_names: Vec<&str> = gw_tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            gw_names,
            vec![
                "gateway_search_tools",
                "gateway_call_tool",
                "gw__git-mcp__git_status"
            ]
        );

        // 3. tools/call gateway_search_tools forwards active profile
        let search_resp = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":102,"method":"tools/call","params":{"name":"gateway_search_tools","arguments":{"query":"notes","limit":5}}}"#,
            Some("codex"),
            &dispatcher,
        )
        .expect("gateway_search_tools resp");
        assert_eq!(search_resp["result"]["isError"], false);
        let search_json: Value = serde_json::from_str(
            search_resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(search_json["profile"], "codex");
        assert_eq!(search_json["echo_query"], "notes");

        // 4. tools/call gateway_call_tool returns clean text_preview and propagates isError
        let call_ok = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":103,"method":"tools/call","params":{"name":"gateway_call_tool","arguments":{"server":"notes-mcp","tool":"search_notes","arguments":{"q":"hi"}}}}"#,
            Some("codex"),
            &dispatcher,
        )
        .expect("gateway_call_tool resp");
        assert_eq!(call_ok["result"]["isError"], false);
        let call_text = call_ok["result"]["content"][0]["text"].as_str().unwrap();
        assert!(call_text.contains("called notes-mcp/search_notes profile=codex"), "text={call_text}");

        let call_err = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":104,"method":"tools/call","params":{"name":"gateway_call_tool","arguments":{"server":"notes-mcp","tool":"boom"}}}"#,
            Some("codex"),
            &dispatcher,
        )
        .expect("gateway_call_tool error resp");
        assert_eq!(call_err["result"]["isError"], true);

        // 5. tools/call gw__<id>__<tool> routes directly to gateway_call_tool with active profile
        let direct_call = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":105,"method":"tools/call","params":{"name":"gw__git-mcp__git_status","arguments":{"repo":"."}}}"#,
            Some("claude-code"),
            &dispatcher,
        )
        .expect("direct tool call resp");
        assert_eq!(direct_call["result"]["isError"], false);
        let direct_text = direct_call["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            direct_text.contains("called git-mcp/git_status profile=claude-code"),
            "text={direct_text}"
        );
    }

    #[test]
    fn cli_arg_parsing_covers_gateway_policy_subcommands() {
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "policy", "show"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayPolicyShow { json: false }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "policy", "show", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayPolicyShow { json: true }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "policy", "schema"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayPolicySchema { write: false }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "policy", "schema", "--write"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayPolicySchema { write: true }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "policy", "validate"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayPolicyValidate {
                file: None,
                from_stdin: false,
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "gateway",
                "policy",
                "validate",
                "/tmp/p.json",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::GatewayPolicyValidate {
                file: Some("/tmp/p.json".to_string()),
                from_stdin: false,
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "gateway",
                "policy",
                "validate",
                "--stdin",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::GatewayPolicyValidate {
                file: None,
                from_stdin: true,
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&["fhub", "gateway", "policy", "apply", "policy.json"]))
                .unwrap()
                .unwrap(),
            CliCommand::GatewayPolicyApply {
                file: Some("policy.json".to_string()),
                from_stdin: false,
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "gateway",
                "policy",
                "apply",
                "--stdin",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::GatewayPolicyApply {
                file: None,
                from_stdin: true,
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "gateway",
                "policy",
                "check",
                "--client",
                "codex",
                "--service=db-mcp",
                "--tool",
                "drop_table",
                "--policy",
                "~/custom.json",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::GatewayPolicyCheck {
                client: "codex".to_string(),
                service: "db-mcp".to_string(),
                tool: "drop_table".to_string(),
                policy_file: Some("~/custom.json".to_string()),
                json: true,
            }
        );

        // Error cases
        assert!(parse_cli_command(&s(&["fhub", "gateway", "policy"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "gateway", "policy", "bogus"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "gateway", "policy", "show", "--bogus"]))
            .unwrap()
            .is_err());
        assert!(parse_cli_command(&s(&["fhub", "gateway", "policy", "schema", "--bogus"]))
            .unwrap()
            .is_err());
        assert!(parse_cli_command(&s(&[
            "fhub",
            "gateway",
            "policy",
            "validate",
            "a.json",
            "--stdin"
        ]))
        .unwrap()
        .is_err());
        assert!(parse_cli_command(&s(&["fhub", "gateway", "policy", "apply"]))
            .unwrap()
            .is_err());
        assert!(parse_cli_command(&s(&[
            "fhub",
            "gateway",
            "policy",
            "apply",
            "a.json",
            "--stdin"
        ]))
        .unwrap()
        .is_err());
        assert!(parse_cli_command(&s(&[
            "fhub",
            "gateway",
            "policy",
            "check",
            "--client",
            "codex",
            "--service",
            "db-mcp"
        ]))
        .unwrap()
        .is_err());

        // Help text documents all 5 policy subcommands
        let help = help_text();
        assert!(help.contains("tyhub gateway policy show"));
        assert!(help.contains("tyhub gateway policy schema"));
        assert!(help.contains("tyhub gateway policy validate"));
        assert!(help.contains("tyhub gateway policy apply"));
        assert!(help.contains("tyhub gateway policy check"));
    }

    #[test]
    fn gateway_policy_cli_show_schema_validate_apply_and_check_execution() {
        use std::cell::RefCell;
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "feather_hub_cli_policy_test_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        let policy_path = dir.join(gateway_policy::GATEWAY_POLICY_FILENAME);
        let schema_path = dir.join(GATEWAY_POLICY_SCHEMA_FILENAME);

        // 1. `show` synthesizes cleanly from config.json when gateway-policy.json does not exist
        let mut cfg = FeatherHubConfig::default();
        cfg.agent_api.gateway_enabled = true;
        let (pretty, source, note) =
            run_gateway_policy_show_from(&policy_path, &cfg).expect("show synthesized");
        assert!(source.contains("synthesized"));
        assert!(note.is_some());
        let parsed_show: Value = serde_json::from_str(&pretty).expect("valid policy json");
        assert_eq!(parsed_show["schemaVersion"], gateway_policy::GATEWAY_POLICY_SCHEMA_VERSION);
        assert_eq!(parsed_show["gatewayEnabled"], true);

        // 2. `schema` prints JSON Schema Draft 2020-12 and `--write` persists schema file
        let schema_out = run_gateway_policy_schema_in(&dir, false).expect("schema stdout");
        let schema_json: Value = serde_json::from_str(&schema_out).expect("valid json schema");
        assert_eq!(
            schema_json["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        let wrote_out = run_gateway_policy_schema_in(&dir, true).expect("schema --write");
        assert!(wrote_out.trim().ends_with(GATEWAY_POLICY_SCHEMA_FILENAME));
        assert!(schema_path.is_file());

        // 3. `validate`: valid policy, policy with warnings, and invalid policy
        let valid_policy_raw = r#"{
  "$schema": "./gateway-policy.schema.json",
  "schemaVersion": "featherhub.gateway.policy/v1",
  "gatewayEnabled": true,
  "authMode": "dpop",
  "defaults": { "effect": "deny" },
  "clients": {
    "default": {
      "enabled": true,
      "allowNativeTools": true,
      "allowGatewayTools": true,
      "rules": [
        { "effect": "allow", "service": "*", "tools": ["*"] }
      ]
    },
    "codex": {
      "enabled": true,
      "allowNativeTools": true,
      "allowGatewayTools": true,
      "rules": [
        { "effect": "allow", "service": "db-mcp", "tools": ["*"] },
        { "effect": "deny", "service": "db-mcp", "tools": ["drop_*"], "note": "No drops" }
      ]
    }
  }
}"#;
        let known = vec!["db-mcp".to_string()];
        let (code_ok, val_ok, human_ok) = validate_policy_text_cli(valid_policy_raw, &known);
        assert_eq!(code_ok, 0);
        assert_eq!(val_ok["valid"], true);
        assert_eq!(val_ok["client_count"], 2);
        assert_eq!(val_ok["rule_count"], 3);
        assert!(human_ok.contains("✓ Valid policy (2 clients, 3 rules)"), "human={human_ok}");

        // Warning-only (unknown concrete service) stays valid (exit 0) and reports WARN
        let (code_warn, val_warn, human_warn) =
            validate_policy_text_cli(valid_policy_raw, &["other-mcp".to_string()]);
        assert_eq!(code_warn, 0);
        assert_eq!(val_warn["valid"], true);
        assert!(human_warn.contains("WARN Line"), "human={human_warn}");

        // Invalid policy (fail-open defaults.effect = allow) fails with exit 1 and ERROR Line X:Y
        let invalid_policy_raw = r#"{
  "schemaVersion": "featherhub.gateway.policy/v1",
  "gatewayEnabled": true,
  "defaults": { "effect": "allow" },
  "clients": {}
}"#;
        let (code_err, val_err, human_err) = validate_policy_text_cli(invalid_policy_raw, &known);
        assert_eq!(code_err, 1);
        assert_eq!(val_err["valid"], false);
        assert!(human_err.contains("ERROR Line 4:"), "human={human_err}");
        assert!(human_err.contains("[$.defaults.effect]"), "human={human_err}");

        // 4. `apply`: refuses invalid policy without writing disk or mutating config
        let saved_count = RefCell::new(0usize);
        let mut apply_cfg = FeatherHubConfig::default();
        let (apply_bad_code, apply_bad_val, apply_bad_human) = apply_gateway_policy_text_to(
            invalid_policy_raw,
            &known,
            &policy_path,
            &mut apply_cfg,
            false,
            &|_| *saved_count.borrow_mut() += 1,
        );
        assert_eq!(apply_bad_code, 1);
        assert_eq!(apply_bad_val["valid"], false);
        assert!(apply_bad_human.contains("ERROR Line 4:"));
        assert!(!policy_path.exists(), "invalid apply must not write policy file");
        assert_eq!(*saved_count.borrow(), 0, "invalid apply must not save config");

        // `apply` valid policy writes 0600 policy + schema and syncs config.json
        let (apply_ok_code, apply_ok_val, apply_ok_human) = apply_gateway_policy_text_to(
            valid_policy_raw,
            &known,
            &policy_path,
            &mut apply_cfg,
            true,
            &|_| *saved_count.borrow_mut() += 1,
        );
        assert_eq!(apply_ok_code, 0);
        assert_eq!(apply_ok_val["applied"], true);
        assert_eq!(apply_ok_val["auth_mode"], "dpop");
        assert_eq!(apply_ok_val["hub_running"], true);
        assert!(apply_ok_human.contains("✓ Applied gateway policy"), "human={apply_ok_human}");
        assert!(policy_path.is_file());
        assert_eq!(*saved_count.borrow(), 1);
        assert!(apply_cfg.agent_api.gateway_enabled);
        let codex_prof = apply_cfg.agent_api.resolve_profile(Some("codex")).expect("codex synced");
        assert_eq!(codex_prof.allowed_mcp_jobs, vec!["db-mcp".to_string()]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&policy_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // `show` now reads directly from applied gateway-policy.json
        let (pretty_disk, source_disk, note_disk) =
            run_gateway_policy_show_from(&policy_path, &FeatherHubConfig::default())
                .expect("show from disk");
        assert_eq!(source_disk, policy_path.display().to_string());
        assert!(note_disk.is_none());
        assert!(pretty_disk.contains("\"authMode\": \"dpop\""));

        // 5. `check`: IAM policy simulator against registered and synthetic jobs
        let doc = gateway_policy::load_effective_policy_from(&policy_path, &apply_cfg.agent_api);
        let mut db_job = JobDef::new_default(JobKind::Mcp, "db-mcp".to_string(), "DB".to_string());
        db_job.gateway_expose = crate::jobs::GatewayExposeMode::Direct;
        let mut off_job =
            JobDef::new_default(JobKind::Mcp, "hidden-mcp".to_string(), "Hidden".to_string());
        off_job.gateway_expose = crate::jobs::GatewayExposeMode::Off;
        let sim_jobs = vec![db_job, off_job];

        // Allowed tool -> exit 0, ALLOW
        let (chk_allow_code, chk_allow_val, chk_allow_human) = simulate_gateway_policy_check(
            &doc,
            &sim_jobs,
            "codex",
            "db-mcp",
            "get_user",
            "gateway-policy.json",
        );
        assert_eq!(chk_allow_code, 0);
        assert_eq!(chk_allow_val["decision"], "allow");
        assert_eq!(chk_allow_val["allowed"], true);
        assert_eq!(chk_allow_val["expose_mode"], "direct");
        assert_eq!(chk_allow_val["job_exists"], true);
        assert!(chk_allow_human.starts_with("ALLOW\n"), "human={chk_allow_human}");

        // Explicitly denied tool (drop_* overrides *) -> exit 1, DENY: <reason>
        let (chk_deny_code, chk_deny_val, chk_deny_human) = simulate_gateway_policy_check(
            &doc,
            &sim_jobs,
            "codex",
            "db-mcp",
            "drop_table",
            "gateway-policy.json",
        );
        assert_eq!(chk_deny_code, 1);
        assert_eq!(chk_deny_val["decision"], "deny");
        assert_eq!(chk_deny_val["allowed"], false);
        assert!(chk_deny_human.starts_with("DENY: Explicitly denied by client ACL rule"), "human={chk_deny_human}");

        // Registered job with expose=off -> DENY even for wildcard 'default'
        let (chk_off_code, chk_off_val, _) = simulate_gateway_policy_check(
            &doc,
            &sim_jobs,
            "default",
            "hidden-mcp",
            "ping",
            "gateway-policy.json",
        );
        assert_eq!(chk_off_code, 1);
        assert_eq!(chk_off_val["expose_mode"], "off");
        assert_eq!(chk_off_val["job_exists"], true);

        // Synthetic service (not in jobs.json) defaults to "lazy" and notes job_exists=false
        let (chk_syn_code, chk_syn_val, chk_syn_human) = simulate_gateway_policy_check(
            &doc,
            &sim_jobs,
            "default",
            "synthetic-mcp",
            "read_items",
            "gateway-policy.json",
        );
        assert_eq!(chk_syn_code, 0);
        assert_eq!(chk_syn_val["expose_mode"], "lazy");
        assert_eq!(chk_syn_val["job_exists"], false);
        assert!(chk_syn_human.contains("synthetic"), "human={chk_syn_human}");

        // Reader helper test (stdin simulation)
        let stdin_raw = read_policy_text_from_reader(valid_policy_raw.as_bytes(), "<stdin>")
            .expect("read stdin bytes");
        assert_eq!(stdin_raw, valid_policy_raw);
        assert!(read_policy_text_from_reader("   \n".as_bytes(), "<stdin>").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_arg_parsing_and_formatting_cover_fhub_search() {
        // Multi-word query + 3-domain scopes (-s / --scope) + short/long kinds + legacy alias + limit/profile/json
        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "search",
                "clock",
                "--scope",
                "services",
                "-s",
                "system",
                "--kind",
                "proc",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::Search {
                query: "clock".to_string(),
                scopes: vec!["services".to_string(), "system".to_string()],
                kinds: vec!["proc".to_string()],
                limit: None,
                profile: None,
                json: true,
            }
        );

        assert_eq!(
            parse_cli_command(&s(&[
                "fhub",
                "search",
                "docker",
                "containers",
                "-s",
                "service,context",
                "-k",
                "service,mcp_tool,task,storage",
                "--kind=activity",
                "-k",
                "service",
                "-n",
                "20",
                "--profile",
                "codex",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::Search {
                query: "docker containers".to_string(),
                scopes: vec!["services".to_string(), "context".to_string()],
                kinds: vec![
                    "service".to_string(),
                    "mcp_tool".to_string(),
                    "proc".to_string(),
                    "disk".to_string(),
                    "activity".to_string(),
                ],
                limit: Some(20),
                profile: Some("codex".to_string()),
                json: true,
            }
        );

        // `fhub procs` parses identically to backward-compatible `fhub tasks`
        let procs_cmd = parse_cli_command(&s(&[
            "fhub", "procs", "--sort", "cpu", "--limit", "5", "--json",
        ]))
        .unwrap()
        .unwrap();
        let tasks_cmd = parse_cli_command(&s(&[
            "fhub", "tasks", "--sort", "cpu", "--limit", "5", "--json",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            procs_cmd,
            CliCommand::Tasks {
                all: false,
                sort: Some("cpu".to_string()),
                limit: Some(5),
                json: true,
            }
        );
        assert_eq!(procs_cmd, tasks_cmd);
        assert!(parse_cli_command(&s(&["fhub", "procs", "--bogus"]))
            .unwrap()
            .is_err());

        // Empty-query discovery sweep
        assert_eq!(
            parse_cli_command(&s(&["fhub", "search", "--limit=10"]))
                .unwrap()
                .unwrap(),
            CliCommand::Search {
                query: String::new(),
                scopes: Vec::new(),
                kinds: Vec::new(),
                limit: Some(10),
                profile: None,
                json: false,
            }
        );

        // `--` passes dash-prefixed tokens verbatim as query
        assert_eq!(
            parse_cli_command(&s(&["fhub", "search", "--", "--locked"]))
                .unwrap()
                .unwrap(),
            CliCommand::Search {
                query: "--locked".to_string(),
                scopes: Vec::new(),
                kinds: Vec::new(),
                limit: None,
                profile: None,
                json: false,
            }
        );

        // Invalid search flags & values fail cleanly
        assert!(parse_cli_command(&s(&["fhub", "search", "--scope", "unknown"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "search", "--kind", "unknown"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "search", "-n", "0"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "search", "--limit", "abc"])).unwrap().is_err());
        assert!(parse_cli_command(&s(&["fhub", "search", "--bogus"])).unwrap().is_err());

        // Help text organizes commands cleanly under the 3 domains
        let help = help_text();
        assert!(help.contains("Unified Search:"));
        assert!(help.contains("Services (Jobs & MCP Gateway):"));
        assert!(help.contains("Context (Activity, Clipboard, Shots):"));
        assert!(help.contains("System (Procs & Disk):"));
        assert!(help.contains("MCP Server:"));
        assert!(help.contains("tyhub search [query...] [OPTIONS]"));
        assert!(help.contains("-s, --scope <services|context|system>"));
        assert!(help.contains("-k, --kind <kind>"));
        assert!(help.contains("tyhub procs [OPTIONS]"));

        // Human formatting renders crisp 3-domain tags, status, canonical URI, subtitle, action hint & skipped
        let sample_payload = json!({
            "query": "docker",
            "profile": "codex",
            "searched_scopes": ["services", "context", "system"],
            "searched_kinds": ["service", "mcp_tool", "activity", "proc", "disk"],
            "skipped_kinds": [{ "kind": "shot", "reason": "disabled" }],
            "total": 4,
            "results": [
                {
                    "uri": "tyhub://services/mcp/docker-mcp/inspect_docker_containers",
                    "domain": "services",
                    "kind": "mcp_tool",
                    "id": "docker-mcp/inspect_docker_containers",
                    "group": "Docker MCP",
                    "title": "inspect_docker_containers",
                    "subtitle": "Docker MCP — List running Docker containers",
                    "score": 4120,
                    "exact_match": true,
                    "status": "lazy",
                    "action_hint": {
                        "mcp_tool": "gateway_call_tool",
                        "cli": "tyhub gateway call docker-mcp inspect_docker_containers --args '{}'"
                    },
                    "meta": {}
                },
                {
                    "uri": "tyhub://services/server/api-dev",
                    "domain": "services",
                    "kind": "service",
                    "id": "api-dev",
                    "group": "Services",
                    "title": "API Dev",
                    "subtitle": "Server · running",
                    "score": 2500,
                    "exact_match": false,
                    "status": "running",
                    "action_hint": {
                        "mcp_tool": "get_job_status",
                        "cli": "tyhub jobs status api-dev"
                    },
                    "meta": {}
                },
                {
                    "uri": "tyhub://context/activity/tab:1",
                    "domain": "context",
                    "kind": "activity",
                    "id": "tab:1",
                    "group": "Browser Tabs",
                    "title": "Docker Docs",
                    "subtitle": "docs.docker.com",
                    "score": 1800,
                    "exact_match": false,
                    "status": "active",
                    "action_hint": {
                        "mcp_tool": "focus_activity",
                        "cli": "tyhub activity focus tab:1"
                    },
                    "meta": {}
                },
                {
                    "uri": "tyhub://system/disk/volume",
                    "domain": "system",
                    "kind": "disk",
                    "id": "volume",
                    "group": "System Disk",
                    "title": "Macintosh HD / System Disk",
                    "subtitle": "120.0 GB free · 380.0 GB / 500.0 GB (76.0% used)",
                    "score": 1200,
                    "exact_match": false,
                    "status": "76.0% used",
                    "action_hint": {
                        "mcp_tool": "disk_volume_summary",
                        "cli": "tyhub disk summary --json"
                    },
                    "meta": {}
                }
            ]
        });
        let rendered = format_hub_search_human(&sample_payload);
        assert!(rendered.contains("TachyonHub Search: \"docker\" · 4 hit(s)"));
        assert!(rendered.contains(
            "[SERVICES/MCP] inspect_docker_containers (lazy)  tyhub://services/mcp/docker-mcp/inspect_docker_containers"
        ));
        assert!(rendered.contains(
            "[SERVICES/SERVICE] API Dev (running)  tyhub://services/server/api-dev"
        ));
        assert!(rendered.contains(
            "[CONTEXT/ACTIVITY] Docker Docs (active)  tyhub://context/activity/tab:1"
        ));
        assert!(rendered.contains(
            "[SYSTEM/DISK] Macintosh HD / System Disk (76.0% used)  tyhub://system/disk/volume"
        ));
        assert!(rendered.contains("-> tyhub gateway call docker-mcp inspect_docker_containers --args '{}'"));
        assert!(rendered.contains("-> tyhub disk summary --json"));
        assert!(rendered.contains("Skipped: shot (disabled)"));
        assert_eq!(format_hub_search_tag(Some("system"), "proc"), "SYSTEM/PROC");
    }

    #[test]
    fn mcp_hub_search_tools_list_and_call_forward_profile_and_validate_params() {
        let dispatcher = |method: &str, params: Value| -> Result<Value, String> {
            match method {
                "gateway_status" => Ok(json!({
                    "gateway_enabled": false,
                    "allow_native_tools": true,
                    "allow_gateway_tools": false
                })),
                "hub_search" => Ok(json!({
                    "query": params.get("query").and_then(|v| v.as_str()).unwrap_or(""),
                    "profile": params.get("profile").and_then(|v| v.as_str()).unwrap_or("default"),
                    "searched_scopes": ["services", "system"],
                    "searched_kinds": ["service", "proc", "disk"],
                    "skipped_kinds": [],
                    "total": 1,
                    "echo_params": params,
                    "results": [
                        {
                            "uri": "tyhub://services/server/api-dev",
                            "domain": "services",
                            "kind": "service",
                            "id": "api-dev",
                            "group": "Services",
                            "title": "API Dev",
                            "subtitle": "Server · running",
                            "score": 3200,
                            "exact_match": false,
                            "status": "running",
                            "action_hint": {
                                "mcp_tool": "get_job_status",
                                "cli": "tyhub jobs status api-dev"
                            },
                            "meta": {}
                        }
                    ]
                })),
                other => Err(format!("unexpected method: {other}")),
            }
        };

        // 1. tools/list advertises hub_search with readOnlyHint=true and 3-domain schema (scopes + proc/disk)
        let list = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":200,"method":"tools/list"}"#,
            Some("codex"),
            &dispatcher,
        )
        .expect("tools/list");
        let tools = list["result"]["tools"].as_array().unwrap();
        let hs = tools
            .iter()
            .find(|t| t["name"] == "hub_search")
            .expect("hub_search registered in tools/list");
        assert_eq!(hs["annotations"]["readOnlyHint"], true);
        assert_eq!(hs["annotations"]["destructiveHint"], false);
        assert_eq!(hs["annotations"]["idempotentHint"], true);
        assert_eq!(hs["annotations"]["openWorldHint"], false);
        assert_eq!(hs["inputSchema"]["properties"]["limit"]["maximum"], 50);
        assert_eq!(
            hs["inputSchema"]["properties"]["scopes"]["items"]["enum"],
            json!(["services", "context", "system"])
        );
        assert_eq!(
            hs["inputSchema"]["properties"]["kinds"]["items"]["enum"],
            json!([
                "service",
                "mcp_tool",
                "activity",
                "clipboard",
                "shot",
                "proc",
                "disk",
                "task"
            ])
        );

        // 2. tools/call auto-injects --profile and forwards `scopes` + `kinds` cleanly
        let call_inherited = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":201,"method":"tools/call","params":{"name":"hub_search","arguments":{"query":"api","scopes":["services","system"],"kinds":["service","proc","disk"],"limit":5}}}"#,
            Some("codex"),
            &dispatcher,
        )
        .expect("hub_search call");
        assert_eq!(call_inherited["result"]["isError"], false);
        let parsed: Value = serde_json::from_str(
            call_inherited["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(parsed["profile"], "codex");
        assert_eq!(parsed["echo_params"]["profile"], "codex");
        assert_eq!(parsed["echo_params"]["query"], "api");
        assert_eq!(parsed["echo_params"]["scopes"], json!(["services", "system"]));
        assert_eq!(
            parsed["echo_params"]["kinds"],
            json!(["service", "proc", "disk"])
        );
        assert_eq!(parsed["echo_params"]["limit"], 5);

        // 3. Explicit arguments.profile takes precedence over server default profile
        let call_override = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":202,"method":"tools/call","params":{"name":"hub_search","arguments":{"query":"api","profile":"claude-code"}}}"#,
            Some("codex"),
            &dispatcher,
        )
        .expect("hub_search override call");
        assert_eq!(call_override["result"]["isError"], false);
        let parsed_ov: Value = serde_json::from_str(
            call_override["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(parsed_ov["echo_params"]["profile"], "claude-code");

        // 4. Invalid param types (including scopes) fail with JSON-RPC -32602
        for (req_id, bad_args) in [
            (203, json!({ "query": 123 })),
            (204, json!({ "scopes": "services" })),
            (205, json!({ "scopes": [99] })),
            (206, json!({ "kinds": "service" })),
            (207, json!({ "kinds": [42] })),
            (208, json!({ "limit": 0 })),
            (209, json!({ "profile": true })),
        ] {
            let line = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": { "name": "hub_search", "arguments": bad_args }
            })
            .to_string();
            let err_resp =
                handle_mcp_json_line_with_profile(&line, Some("codex"), &dispatcher).unwrap();
            assert_eq!(err_resp["error"]["code"], -32602, "args={bad_args}");
        }

        // 5. IPC PERMISSION_DENIED surfaces cleanly as MCP isError: true
        let deny = |_m: &str, _p: Value| -> Result<Value, String> {
            Err("[PERMISSION_DENIED] Unified hub search requires at least one read capability.".to_string())
        };
        let denied_resp = handle_mcp_json_line_with_profile(
            r#"{"jsonrpc":"2.0","id":210,"method":"tools/call","params":{"name":"hub_search","arguments":{"query":"test"}}}"#,
            Some("codex"),
            &deny,
        )
        .unwrap();
        assert_eq!(denied_resp["result"]["isError"], true);
        assert!(denied_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PERMISSION_DENIED"));
    }

    #[test]
    fn mcp_session_protocol_negotiation_discover_and_stateless_meta() {
        let noop = |_m: &str, _p: Value| -> Result<Value, String> { Ok(json!({})) };

        // 1. Stateful initialize negotiation across 2024-11-05, 2025-06-18, 2025-11-25, 2026-07-28
        for (req_ver, expected_ver, has_tasks_2025, has_ext_2026) in [
            (Some("2024-11-05"), "2024-11-05", false, false),
            (Some("2025-06-18"), "2025-06-18", false, false),
            (Some("2025-11-25"), "2025-11-25", true, false),
            (Some("2026-07-28"), "2026-07-28", false, true),
            (Some("2099-01-01"), "2026-07-28", false, true),
            (None, "2026-07-28", false, true),
        ] {
            let mut session = McpSessionContext::with_profile(Some("codex"));
            let mut params = serde_json::Map::new();
            if let Some(v) = req_ver {
                params.insert("protocolVersion".to_string(), Value::String(v.to_string()));
            }
            params.insert(
                "capabilities".to_string(),
                json!({ "extensions": { "io.modelcontextprotocol/tasks": {} } }),
            );
            let line = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": Value::Object(params)
            })
            .to_string();

            let raw_out =
                handle_mcp_json_line_with_session(&line, &mut session, &noop).expect("init line");
            let resp: Value = serde_json::from_str(&raw_out).expect("valid json");
            assert_eq!(resp["result"]["protocolVersion"], expected_ver);
            assert_eq!(session.negotiated_version.as_str(), expected_ver);
            assert!(session.client_capabilities.is_some());
            assert!(resp["result"]["capabilities"]["tools"].is_object());
            assert!(resp["result"]["capabilities"]["prompts"].is_object());
            assert_eq!(
                resp["result"]["capabilities"].get("tasks").is_some(),
                has_tasks_2025,
                "req_ver={req_ver:?}"
            );
            assert_eq!(
                resp["result"]["capabilities"]
                    .get("extensions")
                    .and_then(|e| e.get("io.modelcontextprotocol/tasks"))
                    .is_some(),
                has_ext_2026,
                "req_ver={req_ver:?}"
            );
        }

        // 2. Stateless 2026-07-28 server/discover works cleanly without prior initialize
        let mut fresh_session = McpSessionContext::default();
        let discover_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":2,"method":"server/discover"}"#,
            &mut fresh_session,
            &noop,
        )
        .expect("discover response");
        let discover: Value = serde_json::from_str(&discover_raw).expect("valid discover json");
        assert_eq!(discover["result"]["protocolVersion"], "2026-07-28");
        assert_eq!(discover["result"]["serverInfo"]["name"], "tachyon-hub");
        assert!(discover["result"]["capabilities"]["tools"].is_object());
        assert!(discover["result"]["capabilities"]["prompts"].is_object());
        assert!(discover["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/tasks"]
            .is_object());

        // 3. Stateless per-request _meta overrides protocol_version & client_capabilities without
        // prior initialize and without mutating session.negotiated_version!
        let mut captured_params: Vec<(String, Value)> = Vec::new();
        let mut stateless_session = McpSessionContext::with_profile(Some("codex"));
        stateless_session.negotiated_version = McpProtocolVersion::V2024_11_05;

        let call_line = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": {
                        "extensions": { "io.modelcontextprotocol/tasks": {} }
                    }
                },
                "name": "gw__legacy-db__query",
                "arguments": { "sql": "SELECT 1" }
            }
        })
        .to_string();

        let resp_raw =
            handle_mcp_json_line_with_session(&call_line, &mut stateless_session, |method, p| {
                captured_params.push((method.to_string(), p));
                Ok(json!({
                    "server_id": "legacy-db",
                    "tool_name": "query",
                    "latency_ms": 5,
                    "is_error": false,
                    "text_preview": "{\"rows\":1}",
                    "content_blocks": [{ "type": "text", "text": "{\"rows\":1}" }],
                    "structured_content": { "rows": 1 }
                }))
            })
            .expect("stateless call response");
        let resp: Value = serde_json::from_str(&resp_raw).unwrap();
        // Because _meta requested 2026-07-28, structuredContent is included!
        assert_eq!(resp["result"]["structuredContent"], json!({ "rows": 1 }));
        assert_eq!(captured_params.len(), 1);
        assert_eq!(captured_params[0].0, "gateway_call_tool");
        assert_eq!(captured_params[0].1["protocol_version"], "2026-07-28");
        assert_eq!(
            captured_params[0].1["client_capabilities"]["extensions"]["io.modelcontextprotocol/tasks"],
            json!({})
        );
        // Session version remains unchanged after per-request _meta override
        assert_eq!(
            stateless_session.negotiated_version,
            McpProtocolVersion::V2024_11_05
        );
    }

    #[test]
    fn mcp_tools_list_metadata_passthrough_vs_legacy_stripping() {
        fn make_dispatch<'a>(
            seen: &'a mut Vec<String>,
        ) -> impl FnMut(&str, Value) -> Result<Value, String> + 'a {
            move |method: &str, params: Value| -> Result<Value, String> {
                match method {
                    "gateway_status" => Ok(json!({
                        "gateway_enabled": true,
                        "allow_native_tools": false,
                        "allow_gateway_tools": true
                    })),
                    "gateway_list_direct_tools" => {
                        if let Some(v) = params.get("protocol_version").and_then(Value::as_str) {
                            seen.push(v.to_string());
                        }
                        Ok(json!({
                            "tools": [{
                                "server_id": "srv",
                                "server_title": "Service",
                                "tool_name": "analyze",
                                "direct_name": "gw__srv__analyze",
                                "expose_mode": "direct",
                                "description": "Analyze data",
                                "input_schema": { "type": "object", "properties": {} },
                                "title": "Analyze Data",
                                "output_schema": { "type": "object", "required": ["ok"] },
                                "annotations": { "readOnlyHint": true },
                                "icons": [{ "src": "data:image/png;base64,iVBORw0KGgo=", "mimeType": "image/png" }],
                                "execution": { "taskSupport": "optional" }
                            }]
                        }))
                    }
                    other => Err(format!("unexpected {other}")),
                }
            }
        }

        let mut seen_versions: Vec<String> = Vec::new();

        // 1. 2025-11-25 passes through title, outputSchema, annotations, icons, execution
        let mut session_2025 = McpSessionContext::default();
        session_2025.negotiated_version = McpProtocolVersion::V2025_11_25;
        let out_2025 = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/list"}"#,
            &mut session_2025,
            make_dispatch(&mut seen_versions),
        )
        .unwrap();
        let val_2025: Value = serde_json::from_str(&out_2025).unwrap();
        let direct_2025 = val_2025["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "gw__srv__analyze")
            .unwrap();
        assert_eq!(direct_2025["title"], "Analyze Data");
        assert_eq!(direct_2025["outputSchema"]["required"], json!(["ok"]));
        assert_eq!(direct_2025["annotations"]["readOnlyHint"], true);
        assert_eq!(direct_2025["icons"].as_array().unwrap().len(), 1);
        assert_eq!(direct_2025["execution"]["taskSupport"], "optional");

        // 2. 2025-06-18 keeps title, outputSchema, annotations, strips icons & execution
        let mut session_0618 = McpSessionContext::default();
        session_0618.negotiated_version = McpProtocolVersion::V2025_06_18;
        let out_0618 = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/list"}"#,
            &mut session_0618,
            make_dispatch(&mut seen_versions),
        )
        .unwrap();
        let val_0618: Value = serde_json::from_str(&out_0618).unwrap();
        let direct_0618 = val_0618["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "gw__srv__analyze")
            .unwrap();
        assert_eq!(direct_0618["title"], "Analyze Data");
        assert!(direct_0618.get("outputSchema").is_some());
        assert!(direct_0618.get("annotations").is_some());
        assert!(direct_0618.get("icons").is_none());
        assert!(direct_0618.get("execution").is_none());

        // 3. 2024-11-05 strips title, outputSchema, annotations, icons, AND execution
        let mut session_2024 = McpSessionContext::default();
        session_2024.negotiated_version = McpProtocolVersion::V2024_11_05;
        let out_2024 = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":12,"method":"tools/list"}"#,
            &mut session_2024,
            make_dispatch(&mut seen_versions),
        )
        .unwrap();
        let val_2024: Value = serde_json::from_str(&out_2024).unwrap();
        let tools_2024 = val_2024["result"]["tools"].as_array().unwrap();
        for tool in tools_2024 {
            assert!(tool.get("annotations").is_none(), "2024 must strip annotations: {tool}");
            assert!(tool.get("outputSchema").is_none(), "2024 must strip outputSchema: {tool}");
            assert!(tool.get("title").is_none(), "2024 must strip title: {tool}");
            assert!(tool.get("icons").is_none(), "2024 must strip icons: {tool}");
            assert!(tool.get("execution").is_none(), "2024 must strip execution: {tool}");
        }

        assert_eq!(
            seen_versions,
            vec!["2025-11-25", "2025-06-18", "2024-11-05"]
        );
    }

    #[test]
    fn mcp_tools_call_structured_content_async_tasks_and_rpc_error_codes() {
        let mut session = McpSessionContext::with_profile(Some("codex"));
        session.negotiated_version = McpProtocolVersion::V2025_11_25;

        let dispatcher = |method: &str, params: Value| -> Result<Value, String> {
            match method {
                "gateway_call_tool" => {
                    if params.get("task").is_some() {
                        return Ok(json!({
                            "server_id": params["server"],
                            "tool_name": params["tool"],
                            "latency_ms": 2,
                            "duration_ms": 2,
                            "is_error": false,
                            "raw_json": "{}",
                            "text_preview": "Task fht_abc started",
                            "task": {
                                "task": {
                                    "taskId": "fht_abc123",
                                    "status": "working",
                                    "ttl": 60000,
                                    "pollInterval": 1000
                                }
                            }
                        }));
                    }
                    Ok(json!({
                        "server_id": params["server"],
                        "tool_name": params["tool"],
                        "latency_ms": 4,
                        "duration_ms": 4,
                        "is_error": false,
                        "raw_json": "{}",
                        "text_preview": "{\"count\":3}",
                        "content_blocks": [{ "type": "text", "text": "{\"count\":3}" }],
                        "structured_content": { "count": 3 }
                    }))
                }
                "gateway_task_get" => {
                    if params["task_id"] == "fht_unknown" {
                        return Err("[MCP_RPC_32602] Unknown taskId".to_string());
                    }
                    Ok(json!({
                        "taskId": params["task_id"],
                        "status": "completed",
                        "echo_profile": params["profile"],
                        "echo_proto": params["protocol_version"]
                    }))
                }
                "gateway_task_result" => {
                    if params["task_id"] == "fht_working" {
                        return Err(
                            "[MCP_RPC_32002] Task result is not ready (current status: 'working')"
                                .to_string(),
                        );
                    }
                    Ok(json!({
                        "content": [{ "type": "text", "text": "{\"done\":true}" }],
                        "structuredContent": { "done": true },
                        "_meta": { "io.modelcontextprotocol/related-task": { "taskId": params["task_id"] } }
                    }))
                }
                "gateway_task_cancel" => Ok(json!({
                    "taskId": params["task_id"],
                    "status": "cancelled"
                })),
                "gateway_task_list" => Ok(json!({
                    "tasks": [{ "taskId": "fht_abc123", "status": "working" }],
                    "echo_cursor": params.get("cursor"),
                    "echo_page_size": params.get("page_size")
                })),
                "gateway_task_update" => Err("[MCP_RPC_32602] Task is not awaiting input".to_string()),
                other => Err(format!("unexpected method {other}")),
            }
        };

        // 1. Sync tools/call returns content_blocks + structuredContent on 2025-11-25
        let sync_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"gw__srv__count","arguments":{}}}"#,
            &mut session,
            &dispatcher,
        )
        .unwrap();
        let sync_val: Value = serde_json::from_str(&sync_raw).unwrap();
        assert_eq!(sync_val["result"]["isError"], false);
        assert_eq!(sync_val["result"]["content"][0]["text"], "{\"count\":3}");
        assert_eq!(sync_val["result"]["structuredContent"], json!({ "count": 3 }));

        // 2. Same call on 2024-11-05 strips structuredContent cleanly
        let mut legacy_session = McpSessionContext::with_profile(Some("codex"));
        legacy_session.negotiated_version = McpProtocolVersion::V2024_11_05;
        let legacy_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"gw__srv__count","arguments":{}}}"#,
            &mut legacy_session,
            &dispatcher,
        )
        .unwrap();
        let legacy_val: Value = serde_json::from_str(&legacy_raw).unwrap();
        assert_eq!(legacy_val["result"]["content"][0]["text"], "{\"count\":3}");
        assert!(legacy_val["result"].get("structuredContent").is_none());

        // 3. Async tools/call with `params.task` returns exact CreateTaskResult directly
        let task_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"gw__srv__count","arguments":{},"task":{"ttl":60000}}}"#,
            &mut session,
            &dispatcher,
        )
        .unwrap();
        let task_val: Value = serde_json::from_str(&task_raw).unwrap();
        assert_eq!(task_val["result"]["task"]["taskId"], "fht_abc123");
        assert_eq!(task_val["result"]["task"]["status"], "working");

        // 4. tasks/get, tasks/result, tasks/cancel, tasks/list, tasks/update dispatch & error codes
        let get_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":4,"method":"tasks/get","params":{"taskId":"fht_abc123"}}"#,
            &mut session,
            &dispatcher,
        )
        .unwrap();
        let get_val: Value = serde_json::from_str(&get_raw).unwrap();
        assert_eq!(get_val["result"]["taskId"], "fht_abc123");
        assert_eq!(get_val["result"]["echo_profile"], "codex");
        assert_eq!(get_val["result"]["echo_proto"], "2025-11-25");

        let get_err_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":5,"method":"tasks/get","params":{"taskId":"fht_unknown"}}"#,
            &mut session,
            &dispatcher,
        )
        .unwrap();
        let get_err: Value = serde_json::from_str(&get_err_raw).unwrap();
        assert_eq!(get_err["error"]["code"], -32602);
        assert_eq!(get_err["error"]["message"], "Unknown taskId");

        let res_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":6,"method":"tasks/result","params":{"taskId":"fht_abc123"}}"#,
            &mut session,
            &dispatcher,
        )
        .unwrap();
        let res_val: Value = serde_json::from_str(&res_raw).unwrap();
        assert_eq!(res_val["result"]["structuredContent"], json!({ "done": true }));
        assert_eq!(
            res_val["result"]["_meta"]["io.modelcontextprotocol/related-task"]["taskId"],
            "fht_abc123"
        );

        let not_ready_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":7,"method":"tasks/result","params":{"taskId":"fht_working"}}"#,
            &mut session,
            &dispatcher,
        )
        .unwrap();
        let not_ready: Value = serde_json::from_str(&not_ready_raw).unwrap();
        assert_eq!(not_ready["error"]["code"], -32002);

        let cancel_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":8,"method":"tasks/cancel","params":{"taskId":"fht_abc123"}}"#,
            &mut session,
            &dispatcher,
        )
        .unwrap();
        let cancel_val: Value = serde_json::from_str(&cancel_raw).unwrap();
        assert_eq!(cancel_val["result"]["status"], "cancelled");

        let list_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":9,"method":"tasks/list","params":{"cursor":"0","pageSize":20}}"#,
            &mut session,
            &dispatcher,
        )
        .unwrap();
        let list_val: Value = serde_json::from_str(&list_raw).unwrap();
        assert_eq!(list_val["result"]["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(list_val["result"]["echo_cursor"], "0");
        assert_eq!(list_val["result"]["echo_page_size"], 20);

        let update_raw = handle_mcp_json_line_with_session(
            r#"{"jsonrpc":"2.0","id":10,"method":"tasks/update","params":{"taskId":"fht_abc123","input":{}}}"#,
            &mut session,
            &dispatcher,
        )
        .unwrap();
        let update_val: Value = serde_json::from_str(&update_raw).unwrap();
        assert_eq!(update_val["error"]["code"], -32602);
        assert_eq!(update_val["error"]["message"], "Task is not awaiting input");

        // 5. CLI `fhub gateway status` formatting shows [virtual], proto version, active polyfills & task counts
        let status_payload = json!({
            "gateway_enabled": true,
            "auth_mode": "unix_socket",
            "profile": "codex",
            "allow_native_tools": true,
            "allow_gateway_tools": true,
            "polyfills": {
                "upstream_max_version": "2026-07-28",
                "active_tasks": 1,
                "stored_tasks": 3
            },
            "servers": [
                {
                    "job_id": "legacy-mcp",
                    "transport": "stdio",
                    "expose_mode": "direct",
                    "standby": true,
                    "connected": true,
                    "tool_count": 4,
                    "server_name": "legacy-srv",
                    "protocol_version": "2024-11-05",
                    "native_protocol_version": "2024-11-05",
                    "is_virtual": false,
                    "active_polyfills": ["tasks", "structured", "icons"],
                    "authorized": true
                },
                {
                    "job_id": "deploy-script",
                    "transport": "virtual:one_shot",
                    "expose_mode": "lazy",
                    "standby": false,
                    "connected": true,
                    "tool_count": 1,
                    "server_name": "virtual-one_shot",
                    "protocol_version": "2026-07-28",
                    "native_protocol_version": null,
                    "is_virtual": true,
                    "active_polyfills": ["virtual", "tasks", "structured"],
                    "authorized": true
                }
            ]
        });
        let rendered_status = format_gateway_status_human(&status_payload);
        assert!(rendered_status.contains("Async tasks: 1 active, 3 stored"), "status={rendered_status}");
        assert!(rendered_status.contains("proto 2024-11-05"), "status={rendered_status}");
        assert!(rendered_status.contains("polyfills: tasks, structured, icons"), "status={rendered_status}");
        assert!(rendered_status.contains("[virtual]"), "status={rendered_status}");
    }

    #[test]
    fn parses_version_update_and_config_subcommands() {
        let mk = |arr: &[&str]| arr.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_cli_command(&mk(&["tyhub", "version", "--json"])).unwrap().unwrap(),
            CliCommand::Version { json: true }
        );
        assert_eq!(
            parse_cli_command(&mk(&["tyhub", "update", "--check", "--app", "bar,hub", "--json"]))
                .unwrap()
                .unwrap(),
            CliCommand::Update {
                check_only: true,
                apps: vec![TachyonApp::Bar, TachyonApp::Hub],
                channel: UpdateChannel::Stable,
                open_page: false,
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&mk(&["tyhub", "update", "--all"]))
                .unwrap()
                .unwrap(),
            CliCommand::Update {
                check_only: false,
                apps: TachyonApp::ALL.to_vec(),
                channel: UpdateChannel::Stable,
                open_page: false,
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&mk(&[
                "tyhub",
                "update",
                "--check",
                "--channel",
                "beta",
                "--app",
                "hub",
                "--json"
            ]))
            .unwrap()
            .unwrap(),
            CliCommand::Update {
                check_only: true,
                apps: vec![TachyonApp::Hub],
                channel: UpdateChannel::Beta,
                open_page: false,
                json: true,
            }
        );
        assert_eq!(
            parse_cli_command(&mk(&["tyhub", "update", "--channel=BETA", "--all"]))
                .unwrap()
                .unwrap(),
            CliCommand::Update {
                check_only: false,
                apps: TachyonApp::ALL.to_vec(),
                channel: UpdateChannel::Beta,
                open_page: false,
                json: false,
            }
        );
        assert_eq!(
            parse_cli_command(&mk(&["tyhub", "update", "--channel", "stable"]))
                .unwrap()
                .unwrap(),
            CliCommand::Update {
                check_only: false,
                apps: vec![TachyonApp::Hub],
                channel: UpdateChannel::Stable,
                open_page: false,
                json: false,
            }
        );
        assert!(parse_cli_command(&mk(&["tyhub", "update", "--channel", "nightly"])).unwrap().is_err());
        assert!(parse_cli_command(&mk(&["tyhub", "update", "--channel="])).unwrap().is_err());
        assert!(parse_cli_command(&mk(&["tyhub", "update", "--channel"])).unwrap().is_err());

        let help = help_text();
        assert!(help.contains("--channel <stable|beta>"));
        assert_eq!(
            parse_cli_command(&mk(&["tyhub", "config", "paths", "--json"])).unwrap().unwrap(),
            CliCommand::ConfigPaths { json: true }
        );
        assert_eq!(
            parse_cli_command(&mk(&["tyhub", "config", "init"])).unwrap().unwrap(),
            CliCommand::ConfigInit { json: false }
        );
        assert_eq!(
            parse_cli_command(&mk(&["tyhub", "config", "validate", "--json"])).unwrap().unwrap(),
            CliCommand::ConfigValidate { json: true }
        );
    }

    #[test]
    fn resolve_current_version_for_cli_never_reuses_hub_version_for_siblings() {
        assert_eq!(
            resolve_current_version_for_cli(TachyonApp::Hub, "9.9.9-test.1").as_deref(),
            Some("9.9.9-test.1")
        );
        // Sibling apps must read from installed .app bundles, never reusing Hub's version.
        for sibling in [TachyonApp::Notch, TachyonApp::Bar, TachyonApp::Mixer] {
            assert_ne!(
                resolve_current_version_for_cli(sibling, "9.9.9-test.1").as_deref(),
                Some("9.9.9-test.1")
            );
        }
    }
}
