//! Local SQLite KnowledgeBase — Phase 1 read/browse & core safe mutations aligned with
//! `src/litprism/db.py`, `materials.py`, `annotations.py`, and `web/workflows.py`.

use crate::{
    backup,
    config::Config,
    schema::{self, SchemaError},
};
use chrono::Local;
use rusqlite::{params, params_from_iter, types::Value as SqlValue, Connection, Row};
use serde_json::{json, Map as JsonMap, Value as JsonValue};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
};
use thiserror::Error;
use uuid::Uuid;

pub const MAX_ANNOTATION_QUOTE: usize = 4000;
pub const MAX_ANNOTATION_NOTE: usize = 8000;

#[derive(Debug, Error)]
pub enum KbError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Conflict(String),
    #[error("Schema 初始化失败：{0}")]
    Schema(#[from] SchemaError),
    #[error("SQLite 错误：{0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("备份校验错误：{0}")]
    Backup(#[from] backup::BackupError),
}

pub struct KnowledgeBase {
    db_path: PathBuf,
    con: Mutex<Connection>,
    pub migrations_applied: Vec<String>,
}

fn now_iso() -> String {
    Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

fn new_id(prefix: &str, hex_len: usize) -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("{prefix}{}", &hex[..hex_len.min(hex.len())])
}

/// Generate a 24-byte (48 hex char) cryptographically random access token via OS CSPRNG.
pub fn random_token_hex() -> String {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).expect("OS CSPRNG unavailable");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_json_or(raw: Option<String>, default: JsonValue) -> JsonValue {
    raw.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(default)
}

fn clean_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    trimmed.chars().take(max_chars).collect()
}

