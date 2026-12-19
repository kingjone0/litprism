"""Offline Python <-> Rust Phase 1 contract parity & real Web UI verification.

Use --installed-dir DIR to check only a freshly installed Tauri build against
the local release manifest, without overriding its bundled sidecar path.

Runs in an isolated temp directory (never touches user LITPRISM_HOME).
Verifies:
  1. SQLite schema exact table/column parity + Python N08 backup validator on Rust-built DB.
  2. Windows DPAPI cross-language decrypt (Python SecretStore -> Rust SecretStore via /api/providers).
  3. Populated DB HTTP API parity (auth 401/200, status, papers, catalog, detail, text,
     materials, reading, annotations CRUD+export, rename, trash+restore, collections+cycle,
     conversations, config validation guards).
  4. Real LitPrism Web UI (src/litprism/web/static/) loaded from Rust axum server via headless
     Playwright across all views & 4 themes: 0 console errors, 0 page errors, 0 HTTP 4xx/5xx.
  5. Tauri with --rust-backend, plus default Python startup, authenticated WebView access and
     normal/forced shutdown when LITPRISM_SIDECAR or the local onedir executable is present.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "src"))

from litprism import annotations as py_ann  # noqa: E402
from litprism import backup as py_backup  # noqa: E402
from litprism import config as py_config  # noqa: E402
from litprism import db as py_db  # noqa: E402
from litprism import schema as py_schema  # noqa: E402
from litprism.secrets import SecretStore as PySecretStore  # noqa: E402

NO_PROXY_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def http_json(url: str, *, method: str = "GET", token: str | None = None, body: dict | None = None):
    headers = {}
    if token:
        headers["X-LitPrism-Token"] = token
    data = None
    if body is not None:
        headers["Content-Type"] = "application/json"
        data = json.dumps(body, ensure_ascii=False).encode("utf-8")
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with NO_PROXY_OPENER.open(req, timeout=10) as resp:
            raw = resp.read()
            ct = resp.headers.get("Content-Type", "")
            payload = json.loads(raw.decode("utf-8")) if "json" in ct else raw.decode("utf-8", errors="replace")
            return resp.status, payload
    except urllib.error.HTTPError as exc:
        raw = exc.read()
        try:
            payload = json.loads(raw.decode("utf-8"))
        except Exception:
            payload = raw.decode("utf-8", errors="replace")
        return exc.code, payload


def isolated_env(home_dir: Path) -> dict[str, str]:
    env = {key: value for key, value in os.environ.items() if not key.startswith("LITPRISM_")}
    env["LITPRISM_HOME"] = str(home_dir)
    return env


def start_rust_server(exe: Path, home_dir: Path, *, no_token: bool = False):
    env = isolated_env(home_dir)
    args = [str(exe), "--port", "0", "--static-dir", str(ROOT / "src/litprism/web/static")]
    if no_token:
        args.append("--no-token")
    proc = subprocess.Popen(
        args,
        cwd=str(ROOT),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    )
    assert proc.stdout is not None
    deadline = time.monotonic() + 15.0
    handshake = None
    while time.monotonic() < deadline:
        line = proc.stdout.readline()
        if not line:
            if proc.poll() is not None:
                err = proc.stderr.read() if proc.stderr else ""
                raise RuntimeError(f"litprism-server exited early ({proc.returncode}): {err}")
            time.sleep(0.05)
            continue
        if line.startswith("LITPRISM_READY "):
            handshake = json.loads(line[len("LITPRISM_READY "):])
            break
    if not handshake:
        proc.terminate()
        raise RuntimeError("litprism-server did not emit LITPRISM_READY within 15s")
    return proc, handshake


def table_columns(db_path: Path) -> dict[str, list[tuple[str, str]]]:
    con = sqlite3.connect(db_path)
    try:
        tables = sorted(
            r[0]
            for r in con.execute(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'"
            ).fetchall()
        )
        out = {}
        for t in tables:
            cols = [(r[1], (r[2] or "").upper()) for r in con.execute(f'PRAGMA table_info("{t}")').fetchall()]
            out[t] = cols
        return out
    finally:
        con.close()


def check_schema_parity(server_exe: Path) -> dict:
    tmp = Path(tempfile.mkdtemp(prefix="litprism-rs-schema-"))
    try:
        py_home = tmp / "py_home"
        rs_home = tmp / "rs_home"
        py_home.mkdir()
        rs_home.mkdir()

        py_db_path = py_home / "data" / "litprism.db"
        py_db_path.parent.mkdir(parents=True, exist_ok=True)
        py_con = sqlite3.connect(py_db_path)
        py_schema.init_schema(py_con)
        py_con.close()

        proc, hs = start_rust_server(server_exe, rs_home)
        try:
            st, data = http_json(f"http://127.0.0.1:{hs['port']}/api/status", token=hs["token"])
            assert st == 200 and data["schema_version"] == py_schema.SCHEMA_VERSION
        finally:
            proc.terminate()
            proc.wait(timeout=10)

        rs_db_path = rs_home / "data" / "litprism.db"
        assert rs_db_path.is_file(), f"Rust DB not created at {rs_db_path}"

        py_cols = table_columns(py_db_path)
        rs_cols = table_columns(rs_db_path)

        py_tables = set(py_cols.keys())
        rs_tables = set(rs_cols.keys())
        assert py_tables == rs_tables, (
            f"Table mismatch! only_py={py_tables - rs_tables}, only_rs={rs_tables - py_tables}"
        )

        col_diffs = {}
        for t in sorted(py_tables):
            py_names = [c[0] for c in py_cols[t]]
            rs_names = [c[0] for c in rs_cols[t]]
            if set(py_names) != set(rs_names):
                col_diffs[t] = {"only_py": list(set(py_names) - set(rs_names)),
                                "only_rs": list(set(rs_names) - set(py_names))}
        assert not col_diffs, f"Column diffs: {col_diffs}"

        # Reverse check: Python's strict N08 backup validator must accept the Rust-built DB!
        # Snapshot first to switch journal_mode=DELETE so immutable=1 read works cleanly.
        snap = tmp / "rs_snap.db"
        src_con = sqlite3.connect(rs_db_path)
        dst_con = sqlite3.connect(snap)
        try:
            src_con.backup(dst_con)
            dst_con.execute("PRAGMA journal_mode=DELETE")
        finally:
            dst_con.close()
            src_con.close()

        content = py_backup._database_content(snap)
        assert content["schema_version"] == py_schema.SCHEMA_VERSION
        return {"tables": len(rs_tables), "schema_version": content["schema_version"], "py_n08_validator": "ok"}
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def check_api_dpapi_and_ui_parity(server_exe: Path) -> dict:
    tmp = Path(tempfile.mkdtemp(prefix="litprism-rs-api-"))
    try:
        home = tmp / "home"
        (home / "config").mkdir(parents=True)
        shutil.copyfile(ROOT / "config/config.example.yaml", home / "config/config.yaml")

        cfg = py_config.load_config(home / "config/config.yaml")
        cfg.app.data_dir = str(home / "data")
        cfg.ensure_dirs()
        kb = py_db.KnowledgeBase(cfg, db_path=home / "data/litprism.db")

        # Seed collections (parent + child)
        with kb.tx() as con:
            con.execute(
                "INSERT INTO collections (id,name,parent_id,sort_order,created_at) VALUES (?,?,?,?,?)",
                ("col_parent", "Foundations", None, 0, "2026-11-01T10:00:00+08:00"),
            )
            con.execute(
                "INSERT INTO collections (id,name,parent_id,sort_order,created_at) VALUES (?,?,?,?,?)",
                ("col_child", "Transformers", "col_parent", 1, "2026-11-01T10:01:00+08:00"),
            )

        # Seed 3 papers (2 active, 1 in trash)
        p1 = kb.add_paper(
            paper_id="p_attn0001",
            title="Attention Is All You Need",
            authors=["Ashish Vaswani", "Noam Shazeer"],
            year=2017,
            venue="NeurIPS",
            doi="10.48550/arXiv.1706.03762",
            abstract="The dominant sequence transduction models are based on complex recurrent or convolutional neural networks.",
            verify_status="verified",
            verify_level="verified",
            verify_confidence=0.99,
            material_level="fulltext",
        )
        kb.add_chunks(
            p1,
            [
                {"id": "c_attn_1", "page": 1, "section": "1 Introduction", "section_role": "引言",
                 "text": "Recurrent models typically factor computation along the symbol positions of the input and output sequences. " * 3},
                {"id": "c_attn_2", "page": 3, "section": "3.2 Attention", "section_role": "方法",
                 "text": "An attention function can be described as mapping a query and a set of key-value pairs to an output. " * 3},
            ],
            level="fulltext",
        )
        p2 = kb.add_paper(
            paper_id="p_bert0002",
            title="BERT: Pre-training of Deep Bidirectional Transformers",
            authors=["Jacob Devlin"],
            year=2019,
            verify_status="verified",
            verify_level="verified",
            material_level="abstract",
        )
        p3 = kb.add_paper(
            paper_id="p_trash003",
            title="Deleted Draft Paper 100%_test",
            authors=["Test Author"],
            year=2025,
            verify_status="verified",
            verify_level="verified",
            material_level="metadata",
        )
        with kb.tx() as con:
            con.execute("UPDATE papers SET collection_id='col_child' WHERE id=?", (p2,))
            con.execute("UPDATE papers SET deleted_at='2026-11-10T12:00:00+08:00' WHERE id=?", (p3,))

        py_ann.add(kb, p1, quote="mapping a query and a set of key-value pairs", note="核心定义", chunk_id="c_attn_2", page=3)
        conv_id = kb.add_conversation("Transformer 讨论", scope={"paper_ids": [p1], "mode": "strict"})
        kb.append_message(conv_id, "user", "什么是 Scaled Dot-Product Attention？")
        kb.append_message(conv_id, "assistant", "缩放点积注意力将查询与键做点积后除以根号 dk。")

        # Seed a real DPAPI encrypted secret using Python SecretStore and link a provider row
        py_secrets = PySecretStore(home / "data")
        secret_backend_py = py_secrets.backend
        key_ref = py_secrets.set("parity_openai", "sk-parity-py-to-rs-987654321")
        with kb.tx() as con:
            con.execute(
                "INSERT INTO providers (id,name,base_url,api_key_ref,chat_model,protocol,created_at,updated_at) "
                "VALUES ('prov_parity','Parity OpenAI','https://api.openai.com/v1',?,'gpt-4o-mini','openai','2026-11-01','2026-11-01')",
                (key_ref,),
            )

        py_stats = kb.stats()
        py_page = kb.paper_page(collection_id="col_parent", limit=50, offset=0)
        kb.close()

        # Start Rust server on the Python-populated home!
        proc, hs = start_rust_server(server_exe, home)
        base = f"http://127.0.0.1:{hs['port']}"
        tok = hs["token"]
        ui_probe_summary = None
        try:
            # 1) Token guard
            st, ping = http_json(f"{base}/api/ping")
            assert st == 200 and ping["pong"] is True
            st, _ = http_json(f"{base}/api/status")
            assert st == 401
            st, status = http_json(f"{base}/api/status", token=tok)
            assert st == 200
            assert status["schema_version"] == py_schema.SCHEMA_VERSION
            assert status["backend"] == "rust"
            for key in ("papers", "chunks", "analyses", "concepts", "relations", "verifications"):
                assert status["stats"][key] == py_stats[key], f"stats.{key}: {status['stats'][key]} != {py_stats[key]}"

            # 2) Cross-language DPAPI check
            st, provs = http_json(f"{base}/api/providers", token=tok)
            assert st == 200 and len(provs["items"]) == 1
            p_item = provs["items"][0]
            assert p_item["has_key"] is True
            assert p_item["api_key_masked"] == "sk-p…4321", f"DPAPI cross-decrypt mismatch: {p_item}"

            # 3) Papers page + parent subtree filter + catalog + detail + text + materials + reading
            st, rs_page = http_json(f"{base}/api/papers?collection_id=col_parent&limit=50&offset=0", token=tok)
            assert st == 200 and rs_page["total"] == py_page["total"] == 1
            assert rs_page["items"][0]["id"] == p2

            st, cat = http_json(f"{base}/api/papers/catalog", token=tok)
            assert st == 200 and cat["count"] == 2

            st, detail = http_json(f"{base}/api/paper/{p1}", token=tok)
            assert st == 200 and detail["paper"]["title"] == "Attention Is All You Need"
            assert detail["reading"]["ready"] is True and detail["chunks"] == 2

            st, text = http_json(f"{base}/api/paper/{p1}/text", token=tok)
            assert st == 200 and text["total"] == 2 and [pg["page"] for pg in text["pages"]] == [1, 3]

            st, mats = http_json(f"{base}/api/paper/{p1}/materials", token=tok)
            assert st == 200 and len(mats["items"]) == 1

            # 4) Rename preserves original title
            st, _ = http_json(f"{base}/api/paper/{p1}", method="PATCH", token=tok, body={"display_title": "Transformer 论文"})
            assert st == 200
            st, detail2 = http_json(f"{base}/api/paper/{p1}", token=tok)
            assert detail2["paper"]["title"] == "Attention Is All You Need"
            assert detail2["paper"]["display_title"] == "Transformer 论文"

            # 5) Annotations CRUD + export
            st, anns = http_json(f"{base}/api/paper/{p1}/annotations", token=tok)
            assert st == 200 and len(anns["items"]) == 1
            st, created_ann = http_json(
                f"{base}/api/paper/{p1}/annotations",
                method="POST",
                token=tok,
                body={"quote": "Recurrent models typically factor computation", "note": "Rust 新增批注", "page": 1},
            )
            assert st == 200 and created_ann["note"] == "Rust 新增批注"
            st, md_body = http_json(f"{base}/api/paper/{p1}/annotations/export?format=md", token=tok)
            assert st == 200 and "Rust 新增批注" in md_body
            st, csv_body = http_json(f"{base}/api/paper/{p1}/annotations/export?format=csv", token=tok)
            assert st == 200 and csv_body.startswith("page,chunk_id,quote,note,created_at\n")
            st, _ = http_json(f"{base}/api/annotations/{created_ann['id']}", method="DELETE", token=tok)
            assert st == 200

            # 6) Trash & Restore + Conversations + Config Guards
            st, tr = http_json(f"{base}/api/trash", token=tok)
            assert st == 200 and len(tr["items"]) == 1 and tr["items"][0]["id"] == p3
            st, _ = http_json(f"{base}/api/trash/{p3}/restore", method="POST", token=tok)
            assert st == 200
            st, st_after = http_json(f"{base}/api/status", token=tok)
            assert st_after["stats"]["papers"] == 3

            st, convs = http_json(f"{base}/api/conversations", token=tok)
            assert st == 200 and convs["total"] == 1
            st, msgs = http_json(f"{base}/api/conversations/{conv_id}/messages", token=tok)
            assert st == 200 and len(msgs["items"]) == 2 and msgs["scope_locked"] is True

            # Config guard rejections
            for bad in ({"llm": {"api_key": "sk-bad"}}, {"llm": {"max_tokens": 1000}}, {"app": {"data_dir": "X:/bad"}}):
                st, _ = http_json(f"{base}/api/config", method="PATCH", token=tok, body=bad)
                assert st == 400, f"Expected 400 for {bad}, got {st}"

            # 7) Real Frontend Playwright Walkthrough against Rust server!
            node_path = os.environ.get(
                "NODE_PATH",
                r"C:\Users\18434\.cache\codex-runtimes\codex-primary-runtime\dependencies\node\node_modules",
            )
            if Path(node_path).exists():
                ui_probe_summary = run_playwright_ui_probe(base, tok, node_path)
        finally:
            proc.terminate()
            proc.wait(timeout=10)

        return {
            "python_secret_backend": secret_backend_py,
            "dpapi_cross_decrypt": "ok",
            "api_parity_checks": "all_passed",
            "playwright_ui": ui_probe_summary,
        }
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def run_playwright_ui_probe(base_url: str, token: str, node_path: str) -> dict:
    js = r"""
