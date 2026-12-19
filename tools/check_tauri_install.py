"""Run the NSIS lifecycle only on a fresh GitHub-hosted Windows runner."""
from __future__ import annotations

import json
import os
import sqlite3
import subprocess
import sys
import time
import winreg
from contextlib import closing
from pathlib import Path

from check_rust_phase1_parity import ROOT, check_installed_desktop
from check_packaged_business import check_business

sys.path.insert(0, str(ROOT / "packaging"))
import release_tauri

UNINSTALL = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\LitPrism"
HOME = Path(os.environ["LOCALAPPDATA"]) / "LitPrism"
DATABASE = HOME / "data/litprism.db"
CONFIG = HOME / "config/config.yaml"


def registered_dir() -> Path | None:
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, UNINSTALL) as key:
            return Path(winreg.QueryValueEx(key, "InstallLocation")[0].strip('"'))
    except FileNotFoundError:
        return None


def check_retention(config_hash: str) -> None:
    assert release_tauri.sha256(CONFIG) == config_hash
    with closing(sqlite3.connect(DATABASE.as_uri() + "?mode=ro", uri=True)) as database:
        assert database.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        assert database.execute(
            "SELECT title FROM conversations WHERE id='ci_retention'"
        ).fetchone() == ("保留会话",)


def uninstall(directory: Path, shortcuts: list[Path]) -> None:
    assert registered_dir() == directory
    subprocess.run([str(directory / "uninstall.exe"), "/S"], check=True, timeout=90)
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        if registered_dir() is None and not any(path.exists() for path in shortcuts):
            if not any((directory / name).exists() for name in ("litprism-desktop.exe", "sidecar", "uninstall.exe")):
                return
        time.sleep(0.5)
    raise RuntimeError(f"Uninstall left application files, registration or shortcuts in {directory}")


def main() -> None:
    if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted" or os.environ.get("RUNNER_OS") != "Windows":
        raise SystemExit("Requires a GitHub-hosted Windows runner")
    if not __debug__:
        raise SystemExit("Python assertions must be enabled")
    custom = Path(os.environ["RUNNER_TEMP"]) / "中文路径 LitPrism"
    shortcuts = [
        Path(os.environ["USERPROFILE"]) / "Desktop/LitPrism.lnk",
        Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs/LitPrism.lnk",
    ]
    if registered_dir() or any(path.exists() for path in [HOME, custom, *shortcuts]):
        raise SystemExit("Expected a clean runner")
    manifest = json.loads(release_tauri.MANIFEST.read_text(encoding="utf-8"))
    setup = Path(manifest["installer"]["path"])
    assert release_tauri.sha256(setup) == manifest["installer"]["sha256"]
    print(f"Verified installer {setup.name} {manifest['installer']['sha256']}", flush=True)
    for directory in (HOME, custom):
        print(f"Installing in {directory}", flush=True)
        command = f'"{setup}" /S'
        if directory == custom:
            command += f" /D={custom}"
        subprocess.run(command, check=True, timeout=150)
        assert registered_dir() == directory, registered_dir()
        try:
            assert all(path.is_file() for path in shortcuts), shortcuts
            report = check_installed_desktop(directory, default_home=HOME)
            print(json.dumps(report, ensure_ascii=False), flush=True)
            check_business(directory)
            if directory == HOME:
                config_hash = release_tauri.sha256(CONFIG)
                with closing(sqlite3.connect(DATABASE)) as database:
                    database.execute("INSERT INTO conversations(id,title) VALUES ('ci_retention','保留会话')")
                    database.commit()
            check_retention(config_hash)
        finally:
            uninstall(directory, shortcuts)
        check_retention(config_hash)
        print("Uninstall verified: shortcuts, registration, binaries removed; database and config retained", flush=True)


if __name__ == "__main__":
    main()
