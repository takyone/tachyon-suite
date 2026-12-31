//! Pure validation guards for loopback-only local endpoints, safe URLs,
//! RFC 7230/9110 HTTP headers, and virtual path segments.

/// Maximum accepted URL length in bytes.
pub const MAX_URL_BYTES: usize = 2048;

/// Schemes strictly blocked by `validate_safe_url` before invoking `/usr/bin/open`.
pub const BLOCKED_URL_SCHEMES: &[&str] = &[
    "file",
    "javascript",
    "data",
    "vbscript",
    "smb",
    "cifs",
    "afp",
    "nfs",
    "webdav",
    "webdavs",
    "ftp",
    "ftps",
    "sftp",
    "applescript",
    "scripteditor",
    "automator",
    "shortcuts",
    "x-man-page",
    "ssh",
    "telnet",
    "vnc",
    "rdp",
    "shell",
    "sh",
    "bash",
    "zsh",
    "osascript",
    "itms-services",
    "blob",
    "about",
];

fn validate_port(port_str: &str) -> Result<(), &'static str> {
    if port_str.is_empty()
        || port_str.len() > 5
        || port_str.starts_with('0')
        || !port_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("Invalid loopback port");
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "Loopback port is out of u16 range")?;
    if port == 0 {
        return Err("Loopback port must be >= 1");
    }
    Ok(())
}

/// Strictly validates that a local HTTP endpoint targets ONLY loopback HTTP:
/// - `http://127.0.0.1[:port][/...]`
/// - `http://[::1][:port][/...]`
/// - `http://localhost[:port][/...]`
///
/// Rejects `https://`, remote hosts, userinfo (`@`), backslashes, whitespace,
/// CR/LF, control characters, invalid ports, and authority spoofing such as
/// `http://127.0.0.1.evil.example` or `http://localhost@evil.example`.
pub fn validate_loopback_endpoint(url: &str) -> Result<(), &'static str> {
    if url.is_empty() {
        return Err("Loopback endpoint must not be empty");
    }
    if url.len() > MAX_URL_BYTES {
        return Err("Loopback endpoint exceeds maximum length");
    }
    if url != url.trim() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Loopback endpoint contains forbidden whitespace or control characters");
    }
    if url.contains('\\') {
        return Err("Loopback endpoint must not contain backslashes");
    }

    let Some(after_scheme) = url.strip_prefix("http://") else {
        return Err("Loopback endpoint must use plain 'http://' scheme");
    };
    if after_scheme.is_empty() {
        return Err("Loopback endpoint is missing a host");
    }

    let (authority, rest) = match after_scheme.find(['/', '?', '#']) {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, ""),
    };

    if !rest.is_empty() && !rest.starts_with('/') {
        return Err("Loopback endpoint authority must be followed by '/' if a path is present");
    }
    if authority.is_empty() {
        return Err("Loopback endpoint is missing an authority");
    }
    if authority.contains('@') {
        return Err("Loopback endpoint must not contain userinfo ('@')");
    }

    if let Some(after_v6) = authority.strip_prefix("[::1]") {
        if !after_v6.is_empty() {
            let Some(port_str) = after_v6.strip_prefix(':') else {
                return Err("Invalid IPv6 loopback authority");
            };
            validate_port(port_str)?;
        }
        return Ok(());
    }

    let (host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };

    if host != "127.0.0.1" && !host.eq_ignore_ascii_case("localhost") {
        return Err("Refusing non-loopback endpoint host");
    }

    if let Some(port_str) = port_opt {
        validate_port(port_str)?;
    }

    Ok(())
}

