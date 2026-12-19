"""Durable comparison requests and immutable report references."""
from __future__ import annotations

import json
import uuid

from .agents import CompareAgent
from .analysis_runs import (
    JournalClient, RetryRequired, RunConflict, RunJournal, _json, _run_lock, binding, source_binding,
)
from .comparison import source_issues
from .evidence import stored_excerpts
from .knowledge import now
from .tasks import TaskCancelled, checkpoint

LEGACY_REPORTS = """
    SELECT id, created_at, payload FROM semantic_runs
    WHERE title='跨论文对比' AND id GLOB 'sm_*'
      AND json_valid(payload) AND json_extract(payload,'$._semantic_run_id')=id
      AND json_array_length(payload,'$._papers') >= 2 AND json_array_length(payload,'$._citations') > 0
      AND json_extract(payload,'$._compare_run_id') IS NULL
      AND NOT EXISTS (SELECT 1 FROM compare_runs WHERE result_id=semantic_runs.id)
"""


def comparison_binding(kb, cfg, client, ids, aspects):
    manifest, runtime = binding(kb, cfg, client, ids[0], False)
    hashes = [manifest.pop('source_hash')] + [source_binding(kb, pid) for pid in ids[1:]]
    manifest.update(protocol='compare-v2-scoped-clauses', ids=ids, aspects=aspects, sources=hashes)
    return manifest, runtime


class CompareRuns(RunJournal):
    calls_table = 'compare_run_calls'

    def create(self, cfg, client, ids, aspects):
        with self.kb.tx() as con:
            manifest, _ = comparison_binding(self.kb, cfg, client, ids, aspects)
            rid, timestamp = 'cp_' + uuid.uuid4().hex, now()
            con.execute('INSERT INTO compare_runs (id,binding,status,created_at,updated_at) VALUES (?,?,?,?,?)',
                        (rid, _json(manifest), 'queued', timestamp, timestamp))
        return rid

    def row(self, rid):
        with self.kb._tx_lock:
            row = self.kb._con.execute('SELECT * FROM compare_runs WHERE id=?', (rid,)).fetchone()
        if row is None:
            raise KeyError(rid)
        return dict(row)

    def update(self, rid, *, stage=None, status=None, reason=None):
        with self.kb.tx() as con:
            con.execute('''UPDATE compare_runs SET stage=coalesce(?,stage),status=coalesce(?,status),
                           stop_reason=?,updated_at=? WHERE id=? AND result_id IS NULL''',
                        (stage, status, reason, now(), rid))

    def detail(self, rid):
        row = self.row(rid)
        manifest = json.loads(row.pop('binding'))
        latest = {call['step']: call for call in self.calls(rid)}
        return row | {
            'refs': manifest['ids'], 'model': manifest['model'], 'aspects': manifest['aspects'],
            'usage': self.usage(rid),
            'retry_required': any(call['status'] != 'succeeded' for call in latest.values()),
            'outcome_unknown': any(call['status'] == 'started' for call in latest.values()),
        }

    def history(self, offset=0):
        with self.kb._tx_lock:
            rows = self.kb._con.execute(f'''WITH legacy AS ({LEGACY_REPORTS})
                SELECT id,status,stage,stop_reason,updated_at,binding FROM compare_runs
                UNION ALL
                SELECT id,'completed',NULL,NULL,created_at,
                       json_object('papers',json_extract(payload,'$._papers'),'model',json_extract(payload,'$._model'))
                FROM legacy ORDER BY updated_at DESC,id DESC LIMIT 51 OFFSET ?''', (offset,)).fetchall()
            items = []
            for row in rows[:50]:
                item = dict(row)
                manifest = json.loads(item.pop('binding'))
                ids = manifest.get('ids') or [p['id'] for p in manifest['papers']]
                papers = [self.kb._con.execute('SELECT title,display_title FROM papers WHERE id=? AND deleted_at IS NULL',
                                              (pid,)).fetchone() for pid in ids]
                papers = [dict(p) if p else {} for p in papers]
                items.append(item | {'refs': ids, 'aspects': manifest.get('aspects'), 'model': manifest['model'],
                                     'titles': [p.get('display_title') or p.get('title') or '文献已失效' for p in papers]})
            return items, len(rows) > 50

    def result(self, rid):
        with self.kb._tx_lock:
            if rid.startswith('sm_'):
                saved = self.kb._con.execute(LEGACY_REPORTS + ' AND id=?', (rid,)).fetchone()
                if not saved:
                    raise KeyError(rid)
                data = json.loads(saved['payload'])
                for paper in data['_papers']:
                    source_binding(self.kb, paper['id'])
                return self.checked_result(data)
            row = self.row(rid)
            if not row['result_id']:
                raise RunConflict('对比还没有完成。')
            manifest = json.loads(row['binding'])
            if [source_binding(self.kb, pid) for pid in manifest['ids']] != manifest['sources']:
                raise RunConflict('原文已换版，请重新对比。')
            saved = self.kb._con.execute('SELECT payload FROM semantic_runs WHERE id=?', (row['result_id'],)).fetchone()
            if not saved:
                raise RunConflict('对比快照缺失。')
            data = json.loads(saved[0])
            if data.get('_compare_run_id') != rid:
                raise RunConflict('对比快照与任务不匹配。')
            return self.checked_result(data)

    def checked_result(self, data):
        issues = source_issues(self.kb, stored_excerpts(self.kb, data['_citations']))
        if issues:
            raise RunConflict('；'.join(issues))
        return data

    def validate(self, rid, cfg, client):
        row = self.row(rid)
        if row['result_id'] or row['status'] == 'stale':
            raise RunConflict('已完成或失效的对比无法续跑。')
        original = json.loads(row['binding'])
        current, runtime = comparison_binding(self.kb, cfg, client, original['ids'], original['aspects'])
        if current != original:
            raise RunConflict('材料、模型或参数已变化，请恢复原设置或重新对比。')
        return original, runtime

    def execute(self, rid, cfg, client, retry_failed):
        with _run_lock(self.kb, rid, prefix='cp_', directory='compare-run-locks'):
            def finalize(data):
                checkpoint()
                self.validate(rid, cfg, client)
                data['_compare_run_id'] = rid
                data['_coverage']['usage'] = self.usage(rid)
                if '_semantic_review' in data:
                    data['_semantic_review']['usage'] = self.usage(rid, only_semantic=True)

            try:
                manifest, runtime = self.validate(rid, cfg, client)
                self.update(rid, status='running')
                journal = JournalClient(self, rid, client, {'compare', 'semantic_review', 'semantic_cross_review'}, retry_failed)
                CompareAgent(self.kb, runtime, journal).compare(
                    manifest['ids'], aspects=manifest['aspects'], finalize=finalize)
            except TaskCancelled:
                self.update(rid, status='cancelled', reason='对比已取消，已完成的调用可复用。')
                raise
            except RetryRequired:
                self.update(rid, status='needs_retry', reason='上次请求未完成，请确认后重试。')
            except RunConflict as exc:
                self.update(rid, status='stale', reason=str(exc))
            except Exception:
                stage = self.row(rid)['stage']
                reason = {
                    'compare': '生成对比时中断，已完成的批次会保留。',
                    'semantic_review': '对比已生成，核对原文时中断。继续时将复用已生成的内容。',
                    'semantic_cross_review': '核对差异时中断，已完成的复核会保留。',
                }.get(stage, '对比中断，请检查材料和模型设置。')
                self.update(rid, status='failed', reason=reason)
            return self.detail(rid)
