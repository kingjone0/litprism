"""Connect durable comparison IDs to the shared task queue."""
from __future__ import annotations

import copy
import threading

from fastapi import HTTPException

from ..agents import CompareAgent, render_comparison
from ..analysis_runs import RunConflict
from ..compare_runs import CompareRuns


def register_compare_runs(app, kb, cfg, task_llm, citation_sources):
    store = CompareRuns(kb)
    manager = app.state.tasks
    jobs = {}
    lock = threading.RLock()

    def runtime(item):
        task = manager.items.get(jobs.get(item['id'])) or {}
        active = task.get('status') in ('queued', 'running', 'cancelling')
        if active:
            item['status'] = task['status']
        elif item['status'] in ('running', 'queued'):
            item['status'] = 'cancelled' if task.get('status') == 'cancelled' else 'interrupted'
        return item | {'active': active, 'progress': task.get('progress')}

    def schedule(rid, client, retry):
        run_cfg = copy.deepcopy(cfg)
        task = manager.submit(lambda: store.execute(rid, run_cfg, client, retry))
        jobs[rid] = task['id']
        return {'id': rid, 'run_id': rid}

    def start(req):
        with lock:
            client = task_llm()
            try:
                papers = CompareAgent(kb, cfg, client).resolve_papers(req.refs)
                ids = [paper['id'] for paper in papers]
                for prior in list(jobs):
                    if not runtime(store.row(prior))['active']:
                        del jobs[prior]
                        continue
                    item = store.detail(prior)
                    if item['refs'] == ids and item['aspects'] == req.aspects:
                        return {'id': prior, 'run_id': prior}
                rid = store.create(cfg, client, ids, req.aspects)
            except (RunConflict, ValueError) as exc:
                raise HTTPException(400, str(exc)) from exc
            return schedule(rid, client, False)

    @app.get('/api/compare-runs')
    def history(offset: int = 0):
        with lock:
            items, more = store.history(max(0, offset))
            return {'items': [runtime(item) for item in items], 'has_more': more}

    @app.get('/api/compare-runs/{rid}')
    def detail(rid: str):
        with lock:
            try:
                return runtime(store.detail(rid))
            except KeyError as exc:
                raise HTTPException(404, '对比记录不存在。') from exc

    @app.get('/api/compare-runs/{rid}/result')
    def result(rid: str):
        with kb._tx_lock:
            try:
                data = store.result(rid)
            except KeyError as exc:
                raise HTTPException(404, '对比记录不存在。') from exc
            except (RunConflict, ValueError) as exc:
                raise HTTPException(409, str(exc)) from exc
            return {'data': data, 'markdown': render_comparison(data), 'sources': citation_sources(data['_citations'])}

    @app.post('/api/compare-runs/{rid}/resume')
    def resume(rid: str, req: dict):
        retry = req.get('retry_failed', False)
        if type(retry) is not bool:
            raise HTTPException(400, '重试选项必须为布尔值。')
        with lock:
            current = detail(rid)
            if current['active']:
                raise HTTPException(409, '该对比正在执行。')
            if current['retry_required'] and not retry:
                raise HTTPException(409, '上次调用失败或结果未知，重试可能产生费用，请明确确认。')
            client = task_llm()
            try:
                store.validate(rid, cfg, client)
            except (RunConflict, ValueError) as exc:
                raise HTTPException(409, str(exc)) from exc
            return schedule(rid, client, retry)

    def status(rid):
        item = detail(rid)
        if item['active']:
            return item
        if item['status'] == 'completed':
            return item | {'status': 'succeeded', 'result': result(rid)}
        state = 'cancelled' if item['status'] == 'cancelled' else 'failed'
        return item | {'status': state, 'error': item['stop_reason'] or '对比已中断，可从对比记录继续。'}

    def cancel(rid):
        with lock:
            if not detail(rid)['active']:
                raise HTTPException(409, '对比已经停止。')
            return manager.cancel(jobs[rid])

    app.state.start_comparison = start
    app.state.comparison_status = status
    app.state.cancel_comparison = cancel
