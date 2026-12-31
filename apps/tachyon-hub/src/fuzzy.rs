use std::collections::HashMap;
use std::fs;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use crate::config::{embeddings_cache_path, SemanticConfig};

/// Convert Katakana to Hiragana so Japanese queries match seamlessly regardless of script.
pub fn fold_kana_and_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let code = ch as u32;
        // Full-width Katakana (ァ..ヶ) -> Hiragana (ぁ..ゖ)
        if (0x30A1..=0x30F6).contains(&code) {
            if let Some(h) = char::from_u32(code - 0x60) {
                out.push(h);
                continue;
            }
        }
        // Full-width ASCII alphanumerics -> half-width lowercase
        if (0xFF01..=0xFF5E).contains(&code) {
            if let Some(a) = char::from_u32(code - 0xFEE0) {
                for lc in a.to_lowercase() {
                    out.push(lc);
                }
                continue;
            }
        }
        for lc in ch.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

/// Lightweight Romaji -> Hiragana converter so typing e.g. `"hidari"` or `"settei"` or `"akusesi"`
/// matches Japanese titles/keywords like `"左半分"`, `"設定"`, `"アクセシビリティ"`!
pub fn romaji_to_hiragana(input: &str) -> Option<String> {
    let s = input.trim().to_ascii_lowercase();
    if s.len() < 2 || !s.chars().all(|c| c.is_ascii_alphabetic() || c == '-') {
        return None;
    }
    const TABLE: &[(&str, &str)] = &[
        ("kya", "きゃ"), ("kyu", "きゅ"), ("kyo", "きょ"),
        ("sha", "しゃ"), ("shu", "しゅ"), ("sho", "しょ"),
        ("sya", "しゃ"), ("syu", "しゅ"), ("syo", "しょ"),
        ("cha", "ちゃ"), ("chu", "ちゅ"), ("cho", "ちょ"),
        ("tya", "ちゃ"), ("tyu", "ちゅ"), ("tyo", "ちょ"),
        ("nya", "にゃ"), ("nyu", "にゅ"), ("nyo", "にょ"),
        ("hya", "ひゃ"), ("hyu", "ひゅ"), ("hyo", "ひょ"),
        ("mya", "みゃ"), ("myu", "みゅ"), ("myo", "みょ"),
        ("rya", "りゃ"), ("ryu", "りゅ"), ("ryo", "りょ"),
        ("gya", "ぎゃ"), ("gyu", "ぎゅ"), ("gyo", "ぎょ"),
        ("ja", "じゃ"), ("ju", "じゅ"), ("jo", "じょ"),
        ("jya", "じゃ"), ("jyu", "じゅ"), ("jyo", "じょ"),
        ("bya", "びゃ"), ("byu", "びゅ"), ("byo", "びょ"),
        ("pya", "ぴゃ"), ("pyu", "ぴゅ"), ("pyo", "ぴょ"),
        ("shi", "し"), ("chi", "ち"), ("tsu", "つ"),
        ("fu", "ふ"), ("ji", "じ"),
        ("ka", "か"), ("ki", "き"), ("ku", "く"), ("ke", "け"), ("ko", "こ"),
        ("sa", "さ"), ("si", "し"), ("su", "す"), ("se", "せ"), ("so", "そ"),
        ("ta", "た"), ("ti", "ち"), ("tu", "つ"), ("te", "て"), ("to", "と"),
        ("na", "な"), ("ni", "に"), ("nu", "ぬ"), ("ne", "ね"), ("no", "の"),
        ("ha", "は"), ("hi", "ひ"), ("hu", "ふ"), ("he", "へ"), ("ho", "ほ"),
        ("ma", "ま"), ("mi", "み"), ("mu", "む"), ("me", "め"), ("mo", "も"),
        ("ya", "や"), ("yu", "ゆ"), ("yo", "よ"),
        ("ra", "ら"), ("ri", "り"), ("ru", "る"), ("re", "れ"), ("ro", "ろ"),
        ("wa", "わ"), ("wo", "を"), ("nn", "ん"),
        ("ga", "が"), ("gi", "ぎ"), ("gu", "ぐ"), ("ge", "げ"), ("go", "ご"),
        ("za", "ざ"), ("zi", "じ"), ("zu", "ず"), ("ze", "ぜ"), ("zo", "ぞ"),
        ("da", "だ"), ("di", "ぢ"), ("du", "づ"), ("de", "で"), ("do", "ど"),
        ("ba", "ば"), ("bi", "び"), ("bu", "ぶ"), ("be", "べ"), ("bo", "ぼ"),
        ("pa", "ぱ"), ("pi", "ぴ"), ("pu", "ぷ"), ("pe", "ぺ"), ("po", "ぽ"),
        ("a", "あ"), ("i", "い"), ("u", "う"), ("e", "え"), ("o", "お"),
        ("-", "ー"),
    ];

    let bytes = s.as_bytes();
    let mut i = 0;
    let mut out = String::new();
    let mut converted_any = false;
    while i < bytes.len() {
        // Double consonant -> っ (except 'n')
        if i + 1 < bytes.len()
            && bytes[i] == bytes[i + 1]
            && bytes[i] != b'n'
            && !matches!(bytes[i], b'a' | b'i' | b'u' | b'e' | b'o' | b'-')
        {
            out.push('っ');
            i += 1;
            converted_any = true;
            continue;
        }
        let rest = &s[i..];
        let mut matched = false;
        for &(rom, hira) in TABLE {
            if rest.starts_with(rom) {
                out.push_str(hira);
                i += rom.len();
                matched = true;
                converted_any = true;
                break;
            }
        }
        if !matched {
            if bytes[i] == b'n' {
                out.push('ん');
                i += 1;
                converted_any = true;
            } else {
                return None;
            }
        }
    }
    if converted_any && !out.is_empty() {
        Some(out)
    } else {
        None
    }
}

