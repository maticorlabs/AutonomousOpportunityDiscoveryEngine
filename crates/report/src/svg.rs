//! Inline SVG charts generated in Rust (no JS, works from file://).
//! Colors come from CSS custom properties so light/dark themes both work.

use crate::{HeatCell, SourceCoverage};
use aode_domain::*;
use html_escape::encode_text;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// Horizontal bars per dimension: final value solid, deducted part hatched.
pub fn score_bars(score: &OpportunityScore, compact: bool) -> String {
    let row_h = if compact { 16.0 } else { 26.0 };
    let label_w = if compact { 150.0 } else { 190.0 };
    let bar_w = if compact { 170.0 } else { 300.0 };
    let w = label_w + bar_w + 60.0;
    let h = row_h * 9.0 + 6.0;
    let font = if compact { 10.5 } else { 13.0 };
    let mut s = String::new();
    let _ = write!(
        s,
        r#"<svg class="chart" viewBox="0 0 {w} {h}" width="100%" style="max-width:{w}px" role="img" aria-label="Score breakdown">
<defs><pattern id="hatch" width="5" height="5" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><rect width="5" height="5" fill="var(--bad-bg)"/><line x1="0" y1="0" x2="0" y2="5" stroke="var(--bad)" stroke-width="2"/></pattern></defs>"#
    );
    for (i, d) in score.dimensions.iter().enumerate() {
        let y = i as f64 * row_h + 3.0;
        let bh = row_h - if compact { 5.0 } else { 9.0 };
        let base_px = d.base / 10.0 * bar_w;
        let val_px = d.value / 10.0 * bar_w;
        let _ = write!(
            s,
            r#"<text x="{tx}" y="{ty}" font-size="{font}" text-anchor="end" fill="var(--muted)">{label}</text>
<rect x="{label_w}" y="{y}" width="{bar_w}" height="{bh}" rx="3" fill="var(--track)"/>"#,
            tx = label_w - 8.0,
            ty = y + bh / 2.0 + font / 3.0,
            label = encode_text(d.dimension.label()),
        );
        if base_px > val_px + 0.5 {
            let _ = write!(
                s,
                r#"<rect x="{x}" y="{y}" width="{wd}" height="{bh}" rx="3" fill="url(#hatch)"><title>−{ded:.2} from falsification</title></rect>"#,
                x = label_w + val_px,
                wd = base_px - val_px,
                ded = d.base - d.value,
            );
        }
        let _ = write!(
            s,
            r#"<rect x="{label_w}" y="{y}" width="{val_px}" height="{bh}" rx="3" fill="var(--accent)"><title>{title}</title></rect>
<text x="{vx}" y="{ty}" font-size="{font}" fill="var(--fg)">{v:.1}</text>"#,
            vx = label_w + bar_w + 8.0,
            ty = y + bh / 2.0 + font / 3.0,
            v = d.value,
            title = encode_text(&d.rationale),
        );
    }
    s.push_str("</svg>");
    s
}

pub fn sparkline(series: &[u32], w: u32, h: u32) -> String {
    if series.is_empty() {
        return String::new();
    }
    let max = (*series.iter().max().unwrap_or(&1)).max(1) as f64;
    let (wf, hf) = (w as f64, h as f64);
    let step = if series.len() > 1 { (wf - 4.0) / (series.len() - 1) as f64 } else { 0.0 };
    let pts: Vec<String> = series
        .iter()
        .enumerate()
        .map(|(i, v)| format!("{:.1},{:.1}", 2.0 + i as f64 * step, hf - 3.0 - (*v as f64 / max) * (hf - 6.0)))
        .collect();
    let last = pts.last().cloned().unwrap_or_default();
    let (lx, ly) = last.split_once(',').unwrap_or(("0", "0"));
    format!(
        r#"<svg class="spark" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img" aria-label="Weekly mentions {series:?}"><title>Weekly mentions (oldest → newest): {series:?}</title><polyline fill="none" stroke="var(--accent)" stroke-width="2" points="{}"/><circle cx="{lx}" cy="{ly}" r="2.5" fill="var(--accent)"/></svg>"#,
        pts.join(" ")
    )
}

