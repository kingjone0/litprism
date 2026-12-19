//! N08: Consistent portable snapshots, verified restoration to a new directory,
//! directory migration, and atomic restart-scheduled activation/cancellation.
//!
//! Wire-compatible with Python `src/litprism/backup.py` (`litprism-backup-v1`):
//! - Never opens inspection targets via `KnowledgeBase` (never migrates source/archive DBs).
//! - Uses SQLite online `Backup` API for active database snapshots (`PRAGMA journal_mode=DELETE`).
//! - Excludes secrets (`secrets.json`, `.secrets.key`, API keys/tokens).
//! - Restores ONLY to a new directory via same-filesystem atomic rename.
//! - Activation updates config atomically without hot-swapping active DB connections.

use crate::{
    config::{validate_config, Config},
    db::KnowledgeBase,
    schema::{self, SCHEMA_VERSION},
};
use chrono::Utc;
use rusqlite::{backup::Backup, types::ValueRef, Connection, OpenFlags};
use serde::Serialize;
use serde_json::{json, Map as JsonMap, Value as JsonValue};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;
use thiserror::Error;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

pub const FORMAT: &str = "litprism-backup-v1";
pub const MAX_FILES: usize = 10_000;
pub const MAX_BYTES: u64 = 20 * 1024 * 1024 * 1024;
pub const MARKER: &str = ".litprism-restored.json";
const SECRET_NAMES: &[&str] = &["secrets.json", ".secrets.key"];
const PRIVATE_CONFIG_KEYS: &[&str] = &[
    "api_key",
    "api_key_ref",
    "token",
    "password",
    "secret",
    "client_secret",
    "access_token",
    "refresh_token",
    "authorization",
];

