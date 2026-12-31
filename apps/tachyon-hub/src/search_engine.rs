//! Shared Zero-Config Multi-Channel Hybrid Retrieval Engine.
//!
//! Combines:
//! - Channel 1: Multi-field Okapi BM25F (`title`, `group_meta`, `metadata`, `body`) with
//!   camelCase/snake_case/CJK-aware tokenization and deterministic English stemming.
//! - Channel 2: Character N-gram BM25F (ASCII 3-grams, CJK/Kana 2-grams, query-time
//!   Romaji -> Hiragana expansion) for CJK compounds and typo resilience.
//! - Channel 3: Coarse-to-fine Hierarchical Group BM25F (MCP-Zero pattern) with word + CJK
//!   bigrams across group ID/title, description, aggregated doc titles, and aggregated bodies.
//! - Channel 4 (`ScoringPreset::General` only): Exact / Prefix / Acronym / Subsequence Fuzzy
//!   (`crate::fuzzy::fuzzy_score`) for short 1-2 char prefixes, acronyms, and bilingual queries.
//! - Channel 5 (optional): Local dense semantic vector ranking when precomputed boosts are
//!   supplied by the caller (zero overhead when `None`).
//!
//! All active channels are fused with Reciprocal Rank Fusion (`k = 60`).
//! Strict invariants: zero external dependencies beyond the crate's existing std/fuzzy helpers,
//! zero `unsafe` (enforced via `#[forbid(unsafe_code)]` on `mod search_engine`), zero network calls.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

// ============================================================================
// Tuning Constants & Auto-Tuned Presets
// ============================================================================

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;
const RRF_K: f64 = 60.0;

// Exact proven Gateway weights (bit-for-bit parity with McpGatewayPool)
const GW_BM25F_WEIGHTS: [f64; 4] = [3.5, 2.0, 2.0, 1.2]; // [title, group_meta, metadata, body]
const GW_NGRAM_WEIGHTS: [f64; 4] = [2.5, 1.0, 1.6, 1.4]; // [title, group_meta, metadata, body]
const GW_GROUP_WEIGHTS: [f64; 4] = [3.0, 2.0, 1.5, 0.8]; // [id+title, desc, agg_titles, agg_bodies+extra]
const GW_RRF_W_BM25F: f64 = 1.0;
const GW_RRF_W_NGRAM: f64 = 0.55;
const GW_RRF_W_GROUP: f64 = 0.35;
const GW_RRF_W_DENSE: f64 = 0.90;

// Auto-tuned General weights for heterogeneous Human & Agent Hub resources
const GEN_BM25F_WEIGHTS: [f64; 4] = [3.5, 2.2, 1.6, 1.0]; // strict title > group > metadata > body
const GEN_NGRAM_WEIGHTS: [f64; 4] = [2.5, 1.8, 1.4, 1.0]; // strict title > group > metadata > body
const GEN_GROUP_WEIGHTS: [f64; 4] = [3.0, 2.0, 1.5, 0.8];
const GEN_RRF_W_BM25F: f64 = 1.0;
const GEN_RRF_W_NGRAM: f64 = 0.60;
const GEN_RRF_W_GROUP: f64 = 0.35;
const GEN_RRF_W_FUZZY: f64 = 0.85;
const GEN_RRF_W_DENSE: f64 = 0.95;

const EXACT_MATCH_BONUS_PTS: i32 = 2500;
const GENERAL_TITLE_PREFIX_BONUS_PTS: i32 = 450;
const GENERAL_PRIOR_MIN: i32 = -400;
const GENERAL_PRIOR_MAX: i32 = 1200;
/// Scale bounded `prior_boost` into gentle RRF point units (~`[-50, +150]` pts, i.e., ~1-2 rank
/// steps on `k=60`) so running/frequent peers break close ties without overpowering text relevance.
const GENERAL_PRIOR_SCALE: f64 = 0.125;

/// Internal auto-tuned scoring preset — zero user configuration knobs required.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoringPreset {
    /// Proven precision-tuned preset for MCP Gateway tool routing (fuzzy channel OFF).
    Gateway,
    /// Auto-tuned preset for heterogeneous Hub resources (Apps, Services, MCP Tools,
    /// Activities, Tasks, Clipboard, Shots, Settings, Window, Disk) with Fuzzy RRF channel
    /// and gentle bounded `prior_boost` tie-breaking.
    General,
}

#[derive(Debug, Clone, Copy)]
struct PresetWeights {
    bm25f: [f64; 4],
    ngram: [f64; 4],
    group: [f64; 4],
    rrf_bm25f: f64,
    rrf_ngram: f64,
    rrf_group: f64,
    rrf_fuzzy: f64,
    rrf_dense: f64,
}

impl ScoringPreset {
    fn weights(self) -> PresetWeights {
        match self {
            ScoringPreset::Gateway => PresetWeights {
                bm25f: GW_BM25F_WEIGHTS,
                ngram: GW_NGRAM_WEIGHTS,
                group: GW_GROUP_WEIGHTS,
                rrf_bm25f: GW_RRF_W_BM25F,
                rrf_ngram: GW_RRF_W_NGRAM,
                rrf_group: GW_RRF_W_GROUP,
                rrf_fuzzy: 0.0,
                rrf_dense: GW_RRF_W_DENSE,
            },
            ScoringPreset::General => PresetWeights {
                bm25f: GEN_BM25F_WEIGHTS,
                ngram: GEN_NGRAM_WEIGHTS,
                group: GEN_GROUP_WEIGHTS,
                rrf_bm25f: GEN_RRF_W_BM25F,
                rrf_ngram: GEN_RRF_W_NGRAM,
                rrf_group: GEN_RRF_W_GROUP,
                rrf_fuzzy: GEN_RRF_W_FUZZY,
                rrf_dense: GEN_RRF_W_DENSE,
            },
        }
    }
}

// ============================================================================
// Public Input / Output Types
// ============================================================================

/// Logical parent group (e.g., an MCP server or a Hub resource category) used for
/// coarse-to-fine Hierarchical Group BM25F.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SearchGroup {
    pub id: String,
    pub title: String,
    pub description: String,
    pub extra_terms: String,
}

/// Multi-field searchable document indexed by `HybridSearchIndex`.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SearchDoc {
    pub id: String,
    pub group_idx: usize,
    pub title: String,
    pub group_meta: String,
    pub metadata: String,
    pub body: String,
    pub exact_aliases: Vec<String>,
    pub semantic_key: Option<String>,
    pub prior_boost: i32,
    pub tie_break: String,
}

