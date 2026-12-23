//! End-to-end nightly pipeline:
//! ingest → extract → embed/cluster → gate → falsify → score → rank →
//! narrate → static report → verify.

pub mod config;
pub mod validate;

use aode_cluster::{attach_to_clusters, build_clusters, build_embedder, embed_evidence};
use aode_domain::*;
use aode_falsify::Falsifier;
use aode_ingest::SourceId;
use aode_report::{
    assumptions::{assumptions, AssumptionContext},
    narrative, ClusterSummary, EvidenceView, HeatCell, OpportunityView, ReportData, SourceCoverage,
};
use aode_score::{rank_cmp, score, weekly_series, ScoringInput, ScoringParams};
use aode_store::Store;
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, SubsecRound, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub use config::AppConfig;

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    /// Skip fetching; analyse what is already in the database.
    pub skip_ingest: bool,
    /// Fetch `backfill_days` instead of `lookback_days`.
    pub backfill: bool,
    /// Restrict ingestion to these sources (empty = all enabled).
    pub sources: Vec<SourceId>,
    pub trigger: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSummary {
    pub run_id: String,
    pub report_dir: String,
    pub top: Vec<(String, String, f64)>,
    pub checks: Vec<aode_report::verify::Check>,
    pub stats: serde_json::Value,
}

struct Candidate {
    cluster: Cluster,
    supporting: Vec<EvidenceUnit>,
    /// Disconfirming evidence attached from extraction ("works fine").
    attached: Vec<EvidenceUnit>,
    falsification: Vec<EvidenceUnit>,
    competitors: Vec<Competitor>,
    falsified: bool,
    score: Option<OpportunityScore>,
}

impl Candidate {
    fn all_evidence(&self) -> Vec<EvidenceUnit> {
        let mut v = self.supporting.clone();
        v.extend(self.attached.iter().cloned());
        v.extend(self.falsification.iter().cloned());
        let mut seen = BTreeSet::new();
        v.retain(|e| seen.insert(e.id.clone()));
        v
    }
}