#[derive(Debug, Error)]
pub enum BackupError {
    #[error("{0}")]
    Validation(String),
    #[error("SQLite 错误：{0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, Serialize)]
pub struct TableChecksum {
    pub rows: usize,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct DatabaseContentReport {
    pub schema_version: i64,
    pub schema_hash: String,
    pub tables: BTreeMap<String, TableChecksum>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RestoreResult {
    pub data_dir: String,
    pub content_hash: String,
    pub config_path: String,
    pub requires_restart: bool,
    pub note: String,
}

#[derive(Clone, Debug)]
pub struct ActivationSwitch {
    pub previous: Vec<u8>,
    pub expected_sha256: String,
    pub config_path: PathBuf,
    pub data_dir: String,
}

/// Canonical JSON matching Python:
/// `json.dumps(val, sort_keys=True, ensure_ascii=False, separators=(',', ':'), allow_nan=False)`
pub fn canonical_json(val: &JsonValue) -> Result<Vec<u8>, BackupError> {
    serde_json::to_vec(val).map_err(|e| BackupError::Validation(format!("JSON 序列化失败：{e}")))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

pub fn sha256_file(path: &Path) -> Result<String, BackupError> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

fn clean_path_string(p: &Path) -> String {
    let raw = p.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

fn normalize_abs(p: &Path) -> Result<PathBuf, BackupError> {
    if p.exists() {
        let c = fs::canonicalize(p)?;
        return Ok(PathBuf::from(clean_path_string(&c)));
    }
    if let (Some(parent), Some(name)) = (p.parent(), p.file_name()) {
        if parent.exists() {
            let c = fs::canonicalize(parent)?;
            return Ok(PathBuf::from(clean_path_string(&c)).join(name));
        }
    }
    Ok(p.to_path_buf())
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Build portable non-secret settings JSON matching Python `backup._portable_config(cfg)` 1:1.
pub fn portable_config(cfg: &Config) -> JsonValue {
    let src_entry = |s: &crate::config::SourceConfig| {
        json!({
            "enabled": s.enabled,
            "mailto": s.mailto,
        })
    };
    let mut extra_map = JsonMap::new();
    for (k, v) in &cfg.context.extra {
        if k != "extra" && !PRIVATE_CONFIG_KEYS.contains(&k.to_ascii_lowercase().as_str()) {
            extra_map.insert(k.clone(), strip_private(v));
        }
    }
    json!({
        "app": {
            "data_dir": ".",
            "name": cfg.app.name,
            "version": cfg.app.version,
        },
        "context": {
            "cjk_chars_per_token": cfg.context.cjk_chars_per_token,
            "emergency_ratio": cfg.context.emergency_ratio,
            "extra": JsonValue::Object(extra_map),
            "latin_chars_per_token": cfg.context.latin_chars_per_token,
            "nudge_ratio": cfg.context.nudge_ratio,
            "output_reserve_tokens": cfg.context.output_reserve_tokens,
            "overflow_retries": cfg.context.overflow_retries,
            "recent_turns_protected": cfg.context.recent_turns_protected,
            "retain_ratio": cfg.context.retain_ratio,
            "retain_tokens": cfg.context.retain_tokens,
            "step_tokens": cfg.context.step_tokens,
            "summary_max_ratio": cfg.context.summary_max_ratio,
            "window_tokens": cfg.context.window_tokens,
        },
        "export": {
            "formats": cfg.export.formats,
            "notes_dir": "notes",
        },
        "llm": {
            "automatic_output": cfg.llm.automatic_output,
            "base_url": cfg.llm.base_url,
            "cross_review_max_tokens": cfg.llm.cross_review_max_tokens,
            "json_mode": cfg.llm.json_mode,
            "max_tokens": cfg.llm.max_tokens,
            "model": cfg.llm.model,
            "model_max_output_tokens": cfg.llm.model_max_output_tokens,
            "model_window_tokens": cfg.llm.model_window_tokens,
            "provider": cfg.llm.provider,
            "review_max_tokens": cfg.llm.review_max_tokens,
            "review_read_timeout": cfg.llm.review_read_timeout,
            "temperature": cfg.llm.temperature,
            "timeout": cfg.llm.timeout,
        },
        "mcp": {
            "enabled": cfg.mcp.enabled,
            "readonly": cfg.mcp.readonly,
            "server_id": cfg.mcp.server_id,
        },
        "memory": {
            "allow_implicit": cfg.memory.allow_implicit,
            "resident_max_items": cfg.memory.resident_max_items,
            "resident_token_budget": cfg.memory.resident_token_budget,
            "retrieval_top_k": cfg.memory.retrieval_top_k,
        },
        "qa": {
            "evidence_anchor_trial": cfg.qa.evidence_anchor_trial,
            "refuse_when_no_evidence": cfg.qa.refuse_when_no_evidence,
            "strict_citation_check": cfg.qa.strict_citation_check,
        },
        "recommend": {
            "auto_import": cfg.recommend.auto_import,
            "default_limit": cfg.recommend.default_limit,
            "strategies": cfg.recommend.strategies,
        },
        "retrieval": {
            "chunk_overlap": cfg.retrieval.chunk_overlap,
            "chunk_size": cfg.retrieval.chunk_size,
            "min_score": cfg.retrieval.min_score,
            "top_k": cfg.retrieval.top_k,
        },
        "sources": {
            "arxiv": src_entry(&cfg.sources.arxiv),
            "crossref": src_entry(&cfg.sources.crossref),
            "europepmc": src_entry(&cfg.sources.europepmc),
            "openalex": src_entry(&cfg.sources.openalex),
            "semantic_scholar": src_entry(&cfg.sources.semantic_scholar),
            "unpaywall": src_entry(&cfg.sources.unpaywall),
        },
        "verification": {
            "likely_threshold": cfg.verification.likely_threshold,
            "max_candidates": cfg.verification.max_candidates,
            "require_year_match": cfg.verification.require_year_match,
            "verified_threshold": cfg.verification.verified_threshold,
        },
        "websearch": {
            "max_results": cfg.websearch.max_results,
            "provider": cfg.websearch.provider,
            "searxng_url": cfg.websearch.searxng_url,
        },
    })
}

fn strip_private(val: &JsonValue) -> JsonValue {
    match val {
        JsonValue::Object(map) => {
            let mut out = JsonMap::new();
            for (k, v) in map {
                if !PRIVATE_CONFIG_KEYS.contains(&k.to_ascii_lowercase().as_str()) {
                    out.insert(k.clone(), strip_private(v));
                }
            }
            JsonValue::Object(out)
        }
        JsonValue::Array(arr) => JsonValue::Array(arr.iter().map(strip_private).collect()),
        other => other.clone(),
    }
}

fn parse_config_from_settings_json(settings: &JsonValue) -> Result<Config, BackupError> {
    let mut normalized = settings.clone();
    // Unpack explicit `context.extra` map into `context` flattened fields so serde populates `cfg.context.extra`.
    if let Some(ctx) = normalized.get_mut("context").and_then(JsonValue::as_object_mut) {
        if let Some(extra_val) = ctx.remove("extra") {
            if let Some(extra_obj) = extra_val.as_object() {
                for (k, v) in extra_obj {
                    ctx.insert(k.clone(), v.clone());
                }
            }
        }
    }
    let mut cfg: Config = serde_json::from_value(normalized)
        .map_err(|_| BackupError::Validation("备份设置含密钥、机器路径或不支持的字段。".into()))?;
    validate_config(&mut cfg).map_err(|e| BackupError::Validation(e.to_string()))?;
    Ok(cfg)
}

/// Encode a filesystem path into a SQLite read-only immutable URI (`file:///...?mode=ro&immutable=1`).
pub fn sqlite_readonly_uri(path: &Path) -> Result<String, BackupError> {
    let abs = fs::canonicalize(path)?;
    let raw = abs.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let forward = stripped.replace('\\', "/");
    let mut encoded = String::with_capacity(forward.len() + 32);
    for ch in forward.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            ' ' => encoded.push_str("%20"),
            _ => encoded.push(ch),
        }
    }
    let prefix = if encoded.starts_with('/') {
        "file://"
    } else {
        "file:///"
    };
    Ok(format!("{prefix}{encoded}?mode=ro&immutable=1"))
}

fn expected_tables() -> Result<BTreeMap<String, BTreeSet<String>>, BackupError> {
    let mem = Connection::open_in_memory()?;
    schema::init_schema(&mem).map_err(|e| BackupError::Validation(e.to_string()))?;
    let mut stmt = mem.prepare(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )?;
    let names: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut map = BTreeMap::new();
    for t in names {
        let mut cstmt = mem.prepare(&format!("PRAGMA table_info({})", quote_ident(&t)))?;
        let cols: BTreeSet<String> = cstmt
            .query_map([], |r| r.get(1))?
            .collect::<rusqlite::Result<BTreeSet<_>>>()?;
        map.insert(t, cols);
    }
    Ok(map)
}

/// Verify an existing SQLite database strictly in read-only immutable mode without mutating it.
pub fn verify_database_readonly(path: &Path) -> Result<DatabaseContentReport, BackupError> {
    let uri = sqlite_readonly_uri(path)?;
    let con = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|_| BackupError::Validation("不是完整有效的 LitPrism 数据库。".into()))?;

    let version: i64 = con
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|_| BackupError::Validation("不是完整有效的 LitPrism 数据库。".into()))?;
    if version != 17 && version != SCHEMA_VERSION {
        return Err(BackupError::Validation(format!(
            "备份 schema v{version} 与当前 v{SCHEMA_VERSION} 不同，请使用匹配版本恢复。"
        )));
    }

    let integrity: Vec<String> = con
        .prepare("PRAGMA integrity_check")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if integrity.len() != 1 || integrity[0] != "ok" {
        return Err(BackupError::Validation("数据库完整性检查失败。".into()));
    }

    let fk_bad = con
        .prepare("PRAGMA foreign_key_check")?
        .query_row([], |_| Ok(true))
        .ok();
    if fk_bad.is_some() {
        return Err(BackupError::Validation("数据库存在无效的关联记录。".into()));
    }

    let mut obj_stmt = con.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name",
    )?;
    let raw_objects: Vec<(String, String, String, Option<String>)> = obj_stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if raw_objects.iter().any(|(t, _, _, _)| t == "trigger" || t == "view") {
        return Err(BackupError::Validation(
            "备份含当前应用不支持的视图或触发器。".into(),
        ));
    }

