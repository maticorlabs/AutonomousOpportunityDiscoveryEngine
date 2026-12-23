use super::*;
use chrono::{Duration, TimeZone};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 0, 0, 0).unwrap()
}

/// Builder for a supporting evidence unit with neutral defaults.
fn eu(id: &str) -> EvidenceUnit {
    EvidenceUnit {
        id: id.to_string(),
        raw_item_id: format!("raw:{id}"),
        platform: Platform::HackerNews,
        channel: "hn".into(),
        url: "https://example.com".into(),
        author: Some(format!("user_{id}")),
        created_at: now() - Duration::days(1),
        polarity: Polarity::Supporting,
        quote: "quote".into(),
        pain_statement: "pain".into(),
        intensity: 3,
        frequency_hint: false,
        wtp_mentioned: false,
        wtp_amount_usd: None,
        workaround: None,
        workaround_sentiment: WorkaroundSentiment::None,
        time_cost_hours_per_week: None,
        money_cost_usd_per_month: None,
        competitors_mentioned: vec![],
        category: "productivity".into(),
        engagement: 0,
        complexity_flags: vec![],
        signal: None,
        extractor: "test".into(),
    }
}

fn on(mut e: EvidenceUnit, p: Platform, ch: &str) -> EvidenceUnit {
    e.platform = p;
    e.channel = ch.into();
    e
}

fn dis(id: &str, signal: SignalKind) -> EvidenceUnit {
    EvidenceUnit::disconfirming(id, Platform::AppStore, "https://x", now(), "q".into(), signal, "test")
}

fn run(ev: &[EvidenceUnit]) -> OpportunityScore {
    let w = Weights::default();
    let p = ScoringParams::default();
    score(&ScoringInput { evidence: ev, weights: &w, params: &p, now: now() })
}

fn sample() -> Vec<EvidenceUnit> {
    let mut v = vec![];
    for i in 0..6 {
        let mut e = on(eu(&format!("h{i}")), Platform::HackerNews, "hn");
        e.intensity = 4;
        e.engagement = 30;
        v.push(e);
    }
    for i in 0..4 {
        let mut e = on(eu(&format!("r{i}")), Platform::Reddit, "r/SaaS");
        e.intensity = 5;
        e.wtp_mentioned = i % 2 == 0;
        e.workaround_sentiment = WorkaroundSentiment::Painful;
        v.push(e);
    }
    v
}

// ------------------------------------------------------------- invariants

#[test]
fn all_dimensions_within_bounds_and_total_within_0_100() {
    let s = run(&sample());
    for d in Dimension::ALL {
        let v = s.get(d);
        assert!((0.0..=10.0).contains(&v), "{d:?} = {v}");
    }
    assert!((0.0..=100.0).contains(&s.total));
    assert_eq!(s.dimensions.len(), 9);
}

#[test]
fn empty_evidence_scores_low_without_panicking() {
    let s = run(&[]);
    assert_eq!(s.pain_intensity, 0.0);
    assert_eq!(s.confidence, Confidence::Low);
    assert!(s.total < 30.0);
}

#[test]
fn scoring_is_deterministic_and_order_independent() {
    let a = sample();
    let mut b = sample();
    b.reverse();
    let sa = run(&a);
    let sb = run(&b);
    assert_eq!(sa, sb);
    assert_eq!(serde_json::to_string(&sa).unwrap(), serde_json::to_string(&run(&a)).unwrap());
}

#[test]
fn total_is_equal_weighted_mean_times_ten() {
    let s = run(&sample());
    let mean: f64 = Dimension::ALL.iter().map(|d| s.get(*d)).sum::<f64>() / 9.0;
    assert!((s.total - mean * 10.0).abs() < 0.06, "{} vs {}", s.total, mean * 10.0);
}

#[test]
fn weights_change_total() {
    let ev = sample();
    let mut w = Weights::default();
    w.wtp_signal = 0.0;
    w.pain_intensity = 5.0;
    let p = ScoringParams::default();
    let s1 = score(&ScoringInput { evidence: &ev, weights: &w, params: &p, now: now() });
    let s0 = run(&ev);
    assert_ne!(s0.total, s1.total);
    // Dimension values are weight-independent.
    assert_eq!(s0.pain_intensity, s1.pain_intensity);
}

#[test]
fn zero_weights_give_zero_total() {
    let w = Weights {
        pain_intensity: 0.0,
        recurrence: 0.0,
        cross_platform_validation: 0.0,
        wtp_signal: 0.0,
        status_quo_cost: 0.0,
        competition_gap: 0.0,
        trend_direction: 0.0,
        build_feasibility: 0.0,
        distribution_feasibility: 0.0,
    };
    let p = ScoringParams::default();
    let s = score(&ScoringInput { evidence: &sample(), weights: &w, params: &p, now: now() });
    assert_eq!(s.total, 0.0);
}

