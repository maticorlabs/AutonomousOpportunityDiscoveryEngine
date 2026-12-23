//! Static HTML report generator. Output opens from disk with no server:
//! charts are inline SVG generated here, data is embedded as `data.js` in
//! addition to `data.json`.

pub mod assumptions;
pub mod narrative;
pub mod svg;
pub mod verify;

use aode_domain::*;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use minijinja::{context, Environment};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub use narrative::Narrative;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceView {
    pub id: String,
    pub platform: Platform,
    pub platform_label: String,
    pub channel: String,
    pub url: String,
    pub quote: String,
    pub pain_statement: String,
    pub created_at: DateTime<Utc>,
    pub polarity: Polarity,
    pub extractor: String,
    pub intensity: u8,
    pub wtp_mentioned: bool,
}

impl From<&EvidenceUnit> for EvidenceView {
    fn from(e: &EvidenceUnit) -> Self {
        EvidenceView {
            id: e.id.clone(),
            platform: e.platform,
            platform_label: e.platform.label().to_string(),
            channel: e.channel.clone(),
            url: e.url.clone(),
            quote: e.quote.clone(),
            pain_statement: e.pain_statement.clone(),
            created_at: e.created_at,
            polarity: e.polarity,
            extractor: e.extractor.clone(),
            intensity: e.intensity,
            wtp_mentioned: e.wtp_mentioned,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpportunityView {
    pub rank: usize,
    pub cluster_id: String,
    pub label: String,
    pub category: String,
    pub keywords: Vec<String>,
    pub score: OpportunityScore,
    pub supporting: Vec<EvidenceView>,
    pub disconfirming: Vec<EvidenceView>,
    pub competitors: Vec<Competitor>,
    pub assumptions: Vec<String>,
    pub narrative: Narrative,
    pub weekly_series: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterSummary {
    pub cluster_id: String,
    pub label: String,
    pub category: String,
    pub total: f64,
    pub total_before_deductions: f64,
    pub confidence: Confidence,
    pub supporting_count: usize,
    pub platforms: Vec<Platform>,
    pub status: String,
    pub weekly_series: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceCoverage {
    pub source: String,
    pub raw_items: i64,
    pub supporting_units: i64,
    pub disconfirming_units: i64,
    pub fetched_this_run: Option<i64>,
    pub new_this_run: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeatCell {
    pub category: String,
    pub platform: Platform,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportData {
    pub run_id: String,
    pub date: String,
    pub generated_at: DateTime<Utc>,
    pub scoring_version: String,
    pub weights: Weights,
    pub stats: serde_json::Value,
    pub top: Vec<OpportunityView>,
    pub clusters: Vec<ClusterSummary>,
    pub rejected_this_week: Vec<Rejection>,
    pub coverage: Vec<SourceCoverage>,
    pub heatmap: Vec<HeatCell>,
    pub warnings: Vec<String>,
}

fn env() -> Result<Environment<'static>> {
    let mut env = Environment::new();
    env.add_template("base.html", include_str!("../templates/base.html"))?;
    env.add_template("index.html", include_str!("../templates/index.html"))?;
    env.add_template("dashboard.html", include_str!("../templates/dashboard.html"))?;
    env.add_template("opportunity.html", include_str!("../templates/opportunity.html"))?;
    env.add_filter("dim_label", |s: String| Dimension::parse(&s).map(|d| d.label()).unwrap_or("?").to_string());
    env.add_filter("platform_label", |s: String| Platform::parse(&s).map(|p| p.label()).unwrap_or("?").to_string());
    env.add_filter("fmt1", |v: f64| format!("{v:.1}"));
    env.add_filter("fmt2", |v: f64| format!("{v:.2}"));
    env.add_filter("date", |s: String| s.chars().take(10).collect::<String>());
    env.add_filter("pretty", |s: String| {
        let s = s.replace('_', " ");
        let mut c = s.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => s,
        }
    });
    Ok(env)
}

/// Write the static site to `dir` (e.g. `reports/2026-11-27`).
pub fn write_site(dir: &Path, data: &ReportData) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir.join("opportunity"))?;
    let env = env()?;
    let mut written = vec![];

    let json = serde_json::to_string_pretty(data)?;
    let p = dir.join("data.json");
    std::fs::write(&p, &json)?;
    written.push(p);
    // file:// pages can't fetch() data.json, so also expose it as a script.
    let p = dir.join("data.js");
    std::fs::write(&p, format!("window.AODE_DATA = {};\n", serde_json::to_string(data)?))?;
    written.push(p);

    let top_svgs: Vec<String> = data.top.iter().map(|o| svg::score_bars(&o.score, true)).collect();
    let index = env.get_template("index.html")?.render(context! {
        d => data,
        top_svgs => top_svgs,
        page => "index",
        root => ".",
    })?;
    let p = dir.join("index.html");
    std::fs::write(&p, index)?;
    written.push(p);

    let sparks: Vec<String> = data.clusters.iter().map(|c| svg::sparkline(&c.weekly_series, 140, 30)).collect();
    let dashboard = env.get_template("dashboard.html")?.render(context! {
        d => data,
        heatmap_svg => svg::heatmap(&data.heatmap),
        coverage_svg => svg::coverage_bars(&data.coverage),
        trend_svg => svg::trend_lines(&data.top.iter().map(|o| (o.rank, o.label.clone(), o.weekly_series.clone())).collect::<Vec<_>>()),
        sparks => sparks,
        page => "dashboard",
        root => ".",
    })?;
    let p = dir.join("dashboard.html");
    std::fs::write(&p, dashboard)?;
    written.push(p);

    for o in &data.top {
        let html = env
            .get_template("opportunity.html")?
            .render(context! {
                d => data,
                o => o,
                score_svg => svg::score_bars(&o.score, false),
                spark_svg => svg::sparkline(&o.weekly_series, 320, 60),
                page => "opportunity",
                root => "..",
            })
            .with_context(|| format!("rendering {}", o.cluster_id))?;
        let p = dir.join("opportunity").join(format!("{}.html", o.cluster_id));
        std::fs::write(&p, html)?;
        written.push(p);
    }
    Ok(written)
}

#[cfg(test)]
mod tests;
