"""路线 B 一键发布脚本（Tauri 2 Rust 外壳 + Python onedir sidecar → NSIS 安装包）：

    python packaging/release_tauri.py                  # onedir sidecar + 冒烟 + 同步 + Tauri NSIS + 校验
    python packaging/release_tauri.py --skip-sidecar   # 复用已有 packaging/dist/litprism-sidecar/
    python packaging/release_tauri.py --skip-smoke     # 跳过 sidecar 冒烟

构建校验：
- 冒烟验证 onedir 建库 schema 与源码一致、db_path 落在 %LOCALAPPDATA%\\LitPrism（绝不进 _internal/_MEI）；
- 安装包产出后校验时间戳与哈希，并写入 packaging/installer/tauri-release-manifest.json。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from contextlib import closing
from importlib import metadata
from pathlib import Path

PKG = Path(__file__).resolve().parent
ROOT = PKG.parent
DIST_ONEDIR = PKG / "dist" / "litprism-sidecar"
SIDECAR_EXE = DIST_ONEDIR / "litprism-sidecar.exe"
TAURI_CRATE = ROOT / "rust" / "crates" / "litprism-desktop"
TAURI_SIDECAR_STAGE = TAURI_CRATE / "sidecar"
TAURI_BUNDLE_DIR = ROOT / "rust" / "target" / "release" / "bundle" / "nsis"
INSTALLER_DIR = PKG / "installer"
MANIFEST = INSTALLER_DIR / "tauri-release-manifest.json"
NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def build_environment() -> dict:
    from packaging.utils import canonicalize_name

    lock = PKG / "requirements-tauri.txt"
    expected = {}
    for line in lock.read_text(encoding="utf-8").splitlines():
        name, version = line.split("==")
        expected[canonicalize_name(name)] = version
    installed = {canonicalize_name(dist.name): dist.version for dist in metadata.distributions()}
    mismatch = sorted(name for name, version in expected.items() if installed.get(name) != version)
    extra = sorted(installed.keys() - expected.keys() - {"pip"})
    if mismatch or extra or sys.version_info[:3] != (3, 13, 14):
        raise SystemExit(f"请使用 Python 3.13.14 独立环境安装 {lock.name}。缺失或版本不符 {mismatch}，额外包 {extra}")
    digest = hashlib.sha256(json.dumps(expected, sort_keys=True).encode()).hexdigest()
    print(f"Python {sys.version.split()[0]} · {len(expected)} packages · SHA256 {digest}", flush=True)
    return {"python": sys.version.split()[0], "packages": expected, "packages_sha256": digest,
            "rust": subprocess.check_output(["rustc", "--version"], text=True).strip(),
            "node": subprocess.check_output(["node", "--version"], text=True).strip()}


def file_hashes(root: Path) -> dict[str, str]:
    return {
        path.relative_to(root).as_posix(): sha256(path)
        for path in sorted(root.rglob("*")) if path.is_file()
    }


def verify_nsis_shell(built: Path, installed: Path) -> None:
    binary = built.read_bytes()
    marker = b"__TAURI_BUNDLE_TYPE_VAR_UNK"
    if binary.count(marker) != 1:
        raise RuntimeError("无法确认 Tauri 构建类型标记")
    expected = binary.replace(marker, b"__TAURI_BUNDLE_TYPE_VAR_NSS", 1)
    if installed.read_bytes() != expected:
        raise RuntimeError("NSIS 内的桌面程序与本次构建不符")


def verify_sidecar(root: Path, expected: dict[str, str]) -> None:
    actual = file_hashes(root)
    changed = [name for name in expected.keys() | actual.keys() if expected.get(name) != actual.get(name)]
    if changed:
        raise RuntimeError(f"后台文件缺失、多余或内容不同（{len(changed)} 项）: {sorted(changed)[:5]}")
    static = file_hashes(ROOT / "src/litprism/web/static")
    if "index.html" not in static or static != file_hashes(root / "_internal/litprism/web/static"):
        raise RuntimeError("后台静态资源与当前源码不一致")
    if actual.get("_internal/config/config.example.yaml") != sha256(ROOT / "config/config.example.yaml"):
        raise RuntimeError("后台配置样例与当前源码不一致")


def git_state() -> dict:
    def run(*args: str) -> str:
        try:
            return subprocess.run(
                ["git", *args], cwd=ROOT, capture_output=True, text=True, timeout=10
            ).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            return ""

    return {"commit": run("rev-parse", "--short", "HEAD"), "dirty": bool(run("status", "--porcelain"))}


def code_schema_version() -> int:
    sys.path.insert(0, str(ROOT / "src"))
    from litprism.schema import SCHEMA_VERSION  # noqa: PLC0415

    return int(SCHEMA_VERSION)


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _windows_system_proxy() -> str | None:
    if sys.platform != "win32":
        return None
    try:
        import winreg

        with winreg.OpenKey(
            winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"
        ) as key:
            enabled, _ = winreg.QueryValueEx(key, "ProxyEnable")
            server, _ = winreg.QueryValueEx(key, "ProxyServer")
            if enabled and server:
                s = str(server).strip()
                return s if "://" in s else f"http://{s}"
    except OSError:
        return None
    return None


def build_onedir_sidecar() -> None:
    print("== 1/4 打 onedir sidecar ==", flush=True)
    rc = subprocess.run([sys.executable, str(PKG / "build.py"), "--onedir"], cwd=str(ROOT)).returncode
    if rc != 0 or not SIDECAR_EXE.is_file():
        raise SystemExit("onedir sidecar 构建失败")


def smoke_onedir() -> dict:
    print("== 2/4 冒烟（测冷启动时间、schema 版本与可写根隔离）==", flush=True)
    want = code_schema_version()
    port = _free_port()
    home = Path(tempfile.mkdtemp(prefix="litprism-tauri-smoke-"))
    env = {key: value for key, value in os.environ.items() if not key.startswith("LITPRISM_")}
    env["LOCALAPPDATA"] = str(home)
    started = time.monotonic()
    proc = subprocess.Popen(
        [str(SIDECAR_EXE), "--port", str(port), "--no-token"],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        status = None
        for _ in range(80):
            if proc.poll() is not None:
                raise RuntimeError(f"onedir sidecar 启动即退出（code={proc.returncode}）")
            try:
                with NO_PROXY.open(f"http://127.0.0.1:{port}/api/status", timeout=2) as resp:
                    status = json.loads(resp.read().decode("utf-8"))
                break
            except (urllib.error.URLError, TimeoutError, OSError):
                time.sleep(0.15)
        if status is None:
            raise RuntimeError("onedir sidecar 12 秒内没有响应 /api/status")
        elapsed = round(time.monotonic() - started, 2)

        db_path = Path(str((status.get("stats") or {}).get("db_path") or ""))
        if not db_path.is_file():
            raise RuntimeError(f"/api/status 给的库路径不存在：{db_path}")
        resolved = db_path.resolve()
        expected_root = (home / "LitPrism").resolve()
        if expected_root not in resolved.parents:
            raise RuntimeError(f"库没有落在 LOCALAPPDATA\\LitPrism 下：{db_path}")
        if any(part.lower() in ("_internal",) or part.upper().startswith("_MEI") for part in resolved.parts):
            raise RuntimeError(f"库落进解包/只读目录：{db_path}")

        # Desktop owns the database exclusively until process exit.
        proc.terminate()
        proc.wait(timeout=10)
        with closing(sqlite3.connect(resolved.as_uri() + "?mode=ro", uri=True)) as con:
            ver = int(con.execute("PRAGMA user_version").fetchone()[0])
            has_role = any(r[1] == "section_role" for r in con.execute("PRAGMA table_info(chunks)"))
        if ver != want or not has_role:
            raise RuntimeError(f"打包件建库 v{ver}，源码 v{want}，section_role={has_role}")
        print(f"   schema v{ver}、section_role={'有' if has_role else '缺'}、冷启动 {elapsed}s", flush=True)
        return {"schema": ver, "section_role": has_role, "cold_start_seconds": elapsed}
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=10)
        shutil.rmtree(home, ignore_errors=True)


def stage_sidecar_for_tauri() -> dict[str, str]:
    print("== 3/4 同步 onedir sidecar 至 Tauri bundle 资源目录 ==", flush=True)
    if TAURI_SIDECAR_STAGE.exists():
        shutil.rmtree(TAURI_SIDECAR_STAGE)
    shutil.copytree(DIST_ONEDIR, TAURI_SIDECAR_STAGE)
    hashes = file_hashes(DIST_ONEDIR)
    verify_sidecar(TAURI_SIDECAR_STAGE, hashes)
    return hashes


def build_tauri_nsis() -> Path:
    print("== 4/4 打 Tauri 2 NSIS 安装包 ==", flush=True)
    env = dict(os.environ)
    proxy = env.get("HTTPS_PROXY") or env.get("HTTP_PROXY") or _windows_system_proxy()
    if proxy:
        env.setdefault("HTTP_PROXY", proxy)
        env.setdefault("HTTPS_PROXY", proxy)
        env.setdefault("NO_PROXY", "127.0.0.1,localhost")
        env.setdefault("CARGO_HTTP_CHECK_REVOKE", "false")
    started_ns = time.time_ns()
    rc = subprocess.run(
        ["cmd", "/c", "npx", "--yes", "@tauri-apps/cli@2.13.0", "build", "--bundles", "nsis", "--config", "tauri.bundle.json"],
        cwd=str(TAURI_CRATE),
        env=env,
    ).returncode
    if rc != 0:
        raise SystemExit("Tauri NSIS 安装包构建失败")

    setups = [path for path in TAURI_BUNDLE_DIR.glob("*-setup.exe") if path.stat().st_mtime_ns >= started_ns]
    if len(setups) != 1:
        raise SystemExit(f"本次构建应只生成一个 NSIS 安装包，实际找到 {len(setups)} 个")
    setup = setups[0]
    INSTALLER_DIR.mkdir(parents=True, exist_ok=True)
    dest = INSTALLER_DIR / setup.name
    shutil.copy2(setup, dest)
    if sha256(setup) != sha256(dest):
        raise RuntimeError("安装包复制后哈希不一致")
    return dest


def desktop_version() -> str:
    # Only the pinned packaging environment needs Python 3.11+ tomllib.
    import tomllib

    version = tomllib.loads((TAURI_CRATE / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    if json.loads((TAURI_CRATE / "tauri.conf.json").read_text(encoding="utf-8"))["version"] != version:
        raise SystemExit("Tauri 与 Cargo 版本不一致")
    return version


def main() -> int:
    parser = argparse.ArgumentParser(description="路线 B：Tauri 2 + Python onedir 一键打包与校验")
    parser.add_argument("--skip-sidecar", action="store_true", help="跳过 PyInstaller，复用现有 dist/litprism-sidecar")
    parser.add_argument("--skip-smoke", action="store_true", help="跳过 sidecar 冒烟")
    args = parser.parse_args()

    state = git_state()
    version = desktop_version()
    environment = build_environment()
    print(f"提交 {state['commit'] or '?'}{'（工作区有未提交改动）' if state['dirty'] else ''}", flush=True)

    if not args.skip_sidecar:
        build_onedir_sidecar()
    elif not SIDECAR_EXE.is_file():
        raise SystemExit(f"缺少 {SIDECAR_EXE}，请去掉 --skip-sidecar 重新构建")

    smoke = None if args.skip_smoke else smoke_onedir()
    hashes = stage_sidecar_for_tauri()
    installer = build_tauri_nsis()
    if installer.name != f"LitPrism_{version}_x64-setup.exe":
        raise SystemExit(f"安装包名称与 Tauri 版本 {version} 不符")

    manifest = {
        "route": "B (Tauri 2 + Python onedir)",
        "version": version,
        "git": state,
        "environment": environment,
        "sidecar_reused": args.skip_sidecar,
        "schema": code_schema_version(),
        "sidecar": {
            "exe": str(SIDECAR_EXE),
            "exe_sha256": sha256(SIDECAR_EXE),
            "dir_bytes": sum((DIST_ONEDIR / name).stat().st_size for name in hashes),
            "files": hashes,
        },
        "smoke": smoke,
        "installer": {
            "path": str(installer),
            "bytes": installer.stat().st_size,
            "sha256": sha256(installer),
        },
        "built_at": time.strftime("%Y-%m-%d %H:%M:%S"),
    }
    MANIFEST.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    print("\n== 路线 B 产物 ==")
    print(f"  sidecar (onedir)  {manifest['sidecar']['dir_bytes'] / 1048576:.1f} MB  ({manifest['sidecar']['exe_sha256'][:12]})")
    print(f"  NSIS 安装包       {manifest['installer']['bytes'] / 1048576:.1f} MB  {installer.name}")
    if smoke:
        print(f"  onedir 冷启动     {smoke['cold_start_seconds']}s  (schema v{smoke['schema']})")
    print(f"  清单              {MANIFEST}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
