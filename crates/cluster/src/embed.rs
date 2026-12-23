//! Embedders: local fastembed (bge-small, cached in SQLite) or a
//! deterministic hashed TF-IDF fallback that needs no model download.

use crate::text::tokens;
use crate::ClusterConfig;
use aode_domain::EvidenceUnit;
use aode_store::Store;
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub trait Embedder: Send {
    /// Stable id used as the embedding cache key.
    fn id(&self) -> String;
    /// Whether vectors depend only on the text (cacheable) or on the corpus.
    fn cacheable(&self) -> bool;
    /// Similarity threshold appropriate for this embedder.
    fn threshold(&self, cfg: &ClusterConfig) -> f32;
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
}

// ------------------------------------------------------------------ TF-IDF

pub struct TfIdf {
    pub dims: usize,
}

fn bucket(token: &str, dims: usize) -> usize {
    let h = Sha256::digest(token.as_bytes());
    (u64::from_le_bytes([h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]]) % dims as u64) as usize
}

impl Embedder for TfIdf {
    fn id(&self) -> String {
        format!("tfidf-hash{}", self.dims)
    }
    fn cacheable(&self) -> bool {
        false
    }
    fn threshold(&self, cfg: &ClusterConfig) -> f32 {
        cfg.threshold_tfidf
    }
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let docs: Vec<Vec<String>> = texts
            .iter()
            .map(|t| {
                // unigrams + bigrams
                let toks = tokens(t);
                let mut out = toks.clone();
                out.extend(toks.windows(2).map(|w| format!("{}_{}", w[0], w[1])));
                out
            })
            .collect();
        let n = docs.len().max(1) as f32;
        let mut df: HashMap<&str, usize> = HashMap::new();
        for d in &docs {
            let mut seen: Vec<&str> = d.iter().map(|s| s.as_str()).collect();
            seen.sort_unstable();
            seen.dedup();
            for t in seen {
                *df.entry(t).or_default() += 1;
            }
        }
        Ok(docs
            .iter()
            .map(|d| {
                let mut v = vec![0.0f32; self.dims];
                let mut tf: HashMap<&str, f32> = HashMap::new();
                for t in d {
                    *tf.entry(t.as_str()).or_default() += 1.0;
                }
                for (t, c) in tf {
                    let idf = ((1.0 + n) / (1.0 + df[t] as f32)).ln() + 1.0;
                    v[bucket(t, self.dims)] += (1.0 + c.ln()) * idf;
                }
                let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm > 0.0 {
                    v.iter_mut().for_each(|x| *x /= norm);
                }
                v
            })
            .collect())
    }
}

// ------------------------------------------------------------------ fastembed

#[cfg(feature = "fastembed")]
pub struct FastEmbed {
    model: fastembed::TextEmbedding,
}

#[cfg(feature = "fastembed")]
impl FastEmbed {
    pub fn new(cache_dir: &str) -> Result<FastEmbed> {
        std::fs::create_dir_all(cache_dir)?;
        let opts = fastembed::InitOptions::new(fastembed::EmbeddingModel::BGESmallENV15)
            .with_cache_dir(std::path::PathBuf::from(cache_dir))
            .with_show_download_progress(true);
        let model = fastembed::TextEmbedding::try_new(opts)?;
        Ok(FastEmbed { model })
    }
}

#[cfg(feature = "fastembed")]
impl Embedder for FastEmbed {
    fn id(&self) -> String {
        "fastembed:bge-small-en-v1.5".into()
    }
    fn cacheable(&self) -> bool {
        true
    }
    fn threshold(&self, cfg: &ClusterConfig) -> f32 {
        cfg.threshold_fastembed
    }
    #[allow(unused_mut)]
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let mut model = &mut self.model;
        let v = model.embed(texts.to_vec(), Some(32))?;
        Ok(v)
    }
}

