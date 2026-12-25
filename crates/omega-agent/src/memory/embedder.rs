//! Deterministic text embedder, Unicode/CJK tokenizer, BM25, cosine similarity, and RRF ranking.

use std::collections::{BTreeMap, BTreeSet};

/// Default embedding dimension for the built-in deterministic [`HashedNgramEmbedder`].
pub const DEFAULT_EMBEDDING_DIM: usize = 64;

/// Pluggable text embedding generator (defaults to zero-dependency [`HashedNgramEmbedder`]).
pub trait Embedder: Send + Sync {
    /// Generates an L2-normalized dense vector representation for `text`.
    fn embed(&self, text: &str) -> Vec<f32>;
}

/// Deterministic, zero-dependency 64-dim hashed word + character trigram embedder.
///
/// Produces reproducible L2-normalized vectors for offline hybrid retrieval while
/// allowing external providers (Ollama / OpenAI / Gemini embeddings) to plug in
/// via [`Embedder`].
#[derive(Debug, Clone, Copy)]
pub struct HashedNgramEmbedder {
    dim: usize,
}

impl Default for HashedNgramEmbedder {
    fn default() -> Self {
        Self {
            dim: DEFAULT_EMBEDDING_DIM,
        }
    }
}

impl HashedNgramEmbedder {
    /// Creates an embedder with explicit dimension (clamped to `>= 8`).
    pub fn with_dim(dim: usize) -> Self {
        Self { dim: dim.max(8) }
    }
}

impl Embedder for HashedNgramEmbedder {
    fn embed(&self, text: &str) -> Vec<f32> {
        let mut vec = vec![0.0_f32; self.dim];
        let lower = text.to_lowercase();

        for token in tokenize(&lower) {
            let h = fnv1a_64(token.as_bytes());
            let bucket = (h as usize) % self.dim;
            let sign = if (h >> 63) == 0 { 1.0_f32 } else { -1.0_f32 };
            vec[bucket] += sign * 2.0;
            let bytes = token.as_bytes();
            if bytes.len() >= 3 {
                for tri in bytes.windows(3) {
                    let th = fnv1a_64(tri);
                    let b = (th as usize) % self.dim;
                    let tsign = if (th >> 63) == 0 { 1.0_f32 } else { -1.0_f32 };
                    vec[b] += tsign;
                }
            }
        }

        let norm = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 && norm.is_finite() {
            for v in &mut vec {
                *v /= norm;
            }
        }
        vec
    }
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // Hiragana & Katakana
        | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xAC00..=0xD7AF // Hangul Syllables
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
    )
}

/// Unicode- and CJK-aware tokenizer emitting word tokens (length >= 2) plus
/// unigrams and overlapping bigrams for CJK character runs.
pub(crate) fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    let flush_word = |word: &mut String, out: &mut Vec<String>| {
        if word.chars().count() >= 2 {
            out.push(std::mem::take(word));
        } else {
            word.clear();
        }
    };
    let flush_cjk = |run: &mut Vec<char>, out: &mut Vec<String>| {
        for &ch in run.iter() {
            out.push(ch.to_string());
        }
        for pair in run.windows(2) {
            let mut bi = String::with_capacity(8);
            bi.push(pair[0]);
            bi.push(pair[1]);
            out.push(bi);
        }
        run.clear();
    };

    for ch in text.chars() {
        if is_cjk_char(ch) {
            flush_word(&mut word, &mut tokens);
            cjk_run.push(ch);
        } else if ch.is_alphanumeric() || ch == '_' {
            flush_cjk(&mut cjk_run, &mut tokens);
            word.push(ch);
        } else {
            flush_word(&mut word, &mut tokens);
            flush_cjk(&mut cjk_run, &mut tokens);
        }
    }
    flush_word(&mut word, &mut tokens);
    flush_cjk(&mut cjk_run, &mut tokens);
    tokens
}

pub(crate) fn compute_bm25_scores(query_tokens: &[String], docs: &[Vec<String>]) -> Vec<f64> {
    let n = docs.len() as f64;
    if n == 0.0 || query_tokens.is_empty() {
        return vec![0.0; docs.len()];
    }
    let avg_dl = docs.iter().map(|d| d.len() as f64).sum::<f64>() / n;
    let avg_dl = avg_dl.max(1.0);
    let k1 = 1.5_f64;
    let b = 0.75_f64;

    let unique_query: BTreeSet<&str> = query_tokens.iter().map(String::as_str).collect();
    let mut df: BTreeMap<&str, f64> = BTreeMap::new();
    for &qt in &unique_query {
        let count = docs
            .iter()
            .filter(|doc| doc.iter().any(|t| t == qt))
            .count() as f64;
        df.insert(qt, count);
    }

    docs.iter()
        .map(|doc| {
            let dl = doc.len() as f64;
            let mut score = 0.0;
            for &qt in &unique_query {
                let tf = doc.iter().filter(|t| t.as_str() == qt).count() as f64;
                if tf == 0.0 {
                    continue;
                }
                let doc_freq = df.get(qt).copied().unwrap_or(0.0);
                let idf = ((n - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
                let denom = tf + k1 * (1.0 - b + b * (dl / avg_dl));
                score += idf * ((tf * (k1 + 1.0)) / denom);
            }
            score
        })
        .collect()
}

pub(crate) fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0_f64;
    let mut norm_a = 0.0_f64;
    let mut norm_b = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = f64::from(x);
        let yf = f64::from(y);
        dot += xf * yf;
        norm_a += xf * xf;
        norm_b += yf * yf;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom > 0.0 && denom.is_finite() {
        (dot / denom).clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Tie-aware competition ranking (1-indexed): equal scores receive identical ranks so
/// zero-score entries never receive arbitrary insertion-order preference in RRF.
pub(crate) fn dense_ranks(scores: &[f64]) -> Vec<usize> {
    let mut indexed: Vec<(usize, f64)> = scores
        .iter()
        .copied()
        .map(|s| if s.is_finite() { s } else { f64::NEG_INFINITY })
        .enumerate()
        .collect();
    indexed.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut ranks = vec![scores.len().max(1); scores.len()];
    let mut current_rank = 1usize;
    let mut prev_score: Option<f64> = None;
    for (pos, (orig_idx, score)) in indexed.into_iter().enumerate() {
        if let Some(prev) = prev_score {
            if (prev - score).abs() > 1e-12 {
                current_rank = pos + 1;
            }
        }
        ranks[orig_idx] = current_rank;
        prev_score = Some(score);
    }
    ranks
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