/// Per-query execution options (filtering, optional local dense boosts, result limit).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SearchQueryOptions<'a> {
    pub allowed_mask: Option<&'a [bool]>,
    pub dense_boosts: Option<&'a HashMap<String, i32>>,
    pub limit: usize,
    pub sort_empty_by_prior: bool,
}

impl Default for SearchQueryOptions<'_> {
    fn default() -> Self {
        Self {
            allowed_mask: None,
            dense_boosts: None,
            limit: 50,
            sort_empty_by_prior: false,
        }
    }
}

/// Ranked result referencing the caller's original document index.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub doc_index: usize,
    pub exact_match: bool,
    pub rrf_score: f64,
    pub score: i32,
}

// ============================================================================
// Tokenization, English Stemming & CJK/ASCII Character N-gram Utilities
// ============================================================================

fn is_search_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '_' | '-' | '/' | '.' | ':' | ',' | '?' | '!' | '(' | ')' | '[' | ']' | '{' | '}'
                | '"' | '\'' | ';' | '`' | '|' | '、' | '。' | '・' | '（' | '）' | '　'
        )
}

fn is_cjk_or_kana(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F // Hiragana
        | 0x30A0..=0x30FF // Katakana
        | 0x31F0..=0x31FF // Katakana Phonetic Extensions
        | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        | 0xFF65..=0xFF9F // Halfwidth Katakana
        | 0xAC00..=0xD7AF // Hangul Syllables
    )
}

/// Identifier-aware tokenizer splitting on whitespace, punctuation, `camelCase`/`PascalCase`
/// boundaries, acronym transitions (`HTTPHeaders` -> `http`, `headers`), `snake_case`,
/// `kebab-case`, and ASCII/CJK script boundaries.
#[allow(dead_code)]
pub fn split_identifier_words(raw: &str) -> Vec<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut words = Vec::new();
    let mut start = 0usize;

    let push_word = |slice: &[char], out: &mut Vec<String>| {
        if slice.is_empty() {
            return;
        }
        let s: String = slice.iter().collect();
        let folded = crate::fuzzy::fold_kana_and_case(&s);
        if !folded.is_empty() {
            out.push(folded);
        }
    };

    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if is_search_separator(c) {
            push_word(&chars[start..i], &mut words);
            i += 1;
            start = i;
            continue;
        }
        if i > start {
            let prev = chars[i - 1];
            let next = chars.get(i + 1).copied();
            let lower_to_upper = prev.is_lowercase() && c.is_uppercase();
            let acronym_end = prev.is_uppercase()
                && c.is_uppercase()
                && next.is_some_and(|n| n.is_lowercase());
            let script_boundary = prev.is_ascii_alphanumeric() != c.is_ascii_alphanumeric();
            if lower_to_upper || acronym_end || script_boundary {
                push_word(&chars[start..i], &mut words);
                start = i;
            }
        }
        i += 1;
    }
    push_word(&chars[start..], &mut words);
    words
}

/// Minimal deterministic English morphological suffix normalizer (`ies->y`, `ied->y`, `ing`,
/// `ed`, sibilant `es`, trailing `s` on length >= 4) so `"ports"/"port"`, `"running"/"run"`,
/// `"queries"/"query"`, and `"branches"/"branch"` unify cleanly without external crates.
#[allow(dead_code)]
pub fn stem_english_token(tok: &str) -> String {
    let bytes = tok.as_bytes();
    if bytes.len() < 4 || !bytes.iter().all(|b| b.is_ascii_alphabetic()) {
        return tok.to_string();
    }

    if bytes.len() >= 4 && tok.ends_with("ies") {
        let mut s = tok[..bytes.len() - 3].to_string();
        s.push('y');
        return s;
    }
    if bytes.len() >= 4 && tok.ends_with("ied") {
        let mut s = tok[..bytes.len() - 3].to_string();
        s.push('y');
        return s;
    }
    if bytes.len() >= 5 && tok.ends_with("ing") {
        let stem = &tok[..bytes.len() - 3];
        return dedup_doubled_stem_consonant(stem);
    }
    if bytes.len() >= 5 && tok.ends_with("ed") {
        let stem = &tok[..bytes.len() - 2];
        return dedup_doubled_stem_consonant(stem);
    }
    if bytes.len() >= 5
        && (tok.ends_with("ches")
            || tok.ends_with("shes")
            || tok.ends_with("xes")
            || tok.ends_with("zes")
            || tok.ends_with("sses")
            || tok.ends_with("tuses"))
    {
        return tok[..bytes.len() - 2].to_string();
    }
    if bytes.len() >= 4
        && tok.ends_with('s')
        && !tok.ends_with("ss")
        && !tok.ends_with("us")
        && !tok.ends_with("is")
        && !tok.ends_with("os")
    {
        return tok[..bytes.len() - 1].to_string();
    }

    tok.to_string()
}

fn dedup_doubled_stem_consonant(stem: &str) -> String {
    let b = stem.as_bytes();
    if b.len() >= 4 {
        let last = b[b.len() - 1];
        let prev = b[b.len() - 2];
        if last == prev
            && matches!(
                last,
                b'b' | b'd' | b'g' | b'm' | b'n' | b'p' | b'r' | b't'
            )
        {
            return stem[..b.len() - 1].to_string();
        }
    }
    stem.to_string()
}

/// Split an arbitrary string into identifier-aware, folded, English-stemmed tokens.
#[allow(dead_code)]
pub fn tokenize_stemmed_words(raw: &str) -> Vec<String> {
    let words = split_identifier_words(raw);
    stem_words(&words)
}

fn stem_words(words: &[String]) -> Vec<String> {
    words.iter().map(|w| stem_english_token(w)).collect()
}

/// Extract character n-grams (`n = 2` for CJK/Kana, `n = 3` for ASCII alphanumeric words).
/// When `expand_romaji` is true (query-time), ASCII words that convert to >= 3 Hiragana chars
/// via `crate::fuzzy::romaji_to_hiragana` also emit their Kana 2-grams for pure BM25 matching.
#[allow(dead_code)]
pub fn extract_char_ngrams(raw: &str, expand_romaji: bool) -> Vec<String> {
    let words = split_identifier_words(raw);
    char_ngrams_from_words(&words, expand_romaji)
}

