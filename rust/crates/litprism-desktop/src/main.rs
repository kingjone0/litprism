//! 文献棱镜 LitPrism · Rust + Tauri 2 桌面外壳（Phase 1）
//!
//! 架构特性：
//! - 同进程内嵌 `axum` 服务监听 `127.0.0.1:0`，彻底消除 PyInstaller sidecar 解包延迟与孤儿进程；
//! - 默认开启硬件 GPU 加速；提供两层兜底：
//!   1. 显式参数 `--disable-gpu` 或环境变量 `LITPRISM_DISABLE_GPU=1`；
//!   2. 启动看门狗 `gpu-boot-pending.flag`：仅由单实例胜出的主进程在 `setup()` 中写入，
//!      前端完成首次 API 通信或页面加载后立即清除；若上次开 GPU 启动未完成首屏（疑似崩溃），
//!      本次启动自动注入软件渲染参数并记录日志；
//! - 单实例锁：`--quit` 或重复启动不会打开 SQLite、不会起后台服务、也不会误写哨兵文件。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use litprism_core::{load_config, KnowledgeBase, Roots};
use litprism_server::{backup_routes::BackupCoordinator, generate_token, serve, ServerState};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

const SAFE_GPU_ARGS: &str =
    "--disable-gpu --disable-gpu-compositing --disable-gpu-sandbox";

