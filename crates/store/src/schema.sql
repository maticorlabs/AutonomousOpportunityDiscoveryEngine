-- Schema v1 for the Autonomous Opportunity Discovery Engine.

CREATE TABLE IF NOT EXISTS raw_items (
    id            TEXT PRIMARY KEY,           -- {platform}:{external_id}
    platform      TEXT NOT NULL,
    channel       TEXT NOT NULL,
    kind          TEXT NOT NULL,
    url           TEXT NOT NULL,
    author        TEXT,
    title         TEXT,
    body          TEXT NOT NULL,
    score         INTEGER NOT NULL DEFAULT 0,
    num_comments  INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL,
    fetched_at    TEXT NOT NULL,
    content_hash  TEXT NOT NULL,
    extra         TEXT NOT NULL DEFAULT 'null'
);
CREATE INDEX IF NOT EXISTS idx_raw_items_platform ON raw_items(platform, created_at);
CREATE INDEX IF NOT EXISTS idx_raw_items_hash ON raw_items(content_hash);

-- Items that were looked at by an extractor (whether or not they produced evidence).
CREATE TABLE IF NOT EXISTS extraction_log (
    raw_item_id   TEXT NOT NULL,
    extractor     TEXT NOT NULL,
    produced_eu   INTEGER NOT NULL,
    extracted_at  TEXT NOT NULL,
    PRIMARY KEY (raw_item_id, extractor)
);

-- Cache of LLM extraction results keyed by content hash.
CREATE TABLE IF NOT EXISTS extraction_cache (
    content_hash  TEXT NOT NULL,
    extractor     TEXT NOT NULL,
    result_json   TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    PRIMARY KEY (content_hash, extractor)
);

CREATE TABLE IF NOT EXISTS evidence_units (
    id            TEXT PRIMARY KEY,
    raw_item_id   TEXT NOT NULL,
    platform      TEXT NOT NULL,
    channel       TEXT NOT NULL,
    polarity      TEXT NOT NULL,
    extractor     TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    data_json     TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_eu_raw ON evidence_units(raw_item_id);
CREATE INDEX IF NOT EXISTS idx_eu_polarity ON evidence_units(polarity, created_at);

CREATE TABLE IF NOT EXISTS embeddings (
    evidence_unit_id TEXT NOT NULL,
    model            TEXT NOT NULL,
    dims             INTEGER NOT NULL,
    vector           BLOB NOT NULL,
    PRIMARY KEY (evidence_unit_id, model)
);

CREATE TABLE IF NOT EXISTS runs (
    id               TEXT PRIMARY KEY,
    started_at       TEXT NOT NULL,
    finished_at      TEXT,
    status           TEXT NOT NULL,            -- running | succeeded | failed
    trigger          TEXT NOT NULL,            -- cli | cron | api
    report_dir       TEXT,
    scoring_version  TEXT NOT NULL,
    weights_json     TEXT NOT NULL,
    stats_json       TEXT NOT NULL DEFAULT '{}',
    error            TEXT
);

CREATE TABLE IF NOT EXISTS source_fetches (
    run_id     TEXT NOT NULL,
    source     TEXT NOT NULL,
    fetched    INTEGER NOT NULL,
    new_items  INTEGER NOT NULL,
    error      TEXT,
    at         TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS clusters (
    run_id         TEXT NOT NULL,
    cluster_id     TEXT NOT NULL,
    label          TEXT NOT NULL,
    category       TEXT NOT NULL,
    keywords_json  TEXT NOT NULL,
    PRIMARY KEY (run_id, cluster_id)
);

-- Membership includes both supporting evidence and disconfirming
-- (falsification) evidence linked to the cluster. `data_json` is a snapshot
-- of the evidence unit as scored, so a run can be re-scored bit-for-bit even
-- after evidence is re-extracted later.
CREATE TABLE IF NOT EXISTS cluster_members (
    run_id            TEXT NOT NULL,
    cluster_id        TEXT NOT NULL,
    evidence_unit_id  TEXT NOT NULL,
    data_json         TEXT NOT NULL,
    PRIMARY KEY (run_id, cluster_id, evidence_unit_id)
);

CREATE TABLE IF NOT EXISTS competitors (
    run_id            TEXT NOT NULL,
    cluster_id        TEXT NOT NULL,
    data_json         TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS scores (
    run_id      TEXT NOT NULL,
    cluster_id  TEXT NOT NULL,
    total       REAL NOT NULL,
    confidence  TEXT NOT NULL,
    rank        INTEGER,
    score_json  TEXT NOT NULL,
    PRIMARY KEY (run_id, cluster_id)
);

CREATE TABLE IF NOT EXISTS deductions (
    run_id            TEXT NOT NULL,
    cluster_id        TEXT NOT NULL,
    dimension         TEXT NOT NULL,
    amount            REAL NOT NULL,
    applied           REAL NOT NULL,
    reason            TEXT NOT NULL,
    evidence_unit_id  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS rejections (
    run_id      TEXT NOT NULL,
    cluster_id  TEXT NOT NULL,
    label       TEXT NOT NULL,
    reason      TEXT NOT NULL,
    total       REAL,
    created_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_rejections_time ON rejections(created_at);

-- Rendered prose (LLM or template) for opportunities, keyed by run.
CREATE TABLE IF NOT EXISTS narratives (
    run_id      TEXT NOT NULL,
    cluster_id  TEXT NOT NULL,
    data_json   TEXT NOT NULL,
    PRIMARY KEY (run_id, cluster_id)
);