// ------------------------------------------------------------- dimensions

#[test]
fn higher_intensity_means_higher_pain() {
    let mut lo = vec![eu("a"), eu("b")];
    lo.iter_mut().for_each(|e| e.intensity = 1);
    let mut hi = lo.clone();
    hi.iter_mut().for_each(|e| e.intensity = 5);
    assert!(run(&hi).pain_intensity > run(&lo).pain_intensity);
    assert_eq!(run(&lo).pain_intensity, 0.0);
}

#[test]
fn intensity_is_clamped_to_valid_range() {
    let mut e = eu("a");
    e.intensity = 200;
    let s = run(&[e]);
    assert!(s.pain_intensity <= 10.0);
}

#[test]
fn recurrence_counts_distinct_voices_not_units() {
    let mut same = vec![eu("a"), eu("b"), eu("c")];
    same.iter_mut().for_each(|e| e.author = Some("same".into()));
    let distinct = vec![eu("a"), eu("b"), eu("c")];
    assert!(run(&distinct).recurrence > run(&same).recurrence);
}

#[test]
fn cross_platform_rewards_more_platforms() {
    let one = vec![eu("a"), eu("b")];
    let two = vec![eu("a"), on(eu("b"), Platform::Reddit, "r/SaaS")];
    let three = vec![
        eu("a"),
        on(eu("b"), Platform::Reddit, "r/SaaS"),
        on(eu("c"), Platform::ProductHunt, "ph"),
    ];
    let (s1, s2, s3) = (run(&one), run(&two), run(&three));
    assert!(s1.cross_platform_validation < s2.cross_platform_validation);
    assert!(s2.cross_platform_validation < s3.cross_platform_validation);
    assert_eq!(s2.platforms.len(), 2);
}

#[test]
fn wtp_share_and_explicit_price() {
    let none = vec![eu("a"), eu("b")];
    let mut some = none.clone();
    some[0].wtp_mentioned = true;
    let mut priced = some.clone();
    priced[0].wtp_amount_usd = Some(29.0);
    let (a, b, c) = (run(&none), run(&some), run(&priced));
    assert_eq!(a.wtp_signal, 0.0);
    assert!(b.wtp_signal > a.wtp_signal);
    assert!((c.wtp_signal - b.wtp_signal - 2.0).abs() < 1e-9);
}

#[test]
fn status_quo_cost_rises_with_painful_workarounds_and_costs() {
    let plain = vec![eu("a"), eu("b")];
    let mut costly = plain.clone();
    costly[0].workaround_sentiment = WorkaroundSentiment::Painful;
    costly[1].time_cost_hours_per_week = Some(5.0);
    costly[1].money_cost_usd_per_month = Some(100.0);
    assert_eq!(run(&plain).status_quo_cost, 2.0);
    assert_eq!(run(&costly).status_quo_cost, 10.0);
}

#[test]
fn competitor_mentions_reduce_competition_gap() {
    let plain = vec![eu("a")];
    let mut crowded = plain.clone();
    crowded[0].competitors_mentioned = vec!["Notion".into(), "notion".into(), "Airtable".into()];
    assert_eq!(run(&plain).competition_gap, 9.0);
    assert_eq!(run(&crowded).competition_gap, 7.5); // 2 distinct (case-insensitive)
}

#[test]
fn build_feasibility_penalises_complexity() {
    let plain = vec![eu("a"), eu("b")];
    let mut hard = plain.clone();
    hard.iter_mut().for_each(|e| e.complexity_flags = vec![ComplexityFlag::Regulated, ComplexityFlag::Hardware]);
    assert_eq!(run(&plain).build_feasibility, 8.5);
    assert_eq!(run(&hard).build_feasibility, 2.0);
}

#[test]
fn distribution_rewards_channels_and_marketplaces() {
    let one = vec![eu("a")];
    let many = vec![
        eu("a"),
        on(eu("b"), Platform::Reddit, "r/SaaS"),
        on(eu("c"), Platform::Reddit, "r/startups"),
        on(eu("d"), Platform::AppStore, "appstore"),
    ];
    assert!(run(&many).distribution_feasibility > run(&one).distribution_feasibility);
}

// ------------------------------------------------------------- trend

#[test]
fn weekly_series_buckets_by_week() {
    let mut a = eu("a");
    a.created_at = now() - Duration::days(1); // newest week
    let mut b = eu("b");
    b.created_at = now() - Duration::days(8); // one week back
    let mut c = eu("c");
    c.created_at = now() - Duration::days(100); // outside window
    let s = weekly_series(&[a, b, c], now(), 4);
    assert_eq!(s, vec![0, 0, 1, 1]);
}

