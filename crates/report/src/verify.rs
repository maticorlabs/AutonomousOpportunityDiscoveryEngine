//! Mechanical check of the v1 definition of done against a report's data.

use crate::ReportData;
use aode_domain::{Platform, Polarity};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Check {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

pub fn verify(data: &ReportData, dir: Option<&Path>) -> Vec<Check> {
    let mut out = vec![];
    let mut push = |name: &str, passed: bool, detail: String| out.push(Check { name: name.into(), passed, detail });

    push(
        "top-5 present",
        data.top.len() == 5,
        format!("{} ranked opportunities (need 5)", data.top.len()),
    );

    let sorted = data.top.windows(2).all(|w| w[0].score.total >= w[1].score.total);
    push("ranked by score", sorted, "top list ordered by Rust-computed total".into());

    let bad_platforms: Vec<String> = data
        .top
        .iter()
        .filter(|o| {
            let p: BTreeSet<Platform> =
                o.supporting.iter().filter(|e| e.polarity == Polarity::Supporting).map(|e| e.platform).collect();
            o.supporting.len() < 2 || p.len() < 2
        })
        .map(|o| o.cluster_id.clone())
        .collect();
    push(
        "≥2 evidence units from different platforms",
        !data.top.is_empty() && bad_platforms.is_empty(),
        if bad_platforms.is_empty() { "all opportunities cross-platform".into() } else { format!("failing: {bad_platforms:?}") },
    );

    let few: Vec<String> = data.top.iter().filter(|o| o.assumptions.len() < 3).map(|o| o.cluster_id.clone()).collect();
    push(
        "≥3 assumptions each",
        !data.top.is_empty() && few.is_empty(),
        if few.is_empty() { "ok".into() } else { format!("failing: {few:?}") },
    );

    let with_ded = data.top.iter().filter(|o| o.score.deductions.iter().any(|d| d.applied > 0.0)).count();
    push(
        "≥1 top-5 opportunity lowered by a disconfirming signal",
        with_ded >= 1,
        format!("{with_ded} of {} have applied deductions", data.top.len()),
    );

    let logged = data
        .top
        .iter()
        .flat_map(|o| o.score.deductions.iter().map(move |d| (o, d)))
        .all(|(o, d)| !d.evidence_unit_id.is_empty() && o.disconfirming.iter().any(|e| e.id == d.evidence_unit_id));
    push("every deduction cites its evidence unit", logged, "deduction.evidence_unit_id resolves to shown evidence".into());

    push(
        "rejected-this-week section populated",
        !data.rejected_this_week.is_empty(),
        format!("{} rejections in the last 7 days", data.rejected_this_week.len()),
    );

    if let Some(dir) = dir {
        let mut missing = vec![];
        for f in ["index.html", "dashboard.html", "data.json", "data.js"] {
            if !dir.join(f).exists() {
                missing.push(f.to_string());
            }
        }
        for o in &data.top {
            let f = format!("opportunity/{}.html", o.cluster_id);
            if !dir.join(&f).exists() {
                missing.push(f);
            }
        }
        // No server needed: pages must not fetch() anything.
        let fetches = ["index.html", "dashboard.html"]
            .iter()
            .filter_map(|f| std::fs::read_to_string(dir.join(f)).ok())
            .any(|s| s.contains("fetch("));
        push(
            "static files present, no server needed",
            missing.is_empty() && !fetches,
            if missing.is_empty() { "all pages written; no fetch() calls".into() } else { format!("missing: {missing:?}") },
        );
    }
    out
}