/// Validates a URL before passing it to macOS `/usr/bin/open` (never through a shell).
///
/// Permits `http://`, `https://`, `x-apple.systempreferences:`, and safe custom
/// app deep-link schemes matching `[a-z][a-z0-9+.-]*`, while rejecting
/// `javascript:`, `file://`, all schemes in `BLOCKED_URL_SCHEMES`, whitespace
/// padding, and any control characters.
pub fn validate_safe_url(url: &str) -> Result<(), &'static str> {
    if url.is_empty() {
        return Err("URL must not be empty");
    }
    if url.len() > MAX_URL_BYTES {
        return Err("URL exceeds maximum length");
    }
    if url != url.trim() {
        return Err("URL must not contain leading or trailing whitespace");
    }
    if url.chars().any(|c| c.is_control()) {
        return Err("URL contains forbidden control characters");
    }

    let Some((scheme, rest)) = url.split_once(':') else {
        return Err("URL is missing a scheme");
    };
    if scheme.is_empty() || scheme.len() > 64 {
        return Err("URL scheme is empty or too long");
    }

    let scheme_lc = scheme.to_ascii_lowercase();
    let mut chars = scheme_lc.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    let rest_ok = chars
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '.' | '-'));
    if !first_ok || !rest_ok {
        return Err("Invalid URL scheme syntax");
    }

    if BLOCKED_URL_SCHEMES.contains(&scheme_lc.as_str()) {
        return Err("Blocked URL scheme");
    }

    if rest.is_empty() {
        return Err("URL target after scheme is empty");
    }

    if matches!(scheme_lc.as_str(), "http" | "https") {
        let Some(after_slashes) = rest.strip_prefix("//") else {
            return Err("HTTP(S) URL must start with 'http://' or 'https://'");
        };
        let authority = after_slashes.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() || authority.chars().any(|c| c.is_whitespace()) {
            return Err("HTTP(S) URL is missing a valid host");
        }
    }

    Ok(())
}

/// Validates an HTTP header `(name, value)` pair against CRLF / header injection.
///
/// - `name` must be 1..=256 bytes consisting exclusively of RFC 7230/9110 token
///   characters (`tchar`).
/// - `value` must be <= 8192 bytes and contain zero CR (`\r`), LF (`\n`), NUL
///   (`\0`), or disallowed ASCII control characters.
pub fn validate_http_header(name: &str, value: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.len() > 256 {
        return Err("HTTP header name must be 1..=256 bytes");
    }
    let valid_token = name.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    });
    if !valid_token {
        return Err("HTTP header name contains invalid RFC 7230 token characters");
    }
    if value.len() > 8192 {
        return Err("HTTP header value exceeds 8192 bytes");
    }
    if value
        .bytes()
        .any(|b| b == b'\r' || b == b'\n' || b == 0 || (b < 0x20 && b != b'\t') || b == 0x7F)
    {
        return Err("HTTP header value contains forbidden control characters");
    }
    Ok(())
}

/// Validates a single virtual path segment (for local provider IDs, gateway
/// route segments, or virtual service path interpolation).
///
/// Rejects empty strings, segments > 255 bytes, `"."`, `".."`, `'/'`, `'\\'`,
/// `'%'`, `'?'`, `'#'`, and any control characters.
pub fn validate_virtual_path_segment(seg: &str) -> Result<(), &'static str> {
    if seg.is_empty() {
        return Err("Path segment must not be empty");
    }
    if seg.len() > 255 {
        return Err("Path segment exceeds maximum length");
    }
    if seg == "." || seg == ".." {
        return Err("Path segment must not be '.' or '..'");
    }
    if seg
        .chars()
        .any(|c| matches!(c, '/' | '\\' | '%' | '?' | '#') || c.is_control())
    {
        return Err("Path segment contains forbidden path or control characters");
    }
    Ok(())
}

