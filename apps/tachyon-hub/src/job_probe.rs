//! Loopback-only HTTP Mini-Postman and MCP Probe (`Stdio` & `LoopbackHttp`).
//!
//! Strictly uses Rust `std::net::TcpStream` validated via `crate::policy::validate_loopback_http_request`
//! and `crate::policy::validate_loopback_endpoint` — zero external HTTP crates and zero remote traffic.

use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::process::CommandExt;
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::jobs::{
    build_job_command, JobDef, McpTransport, VirtualHttpBodyMode, VirtualHttpToolSpec,
};
use crate::policy::{validate_http_header, validate_loopback_endpoint, validate_loopback_http_request};

#[allow(dead_code)]
pub const DEFAULT_HTTP_TIMEOUT_MS: u64 = 5_000;
#[allow(dead_code)]
pub const MAX_HTTP_RESPONSE_BODY_BYTES: usize = 256 * 1024;
const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

#[allow(dead_code)]
fn default_http_timeout_ms() -> u64 {
    DEFAULT_HTTP_TIMEOUT_MS
}

// ============================================================================
// Loopback-Only HTTP Mini-Postman
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpTestRequest {
    pub port: u16,
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: String,
    #[serde(default = "default_http_timeout_ms")]
    pub timeout_ms: u64,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpTestResponse {
    pub status_code: u16,
    pub status_text: String,
    pub latency_ms: u64,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub truncated: bool,
}

struct PrefixedReader<R> {
    prefix: Vec<u8>,
    pos: usize,
    inner: R,
}

impl<R: Read> Read for PrefixedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.prefix.len() {
            let avail = &self.prefix[self.pos..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            self.pos += n;
            return Ok(n);
        }
        self.inner.read(buf)
    }
}

fn connect_loopback_stream(port: u16, path: &str, timeout: Duration) -> Result<TcpStream, String> {
    let v4_url = format!("http://127.0.0.1:{port}{path}");
    validate_loopback_endpoint(&v4_url)?;
    let v4_addr = SocketAddr::from(([127, 0, 0, 1], port));
    match TcpStream::connect_timeout(&v4_addr, timeout) {
        Ok(stream) => Ok(stream),
        Err(v4_err) => {
            // Fallback to IPv6 loopback `[::1]` for dev servers that bind IPv6-only on macOS.
            let v6_url = format!("http://[::1]:{port}{path}");
            validate_loopback_endpoint(&v6_url)?;
            let v6_addr = SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port));
            TcpStream::connect_timeout(&v6_addr, timeout.min(Duration::from_millis(1_000))).map_err(
                |_| format!("Failed to connect to loopback port {port}: {v4_err}"),
            )
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((pos, pos + 4));
    }
    if let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
        return Some((pos, pos + 2));
    }
    None
}

fn parse_status_line(line: &str) -> Result<(u16, String), String> {
    let trimmed = line.trim();
    let mut parts = trimmed.splitn(3, ' ');
    let version = parts
        .next()
        .ok_or_else(|| format!("Malformed HTTP status line: '{trimmed}'"))?;
    if !version.starts_with("HTTP/") {
        return Err(format!("Unexpected HTTP response status line: '{trimmed}'"));
    }
    let code_str = parts
        .next()
        .ok_or_else(|| format!("Missing HTTP status code: '{trimmed}'"))?;
    let status_code: u16 = code_str
        .parse()
        .map_err(|_| format!("Invalid HTTP status code '{code_str}'"))?;
    let status_text = parts.next().unwrap_or("").trim().to_string();
    Ok((status_code, status_text))
}

fn header_value_ci<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn read_bounded_fixed<R: Read>(
    reader: &mut R,
    expected_len: usize,
    cap: usize,
) -> Result<(Vec<u8>, bool), String> {
    let target = expected_len.min(cap);
    let mut out = Vec::with_capacity(target.min(64 * 1024));
    let mut chunk = [0u8; 8192];
    let mut remaining = target;

    while remaining > 0 {
        let to_read = remaining.min(chunk.len());
        match reader.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&chunk[..n]);
                remaining -= n;
            }
            Err(e) => return Err(format!("HTTP body read error: {e}")),
        }
    }

    Ok((out, expected_len > cap))
}

fn read_bounded_eof<R: Read>(reader: &mut R, cap: usize) -> Result<(Vec<u8>, bool), String> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;

    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() + n > cap {
                    let take = cap.saturating_sub(out.len());
                    out.extend_from_slice(&chunk[..take]);
                    truncated = true;
                    break;
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {
                if !out.is_empty() {
                    break;
                }
                return Err(format!("HTTP body read timed out: {e}"));
            }
            Err(e) => return Err(format!("HTTP body read error: {e}")),
        }
    }

    Ok((out, truncated))
}

fn decode_chunked_body<R: Read>(reader: R, cap: usize) -> Result<(Vec<u8>, bool), String> {
    let mut br = BufReader::new(reader);
    let mut out = Vec::new();
    let mut truncated = false;

    loop {
        let mut size_line = String::new();
        let n = br
            .read_line(&mut size_line)
            .map_err(|e| format!("Failed reading HTTP chunk size: {e}"))?;
        if n == 0 {
            break;
        }
        let size_hex = size_line
            .trim()
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        if size_hex.is_empty() {
            continue;
        }
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("Invalid HTTP chunk size: '{size_hex}'"))?;
        if chunk_len == 0 {
            // Consume optional trailer lines until empty line (best-effort).
            let mut trailer = String::new();
            let _ = br.read_line(&mut trailer);
            break;
        }

        let mut remaining = chunk_len;
        let mut buf = [0u8; 8192];
        while remaining > 0 {
            let to_read = remaining.min(buf.len());
            let read_n = br
                .read(&mut buf[..to_read])
                .map_err(|e| format!("Failed reading HTTP chunk payload: {e}"))?;
            if read_n == 0 {
                return Err("Unexpected EOF inside HTTP chunked body".to_string());
            }
            if out.len() < cap {
                let take = (cap - out.len()).min(read_n);
                out.extend_from_slice(&buf[..take]);
                if take < read_n {
                    truncated = true;
                }
            } else {
                truncated = true;
            }
            remaining -= read_n;
        }

        // Consume trailing CRLF after chunk payload.
        let mut crlf = [0u8; 2];
        if br.read_exact(&mut crlf).is_err() {
            break;
        }
        if truncated {
            break;
        }
    }

    Ok((out, truncated))
}

