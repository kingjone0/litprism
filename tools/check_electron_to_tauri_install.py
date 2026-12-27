"""Full Windows installer migration lifecycle: Electron v1.0.0 -> Tauri v18.

Runs ONLY on a clean GitHub-hosted Windows runner so it never touches a user's
default %LOCALAPPDATA%\\LitPrism or %LOCALAPPDATA%\\Programs\\LitPrism directory.
"""
from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import winreg
from http.server import ThreadingHTTPServer
from pathlib import Path

from check_electron_to_tauri_migration import (
    MigrationFixture,
    _build_v17_baseline,
    _verify_v18_migration,
    check_concurrent_access,
    check_study_retained,
    db_snapshot,
    sha256,
    study_fingerprints,
)
from check_rust_phase1_parity import ROOT, check_desktop_shell

sys.path.insert(0, str(ROOT / "packaging"))
import release_tauri

ELECTRON_SETUP_SHA256 = "13668216d38768528c5a0bf4a7f09fd9403a95c8fa7a44866f1aeb3157173c7f"
TAURI_UNINSTALL = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\LitPrism"
LOCALAPPDATA = Path(os.environ["LOCALAPPDATA"])
ELECTRON_DIR = LOCALAPPDATA / "Programs/LitPrism"
TAURI_HOME = LOCALAPPDATA / "LitPrism"
CONFIG = TAURI_HOME / "config/config.yaml"
ELECTRON_SHORTCUT = Path(os.environ["USERPROFILE"]) / "Desktop/LitPrism 文献棱镜.lnk"
TAURI_SHORTCUTS = [
    Path(os.environ["USERPROFILE"]) / "Desktop/LitPrism.lnk",
    Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs/LitPrism.lnk",
]


def _tauri_registered_dir() -> Path | None:
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, TAURI_UNINSTALL) as key:
            return Path(winreg.QueryValueEx(key, "InstallLocation")[0].strip('"'))
    except FileNotFoundError:
        return None


def _check_retained(config_hash: str, secrets_hash: str, study, fingerprints: dict[str, str]) -> None:
    check_study_retained(TAURI_HOME, fingerprints)
    assert sha256(CONFIG) == config_hash
    assert sha256(TAURI_HOME / "data/secrets.json") == secrets_hash
    for root in (TAURI_HOME / "data", TAURI_HOME / "restored-v17"):
        snap = db_snapshot(root / "litprism.db")
        assert snap["user_version"] == 18 and snap["integrity"] == "ok" and not snap["foreign_key_errors"], snap
        for paper in study.papers:
            assert sha256(root / "attachments" / paper.digest[:2] / paper.digest) == paper.digest


def _launch_and_read_log(exe: Path, log_path: Path) -> str:
    env = {k: v for k, v in os.environ.items() if not k.startswith("LITPRISM_")}
    env["LITPRISM_SHELL_LOG"] = str(log_path)
    if log_path.exists():
        log_path.unlink()
    proc = subprocess.Popen([str(exe)], env=env, cwd=str(TAURI_HOME))
    try:
        deadline = time.monotonic() + 30.0
        while time.monotonic() < deadline:
            if log_path.is_file():
                text = log_path.read_text(encoding="utf-8", errors="replace")
                if "page load finished" in text:
                    return text
            time.sleep(0.25)
        raise RuntimeError(f"Tauri shell did not finish loading within 30s: {log_path}")
    finally:
        subprocess.run([str(exe), "--quit"], env=env, timeout=15, check=False)
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=10)


def _uninstall_electron() -> None:
    uninstaller = ELECTRON_DIR / "Uninstall LitPrism.exe"
    assert uninstaller.is_file(), uninstaller
    subprocess.run([str(uninstaller), "/S"], check=True, timeout=120)
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        if not (ELECTRON_DIR / "LitPrism.exe").exists() and not ELECTRON_SHORTCUT.exists():
            return
        time.sleep(0.5)
    raise RuntimeError("Electron v1.0.0 uninstaller left executable or desktop shortcut")


def _uninstall_tauri() -> None:
    assert _tauri_registered_dir() == TAURI_HOME
    subprocess.run([str(TAURI_HOME / "uninstall.exe"), "/S"], check=True, timeout=90)
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        if _tauri_registered_dir() is None and not any(p.exists() for p in TAURI_SHORTCUTS):
            if not any((TAURI_HOME / name).exists() for name in ("litprism-desktop.exe", "sidecar", "uninstall.exe")):
                return
        time.sleep(0.5)
    raise RuntimeError("Tauri uninstaller left binaries, registration, or shortcuts")