fn escape_like_literal(q: &str) -> String {
    q.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

const PAPER_MATERIAL_PROJECTION: &str = "COALESCE((SELECT m.level FROM materials m WHERE m.id=papers.current_material_id), material_level) AS current_material_level, \
CASE WHEN EXISTS (SELECT 1 FROM analyses a WHERE a.paper_id=papers.id AND a.material_id=papers.current_material_id) THEN 'current' \
WHEN EXISTS (SELECT 1 FROM analyses a WHERE a.paper_id=papers.id) THEN 'historical' \
ELSE 'none' END AS analysis_state";

fn row_to_json_object(row: &Row<'_>) -> rusqlite::Result<JsonMap<String, JsonValue>> {
    let mut map = JsonMap::new();
    let names: Vec<String> = row.as_ref().column_names().iter().map(|s| (*s).to_string()).collect();
    for (idx, name) in names.into_iter().enumerate() {
        let val = match row.get_ref(idx)? {
            rusqlite::types::ValueRef::Null => JsonValue::Null,
            rusqlite::types::ValueRef::Integer(n) => json!(n),
            rusqlite::types::ValueRef::Real(f) => json!(f),
            rusqlite::types::ValueRef::Text(b) => json!(String::from_utf8_lossy(b)),
            rusqlite::types::ValueRef::Blob(b) => json!(b),
        };
        map.insert(name, val);
    }
    Ok(map)
}

fn hydrate_paper(mut map: JsonMap<String, JsonValue>) -> JsonValue {
    for (k, default) in [
        ("authors", json!([])),
        ("tags", json!([])),
        ("verify_evidence", json!({})),
    ] {
        let parsed = map
            .get(k)
            .and_then(|v| v.as_str())
            .map(|s| parse_json_or(Some(s.to_string()), default.clone()))
            .unwrap_or(default);
        map.insert(k.to_string(), parsed);
    }
    JsonValue::Object(map)
}

impl KnowledgeBase {
    pub fn open(cfg: &Config, db_path: Option<&Path>) -> Result<Self, KbError> {
        let path = db_path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| cfg.db_path());
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let con = Connection::open(&path)?;
        let migrations_applied = schema::init_schema(&con)?;
        Ok(Self {
            db_path: path,
            con: Mutex::new(con),
            migrations_applied,
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn schema_version(&self) -> Result<i64, KbError> {
        let con = self.con.lock().unwrap();
        Ok(schema::current_version(&con)?)
    }

    pub fn create_snapshot(&self, dest_path: &Path) -> Result<(), KbError> {
        let con = self.con.lock().unwrap();
        backup::snapshot_database(&con, dest_path)?;
        Ok(())
    }

    /// Execute a closure while holding the KnowledgeBase connection lock (for consistent N08 backups).
    pub fn with_connection<T, E>(&self, f: impl FnOnce(&Connection) -> Result<T, E>) -> Result<T, E> {
        let con = self.con.lock().unwrap();
        f(&con)
    }

    pub fn stats(&self) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let total: i64 = con.query_row(
            "SELECT COUNT(*) FROM papers WHERE deleted_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        let chunks: i64 = con.query_row(
            "SELECT COUNT(*) FROM chunks c JOIN papers p ON p.id=c.paper_id
             WHERE p.deleted_at IS NULL AND c.material_id=p.current_material_id",
            [],
            |r| r.get(0),
        )?;
        let analyses: i64 = con.query_row(
            "SELECT COUNT(*) FROM analyses a JOIN papers p ON p.id=a.paper_id WHERE p.deleted_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        let concepts: i64 = con.query_row(
            "SELECT COUNT(*) FROM concepts c JOIN papers p ON p.id=c.paper_id WHERE p.deleted_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        let relations: i64 = con.query_row(
            "SELECT COUNT(*) FROM relations r
             JOIN papers a ON a.id=r.paper_a
             JOIN papers b ON b.id=r.paper_b
             WHERE a.deleted_at IS NULL AND b.deleted_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        let verifications: i64 =
            con.query_row("SELECT COUNT(*) FROM verify_log", [], |r| r.get(0))?;

        let mut by_status = JsonMap::new();
        {
            let mut stmt = con.prepare(
                "SELECT verify_status, COUNT(*) FROM papers WHERE deleted_at IS NULL GROUP BY verify_status",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let k: String = r.get::<_, Option<String>>(0)?.unwrap_or_default();
                let n: i64 = r.get(1)?;
                by_status.insert(k, json!(n));
            }
        }
        let mut by_level = JsonMap::new();
        {
            let mut stmt = con.prepare(
                "SELECT verify_level, COUNT(*) FROM papers WHERE deleted_at IS NULL GROUP BY verify_level",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let k: String = r.get::<_, Option<String>>(0)?.unwrap_or_default();
                let n: i64 = r.get(1)?;
                by_level.insert(k, json!(n));
            }
        }

        Ok(json!({
            "papers": total,
            "chunks": chunks,
            "analyses": analyses,
            "concepts": concepts,
            "relations": relations,
            "verifications": verifications,
            "by_verify_status": by_status,
            "by_verify_level": by_level,
            "db_path": self.db_path.to_string_lossy(),
        }))
    }

    fn collection_subtree_locked(con: &Connection, root_id: &str) -> Result<Vec<String>, KbError> {
        let mut stmt = con.prepare("SELECT id, parent_id FROM collections WHERE deleted_at IS NULL")?;
        let pairs: Vec<(String, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !pairs.iter().any(|(id, _)| id == root_id) {
            return Err(KbError::Conflict("分组不存在或已删除。".into()));
        }
        let mut out = vec![root_id.to_string()];
        let mut seen: HashSet<String> = HashSet::from([root_id.to_string()]);
        let mut idx = 0;
        while idx < out.len() {
            let cur = out[idx].clone();
            idx += 1;
            for (id, parent) in &pairs {
                if parent.as_deref() == Some(cur.as_str()) && seen.insert(id.clone()) {
                    out.push(id.clone());
                }
            }
        }
        Ok(out)
    }

    pub fn paper_catalog(&self) -> Result<Vec<JsonValue>, KbError> {
        let con = self.con.lock().unwrap();
        let sql = format!(
            "SELECT id,title,display_title,authors,year,collection_id,verify_level,material_level,{PAPER_MATERIAL_PROJECTION} \
             FROM papers WHERE deleted_at IS NULL ORDER BY created_at DESC, rowid DESC"
        );
        let mut stmt = con.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            let mut obj = row_to_json_object(row)?;
            let authors = obj
                .get("authors")
                .and_then(|v| v.as_str())
                .map(|s| parse_json_or(Some(s.to_string()), json!([])))
                .unwrap_or_else(|| json!([]));
            obj.insert("authors".to_string(), authors);
            items.push(JsonValue::Object(obj));
        }
        Ok(items)
    }

    pub fn paper_page(
        &self,
        status: Option<&str>,
        query: Option<&str>,
        collection_id: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let mut conds: Vec<String> = vec!["deleted_at IS NULL".to_string()];
        let mut vals: Vec<SqlValue> = Vec::new();

        if let Some(st) = status.filter(|s| !s.is_empty()) {
            conds.push("verify_status=?".to_string());
            vals.push(SqlValue::Text(st.to_string()));
        }
        if let Some(q) = query.filter(|s| !s.is_empty()) {
            let escaped = format!("%{}%", escape_like_literal(q));
            conds.push(
                "(title LIKE ? ESCAPE '\\' OR display_title LIKE ? ESCAPE '\\' \
                 OR authors LIKE ? ESCAPE '\\' OR abstract LIKE ? ESCAPE '\\' \
                 OR tags LIKE ? ESCAPE '\\')"
                    .to_string(),
            );
            for _ in 0..5 {
                vals.push(SqlValue::Text(escaped.clone()));
            }
        }
        if let Some(cid) = collection_id.filter(|s| !s.is_empty()) {
            let ids = Self::collection_subtree_locked(&con, cid)?;
            let placeholders = vec!["?"; ids.len()].join(",");
            conds.push(format!("collection_id IN ({placeholders})"));
            for id in ids {
                vals.push(SqlValue::Text(id));
            }
        }

        let where_clause = format!(" WHERE {}", conds.join(" AND "));
        let total: i64 = con.query_row(
            &format!("SELECT COUNT(*) FROM papers{where_clause}"),
            params_from_iter(vals.iter()),
            |r| r.get(0),
        )?;

        let cols: Vec<String> = con
            .prepare("PRAGMA table_info(papers)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|c| c != "full_text")
            .collect();

        let mut query_vals = vals;
        query_vals.push(SqlValue::Integer(limit));
        query_vals.push(SqlValue::Integer(offset));

        let sql = format!(
            "SELECT {},{PAPER_MATERIAL_PROJECTION} FROM papers{where_clause} \
             ORDER BY created_at DESC, rowid DESC LIMIT ? OFFSET ?",
            cols.join(",")
        );
        let mut stmt = con.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(query_vals.iter()))?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            let mut map = row_to_json_object(row)?;
            map.remove("full_text");
            items.push(hydrate_paper(map));
        }

        let count = items.len() as i64;
        Ok(json!({
            "items": items,
            "count": count,
            "total": total,
            "offset": offset,
            "has_more": offset + count < total,
        }))
    }

    fn get_paper_locked(con: &Connection, paper_id: &str) -> Result<Option<JsonValue>, KbError> {
        let mut stmt = con.prepare("SELECT * FROM papers WHERE id = ? AND deleted_at IS NULL")?;
        let mut rows = stmt.query(params![paper_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(hydrate_paper(row_to_json_object(row)?)))
        } else {
            Ok(None)
        }
    }

    fn resolve_paper_locked(con: &Connection, reference: &str) -> Result<Option<JsonValue>, KbError> {
        let r = reference.trim();
        if r.is_empty() {
            return Ok(None);
        }
        if let Some(p) = Self::get_paper_locked(con, r)? {
            return Ok(Some(p));
        }
        {
            let mut stmt = con.prepare(
                "SELECT * FROM papers WHERE id LIKE ? AND deleted_at IS NULL LIMIT 5",
            )?;
            let mut rows = stmt.query(params![format!("{r}%")])?;
            let mut found = Vec::new();
            while let Some(row) = rows.next()? {
                found.push(hydrate_paper(row_to_json_object(row)?));
            }
            if found.len() == 1 {
                return Ok(found.into_iter().next());
            }
        }
        {
            let mut stmt = con.prepare(
                "SELECT * FROM papers WHERE lower(doi) = lower(?) AND deleted_at IS NULL LIMIT 1",
            )?;
            let mut rows = stmt.query(params![r])?;
            if let Some(row) = rows.next()? {
                return Ok(Some(hydrate_paper(row_to_json_object(row)?)));
            }
        }
        {
            let mut stmt = con.prepare(
                "SELECT * FROM papers WHERE title LIKE ? AND deleted_at IS NULL LIMIT 1",
            )?;
            let mut rows = stmt.query(params![format!("%{r}%")])?;
            if let Some(row) = rows.next()? {
                return Ok(Some(hydrate_paper(row_to_json_object(row)?)));
            }
        }
        Ok(None)
    }

    fn list_materials_locked(con: &Connection, paper_id: &str) -> Result<Vec<JsonValue>, KbError> {
        let mut stmt = con.prepare(
            "SELECT m.*, (SELECT COUNT(*) FROM chunks c WHERE c.material_id=m.id) AS chunks
             FROM materials m WHERE paper_id=? ORDER BY m.rowid DESC",
        )?;
        let mut rows = stmt.query(params![paper_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(JsonValue::Object(row_to_json_object(row)?));
        }
        Ok(out)
    }

    fn get_chunks_locked(
        con: &Connection,
        paper_id: &str,
        material_id: Option<&str>,
        limit: Option<i64>,
    ) -> Result<Vec<JsonValue>, KbError> {
        let mid = match material_id {
            Some(m) => Some(m.to_string()),
            None => con
                .query_row(
                    "SELECT current_material_id FROM papers WHERE id=? AND deleted_at IS NULL",
                    params![paper_id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten(),
        };
        let Some(mid) = mid else {
            return Ok(Vec::new());
        };
        let mut sql = "SELECT id, paper_id, page, section, section_role, text, material_id FROM chunks \
                       WHERE paper_id=? AND material_id=? ORDER BY rowid"
            .to_string();
        if let Some(lim) = limit {
            sql.push_str(&format!(" LIMIT {lim}"));
        }
        let mut stmt = con.prepare(&sql)?;
        let mut rows = stmt.query(params![paper_id, mid])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(JsonValue::Object(row_to_json_object(row)?));
        }
        Ok(out)
    }

    fn reading_status_locked(con: &Connection, paper: &JsonValue) -> Result<JsonValue, KbError> {
        let pid = paper.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let current_mid = paper.get("current_material_id").and_then(|v| v.as_str());
        let materials = Self::list_materials_locked(con, pid)?;
        let current_mat = current_mid.and_then(|mid| {
            materials
                .iter()
                .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(mid))
        });
        let raw_level = current_mat
            .and_then(|m| m.get("level").and_then(|v| v.as_str()))
            .or_else(|| paper.get("material_level").and_then(|v| v.as_str()))
            .unwrap_or("unknown");
        let (level, label) = match raw_level {
            "metadata" => ("metadata", "仅题录"),
            "abstract" => ("abstract", "摘要"),
            "partial" => ("partial", "部分正文"),
            "fulltext" => ("fulltext", "已解析正文"),
            _ => ("unknown", "完整度未知"),
        };
        let chunks = Self::get_chunks_locked(con, pid, current_mid, None)?;
        let indexed_chars: usize = chunks
            .iter()
            .filter_map(|c| c.get("text").and_then(|v| v.as_str()))
            .map(|t| t.chars().count())
            .sum();
        let verify_level = paper.get("verify_level").and_then(|v| v.as_str()).unwrap_or("");
        let reason: Option<&str> = if verify_level != "verified" && verify_level != "manual_confirmed" {
            Some("请先完成文献真实性核验或人工确认。")
        } else if indexed_chars < 150 {
            Some("当前可用文本过少，请先补充摘要或正文；扫描件需有可解析文本。")
        } else {
            None
        };
        let has_analysis = con
            .query_row(
                "SELECT 1 FROM analyses WHERE paper_id=? LIMIT 1",
                params![pid],
                |_| Ok(true),
            )
            .ok()
            .is_some();

        Ok(json!({
            "material_id": current_mid,
            "level": level,
            "label": label,
            "chunks": chunks.len(),
            "indexed_chars": indexed_chars,
            "ready": reason.is_none(),
            "reason": reason,
            "has_analysis": has_analysis,
        }))
    }

    pub fn paper_detail(&self, paper_ref: &str, version_id: Option<&str>) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let Some(mut paper) = Self::resolve_paper_locked(&con, paper_ref)? else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let pid = paper["id"].as_str().unwrap_or("").to_string();
        let current_mid = paper
            .get("current_material_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let analysis_row: Option<(String, Option<String>)> = if let Some(vid) = version_id {
            con.query_row(
                "SELECT payload, material_id FROM analysis_versions WHERE paper_id=? AND id=?",
                params![&pid, vid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()
        } else {
            con.query_row(
                "SELECT payload, material_id FROM analyses WHERE paper_id=?",
                params![&pid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()
        };

        if version_id.is_some() && analysis_row.is_none() {
            return Err(KbError::NotFound("历史分析不存在。".into()));
        }

        let (mut payload, analysis_mid) = match analysis_row {
            Some((raw, mid)) => (parse_json_or(Some(raw), json!({})), mid),
            None => (json!({}), None),
        };
        if version_id.is_none() {
            if let Some(obj) = payload.as_object_mut() {
                if !obj.contains_key("concepts") {
                    obj.insert("concepts".to_string(), JsonValue::Array(self.list_concepts_locked(&con, Some(&pid), None, 200)?));
                }
            }
        }

        let reading = Self::reading_status_locked(&con, &paper)?;
        let chunks = Self::get_chunks_locked(&con, &pid, None, None)?;
        let materials = Self::list_materials_locked(&con, &pid)?;

        let mut hstmt = con.prepare(
            "SELECT id, material_id, model, created_at FROM analysis_versions
             WHERE paper_id=? AND id NOT LIKE 'ac_%' ORDER BY rowid DESC",
        )?;
        let mut hrows = hstmt.query(params![&pid])?;
        let mut history = Vec::new();
        while let Some(r) = hrows.next()? {
            history.push(JsonValue::Object(row_to_json_object(r)?));
        }

        if let Some(obj) = paper.as_object_mut() {
            obj.remove("full_text");
        }

        let analysis_material = if analysis_mid.is_some() || !payload.as_object().map(|m| m.is_empty()).unwrap_or(true) {
            Some(json!({
                "id": analysis_mid,
                "current": analysis_mid.is_some() && analysis_mid == current_mid,
            }))
        } else {
            None
        };

        Ok(json!({
            "paper": paper,
            "reading": reading,
            "analysis": payload,
            "concept_details": [],
            "candidate_analysis": JsonValue::Null,
            "markdown": "",
            "chunks": chunks.len(),
            "analysis_material": analysis_material,
            "materials": materials,
            "analysis_version_id": version_id,
            "analysis_history": history,
        }))
    }

    pub fn paper_reading(&self, paper_ref: &str) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let Some(paper) = Self::resolve_paper_locked(&con, paper_ref)? else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let mut reading = Self::reading_status_locked(&con, &paper)?;
        if let Some(obj) = reading.as_object_mut() {
            obj.insert("active_task".to_string(), JsonValue::Null);
        }
        Ok(reading)
    }

    pub fn paper_text(&self, paper_ref: &str, material_id: Option<&str>) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let Some(paper) = Self::resolve_paper_locked(&con, paper_ref)? else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let pid = paper["id"].as_str().unwrap_or("");
        if let Some(mid) = material_id {
            let mats = Self::list_materials_locked(&con, pid)?;
            if !mats.iter().any(|m| m.get("id").and_then(|v| v.as_str()) == Some(mid)) {
                return Err(KbError::NotFound("材料版本不存在或不属于该论文。".into()));
            }
        }
        let chunks = Self::get_chunks_locked(&con, pid, material_id, Some(2000))?;
        let mut by_page: BTreeMap<(bool, i64), (Option<i64>, Vec<JsonValue>)> = BTreeMap::new();
        for c in &chunks {
            let page = c.get("page").and_then(|v| v.as_i64());
            let key = (page.is_none(), page.unwrap_or(0));
            let entry = by_page.entry(key).or_insert_with(|| (page, Vec::new()));
            entry.1.push(json!({
                "section": c.get("section").cloned().unwrap_or(JsonValue::Null),
                "text": c.get("text").cloned().unwrap_or(JsonValue::Null),
                "chunk_id": c.get("id").cloned().unwrap_or(JsonValue::Null),
            }));
        }
        let pages: Vec<JsonValue> = by_page
            .into_values()
            .map(|(pg, items)| json!({ "page": pg, "chunks": items }))
            .collect();
        let effective_mid = material_id
            .map(|s| json!(s))
            .unwrap_or_else(|| paper.get("current_material_id").cloned().unwrap_or(JsonValue::Null));
        Ok(json!({
            "total": chunks.len(),
            "pages": pages,
            "material_id": effective_mid,
        }))
    }

    pub fn paper_materials(&self, paper_ref: &str) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let Some(paper) = Self::resolve_paper_locked(&con, paper_ref)? else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let pid = paper["id"].as_str().unwrap_or("");

        let mut by_mat: BTreeMap<String, Vec<JsonValue>> = BTreeMap::new();
        {
            let mut stmt = con.prepare(
                "SELECT id, material_id, sha256, size, original_name, source FROM attachments WHERE paper_id=? ORDER BY created_at DESC",
            )?;
            let mut rows = stmt.query(params![pid])?;
            while let Some(r) = rows.next()? {
                let mid: String = r.get(1)?;
                by_mat.entry(mid).or_default().push(json!({
                    "id": r.get::<_, String>(0)?,
                    "sha256": r.get::<_, String>(2)?,
                    "size": r.get::<_, i64>(3)?,
                    "original_name": r.get::<_, Option<String>>(4)?,
                    "source": r.get::<_, String>(5)?,
                }));
            }
        }

        let mut items = Self::list_materials_locked(&con, pid)?;
        for item in &mut items {
            if let Some(obj) = item.as_object_mut() {
                let mid = obj.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let atts = by_mat.remove(&mid).unwrap_or_default();
                obj.insert("attachments".to_string(), JsonValue::Array(atts));
            }
        }

        let mut hstmt = con.prepare(
            "SELECT id, material_id, model, created_at FROM analysis_versions
             WHERE paper_id=? AND id NOT LIKE 'ac_%' ORDER BY rowid DESC",
        )?;
        let mut hrows = hstmt.query(params![pid])?;
        let mut analyses = Vec::new();
        while let Some(r) = hrows.next()? {
            analyses.push(JsonValue::Object(row_to_json_object(r)?));
        }

        Ok(json!({
            "items": items,
            "current_material_id": paper.get("current_material_id").cloned().unwrap_or(JsonValue::Null),
            "analyses": analyses,
        }))
    }

    pub fn get_attachment(&self, paper_ref: &str, attachment_id: &str) -> Result<(String, Option<String>), KbError> {
        let con = self.con.lock().unwrap();
        let Some(paper) = Self::resolve_paper_locked(&con, paper_ref)? else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let pid = paper["id"].as_str().unwrap_or("");
        let row: Option<(String, Option<String>)> = con
            .query_row(
                "SELECT sha256, original_name FROM attachments WHERE id=? AND paper_id=?",
                params![attachment_id, pid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        row.ok_or_else(|| KbError::NotFound("附件不存在。".into()))
    }

    /// Rename display title ONLY — never mutates original bibliographic `title`.
    pub fn rename_paper(&self, paper_id: &str, display_title: &str) -> Result<(), KbError> {
        let con = self.con.lock().unwrap();
        let orig: Option<String> = con
            .query_row("SELECT title FROM papers WHERE id = ?", params![paper_id], |r| {
                r.get(0)
            })
            .ok();
        let Some(orig_title) = orig else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let dt = display_title.trim();
        let stored = if dt.is_empty() || dt == orig_title {
            None
        } else {
            Some(dt.to_string())
        };
        con.execute(
            "UPDATE papers SET display_title = ?, updated_at = ? WHERE id = ?",
            params![stored, now_iso(), paper_id],
        )?;
        Ok(())
    }

    pub fn set_paper_collection(&self, paper_id: &str, collection_id: Option<&str>) -> Result<(), KbError> {
        let con = self.con.lock().unwrap();
        if let Some(cid) = collection_id.filter(|s| !s.is_empty()) {
            let exists: Option<String> = con
                .query_row(
                    "SELECT id FROM collections WHERE id=? AND deleted_at IS NULL",
                    params![cid],
                    |r| r.get(0),
                )
                .ok();
            if exists.is_none() {
                return Err(KbError::BadRequest("分组不存在".into()));
            }
        }
        if Self::get_paper_locked(&con, paper_id)?.is_none() {
            return Err(KbError::NotFound("未找到论文".into()));
        }
        let cid_opt = collection_id.filter(|s| !s.is_empty());
        con.execute(
            "UPDATE papers SET collection_id=? WHERE id=?",
            params![cid_opt, paper_id],
        )?;
        Ok(())
    }

    pub fn soft_delete_paper(&self, paper_id: &str) -> Result<(), KbError> {
        let con = self.con.lock().unwrap();
        if Self::get_paper_locked(&con, paper_id)?.is_none() {
            return Err(KbError::NotFound("未找到论文".into()));
        }
        con.execute(
            "UPDATE papers SET deleted_at=? WHERE id=?",
            params![now_iso(), paper_id],
        )?;
        Ok(())
    }

    pub fn list_trash(&self) -> Result<Vec<JsonValue>, KbError> {
        let con = self.con.lock().unwrap();
        let mut stmt = con.prepare(
            "SELECT * FROM papers WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let mut m = row_to_json_object(r)?;
            m.remove("full_text");
            out.push(hydrate_paper(m));
        }
        Ok(out)
    }

    pub fn restore_paper(&self, paper_id: &str) -> Result<bool, KbError> {
        let con = self.con.lock().unwrap();
        let n = con.execute(
            "UPDATE papers SET deleted_at=NULL WHERE id=? AND deleted_at IS NOT NULL",
            params![paper_id],
        )?;
        Ok(n > 0)
    }

    // ---- Collections ----
    pub fn list_collections(&self) -> Result<Vec<JsonValue>, KbError> {
        let con = self.con.lock().unwrap();
        let mut stmt = con.prepare(
            "SELECT * FROM collections WHERE deleted_at IS NULL ORDER BY sort_order, name",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(JsonValue::Object(row_to_json_object(r)?));
        }
        Ok(out)
    }

    pub fn create_collection(
        &self,
        name: &str,
        parent_id: Option<&str>,
        sort_order: i64,
    ) -> Result<String, KbError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(KbError::BadRequest("分组名称不能为空".into()));
        }
        let con = self.con.lock().unwrap();
        let parent = parent_id.filter(|s| !s.is_empty());
        if let Some(pid) = parent {
            let ok = con
                .query_row(
                    "SELECT 1 FROM collections WHERE id=? AND deleted_at IS NULL",
                    params![pid],
                    |_| Ok(true),
                )
                .ok()
                .is_some();
            if !ok {
                return Err(KbError::BadRequest("父分组不存在".into()));
            }
        }
        let cid = new_id("col_", 12);
        con.execute(
            "INSERT INTO collections (id,name,parent_id,sort_order,created_at) VALUES (?,?,?,?,?)",
            params![&cid, name, parent, sort_order, now_iso()],
        )?;
        Ok(cid)
    }

    pub fn update_collection(
        &self,
        cid: &str,
        name: Option<&str>,
        sort_order: Option<i64>,
        parent_id: Option<Option<&str>>,
    ) -> Result<(), KbError> {
        let con = self.con.lock().unwrap();
        let exists = con
            .query_row(
                "SELECT 1 FROM collections WHERE id=? AND deleted_at IS NULL",
                params![cid],
                |_| Ok(true),
            )
            .ok()
            .is_some();
        if !exists {
            return Err(KbError::NotFound("分组不存在".into()));
        }
        if let Some(n) = name {
            let n = n.trim();
            if n.is_empty() {
                return Err(KbError::BadRequest("分组名称不能为空".into()));
            }
            con.execute("UPDATE collections SET name=? WHERE id=?", params![n, cid])?;
        }
        if let Some(so) = sort_order {
            con.execute(
                "UPDATE collections SET sort_order=? WHERE id=?",
                params![so, cid],
            )?;
        }
        if let Some(parent_opt) = parent_id {
            let parent = parent_opt.filter(|s| !s.is_empty());
            if let Some(p) = parent {
                let subtree = Self::collection_subtree_locked(&con, cid)?;
                let parent_exists = con
                    .query_row(
                        "SELECT 1 FROM collections WHERE id=? AND deleted_at IS NULL",
                        params![p],
                        |_| Ok(true),
                    )
                    .ok()
                    .is_some();
                if !parent_exists || subtree.iter().any(|x| x == p) {
                    return Err(KbError::BadRequest("父分组不存在或会形成循环".into()));
                }
            }
            con.execute(
                "UPDATE collections SET parent_id=? WHERE id=?",
                params![parent, cid],
            )?;
        }
        Ok(())
    }

    pub fn delete_collection(&self, cid: &str) -> Result<(), KbError> {
        let con = self.con.lock().unwrap();
        con.execute(
            "UPDATE papers SET collection_id=NULL WHERE collection_id=?",
            params![cid],
        )?;
        con.execute(
            "UPDATE collections SET parent_id=(SELECT parent_id FROM collections WHERE id=?) WHERE parent_id=?",
            params![cid, cid],
        )?;
        con.execute(
            "UPDATE collections SET deleted_at=? WHERE id=?",
            params![now_iso(), cid],
        )?;
        Ok(())
    }

    // ---- Annotations (schema v16) ----
    pub fn list_annotations_for(&self, paper_ref: &str) -> Result<Vec<JsonValue>, KbError> {
        let con = self.con.lock().unwrap();
        let Some(paper) = Self::resolve_paper_locked(&con, paper_ref)? else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let pid = paper["id"].as_str().unwrap_or("");
        let mut stmt = con.prepare(
            "SELECT * FROM annotations WHERE paper_id=? AND deleted_at IS NULL ORDER BY created_at, rowid",
        )?;
        let mut rows = stmt.query(params![pid])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(JsonValue::Object(row_to_json_object(r)?));
        }
        Ok(out)
    }

    pub fn list_annotations_all(&self, paper_ref: Option<&str>, limit: i64) -> Result<Vec<JsonValue>, KbError> {
        let con = self.con.lock().unwrap();
        let pid = if let Some(pref) = paper_ref.filter(|s| !s.is_empty()) {
            let Some(paper) = Self::resolve_paper_locked(&con, pref)? else {
                return Err(KbError::NotFound("未找到论文".into()));
            };
            Some(paper["id"].as_str().unwrap_or("").to_string())
        } else {
            None
        };
        let clamped = limit.clamp(1, 1000);
        let mut sql = "SELECT a.*, p.title AS paper_title, p.display_title AS paper_display_title \
                       FROM annotations a LEFT JOIN papers p ON p.id = a.paper_id \
                       WHERE a.deleted_at IS NULL"
            .to_string();
        let mut vals: Vec<SqlValue> = Vec::new();
        if let Some(p) = pid {
            sql.push_str(" AND a.paper_id = ?");
            vals.push(SqlValue::Text(p));
        }
        sql.push_str(" ORDER BY a.created_at DESC, a.rowid DESC LIMIT ?");
        vals.push(SqlValue::Integer(clamped));
        let mut stmt = con.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(vals.iter()))?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(JsonValue::Object(row_to_json_object(r)?));
        }
        Ok(out)
    }

    pub fn add_annotation(
        &self,
        paper_ref: &str,
        quote: &str,
        note: &str,
        chunk_id: Option<&str>,
        page: Option<i64>,
        material_id: Option<&str>,
    ) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let Some(paper) = Self::resolve_paper_locked(&con, paper_ref)? else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let pid = paper["id"].as_str().unwrap_or("");
        let clean_quote = clean_text(quote, MAX_ANNOTATION_QUOTE);
        if clean_quote.is_empty() {
            return Err(KbError::BadRequest("标注内容不能为空。".into()));
        }
        let clean_note = clean_text(note, MAX_ANNOTATION_NOTE);
        let aid = new_id("an_", 16);
        let stamp = now_iso();
        let mid = material_id
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .or_else(|| {
                paper
                    .get("current_material_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            });
        con.execute(
            "INSERT INTO annotations VALUES (?,?,?,?,?,?,?,?,?,?)",
            params![
                &aid,
                pid,
                mid,
                chunk_id.filter(|s| !s.is_empty()),
                page,
                clean_quote,
                clean_note,
                &stamp,
                &stamp,
                Option::<String>::None,
            ],
        )?;
        let mut stmt = con.prepare("SELECT * FROM annotations WHERE id=? AND deleted_at IS NULL")?;
        let mut rows = stmt.query(params![&aid])?;
        let row = rows.next()?.ok_or_else(|| KbError::NotFound("标注不存在。".into()))?;
        Ok(JsonValue::Object(row_to_json_object(row)?))
    }

    pub fn update_annotation(&self, aid: &str, note: &str) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let updated = con.execute(
            "UPDATE annotations SET note=?, updated_at=? WHERE id=? AND deleted_at IS NULL",
            params![clean_text(note, MAX_ANNOTATION_NOTE), now_iso(), aid],
        )?;
        if updated == 0 {
            return Err(KbError::NotFound("标注不存在或已删除。".into()));
        }
        let mut stmt = con.prepare("SELECT * FROM annotations WHERE id=? AND deleted_at IS NULL")?;
        let mut rows = stmt.query(params![aid])?;
        let row = rows.next()?.ok_or_else(|| KbError::NotFound("标注不存在。".into()))?;
        Ok(JsonValue::Object(row_to_json_object(row)?))
    }

    pub fn delete_annotation(&self, aid: &str) -> Result<(), KbError> {
        let con = self.con.lock().unwrap();
        let stamp = now_iso();
        let n = con.execute(
            "UPDATE annotations SET deleted_at=?, updated_at=? WHERE id=? AND deleted_at IS NULL",
            params![&stamp, &stamp, aid],
        )?;
        if n == 0 {
            return Err(KbError::NotFound("标注不存在或已删除。".into()));
        }
        Ok(())
    }

    pub fn export_annotations(&self, paper_ref: &str, format: &str) -> Result<(String, String, &'static str, &'static str), KbError> {
        let con = self.con.lock().unwrap();
        let Some(paper) = Self::resolve_paper_locked(&con, paper_ref)? else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let pid = paper["id"].as_str().unwrap_or("").to_string();
        let mut stmt = con.prepare(
            "SELECT * FROM annotations WHERE paper_id=? AND deleted_at IS NULL ORDER BY created_at, rowid",
        )?;
        let mut rows = stmt.query(params![&pid])?;
        let mut items = Vec::new();
        while let Some(r) = rows.next()? {
            items.push(JsonValue::Object(row_to_json_object(r)?));
        }

        match format {
            "md" => {
                let title = paper
                    .get("display_title")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .or_else(|| paper.get("title").and_then(|v| v.as_str()))
                    .unwrap_or(&pid);
                let mut lines = vec![format!("# {title}"), String::new(), format!("- 标注数：{}", items.len())];
                if let Some(doi) = paper.get("doi").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    lines.push(format!("- DOI：{doi}"));
                }
                lines.push(String::new());
                for (i, a) in items.iter().enumerate() {
                    let where_txt = match a.get("page").and_then(|v| v.as_i64()) {
                        Some(p) => format!("第 {p} 页"),
                        None => "无页码".to_string(),
                    };
                    lines.push(format!("## {}. {where_txt}", i + 1));
                    let quote = a.get("quote").and_then(|v| v.as_str()).unwrap_or("");
                    for qline in quote.lines() {
                        lines.push(format!("> {qline}"));
                    }
                    if let Some(note) = a.get("note").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                        lines.push(String::new());
                        lines.push(note.to_string());
                    }
                    let created = a.get("created_at").and_then(|v| v.as_str()).unwrap_or("");
                    lines.push(String::new());
                    lines.push(format!("<sub>{created}</sub>"));
                    lines.push(String::new());
                }
                let body = format!("{}\n", lines.join("\n").trim_end());
                Ok((pid, body, "text/markdown", "md"))
            }
            "csv" => {
                fn csv_cell(s: &str) -> String {
                    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
                        format!("\"{}\"", s.replace('"', "\"\""))
                    } else {
                        s.to_string()
                    }
                }
                let mut out = String::from("page,chunk_id,quote,note,created_at\n");
                for a in items {
                    let page = a
                        .get("page")
                        .and_then(|v| v.as_i64())
                        .map(|n| n.to_string())
                        .unwrap_or_default();
                    let cid = a.get("chunk_id").and_then(|v| v.as_str()).unwrap_or("");
                    let quote = a.get("quote").and_then(|v| v.as_str()).unwrap_or("");
                    let note = a.get("note").and_then(|v| v.as_str()).unwrap_or("");
                    let created = a.get("created_at").and_then(|v| v.as_str()).unwrap_or("");
                    out.push_str(&format!(
                        "{},{},{},{},{}\n",
                        csv_cell(&page),
                        csv_cell(cid),
                        csv_cell(quote),
                        csv_cell(note),
                        csv_cell(created)
                    ));
                }
                Ok((pid, out, "text/csv", "csv"))
            }
            _ => Err(KbError::BadRequest("仅支持 md 或 csv。".into())),
        }
    }

    // ---- Conversations ----
    pub fn list_conversations(&self, limit: i64, query: &str, offset: i64) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let like = format!("%{query}%");
        let total: i64 = con.query_row(
            "SELECT COUNT(*) FROM conversations c
             WHERE (?='' OR c.title LIKE ? OR EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id=c.id AND m.content LIKE ?))",
            params![query, &like, &like],
            |r| r.get(0),
        )?;
        let mut stmt = con.prepare(
            "SELECT c.*, (SELECT COUNT(*) FROM messages m WHERE m.conversation_id = c.id) AS message_count
             FROM conversations c
             WHERE (?='' OR c.title LIKE ? OR EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id=c.id AND m.content LIKE ?))
             ORDER BY c.pinned DESC, c.updated_at DESC, c.rowid DESC LIMIT ? OFFSET ?",
        )?;
        let mut rows = stmt.query(params![query, &like, &like, limit, offset])?;
        let mut items = Vec::new();
        while let Some(r) = rows.next()? {
            items.push(JsonValue::Object(row_to_json_object(r)?));
        }
        let count = items.len() as i64;
        Ok(json!({
            "items": items,
            "total": total,
            "offset": offset,
            "has_more": offset + count < total,
        }))
    }

    pub fn create_conversation(&self, title: &str, scope: Option<&JsonValue>) -> Result<String, KbError> {
        let con = self.con.lock().unwrap();
        let cid = new_id("conv_", 12);
        let now = now_iso();
        let scope_str = scope.map(|v| serde_json::to_string(v).unwrap_or_default());
        con.execute(
            "INSERT INTO conversations (id,title,scope,model,pinned,compact_anchor_seq,created_at,updated_at)
             VALUES (?,?,?,NULL,0,0,?,?)",
            params![&cid, title, scope_str, &now, &now],
        )?;
        Ok(cid)
    }

    pub fn delete_conversation(&self, conv_id: &str) -> Result<bool, KbError> {
        let con = self.con.lock().unwrap();
        let n = con.execute("DELETE FROM conversations WHERE id=?", params![conv_id])?;
        Ok(n > 0)
    }

    pub fn conversation_messages(&self, conv_id: &str) -> Result<JsonValue, KbError> {
        let con = self.con.lock().unwrap();
        let conv = con
            .prepare("SELECT * FROM conversations WHERE id=?")?
            .query(params![conv_id])?
            .next()?
            .map(row_to_json_object)
            .transpose()?;
        let Some(conv) = conv else {
            return Err(KbError::NotFound("会话不存在".into()));
        };
        let mut stmt = con.prepare(
            "SELECT id, seq, ref, role, content, citations, citation_check, kind, shadowed_refs, block_id, meta, created_at
             FROM messages WHERE conversation_id=? ORDER BY seq",
        )?;
        let mut rows = stmt.query(params![conv_id])?;
        let mut items = Vec::new();
        while let Some(r) = rows.next()? {
            let mut m = row_to_json_object(r)?;
            for col in ["citations", "citation_check", "shadowed_refs", "meta"] {
                if let Some(s) = m.get(col).and_then(|v| v.as_str()).map(|s| s.to_string()) {
                    m.insert(col.to_string(), parse_json_or(Some(s), JsonValue::Null));
                }
            }
            items.push(JsonValue::Object(m));
        }
        let scope_locked = con
            .query_row(
                "SELECT 1 FROM messages WHERE conversation_id=? AND role IN ('user','assistant') AND kind!='compact-checkpoint' LIMIT 1",
                params![conv_id],
                |_| Ok(true),
            )
            .ok()
            .is_some();
        Ok(json!({
            "conversation": JsonValue::Object(conv),
            "items": items,
            "scope_locked": scope_locked,
            "runs": [],
        }))
    }

    // ---- Auxiliary Read Lists (Phase 1 read parity so every UI view renders with 0 errors) ----
    fn list_concepts_locked(
        &self,
        con: &Connection,
        paper_id: Option<&str>,
        term: Option<&str>,
        limit: i64,
    ) -> Result<Vec<JsonValue>, KbError> {
        let mut conds = Vec::new();
        let mut vals: Vec<SqlValue> = Vec::new();
        if let Some(pid) = paper_id {
            conds.push("paper_id = ?".to_string());
            vals.push(SqlValue::Text(pid.to_string()));
        }
        if let Some(t) = term.filter(|s| !s.is_empty()) {
            conds.push("term LIKE ?".to_string());
            vals.push(SqlValue::Text(format!("%{t}%")));
        }
        let mut sql = "SELECT * FROM concepts".to_string();
        if !conds.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conds.join(" AND "));
        }
        sql.push_str(" ORDER BY term LIMIT ?");
        vals.push(SqlValue::Integer(limit));
        let mut stmt = con.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(vals.iter()))?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(JsonValue::Object(row_to_json_object(r)?));
        }
        Ok(out)
    }

    pub fn list_concepts(&self, paper_ref: Option<&str>, term: Option<&str>, limit: i64) -> Result<Vec<JsonValue>, KbError> {
        let con = self.con.lock().unwrap();
        let pid = if let Some(pref) = paper_ref.filter(|s| !s.is_empty()) {
            let Some(p) = Self::resolve_paper_locked(&con, pref)? else {
                return Err(KbError::NotFound("文献不存在".into()));
            };
            Some(p["id"].as_str().unwrap_or("").to_string())
        } else {
            None
        };
        self.list_concepts_locked(&con, pid.as_deref(), term, limit)
    }

    pub fn list_table_simple(&self, sql: &str) -> Result<Vec<JsonValue>, KbError> {
        let con = self.con.lock().unwrap();
        let mut stmt = con.prepare(sql)?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(JsonValue::Object(row_to_json_object(r)?));
        }
        Ok(out)
    }

    pub fn list_analysis_runs(&self, paper_ref: &str) -> Result<Vec<JsonValue>, KbError> {
        let con = self.con.lock().unwrap();
        let Some(p) = Self::resolve_paper_locked(&con, paper_ref)? else {
            return Err(KbError::NotFound("未找到论文".into()));
        };
        let pid = p["id"].as_str().unwrap_or("");
        let mut stmt = con.prepare(
            "SELECT id, paper_id, analysis_hash, status, stage, stop_reason, created_at, updated_at
             FROM analysis_runs WHERE paper_id=? ORDER BY created_at DESC LIMIT 30",
        )?;
        let mut rows = stmt.query(params![pid])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(JsonValue::Object(row_to_json_object(r)?));
        }
        Ok(out)
    }

    pub fn active_provider_meta(&self) -> Result<(Option<String>, Option<String>), KbError> {
        let con = self.con.lock().unwrap();
        let pid: Option<String> = con
            .query_row("SELECT value FROM meta WHERE key='active_provider_id'", [], |r| r.get(0))
            .ok();
        let model: Option<String> = con
            .query_row("SELECT value FROM meta WHERE key='active_model_id'", [], |r| r.get(0))
            .ok();
        Ok((pid, model))
    }

    pub fn list_providers_and_models(&self) -> Result<(Vec<JsonValue>, Vec<JsonValue>), KbError> {
        let con = self.con.lock().unwrap();
        let mut p_stmt = con.prepare("SELECT * FROM providers ORDER BY sort_order, created_at")?;
        let mut p_rows = p_stmt.query([])?;
        let mut providers = Vec::new();
        while let Some(r) = p_rows.next()? {
            providers.push(JsonValue::Object(row_to_json_object(r)?));
        }
        let mut m_stmt = con.prepare(
            "SELECT pm.*, p.name AS provider_name FROM provider_models pm
             JOIN providers p ON p.id = pm.provider_id
             WHERE pm.enabled = 1 ORDER BY p.sort_order, pm.sort_order, pm.model_id",
        )?;
        let mut m_rows = m_stmt.query([])?;
        let mut models = Vec::new();
        while let Some(r) = m_rows.next()? {
            models.push(JsonValue::Object(row_to_json_object(r)?));
        }
        Ok((providers, models))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Roots;
    use tempfile::TempDir;

    fn open_temp_kb() -> (TempDir, KnowledgeBase) {
        let tmp = TempDir::new().unwrap();
        let mut cfg = Config::default();
        cfg.roots = Some(Roots {
            bundle_root: tmp.path().to_path_buf(),
            app_root: tmp.path().to_path_buf(),
        });
        cfg.ensure_dirs().unwrap();
        let kb = KnowledgeBase::open(&cfg, None).unwrap();
        (tmp, kb)
    }

    #[test]
    fn test_stats_collections_annotations_and_rename() {
        let (_tmp, kb) = open_temp_kb();
        assert_eq!(kb.schema_version().unwrap(), crate::schema::SCHEMA_VERSION);
        assert_eq!(kb.stats().unwrap()["papers"], 0);

        let col1 = kb.create_collection("ML", None, 0).unwrap();
        let col2 = kb.create_collection("LLM", Some(&col1), 1).unwrap();
        // Cycle detection
        assert!(kb.update_collection(&col1, None, None, Some(Some(&col2))).is_err());

        {
            let con = kb.con.lock().unwrap();
            con.execute(
                "INSERT INTO papers (id, title, authors, year, verify_status, verify_level, collection_id, created_at, updated_at, material_level)
                 VALUES ('p_test1', 'Attention Is All You Need', '[\"Vaswani\"]', 2017, 'verified', 'verified', ?, '2026-01-01', '2026-01-01', 'fulltext')",
                params![&col2],
            )
            .unwrap();
        }

        // Subtree filter from parent collection finds paper in child collection
        let page = kb.paper_page(None, None, Some(&col1), 50, 0).unwrap();
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0]["id"], "p_test1");

        // Rename modifies display_title only, never title
        kb.rename_paper("p_test1", "Transformer 经典").unwrap();
        let detail = kb.paper_detail("p_test1", None).unwrap();
        assert_eq!(detail["paper"]["title"], "Attention Is All You Need");
        assert_eq!(detail["paper"]["display_title"], "Transformer 经典");

        // Annotation CRUD + truncation + soft delete + export
        let long_quote = "a".repeat(5000);
        let ann = kb
            .add_annotation("p_test1", &long_quote, "核心笔记", None, Some(3), None)
            .unwrap();
        assert_eq!(ann["quote"].as_str().unwrap().chars().count(), MAX_ANNOTATION_QUOTE);
        let (_pid, md, _, _) = kb.export_annotations("p_test1", "md").unwrap();
        assert!(md.contains("第 3 页"));
        assert!(md.contains("核心笔记"));
        let (_pid, csv, _, _) = kb.export_annotations("p_test1", "csv").unwrap();
        assert!(csv.starts_with("page,chunk_id,quote,note,created_at\n"));

        kb.delete_annotation(ann["id"].as_str().unwrap()).unwrap();
        assert_eq!(kb.list_annotations_for("p_test1").unwrap().len(), 0);
    }
}