fn send_loopback_http_inner(
    req: &HttpTestRequest,
    pretty_json: bool,
) -> Result<HttpTestResponse, String> {
    let method = req.method.trim().to_ascii_uppercase();
    let path = if req.path.trim().is_empty() {
        "/"
    } else {
        req.path.trim()
    };

    // Strict loopback policy enforcement (also calls validate_loopback_endpoint).
    let _validated_url = validate_loopback_http_request(req.port, &method, path)?;
    for (k, v) in &req.headers {
        validate_http_header(k.trim(), v)?;
    }

    let timeout_ms = if req.timeout_ms == 0 {
        DEFAULT_HTTP_TIMEOUT_MS
    } else {
        req.timeout_ms.clamp(100, 30_000)
    };
    let timeout = Duration::from_millis(timeout_ms);
    let started = Instant::now();

    let mut stream = connect_loopback_stream(req.port, path, timeout)?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let mut wire = Vec::with_capacity(256 + req.body.len());
    let mut header_str = String::with_capacity(256);
    header_str.push_str(&format!("{method} {path} HTTP/1.1\r\n"));
    header_str.push_str(&format!("Host: 127.0.0.1:{}\r\n", req.port));
    header_str.push_str("User-Agent: TachyonHub/0.1\r\n");
    header_str.push_str("Connection: close\r\n");

    let mut has_accept = false;
    let mut has_content_type = false;
    for (k, v) in &req.headers {
        let name = k.trim();
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host" | "connection" | "content-length" | "transfer-encoding"
        ) {
            continue;
        }
        if lower == "accept" {
            has_accept = true;
        }
        if lower == "content-type" {
            has_content_type = true;
        }
        header_str.push_str(&format!("{name}: {v}\r\n"));
    }
    if !has_accept {
        header_str.push_str("Accept: */*\r\n");
    }

    let body_bytes = req.body.as_bytes();
    if !body_bytes.is_empty() || matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
        header_str.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
        if !has_content_type && !body_bytes.is_empty() {
            let trimmed_body = req.body.trim_start();
            if trimmed_body.starts_with('{') || trimmed_body.starts_with('[') {
                header_str.push_str("Content-Type: application/json\r\n");
            } else {
                header_str.push_str("Content-Type: text/plain; charset=utf-8\r\n");
            }
        }
    }
    header_str.push_str("\r\n");
    wire.extend_from_slice(header_str.as_bytes());
    wire.extend_from_slice(body_bytes);

    stream
        .write_all(&wire)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("Failed sending loopback HTTP request: {e}"))?;

    // Read response headers up to MAX_HTTP_HEADER_BYTES.
    let mut raw = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let (hdr_end, body_start) = loop {
        if let Some(bounds) = find_header_end(&raw) {
            break bounds;
        }
        if raw.len() >= MAX_HTTP_HEADER_BYTES {
            return Err("HTTP response headers exceeded 64 KB limit".to_string());
        }
        let n = stream
            .read(&mut tmp)
            .map_err(|e| format!("Failed reading loopback HTTP response: {e}"))?;
        if n == 0 {
            return Err("Connection closed before HTTP response headers completed".to_string());
        }
        raw.extend_from_slice(&tmp[..n]);
    };

    let header_block = String::from_utf8_lossy(&raw[..hdr_end]);
    let mut header_lines = header_block.lines();
    let status_line = header_lines
        .next()
        .ok_or_else(|| "Empty HTTP response".to_string())?;
    let (status_code, status_text) = parse_status_line(status_line)?;

    let mut headers: Vec<(String, String)> = Vec::new();
    for line in header_lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }

    let leftover = raw[body_start..].to_vec();
    let mut body_reader = PrefixedReader {
        prefix: leftover,
        pos: 0,
        inner: stream,
    };

    let no_body = method == "HEAD"
        || (100..200).contains(&status_code)
        || status_code == 204
        || status_code == 304;

    let is_chunked = header_value_ci(&headers, "transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let content_length = header_value_ci(&headers, "content-length")
        .and_then(|v| v.trim().parse::<usize>().ok());

    let (body_raw, truncated) = if no_body {
        (Vec::new(), false)
    } else if is_chunked {
        decode_chunked_body(&mut body_reader, MAX_HTTP_RESPONSE_BODY_BYTES)?
    } else if let Some(cl) = content_length {
        read_bounded_fixed(&mut body_reader, cl, MAX_HTTP_RESPONSE_BODY_BYTES)?
    } else {
        read_bounded_eof(&mut body_reader, MAX_HTTP_RESPONSE_BODY_BYTES)?
    };

    let mut body = String::from_utf8_lossy(&body_raw).to_string();
    if pretty_json && !truncated && !body.trim().is_empty() {
        let ct_json = header_value_ci(&headers, "content-type")
            .is_some_and(|v| v.to_ascii_lowercase().contains("json"));
        let looks_json = body.trim_start().starts_with('{') || body.trim_start().starts_with('[');
        if ct_json || looks_json {
            if let Ok(parsed) = serde_json::from_str::<Value>(&body) {
                if let Ok(pretty) = serde_json::to_string_pretty(&parsed) {
                    body = pretty;
                }
            }
        }
    }

    Ok(HttpTestResponse {
        status_code,
        status_text,
        latency_ms: started.elapsed().as_millis() as u64,
        headers,
        body,
        truncated,
    })
}

#[allow(dead_code)]
pub fn send_loopback_http(req: &HttpTestRequest) -> Result<HttpTestResponse, String> {
    send_loopback_http_inner(req, true)
}