fn score_single_token(q_chars: &[char], target_orig: &str, target_folded: &[char]) -> Option<i32> {
    if q_chars.is_empty() {
        return Some(0);
    }
    if target_folded.is_empty() || q_chars.len() > target_folded.len() {
        return None;
    }

    // Fast exact / prefix / substring path
    let q_str: String = q_chars.iter().collect();
    let t_str: String = target_folded.iter().collect();
    if t_str == q_str {
        return Some(1000);
    }
    if t_str.starts_with(&q_str) {
        return Some(850 - ((target_folded.len() - q_chars.len()).min(60) as i32));
    }
    if let Some(byte_pos) = t_str.find(&q_str) {
        let char_pos = t_str[..byte_pos].chars().count();
        let boundary = char_pos == 0
            || matches!(
                target_folded[char_pos - 1],
                ' ' | '-' | '_' | '/' | '.' | ':' | '→' | '・' | '(' | '（'
            );
        let base = if boundary { 740 } else { 620 };
        return Some(base - (char_pos.min(40) as i32) * 2);
    }

    // Greedy subsequence match with word-boundary, CamelCase, and consecutive-run bonuses
    let orig_chars: Vec<char> = target_orig.chars().collect();
    let mut qi = 0usize;
    let mut score = 0i32;
    let mut prev_match: Option<usize> = None;
    let mut streak = 0i32;

    for (ti, &tc) in target_folded.iter().enumerate() {
        if tc == q_chars[qi] {
            score += 24;
            if ti == 0 {
                score += 65;
            } else {
                let prev_c = target_folded[ti - 1];
                let is_sep = matches!(
                    prev_c,
                    ' ' | '-' | '_' | '/' | '.' | ':' | '→' | '・' | '(' | '（'
                );
                let is_camel = orig_chars
                    .get(ti)
                    .is_some_and(|c| c.is_uppercase())
                    && orig_chars
                        .get(ti.saturating_sub(1))
                        .is_some_and(|c| c.is_lowercase());
                if is_sep || is_camel {
                    score += 48;
                }
            }
            if let Some(pm) = prev_match {
                if ti == pm + 1 {
                    streak += 1;
                    score += 28 + streak * 8;
                } else {
                    streak = 0;
                    score -= ((ti - pm - 1).min(12) as i32) * 2;
                }
            }
            prev_match = Some(ti);
            qi += 1;
            if qi == q_chars.len() {
                break;
            }
        }
    }

    if qi == q_chars.len() {
        let len_penalty = (target_folded.len().saturating_sub(q_chars.len()).min(80)) as i32;
        Some((score - len_penalty).max(20))
    } else {
        None
    }
}

/// Multi-token bilingual fuzzy scorer:
/// - All whitespace-separated tokens in `query` must match across `(title, subtitle, keywords)`.
/// - Automatically folds Katakana <-> Hiragana and tries Romaji -> Hiragana matching.
pub fn fuzzy_score(query: &str, title: &str, subtitle: &str, keywords: &str) -> Option<i32> {
    let q_trim = query.trim();
    if q_trim.is_empty() {
        return Some(0);
    }

    let title_f: Vec<char> = fold_kana_and_case(title).chars().collect();
    let sub_f: Vec<char> = fold_kana_and_case(subtitle).chars().collect();
    let kw_f: Vec<char> = fold_kana_and_case(keywords).chars().collect();

    let mut total = 0i32;
    for raw_tok in q_trim.split_whitespace() {
        let tok_folded: Vec<char> = fold_kana_and_case(raw_tok).chars().collect();
        let romaji_hira: Option<Vec<char>> =
            romaji_to_hiragana(raw_tok).map(|h| h.chars().collect());

        let mut best_tok: Option<i32> = None;

        let mut try_tok = |qc: &[char], bonus_scale: f32| {
            if let Some(s) = score_single_token(qc, title, &title_f) {
                let adj = (s as f32 * bonus_scale) as i32 + 120;
                best_tok = Some(best_tok.map_or(adj, |b| b.max(adj)));
            }
            if let Some(s) = score_single_token(qc, subtitle, &sub_f) {
                let adj = (s as f32 * 0.72 * bonus_scale) as i32;
                best_tok = Some(best_tok.map_or(adj, |b| b.max(adj)));
            }
            if let Some(s) = score_single_token(qc, keywords, &kw_f) {
                let adj = (s as f32 * 0.80 * bonus_scale) as i32;
                best_tok = Some(best_tok.map_or(adj, |b| b.max(adj)));
            }
        };

        try_tok(&tok_folded, 1.0);
        if let Some(ref rh) = romaji_hira {
            try_tok(rh, 0.92);
        }

        total += best_tok?;
    }

    Some(total)
}

