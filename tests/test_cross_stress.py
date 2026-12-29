"""Offline controls for the cross-claim benchmark. No provider access."""
import json
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
import check_cross_stress as stress  # noqa: E402


def test_stress_v1_frozen_balanced_and_unlabelled():
    assert stress.manifest()['fixture_sha256'] == '1f08072af952b7d3bc9fa05d288843dab9ef7fd34ba0cccbc09e11d529c346da'
    assert len(stress.plan()) == 6
    for field in stress.FIELDS:
        near, gold = stress.build(field, 'near')
        far, far_gold = stress.build(field, 'far')
        assert far_gold == gold
        assert near[::2] + near[1::2] == far
        for rows, delta in ((near, 1), (far, 12)):
            offsets = {u['id']: i for i, u in enumerate(rows)}
            assert all(abs(offsets[a]-offsets[b]) == delta for a, b in gold)
            assert not any(u['quotes'] or u['facts'] for u in rows)
            assert all(not set(u) & {'label', 'expected', 'case'} for u in rows)


class Reviewer:
    def __init__(self, pairs):
        self.pairs = pairs

    def chat_json(self, messages, *, task):
        assert task == 'semantic_cross_review'
        claims = json.loads(messages[-1]['content'])['claims']
        assert len(claims) == 24
        assert all(set(c) == {'id', 'batch', 'text', 'facts'} for c in claims)
        return {'differences': [{'claim_ids': list(pair), 'reason': 'control'} for pair in self.pairs]}


@pytest.mark.parametrize('field,order', stress.plan())
def test_stress_partial_hit_and_wrong_pair_never_score_as_full_recall(field, order):
    _, gold = stress.build(field, order)
    pos, neg, unknown = [[ids for ids, (_, value) in gold.items() if value == label]
                         for label in ['conflict', 'compatible', 'uncertain']]
    wrong = (pos[1][0], pos[2][1])
    broad = (*pos[3], neg[0][0])
    reviewer = Reviewer([pos[0], pos[0][::-1], neg[1], unknown[0], wrong, broad])
    result = stress.evaluate(field, order, reviewer)
    assert result['hits'] == [gold[pos[0]][0]]
    assert len(result['missed']) == 4
    assert result['false_alarms'] == [gold[neg[1]][0]]
    assert result['uncertain_alerts'] == [gold[unknown[0]][0]]
    assert set(result['unrelated']) == {tuple(sorted(wrong)), tuple(sorted(broad))}


def test_stress_does_not_credit_no_calls_invalid_ids_or_stale_replay():
    with pytest.raises(ValueError, match='未知陈述'):
        stress.evaluate('methodology', 'near', Reviewer([('alien', 'bogus')]))
    client = Reviewer([])
    client.remaining_calls = 0
    with pytest.raises(ValueError, match='Incomplete'):
        stress.evaluate('methodology', 'near', client)
    digest = stress.manifest()['requests']['methodology-near']
    saved = {'digest': digest, 'status': 'succeeded', 'response': {'differences': []}}
    r = stress.evaluate('methodology', 'near', stress.Recorder(saved))
    assert len(r['missed']) == 5 and not r['hits']
    with pytest.raises(ValueError, match='Changed'):
        stress.evaluate('methodology', 'far', stress.Recorder(saved))
    with pytest.raises(ValueError, match='unsuccessful'):
        stress.evaluate('methodology', 'near', stress.Recorder(dict(saved, status='failed')))


def test_summary_keeps_unknowns_separate_and_rejects_partial_schedules():
    rows = []
    for field, order in stress.plan():
        _, gold = stress.build(field, order)
        pairs = [ids for ids, (_, label) in gold.items() if label != 'compatible']
        rows.append(stress.evaluate(field, order, Reviewer(pairs)))
    summary = stress.summarize(rows)
    assert summary['near'] == summary['far']
    assert summary['near']['recall'] == 1 and summary['near']['false_positive_rate'] == 0
    assert summary['near']['uncertain_alerts'] == 6 and summary['near']['input_tokens'] is None
    with pytest.raises(ValueError, match='Missing'):
        stress.summarize(rows[:-1])
    with pytest.raises(ValueError, match='duplicate'):
        stress.summarize(rows[:-1] + rows[:1])


def test_frozen_model_pairs_score_exactly_like_original_run():
    result = stress.replay()
    assert result['mode'] == 'id_replay'
    assert result['summary'] == json.loads(stress.BASELINE.read_text(encoding='utf8'))['summary']
    for row in result['rows']:
        assert len(row['hits']) == 5 and not row['missed']
        assert not (row['false_alarms'] or row['uncertain_alerts'] or row['unrelated'])
