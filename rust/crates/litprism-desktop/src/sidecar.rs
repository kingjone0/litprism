//! Python sidecar lifecycle manager (Route B: Tauri 2 + PyInstaller onedir).
//!
//! Features:
//! - Locates `onedir` sidecar (`sidecar/litprism-sidecar.exe`) first, falling back to `onefile`.
//! - Attaches the spawned process to a Windows Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
//!   so even a hard crash or Task Manager termination leaves ZERO orphan sidecar processes or ports.
//! - Parses `LITPRISM_READY {"port":...,"token":...,"pid":...}` from stdout and drains remaining
//!   stdout/stderr cleanly so pipes never block.
//! - Ordered graceful/forced shutdown kills `real_pid` before `launcher_pid` (compatible with both
//!   `onedir` single-process and legacy `onefile` two-process sidecars).

use litprism_core::{browser_port_allowed, Roots};
use serde::Deserialize;
use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const HANDSHAKE_PREFIX: &str = "LITPRISM_READY ";
const DATABASE_BUSY: &str = "论文库正在使用中。请先退出旧版 Electron、其他文献棱镜窗口或占用该库的工具，再重新启动。";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Deserialize)]
pub struct SidecarHandshake {
    pub port: u16,
    pub token: String,
    #[serde(default)]
    pub pid: Option<u32>,
}

fn parse_handshake(payload: &str) -> Result<SidecarHandshake, String> {
    let info: SidecarHandshake =
        serde_json::from_str(payload.trim()).map_err(|_| "后台服务握手格式错误".to_string())?;
    if info.port == 0 || info.token.trim().is_empty() || info.pid == Some(0) {
        return Err("后台服务握手参数无效".to_string());
    }
    Ok(info)
}

fn ping(port: u16, timeout: Duration) -> std::io::Result<bool> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut socket = TcpStream::connect_timeout(&address, timeout)?;
    socket.set_write_timeout(Some(timeout))?;
    socket.set_read_timeout(Some(timeout))?;
    write!(
        socket,
        "GET /api/ping HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )?;
    let mut response = Vec::new();
    socket.take(4096).read_to_end(&mut response)?;
    Ok(response.starts_with(b"HTTP/1.1 200 ") || response.starts_with(b"HTTP/1.0 200 "))
}

fn wait_for_service(child: &mut Child, port: u16, deadline: Instant) -> Result<(), String> {
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().map_err(|err| err.to_string())? {
            return Err(format!("后台服务在就绪前退出（{status}）"));
        }
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(500));
        if ping(port, timeout).unwrap_or(false) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("后台服务已握手，但未能及时响应 /api/ping".to_string())
}

#[cfg(windows)]
struct JobObjectGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for JobObjectGuard {}

#[cfg(windows)]
impl JobObjectGuard {
    fn create_kill_on_close() -> Option<Self> {
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                windows_sys::Win32::Foundation::CloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
    }

    fn assign_child(&self, child: &Child) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        unsafe {
            let _ = AssignProcessToJobObject(self.handle, child.as_raw_handle() as _);
        }
    }
}

#[cfg(windows)]
impl Drop for JobObjectGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

struct RunningSidecar {
    child: Option<Child>,
    launcher_pid: Option<u32>,
    real_pid: Option<u32>,
    #[cfg(windows)]
    _job: Option<JobObjectGuard>,
}

#[derive(Clone, Default)]
pub struct SidecarManager {
    inner: Arc<Mutex<Option<RunningSidecar>>>,
}

