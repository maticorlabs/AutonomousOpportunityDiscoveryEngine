//! Minimal axum API: on-demand re-runs and JSON queries.
//!
//!   GET  /health
//!   GET  /runs                         recent runs
//!   POST /runs                         start a run {skip_ingest?, backfill?}
//!   GET  /runs/{id}                    run + its scores
//!   GET  /opportunities                latest run's ranked opportunities
//!   GET  /opportunities/{cluster_id}   detail (?run=<id>, default latest)
//!   GET  /reports/...                  static report files

use aode_pipeline::{run_pipeline, AppConfig, RunOptions};
use aode_store::Store;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tower_http::services::ServeDir;

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    pub cfg: Arc<AppConfig>,
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl AppState {
    pub fn new(store: Arc<Store>, cfg: Arc<AppConfig>) -> AppState {
        AppState { store, cfg, lock: Arc::new(tokio::sync::Mutex::new(())) }
    }

    pub fn is_running(&self) -> bool {
        self.lock.try_lock().is_err()
    }

    /// Run the pipeline, waiting for any in-flight run to finish first.
    pub async fn run_blocking(&self, trigger: String, mut opts: RunOptions) -> anyhow::Result<aode_pipeline::RunSummary> {
        let _guard = self.lock.lock().await;
        opts.trigger = trigger;
        run_pipeline(&self.store, &self.cfg, &opts).await
    }

    /// Start a run in the background; false if one is already running.
    pub fn trigger(&self, trigger: String, opts: RunOptions) -> bool {
        if self.is_running() {
            return false;
        }
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.run_blocking(trigger, opts).await {
                tracing::error!("run failed: {e:#}");
            }
        });
        true
    }
}

struct ApiError(anyhow::Error);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": format!("{:#}", self.0)}))).into_response()
    }
}

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(e.into())
    }
}

type ApiResult = Result<Response, ApiError>;

async fn health(State(s): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({"ok": true, "running": s.is_running()}))
}

async fn list_runs(State(s): State<AppState>) -> ApiResult {
    Ok(Json(s.store.list_runs(50)?).into_response())
}

#[derive(Deserialize, Default)]
struct RunRequest {
    #[serde(default)]
    skip_ingest: bool,
    #[serde(default)]
    backfill: bool,
}

async fn start_run(State(s): State<AppState>, body: axum::body::Bytes) -> Response {
    let req: RunRequest = if body.is_empty() {
        RunRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": format!("invalid JSON body: {e}")}))).into_response()
            }
        }
    };
    let opts = RunOptions { skip_ingest: req.skip_ingest, backfill: req.backfill, ..Default::default() };
    if s.trigger("api".into(), opts) {
        (StatusCode::ACCEPTED, Json(json!({"started": true}))).into_response()
    } else {
        (StatusCode::CONFLICT, Json(json!({"started": false, "error": "a run is already in progress"}))).into_response()
    }
}

async fn get_run(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let Some(run) = s.store.get_run(&id)? else {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "run not found"}))).into_response());
    };
    let scores = s.store.load_scores(&id)?;
    Ok(Json(json!({"run": run, "scores": scores})).into_response())
}

fn latest_run_id(s: &AppState) -> anyhow::Result<Option<String>> {
    Ok(s.store.latest_successful_run()?.map(|r| r.id))
}

async fn opportunities(State(s): State<AppState>) -> ApiResult {
    let Some(run_id) = latest_run_id(&s)? else {
        return Ok(Json(json!({"run_id": null, "opportunities": []})).into_response());
    };
    let labels: std::collections::HashMap<String, (String, String)> = s
        .store
        .load_clusters(&run_id)?
        .into_iter()
        .map(|(c, _)| (c.id.clone(), (c.label, c.category)))
        .collect();
    let rows: Vec<serde_json::Value> = s
        .store
        .load_scores(&run_id)?
        .into_iter()
        .filter(|r| r.rank.is_some())
        .map(|r| {
            let (label, category) = labels.get(&r.cluster_id).cloned().unwrap_or_default();
            json!({
                "rank": r.rank, "cluster_id": r.cluster_id, "label": label, "category": category,
                "total": r.score.total, "total_before_deductions": r.score.total_before_deductions,
                "confidence": r.score.confidence, "platforms": r.score.platforms,
                "deductions": r.score.deductions,
            })
        })
        .collect();
    Ok(Json(json!({"run_id": run_id, "opportunities": rows})).into_response())
}

#[derive(Deserialize)]
struct RunQuery {
    run: Option<String>,
}

async fn opportunity(State(s): State<AppState>, Path(cluster_id): Path<String>, Query(q): Query<RunQuery>) -> ApiResult {
    let run_id = match q.run {
        Some(r) => r,
        None => match latest_run_id(&s)? {
            Some(r) => r,
            None => return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "no runs"}))).into_response()),
        },
    };
    let Some((cluster, evidence)) = s.store.load_clusters(&run_id)?.into_iter().find(|(c, _)| c.id == cluster_id) else {
        return Ok((StatusCode::NOT_FOUND, Json(json!({"error": "cluster not found in run"}))).into_response());
    };
    let score = s.store.load_scores(&run_id)?.into_iter().find(|x| x.cluster_id == cluster_id);
    Ok(Json(json!({
        "run_id": run_id,
        "cluster": cluster,
        "score": score,
        "evidence": evidence,
        "competitors": s.store.load_competitors(&run_id, &cluster_id)?,
        "narrative": s.store.load_narrative(&run_id, &cluster_id)?,
    }))
    .into_response())
}

pub async fn serve(state: AppState) -> anyhow::Result<()> {
    let reports = ServeDir::new(&state.cfg.reports_dir);
    let app = Router::new()
        .route("/health", get(health))
        .route("/runs", get(list_runs).post(start_run))
        .route("/runs/{id}", get(get_run))
        .route("/opportunities", get(opportunities))
        .route("/opportunities/{cluster_id}", get(opportunity))
        .nest_service("/reports", reports)
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind(&state.cfg.api.bind).await?;
    tracing::info!("API listening on http://{}", state.cfg.api.bind);
    axum::serve(listener, app).await?;
    Ok(())
}
