//! Reddit JSON API. Uses OAuth (client credentials) when
//! `REDDIT_CLIENT_ID` / `REDDIT_CLIENT_SECRET` are set, otherwise the public
//! `.json` endpoints (heavily rate-limited; may return 403 on some networks).

use crate::http::Http;
use aode_domain::{ItemKind, Platform, RawItem};
use anyhow::{Context, Result};
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubredditConfig {
    pub name: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RedditConfig {
    pub enabled: bool,
    pub max_pages_per_sub: u32,
    /// Fetch top-level comments for the N most-discussed posts per subreddit.
    pub comment_posts_per_sub: u32,
    pub request_delay_ms: u64,
    // Kept last so TOML serialisation emits plain values before tables.
    pub subreddits: Vec<SubredditConfig>,
}

impl Default for RedditConfig {
    fn default() -> Self {
        // Staged rollout: validate extraction quality per source before
        // enabling the next (CLAUDE.md). The remaining v1 subreddits are listed
        // but disabled until validated.
        let subs = [
            ("SaaS", true),
            ("SomebodyMakeThis", true),
            ("startups", true),
            ("AppIdeas", true),
            ("androidapps", false),
            ("macapps", false),
            ("healthIT", false),
            ("RealEstateTechnology", false),
        ];
        RedditConfig {
            enabled: true,
            subreddits: subs
                .iter()
                .map(|(n, e)| SubredditConfig { name: n.to_string(), enabled: *e })
                .collect(),
            max_pages_per_sub: 3,
            comment_posts_per_sub: 8,
            request_delay_ms: 2000,
        }
    }
}

#[derive(Debug, Deserialize)]
struct Listing {
    data: ListingData,
}
#[derive(Debug, Deserialize)]
struct ListingData {
    children: Vec<Child>,
    after: Option<String>,
}
#[derive(Debug, Deserialize)]
struct Child {
    kind: String,
    data: serde_json::Value,
}

struct Auth {
    token: Option<String>,
}

impl Auth {
    fn base(&self) -> &'static str {
        if self.token.is_some() {
            "https://oauth.reddit.com"
        } else {
            "https://www.reddit.com"
        }
    }
    fn suffix(&self) -> &'static str {
        if self.token.is_some() {
            ""
        } else {
            ".json"
        }
    }
    fn apply(&self, rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(t) => rb.bearer_auth(t),
            None => rb,
        }
    }
}

async fn authenticate(http: &Http) -> Result<Auth> {
    let (Ok(id), Ok(secret)) = (std::env::var("REDDIT_CLIENT_ID"), std::env::var("REDDIT_CLIENT_SECRET")) else {
        tracing::warn!("reddit: REDDIT_CLIENT_ID/SECRET not set – using public .json endpoints");
        return Ok(Auth { token: None });
    };
    let v = http
        .json("reddit oauth", |c| {
            c.post("https://www.reddit.com/api/v1/access_token")
                .basic_auth(&id, Some(&secret))
                .form(&[("grant_type", "client_credentials")])
        })
        .await?;
    let token = v
        .get("access_token")
        .and_then(|t| t.as_str())
        .context("reddit oauth: no access_token")?
        .to_string();
    Ok(Auth { token: Some(token) })
}

fn post_to_item(d: &serde_json::Value, fetched_at: DateTime<Utc>) -> Option<RawItem> {
    let id = d.get("id")?.as_str()?;
    let sub = d.get("subreddit")?.as_str()?;
    let created = d.get("created_utc")?.as_f64()? as i64;
    if d.get("stickied").and_then(|v| v.as_bool()).unwrap_or(false) {
        return None;
    }
    let title = d.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let body = d.get("selftext").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if body == "[removed]" || body == "[deleted]" {
        return None;
    }
    let permalink = d.get("permalink").and_then(|v| v.as_str()).unwrap_or("");
    Some(RawItem {
        id: RawItem::make_id(Platform::Reddit, &format!("t3_{id}")),
        platform: Platform::Reddit,
        channel: format!("r/{sub}"),
        kind: ItemKind::Post,
        url: format!("https://www.reddit.com{permalink}"),
        author: d.get("author").and_then(|v| v.as_str()).map(String::from),
        title: Some(title),
        body,
        score: d.get("score").and_then(|v| v.as_i64()).unwrap_or(0),
        num_comments: d.get("num_comments").and_then(|v| v.as_i64()).unwrap_or(0),
        created_at: Utc.timestamp_opt(created, 0).single()?,
        fetched_at,
        extra: serde_json::json!({}),
    })
}