fn char_ngrams_from_words(words: &[String], expand_romaji: bool) -> Vec<String> {
    let mut ngrams = Vec::new();
    for word in words {
        let chars: Vec<char> = word.chars().collect();
        if chars.is_empty() {
            continue;
        }
        if chars.iter().all(|c| c.is_ascii_alphanumeric()) {
            if chars.len() >= 3 {
                for win in chars.windows(3) {
                    ngrams.push(win.iter().collect());
                }
            }
            if expand_romaji
                && chars.len() >= 3
                && let Some(hira) = crate::fuzzy::romaji_to_hiragana(word)
            {
                let h_chars: Vec<char> = hira.chars().collect();
                if h_chars.len() >= 3 {
                    for win in h_chars.windows(2) {
                        ngrams.push(win.iter().collect());
                    }
                }
            }
        } else {
            let mut run: Vec<char> = Vec::new();
            for ch in chars {
                if is_cjk_or_kana(ch) {
                    run.push(ch);
                } else {
                    emit_cjk_bigrams(&run, &mut ngrams);
                    run.clear();
                }
            }
            emit_cjk_bigrams(&run, &mut ngrams);
        }
    }
    ngrams
}

/// Extract CJK/Kana 2-grams only (used by Group BM25F so Japanese / Romaji queries steer
/// coarse group routing without noisy ASCII 3-gram collisions across unrelated descriptions).
#[allow(dead_code)]
pub fn extract_cjk_ngrams(raw: &str, expand_romaji: bool) -> Vec<String> {
    let words = split_identifier_words(raw);
    cjk_ngrams_from_words(&words, expand_romaji)
}

fn cjk_ngrams_from_words(words: &[String], expand_romaji: bool) -> Vec<String> {
    let mut ngrams = Vec::new();
    for word in words {
        let chars: Vec<char> = word.chars().collect();
        if chars.is_empty() {
            continue;
        }
        if chars.iter().all(|c| c.is_ascii_alphanumeric()) {
            if expand_romaji
                && chars.len() >= 3
                && let Some(hira) = crate::fuzzy::romaji_to_hiragana(word)
            {
                let h_chars: Vec<char> = hira.chars().collect();
                if h_chars.len() >= 3 {
                    for win in h_chars.windows(2) {
                        ngrams.push(win.iter().collect());
                    }
                }
            }
        } else {
            let mut run: Vec<char> = Vec::new();
            for ch in chars {
                if is_cjk_or_kana(ch) {
                    run.push(ch);
                } else {
                    emit_cjk_bigrams(&run, &mut ngrams);
                    run.clear();
                }
            }
            emit_cjk_bigrams(&run, &mut ngrams);
        }
    }
    ngrams
}

fn emit_cjk_bigrams(run: &[char], out: &mut Vec<String>) {
    if run.len() >= 2 {
        for win in run.windows(2) {
            out.push(win.iter().collect());
        }
    } else if run.len() == 1 {
        out.push(run[0].to_string());
    }
}

// ============================================================================
// BM25F Inverted Index & Competition Ranking Internals
// ============================================================================

struct PostingEntry {
    doc_id: usize,
    bm25_contrib: f64,
}

/// Non-negative Lucene BM25+ IDF: `ln(1.0 + (N - df + 0.5) / (df + 0.5))`.
fn lucene_bm25_idf(doc_count: usize, df: usize) -> f64 {
    let n = doc_count as f64;
    let d = df as f64;
    (1.0 + (n - d + 0.5) / (d + 0.5)).ln()
}

/// Build an inverted BM25F posting map from per-document multi-field term streams.
fn build_bm25f_postings<const F: usize>(
    doc_fields: &[[Vec<String>; F]],
    weights: [f64; F],
) -> HashMap<String, Vec<PostingEntry>> {
    let n = doc_fields.len();
    if n == 0 {
        return HashMap::new();
    }

    let mut avgdl = [0.0f64; F];
    for fields in doc_fields {
        for f in 0..F {
            avgdl[f] += fields[f].len() as f64;
        }
    }
    for avg in &mut avgdl {
        *avg = (*avg / n as f64).max(1.0);
    }

    let mut raw_postings: HashMap<String, Vec<(usize, f64)>> = HashMap::new();
    for (doc_id, fields) in doc_fields.iter().enumerate() {
        let mut doc_pseudo_tf: HashMap<&str, f64> = HashMap::new();
        for f in 0..F {
            let dl = fields[f].len();
            if dl == 0 {
                continue;
            }
            let norm = (1.0 - BM25_B) + BM25_B * (dl as f64 / avgdl[f]);
            let mut tf_map: HashMap<&str, usize> = HashMap::new();
            for term in &fields[f] {
                *tf_map.entry(term.as_str()).or_insert(0) += 1;
            }
            for (term, tf) in tf_map {
                let weighted = weights[f] * (tf as f64) / norm;
                *doc_pseudo_tf.entry(term).or_insert(0.0) += weighted;
            }
        }
        for (term, pseudo_tf) in doc_pseudo_tf {
            raw_postings
                .entry(term.to_string())
                .or_default()
                .push((doc_id, pseudo_tf));
        }
    }

    let mut finalized: HashMap<String, Vec<PostingEntry>> =
        HashMap::with_capacity(raw_postings.len());
    for (term, entries) in raw_postings {
        let idf = lucene_bm25_idf(n, entries.len());
        let postings = entries
            .into_iter()
            .map(|(doc_id, ptf)| {
                let bm25_contrib = idf * (ptf * (BM25_K1 + 1.0)) / (BM25_K1 + ptf);
                PostingEntry {
                    doc_id,
                    bm25_contrib,
                }
            })
            .collect();
        finalized.insert(term, postings);
    }
    finalized
}

fn dedup_preserve_order(terms: Vec<String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::with_capacity(terms.len());
    let mut out = Vec::with_capacity(terms.len());
    for t in terms {
        if seen.insert(t.clone()) {
            out.push(t);
        }
    }
    out
}

/// Assign 1-based competition ranks to positive scores (descending score, deterministic tie-break).
fn compute_doc_ranks(scores: &[f64], docs: &[IndexedDoc]) -> Vec<Option<usize>> {
    let mut active: Vec<(usize, f64)> = scores
        .iter()
        .enumerate()
        .filter(|&(_, &s)| s > 0.0)
        .map(|(i, &s)| (i, s))
        .collect();
    active.sort_by(|&(ia, sa), &(ib, sb)| {
        sb.partial_cmp(&sa)
            .unwrap_or(Ordering::Equal)
            .then_with(|| docs[ia].tie_break.cmp(&docs[ib].tie_break))
    });

    let mut ranks = vec![None; scores.len()];
    let mut prev_score: Option<f64> = None;
    let mut prev_rank = 1usize;
    for (pos, (doc_id, sc)) in active.into_iter().enumerate() {
        let rank = match prev_score {
            Some(ps) if (ps - sc).abs() < 1e-12 => prev_rank,
            _ => pos + 1,
        };
        ranks[doc_id] = Some(rank);
        prev_score = Some(sc);
        prev_rank = rank;
    }
    ranks
}