fn score_of(evidence: &[EvidenceUnit], cfg: &AppConfig, now: DateTime<Utc>) -> OpportunityScore {
    score(&ScoringInput { evidence, weights: &cfg.weights, params: &cfg.scoring, now })
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

pub async fn run_pipeline(store: &Store, cfg: &AppConfig, opts: &RunOptions) -> Result<RunSummary> {
    let now = Utc::now().trunc_subsecs(0);
    let run_id = format!("run_{}", now.format("%Y%m%d_%H%M%S"));
    let initial = serde_json::json!({ "scoring_params": cfg.scoring });
    store.create_run(&run_id, now, if opts.trigger.is_empty() { "cli" } else { opts.trigger.as_str() }, &cfg.weights, &initial)?;
    tracing::info!("=== {run_id} started ===");

    match run_inner(store, cfg, opts, &run_id, now).await {
        Ok(summary) => {
            store.finish_run(&run_id, "succeeded", Some(&summary.report_dir), &summary.stats, None)?;
            tracing::info!("=== {run_id} succeeded → {} ===", summary.report_dir);
            Ok(summary)
        }
        Err(e) => {
            let msg = format!("{e:#}");
            store.finish_run(&run_id, "failed", None, &initial, Some(&msg))?;
            tracing::error!("=== {run_id} failed: {msg} ===");
            Err(e)
        }
    }
}

async fn run_inner(
    store: &Store,
    cfg: &AppConfig,
    opts: &RunOptions,
    run_id: &str,
    now: DateTime<Utc>,
) -> Result<RunSummary> {
    let mut warnings: Vec<String> = vec![];
    let mut stats = serde_json::Map::new();
    stats.insert("scoring_params".into(), serde_json::to_value(&cfg.scoring)?);

    // ------------------------------------------------------------ 1. ingest
    if !opts.skip_ingest {
        let days = if opts.backfill { cfg.ingest.backfill_days } else { cfg.ingest.lookback_days };
        let since = now - Duration::days(days as i64);
        for source in SourceId::ALL {
            if !source.enabled(&cfg.ingest) || (!opts.sources.is_empty() && !opts.sources.contains(&source)) {
                continue;
            }
            tracing::info!("ingest: {} since {}", source.as_str(), since.date_naive());
            match aode_ingest::fetch(source, &cfg.ingest, since).await {
                Ok(out) => {
                    let new = store.upsert_raw_items(&out.items)?;
                    let err = if out.warnings.is_empty() { None } else { Some(out.warnings.join(" | ")) };
                    store.record_source_fetch(run_id, source.as_str(), out.items.len(), new, err.as_deref())?;
                    for w in out.warnings {
                        tracing::warn!("{}: {w}", source.as_str());
                        warnings.push(format!("{}: {w}", source.as_str()));
                    }
                    tracing::info!("ingest: {} fetched {} ({} new)", source.as_str(), out.items.len(), new);
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    store.record_source_fetch(run_id, source.as_str(), 0, 0, Some(&msg))?;
                    warnings.push(format!("{}: {msg}", source.as_str()));
                }
            }
        }
    }

    // ------------------------------------------------------------ 2. extract
    let window_start = now - Duration::days(cfg.analysis_window_days as i64);
    let ex_stats = aode_extract::run_extraction(store, &cfg.extract, window_start).await?;
    tracing::info!("extract: {ex_stats:?}");
    if !ex_stats.llm_available && cfg.extract.mode == "ollama" {
        warnings.push("Ollama was unavailable, so all extraction used the rules-based extractor.".into());
    }
    stats.insert("extraction".into(), serde_json::to_value(&ex_stats)?);

    // ------------------------------------------------------------ 3. cluster
    let all_ev = store.evidence_since(window_start, None)?;
    let supporting: Vec<EvidenceUnit> = all_ev.iter().filter(|e| e.is_supporting()).cloned().collect();
    let extracted_dis: Vec<EvidenceUnit> = all_ev
        .iter()
        .filter(|e| !e.is_supporting() && matches!(e.signal, Some(SignalKind::AdequateWorkaround { .. })))
        .cloned()
        .collect();
    tracing::info!("cluster: {} supporting, {} extracted-disconfirming", supporting.len(), extracted_dis.len());

    let mut embedder = build_embedder(&cfg.cluster);
    let threshold = embedder.threshold(&cfg.cluster);
    stats.insert("embedder".into(), embedder.id().into());
    // Embed everything in one call so corpus-dependent embedders (TF-IDF)
    // share one vocabulary.
    let mut to_embed = supporting.clone();
    to_embed.extend(extracted_dis.iter().cloned());
    let vecs = embed_evidence(store, embedder.as_mut(), &to_embed)?;
    let (sup_vecs, dis_vecs) = vecs.split_at(supporting.len());
    let clusters = build_clusters(&supporting, sup_vecs, threshold, &cfg.cluster);
    let attached = attach_to_clusters(&clusters, &extracted_dis, dis_vecs, threshold);
    tracing::info!("cluster: {} clusters (≥{} members)", clusters.len(), cfg.cluster.min_cluster_size);

    let mut cands: Vec<Candidate> = clusters
        .into_iter()
        .map(|c| Candidate {
            cluster: c.cluster,
            supporting: c.members,
            attached: vec![],
            falsification: vec![],
            competitors: vec![],
            falsified: false,
            score: None,
        })
        .collect();
    for (k, eu) in attached {
        cands[k].attached.push(eu);
    }

    // ------------------------------------------------------------ 4. gate
    let mut rejections: Vec<Rejection> = vec![];
    let reject = |c: &Candidate, reason: String, total: Option<f64>| Rejection {
        run_id: run_id.to_string(),
        cluster_id: c.cluster.id.clone(),
        label: c.cluster.label.clone(),
        reason,
        total,
        created_at: now,
    };
    let mut eligible: Vec<Candidate> = vec![];
    // Rejected clusters are persisted too (evidence snapshot + score), so
    // rejections are auditable and reproducible via `aode rescore`.
    let persist_rejected = |c: &Candidate, s: &OpportunityScore| -> Result<()> {
        store.save_cluster(run_id, &c.cluster, &c.all_evidence())?;
        store.save_competitors(run_id, &c.cluster.id, &c.competitors)?;
        store.save_score(run_id, &c.cluster.id, s, None)
    };
    for c in cands {
        let platforms: BTreeSet<Platform> = c.supporting.iter().map(|e| e.platform).collect();
        let pre = score_of(&c.all_evidence(), cfg, now);
        if platforms.len() < cfg.ranking.min_platforms || c.supporting.len() < cfg.ranking.min_supporting {
            persist_rejected(&c, &pre)?;
        }
        if platforms.len() < cfg.ranking.min_platforms {
            let names: Vec<&str> = platforms.iter().map(|p| p.label()).collect();
            rejections.push(reject(
                &c,
                format!(
                    "Single-platform evidence: all {} came from {}. At least {} platforms are required.",
                    plural(c.supporting.len(), "evidence unit"),
                    names.join(", "),
                    cfg.ranking.min_platforms
                ),
                Some(pre.total),
            ));
            continue;
        }
        if c.supporting.len() < cfg.ranking.min_supporting {
            rejections.push(reject(
                &c,
                format!("Too little evidence: {}, minimum is {}.", plural(c.supporting.len(), "unit"), cfg.ranking.min_supporting),
                Some(pre.total),
            ));
            continue;
        }
        let mut c = c;
        c.score = Some(pre);
        eligible.push(c);
    }
    stats.insert("clusters".into(), (eligible.len() + rejections.len()).into());

    // ------------------------------------------------------------ 5. falsify
    eligible.sort_by(|a, b| rank_cmp((a.cluster.id.as_str(), a.score.as_ref().unwrap()), (b.cluster.id.as_str(), b.score.as_ref().unwrap())));
    if cfg.falsify.enabled {
        let falsifier = Falsifier::new(&cfg.falsify, &cfg.scoring, &cfg.ingest.user_agent)?;
        let launches = store.launches_since(now - Duration::days(365))?;
        let n = eligible.len().min(cfg.falsify.max_clusters);
        for (i, c) in eligible.iter_mut().take(n).enumerate() {
            tracing::info!("falsify {}/{n}: {}", i + 1, c.cluster.label);
            let r = falsifier.check(&c.cluster, &c.supporting, &launches, now).await;
            for eu in &r.disconfirming {
                store.upsert_evidence(eu)?;
            }
            for note in r.notes.iter().filter(|n| n.contains("failed")) {
                warnings.push(format!("falsify [{}]: {note}", c.cluster.label));
            }
            c.falsification = r.disconfirming;
            c.competitors = r.competitors;
            c.falsified = true;
        }
    }

    // ------------------------------------------------------------ 6. score & rank
    for c in eligible.iter_mut() {
        c.score = Some(score_of(&c.all_evidence(), cfg, now));
    }
    let mut ranked: Vec<Candidate> = vec![];
    let mut unchecked: Vec<Candidate> = vec![];
    for c in eligible {
        let s = c.score.as_ref().unwrap();
        if s.total < cfg.ranking.min_total_score {
            let mut reason = format!("Score {:.1} is below the {:.0} threshold", s.total, cfg.ranking.min_total_score);
            if !s.deductions.is_empty() {
                reason.push_str(&format!(
                    ". Falsification removed {:.1} points before weighting (largest: {})",
                    s.total_deducted(),
                    s.deductions.iter().max_by(|a, b| a.applied.total_cmp(&b.applied)).map(|d| d.reason.as_str()).unwrap_or("")
                ));
            }
            let weakest = s
                .dimensions
                .iter()
                .min_by(|a, b| a.value.total_cmp(&b.value))
                .map(|d| format!(". Weakest dimension: {} {:.1}", d.dimension.label(), d.value))
                .unwrap_or_default();
            reason.push_str(&weakest);
            reason.push('.');
            persist_rejected(&c, s)?;
            rejections.push(reject(&c, reason, Some(s.total)));
        } else if c.falsified || !cfg.falsify.enabled {
            ranked.push(c);
        } else {
            unchecked.push(c);
        }
    }
    ranked.sort_by(|a, b| rank_cmp((a.cluster.id.as_str(), a.score.as_ref().unwrap()), (b.cluster.id.as_str(), b.score.as_ref().unwrap())));

    // ------------------------------------------------------------ 7. persist
    for (i, c) in ranked.iter().enumerate() {
        store.save_cluster(run_id, &c.cluster, &c.all_evidence())?;
        store.save_competitors(run_id, &c.cluster.id, &c.competitors)?;
        store.save_score(run_id, &c.cluster.id, c.score.as_ref().unwrap(), Some(i as i64 + 1))?;
    }
    for c in &unchecked {
        store.save_cluster(run_id, &c.cluster, &c.all_evidence())?;
        store.save_score(run_id, &c.cluster.id, c.score.as_ref().unwrap(), None)?;
    }
    for r in &rejections {
        store.save_rejection(r)?;
    }

    // ------------------------------------------------------------ 8. narrate
    let llm = if cfg.llm_prose && cfg.extract.mode == "ollama" {
        aode_extract::ollama::Ollama::connect(&cfg.extract).await.ok()
    } else {
        None
    };
    let mut top: Vec<OpportunityView> = vec![];
    for (i, c) in ranked.iter().take(cfg.ranking.top_n).enumerate() {
        let s = c.score.clone().unwrap();
        let mut sup = c.supporting.clone();
        // Most intense, most engaged evidence first; deterministic.
        sup.sort_by(|a, b| b.intensity.cmp(&a.intensity).then(b.engagement.cmp(&a.engagement)).then(a.id.cmp(&b.id)));
        let mut narrative = narrative::template(&c.cluster.label, &s, &sup, &c.competitors);
        if let Some(llm) = &llm {
            let brief = narrative::llm_brief(&c.cluster.label, &s, &sup, &c.competitors);
            tracing::info!("narrate {}/{}: {}", i + 1, cfg.ranking.top_n, c.cluster.label);
            match aode_extract::prose::write_narrative(llm, &brief).await {
                Ok(n) if !n.summary.is_empty() && n.mvp_scope.len() >= 2 && n.validation_steps.len() >= 2 => {
                    narrative = aode_report::Narrative {
                        title: if n.title.trim().is_empty() { narrative.title } else { n.title },
                        summary: n.summary,
                        mvp_scope: n.mvp_scope,
                        validation_steps: n.validation_steps,
                        author: n.author,
                    };
                }
                Ok(_) => tracing::warn!("LLM narrative incomplete; using template"),
                Err(e) => tracing::warn!("LLM narrative failed ({e:#}); using template"),
            }
        }
        store.save_narrative(run_id, &c.cluster.id, &serde_json::to_value(&narrative)?)?;
        let assumptions = assumptions(&AssumptionContext {
            label: &c.cluster.label,
            score: &s,
            supporting: &sup,
            competitors: &c.competitors,
        });
        let mut dis: Vec<EvidenceUnit> = c.attached.iter().chain(c.falsification.iter()).cloned().collect();
        dis.sort_by(|a, b| a.id.cmp(&b.id));
        dis.dedup_by(|a, b| a.id == b.id);
        top.push(OpportunityView {
            rank: i + 1,
            cluster_id: c.cluster.id.clone(),
            label: c.cluster.label.clone(),
            category: c.cluster.category.clone(),
            keywords: c.cluster.keywords.clone(),
            weekly_series: weekly_series(&c.supporting, now, cfg.scoring.trend_weeks),
            score: s,
            supporting: sup.iter().map(EvidenceView::from).collect(),
            disconfirming: dis.iter().map(EvidenceView::from).collect(),
            competitors: c.competitors.clone(),
            assumptions,
            narrative,
        });
    }

    // ------------------------------------------------------------ 9. report
    let mut clusters: Vec<ClusterSummary> = vec![];
    for (i, c) in ranked.iter().enumerate() {
        clusters.push(summary(c, if i < cfg.ranking.top_n { "top" } else { "ranked" }, cfg, now));
    }
    for c in &unchecked {
        clusters.push(summary(c, "not falsified (over check budget)", cfg, now));
    }

    let raw_counts = store.count_raw_by_platform()?;
    let ev_counts = store.evidence_count()?;
    let fetches = store.source_fetches(run_id)?;
    let coverage: Vec<SourceCoverage> = [Platform::HackerNews, Platform::Reddit, Platform::ProductHunt, Platform::AppStore, Platform::GitHub]
        .iter()
        .map(|p| {
            let f = fetches.iter().find(|f| f.0 == p.as_str());
            SourceCoverage {
                source: p.as_str().into(),
                raw_items: raw_counts.get(p.as_str()).copied().unwrap_or(0),
                supporting_units: ev_counts.get(&format!("{}/supporting", p.as_str())).copied().unwrap_or(0),
                disconfirming_units: ev_counts.get(&format!("{}/disconfirming", p.as_str())).copied().unwrap_or(0),
                fetched_this_run: f.map(|f| f.1),
                new_this_run: f.map(|f| f.2),
                error: f.and_then(|f| f.3.clone()),
            }
        })
        .collect();

    let mut heat: BTreeMap<(String, Platform), usize> = BTreeMap::new();
    for e in &supporting {
        *heat.entry((e.category.clone(), e.platform)).or_default() += 1;
    }
    let heatmap = heat.into_iter().map(|((category, platform), count)| HeatCell { category, platform, count }).collect();

    let raw_in_window = store.raw_items_since(window_start)?.len();
    let deductions_applied: usize = ranked
        .iter()
        .chain(unchecked.iter())
        .map(|c| c.score.as_ref().unwrap().deductions.iter().filter(|d| d.applied > 0.0).count())
        .sum();
    stats.insert("raw_items_in_window".into(), raw_in_window.into());
    stats.insert("window_days".into(), cfg.analysis_window_days.into());
    stats.insert("supporting_evidence".into(), supporting.len().into());
    stats.insert("scored".into(), (ranked.len() + unchecked.len()).into());
    stats.insert("rejected".into(), rejections.len().into());
    stats.insert("deductions_applied".into(), deductions_applied.into());

    let date = now.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string();
    let data = ReportData {
        run_id: run_id.to_string(),
        date: date.clone(),
        generated_at: Utc::now().trunc_subsecs(0),
        scoring_version: SCORING_VERSION.into(),
        weights: cfg.weights.clone(),
        stats: serde_json::Value::Object(stats.clone()),
        top,
        clusters,
        rejected_this_week: {
            // Latest rejection per cluster (several runs a day re-reject the
            // same cluster; cluster ids are stable via the medoid evidence).
            let mut seen = BTreeSet::new();
            let mut v = store.rejections_since(now - Duration::days(7))?;
            v.retain(|r| seen.insert(r.cluster_id.clone()));
            v
        },
        coverage,
        heatmap,
        warnings,
    };
    let dir = PathBuf::from(&cfg.reports_dir).join(&date);
    aode_report::write_site(&dir, &data).with_context(|| format!("writing report to {}", dir.display()))?;

    // ------------------------------------------------------------ 10. verify
    let checks = aode_report::verify::verify(&data, Some(&dir));
    for c in &checks {
        if c.passed {
            tracing::info!("verify ✓ {} — {}", c.name, c.detail);
        } else {
            tracing::warn!("verify ✗ {} — {}", c.name, c.detail);
        }
    }
    stats.insert("verify".into(), serde_json::to_value(&checks)?);

    Ok(RunSummary {
        run_id: run_id.to_string(),
        report_dir: dir.display().to_string(),
        top: data.top.iter().map(|o| (o.cluster_id.clone(), o.narrative.title.clone(), o.score.total)).collect(),
        checks,
        stats: serde_json::Value::Object(stats),
    })
}

fn summary(c: &Candidate, status: &str, cfg: &AppConfig, now: DateTime<Utc>) -> ClusterSummary {
    let s = c.score.as_ref().unwrap();
    ClusterSummary {
        cluster_id: c.cluster.id.clone(),
        label: c.cluster.label.clone(),
        category: c.cluster.category.clone(),
        total: s.total,
        total_before_deductions: s.total_before_deductions,
        confidence: s.confidence,
        supporting_count: s.supporting_count,
        platforms: s.platforms.clone(),
        status: status.into(),
        weekly_series: weekly_series(&c.supporting, now, cfg.scoring.trend_weeks),
    }
}

/// Recompute every stored score of a run from its evidence snapshot and the
/// run's weights/params. Returns (cluster_id, stored, recomputed).
pub fn rescore(store: &Store, run_id: &str) -> Result<Vec<(String, f64, f64)>> {
    let run = store.get_run(run_id)?.with_context(|| format!("run {run_id} not found"))?;
    let params: ScoringParams = run
        .stats
        .get("scoring_params")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let stored: BTreeMap<String, OpportunityScore> =
        store.load_scores(run_id)?.into_iter().map(|s| (s.cluster_id, s.score)).collect();
    let mut out = vec![];
    for (cluster, members) in store.load_clusters(run_id)? {
        let Some(old) = stored.get(&cluster.id) else { continue };
        let new = score(&ScoringInput { evidence: &members, weights: &run.weights, params: &params, now: run.started_at });
        if &new != old {
            tracing::warn!("rescore mismatch for {}: stored {} vs {}", cluster.id, old.total, new.total);
        }
        out.push((cluster.id, old.total, new.total));
    }
    Ok(out)
}

/// Re-render HTML from a report directory's data.json.
pub fn rerender(dir: &std::path::Path) -> Result<()> {
    let s = std::fs::read_to_string(dir.join("data.json")).context("reading data.json")?;
    let data: ReportData = serde_json::from_str(&s)?;
    aode_report::write_site(dir, &data)?;
    Ok(())
}
