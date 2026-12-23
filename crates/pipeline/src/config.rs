use aode_cluster::ClusterConfig;
use aode_domain::Weights;
use aode_extract::ExtractConfig;
use aode_falsify::FalsifyConfig;
use aode_ingest::IngestConfig;
use aode_score::ScoringParams;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RankingConfig {
    pub top_n: usize,
    /// Opportunities must cite evidence from at least this many platforms.
    pub min_platforms: usize,
    pub min_supporting: usize,
    /// Final totals below this are rejected.
    pub min_total_score: f64,
}

impl Default for RankingConfig {
    fn default() -> Self {
        RankingConfig { top_n: 5, min_platforms: 2, min_supporting: 3, min_total_score: 35.0 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScheduleConfig {
    /// 6-field cron (sec min hour day month weekday), evaluated in local time.
    pub cron: String,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        ScheduleConfig { cron: "0 0 0 * * *".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiConfig {
    pub bind: String,
}

impl Default for ApiConfig {
    fn default() -> Self {
        ApiConfig { bind: "127.0.0.1:8787".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub database_path: String,
    pub reports_dir: String,
    /// Evidence created within this many days is clustered and scored.
    pub analysis_window_days: u32,
    /// Use the local LLM to write opportunity prose (falls back to templates).
    pub llm_prose: bool,
    pub weights: Weights,
    pub scoring: ScoringParams,
    pub ranking: RankingConfig,
    pub ingest: IngestConfig,
    pub extract: ExtractConfig,
    pub cluster: ClusterConfig,
    pub falsify: FalsifyConfig,
    pub schedule: ScheduleConfig,
    pub api: ApiConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig {
            database_path: "data/aode.db".into(),
            reports_dir: "reports".into(),
            analysis_window_days: 56,
            llm_prose: true,
            weights: Weights::default(),
            scoring: ScoringParams::default(),
            ranking: RankingConfig::default(),
            ingest: IngestConfig::default(),
            extract: ExtractConfig::default(),
            cluster: ClusterConfig::default(),
            falsify: FalsifyConfig::default(),
            schedule: ScheduleConfig::default(),
            api: ApiConfig::default(),
        }
    }
}

impl AppConfig {
    /// Load from TOML; a missing file yields defaults.
    pub fn load(path: &Path) -> Result<AppConfig> {
        if !path.exists() {
            tracing::info!("config {} not found – using defaults", path.display());
            return Ok(AppConfig::default());
        }
        let s = std::fs::read_to_string(path)?;
        toml::from_str(&s).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(self)?)
    }
}