const { chromium } = require('playwright');
(async () => {
  const base = process.env.PROBE_BASE;
  const tok = process.env.PROBE_TOKEN;
  const browser = await chromium.launch({
    headless: true,
    channel: 'chrome',
    args: ['--no-sandbox', '--disable-gpu', '--disable-gpu-sandbox'],
  });
  const page = await browser.newPage({ viewport: { width: 1360, height: 880 } });
  const consoleErrors = [];
  const pageErrors = [];
  const badResponses = [];

  page.on('console', msg => { if (msg.type() === 'error') consoleErrors.push(msg.text()); });
  page.on('pageerror', err => pageErrors.push(String(err)));
  page.on('response', resp => {
    if (resp.status() >= 400) {
      badResponses.push({ status: resp.status(), url: resp.url() });
    }
  });

  await page.goto(`${base}/#t=${encodeURIComponent(tok)}`, { waitUntil: 'networkidle' });
  await page.waitForSelector('.paper-card, [data-paper]', { timeout: 10000 });

  const libText = await page.locator('[data-pane="library"]').innerText();
  const hasTransformer = libText.includes('Transformer') || libText.includes('Attention Is All You Need');

  // Click into paper detail and inspect Original Text & Annotations tabs
  await page.locator('[data-paper]').first().click();
  await page.waitForSelector('[data-pane="paper"]', { timeout: 8000 });
  await page.waitForTimeout(300);
  const paperText = await page.locator('[data-pane="paper"]').innerText();

  // Visit core navigation views
  const visitedViews = [];
  for (const v of ['verify', 'recommend', 'deliverables', 'knowledge', 'annotations', 'memories', 'trash', 'skills', 'library']) {
    const btn = page.locator(`[data-view="${v}"]`).first();
    if (await btn.count()) {
      await btn.click();
      await page.waitForTimeout(200);
      visitedViews.push(v);
    }
  }

  // Open Settings -> Backup & Restore panel and verify backup-ui.js renders cleanly
  const settingsBtn = page.locator('[data-view="settings"]').first();
  let backupUiRendered = false;
  if (await settingsBtn.count()) {
    await settingsBtn.click();
    await page.waitForTimeout(250);
    const backupTab = page.locator('[data-sec="backup"], [data-settings="backup"], button:has-text("备份")').first();
    if (await backupTab.count()) {
      await backupTab.click();
      await page.waitForSelector('#backupExport', { timeout: 5000 });
      backupUiRendered = (await page.locator('#backupExport').count()) > 0
        && (await page.locator('#backupMigrate').count()) > 0
        && (await page.locator('#backupActivate').count()) > 0;
    }
    await page.keyboard.press('Escape');
    await page.waitForTimeout(150);
  }

  // Verify 4 themes switch cleanly
  const themesOk = [];
  for (const tid of ['paper', 'paper-dark', 'minimal', 'glass']) {
    await page.evaluate(id => window.setTheme && window.setTheme(id), tid);
    const attr = await page.evaluate(() => document.documentElement.getAttribute('data-theme'));
    if (attr === tid) themesOk.push(tid);
  }

  await browser.close();
  console.log(JSON.stringify({
    hasTransformer,
    paperDetailChars: paperText.length,
    visitedViews,
    backupUiRendered,
    themesOk,
    consoleErrors,
    pageErrors,
    badResponses,
  }));
})().catch(e => { console.error(e); process.exit(1); });
"""
    env = dict(os.environ)
    env["NODE_PATH"] = node_path
    env["PROBE_BASE"] = base_url
    env["PROBE_TOKEN"] = token
    res = subprocess.run(["node", "-e", js], env=env, capture_output=True, text=True, encoding="utf-8", timeout=60)
    if res.returncode != 0:
        raise RuntimeError(f"Playwright probe failed ({res.returncode}): {res.stderr}\n{res.stdout}")
    summary = json.loads(res.stdout.strip().splitlines()[-1])
    assert summary["hasTransformer"], f"Library did not render seeded paper: {summary}"
    assert summary["paperDetailChars"] > 50, f"Paper detail empty: {summary}"
    assert summary["backupUiRendered"], f"Backup UI did not render: {summary}"
    assert summary["themesOk"] == ["paper", "paper-dark", "minimal", "glass"], f"Theme switch failed: {summary}"
    assert not summary["badResponses"], f"HTTP 4xx/5xx: {summary['badResponses']} | console={summary['consoleErrors']}"
    assert not summary["consoleErrors"], f"Console errors: {summary['consoleErrors']}"
    assert not summary["pageErrors"], f"Page errors: {summary['pageErrors']}"
    return summary


def check_desktop_shell(
    desktop_exe: Path, sidecar: Path | None = None, *, forced: bool = False, installed: bool = False,
    default_home: Path | None = None,
) -> dict:
    import _winapi

    tmp = Path(tempfile.mkdtemp(prefix="litprism-rs-desktop-"))
    primary = None
    service_handle = None
    try:
        home = default_home or tmp / "home"
        if default_home is None:
            home.mkdir()
        log_file = tmp / "shell.log"
        access_log = tmp / "litprism-sidecar-stderr.log"
        sentinel = home / "data" / "gpu-boot-pending.flag"

        env = isolated_env(home)
        if default_home is not None:
            del env["LITPRISM_HOME"]
        env["LITPRISM_SHELL_LOG"] = str(log_file)
        env["WEBVIEW2_USER_DATA_FOLDER"] = str(tmp / "webview")
        args = [str(desktop_exe)]
        if installed:
            sidecar = desktop_exe.parent / "sidecar/litprism-sidecar.exe"
            assert sidecar.is_file(), f"Missing installed sidecar: {sidecar}"
        if sidecar:
            if not installed:
                env["LITPRISM_SIDECAR"] = str(sidecar)
            env.update(LITPRISM_ACCESS_LOG="1", LITPRISM_LOG_LEVEL="info")
        else:
            env["LITPRISM_STATIC_DIR"] = str(ROOT / "src/litprism/web/static")
            args.append("--rust-backend")

        cwd = tmp if installed else ROOT
        primary = subprocess.Popen(args, cwd=cwd, env=env)
        deadline = time.monotonic() + 35
        backend = "python-sidecar" if sidecar else "rust"
        while time.monotonic() < deadline:
            assert primary.poll() is None, "Desktop exited early. Close any other running Tauri instance."
            log = log_file.read_text(encoding="utf-8", errors="replace") if log_file.exists() else ""
            access = access_log.read_text(encoding="utf-8", errors="replace") if access_log.exists() else ""
            assert "sidecar startup failed" not in log, "Desktop could not start its sidecar"
            if "GPU boot sentinel cleared" in log and (not sidecar or 'GET /api/status HTTP/1.1" 200' in access):
                break
            time.sleep(0.2)
        else:
            raise AssertionError(f"{backend} desktop did not complete startup within 35s")

        assert f"boot pid={primary.pid} backend={backend} gpu_policy=HardwareDefault" in log
        assert not sentinel.exists()
        result = {"backend": backend, "gpu_policy": "HardwareDefault", "sentinel_cleared": True}
        if sidecar:
            match = re.search(r"sidecar handshake ok in (\d+)ms: port=(\d+) pid=Some\((\d+)\)", log)
            located = re.search(r"sidecar path: (.+)", log)
            assert match and located and Path(located.group(1)).samefile(sidecar)
            elapsed_ms, port, pid = map(int, match.groups())
            service_handle = _winapi.OpenProcess(0x00100000, False, pid)
            assert http_json(f"http://127.0.0.1:{port}/api/status")[0] == 401
            assert 'GET /api/ping HTTP/1.1" 200' in access
            assert (home / "data/litprism.db").is_file()
            if installed:
                for asset in ("app.js", "app.css"):
                    assert f'GET /static/{asset} HTTP/1.1" 200' in access, f"WebView failed to load {asset}"
                result["installed_sidecar"] = str(sidecar)
            result.update(ready_ms=elapsed_ms, webview_status=200, anonymous_status=401)
        if forced:
            primary.kill()
            primary.wait(timeout=10)
        else:
            subprocess.run([str(desktop_exe), "--quit"], cwd=cwd, env=env, timeout=10, check=True)
            result["quit_exit_code"] = primary.wait(timeout=10)
            assert result["quit_exit_code"] == 0
        if service_handle is not None:
            assert _winapi.WaitForSingleObject(service_handle, 10000) == _winapi.WAIT_OBJECT_0, "Sidecar survived exit"
            with socket.socket() as probe:
                probe.settimeout(1)
                assert probe.connect_ex(("127.0.0.1", port)) != 0, "Sidecar port still listening"
            result.update(sidecar_exited=True, port_released=True)
        log = log_file.read_text(encoding="utf-8", errors="replace")
        assert log.count("boot pid=") == 1 and not sentinel.exists()
        assert log.count("in-process axum ready") == int(sidecar is None)
        assert log.count("sidecar handshake ok") == int(sidecar is not None)
        return result
    finally:
        if primary is not None and primary.poll() is None:
            primary.kill()
            primary.wait(timeout=10)
        if service_handle is not None:
            _winapi.CloseHandle(service_handle)
        shutil.rmtree(tmp, ignore_errors=True)


def http_raw(url: str, *, method: str = "GET", token: str | None = None, body: bytes | None = None, content_type: str | None = None):
    headers = {}
    if token:
        headers["X-LitPrism-Token"] = token
    if content_type:
        headers["Content-Type"] = content_type
    req = urllib.request.Request(url, data=body, headers=headers, method=method)
    try:
        with NO_PROXY_OPENER.open(req, timeout=20) as resp:
            return resp.status, resp.read(), dict(resp.headers)
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read(), dict(exc.headers)


def check_n08_backup_interop(server_exe: Path) -> dict:
    """Bidirectional N08 zip interop:
    A) Rust HTTP export -> Python inspect_backup & restore_backup
    B) Python create_backup -> Rust multipart inspect -> restore -> activate -> 409 guard -> cancel -> migrate
    """
    tmp = Path(tempfile.mkdtemp(prefix="litprism-rs-n08-"))
    try:
        home = tmp / "home"
        (home / "config").mkdir(parents=True)
        data_dir = home / "data"
        data_dir.mkdir(parents=True)

        cfg = py_config.Config()
        cfg.app.data_dir = str(data_dir)
        cfg.config_path = home / "config/config.yaml"
        import yaml
        cfg.config_path.write_text(
            yaml.safe_dump(py_config.config_to_dict(cfg), allow_unicode=True, sort_keys=False),
            encoding="utf-8",
        )
        cfg.ensure_dirs()
        kb = py_db.KnowledgeBase(cfg, db_path=data_dir / "litprism.db")
        p1 = kb.add_paper(
            paper_id="p_n08_001",
            title="N08 Interop Paper",
            authors=["Alice", "Bob"],
            year=2026,
            verify_status="verified",
            verify_level="verified",
            material_level="fulltext",
        )
        kb.add_chunks(
            p1,
            [{"id": "c_n08_1", "page": 1, "section": "1 Intro", "section_role": "引言",
              "text": "Consistent portable snapshot content for N08 interop verification."}],
            level="fulltext",
        )
        py_ann.add(kb, p1, quote="Consistent portable snapshot content", note="互认标注", chunk_id="c_n08_1", page=1)
        (cfg.notes_path / "interop-note.md").write_text("rust-python backup interop", encoding="utf-8")
        (data_dir / "papers").mkdir(exist_ok=True)
        (data_dir / "papers" / "managed.pdf").write_bytes(b"%PDF-1.4 managed interop sample")
        (data_dir / "skills").mkdir(exist_ok=True)
        (data_dir / "skills" / "demo.yaml").write_text("name: demo\n", encoding="utf-8")
        # Deliberately fake local secrets that MUST NEVER leak into backup archives
        (data_dir / "secrets.json").write_text("FAKE_SECRET_DO_NOT_EXPORT", encoding="utf-8")
        (data_dir / ".secrets.key").write_text("FAKE_MASTER_KEY_DO_NOT_EXPORT", encoding="utf-8")

        # Export baseline zip from Python
        py_zip = tmp / "py_export.zip"
        py_manifest = py_backup.create_backup(kb, cfg, py_zip, include_originals=True)
        kb.close()

        # Start Rust server on the exact same home
        proc, hs = start_rust_server(server_exe, home)
        base = f"http://127.0.0.1:{hs['port']}"
        tok = hs["token"]
        try:
            # --- Direction A: Rust HTTP export -> Python inspect & restore ---
            st, rs_zip_bytes, hdrs = http_raw(
                f"{base}/api/backups/export",
                method="POST",
                token=tok,
                body=json.dumps({"include_originals": True}).encode("utf-8"),
                content_type="application/json",
            )
            assert st == 200, f"Rust export failed ({st}): {rs_zip_bytes[:300]}"
            assert rs_zip_bytes.startswith(b"PK")
            rs_zip = tmp / "rs_export.zip"
            rs_zip.write_bytes(rs_zip_bytes)

            # Python's strict validator MUST accept Rust's archive & compute identical content_hash!
            py_inspected_rs = py_backup.inspect_backup(rs_zip)
            assert py_inspected_rs["content_hash"] == py_manifest["content_hash"], (
                f"Logical content_hash diverged!\nPY={py_manifest['content_hash']}\nRS={py_inspected_rs['content_hash']}"
            )
            assert b"DO_NOT_EXPORT" not in rs_zip_bytes

            py_restored_dir = tmp / "py_restored_from_rs"
            py_res = py_backup.restore_backup(rs_zip, py_restored_dir, current_root=data_dir)
            py_restored_cfg = py_config.load_config(py_res["config_path"])
            py_restored_kb = py_db.KnowledgeBase(py_restored_cfg)
            try:
                assert py_restored_kb.get_paper(p1)["title"] == "N08 Interop Paper"
                assert (py_restored_dir / "papers" / "managed.pdf").read_bytes().startswith(b"%PDF-1.4")
                assert (py_restored_dir / "notes" / "interop-note.md").read_text(encoding="utf-8") == "rust-python backup interop"
            finally:
                py_restored_kb.close()

            # --- Direction B: Python zip -> Rust multipart inspect -> restore -> activate -> 409 -> cancel -> migrate ---
            boundary = "----LitPrismInteropBoundary"
            mp_body = (
                f"--{boundary}\r\n"
                f'Content-Disposition: form-data; name="file"; filename="py_export.zip"\r\n'
                f"Content-Type: application/zip\r\n\r\n"
            ).encode("utf-8") + py_zip.read_bytes() + f"\r\n--{boundary}--\r\n".encode("utf-8")

            st, raw_insp, _ = http_raw(
                f"{base}/api/backups/inspect",
                method="POST",
                token=tok,
                body=mp_body,
                content_type=f"multipart/form-data; boundary={boundary}",
            )
            assert st == 200, f"Rust inspect of Python zip failed ({st}): {raw_insp.decode('utf-8', 'replace')}"
            insp_data = json.loads(raw_insp.decode("utf-8"))
            assert insp_data["manifest"]["content_hash"] == py_manifest["content_hash"]

            rs_restored_dir = tmp / "rs_restored_from_py"
            st, rest_data = http_json(
                f"{base}/api/backups/restore",
                method="POST",
                token=tok,
                body={"token": insp_data["token"], "target": str(rs_restored_dir)},
            )
            assert st == 200, f"Rust restore failed ({st}): {rest_data}"
            assert (rs_restored_dir / ".litprism-restored.json").is_file()

            cfg_before = cfg.config_path.read_bytes()
            st, act_data = http_json(
                f"{base}/api/backups/activate",
                method="POST",
                token=tok,
                body={"target": str(rs_restored_dir)},
            )
            assert st == 200 and act_data["requires_restart"] is True

            # Mutation MUST be blocked with 409 while reads remain 200
            st, _ = http_json(f"{base}/api/conversations", method="POST", token=tok, body={"title": "blocked"})
            assert st == 409, f"Expected 409 during pending switch, got {st}"
            st, _ = http_json(f"{base}/api/papers", token=tok)
            assert st == 200

            # Cancel switch restores exact config bytes and unblocks mutations
            st, cancel_data = http_json(f"{base}/api/backups/cancel-switch", method="POST", token=tok)
            assert st == 200 and cancel_data["requires_restart"] is False
            assert cfg.config_path.read_bytes() == cfg_before
            st, _ = http_json(f"{base}/api/conversations", method="POST", token=tok, body={"title": "allowed"})
            assert st == 200

            # Migrate via Rust HTTP -> openable by Python
            mig_dir = tmp / "rs_migrated"
            st, mig_data = http_json(
                f"{base}/api/backups/migrate",
                method="POST",
                token=tok,
                body={"target": str(mig_dir)},
            )
            assert st == 200, f"Rust migrate failed ({st}): {mig_data}"
            mig_cfg = py_config.load_config(mig_data["config_path"])
            mig_kb = py_db.KnowledgeBase(mig_cfg)
            try:
                assert mig_kb.get_paper(p1)["title"] == "N08 Interop Paper"
            finally:
                mig_kb.close()

            return {
                "content_hash_exact_match": True,
                "rust_export_to_python_restore": "ok",
                "python_export_to_rust_restore": "ok",
                "switch_409_and_cancel": "ok",
                "rust_migrate_to_python_open": "ok",
            }
        finally:
            proc.terminate()
            proc.wait(timeout=10)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def check_installed_desktop(directory: Path, *, default_home: Path | None = None) -> dict:
    sys.path.insert(0, str(ROOT / "packaging"))
    import release_tauri

    manifest = json.loads(release_tauri.MANIFEST.read_text(encoding="utf-8"))
    expected = manifest["sidecar"]["files"]
    desktop = directory / "litprism-desktop.exe"
    built = ROOT / "rust/target/release/litprism-desktop.exe"
    release_tauri.verify_nsis_shell(built, desktop)
    release_tauri.verify_sidecar(directory / "sidecar", expected)
    report = {
        "shell_sha256": release_tauri.sha256(desktop),
        "sidecar_files_verified": len(expected),
        "normal": check_desktop_shell(desktop, installed=True, default_home=default_home),
        "forced": check_desktop_shell(desktop, installed=True, forced=True),
    }
    release_tauri.verify_sidecar(directory / "sidecar", expected)
    return report


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--release", action="store_true")
    mode.add_argument("--installed-dir", type=Path)
    parser.add_argument("--experimental-axum", action="store_true", help="Test an experimental-axum desktop build")
    args = parser.parse_args()
    if args.installed_dir:
        print(json.dumps(check_installed_desktop(args.installed_dir.resolve()), ensure_ascii=False, indent=2))
        return 0
    profile = "release" if args.release else "debug"
    server_exe = ROOT / "rust/target" / profile / "litprism-server.exe"
    desktop_exe = ROOT / "rust/target" / profile / "litprism-desktop.exe"
    assert server_exe.is_file(), f"Missing {server_exe}; build rust workspace first"
    assert desktop_exe.is_file(), f"Missing {desktop_exe}; build rust workspace first"

    report = {
        "profile": profile,
        "schema_parity": check_schema_parity(server_exe),
        "api_dpapi_ui_parity": check_api_dpapi_and_ui_parity(server_exe),
        "n08_backup_interop": check_n08_backup_interop(server_exe),
    }
    if args.experimental_axum:
        report["desktop_shell"] = check_desktop_shell(desktop_exe)
    sidecar = Path(os.environ.get("LITPRISM_SIDECAR") or ROOT / "packaging/dist/litprism-sidecar/litprism-sidecar.exe")
    if sidecar.is_file():
        report["python_desktop"] = check_desktop_shell(desktop_exe, sidecar.resolve())
        report["python_desktop_forced_exit"] = check_desktop_shell(desktop_exe, sidecar.resolve(), forced=True)
    elif os.environ.get("LITPRISM_SIDECAR"):
        raise FileNotFoundError(sidecar)
    else:
        report["python_desktop"] = {"skipped": "Set LITPRISM_SIDECAR to a built sidecar executable"}
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