def main() -> None:
    if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted" or os.environ.get("RUNNER_OS") != "Windows":
        raise SystemExit("Requires a clean GitHub-hosted Windows runner")
    if not __debug__:
        raise SystemExit("Python assertions must be enabled")
    parser = argparse.ArgumentParser()
    parser.add_argument("--electron-setup", type=Path, required=True)
    parser.add_argument("--installer", type=Path, default=None)
    parser.add_argument("--manifest", type=Path, default=release_tauri.MANIFEST)
    args = parser.parse_args()

    if _tauri_registered_dir() or any(p.exists() for p in [ELECTRON_DIR, TAURI_HOME, ELECTRON_SHORTCUT, *TAURI_SHORTCUTS]):
        raise SystemExit("Expected a clean runner with neither Electron nor Tauri installed")

    manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    setup = args.installer or Path(manifest["installer"]["path"])
    assert sha256(setup) == manifest["installer"]["sha256"]
    electron_digest = sha256(args.electron_setup)
    assert electron_digest == ELECTRON_SETUP_SHA256, f"Unexpected v1.0.0 installer: {electron_digest}"
    print(f"Verified Electron v1.0.0 installer SHA-256 {electron_digest}", flush=True)

    print(f"== 1/5 Silent install Electron v1.0.0 ({args.electron_setup.name}) ==", flush=True)
    subprocess.run([str(args.electron_setup), "/S"], check=True, timeout=180)
    electron_sidecar = ELECTRON_DIR / "resources/litprism-sidecar.exe"
    assert (ELECTRON_DIR / "LitPrism.exe").is_file() and electron_sidecar.is_file()
    assert (ELECTRON_DIR / "Uninstall LitPrism.exe").is_file()

    with ThreadingHTTPServer(("127.0.0.1", 0), MigrationFixture) as provider, tempfile.TemporaryDirectory() as tmp:
        provider.lock = threading.Lock()
        provider.auth_headers = []
        provider.release = threading.Event()
        provider.read_text = ""
        provider.generations = 0
        provider.reviews = 0
        provider.fail_next_compare_review = False
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        try:
            print("== 2/5 Build v17 baseline with installed Electron v1.0.0 ==", flush=True)
            study, turn2_run_id, v17_backup, before = _build_v17_baseline(
                electron_sidecar, TAURI_HOME, provider, allow_default_home=True
            )
            assert before["secret_backend"] == "dpapi", before

            print(f"== 3/5 Silent install Tauri candidate ({setup.name}) ==", flush=True)
            subprocess.run(f'"{setup}" /S', check=True, timeout=150)
            assert _tauri_registered_dir() == TAURI_HOME
            assert all(p.is_file() for p in TAURI_SHORTCUTS)
            check_concurrent_access(electron_sidecar, TAURI_HOME / "sidecar/litprism-sidecar.exe")
            log_path = Path(tmp) / "tauri-shell.log"
            log_with_legacy = _launch_and_read_log(TAURI_HOME / "litprism-desktop.exe", log_path)
            assert "legacy Electron installation detected" in log_with_legacy, log_with_legacy
            print("Coexistence check OK: Tauri logged legacy Electron installation", flush=True)

            print("== 4/5 Verify v17->v18 migration, DPAPI reuse & backup restore ==", flush=True)
            _v18_backup, _pre_cfg, after = _verify_v18_migration(
                TAURI_HOME / "sidecar/litprism-sidecar.exe",
                TAURI_HOME,
                provider,
                study,
                turn2_run_id,
                v17_backup,
                before,
                allow_default_home=True,
            )
            assert after["dpapi_secret_reused"] and after["legacy_study_verified"]
            fingerprints = study_fingerprints(TAURI_HOME)
            config_hash = sha256(CONFIG)
            secrets_hash = sha256(TAURI_HOME / "data/secrets.json")
            release_tauri.verify_sidecar(TAURI_HOME / "sidecar", manifest["sidecar"]["files"])
            desktop_report = {
                "shell_sha256": sha256(TAURI_HOME / "litprism-desktop.exe"),
                "sidecar_files_verified": len(manifest["sidecar"]["files"]),
                "normal": check_desktop_shell(TAURI_HOME / "litprism-desktop.exe", installed=True, default_home=TAURI_HOME),
                "forced": check_desktop_shell(TAURI_HOME / "litprism-desktop.exe", installed=True, forced=True),
            }
            print(json.dumps(desktop_report, ensure_ascii=False), flush=True)

            print("== 5/5 Uninstall Electron v1.0.0, verify Tauri + data intact, then uninstall Tauri ==", flush=True)
            _uninstall_electron()
            assert (TAURI_HOME / "litprism-desktop.exe").is_file()
            assert (TAURI_HOME / "sidecar/litprism-sidecar.exe").is_file()
            assert all(p.is_file() for p in TAURI_SHORTCUTS)
            _check_retained(config_hash, secrets_hash, study, fingerprints)
            log_after = _launch_and_read_log(TAURI_HOME / "litprism-desktop.exe", log_path)
            assert "legacy Electron installation detected" not in log_after, log_after
            print("Electron removal verified: Tauri, shortcuts, DB, DPAPI secrets & attachments intact; notice cleared", flush=True)
            _uninstall_tauri()
            _check_retained(config_hash, secrets_hash, study, fingerprints)
            print("Tauri uninstall verified: binaries/shortcuts/registration removed; migrated data retained", flush=True)
        finally:
            provider.release.set()
            provider.shutdown()


if __name__ == "__main__":
    main()
