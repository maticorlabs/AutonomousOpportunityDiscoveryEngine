//! Embedding + clustering of evidence units across sources.
//!
//! Clustering is deterministic: inputs are sorted by evidence id and the
//! algorithm (centroid assignment + refinement + centroid merge) has no
//! randomness, so the same evidence always yields the same clusters.

pub mod embed;
pub mod text;

use aode_domain::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use embed::{build_embedder, embed_evidence, Embedder};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClusterConfig {
    /// "fastembed" (falls back to tfidf if the model can't load) or "tfidf".
    pub embedder: String,
    pub model_cache_dir: String,
    /// Cosine similarity needed to join a cluster, per embedder.
    pub threshold_fastembed: f32,
    pub threshold_tfidf: f32,
    /// Extra similarity needed to merge two cluster centroids.
    pub merge_margin: f32,
    pub refine_iterations: u32,
    /// Clusters smaller than this are discarded (too little evidence).
    pub min_cluster_size: usize,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        ClusterConfig {
            embedder: "fastembed".into(),
            model_cache_dir: "data/models".into(),
            // Average-linkage threshold, calibrated on 597 HN evidence units
            // (random pairs: median cosine 0.52, 99th percentile 0.70).
            threshold_fastembed: 0.68,
            threshold_tfidf: 0.25,
            merge_margin: 0.03,
            refine_iterations: 3,
            min_cluster_size: 3,
        }
    }
}

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub fn normalize(v: &[f32]) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n == 0.0 {
        v.to_vec()
    } else {
        v.iter().map(|x| x / n).collect()
    }
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

fn centroid(vecs: &[&Vec<f32>]) -> Vec<f32> {
    let dims = vecs.first().map(|v| v.len()).unwrap_or(0);
    let mut c = vec![0.0f32; dims];
    for v in vecs {
        for (ci, vi) in c.iter_mut().zip(v.iter()) {
            *ci += vi;
        }
    }
    let n = vecs.len().max(1) as f32;
    c.iter_mut().for_each(|x| *x /= n);
    c
}

