# ruff: noqa: F811
"""Semantic release, distant-batch review, and immutable human review boundaries."""
import copy
import json

import pytest
from test_workflow_guards import env, paper  # noqa: F401

from litprism.config import Config
from litprism.extract import analyze_paper
from litprism.knowledge import get_source, search_knowledge
from litprism.semantics import make_units, reconcile, review_units, run_review, supported_fields

SOURCE = 'Alpha perplexity on PTB is 20.5; lower perplexity is better. SuperGLUE Average is 71.8; RTE Accuracy is 69.0.'
EXCERPT = {'tag': 'P1', 'id': 'chunk1', 'paper_id': 'paper1', 'page': 19, 'paper_title': 'Study', 'text': SOURCE}


def review_payload(messages):
    """复核消息可能是「全文前缀 + JSON 尾巴」，这里统一取出 JSON 部分。"""
    content = messages[-1]['content']
    try:
        return json.loads(content)
    except json.JSONDecodeError:
        marker = '【待核对陈述】'
        start = content.index(marker)
        return json.loads(content[content.index('{', start):])


class Reviewer:
    supports_semantic_review = True
    name = 'controlled-reviewer'

    def __init__(self, verdict='supported', quote=SOURCE, differences=None):
        self.verdict, self.quote, self.differences = verdict, quote, differences or []
        self.calls = []

    def chat_json(self, messages, task='', **kwargs):
        payload = review_payload(messages)
        self.calls.append((task, payload))
        if task == 'semantic_cross_review':
            return {'differences': self.differences}
        return {'reviews': [{'id': c['id'], 'verdict': self.verdict, 'reason': 'Controlled evidence check',
                            'quotes': [{'tag': 'P1', 'quote': self.quote}], 'facts': []}
                           for c in payload['claims']]}


def units(text='Alpha perplexity is 20.5 [P1 p.19]。'):
    return make_units([('key_conclusions', text, ['P1 p.19'])], [EXCERPT], 1)


@pytest.mark.parametrize('quote', ['fabricated evidence that does not occur', '', 'too short'])
def test_supported_without_literal_source_remains_pending(quote):
    result = review_units(units(), [EXCERPT], Config(), Reviewer(quote=quote))
    assert result[0]['status'] == 'needs_review'
    assert not supported_fields({'items': result})


def test_quote_matching_does_not_conflate_superscripts():
    e = {**EXCERPT, 'text':'Energy measure is 12 m² in this trial.'}
    model = Reviewer(quote='Energy measure is 12 m2 in this trial.')
    result = review_units(units(),[e],Config(),model)
    assert result[0]['status'] == 'needs_review'


def test_corrupt_json_keys_cannot_pass_on_valid_citation_syntax():
    from litprism.extract import _validate_fields
    result, issues = _validate_fields({'research_question':'Valid-looking text [P1 p.19]',
                                      '等 Neutral <div>草稿': 'corrupt'},[EXCERPT])
    assert issues and not result['research_question'] and not result['field_evidence']


def test_metrics_direction_table_columns_and_units_are_not_silently_released():
    cfg = Config()
    for text in ['PTB perplexity improves by 20.5 percentage points [P1]。',
                 'SuperGLUE Average is 69.0 [P1]。', 'Higher perplexity is better [P1]。']:
        model = Reviewer('supported' if 'percentage' in text else 'contradicted')
        report = run_review([([('key_conclusions', text, ['P1'])], [EXCERPT])], [EXCERPT], cfg, model)
        assert report['pending'] and not report['passed'] and not supported_fields(report)
        assert report['items'][0]['text'] == text
    report = run_review([([('key_conclusions', 'SuperGLUE Average is 71.8 [P1]。', ['P1'])], [EXCERPT])], [EXCERPT], cfg, Reviewer())
    assert report['passed'] and '71.8' in supported_fields(report)['key_conclusions']


def test_no_capability_and_oversize_review_never_claim_pass():
    assert run_review([], [], Config(), object())['status'] == 'not_run'
    cfg = Config()
    cfg.context.window_tokens = cfg.context.output_reserve_tokens+1
    model = Reviewer()
    result = review_units(units(), [EXCERPT], cfg, model)
    assert not model.calls and result[0]['status'] == 'needs_review'


def test_sentence_citations_remain_with_claim_and_missing_result_is_pending():
    result = units('第一条 [P1]。第二条。[P1]')
    assert all(i['candidate_tags'] == ['P1'] for i in result)
    class Missing(Reviewer):
        def chat_json(self, *args, **kwargs):
            return {'reviews': []}
    assert all(i['status'] == 'needs_review' for i in review_units(result, [EXCERPT], Config(), Missing()))
    assert len(units('第一条。 [P1]')) == 1
    assert not units('[P1]')


