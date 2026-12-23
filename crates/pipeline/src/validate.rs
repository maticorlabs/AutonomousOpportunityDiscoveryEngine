//! Per-source extraction validation (CLAUDE.md: validate extraction quality
//! per source before enabling the next). Fetches a source, extracts a sample
//! and writes a Markdown review sheet for a human to grade.

use crate::AppConfig;
use aode_extract::{ollama::Ollama, prefilter::pain_score, rules, Extraction};
use aode_ingest::SourceId;
use aode_store::Store;
use anyhow::Result;
use chrono::{Duration, Utc};
use std::fmt::Write;
use std::path::PathBuf;

pub struct ValidationReport {
    pub path: PathBuf,
    pub fetched: usize,
    pub candidates: usize,
    pub sampled: usize,
    pub pain_points: usize,
    pub extractor: String,
}

pub async fn validate_source(store: &Store, cfg: &AppConfig, source: SourceId, sample: usize) -> Result<ValidationReport> {
    let since = Utc::now() - Duration::days(cfg.ingest.lookback_days as i64);
    let out = aode_ingest::fetch(source, &cfg.ingest, since).await?;
    store.upsert_raw_items(&out.items)?;
    let fetched = out.items.len();

    let mut cands: Vec<(u32, &aode_domain::RawItem)> = out
        .items
        .iter()
        .filter(|i| i.kind != aode_domain::ItemKind::Launch)
        .map(|i| (pain_score(&i.full_text()), i))
        .filter(|(s, _)| *s >= cfg.extract.min_prefilter_score)
        .collect();
    let candidates = cands.len();
    cands.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.id.cmp(&b.1.id)));

    let llm = if cfg.extract.mode == "ollama" { Ollama::connect(&cfg.extract).await.ok() } else { None };
    let extractor = llm.as_ref().map(|l| l.extractor_id()).unwrap_or_else(|| rules::RULES_ID.to_string());

    let mut md = String::new();
    let _ = writeln!(md, "# Extraction validation: {} ({})\n", source.as_str(), Utc::now().format("%Y-%m-%d %H:%M UTC"));
    let _ = writeln!(md, "- Extractor: `{extractor}`\n- Fetched: {fetched} items (last {} days)\n- Prefilter candidates: {candidates}\n", cfg.ingest.lookback_days);
    for w in &out.warnings {
        let _ = writeln!(md, "- ⚠ {w}");
    }
    let _ = writeln!(md, "\nGrade each item: **correct / partially / wrong**. Enable the next source once ≥80% are correct.\n");

    let mut pain = 0;
    let mut sampled = 0;
    for (score, item) in cands.into_iter().take(sample) {
        let hash = item.content_hash();
        let ex: Extraction = match &llm {
            Some(l) => match store.cache_get(&hash, &extractor)? {
                Some(j) => serde_json::from_str(&j)?,
                None => match l.extract(item).await {
                    Ok(ex) => {
                        store.cache_put(&hash, &extractor, &serde_json::to_string(&ex)?)?;
                        ex
                    }
                    Err(e) => {
                        let _ = writeln!(md, "### {} — LLM error: {e:#}\n", item.id);
                        continue;
                    }
                },
            },
            None => rules::extract(&item.full_text(), score),
        };
        sampled += 1;
        if ex.is_pain_point {
            pain += 1;
        }
        let text: String = item.full_text().chars().take(700).collect();
        let _ = writeln!(md, "---\n### {} · prefilter {score} · [source]({})\n", item.id, item.url);
        let _ = writeln!(md, "> {}\n", text.replace('\n', "\n> "));
        let _ = writeln!(md, "```json\n{}\n```\n", serde_json::to_string_pretty(&ex)?);
        let _ = writeln!(md, "Grade: ☐ correct ☐ partially ☐ wrong\n");
        tracing::info!("validated {sampled}/{sample}: {}", item.id);
    }
    let _ = writeln!(md, "\n**Summary:** {pain}/{sampled} sampled items extracted as pain points.");

    let dir = PathBuf::from("data/validation");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}-{}.md", source.as_str(), Utc::now().format("%Y%m%d-%H%M")));
    std::fs::write(&path, md)?;
    Ok(ValidationReport { path, fetched, candidates, sampled, pain_points: pain, extractor })
}