impl SidecarManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spawn_and_handshake(
        &self,
        exe_path: &Path,
        stderr_log_path: &Path,
    ) -> Result<(SidecarHandshake, u64), String> {
        let started = Instant::now();
        let deadline = started + STARTUP_TIMEOUT;
        for _ in 0..3 {
            let info = self.start_once(exe_path, stderr_log_path, deadline)?;
            if browser_port_allowed(info.port) {
                return Ok((info, started.elapsed().as_millis() as u64));
            }
            self.shutdown();
        }
        Err("后台服务连续分配到浏览器限制的端口，请重新启动。".to_string())
    }

    fn start_once(
        &self,
        exe_path: &Path,
        stderr_log_path: &Path,
        deadline: Instant,
    ) -> Result<SidecarHandshake, String> {
        let is_batch = exe_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"))
            .unwrap_or(false);

        let mut cmd = if cfg!(windows) && is_batch {
            let mut c = Command::new("cmd.exe");
            c.args(["/d", "/s", "/c"]);
            c.arg(exe_path);
            c.args(["--port", "0"]);
            c
        } else {
            let mut c = Command::new(exe_path);
            c.args(["--port", "0"]);
            c
        };

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动后台服务失败（{}）：{e}", exe_path.display()))?;
        let launcher_pid = Some(child.id());

        #[cfg(windows)]
        let job = {
            let j = JobObjectGuard::create_kill_on_close();
            if let Some(ref guard) = j {
                guard.assign_child(&child);
            }
            j
        };

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "无法接管 sidecar stdout 管道".to_string())?;
        let stderr = child.stderr.take();

        // Drain stderr asynchronously into log file so the child never blocks on a full pipe.
        let stderr_tail = Arc::new(Mutex::new(Vec::<String>::new()));
        if let Some(err_pipe) = stderr {
            let log_file = stderr_log_path.to_path_buf();
            let tail_ref = stderr_tail.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(err_pipe);
                for line in reader.lines().map_while(Result::ok) {
                    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_file)
                    {
                        let _ = writeln!(f, "{line}");
                    }
                    if let Ok(mut buf) = tail_ref.lock() {
                        buf.push(line);
                        if buf.len() > 20 {
                            buf.remove(0);
                        }
                    }
                }
            });
        }

        // Read stdout until LITPRISM_READY line arrives, then keep draining stdout in background.
        let (tx, rx) = std::sync::mpsc::channel::<Result<SidecarHandshake, String>>();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            let mut sent = false;
            for line in reader.lines().map_while(Result::ok) {
                if !sent {
                    if line == "LITPRISM_DATABASE_BUSY" {
                        let _ = tx.send(Err(DATABASE_BUSY.to_owned()));
                        return;
                    }
                    if let Some(payload) = line.strip_prefix(HANDSHAKE_PREFIX) {
                        let _ = tx.send(parse_handshake(payload));
                        sent = true;
                    }
                }
            }
            if !sent {
                let _ = tx.send(Err("后台服务在输出握手信息前退出".to_string()));
            }
        });

        let wait_res = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| format!("后台服务启动超时（{}s）", STARTUP_TIMEOUT.as_secs()))
            .and_then(|result| result)
            .and_then(|info| {
                wait_for_service(&mut child, info.port, deadline)?;
                Ok(info)
            });
        match wait_res {
            Ok(info) => {
                let mut g = self.inner.lock().unwrap();
                *g = Some(RunningSidecar {
                    child: Some(child),
                    launcher_pid,
                    real_pid: info.pid,
                    #[cfg(windows)]
                    _job: job,
                });
                Ok(info)
            }
            Err(msg) => {
                let _ = child.kill();
                let _ = child.wait();
                let tail = stderr_tail
                    .lock()
                    .ok()
                    .map(|b| b.join("\n"))
                    .unwrap_or_default();
                Err(startup_message(msg, &tail))
            }
        }
    }

    pub fn shutdown(&self) {
        let running = {
            let mut g = self.inner.lock().unwrap();
            g.take()
        };
        let Some(mut r) = running else {
            return;
        };

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // Ordered kill: real_pid first (if distinct), then launcher_pid.
            let mut pids = Vec::new();
            if let Some(rp) = r.real_pid {
                pids.push(rp);
            }
            if let Some(lp) = r.launcher_pid {
                if !pids.contains(&lp) {
                    pids.push(lp);
                }
            }
            for pid in pids {
                let _ = Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
            }
        }

        if let Some(mut child) = r.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Dropping `r` closes the Windows Job Object handle (KILL_ON_JOB_CLOSE guarantee).
    }
}

