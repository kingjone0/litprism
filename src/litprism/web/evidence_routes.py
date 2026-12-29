"""统一来源详情和右栏人工审核入口。"""
from __future__ import annotations

import json

from fastapi import HTTPException

from ..knowledge import create_source, get_source, review_source, source_chunk
from ..pdf_evidence import pdf_digest, render_page
from ..whitelist import is_citable


def _parse_authors(raw):
    """作者在库里是 JSON 文本；直接透传会让前端把 `["A", "B"]` 原样打出来。"""
    if not raw:
        return []
    if isinstance(raw, list):
        return [str(v) for v in raw]
    try:
        value = json.loads(raw)
    except (TypeError, ValueError):
        return [part.strip() for part in str(raw).split(';') if part.strip()]
    if isinstance(value, list):
        return [str(v) for v in value]
    return [str(value)] if str(value).strip() else []


def evidence_detail(kb, ref):
    with kb._tx_lock:
        return _evidence_detail(kb, ref)


def _evidence_detail(kb, ref):
    chunk = source_chunk(kb, ref)
    source = get_source(kb, chunk['source_id'] if chunk else ref)
    if source:
        acquired = kb._con.execute('SELECT created_at FROM chat_evidence_grants WHERE source_id=? ORDER BY rowid DESC LIMIT 1',
                                   (source['id'],)).fetchone()
        return {**source, 'source_kind': source['kind'], 'trust_level': source['effective_status'],
                'acquisition': 'search_summary' if acquired else None, 'acquired_at': acquired['created_at'] if acquired else None,
                'text': chunk['text'] if chunk else source['content'][:5000], 'page': None,
                'citable': source['citable'], 'chunk_id': chunk['id'] if chunk else None}
    row = kb._con.execute('''SELECT c.*,p.title,p.url,p.doi,p.authors,p.verify_level,p.verify_evidence,
                      p.deleted_at FROM chunks c JOIN papers p ON p.id=c.paper_id WHERE c.id=?''', (ref,)).fetchone()
    if row is None:
        raise HTTPException(404, '来源已不存在，不能替换为其他来源。')
    data = dict(row)
    data['has_pdf_page'] = bool(pdf_digest(kb, data))
    data['authors'] = _parse_authors(data.get('authors'))
    data['material'] = next((m for m in kb.list_materials(data['paper_id']) if m['id'] == data.get('material_id')), None)
    return {**data, 'source_kind': 'paper', 'chunk_id': data['id'], 'trust_level': 'deleted' if data['deleted_at'] else data['verify_level'],
            'citable': not data['deleted_at'] and is_citable(data['verify_level'])}