fn compute_group_ranks(scores: &[f64], group_ids: &[String]) -> Vec<Option<usize>> {
    let mut active: Vec<(usize, f64)> = scores
        .iter()
        .enumerate()
        .filter(|&(_, &s)| s > 0.0)
        .map(|(i, &s)| (i, s))
        .collect();
    active.sort_by(|&(ia, sa), &(ib, sb)| {
        sb.partial_cmp(&sa)
            .unwrap_or(Ordering::Equal)
            .then_with(|| group_ids[ia].cmp(&group_ids[ib]))
    });

    let mut ranks = vec![None; scores.len()];
    let mut prev_score: Option<f64> = None;
    let mut prev_rank = 1usize;
    for (pos, (grp_idx, sc)) in active.into_iter().enumerate() {
        let rank = match prev_score {
            Some(ps) if (ps - sc).abs() < 1e-12 => prev_rank,
            _ => pos + 1,
        };
        ranks[grp_idx] = Some(rank);
        prev_score = Some(sc);
        prev_rank = rank;
    }
    ranks
}

// ============================================================================
// HybridSearchIndex
// ============================================================================

struct IndexedDoc {
    group_idx: usize,
    title: String,
    title_folded: String,
    group_meta: String,
    metadata: String,
    exact_aliases_folded: Vec<String>,
    semantic_key: Option<String>,
    prior_boost: i32,
    tie_break: String,
}

/// Reusable multi-channel hybrid retrieval index built once and queried repeatedly with
/// sub-50µs latency in cached workloads or sub-1ms latency in one-shot hub snapshots.
#[allow(dead_code)]
pub struct HybridSearchIndex {
    preset: ScoringPreset,
    docs: Vec<IndexedDoc>,
    group_ids: Vec<String>,
    word_postings: HashMap<String, Vec<PostingEntry>>,
    ngram_postings: HashMap<String, Vec<PostingEntry>>,
    group_word_postings: HashMap<String, Vec<PostingEntry>>,
    group_ngram_postings: HashMap<String, Vec<PostingEntry>>,
}

#[allow(dead_code)]
impl HybridSearchIndex {
    /// Build a hierarchical multi-channel hybrid index over `groups` and `docs`.
    pub fn build(
        preset: ScoringPreset,
        groups: Vec<SearchGroup>,
        docs: Vec<SearchDoc>,
    ) -> Self {
        let weights = preset.weights();
        let n_docs = docs.len();
        let n_groups = groups.len();

        let mut indexed_docs: Vec<IndexedDoc> = Vec::with_capacity(n_docs);
        let mut doc_word_fields: Vec<[Vec<String>; 4]> = Vec::with_capacity(n_docs);
        let mut doc_ngram_fields: Vec<[Vec<String>; 4]> = Vec::with_capacity(n_docs);

        let mut agg_group_titles: Vec<String> = vec![String::new(); n_groups];
        let mut agg_group_bodies: Vec<String> = vec![String::new(); n_groups];

        for doc in docs {
            if doc.group_idx < n_groups {
                if !doc.title.is_empty() {
                    if !agg_group_titles[doc.group_idx].is_empty() {
                        agg_group_titles[doc.group_idx].push(' ');
                    }
                    agg_group_titles[doc.group_idx].push_str(&doc.title);
                }
                if !doc.body.is_empty() {
                    if !agg_group_bodies[doc.group_idx].is_empty() {
                        agg_group_bodies[doc.group_idx].push(' ');
                    }
                    agg_group_bodies[doc.group_idx].push_str(&doc.body);
                }
            }

            let title_tokens = split_identifier_words(&doc.title);
            let group_meta_tokens = split_identifier_words(&doc.group_meta);
            let metadata_tokens = split_identifier_words(&doc.metadata);
            let body_tokens = split_identifier_words(&doc.body);

            doc_word_fields.push([
                stem_words(&title_tokens),
                stem_words(&group_meta_tokens),
                stem_words(&metadata_tokens),
                stem_words(&body_tokens),
            ]);
            doc_ngram_fields.push([
                char_ngrams_from_words(&title_tokens, false),
                char_ngrams_from_words(&group_meta_tokens, false),
                char_ngrams_from_words(&metadata_tokens, false),
                char_ngrams_from_words(&body_tokens, false),
            ]);

            let title_folded = crate::fuzzy::fold_kana_and_case(doc.title.trim());
            let exact_aliases_folded = doc
                .exact_aliases
                .into_iter()
                .map(|a| crate::fuzzy::fold_kana_and_case(a.trim()))
                .filter(|a| !a.is_empty())
                .collect();

            indexed_docs.push(IndexedDoc {
                group_idx: doc.group_idx,
                title: doc.title,
                title_folded,
                group_meta: doc.group_meta,
                metadata: doc.metadata,
                exact_aliases_folded,
                semantic_key: doc.semantic_key,
                prior_boost: doc.prior_boost,
                tie_break: doc.tie_break,
            });
        }

        let mut group_ids: Vec<String> = Vec::with_capacity(n_groups);
        let mut group_word_fields: Vec<[Vec<String>; 4]> = Vec::with_capacity(n_groups);
        let mut group_cjk_fields: Vec<[Vec<String>; 4]> = Vec::with_capacity(n_groups);

        for (g_idx, group) in groups.into_iter().enumerate() {
            let id_title_raw = format!("{} {}", group.id, group.title);
            let mut summary_raw = std::mem::take(&mut agg_group_bodies[g_idx]);
            if !group.extra_terms.is_empty() {
                if !summary_raw.is_empty() {
                    summary_raw.push(' ');
                }
                summary_raw.push_str(&group.extra_terms);
            }
            let titles_raw = std::mem::take(&mut agg_group_titles[g_idx]);

            let f0_tokens = split_identifier_words(&id_title_raw);
            let f1_tokens = split_identifier_words(&group.description);
            let f2_tokens = split_identifier_words(&titles_raw);
            let f3_tokens = split_identifier_words(&summary_raw);

            group_word_fields.push([
                stem_words(&f0_tokens),
                stem_words(&f1_tokens),
                stem_words(&f2_tokens),
                stem_words(&f3_tokens),
            ]);
            group_cjk_fields.push([
                cjk_ngrams_from_words(&f0_tokens, false),
                cjk_ngrams_from_words(&f1_tokens, false),
                cjk_ngrams_from_words(&f2_tokens, false),
                cjk_ngrams_from_words(&f3_tokens, false),
            ]);
            group_ids.push(group.id);
        }

        let word_postings = build_bm25f_postings(&doc_word_fields, weights.bm25f);
        let ngram_postings = build_bm25f_postings(&doc_ngram_fields, weights.ngram);
        let group_word_postings = build_bm25f_postings(&group_word_fields, weights.group);
        let group_ngram_postings = build_bm25f_postings(&group_cjk_fields, weights.group);

        Self {
            preset,
            docs: indexed_docs,
            group_ids,
            word_postings,
            ngram_postings,
            group_word_postings,
            group_ngram_postings,
        }
    }

