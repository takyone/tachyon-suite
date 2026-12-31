//! Pure, zero-regex secret scrubbing and credential pattern redaction for
//! Tachyon Suite's local IPC, clipboard, and MCP Gateway outputs.

/// Minimum character count for exact secret needles to avoid false-positive
/// scrubbing of short tokens.
pub const MIN_EXACT_SECRET_CHARS: usize = 4;

/// Replacement marker emitted by secret scrubbers.
pub const REDACTED_MARKER: &str = "[REDACTED]";

/// Replaces every non-empty secret needle of length `>= 4` characters
/// longest-first with `[REDACTED]`.
///
/// Sorting longest-first ensures overlapping secrets never leave trailing
/// unredacted suffixes behind. Needles that are substrings of `[REDACTED]`
/// itself are skipped only after non-overlapping replacements so replacement
/// always terminates cleanly.
pub fn scrub_exact_secret_values(text: &str, secrets: &[String]) -> String {
    if text.is_empty() || secrets.is_empty() {
        return text.to_string();
    }

    let mut needles: Vec<&str> = secrets
        .iter()
        .map(String::as_str)
        .filter(|s| s.chars().count() >= MIN_EXACT_SECRET_CHARS)
        .collect();
    if needles.is_empty() {
        return text.to_string();
    }

    needles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    needles.dedup();

    let mut out = text.to_string();
    for secret in needles {
        if out.contains(secret) {
            out = out.replace(secret, REDACTED_MARKER);
        }
    }
    out
}

fn is_token_boundary_before(bytes: &[u8], idx: usize, disallow_dash: bool) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    if prev.is_ascii_alphanumeric() || prev == b'_' {
        return false;
    }
    if disallow_dash && prev == b'-' {
        return false;
    }
    true
}

fn is_bearer_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(b, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b':')
}

fn scan_ascii_run(bytes: &[u8], start: usize, allow_dash: bool, allow_underscore: bool) -> usize {
    let mut end = start;
    while end < bytes.len() {
        let b = bytes[end];
        let ok = b.is_ascii_alphanumeric()
            || (allow_dash && b == b'-')
            || (allow_underscore && b == b'_');
        if !ok {
            break;
        }
        end += 1;
    }
    end
}

fn match_pem_private_key_block(s: &str) -> Option<usize> {
    if !s.starts_with("-----BEGIN ") {
        return None;
    }
    let first_line_end = s.find('\n').unwrap_or(s.len());
    let header_line = &s[..first_line_end];
    if header_line.len() > 96 || !header_line.contains("PRIVATE KEY-----") {
        return None;
    }

    let mut pos = first_line_end;
    while let Some(rel_end) = s[pos..].find("-----END ") {
        let end_line_start = pos + rel_end;
        let end_line_len = s[end_line_start..]
            .find('\n')
            .unwrap_or(s.len() - end_line_start);
        let end_line = &s[end_line_start..end_line_start + end_line_len];
        if let Some(pk_pos) = end_line.find("PRIVATE KEY-----") {
            return Some(end_line_start + pk_pos + "PRIVATE KEY-----".len());
        }
        pos = end_line_start + "-----END ".len();
    }

    // Fail-closed: redact truncated private key blocks to end of string.
    Some(s.len())
}

fn match_prefixed_secret(bytes: &[u8], idx: usize) -> Option<usize> {
    let rest = &bytes[idx..];
    // (prefix, min_suffix_len, disallow_dash_before, allow_dash_in_body, allow_underscore_in_body)
    const RULES: &[(&[u8], usize, bool, bool, bool)] = &[
        (b"github_pat_", 8, false, false, true),
        (b"ghp_", 8, false, false, true),
        (b"gho_", 8, false, false, true),
        (b"sk-", 8, true, true, true),
        (b"AIza", 8, false, true, true),
        (b"AKIA", 8, false, false, false),
        (b"xoxb-", 8, true, true, true),
        (b"xoxp-", 8, true, true, true),
        (b"glpat-", 8, true, true, true),
    ];

    for &(prefix, min_suffix, disallow_dash_before, allow_dash, allow_underscore) in RULES {
        if rest.starts_with(prefix) && is_token_boundary_before(bytes, idx, disallow_dash_before) {
            let body_start = idx + prefix.len();
            let body_end = scan_ascii_run(bytes, body_start, allow_dash, allow_underscore);
            if body_end - body_start >= min_suffix {
                return Some(body_end);
            }
        }
    }
    None
}

