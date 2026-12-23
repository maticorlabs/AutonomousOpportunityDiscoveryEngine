//! Falsification layer: actively look for evidence *against* each candidate
//! opportunity. Every finding becomes a disconfirming [`EvidenceUnit`] so the
//! scoring engine can log deductions against a concrete evidence id.
//!
//! Checks:
//! * App Store competitors (iTunes Search API) – rating > 4.0 deducts
//! * Product Hunt launches already stored locally (reviews rating)
//! * GitHub open-source alternatives (stars)
//! * Declining weekly mention volume (trend)
//!
//! G2/Capterra are not scraped (robots.txt / anti-bot); see README.

use aode_domain::*;
use aode_ingest::http::Http;
use aode_score::{relative_slope, weekly_series, ScoringParams};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FalsifyConfig {
    pub enabled: bool,
    pub app_store: bool,
    pub github: bool,
    pub product_hunt_launches: bool,
    /// Only the top-N clusters by pre-falsification score are checked.
    pub max_clusters: usize,
    /// Keywords that must appear in a candidate competitor's name/description.
    pub min_keyword_overlap: usize,
    /// Relative weekly slope below which volume counts as declining.
    pub declining_threshold: f64,
    pub request_delay_ms: u64,
    pub app_store_country: String,
}

impl Default for FalsifyConfig {
    fn default() -> Self {
        FalsifyConfig {
            enabled: true,
            app_store: true,
            github: true,
            product_hunt_launches: true,
            max_clusters: 25,
            min_keyword_overlap: 2,
            declining_threshold: -0.05,
            request_delay_ms: 1500,
            app_store_country: "us".into(),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct FalsifyResult {
    pub competitors: Vec<Competitor>,
    pub disconfirming: Vec<EvidenceUnit>,
    pub notes: Vec<String>,
}

/// How many of `keywords` occur in `text` (case-insensitive, word-ish match).
pub fn keyword_overlap(keywords: &[String], text: &str) -> usize {
    let t = text.to_lowercase();
    keywords
        .iter()
        .filter(|k| {
            let k = k.to_lowercase();
            // allow simple stem match: "invoice" matches "invoices"/"invoicing"
            let stem: String = k.chars().take(k.chars().count().saturating_sub(1).max(4)).collect();
            t.contains(&stem)
        })
        .count()
}

fn required_overlap(keywords: &[String], min: usize) -> usize {
    min.min(keywords.len()).max(1)
}

/// Pure trend check over the cluster's supporting evidence.
pub fn trend_check(
    cluster: &Cluster,
    evidence: &[EvidenceUnit],
    params: &ScoringParams,
    declining_threshold: f64,
    now: DateTime<Utc>,
) -> Option<EvidenceUnit> {
    let series = weekly_series(evidence, now, params.trend_weeks);
    let active = series.iter().filter(|&&v| v > 0).count() as u32;
    if active < params.min_trend_weeks_with_data {
        return None;
    }
    let rel = relative_slope(&series)?;
    if rel >= declining_threshold {
        return None;
    }
    let key = format!("{}:{}", cluster.id, now.format("%Y-%m-%d"));
    let mut eu = EvidenceUnit::disconfirming(
        &key,
        evidence.first().map(|e| e.platform).unwrap_or(Platform::HackerNews),
        "",
        now,
        format!("Weekly mentions over the last {} weeks: {series:?} (relative slope {rel:+.3}/week)", params.trend_weeks),
        SignalKind::DecliningVolume { relative_slope: rel, weeks: params.trend_weeks },
        "trend",
    );
    eu.category = cluster.category.clone();
    Some(eu)
}

/// Competitors from Product Hunt launches already in the database.
pub fn product_hunt_check(cluster: &Cluster, launches: &[RawItem], min_overlap: usize, now: DateTime<Utc>) -> FalsifyResult {
    let mut r = FalsifyResult::default();
    let need = required_overlap(&cluster.keywords, min_overlap);
    for l in launches {
        let text = l.full_text();
        if keyword_overlap(&cluster.keywords, &text) < need {
            continue;
        }
        let name = l.title.clone().unwrap_or_default();
        let rating = l.extra.get("reviews_rating").and_then(|v| v.as_f64()).filter(|r| *r > 0.0);
        let count = l.extra.get("reviews_count").and_then(|v| v.as_u64());
        let mut comp = Competitor {
            name: name.clone(),
            source: Platform::ProductHunt,
            url: l.url.clone(),
            rating,
            rating_count: count,
            description: l.extra.get("tagline").and_then(|v| v.as_str()).map(String::from),
            evidence_unit_id: None,
        };
        if let (Some(rating), Some(count)) = (rating, count) {
            let eu = EvidenceUnit::disconfirming(
                &l.id,
                Platform::ProductHunt,
                &l.url,
                now,
                format!("{name} launched on Product Hunt, rated {rating:.1} from {count} reviews"),
                SignalKind::CompetitorRating { name, rating, rating_count: count, source: Platform::ProductHunt },
                "product_hunt",
            );
            comp.evidence_unit_id = Some(eu.id.clone());
            r.disconfirming.push(eu);
        }
        r.competitors.push(comp);
    }
    r
}

/// Parse an iTunes Search API response into competitors + disconfirming EUs.
pub fn parse_app_store(cluster: &Cluster, v: &serde_json::Value, min_overlap: usize, now: DateTime<Utc>) -> FalsifyResult {
    let mut r = FalsifyResult::default();
    let need = required_overlap(&cluster.keywords, min_overlap);
    let Some(results) = v.get("results").and_then(|x| x.as_array()) else { return r };
    for app in results {
        let name = app.get("trackName").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let desc = app.get("description").and_then(|x| x.as_str()).unwrap_or("");
        if name.is_empty() || keyword_overlap(&cluster.keywords, &format!("{name} {desc}")) < need {
            continue;
        }
        let url = app.get("trackViewUrl").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let rating = app.get("averageUserRating").and_then(|x| x.as_f64());
        let count = app.get("userRatingCount").and_then(|x| x.as_u64());
        let id = app.get("trackId").and_then(|x| x.as_u64()).map(|i| i.to_string()).unwrap_or_else(|| name.clone());
        let mut comp = Competitor {
            name: name.clone(),
            source: Platform::AppStore,
            url: url.clone(),
            rating,
            rating_count: count,
            description: Some(desc.chars().take(200).collect()),
            evidence_unit_id: None,
        };
        if let (Some(rating), Some(count)) = (rating, count) {
            let mut eu = EvidenceUnit::disconfirming(
                &format!("appstore:{id}"),
                Platform::AppStore,
                &url,
                now,
                format!("\"{name}\" on the App Store: {rating:.1}★ from {count} ratings"),
                SignalKind::CompetitorRating { name, rating, rating_count: count, source: Platform::AppStore },
                "app_store",
            );
            eu.category = cluster.category.clone();
            comp.evidence_unit_id = Some(eu.id.clone());
            r.disconfirming.push(eu);
        }
        r.competitors.push(comp);
    }
    r
}

pub fn parse_github(cluster: &Cluster, v: &serde_json::Value, min_overlap: usize, now: DateTime<Utc>) -> FalsifyResult {
    let mut r = FalsifyResult::default();
    let need = required_overlap(&cluster.keywords, min_overlap);
    let Some(items) = v.get("items").and_then(|x| x.as_array()) else { return r };
    for repo in items {
        let name = repo.get("full_name").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let desc = repo.get("description").and_then(|x| x.as_str()).unwrap_or("");
        if name.is_empty() || keyword_overlap(&cluster.keywords, &format!("{name} {desc}")) < need {
            continue;
        }
        let stars = repo.get("stargazers_count").and_then(|x| x.as_u64()).unwrap_or(0);
        let url = repo.get("html_url").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let mut eu = EvidenceUnit::disconfirming(
            &format!("github:{name}"),
            Platform::GitHub,
            &url,
            now,
            format!("Open-source project {name} ({stars}★): {}", desc.chars().take(160).collect::<String>()),
            SignalKind::OpenSourceAlternative { name: name.clone(), stars },
            "github",
        );
        eu.category = cluster.category.clone();
        r.competitors.push(Competitor {
            name,
            source: Platform::GitHub,
            url,
            rating: None,
            rating_count: Some(stars),
            description: Some(desc.chars().take(200).collect()),
            evidence_unit_id: Some(eu.id.clone()),
        });
        r.disconfirming.push(eu);
    }
    r
}

fn search_terms(cluster: &Cluster) -> String {
    cluster.keywords.iter().take(3).cloned().collect::<Vec<_>>().join(" ")
}

pub struct Falsifier {
    http: Http,
    cfg: FalsifyConfig,
    params: ScoringParams,
}

impl Falsifier {
    pub fn new(cfg: &FalsifyConfig, params: &ScoringParams, user_agent: &str) -> Result<Falsifier> {
        Ok(Falsifier { http: Http::new(user_agent)?, cfg: cfg.clone(), params: params.clone() })
    }

    pub async fn check(
        &self,
        cluster: &Cluster,
        supporting: &[EvidenceUnit],
        launches: &[RawItem],
        now: DateTime<Utc>,
    ) -> FalsifyResult {
        let mut out = FalsifyResult::default();
        let terms = search_terms(cluster);
        let delay = std::time::Duration::from_millis(self.cfg.request_delay_ms);

        if let Some(eu) = trend_check(cluster, supporting, &self.params, self.cfg.declining_threshold, now) {
            out.notes.push("declining weekly volume".into());
            out.disconfirming.push(eu);
        }

        if self.cfg.product_hunt_launches {
            merge(&mut out, product_hunt_check(cluster, launches, self.cfg.min_keyword_overlap, now));
        }

        if self.cfg.app_store && !terms.is_empty() {
            let url = format!(
                "https://itunes.apple.com/search?term={}&entity=software&limit=10&country={}",
                urlencoding::encode(&terms),
                self.cfg.app_store_country
            );
            match self.http.json("itunes search", |c| c.get(&url)).await {
                Ok(v) => merge(&mut out, parse_app_store(cluster, &v, self.cfg.min_keyword_overlap, now)),
                Err(e) => out.notes.push(format!("app store lookup failed: {e:#}")),
            }
            tokio::time::sleep(delay).await;
        }

        if self.cfg.github && !terms.is_empty() {
            let q = format!("{terms} in:name,description");
            let url = format!(
                "https://api.github.com/search/repositories?q={}&sort=stars&order=desc&per_page=5",
                urlencoding::encode(&q)
            );
            let token = std::env::var("GITHUB_TOKEN").ok();
            let res = self
                .http
                .json("github search", |c| {
                    let rb = c.get(&url).header("Accept", "application/vnd.github+json");
                    match &token {
                        Some(t) => rb.bearer_auth(t),
                        None => rb,
                    }
                })
                .await;
            match res {
                Ok(v) => merge(&mut out, parse_github(cluster, &v, self.cfg.min_keyword_overlap, now)),
                Err(e) => out.notes.push(format!("github lookup failed: {e:#}")),
            }
            // Unauthenticated search limit is 10/min.
            let gh_delay = if std::env::var("GITHUB_TOKEN").is_ok() { delay } else { std::time::Duration::from_secs(7) };
            tokio::time::sleep(gh_delay).await;
        }

        dedupe(&mut out);
        out
    }
}

fn merge(into: &mut FalsifyResult, other: FalsifyResult) {
    into.competitors.extend(other.competitors);
    into.disconfirming.extend(other.disconfirming);
    into.notes.extend(other.notes);
}

fn dedupe(r: &mut FalsifyResult) {
    let mut seen = BTreeSet::new();
    r.disconfirming.retain(|e| seen.insert(e.id.clone()));
    let mut seen = BTreeSet::new();
    r.competitors.retain(|c| seen.insert((c.source, c.name.to_lowercase())));
    r.competitors.sort_by(|a, b| {
        b.rating_count.unwrap_or(0).cmp(&a.rating_count.unwrap_or(0)).then(a.name.cmp(&b.name))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    fn cluster() -> Cluster {
        Cluster {
            id: "c_1".into(),
            label: "Reconciling invoices".into(),
            category: "finance_accounting".into(),
            keywords: vec!["invoice".into(), "reconcile".into(), "accounting".into()],
            member_ids: vec![],
        }
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 27, 0, 0, 0).unwrap()
    }

    #[test]
    fn overlap_uses_stems() {
        let k = cluster().keywords;
        assert_eq!(keyword_overlap(&k, "Invoices and accounting made easy"), 2);
        assert_eq!(keyword_overlap(&k, "Photo editor"), 0);
    }

    #[test]
    fn app_store_parsing_filters_irrelevant_and_creates_evidence() {
        let v = serde_json::json!({"results": [
            {"trackId": 1, "trackName": "Invoice Maker", "description": "Create invoice and accounting reports",
             "averageUserRating": 4.7, "userRatingCount": 12000, "trackViewUrl": "https://apps.apple.com/1"},
            {"trackId": 2, "trackName": "Fun Game", "description": "Jump around",
             "averageUserRating": 4.9, "userRatingCount": 99999, "trackViewUrl": "https://apps.apple.com/2"}
        ]});
        let r = parse_app_store(&cluster(), &v, 2, now());
        assert_eq!(r.competitors.len(), 1);
        assert_eq!(r.disconfirming.len(), 1);
        assert_eq!(r.competitors[0].evidence_unit_id.as_deref(), Some(r.disconfirming[0].id.as_str()));
        match &r.disconfirming[0].signal {
            Some(SignalKind::CompetitorRating { rating, .. }) => assert_eq!(*rating, 4.7),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn github_parsing() {
        let v = serde_json::json!({"items": [
            {"full_name": "acme/invoice-reconcile", "description": "Reconcile invoices automatically",
             "stargazers_count": 1200, "html_url": "https://github.com/acme/invoice-reconcile"}
        ]});
        let r = parse_github(&cluster(), &v, 2, now());
        assert_eq!(r.disconfirming.len(), 1);
        assert_eq!(r.disconfirming[0].platform, Platform::GitHub);
    }

    fn sup(days_ago: i64, i: usize) -> EvidenceUnit {
        let mut e = EvidenceUnit::disconfirming(
            &format!("s{days_ago}_{i}"),
            Platform::Reddit,
            "",
            now() - Duration::days(days_ago),
            "x".into(),
            SignalKind::AdequateWorkaround { workaround: "x".into() },
            "t",
        );
        e.polarity = Polarity::Supporting;
        e.signal = None;
        e
    }

    #[test]
    fn trend_check_flags_decline_only() {
        // 8 weeks: 4,3,3,2,2,1,1,1 mentions (oldest first) – declining
        let counts = [4, 3, 3, 2, 2, 1, 1, 1];
        let mut ev = vec![];
        for (w, c) in counts.iter().enumerate() {
            let week_ago = 7 - w as i64;
            for i in 0..*c {
                ev.push(sup(week_ago * 7 + 1, i));
            }
        }
        let p = ScoringParams::default();
        let d = trend_check(&cluster(), &ev, &p, -0.05, now()).expect("decline");
        assert!(matches!(d.signal, Some(SignalKind::DecliningVolume { relative_slope, .. }) if relative_slope < -0.05));
        // rising series => no signal
        let mut rising = vec![];
        for (w, c) in counts.iter().rev().enumerate() {
            let week_ago = 7 - w as i64;
            for i in 0..*c {
                rising.push(sup(week_ago * 7 + 1, i));
            }
        }
        assert!(trend_check(&cluster(), &rising, &p, -0.05, now()).is_none());
    }

    #[test]
    fn product_hunt_launch_with_rating_is_competitor() {
        let launch = RawItem {
            id: "product_hunt:post_1".into(),
            platform: Platform::ProductHunt,
            channel: "ph/launches".into(),
            kind: ItemKind::Launch,
            url: "https://ph/1".into(),
            author: None,
            title: Some("InvoiceBot".into()),
            body: "Reconcile every invoice with your accounting software".into(),
            score: 300,
            num_comments: 20,
            created_at: now(),
            fetched_at: now(),
            extra: serde_json::json!({"reviews_rating": 4.8, "reviews_count": 50, "tagline": "x"}),
        };
        let r = product_hunt_check(&cluster(), &[launch], 2, now());
        assert_eq!(r.competitors.len(), 1);
        assert_eq!(r.disconfirming.len(), 1);
    }
}