def test_semicolon_does_not_detach_local_sources_or_fan_out_field_refs():
    sources=[{**EXCERPT,'tag':f'P{i}'} for i in range(1,7)]
    result=make_units([('methodology','First clause；second clause [P1][P2]。Next sentence [P3]。',
                       [f'P{i}' for i in range(1,7)])],sources,1)
    assert len(result)==2
    assert result[0]['candidate_tags']==['P1','P2'] and 'First clause' in result[0]['text']
    assert result[1]['candidate_tags']==['P3']


def test_excessive_source_fanout_does_not_silently_truncate_or_call_api():
    sources=[{**EXCERPT,'tag':f'P{i}'} for i in range(1,5)]
    items=make_units([('methodology','Compound statement',[f'P{i}' for i in range(1,5)])],sources,1)
    model=Reviewer()
    review_units(items,sources,Config(),model)
    assert not model.calls and len(items[0]['candidate_tags'])==4 and items[0]['status']=='needs_review'


def test_review_groups_bound_output_not_just_input_size():
    items = units()*14
    for i,item in enumerate(items):
        item['id'] = f'cl{i}'
    model = Reviewer()
    review_units(items,[EXCERPT],Config(),model)
    assert [len(p['claims']) for _,p in model.calls] == [1]*14


@pytest.mark.parametrize('selected', [['P1'], ['UNKNOWN'], [], 'P1'])
def test_evidence_selection_uses_stored_text_and_rejects_unknown_ids(selected):
    class Selector(Reviewer):
        def chat_json(self, messages, **kwargs):
            cid = json.loads(messages[-1]['content'])['claims'][0]['id']
            return {'reviews':[{'id':cid,'verdict':'supported','reason':'checked','evidence':selected,
                                'quotes':[{'tag':'P1','quote':SOURCE}]}]}
    item = review_units(units(),[EXCERPT],Config(),Selector())[0]
    assert (item['status']=='machine_supported') == (selected==['P1'])
    if item['status']=='machine_supported':
        assert item['quotes'][0]['quote']==SOURCE and item['quotes'][0]['chunk_id']=='chunk1'


@pytest.mark.parametrize('counterevidence,expected', [
    (None, 'needs_review'),
    ({'tag': 'P1', 'quote': 'SuperGLUE Average is 80.0'}, 'needs_review'),
    ({'tag': 'P2', 'quote': 'SuperGLUE Average is 71.8'}, 'needs_review'),
    ({'tag': [], 'quote': 'SuperGLUE Average is 71.8'}, 'needs_review'),
    ({'tag': 'P1', 'quote': 'SuperGLUE Average is 71.8'}, 'contradicted'),
])
def test_reading_contradiction_requires_its_own_localized_counterevidence(counterevidence, expected):
    other = {**EXCERPT, 'tag': 'P2', 'id': 'chunk2', 'page': 20}
    text = 'SuperGLUE Average is 69.0 [P1]。'

    class Selector:
        def chat_json(self, messages, *, task):
            assert task == 'semantic_review'
            claim, = review_payload(messages)['claims']
            assert claim['candidate_sources'] == ['P1']
            assert 'counterevidence' in messages[0]['content']
            return {'reviews': [{'id': claim['id'], 'verdict': 'contradicted',
                                 'reason': 'The excerpt gives a different value.',
                                 'evidence': ['P1'], 'quotes': [{'tag': 'P1', 'quote': SOURCE}],
                                 'counterevidence': counterevidence}]}

    item, = review_units(units(text), [EXCERPT, other], capacity_cfg(), Selector())
    assert item['status'] == expected and item['text'] == text
    if expected == 'contradicted':
        quote, = item['quotes']
        assert quote['quote'] == counterevidence['quote']
        assert quote['chunk_id'] == 'chunk1' and quote['page'] == 19
    else:
        assert not item['quotes'] and '明确反证' in item['reason']
    assert not supported_fields({'items': [item]})


def test_client_remaining_calls_keeps_unreviewed_claims_pending():
    """内置调用上限已取消，只保留客户端给的剩余调用数。"""
    class NoBudget(Reviewer):
        remaining_calls = 0
    items = units()
    model = NoBudget()
    result = review_units(items, [EXCERPT], Config(), model)
    assert model.calls == []
    assert result[0]['review_error'] == 'call_budget'
    assert result[0]['status'] == 'needs_review'


def test_output_limit_stops_paid_reviews_and_preserves_pending_candidates():
    from litprism.llm import OutputLimitError
    class Limited(Reviewer):
        def chat_json(self, messages, task='', **kwargs):
            self.calls.append(task)
            raise OutputLimitError('controlled output budget')
    model = Limited()
    fields = [('key_conclusions', 'Statement [P1]。', ['P1'])]*15
    report = run_review([(fields,[EXCERPT])]*3,[EXCERPT],Config(),model)
    assert model.calls == ['semantic_review']
    assert len(report['items']) == 45 and report['pending'] == 45
    assert not report['passed'] and not report['coverage']['complete'] and not supported_fields(report)


