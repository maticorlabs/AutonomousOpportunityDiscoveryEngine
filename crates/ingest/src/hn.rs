//! Hacker News via the Algolia search API (search_by_date + front page).

use crate::http::Http;
use crate::text::html_to_text;
use aode_domain::{ItemKind, Platform, RawItem};
use anyhow::Result;
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const BASE: &str = "https://hn.algolia.com/api/v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HnConfig {
    pub enabled: bool,
    /// Pain-seeking phrases searched in stories and comments.
    pub queries: Vec<String>,
    pub hits_per_page: u32,
    pub max_pages_per_query: u32,
    pub include_front_page: bool,
    pub include_ask_hn: bool,
}

impl Default for HnConfig {
    fn default() -> Self {
        HnConfig {
            enabled: true,
            queries: [
                "i wish there was",
                "is there a tool",
                "is there an app",
                "frustrated with",
                "looking for a tool",
                "would pay for",
                "hate using",
                "alternative to",
                "pain point",
                "so tedious",
                "still manually",
                "waste hours",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            hits_per_page: 100,
            max_pages_per_query: 3,
            include_front_page: true,
            include_ask_hn: true,
        }
    }
}

#[derive(Debug, Deserialize)]
struct Resp {
    hits: Vec<Hit>,
    #[serde(rename = "nbPages", default)]
    nb_pages: u32,
}

#[derive(Debug, Deserialize)]
struct Hit {
    #[serde(rename = "objectID")]
    object_id: String,
    created_at_i: i64,
    author: Option<String>,
    title: Option<String>,
    story_text: Option<String>,
    comment_text: Option<String>,
    points: Option<i64>,
    num_comments: Option<i64>,
    story_title: Option<String>,
    #[serde(rename = "_tags", default)]
    tags: Vec<String>,
}

fn hit_to_item(h: Hit, fetched_at: DateTime<Utc>) -> Option<RawItem> {
    let is_comment = h.tags.iter().any(|t| t == "comment") || h.comment_text.is_some();
    let (kind, title, body) = if is_comment {
        (ItemKind::Comment, h.story_title.clone(), html_to_text(h.comment_text.as_deref().unwrap_or("")))
    } else {
        (ItemKind::Story, h.title.clone(), html_to_text(h.story_text.as_deref().unwrap_or("")))
    };
    if body.is_empty() && title.as_deref().unwrap_or("").is_empty() {
        return None;
    }
    // For comments, the story title is context only; keep it out of the body
    // but in `title` only when the comment itself is short.
    let title = if kind == ItemKind::Comment && body.len() > 280 { None } else { title };
    Some(RawItem {
        id: RawItem::make_id(Platform::HackerNews, &h.object_id),
        platform: Platform::HackerNews,
        channel: if kind == ItemKind::Comment { "hn/comments".into() } else { "hn/stories".into() },
        kind,
        url: format!("https://news.ycombinator.com/item?id={}", h.object_id),
        author: h.author,
        title,
        body,
        score: h.points.unwrap_or(0),
        num_comments: h.num_comments.unwrap_or(0),
        created_at: Utc.timestamp_opt(h.created_at_i, 0).single()?,
        fetched_at,
        extra: serde_json::json!({}),
    })
}

pub async fn fetch(http: &Http, cfg: &HnConfig, since: DateTime<Utc>) -> Result<(Vec<RawItem>, Vec<String>)> {
    let now = Utc::now();
    let mut items: BTreeMap<String, RawItem> = BTreeMap::new();
    let mut warnings = vec![];
    let since_ts = since.timestamp();

    let mut searches: Vec<(String, String)> = cfg
        .queries
        .iter()
        .map(|q| (q.clone(), "(story,comment)".to_string()))
        .collect();
    if cfg.include_ask_hn {
        searches.push((String::new(), "ask_hn".to_string()));
    }

    for (query, tags) in &searches {
        for page in 0..cfg.max_pages_per_query {
            let url = format!(
                "{BASE}/search_by_date?query={}&tags={}&numericFilters=created_at_i>{since_ts}&hitsPerPage={}&page={page}",
                urlencoding::encode(query),
                urlencoding::encode(tags),
                cfg.hits_per_page
            );
            let what = format!("hn search '{query}' p{page}");
            let v = match http.json(&what, |c| c.get(&url)).await {
                Ok(v) => v,
                Err(e) => {
                    warnings.push(format!("{e:#}"));
                    break;
                }
            };
            let resp: Resp = serde_json::from_value(v)?;
            let n = resp.hits.len();
            for h in resp.hits {
                if let Some(it) = hit_to_item(h, now) {
                    items.insert(it.id.clone(), it);
                }
            }
            if n == 0 || page + 1 >= resp.nb_pages {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }

    if cfg.include_front_page {
        let url = format!("{BASE}/search?tags=front_page&hitsPerPage=60");
        match http.json("hn front page", |c| c.get(&url)).await {
            Ok(v) => {
                let resp: Resp = serde_json::from_value(v)?;
                for h in resp.hits {
                    if let Some(it) = hit_to_item(h, now) {
                        items.insert(it.id.clone(), it);
                    }
                }
            }
            Err(e) => warnings.push(format!("{e:#}")),
        }
    }

    tracing::info!("hn: {} items", items.len());
    Ok((items.into_values().collect(), warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comment_hit() {
        let v = serde_json::json!({
            "hits": [{
                "objectID": "42",
                "created_at_i": 1764000000,
                "author": "pg",
                "comment_text": "I wish there was a tool for &quot;invoices&quot;<p>seriously",
                "story_title": "Ask HN: tools?",
                "_tags": ["comment", "author_pg", "story_1"]
            }],
            "nbPages": 1
        });
        let r: Resp = serde_json::from_value(v).unwrap();
        let it = hit_to_item(r.hits.into_iter().next().unwrap(), Utc::now()).unwrap();
        assert_eq!(it.id, "hacker_news:42");
        assert_eq!(it.kind, ItemKind::Comment);
        assert_eq!(it.body, "I wish there was a tool for \"invoices\"\nseriously");
        assert_eq!(it.title.as_deref(), Some("Ask HN: tools?"));
    }
}
