//! N08 Backup HTTP routes and mutation-blocking `data_switch_guard` middleware.
//!
//! Mirrors `src/litprism/web/backup_routes.py`:
//! - Active DB connections stay bound to the old root until restart.
//! - Once a directory switch is scheduled (`activate`), all non-read HTTP mutations
//!   except `POST /api/backups/cancel-switch` return `409 Conflict`.

use crate::ServerState;
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path as AxumPath, State},
    http::{header, Method, Request, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use litprism_core::backup::{
    activate_directory, cancel_activation, create_backup, inspect_backup, migrate_data,
    restore_backup, ActivationSwitch, BackupError,
};
use serde_json::{json, Value as JsonValue};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

const MAX_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const PREVIEW_TTL: Duration = Duration::from_secs(3600);
const MAX_PREVIEWS: usize = 3;

#[derive(Debug)]
struct PreviewEntry {
    path: PathBuf,
    created: Instant,
    content_hash: String,
}

#[derive(Default, Debug)]
struct CoordinatorInner {
    switch: Option<ActivationSwitch>,
    mutations: usize,
    switching: bool,
    previews: HashMap<String, PreviewEntry>,
}

impl CoordinatorInner {
    fn prune(&mut self) {
        let now = Instant::now();
        let expired: Vec<String> = self
            .previews
            .iter()
            .filter(|(_, e)| now.duration_since(e.created) > PREVIEW_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        for tok in expired {
            if let Some(entry) = self.previews.remove(&tok) {
                let _ = fs::remove_file(&entry.path);
            }
        }
    }
}

#[derive(Default, Debug)]
pub struct BackupCoordinator {
    inner: Mutex<CoordinatorInner>,
}

impl BackupCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status_json(&self, state: &ServerState) -> JsonValue {
        let data_dir = state
            .kb
            .db_path()
            .parent()
            .map(|p| {
                let raw = p.to_string_lossy();
                raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
            })
            .unwrap_or_default();
        let guard = self.inner.lock().unwrap();
        let pending = guard.switch.as_ref().map(|s| s.data_dir.clone());
        let requires_restart = guard.switch.is_some();
        json!({
            "data_dir": data_dir,
            "pending_directory": pending,
            "requires_restart": requires_restart,
            "credentials_note": "密钥不随备份迁移，恢复后请重新配置。",
        })
    }
}

struct MutationCounterGuard(Arc<BackupCoordinator>);
impl Drop for MutationCounterGuard {
    fn drop(&mut self) {
        let mut g = self.0.inner.lock().unwrap();
        g.mutations = g.mutations.saturating_sub(1);
    }
}

struct SwitchingFlagGuard(Arc<BackupCoordinator>);
impl Drop for SwitchingFlagGuard {
    fn drop(&mut self) {
        let mut g = self.0.inner.lock().unwrap();
        g.switching = false;
    }
}

/// Middleware matching Python `data_switch_guard`: blocks mutating HTTP requests with 409
/// once a restart-pending directory switch is active (except `POST /api/backups/cancel-switch`).
pub async fn data_switch_guard(
    State(state): State<ServerState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let is_mutation = !matches!(
        *req.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let _counter_guard = if is_mutation {
        let path = req.uri().path();
        let mut g = state.backup.inner.lock().unwrap();
        if (g.switch.is_some() || g.switching) && path != "/api/backups/cancel-switch" {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "detail": "已安排数据目录切换，请重启或取消切换后再修改数据。" })),
            )
                .into_response();
        }
        g.mutations += 1;
        drop(g);
        Some(MutationCounterGuard(state.backup.clone()))
    } else {
        None
    };

    next.run(req).await
}

pub fn routes() -> Router<ServerState> {
    Router::new()
        .route("/api/backups/status", get(backup_status))
        .route("/api/backups/export", post(backup_export))
        .route(
            "/api/backups/inspect",
            post(backup_inspect).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/backups/restore", post(backup_restore))
        .route("/api/backups/previews/{token}", delete(discard_preview))
        .route("/api/backups/migrate", post(backup_migrate))
        .route("/api/backups/activate", post(backup_activate))
        .route("/api/backups/cancel-switch", post(backup_cancel_switch))
}

async fn backup_status(State(state): State<ServerState>) -> Json<JsonValue> {
    Json(state.backup.status_json(&state))
}

async fn backup_export(
    State(state): State<ServerState>,
    Json(req): Json<JsonValue>,
) -> Response {
    let include_originals = match req.get("include_originals") {
        None => false,
        Some(JsonValue::Bool(b)) => *b,
        Some(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "detail": "是否包含原文须为布尔值。" })),
            )
                .into_response();
        }
    };

    let kb = state.kb.clone();
    let cfg = state.cfg.read().unwrap().clone();
    let res = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, BackupError> {
        let dir = TempDir::with_prefix("litprism-download-")?;
        let zip_path = dir.path().join("litprism-backup.zip");
        create_backup(&kb, &cfg, &zip_path, include_originals)?;
        let bytes = fs::read(&zip_path)?;
        Ok(bytes)
    })
    .await;

    match res {
        Ok(Ok(bytes)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/zip")
            .header(
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"litprism-backup.zip\"",
            )
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response(),
    }
}