/// Pure-Rust, zero-regex credential scrubber.
///
/// Redacts PEM private key blocks, `Bearer <tok>`, and common token prefixes
/// (`sk-...`, `ghp_...`, `gho_...`, `github_pat_...`, `AIza...`, `xoxb-...`,
/// `xoxp-...`, `AKIA...`, `glpat-...`) into `[REDACTED]`.
pub fn redact_secret_patterns(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }

    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'-'
            && let Some(consumed) = match_pem_private_key_block(&text[i..])
        {
            out.push_str(REDACTED_MARKER);
            i += consumed;
            continue;
        }

        if bytes.len() - i >= 7
            && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer")
            && is_token_boundary_before(bytes, i, false)
            && matches!(bytes[i + 6], b' ' | b'\t')
        {
            let mut ws_end = i + 6;
            while ws_end < bytes.len() && matches!(bytes[ws_end], b' ' | b'\t') {
                ws_end += 1;
            }
            let mut tok_end = ws_end;
            while tok_end < bytes.len() && is_bearer_token_byte(bytes[tok_end]) {
                tok_end += 1;
            }
            if tok_end - ws_end >= 6 {
                out.push_str(&text[i..ws_end]);
                out.push_str(REDACTED_MARKER);
                i = tok_end;
                continue;
            }
        }

        if let Some(end) = match_prefixed_secret(bytes, i) {
            out.push_str(REDACTED_MARKER);
            i = end;
            continue;
        }

        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Applies exact secret scrubbing followed by pattern-based credential
/// redaction.
pub fn scrub_all_secrets(text: &str, secrets: &[String]) -> String {
    if text.is_empty() {
        return String::new();
    }
    let exact = scrub_exact_secret_values(text, secrets);
    redact_secret_patterns(&exact)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_scrubber_handles_overlapping_needles_longest_first() {
        let secrets = vec![
            "abc".to_string(),             // ignored (< 4 chars)
            "tok1".to_string(),            // 4 chars -> scrubbed
            "secret_base".to_string(),     // shorter prefix
            "secret_base_ext".to_string(), // longer overlapping needle
        ];
        let input = "abc tok1 secret_base_ext and secret_base";
        let scrubbed = scrub_exact_secret_values(input, &secrets);
        assert_eq!(scrubbed, "abc [REDACTED] [REDACTED] and [REDACTED]");
        assert!(!scrubbed.contains("tok1"));
        assert!(!scrubbed.contains("secret_base"));
        assert!(!scrubbed.contains("secret_base_ext"));
    }

    #[test]
    fn pattern_redactor_covers_common_credentials() {
        let input = concat!(
            "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig\n",
            "openai=sk-proj-1234567890abcdef ",
            "gh=ghp_1234567890abcdef ",
            "pat=github_pat_11ABCDEF12345678 ",
            "google=AIzaSyA1234567890 ",
            "slack=xoxb-123456-789012-abcdef ",
            "aws=AKIAIOSFODNN7EXAMPLE"
        );
        let redacted = redact_secret_patterns(input);
        assert!(redacted.contains("Authorization: Bearer [REDACTED]"));
        for leaked in [
            "eyJhbGciOiJIUzI1NiJ9",
            "sk-proj-1234567890abcdef",
            "ghp_1234567890abcdef",
            "github_pat_11ABCDEF12345678",
            "AIzaSyA1234567890",
            "xoxb-123456-789012-abcdef",
            "AKIAIOSFODNN7EXAMPLE",
        ] {
            assert!(!redacted.contains(leaked), "secret leaked: {leaked}");
        }
    }

    #[test]
    fn pattern_redactor_preserves_benign_prose() {
        let prose = "disk-12345678 is healthy; bearer token note; normal text.";
        assert_eq!(redact_secret_patterns(prose), prose);
    }

    #[test]
    fn pem_private_key_and_combined_scrubber() {
        let pem = "prefix -----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAK\n-----END RSA PRIVATE KEY----- suffix";
        assert_eq!(redact_secret_patterns(pem), "prefix [REDACTED] suffix");

        let truncated = "-----BEGIN OPENSSH PRIVATE KEY-----\nabcdef123456";
        assert_eq!(redact_secret_patterns(truncated), "[REDACTED]");

        let combined = scrub_all_secrets(
            "custom=my_vault_pw token=ghp_1234567890abcdef",
            &["my_vault_pw".to_string()],
        );
        assert_eq!(combined, "custom=[REDACTED] token=[REDACTED]");
    }
}
