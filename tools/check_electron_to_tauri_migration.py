"""Isolated black-box migration verification: Electron v1.0.0 (v17) -> Tauri v18.

Exercises the REAL packaged Electron v1.0.0 onefile sidecar and a packaged Tauri
onedir sidecar against the same isolated LITPRISM_HOME directory (never touching
%LOCALAPPDATA%\\LitPrism or %APPDATA%\\LitPrism), with a local loopback HTTP
model fixture that records Authorization headers.

Usage:
    python tools/check_electron_to_tauri_migration.py \
        --electron-sidecar E:/aicoding/paper-research-agent/packaging/dist/litprism-sidecar.exe \
        --tauri-dir E:/codex-litprism/packaging/dist/litprism-sidecar \
        --output _selftest.electron-to-tauri/report.json
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import re
import shutil
import sqlite3
import subprocess
import tempfile
import threading
import time
import zipfile
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import requests

from check_packaged_business import (
    KNOWLEDGE_TEXT,
    Study,
    analyze,
    ask_about_knowledge,
    check_stream,
    check_withdrawal,
    upload,
    verify_answer,
    verify_study,
    wait_task,
)

ROOT = Path(__file__).resolve().parents[1]
FIXTURE_API_KEY = "sk-electron-v100-dpapi-fixture-012345"
FOLLOWUP_QUESTION = "Can you repeat the marker from the first turn?"


class MigrationFixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _record_auth(self):
        auth = self.headers.get("Authorization") or ""
        with self.server.lock:
            self.server.auth_headers.append((self.command, self.path, auth))

    def reply(self, data, status=200):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(data).encode("utf-8"))

    def do_GET(self):
        self._record_auth()
        self.reply({"data": [{"id": "fixture", "context_length": 1000000, "max_output_tokens": 384000}]})

    def do_POST(self):
        self._record_auth()
        length = int(self.headers.get("Content-Length") or 0)
        req = json.loads(self.rfile.read(length))
        system = req["messages"][0]["content"]
        if req.get("stream"):
            prompt = req["messages"][-1]["content"]
            knowledge = re.search(r"\[(P\d+)\] 人工确认的知识条目", prompt)
            if knowledge:
                tag = knowledge.group(1)
                text = KNOWLEDGE_TEXT
                citation = tag
            else:
                tag = "P1"
                text = "streamingfixture first complete"
                citation = "P1 p.1"
            answer = {
                "answer_units": [
                    {
                        "text": f"{text} [{citation}]",
                        "subject": "Test study",
                        "basis": "direct",
                        "sources": [tag],
                        "quotes": [{"source": tag, "quote": text}],
                    }
                ]
            }
            wire = json.dumps(answer)
            split = wire.index("complete")
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for part in (wire[:split], wire[split:]):
                event = {"choices": [{"index": 0, "delta": {"content": part}}]}
                self.wfile.write(("data: " + json.dumps(event) + "\n\n").encode("utf-8"))
                self.wfile.flush()
                if not self.server.release.wait(15):
                    return
            self.wfile.write(
                b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n'
            )
            return
        if "仅比较给定原文" in system:
            self.server.generations += 1
            result = {"summary": "streamingfixture first complete [P1 p.1]", "dimensions": []}
        elif "field_evidence" in system:
            self.server.read_text += req["messages"][-1]["content"]
            fields = [
                "research_question",
                "methodology",
                "experiment_design",
                "key_conclusions",
                "innovations",
                "limitations",
            ]
            tags = re.findall(r"\[(P\d+)\]", req["messages"][-1]["content"])
            result = {}
            for index, field in enumerate(fields):
                tag = tags[index % len(tags)]
                result[field] = f"{field} streamingfixture first complete [{tag}]"
        elif "Review one claim" in system:
            if self.server.generations:
                self.server.reviews += 1
            if self.server.fail_next_compare_review and self.server.generations:
                self.server.fail_next_compare_review = False
                self.reply({"error": "controlled interruption"}, 503)
                return
            claims = json.loads(req["messages"][-1]["content"].splitlines()[-1])["claims"]
            result = {
                "reviews": [
                    dict(id=c["id"], verdict="supported", reason="fixture", evidence=c["candidate_sources"][:1])
                    for c in claims
                ]
            }
        else:
            result = {"terms": ["streamingfixture"]}
        self.reply({"choices": [{"message": {"content": json.dumps(result)}, "finish_reason": "stop"}]})


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def db_snapshot(db_path: Path) -> dict:
    with closing(sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True)) as con:
        version = int(con.execute("PRAGMA user_version").fetchone()[0])
        integrity = con.execute("PRAGMA integrity_check").fetchone()[0]
        fk_errors = con.execute("PRAGMA foreign_key_check").fetchall()
        tables = sorted(
            r[0]
            for r in con.execute(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'"
            ).fetchall()
        )
        counts = {}
        for table in tables:
            # Skip FTS shadow tables whose counts shift internally on schema tools.
            if table.startswith("chunks_fts_"):
                continue
            counts[table] = int(con.execute(f'SELECT count(*) FROM "{table}"').fetchone()[0])
    return {
        "user_version": version,
        "integrity": integrity,
        "foreign_key_errors": fk_errors,
        "tables": tables,
        "counts": counts,
    }


def study_fingerprints(home: Path) -> dict[str, str]:
    """Read both closed fixture databases without opening a missing DB for writing."""
    tables = (
        "conversations", "messages", "chat_runs", "chat_run_calls",
        "semantic_runs", "semantic_reviews", "evidence_sources",
        "annotations", "deliverables", "compare_runs", "compare_run_calls",
    )
    result = {}
    for directory in ("data", "restored-v17"):
        db = home / directory / "litprism.db"
        with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as con:
            for table in tables:
                # Sort encoded records so physical SQLite row order is immaterial.
                rows = sorted(json.dumps(row) for row in con.execute(f'SELECT * FROM "{table}"'))
                key = f"{directory}/{table}"
                # The v17 archive predates the new persistent comparison.
                expected_empty = directory == "restored-v17" and table.startswith("compare_")
                assert bool(rows) != expected_empty, f"Unexpected fixture row count: {key} ({len(rows)})"
                result[key] = hashlib.sha256("\n".join(rows).encode()).hexdigest()
    return result


def check_study_retained(home: Path, expected: dict[str, str]) -> None:
    actual = study_fingerprints(home)
    changed = sorted(key for key in expected if actual.get(key) != expected[key])
    assert not changed, f"Migrated study records changed: {changed}"
    assert not (home / "restored-v17/secrets.json").exists(), "Unexpected restored secrets"


def _assert_not_default_home(home: Path) -> None:
    forbidden = []
    if os.environ.get("LOCALAPPDATA"):
        forbidden.append((Path(os.environ["LOCALAPPDATA"]) / "LitPrism").resolve())
    if os.environ.get("APPDATA"):
        forbidden.append((Path(os.environ["APPDATA"]) / "LitPrism").resolve())
    resolved = home.resolve()
    for target in forbidden:
        if resolved == target or target in resolved.parents:
            raise SystemExit(f"Refusing to run migration test inside default user directory: {resolved}")


def _packaging_audit() -> dict:
    electron_pkg = json.loads((ROOT / "package.json").read_text(encoding="utf-8"))
    tauri_cfg = json.loads((ROOT / "rust/crates/litprism-desktop/tauri.conf.json").read_text(encoding="utf-8"))
    build = electron_pkg.get("build") or {}
    e_nsis = build.get("nsis") or {}
    t_nsis = ((tauri_cfg.get("bundle") or {}).get("windows") or {}).get("nsis") or {}
    return {
        "electron_app_id": build.get("appId"),
        "tauri_identifier": tauri_cfg.get("identifier"),
        "electron_product_name": build.get("productName"),
        "tauri_product_name": tauri_cfg.get("productName"),
        "electron_install_dir": r"%LOCALAPPDATA%\Programs\LitPrism",
        "tauri_install_dir": r"%LOCALAPPDATA%\LitPrism (shares parent with data/config!)",
        "electron_data_root": r"%LOCALAPPDATA%\LitPrism",
        "tauri_data_root": r"%LOCALAPPDATA%\LitPrism",
        "electron_chromium_userdata": r"%APPDATA%\LitPrism",
        "electron_shortcut_name": e_nsis.get("shortcutName"),
        "tauri_shortcut_name": tauri_cfg.get("productName"),
        "electron_delete_app_data_on_uninstall": e_nsis.get("deleteAppDataOnUninstall"),
        "tauri_install_mode": t_nsis.get("installMode"),
        "coexistence_warnings": [
            "Install dirs differ (%LOCALAPPDATA%\\Programs\\LitPrism vs %LOCALAPPDATA%\\LitPrism).",
            "Shortcut names differ ('LitPrism 文献棱镜.lnk' vs 'LitPrism.lnk') -> both remain if Electron is not uninstalled.",
            "Uninstall registry keys differ (electron-builder GUID vs Uninstall\\LitPrism) -> two entries in Apps if not uninstalled.",
            "Electron stores window-state.json in %APPDATA%\\LitPrism; SQLite/attachments/config/secrets already live in %LOCALAPPDATA%\\LitPrism for both.",
            "Launching old Electron shortcut after Tauri migrates DB opens schema v18 with v17 code (probed below).",
        ],
    }


def _stop_sidecar(proc: subprocess.Popen, real_pid: int | None) -> None:
    """Kill real child PID before launcher PID so PyInstaller onefile leaves no orphan."""
    pids = []
    if real_pid and real_pid != proc.pid:
        pids.append(real_pid)
    pids.append(proc.pid)
    for pid in pids:
        subprocess.run(
            ["taskkill", "/PID", str(pid), "/T", "/F"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            creationflags=subprocess.CREATE_NO_WINDOW,
            timeout=15,
            check=False,
        )
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=10)
    if proc.stdout:
        proc.stdout.close()


@contextmanager
def sidecar_backend(
    exe: Path,
    home: Path,
    *,
    data: Path | None = None,
    onefile: bool = False,
    allow_default_home: bool = False,
):
    env = {k: v for k, v in os.environ.items() if not k.startswith("LITPRISM_") and not k.endswith("_API_KEY")}
    env["NO_PROXY"] = "127.0.0.1,localhost"
    is_default = home.resolve() == (Path(env["LOCALAPPDATA"]) / "LitPrism").resolve()
    if not is_default:
        env["LITPRISM_HOME"] = str(home)
    elif not (
        allow_default_home
        and env.get("RUNNER_ENVIRONMENT") == "github-hosted"
        and env.get("RUNNER_OS") == "Windows"
    ):
        raise RuntimeError("Migration check must never use the default user directory outside GitHub-hosted Windows")
    # Silent Electron installation creates the binaries, but first launch
    # still needs an existing cwd. Never create it before the default-home guard.
    home.mkdir(parents=True, exist_ok=True)
    proc = subprocess.Popen(
        [str(exe), "--port", "0"],
        env=env,
        cwd=home,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    real_pid: int | None = None
    try:
        watchdog = threading.Timer(60, proc.kill)
        watchdog.start()
        try:
            line = proc.stdout.readline()
        finally:
            watchdog.cancel()
        if not line.startswith(b"LITPRISM_READY "):
            raise RuntimeError(f"Packaged backend did not complete handshake (exit={proc.poll()})")
        ready = json.loads(line.removeprefix(b"LITPRISM_READY "))
        real_pid = int(ready["pid"])
        assert ready["token"] and ready["port"] and real_pid > 0
        if not onefile:
            assert real_pid == proc.pid, (real_pid, proc.pid)
        with requests.Session() as session:
            session.trust_env = False
            session.headers["X-LitPrism-Token"] = ready["token"]

            def api(path, body=None, *, method=None, expected=200, **kwargs):
                response = session.request(
                    method or ("POST" if body is not None or "files" in kwargs else "GET"),
                    f"http://127.0.0.1:{ready['port']}/api/{path}",
                    json=body,
                    timeout=30,
                    allow_redirects=False,
                    **kwargs,
                )
                assert response.status_code == expected, (path, response.status_code, response.text[:300])
                return response.json() if "application/json" in response.headers.get("Content-Type", "") else response

            for _ in range(150):
                try:
                    api("ping")
                    break
                except requests.ConnectionError as exc:
                    if proc.poll() is not None:
                        raise RuntimeError("Backend exited before /api/ping") from exc
                    time.sleep(0.1)
            else:
                raise TimeoutError("Packaged backend did not respond to /api/ping")
            api("status", headers={"X-LitPrism-Token": ""}, expected=401)
            assert Path(api("status")["stats"]["db_path"]).resolve() == (data or home / "data") / "litprism.db"
            yield api
    finally:
        _stop_sidecar(proc, real_pid)


def _expect_busy(exe: Path, home: Path, *, legacy: bool) -> None:
    _assert_not_default_home(home)
    env = {k: v for k, v in os.environ.items() if not k.startswith("LITPRISM_") and not k.endswith("_API_KEY")}
    env["LITPRISM_HOME"] = str(home)
    proc = subprocess.Popen(
        [str(exe), "--port", "0"], cwd=home, env=env, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, creationflags=subprocess.CREATE_NO_WINDOW,
    )
    try:
        out, err = proc.communicate(timeout=45)
        assert proc.returncode != 0 and b"LITPRISM_READY" not in out
        if legacy:
            assert b"database is locked" in err, "Legacy startup failed for an unexpected reason"
        else:
            assert proc.returncode == 23 and out.strip() == b"LITPRISM_DATABASE_BUSY"
    finally:
        if proc.poll() is None:
            _stop_sidecar(proc, None)


def check_concurrent_access(electron: Path, tauri: Path) -> dict:
    """Exercise both launch orders on a disposable library, including forced exits."""
    with tempfile.TemporaryDirectory(prefix="litprism-lock-") as tmp:
        home = Path(tmp).resolve()
        _assert_not_default_home(home)
        db = home / "data/litprism.db"
        with sidecar_backend(electron, home, onefile=True) as api:
            _expect_busy(tauri, home, legacy=False)
            assert api("ping")["pong"]
        assert db_snapshot(db)["user_version"] == 17
        with sidecar_backend(tauri, home) as api:
            _expect_busy(electron, home, legacy=True)
            marker = api("conversations", {"title": "Exclusive lock survived"})["id"]
        with sidecar_backend(tauri, home) as api:
            assert api(f"conversations/{marker}/messages")["items"] == []
        snap = db_snapshot(db)
        assert snap["user_version"] == 18 and snap["integrity"] == "ok" and not snap["foreign_key_errors"]
        print("Exclusive database access verified in both launch orders and after forced exit", flush=True)
        return {"legacy_first": True, "tauri_first": True, "restart_after_kill": True}


def _build_v17_baseline(
    electron_exe: Path, home: Path, provider, *, allow_default_home: bool = False
) -> tuple[Study, str, bytes, dict]:
    with sidecar_backend(electron_exe, home, onefile=True, allow_default_home=allow_default_home) as api:
        sources = api("status")["config"]["sources"]
        disabled = {name: {"enabled": False} for name, src in sources.items() if "enabled" in src}
        api("config", {"sources": disabled}, method="PATCH")

    # v1.0.0 predates 6995502: the running verifier keeps its initial sources.
    # Restart before uploading fixtures so the baseline stays offline.
    with sidecar_backend(electron_exe, home, onefile=True, allow_default_home=allow_default_home) as api:
        assert not api("status")["sources"], "Electron verification sources still active"
        papers = [upload(api, "Orchid Sequence Study", 2), upload(api, "Cobalt Network Experiment", 4)]
        ids = [p.id for p in papers]
        assert len(set(ids)) == 2

        pid = api(
            "providers",
            {
                "name": "ElectronV100Fixture",
                "base_url": f"http://127.0.0.1:{provider.server_port}/v1",
                "api_key": FIXTURE_API_KEY,
                "chat_model": "fixture",
            },
        )["id"]
        assert FIXTURE_API_KEY not in json.dumps(api("providers"))
        with provider.lock:
            provider.auth_headers.clear()
        api(f"providers/{pid}/fetch-models", {})
        with provider.lock:
            assert any(h == f"Bearer {FIXTURE_API_KEY}" for _, p, h in provider.auth_headers if p.endswith("/models"))
        api(
            f"providers/{pid}/models",
            {"models": [{"model_id": "fixture", "window_tokens": 1000000, "max_output_tokens": 384000}]},
            method="PUT",
        )
        api(f"providers/{pid}/active", {"model_id": "fixture"})

        analyses = [analyze(api, papers[0], provider, "partial"), analyze(api, papers[1], provider, "completed")]
        chat = check_stream(api, provider, ids[0])
        verify_answer(api, chat, "paper", ids[0])

        # Multi-turn follow-up in the same conversation to verify full thread migration.
        cid = api(f"chat-runs/{chat}")["conversation_id"]
        provider.release.set()
        turn2 = api(
            f"conversations/{cid}/chat-runs",
            {"question": FOLLOWUP_QUESTION, "web_search": False, "request_id": "electron-turn-2"},
        )
        wait_task(api, turn2["task_id"])
        assert len(api(f"conversations/{cid}/messages")["items"]) == 4

        text = api(f"paper/{ids[0]}/text")
        chunk = text["pages"][0]["chunks"][0]
        quote = "streamingfixture first complete"
        assert quote in chunk["text"]
        annotation = api(
            f"paper/{ids[0]}/annotations",
            {
                "material_id": text["material_id"],
                "page": 1,
                "quote": quote,
                "note": "Example annotation",
                "chunk_id": chunk["chunk_id"],
            },
        )

        # Legacy v17 compare task (no compare_runs table in v17).
        provider.fail_next_compare_review = False
        tid = api("tasks", {"operation": "compare", "args": {"refs": ids}})["id"]
        assert not tid.startswith("cp_"), f"Expected v17 task id, got {tid}"
        result = wait_task(api, tid)
        report = result["data"]
        sm_id = report["_semantic_run_id"]
        assert sm_id.startswith("sm_")
        assert report["_citation_check"]["passed"] and report["_semantic_review"]["supported"] == 1

        digest = api(f"semantic-runs/{sm_id}")["analysis_hash"]
        claim = report["_semantic_review"]["items"][0]["id"]
        knowledge = api(
            f"semantic-runs/{sm_id}/{claim}/review",
            {
                "analysis_hash": digest,
                "action": "confirm",
                "reviewed_text": KNOWLEDGE_TEXT,
                "note": "Checked in Electron v1.0.0",
            },
        )
        assert knowledge["knowledge_id"]
        followup = ask_about_knowledge(api)
        saved = api(
            "deliverables",
            {
                "type": "comparison",
                "title": "Electron v1.0.0 report",
                "content": result["markdown"],
                "citations": report["_citations"],
                "model": report["_model"],
                "source_scope": {
                    "citation_check": report["_citation_check"],
                    "semantic_run_id": sm_id,
                },
            },
        )
        study = Study(papers, analyses, chat, followup, sm_id, knowledge["knowledge_id"], saved["id"], annotation["id"])
        # Verify v17 endpoints directly.
        assert "Example annotation" in api(f"paper/{ids[0]}/annotations/export").text
        verify_answer(api, chat, "paper", ids[0])
        verify_answer(api, followup, "knowledge", knowledge["knowledge_id"])
        assert "first complete" in api(f"deliverables/{saved['id']}/download").text
        # Export a v17 backup archive including originals.
        v17_backup = api("backups/export", {"include_originals": True}).content
        with zipfile.ZipFile(io.BytesIO(v17_backup)) as zf:
            assert not any(Path(name).name in ("secrets.json", ".secrets.key") for name in zf.namelist())
        secrets_info = api("providers")["secrets"]
        assert secrets_info["count"] == 1

    db = home / "data/litprism.db"
    snap = db_snapshot(db)
    assert snap["user_version"] == 17, snap
    assert snap["integrity"] == "ok" and not snap["foreign_key_errors"], snap
    assert "compare_runs" not in snap["tables"] and "compare_run_calls" not in snap["tables"]
    secrets_path = home / "data/secrets.json"
    secrets_raw = json.loads(secrets_path.read_text(encoding="utf-8"))
    assert len(secrets_raw) == 1
    secret_val = next(iter(secrets_raw.values()))
    assert FIXTURE_API_KEY not in secret_val, "API key must not be stored in plaintext!"
    meta = {
        "schema_before": snap["user_version"],
        "table_count_before": len(snap["tables"]),
        "counts_before": snap["counts"],
        "secret_backend": secrets_info["backend"],
        "secret_prefix": secret_val.split(":", 1)[0] if ":" in secret_val else "unknown",
        "secrets_sha256": sha256(secrets_path),
        "config_sha256": sha256(home / "config/config.yaml"),
        "v17_backup_bytes": len(v17_backup),
        "multi_turn_conv_id": cid,
        "provider_id": pid,
        "legacy_compare_id": sm_id,
    }
    return study, turn2["run_id"], v17_backup, meta


def _verify_v18_migration(
    tauri_exe: Path,
    home: Path,
    provider,
    study: Study,
    turn2_run_id: str,
    v17_backup: bytes,
    before: dict,
    *,
    allow_default_home: bool = False,
) -> tuple[bytes, bytes, dict]:
    secrets_path = home / "data/secrets.json"
    config_path = home / "config/config.yaml"
    results: dict = {}

    with sidecar_backend(tauri_exe, home, allow_default_home=allow_default_home) as api:
        # Close the exclusive sidecar before inspecting SQLite directly.
        api("status")

    # 1. Confirm schema v18 upgrade and zero data loss.
    snap = db_snapshot(home / "data/litprism.db")
    assert snap["user_version"] == 18, snap
    assert snap["integrity"] == "ok" and not snap["foreign_key_errors"], snap
    assert {"compare_runs", "compare_run_calls"} <= set(snap["tables"])
    added_tables = sorted(set(snap["tables"]) - set(before["counts_before"]) - {"chunks_fts_data", "chunks_fts_idx", "chunks_fts_content", "chunks_fts_docsize", "chunks_fts_config"})
    missing_rows = {
        t: (c, snap["counts"].get(t))
        for t, c in before["counts_before"].items()
        if snap["counts"].get(t) != c
    }
    assert not missing_rows, f"Row count changed after v17->v18 migration: {missing_rows}"
    assert sha256(secrets_path) == before["secrets_sha256"], "secrets.json unexpectedly mutated on migration"
    assert sha256(config_path) == before["config_sha256"], "config.yaml unexpectedly mutated on migration"
    results["schema_after"] = snap["user_version"]
    results["table_count_after"] = len(snap["tables"])
    results["added_tables"] = added_tables
    results["row_counts_exact_match"] = True
    results["secrets_and_config_untouched"] = True

    with sidecar_backend(tauri_exe, home, allow_default_home=allow_default_home) as api:
        # 2. Confirm DPAPI secret decrypts cleanly and is never leaked.
        providers_resp = api("providers")
        status_resp = api("status")
        assert FIXTURE_API_KEY not in json.dumps(providers_resp)
        assert FIXTURE_API_KEY not in json.dumps(status_resp)
        assert providers_resp["secrets"]["count"] == 1
        assert providers_resp["secrets"]["backend"] == before["secret_backend"]
        with provider.lock:
            provider.auth_headers.clear()
        api(f"providers/{before['provider_id']}/fetch-models", {})
        with provider.lock:
            assert any(h == f"Bearer {FIXTURE_API_KEY}" for _, p, h in provider.auth_headers if p.endswith("/models"))
        results["dpapi_secret_reused"] = True

        # 3. Confirm source config survived and toggles take effect without restart (6995502).
        assert not status_resp["sources"], status_resp["sources"]
        api("config", {"sources": {"crossref": {"enabled": True}}}, method="PATCH")
        assert api("status")["sources"] == ["crossref"]
        api("config", {"sources": {"crossref": {"enabled": False}}}, method="PATCH")
        assert not api("status")["sources"]
        results["source_settings_live_reload"] = True

        # 4. Verify all v17 records, attachments, multi-turn chat, legacy compare, knowledge, reports.
        verify_study(api, study)
        assert len(api(f"conversations/{before['multi_turn_conv_id']}/messages")["items"]) == 4
        verify_answer(api, turn2_run_id, "paper", study.papers[0].id)
        history = api("compare-runs")["items"]
        assert any(item["id"] == before["legacy_compare_id"] and item["status"] == "completed" for item in history), history
        results["legacy_study_verified"] = True

        # 5. Source withdrawal & restoration on migrated v17 study.
        check_withdrawal(api, study)
        results["withdrawal_guard_verified"] = True

        # 6. Run a NEW v18 persistent comparison on the migrated v17 papers.
        provider.fail_next_compare_review = False
        new_cid = api("tasks", {"operation": "compare", "args": {"refs": [p.id for p in study.papers]}})["id"]
        assert new_cid.startswith("cp_"), new_cid
        new_res = wait_task(api, new_cid)
        assert new_res["data"]["_citation_check"]["passed"]
        assert api(f"compare-runs/{new_cid}/result")["data"]["_compare_run_id"] == new_cid
        results["new_v18_compare_verified"] = new_cid

        # 7. Export a v18 backup (for backward probe later).
        v18_backup = api("backups/export", {"include_originals": True}).content

        # 8. Inspect & restore the Electron v1.0.0 v17 backup zip, then verify switch write-lock.
        pre_activate_config = config_path.read_bytes()
        preview = api("backups/inspect", files={"file": ("electron-v17.zip", v17_backup, "application/zip")})
        assert preview["manifest"]["content"]["database"]["schema_version"] == 17, preview["manifest"]
        restored = home / "restored-v17"
        saved = api("backups/restore", {"token": preview["token"], "target": str(restored)})
        assert saved["content_hash"] == preview["manifest"]["content_hash"]
        api("backups/restore", {"token": preview["token"], "target": str(restored)}, expected=409)
        prev_cfg = config_path.read_bytes()
        switch = api("backups/activate", {"target": str(restored)})
        assert switch["requires_restart"] and Path(switch["pending_directory"]) == restored
        api("conversations", {"title": "blocked"}, expected=409)
        assert not api("backups/cancel-switch", {})["requires_restart"]
        assert config_path.read_bytes() == prev_cfg
        assert api("backups/activate", {"target": str(restored)})["requires_restart"]
        results["v17_backup_restore_and_switch_verified"] = True

    with closing(sqlite3.connect((home / "data/litprism.db").as_uri() + "?mode=ro", uri=True)) as con:
        assert con.execute("SELECT count(*) FROM compare_runs WHERE id=?", (new_cid,)).fetchone()[0] == 1
        assert con.execute("SELECT count(*) FROM compare_run_calls WHERE run_id=?", (new_cid,)).fetchone()[0] >= 2
    # 9. Open restored v17 directory with Tauri v18; confirm upgrade + missing-secret safety (no mock fallback).
    with sidecar_backend(tauri_exe, home, data=restored, allow_default_home=allow_default_home) as api:
        assert not api("backups/status")["requires_restart"]
        verify_study(api, study)
        assert len(api(f"conversations/{before['multi_turn_conv_id']}/messages")["items"]) == 4
        # N08 rule: secrets are NOT migrated in backup archives; missing key must NOT fall back to mock.
        assert api("providers")["secrets"]["count"] == 0
        assert not api("providers")["items"][0]["has_key"]
        assert not (restored / "secrets.json").exists()
        results["restored_v17_upgraded_and_secrets_not_copied"] = True

    snap_r = db_snapshot(restored / "litprism.db")
    assert snap_r["user_version"] == 18 and snap_r["integrity"] == "ok" and not snap_r["foreign_key_errors"]
    return v18_backup, pre_activate_config, results


def _probe_backward_coexistence(electron_exe: Path, src_home: Path, v18_backup: bytes, orig_config: bytes) -> dict:
    with tempfile.TemporaryDirectory(prefix="litprism-coexist-") as tmp_dir:
        copy_home = Path(tmp_dir).resolve()
        shutil.copytree(src_home / "data", copy_home / "data")
        (copy_home / "config").mkdir(parents=True, exist_ok=True)
        # Use pre-activate config so the probe targets copy_home/data instead of src_home/restored-v17.
        (copy_home / "config/config.yaml").write_bytes(orig_config)
        outcome: dict = {}
        try:
            with sidecar_backend(electron_exe, copy_home, onefile=True) as api:
                status = api("status")
                outcome["electron_starts_on_v18_db"] = True
                outcome["status_ok"] = status.get("ok", True)
                snap = db_snapshot(copy_home / "data/litprism.db")
                outcome["db_version_after_electron_open"] = snap["user_version"]
                outcome["db_integrity_after_electron_open"] = snap["integrity"]
                resp = api(
                    "backups/inspect",
                    files={"file": ("v18.zip", v18_backup, "application/zip")},
                    expected=400,
                )
                outcome["electron_rejects_v18_backup_inspect"] = True
                outcome["electron_v18_backup_error"] = resp.get("detail") or resp.get("error") or str(resp)
        except Exception as exc:  # noqa: BLE001
            outcome["electron_starts_on_v18_db"] = False
            outcome["error"] = f"{type(exc).__name__}: {exc}"
        return outcome


def main() -> int:
    if not __debug__:
        raise SystemExit("Acceptance requires Python assertions")
    parser = argparse.ArgumentParser(description="Electron v1.0.0 -> Tauri v18 isolated migration check")
    parser.add_argument(
        "--electron-sidecar",
        type=Path,
        default=Path("E:/aicoding/paper-research-agent/packaging/dist/litprism-sidecar.exe"),
    )
    parser.add_argument(
        "--tauri-dir",
        type=Path,
        default=Path("E:/codex-litprism/packaging/dist/litprism-sidecar"),
    )
    parser.add_argument("--output", type=Path, default=None)
    args = parser.parse_args()

    electron_exe = args.electron_sidecar.resolve()
    tauri_exe = (args.tauri_dir / "litprism-sidecar.exe").resolve()
    if not electron_exe.is_file():
        raise SystemExit(f"Missing Electron v1.0.0 sidecar: {electron_exe}")
    if not tauri_exe.is_file():
        raise SystemExit(f"Missing Tauri onedir sidecar: {tauri_exe}")

    report: dict = {
        "electron_sidecar": {"path": str(electron_exe), "sha256": sha256(electron_exe)},
        "tauri_sidecar": {"path": str(tauri_exe), "sha256": sha256(tauri_exe)},
        "packaging_audit": _packaging_audit(),
    }

    report["concurrent_access"] = check_concurrent_access(electron_exe, tauri_exe)
    with tempfile.TemporaryDirectory(prefix="litprism-e2t-") as tmp_dir, ThreadingHTTPServer(
        ("127.0.0.1", 0), MigrationFixture
    ) as provider:
        # Exercise the same missing data root as a fresh silent install.
        home = Path(tmp_dir).resolve() / "LitPrism"
        _assert_not_default_home(home)
        provider.lock = threading.Lock()
        provider.auth_headers = []
        provider.release = threading.Event()
        provider.read_text = ""
        provider.generations = 0
        provider.reviews = 0
        provider.fail_next_compare_review = False
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        try:
            print("== 1/3 Build authentic v17 baseline with Electron v1.0.0 sidecar ==", flush=True)
            study, turn2_run_id, v17_backup, before = _build_v17_baseline(electron_exe, home, provider)
            report["electron_v17_baseline"] = before
            print(
                f"   OK: schema v{before['schema_before']}, {before['table_count_before']} tables, "
                f"secret_backend={before['secret_backend']} ({before['secret_prefix']}:), "
                f"legacy_compare={before['legacy_compare_id']}, backup={before['v17_backup_bytes']}B",
                flush=True,
            )

            print("== 2/3 Upgrade in place & verify with Tauri v18 sidecar ==", flush=True)
            v18_backup, pre_activate_config, after = _verify_v18_migration(
                tauri_exe, home, provider, study, turn2_run_id, v17_backup, before
            )
            report["tauri_v18_migration"] = after
            print(
                f"   OK: schema v{after['schema_after']}, added={after['added_tables']}, "
                f"dpapi_reused={after['dpapi_secret_reused']}, new_compare={after['new_v18_compare_verified']}, "
                f"v17_backup_restore={after['v17_backup_restore_and_switch_verified']}",
                flush=True,
            )

            fingerprints = study_fingerprints(home)
            print("== 3/3 Backward coexistence probe (copy of migrated v18 dir) ==", flush=True)
            coexist = _probe_backward_coexistence(
                electron_exe, home, v18_backup, pre_activate_config
            )
            report["backward_coexistence_probe"] = coexist
            check_study_retained(home, fingerprints)
            report["source_tables_unchanged_after_copy_probe"] = sorted(fingerprints)
            print(f"   Probe: {json.dumps(coexist, ensure_ascii=False)}", flush=True)
        finally:
            provider.release.set()
            provider.shutdown()

    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(f"\nReport saved: {args.output}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
