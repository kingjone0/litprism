//! 文献棱镜 LitPrism · Tauri 2 桌面外壳（路线 B：Python onedir sidecar + 可选 `--rust-backend`）
//!
//! 架构特性：
//! - 默认模式（路线 B）：拉起本地 `onedir` Python sidecar（无需每次解压 140MB `_MEI`），
//!   挂载 Windows Job Object (`KILL_ON_JOB_CLOSE`) 彻底杜绝孤儿进程，窗口同源加载
//!   `http://127.0.0.1:<port>/#t=<token>`（100% 复用既有全功能 FastAPI 与前端）；
//! - 实验构建启用 `experimental-axum` 后可通过 `--rust-backend` 运行内嵌服务；
//! - 默认开启硬件 GPU 加速；提供 `--disable-gpu` 开关与启动看门狗自动降级；
//! - 单实例锁：支持 `--quit` 优雅退出并同步回收 sidecar。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod sidecar;

use litprism_core::Roots;
#[cfg(feature = "experimental-axum")]
use litprism_core::{load_config, KnowledgeBase};
#[cfg(feature = "experimental-axum")]
use litprism_server::{
    backup_routes::BackupCoordinator, bind_loopback, generate_token, serve, ServerState,
};
use sidecar::{locate_sidecar, SidecarManager};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(feature = "experimental-axum")]
use std::{sync::RwLock, time::Duration};
use tauri::{ipc::CapabilityBuilder, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};

const SAFE_GPU_ARGS: &str = "--disable-gpu --disable-gpu-compositing --disable-gpu-sandbox";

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

fn detect_legacy_electron(
    localappdata: Option<&Path>,
    current_exe: Option<&Path>,
) -> Option<PathBuf> {
    let candidate = localappdata?
        .join("Programs")
        .join("LitPrism")
        .join("LitPrism.exe");
    if !candidate.is_file() {
        return None;
    }
    if let Some(cur) = current_exe {
        if let (Ok(a), Ok(b)) = (fs::canonicalize(&candidate), fs::canonicalize(cur)) {
            if a == b {
                return None;
            }
        }
    }
    Some(candidate)
}

fn use_rust_backend(args: &[String]) -> bool {
    if !cfg!(feature = "experimental-axum") {
        return false;
    }
    if args.iter().any(|a| a == "--rust-backend") {
        return true;
    }
    std::env::var("LITPRISM_BACKEND")
        .map(|v| v.trim().eq_ignore_ascii_case("rust"))
        .unwrap_or(false)
}