    let schema_objects_json = JsonValue::Array(
        raw_objects
            .iter()
            .map(|(t, n, tbl, sql)| json!([t, n, tbl, sql]))
            .collect(),
    );
    let schema_hash = sha256_bytes(&canonical_json(&schema_objects_json)?);

    let tables: BTreeSet<String> = raw_objects
        .iter()
        .filter(|(t, n, _, _)| t == "table" && !n.starts_with("sqlite_"))
        .map(|(_, n, _, _)| n.clone())
        .collect();
    let mut expected = expected_tables()?;
    if version == 17 {
        expected.remove("compare_run_calls");
        expected.remove("compare_runs");
    }
    let expected_names: BTreeSet<String> = expected.keys().cloned().collect();
    if tables != expected_names {
        return Err(BackupError::Validation("数据库必需表不完整或含未知表。".into()));
    }

    let mut all_to_hash = tables.clone();
    if raw_objects.iter().any(|(_, n, _, _)| n == "sqlite_sequence") {
        all_to_hash.insert("sqlite_sequence".to_string());
    }

    let mut stats = BTreeMap::new();
    for table in all_to_hash {
        let cols: Vec<String> = con
            .prepare(&format!("PRAGMA table_info({})", quote_ident(&table)))?
            .query_map([], |r| r.get(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if let Some(req_cols) = expected.get(&table) {
            let col_set: BTreeSet<String> = cols.iter().cloned().collect();
            if !req_cols.is_subset(&col_set) {
                return Err(BackupError::Validation(format!(
                    "数据库缺少必需字段：{table}"
                )));
            }
        }

        let sql_rowid = format!("SELECT rowid, * FROM {} ORDER BY rowid", quote_ident(&table));
        let sql_fallback = format!(
            "SELECT * FROM {} ORDER BY {}",
            quote_ident(&table),
            cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(",")
        );
        let mut stmt = con.prepare(&sql_rowid).or_else(|_| con.prepare(&sql_fallback))?;
        let col_count = stmt.column_count();
        let mut rows = stmt.query([])?;
        let mut hasher = Sha256::new();
        let mut count = 0usize;
        while let Some(row) = rows.next()? {
            let mut vals = Vec::with_capacity(col_count);
            for i in 0..col_count {
                let v = match row.get_ref(i)? {
                    ValueRef::Null => JsonValue::Null,
                    ValueRef::Integer(n) => json!(n),
                    ValueRef::Real(f) => json!(f),
                    ValueRef::Text(b) => json!(String::from_utf8_lossy(b)),
                    ValueRef::Blob(b) => {
                        let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
                        json!({ "blob": hex })
                    }
                };
                vals.push(v);
            }
            let line = canonical_json(&JsonValue::Array(vals))?;
            hasher.update(&line);
            hasher.update(b"\n");
            count += 1;
        }
        stats.insert(
            table,
            TableChecksum {
                rows: count,
                sha256: format!("{:x}", hasher.finalize()),
            },
        );
    }

    if con
        .query_row(
            "SELECT 1 FROM chunks c LEFT JOIN materials m ON m.id=c.material_id
             WHERE m.id IS NULL OR m.paper_id<>c.paper_id LIMIT 1",
            [],
            |_| Ok(true),
        )
        .ok()
        .is_some()
    {
        return Err(BackupError::Validation("原文块材料绑定无效。".into()));
    }
    if con
        .query_row(
            "SELECT 1 FROM papers p LEFT JOIN materials m ON m.id=p.current_material_id
             WHERE p.current_material_id IS NOT NULL AND (m.id IS NULL OR m.paper_id<>p.id) LIMIT 1",
            [],
            |_| Ok(true),
        )
        .ok()
        .is_some()
    {
        return Err(BackupError::Validation("当前材料归属无效。".into()));
    }
    if con
        .query_row(
            "SELECT 1 FROM attachments a LEFT JOIN materials m ON m.id=a.material_id
             WHERE m.id IS NULL OR m.paper_id<>a.paper_id LIMIT 1",
            [],
            |_| Ok(true),
        )
        .ok()
        .is_some()
    {
        return Err(BackupError::Validation("附件材料归属无效。".into()));
    }

    Ok(DatabaseContentReport {
        schema_version: version,
        schema_hash,
        tables: stats,
    })
}

/// Create a consistent SQLite snapshot using the online Backup API (never raw-copying active WAL).
pub fn snapshot_database(src: &Connection, dest_path: &Path) -> Result<(), BackupError> {
    if !src.is_autocommit() {
        return Err(BackupError::Validation("请在当前写入事务完成后备份。".into()));
    }
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut dst = Connection::open(dest_path)?;
    {
        let backup = Backup::new(src, &mut dst)?;
        backup.run_to_completion(256, Duration::from_millis(10), None)?;
    }
    dst.execute_batch("PRAGMA journal_mode=DELETE;")?;
    Ok(())
}

fn is_symlink_or_reparse(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn safe_source(path: &Path, root: &Path) -> Result<(), BackupError> {
    if is_symlink_or_reparse(path) {
        return Err(BackupError::Validation(
            "备份范围内包含链接或目录联接，请先使用实际文件。".into(),
        ));
    }
    let r_root = normalize_abs(root)?;
    let r_path = normalize_abs(path)?;
    if !r_path.starts_with(&r_root) {
        return Err(BackupError::Validation("备份文件超出了配置的数据范围。".into()));
    }
    Ok(())
}

fn collect_sorted_entries(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), BackupError> {
    let mut children: Vec<PathBuf> = fs::read_dir(dir)?
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    children.sort();
    for p in children {
        out.push(p.clone());
        if !is_symlink_or_reparse(&p) && p.is_dir() {
            collect_sorted_entries(&p, out)?;
        }
    }
    Ok(())
}

fn copy_tree(source: &Path, dest: &Path) -> Result<(), BackupError> {
    if !source.exists() {
        return Ok(());
    }
    let src_abs = normalize_abs(source)?;
    let dst_abs = normalize_abs(dest)?;
    if dst_abs.starts_with(&src_abs) {
        return Err(BackupError::Validation(
            "备份暂存目录位于文件来源内部，不能递归备份自身。".into(),
        ));
    }
    safe_source(source, source)?;
    let mut entries = Vec::new();
    collect_sorted_entries(source, &mut entries)?;
    for path in entries {
        safe_source(&path, source)?;
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            if SECRET_NAMES.contains(&name) {
                continue;
            }
        }
        if path.is_file() {
            let before = fs::metadata(&path)?;
            let rel = path.strip_prefix(source).map_err(|_| {
                BackupError::Validation("备份文件路径计算失败。".into())
            })?;
            let target = dest.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&path, &target)?;
            let after = fs::metadata(&path)?;
            let same_mtime = before.modified().ok() == after.modified().ok();
            if before.len() != after.len() || !same_mtime {
                return Err(BackupError::Validation(
                    "备份期间文件发生变化，请稍后重试。".into(),
                ));
            }
        }
    }
    Ok(())
}

fn rel_posix(path: &Path, root: &Path) -> Result<String, BackupError> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| BackupError::Validation("备份路径越界。".into()))?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    Ok(parts.join("/"))
}

