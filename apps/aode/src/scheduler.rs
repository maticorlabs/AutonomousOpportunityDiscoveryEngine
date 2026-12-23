//! Nightly pipeline via apalis cron.

use crate::api::AppState;
use aode_pipeline::RunOptions;
use apalis::prelude::*;
use apalis_cron::{CronStream, Schedule};
use chrono::{DateTime, Local};
use std::str::FromStr;

/// One cron tick.
#[derive(Debug, Clone)]
pub struct NightlyTick(pub DateTime<Local>);

impl From<DateTime<Local>> for NightlyTick {
    fn from(t: DateTime<Local>) -> Self {
        NightlyTick(t)
    }
}

async fn on_tick(tick: NightlyTick, state: Data<AppState>) {
    tracing::info!("cron tick at {} – starting nightly pipeline", tick.0);
    let state: AppState = (*state).clone();
    // Runs to completion here so apalis doesn't start overlapping jobs.
    if let Err(e) = state.run_blocking("cron".into(), RunOptions::default()).await {
        tracing::error!("nightly run failed: {e:#}");
    }
}

pub async fn run(state: AppState) -> anyhow::Result<()> {
    let schedule = Schedule::from_str(&state.cfg.schedule.cron)
        .map_err(|e| anyhow::anyhow!("invalid cron '{}': {e}", state.cfg.schedule.cron))?;
    if let Some(next) = schedule.upcoming(Local).next() {
        tracing::info!("scheduler: next nightly run at {next}");
    }
    let worker = WorkerBuilder::new("aode-nightly")
        .data(state)
        .backend(CronStream::new_with_timezone(schedule, Local))
        .build_fn(on_tick);
    Monitor::new().register(worker).run().await?;
    Ok(())
}
