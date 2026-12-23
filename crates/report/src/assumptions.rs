//! "What would need to be true" – deterministic assumptions derived from the
//! weakest scored dimensions. Always returns at least three.

use aode_domain::*;
use std::collections::BTreeSet;

pub struct AssumptionContext<'a> {
    pub label: &'a str,
    pub score: &'a OpportunityScore,
    pub supporting: &'a [EvidenceUnit],
    pub competitors: &'a [Competitor],
}

fn sentence(d: Dimension, c: &AssumptionContext<'_>) -> String {
    let n = c.supporting.len();
    let voices: BTreeSet<&str> = c.supporting.iter().filter_map(|e| e.author.as_deref()).collect();
    let wtp = c.supporting.iter().filter(|e| e.wtp_mentioned).count();
    let platforms: Vec<&str> = c.score.platforms.iter().map(|p| p.label()).collect();
    let channels: BTreeSet<&str> = c.supporting.iter().map(|e| e.channel.as_str()).collect();
    let comps: Vec<&str> = c.competitors.iter().take(3).map(|x| x.name.as_str()).collect();
    let v = c.score.get(d);
    match d {
        Dimension::PainIntensity => format!(
            "The problem is painful enough that people actively look for a fix, not just complain about it (pain intensity is {v:.1}/10)."
        ),
        Dimension::Recurrence => format!(
            "The problem comes up often enough to support a product people keep using. So far {} distinct people mention it.",
            voices.len().max(1)
        ),
        Dimension::CrossPlatformValidation => format!(
            "The pain also exists outside {}: it should show up in app reviews, other communities and support forums.",
            if platforms.is_empty() { "the current sources".to_string() } else { platforms.join(" and ") }
        ),
        Dimension::WtpSignal => format!(
            "People with this problem will pay for a solution. Only {wtp} of {n} evidence units mention paying today."
        ),
        Dimension::StatusQuoCost => {
            "Today's workarounds cost enough time or money that switching to a new product is worth it.".to_string()
        }
        Dimension::CompetitionGap => {
            if comps.is_empty() {
                "No well-rated incumbent already solves this. A deeper competitor search should come up empty or only find weak options.".to_string()
            } else {
                format!(
                    "Existing options ({}) leave a gap that users care about and that a new entrant can serve better.",
                    comps.join(", ")
                )
            }
        }
        Dimension::TrendDirection => {
            "Interest is stable or growing. This is not a topic that is fading or a one-off spike.".to_string()
        }
        Dimension::BuildFeasibility => {
            "A useful MVP can ship without heavy compliance, hardware, or proprietary-data requirements.".to_string()
        }
        Dimension::DistributionFeasibility => format!(
            "Early users can be reached cheaply through the channels where they already talk about it ({}).",
            channels.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
        ),
    }
}

/// The weakest three dimensions, plus willingness-to-pay (always critical),
/// de-duplicated, in ascending-score order.
pub fn assumptions(c: &AssumptionContext<'_>) -> Vec<String> {
    let mut dims: Vec<Dimension> = Dimension::ALL.to_vec();
    dims.sort_by(|a, b| {
        c.score
            .get(*a)
            .partial_cmp(&c.score.get(*b))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(b))
    });
    let mut chosen: Vec<Dimension> = dims.iter().take(3).copied().collect();
    if !chosen.contains(&Dimension::WtpSignal) {
        chosen.push(Dimension::WtpSignal);
    }
    let _ = c.label;
    chosen.into_iter().map(|d| sentence(d, c)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_at_least_three_and_includes_wtp() {
        let score = aode_score::score(&aode_score::ScoringInput {
            evidence: &[],
            weights: &Weights::default(),
            params: &aode_score::ScoringParams::default(),
            now: chrono::Utc::now(),
        });
        let a = assumptions(&AssumptionContext { label: "x", score: &score, supporting: &[], competitors: &[] });
        assert!(a.len() >= 3);
        assert!(a.iter().any(|s| s.contains("will pay")));
    }
}
