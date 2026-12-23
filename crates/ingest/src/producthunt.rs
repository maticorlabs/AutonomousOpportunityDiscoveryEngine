//! Product Hunt GraphQL API v2 (needs `PRODUCTHUNT_TOKEN`). Launches are stored
//! as `Launch` items (used for competitor lookup); comments as `Comment` items
//! (used for pain extraction).

use crate::http::Http;
use crate::text::html_to_text;
use aode_domain::{ItemKind, Platform, RawItem};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

const ENDPOINT: &str = "https://api.producthunt.com/v2/api/graphql";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProductHuntConfig {
    pub enabled: bool,
    pub posts_per_page: u32,
    pub max_pages: u32,
    pub comments_per_post: u32,
}

impl Default for ProductHuntConfig {
    fn default() -> Self {
        ProductHuntConfig { enabled: true, posts_per_page: 20, max_pages: 5, comments_per_post: 20 }
    }
}

const QUERY: &str = r#"
query Posts($first: Int!, $after: String, $postedAfter: DateTime, $comments: Int!) {
  posts(order: NEWEST, first: $first, after: $after, postedAfter: $postedAfter) {
    pageInfo { endCursor hasNextPage }
    edges { node {
      id name tagline description url website votesCount commentsCount
      reviewsRating reviewsCount createdAt
      topics(first: 5) { edges { node { name } } }
      comments(first: $comments) { edges { node { id body createdAt votesCount user { username } } } }
    } }
  }
}"#;

fn s<'a>(v: &'a serde_json::Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

fn ts(v: &serde_json::Value, k: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s(v, k)).ok().map(|d| d.with_timezone(&Utc))
}

pub fn parse_post(node: &serde_json::Value, fetched_at: DateTime<Utc>) -> Vec<RawItem> {
    let mut out = vec![];
    let Some(created) = ts(node, "createdAt") else { return out };
    let id = s(node, "id");
    let name = s(node, "name").to_string();
    let url = s(node, "url").to_string();
    let topics: Vec<String> = node
        .pointer("/topics/edges")
        .and_then(|e| e.as_array())
        .map(|a| a.iter().filter_map(|e| e.pointer("/node/name").and_then(|n| n.as_str()).map(String::from)).collect())
        .unwrap_or_default();
    out.push(RawItem {
        id: RawItem::make_id(Platform::ProductHunt, &format!("post_{id}")),
        platform: Platform::ProductHunt,
        channel: "ph/launches".into(),
        kind: ItemKind::Launch,
        url: url.clone(),
        author: None,
        title: Some(name.clone()),
        body: html_to_text(&format!("{}\n\n{}", s(node, "tagline"), s(node, "description"))),
        score: node.get("votesCount").and_then(|v| v.as_i64()).unwrap_or(0),
        num_comments: node.get("commentsCount").and_then(|v| v.as_i64()).unwrap_or(0),
        created_at: created,
        fetched_at,
        extra: serde_json::json!({
            "reviews_rating": node.get("reviewsRating"),
            "reviews_count": node.get("reviewsCount"),
            "website": s(node, "website"),
            "topics": topics,
            "tagline": s(node, "tagline"),
        }),
    });
    if let Some(edges) = node.pointer("/comments/edges").and_then(|e| e.as_array()) {
        for e in edges {
            let c = &e["node"];
            let body = html_to_text(s(c, "body"));
            if body.len() < 40 {
                continue;
            }
            let Some(cat) = ts(c, "createdAt") else { continue };
            let user = c.pointer("/user/username").and_then(|u| u.as_str()).filter(|u| !u.contains("REDACTED"));
            out.push(RawItem {
                id: RawItem::make_id(Platform::ProductHunt, &format!("comment_{}", s(c, "id"))),
                platform: Platform::ProductHunt,
                channel: "ph/comments".into(),
                kind: ItemKind::Comment,
                url: url.clone(),
                author: user.map(String::from),
                title: Some(name.clone()),
                body,
                score: c.get("votesCount").and_then(|v| v.as_i64()).unwrap_or(0),
                num_comments: 0,
                created_at: cat,
                fetched_at,
                extra: serde_json::json!({ "post_id": id }),
            });
        }
    }
    out
}

pub async fn fetch(http: &Http, cfg: &ProductHuntConfig, since: DateTime<Utc>) -> Result<(Vec<RawItem>, Vec<String>)> {
    let Ok(token) = std::env::var("PRODUCTHUNT_TOKEN") else {
        return Ok((vec![], vec!["product_hunt: PRODUCTHUNT_TOKEN not set – skipped".into()]));
    };
    let now = Utc::now();
    let mut out = vec![];
    let mut warnings = vec![];
    let mut after: Option<String> = None;
    for page in 0..cfg.max_pages {
        let body = serde_json::json!({
            "query": QUERY,
            "variables": {
                "first": cfg.posts_per_page,
                "after": after,
                "postedAfter": since.to_rfc3339(),
                "comments": cfg.comments_per_post,
            }
        });
        let v = match http
            .json(&format!("product hunt p{page}"), |c| c.post(ENDPOINT).bearer_auth(&token).json(&body))
            .await
        {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("{e:#}"));
                break;
            }
        };
        if let Some(errs) = v.get("errors") {
            warnings.push(format!("product hunt: {errs}"));
            break;
        }
        let posts = &v["data"]["posts"];
        if let Some(edges) = posts["edges"].as_array() {
            for e in edges {
                out.extend(parse_post(&e["node"], now));
            }
        }
        if posts.pointer("/pageInfo/hasNextPage").and_then(|b| b.as_bool()) != Some(true) {
            break;
        }
        after = posts.pointer("/pageInfo/endCursor").and_then(|c| c.as_str()).map(String::from);
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    tracing::info!("product hunt: {} items", out.len());
    Ok((out, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_launch_and_comments() {
        let node = serde_json::json!({
            "id": "1", "name": "Invoicer", "tagline": "Invoices in a click", "description": "<p>Fast</p>",
            "url": "https://www.producthunt.com/posts/invoicer", "votesCount": 100, "commentsCount": 2,
            "reviewsRating": 4.5, "reviewsCount": 30, "createdAt": "2026-11-20T10:00:00Z",
            "topics": {"edges": [{"node": {"name": "Productivity"}}]},
            "comments": {"edges": [
                {"node": {"id": "c1", "body": "I have been looking for this for ages, reconciling invoices is a nightmare", "createdAt": "2026-11-20T11:00:00Z", "votesCount": 3, "user": {"username": "[REDACTED]"}}},
                {"node": {"id": "c2", "body": "Congrats!", "createdAt": "2026-11-20T11:00:00Z", "votesCount": 0, "user": {"username": "x"}}}
            ]}
        });
        let items = parse_post(&node, Utc::now());
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, ItemKind::Launch);
        assert_eq!(items[0].extra["reviews_rating"], 4.5);
        assert_eq!(items[1].kind, ItemKind::Comment);
        assert_eq!(items[1].author, None);
    }
}