fn logical_content(folder: &Path, include_originals: bool) -> Result<JsonValue, BackupError> {
    let mut entries = Vec::new();
    collect_sorted_entries(folder, &mut entries)?;
    let mut files = JsonMap::new();
    for path in entries {
        safe_source(&path, folder)?;
        if !path.is_file() {
            continue;
        }
        let name = rel_posix(&path, folder)?;
        if matches!(
            name.as_str(),
            "manifest.json" | MARKER | "restored-config.yaml" | "litprism.db"
        ) {
            continue;
        }
        let size = fs::metadata(&path)?.len();
        let sha = sha256_file(&path)?;
        files.insert(name, json!({ "size": size, "sha256": sha }));
    }
    let db_report = verify_database_readonly(&folder.join("litprism.db"))?;
    let db_val = serde_json::to_value(db_report)
        .map_err(|e| BackupError::Validation(e.to_string()))?;
    Ok(json!({
        "database": db_val,
        "files": JsonValue::Object(files),
        "include_originals": include_originals,
        "secrets_included": false,
    }))
}

/// Create a portable N08 `.zip` backup archive without touching or overwriting existing files.
pub fn create_backup(
    kb: &KnowledgeBase,
    cfg: &Config,
    output: &Path,
    include_originals: bool,
) -> Result<JsonValue, BackupError> {
    let output_abs = if output.is_absolute() {
        output.to_path_buf()
    } else {
        std::env::current_dir()?.join(output)
    };
    if output_abs.exists() {
        return Err(BackupError::Validation("备份文件已存在，请换一个文件名。".into()));
    }
    let data_abs = normalize_abs(&cfg.data_path())?;
    let notes_abs = normalize_abs(&cfg.notes_path())?;
    if data_abs.starts_with(&notes_abs) {
        return Err(BackupError::Validation(
            "笔记目录不能包含整个数据根，请先为笔记指定独立子目录。".into(),
        ));
    }
    if let Some(parent) = output_abs.parent() {
        fs::create_dir_all(parent)?;
    }
    let out_norm = normalize_abs(&output_abs)?;
    for root in [
        notes_abs.clone(),
        data_abs.join("skills"),
        data_abs.join("papers"),
        data_abs.join("attachments"),
    ] {
        let r_norm = normalize_abs(&root)?;
        if out_norm.starts_with(&r_norm) {
            return Err(BackupError::Validation(
                "备份文件不能放入即将备份的笔记、技能或原文目录。".into(),
            ));
        }
    }

    let temp = TempDir::with_prefix("litprism-backup-")?;
    let folder = temp.path();

    kb.with_connection(|con| -> Result<(), BackupError> {
        snapshot_database(con, &folder.join("litprism.db"))?;
        let portable = portable_config(cfg);
        fs::write(folder.join("settings.json"), canonical_json(&portable)?)?;
        copy_tree(&cfg.notes_path(), &folder.join("notes"))?;
        copy_tree(&cfg.data_path().join("skills"), &folder.join("skills"))?;
        if include_originals {
            copy_tree(&cfg.data_path().join("papers"), &folder.join("papers"))?;
            copy_tree(&cfg.data_path().join("attachments"), &folder.join("attachments"))?;
        }
        Ok(())
    })?;

    let content = logical_content(folder, include_originals)?;
    let content_hash = sha256_bytes(&canonical_json(&content)?);

    let mut all_entries = Vec::new();
    collect_sorted_entries(folder, &mut all_entries)?;
    let mut files_map = JsonMap::new();
    let mut total_bytes: u64 = 0;
    for path in &all_entries {
        if path.is_file() {
            let name = rel_posix(path, folder)?;
            let size = fs::metadata(path)?.len();
            total_bytes = total_bytes.saturating_add(size);
            files_map.insert(name, json!({ "size": size, "sha256": sha256_file(path)? }));
        }
    }
    if files_map.len() > MAX_FILES || total_bytes > MAX_BYTES {
        return Err(BackupError::Validation("备份超过当前文件数或总大小限制。".into()));
    }

    let manifest = json!({
        "format": FORMAT,
        "created_at": Utc::now().to_rfc3339(),
        "content": content,
        "content_hash": content_hash,
        "files": JsonValue::Object(files_map),
    });
    fs::write(folder.join("manifest.json"), canonical_json(&manifest)?)?;

    // Write zip to temporary file on the output filesystem, then publish without overwriting.
    let parent = output_abs
        .parent()
        .ok_or_else(|| BackupError::Validation("输出路径缺少父目录。".into()))?;
    let part_path = parent.join(format!(".litprism-backup-{}.part", uuid::Uuid::new_v4().simple()));
    let write_res = (|| -> Result<(), BackupError> {
        let part_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)?;
        let mut zip = ZipWriter::new(part_file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mut zip_entries = Vec::new();
        collect_sorted_entries(folder, &mut zip_entries)?;
        for path in zip_entries {
            if path.is_file() {
                let name = rel_posix(&path, folder)?;
                zip.start_file(&name, opts)
                    .map_err(|e| BackupError::Validation(format!("写入 zip 条目失败：{e}")))?;
                let mut src = File::open(&path)?;
                io::copy(&mut src, &mut zip)?;
            }
        }
        zip.finish()
            .map_err(|e| BackupError::Validation(format!("结束 zip 写入失败：{e}")))?;

        // Publish without overwriting an existing destination file.
        if fs::hard_link(&part_path, &output_abs).is_err() {
            if output_abs.exists() {
                return Err(BackupError::Validation("备份文件已存在，请换一个文件名。".into()));
            }
            fs::rename(&part_path, &output_abs)?;
        }
        Ok(())
    })();
    let _ = fs::remove_file(&part_path);
    write_res?;

    Ok(manifest)
}