def test_cross_output_limit_stops_after_three_consecutive_failures():
    """连续失败才放弃；单次失败只作废它自己那一对（见下一个测试）。"""
    from litprism.llm import OutputLimitError
    class Limited(Reviewer):
        def chat_json(self, *args, **kwargs):
            self.calls.append(kwargs['task'])
            raise OutputLimitError('controlled')
    cfg = Config()
    cfg.context.window_tokens = cfg.context.output_reserve_tokens+3000
    items = []
    for i in range(12):
        item = units()[0]
        item.update(id=f'cl{i}',text='x '*1000,status='machine_supported')
        items.append(item)
    model = Limited()
    _, coverage = reconcile(items,cfg,model)
    assert len(model.calls) == 3 and not coverage['complete']
    assert coverage['error'] == 'output_limit'


def test_single_cross_failure_does_not_invalidate_other_claims():
    """一次偶发失败不能把整篇连坐成待审（实测踩过：19 条全红）。"""
    from litprism.llm import OutputLimitError
    class Flaky(Reviewer):
        def __init__(self):
            super().__init__()
            self.cross = 0
        def chat_json(self, messages, task='', **kwargs):
            if task == 'semantic_cross_review':
                self.cross += 1
                if self.cross == 1:
                    raise OutputLimitError('transient')
                self.calls.append((task, json.loads(messages[-1]['content'])))
                return {'differences': []}
            return super().chat_json(messages, task=task, **kwargs)
    items = []
    for i in range(6):
        item = units()[0]
        item.update(id=f'cl{i}', text='claim '+str(i), status='machine_supported')
        items.append(item)
    _, coverage = reconcile(items, Config(), Flaky())
    statuses = [u['status'] for u in items]
    assert coverage['complete'] is False
    assert statuses[:3] == ['needs_review']*3      # 失败那一对的陈述
    assert statuses[3:] == ['machine_supported']*3  # 其余照常成立


def test_value_index_retains_both_sides_but_separates_conditions():
    items = units()+units()
    for i, unit in enumerate(items):
        unit.update(id=f'cl{i}', batch=i+1, status='machine_supported')
        unit['facts'] = [{'subject':'Alpha', 'metric':'perplexity', 'conditions':'PTB',
                         'value':str(20+i), 'unit':'', 'claim_id':unit['id'], 'source':{'paper_id':'paper1'}}]
    differences, coverage = reconcile(items, Config(), Reviewer())
    assert coverage['complete'] and differences[0]['claim_ids'] == ['cl0', 'cl1']
    assert all(u['status'] == 'needs_review' for u in items)
    items[1]['facts'][0]['conditions'] = 'another split'
    assert not reconcile(items, Config(), Reviewer())[0]


def test_all_pairs_include_distant_batches_and_report_incomplete_budget():
    cfg = Config()
    cfg.context.window_tokens = cfg.context.output_reserve_tokens+4200
    items = []
    for i in range(18):
        unit = units()[0]
        unit.update(id=f'cl{i}', batch=i+1, text=('claim '+str(i)+' ') * 100, status='machine_supported')
        items.append(unit)
    model = Reviewer()
    _, coverage = reconcile(items, cfg, model)
    assert any({'cl0', 'cl17'} <= {c['id'] for c in p['claims']} for _, p in model.calls)
    assert coverage['calls'] <= 40
    if not coverage['complete']:
        assert coverage['skipped_claim_ids']
        assert all(u['status'] == 'needs_review' for u in items if u['id'] in coverage['skipped_claim_ids'])


def test_unknown_global_claim_id_fails_closed():
    with pytest.raises(ValueError, match='未知陈述'):
        reconcile(units()+units('Other [P1]。'), Config(), Reviewer(differences=[{'claim_ids':['unknown','bogus'], 'reason':'test'}]))


def seed_report(kb):
    pid = paper(kb, text=SOURCE*4)
    cid = kb.get_chunks(pid)[0]['id']
    claim = units()[0]
    claim['quotes'] = [{'tag':'P1','chunk_id':cid,'page':19,'quote':SOURCE}]
    payload = {'_semantic_review': {'items':[claim], 'differences':[], 'status':'needs_review', 'pending':1},
               '_citations':[{'tag':'P1','chunk_id':cid}]}
    kb.save_analysis(pid, payload)
    return pid, claim, payload


