"""Black-box checks against an installed or unpacked Windows sidecar."""
import argparse
import hashlib
import io
import json
import os
import re
import sqlite3
import subprocess
import tempfile
import threading
import time
import zipfile
from contextlib import closing, contextmanager
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pymupdf
import requests


@dataclass(frozen=True)
class Paper:
    id: str
    attachment: str
    digest: str
    pages: int


@dataclass(frozen=True)
class Study:
    papers: list[Paper]
    analyses: list[str]
    chat: str
    followup: str
    comparison: str
    knowledge: str
    report: str
    annotation: str


KNOWLEDGE_TEXT = 'OrchidManualMarker: streamingfixture first complete.'


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, data, status=200):
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.end_headers()
        self.wfile.write(json.dumps(data).encode())

    def do_GET(self):
        self.reply({'data': [{'id': 'fixture'}]})

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        system = req['messages'][0]['content']
        if req.get('stream'):
            prompt = req['messages'][-1]['content']
            knowledge = re.search(r'\[(P\d+)\] 人工确认的知识条目', prompt)
            if knowledge:
                tag = knowledge.group(1)
                text = KNOWLEDGE_TEXT
                citation = tag
            else:
                tag = 'P1'
                text = 'streamingfixture first complete'
                citation = 'P1 p.1'
            answer = {'answer_units': [{'text': f'{text} [{citation}]', 'subject': 'Test study',
                                        'basis': 'direct', 'sources': [tag],
                                        'quotes': [{'source': tag, 'quote': text}]}]}
            wire = json.dumps(answer)
            split = wire.index('complete')
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            for part in (wire[:split], wire[split:]):
                event = {'choices': [{'index': 0, 'delta': {'content': part}}]}
                self.wfile.write(('data: ' + json.dumps(event) + '\n\n').encode())
                self.wfile.flush()
                if not self.server.release.wait(15):
                    return
            self.wfile.write(b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')
            return
        if '仅比较给定原文' in system:
            self.server.generations += 1
            result = {'summary': 'streamingfixture first complete [P1 p.1]', 'dimensions': []}
        elif 'field_evidence' in system:
            self.server.read_text += req['messages'][-1]['content']
            fields = ['research_question', 'methodology', 'experiment_design', 'key_conclusions',
                      'innovations', 'limitations']
            tags = re.findall(r'\[(P\d+)\]', req['messages'][-1]['content'])
            result = {}
            for index, field in enumerate(fields):
                tag = tags[index % len(tags)]
                result[field] = f'{field} streamingfixture first complete [{tag}]'
        elif 'Review one claim' in system:
            if self.server.generations:
                self.server.reviews += 1
            if self.server.generations and self.server.reviews == 1:
                self.reply({'error': 'controlled interruption'}, 503)
                return
            claims = json.loads(req['messages'][-1]['content'].splitlines()[-1])['claims']
            result = {'reviews': [dict(id=c['id'], verdict='supported', reason='fixture', evidence=c['candidate_sources'][:1])
                                  for c in claims]}
        else:
            result = {'terms': ['streamingfixture']}
        self.reply({'choices': [{'message': {'content': json.dumps(result)}, 'finish_reason': 'stop'}]})


@contextmanager
def backend(exe, home, *, data=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith('LITPRISM_') and not k.endswith('_API_KEY')}
    env['NO_PROXY'] = '127.0.0.1,localhost'
    if home != Path(env['LOCALAPPDATA']) / 'LitPrism':
        env['LITPRISM_HOME'] = str(home)
    elif env.get('RUNNER_ENVIRONMENT') != 'github-hosted':
        raise RuntimeError('Only an isolated GitHub runner may use the default application directory')
    proc = subprocess.Popen([str(exe), '--port', '0'], env=env, cwd=home, stdout=subprocess.PIPE,
                            creationflags=subprocess.CREATE_NO_WINDOW)
    try:
        watchdog = threading.Timer(45, proc.kill)
        watchdog.start()
        try:
            line = proc.stdout.readline()
        finally:
            watchdog.cancel()
        if not line.startswith(b'LITPRISM_READY '):
            raise RuntimeError('Packaged backend did not complete its startup handshake')
        ready = json.loads(line.removeprefix(b'LITPRISM_READY '))
        assert ready['pid'] == proc.pid and ready['token'] and ready['port']
        with requests.Session() as session:
            session.trust_env = False
            session.headers['X-LitPrism-Token'] = ready['token']

            def api(path, body=None, *, method=None, expected=200, **kwargs):
                response = session.request(method or ('POST' if body is not None or 'files' in kwargs else 'GET'),
                                           f"http://127.0.0.1:{ready['port']}/api/{path}", json=body,
                                           timeout=30, allow_redirects=False, **kwargs)
                assert response.status_code == expected, (path, response.status_code, response.text[:300])
                return response.json() if 'application/json' in response.headers.get('Content-Type', '') else response

            for _ in range(100):
                try:
                    api('ping')
                    break
                except requests.ConnectionError as exc:
                    if proc.poll() is not None:
                        raise RuntimeError('Backend exited before /api/ping') from exc
                    time.sleep(.1)
            else:
                raise TimeoutError('Packaged backend did not respond to /api/ping')
            api('status', headers={'X-LitPrism-Token': ''}, expected=401)
            assert Path(api('status')['stats']['db_path']).resolve() == (data or home / 'data') / 'litprism.db'
            yield api
    finally:
        proc.terminate()
        proc.wait(timeout=10)
        proc.stdout.close()


def wait_task(api, tid, expected='succeeded'):
    for _ in range(300):
        task = api('tasks/' + tid)
        if task['status'] not in ('queued', 'running', 'cancelling'):
            assert task['status'] == expected, (task['status'], task.get('error'))
            return task['result'] if expected == 'succeeded' else task
        time.sleep(.1)
    raise TimeoutError(tid)


def upload(api, title, pages):
    with pymupdf.open() as doc:
        doc.set_metadata({'title': title})
        for number in range(pages):
            page = doc.new_page()
            page.insert_text((50, 60), title)
            page.insert_textbox((50, 100, 530, 700), (f'We study streamingfixture first complete. {title} '
                                f'We propose method {number}. Results show consistent evidence. ') * 10)
        content = doc.tobytes()
    files = {'files': (title + '.pdf', content, 'application/pdf')}
    path = 'upload?analyze=false'
    first = api(path, files=files)['results'][0]
    assert not first['ok'] and first.get('title'), first
    api('whitelist', {'title': first['title'], 'reason': 'Synthetic local acceptance fixture'})
    saved = api(path, files=files)['results'][0]
    assert saved['ok'] and saved['attachment_id'], saved
    return Paper(saved['paper_id'], saved['attachment_id'], hashlib.sha256(content).hexdigest(), pages)


def analyze(api, paper, provider, expected):
    provider.read_text = ''
    receipt = api(f'paper/{paper.id}/analysis-runs', {'semantic_review': True, 'with_concepts': False})
    analysis = wait_task(api, receipt['task_id'])
    assert all(f'We propose method {number}' in provider.read_text for number in range(paper.pages))
    payload = api('paper/' + paper.id)['analysis']
    assert analysis['candidate_count'] == 6 and payload['_semantic_review']['supported'] == 6
    coverage = payload['_coverage']
    flags = {gate['name'] for unit in coverage['gates'] for gate in unit['results'] if not gate['ok']}
    print(f"{paper.pages} pages: {analysis['status']}, six candidates, flags={sorted(flags)}", flush=True)
    assert analysis['status'] == expected and not coverage['uncovered_units']
    assert flags == ({'section_coverage'} if expected == 'partial' else set())
    assert coverage['complete'] == (expected == 'completed')
    return analysis['id']


def check_stream(api, provider, paper_id):
    cid = api('conversations', {'scope': {'mode': 'strict', 'paper_ids': [paper_id]}})['id']
    path = f'conversations/{cid}/chat-runs'
    request = {'question': 'streamingfixture?', 'web_search': False, 'request_id': 'packaged-stream'}
    chat = api(path, request)
    rid = chat['run_id']
    with api(f'chat-runs/{rid}/events', stream=True) as events:
        for line in events.iter_lines(chunk_size=1):
            if line.startswith(b'data: '):
                event = json.loads(line[6:])
                if 'first' in event.get('text', '') + event.get('text_delta', ''):
                    assert not event['terminal']
                    messages = api(f'conversations/{cid}/messages')['items']
                    assert not any(message['role'] == 'assistant' for message in messages)
                    provider.release.set()
                    break
    assert provider.release.is_set(), 'No live draft'
    wait_task(api, chat['task_id'])
    assert api(path, request)['run_id'] == rid
    assert len(api(f'conversations/{cid}/messages')['items']) == 2
    return rid


def ask_about_knowledge(api):
    cid = api('conversations', {'title': 'Knowledge retrieval'})['id']
    chat = api(f'conversations/{cid}/chat-runs', {'question': 'OrchidManualMarker?', 'web_search': False,
                                                 'request_id': 'packaged-knowledge'})
    wait_task(api, chat['task_id'])
    return chat['run_id']


def verify_answer(api, rid, kind, source_id):
    result = api(f'chat-runs/{rid}/result')
    assert result['status'] == 'answered', result['status']
    message = result['assistant']
    assert message['citation_check']['passed'] and 'first complete' in message['content']
    link, = message['source_links']
    assert link['kind'] == kind and link['citable']
    source = api('evidence/' + link['ref'])
    if kind == 'paper':
        assert source['paper_id'] == source_id and source['page'] == 1
    else:
        assert source['id'] == source_id and KNOWLEDGE_TEXT in source['text']


def verify_study(api, study):
    for paper, run_id in zip(study.papers, study.analyses, strict=True):
        base = f'paper/{paper.id}'
        content = api(f'{base}/attachments/{paper.attachment}').content
        assert hashlib.sha256(content).hexdigest() == paper.digest
        pages = api(f'{base}/text')['pages']
        assert [page['page'] for page in pages] == list(range(1, paper.pages + 1))
        assert api(f'analysis-runs/{run_id}')['candidate_count'] == 6
        assert api(base)['analysis']['_analysis_run_id'] == run_id
    pid = study.papers[0].id
    note, = api(f'paper/{pid}/annotations')['items']
    assert note['id'] == study.annotation and note['note'] == 'Example annotation'
    assert 'Example annotation' in api(f'paper/{pid}/annotations/export').text
    verify_answer(api, study.chat, 'paper', pid)
    verify_answer(api, study.followup, 'knowledge', study.knowledge)
    report = api(f'compare-runs/{study.comparison}/result')['data']
    assert [p['id'] for p in report['_papers']] == [paper.id for paper in study.papers]
    review, = api('semantic-runs/' + report['_semantic_run_id'])['reviews']
    assert review['knowledge_id'] == study.knowledge and review['action'] == 'confirm'
    assert 'first complete' in api(f'deliverables/{study.report}/download').text
    with zipfile.ZipFile(io.BytesIO(api('deliverables-archive').content)) as archive:
        name, = archive.namelist()
        assert 'first complete' in archive.read(name).decode('utf-8')


def check_withdrawal(api, study):
    pid = study.papers[0].id
    api(f'paper/{pid}', method='DELETE')
    try:
        assert not api('evidence/' + study.knowledge)['citable']
        for rid in (study.chat, study.followup):
            reply = api(f'chat-runs/{rid}/result')
            assert reply['status'] == 'invalid_citation' and not reply['sources']
        api(f'compare-runs/{study.comparison}/result', expected=409)
        api(f'deliverables/{study.report}/download', expected=409)
        api('deliverables-archive', expected=409)
    finally:
        assert api(f'trash/{pid}/restore', {})['ok']
    verify_study(api, study)
    print('Source removal blocked dependent citations and exports; restoration revalidated them', flush=True)


def restore_and_switch(api, home):
    archive = api('backups/export', {'include_originals': True}).content
    with zipfile.ZipFile(io.BytesIO(archive)) as bundle:
        assert not any(Path(name).name in ('secrets.json', '.secrets.key') for name in bundle.namelist())
    preview = api('backups/inspect', files={'file': ('backup.zip', archive, 'application/zip')})
    restored = home / 'restored'
    request = {'token': preview['token'], 'target': str(restored)}
    saved = api('backups/restore', request)
    assert saved['content_hash'] == preview['manifest']['content_hash']
    api('backups/restore', request, expected=409)
    config = home / 'config/config.yaml'
    previous = config.read_bytes()
    target = {'target': str(restored)}
    switch = api('backups/activate', target)
    assert switch['requires_restart'] and Path(switch['pending_directory']) == restored
    assert Path(api('status')['stats']['db_path']) == home / 'data/litprism.db'
    api('conversations', {'title': 'must not be created'}, expected=409)
    assert not api('backups/cancel-switch', {})['requires_restart']
    assert config.read_bytes() == previous
    assert api('backups/activate', target)['requires_restart']
    return restored


def exercise(exe, home, provider):
    with backend(exe, home) as api:
        sources = api('status')['config']['sources']
        disabled = {name: {'enabled': False} for name, source in sources.items() if 'enabled' in source}
        assert {'crossref', 'openalex', 'arxiv'} <= disabled.keys()
        api('config', {'sources': disabled}, method='PATCH')
        assert not api('status')['sources']
        api('config', {'sources': {'crossref': {'enabled': True}}}, method='PATCH')
        assert api('status')['sources'] == ['crossref']
        api('config', {'sources': {'crossref': {'enabled': False}}}, method='PATCH')
        assert not api('status')['sources']
        print('Verification source changes applied without restart', flush=True)
        papers = [upload(api, 'Orchid Sequence Study', 2), upload(api, 'Cobalt Network Experiment', 4)]
        ids = [paper.id for paper in papers]
        assert len(set(ids)) == 2
        print('Two PDF imports and verification guards passed', flush=True)
        pid = api('providers', {'name': 'Offline', 'base_url': f'http://127.0.0.1:{provider.server_port}/v1',
                                'chat_model': 'fixture'})['id']
        if os.name == 'nt':
            assert api('providers')['secrets']['backend'] == 'dpapi'
        api(f'providers/{pid}/models', {'models': [{'model_id': 'fixture', 'window_tokens': 1000000,
                                                    'max_output_tokens': 384000}]}, method='PUT')
        api(f'providers/{pid}/active', {'model_id': 'fixture'})
        analyses = [analyze(api, papers[0], provider, 'partial'), analyze(api, papers[1], provider, 'completed')]
        chat = check_stream(api, provider, ids[0])
        verify_answer(api, chat, 'paper', ids[0])
        text = api(f'paper/{ids[0]}/text')
        chunk = text['pages'][0]['chunks'][0]
        quote = 'streamingfixture first complete'
        assert quote in chunk['text']
        annotation = api(f'paper/{ids[0]}/annotations', {'material_id': text['material_id'], 'page': 1,
                         'quote': quote, 'note': 'Example annotation', 'chunk_id': chunk['chunk_id']})
        print('Analysis and live streaming passed', flush=True)
        rid = api('tasks', {'operation': 'compare', 'args': {'refs': ids}})['id']
        assert wait_task(api, rid, 'failed')['retry_required']
        assert provider.generations == provider.reviews == 1
    with backend(exe, home) as api:
        path = f'compare-runs/{rid}/resume'
        api(path, {}, expected=409)
        api(path, {'retry_failed': True})
        result = wait_task(api, rid)
        assert provider.generations == 1 and provider.reviews == 2
        report = result['data']
        assert report['_citation_check']['passed'] and report['_semantic_review']['supported'] == 1
        review = 'semantic-runs/' + report['_semantic_run_id']
        digest = api(review)['analysis_hash']
        claim = report['_semantic_review']['items'][0]['id']
        knowledge = api(f'{review}/{claim}/review', {'analysis_hash': digest, 'action': 'confirm',
                        'reviewed_text': KNOWLEDGE_TEXT, 'note': 'Checked synthetic PDF page one'})
        assert knowledge['knowledge_id']
        followup = ask_about_knowledge(api)
        saved = api('deliverables', {'type': 'comparison', 'title': 'Fixture report',
                    'content': result['markdown'], 'citations': report['_citations'], 'model': report['_model'],
                    'source_scope': {'citation_check': report['_citation_check'],
                                     'semantic_run_id': report['_semantic_run_id']}})
        study = Study(papers, analyses, chat, followup, rid, knowledge['knowledge_id'], saved['id'], annotation['id'])
        verify_study(api, study)
        print('Restart, explicit retry, single generation and knowledge confirmation passed', flush=True)
        restored = restore_and_switch(api, home)
    with closing(sqlite3.connect((restored / 'litprism.db').as_uri() + '?mode=ro', uri=True)) as db:
        assert db.execute('PRAGMA integrity_check').fetchone()[0] == 'ok'
        assert not db.execute('PRAGMA foreign_key_check').fetchall()
        assert db.execute('SELECT count(*) FROM attachments').fetchone()[0] == 2
        assert db.execute('SELECT status FROM evidence_sources WHERE id=?', (study.knowledge,)).fetchone()[0] == 'manual_confirmed'
    with backend(exe, home, data=restored) as api:
        assert not api('backups/status')['requires_restart']
        verify_study(api, study)
        print('After activation and restart: original PDF bytes, annotations, analyses, both chats, '
              'comparison, reviewed knowledge and exports verified', flush=True)
        check_withdrawal(api, study)
    return study


def check_business(directory, *, runner_home=None):
    if runner_home is not None and runner_home != Path(os.environ['LOCALAPPDATA']) / 'LitPrism':
        raise RuntimeError('Unexpected installer data directory')
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(('127.0.0.1', 0), Fixture) as provider:
        provider.release = threading.Event()
        provider.read_text = ''
        provider.generations = provider.reviews = 0
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        try:
            return exercise(directory / 'sidecar/litprism-sidecar.exe', runner_home or Path(folder).resolve(), provider)
        finally:
            provider.release.set()
            provider.shutdown()


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Acceptance requires Python assertions')
    parser = argparse.ArgumentParser()
    parser.add_argument('directory', type=Path)
    check_business(parser.parse_args().directory.resolve())