fn is_windows_reserved_device(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_archive_entry(name: &str, is_dir: bool, unix_mode: Option<u32>) -> Result<(), BackupError> {
    let is_symlink = unix_mode.map(|m| (m & 0o170000) == 0o120000).unwrap_or(false);
    if name.is_empty()
        || name.contains('\\')
        || name.contains(':')
        || name.starts_with('/')
        || is_dir
        || is_symlink
    {
        return Err(BackupError::Validation("备份含不安全的文件路径或链接。".into()));
    }
    let parts: Vec<&str> = name.split('/').collect();
    if parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") {
        return Err(BackupError::Validation("备份含不安全的文件路径或链接。".into()));
    }
    if !matches!(name, "manifest.json" | "litprism.db" | "settings.json") {
        if parts.len() < 2
            || !matches!(parts[0], "notes" | "skills" | "papers" | "attachments")
        {
            return Err(BackupError::Validation("备份含不支持的文件。".into()));
        }
    }
    if parts.iter().any(|p| SECRET_NAMES.contains(p)) {
        return Err(BackupError::Validation("备份不得包含本机密钥文件。".into()));
    }
    if parts
        .iter()
        .any(|p| p.ends_with('.') || p.ends_with(' ') || is_windows_reserved_device(p))
    {
        return Err(BackupError::Validation("备份含不兼容的 Windows 路径。".into()));
    }
    Ok(())
}

