//! Pure scoring engine.
//!
//! **Hard rule:** every number here is computed from [`EvidenceUnit`] fields.
//! No I/O, no randomness, no clock reads (the caller passes `now`), no LLM.
//! Same evidence + same weights + same params => bit-identical score.

use aode_domain::*;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// Tunable constants for the scoring model. Stored alongside runs via the
/// config file; defaults are what the tests pin down.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScoringParams {
    /// Weeks of history used for the trend series.
    pub trend_weeks: u32,
    /// Minimum number of non-empty weeks before trend is computed.
    pub min_trend_weeks_with_data: u32,
    /// Competitors rated strictly above this deduct from competition_gap.
    pub competitor_rating_threshold: f64,
    /// Ignore competitor ratings backed by fewer ratings than this.
    pub min_competitor_ratings: u64,
    /// Open-source projects with at least this many stars deduct.
    pub oss_star_threshold: u64,
    /// Upper bound on total deductions for a single dimension.
    pub max_deduction_per_dimension: f64,
}

impl Default for ScoringParams {
    fn default() -> Self {
        ScoringParams {
            trend_weeks: 8,
            min_trend_weeks_with_data: 3,
            competitor_rating_threshold: 4.0,
            min_competitor_ratings: 20,
            oss_star_threshold: 500,
            max_deduction_per_dimension: 6.0,
        }
    }
}

pub struct ScoringInput<'a> {
    /// All evidence linked to the cluster: supporting and disconfirming.
    pub evidence: &'a [EvidenceUnit],
    pub weights: &'a Weights,
    pub params: &'a ScoringParams,
    /// Reference time for the trend window (the run's start time).
    pub now: DateTime<Utc>,
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn clamp10(x: f64) -> f64 {
    if x.is_nan() {
        0.0
    } else {
        x.clamp(0.0, 10.0)
    }
}

// ---------------------------------------------------------------------------
// Trend helpers (shared with the falsification layer)
// ---------------------------------------------------------------------------

/// Weekly counts of supporting evidence, oldest week first. Week `weeks-1`
/// is the 7 days ending at `now`.
pub fn weekly_series(evidence: &[EvidenceUnit], now: DateTime<Utc>, weeks: u32) -> Vec<u32> {
    let mut series = vec![0u32; weeks as usize];
    for eu in evidence.iter().filter(|e| e.is_supporting()) {
        let age = now.signed_duration_since(eu.created_at);
        if age.num_seconds() < 0 {
            continue;
        }
        let week_ago = (age.num_seconds() / (7 * 24 * 3600)) as i64;
        if week_ago < weeks as i64 {
            let idx = weeks as usize - 1 - week_ago as usize;
            series[idx] += 1;
        }
    }
    series
}

/// Least-squares slope of the series divided by its mean (relative change per
/// week). Returns `None` when the series is flat-zero or too short.
pub fn relative_slope(series: &[u32]) -> Option<f64> {
    let n = series.len();
    if n < 2 {
        return None;
    }
    let nf = n as f64;
    let mean_x = (nf - 1.0) / 2.0;
    let mean_y = series.iter().map(|&v| v as f64).sum::<f64>() / nf;
    if mean_y <= 0.0 {
        return None;
    }
    let mut num = 0.0;
    let mut den = 0.0;
    for (i, &v) in series.iter().enumerate() {
        let dx = i as f64 - mean_x;
        num += dx * (v as f64 - mean_y);
        den += dx * dx;
    }
    Some((num / den) / mean_y)
}

fn weeks_with_data(series: &[u32]) -> u32 {
    series.iter().filter(|&&v| v > 0).count() as u32
}

// ---------------------------------------------------------------------------
// Base dimension scores (before deductions)
// ---------------------------------------------------------------------------

fn median_u32(mut v: Vec<u32>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_unstable();
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2] as f64
    } else {
        (v[n / 2 - 1] as f64 + v[n / 2] as f64) / 2.0
    }
}