/// Validates a loopback HTTP probe request (`port`, `method`, `path`) and
/// returns the normalized loopback URL when valid.
pub fn validate_loopback_http_request(
    port: u16,
    method: &str,
    path: &str,
) -> Result<String, &'static str> {
    if port == 0 {
        return Err("Loopback HTTP port must be >= 1");
    }
    if !matches!(
        method,
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
    ) {
        return Err("Unsupported or invalid HTTP method");
    }
    if path.is_empty() || !path.starts_with('/') {
        return Err("Loopback HTTP path must start with '/'");
    }
    if path.chars().any(|c| c.is_control() || c.is_whitespace()) || path.contains('\\') {
        return Err("Loopback HTTP path contains forbidden characters");
    }

    let url = format!("http://127.0.0.1:{port}{path}");
    validate_loopback_endpoint(&url)?;
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_endpoint_allows_only_local_http() {
        assert!(validate_loopback_endpoint("http://127.0.0.1").is_ok());
        assert!(validate_loopback_endpoint("http://127.0.0.1:11434/api/embed").is_ok());
        assert!(validate_loopback_endpoint("http://localhost:8080/health").is_ok());
        assert!(validate_loopback_endpoint("http://[::1]:9000/v1").is_ok());
        assert!(validate_loopback_endpoint("http://[::1]").is_ok());

        // Reject remote hosts, https, userinfo spoofing, whitespace, CRLF, bad ports
        assert!(validate_loopback_endpoint("https://127.0.0.1:8080").is_err());
        assert!(validate_loopback_endpoint("http://example.com").is_err());
        assert!(validate_loopback_endpoint("http://127.0.0.1.evil.example/api").is_err());
        assert!(validate_loopback_endpoint("http://localhost@evil.example/api").is_err());
        assert!(validate_loopback_endpoint("http://127.0.0.1:0/api").is_err());
        assert!(validate_loopback_endpoint("http://127.0.0.1:99999/api").is_err());
        assert!(validate_loopback_endpoint("http://127.0.0.1:8080/a\r\nX-Inject: 1").is_err());
        assert!(validate_loopback_endpoint("http://127.0.0.1:8080/has space").is_err());
        assert!(validate_loopback_endpoint("http://127.0.0.1?q=1").is_err());
        assert!(validate_loopback_endpoint("").is_err());
    }

    #[test]
    fn safe_url_validation() {
        assert!(validate_safe_url("https://github.com/takyone/tachyon-suite").is_ok());
        assert!(validate_safe_url("http://127.0.0.1:3000").is_ok());
        assert!(validate_safe_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility").is_ok());

        assert!(validate_safe_url("javascript:alert(1)").is_err());
        assert!(validate_safe_url("JAVASCRIPT:alert(1)").is_err());
        assert!(validate_safe_url("file:///etc/passwd").is_err());
        assert!(validate_safe_url("https://example.com/\nfoo").is_err());
        assert!(validate_safe_url("https://").is_err());
        assert!(validate_safe_url("  https://example.com").is_err());
        assert!(validate_safe_url("").is_err());
    }

    #[test]
    fn http_header_rejects_injection_and_bad_tokens() {
        assert!(validate_http_header("Content-Type", "application/json; charset=utf-8").is_ok());
        assert!(validate_http_header("X-Request-Id", "abc-123\tdef").is_ok());

        assert!(validate_http_header("", "value").is_err());
        assert!(validate_http_header("Bad Name", "value").is_err());
        assert!(validate_http_header("Bad:Name", "value").is_err());
        assert!(validate_http_header("X-Test", "ok\r\nEvil: 1").is_err());
        assert!(validate_http_header("X-Test", "ok\nEvil: 1").is_err());
        assert!(validate_http_header("X-Test", "nul\0byte").is_err());
    }

    #[test]
    fn virtual_path_segment_rejects_traversal_and_specials() {
        assert!(validate_virtual_path_segment("project-123_v2.0").is_ok());
        assert!(validate_virtual_path_segment("").is_err());
        assert!(validate_virtual_path_segment(".").is_err());
        assert!(validate_virtual_path_segment("..").is_err());
        assert!(validate_virtual_path_segment("a/b").is_err());
        assert!(validate_virtual_path_segment(r"a\b").is_err());
        assert!(validate_virtual_path_segment("a%2fb").is_err());
        assert!(validate_virtual_path_segment("a?b").is_err());
        assert!(validate_virtual_path_segment("a#b").is_err());
        assert!(validate_virtual_path_segment("a\nb").is_err());
    }

    #[test]
    fn loopback_http_request_validation() {
        assert_eq!(
            validate_loopback_http_request(8080, "GET", "/health").unwrap(),
            "http://127.0.0.1:8080/health"
        );
        assert!(validate_loopback_http_request(0, "GET", "/health").is_err());
        assert!(validate_loopback_http_request(8080, "TRACE", "/health").is_err());
        assert!(validate_loopback_http_request(8080, "GET", "relative").is_err());
        assert!(validate_loopback_http_request(8080, "GET", "/a\r\n").is_err());
    }
}