/// Multi-line trend chart for the top opportunities.
pub fn trend_lines(rows: &[(usize, String, Vec<u32>)]) -> String {
    let (w, h, pad) = (640.0, 220.0, 30.0);
    let max = rows.iter().flat_map(|r| r.2.iter()).copied().max().unwrap_or(1).max(1) as f64;
    let n = rows.iter().map(|r| r.2.len()).max().unwrap_or(0);
    if n < 2 {
        return "<p class=\"muted\">Not enough history yet.</p>".into();
    }
    let colors = ["var(--c1)", "var(--c2)", "var(--c3)", "var(--c4)", "var(--c5)"];
    let step = (w - 2.0 * pad) / (n - 1) as f64;
    let mut s = format!(
        r#"<svg class="chart" viewBox="0 0 {w} {h}" width="100%" style="max-width:{w}px" role="img" aria-label="Weekly mention trend">"#
    );
    for k in 0..=4 {
        let y = pad + (h - 2.0 * pad) * k as f64 / 4.0;
        let val = max * (4 - k) as f64 / 4.0;
        let _ = write!(
            s,
            r#"<line x1="{pad}" x2="{x2}" y1="{y}" y2="{y}" stroke="var(--track)"/><text x="{tx}" y="{ty}" font-size="10" text-anchor="end" fill="var(--muted)">{val:.0}</text>"#,
            x2 = w - pad,
            tx = pad - 4.0,
            ty = y + 3.0
        );
    }
    for i in 0..n {
        let wk = n - 1 - i;
        let label = if wk == 0 { "this wk".to_string() } else { format!("-{wk}w") };
        let _ = write!(
            s,
            r#"<text x="{x}" y="{y}" font-size="10" text-anchor="middle" fill="var(--muted)">{label}</text>"#,
            x = pad + i as f64 * step,
            y = h - 8.0
        );
    }
    for (idx, (rank, label, series)) in rows.iter().enumerate() {
        let color = colors[idx % colors.len()];
        let pts: Vec<String> = series
            .iter()
            .enumerate()
            .map(|(i, v)| format!("{:.1},{:.1}", pad + i as f64 * step, pad + (h - 2.0 * pad) * (1.0 - *v as f64 / max)))
            .collect();
        let _ = write!(
            s,
            r#"<polyline fill="none" stroke="{color}" stroke-width="2.2" points="{}"><title>#{rank} {}</title></polyline>"#,
            pts.join(" "),
            encode_text(label)
        );
    }
    s.push_str("</svg>");
    s
}

