"""Frozen, synthetic cross-claim benchmark. CLI only plans or replays; no network."""
from __future__ import annotations

import argparse
import csv
import hashlib
import json
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'src'))

from litprism.config import Config  # noqa: E402
from litprism.semantics import payload_hash, reconcile  # noqa: E402

FIXTURE = ROOT / 'tools/fixtures/cross-stress-v1.tsv'
BASELINE = FIXTURE.with_name('cross-stress-v1-baseline.json')
FIELDS = ('methodology', 'experiment_design', 'key_conclusions')
LABELS = Counter(conflict=5, compatible=5, uncertain=2)


def cases():
    with FIXTURE.open(encoding='utf-8-sig', newline='') as src:
        rows = list(csv.DictReader(src, delimiter='\t'))
    if len({r['id'] for r in rows}) != len(rows) or {r['field'] for r in rows} != set(FIELDS):
        raise ValueError('Invalid case identity or field')
    for field in FIELDS:
        if Counter(r['label'] for r in rows if r['field'] == field) != LABELS:
            raise ValueError('Invalid label distribution')
    return rows


def build(field, order):
    """Change distance only. Do not encode the pair or verdict in the model IDs."""
    rows = [r for r in cases() if r['field'] == field]
    pairs, gold = [], {}
    for r in rows:
        pair = []
        for batch, side in enumerate(('left', 'right'), 1):
            text = r[side].strip()
            pair.append(dict(id='cl_'+payload_hash([field, text])[:16], text=text, field=field,
                             batch=batch, facts=[], quotes=[], status='machine_supported'))
        gold[tuple(sorted(u['id'] for u in pair))] = (r['id'], r['label'])
        pairs.append(pair)
    if order == 'near':
        items = [u for pair in pairs for u in pair]
    elif order == 'far':
        items = [pair[i] for i in range(2) for pair in pairs]
    else:
        raise ValueError(order)
    if len({u['id'] for u in items}) != 24 or not all(u['text'] for u in items):
        raise ValueError('Duplicate or empty claim')
    return items, gold


def plan():
    # Alternate near/far first across fields. Only synthetic claims reach the reviewer.
    return [(field, order) for i, field in enumerate(FIELDS)
            for order in (('near', 'far') if i % 2 == 0 else ('far', 'near'))]


def configuration():
    cfg = Config()
    cfg.llm.automatic_output = True
    cfg.llm.model_window_tokens = 1_000_000
    cfg.llm.model_max_output_tokens = 384_000
    cfg.llm.review_read_timeout = 240
    cfg.llm.timeout = 420
    return cfg


def evaluate(field, order, reviewer):
    items, gold = build(field, order)
    diffs, coverage = reconcile(items, configuration(), reviewer, pack_fields=True)
    if not coverage['complete'] or coverage['calls'] != 1 or coverage['fields_done'] != [field]:
        raise ValueError('Incomplete evaluation; never count an omitted call as a negative')
    predicted = {tuple(d['claim_ids']) for d in diffs}
    hits, missed, false_alarms, uncertain = [], [], [], []
    for ids, (name, label) in gold.items():
        if label == 'conflict':
            (hits if ids in predicted else missed).append(name)
        elif ids in predicted:
            (false_alarms if label == 'compatible' else uncertain).append(name)
    # Multi-ID groups cannot earn exact-pair credit. Do not hide unrelated alarms
    # inside the large number of incidental negative pairs.
    unrelated = sorted(predicted - gold.keys())
    return dict(field=field, order=order, hits=hits, missed=missed, false_alarms=false_alarms,
                uncertain_alerts=uncertain, unrelated=unrelated, differences=diffs)


class Recorder:
    def __init__(self, saved=None):
        self.saved = saved
        self.digest = None

    def chat_json(self, messages, *, task):
        if task != 'semantic_cross_review' or self.digest is not None:
            raise ValueError('Expected exactly one cross-review request')
        self.digest = payload_hash(dict(task=task, messages=messages))
        if self.saved is None:
            return {'differences': []}
        if self.saved['digest'] != self.digest or self.saved['status'] != 'succeeded':
            raise ValueError('Changed or unsuccessful request')
        return self.saved['response']


def manifest():
    requests = {}
    for field, order in plan():
        recorder = Recorder()
        evaluate(field, order, recorder)
        requests[field+'-'+order] = recorder.digest
    return dict(fixture_sha256=hashlib.sha256(FIXTURE.read_text(encoding='utf8').encode()).hexdigest(),
                requests=requests, schedule=[f+'-'+o for f, o in plan()])


def replay(folder=None):
    """Use either the checked-in ID pairs or a full local run with matching digests."""
    expected = manifest()
    path = BASELINE if folder is None else folder/'manifest.json'
    actual = json.loads(path.read_text(encoding='utf8'))
    if actual['plan'] != expected:
        raise ValueError('Frozen plan changed')
    rows = []
    for field, order in plan():
        name = field+'-'+order
        if folder is None:
            run = actual['runs'][name]
            pairs = [{'claim_ids': ids, 'reason': 'ID-only replay'} for ids in run['pairs']]
            saved = dict(status='succeeded', digest=actual['plan']['requests'][name],
                         response={'differences': pairs})
            stats = {key: run[key] for key in ('seconds', 'input_tokens', 'output_tokens')}
        else:
            saved = json.loads((folder/(name+'.json')).read_text(encoding='utf8'))
            usage = saved.get('usage') or {}
            stats = dict(seconds=saved.get('seconds'), input_tokens=usage.get('prompt_tokens'),
                         output_tokens=usage.get('completion_tokens'))
        rows.append(dict(evaluate(field, order, Recorder(saved)), **stats))
    return dict(model=actual['model'], summary=summarize(rows), rows=rows,
                mode='id_replay' if folder is None else 'response_replay')


def summarize(rows):
    """Count unique controls per order. An unreported unknown is not a true negative."""
    if Counter((r['field'], r['order']) for r in rows) != Counter(plan()):
        raise ValueError('Missing or duplicate benchmark run')
    result = {}
    for order in ('near', 'far'):
        group = [r for r in rows if r['order'] == order]
        counts = {key: sum(len(r[key]) for r in group)
                  for key in ('hits', 'missed', 'false_alarms', 'uncertain_alerts', 'unrelated')}
        totals = {}
        for key in ('seconds', 'input_tokens', 'output_tokens'):
            values = [r.get(key) for r in group]
            totals[key] = None if None in values else round(sum(values), 3)
        result[order] = dict(counts, **totals,
                             recall=counts['hits'] / (counts['hits'] + counts['missed']),
                             false_positive_rate=counts['false_alarms'] / (LABELS['compatible'] * len(group)),
                             uncertain_count=LABELS['uncertain'] * len(group))
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    sources = parser.add_mutually_exclusive_group()
    sources.add_argument('--replay', type=Path)
    sources.add_argument('--baseline', action='store_true')
    args = parser.parse_args()
    result = replay(args.replay) if args.replay or args.baseline else manifest()
    print(json.dumps(result, indent=2, ensure_ascii=False))
