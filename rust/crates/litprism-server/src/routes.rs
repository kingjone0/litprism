use crate::{attachment_response, content_type_for, ServerState};
use axum::{
    body::Body,
    extract::{Path as AxumPath, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, patch, post},
    Json, Router,
};
use litprism_core::{config::patch_config, load_config, KbError, SecretStore};
use serde::Deserialize;
use serde_json::{json, Value as JsonValue};
use std::fs;

fn kb_err(err: KbError) -> Response {
    let (status, msg) = match err {
        KbError::NotFound(m) => (StatusCode::NOT_FOUND, m),
        KbError::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
        KbError::Conflict(m) => (StatusCode::CONFLICT, m),
        other => (StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    };
    (status, Json(json!({ "detail": msg }))).into_response()
}

pub fn router(state: ServerState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/favicon.ico", get(favicon))
        .route("/static/{*path}", get(static_asset))
        .route("/api/ping", get(ping))
        .route("/api/status", get(status))
        .route("/api/config", patch(update_config))
        // Papers & materials
        .route("/api/papers", get(papers_page))
        .route("/api/papers/catalog", get(papers_catalog))
        .route(
            "/api/paper/{paper_id}",
            get(paper_detail).patch(patch_paper).delete(delete_paper),
        )
        .route("/api/paper/{paper_id}/text", get(paper_text))
        .route("/api/paper/{paper_id}/materials", get(paper_materials))
        .route(
            "/api/paper/{paper_id}/attachments/{attachment_id}",
            get(paper_attachment),
        )
        .route("/api/paper/{paper_id}/reading", get(paper_reading))
        .route("/api/paper/{paper_id}/analysis-runs", get(paper_analysis_runs))
        .route("/api/paper/{paper_id}/semantic", get(paper_semantic_stub))
        .route("/api/paper/{paper_id}/quality", get(paper_quality_stub))
        // Annotations (v16)
        .route(
            "/api/paper/{paper_id}/annotations",
            get(paper_annotations).post(create_annotation),
        )
        .route(
            "/api/paper/{paper_id}/annotations/export",
            get(export_annotations),
        )
        .route("/api/annotations", get(all_annotations))
        .route(
            "/api/annotations/{annotation_id}",
            patch(update_annotation).delete(delete_annotation),
        )
        // Collections & Trash
        .route("/api/collections", get(list_collections).post(create_collection))
        .route(
            "/api/collections/{cid}",
            patch(update_collection).delete(delete_collection),
        )
        .route("/api/trash", get(list_trash))
        .route("/api/trash/{pid}/restore", post(restore_paper))
        // Conversations
        .route(
            "/api/conversations",
            get(list_conversations).post(create_conversation),
        )
        .route("/api/conversations/{conv_id}", delete(delete_conversation))
        .route(
            "/api/conversations/{conv_id}/messages",
            get(conversation_messages),
        )
        // Read views for remaining panels
        .route("/api/skills", get(list_skills))
        .route("/api/deliverables", get(list_deliverables))
        .route("/api/memories", get(list_memories))
        .route("/api/whitelist", get(list_whitelist))
        .route("/api/providers", get(list_providers))
        .route("/api/models", get(list_models))
        .route("/api/candidates", get(list_candidates))
        .route("/api/evidence", get(list_evidence))
        .route("/api/relations", get(list_relations))
        .route("/api/graph", get(list_graph))
        .route("/api/concepts", get(list_concepts))
        .route("/api/backups/status", get(backup_status))
        .with_state(state)
}

async fn favicon() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn index(State(state): State<ServerState>) -> Response {
    let idx = state.static_dir.join("index.html");
    match fs::read_to_string(&idx) {
        Ok(html) => Html(html).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("无法读取 index.html ({}): {e}", idx.display()),
        )
            .into_response(),
    }
}