fn comment_to_item(d: &serde_json::Value, post: &RawItem, fetched_at: DateTime<Utc>) -> Option<RawItem> {
    let id = d.get("id")?.as_str()?;
    let body = d.get("body")?.as_str()?.trim().to_string();
    if body.len() < 40 || body == "[removed]" || body == "[deleted]" {
        return None;
    }
    let author = d.get("author").and_then(|v| v.as_str()).map(String::from);
    if author.as_deref() == Some("AutoModerator") {
        return None;
    }
    let created = d.get("created_utc")?.as_f64()? as i64;
    let permalink = d.get("permalink").and_then(|v| v.as_str()).unwrap_or("");
    Some(RawItem {
        id: RawItem::make_id(Platform::Reddit, &format!("t1_{id}")),
        platform: Platform::Reddit,
        channel: post.channel.clone(),
        kind: ItemKind::Comment,
        url: format!("https://www.reddit.com{permalink}"),
        author,
        title: post.title.clone(),
        body,
        score: d.get("score").and_then(|v| v.as_i64()).unwrap_or(0),
        num_comments: 0,
        created_at: Utc.timestamp_opt(created, 0).single()?,
        fetched_at,
        extra: serde_json::json!({ "post_id": post.id }),
    })
}

pub async fn fetch(http: &Http, cfg: &RedditConfig, since: DateTime<Utc>) -> Result<(Vec<RawItem>, Vec<String>)> {
    let auth = authenticate(http).await?;
    let now = Utc::now();
    let delay = Duration::from_millis(cfg.request_delay_ms);
    let mut out = vec![];
    let mut warnings = vec![];

    for sub in cfg.subreddits.iter().filter(|s| s.enabled) {
        let mut after: Option<String> = None;
        let mut posts: Vec<RawItem> = vec![];
        'pages: for _ in 0..cfg.max_pages_per_sub {
            let mut url = format!("{}/r/{}/new{}?limit=100&raw_json=1", auth.base(), sub.name, auth.suffix());
            if let Some(a) = &after {
                url.push_str(&format!("&after={a}"));
            }
            let v = match http.json(&format!("reddit r/{}", sub.name), |c| auth.apply(c.get(&url))).await {
                Ok(v) => v,
                Err(e) => {
                    warnings.push(format!("{e:#}"));
                    break;
                }
            };
            let listing: Listing = serde_json::from_value(v).context("reddit listing")?;
            for ch in &listing.data.children {
                if ch.kind != "t3" {
                    continue;
                }
                if let Some(it) = post_to_item(&ch.data, now) {
                    if it.created_at < since {
                        break 'pages;
                    }
                    posts.push(it);
                }
            }
            after = listing.data.after;
            if after.is_none() {
                break;
            }
            tokio::time::sleep(delay).await;
        }

        // Top-level comments on the most-discussed posts.
        let mut by_comments: Vec<&RawItem> = posts.iter().filter(|p| p.num_comments >= 3).collect();
        by_comments.sort_by(|a, b| b.num_comments.cmp(&a.num_comments).then(a.id.cmp(&b.id)));
        let mut comments = vec![];
        for post in by_comments.into_iter().take(cfg.comment_posts_per_sub as usize) {
            tokio::time::sleep(delay).await;
            let pid = post.id.trim_start_matches("reddit:t3_");
            let url = format!("{}/comments/{pid}{}?limit=50&depth=1&raw_json=1", auth.base(), auth.suffix());
            match http.json(&format!("reddit comments {pid}"), |c| auth.apply(c.get(&url))).await {
                Ok(serde_json::Value::Array(parts)) if parts.len() == 2 => {
                    if let Ok(l) = serde_json::from_value::<Listing>(parts[1].clone()) {
                        for ch in l.data.children.iter().filter(|c| c.kind == "t1") {
                            if let Some(it) = comment_to_item(&ch.data, post, now) {
                                comments.push(it);
                            }
                        }
                    }
                }
                Ok(_) => warnings.push(format!("reddit comments {pid}: unexpected shape")),
                Err(e) => warnings.push(format!("{e:#}")),
            }
        }
        tracing::info!("reddit r/{}: {} posts, {} comments", sub.name, posts.len(), comments.len());
        out.extend(posts);
        out.extend(comments);
        tokio::time::sleep(delay).await;
    }
    Ok((out, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_post() {
        let d = serde_json::json!({
            "id": "abc", "subreddit": "SaaS", "created_utc": 1764000000.0,
            "title": "Is there a tool for X?", "selftext": "I hate doing X manually",
            "permalink": "/r/SaaS/comments/abc/x/", "author": "bob", "score": 12, "num_comments": 4
        });
        let it = post_to_item(&d, Utc::now()).unwrap();
        assert_eq!(it.id, "reddit:t3_abc");
        assert_eq!(it.channel, "r/SaaS");
        assert_eq!(it.full_text(), "Is there a tool for X?\n\nI hate doing X manually");
    }

    #[test]
    fn skips_removed_and_stickied() {
        let removed = serde_json::json!({"id":"a","subreddit":"SaaS","created_utc":1.0,"selftext":"[removed]"});
        assert!(post_to_item(&removed, Utc::now()).is_none());
        let sticky = serde_json::json!({"id":"a","subreddit":"SaaS","created_utc":1.0,"stickied":true});
        assert!(post_to_item(&sticky, Utc::now()).is_none());
    }
}
