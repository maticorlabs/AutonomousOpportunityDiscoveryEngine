//! Evidence extraction: raw item -> structured [`EvidenceUnit`]s.
//!
//! Two extractors share one output schema ([`Extraction`]):
//! * `ollama` – local LLM with JSON-schema constrained output (preferred);
//! * `rules`  – deterministic regex heuristics (fallback, and for items over
//!   the per-run LLM budget).
//!
//! The extractor only fills fields. Scores are computed later in Rust.

pub mod ollama;
pub mod prefilter;
pub mod prose;
pub mod rules;

use aode_domain::*;
use aode_store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtractConfig {
    /// "ollama" (falls back to rules when unreachable) or "rules".
    pub mode: String,
    pub ollama_url: String,
    pub model: String,
    /// LLM budget per run; remaining candidates use the rules extractor and
    /// are upgraded on later nights (results are cached by content hash).
    pub max_llm_items_per_run: usize,
    pub max_input_chars: usize,
    pub request_timeout_secs: u64,
    /// Minimum prefilter score for an item to be considered at all.
    pub min_prefilter_score: u32,
    /// Minimum prefilter score for the rules extractor to emit evidence.
    pub rules_min_score: u32,
}

impl Default for ExtractConfig {
    fn default() -> Self {
        ExtractConfig {
            mode: "ollama".into(),
            ollama_url: std::env::var("OLLAMA_HOST")
                .map(|h| if h.starts_with("http") { h } else { format!("http://{h}") })
                .unwrap_or_else(|_| "http://localhost:11434".into()),
            model: "qwen2.5:7b".into(),
            max_llm_items_per_run: 40,
            max_input_chars: 1500,
            request_timeout_secs: 600,
            min_prefilter_score: 1,
            rules_min_score: 2,
        }
    }
}

/// Shared extraction schema (LLM JSON output and rules output).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Extraction {
    pub is_pain_point: bool,
    pub pain_statement: String,
    pub quote: String,
    pub intensity: u8,
    pub recurring: bool,
    pub willing_to_pay: bool,
    pub price_usd: Option<f64>,
    pub workaround: Option<String>,
    /// "none" | "painful" | "works_fine"
    pub workaround_sentiment: String,
    pub hours_lost_per_week: Option<f64>,
    pub money_spent_usd_per_month: Option<f64>,
    pub existing_tools: Vec<String>,
    pub category: String,
    /// subset of "regulated" | "hardware" | "integrations" | "data_heavy"
    pub complexity: Vec<String>,
}

fn norm_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Ensure the quote is verbatim from the source; otherwise fall back to a
/// rules-selected sentence. Guards against hallucinated quotes.
pub fn verified_quote(candidate: &str, text: &str) -> String {
    let c = candidate.trim().trim_matches('"');
    if c.len() >= 12 && norm_ws(text).contains(&norm_ws(c)) {
        return c.to_string();
    }
    rules::best_sentence(text)
}

/// Small local models sometimes emit the *string* "null"/"none"/"n/a"
/// instead of JSON null.
fn is_nullish(s: &str) -> bool {
    matches!(s.trim().to_lowercase().as_str(), "" | "null" | "none" | "n/a" | "na" | "unknown" | "nil" | "-")
}

impl Extraction {
    /// Normalise "null"-like strings produced by the LLM.
    pub fn sanitized(mut self) -> Extraction {
        if is_nullish(&self.pain_statement) {
            self.pain_statement.clear();
        }
        if is_nullish(&self.quote) {
            self.quote.clear();
        }
        if self.workaround.as_deref().is_some_and(is_nullish) {
            self.workaround = None;
        }
        self.existing_tools.retain(|t| !is_nullish(t));
        self.complexity.retain(|t| !is_nullish(t));
        if is_nullish(&self.category) {
            self.category = "other".into();
        }
        self
    }

    /// Convert into evidence units for `item`. Produces a supporting unit when
    /// the item is a pain point, and a disconfirming unit when an existing
    /// workaround is described as working fine.
    pub fn into_evidence(self, item: &RawItem, extractor: &str) -> Vec<EvidenceUnit> {
        let mut s = self.sanitized();
        // A "pain point" with no statement and no usable quote is noise.
        if s.is_pain_point && s.pain_statement.is_empty() && s.quote.is_empty() {
            s.is_pain_point = false;
        }
        s.into_evidence_inner(item, extractor)
    }

    fn into_evidence_inner(self, item: &RawItem, extractor: &str) -> Vec<EvidenceUnit> {
        let text = item.full_text();
        let quote = verified_quote(&self.quote, &text);
        let pain_statement = if self.pain_statement.trim().is_empty() {
            quote.clone()
        } else {
            self.pain_statement.trim().chars().take(240).collect()
        };
        let sentiment = match self.workaround_sentiment.as_str() {
            "painful" => WorkaroundSentiment::Painful,
            "works_fine" | "adequate" => WorkaroundSentiment::Adequate,
            _ => WorkaroundSentiment::None,
        };
        let flags: Vec<ComplexityFlag> = self
            .complexity
            .iter()
            .filter_map(|c| match c.as_str() {
                "regulated" => Some(ComplexityFlag::Regulated),
                "hardware" => Some(ComplexityFlag::Hardware),
                "integrations" => Some(ComplexityFlag::Integrations),
                "data_heavy" => Some(ComplexityFlag::DataHeavy),
                _ => None,
            })
            .collect::<HashSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let mut flags = flags;
        flags.sort_by_key(|f| format!("{f:?}"));
        let positive = |x: Option<f64>| x.filter(|v| v.is_finite() && *v > 0.0);
        let mut tools: Vec<String> = self
            .existing_tools
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| t.len() >= 2 && t.len() <= 40)
            .collect();
        tools.sort();
        tools.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

