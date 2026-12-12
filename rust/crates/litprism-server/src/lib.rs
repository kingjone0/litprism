pub mod backup_routes;
pub mod routes;

use axum::{
    body::Body,
    extract::State,
    http::{header, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Json, Router,
};
use backup_routes::BackupCoordinator;
use litprism_core::{Config, KnowledgeBase, Roots};
use serde_json::json;
use std::{
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    sync::{Arc, RwLock},
};

pub use litprism_core::browser_port_allowed;

pub fn bind_loopback(port: u16) -> std::io::Result<TcpListener> {
    let mut rejected = Vec::new();
    for _ in 0..16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        if port != 0 || browser_port_allowed(listener.local_addr()?.port()) {
            return Ok(listener);
        }
        rejected.push(listener);
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AddrNotAvailable,
        "未能分配浏览器可访问的本地端口",
    ))
}

#[derive(Clone)]
pub struct ServerState {
    pub kb: Arc<KnowledgeBase>,
    pub cfg: Arc<RwLock<Config>>,
    pub roots: Roots,
    pub static_dir: PathBuf,
    pub token: Option<String>,
    pub on_ready_signal: Option<Arc<dyn Fn() + Send + Sync>>,
    pub backup: Arc<BackupCoordinator>,
}

async fn token_guard(
    State(state): State<ServerState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path == "/api/ping" || path == "/api/status" {
        if let Some(cb) = &state.on_ready_signal {
            cb();
        }
    }
    if let Some(expected) = state.token.as_deref().filter(|t| !t.is_empty()) {
        if path.starts_with("/api") && path != "/api/ping" {
            let provided = req
                .headers()
                .get("x-litprism-token")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if provided != expected {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": "无效的访问令牌" })),
                )
                    .into_response();
            }
        }
    }
    next.run(req).await
}

pub fn content_type_for(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub fn build_router(state: ServerState) -> Router {
    routes::router(state.clone())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            backup_routes::data_switch_guard,
        ))
        .layer(middleware::from_fn_with_state(state, token_guard))
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    state: ServerState,
) -> std::io::Result<()> {
    axum::serve(listener, build_router(state)).await
}

pub fn generate_token() -> String {
    litprism_core::db::random_token_hex()
}

