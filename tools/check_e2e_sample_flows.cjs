/** Real-browser E2E acceptance across 8 user flows on packaged LitPrism sidecar. */
const { chromium, expect } = require('playwright/test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

(async () => {
  const base = process.env.LITPRISM_ACCEPTANCE_URL;
  const token = process.env.LITPRISM_ACCEPTANCE_TOKEN;
  const fixtureUrl = process.env.LITPRISM_FIXTURE_URL;
  const fixtureKey = process.env.LITPRISM_FIXTURE_KEY;
  const corpusDir = process.env.LITPRISM_CORPUS_DIR;
  const shotsDir = process.env.LITPRISM_SHOTS_DIR;
  const knowledgeMarker = process.env.LITPRISM_KNOWLEDGE_MARKER;
  const stateFile = process.env.LITPRISM_STATE_FILE;
  const releaseFile = process.env.LITPRISM_STREAM_RELEASE_FILE;
  if (!base || !token || !corpusDir) throw new Error('Run via tools/check_e2e_sample_flows.py');

  fs.mkdirSync(shotsDir, { recursive: true });
  const shot = async (page, name) => {
    await page.screenshot({ path: path.join(shotsDir, name), animations: 'disabled' });
  };
  const authHeaders = { 'X-LitPrism-Token': token, 'Content-Type': 'application/json' };
  const rawApi = async (method, p, body) => {
    const res = await fetch(base + p, {
      method,
      headers: authHeaders,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const text = await res.text();
    const json = text ? (() => { try { return JSON.parse(text); } catch { return { raw: text }; } })() : null;
    return { status: res.status, data: json };
  };

  const browser = await chromium.launch({
    channel: 'chrome',
    headless: true,
    args: ['--disable-gpu', '--disable-gpu-compositing', '--no-sandbox'],
  });
  const errors = [];
  const badResponses = [];
  const expectedStatuses = new Set();
  const report = {};

  try {
    const page = await browser.newPage({ viewport: { width: 1360, height: 880 } });
    page.on('pageerror', e => errors.push('pageerror: ' + e.message));
    page.on('console', m => {
      if (m.type() === 'error') {
        const txt = m.text();
        if (!txt.includes('409') && !txt.includes('400')) errors.push('console.error: ' + txt);
      }
    });
    page.on('response', r => {
      if (r.status() >= 500 || (r.status() >= 400 && !expectedStatuses.has(`${r.status()} ${new URL(r.url()).pathname}`))) {
        if (!r.url().includes('/api/upload') && !r.url().includes('favicon')) {
          badResponses.push(`${r.status()} ${r.url()}`);
        }
      }
    });
    page.on('dialog', d => d.accept());
    await page.route('**/*', route => route.request().url().startsWith(base) ? route.continue() : route.abort());

    // === Flow 1: First launch, settings, DPAPI provider key, source toggle live reload, 4 themes ===
    await page.goto(`${base}/#t=${encodeURIComponent(token)}`);
    await page.locator('[data-view=settings]').first().click();
    await page.locator('#settingsNav [data-set=general]').click();
    for (const theme of ['paper', 'paper-dark', 'minimal', 'glass']) {
      await page.locator(`[data-theme-id="${theme}"]`).click();
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    }
    await page.locator('[data-theme-id="paper"]').click();
    // Configure provider with API key via real API & confirm DPAPI backend + masking + live Bearer.
    const pvRes = await rawApi('POST', '/api/providers', {
      name: 'AcceptanceFixture',
      base_url: fixtureUrl,
      api_key: fixtureKey,
      chat_model: 'fixture',
    });
    assert.equal(pvRes.status, 200, JSON.stringify(pvRes));
    const pid = pvRes.data.id;
    const pvs = (await rawApi('GET', '/api/providers')).data;
    assert.equal(pvs.secrets.backend, 'dpapi', 'Expected Windows DPAPI backend');
    assert(!JSON.stringify(pvs).includes(fixtureKey), 'API key leaked in /api/providers');
    assert.equal((await rawApi('POST', `/api/providers/${pid}/fetch-models`, {})).status, 200);
    await rawApi('PUT', `/api/providers/${pid}/models`, {
      models: [{ model_id: 'fixture', window_tokens: 1000000, max_output_tokens: 384000 }],
    });
    await rawApi('POST', `/api/providers/${pid}/active`, { model_id: 'fixture' });
    // Toggle all verification sources off, then crossref on/off live without restart.
    const srcCfg = (await rawApi('GET', '/api/status')).data.config.sources;
    const disableAll = {};
    for (const [k, v] of Object.entries(srcCfg)) {
      if ('enabled' in v) disableAll[k] = { enabled: false };
    }
    await rawApi('PATCH', '/api/config', { sources: disableAll });
    assert.deepEqual((await rawApi('GET', '/api/status')).data.sources, []);
    await rawApi('PATCH', '/api/config', { sources: { crossref: { enabled: true } } });
    assert.deepEqual((await rawApi('GET', '/api/status')).data.sources, ['crossref']);
    await rawApi('PATCH', '/api/config', { sources: { crossref: { enabled: false } } });
    assert.deepEqual((await rawApi('GET', '/api/status')).data.sources, []);

    await page.locator('#settingsNav [data-set=model]').click();
    await expect(page.locator('#settingsPanes')).toContainText('AcceptanceFixture');
    await shot(page, '01-settings-dpapi.png');
    await page.locator('#btnCloseSettings').click();
    report.flow1_settings_dpapi_themes = 'passed';
    console.log('PASS Flow 1: Settings, DPAPI, source live reload, 4 themes');

    // === Flow 2: Corpus import (Chinese+space, multi-page, short, dup, md), whitelist, nested group, search ===
    const uploadAndAllow = async filename => {
      const full = path.join(corpusDir, filename);
      await page.locator('.workspace-nav [data-view=library]').click();
      await page.locator('#importFiles').setInputFiles(full);
      const verifyBtn = page.locator('[data-import-verify]').first();
      await expect(verifyBtn).toBeVisible({ timeout: 20000 });
      await verifyBtn.click();
      await expect(page.locator('#wlReason')).toBeVisible();
      await page.locator('#wlReason').fill(`E2E acceptance whitelist: ${filename}`);
      await page.locator('#btnWlConfirm').click();
      await expect(page.locator('#verifyResult')).toContainText('manual_confirmed');
      await page.locator('.workspace-nav [data-view=library]').click();
      await page.locator('#importFiles').setInputFiles(full);
      await page.waitForTimeout(800);
    };
    await uploadAndAllow('01-中文空格研究 样本A.pdf');
    await expect(page.locator('#paperList .list-item')).toHaveCount(1);
    // Duplicate of 01 must NOT create a second row.
    await page.locator('#importFiles').setInputFiles(path.join(corpusDir, '04-duplicate-of-01.pdf'));
    await page.waitForTimeout(1000);
    await expect(page.locator('#paperList .list-item')).toHaveCount(1);
    await uploadAndAllow('02-multipage-table-study.pdf');
    await uploadAndAllow('03-short-incomplete-note.pdf');
    await uploadAndAllow('05-research-notes.md');
    await expect(page.locator('#paperList .list-item')).toHaveCount(4);

    // Create nested collection group and move OrchidAlpha + CobaltBeta into it.
    await page.locator('#btnCollection').click();
    await page.locator('#researchTask [name=name]').fill('主实验');
    await page.locator('#researchTask [type=submit]').click();
    await expect(page.locator('#researchTask')).toHaveCount(0);
    const parentGroupId = (await rawApi('GET', '/api/collections')).data.items.find(c => c.name === '主实验').id;
    await page.locator('#btnCollection').click();
    await page.locator('#researchTask [name=name]').fill('消融组');
    const parentSelect = page.locator('#researchTask [name=parent_id]');
    if (await parentSelect.count()) await parentSelect.selectOption(parentGroupId);
    await page.locator('#researchTask [type=submit]').click();
    await expect(page.locator('#researchTask')).toHaveCount(0);
    const subGroupId = (await rawApi('GET', '/api/collections')).data.items.find(c => c.name === '消融组').id;
    const papers = (await rawApi('GET', '/api/papers')).data.items;
    const p1 = papers.find(p => p.title.includes('OrchidAlpha'));
    const p2 = papers.find(p => p.title.includes('CobaltBeta'));
    const p3 = papers.find(p => p.title.includes('GammaShort'));
    const pMd = papers.find(p => p.title.includes('DeltaNote'));
    assert(p1 && p2 && p3 && pMd, JSON.stringify(papers.map(p => p.title)));
    assert.equal(pMd.title, 'DeltaNote Reading Memo', 'Markdown heading prefix should be stripped');
    assert.deepEqual(p1.authors || [], [], 'Body prose should not be extracted as author');
    await page.locator(`[data-select-paper="${p1.id}"]`).check();
    await page.locator(`[data-select-paper="${p2.id}"]`).check();
    await page.locator('#btnMovePapers').click();
    await page.locator('#researchTask [name=collection_id]').selectOption(subGroupId);
    await page.locator('#researchTask [type=submit]').click();
    await expect(page.locator('#researchTask')).toHaveCount(0);
    await page.locator('#collectionFilter').selectOption(subGroupId);
    await expect(page.locator('#paperList .list-item')).toHaveCount(2);
    await page.locator('#collectionFilter').selectOption('');
    await expect(page.locator('#paperList .list-item')).toHaveCount(4);
    await expect(page.locator('#paperList > .list-item > .paper-open')).toHaveCount(4);
    await expect(page.locator('#paperList > .paper-open')).toHaveCount(0);
    await shot(page, '02-library-corpus-groups.png');
    report.flow2_corpus_dedup_groups = 'passed';
    console.log('PASS Flow 2: Corpus import, dedup, whitelist, nested groups');

    // === Flow 3: Single-paper N01 analysis (503 interrupt -> reload -> explicit resume) + annotation + export ===
    // Verify via API + UI reload that 503 interrupt persists and requires explicit retry.
    const ar1 = (await rawApi('POST', `/api/paper/${p1.id}/analysis-runs`, {
      semantic_review: true, with_concepts: false,
    })).data;
    assert(ar1.run_id && ar1.task_id, JSON.stringify(ar1));
    let t1;
    for (let i = 0; i < 150; i++) {
      t1 = (await rawApi('GET', `/api/tasks/${ar1.task_id}`)).data;
      if (!['queued', 'running', 'cancelling'].includes(t1.status)) break;
      await page.waitForTimeout(100);
    }
    const runAfter1 = (await rawApi('GET', `/api/analysis-runs/${ar1.run_id}`)).data;
    // Analysis runs execute resume asynchronously: without retry_failed, the task must fail without re-sending.
    if (runAfter1.status !== 'completed') {
      const noRetry = (await rawApi('POST', `/api/analysis-runs/${ar1.run_id}/resume`, {})).data;
      assert(noRetry.task_id, JSON.stringify(noRetry));
      let tNoRetry;
      for (let i = 0; i < 150; i++) {
        tNoRetry = (await rawApi('GET', `/api/tasks/${noRetry.task_id}`)).data;
        if (!['queued', 'running', 'cancelling'].includes(tNoRetry.status)) break;
        await page.waitForTimeout(100);
      }
      assert.equal(tNoRetry.result.status, 'needs_retry', JSON.stringify(tNoRetry));
      assert.equal(tNoRetry.result.retry_required, true);
      assert.equal(tNoRetry.result.spent.extract, 1);
      assert.equal(tNoRetry.result.spent.semantic_review, 1);
      const confirmed = (await rawApi('POST', `/api/analysis-runs/${ar1.run_id}/resume`, { retry_failed: true })).data;
      for (let i = 0; i < 150; i++) {
        const cur = (await rawApi('GET', `/api/tasks/${confirmed.task_id}`)).data;
        if (!['queued', 'running', 'cancelling'].includes(cur.status)) break;
        await page.waitForTimeout(100);
      }
      const runFinal = (await rawApi('GET', `/api/analysis-runs/${ar1.run_id}`)).data;
      assert(['completed', 'partial'].includes(runFinal.status), JSON.stringify(runFinal));
      assert.equal(runFinal.spent.extract, 1);
      assert(runFinal.spent.semantic_review >= 2, JSON.stringify(runFinal.spent));
    }
    // Also analyze p3 (2-page minimal PDF -> partial/section_coverage expected).
    const ar3 = (await rawApi('POST', `/api/paper/${p3.id}/analysis-runs`, {
      semantic_review: true, with_concepts: false,
    })).data;
    for (let i = 0; i < 150; i++) {
      const cur = (await rawApi('GET', `/api/tasks/${ar3.task_id}`)).data;
      if (!['queued', 'running', 'cancelling'].includes(cur.status)) break;
      await page.waitForTimeout(100);
    }
    const p3Analysis = (await rawApi('GET', `/api/paper/${p3.id}`)).data.analysis;
    assert(p3Analysis && p3Analysis._coverage && !p3Analysis._coverage.complete, 'Expected 2-page note partial');

    await page.locator('.workspace-nav [data-view=library]').click();
    await page.locator(`#paperList [data-paper="${p1.id}"]`).click();
    await expect(page.locator('#paperDetail')).toContainText('OrchidAlpha');
    await shot(page, '03-paper-analysis.png');

    // Create annotation on p1 and verify Annotations view + export.
    const p1Text = (await rawApi('GET', `/api/paper/${p1.id}/text`)).data;
    const ch0 = p1Text.pages[0].chunks[0];
    const annRes = await rawApi('POST', `/api/paper/${p1.id}/annotations`, {
      material_id: p1Text.material_id,
      page: 1,
      quote: ch0.text.slice(0, 50),
      note: 'E2E 关键准确率标注 89.1% -> 92.4%',
      chunk_id: ch0.chunk_id,
    });
    assert.equal(annRes.status, 200);
    await page.locator('.workspace-nav [data-view=annotations]').click();
    await expect(page.locator('#viewAnnotations, [data-pane=annotations]')).toContainText('E2E 关键准确率标注');
    // Test real UI download buttons under token-guarded sidecar (previously HTTP 401 without X-LitPrism-Token!).
    const [annMdDl] = await Promise.all([
      page.waitForEvent('download'),
      page.locator('[data-ann-export-all="md"]').click(),
    ]);
    assert.equal(annMdDl.suggestedFilename(), 'annotations-all.md');
    const annMdText = fs.readFileSync(await annMdDl.path(), 'utf-8');
    assert(annMdText.includes('# 阅读标注汇总') && annMdText.includes('89.1% -> 92.4%'), annMdText);
    await page.locator('#annPaperFilter').selectOption(p1.id);
    const [annCsvDl] = await Promise.all([
      page.waitForEvent('download'),
      page.locator('[data-ann-export-all="csv"]').click(),
    ]);
    assert.equal(annCsvDl.suggestedFilename(), `annotations-${p1.id}.csv`);
    const annCsvText = fs.readFileSync(await annCsvDl.path(), 'utf-8');
    assert(annCsvText.includes('paper_id,paper_title,doi,page,chunk_id,quote,note,created_at') && annCsvText.includes('89.1% -> 92.4%'));
    await shot(page, '04-annotations-view.png');
    report.flow3_analysis_and_annotations = { status: 'passed', p1_run_status: runAfter1.status };
    console.log('PASS Flow 3: N01 analysis, partial memo, annotation & export');

    // === Flow 4: Strict multi-turn streaming chat, draft persistence, scope lock, cite-chip ===
    const conv = (await rawApi('POST', '/api/conversations', {
      title: 'E2E 严格范围多轮对话',
      scope: { mode: 'strict', paper_ids: [p1.id, p2.id] },
    })).data;
    await page.evaluate(async id => { await loadSidebar(); await openView('chat', { convId: id }); }, conv.id);
    await page.locator('#chatInput').fill('草稿保持测试文本');
    await page.locator('.workspace-nav [data-view=library]').click();
    await page.reload();
    await expect(page.locator('#paperList .list-item')).toHaveCount(4, { timeout: 10000 });
    await page.locator('#convList .side-item').filter({ hasText: 'E2E 严格范围多轮对话' }).click();
    await expect(page.locator('#chatInput')).toHaveValue('草稿保持测试文本');

    // Start live streaming turn 1; confirm draft arrives before DB saves assistant message.
    await page.locator('#chatInput').fill('OrchidAlpha accuracy on Benchmark X?');
    await page.locator('#btnSend').click();
    await page.waitForTimeout(800);
    const midMsgs = (await rawApi('GET', `/api/conversations/${conv.id}/messages`)).data.items;
    assert(!midMsgs.some(m => m.role === 'assistant'), 'Assistant message saved before stream finished!');
    fs.writeFileSync(releaseFile, 'go');
    await expect(page.locator('.from-assistant')).toHaveCount(1, { timeout: 20000 });
    await expect(page.locator('#scopeChip')).toContainText('仅限：2 篇文献');
    await expect(page.locator('#scopeChip')).toHaveAttribute('title', '按其他范围新建对话');
    // Equivalent CSS viewport to a 960×640 client at 200% WebView2 scale.
    const regularSize = page.viewportSize();
    await page.setViewportSize({ width: 480, height: 320 });
    const stream = page.locator('#chatStream');
    const input = page.locator('#chatInput');
    const runs = page.locator('#chatRunPanel > summary');
    const meter = page.locator('#chatContextMeter > summary');
    await expect(runs).toContainText('结果已保存');
    const readingHeight = await stream.evaluate(el => el.clientHeight);
    assert(readingHeight >= 120, 'Insufficient reading space: ' + readingHeight);
    await runs.click();
    await expect(page.locator('.chat-run-list')).toBeInViewport({ ratio: 0.99 });
    assert.equal(await stream.evaluate(el => el.clientHeight), readingHeight);
    await page.keyboard.press('Escape');
    await expect(page.locator('.chat-run-list')).toBeHidden();
    await expect(runs).toBeFocused();
    const draft = '请核对原文并列出证据。\n'.repeat(20);
    await input.fill(draft);
    assert(await input.evaluate(el => el.scrollHeight > el.clientHeight));
    assert(await stream.evaluate(el => el.clientHeight) >= 100);
    await expect(page.locator('#scopeChip')).toContainText('仅限：2 篇文献');
    await expect(page.locator('#chatModel')).toBeInViewport({ ratio: 0.99 });
    await meter.click();
    await expect(page.locator('.context-meter-panel')).toBeInViewport({ ratio: 0.99 });
    await page.keyboard.press('Escape');
    await expect(page.locator('.context-meter-panel')).toBeHidden();
    await page.setViewportSize(regularSize);
    await expect(input).toHaveValue(draft);
    await page.setViewportSize({ width: 480, height: 320 });
    await expect(input).toHaveValue(draft);
    // Turn 2 follow-up.
    await page.locator('#chatInput').fill('Repeat the Benchmark X accuracy improvement.');
    await page.locator('#btnSend').click();
    await expect(page.locator('.from-assistant')).toHaveCount(2, { timeout: 20000 });
    await page.setViewportSize(regularSize);
    const convRuns = (await rawApi('GET', `/api/conversations/${conv.id}/chat-runs`)).data.items;
    assert(convRuns.length === 2 && convRuns.every(r => r.status === 'completed'), JSON.stringify(convRuns));
    const turn1Res = (await rawApi('GET', `/api/chat-runs/${convRuns[convRuns.length - 1].id}/result`)).data;
    assert.equal(turn1Res.status, 'answered', JSON.stringify(turn1Res));
    // Click evidence link to verify inspector opens with real source.
    const chip = page.locator('a[href^="#evidence-"]').first();
    await expect(chip).toBeVisible();
    await chip.click();
    await expect(page.locator('#inspSources')).toContainText('OrchidAlpha');
    await shot(page, '05-chat-stream-locked.png');
    report.flow4_streaming_multiturn_chat = 'passed';
    console.log('PASS Flow 4: Strict multi-turn streaming chat, draft, scope lock');

    // === Flow 5: Persistent comparison (compare_runs), 503 interrupt -> resume, scoped split, knowledge, report ===
    await page.locator('.workspace-nav [data-view=library]').click();
    await page.locator('#collectionFilter').selectOption('');
    await page.locator(`[data-select-paper="${p1.id}"]`).check();
    await page.locator(`[data-select-paper="${p2.id}"]`).check();
    await page.locator('#btnCompareSelected').click();
    await expect(page.locator('[data-resume]')).toHaveText('确认重试', { timeout: 20000 });
    await shot(page, '06-compare-interrupted.png');
    await page.reload();
    await page.locator('#btnCompareHistory').click();
    await expect(page.locator('[data-open-comparison]')).toHaveCount(1);
    await expect(page.locator('#comparisonResult')).toContainText('已中断');
    await page.locator('[data-open-comparison]').click();
    await expect(page.locator('[data-resume]')).toHaveText('确认重试');
    await page.locator('[data-resume]').click();
    await expect(page.locator('#btnSaveComparison')).toBeVisible({ timeout: 25000 });
    await expect(page.locator('#comparisonResult')).toContainText('D2 报告采用 MLM（15% mask ratio）');
    await expect(page.locator('#comparisonResult')).not.toContainText('未说明预训练任务');
    await expect(page.locator('#comparisonReviewActions')).toContainText('1 条待核对');
    const cpList = (await rawApi('GET', '/api/compare-runs')).data.items;
    const cpId = cpList[0].id;
    assert(cpId.startsWith('cp_'), cpId);
    const cpData = (await rawApi('GET', `/api/compare-runs/${cpId}/result`)).data.data;
    // Assert compare-v2-scoped-clauses split D1 absence to ungrounded_absence_claim_ids.
    const ungrounded = (cpData._semantic_review.coverage || {}).ungrounded_absence_claim_ids || [];
    assert(ungrounded.length >= 1, 'Expected D1 absence clause split out as needs_review');
    const absenceItem = cpData._semantic_review.items.find(x => ungrounded.includes(x.id));
    assert.equal(absenceItem.status, 'needs_review');
    const supportedClaim = cpData._semantic_review.items.find(x => x.status === 'machine_supported');
    assert(supportedClaim, 'Expected at least one machine_supported comparison claim');
    // Manually confirm one supported claim into knowledge.
    const semId = cpData._semantic_run_id;
    const semMeta = (await rawApi('GET', `/api/semantic-runs/${semId}`)).data;
    const confirmRes = await rawApi('POST', `/api/semantic-runs/${semId}/${supportedClaim.id}/review`, {
      analysis_hash: semMeta.analysis_hash,
      action: 'confirm',
      reviewed_text: knowledgeMarker,
      note: 'E2E acceptance confirmed knowledge',
    });
    assert.equal(confirmRes.status, 200);
    const knowledgeId = confirmRes.data.knowledge_id;
    await shot(page, '07-compare-resumed-split.png');
    await page.locator('#btnSaveComparison').click();
    await page.locator('[data-view=deliverables]').first().click();
    await expect(page.locator('[data-deliv]')).toHaveCount(1);
    const [dl] = await Promise.all([page.waitForEvent('download'), page.locator('#btnExportAll').click()]);
    assert.equal(dl.suggestedFilename(), 'litprism-deliverables.zip');
    const delivId = (await rawApi('GET', '/api/deliverables')).data.items[0].id;
    report.flow5_compare_split_knowledge_export = {
      status: 'passed',
      compare_run_id: cpId,
      split_absence_ids: ungrounded,
      knowledge_id: knowledgeId,
    };
    console.log('PASS Flow 5: Persistent compare, 503 resume, scoped split, knowledge, report zip');

    // === Flow 6: Cross-session knowledge retrieval + cascade delete/restore ===
    const kConv = (await rawApi('POST', '/api/conversations', { title: 'E2E 知识检索' })).data;
    const kRun = (await rawApi('POST', `/api/conversations/${kConv.id}/chat-runs`, {
      question: 'OrchidVerifiedFact?', web_search: false, request_id: 'e2e-k-check',
    })).data;
    for (let i = 0; i < 150; i++) {
      const st = (await rawApi('GET', `/api/tasks/${kRun.task_id}`)).data;
      if (!['queued', 'running', 'cancelling'].includes(st.status)) break;
      await page.waitForTimeout(100);
    }
    const kResult = (await rawApi('GET', `/api/chat-runs/${kRun.run_id}/result`)).data;
    assert.equal(kResult.status, 'answered', JSON.stringify(kResult));
    assert(kResult.assistant.source_links.some(s => s.kind === 'knowledge'), JSON.stringify(kResult.assistant.source_links));

    // Delete p1 -> cascade invalidation -> restore p1 -> revalidate.
    expectedStatuses.add(`409 /api/compare-runs/${cpId}/result`);
    expectedStatuses.add(`409 /api/deliverables/${delivId}/download`);
    expectedStatuses.add('409 /api/deliverables-archive');
    await rawApi('DELETE', `/api/paper/${p1.id}`);
    assert.equal((await rawApi('GET', `/api/evidence/${knowledgeId}`)).data.citable, false);
    assert.equal((await rawApi('GET', `/api/chat-runs/${kRun.run_id}/result`)).data.status, 'invalid_citation');
    assert.equal((await rawApi('GET', `/api/compare-runs/${cpId}/result`)).status, 409);
    assert.equal((await rawApi('GET', `/api/deliverables/${delivId}/download`)).status, 409);
    assert.equal((await rawApi('GET', '/api/deliverables-archive')).status, 409);
    await rawApi('POST', `/api/trash/${p1.id}/restore`, {});
    assert.equal((await rawApi('GET', `/api/evidence/${knowledgeId}`)).data.citable, true);
    assert.equal((await rawApi('GET', `/api/chat-runs/${kRun.run_id}/result`)).data.status, 'answered');
    assert.equal((await rawApi('GET', `/api/compare-runs/${cpId}/result`)).status, 200);
    await shot(page, '08-deliverables-restored.png');
    report.flow6_knowledge_and_cascade = 'passed';
    console.log('PASS Flow 6: Cross-session knowledge retrieval & cascade withdrawal/restore');

    // === Flow 7: N08 Backup UI export, inspect, restore, write-lock 409, cancel, re-activate ===
    await page.locator('[data-view=settings]').first().click();
    await page.locator('#settingsNav [data-set=backup]').click();
    await expect(page.locator('.backup-settings')).toContainText('密钥不随备份迁移');
    await page.locator('#backupOriginals').check();
    const [bkpDl] = await Promise.all([page.waitForEvent('download'), page.locator('#backupExport').click()]);
    assert.equal(bkpDl.suggestedFilename(), 'litprism-backup.zip');
    await page.locator('#backupFile').setInputFiles(await bkpDl.path());
    await expect(page.locator('#backupPreview')).toContainText('校验通过');
    const bkpStatus = (await rawApi('GET', '/api/backups/status')).data;
    const restoredDir = path.join(path.dirname(bkpStatus.data_dir), 'e2e-restored');
    await page.locator('#backupTarget').fill(restoredDir);
    await page.locator('#backupRestore').click();
    await expect(page.locator('#backupRestored')).toContainText('已校验并保存');
    await shot(page, '09-backup-ui.png');
    await page.locator('#backupActivate').click();
    await expect(page.locator('#backupStatus')).toContainText('切换待重启生效');
    expectedStatuses.add('409 /api/conversations');
    assert.equal((await rawApi('POST', '/api/conversations', { title: 'blocked-by-lock' })).status, 409);
    await page.locator('#backupCancel').click();
    await expect(page.locator('#backupCancel')).toBeHidden();
    await page.locator('#backupActivate').click();
    await expect(page.locator('#backupStatus')).toContainText('切换待重启生效');
    report.flow7_backup_ui = 'passed';
    report.restored_dir = restoredDir;
    console.log('PASS Flow 7: N08 Backup UI export/inspect/restore/lock/cancel/activate');

    // === Flow 8: Legacy Electron coexistence notice banner across themes ===
    const pBanner = await browser.newPage({ viewport: { width: 1360, height: 880 } });
    pBanner.on('pageerror', e => errors.push('banner pageerror: ' + e.message));
    await pBanner.goto(`${base}/#t=${encodeURIComponent(token)}&legacy_electron=1`);
    const banner = pBanner.locator('#legacyElectronBanner');
    await expect(banner).toBeVisible({ timeout: 10000 });
    await pBanner.evaluate(() => setTheme('paper-dark'));
    await expect(banner).toBeVisible();
    await shot(pBanner, '10-legacy-electron-banner-dark.png');
    await pBanner.evaluate(() => setTheme('paper'));
    await banner.locator('button').click();
    await expect(banner).toHaveCount(0);
    await pBanner.reload();
    await pBanner.waitForTimeout(400);
    await expect(banner).toHaveCount(0);
    await pBanner.close();
    report.flow8_legacy_banner = 'passed';
    console.log('PASS Flow 8: Legacy Electron banner themes & dismissal');

    assert.equal(errors.length, 0, 'Browser errors: ' + errors.join(' | '));
    assert.equal(badResponses.length, 0, 'Unexpected HTTP errors: ' + badResponses.join(' | '));
    fs.writeFileSync(stateFile, JSON.stringify(report, null, 2), 'utf-8');
  } finally {
    await browser.close();
  }
})().catch(err => {
  console.error('E2E FAILED:', err);
  process.exit(1);
});
