use super::*;
use aode_score::{score, ScoringInput, ScoringParams};
use chrono::{Duration, TimeZone};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 0, 0, 0).unwrap()
}

fn eu(id: &str, p: Platform) -> EvidenceUnit {
    let mut e = EvidenceUnit::disconfirming(
        id,
        p,
        "https://example.com/x",
        now() - Duration::days(2),
        "Reconciling invoices by hand is a <nightmare>".into(),
        SignalKind::AdequateWorkaround { workaround: "x".into() },
        "t",
    );
    e.polarity = Polarity::Supporting;
    e.signal = None;
    e.intensity = 4;
    e.channel = if p == Platform::Reddit { "r/SaaS".into() } else { "hn/comments".into() };
    e
}

fn sample_report(with_deduction: bool) -> ReportData {
    let mut top = vec![];
    for r in 0..5 {
        let mut ev = vec![eu(&format!("a{r}"), Platform::HackerNews), eu(&format!("b{r}"), Platform::Reddit), eu(&format!("c{r}"), Platform::Reddit)];
        let mut dis = vec![];
        if with_deduction && r == 0 {
            let d = EvidenceUnit::disconfirming(
                "comp",
                Platform::AppStore,
                "https://apps.apple.com/x",
                now(),
                "\"Invoicer\" 4.8★".into(),
                SignalKind::CompetitorRating { name: "Invoicer".into(), rating: 4.8, rating_count: 900, source: Platform::AppStore },
                "app_store",
            );
            dis.push(d.clone());
            ev.push(d);
        }
        let s = score(&ScoringInput { evidence: &ev, weights: &Weights::default(), params: &ScoringParams::default(), now: now() });
        let sup: Vec<EvidenceUnit> = ev.iter().filter(|e| e.is_supporting()).cloned().collect();
        let assumptions = assumptions::assumptions(&assumptions::AssumptionContext {
            label: "invoices",
            score: &s,
            supporting: &sup,
            competitors: &[],
        });
        top.push(OpportunityView {
            rank: r + 1,
            cluster_id: format!("c_{r}"),
            label: "Reconciling invoices by hand".into(),
            category: "finance_accounting".into(),
            keywords: vec!["invoice".into()],
            narrative: narrative::template("Reconciling invoices by hand", &s, &sup, &[]),
            score: s,
            supporting: sup.iter().map(EvidenceView::from).collect(),
            disconfirming: dis.iter().map(EvidenceView::from).collect(),
            competitors: vec![],
            assumptions,
            weekly_series: vec![0, 1, 2, 3],
        });
    }
    top.sort_by(|a, b| b.score.total.partial_cmp(&a.score.total).unwrap());
    for (i, o) in top.iter_mut().enumerate() {
        o.rank = i + 1;
    }
    ReportData {
        run_id: "run_test".into(),
        date: "2026-11-27".into(),
        generated_at: now(),
        scoring_version: SCORING_VERSION.into(),
        weights: Weights::default(),
        stats: serde_json::json!({"raw_items_in_window": 10, "window_days": 56, "supporting_evidence": 15, "clusters": 7, "scored": 7, "rejected": 2, "deductions_applied": 1}),
        clusters: top
            .iter()
            .map(|o| ClusterSummary {
                cluster_id: o.cluster_id.clone(),
                label: o.label.clone(),
                category: o.category.clone(),
                total: o.score.total,
                total_before_deductions: o.score.total_before_deductions,
                confidence: o.score.confidence,
                supporting_count: o.score.supporting_count,
                platforms: o.score.platforms.clone(),
                status: "top".into(),
                weekly_series: o.weekly_series.clone(),
            })
            .collect(),
        top,
        rejected_this_week: vec![Rejection {
            run_id: "run_test".into(),
            cluster_id: "c_x".into(),
            label: "Single platform thing".into(),
            reason: "evidence from only 1 platform".into(),
            total: Some(40.0),
            created_at: now(),
        }],
        coverage: vec![SourceCoverage {
            source: "hacker_news".into(),
            raw_items: 10,
            supporting_units: 5,
            disconfirming_units: 0,
            fetched_this_run: Some(10),
            new_this_run: Some(3),
            error: None,
        }],
        heatmap: vec![HeatCell { category: "finance_accounting".into(), platform: Platform::Reddit, count: 3 }],
        warnings: vec![],
    }
}

#[test]
fn renders_site_and_passes_definition_of_done() {
    let dir = std::env::temp_dir().join(format!("aode_report_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = sample_report(true);
    let files = write_site(&dir, &data).unwrap();
    assert!(files.len() >= 9);
    let index = std::fs::read_to_string(dir.join("index.html")).unwrap();
    assert!(index.contains("Top opportunities"));
    assert!(index.contains("points removed by"));
    let opp = std::fs::read_to_string(dir.join("opportunity").join(format!("{}.html", data.top[0].cluster_id))).unwrap();
    assert!(opp.contains("What would need to be true"));
    // quotes are HTML-escaped
    assert!(opp.contains("&lt;nightmare&gt;"));
    let dash = std::fs::read_to_string(dir.join("dashboard.html")).unwrap();
    assert!(dash.contains("Rejected this week"));
    let checks = verify::verify(&data, Some(&dir));
    for c in &checks {
        assert!(c.passed, "{} failed: {}", c.name, c.detail);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_fails_without_disconfirming_signals() {
    let data = sample_report(false);
    let checks = verify::verify(&data, None);
    let c = checks.iter().find(|c| c.name.contains("disconfirming")).unwrap();
    assert!(!c.passed, "falsification check must fail when no deductions exist");
}