fn open_external_url(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("cmd.exe")
            .args(["/d", "/s", "/c", "start", "", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

fn url_encode_simple(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn startup_error_script(message: &str) -> String {
    let text = serde_json::Value::String(message.into());
    format!(r#"(() => {{
        if (location.href !== 'about:blank') return;
        const render = () => {{
            document.body.style.cssText = 'padding:32px;color:#242832;font:16px/1.7 system-ui;white-space:pre-wrap;overflow-wrap:anywhere';
            const heading = document.createElement('h2');
            heading.textContent = '文献棱镜未能启动';
            document.body.replaceChildren(heading, document.createTextNode({text}));
            document.title = '文献棱镜未能启动';
        }};
        if (document.body) render();
        else document.addEventListener('DOMContentLoaded', render, {{once:true}});
    }})()"#)
}

fn main() {
    let cli_args: Vec<String> = std::env::args().collect();
    let is_quit_cmd = cli_args.iter().any(|a| a == "--quit");
    let rust_mode = use_rust_backend(&cli_args);
    let log_path = std::env::var("LITPRISM_SHELL_LOG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("litprism-tauri-shell.log"));
    let sidecar_err_log = log_path.with_file_name("litprism-sidecar-stderr.log");

    let roots = Roots::detect();
    let sentinel = roots.app_root.join("data").join("gpu-boot-pending.flag");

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

    let sidecar_mgr = SidecarManager::new();
    let sidecar_for_setup = sidecar_mgr.clone();
    let setup_log = log_path.clone();
    let setup_roots = roots.clone();
    let setup_policy = gpu_policy.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if argv.iter().any(|a| a == "--quit") {
                app.state::<SidecarManager>().shutdown();
                app.exit(0);
                return;
            }
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .manage(sidecar_mgr)
        .setup(move |app| {
            if is_quit_cmd {
                app.handle().exit(0);
                return Ok(());
            }

            if let Some(parent) = sentinel.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if matches!(setup_policy, GpuPolicy::HardwareDefault) {
                let _ = fs::write(&sentinel, format!("pid={}", std::process::id()));
            }

            log_line(
                &setup_log,
                &format!(
                    "boot pid={} backend={} gpu_policy={:?} app_root={}",
                    std::process::id(),
                    if rust_mode { "rust" } else { "python-sidecar" },
                    setup_policy,
                    setup_roots.app_root.display()
                ),
            );

            let sentinel_cleared = Arc::new(AtomicBool::new(false));

            let mut startup_error = None;
            let (target_url, allowed_port): (String, Option<u16>) = match rust_mode {
                #[cfg(feature = "experimental-axum")]
                true => {
                    let cfg = load_config(None, Some(setup_roots.clone()))
                        .map_err(|e| format!("加载 LitPrism 配置失败：{e}"))?;
                    let kb = KnowledgeBase::open(&cfg, None)
                        .map_err(|e| format!("初始化 SQLite 知识库失败：{e}"))?;
                    let static_dir = std::env::var_os("LITPRISM_STATIC_DIR")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                        .or_else(|| setup_roots.static_dir())
                        .ok_or("找不到静态前端资源目录 src/litprism/web/static")?;

                    let token = generate_token();
                    let std_listener = bind_loopback(0)?;
                    let port = std_listener.local_addr()?.port();
                    std_listener.set_nonblocking(true)?;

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
                        roots: setup_roots.clone(),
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
                            let _ = serve(listener, state).await;
                        });
                    });
                    let _ = ready_rx.recv_timeout(Duration::from_secs(5));
                    log_line(
                        &setup_log,
                        &format!("in-process axum ready at http://127.0.0.1:{port}"),
                    );
                    (
                        format!("http://127.0.0.1:{port}/#t={}", url_encode_simple(&token)),
                        Some(port),
                    )
                }
                _ => {
                    let res_dir = app.path().resource_dir().ok();
                    match locate_sidecar(res_dir.as_deref(), &setup_roots).and_then(|exe| {
                        log_line(&setup_log, &format!("sidecar path: {}", exe.display()));
                        sidecar_for_setup.spawn_and_handshake(&exe, &sidecar_err_log)
                    }) {
                        Ok((hs, elapsed_ms)) => {
                            log_line(
                                &setup_log,
                                &format!(
                                    "sidecar handshake ok in {}ms: port={} pid={:?}",
                                    elapsed_ms, hs.port, hs.pid
                                ),
                            );
                            let mut fragment = format!(
                                "#t={}&frameless=1&tauri_version={}",
                                url_encode_simple(&hs.token),
                                env!("CARGO_PKG_VERSION")
                            );
                            let isolated = std::env::var_os("LITPRISM_HOME")
                                .filter(|v| !v.is_empty())
                                .is_some();
                            if !isolated
                                && std::env::var_os("LITPRISM_NO_LEGACY_PROMPT").is_none()
                            {
                                let localappdata = std::env::var_os("LOCALAPPDATA")
                                    .filter(|v| !v.is_empty())
                                    .map(PathBuf::from);
                                let current_exe = std::env::current_exe().ok();
                                if let Some(legacy) = detect_legacy_electron(
                                    localappdata.as_deref(),
                                    current_exe.as_deref(),
                                ) {
                                    log_line(
                                        &setup_log,
                                        &format!(
                                            "legacy Electron installation detected: {}",
                                            legacy.display()
                                        ),
                                    );
                                    fragment.push_str("&legacy_electron=1");
                                }
                            }
                            (format!("http://127.0.0.1:{}/{}", hs.port, fragment), Some(hs.port))
                        }
                        Err(err_msg) => {
                            log_line(&setup_log, &format!("sidecar startup failed: {err_msg}"));
                            let _ = fs::remove_file(&sentinel);
                            startup_error = Some(startup_error_script(&err_msg));
                            ("about:blank".into(), None)
                        }
                    }
                }
            };

            if let Some(port) = allowed_port {
                let cap = CapabilityBuilder::new("litprism-frameless-window")
                    .local(false)
                    .remote(format!("http://127.0.0.1:{port}"))
                    .window("main")
                    .permission("core:window:allow-minimize")
                    .permission("core:window:allow-toggle-maximize")
                    .permission("core:window:allow-internal-toggle-maximize")
                    .permission("core:window:allow-close")
                    .permission("core:window:allow-start-dragging")
                    .permission("core:window:allow-is-maximized");
                app.add_capability(cap)?;
            }

            let parsed: tauri::Url = target_url.parse()?;
            let load_log = setup_log.clone();
            let load_sentinel = sentinel.clone();
            let load_cleared = sentinel_cleared.clone();

            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(parsed))
                .title("文献棱镜 LitPrism")
                .inner_size(1360.0, 880.0)
                .min_inner_size(960.0, 640.0)
                .resizable(true)
                .decorations(allowed_port.is_none())
                .shadow(true)
                .center()
                .on_navigation(move |url| {
                    let s = url.as_str();
                    if s == "about:blank" || s.starts_with("data:") {
                        return true;
                    }
                    if let Some(port) = allowed_port {
                        let is_local = url.scheme() == "http"
                            && url.host_str() == Some("127.0.0.1")
                            && url.port() == Some(port);
                        if is_local {
                            return true;
                        }
                    }
                    if url.scheme() == "http" || url.scheme() == "https" {
                        open_external_url(s);
                        return false;
                    }
                    false
                })
                .on_page_load(move |_win, payload| {
                    log_line(&load_log, &format!("on_page_load: {:?}", payload.event()));
                    if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
                        && !load_cleared.swap(true, Ordering::SeqCst)
                    {
                        let _ = fs::remove_file(&load_sentinel);
                        log_line(&load_log, "page load finished; GPU boot sentinel cleared");
                    }
                });

            if let Some(args_str) = browser_args {
                builder = builder.additional_browser_args(args_str);
            }

            if let Some(script) = &startup_error {
                builder = builder.initialization_script(script);
            }
            let win = builder.build()?;
            if let Some(script) = startup_error {
                // WebView2 can reuse its initial blank document without navigation.
                win.eval(&script)?;
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building LitPrism desktop");

    app.run(|handle, event| {
        if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit) {
            handle.state::<SidecarManager>().shutdown();
        }
    });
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

    #[test]
    fn test_detect_legacy_electron() {
        let dir = std::env::temp_dir().join(format!("litprism-legacy-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let exe = dir.join("Programs").join("LitPrism").join("LitPrism.exe");
        assert_eq!(detect_legacy_electron(Some(&dir), None), None);
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"stub").unwrap();
        assert_eq!(detect_legacy_electron(Some(&dir), None), Some(exe.clone()));
        assert_eq!(detect_legacy_electron(Some(&dir), Some(&exe)), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
