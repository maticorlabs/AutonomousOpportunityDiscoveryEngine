//! Core domain model for the Autonomous Opportunity Discovery Engine.
//!
//! Everything the scoring engine needs lives on [`EvidenceUnit`]. The LLM (or
//! the rule-based extractor) only fills structured fields; the score is
//! computed from those fields by `aode-score`, never by a model.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

/// Version of the scoring algorithm. Bump whenever `aode-score` changes in a
/// way that alters numbers, so stored runs stay reproducible.
pub const SCORING_VERSION: &str = "1.0.0";

/// Short, stable hex id derived from arbitrary parts.
pub fn stable_id(prefix: &str, parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0u8]);
    }
    format!("{prefix}_{}", &hex::encode(h.finalize())[..16])
}

pub fn content_hash(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

// ---------------------------------------------------------------------------
// Platforms & raw items
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    HackerNews,
    Reddit,
    ProductHunt,
    AppStore,
    GooglePlay,
    G2,
    IndieHackers,
    /// Used only for falsification evidence (open-source alternatives).
    GitHub,
}

impl Platform {
    pub const ALL: [Platform; 8] = [
        Platform::HackerNews,
        Platform::Reddit,
        Platform::ProductHunt,
        Platform::AppStore,
        Platform::GooglePlay,
        Platform::G2,
        Platform::IndieHackers,
        Platform::GitHub,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Platform::HackerNews => "hacker_news",
            Platform::Reddit => "reddit",
            Platform::ProductHunt => "product_hunt",
            Platform::AppStore => "app_store",
            Platform::GooglePlay => "google_play",
            Platform::G2 => "g2",
            Platform::IndieHackers => "indie_hackers",
            Platform::GitHub => "github",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Platform::HackerNews => "Hacker News",
            Platform::Reddit => "Reddit",
            Platform::ProductHunt => "Product Hunt",
            Platform::AppStore => "App Store",
            Platform::GooglePlay => "Google Play",
            Platform::G2 => "G2",
            Platform::IndieHackers => "Indie Hackers",
            Platform::GitHub => "GitHub",
        }
    }

    pub fn parse(s: &str) -> Option<Platform> {
        Platform::ALL.into_iter().find(|p| p.as_str() == s)
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Story,
    Comment,
    Post,
    Review,
    Launch,
}

impl ItemKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ItemKind::Story => "story",
            ItemKind::Comment => "comment",
            ItemKind::Post => "post",
            ItemKind::Review => "review",
            ItemKind::Launch => "launch",
        }
    }
    pub fn parse(s: &str) -> Option<ItemKind> {
        [ItemKind::Story, ItemKind::Comment, ItemKind::Post, ItemKind::Review, ItemKind::Launch]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

/// A raw item as fetched from a source, before extraction.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RawItem {
    /// `{platform}:{external_id}`
    pub id: String,
    pub platform: Platform,
    /// Sub-source, e.g. `r/SaaS`, `hn`, `ph`.
    pub channel: String,
    pub kind: ItemKind,
    pub url: String,
    pub author: Option<String>,
    pub title: Option<String>,
    pub body: String,
    /// Upvotes / points.
    pub score: i64,
    pub num_comments: i64,
    pub created_at: DateTime<Utc>,
    pub fetched_at: DateTime<Utc>,
    /// Source-specific extras (e.g. product rating for launches).
    #[serde(default)]
    pub extra: serde_json::Value,
}

impl RawItem {
    pub fn make_id(platform: Platform, external_id: &str) -> String {
        format!("{}:{}", platform.as_str(), external_id)
    }

    /// Title + body, the text an extractor sees.
    pub fn full_text(&self) -> String {
        match &self.title {
            Some(t) if !t.is_empty() && !self.body.is_empty() => format!("{t}\n\n{}", self.body),
            Some(t) if !t.is_empty() => t.clone(),
            _ => self.body.clone(),
        }
    }

    pub fn content_hash(&self) -> String {
        content_hash(&self.full_text())
    }
}