#[test]
fn relative_slope_signs() {
    assert!(relative_slope(&[1, 2, 3, 4]).unwrap() > 0.0);
    assert!(relative_slope(&[4, 3, 2, 1]).unwrap() < 0.0);
    assert_eq!(relative_slope(&[2, 2, 2]).unwrap(), 0.0);
    assert_eq!(relative_slope(&[0, 0, 0]), None);
    assert_eq!(relative_slope(&[5]), None);
}

fn spread(counts: &[u32]) -> Vec<EvidenceUnit> {
    // counts[0] is the oldest of len weeks
    let n = counts.len() as i64;
    let mut v = vec![];
    for (i, &c) in counts.iter().enumerate() {
        let week_ago = n - 1 - i as i64;
        for k in 0..c {
            let mut e = eu(&format!("w{i}_{k}"));
            e.created_at = now() - Duration::days(week_ago * 7 + 1);
            v.push(e);
        }
    }
    v
}

#[test]
fn rising_trend_scores_above_neutral_and_insufficient_is_neutral() {
    let rising = spread(&[1, 1, 2, 2, 3, 3, 4, 5]);
    assert!(run(&rising).trend_direction > 5.0);
    let sparse = spread(&[0, 0, 0, 0, 0, 0, 1, 1]);
    assert_eq!(run(&sparse).trend_direction, 5.0);
    let falling = spread(&[5, 4, 3, 3, 2, 2, 1, 1]);
    // Declines don't reduce the base; they are expressed via deductions.
    assert_eq!(run(&falling).trend_direction, 5.0);
}

// ------------------------------------------------------------- falsification

#[test]
fn strong_competitor_deducts_from_competition_gap_with_evidence_id() {
    let mut ev = sample();
    let d = dis(
        "comp1",
        SignalKind::CompetitorRating { name: "Acme".into(), rating: 4.6, rating_count: 1000, source: Platform::AppStore },
    );
    let did = d.id.clone();
    ev.push(d);
    let before = run(&sample());
    let after = run(&ev);
    assert!(after.competition_gap < before.competition_gap);
    assert!(after.total < before.total);
    assert_eq!(after.total_before_deductions, before.total);
    assert_eq!(after.deductions.len(), 1);
    let ded = &after.deductions[0];
    assert_eq!(ded.dimension, Dimension::CompetitionGap);
    assert_eq!(ded.evidence_unit_id, did);
    assert!((ded.amount - 2.7).abs() < 1e-9);
    assert_eq!(after.disconfirming_count, 1);
}

#[test]
fn weak_or_thin_competitors_do_not_deduct() {
    let mut ev = sample();
    ev.push(dis(
        "c1",
        SignalKind::CompetitorRating { name: "Meh".into(), rating: 3.9, rating_count: 5000, source: Platform::AppStore },
    ));
    ev.push(dis(
        "c2",
        SignalKind::CompetitorRating { name: "New".into(), rating: 5.0, rating_count: 3, source: Platform::AppStore },
    ));
    // rating exactly at threshold: not "> 4.0"
    ev.push(dis(
        "c3",
        SignalKind::CompetitorRating { name: "Edge".into(), rating: 4.0, rating_count: 5000, source: Platform::AppStore },
    ));
    assert!(run(&ev).deductions.is_empty());
}

#[test]
fn works_fine_workaround_deducts_from_status_quo_cost() {
    let mut ev = sample();
    ev.push(dis("w1", SignalKind::AdequateWorkaround { workaround: "a spreadsheet".into() }));
    let s = run(&ev);
    assert_eq!(s.deductions.len(), 1);
    assert_eq!(s.deductions[0].dimension, Dimension::StatusQuoCost);
    assert!(s.status_quo_cost < run(&sample()).status_quo_cost);
}

#[test]
fn declining_volume_deducts_from_trend() {
    let mut ev = sample();
    ev.push(dis("t1", SignalKind::DecliningVolume { relative_slope: -0.2, weeks: 8 }));
    let s = run(&ev);
    assert_eq!(s.deductions[0].dimension, Dimension::TrendDirection);
    assert!((s.deductions[0].amount - 3.0).abs() < 1e-9);
    assert!(s.trend_direction < 5.0);
}

#[test]
fn positive_slope_signal_is_ignored() {
    let mut ev = sample();
    ev.push(dis("t1", SignalKind::DecliningVolume { relative_slope: 0.1, weeks: 8 }));
    assert!(run(&ev).deductions.is_empty());
}

