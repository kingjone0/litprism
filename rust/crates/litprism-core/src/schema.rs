//! SQLite Schema v1..v18 idempotent migrations — single source of truth aligned 1:1
//! with Python `src/litprism/schema.py` and `src/litprism/materials.py`.

use rusqlite::{params, Connection};
use serde::Serialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const SCHEMA_VERSION: i64 = 18;

#[derive(Debug, Error)]
pub enum SchemaError {
    #[error("迁移 v{version}（{description}）失败：{source}")]
    MigrationFailed {
        version: i64,
        description: &'static str,
        #[source]
        source: rusqlite::Error,
    },
    #[error("SQLite 错误：{0}")]
    Sqlite(#[from] rusqlite::Error),
}

#[derive(Clone, Debug, Serialize)]
pub struct SchemaReport {
    pub user_version: i64,
    pub schema_version: i64,
    pub up_to_date: bool,
    pub tables: Vec<String>,
    pub table_count: usize,
    pub migrations: Vec<String>,
}

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS papers (
    id              TEXT PRIMARY KEY,
    doi             TEXT,
    arxiv_id        TEXT,
    title           TEXT NOT NULL,
    authors         TEXT DEFAULT '[]',
    year            INTEGER,
    venue           TEXT,
    abstract        TEXT,
    url             TEXT,
    source          TEXT DEFAULT 'local_pdf',
    origin          TEXT,
    verify_status   TEXT DEFAULT 'unverified',
    verify_level    TEXT DEFAULT 'unknown',
    verify_confidence REAL DEFAULT 0.0,
    verify_evidence TEXT DEFAULT '{}',
    verified_at     TEXT,
    tags            TEXT DEFAULT '[]',
    note            TEXT DEFAULT '',
    full_text       TEXT,
    fingerprint     TEXT,
    created_at      TEXT,
    updated_at      TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_papers_doi  ON papers(doi) WHERE doi IS NOT NULL AND doi <> '';
CREATE INDEX IF NOT EXISTS idx_papers_fp          ON papers(fingerprint);
CREATE INDEX IF NOT EXISTS idx_papers_verify      ON papers(verify_status);

CREATE TABLE IF NOT EXISTS chunks (
    rowid     INTEGER PRIMARY KEY AUTOINCREMENT,
    id        TEXT UNIQUE NOT NULL,
    paper_id  TEXT NOT NULL,
    page      INTEGER,
    section   TEXT,
    text      TEXT NOT NULL,
    FOREIGN KEY (paper_id) REFERENCES papers(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_chunks_paper ON chunks(paper_id);

CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
    seg_text,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TABLE IF NOT EXISTS analyses (
    paper_id          TEXT PRIMARY KEY,
    research_question TEXT,
    methodology       TEXT,
    experiment_design TEXT,
    key_conclusions   TEXT,
    innovations       TEXT,
    limitations       TEXT,
    field             TEXT,
    keywords          TEXT DEFAULT '[]',
    payload           TEXT DEFAULT '{}',
    model             TEXT,
    created_at        TEXT,
    FOREIGN KEY (paper_id) REFERENCES papers(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS concepts (
    id         TEXT PRIMARY KEY,
    paper_id   TEXT,
    term       TEXT NOT NULL,
    definition TEXT,
    category   TEXT,
    created_at TEXT,
    FOREIGN KEY (paper_id) REFERENCES papers(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_concepts_term ON concepts(term);
CREATE INDEX IF NOT EXISTS idx_concepts_paper ON concepts(paper_id);

CREATE TABLE IF NOT EXISTS relations (
    id          TEXT PRIMARY KEY,
    paper_a     TEXT NOT NULL,
    paper_b     TEXT NOT NULL,
    rel_type    TEXT,
    score       REAL DEFAULT 0.0,
    evidence    TEXT DEFAULT '',
    created_at  TEXT,
    UNIQUE(paper_a, paper_b, rel_type)
);
CREATE INDEX IF NOT EXISTS idx_rel_a ON relations(paper_a);
CREATE INDEX IF NOT EXISTS idx_rel_b ON relations(paper_b);

CREATE TABLE IF NOT EXISTS verify_log (
    id         TEXT PRIMARY KEY,
    query      TEXT,
    doi        TEXT,
    title      TEXT,
    result     TEXT,
    level      TEXT,
    confidence REAL,
    created_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_vlog_title ON verify_log(title);

CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT
);
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE IF NOT EXISTS collections (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    parent_id   TEXT,
    sort_order  INTEGER DEFAULT 0,
    created_at  TEXT,
    deleted_at  TEXT
);
CREATE INDEX IF NOT EXISTS idx_collections_parent ON collections(parent_id);

CREATE TABLE IF NOT EXISTS conversations (
    id          TEXT PRIMARY KEY,
    title       TEXT NOT NULL,
    scope       TEXT,
    model       TEXT,
    pinned      INTEGER DEFAULT 0,
    compact_anchor_seq INTEGER DEFAULT 0,
    created_at  TEXT,
    updated_at  TEXT
);
CREATE INDEX IF NOT EXISTS idx_conv_updated ON conversations(updated_at DESC);

CREATE TABLE IF NOT EXISTS messages (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    ref             TEXT NOT NULL,
    role            TEXT NOT NULL,
    content         TEXT,
    citations       TEXT,
    citation_check  TEXT,
    kind            TEXT DEFAULT 'normal',
    shadowed_refs   TEXT,
    block_id        TEXT,
    meta            TEXT,
    created_at      TEXT,
    UNIQUE (conversation_id, seq),
    UNIQUE (conversation_id, ref),
    FOREIGN KEY (conversation_id) REFERENCES conversations(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_msg_conv_seq ON messages(conversation_id, seq);
CREATE INDEX IF NOT EXISTS idx_msg_kind     ON messages(conversation_id, kind);

CREATE TABLE IF NOT EXISTS compaction_blocks (
    id                   TEXT PRIMARY KEY,
    conversation_id      TEXT NOT NULL,
    tier                 INTEGER DEFAULT 1,
    topic                TEXT,
    summary              TEXT NOT NULL,
    direct_refs          TEXT NOT NULL,
    effective_refs       TEXT NOT NULL,
    created_at           TEXT,
    survived_count       INTEGER DEFAULT 0,
    active               INTEGER DEFAULT 1,
    shadowed_token_count INTEGER NOT NULL DEFAULT 0,
    summary_token_count  INTEGER NOT NULL DEFAULT 0,
    citation_handles     TEXT,
    FOREIGN KEY (conversation_id) REFERENCES conversations(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_block_conv   ON compaction_blocks(conversation_id, active);
CREATE INDEX IF NOT EXISTS idx_block_refs   ON compaction_blocks(conversation_id, created_at);

CREATE TABLE IF NOT EXISTS compaction_tx (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    source_command  TEXT NOT NULL,
    owner_turn      TEXT,
    status          TEXT NOT NULL,
    start_seq       INTEGER NOT NULL,
    end_seq         INTEGER NOT NULL,
    failure_code    TEXT,
    failure_detail  TEXT,
    shadowed_refs   TEXT,
    created_at      TEXT,
    updated_at      TEXT,
    FOREIGN KEY (conversation_id) REFERENCES conversations(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_tx_conv   ON compaction_tx(conversation_id, status);
CREATE INDEX IF NOT EXISTS idx_tx_status ON compaction_tx(status);

CREATE TABLE IF NOT EXISTS compaction_ledger (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    block_id        TEXT,
    trigger         TEXT,
    shadowed_tokens INTEGER NOT NULL DEFAULT 0,
    summary_tokens  INTEGER NOT NULL DEFAULT 0,
    repriced_tokens INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT,
    FOREIGN KEY (conversation_id) REFERENCES conversations(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_ledger_conv ON compaction_ledger(conversation_id, created_at DESC);

CREATE TABLE IF NOT EXISTS memories (
    id           TEXT PRIMARY KEY,
    kind         TEXT NOT NULL,
    key          TEXT,
    value        TEXT NOT NULL,
    source       TEXT NOT NULL,
    confidence   REAL,
    pinned       INTEGER DEFAULT 0,
    priority     INTEGER DEFAULT 100,
    created_at   TEXT,
    updated_at   TEXT,
    last_used_at TEXT,
    deleted_at   TEXT
);
CREATE INDEX IF NOT EXISTS idx_mem_kind   ON memories(kind) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_mem_pinned ON memories(pinned) WHERE deleted_at IS NULL;

CREATE TABLE IF NOT EXISTS turn_views (
    id               TEXT PRIMARY KEY,
    conversation_id  TEXT NOT NULL,
    turn_seq         INTEGER NOT NULL,
    read_refs        TEXT,
    written_refs     TEXT,
    resident_tokens  INTEGER DEFAULT 0,
    retrieved_tokens INTEGER DEFAULT 0,
    frozen           INTEGER DEFAULT 1,
    created_at       TEXT,
    UNIQUE (conversation_id, turn_seq),
    FOREIGN KEY (conversation_id) REFERENCES conversations(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_turn_conv ON turn_views(conversation_id, turn_seq);

CREATE TABLE IF NOT EXISTS whitelist (
    id                TEXT PRIMARY KEY,
    paper_id          TEXT,
    doi               TEXT,
    title             TEXT NOT NULL,
    level_at_confirm  TEXT,
    verify_evidence   TEXT,
    reason            TEXT NOT NULL,
    confirmed_at      TEXT,
    confirmed_by      TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_wl_doi ON whitelist(doi) WHERE doi IS NOT NULL AND doi <> '';
CREATE INDEX IF NOT EXISTS idx_wl_title ON whitelist(title);

CREATE TABLE IF NOT EXISTS deliverables (
    id           TEXT PRIMARY KEY,
    type         TEXT NOT NULL,
    title        TEXT NOT NULL,
    skill_id     TEXT,
    source_scope TEXT,
    content      TEXT,
    citations    TEXT,
    status       TEXT DEFAULT 'draft',
    model        TEXT,
    created_at   TEXT,
    updated_at   TEXT,
    deleted_at   TEXT
);
CREATE INDEX IF NOT EXISTS idx_deliv_type ON deliverables(type) WHERE deleted_at IS NULL;

CREATE TABLE IF NOT EXISTS providers (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    base_url    TEXT NOT NULL,
    api_key_ref TEXT,
    chat_model  TEXT,
    embed_model TEXT,
    multimodal  INTEGER DEFAULT 0,
    is_custom   INTEGER DEFAULT 0,
    status      TEXT,
    status_note TEXT,
    checked_at  TEXT,
    sort_order  INTEGER DEFAULT 0,
    created_at  TEXT,
    updated_at  TEXT
);

CREATE TABLE IF NOT EXISTS mcp_servers (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    transport  TEXT DEFAULT 'stdio',
    command    TEXT,
    args       TEXT,
    env        TEXT,
    readonly   INTEGER DEFAULT 1,
    enabled    INTEGER DEFAULT 0,
    created_at TEXT
);
CREATE TABLE IF NOT EXISTS mcp_audit (
    id          TEXT PRIMARY KEY,
    server_id   TEXT,
    tool        TEXT,
    args_digest TEXT,
    ok          INTEGER,
    error       TEXT,
    created_at  TEXT
);
CREATE INDEX IF NOT EXISTS idx_mcp_audit ON mcp_audit(created_at DESC);

CREATE TABLE IF NOT EXISTS ocr_jobs (
    id          TEXT PRIMARY KEY,
    paper_id    TEXT,
    page        INTEGER,
    provider_id TEXT,
    model       TEXT,
    status      TEXT,
    tokens      INTEGER,
    cost_usd    REAL,
    error       TEXT,
    created_at  TEXT,
    FOREIGN KEY (paper_id) REFERENCES papers(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_ocr_paper ON ocr_jobs(paper_id, page);
"#;

const SCHEMA_V3: &str = r#"
CREATE TABLE IF NOT EXISTS provider_models (
    id           TEXT PRIMARY KEY,
    provider_id  TEXT NOT NULL,
    model_id     TEXT NOT NULL,
    display_name TEXT,
    enabled      INTEGER DEFAULT 1,
    sort_order   INTEGER DEFAULT 0,
    created_at   TEXT,
    UNIQUE (provider_id, model_id),
    FOREIGN KEY (provider_id) REFERENCES providers(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_pmodels_provider ON provider_models(provider_id, sort_order);
"#;

const SCHEMA_V4: &str = r#"
CREATE TABLE IF NOT EXISTS evidence_sources (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL, url TEXT,
  content TEXT NOT NULL, content_hash TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending', created_at TEXT NOT NULL,
  reviewed_at TEXT, review_note TEXT
);
CREATE TABLE IF NOT EXISTS evidence_chunks (
  id TEXT PRIMARY KEY, source_id TEXT NOT NULL REFERENCES evidence_sources(id),
  ordinal INTEGER NOT NULL, text TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_evidence_chunks_source ON evidence_chunks(source_id);
CREATE TABLE IF NOT EXISTS evidence_reviews (
  id TEXT PRIMARY KEY, source_id TEXT NOT NULL REFERENCES evidence_sources(id),
  content_hash TEXT NOT NULL, action TEXT NOT NULL, note TEXT NOT NULL, created_at TEXT NOT NULL
);
"#;

const SCHEMA_V5: &str = r#"
CREATE TABLE IF NOT EXISTS semantic_runs (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, payload TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS semantic_reviews (
  id TEXT PRIMARY KEY, paper_id TEXT REFERENCES papers(id), run_id TEXT REFERENCES semantic_runs(id),
  analysis_hash TEXT NOT NULL, claim_id TEXT NOT NULL, action TEXT NOT NULL,
  note TEXT NOT NULL, reviewed_text TEXT, knowledge_id TEXT, created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_semantic_review_version ON semantic_reviews(paper_id,run_id,analysis_hash,claim_id);
"#;

const SCHEMA_V7: &str = r#"
CREATE TABLE IF NOT EXISTS analysis_runs (
  id TEXT PRIMARY KEY, paper_id TEXT NOT NULL REFERENCES papers(id),
  binding TEXT NOT NULL, analysis_hash TEXT NOT NULL, budgets TEXT NOT NULL,
  status TEXT NOT NULL, stage TEXT, stop_reason TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS analysis_run_calls (
  run_id TEXT NOT NULL REFERENCES analysis_runs(id), step INTEGER NOT NULL,
  attempt INTEGER NOT NULL, task TEXT NOT NULL, request_hash TEXT NOT NULL,
  status TEXT NOT NULL, response TEXT, usage TEXT, error_type TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  PRIMARY KEY(run_id, step, attempt)
);
CREATE INDEX IF NOT EXISTS idx_analysis_runs_paper ON analysis_runs(paper_id, created_at);
"#;

const SCHEMA_V10: &str = r#"
CREATE TABLE IF NOT EXISTS source_candidates (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    source TEXT,
    query TEXT,
    title TEXT NOT NULL,
    url TEXT, doi TEXT, arxiv_id TEXT,
    abstract TEXT, year INTEGER, authors TEXT,
    fingerprint TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL DEFAULT 'new',
    paper_id TEXT,
    extra TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_candidates_status ON source_candidates(status, kind);
CREATE INDEX IF NOT EXISTS idx_candidates_query ON source_candidates(query);
"#;

const SCHEMA_V11: &str = r#"
CREATE TABLE IF NOT EXISTS manual_claims (
  id            TEXT PRIMARY KEY,
  paper_id      TEXT NOT NULL REFERENCES papers(id) ON DELETE CASCADE,
  analysis_hash TEXT NOT NULL,
  field         TEXT NOT NULL,
  text          TEXT NOT NULL,
  chunk_id      TEXT NOT NULL,
  page          INTEGER,
  quote         TEXT NOT NULL,
  note          TEXT,
  created_at    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_manual_claims_version
  ON manual_claims(paper_id, analysis_hash);
"#;

const SCHEMA_V14: &str = r#"
CREATE TABLE IF NOT EXISTS chat_runs (
  id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  request_id TEXT NOT NULL, request TEXT NOT NULL, binding TEXT NOT NULL,
  user_message TEXT NOT NULL, status TEXT NOT NULL, result TEXT, stop_reason TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  UNIQUE(conversation_id,request_id)
);
CREATE TABLE IF NOT EXISTS chat_run_calls (
  run_id TEXT NOT NULL REFERENCES chat_runs(id) ON DELETE CASCADE,
  step INTEGER NOT NULL, attempt INTEGER NOT NULL, task TEXT NOT NULL,
  request_hash TEXT NOT NULL, request TEXT NOT NULL, status TEXT NOT NULL,
  response TEXT, usage TEXT, request_settings TEXT, error_type TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  PRIMARY KEY(run_id,step,attempt)
);
"#;

const SCHEMA_V15: &str = r#"
CREATE TABLE IF NOT EXISTS evidence_lineage (
  source_id TEXT PRIMARY KEY REFERENCES evidence_sources(id) ON DELETE CASCADE,
  refs TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS chat_evidence_grants (
  id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL, user_message_id TEXT NOT NULL,
  source_id TEXT NOT NULL REFERENCES evidence_sources(id) ON DELETE CASCADE,
  content_hash TEXT NOT NULL, query TEXT NOT NULL, created_at TEXT NOT NULL,
  UNIQUE(user_message_id, source_id)
);
"#;

const SCHEMA_V16: &str = r#"
CREATE TABLE IF NOT EXISTS annotations (
  id TEXT PRIMARY KEY,
  paper_id TEXT NOT NULL,
  material_id TEXT,
  chunk_id TEXT,
  page INTEGER,
  quote TEXT NOT NULL,
  note TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  deleted_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_annotations_paper
  ON annotations(paper_id, deleted_at);
"#;

const SCHEMA_V17: &str = r#"
CREATE TABLE IF NOT EXISTS attachments (
  id TEXT PRIMARY KEY,
  paper_id TEXT NOT NULL REFERENCES papers(id) ON DELETE CASCADE,
  material_id TEXT NOT NULL REFERENCES materials(id),
  sha256 TEXT NOT NULL,
  size INTEGER NOT NULL,
  original_name TEXT,
  ext TEXT,
  source TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE(paper_id, material_id, sha256)
);
CREATE INDEX IF NOT EXISTS idx_attachments_material
  ON attachments(material_id);
"#;

fn table_exists(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type IN ('table','view') AND name = ?",
            params![table],
            |r| r.get(0),
        )
        .ok();
    Ok(exists.is_some())
}

fn column_exists(conn: &Connection, table: &str, col: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |r| r.get::<_, String>(1))?;
    for n in names {
        if n? == col {
            return Ok(true);
        }
    }
    Ok(false)
}

fn add_column_if_missing(conn: &Connection, table: &str, col: &str, ddl: &str) -> rusqlite::Result<()> {
    if table_exists(conn, table)? && !column_exists(conn, table, col)? {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {ddl}"), [])?;
    }
    Ok(())
}

fn migrate_v1(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V1)
}

fn migrate_v2(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V2)?;
    for (col, ddl) in [
        ("collection_id", "collection_id TEXT"),
        ("display_title", "display_title TEXT"),
        ("sort_order", "sort_order INTEGER DEFAULT 0"),
        ("deleted_at", "deleted_at TEXT"),
    ] {
        add_column_if_missing(conn, "papers", col, ddl)?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_papers_collection ON papers(collection_id);
         CREATE INDEX IF NOT EXISTS idx_papers_deleted ON papers(deleted_at);",
    )
}

fn migrate_v3(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V3)?;
    add_column_if_missing(conn, "providers", "protocol", "protocol TEXT DEFAULT 'openai'")
}

fn migrate_v4(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V4)
}

fn migrate_v5(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V5)
}

fn migrate_v6(conn: &Connection) -> rusqlite::Result<()> {
    add_column_if_missing(conn, "provider_models", "window_tokens", "window_tokens INTEGER")?;
    add_column_if_missing(conn, "providers", "window_tokens", "window_tokens INTEGER")
}

fn migrate_v7(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V7)
}

fn migrate_v8(conn: &Connection) -> rusqlite::Result<()> {
    add_column_if_missing(
        conn,
        "provider_models",
        "max_output_tokens",
        "max_output_tokens INTEGER",
    )?;
    add_column_if_missing(
        conn,
        "analysis_run_calls",
        "request_settings",
        "request_settings TEXT",
    )?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS provider_model_capabilities (
            provider_id TEXT NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
            model_id TEXT NOT NULL, window_tokens INTEGER, max_output_tokens INTEGER,
            checked_at TEXT NOT NULL, PRIMARY KEY(provider_id, model_id))",
    )
}

fn migrate_v9(conn: &Connection) -> rusqlite::Result<()> {
    add_column_if_missing(conn, "papers", "material_level", "material_level TEXT")?;
    let mut stmt = conn.prepare("SELECT id, abstract FROM papers WHERE material_level IS NULL")?;
    let rows: Vec<(String, Option<String>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (pid, abstract_text) in rows {
        let paged: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM chunks WHERE paper_id=? AND page IS NOT NULL LIMIT 1",
                params![&pid],
                |r| r.get(0),
            )
            .ok();
        let any_chunk: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM chunks WHERE paper_id=? LIMIT 1",
                params![&pid],
                |r| r.get(0),
            )
            .ok();
        let level = if paged.is_some() {
            "fulltext"
        } else if any_chunk.is_some() {
            "abstract"
        } else if abstract_text.as_deref().map(|s| !s.is_empty()).unwrap_or(false) {
            "metadata"
        } else {
            "unknown"
        };
        conn.execute(
            "UPDATE papers SET material_level=? WHERE id=?",
            params![level, &pid],
        )?;
    }
    Ok(())
}

fn migrate_v10(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V10)
}

fn migrate_v11(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V11)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn migrate_v12(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("BEGIN")?;
    let res = (|| -> rusqlite::Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS materials (
                id TEXT PRIMARY KEY, paper_id TEXT NOT NULL REFERENCES papers(id) ON DELETE CASCADE,
                source TEXT, origin TEXT, content_hash TEXT NOT NULL, imported_at TEXT NOT NULL,
                level TEXT NOT NULL, status TEXT NOT NULL,
                UNIQUE(paper_id, content_hash));
             CREATE TABLE IF NOT EXISTS analysis_versions (
                id TEXT PRIMARY KEY, paper_id TEXT NOT NULL REFERENCES papers(id) ON DELETE CASCADE,
                material_id TEXT REFERENCES materials(id), payload TEXT NOT NULL, model TEXT,
                created_at TEXT, UNIQUE(paper_id, id));",
        )?;
        for (table, col) in [
            ("papers", "current_material_id"),
            ("chunks", "material_id"),
            ("analyses", "material_id"),
        ] {
            add_column_if_missing(conn, table, col, &format!("{col} TEXT REFERENCES materials(id)"))?;
        }
        conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_chunks_material ON chunks(material_id);")?;

        let mut stmt = conn.prepare(
            "SELECT id, source, origin, created_at, material_level FROM papers WHERE current_material_id IS NULL",
        )?;
        let papers: Vec<(String, Option<String>, Option<String>, Option<String>, Option<String>)> =
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;

        for (pid, source, origin, created_at, material_level) in papers {
            let mut cstmt = conn.prepare(
                "SELECT id, page, section, text FROM chunks WHERE paper_id=? ORDER BY rowid",
            )?;
            let chunks: Vec<(String, Option<i64>, Option<String>, String)> = cstmt
                .query_map(params![&pid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if chunks.is_empty() {
                continue;
            }
            let body: Vec<serde_json::Value> = chunks
                .iter()
                .map(|(_, page, section, text)| {
                    serde_json::json!([page, section, text.trim()])
                })
                .collect();
            let serialized = serde_json::to_string(&body).unwrap_or_else(|_| "[]".to_string());
            let content_hash = sha256_hex(serialized.as_bytes());
            let pid_hash = sha256_hex(pid.as_bytes());
            let mid = format!("mat_legacy_{}", &pid_hash[..20]);

            conn.execute(
                "INSERT OR IGNORE INTO materials VALUES (?,?,?,?,?,?,?,?)",
                params![
                    &mid,
                    &pid,
                    source,
                    origin,
                    content_hash,
                    created_at.unwrap_or_default(),
                    material_level.unwrap_or_else(|| "unknown".to_string()),
                    "current",
                ],
            )?;
            conn.execute(
                "UPDATE chunks SET material_id=? WHERE paper_id=? AND material_id IS NULL",
                params![&mid, &pid],
            )?;
            conn.execute(
                "UPDATE papers SET current_material_id=? WHERE id=?",
                params![&mid, &pid],
            )?;

            let analysis_payload: Option<String> = conn
                .query_row(
                    "SELECT payload FROM analyses WHERE paper_id=?",
                    params![&pid],
                    |r| r.get(0),
                )
                .ok();
            if let Some(raw_payload) = analysis_payload {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_payload) {
                    if let Some(refs) = val.get("_citations").and_then(|v| v.as_array()) {
                        let ids: std::collections::HashSet<&str> =
                            chunks.iter().map(|(id, _, _, _)| id.as_str()).collect();
                        if !refs.is_empty()
                            && refs.iter().all(|c| {
                                c.get("chunk_id")
                                    .and_then(|v| v.as_str())
                                    .map(|s| ids.contains(s))
                                    .unwrap_or(false)
                            })
                        {
                            conn.execute(
                                "UPDATE analyses SET material_id=? WHERE paper_id=?",
                                params![&mid, &pid],
                            )?;
                        }
                    }
                }
            }
        }
        Ok(())
    })();

    match res {
        Ok(()) => {
            conn.execute_batch("COMMIT")?;
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn migrate_v13(conn: &Connection) -> rusqlite::Result<()> {
    add_column_if_missing(conn, "chunks", "section_role", "section_role TEXT")?;
    conn.execute(
        "UPDATE chunks SET section_role=section WHERE section_role IS NULL",
        [],
    )?;
    Ok(())
}

fn migrate_v14(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V14)
}

fn migrate_v15(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V15)
}

fn migrate_v16(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V16)
}

fn migrate_v17(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_V17)
}

fn migrate_v18(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(r#"
CREATE TABLE IF NOT EXISTS compare_runs (
    id TEXT PRIMARY KEY, binding TEXT NOT NULL, status TEXT NOT NULL,
    stage TEXT, stop_reason TEXT, result_id TEXT UNIQUE REFERENCES semantic_runs(id),
    created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS compare_run_calls (
    run_id TEXT NOT NULL REFERENCES compare_runs(id), step INTEGER NOT NULL,
    attempt INTEGER NOT NULL, task TEXT NOT NULL, request_hash TEXT NOT NULL,
    status TEXT NOT NULL, response TEXT, usage TEXT, error_type TEXT,
    created_at TEXT NOT NULL, updated_at TEXT NOT NULL, request_settings TEXT,
    PRIMARY KEY(run_id, step, attempt)
);
"#)
}

struct Migration {
    version: i64,
    description: &'static str,
    apply: fn(&Connection) -> rusqlite::Result<()>,
}

const MIGRATIONS: &[Migration] = &[
    Migration { version: 1, description: "基础表：papers / chunks / chunks_fts / analyses / concepts / relations / verify_log / meta", apply: migrate_v1 },
    Migration { version: 2, description: "会话 / 压缩 / 记忆 / 白名单 / 交付物 / 提供商 / MCP / OCR", apply: migrate_v2 },
    Migration { version: 3, description: "模型目录 provider_models + providers.protocol", apply: migrate_v3 },
    Migration { version: 4, description: "知识与网页候选、原文快照及人工审核审计", apply: migrate_v4 },
    Migration { version: 5, description: "按解读版本保存陈述人工审核与知识入库记录", apply: migrate_v5 },
    Migration { version: 6, description: "模型窗口随模型走：provider_models.window_tokens", apply: migrate_v6 },
    Migration { version: 7, description: "持久分析阶段预算、请求结果与安全恢复记录", apply: migrate_v7 },
    Migration { version: 8, description: "模型输出能力（任务额度自动计算）", apply: migrate_v8 },
    Migration { version: 9, description: "材料完整度 papers.material_level", apply: migrate_v9 },
    Migration { version: 10, description: "统一候选池 source_candidates", apply: migrate_v10 },
    Migration { version: 11, description: "人工补录机器漏提的陈述（manual_claims）", apply: migrate_v11 },
    Migration { version: 12, description: "原文材料版本及历史分析，保留原 chunk ID", apply: migrate_v12 },
    Migration { version: 13, description: "章节保留原文标题 + 归类 section_role", apply: migrate_v13 },
    Migration { version: 14, description: "对话请求、逐次响应与显式续验", apply: migrate_v14 },
    Migration { version: 15, description: "知识来源依赖与本轮外部证据授权", apply: migrate_v15 },
    Migration { version: 16, description: "阅读标注：原文摘录与批注", apply: migrate_v16 },
    Migration { version: 17, description: "原始附件逐版本保管（内容寻址原件库）", apply: migrate_v17 },
    Migration { version: 18, description: "多篇对比运行与逐次调用记录", apply: migrate_v18 },
];

pub fn current_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
}

pub fn init_schema(conn: &Connection) -> Result<Vec<String>, SchemaError> {
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
    let ver = current_version(conn)?;
    let mut applied = Vec::new();
    for m in MIGRATIONS {
        if m.version <= ver {
            continue;
        }
        (m.apply)(conn).map_err(|source| SchemaError::MigrationFailed {
            version: m.version,
            description: m.description,
            source,
        })?;
        conn.execute_batch(&format!("PRAGMA user_version = {};", m.version))?;
        applied.push(format!("v{}: {}", m.version, m.description));
    }
    Ok(applied)
}

pub fn schema_report(conn: &Connection) -> rusqlite::Result<SchemaReport> {
    let ver = current_version(conn)?;
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let tables: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let table_count = tables.len();
    Ok(SchemaReport {
        user_version: ver,
        schema_version: SCHEMA_VERSION,
        up_to_date: ver >= SCHEMA_VERSION,
        tables,
        table_count,
        migrations: MIGRATIONS
            .iter()
            .map(|m| format!("v{} {}", m.version, m.description))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fresh_schema_is_current_and_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        let first = init_schema(&conn).unwrap();
        assert_eq!(first.len(), SCHEMA_VERSION as usize);
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);

        let second = init_schema(&conn).unwrap();
        assert!(second.is_empty());

        let rep = schema_report(&conn).unwrap();
        assert!(rep.up_to_date);
        assert!(rep.tables.contains(&"papers".to_string()));
        assert!(rep.tables.contains(&"materials".to_string()));
        assert!(rep.tables.contains(&"annotations".to_string()));
        assert!(rep.tables.contains(&"attachments".to_string()));
    }
}