@pytest.mark.parametrize('run', [False, True])
def test_human_review_is_version_bound_editable_and_revocable(env, run):
    _, kb, _, client = env
    pid, claim, payload = seed_report(kb)
    if run:
        kb._con.execute('INSERT INTO semantic_runs VALUES (?,?,?,?)', ('run1','Comparison',json.dumps(payload),'2026-10-18'))
        kb._con.commit()
        endpoint = '/api/semantic-runs/run1'
    else:
        endpoint = f'/api/paper/{pid}/semantic'
    data = client.get(endpoint).json()
    assert data['sources'][0]['chunk_id'] == kb.get_chunks(pid)[0]['id']
    req = {'action':'confirm', 'note':'已查对原文与条件', 'reviewed_text':'humanmarker PTB perplexity is 20.5.', 'analysis_hash':'stale'}
    url = endpoint+'/'+claim['id']+'/review'
    assert client.post(url,json=req).status_code == 409
    req['analysis_hash'] = data['analysis_hash']
    assert not search_knowledge(kb, 'humanmarker', 5)
    response = client.post(url,json=req)
    assert response.status_code == 200, response.text
    kid = response.json()['knowledge_id']
    assert get_source(kb,kid)['status'] == 'manual_confirmed' and search_knowledge(kb, 'humanmarker',5)
    assert kb.get_paper(pid)['verify_level'] == 'verified'
    assert kb.get_analysis(pid)['payload'] == payload
    assert client.post(url,json=req).status_code == 409
    req.update(action='revoke',note='适用条件需要重核')
    assert client.post(url,json=req).status_code == 200
    assert get_source(kb,kid)['status'] == 'revoked' and not search_knowledge(kb,'humanmarker',5)
    assert len(client.get(endpoint).json()['reviews']) == 2


def test_source_revoked_blocks_semantic_approval(env):
    _, kb, _, client = env
    pid, claim, _ = seed_report(kb)
    endpoint = f'/api/paper/{pid}/semantic'
    digest = client.get(endpoint).json()['analysis_hash']
    kb._con.execute("UPDATE papers SET verify_level='unchecked' WHERE id=?",(pid,))
    kb._con.commit()
    assert client.post(endpoint+'/'+claim['id']+'/review',json={'action':'confirm','note':'test','reviewed_text':'test','analysis_hash':digest}).status_code == 409


def test_semantic_transport_failure_preserves_previous_analysis_and_concepts(env):
    cfg,kb,model,_ = env
    pid = paper(kb)
    kb.save_analysis(pid, {'old':'frozen'})
    kb.add_concepts(pid,[{'term':'old','definition':'frozen'}])
    before = copy.deepcopy(kb.list_concepts(pid))
    model.supports_semantic_review = True
    original = model.chat_json
    def failing(messages, task='', **kwargs):
        if task == 'semantic_review':
            raise TimeoutError('controlled failure')
        return original(messages,task=task,**kwargs)
    model.chat_json = failing
    with pytest.raises(TimeoutError):
        analyze_paper(kb,cfg,model,pid,force=True,with_concepts=False)
    assert kb.get_analysis(pid)['payload'] == {'old':'frozen'} and kb.list_concepts(pid) == before


# ---------------------------------------------------------------------------
# 预算拆段：同一 tag 的多个片段必须一起进复核，否则前半段证据凭空消失
# ---------------------------------------------------------------------------

def _split_excerpts():
    """模拟 reading_batches 因预算把同一个 chunk 拆成两段（tag 相同）。"""
    head = {**EXCERPT, 'text': 'Table 2 reports hidden size settings. Embedding size 128, '}
    tail = {**EXCERPT, 'text': 'hidden size 256 for the second column.'}
    return [head, tail]


def test_review_payload_keeps_every_fragment_of_a_split_tag():
    payload = []
    class Echo(Reviewer):
        def chat_json(self, messages, task='', **kwargs):
            payload.append(json.loads(messages[-1]['content']))
            return super().chat_json(messages, task=task, **kwargs)
    review_units(units(), _split_excerpts(), Config(), Echo())
    text = payload[0]['sources'][0]['text']
    assert 'Embedding size 128' in text and 'hidden size 256' in text


def test_quote_from_first_fragment_is_not_lost():
    model = Reviewer(quote='Table 2 reports hidden size settings. Embedding size 128')
    result = review_units(units(), _split_excerpts(), Config(), model)
    assert result[0]['status'] == 'machine_supported'


# ---------------------------------------------------------------------------
# 相邻片段补足：引用片段在表格/段落边界被切断时，把同论文下一段一并送复核
# ---------------------------------------------------------------------------

def _chain(texts, paper='paper1'):
    return [{'tag': f'P{i}', 'id': f'chunk{i}', 'paper_id': paper, 'page': 4,
             'paper_title': 'Study', 'text': t} for i, t in enumerate(texts, 1)]


def test_truncated_citation_gets_the_next_chunk_as_adjacent_source():
    excerpts = _chain(['Table 2 lists hidden sizes', 'Hidden size 256 reaches 71.8 on SuperGLUE.'])
    built = make_units([('key_conclusions', 'Hidden size 256 is used [P1 p.4]。', ['P1 p.4'])], excerpts, 1)
    assert built[0]['candidate_tags'] == ['P1', 'P2']
    assert built[0]['adjacent_tags'] == ['P2']