/// Average-linkage clustering of unit vectors.
///
/// Similarity of a point to a cluster is `dot(v, mean(members))`, which for
/// unit vectors equals the *average pairwise cosine* to the members. (Cosine
/// to the normalised centroid would drift upward as clusters grow and merge
/// everything into one blob.) Returns groups of indices, each sorted, groups
/// ordered by size desc then first index.
pub fn cluster_indices(vectors: &[Vec<f32>], threshold: f32, merge_margin: f32, iterations: u32) -> Vec<Vec<usize>> {
    let owned: Vec<Vec<f32>> = vectors.iter().map(|v| normalize(v)).collect();
    let vectors = &owned;
    let n = vectors.len();
    if n == 0 {
        return vec![];
    }
    // Pass 1: leader assignment in input order.
    let mut assign: Vec<usize> = vec![0; n];
    let mut centroids: Vec<Vec<f32>> = vec![];
    let mut sums: Vec<(Vec<f32>, usize)> = vec![];
    for (i, v) in vectors.iter().enumerate() {
        let best = centroids
            .iter()
            .enumerate()
            .map(|(k, c)| (k, dot(v, c)))
            .fold(None::<(usize, f32)>, |acc, (k, s)| match acc {
                Some((_, bs)) if bs >= s => acc,
                _ => Some((k, s)),
            });
        match best {
            Some((k, s)) if s >= threshold => {
                assign[i] = k;
                let (sum, cnt) = &mut sums[k];
                for (a, b) in sum.iter_mut().zip(v) {
                    *a += b;
                }
                *cnt += 1;
                centroids[k] = sum.iter().map(|x| x / *cnt as f32).collect();
            }
            _ => {
                assign[i] = centroids.len();
                centroids.push(v.clone());
                sums.push((v.clone(), 1));
            }
        }
    }

    // Refinement: reassign to best centroid, recompute.
    for _ in 0..iterations {
        let mut changed = false;
        for (i, v) in vectors.iter().enumerate() {
            let mut best = (assign[i], dot(v, &centroids[assign[i]]));
            for (k, c) in centroids.iter().enumerate() {
                let s = dot(v, c);
                if s > best.1 + 1e-6 {
                    best = (k, s);
                }
            }
            if best.0 != assign[i] && best.1 >= threshold {
                assign[i] = best.0;
                changed = true;
            }
        }
        let mut groups: BTreeMap<usize, Vec<&Vec<f32>>> = BTreeMap::new();
        for (i, k) in assign.iter().enumerate() {
            groups.entry(*k).or_default().push(&vectors[i]);
        }
        for (k, vs) in groups {
            centroids[k] = centroid(&vs);
        }
        if !changed {
            break;
        }
    }

    // Merge near-duplicate clusters (greedy, deterministic order).
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, k) in assign.iter().enumerate() {
        groups.entry(*k).or_default().push(i);
    }
    let mut keys: Vec<usize> = groups.keys().copied().collect();
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for a in 0..keys.len() {
            for b in (a + 1)..keys.len() {
                let (ka, kb) = (keys[a], keys[b]);
                let ca = centroid(&groups[&ka].iter().map(|&i| &vectors[i]).collect::<Vec<_>>());
                let cb = centroid(&groups[&kb].iter().map(|&i| &vectors[i]).collect::<Vec<_>>());
                if dot(&ca, &cb) >= threshold + merge_margin {
                    let moved = groups.remove(&kb).unwrap();
                    groups.get_mut(&ka).unwrap().extend(moved);
                    keys.remove(b);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }

    let mut out: Vec<Vec<usize>> = groups
        .into_values()
        .map(|mut g| {
            g.sort_unstable();
            g
        })
        .collect();
    out.sort_by(|a, b| b.len().cmp(&a.len()).then(a[0].cmp(&b[0])));
    out
}

pub struct ClusterResult {
    pub cluster: Cluster,
    pub centroid: Vec<f32>,
    /// Supporting members.
    pub members: Vec<EvidenceUnit>,
}

/// Build labelled clusters from supporting evidence and its vectors.
pub fn build_clusters(
    evidence: &[EvidenceUnit],
    vectors: &[Vec<f32>],
    threshold: f32,
    cfg: &ClusterConfig,
) -> Vec<ClusterResult> {
    // Deterministic input order.
    let mut order: Vec<usize> = (0..evidence.len()).collect();
    order.sort_by(|&a, &b| evidence[a].id.cmp(&evidence[b].id));
    let ev: Vec<&EvidenceUnit> = order.iter().map(|&i| &evidence[i]).collect();
    let vs: Vec<Vec<f32>> = order.iter().map(|&i| normalize(&vectors[i])).collect();

    let groups = cluster_indices(&vs, threshold, cfg.merge_margin, cfg.refine_iterations);
    let mut out = vec![];
    for g in groups {
        if g.len() < cfg.min_cluster_size {
            continue;
        }
        let members: Vec<EvidenceUnit> = g.iter().map(|&i| ev[i].clone()).collect();
        let c = centroid(&g.iter().map(|&i| &vs[i]).collect::<Vec<_>>());
        // Medoid = member closest to centroid; it names the cluster.
        let medoid = g
            .iter()
            .copied()
            .max_by(|&a, &b| {
                cosine(&vs[a], &c)
                    .partial_cmp(&cosine(&vs[b], &c))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(ev[b].id.cmp(&ev[a].id))
            })
            .unwrap();
        let statements: Vec<&str> = members.iter().map(|m| m.pain_statement.as_str()).collect();
        let keywords = text::top_keywords(&statements, 6);
        let mut cats: BTreeMap<&str, usize> = BTreeMap::new();
        for m in &members {
            *cats.entry(m.category.as_str()).or_default() += 1;
        }
        let category = cats
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .map(|(c, _)| c.to_string())
            .unwrap_or_else(|| "other".into());
        let label: String = ev[medoid].pain_statement.chars().take(140).collect();
        out.push(ClusterResult {
            cluster: Cluster {
                id: stable_id("c", &[&ev[medoid].id]),
                label,
                category,
                keywords,
                member_ids: members.iter().map(|m| m.id.clone()).collect(),
            },
            centroid: c,
            members,
        });
    }
    out
}

/// Attach disconfirming evidence (e.g. "works fine" workarounds) to the most
/// similar cluster above `threshold`. Returns (cluster index, evidence) pairs.
pub fn attach_to_clusters(
    clusters: &[ClusterResult],
    evidence: &[EvidenceUnit],
    vectors: &[Vec<f32>],
    threshold: f32,
) -> Vec<(usize, EvidenceUnit)> {
    let mut out = vec![];
    for (eu, v) in evidence.iter().zip(vectors) {
        let v = normalize(v);
        let best = clusters
            .iter()
            .enumerate()
            .map(|(k, c)| (k, dot(&v, &c.centroid)))
            .fold(None::<(usize, f32)>, |acc, (k, s)| match acc {
                Some((_, bs)) if bs >= s => acc,
                _ => Some((k, s)),
            });
        if let Some((k, s)) = best {
            if s >= threshold {
                out.push((k, eu.clone()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_obvious_groups_deterministically() {
        let vs = vec![
            vec![1.0, 0.0, 0.0],
            vec![0.0, 1.0, 0.0],
            vec![0.95, 0.05, 0.0],
            vec![0.05, 0.95, 0.0],
            vec![0.9, 0.1, 0.0],
            vec![0.0, 0.0, 1.0],
        ];
        let g = cluster_indices(&vs, 0.9, 0.03, 3);
        assert_eq!(g, vec![vec![0, 2, 4], vec![1, 3], vec![5]]);
        assert_eq!(g, cluster_indices(&vs, 0.9, 0.03, 3));
    }

    #[test]
    fn cosine_basics() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert_eq!(cosine(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 1.0]), 0.0);
    }
}
