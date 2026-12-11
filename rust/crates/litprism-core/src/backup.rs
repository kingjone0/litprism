//! N08 Online SQLite Snapshot & Read-Only Database Integrity Verifier.
//!
//! Mirrors `src/litprism/backup.py` core safety invariants:
//! - Never opens inspection targets via `KnowledgeBase` (never migrates source/archive DBs).
//! - Uses SQLite `?mode=ro&immutable=1` read-only URI for preflight verification.
//! - Uses SQLite online `Backup` API for active database snapshots (`PRAGMA journal_mode=DELETE`).
//! - Checks schema version == v17, integrity_check, foreign_key_check, no views/triggers,
//!   exact table/column set, and material/attachment ownership consistency.

use crate::schema::{self, SCHEMA_VERSION};
use rusqlite::{backup::Backup, types::ValueRef, Connection, OpenFlags};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};
use thiserror::Error;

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
    pub tables: BTreeMap<String, TableChecksum>,
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Encode a filesystem path into a SQLite read-only immutable URI (`file:///...?mode=ro&immutable=1`).
pub fn sqlite_readonly_uri(path: &Path) -> Result<String, BackupError> {
    let abs = std::fs::canonicalize(path)?;
    let raw = abs.to_string_lossy();
    // Strip Windows verbatim prefix `\\?\`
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
    if version != SCHEMA_VERSION {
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
        "SELECT type, name FROM sqlite_master ORDER BY type, name",
    )?;
    let objects: Vec<(String, String)> = obj_stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if objects.iter().any(|(t, _)| t == "trigger" || t == "view") {
        return Err(BackupError::Validation(
            "备份含当前应用不支持的视图或触发器。".into(),
        ));
    }

    let tables: BTreeSet<String> = objects
        .iter()
        .filter(|(t, n)| t == "table" && !n.starts_with("sqlite_"))
        .map(|(_, n)| n.clone())
        .collect();
    let expected = expected_tables()?;
    let expected_names: BTreeSet<String> = expected.keys().cloned().collect();
    if tables != expected_names {
        return Err(BackupError::Validation("数据库必需表不完整或含未知表。".into()));
    }

    let mut all_to_hash = tables.clone();
    if objects.iter().any(|(_, n)| n == "sqlite_sequence") {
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
                    ValueRef::Null => serde_json::Value::Null,
                    ValueRef::Integer(n) => serde_json::json!(n),
                    ValueRef::Real(f) => serde_json::json!(f),
                    ValueRef::Text(b) => serde_json::json!(String::from_utf8_lossy(b)),
                    ValueRef::Blob(b) => {
                        let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
                        serde_json::json!({ "blob": hex })
                    }
                };
                vals.push(v);
            }
            let line = serde_json::to_string(&vals).unwrap_or_default();
            hasher.update(line.as_bytes());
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

    // Ownership checks matching Python backup.py lines 122-131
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
        tables: stats,
    })
}

/// Create a consistent SQLite snapshot using the online Backup API (never raw-copying active WAL).
pub fn snapshot_database(src: &Connection, dest_path: &Path) -> Result<(), BackupError> {
    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut dst = Connection::open(dest_path)?;
    {
        let backup = Backup::new(src, &mut dst)?;
        backup.run_to_completion(256, Duration::from_millis(10), None)?;
    }
    dst.execute_batch("PRAGMA journal_mode=DELETE;")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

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
        // Verify source DB was NOT migrated.
        let con = Connection::open(&old_path).unwrap();
        let ver: i64 = con.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(ver, 15);
    }
}