    /// Build a flat multi-channel hybrid index without hierarchical groups.
    pub fn build_flat(preset: ScoringPreset, docs: Vec<SearchDoc>) -> Self {
        Self::build(preset, Vec::new(), docs)
    }

    /// Number of indexed documents.
    pub fn doc_count(&self) -> usize {
        self.docs.len()
    }

    /// Execute a hybrid query against the index using Reciprocal Rank Fusion (`k = 60`).
    pub fn search(&self, query: &str, opts: &SearchQueryOptions<'_>) -> Vec<SearchHit> {
        let n_docs = self.docs.len();
        if opts.limit == 0 || n_docs == 0 {
            return Vec::new();
        }

        let mask = opts.allowed_mask;
        let is_allowed = |i: usize| -> bool {
            match mask {
                None => true,
                Some(m) => m.get(i).copied().unwrap_or(false),
            }
        };

        let q_trim = query.trim();
        let q_folded = crate::fuzzy::fold_kana_and_case(q_trim);
        if q_folded.is_empty() {
            let mut indices: Vec<usize> = (0..n_docs).filter(|&i| is_allowed(i)).collect();
            if opts.sort_empty_by_prior {
                indices.sort_by(|&a, &b| {
                    self.docs[b]
                        .prior_boost
                        .cmp(&self.docs[a].prior_boost)
                        .then_with(|| self.docs[a].tie_break.cmp(&self.docs[b].tie_break))
                });
            } else {
                indices.sort_by(|&a, &b| self.docs[a].tie_break.cmp(&self.docs[b].tie_break));
            }
            return indices
                .into_iter()
                .take(opts.limit)
                .map(|doc_index| SearchHit {
                    doc_index,
                    exact_match: false,
                    rrf_score: 0.0,
                    score: if opts.sort_empty_by_prior {
                        self.docs[doc_index].prior_boost
                    } else {
                        0
                    },
                })
                .collect();
        }

        let weights = self.preset.weights();
        let q_tokens = split_identifier_words(q_trim);
        let q_words = dedup_preserve_order(stem_words(&q_tokens));
        let q_ngrams = dedup_preserve_order(char_ngrams_from_words(&q_tokens, true));

        // Channel 1: Multi-field Okapi BM25F
        let mut bm25f_scores = vec![0.0f64; n_docs];
        for term in &q_words {
            if let Some(postings) = self.word_postings.get(term) {
                for p in postings {
                    if is_allowed(p.doc_id) {
                        bm25f_scores[p.doc_id] += p.bm25_contrib;
                    }
                }
            }
        }

        // Channel 2: Character N-gram BM25 (ASCII 3-grams, CJK/Kana 2-grams, Romaji expansion)
        let mut ngram_scores = vec![0.0f64; n_docs];
        for gram in &q_ngrams {
            if let Some(postings) = self.ngram_postings.get(gram) {
                for p in postings {
                    if is_allowed(p.doc_id) {
                        ngram_scores[p.doc_id] += p.bm25_contrib;
                    }
                }
            }
        }

        // Channel 3: Coarse-to-fine Hierarchical Group BM25F (MCP-Zero pattern)
        let n_groups = self.group_ids.len();
        let group_ranks: Vec<Option<usize>> = if n_groups > 0 {
            let group_allowed: Option<Vec<bool>> = mask.map(|_| {
                let mut ga = vec![false; n_groups];
                for (i, d) in self.docs.iter().enumerate() {
                    if is_allowed(i) && d.group_idx < n_groups {
                        ga[d.group_idx] = true;
                    }
                }
                ga
            });
            let is_group_allowed = |g: usize| -> bool {
                match &group_allowed {
                    None => true,
                    Some(ga) => ga.get(g).copied().unwrap_or(false),
                }
            };

            let mut group_scores = vec![0.0f64; n_groups];
            for term in &q_words {
                if let Some(postings) = self.group_word_postings.get(term) {
                    for p in postings {
                        if is_group_allowed(p.doc_id) {
                            group_scores[p.doc_id] += p.bm25_contrib;
                        }
                    }
                }
            }
            if !self.group_ngram_postings.is_empty() {
                let q_cjk_ngrams = dedup_preserve_order(cjk_ngrams_from_words(&q_tokens, true));
                for gram in &q_cjk_ngrams {
                    if let Some(postings) = self.group_ngram_postings.get(gram) {
                        for p in postings {
                            if is_group_allowed(p.doc_id) {
                                group_scores[p.doc_id] += 0.5 * p.bm25_contrib;
                            }
                        }
                    }
                }
            }
            compute_group_ranks(&group_scores, &self.group_ids)
        } else {
            Vec::new()
        };

        // Channel 4 (General preset only): Prefix / Acronym / Bilingual Subsequence Fuzzy
        let fuzzy_ranks: Option<Vec<Option<usize>>> = if self.preset == ScoringPreset::General {
            let mut f_scores = vec![0.0f64; n_docs];
            for (i, doc) in self.docs.iter().enumerate() {
                if is_allowed(i)
                    && let Some(sc) = crate::fuzzy::fuzzy_score(
                        q_trim,
                        &doc.title,
                        &doc.group_meta,
                        &doc.metadata,
                    )
                    && sc > 0
                {
                    f_scores[i] = sc as f64;
                }
            }
            Some(compute_doc_ranks(&f_scores, &self.docs))
        } else {
            None
        };

        // Channel 5: Optional Local Dense Semantic Vector Channel
        let dense_ranks: Option<Vec<Option<usize>>> =
            opts.dense_boosts.filter(|b| !b.is_empty()).map(|boosts| {
                let mut d_scores = vec![0.0f64; n_docs];
                for (i, doc) in self.docs.iter().enumerate() {
                    if is_allowed(i)
                        && let Some(ref key) = doc.semantic_key
                        && let Some(&b) = boosts.get(key)
                        && b > 0
                    {
                        d_scores[i] = b as f64;
                    }
                }
                compute_doc_ranks(&d_scores, &self.docs)
            });

        let bm25f_ranks = compute_doc_ranks(&bm25f_scores, &self.docs);
        let ngram_ranks = compute_doc_ranks(&ngram_scores, &self.docs);

        // Reciprocal Rank Fusion (RRF k = 60) + deterministic exact-identifier boost
        let mut hits: Vec<SearchHit> = Vec::new();
        for (i, doc) in self.docs.iter().enumerate() {
            if !is_allowed(i) {
                continue;
            }
            let exact_match = doc.title_folded == q_folded
                || doc.exact_aliases_folded.iter().any(|a| a == &q_folded);

            let mut rrf = 0.0f64;
            if let Some(r) = bm25f_ranks[i] {
                rrf += weights.rrf_bm25f / (RRF_K + r as f64);
            }
            if let Some(r) = ngram_ranks[i] {
                rrf += weights.rrf_ngram / (RRF_K + r as f64);
            }
            if let Some(ref fr) = fuzzy_ranks
                && let Some(r) = fr[i]
            {
                rrf += weights.rrf_fuzzy / (RRF_K + r as f64);
            }
            if let Some(ref dr) = dense_ranks
                && let Some(r) = dr[i]
            {
                rrf += weights.rrf_dense / (RRF_K + r as f64);
            }

            if rrf > 0.0 || exact_match {
                if let Some(Some(gr)) = group_ranks.get(doc.group_idx) {
                    rrf += weights.rrf_group / (RRF_K + *gr as f64);
                }
                let base_rrf_pts = (rrf * 100_000.0).round() as i32;
                let exact_pts = if exact_match { EXACT_MATCH_BONUS_PTS } else { 0 };
                let score = match self.preset {
                    ScoringPreset::Gateway => base_rrf_pts + exact_pts,
                    ScoringPreset::General => {
                        let prefix_pts = if !exact_match && doc.title_folded.starts_with(&q_folded)
                        {
                            GENERAL_TITLE_PREFIX_BONUS_PTS
                        } else {
                            0
                        };
                        let prior_pts = (doc
                            .prior_boost
                            .clamp(GENERAL_PRIOR_MIN, GENERAL_PRIOR_MAX)
                            as f64
                            * GENERAL_PRIOR_SCALE)
                            .round() as i32;
                        base_rrf_pts + exact_pts + prefix_pts + prior_pts
                    }
                };
                hits.push(SearchHit {
                    doc_index: i,
                    exact_match,
                    rrf_score: rrf,
                    score,
                });
            }
        }

        match self.preset {
            ScoringPreset::Gateway => {
                hits.sort_by(|a, b| {
                    b.exact_match
                        .cmp(&a.exact_match)
                        .then_with(|| {
                            b.rrf_score
                                .partial_cmp(&a.rrf_score)
                                .unwrap_or(Ordering::Equal)
                        })
                        .then_with(|| {
                            self.docs[a.doc_index]
                                .tie_break
                                .cmp(&self.docs[b.doc_index].tie_break)
                        })
                });
            }
            ScoringPreset::General => {
                hits.sort_by(|a, b| {
                    b.exact_match
                        .cmp(&a.exact_match)
                        .then_with(|| b.score.cmp(&a.score))
                        .then_with(|| {
                            b.rrf_score
                                .partial_cmp(&a.rrf_score)
                                .unwrap_or(Ordering::Equal)
                        })
                        .then_with(|| {
                            self.docs[a.doc_index]
                                .tie_break
                                .cmp(&self.docs[b.doc_index].tie_break)
                        })
                });
            }
        }

        hits.truncate(opts.limit);
        hits
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn make_doc(
        id: &str,
        group_idx: usize,
        title: &str,
        group_meta: &str,
        metadata: &str,
        body: &str,
    ) -> SearchDoc {
        SearchDoc {
            id: id.to_string(),
            group_idx,
            title: title.to_string(),
            group_meta: group_meta.to_string(),
            metadata: metadata.to_string(),
            body: body.to_string(),
            exact_aliases: Vec::new(),
            semantic_key: Some(id.to_string()),
            prior_boost: 0,
            tie_break: id.to_string(),
        }
    }

    #[test]
    fn bm25f_ranks_title_over_group_over_metadata_over_body() {
        let docs = vec![
            make_doc("d_body", 0, "Alpha Utility", "Tools", "misc", "inspect diagnostics pipeline"),
            make_doc("d_meta", 0, "Beta Utility", "Tools", "inspect diagnostics pipeline", "general helper"),
            make_doc("d_group", 0, "Gamma Utility", "inspect diagnostics pipeline", "misc", "general helper"),
            make_doc("d_title", 0, "inspect diagnostics pipeline", "Tools", "misc", "general helper"),
        ];

        let idx = HybridSearchIndex::build_flat(ScoringPreset::General, docs);
        let hits = idx.search("diagnostics", &SearchQueryOptions::default());
        assert_eq!(hits.len(), 4);
        assert_eq!(hits[0].doc_index, 3, "title match must rank #1");
        assert_eq!(hits[1].doc_index, 2, "group_meta match must rank #2");
        assert_eq!(hits[2].doc_index, 1, "metadata match must rank #3");
        assert_eq!(hits[3].doc_index, 0, "body match must rank #4");
        assert!(hits[0].score > hits[1].score);
        assert!(hits[1].score > hits[2].score);
        assert!(hits[2].score > hits[3].score);
    }

    #[test]
    fn identifier_splitting_and_english_stemming() {
        assert_eq!(
            split_identifier_words("fetchHTTPTimeoutMetrics"),
            vec!["fetch", "http", "timeout", "metrics"]
        );
        assert_eq!(
            split_identifier_words("check_tcp_port-v2"),
            vec!["check", "tcp", "port", "v2"]
        );
        assert_eq!(stem_english_token("ports"), "port");
        assert_eq!(stem_english_token("running"), "run");
        assert_eq!(stem_english_token("queries"), "query");
        assert_eq!(stem_english_token("branches"), "branch");
        assert_eq!(stem_english_token("committed"), "commit");

        let docs = vec![
            make_doc("d0", 0, "fetchHTTPTimeoutMetrics", "net", "port_number", "Monitors active port metrics"),
            make_doc("d1", 0, "list_slow_queries", "db", "min_duration_ms", "Inspect currently run database query"),
            make_doc("d2", 0, "git_branch_list", "git", "remote", "Show local repository branch"),
        ];
        let idx = HybridSearchIndex::build_flat(ScoringPreset::General, docs);

        let h1 = idx.search("http timeout ports", &SearchQueryOptions::default());
        assert_eq!(h1[0].doc_index, 0);

        let h2 = idx.search("running slow query", &SearchQueryOptions::default());
        assert_eq!(h2[0].doc_index, 1);

        let h3 = idx.search("git branches", &SearchQueryOptions::default());
        assert_eq!(h3[0].doc_index, 2);
    }

    #[test]
    fn japanese_cjk_kana_and_romaji_matching() {
        let docs = vec![
            make_doc("clock", 0, "世界時計", "ユーティリティ", "とけい トケイ clock time", "現在時刻とタイムゾーンを表示"),
            make_doc("calc", 0, "計算機", "ユーティリティ", "けいさんき calculator", "四則演算を行う"),
            make_doc("net", 0, "ポート確認", "ネットワーク", "ぽーと tcp port", "ローカルポートの疎通を確認"),
        ];

        for preset in [ScoringPreset::Gateway, ScoringPreset::General] {
            let idx = HybridSearchIndex::build_flat(preset, docs.clone());

            let h_kanji = idx.search("時計", &SearchQueryOptions::default());
            assert_eq!(h_kanji[0].doc_index, 0, "Kanji query failed for {preset:?}");

            let h_hira = idx.search("とけい", &SearchQueryOptions::default());
            assert_eq!(h_hira[0].doc_index, 0, "Hiragana query failed for {preset:?}");

            let h_kata = idx.search("トケイ", &SearchQueryOptions::default());
            assert_eq!(h_kata[0].doc_index, 0, "Katakana query failed for {preset:?}");

            let h_romaji = idx.search("tokei", &SearchQueryOptions::default());
            assert_eq!(h_romaji[0].doc_index, 0, "Romaji query failed for {preset:?}");
        }
    }

    #[test]
    fn general_preset_prefix_acronym_typo_and_heterogeneous_prior_boost() {
        let groups = vec![
            SearchGroup {
                id: "apps".into(),
                title: "Apps".into(),
                description: "Installed macOS applications".into(),
                extra_terms: "app launch".into(),
            },
            SearchGroup {
                id: "services".into(),
                title: "Services".into(),
                description: "Local servers, scripts, and MCP servers".into(),
                extra_terms: "daemon job service".into(),
            },
            SearchGroup {
                id: "mcp".into(),
                title: "MCP Tools".into(),
                description: "Gateway MCP server tools".into(),
                extra_terms: "tool gateway".into(),
            },
            SearchGroup {
                id: "activities".into(),
                title: "Activities".into(),
                description: "Live browser tabs and windows".into(),
                extra_terms: "tab window".into(),
            },
            SearchGroup {
                id: "tasks".into(),
                title: "Tasks".into(),
                description: "System processes and tasks".into(),
                extra_terms: "process cpu memory".into(),
            },
            SearchGroup {
                id: "clipboard".into(),
                title: "Clipboard".into(),
                description: "Recent clipboard snippets".into(),
                extra_terms: "paste copy".into(),
            },
        ];

        let mut slack = make_doc("app:slack", 0, "Slack", "Apps", "chat messaging", "Team chat client");
        slack.prior_boost = 320; // high frecency should NOT beat direct "sa" prefix on Safari!

        let mut svc_running = make_doc(
            "svc:api-prod",
            1,
            "API Server Prod",
            "Services",
            "http server local",
            "Local backend API server",
        );
        svc_running.prior_boost = 220;

        let svc_stopped = make_doc(
            "svc:api-staging",
            1,
            "API Server Staging",
            "Services",
            "http server local",
            "Local backend API server",
        );

        let mut clip_weak_subseq = make_doc(
            "clip:1",
            5,
            "deploy old check report",
            "Clipboard",
            "clipboard paste",
            "Copied snippet from Notes",
        );
        clip_weak_subseq.prior_boost = 10_000; // must be clamped and never beat a multi-channel hit

        let mut clip_partial_stem = make_doc(
            "clip:2",
            5,
            "random note about dockerizing",
            "Clipboard",
            "clipboard paste",
            "Copied snippet from Notes",
        );
        clip_partial_stem.prior_boost = 10_000;

        let docs = vec![
            make_doc("app:safari", 0, "Safari", "Apps", "browser web", "Apple Safari web browser"),
            slack,
            make_doc("app:vscode", 0, "Visual Studio Code", "Apps", "editor ide code", "Source code editor"),
            make_doc("svc:crm", 1, "Colab Runtime Manager", "Services", "jupyter python gpu", "Manage local Colab runtimes"),
            make_doc("mcp:docker", 2, "inspect_docker_containers", "MCP Tools", "container status", "List running Docker containers"),
            make_doc("act:gh", 3, "Pull Request #42 - GitHub", "Activities", "browser tab chrome", "Review pull request"),
            make_doc("task:node", 4, "node (PID 4120)", "Tasks", "process runtime", "JavaScript runtime process"),
            svc_running,
            svc_stopped,
            clip_weak_subseq,
            clip_partial_stem,
        ];

        let idx = HybridSearchIndex::build(ScoringPreset::General, groups, docs);
        assert_eq!(idx.doc_count(), 11);

        // 1. Short 2-char prefix: "sa" -> Safari beats Slack even when Slack has frecency boost
        let h_sa = idx.search("sa", &SearchQueryOptions::default());
        assert_eq!(h_sa[0].doc_index, 0, "Expected Safari #1 for 'sa', got {:?}", h_sa);

        // 2. Acronyms: "vsc" -> Visual Studio Code, "crm" -> Colab Runtime Manager
        let h_vsc = idx.search("vsc", &SearchQueryOptions::default());
        assert_eq!(h_vsc[0].doc_index, 2, "Expected Visual Studio Code #1 for 'vsc'");

        let h_crm = idx.search("crm", &SearchQueryOptions::default());
        assert_eq!(h_crm[0].doc_index, 3, "Expected Colab Runtime Manager #1 for 'crm'");

        // 3. Typo tolerance via Char N-gram + Fuzzy: "dockr" -> inspect_docker_containers
        // (mask out clip_partial_stem which legitimately contains "docker" in its title,
        //  while keeping clip_weak_subseq with prior_boost=10_000 to verify clamping!)
        let typo_mask = [true, true, true, true, true, true, true, true, true, true, false];
        let h_typo = idx.search(
            "dockr",
            &SearchQueryOptions {
                allowed_mask: Some(&typo_mask),
                ..Default::default()
            },
        );
        assert_eq!(h_typo[0].doc_index, 4, "Expected inspect_docker_containers #1 for 'dockr'");

        // 4. Gentle prior_boost breaks ties between closely matched peers (running vs stopped)
        let h_srv = idx.search("api server", &SearchQueryOptions::default());
        assert_eq!(h_srv[0].doc_index, 7, "Running API Server Prod should outrank stopped peer");
        assert_eq!(h_srv[1].doc_index, 8);

        // 5. Extreme prior_boost on partial/weak hit never outranks strong multi-channel or exact match
        let h_strong_docker = idx.search("docker", &SearchQueryOptions::default());
        assert_eq!(
            h_strong_docker[0].doc_index, 4,
            "Strong 3-channel match must beat partial match with huge prior_boost"
        );
        let h_exact_docker = idx.search("inspect_docker_containers", &SearchQueryOptions::default());
        assert_eq!(h_exact_docker[0].doc_index, 4);
        assert!(h_exact_docker[0].exact_match);
    }

    #[test]
    fn allowed_mask_enforces_isolation_and_deterministic_tie_breaking() {
        let groups = vec![
            SearchGroup {
                id: "grp-a".into(),
                title: "Database Alpha".into(),
                description: "SQL database cluster".into(),
                extra_terms: String::new(),
            },
            SearchGroup {
                id: "grp-b".into(),
                title: "Database Beta".into(),
                description: "SQL database cluster".into(),
                extra_terms: String::new(),
            },
        ];

        // Identical text scores across 3 docs; deterministic tie_break orders b -> c -> a
        let mut d0 = make_doc("doc-z", 0, "run_query", "sql", "query", "Execute SQL query");
        d0.tie_break = "z".into();
        let mut d1 = make_doc("doc-a", 1, "run_query", "sql", "query", "Execute SQL query");
        d1.tie_break = "a".into();
        let mut d2 = make_doc("doc-m", 1, "run_query", "sql", "query", "Execute SQL query");
        d2.tie_break = "m".into();

        let idx = HybridSearchIndex::build(ScoringPreset::Gateway, groups, vec![d0, d1, d2]);

        // Unfiltered: exact_match on all 3, identical RRF -> deterministic tie_break order [1("a"), 2("m"), 0("z")]
        let all_hits = idx.search("run_query", &SearchQueryOptions::default());
        assert_eq!(
            all_hits.iter().map(|h| h.doc_index).collect::<Vec<_>>(),
            vec![1, 2, 0]
        );

        // Mask out doc 0 and doc 1 -> ONLY doc 2 returned, and doc 2 gets top-1 rank (not shifted by disallowed docs!)
        let mask = [false, false, true];
        let masked_hits = idx.search(
            "run_query",
            &SearchQueryOptions {
                allowed_mask: Some(&mask),
                ..Default::default()
            },
        );
        assert_eq!(masked_hits.len(), 1);
        assert_eq!(masked_hits[0].doc_index, 2);

        // Compare against a 1-doc standalone index to verify disallowed docs did NOT degrade rank
        // With 1 allowed doc in all active channels, bm25f_rank=1, ngram_rank=1, group_rank=1
        let expected_rrf = (GW_RRF_W_BM25F + GW_RRF_W_NGRAM + GW_RRF_W_GROUP) / (RRF_K + 1.0);
        assert!(
            (masked_hits[0].rrf_score - expected_rrf).abs() < 1e-12,
            "Disallowed docs must not shift ranks: got {} expected {}",
            masked_hits[0].rrf_score,
            expected_rrf
        );

        // Empty query respects allowed_mask and sort_empty_by_prior
        let empty_masked = idx.search(
            "   ",
            &SearchQueryOptions {
                allowed_mask: Some(&[true, false, true]),
                sort_empty_by_prior: false,
                ..Default::default()
            },
        );
        assert_eq!(
            empty_masked.iter().map(|h| h.doc_index).collect::<Vec<_>>(),
            vec![2, 0]
        );
    }

    #[test]
    fn oneshot_200_doc_hub_search_is_fast() {
        let mut docs = Vec::with_capacity(200);
        for i in 0..200 {
            let mut d = make_doc(
                &format!("item:{i:03}"),
                i % 6,
                &format!("Service Tool App Item {i}"),
                "Services Apps MCP",
                &format!("port_{} workspace tag_{}", 8000 + i, i % 10),
                "Background developer service and tool description for latency benchmarking",
            );
            d.prior_boost = (i % 50) as i32 * 4;
            docs.push(d);
        }
        let t0 = Instant::now();
        let idx = HybridSearchIndex::build_flat(ScoringPreset::General, docs);
        let hits = idx.search("service port 8042", &SearchQueryOptions::default());
        let elapsed = t0.elapsed();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].doc_index, 42);
        // Generous ceiling for debug builds; typically < 1ms in release and a few ms in debug
        assert!(
            elapsed.as_millis() < 250,
            "200-doc build+search took unexpectedly long: {elapsed:?}"
        );
    }

    #[test]
    fn dense_vector_channel_retrieves_semantic_matches_and_respects_mask() {
        let docs = vec![
            make_doc("d0", 0, "Alpha", "Tools", "", "Unrelated lexical text"),
            make_doc("d1", 0, "Beta", "Tools", "", "Another unrelated text"),
        ];
        let idx = HybridSearchIndex::build_flat(ScoringPreset::General, docs);

        let mut dense = HashMap::new();
        dense.insert("d0".to_string(), 480);
        dense.insert("d1".to_string(), 320);

        let hits = idx.search(
            "completely different words",
            &SearchQueryOptions {
                dense_boosts: Some(&dense),
                ..Default::default()
            },
        );
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].doc_index, 0);
        assert_eq!(hits[1].doc_index, 1);

        let masked = idx.search(
            "completely different words",
            &SearchQueryOptions {
                allowed_mask: Some(&[false, true]),
                dense_boosts: Some(&dense),
                ..Default::default()
            },
        );
        assert_eq!(masked.len(), 1);
        assert_eq!(masked[0].doc_index, 1);
    }
}