pub fn attachment_response(bytes: Vec<u8>, filename: &str) -> Response {
    let safe_name = filename.replace('"', "_");
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{safe_name}\""),
        )
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;
    use tempfile::TempDir;
    use tower::ServiceExt;

    #[test]
    fn automatic_ports_exclude_browser_restricted_services() {
        for port in [0, 80, 2049, 6000, 6667, 10080] {
            assert!(!browser_port_allowed(port));
        }
        for port in [5999, 6001, 8765, 9433, 49152] {
            assert!(browser_port_allowed(port));
        }
        let listener = bind_loopback(0).unwrap();
        assert!(browser_port_allowed(listener.local_addr().unwrap().port()));
    }

    fn make_app() -> (TempDir, Router, String) {
        let tmp = TempDir::new().unwrap();
        let static_dir = tmp.path().join("static");
        std::fs::create_dir_all(&static_dir).unwrap();
        std::fs::write(static_dir.join("index.html"), "<html>ok</html>").unwrap();
        std::fs::create_dir_all(tmp.path().join("config")).unwrap();
        let cfg_path = tmp.path().join("config/config.yaml");
        std::fs::write(&cfg_path, "app:\n  name: Test\n  data_dir: ./data\n").unwrap();

        let roots = Roots {
            bundle_root: tmp.path().to_path_buf(),
            app_root: tmp.path().to_path_buf(),
        };
        let cfg = litprism_core::load_config(Some(&cfg_path), Some(roots.clone())).unwrap();
        let kb = KnowledgeBase::open(&cfg, None).unwrap();
        let token = generate_token();
        let state = ServerState {
            kb: Arc::new(kb),
            cfg: Arc::new(RwLock::new(cfg)),
            roots,
            static_dir,
            token: Some(token.clone()),
            on_ready_signal: None,
            backup: Arc::new(BackupCoordinator::new()),
        };
        (tmp, build_router(state), token)
    }

    #[tokio::test]
    async fn test_token_guard_and_config_rejections() {
        let (_tmp, app, token) = make_app();

        // /api/ping is exempt
        let resp = app
            .clone()
            .oneshot(Request::builder().uri("/api/ping").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // /api/status without token -> 401
        let resp = app
            .clone()
            .oneshot(Request::builder().uri("/api/status").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // /api/status with token -> 200
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/status")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Path traversal rejected
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/static/..%2Fconfig%2Fconfig.yaml")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(resp.status() == StatusCode::FORBIDDEN || resp.status() == StatusCode::NOT_FOUND);

        // PATCH /api/config rejects api_key, data_dir, and manual max_tokens
        for bad_body in [
            r#"{"llm":{"api_key":"sk-nope"}}"#,
            r#"{"app":{"data_dir":"D:/elsewhere"}}"#,
            r#"{"llm":{"max_tokens":9999}}"#,
            r#"{"context":{"output_reserve_tokens":1024}}"#,
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::PATCH)
                        .uri("/api/config")
                        .header("Content-Type", "application/json")
                        .header("X-LitPrism-Token", &token)
                        .body(Body::from(bad_body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "body={bad_body}");
        }
    }

    #[tokio::test]
    async fn test_backup_export_inspect_restore_activate_409_and_cancel() {
        let (tmp, app, token) = make_app();
        let cfg_path = tmp.path().join("config/config.yaml");
        let cfg_before = std::fs::read(&cfg_path).unwrap();

        // 1) Export zip via HTTP
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/backups/export")
                    .header("Content-Type", "application/json")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::from(r#"{"include_originals":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let zip_bytes = axum::body::to_bytes(resp.into_body(), 10 * 1024 * 1024)
            .await
            .unwrap();
        assert!(zip_bytes.starts_with(b"PK"));

        // 2) Non-bool include_originals rejected 400
        let bad_exp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/backups/export")
                    .header("Content-Type", "application/json")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::from(r#"{"include_originals":"yes"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_exp.status(), StatusCode::BAD_REQUEST);

        // 3) Upload zip to /api/backups/inspect via multipart/form-data
        let boundary = "----LitPrismRustTestBoundary";
        let mut mp = Vec::new();
        mp.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"backup.zip\"\r\nContent-Type: application/zip\r\n\r\n"
            )
            .as_bytes(),
        );
        mp.extend_from_slice(&zip_bytes);
        mp.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let inspect_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/backups/inspect")
                    .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
                    .header("X-LitPrism-Token", &token)
                    .body(Body::from(mp))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(inspect_resp.status(), StatusCode::OK);
        let inspect_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(inspect_resp.into_body(), 2 * 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        let preview_token = inspect_json["token"].as_str().unwrap().to_string();

        // 4) Restore to new target dir
        let target = tmp.path().join("api-restored");
        let restore_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/backups/restore")
                    .header("Content-Type", "application/json")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::from(
                        serde_json::to_string(&json!({
                            "token": preview_token,
                            "target": target.to_string_lossy(),
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(restore_resp.status(), StatusCode::OK);

        // 5) Activate -> blocks mutations with 409 while reads remain 200
        let act_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/backups/activate")
                    .header("Content-Type", "application/json")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::from(
                        serde_json::to_string(&json!({ "target": target.to_string_lossy() }))
                            .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(act_resp.status(), StatusCode::OK);

        let blocked = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/conversations")
                    .header("Content-Type", "application/json")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::from(r#"{"title":"blocked"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(blocked.status(), StatusCode::CONFLICT);

        let read_ok = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/papers")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(read_ok.status(), StatusCode::OK);

        // 6) Cancel switch -> restores original config bytes and unblocks mutations
        let cancel_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/backups/cancel-switch")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cancel_resp.status(), StatusCode::OK);
        assert_eq!(std::fs::read(&cfg_path).unwrap(), cfg_before);

        let unblocked = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/conversations")
                    .header("Content-Type", "application/json")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::from(r#"{"title":"allowed"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unblocked.status(), StatusCode::OK);

        // 7) Discard unknown preview token is idempotent 200
        let del_resp = app
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/api/backups/previews/nonexistent")
                    .header("X-LitPrism-Token", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::OK);
    }
}
