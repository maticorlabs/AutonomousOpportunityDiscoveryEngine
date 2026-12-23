//! SQLite persistence (rusqlite, bundled). Synchronous API guarded by a mutex;
//! the pipeline is I/O bound on HTTP, so a single connection is plenty.

use aode_domain::*;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

const SCHEMA: &str = include_str!("schema.sql");
const SCHEMA_VERSION: i64 = 1;

pub struct Store {
    conn: Mutex<Connection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunRecord {
    pub id: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub status: String,
    pub trigger: String,
    pub report_dir: Option<String>,
    pub scoring_version: String,
    pub weights: Weights,
    pub stats: serde_json::Value,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredScore {
    pub cluster_id: String,
    pub rank: Option<i64>,
    pub score: OpportunityScore,
}

fn ts(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn parse_ts(s: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s)
        .with_context(|| format!("bad timestamp {s}"))?
        .with_timezone(&Utc))
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Store> {
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path.as_ref())
            .with_context(|| format!("opening {}", path.as_ref().display()))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < SCHEMA_VERSION {
            conn.execute_batch(SCHEMA).context("applying schema")?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(Store { conn: Mutex::new(conn) })
    }

    fn c(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ------------------------------------------------------------------ raw items

    /// Insert raw items, updating engagement numbers on existing rows.
    /// Returns the number of *new* items.
    pub fn upsert_raw_items(&self, items: &[RawItem]) -> Result<usize> {
        let mut conn = self.c();
        let tx = conn.transaction()?;
        let mut new = 0;
        {
            let mut exists = tx.prepare("SELECT 1 FROM raw_items WHERE id = ?1")?;
            let mut insert = tx.prepare(
                "INSERT INTO raw_items (id, platform, channel, kind, url, author, title, body, score,
                    num_comments, created_at, fetched_at, content_hash, extra)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?;
            let mut update = tx.prepare(
                "UPDATE raw_items SET score = ?2, num_comments = ?3, fetched_at = ?4, extra = ?5 WHERE id = ?1",
            )?;
            for it in items {
                let present = exists.query_row([&it.id], |_| Ok(())).optional()?.is_some();
                if present {
                    update.execute(params![
                        it.id,
                        it.score,
                        it.num_comments,
                        ts(&it.fetched_at),
                        it.extra.to_string()
                    ])?;
                } else {
                    insert.execute(params![
                        it.id,
                        it.platform.as_str(),
                        it.channel,
                        it.kind.as_str(),
                        it.url,
                        it.author,
                        it.title,
                        it.body,
                        it.score,
                        it.num_comments,
                        ts(&it.created_at),
                        ts(&it.fetched_at),
                        it.content_hash(),
                        it.extra.to_string()
                    ])?;
                    new += 1;
                }
            }
        }
        tx.commit()?;
        Ok(new)
    }

    fn row_to_raw(r: &rusqlite::Row<'_>) -> rusqlite::Result<(RawItem, String, String, String, String, String)> {
        Ok((
            RawItem {
                id: r.get(0)?,
                platform: Platform::HackerNews, // patched below
                channel: r.get(2)?,
                kind: ItemKind::Post, // patched below
                url: r.get(4)?,
                author: r.get(5)?,
                title: r.get(6)?,
                body: r.get(7)?,
                score: r.get(8)?,
                num_comments: r.get(9)?,
                created_at: Utc::now(),
                fetched_at: Utc::now(),
                extra: serde_json::Value::Null,
            },
            r.get::<_, String>(1)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(10)?,
            r.get::<_, String>(11)?,
            r.get::<_, String>(12)?,
        ))
    }

    fn finish_raw(t: (RawItem, String, String, String, String, String)) -> Result<RawItem> {
        let (mut it, platform, kind, created, fetched, extra) = t;
        it.platform = Platform::parse(&platform).with_context(|| format!("platform {platform}"))?;
        it.kind = ItemKind::parse(&kind).with_context(|| format!("kind {kind}"))?;
        it.created_at = parse_ts(&created)?;
        it.fetched_at = parse_ts(&fetched)?;
        it.extra = serde_json::from_str(&extra).unwrap_or(serde_json::Value::Null);
        Ok(it)
    }

    const RAW_COLS: &'static str = "id, platform, channel, kind, url, author, title, body, score, num_comments, created_at, fetched_at, extra";

    pub fn raw_items_since(&self, since: DateTime<Utc>) -> Result<Vec<RawItem>> {
        let conn = self.c();
        let mut st = conn.prepare(&format!(
            "SELECT {} FROM raw_items WHERE created_at >= ?1 ORDER BY created_at, id",
            Self::RAW_COLS
        ))?;
        let rows = st.query_map([ts(&since)], Self::row_to_raw)?;
        rows.map(|r| Self::finish_raw(r?)).collect()
    }

    pub fn raw_item(&self, id: &str) -> Result<Option<RawItem>> {
        let conn = self.c();
        let mut st = conn.prepare(&format!("SELECT {} FROM raw_items WHERE id = ?1", Self::RAW_COLS))?;
        let r = st.query_row([id], Self::row_to_raw).optional()?;
        r.map(Self::finish_raw).transpose()
    }

    /// Raw items created since `since` that `extractor` has not processed yet.
    pub fn raw_items_pending(&self, extractor: &str, since: DateTime<Utc>) -> Result<Vec<RawItem>> {
        let conn = self.c();
        let mut st = conn.prepare(&format!(
            "SELECT {} FROM raw_items r WHERE created_at >= ?1 AND kind != 'launch'
               AND NOT EXISTS (SELECT 1 FROM extraction_log l WHERE l.raw_item_id = r.id AND l.extractor = ?2)
             ORDER BY created_at, id",
            Self::RAW_COLS
                .split(", ")
                .map(|c| format!("r.{c}"))
                .collect::<Vec<_>>()
                .join(", ")
        ))?;
        let rows = st.query_map(params![ts(&since), extractor], Self::row_to_raw)?;
        rows.map(|r| Self::finish_raw(r?)).collect()
    }

    pub fn launches_since(&self, since: DateTime<Utc>) -> Result<Vec<RawItem>> {
        Ok(self
            .raw_items_since(since)?
            .into_iter()
            .filter(|i| i.kind == ItemKind::Launch)
            .collect())
    }

    pub fn count_raw_by_platform(&self) -> Result<HashMap<String, i64>> {
        let conn = self.c();
        let mut st = conn.prepare("SELECT platform, COUNT(*) FROM raw_items GROUP BY platform")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ------------------------------------------------------------------ extraction

    pub fn log_extraction(&self, raw_item_id: &str, extractor: &str, produced: bool) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO extraction_log (raw_item_id, extractor, produced_eu, extracted_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![raw_item_id, extractor, produced as i64, ts(&Utc::now())],
        )?;
        Ok(())
    }

    pub fn cache_get(&self, content_hash: &str, extractor: &str) -> Result<Option<String>> {
        Ok(self
            .c()
            .query_row(
                "SELECT result_json FROM extraction_cache WHERE content_hash = ?1 AND extractor = ?2",
                params![content_hash, extractor],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn cache_put(&self, content_hash: &str, extractor: &str, json: &str) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO extraction_cache (content_hash, extractor, result_json, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![content_hash, extractor, json, ts(&Utc::now())],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------------ evidence

    pub fn upsert_evidence(&self, eu: &EvidenceUnit) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO evidence_units (id, raw_item_id, platform, channel, polarity, extractor, created_at, data_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                eu.id,
                eu.raw_item_id,
                eu.platform.as_str(),
                eu.channel,
                eu.polarity.as_str(),
                eu.extractor,
                ts(&eu.created_at),
                serde_json::to_string(eu)?
            ],
        )?;
        Ok(())
    }

    /// Remove evidence for a raw item produced by a different extractor family
    /// (used when an LLM extraction supersedes a rule-based one).
    pub fn delete_evidence_for_raw_except(&self, raw_item_id: &str, keep_id: Option<&str>) -> Result<usize> {
        let n = self.c().execute(
            "DELETE FROM evidence_units WHERE raw_item_id = ?1 AND id != COALESCE(?2, '')",
            params![raw_item_id, keep_id],
        )?;
        Ok(n)
    }

    pub fn evidence_since(&self, since: DateTime<Utc>, polarity: Option<Polarity>) -> Result<Vec<EvidenceUnit>> {
        let conn = self.c();
        let mut st = conn.prepare(
            "SELECT data_json FROM evidence_units WHERE created_at >= ?1 AND (?2 IS NULL OR polarity = ?2) ORDER BY id",
        )?;
        let rows = st.query_map(params![ts(&since), polarity.map(|p| p.as_str())], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }

    pub fn evidence_by_ids(&self, ids: &[String]) -> Result<Vec<EvidenceUnit>> {
        let conn = self.c();
        let mut st = conn.prepare("SELECT data_json FROM evidence_units WHERE id = ?1")?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(j) = st.query_row([id], |r| r.get::<_, String>(0)).optional()? {
                out.push(serde_json::from_str(&j)?);
            }
        }
        Ok(out)
    }

    pub fn evidence_count(&self) -> Result<HashMap<String, i64>> {
        let conn = self.c();
        let mut st = conn.prepare("SELECT platform || '/' || polarity, COUNT(*) FROM evidence_units GROUP BY 1")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ------------------------------------------------------------------ embeddings

    pub fn embedding_get(&self, eu_id: &str, model: &str) -> Result<Option<Vec<f32>>> {
        let blob: Option<Vec<u8>> = self
            .c()
            .query_row(
                "SELECT vector FROM embeddings WHERE evidence_unit_id = ?1 AND model = ?2",
                params![eu_id, model],
                |r| r.get(0),
            )
            .optional()?;
        Ok(blob.map(|b| {
            b.chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        }))
    }

    pub fn embedding_put(&self, eu_id: &str, model: &str, v: &[f32]) -> Result<()> {
        let bytes: Vec<u8> = v.iter().flat_map(|f| f.to_le_bytes()).collect();
        self.c().execute(
            "INSERT OR REPLACE INTO embeddings (evidence_unit_id, model, dims, vector) VALUES (?1, ?2, ?3, ?4)",
            params![eu_id, model, v.len() as i64, bytes],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------------ runs

    /// `started_at` is also the reference time used for scoring (trend
    /// windows), so it is stored at second precision and reused by rescore.
    pub fn create_run(
        &self,
        id: &str,
        started_at: DateTime<Utc>,
        trigger: &str,
        weights: &Weights,
        stats: &serde_json::Value,
    ) -> Result<()> {
        self.c().execute(
            "INSERT INTO runs (id, started_at, status, trigger, scoring_version, weights_json, stats_json)
             VALUES (?1, ?2, 'running', ?3, ?4, ?5, ?6)",
            params![id, ts(&started_at), trigger, SCORING_VERSION, serde_json::to_string(weights)?, stats.to_string()],
        )?;
        Ok(())
    }

    /// Mark runs left in `running` state (e.g. after a crash) as failed.
    pub fn fail_stale_runs(&self) -> Result<usize> {
        Ok(self.c().execute(
            "UPDATE runs SET status = 'failed', error = 'interrupted', finished_at = ?1 WHERE status = 'running'",
            params![ts(&Utc::now())],
        )?)
    }

    pub fn finish_run(
        &self,
        id: &str,
        status: &str,
        report_dir: Option<&str>,
        stats: &serde_json::Value,
        error: Option<&str>,
    ) -> Result<()> {
        self.c().execute(
            "UPDATE runs SET finished_at = ?2, status = ?3, report_dir = ?4, stats_json = ?5, error = ?6 WHERE id = ?1",
            params![id, ts(&Utc::now()), status, report_dir, stats.to_string(), error],
        )?;
        Ok(())
    }

    fn row_to_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<[Option<String>; 10]> {
        let mut out: [Option<String>; 10] = Default::default();
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = r.get(i)?;
        }
        Ok(out)
    }

    fn finish_run_row(c: [Option<String>; 10]) -> Result<RunRecord> {
        let [id, started, finished, status, trigger, report_dir, sv, weights, stats, error] = c;
        Ok(RunRecord {
            id: id.unwrap_or_default(),
            started_at: parse_ts(&started.unwrap_or_default())?,
            finished_at: finished.map(|f| parse_ts(&f)).transpose()?,
            status: status.unwrap_or_default(),
            trigger: trigger.unwrap_or_default(),
            report_dir,
            scoring_version: sv.unwrap_or_default(),
            weights: serde_json::from_str(&weights.unwrap_or_default())?,
            stats: serde_json::from_str(&stats.unwrap_or_else(|| "{}".into()))?,
            error,
        })
    }

    const RUN_COLS: &'static str =
        "id, started_at, finished_at, status, trigger, report_dir, scoring_version, weights_json, stats_json, error";

    pub fn get_run(&self, id: &str) -> Result<Option<RunRecord>> {
        let conn = self.c();
        let r = conn
            .query_row(&format!("SELECT {} FROM runs WHERE id = ?1", Self::RUN_COLS), [id], Self::row_to_run)
            .optional()?;
        r.map(Self::finish_run_row).transpose()
    }

    pub fn list_runs(&self, limit: usize) -> Result<Vec<RunRecord>> {
        let conn = self.c();
        let mut st = conn.prepare(&format!(
            "SELECT {} FROM runs ORDER BY started_at DESC LIMIT ?1",
            Self::RUN_COLS
        ))?;
        let rows = st.query_map([limit as i64], Self::row_to_run)?;
        rows.map(|r| Self::finish_run_row(r?)).collect()
    }

    pub fn latest_successful_run(&self) -> Result<Option<RunRecord>> {
        Ok(self.list_runs(50)?.into_iter().find(|r| r.status == "succeeded"))
    }

    pub fn record_source_fetch(
        &self,
        run_id: &str,
        source: &str,
        fetched: usize,
        new_items: usize,
        error: Option<&str>,
    ) -> Result<()> {
        self.c().execute(
            "INSERT INTO source_fetches (run_id, source, fetched, new_items, error, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![run_id, source, fetched as i64, new_items as i64, error, ts(&Utc::now())],
        )?;
        Ok(())
    }

    pub fn source_fetches(&self, run_id: &str) -> Result<Vec<(String, i64, i64, Option<String>)>> {
        let conn = self.c();
        let mut st =
            conn.prepare("SELECT source, fetched, new_items, error FROM source_fetches WHERE run_id = ?1 ORDER BY source")?;
        let rows = st.query_map([run_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ------------------------------------------------------------------ clusters & scores

    /// Raw item ids already processed by exactly this extractor.
    pub fn extracted_ids(&self, extractor: &str) -> Result<std::collections::HashSet<String>> {
        let conn = self.c();
        let mut st = conn.prepare("SELECT raw_item_id FROM extraction_log WHERE extractor = ?1")?;
        let rows = st.query_map([extractor], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Raw item ids processed by any extractor whose id starts with `prefix`.
    pub fn extracted_ids_with_prefix(&self, prefix: &str) -> Result<std::collections::HashSet<String>> {
        let conn = self.c();
        let mut st = conn.prepare("SELECT raw_item_id FROM extraction_log WHERE substr(extractor, 1, length(?1)) = ?1")?;
        let rows = st.query_map([prefix], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Persist a cluster with a snapshot of all linked evidence (supporting +
    /// disconfirming) exactly as it was scored.
    pub fn save_cluster(&self, run_id: &str, cluster: &Cluster, members: &[EvidenceUnit]) -> Result<()> {
        let mut conn = self.c();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO clusters (run_id, cluster_id, label, category, keywords_json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run_id, cluster.id, cluster.label, cluster.category, serde_json::to_string(&cluster.keywords)?],
        )?;
        tx.execute(
            "DELETE FROM cluster_members WHERE run_id = ?1 AND cluster_id = ?2",
            params![run_id, cluster.id],
        )?;
        {
            let mut ins = tx.prepare(
                "INSERT OR IGNORE INTO cluster_members (run_id, cluster_id, evidence_unit_id, data_json) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for eu in members {
                ins.execute(params![run_id, cluster.id, eu.id, serde_json::to_string(eu)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Clusters of a run with the snapshot of *all* linked evidence.
    pub fn load_clusters(&self, run_id: &str) -> Result<Vec<(Cluster, Vec<EvidenceUnit>)>> {
        let conn = self.c();
        let mut st = conn.prepare(
            "SELECT cluster_id, label, category, keywords_json FROM clusters WHERE run_id = ?1 ORDER BY cluster_id",
        )?;
        let heads: Vec<(String, String, String, String)> = st
            .query_map([run_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut mem = conn.prepare(
            "SELECT data_json FROM cluster_members WHERE run_id = ?1 AND cluster_id = ?2 ORDER BY evidence_unit_id",
        )?;
        let mut out = Vec::new();
        for (id, label, category, kw) in heads {
            let jsons: Vec<String> =
                mem.query_map(params![run_id, id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            let members: Vec<EvidenceUnit> =
                jsons.iter().map(|j| serde_json::from_str(j)).collect::<serde_json::Result<_>>()?;
            let member_ids = members.iter().filter(|e| e.is_supporting()).map(|e| e.id.clone()).collect();
            out.push((
                Cluster { id, label, category, keywords: serde_json::from_str(&kw)?, member_ids },
                members,
            ));
        }
        Ok(out)
    }

    pub fn save_competitors(&self, run_id: &str, cluster_id: &str, comps: &[Competitor]) -> Result<()> {
        let conn = self.c();
        conn.execute(
            "DELETE FROM competitors WHERE run_id = ?1 AND cluster_id = ?2",
            params![run_id, cluster_id],
        )?;
        for c in comps {
            conn.execute(
                "INSERT INTO competitors (run_id, cluster_id, data_json) VALUES (?1, ?2, ?3)",
                params![run_id, cluster_id, serde_json::to_string(c)?],
            )?;
        }
        Ok(())
    }

    pub fn load_competitors(&self, run_id: &str, cluster_id: &str) -> Result<Vec<Competitor>> {
        let conn = self.c();
        let mut st = conn.prepare("SELECT data_json FROM competitors WHERE run_id = ?1 AND cluster_id = ?2")?;
        let rows = st.query_map(params![run_id, cluster_id], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }

    pub fn save_score(&self, run_id: &str, cluster_id: &str, score: &OpportunityScore, rank: Option<i64>) -> Result<()> {
        let mut conn = self.c();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO scores (run_id, cluster_id, total, confidence, rank, score_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![run_id, cluster_id, score.total, score.confidence.as_str(), rank, serde_json::to_string(score)?],
        )?;
        tx.execute(
            "DELETE FROM deductions WHERE run_id = ?1 AND cluster_id = ?2",
            params![run_id, cluster_id],
        )?;
        for d in &score.deductions {
            tx.execute(
                "INSERT INTO deductions (run_id, cluster_id, dimension, amount, applied, reason, evidence_unit_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![run_id, cluster_id, d.dimension.as_str(), d.amount, d.applied, d.reason, d.evidence_unit_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_scores(&self, run_id: &str) -> Result<Vec<StoredScore>> {
        let conn = self.c();
        let mut st = conn.prepare(
            "SELECT cluster_id, rank, score_json FROM scores WHERE run_id = ?1 ORDER BY total DESC, cluster_id",
        )?;
        let rows = st.query_map([run_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, String>(2)?))
        })?;
        rows.map(|r| {
            let (cluster_id, rank, j) = r?;
            Ok(StoredScore { cluster_id, rank, score: serde_json::from_str(&j)? })
        })
        .collect()
    }

    pub fn save_rejection(&self, r: &Rejection) -> Result<()> {
        self.c().execute(
            "INSERT INTO rejections (run_id, cluster_id, label, reason, total, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![r.run_id, r.cluster_id, r.label, r.reason, r.total, ts(&r.created_at)],
        )?;
        Ok(())
    }

    pub fn rejections_since(&self, since: DateTime<Utc>) -> Result<Vec<Rejection>> {
        let conn = self.c();
        let mut st = conn.prepare(
            "SELECT run_id, cluster_id, label, reason, total, created_at FROM rejections
             WHERE created_at >= ?1 ORDER BY created_at DESC",
        )?;
        let rows = st.query_map([ts(&since)], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<f64>>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        rows.map(|r| {
            let (run_id, cluster_id, label, reason, total, created) = r?;
            Ok(Rejection { run_id, cluster_id, label, reason, total, created_at: parse_ts(&created)? })
        })
        .collect()
    }

    pub fn save_narrative(&self, run_id: &str, cluster_id: &str, json: &serde_json::Value) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO narratives (run_id, cluster_id, data_json) VALUES (?1, ?2, ?3)",
            params![run_id, cluster_id, json.to_string()],
        )?;
        Ok(())
    }

    pub fn load_narrative(&self, run_id: &str, cluster_id: &str) -> Result<Option<serde_json::Value>> {
        let s: Option<String> = self
            .c()
            .query_row(
                "SELECT data_json FROM narratives WHERE run_id = ?1 AND cluster_id = ?2",
                params![run_id, cluster_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(s.map(|s| serde_json::from_str(&s)).transpose()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn item(id: &str) -> RawItem {
        RawItem {
            id: RawItem::make_id(Platform::HackerNews, id),
            platform: Platform::HackerNews,
            channel: "hn".into(),
            kind: ItemKind::Comment,
            url: format!("https://news.ycombinator.com/item?id={id}"),
            author: Some("alice".into()),
            title: None,
            body: "I wish there was a tool for invoices".into(),
            score: 3,
            num_comments: 0,
            created_at: Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap(),
            fetched_at: Utc::now(),
            extra: serde_json::json!({}),
        }
    }

    #[test]
    fn raw_items_roundtrip_and_dedupe() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.upsert_raw_items(&[item("1"), item("2")]).unwrap(), 2);
        assert_eq!(s.upsert_raw_items(&[item("1")]).unwrap(), 0);
        let since = Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap();
        let all = s.raw_items_since(since).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].body, item("1").body);
        let pending = s.raw_items_pending("rules@1", since).unwrap();
        assert_eq!(pending.len(), 2);
        s.log_extraction(&all[0].id, "rules@1", true).unwrap();
        assert_eq!(s.raw_items_pending("rules@1", since).unwrap().len(), 1);
    }

    #[test]
    fn embeddings_roundtrip() {
        let s = Store::open_in_memory().unwrap();
        s.embedding_put("eu_1", "m", &[0.5, -1.25, 3.0]).unwrap();
        assert_eq!(s.embedding_get("eu_1", "m").unwrap(), Some(vec![0.5, -1.25, 3.0]));
        assert_eq!(s.embedding_get("eu_1", "other").unwrap(), None);
    }

    #[test]
    fn runs_roundtrip() {
        let s = Store::open_in_memory().unwrap();
        s.create_run("r1", Utc::now(), "cli", &Weights::default(), &serde_json::json!({})).unwrap();
        s.finish_run("r1", "succeeded", Some("reports/x"), &serde_json::json!({"a": 1}), None)
            .unwrap();
        let r = s.get_run("r1").unwrap().unwrap();
        assert_eq!(r.status, "succeeded");
        assert_eq!(r.weights, Weights::default());
        assert_eq!(s.latest_successful_run().unwrap().unwrap().id, "r1");
    }
}