pub fn base_pain_intensity(sup: &[&EvidenceUnit]) -> (f64, String) {
    if sup.is_empty() {
        return (0.0, "no supporting evidence".into());
    }
    let mean = sup.iter().map(|e| e.intensity.clamp(1, 5) as f64).sum::<f64>() / sup.len() as f64;
    let med_eng = median_u32(sup.iter().map(|e| e.engagement).collect());
    let boost = (med_eng + 1.0).log10() * 0.6;
    let boost = boost.min(1.5);
    let v = clamp10((mean - 1.0) / 4.0 * 8.5 + boost);
    (
        v,
        format!("mean intensity {mean:.2}/5 across {} units; median engagement {med_eng:.0} (+{boost:.2})", sup.len()),
    )
}

pub fn base_recurrence(sup: &[&EvidenceUnit]) -> (f64, String) {
    if sup.is_empty() {
        return (0.0, "no supporting evidence".into());
    }
    let voices: BTreeSet<String> = sup
        .iter()
        .map(|e| match &e.author {
            Some(a) if !a.is_empty() => format!("{}:{}", e.platform, a.to_lowercase()),
            _ => e.id.clone(),
        })
        .collect();
    let n = voices.len() as f64;
    let freq_share = sup.iter().filter(|e| e.frequency_hint).count() as f64 / sup.len() as f64;
    let v = clamp10(8.5 * (1.0 - (-n / 10.0).exp()) + 1.5 * freq_share);
    (
        v,
        format!("{n:.0} distinct voices; {:.0}% mention recurring occurrence", freq_share * 100.0),
    )
}

pub fn base_cross_platform(sup: &[&EvidenceUnit]) -> (f64, String) {
    let platforms: BTreeSet<Platform> = sup
        .iter()
        .map(|e| e.platform)
        .filter(|p| *p != Platform::GitHub)
        .collect();
    let channels: BTreeSet<&str> = sup.iter().map(|e| e.channel.as_str()).collect();
    const TABLE: [f64; 6] = [0.0, 2.0, 5.0, 7.5, 9.0, 10.0];
    let p = platforms.len().min(5);
    let extra_channels = channels.len().saturating_sub(platforms.len()) as f64;
    let v = clamp10(TABLE[p] + (extra_channels * 0.25).min(1.0));
    let names: Vec<&str> = platforms.iter().map(|p| p.label()).collect();
    (v, format!("{} platform(s): {}; {} channel(s)", platforms.len(), names.join(", "), channels.len()))
}

pub fn base_wtp(sup: &[&EvidenceUnit]) -> (f64, String) {
    if sup.is_empty() {
        return (0.0, "no supporting evidence".into());
    }
    let k = sup.iter().filter(|e| e.wtp_mentioned).count();
    let share = k as f64 / sup.len() as f64;
    let amounts: Vec<f64> = sup.iter().filter_map(|e| e.wtp_amount_usd).filter(|a| *a > 0.0).collect();
    let bonus = if amounts.is_empty() { 0.0 } else { 2.0 };
    let v = clamp10((share * 20.0).min(8.0) + bonus);
    let amt = if amounts.is_empty() {
        "no explicit price".to_string()
    } else {
        let max = amounts.iter().cloned().fold(0.0, f64::max);
        format!("explicit price up to ${max:.0}")
    };
    (v, format!("{k}/{} units mention paying; {amt}", sup.len()))
}

pub fn base_status_quo_cost(sup: &[&EvidenceUnit]) -> (f64, String) {
    if sup.is_empty() {
        return (0.0, "no supporting evidence".into());
    }
    let painful = sup
        .iter()
        .filter(|e| {
            e.workaround_sentiment == WorkaroundSentiment::Painful
                || e.time_cost_hours_per_week.is_some_and(|h| h > 0.0)
                || e.money_cost_usd_per_month.is_some_and(|m| m > 0.0)
        })
        .count();
    let share = painful as f64 / sup.len() as f64;
    let big_time = sup.iter().any(|e| e.time_cost_hours_per_week.is_some_and(|h| h >= 2.0));
    let money = sup.iter().any(|e| e.money_cost_usd_per_month.is_some_and(|m| m > 0.0));
    let v = clamp10(2.0 + 5.0 * share + if big_time { 1.5 } else { 0.0 } + if money { 1.5 } else { 0.0 });
    (
        v,
        format!(
            "{painful}/{} units describe a costly status quo{}{}",
            sup.len(),
            if big_time { "; ≥2h/week time cost cited" } else { "" },
            if money { "; money cost cited" } else { "" }
        ),
    )
}