fn unpack_verified(archive_path: &Path, folder: &Path) -> Result<JsonValue, BackupError> {
    let file = File::open(archive_path)
        .map_err(|_| BackupError::Validation("备份损坏或清单格式无效。".into()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|_| BackupError::Validation("备份损坏或清单格式无效。".into()))?;

    let count = archive.len();
    if count > MAX_FILES + 1 {
        return Err(BackupError::Validation("备份超过当前文件数或总大小限制。".into()));
    }

    let mut names = Vec::with_capacity(count);
    let mut total_size: u64 = 0;
    let mut sizes = BTreeMap::new();
    for i in 0..count {
        let entry = archive
            .by_index(i)
            .map_err(|_| BackupError::Validation("备份损坏或清单格式无效。".into()))?;
        let name = entry.name().to_string();
        validate_archive_entry(&name, entry.is_dir(), entry.unix_mode())?;
        total_size = total_size.saturating_add(entry.size());
        sizes.insert(name.clone(), entry.size());
        names.push(name);
    }
    if total_size > MAX_BYTES {
        return Err(BackupError::Validation("备份超过当前文件数或总大小限制。".into()));
    }

    let lowered: BTreeSet<String> = names.iter().map(|n| n.to_lowercase()).collect();
    if lowered.len() != names.len() {
        return Err(BackupError::Validation("备份有重复或大小写冲突的文件路径。".into()));
    }

    let name_set: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    for required in ["manifest.json", "litprism.db", "settings.json"] {
        if !name_set.contains(required) {
            return Err(BackupError::Validation("备份缺少数据库、设置或清单。".into()));
        }
    }
    if *sizes.get("manifest.json").unwrap_or(&0) > 8 * 1024 * 1024 {
        return Err(BackupError::Validation("备份清单过大。".into()));
    }
    if *sizes.get("settings.json").unwrap_or(&0) > 2 * 1024 * 1024 {
        return Err(BackupError::Validation("备份设置文件过大。".into()));
    }

    let manifest_raw = {
        let mut f = archive
            .by_name("manifest.json")
            .map_err(|_| BackupError::Validation("备份损坏或清单格式无效。".into()))?;
        let mut s = String::new();
        f.read_to_string(&mut s)
            .map_err(|_| BackupError::Validation("备份损坏或清单格式无效。".into()))?;
        s
    };
    let manifest: JsonValue = serde_json::from_str(&manifest_raw)
        .map_err(|_| BackupError::Validation("备份损坏或清单格式无效。".into()))?;
    let Some(m_obj) = manifest.as_object() else {
        return Err(BackupError::Validation("不支持的备份格式。".into()));
    };
    if m_obj.get("format").and_then(JsonValue::as_str) != Some(FORMAT) {
        return Err(BackupError::Validation("不支持的备份格式。".into()));
    }
    let Some(m_files) = m_obj.get("files").and_then(JsonValue::as_object) else {
        return Err(BackupError::Validation("不支持的备份格式。".into()));
    };

    let manifest_file_set: BTreeSet<&str> = m_files.keys().map(String::as_str).collect();
    let expected_files: BTreeSet<&str> = name_set
        .into_iter()
        .filter(|n| *n != "manifest.json")
        .collect();
    if manifest_file_set != expected_files {
        return Err(BackupError::Validation("备份清单与文件列表不一致。".into()));
    }

    for name in &names {
        if name == "manifest.json" {
            continue;
        }
        let Some(entry_meta) = m_files.get(name).and_then(JsonValue::as_object) else {
            return Err(BackupError::Validation("备份文件大小校验失败。".into()));
        };
        let declared_size = entry_meta.get("size").and_then(JsonValue::as_u64);
        if declared_size != sizes.get(name).copied() {
            return Err(BackupError::Validation("备份文件大小校验失败。".into()));
        }
        let target = folder.join(name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut zip_entry = archive
            .by_name(name)
            .map_err(|_| BackupError::Validation("备份损坏或清单格式无效。".into()))?;
        let mut out_file = OpenOptions::new().write(true).create_new(true).open(&target)?;
        let mut limited = zip_entry.by_ref().take(declared_size.unwrap_or(0) + 1);
        let written = io::copy(&mut limited, &mut out_file)?;
        if Some(written) != declared_size {
            return Err(BackupError::Validation("备份文件大小校验失败。".into()));
        }
        drop(out_file);
        let actual_sha = sha256_file(&target)?;
        if entry_meta.get("sha256").and_then(JsonValue::as_str) != Some(actual_sha.as_str()) {
            return Err(BackupError::Validation("备份文件校验和不匹配。".into()));
        }
    }

    let Some(content) = m_obj.get("content").and_then(JsonValue::as_object) else {
        return Err(BackupError::Validation("备份内容清单无效。".into()));
    };
    let Some(include_originals) = content.get("include_originals").and_then(JsonValue::as_bool) else {
        return Err(BackupError::Validation("备份内容清单无效。".into()));
    };

    let actual = logical_content(folder, include_originals)?;
    let actual_hash = sha256_bytes(&canonical_json(&actual)?);
    if m_obj.get("content") != Some(&actual)
        || m_obj.get("content_hash").and_then(JsonValue::as_str) != Some(actual_hash.as_str())
    {
        return Err(BackupError::Validation("备份逻辑内容校验失败。".into()));
    }

    let settings_raw = fs::read_to_string(folder.join("settings.json"))
        .map_err(|_| BackupError::Validation("备份损坏或清单格式无效。".into()))?;
    let settings: JsonValue = serde_json::from_str(&settings_raw)
        .map_err(|_| BackupError::Validation("备份损坏或清单格式无效。".into()))?;
    let parsed_cfg = parse_config_from_settings_json(&settings)?;
    if portable_config(&parsed_cfg) != settings {
        return Err(BackupError::Validation(
            "备份设置含密钥、机器路径或不支持的字段。".into(),
        ));
    }

    fs::write(folder.join("manifest.json"), canonical_json(&manifest)?)?;
    Ok(manifest)
}

pub fn inspect_backup(archive_path: &Path) -> Result<JsonValue, BackupError> {
    let temp = TempDir::with_prefix("litprism-inspect-")?;
    unpack_verified(archive_path, temp.path())
}

fn validate_new_target(target: &Path, current_root: Option<&Path>) -> Result<PathBuf, BackupError> {
    if !target.is_absolute() {
        return Err(BackupError::Validation(
            "请填写父目录已存在的新目录绝对路径。".into(),
        ));
    }
    let Some(parent) = target.parent() else {
        return Err(BackupError::Validation(
            "请填写父目录已存在的新目录绝对路径。".into(),
        ));
    };
    if !parent.is_dir() {
        return Err(BackupError::Validation(
            "请填写父目录已存在的新目录绝对路径。".into(),
        ));
    }
    if target.exists() || is_symlink_or_reparse(target) {
        return Err(BackupError::Validation(
            "目标目录已存在；恢复只允许写入新目录。".into(),
        ));
    }
    let resolved = normalize_abs(target)?;
    if let Some(cur) = current_root {
        let cur_abs = normalize_abs(cur)?;
        if resolved.starts_with(&cur_abs) || cur_abs.starts_with(&resolved) {
            return Err(BackupError::Validation(
                "目标不能位于当前数据目录内或覆盖其上级目录。".into(),
            ));
        }
    }
    Ok(resolved)
}

pub fn restore_backup(
    archive_path: &Path,
    target: &Path,
    current_root: Option<&Path>,
    expected_hash: Option<&str>,
) -> Result<RestoreResult, BackupError> {
    let target = validate_new_target(target, current_root)?;
    let parent = target
        .parent()
        .ok_or_else(|| BackupError::Validation("目标目录缺少父目录。".into()))?;
    let temp = TempDir::with_prefix_in(".litprism-restore-", parent)?;
    let stage = temp.path().join("data");
    fs::create_dir(&stage)?;

    let manifest = unpack_verified(archive_path, &stage)?;
    let content_hash = manifest
        .get("content_hash")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(exp) = expected_hash {
        if content_hash != exp {
            return Err(BackupError::Validation(
                "备份在预检后已变化，请重新预检。".into(),
            ));
        }
    }

    let settings_raw = fs::read_to_string(stage.join("settings.json"))?;
    let mut settings: JsonValue = serde_json::from_str(&settings_raw)
        .map_err(|_| BackupError::Validation("设置文件格式无效。".into()))?;
    let target_str = clean_path_string(&target);
    if let Some(app) = settings.get_mut("app").and_then(JsonValue::as_object_mut) {
        app.insert("data_dir".to_string(), json!(target_str));
    }
    fs::write(stage.join("restored-config.yaml"), canonical_json(&settings)?)?;
    fs::write(
        stage.join(MARKER),
        canonical_json(&json!({
            "content_hash": content_hash,
            "credentials_excluded": true,
        }))?,
    )?;

    if target.exists() {
        return Err(BackupError::Validation("目标目录已被创建，请换一个新目录。".into()));
    }
    fs::rename(&stage, &target)?;

    Ok(RestoreResult {
        data_dir: target_str.clone(),
        content_hash,
        config_path: clean_path_string(&target.join("restored-config.yaml")),
        requires_restart: true,
        note: "恢复已完成，原目录未修改；密钥未迁移，需要重新配置。".to_string(),
    })
}

pub fn migrate_data(
    kb: &KnowledgeBase,
    cfg: &Config,
    target: &Path,
    include_originals: bool,
) -> Result<RestoreResult, BackupError> {
    let target = validate_new_target(target, Some(&cfg.data_path()))?;
    let temp = TempDir::with_prefix("litprism-migrate-")?;
    let archive = temp.path().join("snapshot.zip");
    create_backup(kb, cfg, &archive, include_originals)?;
    restore_backup(&archive, &target, Some(&cfg.data_path()), None)
}

fn atomic_write_bytes(path: &Path, content: &[u8]) -> Result<(), BackupError> {
    let parent = path
        .parent()
        .ok_or_else(|| BackupError::Validation("配置文件路径缺少父目录。".into()))?;
    let tmp = parent.join(format!(".litprism-switch-{}.tmp", uuid::Uuid::new_v4().simple()));
    let res = (|| -> Result<(), BackupError> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(content)?;
        f.sync_all()?;
        drop(f);
        // Atomic replace on Windows via rename retry (or remove+rename fallback if target locked briefly)
        for attempt in 0..4 {
            match fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(_) if attempt < 3 => std::thread::sleep(Duration::from_millis(20 << attempt)),
                Err(e) => {
                    // On Windows std::fs::rename overwrites existing files via MoveFileExW(REPLACE_EXISTING).
                    return Err(BackupError::Io(e));
                }
            }
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Schedule switching the user config pointer to a verified restored directory (takes effect on restart).
pub fn activate_directory(cfg: &Config, target: &Path) -> Result<ActivationSwitch, BackupError> {
    if std::env::var("LITPRISM_DATA_DIR")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        return Err(BackupError::Validation(
            "数据目录由 LITPRISM_DATA_DIR 覆盖，请先调整该环境变量再切换。".into(),
        ));
    }
    let Some(ref cfg_path) = cfg.config_path else {
        return Err(BackupError::Validation(
            "没有可写的用户配置文件，不能保存切换；可用恢复目录中的配置启动。".into(),
        ));
    };
    if cfg_path.file_name().and_then(|s| s.to_str()) == Some("config.example.yaml") {
        return Err(BackupError::Validation(
            "没有可写的用户配置文件，不能保存切换；可用恢复目录中的配置启动。".into(),
        ));
    }
    let target_abs = normalize_abs(target)?;
    if !target_abs.join(MARKER).is_file() {
        return Err(BackupError::Validation("目标不是已校验的恢复目录。".into()));
    }
    let manifest_raw = fs::read_to_string(target_abs.join("manifest.json"))
        .map_err(|_| BackupError::Validation("恢复目录缺少清单文件。".into()))?;
    let manifest: JsonValue = serde_json::from_str(&manifest_raw)
        .map_err(|_| BackupError::Validation("恢复目录清单格式无效。".into()))?;
    let include_originals = manifest
        .get("content")
        .and_then(|c| c.get("include_originals"))
        .and_then(JsonValue::as_bool)
        .ok_or_else(|| BackupError::Validation("恢复目录清单无效。".into()))?;
    let actual = logical_content(&target_abs, include_originals)?;
    let actual_hash = sha256_bytes(&canonical_json(&actual)?);
    if manifest.get("content") != Some(&actual)
        || manifest.get("content_hash").and_then(JsonValue::as_str) != Some(actual_hash.as_str())
    {
        return Err(BackupError::Validation(
            "恢复目录在预检后发生变化，请重新恢复后再切换。".into(),
        ));
    }

    let cfg_abs = normalize_abs(cfg_path)?;
    let previous = fs::read(&cfg_abs)?;
    let settings_raw = fs::read_to_string(target_abs.join("settings.json"))?;
    let mut raw: JsonValue = serde_json::from_str(&settings_raw)
        .map_err(|_| BackupError::Validation("恢复目录设置格式无效。".into()))?;
    let target_str = clean_path_string(&target_abs);
    if let Some(app) = raw.get_mut("app").and_then(JsonValue::as_object_mut) {
        app.insert("data_dir".to_string(), json!(target_str));
    }
    if let Some(exp) = raw.get_mut("export").and_then(JsonValue::as_object_mut) {
        exp.insert("notes_dir".to_string(), json!("notes"));
    }
    let _ = parse_config_from_settings_json(&raw)?;
    let yaml_bytes = serde_yaml::to_string(&raw)
        .map_err(|e| BackupError::Validation(e.to_string()))?
        .into_bytes();
    atomic_write_bytes(&cfg_abs, &yaml_bytes)?;

    Ok(ActivationSwitch {
        previous,
        expected_sha256: sha256_bytes(&yaml_bytes),
        config_path: cfg_abs,
        data_dir: target_str,
    })
}

pub fn cancel_activation(switch: &ActivationSwitch) -> Result<(), BackupError> {
    if sha256_file(&switch.config_path)? != switch.expected_sha256 {
        return Err(BackupError::Validation(
            "配置已被其他操作修改，不能覆盖；请手工核对数据目录。".into(),
        ));
    }
    atomic_write_bytes(&switch.config_path, &switch.previous)
}

/// Boundary #8: restored directories without migrated keys must never silently fall back to `mock`.
pub fn require_restored_credentials(cfg: &Config) -> Result<(), BackupError> {
    if cfg.data_path().join(MARKER).is_file() {
        let prov = cfg.llm.provider.to_ascii_lowercase();
        if prov == "mock" || (cfg.llm.api_key.is_empty() && prov != "ollama") {
            return Err(BackupError::Validation(
                "此目录由备份恢复，密钥未迁移。请重新配置提供商密钥并选择模型；不会自动使用 mock。"
                    .into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Roots;

    fn make_source_env() -> (TempDir, Config, KnowledgeBase) {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path().join("source");
        fs::create_dir_all(&data_dir).unwrap();
        let mut cfg = Config::default();
        cfg.app.data_dir = clean_path_string(&data_dir);
        cfg.roots = Some(Roots {
            bundle_root: tmp.path().to_path_buf(),
            app_root: tmp.path().to_path_buf(),
        });
        let cfg_path = tmp.path().join("config.yaml");
        fs::write(&cfg_path, serde_yaml::to_string(&portable_config(&cfg)).unwrap()).unwrap();
        cfg.config_path = Some(cfg_path);
        cfg.ensure_dirs().unwrap();
        let kb = KnowledgeBase::open(&cfg, None).unwrap();

        fs::write(cfg.notes_path().join("note.md"), "saved note").unwrap();
        fs::write(data_dir.join("secrets.json"), "SECRET_MUST_NOT_TRANSFER").unwrap();
        fs::write(data_dir.join(".secrets.key"), "MASTER_KEY_MUST_NOT_TRANSFER").unwrap();
        fs::create_dir_all(data_dir.join("papers")).unwrap();
        fs::write(data_dir.join("papers").join("a.pdf"), b"%PDF-1.4 sample").unwrap();
        cfg.llm.api_key = "FAKE_KEY_MUST_NOT_TRANSFER".to_string();
        (tmp, cfg, kb)
    }

    #[test]
    fn test_online_snapshot_and_readonly_verify() {
        let tmp = TempDir::new().unwrap();
        let src_path = tmp.path().join("litprism.db");
        let snap_path = tmp.path().join("snapshot.db");

        let con = Connection::open(&src_path).unwrap();
        schema::init_schema(&con).unwrap();
        snapshot_database(&con, &snap_path).unwrap();

        let report = verify_database_readonly(&snap_path).unwrap();
        assert_eq!(report.schema_version, SCHEMA_VERSION);
        assert!(!report.schema_hash.is_empty());
        assert!(report.tables.contains_key("papers"));
        assert!(report.tables.contains_key("attachments"));
    }

    #[test]
    fn test_readonly_verify_rejects_old_schema_without_migrating() {
        let tmp = TempDir::new().unwrap();
        let old_path = tmp.path().join("old.db");
        {
            let con = Connection::open(&old_path).unwrap();
            con.execute_batch("CREATE TABLE papers(id TEXT PRIMARY KEY); PRAGMA user_version=15;")
                .unwrap();
        }
        let err = verify_database_readonly(&old_path).unwrap_err();
        assert!(err.to_string().contains("v15"));
        let con = Connection::open(&old_path).unwrap();
        let ver: i64 = con.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(ver, 15);
    }

    #[test]
    fn test_full_backup_inspect_restore_migrate_activate_and_cancel() {
        let (tmp, cfg, kb) = make_source_env();
        let archive = tmp.path().join("backup.zip");
        let m1 = create_backup(&kb, &cfg, &archive, true).unwrap();
        assert_eq!(m1["format"], FORMAT);
        assert_eq!(m1["content"]["secrets_included"], false);

        // Secrets must never appear in archive
        let inspected = inspect_backup(&archive).unwrap();
        assert_eq!(inspected["content_hash"], m1["content_hash"]);
        let files_obj = inspected["files"].as_object().unwrap();
        assert!(!files_obj.keys().any(|k| k.contains("secrets")));
        assert!(files_obj.contains_key("papers/a.pdf"));

        // Restore to new directory
        let restored_dir = tmp.path().join("restored");
        let res = restore_backup(
            &archive,
            &restored_dir,
            Some(&cfg.data_path()),
            m1["content_hash"].as_str(),
        )
        .unwrap();
        assert!(restored_dir.join(MARKER).is_file());
        assert!(restored_dir.join("papers/a.pdf").is_file());

        // Restored directory refuses mock fallback
        let mut restored_cfg = Config::default();
        restored_cfg.app.data_dir = res.data_dir.clone();
        assert!(require_restored_credentials(&restored_cfg).is_err());

        // Activate & cancel round-trip preserves exact previous config bytes
        let prev_bytes = fs::read(cfg.config_path.as_ref().unwrap()).unwrap();
        let switch = activate_directory(&cfg, &restored_dir).unwrap();
        let active_txt = fs::read_to_string(cfg.config_path.as_ref().unwrap()).unwrap();
        assert!(active_txt.contains("restored"));
        cancel_activation(&switch).unwrap();
        assert_eq!(fs::read(cfg.config_path.as_ref().unwrap()).unwrap(), prev_bytes);

        // Tampering after restore blocks activation
        fs::write(restored_dir.join("notes/note.md"), "tampered").unwrap();
        assert!(activate_directory(&cfg, &restored_dir).is_err());

        // Migrate to another new directory
        let migrated_dir = tmp.path().join("migrated");
        let mig = migrate_data(&kb, &cfg, &migrated_dir, true).unwrap();
        assert!(PathBuf::from(&mig.data_dir).join("litprism.db").is_file());
    }

    #[test]
    fn test_unsafe_archive_entries_rejected() {
        for bad in [
            "../escape",
            "/abs/file",
            "C:/escape",
            "notes/../../escape",
            "notes\\escape",
            "notes/CON.txt",
            "notes/trailing.",
            "secrets.json",
            "notes/.secrets.key",
            "unknown/file.txt",
        ] {
            assert!(
                validate_archive_entry(bad, false, None).is_err(),
                "expected rejection for {bad}"
            );
        }
        assert!(validate_archive_entry("notes/link", false, Some(0o120777)).is_err());
        assert!(validate_archive_entry("notes/ok.md", false, Some(0o100644)).is_ok());
    }
}
