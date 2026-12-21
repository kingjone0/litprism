"""Reproducible test sample corpus generator + real-browser multi-flow E2E acceptance.

Runs against the REAL packaged Tauri onedir sidecar (default:
packaging/dist/litprism-sidecar/litprism-sidecar.exe) in an isolated temp
LITPRISM_HOME with a local loopback OpenAI-compatible fixture (zero external
calls, zero user data touched).

Covers:
  - Deterministic synthetic sample corpus (Chinese+space PDF, multi-page table
    PDF, short incomplete PDF, duplicate PDF, Markdown note) + manifest.
  - Real academic PDF parse stress test (sample_papers/1706.03762.pdf,
    1810.04805.pdf, 2005.14165.pdf when present) via packaged upload API.
  - 8 full browser-driven user workflows via tools/check_e2e_sample_flows.cjs.
  - Restart against N08-restored directory verifying data retention & no mock
    fallback when secrets are absent.
  - Coexistence banner verification against a legacy-flagged launch URL.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pymupdf
import requests

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SIDECAR = ROOT / "packaging/dist/litprism-sidecar/litprism-sidecar.exe"
SAMPLE_API_KEY = "sk-e2e-acceptance-dpapi-fixture-2026"
KNOWLEDGE_MARKER = "OrchidVerifiedFact: accuracy improved from 89.1% to 92.4%."


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def build_sample_corpus(out_dir: Path) -> dict:
    """Create a reproducible multi-scenario corpus for offline E2E testing."""
    out_dir.mkdir(parents=True, exist_ok=True)
    specs = []

    # 1. Chinese + English title with spaces, structured sections, numeric results.
    pdf1_name = "01-中文空格研究 样本A.pdf"
    with pymupdf.open() as doc:
        doc.set_metadata({"title": "OrchidAlpha Attention Efficiency Study"})
        pages_text = [
            (
                "OrchidAlpha Attention Efficiency Study",
                "1. Introduction\n"
                "We study OrchidAlpha attention efficiency across long academic sequences. "
                "The baseline achieves 89.1% accuracy while OrchidAlpha achieves 92.4% accuracy on Benchmark X. "
                "We evaluate robustness under strict fixed context windows and reproducible seeds. "
                * 4,
            ),
            (
                "2. Methodology and Experiment Design",
                "We replace quadratic global attention with sparse routed blocks and linear warmup. "
                "Experiments run on 3 independent seeds with batch size 64 and learning rate 3e-4. "
                "Table 1 reports baseline 89.1% versus OrchidAlpha 92.4% (+3.3 points). "
                * 4,
            ),
            (
                "3. Conclusions and Limitations",
                "OrchidAlpha reduces latency by 28% while improving accuracy to 92.4%. "
                "Limitations include lack of multilingual evaluation and no pre-training scaling ablation. "
                "OrchidAlpha requires explicit calibration when sequence length exceeds 16k tokens. "
                * 4,
            ),
        ]
        for heading, body in pages_text:
            page = doc.new_page()
            page.insert_text((48, 56), heading)
            page.insert_textbox((48, 92, 540, 760), body)
        pdf1_bytes = doc.tobytes()
    (out_dir / pdf1_name).write_bytes(pdf1_bytes)
    specs.append({
        "file": pdf1_name,
        "kind": "pdf",
        "pages": 3,
        "sha256": sha256_bytes(pdf1_bytes),
        "scenario": "Chinese+space filename, structured sections, numeric comparison (89.1% -> 92.4%)",
    })

    # 2. Multi-page table & equation study (5 pages) with MLM marker for scoped compare split.
    pdf2_name = "02-multipage-table-study.pdf"
    with pymupdf.open() as doc:
        doc.set_metadata({"title": "CobaltBeta Pretraining Table Study"})
        for pno in range(1, 6):
            page = doc.new_page()
            page.insert_text((48, 56), f"CobaltBeta Pretraining Table Study - Page {pno}")
            if pno == 1:
                body = (
                    "1. Abstract\n"
                    "CobaltBeta adopts two-stage pre-training and fine-tuning using MLM (15% mask ratio). "
                    "Across 11 evaluation tasks, CobaltBeta reaches 94.0% macro F1. "
                    "All experiments report standard deviations across 5 folds. "
                ) * 4
            elif pno in (2, 3):
                body = (
                    f"{pno}. Multi-page Table Section (Part {pno - 1})\n"
                    "Dataset | Baseline | CobaltBeta | Delta\n"
                    "TaskA   | 85.2%    | 90.1%      | +4.9\n"
                    "TaskB   | 88.0%    | 92.8%      | +4.8\n"
                    f"Footnote {pno}: Values computed on held-out dev split after calibration. "
                ) * 4
            elif pno == 4:
                body = (
                    "4. Ablation and Equations\n"
                    "Loss L = L_mlm + 0.5 * L_cons. Removing MLM drops score from 94.0% to 87.3%. "
                    "Two-stage fine-tuning only adds one output projection head over frozen layers. "
                ) * 4
            else:
                body = (
                    "5. Limitations\n"
                    "CobaltBeta depends on curated corpora and uses higher pre-training compute than OrchidAlpha. "
                    "Future work examines retrieval-augmented verification across multilingual benchmarks. "
                ) * 4
            page.insert_textbox((48, 92, 540, 760), body)
        pdf2_bytes = doc.tobytes()
    (out_dir / pdf2_name).write_bytes(pdf2_bytes)
    specs.append({
        "file": pdf2_name,
        "kind": "pdf",
        "pages": 5,
        "sha256": sha256_bytes(pdf2_bytes),
        "scenario": "5-page table/footnote/equation paper with explicit MLM pre-training",
    })

    # 3. Short minimal PDF without standard headings (triggers partial / section_coverage).
    pdf3_name = "03-short-incomplete-note.pdf"
    with pymupdf.open() as doc:
        doc.set_metadata({"title": "GammaShort Preliminary Memo"})
        for pno in range(1, 3):
            page = doc.new_page()
            page.insert_text((48, 56), f"GammaShort Preliminary Memo {pno}")
            page.insert_textbox(
                (48, 92, 540, 700),
                ("We note GammaShort preliminary observations without full section layout. "
                 f"Observation batch {pno} records steady convergence under small batch settings. ") * 8,
            )
        pdf3_bytes = doc.tobytes()
    (out_dir / pdf3_name).write_bytes(pdf3_bytes)
    specs.append({
        "file": pdf3_name,
        "kind": "pdf",
        "pages": 2,
        "sha256": sha256_bytes(pdf3_bytes),
        "scenario": "2-page unstructured memo expecting partial/section_coverage",
    })

    # 4. Exact duplicate of PDF 1.
    pdf4_name = "04-duplicate-of-01.pdf"
    (out_dir / pdf4_name).write_bytes(pdf1_bytes)
    specs.append({
        "file": pdf4_name,
        "kind": "pdf",
        "pages": 3,
        "sha256": sha256_bytes(pdf1_bytes),
        "scenario": "Byte-identical duplicate of 01 to verify dedup guard",
    })

    # 5. Markdown research note.
    md_name = "05-research-notes.md"
    md_bytes = (
        "# DeltaNote Reading Memo\n\n"
        "DeltaNote summarizes verification boundaries and offline citation checks. "
        "Sources must remain traceable to exact chunk IDs and physical pages. "
        * 12
    ).encode("utf-8")
    (out_dir / md_name).write_bytes(md_bytes)
    specs.append({
        "file": md_name,
        "kind": "markdown",
        "pages": 1,
        "sha256": sha256_bytes(md_bytes),
        "scenario": "Markdown import + verification guard",
    })

    manifest = {"generated_at": time.strftime("%Y-%m-%d %H:%M:%S"), "files": specs}
    (out_dir / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return manifest


def _first_source_quote(prompt: str, preferred_tag: str | None = None) -> tuple[str, str, int]:
    """Extract a real verbatim (tag, quote, page) substring from the model prompt."""
    # Prefer known clean sentences from our synthetic corpus so strict quote checks pass.
    known_phrases = [
        "We study OrchidAlpha attention efficiency across long academic sequences.",
        "The baseline achieves 89.1% accuracy while OrchidAlpha achieves 92.4% accuracy",
        "CobaltBeta adopts two-stage pre-training and fine-tuning using MLM",
    ]
    blocks = re.split(r"(?=\[P\d+\])", prompt)
    for phrase in known_phrases:
        for blk in blocks:
            hm = re.match(r"\[(P\d+)\]([^\n]*)\n(.*)", blk, re.S)
            if hm and phrase in hm.group(3):
                pm = re.search(r"p\.?\s*(\d+)", hm.group(2))
                return hm.group(1), phrase, int(pm.group(1)) if pm else 1
    for blk in blocks:
        hm = re.match(r"\[(P\d+)\]([^\n]*)\n(.*)", blk, re.S)
        if not hm:
            continue
        if preferred_tag and hm.group(1) != preferred_tag:
            continue
        body = hm.group(3).strip()
        if not body:
            continue
        line = next((ln.strip() for ln in body.splitlines() if len(ln.strip()) >= 20), body.splitlines()[0].strip())
        pm = re.search(r"p\.?\s*(\d+)", hm.group(2))
        return hm.group(1), line[:50], int(pm.group(1)) if pm else 1
    return "P1", "OrchidAlpha", 1


class SampleFixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _record_auth(self):
        auth = self.headers.get("Authorization") or ""
        with self.server.lock:
            self.server.auth_headers.append((self.command, self.path, auth))

    def reply(self, data, status=200):
        body = json.dumps(data, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self._record_auth()
        self.reply({"data": [{"id": "fixture", "context_length": 1000000, "max_output_tokens": 384000}]})

    def do_POST(self):
        self._record_auth()
        length = int(self.headers.get("Content-Length") or 0)
        req = json.loads(self.rfile.read(length))
        system = req["messages"][0]["content"]
        user = req["messages"][-1]["content"]

        if req.get("stream"):
            knowledge = re.search(r"\[(P\d+)\] 人工确认的知识条目", user)
            if knowledge:
                tag = knowledge.group(1)
                text = KNOWLEDGE_MARKER
                citation = tag
                quote = "accuracy improved from 89.1% to 92.4%"
            else:
                tag, quote, page = _first_source_quote(user)
                if "OrchidAlpha" in user and "OrchidAlpha" in quote:
                    text = "OrchidAlpha improves Benchmark X accuracy from 89.1% to 92.4%."
                else:
                    text = f"Grounded answer referencing verbatim evidence: {quote}."
                citation = f"{tag} p.{page}"
            answer = {
                "answer_units": [
                    {
                        "text": f"{text} [{citation}]",
                        "subject": "Acceptance Fixture",
                        "basis": "direct",
                        "sources": [tag],
                        "quotes": [{"source": tag, "quote": quote}],
                    }
                ]
            }
            wire = json.dumps(answer, ensure_ascii=False)
            split = max(10, len(wire) // 2)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream; charset=utf-8")
            self.end_headers()
            for part in (wire[:split], wire[split:]):
                event = {"choices": [{"index": 0, "delta": {"content": part}}]}
                self.wfile.write(("data: " + json.dumps(event, ensure_ascii=False) + "\n\n").encode("utf-8"))
                self.wfile.flush()
                if not self.server.stream_release.wait(20):
                    return
            self.wfile.write(
                b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n'
            )
            return

        if "仅比较给定原文" in system:
            with self.server.lock:
                self.server.compare_generations += 1
            # Map D1/D2 tags cleanly from prompt headers (fallback to first/last tags).
            all_tags = re.findall(r"\[(P\d+)\]", user)
            d1_match = re.findall(r"\[(P\d+)\][^\n]*(?:D1|OrchidAlpha)", user)
            d2_match = re.findall(r"\[(P\d+)\][^\n]*(?:D2|CobaltBeta)", user)
            t1 = d1_match[0] if d1_match else (all_tags[0] if all_tags else "P1")
            t2 = d2_match[0] if d2_match else (all_tags[-1] if all_tags else "P1")
            # Emit a mixed divergence claim so compare-v2-scoped-clauses splits D1 absence vs D2 MLM!
            result = {
                "summary": f"Both studies report strong accuracy improvements [{t1} p.1][{t2} p.1].",
                "convergence": [f"Both evaluate benchmark accuracy [{t1} p.1][{t2} p.1]."],
                "divergence": [
                    f"预训练任务不同：D1 的已提供材料未说明预训练任务；D2 报告采用 MLM（15% mask ratio）[{t2} p.1]。"
                ],
                "dimensions": [
                    {
                        "dimension": "Headline metric",
                        "values": {
                            "D1": f"OrchidAlpha reaches 92.4% accuracy [{t1} p.1].",
                            "D2": f"CobaltBeta reaches 94.0% macro F1 [{t2} p.1].",
                        },
                    }
                ],
            }
        elif "field_evidence" in system:
            with self.server.lock:
                self.server.analysis_generations += 1
            fields = [
                "research_question",
                "methodology",
                "experiment_design",
                "key_conclusions",
                "innovations",
                "limitations",
            ]
            tags = re.findall(r"\[(P\d+)\]", user) or ["P1"]
            result = {}
            for idx, field in enumerate(fields):
                tag = tags[idx % len(tags)]
                result[field] = f"{field}: verified fixture finding [{tag}]"
        elif "Review one claim" in system:
            with self.server.lock:
                if self.server.compare_generations and self.server.fail_compare_review_once:
                    self.server.fail_compare_review_once = False
                    self.server.compare_reviews += 1
                    self.reply({"error": "controlled compare review interruption"}, 503)
                    return
                if self.server.fail_analysis_review_once and not self.server.compare_generations:
                    self.server.fail_analysis_review_once = False
                    self.server.analysis_reviews += 1
                    self.reply({"error": "controlled analysis review interruption"}, 503)
                    return
                if self.server.compare_generations:
                    self.server.compare_reviews += 1
                else:
                    self.server.analysis_reviews += 1
            claims = json.loads(user.splitlines()[-1])["claims"]
            result = {
                "reviews": [
                    {
                        "id": c["id"],
                        "verdict": "supported",
                        "reason": "fixture verified",
                        "evidence": c["candidate_sources"][:1],
                    }
                    for c in claims
                ]
            }
        elif "differences" in system or "跨批" in system or "reconcile" in system.lower():
            result = {"differences": []}
        else:
            result = {"terms": ["OrchidAlpha", "CobaltBeta"]}
        self.reply({"choices": [{"message": {"content": json.dumps(result, ensure_ascii=False)}, "finish_reason": "stop"}]})


@contextmanager
def launch_sidecar(exe: Path, home: Path, *, data_dir: Path | None = None):
    env = {k: v for k, v in os.environ.items() if not k.startswith("LITPRISM_") and not k.endswith("_API_KEY")}
    env["NO_PROXY"] = "127.0.0.1,localhost"
    env["LITPRISM_HOME"] = str(home)
    proc = subprocess.Popen(
        [str(exe), "--port", "0"],
        env=env,
        cwd=str(home),
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    try:
        watchdog = threading.Timer(60, proc.kill)
        watchdog.start()
        try:
            line = proc.stdout.readline()
        finally:
            watchdog.cancel()
        if not line.startswith(b"LITPRISM_READY "):
            raise RuntimeError(f"Sidecar did not complete handshake (exit={proc.poll()})")
        ready = json.loads(line.removeprefix(b"LITPRISM_READY "))
        assert ready["pid"] == proc.pid and ready["port"] and ready["token"]
        base = f"http://127.0.0.1:{ready['port']}"
        with requests.Session() as sess:
            sess.trust_env = False
            sess.headers["X-LitPrism-Token"] = ready["token"]
            for _ in range(150):
                try:
                    if sess.get(base + "/api/ping", timeout=5).status_code == 200:
                        break
                except requests.ConnectionError:
                    time.sleep(0.1)
            else:
                raise TimeoutError("Sidecar /api/ping timed out")
            status = sess.get(base + "/api/status", timeout=10).json()
            expected_db = ((data_dir or (home / "data")) / "litprism.db").resolve()
            assert Path(status["stats"]["db_path"]).resolve() == expected_db, (status["stats"]["db_path"], expected_db)
            yield base, ready["token"], sess
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=10)
        if proc.stdout:
            proc.stdout.close()


def check_real_sample_pdfs(exe: Path) -> dict:
    """Parse real arXiv PDFs in sample_papers/ through the packaged sidecar."""
    pdfs = sorted((ROOT / "sample_papers").glob("*.pdf"))
    if not pdfs:
        return {"skipped": True, "reason": "sample_papers has no PDFs"}
    results = []
    with tempfile.TemporaryDirectory(prefix="litprism-realpdfs-") as td:
        home = Path(td).resolve()
        with launch_sidecar(exe, home) as (base, _token, sess):
            # Disable external network sources so verification goes straight to guard -> whitelist.
            sources = sess.get(base + "/api/status").json()["config"]["sources"]
            disabled = {k: {"enabled": False} for k, v in sources.items() if "enabled" in v}
            sess.patch(base + "/api/config", json={"sources": disabled}).raise_for_status()
            for pdf in pdfs:
                data = pdf.read_bytes()
                digest = sha256_bytes(data)
                with pymupdf.open(stream=data, filetype="pdf") as doc:
                    expected_pages = len(doc)
                t0 = time.monotonic()
                first = sess.post(
                    base + "/api/upload?analyze=false",
                    files={"files": (pdf.name, data, "application/pdf")},
                    timeout=120,
                ).json()["results"][0]
                if not first.get("ok") and first.get("title"):
                    sess.post(
                        base + "/api/whitelist",
                        json={"title": first["title"], "reason": "Offline real-PDF parse acceptance"},
                        timeout=30,
                    ).raise_for_status()
                    saved = sess.post(
                        base + "/api/upload?analyze=false",
                        files={"files": (pdf.name, data, "application/pdf")},
                        timeout=120,
                    ).json()["results"][0]
                else:
                    saved = first
                elapsed = round(time.monotonic() - t0, 2)
                assert saved.get("ok") and saved.get("paper_id") and saved.get("attachment_id"), saved
                text = sess.get(base + f"/api/paper/{saved['paper_id']}/text", timeout=60).json()
                pages = text["pages"]
                chunk_count = sum(len(p["chunks"]) for p in pages)
                att = sess.get(base + f"/api/paper/{saved['paper_id']}/attachments/{saved['attachment_id']}", timeout=60).content
                assert sha256_bytes(att) == digest
                # References / figure-only pages may legitimately yield no chunks; verify page bounds & non-empty chunks.
                page_nums = [p["page"] for p in pages]
                assert 1 <= len(pages) <= expected_pages and chunk_count > 0, (pdf.name, len(pages), expected_pages, chunk_count)
                assert all(1 <= pn <= expected_pages for pn in page_nums), page_nums
                results.append({
                    "file": pdf.name,
                    "bytes": len(data),
                    "pdf_pages": expected_pages,
                    "indexed_pages": len(pages),
                    "chunks": chunk_count,
                    "sha256_match": True,
                    "import_seconds": elapsed,
                })
                print(
                    f"   Real PDF OK: {pdf.name} ({len(pages)}/{expected_pages}p indexed, {chunk_count} chunks, {elapsed}s)",
                    flush=True,
                )
    return {"skipped": False, "items": results}


def main() -> int:
    if not __debug__:
        raise SystemExit("Acceptance requires Python assertions")
    parser = argparse.ArgumentParser(description="Multi-flow real-browser E2E acceptance on packaged sidecar")
    parser.add_argument("--sidecar", type=Path, default=DEFAULT_SIDECAR)
    parser.add_argument("--output", type=Path, default=ROOT / "_selftest.acceptance-20261220")
    args = parser.parse_args()

    exe = args.sidecar.resolve()
    if not exe.is_file():
        raise SystemExit(f"Missing sidecar: {exe}")
    out_dir = args.output.resolve()
    shots_dir = out_dir / "shots"
    corpus_dir = out_dir / "corpus"
    shots_dir.mkdir(parents=True, exist_ok=True)

    print("== 1/4 Generate deterministic sample corpus ==", flush=True)
    manifest = build_sample_corpus(corpus_dir)
    print(f"   Generated {len(manifest['files'])} files in {corpus_dir}", flush=True)

    print("== 2/4 Stress-test real arXiv PDFs through packaged sidecar ==", flush=True)
    real_pdfs = check_real_sample_pdfs(exe)

    print("== 3/4 Run 8 browser-driven E2E flows on packaged sidecar ==", flush=True)
    summary = {}
    with tempfile.TemporaryDirectory(prefix="litprism-e2e-") as td, ThreadingHTTPServer(
        ("127.0.0.1", 0), SampleFixture
    ) as provider:
        home = Path(td).resolve()
        provider.lock = threading.Lock()
        provider.auth_headers = []
        provider.stream_release = threading.Event()
        provider.analysis_generations = 0
        provider.analysis_reviews = 0
        provider.compare_generations = 0
        provider.compare_reviews = 0
        provider.fail_analysis_review_once = True
        provider.fail_compare_review_once = True
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        try:
            with launch_sidecar(exe, home) as (base, token, sess):
                node_env = dict(os.environ)
                node_env["LITPRISM_ACCEPTANCE_URL"] = base
                node_env["LITPRISM_ACCEPTANCE_TOKEN"] = token
                node_env["LITPRISM_FIXTURE_URL"] = f"http://127.0.0.1:{provider.server_port}/v1"
                node_env["LITPRISM_FIXTURE_KEY"] = SAMPLE_API_KEY
                node_env["LITPRISM_CORPUS_DIR"] = str(corpus_dir)
                node_env["LITPRISM_SHOTS_DIR"] = str(shots_dir)
                node_env["LITPRISM_KNOWLEDGE_MARKER"] = KNOWLEDGE_MARKER
                node_env["LITPRISM_HOME_DIR"] = str(home)
                state_file = out_dir / "browser-state.json"
                node_env["LITPRISM_STATE_FILE"] = str(state_file)
                # Keep stream barrier open after CJS signals via HTTP control? Simpler: release thread via flag file.
                release_flag = home / ".stream-release"
                node_env["LITPRISM_STREAM_RELEASE_FILE"] = str(release_flag)

                def watch_release():
                    while not provider.stream_release.is_set():
                        if release_flag.exists():
                            provider.stream_release.set()
                            return
                        time.sleep(0.05)

                threading.Thread(target=watch_release, daemon=True).start()
                rc = subprocess.run(
                    ["node", str(ROOT / "tools/check_e2e_sample_flows.cjs")],
                    cwd=str(ROOT),
                    env=node_env,
                    timeout=300,
                ).returncode
                if rc != 0:
                    raise SystemExit(f"Browser E2E suite failed (exit={rc})")
                browser_state = json.loads(state_file.read_text(encoding="utf-8"))
                with provider.lock:
                    auth_seen = [h for _, _, h in provider.auth_headers]
                    assert any(h == f"Bearer {SAMPLE_API_KEY}" for h in auth_seen), auth_seen
                    assert provider.compare_generations == 1, provider.compare_generations
                    fixture_stats = {
                        "analysis_generations": provider.analysis_generations,
                        "analysis_reviews": provider.analysis_reviews,
                        "compare_generations": provider.compare_generations,
                        "compare_reviews": provider.compare_reviews,
                        "dpapi_bearer_verified": True,
                    }
                summary["browser"] = browser_state
                summary["fixture"] = fixture_stats

            print("== 4/4 Restart packaged sidecar on N08-restored directory ==", flush=True)
            restored = Path(browser_state["restored_dir"])
            with launch_sidecar(exe, home, data_dir=restored) as (base2, _tok2, sess2):
                assert not sess2.get(base2 + "/api/backups/status").json()["requires_restart"]
                with closing(sqlite3.connect((restored / "litprism.db").as_uri() + "?mode=ro", uri=True)) as con:
                    assert con.execute("PRAGMA user_version").fetchone()[0] == 18
                    assert con.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
                    assert not con.execute("PRAGMA foreign_key_check").fetchall()
                papers = sess2.get(base2 + "/api/papers").json()["items"]
                assert len(papers) == 4, len(papers)  # 3 PDFs (dedup blocked 04) + 1 MD note
                # N08: secrets are not copied; missing secret must not fall back to mock.
                pv = sess2.get(base2 + "/api/providers").json()
                assert pv["secrets"]["count"] == 0 and not pv["items"][0]["has_key"]
                assert not (restored / "secrets.json").exists()
                summary["restored_restart_verified"] = True
                print("   Restart on N08-restored dir OK (4 papers, v18, integrity ok, 0 secrets)", flush=True)
        finally:
            provider.stream_release.set()
            provider.shutdown()

    report = {
        "sidecar": str(exe),
        "sidecar_sha256": sha256_bytes(exe.read_bytes()),
        "corpus": manifest,
        "real_sample_pdfs": real_pdfs,
        "e2e": summary,
    }
    report_path = out_dir / "acceptance-report.json"
    report_path.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"\nALL E2E SAMPLE FLOWS PASSED. Report: {report_path}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