// ---------------------------------------------------------------------------
// Evidence units
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Polarity {
    /// Evidence that the pain exists and is worth solving.
    Supporting,
    /// Evidence against the opportunity (falsification signal).
    Disconfirming,
}

impl Polarity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Polarity::Supporting => "supporting",
            Polarity::Disconfirming => "disconfirming",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkaroundSentiment {
    /// No workaround mentioned.
    #[default]
    None,
    /// Workaround exists but is painful / costly / manual.
    Painful,
    /// Workaround described as adequate ("works fine", "good enough").
    Adequate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComplexityFlag {
    /// Regulated domain (health, finance, legal) – compliance burden.
    Regulated,
    /// Requires hardware.
    Hardware,
    /// Needs many third-party integrations.
    Integrations,
    /// Needs large proprietary datasets or ML.
    DataHeavy,
}

/// Coarse product categories used for the heatmap.
pub const CATEGORIES: &[&str] = &[
    "developer_tools",
    "productivity",
    "marketing_sales",
    "finance_accounting",
    "healthcare",
    "real_estate",
    "ecommerce",
    "communication",
    "data_analytics",
    "mobile_utilities",
    "hr_recruiting",
    "education",
    "other",
];

pub fn normalize_category(c: &str) -> String {
    let c = c.trim().to_lowercase().replace([' ', '-', '/'], "_");
    if CATEGORIES.contains(&c.as_str()) {
        c
    } else {
        "other".to_string()
    }
}

/// Typed falsification signal attached to a disconfirming evidence unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignalKind {
    /// An existing product with a strong rating.
    CompetitorRating {
        name: String,
        rating: f64,
        rating_count: u64,
        source: Platform,
    },
    /// A free / existing workaround described as "works fine".
    AdequateWorkaround { workaround: String },
    /// Weekly mention volume is declining. `relative_slope` is slope/mean.
    DecliningVolume { relative_slope: f64, weeks: u32 },
    /// A popular open-source project already addresses the pain.
    OpenSourceAlternative { name: String, stars: u64 },
}

/// The atomic unit of evidence. All scoring inputs live here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvidenceUnit {
    pub id: String,
    /// Raw item this was extracted from (falsification EUs: synthetic key).
    pub raw_item_id: String,
    pub platform: Platform,
    pub channel: String,
    pub url: String,
    pub author: Option<String>,
    pub created_at: DateTime<Utc>,
    pub polarity: Polarity,
    /// Verbatim excerpt of the source text.
    pub quote: String,
    /// Normalised one-sentence statement of the problem.
    pub pain_statement: String,
    /// 1 (mild annoyance) ..= 5 (severe, blocking).
    pub intensity: u8,
    /// Mentions recurring occurrence ("every day", "constantly").
    pub frequency_hint: bool,
    pub wtp_mentioned: bool,
    pub wtp_amount_usd: Option<f64>,
    pub workaround: Option<String>,
    pub workaround_sentiment: WorkaroundSentiment,
    pub time_cost_hours_per_week: Option<f64>,
    pub money_cost_usd_per_month: Option<f64>,
    pub competitors_mentioned: Vec<String>,
    pub category: String,
    /// Upvotes + comments on the source item.
    pub engagement: u32,
    pub complexity_flags: Vec<ComplexityFlag>,
    /// Present on disconfirming falsification evidence.
    pub signal: Option<SignalKind>,
    /// `ollama:<model>@<version>` or `rules@<version>` or `falsify:<check>`.
    pub extractor: String,
}

impl EvidenceUnit {
    pub fn make_id(raw_item_id: &str, extractor_family: &str) -> String {
        stable_id("eu", &[raw_item_id, extractor_family])
    }

    pub fn is_supporting(&self) -> bool {
        self.polarity == Polarity::Supporting
    }