async fn backup_inspect(
    State(state): State<ServerState>,
    mut multipart: Multipart,
) -> Response {
    {
        let mut g = state.backup.inner.lock().unwrap();
        g.prune();
        if g.previews.len() >= MAX_PREVIEWS {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({ "detail": "待恢复备份过多，请完成恢复或一小时后重试。" })),
            )
                .into_response();
        }
    }

    let preview_dir = state.cfg.read().unwrap().cache_path().join("backup-previews");
    if let Err(e) = fs::create_dir_all(&preview_dir) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response();
    }

    let zip_path = preview_dir.join(format!("{}.zip", Uuid::new_v4().simple()));
    let mut got_file = false;
    let mut total: u64 = 0;

    let upload_res: Result<(), String> = async {
        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|e| format!("读取上传文件失败：{e}"))?
        {
            if field.name() != Some("file") {
                continue;
            }
            got_file = true;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&zip_path)
                .map_err(|e| e.to_string())?;
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|e| format!("读取上传数据块失败：{e}"))?
            {
                total = total.saturating_add(chunk.len() as u64);
                if total > MAX_UPLOAD_BYTES {
                    return Err("浏览器上传超过 2 GiB，请使用 CLI 恢复。".to_string());
                }
                out.write_all(&chunk).map_err(|e| e.to_string())?;
            }
            out.flush().map_err(|e| e.to_string())?;
            break;
        }
        if !got_file {
            return Err("未收到备份文件字段 file。".to_string());
        }
        Ok(())
    }
    .await;

    if let Err(msg) = upload_res {
        let _ = fs::remove_file(&zip_path);
        return (StatusCode::BAD_REQUEST, Json(json!({ "detail": msg }))).into_response();
    }

    let inspect_path = zip_path.clone();
    let inspected = tokio::task::spawn_blocking(move || inspect_backup(&inspect_path)).await;
    match inspected {
        Ok(Ok(manifest)) => {
            let content_hash = manifest
                .get("content_hash")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let token = Uuid::new_v4().simple().to_string();
            {
                let mut g = state.backup.inner.lock().unwrap();
                g.previews.insert(
                    token.clone(),
                    PreviewEntry {
                        path: zip_path,
                        created: Instant::now(),
                        content_hash,
                    },
                );
            }
            Json(json!({ "token": token, "manifest": manifest })).into_response()
        }
        Ok(Err(e)) => {
            let _ = fs::remove_file(&zip_path);
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "detail": e.to_string() })),
            )
                .into_response()
        }
        Err(e) => {
            let _ = fs::remove_file(&zip_path);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "detail": e.to_string() })),
            )
                .into_response()
        }
    }
}

async fn backup_restore(
    State(state): State<ServerState>,
    Json(req): Json<JsonValue>,
) -> Response {
    let token = req
        .get("token")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let target = req
        .get("target")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();

    let (archive_path, expected_hash) = {
        let mut g = state.backup.inner.lock().unwrap();
        g.prune();
        let Some(entry) = g.previews.get(&token) else {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "detail": "备份预检已失效，请重新选择文件。" })),
            )
                .into_response();
        };
        (entry.path.clone(), entry.content_hash.clone())
    };

    let current_root = state.cfg.read().unwrap().data_path();
    let run_path = archive_path.clone();
    let res = tokio::task::spawn_blocking(move || {
        restore_backup(
            &run_path,
            &PathBuf::from(target),
            Some(&current_root),
            Some(&expected_hash),
        )
    })
    .await;

    match res {
        Ok(Ok(result)) => {
            {
                let mut g = state.backup.inner.lock().unwrap();
                g.previews.remove(&token);
            }
            let _ = fs::remove_file(&archive_path);
            Json(json!(result)).into_response()
        }
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response(),
    }
}

async fn discard_preview(
    State(state): State<ServerState>,
    AxumPath(token): AxumPath<String>,
) -> Json<JsonValue> {
    let removed = {
        let mut g = state.backup.inner.lock().unwrap();
        g.previews.remove(&token)
    };
    if let Some(entry) = removed {
        let _ = fs::remove_file(&entry.path);
    }
    Json(json!({ "ok": true }))
}

async fn backup_migrate(
    State(state): State<ServerState>,
    Json(req): Json<JsonValue>,
) -> Response {
    let target = req
        .get("target")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let kb = state.kb.clone();
    let cfg = state.cfg.read().unwrap().clone();
    let res = tokio::task::spawn_blocking(move || {
        migrate_data(&kb, &cfg, &PathBuf::from(target), true)
    })
    .await;

    match res {
        Ok(Ok(result)) => Json(json!(result)).into_response(),
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response(),
    }
}

async fn backup_activate(
    State(state): State<ServerState>,
    Json(req): Json<JsonValue>,
) -> Response {
    let target = req
        .get("target")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();

    {
        let mut g = state.backup.inner.lock().unwrap();
        if g.mutations > 1 {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "detail": "仍有任务或数据操作未结束，请完成后再切换。" })),
            )
                .into_response();
        }
        g.switching = true;
    }
    let _switch_guard = SwitchingFlagGuard(state.backup.clone());

    let cfg = state.cfg.read().unwrap().clone();
    let res = tokio::task::spawn_blocking(move || activate_directory(&cfg, &PathBuf::from(target)))
        .await;

    match res {
        Ok(Ok(switch)) => {
            {
                let mut g = state.backup.inner.lock().unwrap();
                g.switch = Some(switch);
            }
            Json(state.backup.status_json(&state)).into_response()
        }
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response(),
    }
}

async fn backup_cancel_switch(State(state): State<ServerState>) -> Response {
    let mut g = state.backup.inner.lock().unwrap();
    let Some(ref switch) = g.switch else {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "detail": "没有待生效的目录切换。" })),
        )
            .into_response();
    };
    if let Err(e) = cancel_activation(switch) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "detail": e.to_string() })),
        )
            .into_response();
    }
    g.switch = None;
    drop(g);
    Json(state.backup.status_json(&state)).into_response()
}