#[allow(dead_code)]
pub fn quick_health_check(port: u16, path: &str) -> Result<HttpTestResponse, String> {
    let req = HttpTestRequest {
        port,
        method: "GET".to_string(),
        path: if path.trim().is_empty() {
            "/".to_string()
        } else {
            path.trim().to_string()
        },
        headers: Vec::new(),
        body: String::new(),
        timeout_ms: 2_000,
    };
    send_loopback_http(&req)
}

fn is_rfc3986_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

fn percent_encode_rfc3986(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if is_rfc3986_unreserved(b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn json_scalar_to_string(val: &Value, param_label: &str) -> Result<String, String> {
    match val {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(if *b {
            "true".to_string()
        } else {
            "false".to_string()
        }),
        Value::Null => Err(format!("Parameter '{param_label}' must not be null")),
        Value::Array(_) | Value::Object(_) => Err(format!(
            "Parameter '{param_label}' must be a scalar string, number, or boolean"
        )),
    }
}

/// Safely render a declarative `VirtualHttpToolSpec` with JSON arguments into a strictly
/// policy-validated loopback `HttpTestRequest` (`http://127.0.0.1:<port>/...`).
///
/// Security invariants:
/// - Rejects `path_template` not starting with `/`, or containing CR/LF, whitespace, backslashes,
///   fragments (`#`), traversal segments (`..`), or URL schemes (`://`).
/// - Substitutes `{param}` placeholders from `args`, rejecting missing/non-scalar/empty values or
///   any value containing `/`, `\`, `..`, `.`, `%`, `?`, `#`, or control chars, then RFC 3986
///   percent-encodes bytes outside `[A-Za-z0-9._~-]`.
/// - Appends optional `spec.query_params` with RFC 3986 percent-encoding, rejecting CR/LF/NUL.
/// - Handles `VirtualHttpBodyMode::None` and `VirtualHttpBodyMode::Json` (remaining non-path,
///   non-query fields or explicit `args["body"]`), ensuring `Content-Type: application/json`.
/// - Enforces `policy::validate_loopback_http_request` and `policy::validate_http_header`.
#[allow(dead_code)]
pub fn build_virtual_http_request(
    port: u16,
    spec: &VirtualHttpToolSpec,
    args: &Value,
) -> Result<HttpTestRequest, String> {
    if spec.method.chars().any(|c| c.is_control()) {
        return Err("Virtual HTTP tool method contains forbidden control characters".to_string());
    }
    let method = spec.method.trim().to_ascii_uppercase();

    let template = spec.path_template.as_str();
    if template.is_empty() || !template.starts_with('/') {
        return Err("Virtual HTTP path_template must start with '/'".to_string());
    }
    if template
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
        || template.contains('\\')
        || template.contains("://")
        || template.contains('#')
    {
        return Err(
            "Virtual HTTP path_template contains forbidden whitespace, control chars, scheme, or fragment"
                .to_string(),
        );
    }
    let static_path_part = template.split('?').next().unwrap_or(template);
    if static_path_part.split('/').any(|seg| seg == "..") {
        return Err("Virtual HTTP path_template must not contain '..' traversal segments".to_string());
    }

    let empty_map = serde_json::Map::new();
    let args_map = match args {
        Value::Object(map) => map,
        Value::Null => &empty_map,
        _ => return Err("Virtual HTTP tool arguments must be a JSON object".to_string()),
    };

    // 1. Substitute `{param}` placeholders safely.
    let mut rendered_path = String::with_capacity(template.len() + 32);
    let mut used_path_params: HashSet<String> = HashSet::new();
    let mut rest = template;
    while !rest.is_empty() {
        let next_open = rest.find('{');
        let next_close = rest.find('}');
        match (next_open, next_close) {
            (Some(open_idx), Some(close_idx)) if close_idx < open_idx => {
                return Err("Unmatched '}' in path_template".to_string());
            }
            (None, Some(_)) => {
                return Err("Unmatched '}' in path_template".to_string());
            }
            (Some(open_idx), _) => {
                rendered_path.push_str(&rest[..open_idx]);
                let after_open = &rest[open_idx + 1..];
                let Some(close_rel) = after_open.find('}') else {
                    return Err("Unclosed '{' placeholder in path_template".to_string());
                };
                let param_name = &after_open[..close_rel];
                if param_name.is_empty()
                    || param_name.contains('{')
                    || param_name.contains('/')
                    || param_name.contains('?')
                    || param_name.contains('#')
                    || param_name
                        .chars()
                        .any(|c| c.is_control() || c.is_whitespace())
                {
                    return Err(format!(
                        "Invalid placeholder name '{{{param_name}}}' in path_template"
                    ));
                }

                let Some(raw_json_val) = args_map.get(param_name) else {
                    return Err(format!("Missing required path parameter '{param_name}'"));
                };
                let raw_val = json_scalar_to_string(raw_json_val, param_name)?;
                if raw_val.is_empty() {
                    return Err(format!("Path parameter '{param_name}' must not be empty"));
                }
                if raw_val == "."
                    || raw_val.contains("..")
                    || raw_val.contains('/')
                    || raw_val.contains('\\')
                    || raw_val.contains('%')
                    || raw_val.contains('?')
                    || raw_val.contains('#')
                    || raw_val.chars().any(|c| c.is_control())
                {
                    return Err(format!(
                        "Path parameter '{param_name}' contains forbidden traversal, separator, delimiter, or control characters"
                    ));
                }

                rendered_path.push_str(&percent_encode_rfc3986(&raw_val));
                used_path_params.insert(param_name.to_string());
                rest = &after_open[close_rel + 1..];
            }
            (None, None) => {
                rendered_path.push_str(rest);
                break;
            }
        }
    }

    // 2. Append optional `query_params` with RFC 3986 percent-encoding.
    let mut used_query_params: HashSet<String> = HashSet::new();
    let mut has_query = rendered_path.contains('?');
    for param_name in &spec.query_params {
        if param_name.is_empty()
            || param_name
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(format!(
                "Invalid query parameter name '{param_name}' in VirtualHttpToolSpec"
            ));
        }
        used_query_params.insert(param_name.clone());

        let Some(raw_json_val) = args_map.get(param_name) else {
            continue;
        };
        if raw_json_val.is_null() {
            continue;
        }
        let val_str = json_scalar_to_string(raw_json_val, param_name)?;
        if val_str.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(format!(
                "Query parameter '{param_name}' contains forbidden CR/LF/NUL characters"
            ));
        }
        rendered_path.push(if has_query {
            '&'
        } else {
            has_query = true;
            '?'
        });
        rendered_path.push_str(&percent_encode_rfc3986(param_name));
        rendered_path.push('=');
        rendered_path.push_str(&percent_encode_rfc3986(&val_str));
    }

    // 3. Build headers & body according to `body_mode`.
    let mut headers = spec.headers.clone();
    let body = match spec.body_mode {
        VirtualHttpBodyMode::None => String::new(),
        VirtualHttpBodyMode::Json => {
            if !headers
                .iter()
                .any(|(k, _)| k.trim().eq_ignore_ascii_case("content-type"))
            {
                headers.push(("Content-Type".to_string(), "application/json".to_string()));
            }
            if !used_path_params.contains("body")
                && !used_query_params.contains("body")
                && let Some(explicit_body) = args_map.get("body")
            {
                serde_json::to_string(explicit_body)
                    .map_err(|e| format!("Failed to serialize explicit JSON body: {e}"))?
            } else {
                let mut remaining = serde_json::Map::new();
                for (k, v) in args_map {
                    if !used_path_params.contains(k) && !used_query_params.contains(k) {
                        remaining.insert(k.clone(), v.clone());
                    }
                }
                serde_json::to_string(&Value::Object(remaining))
                    .map_err(|e| format!("Failed to serialize JSON body: {e}"))?
            }
        }
    };

    // 4. Strictly validate final (port, method, path) and headers via policy.
    let _validated_url = validate_loopback_http_request(port, &method, &rendered_path)?;
    for (k, v) in &headers {
        validate_http_header(k, v)?;
    }

    Ok(HttpTestRequest {
        port,
        method,
        path: rendered_path,
        headers,
        body,
        timeout_ms: DEFAULT_HTTP_TIMEOUT_MS,
    })
}