/// Locate Python sidecar binary, preferring `onedir` over legacy `onefile`.
pub fn locate_sidecar(resource_dir: Option<&Path>, roots: &Roots) -> Result<PathBuf, String> {
    let exe_name = if cfg!(windows) {
        "litprism-sidecar.exe"
    } else {
        "litprism-sidecar"
    };

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(env_path) = std::env::var("LITPRISM_SIDECAR") {
        if !env_path.trim().is_empty() {
            candidates.push(PathBuf::from(env_path.trim()));
        }
    }
    if let Some(res_dir) = resource_dir {
        candidates.push(res_dir.join("sidecar").join(exe_name));
        candidates.push(res_dir.join(exe_name));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join("sidecar").join(exe_name));
            candidates.push(exe_dir.join("resources").join("sidecar").join(exe_name));
        }
    }
    // Dev tree candidates (`onedir` preferred over `onefile`)
    candidates.push(
        roots
            .bundle_root
            .join("packaging")
            .join("dist")
            .join("litprism-sidecar")
            .join(exe_name),
    );
    candidates.push(
        roots
            .bundle_root
            .join("packaging")
            .join("dist")
            .join(exe_name),
    );

    for cand in &candidates {
        if cand.is_file() {
            return Ok(cand.clone());
        }
    }

    let tried = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!(
        "找不到后台服务 {exe_name}。请先运行 `python packaging/build.py --onedir`，或用环境变量 LITPRISM_SIDECAR 指定。\n已尝试：\n{tried}"
    ))
}

fn startup_message(message: String, tail: &str) -> String {
    // The busy marker already identifies the cause. Frozen Python can echo
    // the same text as Unicode escapes on stderr; keep it in the log only.
    if message == DATABASE_BUSY || tail.trim().is_empty() || tail.trim() == message {
        message
    } else {
        format!("{message}\n\n最近错误日志：\n{tail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_marker_supersedes_escaped_stderr_only_for_database_contention() {
        assert_eq!(startup_message(DATABASE_BUSY.into(), r"\u8bba\u6587"), DATABASE_BUSY);
        assert!(startup_message("启动失败".into(), "detail").contains("detail"));
    }

    #[test]
    fn handshake_errors_omit_credentials() {
        for invalid in [
            r#"{"port":0,"token":"sensitive"}"#,
            r#"{"port":8765,"token":" "}"#,
            r#"{"token":"sensitive","port":"#,
        ] {
            let error = parse_handshake(invalid).err().expect("invalid handshake");
            assert!(!error.contains("sensitive"));
        }
    }

    #[test]
    fn readiness_requires_successful_ping() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for status in ["503 Unavailable", "200 OK"] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut headers = BufReader::new(&socket).lines();
                assert_eq!(headers.next().unwrap().unwrap(), "GET /api/ping HTTP/1.1");
                for header in headers {
                    if header.unwrap().is_empty() {
                        break;
                    }
                }
                write!(socket, "HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n").unwrap();
            }
        });
        assert!(!ping(port, Duration::from_secs(2)).unwrap());
        assert!(ping(port, Duration::from_secs(2)).unwrap());
        server.join().unwrap();
    }

    #[test]
    fn test_locate_sidecar_prefers_onedir() {
        let dir = std::env::temp_dir().join(format!("litprism-loc-{}", std::process::id()));
        let onedir = dir.join("packaging/dist/litprism-sidecar");
        let _ = std::fs::create_dir_all(&onedir);
        let onedir_exe = onedir.join("litprism-sidecar.exe");
        let onefile_exe = dir.join("packaging/dist/litprism-sidecar.exe");
        std::fs::write(&onedir_exe, b"onedir").unwrap();
        std::fs::write(&onefile_exe, b"onefile").unwrap();

        let roots = Roots {
            bundle_root: dir.clone(),
            app_root: dir.clone(),
        };
        let prev = std::env::var("LITPRISM_SIDECAR").ok();
        std::env::remove_var("LITPRISM_SIDECAR");
        let found = locate_sidecar(None, &roots).unwrap();
        if let Some(p) = prev {
            std::env::set_var("LITPRISM_SIDECAR", p);
        }
        assert_eq!(found, onedir_exe);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
