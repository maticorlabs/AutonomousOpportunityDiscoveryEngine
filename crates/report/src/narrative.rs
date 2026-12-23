//! Opportunity prose. The pipeline may fill it from the local LLM; this module
//! provides the deterministic template fallback and the brief sent to the LLM.

use aode_domain::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Narrative {
    pub title: String,
    pub summary: String,
    pub mvp_scope: Vec<String>,
    pub validation_steps: Vec<String>,
    /// "ollama:<model>" or "template".
    pub author: String,
}

fn best_worst(score: &OpportunityScore) -> (Dimension, Dimension) {
    let mut dims = Dimension::ALL.to_vec();
    dims.sort_by(|a, b| score.get(*a).partial_cmp(&score.get(*b)).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(b)));
    (*dims.last().unwrap(), dims[0])
}

pub fn title_from_label(label: &str) -> String {
    let t: String = label.trim().trim_end_matches(['.', '!', '?']).chars().take(70).collect();
    let mut c = t.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => "Untitled opportunity".into(),
    }
}

pub fn template(label: &str, score: &OpportunityScore, supporting: &[EvidenceUnit], competitors: &[Competitor]) -> Narrative {
    let (best, worst) = best_worst(score);
    let platforms: Vec<&str> = score.platforms.iter().map(|p| p.label()).collect();
    let channels: BTreeSet<&str> = supporting.iter().map(|e| e.channel.as_str()).collect();
    let tools: BTreeSet<String> = supporting.iter().flat_map(|e| e.competitors_mentioned.iter().cloned()).collect();
    let mut summary = format!(
        "{} evidence units across {} describe this problem: \"{}\". It scores {:.1}/100 ({} confidence). The strongest dimension is {} and the weakest is {}.",
        score.supporting_count,
        platforms.join(", "),
        label.trim(),
        score.total,
        score.confidence.as_str(),
        best.label().to_lowercase(),
        worst.label().to_lowercase()
    );
    if let Some(top) = score.deductions.iter().max_by(|a, b| a.applied.partial_cmp(&b.applied).unwrap_or(std::cmp::Ordering::Equal)) {
        summary.push_str(&format!(
            " Falsification checks removed {:.1} points before weighting. The biggest deduction was: {}.",
            score.total_deducted(),
            top.reason
        ));
    }
    let integrate = if tools.is_empty() {
        "spreadsheets and email".to_string()
    } else {
        tools.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
    };
    let comp_names: Vec<&str> = competitors.iter().take(2).map(|c| c.name.as_str()).collect();
    Narrative {
        title: title_from_label(label),
        summary,
        mvp_scope: vec![
            format!("A single-purpose workflow that removes the core pain: {}", label.trim()),
            format!("Import from, or sync with, what people use today ({integrate})"),
            "Automate the recurring manual step and show the time saved per week".into(),
            "A pricing page with one paid tier from day one, to test willingness to pay".into(),
        ],
        validation_steps: vec![
            format!(
                "Reply to the {} source threads with a short description and gauge responses. Target: at least 20% ask for access.",
                score.supporting_count
            ),
            format!(
                "Run a landing page with a price, promoted in {}. Target: at least 5% of visitors leave an email.",
                channels.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
            ),
            "Do 5 problem interviews with people who posted the evidence quotes, and confirm how often the problem happens and what it costs.".into(),
            if comp_names.is_empty() {
                "Search G2, Capterra and the App Store manually for incumbents the automated check missed.".into()
            } else {
                format!("Read the 1–3★ reviews of {} to find the gap worth building for.", comp_names.join(" and "))
            },
        ],
        author: "template".into(),
    }
}

/// Compact brief for the LLM (prose only; numbers are quoted, not generated).
pub fn llm_brief(label: &str, score: &OpportunityScore, supporting: &[EvidenceUnit], competitors: &[Competitor]) -> String {
    let mut s = format!(
        "Problem cluster: {label}\nScore: {:.1}/100 ({} confidence). Dimensions: ",
        score.total,
        score.confidence.as_str()
    );
    s.push_str(
        &score
            .dimensions
            .iter()
            .map(|d| format!("{} {:.1}", d.dimension.as_str(), d.value))
            .collect::<Vec<_>>()
            .join(", "),
    );
    if !score.deductions.is_empty() {
        s.push_str("\nDisconfirming signals: ");
        s.push_str(&score.deductions.iter().map(|d| d.reason.clone()).collect::<Vec<_>>().join("; "));
    }
    if !competitors.is_empty() {
        s.push_str("\nExisting products: ");
        s.push_str(&competitors.iter().take(5).map(|c| c.name.clone()).collect::<Vec<_>>().join(", "));
    }
    s.push_str("\nUser quotes:\n");
    for e in supporting.iter().take(6) {
        let q: String = e.quote.chars().take(220).collect();
        s.push_str(&format!("- ({}) {q}\n", e.platform.label()));
    }
    s
}
