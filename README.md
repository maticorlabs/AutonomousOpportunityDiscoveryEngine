# Autonomous Opportunity Discovery Engine (`aode`)

Every night the engine discovers pain points across public communities, clusters them across platforms,
scores each cluster on nine transparent dimensions, tries to **falsify** it, and writes a ranked static HTML
report to `reports/YYYY-MM-DD/`.

```
ingest ─► extract ─► embed + cluster ─► gate ─► falsify ─► score ─► rank ─► narrate ─► report ─► verify
HN/Reddit  Ollama or   fastembed         ≥2       App Store   pure     top 5   LLM or     static    definition
/PH        rules       (bge-small)       platforms GitHub/PH  Rust             template   HTML      of done
```

## Quick start (Windows / PowerShell)

```powershell
copy .env.example .env        # then fill in the credentials you have
cargo build --release
.\target\release\aode init-config          # writes config/aode.toml with all defaults
.\target\release\aode run --backfill       # first run: fetch 8 weeks of history
start reports\<date>\index.html
```

Then either schedule `aode run` with Windows Task Scheduler, or keep the built-in scheduler and API running:

```powershell
.\target\release\aode serve               # apalis cron at local midnight + API on 127.0.0.1:8787
```

Requirements: Rust (MSVC toolchain, pinned in `rust-toolchain.toml`) and Visual Studio Build Tools. For LLM
extraction you also need [Ollama](https://ollama.com) with `qwen2.5:7b`. Without Ollama the rules extractor is used
automatically. The first run downloads the bge-small embedding model (~130 MB) into `data/models/`.

## Commands

| Command | Purpose |
|---|---|
| `aode run [--backfill] [--skip-ingest] [--source hacker_news]` | One full pipeline run, then the report and the definition-of-done check |
| `aode validate-source <hacker_news\|reddit\|product_hunt> [--sample 15]` | Fetch one source, extract a sample, write a review sheet to `data/validation/` |
| `aode rescore [run_id\|latest]` | Recompute every stored score from the run's evidence snapshot. Fails on any mismatch |
| `aode verify [report_dir]` | Check a report against the v1 definition of done (exit code 1 on failure) |
| `aode render <report_dir>` | Re-render the HTML from `data.json` |
| `aode runs`, `aode status` | Show recent runs and database counts |
| `aode serve [--run-now]` | Start the nightly scheduler and the HTTP API |

### API (`aode serve`)

`GET /health` · `GET /runs` · `POST /runs` (`{"skip_ingest":true}`) · `GET /runs/{id}` ·
`GET /opportunities` · `GET /opportunities/{cluster_id}?run=` · `GET /reports/<date>/index.html`

## Workspace layout

| Crate | Responsibility |
|---|---|
| `crates/domain` | `EvidenceUnit`, `OpportunityScore`, `Deduction`, `Cluster` and the other shared types |
| `crates/score` | **Pure** scoring engine: no I/O, no clock, no LLM, 30 unit tests including golden values |
| `crates/store` | SQLite (rusqlite, bundled) holding raw items, evidence, embeddings, runs, per-run evidence snapshots, scores, deductions and rejections |
| `crates/ingest` | Source adapters: Hacker News (Algolia), Reddit (OAuth or public JSON), Product Hunt (GraphQL) |
| `crates/extract` | Pain prefilter, Ollama JSON-schema extractor, rules extractor, LLM prose |
| `crates/cluster` | fastembed (bge-small) or TF-IDF embeddings, deterministic average-linkage clustering (threshold 0.68, calibrated on real HN data) |
| `crates/falsify` | App Store competitors, Product Hunt launches, GitHub open-source alternatives, declining trend |
| `crates/report` | Static site with inline SVG charts and Rust-generated assumptions, plus the definition-of-done verifier |
| `crates/pipeline` | Orchestration, config and per-source validation |
| `apps/aode` | CLI, apalis cron scheduler and axum API |

## Scoring model (v1.0.0)

Each of the nine dimensions is 0–10 and is computed in `crates/score` **only from Evidence Unit fields**. The LLM
fills fields such as intensity and whether paying is mentioned. It never produces a number that is used directly
as a score. The total is the weighted mean × 10, giving 0–100 (weights are in config, equal by default).

| Dimension | Base computation |
|---|---|
| pain_intensity | mean intensity (1–5) mapped to 0–8.5, plus up to 1.5 for median engagement |
| recurrence | 8.5·(1−e^(−voices/10)), plus 1.5 × share of units mentioning recurrence |
| cross_platform_validation | 1→2, 2→5, 3→7.5, 4→9, 5→10 platforms, plus 0.25 per extra channel (max 1) |
| wtp_signal | min(8, 20 × share of units mentioning paying), plus 2 if a price is stated |
| status_quo_cost | 2 + 5 × share with a painful workaround or stated cost, +1.5 for ≥2 h/week, +1.5 for a money cost |
| competition_gap | 9 − 0.75 per distinct tool users mention (max −4) |
| trend_direction | 5 (neutral) + up to 5 for a rising weekly slope. Declines count only as deductions |
| build_feasibility | 8.5 minus penalties for regulated, hardware, integrations and data-heavy flags |
| distribution_feasibility | 2.5 + 1.25 per community (max 4), +1 for marketplace presence, +1 for an active audience |

**Falsification deductions** are applied to a dimension *before* the total is computed. Each one is logged with
its triggering Evidence Unit id and capped at 6 points per dimension:

| Signal | Dimension | Amount |
|---|---|---|
| Competitor rated > 4.0 (≥20 ratings; App Store / Product Hunt) | competition_gap | 1.5 + 2·(rating − 4.0) |
| Open-source alternative with ≥500 GitHub stars | competition_gap | 1 + stars/10k (max 2) |
| Workaround described as "works fine" | status_quo_cost | 1.0 each |
| Declining weekly volume (relative slope < −5%/week) | trend_direction | min(5, 15·\|slope\|) |

Confidence is **HIGH** at ≥15 units from ≥3 platforms, **MEDIUM** at ≥5 units from ≥2 platforms, and **LOW**
otherwise.

Reproducibility: every run stores the weights, the scoring parameters and a snapshot of each cluster's evidence.
`aode rescore` recomputes all scores and fails on any difference.

## Ranking gates and rejections

A cluster is rejected, and listed under "rejected this week" with its reason, when:
- its evidence comes from fewer than 2 platforms, or it has fewer than 3 evidence units; or
- its final score is below 35 after falsification. The reason names the largest deduction and the weakest
  dimension.

## Sources and staged rollout

Following CLAUDE.md, sources are enabled one at a time and checked with `aode validate-source` before the next is
added.

| Source | Status |
|---|---|
| Hacker News (Algolia search + front page + Ask HN) | enabled |
| Reddit r/SaaS, r/SomebodyMakeThis, r/startups, r/AppIdeas | enabled |
| Reddit r/androidapps, r/macapps, r/healthIT, r/RealEstateTechnology | listed in config, disabled until validated |
| Product Hunt comments and launches | enabled when `PRODUCTHUNT_TOKEN` is set |
| App Store reviews, Google Play reviews, Indie Hackers | not yet implemented (next stage) |
| G2 / Capterra | not scraped: robots.txt and anti-bot protection. Competitor ratings come from the App Store and Product Hunt |

## Design decisions and deviations

- **Trend analysis uses a least-squares slope in pure Rust** (`aode_score::relative_slope`) instead of polars. It
  is the same calculation, but it lives in the unit-tested scoring crate and avoids polars' very long compile time
  on this machine.
- **The local LLM runs on the CPU only** (about 2 minutes per item here). Each run sends the highest-signal
  candidates to the LLM (`extract.max_llm_items_per_run`, default 40), and everything else goes through the rules
  extractor. LLM results are cached by content hash, and over later nights they replace the rule-based evidence.
- **Credentials are read at startup** from the environment or `.env`. Restart `aode serve` after changing them.
- **Reddit requires OAuth.** Unauthenticated `.json` requests now return HTTP 403, so Reddit needs a "script" app.
  Without Reddit or Product Hunt, every cluster is single-platform and is correctly rejected.
- **Quotes are verified**: if the LLM's "verbatim" quote does not appear in the source text, it is replaced with a
  real sentence from the source.