    /// A bare evidence unit for falsification signals; callers fill the rest.
    pub fn disconfirming(
        key: &str,
        platform: Platform,
        url: &str,
        created_at: DateTime<Utc>,
        quote: String,
        signal: SignalKind,
        check: &str,
    ) -> EvidenceUnit {
        EvidenceUnit {
            id: stable_id("eu", &["falsify", check, key]),
            raw_item_id: format!("falsify:{check}:{key}"),
            platform,
            channel: format!("falsify:{check}"),
            url: url.to_string(),
            author: None,
            created_at,
            polarity: Polarity::Disconfirming,
            pain_statement: quote.clone(),
            quote,
            intensity: 1,
            frequency_hint: false,
            wtp_mentioned: false,
            wtp_amount_usd: None,
            workaround: None,
            workaround_sentiment: WorkaroundSentiment::None,
            time_cost_hours_per_week: None,
            money_cost_usd_per_month: None,
            competitors_mentioned: vec![],
            category: "other".into(),
            engagement: 0,
            complexity_flags: vec![],
            signal: Some(signal),
            extractor: format!("falsify:{check}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Scoring
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    PainIntensity,
    Recurrence,
    CrossPlatformValidation,
    WtpSignal,
    StatusQuoCost,
    CompetitionGap,
    TrendDirection,
    BuildFeasibility,
    DistributionFeasibility,
}

impl Dimension {
    pub const ALL: [Dimension; 9] = [
        Dimension::PainIntensity,
        Dimension::Recurrence,
        Dimension::CrossPlatformValidation,
        Dimension::WtpSignal,
        Dimension::StatusQuoCost,
        Dimension::CompetitionGap,
        Dimension::TrendDirection,
        Dimension::BuildFeasibility,
        Dimension::DistributionFeasibility,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Dimension::PainIntensity => "pain_intensity",
            Dimension::Recurrence => "recurrence",
            Dimension::CrossPlatformValidation => "cross_platform_validation",
            Dimension::WtpSignal => "wtp_signal",
            Dimension::StatusQuoCost => "status_quo_cost",
            Dimension::CompetitionGap => "competition_gap",
            Dimension::TrendDirection => "trend_direction",
            Dimension::BuildFeasibility => "build_feasibility",
            Dimension::DistributionFeasibility => "distribution_feasibility",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Dimension::PainIntensity => "Pain intensity",
            Dimension::Recurrence => "Recurrence",
            Dimension::CrossPlatformValidation => "Cross-platform validation",
            Dimension::WtpSignal => "Willingness to pay",
            Dimension::StatusQuoCost => "Status-quo cost",
            Dimension::CompetitionGap => "Competition gap",
            Dimension::TrendDirection => "Trend direction",
            Dimension::BuildFeasibility => "Build feasibility",
            Dimension::DistributionFeasibility => "Distribution feasibility",
        }
    }

    pub fn parse(s: &str) -> Option<Dimension> {
        Dimension::ALL.into_iter().find(|d| d.as_str() == s)
    }
}

/// Per-dimension weights. Default: equal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Weights {
    pub pain_intensity: f64,
    pub recurrence: f64,
    pub cross_platform_validation: f64,
    pub wtp_signal: f64,
    pub status_quo_cost: f64,
    pub competition_gap: f64,
    pub trend_direction: f64,
    pub build_feasibility: f64,
    pub distribution_feasibility: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Weights {
            pain_intensity: 1.0,
            recurrence: 1.0,
            cross_platform_validation: 1.0,
            wtp_signal: 1.0,
            status_quo_cost: 1.0,
            competition_gap: 1.0,
            trend_direction: 1.0,
            build_feasibility: 1.0,
            distribution_feasibility: 1.0,
        }
    }
}