def test_adjacent_source_is_visible_to_the_reviewer_payload():
    excerpts = _chain(['Table 2 lists hidden sizes', 'Hidden size 256 reaches 71.8 on SuperGLUE.'])
    payload = []
    class Echo(Reviewer):
        def chat_json(self, messages, task='', **kwargs):
            payload.append(json.loads(messages[-1]['content']))
            return super().chat_json(messages, task=task, **kwargs)
    review_units(make_units([('key_conclusions', 'Hidden size 256 is used [P1 p.4]。', ['P1 p.4'])],
                            excerpts, 1), excerpts, Config(), Echo())
    claim = payload[0]['claims'][0]
    assert claim['adjacent_sources'] == ['P2']
    assert any(s['tag'] == 'P2' for s in payload[0]['sources'])


def test_adjacent_expansion_never_crosses_papers_or_exceeds_three_sources():
    excerpts = _chain(['Table 2 lists hidden sizes', 'Hidden size 256.']) + [
        {'tag': 'P3', 'id': 'chunk3', 'paper_id': 'other', 'page': 1,
         'paper_title': 'Other', 'text': 'Unrelated paper.'}]
    built = make_units([('key_conclusions', 'Claim [P3 p.1]。', ['P3 p.1'])], excerpts, 1)
    assert built[0]['adjacent_tags'] == []

    three = _chain(['Truncated table row', 'B', 'C', 'D'])
    full = make_units([('key_conclusions', 'Claim [P1 p.4] [P2 p.4] [P3 p.4]。', ['P1 p.4'])], three, 1)
    assert full[0]['candidate_tags'] == ['P1', 'P2', 'P3']
    assert full[0]['adjacent_tags'] == []


def test_complete_citation_is_not_expanded():
    excerpts = _chain(['Hidden size 256 is used.', 'Other content.'])
    built = make_units([('key_conclusions', 'Hidden size 256 is used [P1 p.4]。', ['P1 p.4'])], excerpts, 1)
    assert built[0]['adjacent_tags'] == []


@pytest.mark.parametrize('text,extra_source,flagged', [
    ('加速在最坏情况下至少达到15,000倍 [P1]。', '', True),
    ('The speed-up is at least 15000.0x in the worst case [P1]。', '', True),
    ('加速随数据集规模增加，在较大规模下可达到至少15,000倍 [P1]。', '', False),
    ('YFCC100M 标签预测测试加速约600倍 [P2]。', '', False),
    ('YFCC100M 测试最坏情况下至少加速600倍 [P2]。', '', False),
    ('不能认定在最坏情况下至少有15,000倍的加速 [P1]。', '', False),
    ('加速在最坏情况下至少达到15,000倍 [P2]。', '', False),
    ('加速在最坏情况下至少达到15,000倍 [P1 p.5]。', '', False),
    ('加速在最坏情况下至少达到15,000倍 [P1][P3]。',
     'The fast classifier shows a worst-case speedup of at least 15,000×.', False),
])
def test_performance_scope_warning_requires_cited_matching_high_end_value(text, extra_source, flagged):
    excerpts = _chain([
        'The speed-up compared to neural network methods increases with dataset size, going up to at least a 15,000× speed-up.',
        'YFCC100M tag prediction: the speedup of the test phase was 600×.',
        extra_source,
    ])
    item, = make_units([('key_conclusions', text, [])], excerpts, 1)
    assert bool(item.get('performance_scope_warning')) == flagged


@pytest.mark.parametrize('machine_review', [False, True])
def test_performance_scope_warning_reaches_reading_review_without_blocking_other_results(env, machine_review):
    cfg, kb, _, api = env
    pid = kb.add_paper(title='Two task conditions', verify_level='verified')
    kb.add_chunks(pid, [
        {'page': 3, 'section': '结果', 'text': 'We evaluate classifier speed under changing dataset size. '
         'Our speed-up compared to neural network methods increases with size, going up to at least a 15,000× speed-up.'},
        {'page': 4, 'section': '结果', 'text': 'Tag prediction on YFCC100M uses one test thread. '
         'The speedup of the test phase was 600×.'},
    ])
    changed = '相对神经网络方法，加速随数据集规模增长，在最坏情况下至少达到15,000倍 [P1 p.3]。'
    observed = '相对神经网络方法，加速在较大数据规模可达到至少15,000倍 [P1 p.3]。'
    tag_prediction = 'YFCC100M 标签预测单线程测试加速600倍 [P2 p.4]。'

    class OfflineReading:
        name = 'offline-performance-scope'
        supports_semantic_review = True
        reviewed = []

        def chat_json(self, messages, *, task=None):
            if task == 'extract':
                return {'key_conclusions': changed + observed + tag_prediction,
                        'field_evidence': {'key_conclusions': ['P1 p.3', 'P2 p.4']}}
            claims = review_payload(messages)['claims']
            assert all('最坏' not in claim['text'] for claim in claims)
            self.reviewed.extend(claim['text'] for claim in claims)
            if task == 'semantic_cross_review':
                return {'differences': []}
            assert task == 'semantic_review'
            return {'reviews': [{'id': c['id'], 'verdict': 'supported', 'reason': 'Study fixture.',
                                 'evidence': c['candidate_sources']} for c in claims]}

    model = OfflineReading()
    payload = analyze_paper(kb, cfg, model, pid, force=True, with_concepts=False, semantic_review=machine_review)
    report = api.get(f'/api/paper/{pid}/semantic').json()['report']
    pending = next(row for row in report['items'] if row['text'] == changed)
    assert pending['status'] == 'needs_review' and '数据规模和比较对象' in pending['reason']
    assert pending['candidate_tags'] == ['P1']
    if machine_review:
        assert changed not in payload['key_conclusions']
        assert observed in payload['key_conclusions'] and tag_prediction in payload['key_conclusions']
        assert {observed, tag_prediction} == set(model.reviewed)
        assert report['coverage']['scope_warning_claim_ids'] == [pending['id']]
    else:
        from litprism.extract import format_analysis
        assert changed not in format_analysis(kb.get_paper(pid), payload)
        assert not model.reviewed and report['status'] == 'skipped_by_user'