        let base = EvidenceUnit {
            id: EvidenceUnit::make_id(&item.id, "extract"),
            raw_item_id: item.id.clone(),
            platform: item.platform,
            channel: item.channel.clone(),
            url: item.url.clone(),
            author: item.author.clone(),
            created_at: item.created_at,
            polarity: Polarity::Supporting,
            quote: quote.chars().take(600).collect(),
            pain_statement,
            intensity: self.intensity.clamp(1, 5),
            frequency_hint: self.recurring,
            wtp_mentioned: self.willing_to_pay,
            wtp_amount_usd: positive(self.price_usd).filter(|_| self.willing_to_pay),
            workaround: self.workaround.clone().filter(|w| !w.trim().is_empty()),
            workaround_sentiment: sentiment,
            time_cost_hours_per_week: positive(self.hours_lost_per_week).map(|h| h.min(80.0)),
            money_cost_usd_per_month: positive(self.money_spent_usd_per_month),
            competitors_mentioned: tools,
            category: normalize_category(&self.category),
            engagement: (item.score.max(0) + item.num_comments.max(0)).min(u32::MAX as i64) as u32,
            complexity_flags: flags,
            signal: None,
            extractor: extractor.to_string(),
        };

        let mut out = vec![];
        if sentiment == WorkaroundSentiment::Adequate {
            let w = base.workaround.clone().unwrap_or_else(|| "existing workaround".into());
            let mut d = base.clone();
            d.id = EvidenceUnit::make_id(&item.id, "extract:adequate");
            d.polarity = Polarity::Disconfirming;
            d.signal = Some(SignalKind::AdequateWorkaround { workaround: w });
            out.push(d);
        }
        if self.is_pain_point {
            out.push(base);
        }
        out
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ExtractStats {
    pub llm_available: bool,
    pub llm_extractor: Option<String>,
    pub candidates: usize,
    pub llm_processed: usize,
    pub llm_cache_hits: usize,
    pub llm_failures: usize,
    pub rules_processed: usize,
    pub evidence_written: usize,
    pub disconfirming_written: usize,
    pub skipped_low_signal: usize,
}

/// Run extraction over pending raw items created since `since`.
pub async fn run_extraction(store: &Store, cfg: &ExtractConfig, since: DateTime<Utc>) -> Result<ExtractStats> {
    let mut stats = ExtractStats::default();
    let llm = if cfg.mode == "ollama" {
        match ollama::Ollama::connect(cfg).await {
            Ok(o) => Some(o),
            Err(e) => {
                tracing::warn!("ollama unavailable ({e:#}); using rules extractor only");
                None
            }
        }
    } else {
        None
    };
    stats.llm_available = llm.is_some();
    stats.llm_extractor = llm.as_ref().map(|l| l.extractor_id());

    let write = |item: &RawItem, ex: Extraction, extractor: &str, stats: &mut ExtractStats| -> Result<()> {
        let eus = ex.into_evidence(item, extractor);
        store.delete_evidence_for_raw_except(&item.id, None)?;
        for eu in &eus {
            store.upsert_evidence(eu)?;
            if eu.is_supporting() {
                stats.evidence_written += 1;
            } else {
                stats.disconfirming_written += 1;
            }
        }
        store.log_extraction(&item.id, extractor, !eus.is_empty())?;
        Ok(())
    };

    // 1. LLM pass over the highest-signal candidates.
    let mut llm_done: HashSet<String> = HashSet::new();
    if let Some(llm) = &llm {
        let id = llm.extractor_id();
        let mut pending: Vec<(u32, RawItem)> = store
            .raw_items_pending(&id, since)?
            .into_iter()
            .map(|it| (prefilter::pain_score(&it.full_text()), it))
            .filter(|(s, _)| *s >= cfg.min_prefilter_score)
            .collect();
        stats.candidates = pending.len();
        pending.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then((b.1.score + b.1.num_comments).cmp(&(a.1.score + a.1.num_comments)))
                .then(a.1.id.cmp(&b.1.id))
        });
        let mut budget = cfg.max_llm_items_per_run;
        for (_, item) in pending {
            let hash = item.content_hash();
            let cached = store.cache_get(&hash, &id)?;
            let ex: Extraction = match cached {
                Some(j) => {
                    stats.llm_cache_hits += 1;
                    serde_json::from_str(&j)?
                }
                None => {
                    if budget == 0 {
                        continue;
                    }
                    budget -= 1;
                    match llm.extract(&item).await {
                        Ok(ex) => {
                            store.cache_put(&hash, &id, &serde_json::to_string(&ex)?)?;
                            stats.llm_processed += 1;
                            ex
                        }
                        Err(e) => {
                            tracing::warn!("llm extraction failed for {}: {e:#}", item.id);
                            stats.llm_failures += 1;
                            continue;
                        }
                    }
                }
            };
            write(&item, ex, &id, &mut stats)?;
            llm_done.insert(item.id.clone());
            tracing::info!(
                "extracted {} via LLM ({} processed, budget left {budget})",
                item.id,
                stats.llm_processed
            );
        }
    }

    // 2. Rules pass for everything else not already handled by the LLM.
    let llm_seen: HashSet<String> = match &llm {
        Some(l) => store.extracted_ids(&l.extractor_id())?,
        None => store.extracted_ids_with_prefix("ollama:")?,
    };
    for item in store.raw_items_pending(rules::RULES_ID, since)? {
        if llm_done.contains(&item.id) || llm_seen.contains(&item.id) {
            continue;
        }
        let text = item.full_text();
        let score = prefilter::pain_score(&text);
        if score < cfg.rules_min_score {
            stats.skipped_low_signal += 1;
            store.log_extraction(&item.id, rules::RULES_ID, false)?;
            continue;
        }
        let ex = rules::extract(&text, score);
        stats.rules_processed += 1;
        write(&item, ex, rules::RULES_ID, &mut stats)?;
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str) -> RawItem {
        RawItem {
            id: "reddit:t3_x".into(),
            platform: Platform::Reddit,
            channel: "r/SaaS".into(),
            kind: ItemKind::Post,
            url: "https://reddit.com/x".into(),
            author: Some("bob".into()),
            title: None,
            body: text.into(),
            score: 10,
            num_comments: 5,
            created_at: Utc::now(),
            fetched_at: Utc::now(),
            extra: serde_json::json!({}),
        }
    }

    #[test]
    fn hallucinated_quote_is_replaced() {
        let text = "Reconciling invoices by hand is a nightmare. I waste 5 hours a week on it.";
        let q = verified_quote("This sentence is not in the text at all", text);
        assert!(text.contains(&q), "{q}");
        assert_eq!(verified_quote("reconciling invoices by hand", text), "reconciling invoices by hand");
    }

    #[test]
    fn adequate_workaround_creates_disconfirming_unit() {
        let ex = Extraction {
            is_pain_point: false,
            pain_statement: "tracking invoices".into(),
            quote: "I just use a spreadsheet and it works fine".into(),
            intensity: 1,
            workaround: Some("spreadsheet".into()),
            workaround_sentiment: "works_fine".into(),
            category: "finance_accounting".into(),
            ..Default::default()
        };
        let it = item("Honestly I just use a spreadsheet and it works fine for tracking invoices.");
        let eus = ex.into_evidence(&it, "test");
        assert_eq!(eus.len(), 1);
        assert_eq!(eus[0].polarity, Polarity::Disconfirming);
        assert!(matches!(eus[0].signal, Some(SignalKind::AdequateWorkaround { .. })));
    }

    #[test]
    fn string_nulls_from_llm_are_removed() {
        let ex = Extraction {
            is_pain_point: true,
            pain_statement: "Synology file permissions are confusing".into(),
            quote: "null".into(),
            intensity: 3,
            workaround: Some("null".into()),
            workaround_sentiment: "none".into(),
            existing_tools: vec!["null".into(), "Synology".into()],
            category: "null".into(),
            ..Default::default()
        };
        let eus = ex.into_evidence(&item("Synology does weird things with file permissions all the time."), "t");
        assert_eq!(eus[0].competitors_mentioned, vec!["Synology".to_string()]);
        assert_eq!(eus[0].workaround, None);
        assert_eq!(eus[0].category, "other");
        assert!(eus[0].quote.contains("Synology"));
    }

    #[test]
    fn pain_point_fields_are_sanitised() {
        let ex = Extraction {
            is_pain_point: true,
            pain_statement: "invoices".into(),
            quote: "nope".into(),
            intensity: 9,
            willing_to_pay: false,
            price_usd: Some(20.0),
            hours_lost_per_week: Some(-3.0),
            existing_tools: vec!["QuickBooks".into(), "quickbooks".into(), "x".into()],
            category: "Finance Accounting".into(),
            complexity: vec!["regulated".into(), "regulated".into(), "bogus".into()],
            ..Default::default()
        };
        let eus = ex.into_evidence(&item("Invoices are painful and I hate it."), "test");
        let e = &eus[0];
        assert_eq!(e.intensity, 5);
        assert_eq!(e.wtp_amount_usd, None); // price without WTP is ignored
        assert_eq!(e.time_cost_hours_per_week, None);
        assert_eq!(e.competitors_mentioned, vec!["QuickBooks".to_string()]);
        assert_eq!(e.category, "finance_accounting");
        assert_eq!(e.complexity_flags, vec![ComplexityFlag::Regulated]);
        assert_eq!(e.engagement, 15);
    }
}