/// Build the configured embedder, falling back to TF-IDF on failure.
pub fn build_embedder(cfg: &ClusterConfig) -> Box<dyn Embedder> {
    if cfg.embedder == "fastembed" {
        #[cfg(feature = "fastembed")]
        match FastEmbed::new(&cfg.model_cache_dir) {
            Ok(f) => return Box::new(f),
            Err(e) => tracing::warn!("fastembed unavailable ({e:#}); falling back to TF-IDF"),
        }
        #[cfg(not(feature = "fastembed"))]
        tracing::warn!("built without the `fastembed` feature; using TF-IDF");
    }
    Box::new(TfIdf { dims: 1024 })
}

/// Emotion/filler words removed before embedding so clusters form around
/// *what* the problem is, not how annoyed people sound about it.
const EMOTION: &[&str] = &[
    "frustrated", "frustrating", "frustrates", "frustration", "annoying", "annoyed", "annoys", "annoyance",
    "hate", "hates", "hated", "tedious", "painful", "pain", "nightmare", "struggle", "struggling", "wish",
    "really", "so", "very", "extremely", "incredibly", "increasingly", "just", "honestly", "sometimes", "always",
    "i", "i'm", "im", "i've", "ive", "me", "my", "myself", "we", "our", "you", "it's", "its",
];

pub fn embed_text(eu: &EvidenceUnit) -> String {
    let cleaned: Vec<&str> = eu
        .pain_statement
        .split_whitespace()
        .filter(|w| {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_lowercase();
            !EMOTION.contains(&w.as_str())
        })
        .collect();
    if cleaned.len() >= 3 {
        cleaned.join(" ")
    } else {
        eu.pain_statement.clone()
    }
}

/// Embed evidence units, using the SQLite cache for cacheable embedders.
pub fn embed_evidence(store: &Store, embedder: &mut dyn Embedder, evidence: &[EvidenceUnit]) -> Result<Vec<Vec<f32>>> {
    if !embedder.cacheable() {
        let texts: Vec<String> = evidence.iter().map(embed_text).collect();
        return embedder.embed(&texts);
    }
    let model = embedder.id();
    let mut out: Vec<Option<Vec<f32>>> = Vec::with_capacity(evidence.len());
    let mut missing: Vec<usize> = vec![];
    for (i, eu) in evidence.iter().enumerate() {
        // Key includes a text hash so re-extracted statements are re-embedded.
        let key = format!("{}#{}", eu.id, &aode_domain::content_hash(&embed_text(eu))[..12]);
        match store.embedding_get(&key, &model)? {
            Some(v) => out.push(Some(v)),
            None => {
                out.push(None);
                missing.push(i);
            }
        }
    }
    if !missing.is_empty() {
        tracing::info!("embedding {} new evidence units with {model}", missing.len());
        for chunk in missing.chunks(64) {
            let texts: Vec<String> = chunk.iter().map(|&i| embed_text(&evidence[i])).collect();
            let vecs = embedder.embed(&texts)?;
            for (&i, v) in chunk.iter().zip(vecs) {
                let key = format!("{}#{}", evidence[i].id, &aode_domain::content_hash(&embed_text(&evidence[i]))[..12]);
                store.embedding_put(&key, &model, &v)?;
                out[i] = Some(v);
            }
        }
    }
    Ok(out.into_iter().map(|v| v.unwrap_or_default()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cosine;

    #[test]
    fn tfidf_similar_texts_are_closer() {
        let mut e = TfIdf { dims: 512 };
        let v = e
            .embed(&[
                "reconciling invoices manually takes hours".into(),
                "manually reconciling invoices is slow".into(),
                "my android launcher drains battery".into(),
            ])
            .unwrap();
        assert!(cosine(&v[0], &v[1]) > cosine(&v[0], &v[2]));
        // deterministic
        let v2 = e
            .embed(&[
                "reconciling invoices manually takes hours".into(),
                "manually reconciling invoices is slow".into(),
                "my android launcher drains battery".into(),
            ])
            .unwrap();
        assert_eq!(v, v2);
    }
}
