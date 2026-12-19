"""Black-box checks against an installed or unpacked Windows sidecar."""
import argparse
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import tempfile
import threading
import time
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pymupdf
import requests
import yaml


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
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            for part in ['{"answer":"streamingfixture first ', 'complete [P1 p.1]"}']:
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
def backend(exe, home):
    env = {k: v for k, v in os.environ.items() if not k.startswith('LITPRISM_')}
    env.update(LITPRISM_HOME=str(home), NO_PROXY='127.0.0.1,localhost')
    proc = subprocess.Popen([str(exe), '--port', '0'], env=env, cwd=home, stdout=subprocess.PIPE,
                            creationflags=subprocess.CREATE_NO_WINDOW)
    try:
        ready = json.loads(proc.stdout.readline().decode().removeprefix('LITPRISM_READY '))
        with requests.Session() as session:
            session.trust_env = False
            session.headers['X-LitPrism-Token'] = ready['token']

            def api(path, body=None, *, method=None, expected=200, **kwargs):
                response = session.request(method or ('POST' if body is not None or 'files' in kwargs else 'GET'),
                                           f"http://127.0.0.1:{ready['port']}/api/{path}", json=body,
                                           timeout=30, **kwargs)
                assert response.status_code == expected, (path, response.status_code, response.text[:300])
                return response.json() if 'application/json' in response.headers.get('Content-Type', '') else response

            for _ in range(100):
                try:
                    api('ping')
                    break
                except requests.ConnectionError:
                    time.sleep(.1)
            assert Path(api('status')['stats']['db_path']).resolve() == home / 'data/litprism.db'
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


def upload(api, title):
    with pymupdf.open() as doc:
        doc.set_metadata({'title': title})
        for number in range(2):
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
    return saved['paper_id']


def exercise(exe, home, provider):
    config = yaml.safe_load((exe.parent / '_internal/config/config.example.yaml').read_text(encoding='utf8'))
    for source in config['sources'].values():
        if isinstance(source, dict):
            source['enabled'] = False
    (home / 'config').mkdir()
    (home / 'config/config.yaml').write_text(yaml.safe_dump(config), encoding='utf8')
    with backend(exe, home) as api:
        ids = [upload(api, title) for title in ('Orchid Sequence Study', 'Cobalt Network Experiment')]
        assert len(set(ids)) == 2
        print('Two PDF imports and verification guards passed', flush=True)
        pid = api('providers', {'name': 'Offline', 'base_url': f'http://127.0.0.1:{provider.server_port}/v1',
                                'chat_model': 'fixture'})['id']
        api(f'providers/{pid}/models', {'models': [{'model_id': 'fixture', 'window_tokens': 1000000,
                                                    'max_output_tokens': 384000}]}, method='PUT')
        api(f'providers/{pid}/active', {'model_id': 'fixture'})
        receipt = api(f'paper/{ids[0]}/analysis-runs', {'semantic_review': True, 'with_concepts': False})
        analysis = wait_task(api, receipt['task_id'])
        assert analysis['status'] in ('completed', 'partial') and analysis['candidate_count'], analysis
        assert all(f'We propose method {number}' in provider.read_text for number in (0, 1))
        print('Analysis status:', analysis['status'], 'candidates:', analysis['candidate_count'], flush=True)
        payload = api('paper/' + ids[0])['analysis']
        assert analysis['candidate_count'] == 6 and payload['_semantic_review']['supported'] == 6
        flags = {gate['name'] for unit in payload['_coverage']['gates'] for gate in unit['results'] if not gate['ok']}
        assert flags <= {'section_coverage'} and not payload['_coverage']['uncovered_units'], flags
        print('Analysis flags:', sorted(flags), flush=True)
        cid = api('conversations', {'scope': {'mode': 'strict', 'paper_ids': ids[:1]}})['id']
        chat = api(f'conversations/{cid}/chat-runs', {'question': 'streamingfixture?', 'web_search': False,
                                                     'request_id': 'packaged-stream'})
        with api('chat-runs/' + chat['run_id'] + '/events', stream=True) as events:
            for line in events.iter_lines(chunk_size=1):
                if line.startswith(b'data: '):
                    event = json.loads(line[6:])
                    if 'first' in event.get('text', '') + event.get('text_delta', ''):
                        provider.release.set()
                        break
        assert provider.release.is_set(), 'No live draft'
        wait_task(api, chat['task_id'])
        assert 'first complete' in json.dumps(api('chat-runs/' + chat['run_id'] + '/result'))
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
                        'reviewed_text': 'streamingfixture first complete', 'note': 'Checked synthetic PDF page one'})
        assert knowledge['knowledge_id']
        print('Restart, explicit retry, single generation and knowledge confirmation passed', flush=True)
        archive = api('backups/export', {'include_originals': True}).content
        preview = api('backups/inspect', files={'file': ('backup.zip', archive, 'application/zip')})
        restored = home / 'restored'
        api('backups/restore', {'token': preview['token'], 'target': str(restored)})
        with closing(sqlite3.connect((restored / 'litprism.db').as_uri() + '?mode=ro', uri=True)) as db:
            assert db.execute('PRAGMA integrity_check').fetchone()[0] == 'ok'
            assert db.execute('SELECT count(*) FROM attachments').fetchone()[0] == 2
            for digest, in db.execute('SELECT sha256 FROM attachments'):
                blob = restored / 'attachments' / digest[:2] / digest
                assert hashlib.sha256(blob.read_bytes()).hexdigest() == digest
            assert db.execute('SELECT status FROM analysis_runs WHERE id=?', (analysis['id'],)).fetchone()[0] == analysis['status']
            assert db.execute('SELECT status FROM compare_runs WHERE id=?', (rid,)).fetchone()[0] == 'completed'
            assert db.execute('SELECT status FROM evidence_sources WHERE id=?', (knowledge['knowledge_id'],)).fetchone()[0] == 'manual_confirmed'
            assert db.execute('SELECT status FROM chat_runs WHERE id=?', (chat['run_id'],)).fetchone()[0] == 'completed'
        print('Restored attachments, chat, comparison and knowledge verified', flush=True)


def check_business(directory):
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(('127.0.0.1', 0), Fixture) as provider:
        provider.release = threading.Event()
        provider.read_text = ''
        provider.generations = provider.reviews = 0
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        try:
            exercise(directory / 'sidecar/litprism-sidecar.exe', Path(folder).resolve(), provider)
        finally:
            provider.release.set()
            provider.shutdown()


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('directory', type=Path)
    check_business(parser.parse_args().directory.resolve())