// === Zero-Overhead Inline Calculator (e.g. "1280 * 0.75", "(16 - 12.4) / 16 * 100") ===

pub fn eval_math_expression(input: &str) -> Option<f64> {
    let s = input.trim();
    if s.len() < 3 || !s.chars().any(|c| matches!(c, '+' | '-' | '*' | '/' | '^' | '%')) {
        return None;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | '*' | '/' | '^' | '%' | '(' | ')' | ' '))
    {
        return None;
    }
    let mut parser = MathParser::new(s);
    let val = parser.parse_expr()?;
    parser.skip_ws();
    if parser.pos == parser.bytes.len() && val.is_finite() {
        Some(val)
    } else {
        None
    }
}

pub fn format_math_result(val: f64) -> String {
    if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
        format!("{}", val.round() as i64)
    } else {
        let s = format!("{val:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

struct MathParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MathParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos] == b' ' {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut lhs = self.parse_term()?;
        while let Some(op) = self.peek() {
            if op == b'+' || op == b'-' {
                self.pos += 1;
                let rhs = self.parse_term()?;
                lhs = if op == b'+' { lhs + rhs } else { lhs - rhs };
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut lhs = self.parse_power()?;
        while let Some(op) = self.peek() {
            if op == b'*' || op == b'/' || op == b'%' {
                self.pos += 1;
                let rhs = self.parse_power()?;
                lhs = match op {
                    b'*' => lhs * rhs,
                    b'/' => {
                        if rhs.abs() < 1e-15 {
                            return None;
                        }
                        lhs / rhs
                    }
                    _ => {
                        if rhs.abs() < 1e-15 {
                            return None;
                        }
                        lhs % rhs
                    }
                };
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_unary()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.parse_power()?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(b'-') => {
                self.pos += 1;
                Some(-self.parse_unary()?)
            }
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let v = self.parse_expr()?;
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            return Some(v);
        }
        self.skip_ws();
        let start = self.pos;
        let mut has_dot = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if b == b'.' && !has_dot {
                has_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return None;
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()?
            .parse::<f64>()
            .ok()
    }
}

// === Optional Local Embeddings Semantic Reranker (0 MB overhead when disabled!) ===

static EMBED_CACHE: OnceLock<Mutex<HashMap<String, Vec<f32>>>> = OnceLock::new();

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom > 1e-8 { dot / denom } else { 0.0 }
}

fn load_embed_cache() -> &'static Mutex<HashMap<String, Vec<f32>>> {
    EMBED_CACHE.get_or_init(|| {
        let map = fs::read_to_string(embeddings_cache_path())
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, Vec<f32>>>(&s).ok())
            .unwrap_or_default();
        Mutex::new(map)
    })
}

fn save_embed_cache(map: &HashMap<String, Vec<f32>>) {
    if let Ok(json) = serde_json::to_string(map) {
        let _ = fs::write(embeddings_cache_path(), json);
    }
}

/// Request an embedding vector from a local OpenAI-compatible `/v1/embeddings` server
/// (e.g. `llama-server --embedding`, Ollama, MLX, or air-slm) with a tight 1.5s timeout.
pub fn fetch_local_embedding(cfg: &SemanticConfig, text: &str) -> Option<Vec<f32>> {
    if !cfg.enabled || cfg.provider != "http" || text.trim().is_empty() {
        return None;
    }
    // Strictly enforce loopback-only policy so queries can NEVER leak off-device
    let ep = cfg.endpoint.trim();
    if crate::policy::validate_loopback_endpoint(ep).is_err() {
        return None;
    }

    let body = serde_json::json!({
        "model": cfg.model,
        "input": text,
    })
    .to_string();

    let out = Command::new("/usr/bin/curl")
        .args([
            "-fsS",
            "--connect-timeout",
            "0.4",
            "--max-time",
            "1.5",
            "-H",
            "Content-Type: application/json",
            "-d",
            &body,
            ep,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    // OpenAI format: `{ "data": [{ "embedding": [...] }] }` or llama.cpp `{ "embedding": [...] }`
    let arr = val
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|item| item.get("embedding"))
        .and_then(|e| e.as_array())
        .or_else(|| val.get("embedding").and_then(|e| e.as_array()))?;

    let vec: Vec<f32> = arr
        .iter()
        .filter_map(|v| v.as_f64().map(|f| f as f32))
        .collect();
    if vec.is_empty() { None } else { Some(vec) }
}

/// Ensure a batch of `(key, text)` items have cached vectors in the background
/// (only runs when `cfg.enabled == true` and endpoint passes strict loopback validation).
pub fn warm_embeddings_background(cfg: SemanticConfig, items: Vec<(String, String)>) {
    if !cfg.enabled
        || cfg.provider != "http"
        || items.is_empty()
        || crate::policy::validate_loopback_endpoint(cfg.endpoint.trim()).is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        let cache = load_embed_cache();
        let missing: Vec<(String, String)> = {
            let Ok(guard) = cache.lock() else { return };
            items
                .into_iter()
                .filter(|(k, _)| !guard.contains_key(k))
                .take(80)
                .collect()
        };
        if missing.is_empty() {
            return;
        }
        let mut added = Vec::new();
        for (k, text) in missing {
            if let Some(vec) = fetch_local_embedding(&cfg, &text) {
                added.push((k, vec));
            } else {
                // Local server isn't running — stop immediately without stalling
                break;
            }
        }
        if !added.is_empty() {
            if let Ok(mut guard) = cache.lock() {
                for (k, v) in added {
                    guard.insert(k, v);
                }
                save_embed_cache(&guard);
            }
        }
    });
}