// ============================================================================
// MCP Probe (`Stdio` & `LoopbackHttp`)
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolSummary {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpProbeResult {
    pub server_name: String,
    pub server_version: String,
    pub protocol_version: String,
    pub latency_ms: u64,
    pub tools: Vec<McpToolSummary>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolCallResult {
    pub latency_ms: u64,
    pub is_error: bool,
    pub raw_json: String,
}

struct ProbeChildGuard {
    child: Child,
    pgid: i32,
}

impl Drop for ProbeChildGuard {
    fn drop(&mut self) {
        let self_pid = std::process::id() as i32;
        if self.pgid > 1 && self.pgid != self_pid {
            unsafe {
                libc::kill(-self.pgid, libc::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_millis(200);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            unsafe {
                libc::kill(-self.pgid, libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn jsonrpc_id_matches(val: &Value, expected: u64) -> bool {
    match val.get("id") {
        Some(Value::Number(n)) => n.as_u64() == Some(expected),
        Some(Value::String(s)) => s.parse::<u64>().ok() == Some(expected),
        _ => false,
    }
}

fn parse_initialize_meta(resp: &Value) -> Result<(String, String, String), String> {
    if let Some(err) = resp.get("error") {
        return Err(format!("MCP initialize failed: {err}"));
    }
    let result = resp
        .get("result")
        .ok_or_else(|| "MCP initialize response missing 'result'".to_string())?;
    let server_name = result
        .pointer("/serverInfo/name")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let server_version = result
        .pointer("/serverInfo/version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let protocol_version = result
        .get("protocolVersion")
        .and_then(|v| v.as_str())
        .unwrap_or(MCP_PROTOCOL_VERSION)
        .to_string();
    Ok((server_name, server_version, protocol_version))
}

fn parse_tools_list_response(resp: &Value) -> Result<Vec<McpToolSummary>, String> {
    if let Some(err) = resp.get("error") {
        return Err(format!("MCP tools/list failed: {err}"));
    }
    let tools_arr = resp
        .pointer("/result/tools")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "MCP tools/list response missing 'result.tools' array".to_string())?;
    let mut tools = Vec::with_capacity(tools_arr.len());
    for item in tools_arr {
        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let input_schema = item
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({}));
        tools.push(McpToolSummary {
            name: name.to_string(),
            description,
            input_schema,
        });
    }
    Ok(tools)
}

fn parse_tool_call_response(resp: &Value, latency_ms: u64) -> McpToolCallResult {
    let is_error = resp.get("error").is_some()
        || resp
            .pointer("/result/isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    let raw_json = serde_json::to_string_pretty(resp).unwrap_or_else(|_| resp.to_string());
    McpToolCallResult {
        latency_ms,
        is_error,
        raw_json,
    }
}

fn stdio_read_jsonrpc_response(
    rx: &mpsc::Receiver<Result<String, String>>,
    expected_id: u64,
    deadline: Instant,
    stderr_rx: &mpsc::Receiver<String>,
) -> Result<Value, String> {
    loop {
        let now = Instant::now();
        if now >= deadline {
            let stderr_hint = collect_stderr_snippet(stderr_rx);
            return Err(format!(
                "MCP stdio probe timed out waiting for JSON-RPC id={expected_id}{stderr_hint}"
            ));
        }
        let wait = deadline.saturating_duration_since(now);
        match rx.recv_timeout(wait) {
            Ok(Ok(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                    if jsonrpc_id_matches(&val, expected_id) {
                        return Ok(val);
                    }
                }
            }
            Ok(Err(err)) => {
                let stderr_hint = collect_stderr_snippet(stderr_rx);
                return Err(format!("MCP stdio server closed ({err}){stderr_hint}"));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let stderr_hint = collect_stderr_snippet(stderr_rx);
                return Err(format!(
                    "MCP stdio probe timed out waiting for JSON-RPC id={expected_id}{stderr_hint}"
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let stderr_hint = collect_stderr_snippet(stderr_rx);
                return Err(format!(
                    "MCP stdio server exited before responding to id={expected_id}{stderr_hint}"
                ));
            }
        }
    }
}

fn collect_stderr_snippet(stderr_rx: &mpsc::Receiver<String>) -> String {
    let mut lines = Vec::new();
    while let Ok(line) = stderr_rx.try_recv() {
        if !line.trim().is_empty() {
            lines.push(line);
        }
        if lines.len() >= 6 {
            break;
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        let joined = lines.join(" | ");
        let clipped: String = joined.chars().take(400).collect();
        format!(" [stderr: {clipped}]")
    }
}

fn run_stdio_mcp_session(
    job: &JobDef,
    timeout_ms: u64,
    second_request: Value,
) -> Result<((String, String, String), Value, u64), String> {
    let started = Instant::now();
    let timeout = Duration::from_millis(if timeout_ms == 0 {
        DEFAULT_HTTP_TIMEOUT_MS
    } else {
        timeout_ms.clamp(100, 30_000)
    });
    let deadline = started + timeout;

    let mut cmd = build_job_command(job, &[])?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn MCP stdio job '{}': {e}", job.title))?;
    let pgid = child.id() as i32;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Failed to attach stdin to MCP probe child".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to attach stdout to MCP probe child".to_string())?;
    let stderr = child.stderr.take();

    let _guard = ProbeChildGuard { child, pgid };

    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = tx.send(Err("EOF".to_string()));
                    break;
                }
                Ok(_) => {
                    if tx.send(Ok(line)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    break;
                }
            }
        }
    });

    let (stderr_tx, stderr_rx) = mpsc::channel::<String>();
    if let Some(err_stream) = stderr {
        thread::spawn(move || {
            let reader = BufReader::new(err_stream);
            for line in reader.lines().take(32).flatten() {
                if stderr_tx.send(line).is_err() {
                    break;
                }
            }
        });
    }

    // 1. initialize (id: 1)
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "tachyon-hub",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    });
    writeln!(stdin, "{init_req}")
        .and_then(|_| stdin.flush())
        .map_err(|e| format!("Failed writing MCP initialize: {e}"))?;

    let init_resp = stdio_read_jsonrpc_response(&rx, 1, deadline, &stderr_rx)?;
    let meta = parse_initialize_meta(&init_resp)?;

    // 2. notifications/initialized
    let notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized",
        "params": {}
    });
    writeln!(stdin, "{notif}")
        .and_then(|_| stdin.flush())
        .map_err(|e| format!("Failed writing MCP notifications/initialized: {e}"))?;

    // 3. tools/list or tools/call (id: 2)
    writeln!(stdin, "{second_request}")
        .and_then(|_| stdin.flush())
        .map_err(|e| format!("Failed writing MCP request: {e}"))?;

    let second_resp = stdio_read_jsonrpc_response(&rx, 2, deadline, &stderr_rx)?;
    drop(stdin);

    Ok((meta, second_resp, started.elapsed().as_millis() as u64))
}

fn extract_jsonrpc_from_http(resp: &HttpTestResponse, expected_id: u64) -> Result<Value, String> {
    if !(200..300).contains(&resp.status_code) {
        let snippet: String = resp.body.chars().take(240).collect();
        return Err(format!(
            "MCP HTTP server returned {} {}: {}",
            resp.status_code, resp.status_text, snippet
        ));
    }

    let is_sse = header_value_ci(&resp.headers, "content-type")
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"))
        || resp
            .body
            .lines()
            .any(|l| l.trim_start().starts_with("data:"));

    if is_sse {
        let mut last_json: Option<Value> = None;
        let mut event_data_lines: Vec<&str> = Vec::new();

        let flush_event = |lines: &mut Vec<&str>, last: &mut Option<Value>| -> Option<Value> {
            if lines.is_empty() {
                return None;
            }
            let payload = lines.join("\n");
            lines.clear();
            let parsed = serde_json::from_str::<Value>(payload.trim()).ok()?;
            if jsonrpc_id_matches(&parsed, expected_id) {
                return Some(parsed);
            }
            *last = Some(parsed);
            None
        };

        for line in resp.body.lines() {
            let trimmed_end = line.trim_end_matches('\r');
            if trimmed_end.is_empty() {
                if let Some(matched) = flush_event(&mut event_data_lines, &mut last_json) {
                    return Ok(matched);
                }
            } else if let Some(rest) = trimmed_end.strip_prefix("data:") {
                event_data_lines.push(rest.trim_start());
            }
        }
        if let Some(matched) = flush_event(&mut event_data_lines, &mut last_json) {
            return Ok(matched);
        }
        if let Some(v) = last_json {
            return Ok(v);
        }
        return Err("MCP HTTP SSE stream contained no JSON-RPC payload".to_string());
    }

    serde_json::from_str::<Value>(resp.body.trim())
        .map_err(|e| format!("Invalid JSON-RPC response from MCP HTTP server: {e}"))
}

fn run_http_mcp_session(
    job: &JobDef,
    timeout_ms: u64,
    second_request: Value,
) -> Result<((String, String, String), Value, u64), String> {
    let port = job
        .port
        .ok_or_else(|| format!("MCP LoopbackHttp job '{}' requires a port", job.title))?;
    let endpoint_path = job.effective_mcp_endpoint_path().to_string();
    let per_call_timeout = if timeout_ms == 0 {
        DEFAULT_HTTP_TIMEOUT_MS
    } else {
        timeout_ms.clamp(100, 30_000)
    };
    let started = Instant::now();

    let base_headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        (
            "Accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
    ];

    // 1. initialize (id: 1)
    let init_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "tachyon-hub",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    })
    .to_string();

    let init_http = send_loopback_http_inner(
        &HttpTestRequest {
            port,
            method: "POST".to_string(),
            path: endpoint_path.clone(),
            headers: base_headers.clone(),
            body: init_body,
            timeout_ms: per_call_timeout,
        },
        false,
    )?;

    let session_id = header_value_ci(&init_http.headers, "mcp-session-id").map(|s| s.to_string());
    let init_json = extract_jsonrpc_from_http(&init_http, 1)?;
    let meta = parse_initialize_meta(&init_json)?;

    let mut session_headers = base_headers;
    if let Some(sid) = session_id {
        session_headers.push(("Mcp-Session-Id".to_string(), sid));
    }
    session_headers.push(("MCP-Protocol-Version".to_string(), meta.2.clone()));

    // 2. notifications/initialized (best-effort; servers may return 202/204 with empty body)
    let notif_body = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized",
        "params": {}
    })
    .to_string();
    let _ = send_loopback_http_inner(
        &HttpTestRequest {
            port,
            method: "POST".to_string(),
            path: endpoint_path.clone(),
            headers: session_headers.clone(),
            body: notif_body,
            timeout_ms: per_call_timeout,
        },
        false,
    );

    // 3. tools/list or tools/call (id: 2)
    let second_http = send_loopback_http_inner(
        &HttpTestRequest {
            port,
            method: "POST".to_string(),
            path: endpoint_path,
            headers: session_headers,
            body: second_request.to_string(),
            timeout_ms: per_call_timeout,
        },
        false,
    )?;
    let second_json = extract_jsonrpc_from_http(&second_http, 2)?;

    Ok((meta, second_json, started.elapsed().as_millis() as u64))
}

