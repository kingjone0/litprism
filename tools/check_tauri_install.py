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

from check_packaged_business import Study, backend, check_business, verify_study
from check_rust_phase1_parity import ROOT, check_installed_desktop

sys.path.insert(0, str(ROOT / "packaging"))
import release_tauri

UNINSTALL = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\LitPrism"
HOME = Path(os.environ["LOCALAPPDATA"]) / "LitPrism"
CONFIG = HOME / "config/config.yaml"


def registered_dir() -> Path | None:
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, UNINSTALL) as key:
            return Path(winreg.QueryValueEx(key, "InstallLocation")[0].strip('"'))
    except FileNotFoundError:
        return None


def check_retention(config_hash: str, study: Study) -> None:
    assert release_tauri.sha256(CONFIG) == config_hash
    for root in (HOME / "data", HOME / "restored"):
        db = root / "litprism.db"
        with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as database:
            assert database.execute("PRAGMA integrity_check").fetchone() == ("ok",)
            assert not database.execute("PRAGMA foreign_key_check").fetchall()
            assert database.execute("SELECT status FROM chat_runs WHERE id=?", (study.chat,)).fetchone() == ("completed",)
            assert database.execute("SELECT status FROM compare_runs WHERE id=?", (study.comparison,)).fetchone() == ("completed",)
            assert database.execute("SELECT status FROM evidence_sources WHERE id=?", (study.knowledge,)).fetchone() == ("manual_confirmed",)
        for paper in study.papers:
            assert release_tauri.sha256(root / "attachments" / paper.digest[:2] / paper.digest) == paper.digest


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
            if directory == HOME:
                study = check_business(directory, runner_home=HOME)
                config_hash = release_tauri.sha256(CONFIG)
                with backend(directory / 'sidecar/litprism-sidecar.exe', HOME, data=HOME / 'restored') as api:
                    assert not api('status')['sources']
                    title = 'Offline installed verification audit'
                    before = api('status')['stats']['verifications']
                    assert api('verify', {'title': title})['level'] == 'unchecked'
                    assert api('status')['stats']['verifications'] == before + 1
                db = HOME / 'restored/litprism.db'
                with closing(sqlite3.connect(db.as_uri() + '?mode=ro', uri=True)) as con:
                    assert con.execute('SELECT level FROM verify_log WHERE query=?', (title,)).fetchall() == [('unchecked',)]
                print('Exclusive desktop verification audit persisted after shutdown', flush=True)
            else:
                with backend(directory / 'sidecar/litprism-sidecar.exe', HOME, data=HOME / 'restored') as api:
                    verify_study(api, study)
                print('Reinstall reopened the original study through the saved data directory setting', flush=True)
                check_business(directory)
            check_retention(config_hash, study)
        finally:
            uninstall(directory, shortcuts)
        check_retention(config_hash, study)
        print("Uninstall verified: shortcuts, registration, binaries removed; database and config retained", flush=True)


if __name__ == "__main__":
    main()