/// Category × platform heatmap of supporting evidence.
pub fn heatmap(cells: &[HeatCell]) -> String {
    let cats: BTreeSet<&str> = cells.iter().map(|c| c.category.as_str()).collect();
    let plats: BTreeSet<Platform> = cells.iter().map(|c| c.platform).collect();
    if cats.is_empty() {
        return "<p class=\"muted\">No evidence yet.</p>".into();
    }
    let map: BTreeMap<(&str, Platform), usize> = cells.iter().map(|c| ((c.category.as_str(), c.platform), c.count)).collect();
    let max = cells.iter().map(|c| c.count).max().unwrap_or(1).max(1) as f64;
    let (label_w, cell_w, cell_h, head_h) = (150.0, 96.0, 28.0, 30.0);
    let w = label_w + cell_w * plats.len() as f64 + 10.0;
    let h = head_h + cell_h * cats.len() as f64 + 4.0;
    let mut s = format!(
        r#"<svg class="chart" viewBox="0 0 {w} {h}" width="100%" style="max-width:{w}px" role="img" aria-label="Category heatmap">"#
    );
    for (j, p) in plats.iter().enumerate() {
        let _ = write!(
            s,
            r#"<text x="{x}" y="20" font-size="11" text-anchor="middle" fill="var(--muted)">{}</text>"#,
            p.label(),
            x = label_w + cell_w * j as f64 + cell_w / 2.0
        );
    }
    for (i, c) in cats.iter().enumerate() {
        let y = head_h + cell_h * i as f64;
        let pretty = c.replace('_', " ");
        let _ = write!(
            s,
            r#"<text x="{x}" y="{ty}" font-size="11.5" text-anchor="end" fill="var(--fg)">{}</text>"#,
            encode_text(&pretty),
            x = label_w - 8.0,
            ty = y + cell_h / 2.0 + 4.0
        );
        for (j, p) in plats.iter().enumerate() {
            let n = map.get(&(*c, *p)).copied().unwrap_or(0);
            let op = if n == 0 { 0.0 } else { 0.15 + 0.85 * (n as f64 / max) };
            let x = label_w + cell_w * j as f64;
            let text_fill = if op > 0.55 { "var(--on-accent)" } else { "var(--fg)" };
            let _ = write!(
                s,
                r#"<rect x="{x1}" y="{y1}" width="{cw}" height="{ch}" rx="4" fill="var(--track)"/><rect x="{x1}" y="{y1}" width="{cw}" height="{ch}" rx="4" fill="var(--accent)" fill-opacity="{op:.2}"><title>{pretty} · {pl}: {n}</title></rect><text x="{tx}" y="{ty}" font-size="11" text-anchor="middle" fill="{text_fill}">{n}</text>"#,
                x1 = x + 2.0,
                y1 = y + 2.0,
                cw = cell_w - 4.0,
                ch = cell_h - 4.0,
                pl = p.label(),
                tx = x + cell_w / 2.0,
                ty = y + cell_h / 2.0 + 4.0
            );
        }
    }
    s.push_str("</svg>");
    s
}

pub fn coverage_bars(rows: &[SourceCoverage]) -> String {
    let rows: Vec<&SourceCoverage> = rows.iter().filter(|r| r.raw_items > 0 || r.fetched_this_run.is_some()).collect();
    if rows.is_empty() {
        return "<p class=\"muted\">No sources fetched yet.</p>".into();
    }
    let max = rows.iter().map(|r| r.raw_items).max().unwrap_or(1).max(1) as f64;
    let (label_w, bar_w, row_h) = (130.0, 360.0, 30.0);
    let w = label_w + bar_w + 140.0;
    let h = row_h * rows.len() as f64 + 4.0;
    let mut s = format!(
        r#"<svg class="chart" viewBox="0 0 {w} {h}" width="100%" style="max-width:{w}px" role="img" aria-label="Source coverage">"#
    );
    for (i, r) in rows.iter().enumerate() {
        let y = i as f64 * row_h + 4.0;
        let raw_px = r.raw_items as f64 / max * bar_w;
        let ev_px = (r.supporting_units as f64 / max * bar_w).min(raw_px.max(2.0));
        let label = Platform::parse(&r.source).map(|p| p.label().to_string()).unwrap_or_else(|| r.source.clone());
        let _ = write!(
            s,
            r#"<text x="{tx}" y="{ty}" font-size="12" text-anchor="end" fill="var(--fg)">{label}</text>
<rect x="{label_w}" y="{y}" width="{raw_px:.1}" height="20" rx="3" fill="var(--track)"><title>{raw} raw items</title></rect>
<rect x="{label_w}" y="{y}" width="{ev_px:.1}" height="20" rx="3" fill="var(--accent)"><title>{ev} supporting evidence units</title></rect>
<text x="{vx}" y="{ty}" font-size="11.5" fill="var(--muted)">{raw} items · {ev} evidence</text>"#,
            tx = label_w - 8.0,
            ty = y + 14.0,
            raw = r.raw_items,
            ev = r.supporting_units,
            vx = label_w + raw_px.max(ev_px) + 8.0,
            label = encode_text(&label),
        );
    }
    s.push_str("</svg>");
    s
}
