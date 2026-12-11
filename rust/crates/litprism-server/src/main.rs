//! Standalone HTTP server entry point for testing, CLI serve, and parity checks.
//!
//! Prints `LITPRISM_READY {"port":...,"token":...,"pid":...}` to stdout when bound.

use litprism_core::{load_config, KnowledgeBase, Roots};
use litprism_server::{
    backup_routes::BackupCoordinator, build_router, generate_token, ServerState,
};
use serde_json::json;
use std::{
    net::TcpListener,
    path::PathBuf,
    sync::{Arc, RwLock},
};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut port: u16 = 0;
    let mut no_token = false;
    let mut static_override: Option<PathBuf> = None;
    let mut config_override: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--port" if i + 1 < args.len() => {
                port = args[i + 1].parse().unwrap_or(0);
                i += 2;
            }
            "--no-token" => {
                no_token = true;
                i += 1;
            }
            "--static-dir" if i + 1 < args.len() => {
                static_override = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--config" if i + 1 < args.len() => {
                config_override = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            _ => i += 1,
        }
    }

    let roots = Roots::detect();
    let cfg = load_config(config_override.as_deref(), Some(roots.clone()))
        .expect("加载配置失败");
    let kb = KnowledgeBase::open(&cfg, None).expect("初始化知识库失败");
    let static_dir = static_override
        .or_else(|| roots.static_dir())
        .expect("找不到静态前端目录 src/litprism/web/static");

    let token = if no_token {
        String::new()
    } else {
        generate_token()
    };

    let std_listener =
        TcpListener::bind(("127.0.0.1", port)).expect("绑定 127.0.0.1 端口失败");
    let bound_port = std_listener.local_addr().unwrap().port();
    std_listener.set_nonblocking(true).unwrap();

    let state = ServerState {
        kb: Arc::new(kb),
        cfg: Arc::new(RwLock::new(cfg)),
        roots,
        static_dir,
        token: if no_token { None } else { Some(token.clone()) },
        on_ready_signal: None,
        backup: Arc::new(BackupCoordinator::new()),
    };

    let router = build_router(state);
    let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();

    let handshake = json!({
        "port": bound_port,
        "token": token,
        "pid": std::process::id(),
        "backend": "rust",
    });
    println!("LITPRISM_READY {handshake}");

    axum::serve(listener, router).await.expect("HTTP 服务退出异常");
}