/// Compute semantic similarity scores (`key -> boost 0..550`) for a query against cached item vectors.
pub fn query_semantic_boosts(
    cfg: &SemanticConfig,
    query: &str,
) -> HashMap<String, i32> {
    let mut out = HashMap::new();
    if !cfg.enabled
        || query.trim().chars().count() < 2
        || crate::policy::validate_loopback_endpoint(cfg.endpoint.trim()).is_err()
    {
        return out;
    }
    let Some(q_vec) = fetch_local_embedding(cfg, query) else {
        return out;
    };
    let cache = load_embed_cache();
    let Ok(guard) = cache.lock() else { return out };
    for (k, v) in guard.iter() {
        let sim = cosine_similarity(&q_vec, v);
        if sim >= cfg.min_score {
            let boost = ((sim - cfg.min_score) / (1.0 - cfg.min_score).max(0.05) * 520.0)
                .round() as i32;
            out.insert(k.clone(), boost.clamp(80, 560));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matches_english_japanese_kana_and_romaji() {
        assert!(fuzzy_score("saf", "Safari", "Application", "browser").is_some());
        assert!(fuzzy_score("hidari", "Window: Left Half", "左半分に配置", "ひだり").is_some());
        assert!(fuzzy_score("akusesi", "アクセシビリティ", "Privacy", "").is_some());
        assert!(fuzzy_score("めも", "メモ", "Apple Notes", "").is_some());
        assert!(fuzzy_score("priv screen", "Screen Recording", "Privacy & Security", "画面収録").is_some());
        assert!(fuzzy_score("zzz", "Safari", "Application", "browser").is_none());
    }

    #[test]
    fn evaluates_inline_math_safely() {
        assert_eq!(eval_math_expression("1280 * 0.75"), Some(960.0));
        assert_eq!(format_math_result(960.0), "960");
        assert_eq!(eval_math_expression("(16 - 12) / 16 * 100"), Some(25.0));
        assert_eq!(eval_math_expression("2^10"), Some(1024.0));
        assert_eq!(eval_math_expression("safari"), None);
        assert_eq!(eval_math_expression("10 / 0"), None);
    }

    #[test]
    fn cosine_similarity_is_accurate() {
        assert!((cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
    }

    #[test]
    fn semantic_embeddings_reject_remote_and_spoofed_endpoints_before_curl() {
        for bad_endpoint in [
            "https://evil.example.com/v1/embeddings",
            "http://127.0.0.1.evil.example.com/v1/embeddings",
            "http://127.0.0.1@evil.example.com/v1/embeddings",
            "http://localhost.evil.example.com:8080/v1/embeddings",
        ] {
            let cfg = SemanticConfig {
                enabled: true,
                provider: "http".to_string(),
                endpoint: bad_endpoint.to_string(),
                model: "local".to_string(),
                min_score: 0.45,
            };
            assert!(fetch_local_embedding(&cfg, "hello").is_none());
            assert!(query_semantic_boosts(&cfg, "hello").is_empty());
        }
    }
}