pub fn base_competition_gap(sup: &[&EvidenceUnit]) -> (f64, String) {
    let names: BTreeSet<String> = sup
        .iter()
        .flat_map(|e| e.competitors_mentioned.iter())
        .map(|c| c.trim().to_lowercase())
        .filter(|c| !c.is_empty())
        .collect();
    let k = names.len() as f64;
    let v = clamp10(9.0 - (0.75 * k).min(4.0));
    (v, format!("{} distinct existing tools mentioned by users", names.len()))
}

pub fn base_trend(sup: &[&EvidenceUnit], now: DateTime<Utc>, params: &ScoringParams) -> (f64, String) {
    let owned: Vec<EvidenceUnit> = sup.iter().map(|e| (*e).clone()).collect();
    let series = weekly_series(&owned, now, params.trend_weeks);
    if weeks_with_data(&series) < params.min_trend_weeks_with_data {
        return (5.0, format!("insufficient history ({} active weeks) – neutral", weeks_with_data(&series)));
    }
    match relative_slope(&series) {
        Some(rel) => {
            let v = clamp10(5.0 + (rel * 10.0).clamp(0.0, 5.0));
            (v, format!("weekly volume {series:?}; relative slope {rel:+.3}/week (declines handled as deductions)"))
        }
        None => (5.0, "flat series – neutral".into()),
    }
}

pub fn base_build_feasibility(sup: &[&EvidenceUnit]) -> (f64, String) {
    if sup.is_empty() {
        return (5.0, "no supporting evidence – neutral".into());
    }
    let n = sup.len() as f64;
    let share = |f: ComplexityFlag| sup.iter().filter(|e| e.complexity_flags.contains(&f)).count() as f64 / n;
    let penalties = [
        (ComplexityFlag::Regulated, 3.0, "regulated"),
        (ComplexityFlag::Hardware, 3.5, "hardware"),
        (ComplexityFlag::Integrations, 1.5, "integrations"),
        (ComplexityFlag::DataHeavy, 1.5, "data-heavy"),
    ];
    let mut v = 8.5;
    let mut notes = vec![];
    for (flag, max_pen, name) in penalties {
        let s = share(flag);
        if s > 0.0 {
            let pen = max_pen * (s * 2.0).min(1.0);
            v -= pen;
            notes.push(format!("{name} {:.0}% (−{pen:.2})", s * 100.0));
        }
    }
    let note = if notes.is_empty() { "no complexity flags".to_string() } else { notes.join(", ") };
    (clamp10(v), note)
}

pub fn base_distribution(sup: &[&EvidenceUnit]) -> (f64, String) {
    if sup.is_empty() {
        return (0.0, "no supporting evidence".into());
    }
    let channels: BTreeSet<&str> = sup.iter().map(|e| e.channel.as_str()).collect();
    let marketplace = sup
        .iter()
        .any(|e| matches!(e.platform, Platform::AppStore | Platform::GooglePlay | Platform::ProductHunt));
    let mean_eng = sup.iter().map(|e| e.engagement as f64).sum::<f64>() / sup.len() as f64;
    let v = clamp10(
        2.5 + 1.25 * (channels.len().min(4) as f64)
            + if marketplace { 1.0 } else { 0.0 }
            + if mean_eng >= 20.0 { 1.0 } else { 0.0 },
    );
    (
        v,
        format!(
            "{} reachable communities{}; mean engagement {mean_eng:.1}",
            channels.len(),
            if marketplace { "; present in app marketplaces" } else { "" }
        ),
    )
}