@pytest.mark.parametrize('boundary', [None, 'later_page', 'another_material', 'another_paper', 'missing_block',
                                     'table_mentions_claim', 'unrelated_prose'])
def test_reading_continuation_after_intervening_table(boundary):
    texts = [
        'The authors compare the baselines.\nThey also compare\n2Using the following options',
        'AG\nSogou\n88.8\n92.9\n94.5\n92.7\nTable 1: Test accuracy. The models have\n10 hidden units.',
        '1h\n5h\n42s\n1h33\nTable 2: Running time for a single epoch.\nto Tang et al. (2015) following their',
        'protocol.\nWe report two recurrent networks (Conv-GRNN and LSTM-GRNN).',
    ]
    sources = [dict(src, page=2 if i == 0 else 3, material_id='edition1')
               for i, src in enumerate(_chain(texts))]
    if boundary in {'later_page', 'another_material', 'another_paper'}:
        key, value = {'later_page': ('page', 4), 'another_material': ('material_id', 'edition2'),
                      'another_paper': ('paper_id', 'other')}[boundary]
        for src in sources[2:]:
            src[key] = value
    elif boundary == 'missing_block':
        del sources[2]
    elif boundary == 'table_mentions_claim':
        sources[2]['text'] = '1h\n5h\n42s\n1h33\nTable 2: Results for Tang et al. and Conv-GRNN.'
        sources[3]['text'] = 'Results. This section covers a different task.'
    elif boundary == 'unrelated_prose':
        sources[2]['text'] = 'Another experiment. We compare to Tang et al. (2015) in a different setting.'
    fields = [('experiment_design', '论文依据 Tang 协议比较 Conv-GRNN 与 LSTM-GRNN [P1]。', [])]
    unit, = make_units(fields, sources, 1)
    expected = ['P3', 'P4'] if boundary is None else []
    assert unit['candidate_tags'] == ['P1', *expected] and unit['adjacent_tags'] == expected

    class SelectContinuation:
        def chat_json(self, messages, *, task):
            assert task == 'semantic_review'
            claim, = review_payload(messages)['claims']
            assert claim['candidate_sources'] == ['P1', *expected]
            return {'reviews': [{'id': claim['id'], 'verdict': 'supported',
                                 'reason': 'Controlled continuation selection.', 'evidence': ['P1', 'P3', 'P4']}]}

    item, = review_units([unit], sources, Config(), SelectContinuation())
    if boundary is None:
        assert item['status'] == 'machine_supported'
        assert [(q['chunk_id'], q['page'], q['quote']) for q in item['quotes']] == [
            (sources[i]['id'], sources[i]['page'], texts[i]) for i in (0, 2, 3)]
    else:
        assert item['status'] == 'needs_review' and not item['quotes']


def test_split_fragments_do_not_produce_duplicate_citation_tags():
    from litprism.evidence import citations_for
    cites = citations_for(_split_excerpts())
    assert [c['tag'] for c in cites] == ['P1']
    assert cites[0]['chunk_id'] == 'chunk1'


def test_cross_failure_limit_counts_consecutive_failures_only():
    from litprism.llm import OutputLimitError
    from litprism.semantics import reconcile
    items = make_units([('key_conclusions', ''.join(f'第{i}条陈述 [P1]。' for i in range(9)), [])],
                       [EXCERPT], 1)
    for item in items:
        item['status'] = 'machine_supported'
    class Alternating:
        calls = 0
        def chat_json(self, messages, **kwargs):
            self.calls += 1
            if self.calls in (1, 3, 5):
                raise OutputLimitError('fixture')
            return {'differences': []}
    model = Alternating()
    _, coverage = reconcile(items, Config(), model)
    assert model.calls == 6
    assert coverage['partial'] and not coverage['complete']
    assert coverage['error'] is None


