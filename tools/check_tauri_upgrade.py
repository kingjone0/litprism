"""In-place Tauri NSIS upgrade and recovery on a fresh hosted Windows VM only."""
from __future__ import annotations

import json
import os
import subprocess
import tempfile
import time
import winreg
from contextlib import contextmanager, nullcontext
from pathlib import Path

from check_packaged_business import backend, check_business, verify_study
from check_tauri_install import CONFIG, HOME, UNINSTALL, check_retention, registered_dir, uninstall
from release_tauri import file_hashes, sha256

BASELINE = "208dabdbf6b7a3410af31f5fd01d661299ea02ff0a20b9627b1aaa02a5bdd0ec"
SHELL = HOME / "litprism-desktop.exe"
SERVICE = HOME / "sidecar/litprism-sidecar.exe"
LINKS = [
    Path(os.environ["USERPROFILE"]) / "Desktop/LitPrism.lnk",
    Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs/LitPrism.lnk",
]


def install(folder: Path, version: str) -> str:
    manifest = json.loads((folder / "tauri-release-manifest.json").read_text(encoding="utf-8"))
    setup = folder / f"LitPrism_{version}_x64-setup.exe"
    digest = sha256(setup)
    assert digest == manifest["installer"]["sha256"]
    assert manifest["schema"] == 18 and not manifest["git"]["dirty"]
    if version == "1.0.0":
        assert digest == BASELINE and manifest["git"]["commit"] == "5f79928"
    else:
        assert manifest["version"] == version
        assert os.environ["GITHUB_SHA"].startswith(manifest["git"]["commit"])
    subprocess.run([str(setup), "/S"], check=True, timeout=180)
    assert registered_dir() == HOME and all(link.is_file() for link in LINKS)
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, UNINSTALL) as key:
        assert winreg.QueryValueEx(key, "DisplayVersion")[0] == version
    assert file_hashes(HOME / "sidecar") == manifest["sidecar"]["files"]
    product = subprocess.check_output([
        "pwsh", "-NoProfile", "-Command",
        "(Get-Item -LiteralPath $env:CHECK_EXE).VersionInfo.ProductVersion",
    ], env=dict(os.environ, CHECK_EXE=str(SHELL)), text=True).strip()
    assert product in (version, version + ".0"), product
    print(f"Installed {version}: registry, product version, shortcuts, sidecar verified, setup={digest}", flush=True)
    return sha256(SHELL)


@contextmanager
def window_home():
    tmp = tempfile.TemporaryDirectory(prefix="litprism-window-")
    try:
        yield Path(tmp.name).resolve()
    finally:
        # WebView2 can hold the profile cache briefly after the shell exits.
        deadline = time.monotonic() + 10
        while True:
            try:
                tmp.cleanup()
                break
            except OSError as exc:
                # Sharing violation, or a cache entry recreated during cleanup.
                if getattr(exc, "winerror", None) not in (32, 145) or time.monotonic() >= deadline:
                    raise
                time.sleep(.25)


def capture_window(output: Path, busy: bool) -> None:
    # Keep all screenshots independent of the fixture library and provider state.
    with window_home() as home:
        log = home / "shell.log"
        env = {k: v for k, v in os.environ.items() if not k.startswith("LITPRISM_")}
        env.update(LITPRISM_HOME=str(home), LITPRISM_SHELL_LOG=str(log),
                   WEBVIEW2_USER_DATA_FOLDER=str(home / "webview"))
        with backend(SERVICE, home) if busy else nullcontext():
            proc = subprocess.Popen([str(SHELL)], cwd=home, env=env)
            try:
                deadline = time.monotonic() + 45
                while time.monotonic() < deadline:
                    assert proc.poll() is None, "Window closed during startup"
                    text = log.read_text(encoding="utf-8") if log.exists() else ""
                    if ("论文库正在使用中" if busy else "page load finished") in text:
                        break
                    time.sleep(.25)
                else:
                    raise TimeoutError("Expected window state not reached")
                assert ("sidecar handshake ok" in text) == (not busy)
                if busy:
                    assert "最近错误日志" not in text and text.count("论文库正在使用中") == 1
                time.sleep(3)
                subprocess.run([
                    "pwsh", "-NoProfile", "-File", str(Path(__file__).with_name("check_tauri_window.ps1")),
                    "-WindowPid", str(proc.pid), "-OutputFile", str(output), "-ExpectCaption", str(int(busy)),
                ], timeout=30, check=True)
            finally:
                if proc.poll() is None:
                    subprocess.run([str(SHELL), "--quit"], env=env, cwd=home, timeout=15, check=True)
                    assert proc.wait(timeout=15) == 0


def main() -> None:
    if not __debug__ or os.getenv("RUNNER_ENVIRONMENT") != "github-hosted" or os.getenv("RUNNER_OS") != "Windows":
        raise SystemExit("Requires assertions and a clean GitHub-hosted Windows runner")
    if registered_dir() or any(p.exists() for p in (HOME, *LINKS)):
        raise SystemExit("Expected a clean runner")
    tmp = Path(os.environ["RUNNER_TEMP"])
    output = tmp / "window-checks"
    output.mkdir()
    old_shell = install(tmp / "tauri-old", "1.0.0")
    study = check_business(HOME, runner_home=HOME)
    config_hash = sha256(CONFIG)
    check_retention(config_hash, study)
    with backend(SERVICE, HOME, data=HOME / "restored") as api:
        archive = api("backups/export", {"include_originals": True}).content

    # No uninstall between these two installations.
    assert install(tmp / "tauri-candidate", "1.1.0") != old_shell
    check_retention(config_hash, study)
    with backend(SERVICE, HOME, data=HOME / "restored") as api:
        verify_study(api, study)
        marker = api("conversations", {"title": "Created after upgrade"})["id"]
    with backend(SERVICE, HOME, data=HOME / "restored") as api:
        assert api(f"conversations/{marker}/messages")["items"] == []
    print("In-place upgrade reopened the study and persisted a new conversation", flush=True)
    capture_window(output / "main.png", False)
    capture_window(output / "busy.png", True)

    # Reinstall the previous build and restore its own pre-upgrade archive.
    uninstall(HOME, LINKS)
    check_retention(config_hash, study)
    assert install(tmp / "tauri-old", "1.0.0") == old_shell
    target = HOME / "rollback-copy"
    with backend(SERVICE, HOME, data=HOME / "restored") as api:
        preview = api("backups/inspect", files={"file": ("before.zip", archive, "application/zip")})
        saved = api("backups/restore", {"token": preview["token"], "target": str(target)})
        assert saved["content_hash"] == preview["manifest"]["content_hash"]
        assert api("backups/activate", {"target": str(target)})["requires_restart"]
    with backend(SERVICE, HOME, data=target) as api:
        verify_study(api, study)
        assert api("providers")["secrets"]["count"] == 0
    uninstall(HOME, LINKS)
    print("Rollback verified: 1.0.0 reinstalled, pre-upgrade backup reopened from new directory", flush=True)


if __name__ == "__main__":
    main()