impl Weights {
    pub fn get(&self, d: Dimension) -> f64 {
        match d {
            Dimension::PainIntensity => self.pain_intensity,
            Dimension::Recurrence => self.recurrence,
            Dimension::CrossPlatformValidation => self.cross_platform_validation,
            Dimension::WtpSignal => self.wtp_signal,
            Dimension::StatusQuoCost => self.status_quo_cost,
            Dimension::CompetitionGap => self.competition_gap,
            Dimension::TrendDirection => self.trend_direction,
            Dimension::BuildFeasibility => self.build_feasibility,
            Dimension::DistributionFeasibility => self.distribution_feasibility,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

impl Confidence {
    pub fn as_str(&self) -> &'static str {
        match self {
            Confidence::Low => "LOW",
            Confidence::Medium => "MEDIUM",
            Confidence::High => "HIGH",
        }
    }
}

/// A logged deduction from a falsification signal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Deduction {
    pub dimension: Dimension,
    /// Nominal deduction amount (points on the 0–10 scale).
    pub amount: f64,
    /// Amount actually removed after clamping at 0.
    pub applied: f64,
    pub reason: String,
    /// The evidence unit that triggered this deduction.
    pub evidence_unit_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimensionScore {
    pub dimension: Dimension,
    /// Score before deductions (0–10).
    pub base: f64,
    /// Score after deductions (0–10).
    pub value: f64,
    /// Human-readable explanation of how `base` was derived.
    pub rationale: String,
}

/// Full transparent score for one opportunity cluster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpportunityScore {
    pub pain_intensity: f64,
    pub recurrence: f64,
    pub cross_platform_validation: f64,
    pub wtp_signal: f64,
    pub status_quo_cost: f64,
    pub competition_gap: f64,
    pub trend_direction: f64,
    pub build_feasibility: f64,
    pub distribution_feasibility: f64,
    /// Weighted sum normalised to 0–100.
    pub total: f64,
    /// Total had no deductions been applied.
    pub total_before_deductions: f64,
    pub confidence: Confidence,
    pub dimensions: Vec<DimensionScore>,
    pub deductions: Vec<Deduction>,
    pub supporting_count: usize,
    pub disconfirming_count: usize,
    pub platforms: Vec<Platform>,
    pub scoring_version: String,
}

impl OpportunityScore {
    pub fn get(&self, d: Dimension) -> f64 {
        match d {
            Dimension::PainIntensity => self.pain_intensity,
            Dimension::Recurrence => self.recurrence,
            Dimension::CrossPlatformValidation => self.cross_platform_validation,
            Dimension::WtpSignal => self.wtp_signal,
            Dimension::StatusQuoCost => self.status_quo_cost,
            Dimension::CompetitionGap => self.competition_gap,
            Dimension::TrendDirection => self.trend_direction,
            Dimension::BuildFeasibility => self.build_feasibility,
            Dimension::DistributionFeasibility => self.distribution_feasibility,
        }
    }

    pub fn total_deducted(&self) -> f64 {
        self.deductions.iter().map(|d| d.applied).sum()
    }
}

// ---------------------------------------------------------------------------
// Clusters, competitors, report records
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Cluster {
    pub id: String,
    pub label: String,
    pub category: String,
    pub keywords: Vec<String>,
    /// Supporting evidence unit ids.
    pub member_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Competitor {
    pub name: String,
    pub source: Platform,
    pub url: String,
    pub rating: Option<f64>,
    pub rating_count: Option<u64>,
    pub description: Option<String>,
    pub evidence_unit_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Rejection {
    pub run_id: String,
    pub cluster_id: String,
    pub label: String,
    pub reason: String,
    pub total: Option<f64>,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_ids_are_deterministic() {
        assert_eq!(stable_id("x", &["a", "b"]), stable_id("x", &["a", "b"]));
        assert_ne!(stable_id("x", &["a", "b"]), stable_id("x", &["ab"]));
    }

    #[test]
    fn platform_roundtrip() {
        for p in Platform::ALL {
            assert_eq!(Platform::parse(p.as_str()), Some(p));
        }
    }

    #[test]
    fn dimension_roundtrip() {
        for d in Dimension::ALL {
            assert_eq!(Dimension::parse(d.as_str()), Some(d));
        }
    }

    #[test]
    fn category_normalisation() {
        assert_eq!(normalize_category("Developer Tools"), "developer_tools");
        assert_eq!(normalize_category("space lasers"), "other");
    }
}