def test_global_budget_exhaustion_keeps_unchecked_items_pending():
    class NoCalls(Reviewer):
        remaining_calls = 0
        def chat_json(self, *args, **kwargs):
            raise AssertionError('Budget exhausted: no request may be sent')
    fields = [('key_conclusions', '第一条 [P1]。第二条 [P1]。', [])]
    report = run_review([(fields, [EXCERPT])], [EXCERPT], Config(), NoCalls())
    assert report['pending'] == 2 and not report['passed']
    assert report['usage']['calls'] == 0
    assert not report['coverage']['complete']


# ---------------------------------------------------------------------------
# 跨批比较的分桶范围：只在同字段内比较，预算不足时按字段如实报告
# ---------------------------------------------------------------------------

def test_cross_scope_is_limited_to_same_field():
    items = []
    for field in ('key_conclusions', 'methodology'):
        unit = units()[0]
        unit.update(id=field, field=field, text='claim', status='machine_supported')
        items.append(unit)
    model = Reviewer()
    _, coverage = reconcile(items, Config(), model)
    assert model.calls == []                       # 每桶只有 1 条 → 无对可比
    assert coverage['method'] == 'by_field_tile_pairs'
    assert coverage['complete'] and not coverage['fields_pending']


def test_no_builtin_ceiling_stops_the_cross_check():
    """旧的 40 次硬上限已取消：超过 40 对仍要跑完，而不是把后半篇判成未覆盖。"""
    items = [dict(units()[0], id=f'cl{i}', field='key_conclusions', text=f'claim {i}',
                  status='machine_supported') for i in range(60)]
    model = Reviewer()
    _, coverage = reconcile(items, Config(), model)
    assert coverage['calls'] > 40
    assert coverage['complete'] is True and coverage['skipped_claim_ids'] == []


# ---------------------------------------------------------------------------
# 已知模型能力时：复核复用全文前缀，并按内容一次核对多条
# ---------------------------------------------------------------------------

def capacity_cfg(window=1_000_000, output=384_000):
    cfg = Config()
    cfg.llm.automatic_output = True
    cfg.llm.model_window_tokens = window
    cfg.llm.model_max_output_tokens = output
    return cfg


def test_capacity_mode_reviews_many_claims_in_one_call():
    items = []
    for i in range(14):                      # 必须是不同对象，同一 dict 会被 id 覆盖
        item = dict(units()[0])
        item['id'] = f'cl{i}'
        items.append(item)
    model = Reviewer()
    review_units(items, [EXCERPT], capacity_cfg(), model)
    assert [len(p['claims']) for _, p in model.calls] == [14]
    assert all(i['status'] == 'machine_supported' for i in items)


def test_capacity_mode_reuses_the_extraction_full_text_prefix():
    seen = []
    class Capturing(Reviewer):
        def chat_json(self, messages, task='', **kwargs):
            seen.append(messages[-1]['content'])
            return super().chat_json(messages, task=task, **kwargs)
    review_units(units(), [EXCERPT], capacity_cfg(), Capturing())
    content = seen[0]
    assert 'chunk_id=chunk1' in content and '【待核对陈述】' in content
    assert content.index('chunk_id=chunk1') < content.index('【待核对陈述】')


def test_prefix_is_dropped_when_it_alone_exceeds_the_window():
    seen = []
    class Capturing(Reviewer):
        def chat_json(self, messages, task='', **kwargs):
            seen.append(messages[-1]['content'])
            return super().chat_json(messages, task=task, **kwargs)
    # 未被引用的超长片段只进前缀：容量装得下单条消息、装不下全文
    big = {**EXCERPT, 'tag': 'P9', 'id': 'chunk9', 'text': '长原文 ' * 20000}
    review_units(units(), [EXCERPT, big], capacity_cfg(window=50_000, output=500), Capturing())
    assert '【待核对陈述】' not in seen[0]
    assert json.loads(seen[0])['claims']


# ---------------------------------------------------------------------------
# 差异层接能力：一个 tile 装得下全部陈述，且不再因"报满 4 条"判未覆盖
# ---------------------------------------------------------------------------

def cross_units(n, field='key_conclusions'):
    out = []
    for i in range(n):
        out.append({'id': f'cl{i}', 'field': field, 'batch': i//20+1,
                    'text': f'claim {i} about perplexity on PTB', 'facts': [],
                    'candidate_tags': [], 'adjacent_tags': [], 'status': 'machine_supported'})
    return out


def test_capacity_mode_cross_check_fits_all_claims_and_completes():
    model = Reviewer()
    units = cross_units(240)
    _, coverage = reconcile(units, capacity_cfg(), model)
    assert coverage['tiles'] == 1 and coverage['calls'] == 1
    assert coverage['complete'] is True and coverage['skipped_claim_ids'] == []
    assert all(u['status'] == 'machine_supported' for u in units)


