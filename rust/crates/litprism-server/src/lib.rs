pub mod routes;

use axum::{
    body::Body,
    extract::State,
    http::{header, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Json, Router,
};
use litprism_core::{Config, KnowledgeBase, Roots};
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};

#[derive(Clone)]
pub struct ServerState {
    pub kb: Arc<KnowledgeBase>,
    pub cfg: Arc<RwLock<Config>>,
    pub roots: Roots,
    pub static_dir: PathBuf,
    pub token: Option<String>,
    pub on_ready_signal: Option<Arc<dyn Fn() + Send + Sync>>,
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
    routes::router(state.clone()).layer(middleware::from_fn_with_state(state, token_guard))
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
}
