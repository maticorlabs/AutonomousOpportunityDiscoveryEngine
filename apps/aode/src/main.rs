//! `aode` – Autonomous Opportunity Discovery Engine.

mod api;
mod scheduler;

use aode_ingest::SourceId;
use aode_pipeline::{rerender, rescore, run_pipeline, AppConfig, RunOptions};
use aode_store::Store;
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "aode", version, about = "Autonomous opportunity discovery & ranking engine")]
struct Cli {
    /// Path to the TOML config (defaults are used if it doesn't exist).
    #[arg(long, global = true, default_value = "config/aode.toml")]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write the default configuration file.
    InitConfig {
        #[arg(long)]
        force: bool,
    },
    /// Run the full pipeline once and write today's report.
    Run {
        /// Analyse existing data only (no fetching).
        #[arg(long)]
        skip_ingest: bool,
        /// Fetch `backfill_days` of history instead of `lookback_days`.
        #[arg(long)]
        backfill: bool,
        /// Only ingest these sources (hacker_news, reddit, product_hunt).
        #[arg(long = "source")]
        sources: Vec<String>,
        /// Override extract.max_llm_items_per_run for this run.
        #[arg(long)]
        llm_budget: Option<usize>,
        /// Use only the rules extractor and template prose for this run.
        #[arg(long)]
        no_llm: bool,
    },
    /// Fetch one source, extract a sample and write a review sheet.
    ValidateSource {
        source: String,
        #[arg(long, default_value_t = 15)]
        sample: usize,
    },
    /// Recompute a run's scores from its evidence snapshot and compare.
    Rescore {
        /// Run id, or "latest".
        #[arg(default_value = "latest")]
        run: String,
    },
    /// Check a report against the v1 definition of done.
    Verify {
        /// Report directory (default: latest run's report).
        dir: Option<PathBuf>,
    },
    /// Re-render HTML from a report directory's data.json.
    Render { dir: PathBuf },
    /// List recent runs.
    Runs {
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Show database counts.
    Status,
    /// Start the nightly scheduler (apalis cron) and the HTTP API.
    Serve {
        /// Also run the pipeline once at startup.
        #[arg(long)]
        run_now: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,ort=warn,hyper=warn,reqwest=warn".into()),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();
    let cfg = AppConfig::load(&cli.config)?;

    if let Cmd::InitConfig { force } = cli.cmd {
        if cli.config.exists() && !force {
            bail!("{} already exists (use --force to overwrite)", cli.config.display());
        }
        if let Some(p) = cli.config.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&cli.config, AppConfig::default().to_toml()?)?;
        println!("wrote {}", cli.config.display());
        return Ok(());
    }

    let store = Arc::new(Store::open(&cfg.database_path)?);

    match cli.cmd {
        Cmd::InitConfig { .. } => unreachable!(),
        Cmd::Run { skip_ingest, backfill, sources, llm_budget, no_llm } => {
            let mut cfg = cfg;
            if let Some(n) = llm_budget {
                cfg.extract.max_llm_items_per_run = n;
            }
            if no_llm {
                cfg.extract.mode = "rules".into();
                cfg.llm_prose = false;
            }
            let sources = sources
                .iter()
                .map(|s| SourceId::parse(s).with_context(|| format!("unknown source {s}")))
                .collect::<Result<Vec<_>>>()?;
            store.fail_stale_runs()?;
            let s = run_pipeline(&store, &cfg, &RunOptions { skip_ingest, backfill, sources, trigger: "cli".into() }).await?;
            println!("\nReport: {}/index.html", s.report_dir);
            println!("\nTop opportunities:");
            for (i, (id, title, total)) in s.top.iter().enumerate() {
                println!("  #{} {:>5.1}  {title}  ({id})", i + 1, total);
            }
            print_checks(&s.checks);
        }
        Cmd::ValidateSource { source, sample } => {
            let src = SourceId::parse(&source).with_context(|| format!("unknown source {source}"))?;
            let r = aode_pipeline::validate::validate_source(&store, &cfg, src, sample).await?;
            println!(
                "{}: fetched {}, {} candidates, {}/{} sampled extracted as pain points ({})\nReview sheet: {}",
                src.as_str(),
                r.fetched,
                r.candidates,
                r.pain_points,
                r.sampled,
                r.extractor,
                r.path.display()
            );
        }
        Cmd::Rescore { run } => {
            let run_id = if run == "latest" {
                store.latest_successful_run()?.context("no successful runs")?.id
            } else {
                run
            };
            let rows = rescore(&store, &run_id)?;
            let mismatches = rows.iter().filter(|r| r.1 != r.2).count();
            for (id, old, new) in &rows {
                println!("{id}  stored {old:>6.2}  recomputed {new:>6.2}  {}", if old == new { "✓" } else { "✗" });
            }
            println!("{} clusters, {mismatches} mismatches", rows.len());
            if mismatches > 0 {
                bail!("scores are not reproducible");
            }
        }
        Cmd::Verify { dir } => {
            let dir = match dir {
                Some(d) => d,
                None => PathBuf::from(
                    store.latest_successful_run()?.and_then(|r| r.report_dir).context("no report yet")?,
                ),
            };
            let data: aode_report::ReportData =
                serde_json::from_str(&std::fs::read_to_string(dir.join("data.json")).context("reading data.json")?)?;
            let checks = aode_report::verify::verify(&data, Some(&dir));
            print_checks(&checks);
            if checks.iter().any(|c| !c.passed) {
                std::process::exit(1);
            }
        }
        Cmd::Render { dir } => {
            rerender(&dir)?;
            println!("re-rendered {}", dir.display());
        }
        Cmd::Runs { limit } => {
            for r in store.list_runs(limit)? {
                println!(
                    "{}  {:<9} {:<4} {}  {}",
                    r.id,
                    r.status,
                    r.trigger,
                    r.report_dir.unwrap_or_default(),
                    r.error.unwrap_or_default()
                );
            }
        }
        Cmd::Status => {
            println!("raw items by platform: {:?}", store.count_raw_by_platform()?);
            println!("evidence by platform/polarity: {:?}", store.evidence_count()?);
            if let Some(r) = store.latest_successful_run()? {
                println!("latest run: {} → {}", r.id, r.report_dir.unwrap_or_default());
            }
        }
        Cmd::Serve { run_now } => {
            store.fail_stale_runs()?;
            let state = api::AppState::new(store.clone(), Arc::new(cfg.clone()));
            if run_now {
                state.trigger("startup".into(), RunOptions::default());
            }
            let api = tokio::spawn(api::serve(state.clone()));
            let cron = tokio::spawn(scheduler::run(state.clone()));
            tokio::select! {
                r = api => r??,
                r = cron => r??,
                _ = tokio::signal::ctrl_c() => println!("shutting down"),
            }
        }
    }
    Ok(())
}

fn print_checks(checks: &[aode_report::verify::Check]) {
    println!("\nDefinition of done:");
    for c in checks {
        println!("  {} {} — {}", if c.passed { "✓" } else { "✗" }, c.name, c.detail);
    }
}