def test_four_or_more_differences_are_not_treated_as_incomplete():
    class Many(Reviewer):
        def chat_json(self, messages, task='', **kwargs):
            if task == 'semantic_cross_review':
                self.calls.append((task, {}))
                return {'differences': [
                    {'claim_ids': ['cl0', 'cl1'], 'reason': 'conflict A'},
                    {'claim_ids': ['cl2', 'cl3'], 'reason': 'conflict B'},
                    {'claim_ids': ['cl4', 'cl5'], 'reason': 'conflict C'},
                    {'claim_ids': ['cl0', 'cl5'], 'reason': 'conflict D'},
                ]}
            return super().chat_json(messages, task=task, **kwargs)
    units = cross_units(6)
    differences, coverage = reconcile(units, capacity_cfg(), Many())
    assert len(differences) == 4
    assert coverage['complete'] is True          # 报满不等于没报完
    assert all(u['status'] == 'needs_review' for u in units)


def test_packed_cross_review_keeps_whole_fields_and_isolates_conclusions():
    claims = [dict(units()[0], id=f'{field}-{n}', field=field)
              for field in ('limitations', 'methodology', 'key_conclusions') for n in range(3)]
    model = Reviewer()
    _, coverage = reconcile(claims, capacity_cfg(), model, pack_fields=True)
    assert coverage['complete'] and coverage['calls'] == 2
    assert coverage['fields_done'] == ['key_conclusions', 'limitations', 'methodology']
    assert [len(p['claims']) for _, p in model.calls] == [6, 3]
    assert {c['id'] for _, p in model.calls for c in p['claims']} == {u['id'] for u in claims}
    assert {c['field'] for c in model.calls[0][1]['claims']} == {'limitations', 'methodology'}
    bad = Reviewer(differences=[{'claim_ids': ['limitations-0', 'methodology-1'], 'reason': 'mixed'}])
    with pytest.raises(ValueError, match='混用'):
        reconcile(claims, capacity_cfg(), bad, pack_fields=True)
    _, separate = reconcile(claims, Config(), Reviewer(), pack_fields=True)
    assert separate['calls'] == 3


@pytest.mark.parametrize('packed', [False, True])
def test_source_score_review_without_generated_facts(packed):
    def claim(cid, number, variant='', task='audio transcription', pid='study', chunk=None):
        excerpt = f'On the {task} benchmark, our {variant}model achieves a WER score of {number}.'
        return dict(units()[0], id=cid, text=f'报告 WER {number}。', status='machine_supported',
                    quotes=[dict(paper_id=pid, chunk_id=chunk or cid, quote=excerpt)], facts=[])

    a, b = claim('a', '8.2'), claim('b', '8.5', 'large ')
    assert not reconcile(copy.deepcopy([a, b]), capacity_cfg(), Reviewer(), comparison=True)[0]
    diff, coverage = reconcile([a, b], capacity_cfg(), Reviewer(), pack_fields=packed)
    assert coverage['complete'] and len(diff) == 1 and diff[0]['method'] == 'source_score'
    assert a['status'] == b['status'] == 'needs_review'
    for second in [claim('b', '8.20'), claim('b', '8.5', pid='other'),
                   claim('b', '8.5', task='spoken digits'), claim('b', '8.5', chunk='a'),
                   claim('b', '8.5', 'small '), dict(claim('b', '8.5'), text='报告 WER 18.5。')]:
        first = claim('a', '8.2', 'large ')
        assert not reconcile([first, second], capacity_cfg(), Reviewer(), pack_fields=packed)[0]


def test_cross_review_pack_preserves_pairs_and_detected_conflict():
    """Identical field-local checks for both plans, including an empty model verdict."""
    from itertools import combinations

    claims = []
    for field, size in [('research_question', 3), ('limitations', 5), ('innovations', 8),
                        ('key_conclusions', 4), ('methodology', 25)]:
        for n in range(size):
            claims.append(dict(units()[0], id=f'{field}-{n}', field=field, batch=1+n%2,
                               status='machine_supported', facts=[]))
    for n, value in enumerate(['7.8', '8.3']):
        claims[n].update(text=f'报告 WER {value}。', quotes=[{
            'paper_id': 'study', 'chunk_id': f'chunk-{n}',
            'quote': f'On the voice recognition task, our model achieved a WER score of {value}.'}])
    fields = {u['id']: u['field'] for u in claims}
    expected = {(a, b) for a, b in combinations(fields, 2) if fields[a] == fields[b]}
    for packed, calls in [(True, 3), (False, 5)]:
        reviewer = Reviewer()
        inputs = copy.deepcopy(claims)
        diffs, coverage = reconcile(inputs, capacity_cfg(), reviewer, pack_fields=packed)
        assert coverage['complete'] and coverage['calls'] == calls
        assert coverage['fields_done'] == sorted(set(fields.values()))
        assert [d['claim_ids'] for d in diffs] == [['research_question-0', 'research_question-1']]
        assert [u['id'] for u in inputs if u['status'] == 'needs_review'] == diffs[0]['claim_ids']
        visited = []
        for _, payload in reviewer.calls:
            ids = [q['id'] for q in payload['claims']]
            visited.extend((a, b) for a, b in combinations(ids, 2) if fields[a] == fields[b])
        assert set(visited) == expected and len(visited) == len(expected)