async fn static_asset(
    State(state): State<ServerState>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    if rel.contains("..") || rel.starts_with('/') || rel.starts_with('\\') {
        return StatusCode::FORBIDDEN.into_response();
    }
    let candidate = state.static_dir.join(&rel);
    let Ok(base) = fs::canonicalize(&state.static_dir) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(resolved) = fs::canonicalize(&candidate) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !resolved.starts_with(&base) || !resolved.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    match fs::read(&resolved) {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type_for(&resolved))
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn ping(State(state): State<ServerState>) -> Json<JsonValue> {
    let name = state.cfg.read().unwrap().app.name.clone();
    Json(json!({ "pong": true, "app": name }))
}

async fn status(State(state): State<ServerState>) -> Response {
    let stats = match state.kb.stats() {
        Ok(s) => s,
        Err(e) => return kb_err(e),
    };
    let schema_version = state.kb.schema_version().unwrap_or(0);
    let cfg = state.cfg.read().unwrap().clone();
    let config_path = cfg
        .config_path
        .as_ref()
        .and_then(|p| fs::canonicalize(p).ok().or_else(|| Some(p.clone())))
        .map(|p| p.to_string_lossy().to_string());
    let llm = json!({
        "provider": cfg.llm.provider,
        "model": cfg.llm.effective_model(),
        "base_url": cfg.llm.effective_base_url(),
        "is_mock": cfg.llm.provider == "mock",
        "configured": cfg.llm.provider == "ollama" || cfg.llm.provider == "mock" || !cfg.llm.api_key.is_empty(),
    });
    let window = json!({
        "window_tokens": cfg.context.window_tokens,
        "output_reserve_tokens": cfg.context.output_reserve_tokens,
        "available_tokens": cfg.context.window_tokens - cfg.context.output_reserve_tokens,
        "source": "config",
    });

    Json(json!({
        "app": cfg.app.name,
        "stats": stats,
        "llm": llm,
        "sources": cfg.sources.enabled_sources(),
        "window": window,
        "config": cfg.to_public_json(),
        "config_path": config_path,
        "schema_version": schema_version,
        "backend": "rust",
    }))
    .into_response()
}

async fn update_config(
    State(state): State<ServerState>,
    Json(req): Json<JsonValue>,
) -> Response {
    let llm_has_output_quota = req
        .get("llm")
        .and_then(|v| v.as_object())
        .map(|m| {
            m.contains_key("max_tokens")
                || m.contains_key("review_max_tokens")
                || m.contains_key("cross_review_max_tokens")
        })
        .unwrap_or(false);
    let ctx_has_output_reserve = req
        .get("context")
        .and_then(|v| v.as_object())
        .map(|m| m.contains_key("output_reserve_tokens"))
        .unwrap_or(false);
    if llm_has_output_quota || ctx_has_output_reserve {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "detail": "任务输出额度已改为自动分配；请在模型目录维护上下文窗口与模型最大输出能力。" })),
        )
            .into_response();
    }
    if req
        .get("app")
        .and_then(|v| v.as_object())
        .map(|m| m.contains_key("data_dir"))
        .unwrap_or(false)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "detail": "请使用备份恢复中的目录切换；运行中不能直接修改数据目录。" })),
        )
            .into_response();
    }

    let cfg_path = state.cfg.read().unwrap().config_path.clone();
    let Some(path) = cfg_path else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "detail": "当前使用内置默认配置，没有可写入的配置文件。" })),
        )
            .into_response();
    };

    if let Err(e) = patch_config(&path, &req, &state.roots) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "detail": e.to_string() }))).into_response();
    }

    if let Ok(fresh) = load_config(Some(&path), Some(state.roots.clone())) {
        *state.cfg.write().unwrap() = fresh;
    }

    let cfg = state.cfg.read().unwrap();
    Json(json!({
        "ok": true,
        "config": cfg.to_public_json(),
        "warnings": cfg.config_warnings,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct PapersQuery {
    status_filter: Option<String>,
    q: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
    collection_id: Option<String>,
}

async fn papers_page(
    State(state): State<ServerState>,
    Query(q): Query<PapersQuery>,
) -> Response {
    let limit = q.limit.unwrap_or(300).clamp(1, 2000);
    let offset = q.offset.unwrap_or(0).max(0);
    match state.kb.paper_page(
        q.status_filter.as_deref(),
        q.q.as_deref(),
        q.collection_id.as_deref(),
        limit,
        offset,
    ) {
        Ok(page) => Json(page).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn papers_catalog(State(state): State<ServerState>) -> Response {
    match state.kb.paper_catalog() {
        Ok(items) => {
            let count = items.len();
            Json(json!({ "items": items, "count": count })).into_response()
        }
        Err(e) => kb_err(e),
    }
}

#[derive(Deserialize)]
struct PaperDetailQuery {
    version_id: Option<String>,
}

async fn paper_detail(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
    Query(q): Query<PaperDetailQuery>,
) -> Response {
    match state.kb.paper_detail(&paper_id, q.version_id.as_deref()) {
        Ok(d) => Json(d).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn patch_paper(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
    Json(req): Json<JsonValue>,
) -> Response {
    if let Some(obj) = req.as_object() {
        if obj.contains_key("collection_id") {
            let cid = obj.get("collection_id").and_then(|v| v.as_str());
            return match state.kb.set_paper_collection(&paper_id, cid) {
                Ok(()) => Json(json!({ "ok": true })).into_response(),
                Err(e) => kb_err(e),
            };
        }
    }
    let title = req
        .get("display_title")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match state.kb.rename_paper(&paper_id, title) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn delete_paper(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
) -> Response {
    match state.kb.soft_delete_paper(&paper_id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => kb_err(e),
    }
}

#[derive(Deserialize)]
struct MaterialQuery {
    material_id: Option<String>,
}

async fn paper_text(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
    Query(q): Query<MaterialQuery>,
) -> Response {
    match state.kb.paper_text(&paper_id, q.material_id.as_deref()) {
        Ok(d) => Json(d).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn paper_materials(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
) -> Response {
    match state.kb.paper_materials(&paper_id) {
        Ok(d) => Json(d).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn paper_attachment(
    State(state): State<ServerState>,
    AxumPath((paper_id, attachment_id)): AxumPath<(String, String)>,
) -> Response {
    let (sha, orig_name) = match state.kb.get_attachment(&paper_id, &attachment_id) {
        Ok(v) => v,
        Err(e) => return kb_err(e),
    };
    if sha.len() < 4 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return (StatusCode::NOT_FOUND, Json(json!({ "detail": "原件文件缺失。" }))).into_response();
    }
    let att_dir = state.cfg.read().unwrap().attachments_path();
    let blob_path = att_dir.join(&sha[..2]).join(&sha);
    match fs::read(&blob_path) {
        Ok(bytes) => {
            let name = orig_name.unwrap_or_else(|| sha.clone());
            attachment_response(bytes, &name)
        }
        Err(_) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "detail": "原件文件缺失。" })),
        )
            .into_response(),
    }
}

async fn paper_reading(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
) -> Response {
    match state.kb.paper_reading(&paper_id) {
        Ok(d) => Json(d).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn paper_analysis_runs(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
) -> Response {
    match state.kb.list_analysis_runs(&paper_id) {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn paper_semantic_stub(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
) -> Response {
    match state.kb.paper_detail(&paper_id, None) {
        Ok(_) => Json(json!({
            "analysis_hash": null,
            "claims": [],
            "reviews": [],
            "manual_claims": [],
            "status": "phase1_readonly",
        }))
        .into_response(),
        Err(e) => kb_err(e),
    }
}

async fn paper_quality_stub(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
) -> Response {
    match state.kb.paper_detail(&paper_id, None) {
        Ok(_) => Json(json!({
            "machine_claims": 0,
            "manual_claims": 0,
            "confirmed": 0,
            "rejected": 0,
            "recall": null,
        }))
        .into_response(),
        Err(e) => kb_err(e),
    }
}

// ---- Annotations ----
async fn paper_annotations(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
) -> Response {
    match state.kb.list_annotations_for(&paper_id) {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

#[derive(Deserialize)]
struct AllAnnotationsQuery {
    paper_id: Option<String>,
    limit: Option<i64>,
}

async fn all_annotations(
    State(state): State<ServerState>,
    Query(q): Query<AllAnnotationsQuery>,
) -> Response {
    match state
        .kb
        .list_annotations_all(q.paper_id.as_deref(), q.limit.unwrap_or(200))
    {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn create_annotation(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
    Json(body): Json<JsonValue>,
) -> Response {
    let quote = body.get("quote").and_then(|v| v.as_str()).unwrap_or("");
    let note = body.get("note").and_then(|v| v.as_str()).unwrap_or("");
    let chunk_id = body.get("chunk_id").and_then(|v| v.as_str());
    let material_id = body.get("material_id").and_then(|v| v.as_str());
    let page = body.get("page").and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
    });
    match state
        .kb
        .add_annotation(&paper_id, quote, note, chunk_id, page, material_id)
    {
        Ok(item) => Json(item).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn update_annotation(
    State(state): State<ServerState>,
    AxumPath(annotation_id): AxumPath<String>,
    Json(body): Json<JsonValue>,
) -> Response {
    let note = body.get("note").and_then(|v| v.as_str()).unwrap_or("");
    match state.kb.update_annotation(&annotation_id, note) {
        Ok(item) => Json(item).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn delete_annotation(
    State(state): State<ServerState>,
    AxumPath(annotation_id): AxumPath<String>,
) -> Response {
    match state.kb.delete_annotation(&annotation_id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => kb_err(e),
    }
}

#[derive(Deserialize)]
struct ExportQuery {
    format: Option<String>,
}

async fn export_annotations(
    State(state): State<ServerState>,
    AxumPath(paper_id): AxumPath<String>,
    Query(q): Query<ExportQuery>,
) -> Response {
    let fmt = q.format.as_deref().unwrap_or("md");
    match state.kb.export_annotations(&paper_id, fmt) {
        Ok((pid, body, media, ext)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, format!("{media}; charset=utf-8"))
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"annotations-{pid}.{ext}\""),
            )
            .body(Body::from(body.into_bytes()))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(e) => kb_err(e),
    }
}

// ---- Collections & Trash ----
async fn list_collections(State(state): State<ServerState>) -> Response {
    match state.kb.list_collections() {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn create_collection(
    State(state): State<ServerState>,
    Json(req): Json<JsonValue>,
) -> Response {
    let name = req.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let parent = req.get("parent_id").and_then(|v| v.as_str());
    let sort_order = req.get("sort_order").and_then(|v| v.as_i64()).unwrap_or(0);
    match state.kb.create_collection(name, parent, sort_order) {
        Ok(id) => Json(json!({ "id": id })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn update_collection(
    State(state): State<ServerState>,
    AxumPath(cid): AxumPath<String>,
    Json(req): Json<JsonValue>,
) -> Response {
    let Some(obj) = req.as_object() else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "detail": "请求体须为对象" }))).into_response();
    };
    let name = obj.get("name").map(|v| v.as_str().unwrap_or(""));
    let sort_order = obj.get("sort_order").and_then(|v| v.as_i64());
    let parent_id = if obj.contains_key("parent_id") {
        Some(obj.get("parent_id").and_then(|v| v.as_str()))
    } else {
        None
    };
    match state.kb.update_collection(&cid, name, sort_order, parent_id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn delete_collection(
    State(state): State<ServerState>,
    AxumPath(cid): AxumPath<String>,
) -> Response {
    match state.kb.delete_collection(&cid) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn list_trash(State(state): State<ServerState>) -> Response {
    match state.kb.list_trash() {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn restore_paper(
    State(state): State<ServerState>,
    AxumPath(pid): AxumPath<String>,
) -> Response {
    match state.kb.restore_paper(&pid) {
        Ok(ok) => Json(json!({ "ok": ok })).into_response(),
        Err(e) => kb_err(e),
    }
}

// ---- Conversations ----
#[derive(Deserialize)]
struct ConvQuery {
    limit: Option<i64>,
    q: Option<String>,
    offset: Option<i64>,
}

async fn list_conversations(
    State(state): State<ServerState>,
    Query(q): Query<ConvQuery>,
) -> Response {
    let limit = q.limit.unwrap_or(100).clamp(1, 2000);
    let offset = q.offset.unwrap_or(0).max(0);
    match state
        .kb
        .list_conversations(limit, q.q.as_deref().unwrap_or(""), offset)
    {
        Ok(d) => Json(d).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn create_conversation(
    State(state): State<ServerState>,
    Json(req): Json<JsonValue>,
) -> Response {
    let title = req.get("title").and_then(|v| v.as_str()).unwrap_or("新会话");
    let scope = req.get("scope").filter(|v| !v.is_null());
    if let Some(sc) = scope {
        if !sc.is_object() {
            return (StatusCode::BAD_REQUEST, Json(json!({ "detail": "范围格式不正确。" }))).into_response();
        }
    }
    match state.kb.create_conversation(title, scope) {
        Ok(id) => Json(json!({ "id": id })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn delete_conversation(
    State(state): State<ServerState>,
    AxumPath(conv_id): AxumPath<String>,
) -> Response {
    match state.kb.delete_conversation(&conv_id) {
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({ "detail": "会话不存在" }))).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn conversation_messages(
    State(state): State<ServerState>,
    AxumPath(conv_id): AxumPath<String>,
) -> Response {
    match state.kb.conversation_messages(&conv_id) {
        Ok(d) => Json(d).into_response(),
        Err(e) => kb_err(e),
    }
}

// ---- Remaining Read Endpoints ----
async fn list_skills() -> Json<JsonValue> {
    Json(json!({ "items": [], "errors": [] }))
}

async fn list_deliverables(State(state): State<ServerState>) -> Response {
    match state.kb.list_table_simple(
        "SELECT * FROM deliverables WHERE deleted_at IS NULL ORDER BY updated_at DESC, rowid DESC",
    ) {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn list_memories(State(state): State<ServerState>) -> Response {
    match state.kb.list_table_simple(
        "SELECT * FROM memories WHERE deleted_at IS NULL ORDER BY pinned DESC, priority ASC, updated_at DESC",
    ) {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn list_whitelist(State(state): State<ServerState>) -> Response {
    match state
        .kb
        .list_table_simple("SELECT * FROM whitelist ORDER BY confirmed_at DESC, rowid DESC")
    {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn list_providers(State(state): State<ServerState>) -> Response {
    let data_dir = state.cfg.read().unwrap().data_path();
    let secrets = SecretStore::open(&data_dir).ok();
    let (providers, _models) = match state.kb.list_providers_and_models() {
        Ok(v) => v,
        Err(e) => return kb_err(e),
    };
    let (active_pid, active_model) = state.kb.active_provider_meta().unwrap_or((None, None));
    let items: Vec<JsonValue> = providers
        .into_iter()
        .map(|mut p| {
            if let Some(obj) = p.as_object_mut() {
                let key_ref = obj
                    .get("api_key_ref")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let masked = secrets
                    .as_ref()
                    .map(|s| s.mask(key_ref.as_deref()))
                    .unwrap_or_else(|| "未配置".to_string());
                obj.insert("api_key_masked".to_string(), json!(masked));
                obj.insert(
                    "has_key".to_string(),
                    json!(secrets.as_ref().map(|s| s.has(key_ref.as_deref())).unwrap_or(false)),
                );
            }
            p
        })
        .collect();

    Json(json!({
        "items": items,
        "presets": [],
        "protocols": [
            { "key": "openai", "label": "OpenAI Chat Completions" },
            { "key": "anthropic", "label": "Anthropic Messages" }
        ],
        "active": { "provider_id": active_pid, "model": active_model },
        "secrets": secrets.map(|s| serde_json::to_value(s.describe()).unwrap_or(json!({}))).unwrap_or(json!({})),
    }))
    .into_response()
}

async fn list_models(State(state): State<ServerState>) -> Response {
    let (_providers, models) = match state.kb.list_providers_and_models() {
        Ok(v) => v,
        Err(e) => return kb_err(e),
    };
    let (active_pid, active_model) = state.kb.active_provider_meta().unwrap_or((None, None));
    Json(json!({
        "items": models,
        "active": { "provider_id": active_pid, "model": active_model },
    }))
    .into_response()
}

async fn list_candidates(State(state): State<ServerState>) -> Response {
    match state
        .kb
        .list_table_simple("SELECT * FROM source_candidates ORDER BY created_at DESC LIMIT 200")
    {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn list_evidence(State(state): State<ServerState>) -> Response {
    match state
        .kb
        .list_table_simple("SELECT * FROM evidence_sources ORDER BY created_at DESC LIMIT 200")
    {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn list_relations(State(state): State<ServerState>) -> Response {
    match state
        .kb
        .list_table_simple("SELECT * FROM relations ORDER BY score DESC LIMIT 200")
    {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn list_graph(State(state): State<ServerState>) -> Response {
    let nodes = state.kb.paper_catalog().unwrap_or_default();
    let edges = state
        .kb
        .list_table_simple("SELECT * FROM relations ORDER BY score DESC LIMIT 500")
        .unwrap_or_default();
    Json(json!({ "nodes": nodes, "edges": edges })).into_response()
}

#[derive(Deserialize)]
struct ConceptsQuery {
    paper: Option<String>,
    term: Option<String>,
    limit: Option<i64>,
}

async fn list_concepts(
    State(state): State<ServerState>,
    Query(q): Query<ConceptsQuery>,
) -> Response {
    match state
        .kb
        .list_concepts(q.paper.as_deref(), q.term.as_deref(), q.limit.unwrap_or(200))
    {
        Ok(items) => Json(json!({ "items": items })).into_response(),
        Err(e) => kb_err(e),
    }
}

async fn backup_status(State(state): State<ServerState>) -> Json<JsonValue> {
    let data_dir = state
        .kb
        .db_path()
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    Json(json!({
        "data_dir": data_dir,
        "pending_directory": null,
        "requires_restart": false,
        "credentials_note": "密钥不随备份迁移，恢复后请重新配置。",
    }))
}