#[allow(dead_code)]
pub fn probe_mcp_list_tools(job: &JobDef, timeout_ms: u64) -> Result<McpProbeResult, String> {
    let list_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });

    let ((server_name, server_version, protocol_version), resp, latency_ms) =
        match job.effective_mcp_transport() {
            McpTransport::Stdio => run_stdio_mcp_session(job, timeout_ms, list_req)?,
            McpTransport::LoopbackHttp => run_http_mcp_session(job, timeout_ms, list_req)?,
        };

    let tools = parse_tools_list_response(&resp)?;
    Ok(McpProbeResult {
        server_name,
        server_version,
        protocol_version,
        latency_ms,
        tools,
    })
}

#[allow(dead_code)]
pub fn probe_mcp_call_tool(
    job: &JobDef,
    tool_name: &str,
    arguments: Value,
    timeout_ms: u64,
) -> Result<McpToolCallResult, String> {
    if tool_name.trim().is_empty() {
        return Err("MCP tool name must not be empty".to_string());
    }
    let call_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": tool_name,
            "arguments": arguments
        }
    });

    let (_, resp, latency_ms) = match job.effective_mcp_transport() {
        McpTransport::Stdio => run_stdio_mcp_session(job, timeout_ms, call_req)?,
        McpTransport::LoopbackHttp => run_http_mcp_session(job, timeout_ms, call_req)?,
    };

    Ok(parse_tool_call_response(&resp, latency_ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobKind;
    use std::fs;
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "feather_hub_probe_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read_full_http_request(sock: &mut TcpStream) -> String {
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut body_start: Option<usize> = None;
        let mut content_len: usize = 0;

        loop {
            let n = sock.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if body_start.is_none() {
                if let Some((hdr_end, b_start)) = find_header_end(&raw) {
                    body_start = Some(b_start);
                    let hdrs = String::from_utf8_lossy(&raw[..hdr_end]);
                    for line in hdrs.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
            }
            if let Some(b_start) = body_start {
                if raw.len() >= b_start + content_len {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&raw).to_string()
    }

    #[test]
    fn loopback_http_handles_get_post_json_pretty_print_and_chunked_encoding() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            for _ in 0..4 {
                let (mut sock, _) = listener.accept().unwrap();
                let req_str = read_full_http_request(&mut sock);
                let first_line = req_str.lines().next().unwrap_or("");

                if first_line.starts_with("GET /health ") {
                    let body = r#"{"ok":true,"service":"demo"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    sock.write_all(resp.as_bytes()).unwrap();
                } else if first_line.starts_with("POST /echo ") {
                    let body_in = req_str.split("\r\n\r\n").nth(1).unwrap_or("");
                    let body = format!(r#"{{"received":{}}}"#, body_in);
                    let resp = format!(
                        "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    sock.write_all(resp.as_bytes()).unwrap();
                } else if first_line.starts_with("GET /chunked ") {
                    let resp = concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: application/json\r\n",
                        "Transfer-Encoding: chunked\r\n",
                        "Connection: close\r\n",
                        "\r\n",
                        "b\r\n{\"chunked\":\r\n",
                        "5\r\ntrue}\r\n",
                        "0\r\n\r\n"
                    );
                    sock.write_all(resp.as_bytes()).unwrap();
                } else if first_line.starts_with("GET /huge ") {
                    let huge = "A".repeat(MAX_HTTP_RESPONSE_BODY_BYTES + 2048);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        huge.len(),
                        huge
                    );
                    let _ = sock.write_all(resp.as_bytes());
                }
            }
        });

        // 1. quick_health_check + JSON pretty-printing
        let health = quick_health_check(port, "/health").expect("GET /health");
        assert_eq!(health.status_code, 200);
        assert_eq!(health.status_text, "OK");
        assert!(!health.truncated);
        assert!(health.body.contains('\n'), "expected pretty JSON: {}", health.body);
        assert!(health.body.contains("\"service\": \"demo\""));

        // 2. POST with JSON body + custom header
        let post = send_loopback_http(&HttpTestRequest {
            port,
            method: "POST".to_string(),
            path: "/echo".to_string(),
            headers: vec![("X-Custom".to_string(), "1".to_string())],
            body: r#"{"hello":"world"}"#.to_string(),
            timeout_ms: 3_000,
        })
        .expect("POST /echo");
        assert_eq!(post.status_code, 201);
        assert!(post.body.contains("\"hello\": \"world\""));

        // 3. Chunked response decoding + JSON pretty-printing
        let chunked = send_loopback_http(&HttpTestRequest {
            port,
            method: "GET".to_string(),
            path: "/chunked".to_string(),
            headers: Vec::new(),
            body: String::new(),
            timeout_ms: 3_000,
        })
        .expect("GET /chunked");
        assert_eq!(chunked.status_code, 200);
        assert!(chunked.body.contains("\"chunked\": true"));

        // 4. Hard body cap enforces truncation cleanly
        let huge = send_loopback_http(&HttpTestRequest {
            port,
            method: "GET".to_string(),
            path: "/huge".to_string(),
            headers: Vec::new(),
            body: String::new(),
            timeout_ms: 3_000,
        })
        .expect("GET /huge");
        assert_eq!(huge.status_code, 200);
        assert!(huge.truncated);
        assert_eq!(huge.body.len(), MAX_HTTP_RESPONSE_BODY_BYTES);

        server.join().unwrap();
    }

    #[test]
    fn loopback_http_rejects_invalid_port_method_path_and_crlf_headers() {
        assert!(send_loopback_http(&HttpTestRequest {
            port: 0,
            method: "GET".to_string(),
            path: "/".to_string(),
            headers: Vec::new(),
            body: String::new(),
            timeout_ms: 1_000,
        })
        .is_err());

        assert!(send_loopback_http(&HttpTestRequest {
            port: 8080,
            method: "GET".to_string(),
            path: "/bad\r\nHost: evil.com".to_string(),
            headers: Vec::new(),
            body: String::new(),
            timeout_ms: 1_000,
        })
        .is_err());

        assert!(send_loopback_http(&HttpTestRequest {
            port: 8080,
            method: "GET".to_string(),
            path: "/ok".to_string(),
            headers: vec![("X-Test".to_string(), "val\r\nEvil: 1".to_string())],
            body: String::new(),
            timeout_ms: 1_000,
        })
        .is_err());
    }

    #[test]
    fn mcp_stdio_probe_lists_and_calls_tools_via_mock_shell_server() {
        let dir = unique_tmp_dir("mcp_stdio");
        let script = dir.join("mock_mcp.sh");
        fs::write(
            &script,
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"mock-stdio-mcp","version":"1.2.3"}}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo_tool","description":"Echoes text","inputSchema":{"type":"object","properties":{"msg":{"type":"string"}}}}]}}'
      ;;
    *'"method":"tools/call"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"isError":false,"content":[{"type":"text","text":"echo-ok"}]}}'
      ;;
  esac
done
"#,
        )
        .unwrap();

        let mut job = JobDef::new_default(
            JobKind::Mcp,
            "mock-mcp".to_string(),
            "Mock Stdio MCP".to_string(),
        );
        job.command = format!("/bin/sh '{}'", script.display());
        job.mcp_transport = Some(McpTransport::Stdio);

        let listed = probe_mcp_list_tools(&job, 4_000).expect("stdio tools/list");
        assert_eq!(listed.server_name, "mock-stdio-mcp");
        assert_eq!(listed.server_version, "1.2.3");
        assert_eq!(listed.protocol_version, "2025-03-26");
        assert_eq!(listed.tools.len(), 1);
        assert_eq!(listed.tools[0].name, "echo_tool");
        assert_eq!(listed.tools[0].description, "Echoes text");

        let called = probe_mcp_call_tool(&job, "echo_tool", json!({"msg": "hi"}), 4_000)
            .expect("stdio tools/call");
        assert!(!called.is_error);
        assert!(called.raw_json.contains("echo-ok"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_loopback_http_probe_supports_sse_and_session_header() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            for _ in 0..6 {
                let (mut sock, _) = listener.accept().unwrap();
                let req = read_full_http_request(&mut sock);
                if req.contains("\"initialize\"") {
                    let body = concat!(
                        "event: message\n",
                        "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-03-26\",\"serverInfo\":{\"name\":\"http-mcp\",\"version\":\"0.9.0\"}}}\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nMcp-Session-Id: sess-42\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    sock.write_all(resp.as_bytes()).unwrap();
                } else if req.contains("notifications/initialized") {
                    let resp = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    sock.write_all(resp.as_bytes()).unwrap();
                } else if req.contains("\"tools/list\"") {
                    assert!(
                        req.to_ascii_lowercase().contains("mcp-session-id: sess-42"),
                        "expected session header in tools/list request: {req}"
                    );
                    let body = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"ping","description":"Ping local server","inputSchema":{"type":"object"}}]}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    sock.write_all(resp.as_bytes()).unwrap();
                } else if req.contains("\"tools/call\"") {
                    assert!(
                        req.to_ascii_lowercase().contains("mcp-session-id: sess-42"),
                        "expected session header in tools/call request: {req}"
                    );
                    let body = r#"{"jsonrpc":"2.0","id":2,"result":{"isError":false,"content":[{"type":"text","text":"pong"}]}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    sock.write_all(resp.as_bytes()).unwrap();
                }
            }
        });

        let mut job = JobDef::new_default(
            JobKind::Mcp,
            "http-mcp".to_string(),
            "Local HTTP MCP".to_string(),
        );
        job.mcp_transport = Some(McpTransport::LoopbackHttp);
        job.port = Some(port);
        job.mcp_endpoint_path = Some("/mcp".to_string());

        let res = probe_mcp_list_tools(&job, 4_000).expect("http mcp tools/list");
        assert_eq!(res.server_name, "http-mcp");
        assert_eq!(res.server_version, "0.9.0");
        assert_eq!(res.tools.len(), 1);
        assert_eq!(res.tools[0].name, "ping");

        let call = probe_mcp_call_tool(&job, "ping", json!({}), 4_000).expect("http mcp tools/call");
        assert!(!call.is_error);
        assert!(call.raw_json.contains("pong"));

        server.join().unwrap();
    }

    #[test]
    fn build_virtual_http_request_renders_path_query_and_json_body_cleanly() {
        let spec = VirtualHttpToolSpec {
            name: "update_user".to_string(),
            description: "Update user profile".to_string(),
            method: "patch".to_string(),
            path_template: "/api/v1/users/{id}/roles/{role}".to_string(),
            query_params: vec!["include_meta".to_string(), "filter".to_string()],
            body_mode: VirtualHttpBodyMode::Json,
            headers: vec![("X-App".to_string(), "feather".to_string())],
            input_schema: json!({}),
            output_schema: None,
            annotations: None,
        };

        let req = build_virtual_http_request(
            8080,
            &spec,
            &json!({
                "id": 42,
                "role": "team lead",
                "include_meta": true,
                "filter": "a&b=c",
                "display_name": "Alice",
                "active": true
            }),
        )
        .expect("valid templated virtual HTTP request");

        assert_eq!(req.port, 8080);
        assert_eq!(req.method, "PATCH");
        assert_eq!(
            req.path,
            "/api/v1/users/42/roles/team%20lead?include_meta=true&filter=a%26b%3Dc"
        );
        assert!(req
            .headers
            .contains(&("X-App".to_string(), "feather".to_string())));
        assert!(req
            .headers
            .contains(&("Content-Type".to_string(), "application/json".to_string())));

        let body_val: Value = serde_json::from_str(&req.body).expect("JSON body");
        assert_eq!(body_val, json!({"display_name": "Alice", "active": true}));

        // Explicit `args["body"]` takes precedence and custom Content-Type is preserved
        let custom_ct_spec = VirtualHttpToolSpec {
            name: "raw_post".to_string(),
            description: String::new(),
            method: "POST".to_string(),
            path_template: "/api/items/{id}".to_string(),
            query_params: vec!["dry_run".to_string()],
            body_mode: VirtualHttpBodyMode::Json,
            headers: vec![(
                "Content-Type".to_string(),
                "application/merge-patch+json".to_string(),
            )],
            input_schema: json!({}),
            output_schema: None,
            annotations: None,
        };
        let req2 = build_virtual_http_request(
            3000,
            &custom_ct_spec,
            &json!({
                "id": "item-1.0_beta~a",
                "body": {"nested": [1, 2, 3]}
            }),
        )
        .expect("explicit body request");
        assert_eq!(req2.path, "/api/items/item-1.0_beta~a");
        assert_eq!(req2.body, r#"{"nested":[1,2,3]}"#);
        let ct_count = req2
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .count();
        assert_eq!(ct_count, 1);
        assert_eq!(req2.headers[0].1, "application/merge-patch+json");

        // VirtualHttpBodyMode::None produces empty body and does not add Content-Type
        let get_spec = VirtualHttpToolSpec {
            name: "get_user".to_string(),
            description: String::new(),
            method: "GET".to_string(),
            path_template: "/api/users/{id}?format=v2".to_string(),
            query_params: vec!["expand".to_string()],
            body_mode: VirtualHttpBodyMode::None,
            headers: Vec::new(),
            input_schema: json!({}),
            output_schema: None,
            annotations: None,
        };
        let req3 = build_virtual_http_request(
            9000,
            &get_spec,
            &json!({"id": "u1", "expand": "groups", "ignored": "x"}),
        )
        .expect("GET request with static query");
        assert_eq!(req3.path, "/api/users/u1?format=v2&expand=groups");
        assert!(req3.body.is_empty());
        assert!(req3.headers.is_empty());
    }

    #[test]
    fn build_virtual_http_request_rejects_traversal_injection_and_missing_params() {
        let base_spec = VirtualHttpToolSpec {
            name: "get_user".to_string(),
            description: String::new(),
            method: "GET".to_string(),
            path_template: "/api/users/{id}".to_string(),
            query_params: vec!["q".to_string()],
            body_mode: VirtualHttpBodyMode::None,
            headers: Vec::new(),
            input_schema: json!({}),
            output_schema: None,
            annotations: None,
        };

        // Missing required path param
        assert!(build_virtual_http_request(8080, &base_spec, &json!({})).is_err());
        assert!(build_virtual_http_request(8080, &base_spec, &Value::Null).is_err());
        // Non-scalar path param
        assert!(build_virtual_http_request(8080, &base_spec, &json!({"id": ["1"]})).is_err());
        assert!(build_virtual_http_request(8080, &base_spec, &json!({"id": {"a": 1}})).is_err());
        // Empty path param
        assert!(build_virtual_http_request(8080, &base_spec, &json!({"id": ""})).is_err());

        // Path traversal, slash, backslash, percent, query, fragment, and control char injections
        for bad_id in [
            "../admin",
            "..",
            ".",
            "1/delete",
            "1\\delete",
            "%2e%2e",
            "1?admin=true",
            "1#frag",
            "1\r\nHost: evil.com",
            "1\nEvil: 1",
            "1\0",
        ] {
            assert!(
                build_virtual_http_request(8080, &base_spec, &json!({"id": bad_id})).is_err(),
                "expected malicious path param '{bad_id}' to be rejected"
            );
        }

        // CRLF in query param rejected
        assert!(build_virtual_http_request(
            8080,
            &base_spec,
            &json!({"id": "42", "q": "ok\r\nX-Injected: 1"})
        )
        .is_err());

        // Invalid port (0)
        assert!(build_virtual_http_request(0, &base_spec, &json!({"id": "42"})).is_err());

        // Malicious path_template (scheme, relative path, CRLF, whitespace, traversal)
        for bad_tpl in [
            "http://evil.com/api/{id}",
            "api/users/{id}",
            "/api/{id}\r\nHost: evil.com",
            "/api/users {id}",
            "/api/../admin/{id}",
            "/api/users/{id",
            "/api/users/id}",
            "/api/users/{}",
        ] {
            let mut bad_spec = base_spec.clone();
            bad_spec.path_template = bad_tpl.to_string();
            assert!(
                build_virtual_http_request(8080, &bad_spec, &json!({"id": "42"})).is_err(),
                "expected invalid path_template '{bad_tpl}' to be rejected"
            );
        }

        // CRLF header injection rejected
        let mut crlf_hdr = base_spec.clone();
        crlf_hdr.headers = vec![("X-Custom".to_string(), "ok\r\nEvil: 1".to_string())];
        assert!(build_virtual_http_request(8080, &crlf_hdr, &json!({"id": "42"})).is_err());

        let mut bad_hdr_name = base_spec.clone();
        bad_hdr_name.headers = vec![("X-Bad\r\nName".to_string(), "ok".to_string())];
        assert!(build_virtual_http_request(8080, &bad_hdr_name, &json!({"id": "42"})).is_err());
    }
}