#[test]
fn oss_alternative_threshold() {
    let mut ev = sample();
    ev.push(dis("o1", SignalKind::OpenSourceAlternative { name: "tool".into(), stars: 499 }));
    assert!(run(&ev).deductions.is_empty());
    ev.push(dis("o2", SignalKind::OpenSourceAlternative { name: "big".into(), stars: 20_000 }));
    let s = run(&ev);
    assert_eq!(s.deductions.len(), 1);
    assert!((s.deductions[0].amount - 2.0).abs() < 1e-9);
}

#[test]
fn deductions_never_push_below_zero_and_respect_cap() {
    let mut ev = sample();
    for i in 0..10 {
        ev.push(dis(
            &format!("c{i}"),
            SignalKind::CompetitorRating {
                name: format!("C{i}"),
                rating: 5.0,
                rating_count: 10_000,
                source: Platform::AppStore,
            },
        ));
    }
    let s = run(&ev);
    assert!(s.competition_gap >= 0.0);
    let applied: f64 = s
        .deductions
        .iter()
        .filter(|d| d.dimension == Dimension::CompetitionGap)
        .map(|d| d.applied)
        .sum();
    assert!(applied <= ScoringParams::default().max_deduction_per_dimension + 1e-9);
    // every deduction is logged even when nothing more could be applied
    assert_eq!(s.deductions.len(), 10);
    assert!(s.deductions.iter().all(|d| d.applied <= d.amount + 1e-9));
}

#[test]
fn deductions_never_increase_any_dimension() {
    let base = run(&sample());
    let mut ev = sample();
    ev.push(dis("w", SignalKind::AdequateWorkaround { workaround: "x".into() }));
    ev.push(dis("t", SignalKind::DecliningVolume { relative_slope: -0.5, weeks: 8 }));
    ev.push(dis(
        "c",
        SignalKind::CompetitorRating { name: "c".into(), rating: 4.8, rating_count: 99, source: Platform::AppStore },
    ));
    let after = run(&ev);
    for d in Dimension::ALL {
        assert!(after.get(d) <= base.get(d), "{d:?}");
    }
}

#[test]
fn disconfirming_units_do_not_count_as_support() {
    let mut ev = sample();
    let base = run(&ev);
    ev.push(dis("w", SignalKind::AdequateWorkaround { workaround: "x".into() }));
    let after = run(&ev);
    assert_eq!(after.supporting_count, base.supporting_count);
    assert_eq!(after.platforms, base.platforms); // App Store disconfirmer not counted
    assert_eq!(after.recurrence, base.recurrence);
}

// ------------------------------------------------------------- confidence & rank

#[test]
fn confidence_bands() {
    assert_eq!(confidence(2, 1), Confidence::Low);
    assert_eq!(confidence(10, 1), Confidence::Low);
    assert_eq!(confidence(5, 2), Confidence::Medium);
    assert_eq!(confidence(14, 3), Confidence::Medium);
    assert_eq!(confidence(15, 3), Confidence::High);
}

#[test]
fn rank_order_is_total_then_confidence_then_id() {
    let a = run(&sample());
    let mut b = a.clone();
    b.total += 1.0;
    let mut c = a.clone();
    c.confidence = Confidence::High;
    let mut items = vec![("z", &a), ("b", &b), ("c", &c), ("a", &a)];
    items.sort_by(|x, y| rank_cmp(*x, *y));
    let ids: Vec<&str> = items.iter().map(|x| x.0).collect();
    assert_eq!(ids, vec!["b", "c", "a", "z"]);
}

#[test]
fn golden_sample_score() {
    // Pin the numbers so accidental model changes are caught. If you change
    // the model intentionally, bump SCORING_VERSION and update this test.
    //
    // sample(): 6 HN units (intensity 4, engagement 30) + 4 Reddit units
    // (intensity 5, painful workaround, 2 of them mention paying).
    let s = run(&sample());
    let got: Vec<f64> = Dimension::ALL.iter().map(|d| s.get(*d)).collect();
    assert_eq!(
        got,
        vec![
            8.12, // pain: (4.4-1)/4*8.5 = 7.225 + log10(31)*0.6 = 0.895
            5.37, // recurrence: 8.5*(1-e^-1)
            5.0,  // 2 platforms
            4.0,  // wtp: 2/10*20
            4.0,  // status quo: 2 + 5*0.4
            9.0,  // no competitors mentioned
            5.0,  // 1 active week -> neutral
            8.5,  // no complexity flags
            5.0,  // 2 channels, mean engagement 18
        ]
    );
    assert_eq!(s.total, 59.99);
    assert_eq!(s.confidence, Confidence::Medium);
}
