import time
from threading import Event

import pytest
from fastapi.testclient import TestClient
from test_workflow_guards import env, paper  # noqa: F401

from litprism.db import KnowledgeBase
from litprism.web import server


def start(client, ids):
    response = client.post('/api/tasks', json={'operation': 'compare', 'args': {'refs': ids}})
    assert response.status_code == 200, response.text
    return response.json()['id']


def wait(client, rid):
    for _ in range(300):
        response = client.get('/api/tasks/' + rid)
        assert response.status_code == 200, response.text
        if not response.json()['active']:
            return response.json()
        time.sleep(0.02)
    pytest.fail('comparison did not stop')


def interrupt(kb, model, client):
    ids = [paper(kb, 'First'), paper(kb, 'Second')]
    model.supports_semantic_review = True

    def reply(messages, task):
        model.calls.append(task)
        if task == 'compare':
            return {'summary': '方法 [P1 p.1]', 'dimensions': []}
        if len(model.calls) == 2:
            raise RuntimeError('private transport details')
        return {'reviews': []}

    model.chat_json = reply
    rid = start(client, ids)
    failed = wait(client, rid)
    assert failed['status'] == 'failed' and failed['retry_required'], failed
    assert 'private transport' not in str(failed)
    assert '核对原文时中断' in failed['stop_reason']
    assert model.calls == ['compare', 'semantic_review']
    return rid, ids


def test_existing_semantic_snapshot_can_be_reopened_without_new_calls(env):
    cfg, kb, model, client = env
    ids = [paper(kb, 'First'), paper(kb, 'Second')]
    model.supports_semantic_review = True
    result = client.post('/api/compare', json={'refs': ids}).json()
    snapshot = result['data']['_semantic_run_id']
    count = len(model.calls)
    history = client.get('/api/compare-runs').json()
    assert history['items'][0]['id'] == snapshot
    assert history['items'][0]['titles'] == ['First', 'Second']
    url = f'/api/compare-runs/{snapshot}/result'
    assert client.get(url).json() == result
    kb.add_chunks(ids[1], [{'text': 'new edition', 'page': 1}])
    assert client.get(url).status_code == 409
    assert len(model.calls) == count


@pytest.mark.parametrize('unknown', [False, True])
def test_restart_and_retry_only_the_interrupted_review(env, monkeypatch, unknown):
    cfg, kb, model, client = env
    rid, ids = interrupt(kb, model, client)
    if unknown:
        with kb.tx() as con:
            con.execute("UPDATE compare_run_calls SET status='started' WHERE run_id=? AND step=2", (rid,))
            con.execute("UPDATE compare_runs SET status='running' WHERE id=?", (rid,))
    reopened = KnowledgeBase(cfg)
    monkeypatch.setattr(server, 'KnowledgeBase', lambda _: reopened)
    url = '/api/compare-runs/' + rid
    try:
        with TestClient(server.create_app(cfg)) as restarted:
            assert restarted.get('/api/compare-runs').json()['items'][0]['refs'] == ids
            assert restarted.get(url).json()['outcome_unknown'] is unknown
            assert restarted.get('/api/tasks/' + rid).json()['status'] == 'failed'
            assert restarted.post(url + '/resume', json={}).status_code == 409
            assert restarted.post(url + '/resume', json={'retry_failed': 'true'}).status_code == 400
            assert restarted.post(url + '/resume', json={'retry_failed': True}).status_code == 200
            task = wait(restarted, rid)
            assert task['status'] == 'succeeded', task
            assert model.calls == ['compare', 'semantic_review', 'semantic_review']
            result = restarted.get(url + '/result').json()
            assert result == task['result']
            assert result['data']['_coverage']['usage']['calls'] == 3
            assert result['data']['_semantic_run_id'] == task['result_id']
            assert restarted.post(url + '/resume', json={'retry_failed': True}).status_code == 409
            assert reopened._con.execute('SELECT count(*) FROM semantic_runs').fetchone()[0] == 1
            reopened.add_chunks(ids[1], [{'text': 'replacement', 'page': 2}])
            assert restarted.get(url + '/result').status_code == 409
    finally:
        reopened.close()


def test_resume_rechecks_model_and_papers(env):
    cfg, kb, model, client = env
    rid, ids = interrupt(kb, model, client)
    url = '/api/compare-runs/' + rid + '/resume'
    model.name = 'changed'
    assert client.post(url, json={'retry_failed': True}).status_code == 409
    model.name = 'recording'
    with kb.tx() as con:
        con.execute("UPDATE papers SET verify_level='unchecked' WHERE id=?", (ids[1],))
    assert client.post(url, json={'retry_failed': True}).status_code == 409
    assert len(model.calls) == 2


def test_duplicate_submit_and_cancel_reuse_completed_generation(env):
    cfg, kb, model, client = env
    ids = [paper(kb, 'First'), paper(kb, 'Second')]
    entered, release = Event(), Event()
    original = model.chat_json

    def blocked(messages, task):
        entered.set()
        assert release.wait(8)
        return original(messages, task)

    model.chat_json = blocked
    rid = start(client, ids)
    try:
        assert entered.wait(4)
        assert start(client, ids) == rid
        assert client.post(f'/api/compare-runs/{rid}/resume', json={}).status_code == 409
        assert client.post(f'/api/tasks/{rid}/cancel').status_code == 200
    finally:
        release.set()
    assert wait(client, rid)['status'] == 'cancelled'
    assert client.post(f'/api/compare-runs/{rid}/resume', json={}).status_code == 200
    assert wait(client, rid)['status'] == 'succeeded'
    assert len(model.calls) == 1