def register_evidence(app, kb, cfg, verifier):
    @app.get('/api/evidence')
    def sources():
        return {'items': [{k:s[k] for k in ('id','kind','title','url','status','effective_status','created_at')}
                          for r in kb._con.execute('SELECT id FROM evidence_sources ORDER BY rowid DESC LIMIT 300')
                          if (s := get_source(kb, r['id']))]}

    @app.post('/api/evidence')
    def create(req: dict):
        try:
            return create_source(kb, kind=req.get('kind'), title=req.get('title'), content=req.get('content'), url=req.get('url'))
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from exc

    @app.post('/api/evidence/search')
    def search(req: dict):
        return discover_web(kb, cfg, req.get('query'))

    @app.get('/api/evidence/{ref}')
    def detail(ref: str):
        return evidence_detail(kb, ref)

    @app.get('/api/evidence/{ref}/pdf-page')
    def original_page(ref: str):
        with kb._tx_lock:
            row = kb._con.execute('SELECT paper_id, material_id, page, text FROM chunks WHERE id=?',
                                  (ref,)).fetchone()
            digest = pdf_digest(kb, dict(row)) if row else None
        if not digest:
            raise HTTPException(404, '未找到与该证据唯一对应的 PDF 原件。')
        try:
            return render_page(cfg, digest, row['page'], row['text'])
        except Exception as exc:
            raise HTTPException(422, '原件缺失、校验失败或无法读取该页。请核对下方摘录。') from exc

    @app.post('/api/evidence/{ref}/review')
    def review(ref: str, req: dict):
        current = evidence_detail(kb, ref)
        if current['source_kind'] == 'paper':
            from ..whitelist import Whitelist
            if current.get('deleted_at'):
                raise HTTPException(409, '文献已在回收站，请先恢复。')
            if req.get('action') != 'confirm' or not str(req.get('note') or '').strip():
                raise HTTPException(400, '论文放行需要填写人工确认依据。')
            latest = verifier.verify(title=current['title'], doi=current.get('doi'))
            try:
                Whitelist(kb).add(title=current['title'], doi=current.get('doi'), reason=req['note'],
                                  level_at_confirm=latest.level, verify_evidence=latest.to_dict())
            except ValueError as exc:
                raise HTTPException(400, str(exc)) from exc
        else:
            try:
                review_source(kb, current['id'], action=req.get('action'), note=req.get('note'), content_hash=req.get('content_hash'))
            except ValueError as exc:
                raise HTTPException(409, str(exc)) from exc
        return evidence_detail(kb, ref)


    @app.post('/api/candidates/{cid}/import')
    def candidates_import(cid: str, material_policy: str = 'replace'):
        from ..remote import import_candidate
        try:
            return import_candidate(kb, cfg, verifier, cid, material_policy=material_policy)
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from exc
        except Exception as exc:  # noqa: BLE001
            raise HTTPException(502, f'导入失败：{type(exc).__name__}') from exc

    @app.post('/api/candidates/{cid}/attach')
    def candidates_attach(cid: str, body: dict):
        from ..candidates import attach_paper
        paper_id = (body or {}).get('paper_id') or ''
        try:
            return attach_paper(kb, cid, paper_id)
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from exc

    @app.post('/api/candidates/{cid}/fetch')
    def candidates_fetch(cid: str, material_policy: str = 'replace'):
        from ..remote import fetch_candidate_pdf
        try:
            return fetch_candidate_pdf(kb, cfg, verifier, cid, material_policy=material_policy)
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from exc
        except Exception as exc:  # noqa: BLE001 - 网络/解析异常统一报 502，不泄漏堆栈
            raise HTTPException(502, f'取全文失败：{type(exc).__name__}') from exc

    @app.get('/api/candidates')
    def candidates_list(kind: str | None = None, status: str | None = None,
                        query: str | None = None, hide_in_library: bool = False, limit: int = 50):
        from ..candidates import list_candidates
        try:
            return {'items': list_candidates(kb, kind=kind, status=status, query=query,
                                             hide_in_library=hide_in_library, limit=limit)}
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from exc

    @app.post('/api/candidates')
    def candidates_add(req: dict):
        from ..candidates import add_manual_candidate
        try:
            return add_manual_candidate(kb, title=req.get('title') or '', url=req.get('url'),
                                        doi=req.get('doi'), arxiv_id=req.get('arxiv_id'),
                                        year=req.get('year'), note=req.get('note'))
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from exc

    @app.post('/api/candidates/sync')
    def candidates_sync():
        from ..candidates import sync_library
        return sync_library(kb)

    @app.post('/api/candidates/{cid}/status')
    def candidates_status(cid: str, req: dict):
        from ..candidates import set_candidate_status
        try:
            return set_candidate_status(kb, cid, req.get('status'), paper_id=req.get('paper_id'))
        except ValueError as exc:
            raise HTTPException(400, str(exc)) from exc


def discover_web(kb, cfg, query):
    import requests

    from ..secrets import SecretStore
    if not isinstance(query, str) or not query.strip() or len(query) > 2000:
        raise HTTPException(400, '搜索问题必须是 1–2000 字符的文本。')
    query = query.strip()
    if cfg.websearch.provider != 'tavily':
        raise HTTPException(503, '当前未启用 Tavily 网页候选搜索。')
    key = SecretStore(cfg.data_path).get(cfg.websearch.api_key_ref)
    if not key:
        raise HTTPException(503, '网页搜索密钥未配置或无法解密；可先手动保存网页原文片段。')
    try:
        response = requests.post('https://api.tavily.com/search', headers={'Authorization': 'Bearer '+key},
            json={'query': query, 'search_depth': 'basic', 'max_results': min(10, max(1, cfg.websearch.max_results)),
                  'include_answer': False, 'include_raw_content': False}, timeout=30)
        response.raise_for_status()
        records = response.json().get('results') or []
        if not isinstance(records, list):
            raise ValueError('Invalid results schema')
    except Exception as exc:
        raise HTTPException(502, '网页搜索失败，请检查服务配置或稍后重试。') from exc
    items = []
    for record in records:
        if not isinstance(record, dict):
            continue
        try:
            items.append(create_source(kb, kind='web', title=record.get('title'), content=record.get('content'), url=record.get('url')))
        except ValueError:
            continue
    pool = None
    try:
        from ..candidates import save_candidates
        pool = save_candidates(kb, [{'title': i.get('title'), 'url': i.get('url'),
                                     'abstract': (i.get('content') or '')[:500]} for i in items],
                               query=query, kind='web', source='tavily')
    except Exception:  # noqa: BLE001 - 留档失败不影响已保存的快照
        pool = None
    return {'items': items, 'candidates': pool,
            'note': '搜索摘要快照，未人工审核；可在本轮明确授权时作外部证据，进入可信知识库须人工确认。'}