// ---------------------------------------------------------------------------
// Falsification deductions
// ---------------------------------------------------------------------------

/// A proposed deduction before per-dimension clamping.
#[derive(Debug, Clone, PartialEq)]
pub struct ProposedDeduction {
    pub dimension: Dimension,
    pub amount: f64,
    pub reason: String,
    pub evidence_unit_id: String,
}

/// Map each disconfirming evidence unit to the deduction it triggers (if any).
pub fn proposed_deductions(evidence: &[EvidenceUnit], params: &ScoringParams) -> Vec<ProposedDeduction> {
    let mut sorted: Vec<&EvidenceUnit> = evidence.iter().filter(|e| !e.is_supporting()).collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let mut out = vec![];
    for eu in sorted {
        let Some(signal) = &eu.signal else { continue };
        match signal {
            SignalKind::CompetitorRating { name, rating, rating_count, source } => {
                if *rating > params.competitor_rating_threshold && *rating_count >= params.min_competitor_ratings {
                    let amount = 1.5 + (rating - params.competitor_rating_threshold) * 2.0;
                    out.push(ProposedDeduction {
                        dimension: Dimension::CompetitionGap,
                        amount,
                        reason: format!(
                            "Competitor \"{name}\" rated {rating:.1} ({rating_count} ratings) on {}",
                            source.label()
                        ),
                        evidence_unit_id: eu.id.clone(),
                    });
                }
            }
            SignalKind::AdequateWorkaround { workaround } => out.push(ProposedDeduction {
                dimension: Dimension::StatusQuoCost,
                amount: 1.0,
                reason: format!("Existing workaround described as working fine: \"{workaround}\""),
                evidence_unit_id: eu.id.clone(),
            }),
            SignalKind::DecliningVolume { relative_slope, weeks } => {
                if *relative_slope < 0.0 {
                    out.push(ProposedDeduction {
                        dimension: Dimension::TrendDirection,
                        amount: (relative_slope.abs() * 15.0).min(5.0),
                        reason: format!(
                            "Mention volume declining {:.1}%/week over {weeks} weeks",
                            relative_slope * 100.0
                        ),
                        evidence_unit_id: eu.id.clone(),
                    });
                }
            }
            SignalKind::OpenSourceAlternative { name, stars } => {
                if *stars >= params.oss_star_threshold {
                    out.push(ProposedDeduction {
                        dimension: Dimension::CompetitionGap,
                        amount: 1.0 + (*stars as f64 / 10_000.0).min(1.0),
                        reason: format!("Open-source alternative \"{name}\" has {stars} GitHub stars"),
                        evidence_unit_id: eu.id.clone(),
                    });
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Top level
// ---------------------------------------------------------------------------

pub fn confidence(supporting: usize, platforms: usize) -> Confidence {
    if supporting >= 15 && platforms >= 3 {
        Confidence::High
    } else if supporting >= 5 && platforms >= 2 {
        Confidence::Medium
    } else {
        Confidence::Low
    }
}

pub fn weighted_total(values: &BTreeMap<Dimension, f64>, weights: &Weights) -> f64 {
    let mut num = 0.0;
    let mut den = 0.0;
    for d in Dimension::ALL {
        let w = weights.get(d).max(0.0);
        num += w * values.get(&d).copied().unwrap_or(0.0);
        den += w;
    }
    if den <= 0.0 {
        0.0
    } else {
        round2(num / den * 10.0)
    }
}

/// Compute the full, transparent opportunity score.
pub fn score(input: &ScoringInput<'_>) -> OpportunityScore {
    let mut evidence: Vec<&EvidenceUnit> = input.evidence.iter().collect();
    evidence.sort_by(|a, b| a.id.cmp(&b.id));
    let sup: Vec<&EvidenceUnit> = evidence.iter().copied().filter(|e| e.is_supporting()).collect();
    let dis_count = evidence.len() - sup.len();

    let bases: Vec<(Dimension, (f64, String))> = vec![
        (Dimension::PainIntensity, base_pain_intensity(&sup)),
        (Dimension::Recurrence, base_recurrence(&sup)),
        (Dimension::CrossPlatformValidation, base_cross_platform(&sup)),
        (Dimension::WtpSignal, base_wtp(&sup)),
        (Dimension::StatusQuoCost, base_status_quo_cost(&sup)),
        (Dimension::CompetitionGap, base_competition_gap(&sup)),
        (Dimension::TrendDirection, base_trend(&sup, input.now, input.params)),
        (Dimension::BuildFeasibility, base_build_feasibility(&sup)),
        (Dimension::DistributionFeasibility, base_distribution(&sup)),
    ];

    let mut base_map: BTreeMap<Dimension, f64> = BTreeMap::new();
    let mut value_map: BTreeMap<Dimension, f64> = BTreeMap::new();
    for (d, (v, _)) in &bases {
        let v = round2(*v);
        base_map.insert(*d, v);
        value_map.insert(*d, v);
    }

    // Apply deductions in deterministic order, clamping at 0 and at the
    // per-dimension cap. Every deduction is logged with its evidence id.
    let mut deducted: BTreeMap<Dimension, f64> = BTreeMap::new();
    let mut deductions = vec![];
    for p in proposed_deductions(input.evidence, input.params) {
        let current = value_map[&p.dimension];
        let used = deducted.get(&p.dimension).copied().unwrap_or(0.0);
        let cap_left = (input.params.max_deduction_per_dimension - used).max(0.0);
        let applied = round2(p.amount.min(current).min(cap_left).max(0.0));
        value_map.insert(p.dimension, round2(current - applied));
        *deducted.entry(p.dimension).or_insert(0.0) += applied;
        deductions.push(Deduction {
            dimension: p.dimension,
            amount: round2(p.amount),
            applied,
            reason: p.reason,
            evidence_unit_id: p.evidence_unit_id,
        });
    }

    let platforms: BTreeSet<Platform> = sup.iter().map(|e| e.platform).collect();
    let dimensions = bases
        .into_iter()
        .map(|(d, (_, rationale))| DimensionScore {
            dimension: d,
            base: base_map[&d],
            value: value_map[&d],
            rationale,
        })
        .collect();

    OpportunityScore {
        pain_intensity: value_map[&Dimension::PainIntensity],
        recurrence: value_map[&Dimension::Recurrence],
        cross_platform_validation: value_map[&Dimension::CrossPlatformValidation],
        wtp_signal: value_map[&Dimension::WtpSignal],
        status_quo_cost: value_map[&Dimension::StatusQuoCost],
        competition_gap: value_map[&Dimension::CompetitionGap],
        trend_direction: value_map[&Dimension::TrendDirection],
        build_feasibility: value_map[&Dimension::BuildFeasibility],
        distribution_feasibility: value_map[&Dimension::DistributionFeasibility],
        total: weighted_total(&value_map, input.weights),
        total_before_deductions: weighted_total(&base_map, input.weights),
        confidence: confidence(sup.len(), platforms.len()),
        dimensions,
        deductions,
        supporting_count: sup.len(),
        disconfirming_count: dis_count,
        platforms: platforms.into_iter().collect(),
        scoring_version: SCORING_VERSION.to_string(),
    }
}

/// Deterministic ranking order: total desc, confidence desc, supporting
/// evidence desc, cluster id asc.
pub fn rank_cmp(a: (&str, &OpportunityScore), b: (&str, &OpportunityScore)) -> Ordering {
    b.1.total
        .partial_cmp(&a.1.total)
        .unwrap_or(Ordering::Equal)
        .then_with(|| b.1.confidence.cmp(&a.1.confidence))
        .then_with(|| b.1.supporting_count.cmp(&a.1.supporting_count))
        .then_with(|| a.0.cmp(b.0))
}

#[cfg(test)]
mod tests;
