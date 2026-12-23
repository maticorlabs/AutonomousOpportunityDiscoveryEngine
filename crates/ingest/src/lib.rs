//! Source adapters. Each adapter turns a public API into [`RawItem`]s.
//!
//! Sources are added incrementally (see CLAUDE.md): HN first, then Reddit and
//! Product Hunt. App Store / Google Play / G2 / Indie Hackers are listed in
//! [`SourceId`] but not implemented until extraction quality on the current
//! sources has been validated.

pub mod hn;
pub mod http;
pub mod producthunt;
pub mod reddit;
pub mod text;

use aode_domain::RawItem;
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IngestConfig {
    pub user_agent: String,
    /// Window for nightly incremental fetches.
    pub lookback_days: u32,
    /// Window for `aode backfill`.
    pub backfill_days: u32,
    pub hn: hn::HnConfig,
    pub reddit: reddit::RedditConfig,
    pub product_hunt: producthunt::ProductHuntConfig,
}

impl Default for IngestConfig {
    fn default() -> Self {
        IngestConfig {
            user_agent: "aode/0.1 (autonomous opportunity discovery; local research tool)".into(),
            lookback_days: 7,
            backfill_days: 56,
            hn: Default::default(),
            reddit: Default::default(),
            product_hunt: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceId {
    HackerNews,
    Reddit,
    ProductHunt,
}

impl SourceId {
    pub const ALL: [SourceId; 3] = [SourceId::HackerNews, SourceId::Reddit, SourceId::ProductHunt];

    pub fn as_str(&self) -> &'static str {
        match self {
            SourceId::HackerNews => "hacker_news",
            SourceId::Reddit => "reddit",
            SourceId::ProductHunt => "product_hunt",
        }
    }

    pub fn parse(s: &str) -> Option<SourceId> {
        SourceId::ALL.into_iter().find(|x| x.as_str() == s || (s == "hn" && *x == SourceId::HackerNews) || (s == "ph" && *x == SourceId::ProductHunt))
    }

    pub fn enabled(&self, cfg: &IngestConfig) -> bool {
        match self {
            SourceId::HackerNews => cfg.hn.enabled,
            SourceId::Reddit => cfg.reddit.enabled,
            SourceId::ProductHunt => cfg.product_hunt.enabled,
        }
    }
}

/// Outcome of fetching one source.
pub struct FetchOutcome {
    pub source: SourceId,
    pub items: Vec<RawItem>,
    /// Non-fatal problems (e.g. one subreddit failed).
    pub warnings: Vec<String>,
}

pub async fn fetch(source: SourceId, cfg: &IngestConfig, since: DateTime<Utc>) -> Result<FetchOutcome> {
    let client = http::Http::new(&cfg.user_agent)?;
    let (items, warnings) = match source {
        SourceId::HackerNews => hn::fetch(&client, &cfg.hn, since).await?,
        SourceId::Reddit => reddit::fetch(&client, &cfg.reddit, since).await?,
        SourceId::ProductHunt => producthunt::fetch(&client, &cfg.product_hunt, since).await?,
    };
    Ok(FetchOutcome { source, items, warnings })
}