fn log_line(path: &Path, msg: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{ts}] {msg}");
    }
    eprintln!("[litprism-desktop:{ts}] {msg}");
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GpuPolicy {
    HardwareDefault,
    ForcedSoftware(&'static str),
    WatchdogAutoFallback,
}

fn decide_gpu_policy(args: &[String], sentinel: &Path) -> GpuPolicy {
    if args.iter().any(|a| a == "--disable-gpu") {
        return GpuPolicy::ForcedSoftware("cli --disable-gpu");
    }
    if let Ok(val) = std::env::var("LITPRISM_DISABLE_GPU") {
        let v = val.trim().to_ascii_lowercase();
        if v == "1" || v == "true" {
            return GpuPolicy::ForcedSoftware("env LITPRISM_DISABLE_GPU=1");
        }
        if v == "0" || v == "false" {
            let _ = fs::remove_file(sentinel);
            return GpuPolicy::HardwareDefault;
        }
    }
    if args.iter().any(|a| a == "--enable-gpu") {
        let _ = fs::remove_file(sentinel);
        return GpuPolicy::HardwareDefault;
    }
    if sentinel.is_file() {
        return GpuPolicy::WatchdogAutoFallback;
    }
    GpuPolicy::HardwareDefault
}

fn main() {
    let cli_args: Vec<String> = std::env::args().collect();
    let is_quit_cmd = cli_args.iter().any(|a| a == "--quit");
    let log_path = std::env::var("LITPRISM_SHELL_LOG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("litprism-rust-shell.log"));

    let roots = Roots::detect();
    // Read-only GPU policy probe BEFORE Tauri init (never writes sentinel here so secondary
    // single-instance processes or `--quit` never clobber primary state).
    let cfg_probe = if is_quit_cmd {
        None
    } else {
        Some(load_config(None, Some(roots.clone())).expect("加载 LitPrism 配置失败"))
    };
    let sentinel = cfg_probe
        .as_ref()
        .map(|c| c.data_path().join("gpu-boot-pending.flag"))
        .unwrap_or_else(|| roots.app_root.join("data").join("gpu-boot-pending.flag"));

    let gpu_policy = if is_quit_cmd {
        GpuPolicy::HardwareDefault
    } else {
        decide_gpu_policy(&cli_args, &sentinel)
    };
    let browser_args: Option<&'static str> = match &gpu_policy {
        GpuPolicy::HardwareDefault => None,
        GpuPolicy::ForcedSoftware(_) | GpuPolicy::WatchdogAutoFallback => {
            std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", SAFE_GPU_ARGS);
            Some(SAFE_GPU_ARGS)
        }
    };

    let setup_log = log_path.clone();
    let setup_roots = roots.clone();
    let setup_policy = gpu_policy.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if argv.iter().any(|a| a == "--quit") {
                app.exit(0);
                return;
            }
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .setup(move |app| {
            // If `--quit` was invoked when no primary instance was running, exit quietly.
            if is_quit_cmd {
                app.handle().exit(0);
                return Ok(());
            }

            let cfg = cfg_probe.expect("config loaded for primary instance");
            let data_dir = cfg.data_path();
            if matches!(setup_policy, GpuPolicy::HardwareDefault) {
                let _ = fs::write(&sentinel, format!("pid={}", std::process::id()));
            }

            log_line(
                &setup_log,
                &format!(
                    "boot pid={} gpu_policy={:?} app_root={} data_dir={}",
                    std::process::id(),
                    setup_policy,
                    setup_roots.app_root.display(),
                    data_dir.display()
                ),
            );

            let kb = KnowledgeBase::open(&cfg, None).expect("初始化 SQLite 知识库失败");
            let static_dir = std::env::var_os("LITPRISM_STATIC_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| setup_roots.static_dir())
                .expect("找不到静态前端资源目录 src/litprism/web/static");

            let token = generate_token();
            let std_listener = TcpListener::bind("127.0.0.1:0").expect("绑定 127.0.0.1:0 失败");
            let port = std_listener.local_addr().unwrap().port();
            std_listener.set_nonblocking(true).unwrap();

            let sentinel_cleared = Arc::new(AtomicBool::new(false));
            let sentinel_path_cb = sentinel.clone();
            let log_path_cb = setup_log.clone();
            let cleared_flag_cb = sentinel_cleared.clone();
            let on_ready = Arc::new(move || {
                if !cleared_flag_cb.swap(true, Ordering::SeqCst) {
                    let _ = fs::remove_file(&sentinel_path_cb);
                    log_line(
                        &log_path_cb,
                        "first frontend API call observed; GPU boot sentinel cleared",
                    );
                }
            });

            let state = ServerState {
                kb: Arc::new(kb),
                cfg: Arc::new(RwLock::new(cfg)),
                roots: setup_roots,
                static_dir,
                token: Some(token.clone()),
                on_ready_signal: Some(on_ready),
                backup: Arc::new(BackupCoordinator::new()),
            };

            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .worker_threads(2)
                    .build()
                    .expect("Tokio runtime init failed");
                rt.block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(std_listener)
                        .expect("TcpListener::from_std failed");
                    let _ = ready_tx.send(());
                    if let Err(e) = serve(listener, state).await {
                        eprintln!("axum serve error: {e}");
                    }
                });
            });
            let _ = ready_rx.recv_timeout(Duration::from_secs(5));
            log_line(
                &setup_log,
                &format!("in-process axum ready at http://127.0.0.1:{port}"),
            );

            let target_url = format!("http://127.0.0.1:{port}/#t={token}");
            let parsed: tauri::Url = target_url.parse()?;
            let load_log = setup_log.clone();
            let load_sentinel = sentinel.clone();
            let load_cleared = sentinel_cleared.clone();

            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(parsed))
                .title("文献棱镜 LitPrism")
                .inner_size(1360.0, 880.0)
                .min_inner_size(960.0, 640.0)
                .center()
                .on_page_load(move |_win, payload| {
                    log_line(&load_log, &format!("on_page_load: {:?}", payload.event()));
                    if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
                        && !load_cleared.swap(true, Ordering::SeqCst)
                    {
                        let _ = fs::remove_file(&load_sentinel);
                    }
                });

            if let Some(args_str) = browser_args {
                builder = builder.additional_browser_args(args_str);
            }

            let _win = builder.build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running LitPrism desktop");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gpu_policy_default_forced_and_watchdog() {
        let dir = std::env::temp_dir().join(format!("litprism-gpu-policy-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let sentinel = dir.join("gpu-boot-pending.flag");
        let _ = fs::remove_file(&sentinel);

        assert_eq!(
            decide_gpu_policy(&["litprism".into()], &sentinel),
            GpuPolicy::HardwareDefault
        );

        assert!(matches!(
            decide_gpu_policy(&["litprism".into(), "--disable-gpu".into()], &sentinel),
            GpuPolicy::ForcedSoftware(_)
        ));

        fs::write(&sentinel, "pid=1").unwrap();
        assert_eq!(
            decide_gpu_policy(&["litprism".into()], &sentinel),
            GpuPolicy::WatchdogAutoFallback
        );

        assert_eq!(
            decide_gpu_policy(&["litprism".into(), "--enable-gpu".into()], &sentinel),
            GpuPolicy::HardwareDefault
        );
        assert!(!sentinel.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
