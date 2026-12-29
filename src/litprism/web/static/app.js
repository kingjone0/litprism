/* ==========================================================================
   文献棱镜 LitPrism · 界面逻辑
   无构建步骤：模板字符串 + 原生 DOM。所有用户内容经 esc() 转义。
   ========================================================================== */

/* 主题注册表必须在 S 之前：S.theme 初始化时会调用 readTheme() */
const THEMES = [
  { id: 'paper',      label: '纸张',
    desc: '暖中性底 + 深林绿，长时间阅读不刺眼', swatch: ['#f8f7f4', '#ffffff', '#236347'] },
  { id: 'paper-dark', label: '纸张深色',
    desc: '同一配色的夜间版本', swatch: ['#141413', '#1c1c1a', '#5ec293'] },
  { id: 'minimal',    label: '极简深色',
    desc: '近黑中性灰 + 冷色强调，Linear / VS Code 风格', swatch: ['#0b0c0f', '#16181c', '#7c8cf8'] },
  { id: 'glass',      label: '毛玻璃',
    desc: '半透明面板 + 背景模糊，macOS / Fluent 风格', swatch: ['#eef2f8', '#ffffff', '#0f6b4f'] },
];
const THEME_IDS = THEMES.map(t => t.id);
function themeOf(id) {
  return THEMES.find(t => t.id === id) || THEMES[0];
}
/** 旧版本只存 light/dark，读到时迁移并写回归一，避免升级后每次启动重复迁移 */
function readTheme() {
  const stored = localStorage.getItem('litprism-theme');
  let theme = 'paper';
  if (stored === 'light') theme = 'paper';
  else if (stored === 'dark') theme = 'paper-dark';
  else if (THEME_IDS.includes(stored)) theme = stored;
  if (theme !== stored) {
    try { localStorage.setItem('litprism-theme', theme); } catch (_) {}
  }
  return theme;
}
const S = {
  status: null,
  papers: [],
  conversations: [],
  skills: [],
  deliverables: [],
  whitelist: [],
  memories: [],
  activeView: 'library',
  activeConv: null,
  activePaper: null,
  // 顶部只显示「当前这一页」：不累积多个标签，也没有关闭按钮。
  locLabel: '',
  convScope: null,
  theme: readTheme(),
  inspector: localStorage.getItem('litprism-evidence-panel') === '1',
  sidebar: !window.matchMedia('(max-width: 760px)').matches && localStorage.getItem('litprism-sidebar') !== '0',
  inspectorTab: 'sources',
  messages: [],
  sources: [],
  sending: false,
  chatDrafts: new Map(),
  chatRunViews: new Map(),
  /* 以下两项本属研究工作流，但必须定义在 S 字面量内：本文件先于 workflows.js 执行，
     boot 间隙里的 syncBatchActions/loadLibrary 会立即读它们（脚本加载顺序竞态）。 */
  selectedPapers: new Set(),
  collections: [],
};

const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];

/* 本函数被本文件的 boot/侧栏/库路径调用，而本文件先于 workflows.js 执行；
   localhost 响应足够快时调用会落在两文件执行间隙，故必须定义在本文件。 */
function syncBatchActions() {
  const none = S.selectedPapers.size === 0;
  // 库里一篇都没有时整组没有意义，隐藏比显示一排禁用按钮干净
  const group = document.querySelector('.tool-group');
  if (group) group.hidden = S.papers.length === 0;
  ['#btnMovePapers', '#btnBatchDelete', '#btnPaperExport', '#btnBatchVerify'].forEach(sel => {
    const el = $(sel);
    if (el) el.disabled = none;
  });
  const cmp = $('#btnCompareSelected');
  if (cmp) cmp.disabled = S.selectedPapers.size < 2;
}

// 本地 SVG 图标保持跨平台一致，不依赖字体或远程资源。
function icon(name) {
  const paths = {
    sidebar: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/>',
    panel: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M15 4v16"/>',
    search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4 4"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    close: '<path d="m6 6 12 12M6 18 18 6"/>',
    theme: '<path d="M20 13a8 8 0 0 1-9-9 8 8 0 1 0 9 9Z"/>',
    prism: '<path d="m12 3 9 17H3L12 3Z"/><path d="m12 3 3 17M3 20l10-10"/>',
    library: '<path d="M4 4h4v16H4zM10 4h4v16h-4zM17 4l4 15-4 1-4-15"/>',
    shield: '<path d="m12 3 8 3v6c0 4-4 7-8 9-4-2-8-5-8-9V6l8-3Z"/><path d="m8 12 3 3 5-6"/>',
    document: '<path d="M14 3H5v18h14V8l-5-5Z"/><path d="M14 3v5h5M8 12h8M8 16h6"/>',
    chat: '<path d="M21 11a8 8 0 0 1-8 8H6l-4 3 1-7a8 8 0 1 1 18-4Z"/>',
    skills: '<path d="m12 3 2.5 6.5L21 12l-6.5 2.5L12 21l-2.5-6.5L3 12l6.5-2.5L12 3Z"/>',
    settings: '<circle cx="12" cy="12" r="3"/><path d="m9 3-1 3-3 1-2 5 2 5 3 1 1 3h6l1-3 3-1 2-5-2-5-3-1-1-3H9Z"/>',
    send: '<path d="M12 19V5m-6 6 6-6 6 6"/>',
    alert: '<path d="M12 4 2.5 20h19L12 4Z"/><path d="M12 10v4.5M12 17.4v.1"/>',
    trash: '<path d="M4 7h16M9.5 7V4.8h5V7"/><path d="M6.5 7 7.6 20h8.8L17.5 7"/><path d="M10.5 11v5M13.5 11v5"/>',
    note: '<path d="M5 3.5h9L19 8.5V20.5H5Z"/><path d="M14 3.5v5h5"/><path d="M8.5 13h7M8.5 16.5h4.5"/>',
    arrow: '<path d="M7 17 17 7"/><path d="M9 7h8v8"/>',
    /* V1 语义补齐：消除导航图标复用（此前 library/document/search 各被多处共用） */
    knowledge: '<ellipse cx="12" cy="5.5" rx="8" ry="2.5"/><path d="M4 5.5v6c0 1.4 3.6 2.5 8 2.5s8-1.1 8-2.5v-6"/><path d="M4 11.5v6c0 1.4 3.6 2.5 8 2.5s8-1.1 8-2.5v-6"/>',
    annotate: '<path d="M4 20h16"/><path d="m6 16 9.5-9.5a2.1 2.1 0 0 1 3 3L9 19l-4 1 1-4Z"/>',
    restore: '<path d="M3 5v5h5"/><path d="M3.5 10a8.5 8.5 0 1 1 2 6.5"/><path d="M9.5 11.5 12 14l3.5-4"/>',
    memories: '<path d="M6 3.5h12V20.5l-6-4-6 4V3.5Z"/>',
    compare: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M12 4v16"/><path d="M7.5 9h2M14.5 9h2M7.5 15h2M14.5 15h2"/>',
  };
  return `<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${paths[name] || paths.document}</svg>`;
}

/* ---------------------------------------------------------------- 工具 */
/**
 * 统一空状态。
 *
 * 同一件事此前有三种写法：带图标的卡片（交付物/Skill）、虚线框（发现文献）、
 * 裸文字居中（来源与知识/研究偏好/回收站）。收敛成一种：图标方块 + 标题 +
 * 一句说明 + 可选动作。
 *
 * ``bare`` 用于已经处在卡片内部的场景 —— 卡片里再套卡片是错的。
 */
/**
 * 空态里的"下一步"按钮。空态说明如果只说"点右上角某个按钮"，用户得自己找；
 * 这里直接把同一个动作做成按钮，点击时触发原按钮，逻辑只有一份。
 */
const EMPTY_ACTION_TARGETS = {
  import: '#btnImport',
  analyze: '#btnReanalyze',
  compare: '#btnCompareSelected',
  'fetch-models': '[data-pv-fetch]',
  'use-selection': '#btnUseSelection',
  'new-conv': '#btnNewConv',
  'new-skill': '#btnSkillNew',
  'reload-papers': '#btnRetrySidebar',
};

function emptyCta(action, label, { primary = true } = {}) {
  // 空态里这通常是页面上唯一的动作，用常规尺寸（约 33px）而不是 sm（约 27px）
  return `<button class="btn${primary ? ' primary' : ''}" data-empty-action="${esc(action)}">${esc(label)}</button>`;
}

document.addEventListener('click', event => {
  const contextMeter = $('#chatContextMeter[open]');
  if (contextMeter && !contextMeter.contains(event.target)) contextMeter.open = false;
  const runs = $('#chatRunPanel[open]');
  if (runs && !runs.contains(event.target) && event.target.closest('.chat-layout') &&
      window.matchMedia('(max-height: 720px)').matches) {
    runs.querySelector('summary').click();
  }
  const trigger = event.target.closest('[data-empty-action]');
  if (!trigger) return;
  const action = trigger.dataset.emptyAction || '';
  if (action.startsWith('view:')) { openView(action.slice(5)); return; }
  const selector = EMPTY_ACTION_TARGETS[action];
  const target = selector ? document.querySelector(selector) : null;
  if (!target) return;
  if (target.disabled) {
    toast('先在列表里完成选择，再执行这个操作。', true);
    return;
  }
  target.click();
});

function emptyState({ icon: name = 'document', title = '', desc = '', action = '', bare = false }) {
  const inner = `<div class="empty-mark">${icon(name)}</div>
    ${title ? `<p class="empty-state-title">${esc(title)}</p>` : ''}
    ${desc ? `<p class="empty-state-desc">${esc(desc)}</p>` : ''}
    ${action || ''}`;
  return bare ? `<div class="empty-state">${inner}</div>`
    : `<div class="card"><div class="empty-state">${inner}</div></div>`;
}

/**
 * 作者行折叠：30 位作者全列会占掉整个首屏（390px 下可达 14 行）。
 * 8 人以内全列，超过则前 6 位 + 「等 N 人」；完整名单由调用方放进 title。
 * 列表、论文详情、右栏共用这一处，避免同一份数据三种写法。
 */
function authorLine(authors) {
  const list = (Array.isArray(authors) ? authors : String(authors || '').split(/[;,]/))
    .map(a => String(a).trim()).filter(Boolean);
  if (!list.length) return '';
  return list.length <= 8 ? list.join('、') : `${list.slice(0, 6).join('、')} 等 ${list.length} 人`;
}

function esc(s) {
  return String(s ?? '').replace(/[&<>"']/g, c => (
    { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]
  ));
}
function fmtNum(n) {
  if (n == null) return '—';
  return Number(n).toLocaleString('zh-CN');
}
function pct(v) { return `${Math.round((v || 0) * 100)}%`; }
function short(s, n = 60) {
  s = String(s ?? '');
  return s.length > n ? s.slice(0, n) + '…' : s;
}

/* Electron 加载后台同源页面，token 来自 URL fragment。
   保留显式预置环境的兼容入口，在解析完成后再发请求。 */
const { promise: ENV_READY, resolve: resolveEnv } = Promise.withResolvers();
const tauriVersion = new URLSearchParams(location.hash.slice(1)).get('tauri_version');
function displayedVersion() {
  return /^\d+\.\d+\.\d+$/.test(tauriVersion) ? tauriVersion : (S.status?.config?.app?.version || '1.0.0');
}

window.__setLitPrismEnv = function (cfg) {
  window.__LITPRISM__ = cfg || {};
  resolveEnv(window.__LITPRISM__);
};

function showLegacyElectronNotice() {
  const key = 'litprism-legacy-electron-dismissed';
  try {
    if (sessionStorage.getItem(key) === '1') return;
  } catch (_) {}
  const mount = () => {
    const app = document.querySelector('.app');
    const titlebar = app && app.querySelector('header.titlebar');
    if (!app || !titlebar || document.getElementById('legacyElectronBanner')) return;
    const bar = document.createElement('div');
    bar.id = 'legacyElectronBanner';
    bar.className = 'legacy-electron-banner';
    bar.setAttribute('role', 'status');
    const msg = document.createElement('span');
    msg.textContent = '检测到旧版 Electron 客户端仍在 %LOCALAPPDATA%\\Programs\\LitPrism。建议在 Windows「设置 → 应用」中卸载旧版以免误开旧快捷方式（卸载不会删除论文库与配置）。';
    const close = document.createElement('button');
    close.type = 'button';
    close.className = 'btn btn-ghost btn-xs';
    close.textContent = '知道了';
    close.addEventListener('click', () => {
      try { sessionStorage.setItem(key, '1'); } catch (_) {}
      bar.remove();
    });
    bar.append(msg, close);
    titlebar.insertAdjacentElement('afterend', bar);
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', mount, { once: true });
  } else {
    mount();
  }
}

function mountFramelessWindowControls() {
  const invokeWin = (cmd, args = {}) => {
    const fn = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
    if (typeof fn !== 'function') return Promise.resolve(null);
    return fn(`plugin:window|${cmd}`, { label: 'main', ...args }).catch(() => null);
  };
  const mount = () => {
    const titlebar = document.querySelector('header.titlebar');
    if (!titlebar || document.getElementById('winControls')) return;
    document.body.classList.add('is-frameless');

    const wrap = document.createElement('div');
    wrap.id = 'winControls';
    wrap.className = 'win-controls';
    wrap.setAttribute('aria-label', '窗口控制');

    const btnMin = document.createElement('button');
    btnMin.type = 'button';
    btnMin.className = 'win-btn';
    btnMin.dataset.winAction = 'minimize';
    btnMin.title = '最小化';
    btnMin.setAttribute('aria-label', '最小化');
    btnMin.innerHTML = '<svg viewBox="0 0 12 12" aria-hidden="true"><line x1="2" y1="6" x2="10" y2="6"/></svg>';

    const btnMax = document.createElement('button');
    btnMax.type = 'button';
    btnMax.className = 'win-btn';
    btnMax.dataset.winAction = 'maximize';
    const maxSvg = '<svg viewBox="0 0 12 12" aria-hidden="true"><rect x="2.2" y="2.2" width="7.6" height="7.6" rx="0.6"/></svg>';
    const restoreSvg = '<svg viewBox="0 0 12 12" aria-hidden="true"><path d="M4 3.5V2.2h6v6H8.6M2.2 4h6v6h-6z"/></svg>';
    const syncMaxIcon = async () => {
      const maxed = await invokeWin('is_maximized');
      btnMax.title = maxed ? '向下还原' : '最大化';
      btnMax.setAttribute('aria-label', btnMax.title);
      btnMax.innerHTML = maxed ? restoreSvg : maxSvg;
    };
    syncMaxIcon();

    const btnClose = document.createElement('button');
    btnClose.type = 'button';
    btnClose.className = 'win-btn win-close';
    btnClose.dataset.winAction = 'close';
    btnClose.title = '关闭';
    btnClose.setAttribute('aria-label', '关闭');
    btnClose.innerHTML = '<svg viewBox="0 0 12 12" aria-hidden="true"><line x1="2.5" y1="2.5" x2="9.5" y2="9.5"/><line x1="9.5" y1="2.5" x2="2.5" y2="9.5"/></svg>';

    btnMin.addEventListener('click', () => invokeWin('minimize'));
    btnMax.addEventListener('click', async () => {
      await invokeWin('toggle_maximize');
      setTimeout(syncMaxIcon, 80);
    });
    btnClose.addEventListener('click', () => invokeWin('close'));
    window.addEventListener('resize', () => { syncMaxIcon(); });

    const interactive = 'button, a, input, select, textarea, kbd, .tb-actions, .win-controls';
    titlebar.addEventListener('mousedown', ev => {
      if (ev.button !== 0 || ev.target.closest(interactive)) return;
      if (ev.detail === 2) return;
      invokeWin('start_dragging');
    });
    titlebar.addEventListener('dblclick', async ev => {
      if (ev.target.closest(interactive)) return;
      await invokeWin('toggle_maximize');
      setTimeout(syncMaxIcon, 80);
    });

    wrap.append(btnMin, btnMax, btnClose);
    titlebar.appendChild(wrap);
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', mount, { once: true });
  } else {
    mount();
  }
}

(function resolveEnvFromFragment() {
  if (window.__LITPRISM__) return resolveEnv(window.__LITPRISM__);

  const hash = location.hash || '';
  if (/(?:^|[#&])frameless=1(?:&|$)/.test(hash)) {
    mountFramelessWindowControls();
  }
  if (/(?:^|[#&])legacy_electron=1(?:&|$)/.test(hash)) {
    showLegacyElectronNotice();
  }

  const m = /(?:^|[#&])t=([^&]*)/.exec(hash);
  if (m && m[1]) {
    window.__setLitPrismEnv({ base: '', token: decodeURIComponent(m[1]) });
    return;
  }

  // 浏览器直连 `run.py serve`：无外壳注入、无 token，立刻放行
  resolveEnv({});
})();

function apiEnv() { return window.__LITPRISM__ || {}; }

async function api(path, opts = {}) {
  await ENV_READY;
  const env = apiEnv();
  const headers = { 'Content-Type': 'application/json', ...(opts.headers || {}) };
  if (env.token) headers['X-LitPrism-Token'] = env.token;
  const res = await fetch((env.base || '') + path, {
    ...opts,
    headers,
    body: opts.body ? JSON.stringify(opts.body) : undefined,
  });
  const text = await res.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch { data = { raw: text }; }
  if (!res.ok) {
    throw new Error((data && (data.error || data.detail)) || `HTTP ${res.status}`);
  }
  return data;
}

function toast(msg, isErr = false) {
  const wrap = $('#toasts');
  const node = document.createElement('div');
  node.className = 'toast' + (isErr ? ' err' : '');
  if (isErr) node.setAttribute('role', 'alert');
  node.textContent = msg;
  wrap.appendChild(node);
  setTimeout(() => node.remove(), 3200);
}

function showReadError(box, error, retry, retained = false) {
  if (!retained) box.replaceChildren();
  box.querySelector('[data-read-error]')?.remove();
  const notice = document.createElement('div');
  notice.className = 'read-error'; notice.dataset.readError = ''; notice.setAttribute('role','alert');
  notice.innerHTML = `<p class="task-error">读取失败：${esc(error.message)}</p>${retained ? '<p class="source-intro">以下为上次读取的内容，尚未刷新。</p>' : ''}<button type="button" class="btn sm" data-read-retry>重新读取</button>`;
  box.prepend(notice);
  $('[data-read-retry]', notice).onclick = async event => {
    const restore = document.activeElement === event.currentTarget, revision = S.viewRevision;
    event.currentTarget.disabled = true;
    try { await retry(); }
    catch (failure) { if (notice.isConnected) { $('.task-error',notice).textContent='读取失败：'+failure.message; $('[data-read-retry]',notice).disabled=false; } }
    if (restore && box.isConnected && box.getClientRects().length && S.viewRevision === revision && document.activeElement === document.body) {
      const target = $('[data-read-retry]',box) || box;
      if (target === box) box.tabIndex=-1;
      target.focus();
    }
  };
}

const panelReads = new WeakMap();
async function readPanel(box, url, retry, guard = () => true) {
  if (!box || !guard()) return null;
  const request = {}, revision = S.viewRevision;
  panelReads.set(box, request);
  const current = () => panelReads.get(box) === request && box.isConnected && S.viewRevision === revision && guard() && (!box.closest('dialog') || box.closest('dialog').open);
  const retained = box.dataset.readLoaded === 'true';
  box.querySelector('[data-read-error]')?.remove();
  box.querySelector('[data-read-loading]')?.remove();
  if (!retained) box.replaceChildren();
  const loading=document.createElement('p'); loading.dataset.readLoading=''; loading.setAttribute('role','status');
  loading.className='source-intro'; loading.textContent=retained ? '正在重新读取；以下为上次内容。' : '正在读取…';
  box.prepend(loading); box.setAttribute('aria-busy','true');
  try {
    const data=await api(url);
    if (!current()) return null;
    box.dataset.readLoaded='true';
    return data;
  } catch (error) {
    if (current()) showReadError(box,error,retry,retained);
    return null;
  } finally {
    loading.remove();
    if (panelReads.get(box)===request) box.setAttribute('aria-busy','false');
  }
}

function badgeOf(level) {
  const map = {
    verified:        ['ok', '已核验'],
    manual_confirmed:['manual', '人工确认'],
    likely:          ['warn', '疑似匹配'],
    not_found:       ['danger', '未核到'],
    unchecked:       ['neutral', '无法判定'],
  };
  const [cls, text] = map[level] || ['neutral', '❔ 未知'];
  return `<span class="badge status-badge ${cls}">${text}</span>`;
}

/* ---------------------------------------------------------------- 主题 */
/**
 * 主题只有一个标识：`data-theme="paper|paper-dark|minimal|glass"`。
 * 明暗不是第二个维度 —— 需要按明暗批量命中时，CSS 用
 * `:is([data-theme="paper-dark"], [data-theme="minimal"])` 显式列出，避免两套属性各说一半。
 */
function applyTheme() {
  const t = themeOf(S.theme);
  document.documentElement.dataset.theme = t.id;
  // 外壳的窗口控件（最小化/最大化/关闭）叠在顶栏右上角，颜色必须跟着主题走
  window.litShell?.setTitleBarTheme?.(t.id);
  document.body.classList.toggle('is-electron', Boolean(window.litShell));
}
/** 设置页调用：写存储 → 应用 → 就地刷新设置页 */
function setTheme(id) {
  if (!THEME_IDS.includes(id)) return;
  S.theme = id;
  try { localStorage.setItem('litprism-theme', id); } catch (_) {}
  applyTheme();
  if (S.activeView === 'settings') loadSettings();
}
function applyInspector() {
  $('#main').classList.toggle('inspector-hidden', !S.inspector);
  $('#inspector').inert = !S.inspector;
  $('#btnInspector').setAttribute('aria-expanded', String(S.inspector));
  $('#btnInspector').classList.toggle('selected', S.inspector);
  applyOverlayFocus();
}
let inspectorReturnFocus = null;
function inspectorOverlayActive() {
  return S.inspector && !S.sidebar && window.matchMedia('(max-width: 760px)').matches;
}
function applyOverlayFocus() {
  const narrow = window.matchMedia('(max-width: 760px)').matches;
  const overlay = inspectorOverlayActive();
  $('.work').inert = narrow && (S.sidebar || S.inspector);
  $('#inspector').inert = !S.inspector || (narrow && S.sidebar);
  if (overlay) {
    $('#inspector').setAttribute('role', 'dialog');
    $('#inspector').setAttribute('aria-modal', 'true');
    if (!document.querySelector('dialog[open]') && !$('#inspector').contains(document.activeElement)) $('#btnCloseInspector').focus();
  } else {
    $('#inspector').removeAttribute('role');
    $('#inspector').removeAttribute('aria-modal');
  }
}
function toggleInspector(show = !S.inspector, { restoreFocus = true } = {}) {
  const wasOpen = S.inspector;
  if (show && !wasOpen) inspectorReturnFocus = document.activeElement;
  S.inspector = show;
  try { localStorage.setItem('litprism-evidence-panel', show ? '1' : '0'); } catch (_) {}
  applyInspector();
  if (show) refreshInspector();
  else if (wasOpen && restoreFocus) {
    const target = inspectorReturnFocus;
    (target?.isConnected && target.getClientRects().length && !target.closest('[inert]') ? target : $('#btnInspector')).focus();
  }
}
function applySidebar() {
  $('#main').classList.toggle('sidebar-hidden', !S.sidebar);
  $('#sidebar').inert = !S.sidebar;
  $('#btnSidebar').setAttribute('aria-expanded', String(S.sidebar));
  // 窄屏导航覆盖工作区；关闭后才恢复背景的键盘操作。
  applyOverlayFocus();
}
function toggleSidebar() {
  S.sidebar = !S.sidebar;
  try { localStorage.setItem('litprism-sidebar', S.sidebar ? '1' : '0'); } catch (_) {}
  applySidebar();
}
function refreshInspector() {
  if (!S.inspector) return;
  const loader = { sources: loadInspectorSources, context: loadInspectorContext,
    graph: loadInspectorGraph, deliv: loadInspectorDeliv }[S.inspectorTab];
  if (loader) loader().catch(e => toast(e.message, true));
}

/* ==========================================================================
   视图切换
   ========================================================================== */
const VIEW_TITLES = {
  library: '知识库', paper: '论文', chat: '对话', compare: '对比',
  recommend: '发现文献', memories: '研究偏好', trash: '回收站',
  verify: '核验', deliverables: '交付物', skills: 'Skill', settings: '设置',
  knowledge: '来源与知识', annotations: '阅读标注',
};

/* 本文件先于 workflows.js 执行；boot 间隙内 openView 可能被调用，
   故审核离开确认必须定义在本文件（仅依赖 $$ / DOM / confirm）。 */
function confirmReviewLeave() {
  const dirty = $$('#inspSources form').some(form => form.dataset.reviewDirty === 'true' && form.getAttribute('aria-busy') !== 'true');
  return !dirty || confirm('离开当前审核？尚未提交的修改将被丢弃。');
}

function openView(view, opts = {}) {
  /* boot 间隙闸门：workflows.js 求值完成前（__WORKFLOWS_READY__ 未置位），任何视图
     切换入队待其末尾重放——把"间隙内点击某些视图才炸"的残余窗口整体关闭。
     boot 自身的 openView('library') 发生在 await 之后，正常路径永不入队。 */
  if (!window.__WORKFLOWS_READY__) {
    (window.__PENDING_VIEWS__ = window.__PENDING_VIEWS__ || []).push([view, opts]);
    return true;
  }
  const changed = view !== S.activeView ||
    (view === 'paper' && opts.paperId && opts.paperId !== S.activePaper) ||
    (view === 'chat' && opts.convId && opts.convId !== S.activeConv);
  if (changed && !opts.discardReview && !confirmReviewLeave()) return false;
  rememberChatDraft();
  if (S.inspector && window.matchMedia('(max-width: 760px)').matches) toggleInspector(false, { restoreFocus: false });
  if (S.sidebar && window.matchMedia('(max-width: 760px)').matches) {
    S.sidebar = false;
    applySidebar();
    $('#btnSidebar').focus();
  }
  S.evidenceRef = null;
  if (changed) {
    S.semanticRef = null;
    S.semanticSources = {};
    S.evidenceLoadSeq = (S.evidenceLoadSeq || 0) + 1;
    S.viewRevision = (S.viewRevision || 0) + 1;
    $('#inspSources').replaceChildren();
  }
  /* V4 视图切换淡入：CSS animation 重触发（.pane.active 绑定 fade-in）。
     曾试用 document.startViewTransition——无头验收环境（Playwright toBeVisible）
     下过渡捕获阶段会挂起页面渲染（n10 大面积超时），故改纯 CSS 方案；
     prefers-reduced-motion 由 app.css 全局豁免覆盖。 */
  S.activeView = view;
  $('#tbTitle').textContent = VIEW_TITLES[view] || view;
  $$('.pane').forEach(p => p.classList.toggle('active', p.dataset.pane === view));
  $('#workBody').classList.toggle('flush', view === 'chat');

  if (view === 'paper' && opts.paperId) S.activePaper = opts.paperId;
  if (view === 'chat' && opts.convId && opts.convId !== S.activeConv) {
    S.activeConv = opts.convId;
    S.convScope = null;
    S.messages = [];
    S.sources = [];
  }

  S.locLabel = VIEW_TITLES[view] || view;
  renderLocation();
  $$('.side-item').forEach(b => b.classList.toggle('active',
    b.dataset.view === view || (view === 'paper' && b.dataset.paper === S.activePaper) ||
    (view === 'chat' && b.dataset.conv === S.activeConv)));

  /* 惰性解析：对象字面量会急切求值全部标识符，间隙窗口内读到
     workflows.js 里的函数（loadComparison 等）即 ReferenceError（P1-2）。 */
  const loader =
    view === 'library' ? loadLibrary :
    view === 'paper' ? loadPaperDetail :
    view === 'chat' ? loadChat :
    view === 'deliverables' ? loadDeliverables :
    view === 'skills' ? loadSkills :
    view === 'verify' ? loadVerify :
    view === 'compare' ? loadComparison :
    view === 'memories' ? loadMemories :
    view === 'trash' ? loadTrash :
    view === 'knowledge' ? loadKnowledge :
    view === 'recommend' ? loadCandidates :
    view === 'annotations' ? loadAllAnnotations : null;
  if (loader) loader().catch(e => toast(e.message, true));
  refreshInspector();
  return true;
}

/* 侧边栏入口：设置走弹窗，其余切工作区视图 */
function enterView(view) {
  if (view === 'settings') { openSettings('general'); return; }
  openView(view);
}

/** 顶部只画当前这一页的名称；文档加载出真实标题后回填。 */
function renderLocation() {
  const bar = $('#tabbar');
  if (!bar) return;
  const label = S.locLabel || VIEW_TITLES[S.activeView] || '';
  const chip = label ? `<span class="loc-chip" title="${esc(label)}">${esc(label)}</span>` : '';
  // 对话页额外显示文献范围：用户必须随时看得出"这次回答基于哪些文献"
  const scopeAction = S.convScope?.locked ? '按其他范围新建对话' : '设置对话范围';
  const scope = (S.activeView === 'chat' && S.convScope)
    ? `<button class="scope-chip" id="scopeChip" type="button"
         title="${scopeAction}" aria-label="${esc(S.convScope.label + '，' + scopeAction)}">${icon('library')}<span>${esc(S.convScope.label)}</span></button>`
    : '';
  bar.innerHTML = chip + scope;
  const btn = $('#scopeChip');
  if (btn) btn.onclick = editConversationScope;
}

/** 把会话的 scope 解析成可读标签。空/缺失 = 全部可引用。 */
function parseScope(raw) {
  let scope = raw;
  if (typeof scope === 'string') {
    try { scope = JSON.parse(scope); } catch { scope = null; }
  }
  if (!scope || typeof scope !== 'object') return { kind: 'all', label: '全库知识与联网' };
  if (!('paper_ids' in scope) && !scope.collection_id) return {kind:'all', label:scope.mode === 'strict' ? '原设置：仅本地' : '全库知识与联网', raw:scope};
  const prefix = scope.mode === 'strict' ? '仅限：' : '原重点：';
  if (scope.collection_id) {
    const group = (S.collections || []).find(c => c.id === scope.collection_id);
    return { kind: 'group', label: `${prefix}${group ? collectionLabel(group.id) : '已删除分组'}`, raw: scope };
  }
  const ids = Array.isArray(scope.paper_ids) ? scope.paper_ids : [];
  if (!ids.length) return {kind:'all', label:scope.mode === 'strict' ? '原设置：仅本地' : '全库知识与联网', raw:scope};
  if (ids.length === 1) {
    const p = (S.papers || []).find(x => x.id === ids[0]);
    return { kind: 'papers', label: prefix+short(p?.display_title || p?.title || '1 篇文献', 24), raw: scope };
  }
  return { kind: 'papers', label: `${prefix}${ids.length} 篇文献`, raw: scope };
}

function setLocation(label) {
  if (!label || S.locLabel === label) return;
  S.locLabel = label;
  renderLocation();
}

/** 首条消息发出前可在原对话内调整范围。 */
function editConversationScope() {
  if (!S.activeConv) return;
  if (S.convScope?.locked || S.sending) return showConversationDialog({ changeScope: true });
  const convId = S.activeConv;
  const current = structuredClone(S.convScope?.raw || {});
  const selectedIds = [...(S.selectedPapers || [])];
  const options = [
    `<option value="current" selected>保持当前范围：${esc(S.convScope?.label || '全库知识与联网')}</option>`,
    '<option value="">全库知识与联网（默认）</option>',
    ...(selectedIds.length
      ? [`<option value="selected">知识库中勾选的文献（${selectedIds.length} 篇）</option>`] : []),
    ...(S.papers || []).map(p =>
      `<option value="p:${esc(p.id)}">${esc(short(p.display_title || p.title, 42))}</option>`),
    ...(S.collections || []).map(c =>
      `<option value="g:${esc(c.id)}">分组：${esc(collectionLabel(c.id))}</option>`),
  ].join('');
  workflowDialog('修改文献范围', `<label>文献范围<select class="select" name="scope">${options}</select></label>
    <p class="source-intro">首条问题发出后，换范围时可新建对话。</p>`, async values => {
    let scope = {};
    if (values.scope === 'current') scope = current;
    else if (values.scope === 'selected') scope = { paper_ids: selectedIds, mode: 'strict' };
    else if (values.scope.startsWith('p:')) scope = { paper_ids: [values.scope.slice(2)] };
    else if (values.scope.startsWith('g:')) scope = { collection_id: values.scope.slice(2) };
    if (values.scope && values.scope !== 'current') scope.mode = 'strict';
    await api(`/api/conversations/${encodeURIComponent(convId)}`, { method: 'PATCH', body: { scope } });
    toast('范围已更新');
    if (S.activeConv === convId && S.activeView === 'chat') await loadChat();
  }, '保存');
}

/* ==========================================================================
   左侧栏
   ========================================================================== */
let sidebarRequest = 0;
async function loadSidebar({ moreConversations = false } = {}) {
  const request = ++sidebarRequest;
  const query = $('#convSearch')?.value || '';
  const offset = moreConversations && query === S.conversationQuery ? S.conversations.length : 0;
  const retry = $('#btnRetrySidebar');
  if (retry) retry.disabled = true;
  const [papers, convs, skills] = await Promise.allSettled([
    api('/api/papers/catalog'),
    api('/api/conversations?q='+encodeURIComponent(query)+(offset ? '&offset='+offset : '')),
    api('/api/skills'),
  ]);
  if (request !== sidebarRequest || query !== ($('#convSearch')?.value || '')) return;
  S.sidebarLoaded ||= {};
  const failures = [];
  for (const [key, label, result] of [['papers', '文献', papers], ['conversations', '会话', convs], ['skills', '技能', skills]]) {
    if (result.status === 'fulfilled') {
      const items = result.value.items || [];
      S[key] = key === 'conversations' && offset
        ? [...new Map([...S.conversations, ...items].map(c => [c.id, c])).values()] : items;
      if (key === 'conversations') {
        S.conversationQuery = query;
        S.conversationTotal = result.value.total ?? S.conversations.length;
        S.conversationsMore = result.value.has_more === true;
      }
      S.sidebarLoaded[key] = true;
    } else {
      failures.push(`${label}读取失败。${S.sidebarLoaded[key] ? '显示上次成功内容。' : ''} ${result.reason?.message || result.reason}`);
    }
  }
  if (papers.status === 'fulfilled') {
    if (S.selectedPapers) S.selectedPapers = new Set([...S.selectedPapers].filter(id => S.papers.some(p => p.id === id)));
  }
  syncBatchActions();
  let error = $('#sidebarReadError');
  if (!error) {
    error = document.createElement('div');
    error.id = 'sidebarReadError'; error.className = 'side-empty'; error.setAttribute('role', 'alert');
    $('.side-scroll').prepend(error);
  }
  error.hidden = !failures.length;
  error.innerHTML = failures.length ? failures.map(message => `<p>${esc(message)}</p>`).join('')
    + '<button type="button" class="btn sm" id="btnRetrySidebar">重新读取导航</button>' : '';
  if (failures.length) $('#btnRetrySidebar').onclick = async event => {
    const restoreFocus = document.activeElement === event.currentTarget;
    try { await loadSidebar(); }
    catch (e) { toast(e.message, true); }
    if (restoreFocus && document.activeElement === document.body) {
      ($('#btnRetrySidebar') || $('#sidebar [data-view=library]')).focus();
    }
  };

  $('#libCount').textContent = S.sidebarLoaded.papers ? S.papers.length || '' : '—';
  $('#convCount').textContent = S.sidebarLoaded.conversations ? S.conversationTotal || '' : '—';

  // ---- 对话 ----
  const convBox = $('#convList');
  convBox.innerHTML = S.conversations.length ? S.conversations.map(c => `
      <div class="side-item-wrap">
        <button class="side-item ${c.id === S.activeConv ? 'active' : ''}" data-conv="${esc(c.id)}">
          ${icon('chat')}
          <span class="label">${c.pinned ? '★ ' : ''}${esc(short(c.title, 16))}</span>
          <span class="meta">${c.message_count || 0}</span>
        </button>
        <button class="conv-del" data-conv-del="${esc(c.id)}" title="删除会话">✕</button>
        <button class="btn sm" data-conv-manage="${esc(c.id)}" title="会话名称与置顶">⋯</button>
      </div>`).join('') : `<div class="side-empty">${convs.status === 'rejected' ? '会话尚未读取。' : '新建对话，开始一次有据可查的研究。'}</div>`;
  if (S.conversationsMore) {
    const more = document.createElement('button');
    more.className = 'btn sm'; more.id = 'btnOlderConversations'; more.textContent = '加载更早会话';
    more.onclick = async () => {
      more.disabled = true;
      const restore = document.activeElement === more;
      await loadSidebar({moreConversations:true});
      if (restore && document.activeElement === document.body) {
        ($('#btnOlderConversations') || $('#convSearch')).focus();
      }
    };
    convBox.append(more);
  }
  // #btnNewConv 是 index.html 里的静态按钮，bindGlobal() 已绑一次；
  // 这里原来每次加载侧栏都重绑一遍，属冗余。
  $$('[data-conv-manage]', convBox).forEach(b => b.onclick = () => editConversation(S.conversations.find(c => c.id === b.dataset.convManage)));
  $$('[data-conv]', convBox).forEach(b => b.onclick = () => openView('chat', { convId: b.dataset.conv }));
  $$('[data-conv-del]', convBox).forEach(b => b.onclick = async e => {
    e.stopPropagation();
    const cid = b.dataset.convDel;
    const item = S.conversations.find(c => c.id === cid);
    if (!confirm(`删除会话「${item?.title || cid}」？\n全部消息与压缩记录会一并删除，不可恢复。`)) return;
    try {
      await api(`/api/conversations/${encodeURIComponent(cid)}`, { method: 'DELETE' });
      if (S.activeConv === cid) { S.activeConv = null; openView('library', {discardReview:true}); }
      clearChatDraft(cid);
      S.chatRunViews.delete(cid);
      toast('已删除');
      loadSidebar();
    } catch (err) { toast(err.message, true); }
  });

  // ---- 知识库 ----
  const lib = $('#libList');
  if (!S.papers.length) {
    lib.innerHTML = papers.status === 'rejected' ? '<div class="side-empty">文献尚未读取。</div>'
      : `<div class="side-empty">知识库为空。<br>在「知识库」里导入第一篇论文。</div>`;
  } else {
    lib.innerHTML = S.papers.slice(0, 20).map(p => `
      <button class="side-item" data-paper="${esc(p.id)}">
        ${icon('document')}
        <span class="label" title="${esc(p.title)}">${esc(short(p.display_title || p.title, 20))}</span>
      </button>`).join('');
    $$('[data-paper]', lib).forEach(b => b.onclick = () => openView('paper', { paperId: b.dataset.paper }));
    if (S.papers.length > 20) {
      const all = document.createElement('button'); all.className = 'btn sm';
      all.textContent = `查看全部 ${fmtNum(S.papers.length)} 篇文献`;
      all.onclick = () => { if (openView('library')) $('#libSearch').focus(); };
      lib.append(all);
    }
  }

  // 技能统一从底部进入管理页，不在主导航重复展开。
  $('#skillCount').textContent = S.sidebarLoaded.skills ? S.skills.length || '' : '—';
  $$('.side-item[data-view]').forEach(b => b.onclick = () => enterView(b.dataset.view));
  if (S.activeView === 'library') await loadLibrary(S.libraryOffset || 0);
}

async function newConversation() {
  showConversationDialog();
}

/* ==========================================================================
   知识库
   ========================================================================== */
let libraryRequest = 0;
const LIBRARY_PAGE_SIZE = 50;
/* 以下两个标签 helper 被 loadLibrary（boot 路径）与 parseScope（loadChat 路径）引用，
   定义必须在本文件：workflows.js 后于本文件求值（脚本加载顺序竞态）。 */
function paperMaterialLabel(level) {
  return {metadata:'仅题录',abstract:'摘要',partial:'部分正文',fulltext:'已解析正文'}[level] || '完整度未知';
}

function collectionLabel(id, visited = new Set()) {
  const c = S.collections.find(v => v.id === id);
  if (!c || visited.has(id)) return '';
  visited.add(id);
  return (c.parent_id ? collectionLabel(c.parent_id, visited)+' / ' : '')+c.name;
}

async function loadLibrary(offset = 0) {
  if (S.activeView !== 'library') return;
  const request = ++libraryRequest, revision = S.viewRevision;
  const box = $('#paperList'), pager = $('#libraryPager');
  if (!S.sidebarLoaded?.papers) {
    pager.hidden = true;
    box.innerHTML = emptyState({ bare: true, icon: 'library', title: '文献尚未读取', desc: '导航读取失败，可以重新读一次；仍失败时看左侧错误提示。', action: emptyCta('reload-papers', '重新读取') });
    return;
  }
  const q = ($('#libSearch').value || '').trim();
  const group = $('#collectionFilter').value;
  const key = JSON.stringify([q, group, offset]);
  S.libraryOffset = offset;
  const retained = S.libraryPageKey === key && box.querySelector('[data-paper]');
  if (S.libraryPageKey !== key) S.selectedPapers.clear();
  if (!retained) box.innerHTML = '<p class="source-intro" role="status">正在读取文献…</p>';
  $$('[data-select-paper]',box).forEach(cb => {cb.disabled=true;});
  box.setAttribute('aria-busy','true');
  const focused = pager.contains(document.activeElement) ? document.activeElement : null;
  $('#libraryPrevious').disabled = true; $('#libraryNext').disabled = true;
  syncBatchActions();
  const current = () => request === libraryRequest && revision === S.viewRevision && S.activeView === 'library'
    && q === ($('#libSearch').value || '').trim() && group === $('#collectionFilter').value;
  try {
    const params = new URLSearchParams({q, limit:LIBRARY_PAGE_SIZE, offset});
    if (group) params.set('collection_id',group);
    const page = await api('/api/papers?'+params);
    if (!current()) return;
    if (offset && offset >= page.total) return loadLibrary(Math.max(0, Math.floor((page.total-1)/LIBRARY_PAGE_SIZE)*LIBRARY_PAGE_SIZE));
    const items = page.items || [];
    S.libraryPageKey = key;
    S.libraryOffset = offset;
    // 批量操作只包含屏幕上的勾选，搜索/换组不会暗中操作隐藏文献。
    const visibleIds = new Set(items.map(p => p.id));
    S.selectedPapers = new Set([...S.selectedPapers].filter(id => visibleIds.has(id)));

    const st = S.status?.stats || {};
    $('#libSub').textContent =
      q || group ? `找到 ${fmtNum(page.total)} 篇匹配文献` : '整理文献、阅读原文，让每一个结论有据可查。';
    const citable = S.papers.filter(p => ['verified', 'manual_confirmed'].includes(p.verify_level)).length;
    // 三张 hero 数字卡与下方列表重复，收成一行事实描述
    $('#libSummary').innerHTML = `<p class="library-facts">${fmtNum(S.papers.length)} 篇文献 · `
      + `${fmtNum(citable)} 篇可引用 · ${fmtNum(st.analyses ?? 0)} 篇已解读</p>`;
    // 每次重绘都对齐批量按钮的可用状态（含空列表与首次加载）
    syncBatchActions();

    pager.hidden = page.total <= LIBRARY_PAGE_SIZE && offset === 0;
    $('#libraryPageInfo').textContent = `${items.length ? offset+1 : 0}–${offset+items.length} / ${fmtNum(page.total)} 篇`;
    $('#libraryPrevious').disabled = offset === 0;
    $('#libraryNext').disabled = !page.has_more;
    $('#libraryPrevious').onclick = () => loadLibrary(Math.max(0,offset-LIBRARY_PAGE_SIZE));
    $('#libraryNext').onclick = () => loadLibrary(offset+LIBRARY_PAGE_SIZE);
    if (!items.length) {
      box.innerHTML = emptyState({
        bare: true,
        icon: 'library',
        title: q ? '没有匹配的论文' : group ? '此分组暂无文献' : '知识库还是空的',
        desc: q ? '换个标题或作者关键词试试。'
          : group ? '切换到全部分组，或将已有文献移入此分组。'
          : '导入 PDF 或补一条题录，完成核验后开始阅读。核验未通过时可查看原因并人工确认。',
        action: q || group ? '' : emptyCta('import', '导入文献'),
      });
      return;
    }

    box.innerHTML = items.map(p => `
      <div class="list-item" draggable="true" data-drag-paper="${esc(p.id)}">
        <input type="checkbox" data-select-paper="${esc(p.id)}" aria-label="选择 ${esc(p.title)}" ${S.selectedPapers?.has(p.id) ? 'checked' : ''}>
        <span class="paper-mark">${icon('document')}</span>
        <button class="list-main paper-link" data-paper="${esc(p.id)}">
          <div class="list-title">${esc(p.display_title || p.title)}</div>
          <div class="list-sub">
            <span>${esc((p.authors || []).slice(0, 3).join('、') || '作者未知')}${(p.authors || []).length > 3 ? ' 等' : ''}</span>
            <span>${p.year || '年份未知'}</span>
            ${p.venue ? `<span>${esc(p.venue)}</span>` : ''}
          </div>
          <div class="list-status">
            ${badgeOf(p.verify_level)}
            <span>材料：${esc(paperMaterialLabel(p.current_material_level || p.material_level))}</span>
            <span class="analysis-state">${p.analysis_state === 'current' ? '已有解读' : p.analysis_state === 'historical' ? '有历史解读' : '尚未解读'}</span>
          </div>
        </button>
        <span class="paper-open" aria-hidden="true">${icon('arrow')}</span>
      </div>`).join('');

    $$('[data-paper]', box).forEach(b => b.onclick = () => openView('paper', { paperId: b.dataset.paper }));
    $$('[data-drag-paper]', box).forEach(row => row.ondragstart = e => e.dataTransfer.setData('application/litprism-paper', row.dataset.dragPaper));
    $$('[data-select-paper]', box).forEach(cb => cb.onchange = () => {
      if (cb.checked) S.selectedPapers.add(cb.dataset.selectPaper); else S.selectedPapers.delete(cb.dataset.selectPaper);
      syncBatchActions();
    });
  } catch (error) {
    if (!current()) return;
    S.selectedPapers.clear(); syncBatchActions(); pager.hidden = true;
    showReadError(box,error,()=>loadLibrary(offset),!!retained);
  } finally {
    if (current()) {
      box.setAttribute('aria-busy','false');
      if (focused && (document.activeElement === focused || document.activeElement === document.body) && (focused.disabled || !focused.getClientRects().length)) {
        box.tabIndex = -1; box.focus();
      }
    }
  }
}

/* ==========================================================================
   论文详情
   ========================================================================== */
let paperDetailRequest = 0;
function materialTime(value) {
  const date = new Date(value);
  return value && !Number.isNaN(date.getTime()) ? date.toLocaleString('zh-CN', {hour12:false}) : '时间未知';
}
async function loadPaperDetail(versionId = null) {
  const request = ++paperDetailRequest;
  const box = $('#paperDetail');
  const requestedPaper = S.activePaper;
  if (!S.activePaper) {
    box.innerHTML = emptyState({ icon: 'library', title: '未选择论文' });
    return;
  }
  box.innerHTML = `<div class="empty"><div class="skeleton" style="width:60%;height:18px;margin:0 auto 12px"></div>
    <div class="skeleton" style="width:40%;height:12px;margin:0 auto"></div></div>`;

  try {
    const d = await api(`/api/paper/${encodeURIComponent(requestedPaper)}` + (versionId ? '?version_id='+encodeURIComponent(versionId) : ''));
    if (S.activeView !== 'paper' || S.activePaper !== requestedPaper || request !== paperDetailRequest) return;
    const p = d.paper || d;
    const a = d.analysis || {};
    const candidateView = d.candidate_analysis || a;
    const reviewOnly = ['not_run', 'skipped_by_user'].includes(a._semantic_review?.status) && (a._candidates || []).length;
    setLocation(p.display_title || p.title || '');
    S.paperAnalysis = a;
    S.analysisMaterial = d.analysis_material?.id || null;
    S.claimChunksFor = null;
    S.paperMaterials = d.materials || [];
    const concepts = d.concept_details || [];

    box.innerHTML = `
      <div class="page-head">
        <div class="row">
          <div>
            <div class="page-title">${esc(p.display_title || p.title)}</div>
            <div class="page-sub">
              <span title="${esc((p.authors || []).join('、'))}">${esc(authorLine(p.authors) || '作者未知')}</span> · ${p.year || '年份未知'}
              ${p.venue ? ' · ' + esc(p.venue) : ''}
            </div>
            <div class="row wrap" style="margin-top:10px">
              ${badgeOf(p.verify_level)}
              <span data-current-material>材料：${esc(d.reading?.label || paperMaterialLabel(p.material_level))}</span>
              ${p.doi ? `<span class="mono muted">DOI: ${esc(p.doi)}</span>` : ''}
              <span class="mono muted">${d.chunks ?? 0} 个分块</span>
            </div>
            ${readingModeNote(d.analysis?._coverage)}
          </div>
          <span style="flex:1"></span>
          <div class="row" style="gap:6px">
            <button class="btn sm" id="btnAskThis">就这篇提问</button>
            <button class="btn sm primary" id="btnReanalyze">${d.reading?.has_analysis ? '重新解读' : '解读论文'}</button>
            <details class="overflow-menu">
              <summary class="btn sm" aria-label="更多操作">⋮</summary>
              <div class="overflow-panel">
                <button class="overflow-item" id="btnRename">重命名</button>
                <button class="overflow-item danger" id="btnDelete">删除</button>
              </div>
            </details>
          </div>
        </div>
        <div class="segmented" style="margin-top:14px" id="paperTabs">
          <button class="active" data-ptab="analysis">解读</button>
          <button data-ptab="text">原文</button>
          <button data-ptab="concepts">术语 (${concepts.length})</button>
          <button data-ptab="annotations">标注</button>
        </div>
        ${(d.analysis_history || []).length ? `<div class="material-controls"><label>分析记录<select class="select" id="analysisVersionSelect" aria-label="选择分析记录">
          <option value="">最新分析</option>
          ${d.analysis_history.map(v => `<option value="${esc(v.id)}" ${v.id === versionId ? 'selected' : ''}>历史分析 · ${esc(materialTime(v.created_at))} · ${esc(v.model || '模型未知')}</option>`).join('')}
        </select></label></div>` : ''}
      </div>

      <div data-ppane="analysis">
        ${analysisStatusBlock([
          d.analysis_material && !d.analysis_material.current
            ? {level: 'block', title: '这份分析基于旧材料', detail: '不能视为当前原文的结论；旧引用仍可查看。', action: 'reanalyze'}
            : null,
          a.research_question && !a._citation_check
            ? {level: 'block', title: '旧版解读未经过字段级引用检查', detail: '其中的结论不能直接引用，请重新解读。', action: 'reanalyze'}
            : null,
          a._mock ? {level: 'notice', text: '当前使用离线占位模型（mock），结果仅演示流程，不构成真实学术解读。'} : null,
          a._concepts_error ? {level: 'notice', text: `术语提取未完成：${a._concepts_error}`} : null,
          a._citation_check?.passed === false
            ? {level: 'notice', text: `部分解读字段缺少可回溯证据，已留空：${(a._citation_check.issues || []).join('；')}`}
            : null,
        ])}
        ${a._model ? `<p class="analysis-meta">生成模型：${esc(a._model)}</p>` : ''}
        ${versionId ? '' : '<section id="liveReading" hidden></section>'}
        <div id="analysisRuns" aria-live="polite"></div>
        ${materialNote(a._coverage)}
        ${coverageNote(a._coverage)}
        ${versionId ? '<p class="source-intro">历史分析。修改或补录请返回最新版本。</p>' : semanticReviewPanel(candidateView._semantic_review, {kind: 'paper', id: p.id}, candidateView._candidates)}
        ${versionId ? '' : qualityPanel(p.id)}
        ${versionId ? '' : manualClaimsPanel(p.id)}
        ${(a._model || a.research_question) && !reviewOnly ? `
          <div class="card"><div class="card-body">
            ${analysisSection('研究问题', a.research_question)}
            ${analysisSection('方法', a.methodology)}
            ${analysisSection('实验设计', a.experiment_design)}
            ${analysisSection('主要结论', a.key_conclusions)}
            ${analysisSection('创新点', a.innovations)}
            ${analysisSection('局限', a.limitations)}
          </div></div>` : `
          <div class="card"><div class="card-body">
            ${emptyState({ icon: 'prism',
              title: candidateView._candidates?.length ? (candidateView._incomplete ? '提取进行中 / 已产出部分候选' : '正式解读尚未发布') : '尚未解读',
              desc: candidateView._candidates?.length ? (candidateView._incomplete ? `已提取第 ${candidateView._progress?.completed || '?'}/${candidateView._progress?.total || '?'} 段候选，可在上方核对原文并人工审核。` : '候选已保留，可在上方核对原文并人工审核。') : '先确认本次材料范围，再开始解读。',
              action: candidateView._candidates?.length ? '' : emptyCta('analyze', '解读这篇论文') })}
          </div></div>`}
      </div>

      <div data-ppane="text" style="display:none">
        <div class="material-controls"><label>材料版本<select class="select" id="paperMaterialSelect" aria-label="选择原文材料版本" ${(d.materials || []).length ? '' : 'disabled'}>
          ${(d.materials || []).length ? d.materials.map(m => `<option value="${esc(m.id)}" ${m.id === (versionId ? d.analysis_material?.id : p.current_material_id) ? 'selected' : ''}>${m.id === p.current_material_id ? '当前材料' : '历史材料'} · ${esc(materialTime(m.imported_at))} · ${m.chunks} 块</option>`).join('') : '<option value="">尚无原文材料</option>'}
        </select></label></div>
        <p class="source-intro">默认检索只使用当前材料。切换历史材料仅用于查看，原引用与审核记录保留。</p>
        <div class="card"><div class="card-body" id="paperTextBody">
          <div class="skeleton" style="width:60%"></div></div></div>
      </div>

      <div data-ppane="concepts" style="display:none">
        ${renderPaperConcepts(concepts, a, !!versionId)}
      </div>

      <div data-ppane="annotations" style="display:none">
        <div class="card"><div class="card-body" id="paperAnnotations">
          <div class="skeleton" style="width:50%"></div></div></div>
      </div>
    `;

    // ---- 标签切换 ----
    $$('#paperTabs [data-ptab]').forEach(b => b.onclick = () => {
      $$('#paperTabs [data-ptab]').forEach(x => x.classList.toggle('active', x === b));
      $$('[data-ppane]').forEach(x => x.style.display = x.dataset.ppane === b.dataset.ptab ? '' : 'none');
      if (b.dataset.ptab === 'text') loadPaperText(S.activePaper, $('#paperMaterialSelect')?.value);
      if (b.dataset.ptab === 'annotations') refreshAnnotations(S.activePaper);
    });
    $('#paperMaterialSelect').onchange = e => loadPaperText(p.id, e.target.value);
    refreshAnnotations(p.id);
    const versionSelect = $('#analysisVersionSelect');
    if (versionSelect) versionSelect.onchange = e => loadPaperDetail(e.target.value || null);

    // ---- 重命名 / 删除 ----
    $('#btnRename').onclick = () => {
      $('.overflow-menu[open]')?.removeAttribute('open');
      const cur = p.display_title || p.title || '';
      const name = prompt('新的显示名称（只影响界面显示，不改原始题录标题）', cur);
      if (name === null) return;
      api(`/api/paper/${encodeURIComponent(S.activePaper)}`, {
        method: 'PATCH', body: { display_title: name },
      }).then(() => {
        toast(name.trim() ? '已重命名' : '已恢复为原始标题');
        loadSidebar();
        loadPaperDetail();
      }).catch(e => toast(e.message, true));
    };
    $('#btnDelete').onclick = () => {
      $('.overflow-menu[open]')?.removeAttribute('open');
      if (!confirm('移入回收站？该论文将不再出现在检索与问答中。')) return;
      api(`/api/paper/${encodeURIComponent(S.activePaper)}`, { method: 'DELETE' })
        .then(async () => { toast('已移入回收站'); S.activePaper = null; await refreshLibrary(); openView('library', {discardReview:true}); })
        .catch(e => toast(e.message, true));
    };

    const reanalyze = () => analysisRunDialog(p.id);
    $('#btnReanalyze').onclick = reanalyze;
    // 状态条里的「重新解读」是同一个动作，只是出现在阻断提示里
    const statusReanalyze = $('#btnStatusReanalyze');
    if (statusReanalyze) statusReanalyze.onclick = reanalyze;

    // 就这篇提问：新建一个只含本片的对话，而不是改现有会话 —— 改现有会话会把
    // 之前基于其他文献的回答置于一个不一致的范围里。
    $('#btnAskThis').onclick = async () => {
      try {
        const r = await api('/api/conversations', {
          method: 'POST',
          body: { title: short(p.display_title || p.title || '研究对话', 28), scope: { paper_ids: [p.id], mode: 'strict' } },
        });
        await loadSidebar();
        openView('chat', { convId: r.id });
      } catch (e) { toast(e.message, true); }
    };
    loadAnalysisRuns(p.id);

    // 补录与质量面板：数据单独加载，避免拖慢首屏
    if (!versionId) {
      loadQuality(p.id);
      loadManualClaims(p.id);
    }
    const addBtn = $('#btnAddClaim');
    if (addBtn) addBtn.onclick = () => openClaimForm(p.id);
  } catch (e) {
    if (S.activeView !== 'paper' || S.activePaper !== requestedPaper || request !== paperDetailRequest) return;
    box.innerHTML = `<div class="empty"><div class="title">加载失败</div><div class="desc">${esc(e.message)}</div></div>`;
  }
}

function renderPaperConcepts(concepts, analysis, historical) {
  const labels = {paper_definition: '论文定义', paper_usage: '文中用法',
    general: '通用含义', insufficient: '证据不足', legacy: '论文语境'};
  const emptyMessage = analysis._concepts_error ? ['术语提取未完成', '可重新解读，或继续查看原文。'] :
    ['暂无术语', '本份解读没有可展示的术语。'];
  return `${!historical && concepts.length && analysis._concepts_error ? '<p class="source-intro">部分材料的术语尚未提取。</p>' : ''}
    ${concepts.length ? `<ul class="paper-concepts" aria-label="论文术语">${concepts.map(c => `
      <li class="paper-concept">
        <div class="paper-concept-name"><strong>${esc(c.term)}</strong>${c.category ? `<span>${esc(c.category)}</span>` : ''}</div>
        <div>${c.sections.map(s => `<div class="paper-concept-section">
          <div class="paper-concept-label"><strong>${labels[s.kind] || labels.legacy}</strong>
            ${s.note ? `<span>${esc(s.note)}</span>` : ''}</div>
          ${s.pending ? `<details><summary>查看待核对释义</summary><p>${esc(s.text)}</p></details>` :
            s.text ? `<p>${esc(s.text)}</p>` : ''}
          ${s.sources.length ? `<div class="paper-concept-cites">${s.sources.map(source => `
            <a href="#evidence-${esc(source.ref)}" data-evidence-ref="${esc(source.ref)}" data-concept-source
               aria-label="查看 ${esc(c.term)} ${source.supplemental ? '补充原文' : '原文'} ${esc(source.tag)}${source.page == null ? '' : '，第 '+esc(source.page)+' 页'}">${source.supplemental ? '补充 ' : ''}${esc(source.tag)}${source.page == null ? ' · 无页码' : ' · p.'+esc(source.page)}</a>`).join('')}</div>` : ''}
        </div>`).join('')}</div>
      </li>`).join('')}</ul>` : emptyState({bare:true, title:emptyMessage[0], desc:emptyMessage[1],
        action: historical ? '' : emptyCta('analyze', analysis._concepts_error ? '重新解读' : '解读并提取术语', {primary:false})})}`;
}

let paperTextRequest = 0;
async function loadPaperText(pid, materialId) {
  const body = $('#paperTextBody');
  if (!body) return;
  const request = ++paperTextRequest;
  body.textContent = '正在读取原文…';
  try {
    const d = await api(`/api/paper/${encodeURIComponent(pid)}/text` + (materialId ? '?material_id='+encodeURIComponent(materialId) : ''));
    if (request !== paperTextRequest || body !== $('#paperTextBody')) return;
    if (!d.pages?.length) {
      body.innerHTML = emptyState({ icon: 'document', title: '没有可显示的正文',
        desc: '该文件可能没有可提取的文本层（扫描件）。扫描件转写功能一期暂缓。' });
      return;
    }
    body.innerHTML = d.pages.map(pg => `
      <div style="margin-bottom:18px">
        <div style="font-size:11px;font-weight:650;letter-spacing:.05em;text-transform:uppercase;
                    color:var(--muted);margin-bottom:8px">
          ${pg.page === null ? '无页码' : `第 ${pg.page} 页`}
        </div>
        ${pg.chunks.map(c => `
          <div style="margin-bottom:10px" data-chunk="${esc(c.chunk_id || '')}" data-page="${pg.page ?? ''}">
            ${c.section ? `<div style="font-size:11.5px;color:var(--accent);font-weight:550;margin-bottom:3px">${esc(c.section)}</div>` : ''}
            <div style="font-size:13px;line-height:1.8;white-space:pre-wrap">${esc(c.text)}</div>
          </div>`).join('')}
      </div>`).join('');
    bindAnnotationSelection(body, pid);
  } catch (e) {
    if (request !== paperTextRequest || body !== $('#paperTextBody')) return;
    body.innerHTML = `<div class="empty"><div class="desc">${esc(e.message)}</div></div>`;
  }
}

function bindAnnotationSelection(body, pid) {
  let fab = document.getElementById('annotationFab');
  const hide = () => { if (fab) fab.style.display = 'none'; };
  const show = (x, y, chunkId, page) => {
    if (!fab) {
      fab = document.createElement('button');
      fab.id = 'annotationFab';
      fab.className = 'btn sm primary';
      fab.textContent = '标注这段';
      fab.style.position = 'fixed';
      fab.style.zIndex = '80';
      fab.style.boxShadow = '0 6px 18px rgba(0,0,0,.18)';
      document.body.appendChild(fab);
    }
    fab.style.left = Math.max(8, Math.min(x, window.innerWidth - 130)) + 'px';
    fab.style.top = Math.max(8, y - 46) + 'px';
    fab.style.display = '';
    fab.onmousedown = ev => ev.preventDefault();
    fab.onclick = async () => {
      const sel = window.getSelection();
      const quote = (sel ? sel.toString() : '').trim();
      hide();
      if (!quote) return;
      const note = prompt('为这段原文写批注（可留空）', '');
      if (note === null) return;
      const payload = { quote, note, chunk_id: chunkId || null,
                        page: page === '' ? null : Number(page) };
      try {
        await api(`/api/paper/${encodeURIComponent(pid)}/annotations`, { method: 'POST', body: payload });
        if (sel) sel.removeAllRanges();
        toast('已添加标注');
        refreshAnnotations(pid);
      } catch (e) { toast(e.message, true); }
    };
  };
  body.onmouseup = () => {
    const sel = window.getSelection();
    if (!sel || sel.isCollapsed) { hide(); return; }
    if (!(sel.toString() || '').trim()) { hide(); return; }
    const range = sel.getRangeAt(0);
    const node = range.startContainer.nodeType === 1
      ? range.startContainer : range.startContainer.parentElement;
    if (!node || !body.contains(node)) { hide(); return; }
    const holder = node.closest('[data-chunk]');
    if (!holder) { hide(); return; }
    const rect = range.getBoundingClientRect();
    show(rect.left + rect.width / 2 - 48, rect.top, holder.dataset.chunk, holder.dataset.page);
  };
}

async function loadAllAnnotations(paperId = '') {
  const box = $('#annotationsList');
  if (!box) return;
  box.innerHTML = '<div class="skeleton" style="width:50%"></div>';
  try {
    const allResp = await api('/api/annotations?limit=1000');
    const allItems = allResp.items || [];
    if (!allItems.length) {
      box.innerHTML = emptyState({ icon: 'annotate', title: '还没有任何标注',
        desc: '打开一篇论文的原文页，选中一段话即可标注。',
        action: emptyCta('view:library', '去知识库') });
      // 导航由 document 级 empty-action 委托处理，不再手动 onclick（避免双重触发）
      return;
    }
    const paperMap = new Map();
    for (const a of allItems) {
      if (!paperMap.has(a.paper_id)) {
        paperMap.set(a.paper_id, a.paper_display_title || a.paper_title || a.paper_id);
      }
    }
    const activePid = paperId && paperMap.has(paperId) ? paperId : '';
    const items = activePid ? allItems.filter(a => a.paper_id === activePid) : allItems;
    const options = [...paperMap.entries()].map(([id, name]) =>
      `<option value="${esc(id)}" ${id === activePid ? 'selected' : ''}>${esc(name)}</option>`
    ).join('');
    box.innerHTML = `<div class="row wrap" style="gap:8px;align-items:center;margin-bottom:12px">
        <span class="muted">共 ${items.length} 条标注</span>
        <select class="input" id="annPaperFilter" aria-label="按论文筛选标注" style="width:auto;max-width:320px">
          <option value="">全部论文（${paperMap.size} 篇）</option>${options}
        </select>
        <span style="flex:1"></span>
        <button class="btn sm" data-ann-export-all="md">导出 Markdown</button>
        <button class="btn sm" data-ann-export-all="csv">导出 CSV</button>
      </div>` + items.map(a => {
      const title = a.paper_display_title || a.paper_title || a.paper_id;
      return `<div class="card" style="margin-bottom:10px"><div class="card-body" style="padding:14px 16px">
        <div class="row" style="gap:10px;align-items:baseline;margin-bottom:8px">
          <a href="#" data-ann-open="${esc(a.paper_id)}" style="font-weight:600">${esc(title)}</a>
          <span class="muted" style="font-size:12px">${a.page ? '第 ' + a.page + ' 页' : '无页码'} · ${esc((a.created_at || '').slice(0, 10))}</span>
        </div>
        <blockquote style="margin:0 0 8px;padding-left:10px;border-left:3px solid var(--accent);
          font-size:13px;line-height:1.7;color:var(--muted);white-space:pre-wrap">${esc(a.quote)}</blockquote>
        ${a.note ? `<p style="margin:6px 0 8px;font-size:13.5px;line-height:1.7">${esc(a.note)}</p>` : ''}
        <div class="row" style="justify-content:flex-end">
          <button class="btn sm" data-ann-jump="${esc(a.chunk_id || '')}" data-ann-paper="${esc(a.paper_id)}"
            ${a.chunk_id ? '' : 'disabled'}>回到原文</button>
        </div>
      </div></div>`;
    }).join('');
    const filter = $('#annPaperFilter', box);
    if (filter) filter.onchange = () => loadAllAnnotations(filter.value);
    $$('[data-ann-export-all]', box).forEach(b => b.onclick = () => {
      const fmt = b.dataset.annExportAll;
      const query = activePid ? `&paper_id=${encodeURIComponent(activePid)}` : '';
      const name = activePid ? `annotations-${activePid}.${fmt}` : `annotations-all.${fmt}`;
      downloadFile(`/api/annotations/export?format=${fmt}${query}`, name);
    });
    $$('[data-ann-open]', box).forEach(el => el.onclick = ev => {
      ev.preventDefault();
      openView('paper', { paperId: el.dataset.annOpen });
    });
    $$('[data-ann-jump]', box).forEach(b => b.onclick = () => {
      gotoAnnotation(b.dataset.annPaper, b.dataset.annJump);
    });
  } catch (e) {
    box.innerHTML = `<div class="empty"><div class="desc">${esc(e.message)}</div></div>`;
  }
}

function gotoAnnotation(pid, chunkId) {
  if (!openView('paper', { paperId: pid })) return;
  setTimeout(() => {
    const tab = $('#paperTabs [data-ptab="text"]');
    if (tab) tab.click();
    setTimeout(() => {
      const el = document.querySelector(`[data-chunk="${CSS.escape(chunkId)}"]`);
      if (!el) return;
      el.scrollIntoView({ block: 'center' });
      el.style.background = 'var(--accent-soft)';
      setTimeout(() => { el.style.background = ''; }, 2000);
    }, 500);
  }, 700);
}

async function downloadFile(url, filename) {
  try {
    await ENV_READY;
    const env = apiEnv();
    const headers = env.token ? { 'X-LitPrism-Token': env.token } : {};
    const resp = await fetch((env.base || '') + url, { headers });
    if (!resp.ok) throw new Error(`导出失败（HTTP ${resp.status}）`);
    const blob = await resp.blob();
    const link = document.createElement('a');
    link.href = URL.createObjectURL(blob);
    link.download = filename;
    document.body.appendChild(link);
    link.click();
    setTimeout(() => { URL.revokeObjectURL(link.href); link.remove(); }, 1000);
  } catch (e) { toast(e.message, true); }
}

async function refreshAnnotations(pid) {
  const box = $('#paperAnnotations');
  if (!box) return;
  const tab = $('#paperTabs [data-ptab="annotations"]');
  try {
    const d = await api(`/api/paper/${encodeURIComponent(pid)}/annotations`);
    const items = d.items || [];
    if (tab) tab.textContent = `标注 (${items.length})`;
    if (!items.length) {
      box.innerHTML = emptyState({ icon: 'annotate', title: '还没有标注',
        desc: '回到一篇论文的原文页，选中一段话即可记录你的理解；之后会在这里汇总。',
        action: emptyCta('view:library', '去知识库') });
      return;
    }
    box.innerHTML = `<div class="row" style="justify-content:flex-end;gap:8px;margin-bottom:4px">
        <button class="btn sm" data-ann-export="md">导出 Markdown</button>
        <button class="btn sm" data-ann-export="csv">导出 CSV</button>
      </div>` + items.map(a => `
      <div style="padding:12px 0;border-bottom:1px solid var(--line)">
        <blockquote style="margin:0 0 6px;padding-left:10px;border-left:3px solid var(--accent);
          font-size:13px;line-height:1.7;color:var(--muted);white-space:pre-wrap">${esc(a.quote)}</blockquote>
        ${a.note ? `<p style="margin:6px 0;font-size:13.5px;line-height:1.7">${esc(a.note)}</p>` : ''}
        <div class="row" style="gap:8px;align-items:center">
          <span class="muted" style="font-size:12px">${a.page ? '第 ' + a.page + ' 页' : '无页码'}</span>
          <span style="flex:1"></span>
          ${a.chunk_id ? `<button class="btn sm" data-ann-goto="${esc(a.chunk_id)}">回到原文</button>` : ''}
          <button class="btn sm" data-ann-edit="${esc(a.id)}">编辑</button>
          <button class="btn sm danger" data-ann-del="${esc(a.id)}">删除</button>
        </div>
      </div>`).join('');
    $$('[data-ann-goto]', box).forEach(b => b.onclick = () => {
      const textTab = $('#paperTabs [data-ptab="text"]');
      if (textTab) textTab.click();
      setTimeout(() => {
        const cid = b.dataset.annGoto;
        const el = document.querySelector(`[data-chunk="${CSS.escape(cid)}"]`);
        if (!el) return;
        el.scrollIntoView({ block: 'center' });
        el.style.background = 'var(--accent-soft)';
        setTimeout(() => { el.style.background = ''; }, 2000);
      }, 450);
    });
    $$('[data-ann-edit]', box).forEach(b => b.onclick = async () => {
      const current = (items.find(x => x.id === b.dataset.annEdit) || {}).note || '';
      const next = prompt('修改批注（可留空）', current);
      if (next === null) return;
      try {
        await api(`/api/annotations/${encodeURIComponent(b.dataset.annEdit)}`, { method: 'PATCH', body: { note: next } });
        toast('批注已更新');
        refreshAnnotations(pid);
      } catch (e) { toast(e.message, true); }
    });
    $$('[data-ann-export]', box).forEach(b => b.onclick = () => {
      const fmt = b.dataset.annExport;
      downloadFile(`/api/paper/${encodeURIComponent(pid)}/annotations/export?format=${fmt}`,
                   `annotations.${fmt}`);
    });
    $$('[data-ann-del]', box).forEach(b => b.onclick = async () => {
      if (!confirm('删除这条标注？')) return;
      try {
        await api(`/api/annotations/${encodeURIComponent(b.dataset.annDel)}`, { method: 'DELETE' });
        toast('已删除标注');
        refreshAnnotations(pid);
      } catch (e) { toast(e.message, true); }
    });
  } catch (e) {
    box.innerHTML = `<div class="empty"><div class="desc">${esc(e.message)}</div></div>`;
  }
}

/**
 * 解读状态条。
 *
 * 原先论文页会同时冒出 4~5 条同权重琥珀色提示（旧材料、mock、术语失败、
 * 字段留空、旧版未检查）。同权重堆叠的结果是用户直接跳过**全部**告警，
 * 包括真正阻断的那条。
 *
 * 分级依据只有一个问题：**这条提示是否让当前展示的结论不可信**。
 * - block：旧材料 / 旧版未经引用检查 —— 结论不能当作当前原文的结果；
 * - notice：mock 模型、术语失败、字段留空 —— 影响可信度但不阻断阅读。
 *
 * 有阻断时只显示一条，其余折叠；只有提示时整条收成一行，不占告警视觉。
 */
function analysisStatusBlock(items) {
  const list = (items || []).filter(Boolean);
  if (!list.length) return '';
  const blocking = list.filter(i => i.level === 'block');
  const notices = list.filter(i => i.level !== 'block');
  const noticeList = notices.length
    ? `<ul class="status-list">${notices.map(n => `<li>${esc(n.text)}</li>`).join('')}</ul>`
    : '';

  if (!blocking.length) {
    return `<details class="analysis-status" data-level="notice">
      <summary>解读说明（${notices.length}）</summary>${noticeList}
    </details>`;
  }

  const primary = blocking[0];
  const more = notices.length
    ? `<details class="status-more"><summary>另有 ${notices.length} 条说明</summary>${noticeList}</details>`
    : '';
  return `<section class="analysis-status" data-level="block" role="status">
    <div class="status-lead">
      <span class="status-mark">${icon('alert')}</span>
      <div class="status-text">
        <p class="status-title">${esc(primary.title)}</p>
        <p class="status-detail">${esc(primary.detail)}</p>
      </div>
      ${primary.action === 'reanalyze' ? '<button class="btn sm" id="btnStatusReanalyze" type="button">重新解读</button>' : ''}
    </div>
    ${more}
  </section>`;
}

/** 比例渲染：None 一律显示 n/a —— 绝不能因为 (v||0) 而渲染成 0%。 */
const pctOr = v => (v == null ? 'n/a' : `${Math.round(v * 100)}%`);

/**
 * 质量面板（N06）。
 *
 * 分字段展示，不合并成单一总分 —— 总分 80% 会掩盖"局限"字段 20% 这种问题。
 * 数字与 tools/eval_extraction.py 同源（litprism.quality），不各写一套。
 */
function qualityPanel(pid) {
  return `<details class="card" id="qualityPanel">
    <summary>质量面板 <span id="qualitySummary" class="mono muted"></span></summary>
    <div class="card-body">
      <p class="source-intro" id="qualityNote">正在统计…</p>
      <div class="quality-scroll"><table class="quality-table" id="qualityTable" hidden>
        <thead><tr>
          <th scope="col">字段</th><th scope="col">陈述</th><th scope="col">已审</th>
          <th scope="col">逐字</th><th scope="col">修正</th><th scope="col">拒绝</th>
          <th scope="col">补录</th><th scope="col">逐字精度</th><th scope="col">可用率</th>
          <th scope="col">覆盖</th><th scope="col">漏提占比</th>
        </tr></thead>
        <tbody></tbody>
      </table></div>
      <p class="source-intro" id="qualityDefs"></p>
    </div>
  </details>`;
}

async function loadQuality(pid) {
  const note = $('#qualityNote');
  const table = $('#qualityTable');
  if (!note || !table) return;
  try {
    const d = await api(`/api/paper/${encodeURIComponent(pid)}/quality`);
    if (note !== $('#qualityNote')) return;
    note.textContent = d.note || '';
    const summary = $('#qualitySummary');
    if (summary) {
      summary.textContent = d.has_data
        ? `已审 ${fmtNum(d.totals.reviewed)} / ${fmtNum(d.totals.total)} · 补录 ${fmtNum(d.totals.manual)}`
        : !d.analysis_present ? '尚未解读' : d.totals.total ? `已提取 ${fmtNum(d.totals.total)} 条 · 尚未人工审核` : '当前解读未提取陈述';
    }
    // Field visibility is independent of whether human quality samples exist.
    {
      table.hidden = false;
      const stateLabels = {not_analyzed:'未解读', not_extracted:'未提取', manually_supplemented:'机器未提取，已有人工补录',
        unreviewed:'未审核', partly_reviewed:'部分已审核', reviewed:'已审核'};
      table.querySelector('tbody').innerHTML = [...(d.fields || []), d.totals].map(f => `
        <tr class="${f.field === '__all__' ? 'quality-total' : ''}">
          <th scope="row">${esc(f.label)}${f.status ? `<div class="source-intro">${esc(stateLabels[f.status] || '')}</div>` : ''}</th>
          <td>${fmtNum(f.total)}</td>
          <td>${fmtNum(f.reviewed)}</td>
          <td>${fmtNum(f.verbatim)}</td>
          <td>${fmtNum(f.corrected)}</td>
          <td>${fmtNum(f.rejected)}</td>
          <td>${fmtNum(f.manual)}</td>
          <td>${pctOr(f.precision)}</td>
          <td>${pctOr(f.usable)}</td>
          <td>${!f.total && f.status ? esc(f.status === 'not_analyzed' ? '未解读' : '未提取') : pctOr(f.coverage)}</td>
          <td>${pctOr(f.recall)}</td>
        </tr>`).join('');
    }
    const defs = $('#qualityDefs');
    if (defs) {
      defs.textContent = (table.hidden || !d.definitions) ? '' : '口径：' + Object.values(d.definitions).join(' · ')
        + '。分母为 0 时显示 n/a；人工确认只表示接受这份快照，不等于内容客观真实。';
    }
  } catch (e) {
    note.textContent = `质量统计失败：${e.message}`;
    table.hidden = true;
  }
}

/**
 * 人工补录面板（N05）。
 *
 * 为什么要有：审核只有确认/修正/拒绝/撤销，全部作用于机器**已经提出**的陈述，
 * 所以「机器漏了什么」一直测不出来。补录把漏提占比从 n/a 变成数字。
 *
 * 必须绑原文原句：没有引用的补录无法与"凭印象写一条"区分，分母就不可信。
 */
function manualClaimsPanel(pid) {
  return `<details class="card" id="manualPanel">
    <summary>人工补录 · 机器未提的陈述 <span id="manualCount" class="mono muted"></span></summary>
    <div class="card-body">
      <p class="source-intro">读到机器漏掉的陈述就补一条。必须引用原文原句 —— 没有依据的补录不计入漏提占比。</p>
      <div id="manualList"></div>
      <div id="manualForm"></div>
      <button class="btn" id="btnAddClaim" data-pid="${esc(pid)}" style="margin-top:10px">补一条</button>
    </div>
  </details>`;
}

const CLAIM_FIELDS = [
  ['research_question', '研究问题'], ['methodology', '方法论'], ['experiment_design', '实验设计'],
  ['key_conclusions', '关键结论'], ['innovations', '创新点'], ['limitations', '局限与未来工作'],
];

async function loadManualClaims(pid) {
  const box = $('#manualList');
  if (!box) return;
  try {
    const d = await api(`/api/paper/${encodeURIComponent(pid)}/semantic`);
    if (box !== $('#manualList')) return;
    S.manual = d.manual || [];
    S.recall = d.recall || null;
    S.analysisHash = d.analysis_hash;
    const count = $('#manualCount');
    if (count) {
      count.textContent = S.manual.length
        ? `${S.manual.length} 条 · 漏提占比 ${S.recall?.ratio == null ? 'n/a' : pct(S.recall.ratio)}`
        : '暂无补录';
    }
    box.innerHTML = S.manual.length ? S.manual.map(m => `
      <div class="manual-claim">
        <div class="row" style="justify-content:space-between;gap:8px">
          <span class="ev-claim-chip">人工补录 · ${esc(m.field_label)}</span>
          <button class="icon-btn" data-drop-claim="${esc(m.id)}" title="删除这条补录">✕</button>
        </div>
        <div class="manual-claim-text">${esc(m.text)}</div>
        <blockquote class="manual-quote">${esc(m.quote)}</blockquote>
        <div class="source-intro" style="margin:4px 0 0">
          ${m.page == null ? '无页码' : 'p.' + esc(m.page)}${m.note ? ' · ' + esc(m.note) : ''}
        </div>
      </div>`).join('')
      : '<p class="source-intro">还没有补录。这个数字为 n/a 表示"还没人去补"，不代表漏提占比是 0。</p>';

    $$('[data-drop-claim]', box).forEach(b => b.onclick = async () => {
      try {
        await api(`/api/paper/${encodeURIComponent(pid)}/semantic/claims/${encodeURIComponent(b.dataset.dropClaim)}`, {method: 'DELETE'});
        toast('已删除这条补录');
        await loadManualClaims(pid);
        loadQuality(pid);          // 补录数量变了，质量面板必须跟着更新
      } catch (e) { toast(e.message, true); }
    });
  } catch (e) {
    box.innerHTML = `<p class="source-intro">补录加载失败：${esc(e.message)}</p>`;
  }
}

/** 原文块清单按需加载：补录的来源通常不在已引用块里，所以要全篇。 */
async function claimChunks(pid) {
  const key = pid + ':' + (S.analysisMaterial || 'current');
  if (S.claimChunksFor === key) return S.claimChunks || [];
  const d = await api(`/api/paper/${encodeURIComponent(pid)}/text` + (S.analysisMaterial ? '?material_id='+encodeURIComponent(S.analysisMaterial) : ''));
  const list = [];
  for (const page of d.pages || []) {
    for (const c of page.chunks || []) {
      list.push({ id: c.chunk_id, page: page.page, text: c.text || '', section: c.section || '' });
    }
  }
  S.claimChunksFor = key;
  S.claimChunks = list;
  return list;
}

async function openClaimForm(pid) {
  const wrap = $('#manualForm');
  if (!wrap) return;
  wrap.innerHTML = '<p class="source-intro" role="status">正在读取原文块…</p>';
  let chunks = [];
  try { chunks = await claimChunks(pid); } catch (e) {
    wrap.innerHTML = `<p class="source-intro">原文读取失败：${esc(e.message)}</p>`;
    return;
  }
  if (!chunks.length) {
    wrap.innerHTML = '<p class="source-intro">这篇论文没有可引用的原文块，无法补录。</p>';
    return;
  }
  wrap.innerHTML = `
    <div class="claim-form">
      <div class="row" style="gap:10px">
        <label class="field" style="flex:0 0 150px"><span>字段</span>
          <select class="select" id="claimField">
            ${CLAIM_FIELDS.map(([k, v]) => `<option value="${k}">${v}</option>`).join('')}
          </select></label>
        <label class="field" style="flex:1"><span>原文块</span>
          <select class="select" id="claimChunk">
            ${chunks.map((c, i) => `<option value="${esc(c.id)}" data-i="${i}">
              ${c.page == null ? '无页码' : 'p.' + esc(c.page)} · ${esc(short(c.text, 42))}
            </option>`).join('')}
          </select></label>
      </div>
      <div class="claim-source-wrap">
        <div class="source-intro" style="margin:6px 0 4px">在下面的原文里选中一句话，再点「用选中文字」。</div>
        <div class="claim-source" id="claimSource"></div>
        <button class="btn" id="btnUseSelection" type="button">用选中文字作为引用</button>
      </div>
      <label class="field"><span>引用原文</span>
        <textarea class="textarea" id="claimQuote" rows="2" placeholder="必须与原文逐字一致"></textarea></label>
      <label class="field"><span>陈述内容</span>
        <textarea class="textarea" id="claimText" rows="2" placeholder="用一句话写清这条陈述"></textarea></label>
      <div class="row" style="gap:8px">
        <button class="btn primary" id="btnSaveClaim" type="button">保存补录</button>
        <button class="btn" id="btnCancelClaim" type="button">取消</button>
      </div>
    </div>`;

  const sel = $('#claimChunk');
  const show = () => {
    const i = Number(sel.selectedOptions[0]?.dataset.i || 0);
    $('#claimSource').textContent = chunks[i]?.text || '';
  };
  sel.onchange = show;
  show();

  $('#btnUseSelection').onclick = () => {
    const picked = String(window.getSelection() || '').trim();
    if (!picked) { toast('请先在原文里选中一句话', true); return; }
    $('#claimQuote').value = picked;
  };
  $('#btnCancelClaim').onclick = () => { wrap.replaceChildren(); };
  $('#btnSaveClaim').onclick = async () => {
    const body = {
      field: $('#claimField').value,
      chunk_id: sel.value,
      quote: $('#claimQuote').value.trim(),
      text: $('#claimText').value.trim(),
      analysis_hash: S.analysisHash,
    };
    try {
      await api(`/api/paper/${encodeURIComponent(pid)}/semantic/claims`, {method: 'POST', body});
      toast('已补录');
      wrap.replaceChildren();
      await loadManualClaims(pid);
      loadQuality(pid);            // 补录数量变了，质量面板必须跟着更新
    } catch (e) { toast(e.message, true); }
  };
}

/**
 * 解读模式提示：整篇装得下还是分批。
 *
 * 这不只是信息展示 —— 「全文驻留」意味着所有指令共享同一份缓存前缀，
 * 成本和跨段一致性都完全不同。用户有权知道这次是哪种。
 */
function readingModeNote(cov) {
  if (!cov) return '';
  const plan = cov.plan || {};
  const win = cov.window || {};
  const tokens = plan.context_tokens;
  const window = win.window;

  // V3 两层结构：摘要行只露模式/窗口占比/调用次数，其余收进可展开详情（P-1 降噪）
  const modeBadge = plan.mode === 'whole' ? `<span class="badge ok">全文驻留</span>`
    : plan.mode === 'batched' ? `<span class="badge warn">分批读取</span>` : '';
  const pct = tokens && window ? Math.round(tokens / window * 100) : null;
  const u = cov.usage || {};
  const summaryParts = [
    modeBadge,
    pct != null ? `<span class="mono">${pct}% 窗口</span>` : (tokens ? `<span class="mono">${fmtNum(tokens)} token</span>` : ''),
    u.calls ? `<span class="muted">${u.calls} 次调用</span>` : '',
  ].filter(Boolean).join(' ');

  const detailParts = [];
  if (plan.mode === 'whole') {
    detailParts.push(`<span>${(plan.directives || []).length} 条指令共享同一上下文前缀</span>`);
  } else if (plan.mode === 'batched') {
    detailParts.push(`<span>${cov.batches || '?'} 批（窗口不足，缓存前缀不可复用）</span>`);
  }
  if (tokens && window) {
    detailParts.push(`<span class="mono muted">${fmtNum(tokens)} / ${fmtNum(window)} token（${pct}%）</span>`);
  } else if (tokens) {
    detailParts.push(`<span class="mono muted">${fmtNum(tokens)} token</span>`);
  }
  if (cov.total_chunks) detailParts.push(`<span class="muted">${cov.total_chunks} 块</span>`);

  // 缓存命中率是"上下文是否真的固定"的体检指标
  if (u.calls) {
    if (u.cached_ratio == null) {
      detailParts.push(`<span class="muted" title="提供商未报告缓存字段">缓存命中率不可知</span>`);
    } else {
      const r = Math.round(u.cached_ratio * 100);
      const cls = r >= 50 ? 'ok' : r >= 10 ? 'warn' : 'danger';
      detailParts.push(`<span class="badge ${cls}">缓存命中 ${r}%</span>`);
    }
    detailParts.push(`<span class="mono muted">已报告 ${fmtNum(u.input)} 入 / ${fmtNum(u.output)} 出</span>`);
    if (u.unknown_usage_calls) {
      detailParts.push(`<span class="badge warn">${u.unknown_usage_calls} 次用量未知 · 总计不完整</span>`);
    }
    if (u.failed_calls) detailParts.push(`<span class="muted">含 ${u.failed_calls} 次失败调用</span>`);
  }

  let html = `<details class="run-detail"><summary class="run-detail-summary">${summaryParts}
    <span class="run-detail-toggle">运行详情</span></summary>
  <div class="row wrap run-detail-body" style="gap:8px;color:var(--text-2)">
    ${detailParts.join('<span class="muted">·</span>')}
  </div></details>`;

  // 跨指令重复：条数正常但内容全是别人的
  const overlaps = cov.overlaps || [];
  if (overlaps.length) {
    html += `<div class="lui-degraded" style="margin-top:8px">${overlaps.map(o => '⚠️ ' + esc(o.detail)).join('<br>')}</div>`;
  }
  return html;
}

function analysisSection(label, text) {
  const field = { '研究问题': 'research_question', '方法': 'methodology', '实验设计': 'experiment_design',
    '主要结论': 'key_conclusions', '创新点': 'innovations', '局限': 'limitations' }[label];
  const refs = (S.paperAnalysis?.field_evidence || {})[field] || [];
  if (!text) return `<div class="source-intro">${esc(label)}：未获得可展示的核查结果，请查看待核对项与原文。</div>`;
  return linkCitations(`<div style="margin-bottom:16px">
    <div style="font-size:11px;font-weight:600;letter-spacing:.05em;text-transform:uppercase;color:var(--muted);margin-bottom:5px">${label}</div>
    <div class="reading-text">${esc(text)}</div>
    ${refs.length ? `<div class="source-intro">依据：${refs.map(r => '[' + esc(r) + ']').join(' ')} · 可在「证据与详情」查看原文</div>` : ''}
  </div>`, S.paperAnalysis?._citations);
}

/* ==========================================================================
   对话
   ========================================================================== */
/* 草稿跨刷新：内存 Map 为最新真值（本会话内输入即时写入），localStorage 为跨刷新镜像。
   Map 优先读取——某次镜像写入失败（配额/隐私模式）时不会回读旧值。
   存储不可用时静默降级为仅内存；草稿只存客户端，不进事实/知识。 */
const CHAT_DRAFT_PREFIX = 'litprism-chat-draft:';
const CHAT_DRAFT_LIMIT = 64 * 1024;  // 超长稿只存内存：防止把 localStorage 配额吃满殃及主题等设置
function setChatDraft(convId, text) {
  S.chatDrafts.set(convId, text);
  if (text.length > CHAT_DRAFT_LIMIT) return;
  try { localStorage.setItem(CHAT_DRAFT_PREFIX + convId, text); } catch (_) {}
}
function clearChatDraft(convId) {
  S.chatDrafts.delete(convId);
  try { localStorage.removeItem(CHAT_DRAFT_PREFIX + convId); } catch (_) {}
}
function getChatDraft(convId) {
  if (S.chatDrafts.has(convId)) return S.chatDrafts.get(convId);
  try {
    const stored = localStorage.getItem(CHAT_DRAFT_PREFIX + convId);
    if (stored != null) return stored;
  } catch (_) {}
  return '';
}
function rememberChatDraft() {
  const input = $('#chatInput');
  if (input?.dataset.convId) setChatDraft(input.dataset.convId, input.value);
}

function renderChatContextInput(input) {
  const meter = $('#chatContextMeter');
  if (!meter || !input?.window_tokens) return;
  const ratio = 100 * input.estimated_tokens / input.window_tokens;
  const percent = ratio > 0 && ratio < 1 ? '<1%' : Math.round(ratio) + '%';
  const compact = new Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 2 });
  const parts = [
    ['system', '系统提示'],
    ['history', '对话与摘要'],
    ['evidence', '本轮证据'],
    ['question', '问题与指令'],
  ];
  $('.context-meter-value', meter).textContent = percent;
  $('summary', meter).setAttribute('aria-label', '上下文占用，最近一次请求 ' + percent);
  $('.context-meter-ring-fill', meter).setAttribute('stroke-dasharray', Math.min(ratio, 100) + ' 100');
  const total = fmtNum(input.estimated_tokens) + ' / ' + fmtNum(input.window_tokens) + ' token';
  $('.context-meter-panel', meter).innerHTML = `
    <div class="context-meter-heading"><span>上下文已用 <strong>${esc(percent)}</strong></span>
      <span title="${esc(total)}">≈${compact.format(input.estimated_tokens)} / ${compact.format(input.window_tokens)}</span>
    </div>
    <div class="context-meter-track" aria-hidden="true">
      ${parts.map(([key]) => `<span data-part="${key}" style="--context-share:${100 * input.parts[key] / input.window_tokens}%"></span>`).join('')}
    </div>
    <dl class="context-meter-breakdown">
      ${parts.map(([key, label]) => `<div data-part="${key}"><dt>${label}</dt><dd>${input.parts[key] ? '≈' : ''}${fmtNum(input.parts[key])}</dd></div>`).join('')}
    </dl>
    <div class="context-meter-foot">最近一次请求 · 本地估算<br>${esc(input.model)}
      ${input.provider_input_tokens != null ? `<br>服务报告输入 ${fmtNum(input.provider_input_tokens)} token` : ''}
    </div>`;
}

async function loadChat() {
  rememberChatDraft();
  const loadSeq = S.chatLoadSeq = (S.chatLoadSeq || 0) + 1;
  const box = $('#chatDetail');
  const convId = S.activeConv;
  if (!S.activeConv) {
    S.convScope = null;
    renderLocation();
    // 空库时左侧没有任何会话，"从左侧选择"是空承诺；直接给一个可点的出口
    box.innerHTML = `<div style="padding-top:96px">${emptyState({
      bare: true,
      icon: 'chat',
      title: '还没有对话',
      desc: '新建一个会话，从一个研究问题开始；回答会附上原文来源。',
      action: emptyCta('new-conv', '新建会话'),
    })}</div>`;
    return;
  }
  box.innerHTML = '<p role="status">正在加载会话与来源…</p>';

  try {
    const d = await api(`/api/conversations/${encodeURIComponent(convId)}/messages`);
    if (S.activeView !== 'chat' || S.activeConv !== convId || S.chatLoadSeq !== loadSeq) return;
    const msgs = d.items || [];
    const visibleMsgs = msgs.filter(m => m.kind !== 'compact-checkpoint');
    S.messages = msgs;
    S.sources = d.sources || [];
    $('#tbTitle').textContent = d.conversation.title || '对话';
    setLocation(d.conversation.title || '对话');
    S.convScope = {...parseScope(d.conversation.scope), locked: d.scope_locked};
    renderLocation();

    box.innerHTML = `
      <div class="chat-layout">
        <div id="chatStream" role="log" aria-label="研究对话">
          ${visibleMsgs.length ? visibleMsgs.map(renderMessage).join('') : `
            <div class="empty chat-welcome"><div class="empty-mark">${icon('prism')}</div>
              <h2 class="title">把问题交给文献</h2>
              <div class="desc">从一个研究问题开始，回答将附上原文来源。<br>证据不足时，会明确告诉你。</div>
              <div class="question-starters">
                <button class="starter" data-question="这些论文分别研究了什么问题？">梳理研究问题 <span class="starter-arrow">${icon('arrow')}</span></button>
                <button class="starter" data-question="这些研究的方法有哪些局限？">寻找方法局限 <span class="starter-arrow">${icon('arrow')}</span></button>
              </div>
            </div>`}
        </div>
        <div id="chatCompose">
          <div class="composer">
            <textarea class="composer-input" id="chatInput" rows="2" data-conv-id="${esc(convId)}"
              aria-label="研究问题" placeholder="向文献提问，或继续追问…"></textarea>
            <div class="composer-bar">
              <div class="composer-opts">
                <label class="composer-model">
                  <span class="composer-label">模型</span>
                  <select class="select" id="chatModel" aria-label="选择模型"></select>
                </label>
                <span class="composer-note" id="chatEvidencePolicy">${S.convScope.raw?.mode === 'strict' ? '仅使用限定范围' : '综合全库知识与联网 · 标明来源'}</span>
              </div>
              <button class="composer-send" id="btnSend" title="发送（Ctrl + Enter）"
                aria-label="发送" ${S.sending ? 'disabled' : ''}>${icon('send')}</button>
            </div>
          </div>
          <div class="composer-hint">
            <details class="context-meter" id="chatContextMeter">
              <summary aria-label="上下文占用">
                <svg class="context-meter-ring" viewBox="0 0 16 16" aria-hidden="true">
                  <circle cx="8" cy="8" r="6" pathLength="100"></circle>
                  <circle class="context-meter-ring-fill" cx="8" cy="8" r="6" pathLength="100" stroke-dasharray="0 100"></circle>
                </svg>
                <span class="context-meter-value">—</span>
                <span class="context-meter-chip">输入占用</span>
              </summary>
              <div class="context-meter-panel">发送问题后显示本轮输入占用。</div>
            </details>
            <kbd>Ctrl + Enter</kbd>
          </div>
        </div>
      </div>`;

    const input = $('#chatInput');
    renderChatContextInput(d.context_input);
    $('#chatContextMeter').addEventListener('keydown', event => {
      if (event.key === 'Escape' && event.currentTarget.open) {
        event.preventDefault();
        event.currentTarget.open = false;
        $('summary', event.currentTarget).focus();
      }
    });
    input.value = getChatDraft(convId);
    input.oninput = () => setChatDraft(convId, input.value);
    LitUI.bind(box);
    await refreshChatRuns(convId);
    loadModels();

    $$('.starter', box).forEach(b => b.onclick = () => { setChatDraft(convId, b.dataset.question); input.value = b.dataset.question; input.focus(); });
    const send = () => askQuestion();
    $('#btnSend').onclick = send;
    input.onkeydown = e => {
      if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
        // macOS Chromium 组词期 Ctrl+Enter 携带真实 key 值，会误发未确认的拼音原文
        if (e.isComposing || e.keyCode === 229) return;
        e.preventDefault(); send();
      }
    };
    input.focus();

    refreshInspector();
  } catch (e) {
    if (S.activeView !== 'chat' || S.activeConv !== convId || S.chatLoadSeq !== loadSeq) return;
    box.innerHTML = `<div class="empty"><div class="title">加载失败</div><div class="desc">${esc(e.message)}</div></div>`;
  }
}

async function askQuestion() {
  const input = $('#chatInput');
  const q = (input?.value || '').trim();
  if (!q || !S.activeConv || S.sending || S.chatActiveRunning || S.modelSwitch || modelReadBlocksSend()) return;
  S.sending = true;
  const convId = S.activeConv;
  const sendButton = $('#btnSend');

  const stream = $('#chatStream');
  const empty = stream.querySelector('.empty');
  if (empty) empty.remove();

  // 乐观插入用户消息（保留节点引用：未提交失败时移除，避免气泡与恢复的输入框双份呈现）
  stream.insertAdjacentHTML('beforeend', renderMessage({ role: 'user', content: q }));
  const optimisticBubble = stream.lastElementChild;
  stream.insertAdjacentHTML('beforeend', `
    <div id="pending" style="margin-bottom:14px;display:flex;gap:10px">
      <div class="chat-avatar">AI</div>
      <div style="flex:1;min-width:0;max-width:88%">
        <div class="lui" style="padding:12px"><div class="skeleton" style="width:70%;margin-bottom:6px"></div>
        <div class="skeleton" style="width:45%"></div></div>
      </div>
    </div>`);
  input.value = '';
  clearChatDraft(convId);
  $('#btnSend').disabled = true;
  stream.scrollIntoView({ block: 'end', behavior: 'smooth' });

  let completed = false;
  let submitted = false;  // 拿到创建回执=请求已提交，失败走运行面板重试；未提交则恢复草稿
  try {
    const r = await startDurableChat(convId, { question: q, web_search: S.convScope?.raw?.mode !== 'strict' });
    submitted = true;
    completed = true;
    if (S.activeConv !== convId || S.activeView !== 'chat' || !stream.isConnected) return;
    S.messages.push(r.user, r.assistant);
    S.sources = r.sources || [];
    renderChatContextInput(r.context_input);
    $('#pending')?.remove();
    stream.insertAdjacentHTML('beforeend', renderMessage(r.assistant, true));
    if (r.insufficient_evidence) {
      stream.insertAdjacentHTML('beforeend', `<div class="lui-degraded">
        ⚠️ 本地知识库中没有找到足够的依据。可先在「知识库」里导入相关论文，
        或用 <code>litprism recommend</code> 从学术数据库检索并导入。</div>`);
    }
    if (r.auto_compact) {
      stream.insertAdjacentHTML('beforeend', `<div class="insp-note" style="margin:8px 0">
        已整理较早的对话，保留摘要以便继续研究。原始记录仍可追溯。</div>`);
    }
    LitUI.bind(stream);
    refreshInspector();
    loadSidebar();
  } catch (e) {
    // 请求未提交（无创建回执）：恢复草稿与输入框，避免问题文本丢失（审计 F2）。
    // 输入框已有新输入（POST 窗口期内用户继续打字）时以新输入为准，不回填旧 q；
    // 乐观气泡一并移除，防止同一问题出现两份。
    if (!submitted) {
      const inp = $('#chatInput');
      if (!inp || !inp.value) setChatDraft(convId, q);
      if (stream.isConnected && inp && !inp.value) inp.value = q;
      optimisticBubble?.remove();
    }
    if (!stream.isConnected) return;
    $('#pending')?.remove();
    stream.insertAdjacentHTML('beforeend', `
      <div class="lui-degraded">${e.cancelled ? '任务已取消' : '回答失败'}：${esc(e.message)}</div>`);
    toast(e.message, !e.cancelled);
    if (S.activeConv === convId && S.activeView === 'chat') await refreshChatRuns(convId);
  } finally {
    S.sending = false;
    sendButton.disabled = false;
    if ($('#btnSend')) $('#btnSend').disabled = !!S.modelSwitch || S.chatActiveRunning || modelReadBlocksSend();
    if (S.activeConv === convId && S.activeView === 'chat') await refreshChatRuns(convId);
    if (completed && !stream.isConnected && S.activeConv === convId && S.activeView === 'chat') await loadChat();
    if (stream.isConnected) $('#chatInput')?.focus();
  }
}

async function doCompact() {
  if (!S.activeConv) return;
  const btn = $('#btnCompact');
  const old = btn ? btn.textContent : '';
  if (btn) { btn.disabled = true; btn.textContent = '检查中…'; }
  try {
    // 先 dry-run：只报告会压哪一段，不写任何数据
    const dry = await api(`/api/compact/${encodeURIComponent(S.activeConv)}`, {
      method: 'POST', body: { dry_run: true },
    });
    if (!dry.ok) {
      toast(dry.reason || '没有可压缩的区间', true);
      return;
    }
    const okGo = confirm(
      `将把 ${dry.range} 折成摘要：\n` +
      `遮蔽 ${dry.shadowed_tokens} token，保留 ${dry.retained_tokens} token。\n\n` +
      `被折掉的消息不再进入上下文，但可随时按块还原。继续？`
    );
    if (!okGo) return;

    if (btn) btn.textContent = '压缩中…';
    const r = await api(`/api/compact/${encodeURIComponent(S.activeConv)}`, {
      method: 'POST', body: {},
    });
    if (!r.ok) {
      toast(r.reason || r.failure_code || '压缩失败', true);
      return;
    }
    toast(`已压缩，节省 ${r.ledger?.saved_per_turn ?? 0} token/轮`);
    await loadChat();
  } catch (e) {
    toast(e.message, true);
  } finally {
    if (btn) { btn.disabled = false; btn.textContent = old; }
  }
}

function unitDecisionLabel(unit) {
  const label = ({unreviewed:'未审核', confirm:'已确认入库', revise:'已修订入库', reject:'已拒绝', revoke:'已撤销'})[unit.decision] || '待核对';
  return unit.knowledge_id && ['confirm','revise'].includes(unit.decision) && !unit.knowledge_citable
    ? label+' · '+trustLabel(unit.knowledge_status) : label;
}

function linkCitations(html, sources) {
  if (!sources?.length) return html;
  const tpl = document.createElement('template');
  tpl.innerHTML = html;
  const walker = document.createTreeWalker(tpl.content, NodeFilter.SHOW_TEXT);
  const nodes = [];
  while (walker.nextNode()) nodes.push(walker.currentNode);
  for (const node of nodes) {
    if (node.parentElement?.closest('a,button,code,pre,textarea,svg,math')) continue;
    const text = node.data, parts = [];
    let start = 0;
    for (const m of text.matchAll(/\[(P\d+)(?:\s+p\.(\d+))?\]/g)) {
      const source = sources.find(s => s.tag === m[1] && (s.ref || s.chunk_id) && (!m[2] || String(s.page) === m[2]));
      if (!source) continue;
      const link = document.createElement('a');
      link.href = '#evidence-'+encodeURIComponent(source.ref || source.chunk_id);
      link.dataset.evidenceRef = source.ref || source.chunk_id;
      link.className = 'cite-chip';
      link.textContent = m[0];
      link.title = [source.title, source.page && '第 '+source.page+' 页'].filter(Boolean).join(' · ');
      parts.push(text.slice(start,m.index),link);
      start = m.index+m[0].length;
    }
    if (parts.length) node.replaceWith(...parts,text.slice(start));
  }
  return tpl.innerHTML;
}

function renderMessage(m, fresh = false) {
  const isUser = m.role === 'user';
  const isCheckpoint = m.kind === 'compact-checkpoint';
  let check = m.citation_check || {};
  if (typeof check === 'string') { try { check = JSON.parse(check); } catch { check = {}; } }

  // 组件段优先；没有 segments 时退回纯文本
  let body;
  if (!isUser && Array.isArray(m.segments) && m.segments.length) {
    body = LitUI.renderSegments(m.segments.filter(s => s.component?.type !== 'citation-list'));
  } else if (isCheckpoint) {
    body = `<div style="font-family:var(--mono);font-size:11.5px;color:var(--text-2);white-space:pre-wrap">${esc(short(m.content, 400))}</div>`;
  } else {
    body = LitUI.md(m.content || '');
    // V3 引用标记呈现层 chip 化（只包装已转义的 [Pn …] 字面文本，数据不变）
    if (!isUser) body = body.replace(/\[(P\d+)((?:[^\[\]<])*)\]/g,
      '<span class="cite-chip">[$1$2]</span>');
  }

  if (!isUser && check.passed !== false) body = linkCitations(body, m.source_links);
  const checkWarn = (!isUser && check && check.passed === false)
    ? `<div class="lui-degraded" style="margin-top:8px">
         ⚠️ 引用校验未通过${(check.issues || []).length ? '：' + esc(check.issues.join('；')) : ''}
       </div>` : '';
  const stateLabel = ({refused: '证据不足', invalid_citation: '来源校验未通过', needs_review: '证据归属待核对',
    human_confirm:'已人工整理为知识', human_reject:'已人工拒绝', human_revoke:'知识入库已撤销',
    human_partial:m.unit_review?.summary?.label || '知识整理记录可在右栏查看',
    error: '调用失败', budget_exceeded: '请求超出窗口'})[m.status];

  return `
    <div class="chat-turn ${isUser ? 'from-user' : 'from-assistant'}" data-message-status="${esc(m.status || 'answered')}" ${m.ref ? `data-message-ref="${esc(m.ref)}"` : ''}>
      <div class="chat-avatar">${isUser ? '我' : icon('prism')}</div>
      <div class="chat-message">
        ${isCheckpoint ? `<div class="badge accent" style="margin-bottom:6px">压缩检查点</div>` : ''}
        ${!isUser && stateLabel ? `<p class="source-intro" role="status">${esc(stateLabel)}</p>` : ''}
        ${!isUser && (m.guard_issues || []).length ? `<p class="source-intro">${m.guard_issues.map(esc).join('；')}</p>` : ''}
        ${!isUser && (m.audit_warnings || []).length ? `<details class="source-intro"><summary>辅助来源记录提示（${m.audit_warnings.length}）</summary><p>${m.audit_warnings.map(esc).join('；')}</p></details>` : ''}
        ${!isUser ? (m.unit_review?.gap_contexts || []).map(g => `<p class="source-intro gap-context">${g.historical_warning ? '原审核保留编号警告。' : ''}第 ${esc(g.ordinal)} 条中的 ${g.tags.map(t => '['+esc(t)+']').join(' ')} 只标明查阅范围，未找到支持该缺项的证据。</p>`).join('') : ''}
        ${!isUser && m.retrieval?.window_limited ? '<p class="source-intro">本轮仅查阅了部分材料，可缩小问题范围后继续提问。</p>' : ''}
        ${!isUser && m.reasoning ? `<details class="chat-reasoning"><summary>思考过程</summary><pre>${esc(m.reasoning)}</pre></details>` : ''}
        <div class="chat-bubble ${isUser ? 'user' : ''}">${body}</div>
        ${checkWarn}
        ${!isUser && m.qa_review_id ? `<p><a href="#chat-review-${esc(m.qa_review_id)}" data-chat-review="${esc(m.qa_review_id)}">${['needs_review', 'invalid_citation'].includes(m.status) ? '核对待审回复与原文' : '核对回复并整理为知识'}</a></p>` : ''}
        ${!isUser && (m.source_links || []).length ? `<div class="answer-sources" aria-label="回答来源">${m.status === 'invalid_citation' ? '待核对来源' : '来源'}：${m.source_links.map(s => `<a href="#evidence-${esc(s.ref)}" data-evidence-ref="${esc(s.ref)}">[${esc(s.tag || '')}] ${esc(s.title || '原文来源')}${s.page == null ? '' : ' · p.'+esc(s.page)}${s.citable === false ? ' · 依据失效（仅回溯）' : s.session_only ? ' · 搜索摘要（未审核）' : s.trust_level === 'historical' ? ' · 历史依据' : s.kind === 'knowledge' ? ' · 人工知识' : ''}</a>`).join(' ')}</div>` : ''}
        ${!isUser && (m.candidate_links || []).length ? `<details class="answer-sources"><summary>更多搜索结果（${m.candidate_links.length}）</summary>${m.candidate_links.map(s => `<p><a href="#evidence-${esc(s.ref)}" data-evidence-ref="${esc(s.ref)}">${esc(s.title)}</a></p>`).join('')}</details>` : ''}
        ${!isUser && m.source_warning ? `<p class="lui-degraded">取证提示：${esc(m.source_warning)}</p>` : ''}
        <div style="margin-top:4px;font-size:10.5px;color:var(--muted);text-align:${isUser ? 'right' : 'left'}">
          ${isUser ? '你' : '文献棱镜'}${m.model ? ' · ' + esc(m.model) : ''}${m.created_at ? ' · ' + esc(m.created_at.slice(0, 16).replace('T', ' ')) : ''}
        </div>
      </div>
    </div>`;
}

/* ==========================================================================
   交付物
   ========================================================================== */
let deliverablesRequest = 0;
const deliverableSaves = new Map();
function paintDeliverableSave(id) {
  const state = deliverableSaves.get(id);
  const item = S.deliverables.find(x => x.id === id);
  const select = $(`[data-dstat="${CSS.escape(id)}"]`);
  if (!item || !select) return;
  select.disabled = !!state?.pending;
  select.value = state?.pending ? state.target : item.status;
  select.setAttribute('aria-busy', String(!!state?.pending));
  const badge = $(`[data-dbadge="${CSS.escape(id)}"]`);
  badge.textContent = item.status_label;
  badge.className = 'badge '+(item.status === 'draft' ? 'neutral' : item.status === 'final' ? 'ok' : 'accent');
  const feedback = $(`[data-dfeedback="${CSS.escape(id)}"]`);
  feedback.textContent = state?.message || '';
  feedback.hidden = !state?.message;
  feedback.className = state?.error ? 'task-error' : 'source-intro';
  feedback.setAttribute('role', state?.error ? 'alert' : 'status');
  const retry = $(`[data-dretry="${CSS.escape(id)}"]`);
  retry.hidden = !state?.error || state?.pending;
  retry.disabled = !!state?.pending;
}
async function saveDeliverableStatus(id, target) {
  if (deliverableSaves.get(id)?.pending) return;
  ++deliverablesRequest;
  const state = {target, pending:true, message:'正在保存状态…', error:false};
  deliverableSaves.set(id, state);
  paintDeliverableSave(id);
  const accept = saved => {
    if (!['draft','final','exported'].includes(saved.status)) throw new Error('服务未返回有效状态');
    const current = S.deliverables.find(x => x.id === id);
    if (current) Object.assign(current, saved);
  };
  try {
    accept(await api('/api/deliverables/'+encodeURIComponent(id), {method:'PUT', body:{status:target}}));
    state.message = '状态已保存';
  } catch (error) {
    state.error = true;
    state.message = '保存未完成：'+error.message;
    try {
      const actual = await api('/api/deliverables/'+encodeURIComponent(id));
      accept(actual);
      if (actual.status === target) { state.error=false; state.message='已读取并确认当前状态'; }
    } catch (_) { state.message += '；未能读取当前状态，显示上次确认值。'; }
  } finally { ++deliverablesRequest; state.pending=false; paintDeliverableSave(id); }
}
async function loadDeliverables() {
  const request = ++deliverablesRequest, revision = S.viewRevision;
  const current = () => S.activeView === 'deliverables' && revision === S.viewRevision && request === deliverablesRequest;
  const d = await readPanel($('#delivList'), '/api/deliverables', loadDeliverables, current);
  if (!d || !current()) return false;
  S.deliverables = d.items || [];
  const box = $('#delivList');

  if (!S.deliverables.length) {
    // 没有交付物时「导出全部」点了只会得到空文件，禁用比让它报错好
    const exportAll = $('#btnExportAll');
    if (exportAll) exportAll.disabled = true;
    box.innerHTML = emptyState({
      icon: 'note',
      title: '还没有交付物',
      desc: '在论文页生成综述或对比、或运行 Skill 后，产出会出现在这里；导出时一并带出来源。',
    });
    return;
  }
  const exportAllBtn = $('#btnExportAll');
  if (exportAllBtn) exportAllBtn.disabled = false;

  box.innerHTML = S.deliverables.map(x => `
    <div class="list-item">
      <div class="list-main">
        <div class="list-title">${esc(x.title)}</div>
        <div class="list-sub">
          <span data-dbadge="${esc(x.id)}" class="badge ${x.status === 'draft' ? 'neutral' : x.status === 'final' ? 'ok' : 'accent'}">${esc(x.status_label)}</span>
          <span>${esc(x.type_label)}</span>
          <span>${x.word_count} 字</span>
          ${x.citation_count ? `<span>${x.citation_count} 条引用</span>` : ''}
          ${x.skill_id ? `<span class="mono">${esc(x.skill_id)}</span>` : ''}
        </div>
        <p data-dfeedback="${esc(x.id)}" hidden></p><button type="button" class="btn sm" data-dretry="${esc(x.id)}" hidden>重试保存</button>
      </div>
      <div class="row deliverable-actions">
        <select class="select" data-dstat="${esc(x.id)}"
          aria-label="${esc(x.title)}的状态"
          style="font-size:11.5px;padding:4px 7px;width:auto">
          ${['draft', 'final', 'exported'].map(s =>
            `<option value="${s}"${s === x.status ? ' selected' : ''}>${({ draft: '草稿', final: '定稿', exported: '已导出' })[s]}</option>`).join('')}
        </select>
        <button class="btn sm" data-dexport="${esc(x.id)}">导出</button>
        <button class="btn sm" data-deliv="${esc(x.id)}">查看</button>
        <button class="btn sm" data-dedit="${esc(x.id)}">编辑</button>
        <button class="btn sm" data-ddelete="${esc(x.id)}">删除</button>
      </div>
    </div>`).join('');

  $$('[data-deliv]', box).forEach(b => b.onclick = () => showDeliverable(b.dataset.deliv));
  $$('[data-dedit]', box).forEach(b => b.onclick = () => editDeliverable(b.dataset.dedit));
  $$('[data-ddelete]', box).forEach(b => b.onclick = async () => {
    if (!confirm('删除此研究产出？文献与原文不受影响。')) return;
    try { await api('/api/deliverables/'+b.dataset.ddelete, { method: 'DELETE' }); await loadDeliverables(); }
    catch (e) { toast(e.message, true); }
  });
  $$('[data-dstat]', box).forEach(s => s.onchange = () => saveDeliverableStatus(s.dataset.dstat, s.value));
  $$('[data-dretry]', box).forEach(b => b.onclick = () => saveDeliverableStatus(b.dataset.dretry, deliverableSaves.get(b.dataset.dretry).target));
  S.deliverables.forEach(x => paintDeliverableSave(x.id));
  $$('[data-dexport]', box).forEach(b => b.onclick = async () => {
    const item = S.deliverables.find(x => x.id === b.dataset.dexport);
    const name = item?.title || 'deliverable';
    try {
      await downloadApi(`/api/deliverables/${encodeURIComponent(b.dataset.dexport)}/download`, `${name}.md`);
      await loadDeliverables();
      toast('已生成带引用来源的下载文件');
    } catch (e) { toast(e.message, true); }
  });
}

async function showDeliverable(id) {
  try {
    const d = await api(`/api/deliverables/${encodeURIComponent(id)}`);
    const cites = (d.citations || []).map(c => `<p>${esc(c.paper_title || c.paper_id)} · ${c.page == null ? '无页码' : 'p.'+esc(c.page)}</p>`).join('');
    const comparison = d.type === 'comparison';
    const content = comparison ? LitUI.reportMarkdown(d.content) : LitUI.md(d.content || '');
    const dialog = workflowDialog(d.title, `<p class="source-intro">${esc(d.model || '模型未记录')} · ${esc(d.status_label)}</p><div class="reading-report">${content}</div><h3>引用来源</h3>${cites || '<p>无来源，禁止导出。</p>'}`, null);
    if (comparison) dialog.classList.add('comparison-preview');

  } catch (e) { toast(e.message, true); }
}

/* ==========================================================================
   Skill
   ========================================================================== */
async function loadSkills() {
  const d = await readPanel($('#skillCards'), '/api/skills', loadSkills, () => S.activeView === 'skills');
  if (!d) return false;
  S.skills = d.items || [];
  $('#skillDir').textContent = d.dir || '—';
  $('#skillCount').textContent = S.skills.length || '';

  const q = ($('#skillSearch').value || '').toLowerCase();
  const items = q
    ? S.skills.filter(k => (k.name || '').toLowerCase().includes(q) || (k.id || '').toLowerCase().includes(q) || (k.path || '').toLowerCase().includes(q))
    : S.skills;

  const box = $('#skillCards');
  if (!items.length) {
    box.innerHTML = emptyState({
      icon: 'skills',
      title: q ? '没有匹配的 Skill' : '尚未添加 Skill',
      desc: q ? '换个关键词试试。'
        : 'Skill 是声明式的提示词扩展，不含可执行代码；也可以直接在下方「Skill 目录」里建子目录。',
      action: q ? '' : emptyCta('new-skill', '新建 Skill'),
    });
    return;
  }

  box.innerHTML = items.map(k => {
    const v = k.validation || {};
    const issues = [...(v.errors || []), ...(v.warnings || [])];
    return `
      <div class="skill-card ${k.ok ? '' : 'failed'}">
        <div class="skill-avatar" style="background:${k.ok ? 'var(--accent)' : 'var(--danger)'}">
          ${esc((k.name || '?').slice(0, 1).toUpperCase())}
        </div>
        <div class="skill-main">
          <div class="skill-name">
            <span class="n">${esc(k.name || k.id)}</span>
            <span class="badge neutral">v${esc(k.version)}</span>
            <span class="badge ${k.ok ? 'ok' : 'danger'}">${esc(k.status)}</span>
            <span class="badge accent">本机</span>
          </div>
          ${k.description ? `<div class="skill-desc">${esc(k.description)}</div>` : ''}
          <button class="btn sm" data-run-skill="${esc(k.id)}" ${k.ok ? '' : 'disabled'}>运行技能</button>
          <div class="skill-path">📁 ${esc(k.path || '')}</div>
          ${issues.length ? `<div class="skill-issues">${issues.map(i =>
            `<div class="skill-issue ${i.startsWith('✗') ? 'err' : 'warn'}">${esc(i)}</div>`).join('')}</div>` : ''}
        </div>
      </div>`;
  }).join('');
  $$('[data-run-skill]', box).forEach(b => b.onclick = () => showSkillRun(S.skills.find(k => k.id === b.dataset.runSkill)));
}

function showNewSkill() {
  if ($('#newSkillCard')) return;
  const html = `
    <div class="card" id="newSkillCard" style="margin-bottom:12px;border-color:var(--accent)">
      <div class="card-body">
        <div style="font-size:13px;font-weight:600;margin-bottom:10px">新建 Skill</div>
        <div class="field"><label for="nsId">标识（id）</label>
          <input class="input" id="nsId" placeholder="小写字母、数字、连字符，如 literature-review">
          <div class="hint">同时也是目录名，创建后不可改。</div></div>
        <div class="field"><label for="nsName">显示名称</label>
          <input class="input" id="nsName" placeholder="如：文献综述草稿"></div>
        <div class="field"><label for="nsDesc">用途说明</label>
          <input class="input" id="nsDesc" placeholder="一句话说明它做什么"></div>
        <div class="row" style="gap:8px">
          <span class="muted" style="font-size:11.5px">会生成 skill.yaml / prompt.md / README.md 三个声明式文件。</span>
          <span style="flex:1"></span>
          <button class="btn sm" id="nsCancel">取消</button>
          <button class="btn sm primary" id="nsCreate">创建</button>
        </div>
      </div>
    </div>`;
  const box = $('#skillCards');
  box.insertAdjacentHTML('afterbegin', html);
  $('#nsCancel').onclick = () => $('#newSkillCard').remove();
  $('#nsCreate').onclick = async () => {
    const id = $('#nsId').value.trim();
    if (!id) { toast('请填写标识', true); return; }
    try {
      const r = await api('/api/skills/scaffold', {
        method: 'POST',
        body: { id, name: $('#nsName').value.trim() || id, description: $('#nsDesc').value.trim() },
      });
      toast(`已创建：${r.path}`);
      await loadSkills();
      await loadSidebar();
    } catch (e) { toast(e.message, true); }
  };
  $('#nsId').focus();
}

/* ==========================================================================
   核验与白名单
   ========================================================================== */
async function loadVerify() {
  await Promise.all([loadWhitelist()]);
}

async function loadWhitelist() {
  const d = await readPanel($('#wlList'), '/api/whitelist', loadWhitelist, () => S.activeView === 'verify');
  if (!d) return false;
  S.whitelist = d.items || [];
  $('#wlCount').textContent = S.whitelist.length;
  const box = $('#wlList');
  if (!S.whitelist.length) {
    box.innerHTML = emptyState({
      bare: true,
      icon: 'shield',
      title: '白名单为空',
      desc: '核验未通过的文献可人工确认放行，但必须填写确认依据，且会保留确认当时的自动判定。',
    });
    return;
  }
  box.innerHTML = S.whitelist.map(e => `
    <div class="list-item">
      <div class="list-main">
        <div class="list-title">${esc(e.title)}</div>
        <div class="list-sub">
          <span>确认时判定：${esc(e.level_at_confirm)}</span>
          ${e.doi ? `<span class="mono">${esc(e.doi)}</span>` : ''}
        </div>
        <div style="margin-top:5px;font-size:11.5px;color:var(--muted)">依据：${esc(e.reason)}</div>
      </div>
      <button class="btn sm danger" data-wl="${esc(e.id)}">移除</button>
    </div>`).join('');
  $$('[data-wl]', box).forEach(b => b.onclick = async () => {
    try {
      await api(`/api/whitelist/${encodeURIComponent(b.dataset.wl)}`, { method: 'DELETE' });
      toast('已移除');
      loadWhitelist();
    } catch (e) { toast(e.message, true); }
  });
}

let verifyRequest = 0;
function invalidateVerification() {
  verifyRequest++;
  const box = $('#verifyResult');
  if (box.hasChildNodes()) box.innerHTML = '<p role="status">标题已更改，请重新核验。</p>';
}

async function doVerify() {
  const request = ++verifyRequest;
  const input = $('#verifyInput');
  const q = input.value.trim();
  const current = () => request === verifyRequest && input.value.trim() === q && S.activeView === 'verify';
  const error = $('#verifyInputError');
  error.textContent = q ? '' : '请输入论文标题或 DOI。';
  input.toggleAttribute('aria-invalid', !q);
  if (!q) {
    $('#verifyResult').replaceChildren();
    input.setAttribute('aria-invalid', 'true');
    input.focus();
    return;
  }
  const box = $('#verifyResult');
  box.innerHTML = `<div class="card" style="margin-top:12px"><div class="card-body">
    <div class="skeleton" style="width:50%"></div></div></div>`;
  try {
    const r = await api('/api/verify', { method: 'POST', body: { title: q } });
    if (!current()) return;
    const citable = r.level === 'verified' || r.level === 'manual_confirmed';

    box.innerHTML = `<div class="card" style="margin-top:12px"><div class="card-body">
      <p>核验对象：<strong id="verifyTarget">${esc(q)}</strong></p>
      <div class="row" style="margin-bottom:10px">
        ${badgeOf(r.level)}
        <span style="font-size:12.5px">${esc(r.message || '')}</span>
      </div>
      <div class="metric"><span class="k">判定</span><span class="v">${esc(r.level)}</span></div>
      <div class="metric"><span class="k">置信度</span><span class="v">${(r.confidence ?? 0).toFixed(4)}</span></div>
      <div class="metric"><span class="k">响应数据源</span><span class="v">${esc((r.sources_ok || []).join('、') || '无')}</span></div>
      ${r.manual ? `<div class="metric"><span class="k">确认时自动判定</span><span class="v">${esc(r.original_level || '—')}</span></div>` : ''}
      ${(r.matches || []).length ? `
        <div style="margin-top:12px;font-size:11px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:.05em">候选匹配</div>
        ${r.matches.map(m => `<div style="margin-top:6px;font-size:12px">
          <span class="mono muted">[${esc(m.source)}]</span> ${m.similarity.toFixed(3)} · ${esc(m.title)}
        </div>`).join('')}` : ''}
    </div></div>

    ${!citable ? `
    <div class="card" style="margin-top:12px;border-color:var(--warn)">
      <div class="card-head"><span class="card-title">人工确认放行</span></div>
      <div class="card-body">
        <div style="font-size:12px;color:var(--muted);line-height:1.65;margin-bottom:10px">
          如果你确认这篇文献真实存在，可以人工放行。<strong>确认依据必填</strong>，
          且会保留确认当时的自动判定。
        </div>
        <label for="wlReason">人工确认依据</label>
        <textarea class="textarea" id="wlReason" rows="2" aria-describedby="wlReasonError"
          placeholder="例如：在 NeurIPS 2024 会议论文集里见过这篇，且作者组有相关前期工作"></textarea>
        <p class="field-error" id="wlReasonError" role="alert" hidden></p>
        <div class="row" style="margin-top:9px;gap:8px">
          <span class="muted" style="font-size:11.5px">放行后徽章显示为「🔵人工确认」，与「✅已核验」区分。</span>
          <span style="flex:1"></span>
          <button class="btn sm" id="btnWlConfirm">确认放行</button>
        </div>
      </div>
    </div>` : ''}
    `;

    const btn = $('#btnWlConfirm');
    if (btn) btn.onclick = async () => {
      if (!current() || !btn.isConnected || btn.disabled) return;
      const reason = $('#wlReason').value.trim();
      // 校验错误内联留存并回焦（WCAG 3.3.1），不能只靠 3.2s 即逝的 toast
      const err = $('#wlReasonError');
      if (reason.length < 4) {
        if (err) { err.textContent = '请填写确认依据（至少 4 个字）。'; err.hidden = false; }
        $('#wlReason')?.focus();
        return;
      }
      if (err) { err.hidden = true; }
      btn.disabled = true;
      let confirmed = false;
      try {
        await api('/api/whitelist', {
          method: 'POST',
          body: { title: q, level_at_confirm: r.level, reason },
        });
        confirmed = true;
        btn.textContent = '已确认放行';
        toast(`已确认「${q}」并加入白名单`);
        if (await loadWhitelist() === false) throw new Error('白名单列表读取失败');
        if (current()) await doVerify();
      } catch (e) {
        toast(confirmed ? `已确认「${q}」，但结果刷新失败：${e.message}` : `「${q}」的人工确认未完成：${e.message}`, true);
      } finally { if (btn.isConnected) btn.disabled = confirmed; }
    };
  } catch (e) {
    if (!current()) return;
    box.innerHTML = `<div class="card" style="margin-top:12px"><div class="card-body">
      <div class="badge danger">核验失败</div>
      <div style="margin-top:8px;font-size:12.5px">${esc(e.message)}</div></div></div>`;
  }
}

/* ==========================================================================
   设置弹窗
   ========================================================================== */
const SETTINGS_SECTIONS = [
  { key: 'general',   label: '通用设置',    ico: 'settings' },
  { key: 'model',     label: '模型',        ico: 'prism' },
  { key: 'sources',   label: '数据源',      ico: 'library' },
  { key: 'verify',    label: '核验与白名单', ico: 'shield' },
  { key: 'retrieval', label: '检索',        ico: 'search' },
  { key: 'export',    label: '导出',        ico: 'document' },
  { key: 'backup',    label: '备份与恢复',  ico: 'panel' },
  { key: 'about',     label: '关于',        ico: 'chat' },
];

S.providers = [];
S.presets = [];
S.protocols = [];
S.models = [];
S.activeModel = { provider_id: null, model: null };
S.secretsInfo = {};

function openSettings(key = 'general') {
  const modal = $('#settingsModal');
  if (!modal.open) modal.showModal();
  modal.classList.add('open');
  renderSettingsNav(key);
  renderSettingsPane(key);
}

function closeSettings() {
  $('#settingsModal').close();
  $('#settingsModal').classList.remove('open');
}

function renderSettingsNav(key = 'general') {
  $('#settingsNav').innerHTML = SETTINGS_SECTIONS.map((s, i) => `
    <button class="${s.key === key ? 'active' : ''}" data-set="${s.key}">
      <span class="set-ico">${icon(s.ico)}</span> ${s.label}
    </button>`).join('');
  $$('#settingsNav [data-set]').forEach(b => b.onclick = () => {
    $$('#settingsNav [data-set]').forEach(x => x.classList.toggle('active', x === b));
    renderSettingsPane(b.dataset.set);
  });
}

async function renderSettingsPane(key) {
  const box = $('#settingsPanes');
  if (!S.status) {
    try { S.status = await api('/api/status'); } catch { S.status = {}; }
  }
  const c = S.status.config || {};
  if (key === 'backup') {
    await renderBackupSettings(box);
    return;
  }

  if (key === 'model') {
    box.innerHTML = `<div id="pvArea">
      <div class="skeleton" style="width:40%;margin-bottom:12px"></div>
      <div class="skeleton" style="width:80%"></div></div>`;
    await loadProviders();
    return;
  }

  const EDITABLE = ['sources', 'verify', 'retrieval', 'export'];
  box.innerHTML = `
    <div class="card" id="set-pane-${key}"><div class="card-body">${settingsBody(key, c)}</div></div>
    ${EDITABLE.includes(key) ? `<div class="row settings-save-actions">
      <span class="muted" style="font-size:11.5px">改动会写入配置文件；部分项需重启应用才完全生效。</span>
      <span style="flex:1"></span>
      <button class="btn sm primary" id="btnSaveCfg">保存</button>
    </div><p class="field-error" id="settingsSaveError" role="alert"></p>
    <p class="settings-save-status" id="settingsSaveStatus" role="status"></p>` : ''}`;
  const saveBtn = $('#btnSaveCfg');
  if (saveBtn) saveBtn.onclick = () => saveSettingsPane(key);

  if (key === 'general') {
    $$('[data-theme-id]').forEach(card => {
      card.onclick = () => setTheme(card.dataset.themeId);
    });
  }
  if (key === 'verify') {
    const b = $('#setGoWhitelist');
    if (b) b.onclick = () => { closeSettings(); openView('verify'); };
  }
}

function row(name, desc, control) {
  const template = document.createElement('template');
  template.innerHTML = control;
  const fields = [...template.content.querySelectorAll('input, select, textarea')];
  const key = fields[0]?.id || fields[0]?.dataset.cfg;
  const labelId = key ? `setting-${key.replace(/[^a-zA-Z0-9_-]/g, '-')}-label` : '';
  const descId = labelId + '-description';
  fields.forEach((field, index) => {
    field.id ||= `${labelId}-input-${index}`;
    if (!field.hasAttribute('aria-label')) field.setAttribute('aria-labelledby', labelId);
    field.setAttribute('aria-describedby', descId);
  });
  return `<div class="setting-row">
    <div class="setting-label">${fields.length ? `<label class="name" id="${labelId}" for="${fields[0].id}">${name}</label>` : `<div class="name">${name}</div>`}<div class="desc"${fields.length ? ` id="${descId}"` : ''}>${desc}</div></div>
    <div class="setting-control">${template.innerHTML}</div>
  </div>`;
}

function settingsBody(key, c) {
  const llm = S.status?.llm || {};
  switch (key) {
    case 'general':
      return row('数据目录', '知识库、缓存、导出笔记的存放位置。迁移时请先备份。',
          `<div class="mono" style="font-size:11.5px;word-break:break-all">${esc(c.app?.data_dir || '—')}</div>`) +
        row('主题', '四套外观。切换后立即生效，下次启动沿用。',
          `<div class="theme-grid">${THEMES.map(t => `
            <button class="theme-card${t.id === S.theme ? ' active' : ''}" data-theme-id="${t.id}" type="button" aria-pressed="${t.id === S.theme}">
              <span class="theme-swatch" aria-hidden="true">${t.swatch.map(c => `<i style="background:${c}"></i>`).join('')}</span>
              <span class="theme-name">${esc(t.label)}</span>
              <span class="theme-desc">${esc(t.desc)}</span>
            </button>`).join('')}</div>`) +
        row('语言', '界面语言（一期仅简体中文）。', `<input class="input" id="setLanguage" value="简体中文" disabled>`) +
        row('面板布局', '右侧检视面板的显示状态会被记住。',
          `<button class="btn sm" id="btnResetLayout">重置布局</button>`);

    case 'sources': {
      const items = Object.entries(c.sources || {});
      if (!items.length) return '<div class="muted">无数据源配置</div>';
      return items.map(([k, v]) => {
        const label = { crossref: 'Crossref', openalex: 'OpenAlex', arxiv: 'arXiv',
                        semantic_scholar: 'Semantic Scholar', unpaywall: 'Unpaywall' }[k] || k;
        const on = !!v?.enabled;
        return row(
          `${label}`,
          k === 'semantic_scholar' || k === 'unpaywall'
            ? '需要 API Key 或为可选增强源。'
            : '免费开放，建议保持启用。',
          `<div style="display:flex;flex-direction:column;gap:6px">
             <label class="row" style="gap:6px;cursor:pointer">
               <input type="checkbox" data-cfg="sources.${k}.enabled" data-type="bool" aria-label="${label}：启用"${on ? ' checked' : ''}>
               <span style="font-size:12.5px">启用</span>
             </label>
             ${v && 'mailto' in v ? `<input class="input" data-cfg="sources.${k}.mailto" aria-label="${label} 联系邮箱"
               placeholder="联系邮箱（部分源要求）" value="${esc(v.mailto || '')}"
               style="font-size:11.5px;padding:4px 8px">` : ''}
           </div>`);
      }).join('');
    }

    case 'verify':
      return row('已核验阈值', '标题相似度达到该值，且有多源佐证时判定为「已核验」。',
          `<input class="input" type="number" step="0.01" min="0" max="1"
            data-cfg="verification.verified_threshold" data-type="number"
            value="${c.verification?.verified_threshold ?? 0.92}">`) +
        row('疑似阈值', '低于该值视为未匹配；介于两阈值之间为「疑似匹配」，需人工确认。',
          `<input class="input" type="number" step="0.01" min="0" max="1"
            data-cfg="verification.likely_threshold" data-type="number"
            value="${c.verification?.likely_threshold ?? 0.82}">`) +
        row('要求年份匹配', '开启后，年份差异较大的候选会被降级。',
          `<label class="row" style="gap:6px;cursor:pointer">
            <input type="checkbox" data-cfg="verification.require_year_match" data-type="bool"
              ${c.verification?.require_year_match ? 'checked' : ''}>
            <span style="font-size:12.5px">开启</span>
          </label>`) +
        row('人工确认白名单', '自动核验未通过但经人工确认放行的文献。徽章显示为「🔵人工确认」。',
          `<button class="btn sm" id="setGoWhitelist">查看（${S.whitelist.length} 条）</button>`) +
        row('判定等级', '五态：已核验 / 人工确认 / 疑似 / 未核到 / 无法判定。只有前两者可引用。',
          `<div class="row wrap" style="gap:4px">${badgeOf('verified')}${badgeOf('manual_confirmed')}${badgeOf('likely')}${badgeOf('not_found')}${badgeOf('unchecked')}</div>`);

    case 'retrieval':
      return row('分块大小', '每个检索单元的字数。块过大会稀释相似度，过小会切断上下文。',
          `<input class="input" type="number" min="200" max="4000"
            data-cfg="retrieval.chunk_size" data-type="number"
            value="${c.retrieval?.chunk_size ?? 900}">`) +
        row('分块重叠', '相邻块的重叠字数，避免关键句被切断。',
          `<input class="input" type="number" min="0" max="1000"
            data-cfg="retrieval.chunk_overlap" data-type="number"
            value="${c.retrieval?.chunk_overlap ?? 150}">`) +
        row('返回片段数', '每次检索返回的片段数。受上下文预算约束，实际会动态调整。',
          `<input class="input" type="number" min="1" max="50"
            data-cfg="retrieval.top_k" data-type="number"
            value="${c.retrieval?.top_k ?? 8}">`) +
        row('最低相关度', '低于该分数的片段会被丢弃。0 表示不过滤。',
          `<input class="input" type="number" step="0.01" min="0" max="1"
            data-cfg="retrieval.min_score" data-type="number"
            value="${c.retrieval?.min_score ?? 0}">`) +
        row('启用扫描件转写', '需要支持图像输入的多模态模型。一期暂缓，开启后不生效。',
          `<span class="badge neutral">暂缓</span>`);

    case 'export':
      return row('默认格式', '导出笔记与交付物的默认格式。',
          `<select class="select" data-cfg="export.formats.0">
            <option value="markdown"${(c.export?.formats || ['markdown'])[0] === 'markdown' ? ' selected' : ''}>Markdown</option>
            <option value="json"${(c.export?.formats || [])[0] === 'json' ? ' selected' : ''}>JSON</option>
          </select>`) +
        row('笔记目录', '导出文件的落盘位置（相对数据目录）。',
          `<input class="input" data-cfg="export.notes_dir"
            value="${esc(c.export?.notes_dir || './notes')}">`);

    case 'about':
      return row('版本', '应用与数据库 schema 版本。',
          `<div class="mono" style="font-size:12px">v${esc(displayedVersion())} · schema v${S.status?.schema_version ?? '—'}</div>`) +
        row('上下文窗口', '当前生效模型的窗口。决定长论文能否「全文驻留」—— 只有驻留时，多次调用才能共享缓存前缀。',
          `<div class="row" style="gap:6px">
            <span class="mono" style="font-size:12px">${fmtNum(S.status?.window?.window)} token</span>
            <span class="badge ${S.status?.window?.source === 'model' ? 'ok' : 'neutral'}">
              ${S.status?.window?.source === 'model' ? '来自模型' : '全局配置'}
            </span>
          </div>`) +
        row('生效输出预算', '模型能力与任务预算分开；K=1000，M=1000000。推理也占用输出预算。',
          `<span>${S.status?.window?.output_mode === 'automatic' ? `自动分配 · 模型最大输出 ${fmtNum(S.status.window.max_output_tokens)} token` : '尚未配置模型最大输出能力；使用旧版兼容路径，请在模型目录补齐能力。'}</span>`) +
        row('知识库', '当前库内数据量。',
          `<div class="mono" style="font-size:11.5px">
            ${S.status?.stats?.papers ?? 0} 篇论文 · ${fmtNum(S.status?.stats?.chunks)} 块
          </div>`) +
        row('当前模型', '对话使用的模型。可在「模型」页切换。',
          `<div class="mono" style="font-size:11.5px">${esc(llm.provider || '—')} / ${esc(llm.model || '—')}</div>`) +
        row('MCP 服务', '独立 stdio Server，需由 MCP 客户端启动；桌面不自动拉起。',
          `<div class="row" style="gap:6px">
            <span class="badge ${c.mcp?.readonly ? 'ok' : 'warn'}">${c.mcp?.readonly ? '只读' : '读写'}</span>
            <span class="badge neutral">${c.mcp?.enabled ? '已配置 · 需独立启动' : '未启用'}</span>
          </div>`) +
        row('系统提示词', '学术规范与防幻觉约束为框架内置，不在此处暴露 —— 防止无意改坏可信度地基。',
          `<span class="badge neutral">不可更改</span>`);
  }
  return '';
}

/* 收集 pane 里所有 [data-cfg] 控件的值，拼成嵌套 patch */
function collectPatch(pane) {
  const patch = {};
  pane.querySelectorAll('[data-cfg]').forEach(el => {
    const path = el.dataset.cfg.split('.');
    let v;
    if (el.dataset.type === 'bool' || el.type === 'checkbox') v = el.checked;
    else if (el.dataset.type === 'number' || el.type === 'number') v = Number(el.value);
    else v = el.value;

    let node = patch;
    for (let i = 0; i < path.length - 1; i++) {
      const k = path[i];
      const isIdx = /^\d+$/.test(k);
      if (isIdx) {
        node[k] = node[k] || [];
      } else {
        node[k] = node[k] || {};
      }
      node = node[k];
    }
    node[path[path.length - 1]] = v;
  });
  return patch;
}

async function saveSettingsPane(key) {
  const pane = $(`#set-pane-${key}`);
  if (!pane) return;
  const button = $('#btnSaveCfg');
  const error = $('#settingsSaveError');
  const status = $('#settingsSaveStatus');
  if (button.disabled) return;
  error.textContent = '';
  status.textContent = '';
  pane.querySelectorAll('[aria-invalid]').forEach(field => {
    field.removeAttribute('aria-invalid');
    field.setAttribute('aria-describedby', field.getAttribute('aria-describedby').replace(' settingsSaveError', ''));
  });
  button.disabled = true;
  const patch = collectPatch(pane);
  try {
    const r = await api('/api/config', { method: 'PATCH', body: patch });
    S.status = { ...(S.status || {}), config: r.config };
    status.textContent = ['已保存', ...(r.warnings || [])].join('；');
    if (key === 'sources') loadSidebar();
  } catch (e) {
    error.textContent = e.message;
    const invalid = [...pane.querySelectorAll('[data-cfg]')].filter(field => !field.checkValidity());
    invalid.forEach(field => {
      field.setAttribute('aria-invalid', 'true');
      field.setAttribute('aria-describedby', field.getAttribute('aria-describedby') + ' settingsSaveError');
    });
    if (invalid.length) invalid[0].focus();
    error.scrollIntoView({ block: 'nearest' });
  } finally {
    button.disabled = false;
  }
}

/* ==========================================================================
   模型提供商
   ========================================================================== */
async function loadProviders() {
  const area=$('#pvArea');
  if (area && S.providersLoaded && area.dataset.readLoaded !== 'true') {renderProviders();area.dataset.readLoaded='true';}
  const controls=area ? $$('button, input, textarea, select',area) : [];
  const disabled=controls.map(control=>control.disabled);
  controls.forEach(control=>{control.disabled=true;});
  let d;
  try {d=await readPanel(area, '/api/providers', loadProviders);}
  finally {controls.forEach((control,i)=>{control.disabled=disabled[i];});}
  if (!d) return false;
  S.providers = d.items || [];
  S.presets = d.presets || [];
  S.protocols = d.protocols || [];
  S.activeModel = d.active || { provider_id: null, model: null };
  S.secretsInfo = d.secrets || {};
  S.providersLoaded = true;
  renderProviders();
}

function renderProviders() {
  const area = $('#pvArea');
  if (!area) return;

  const activePid = S.activeModel.provider_id;
  const cards = S.providers.map(p => {
    const keyBroken = p.api_key_mask === '无法解密';
    const dotCls = keyBroken ? 'failed' : p.status === 'ok' ? 'ok' : p.status === 'failed' ? 'failed' : 'unconfigured';
    const dotTitle = keyBroken ? '密钥无法解密，请重新输入并保存' : p.status_label;
    const enabled = (p.models || []).filter(m => m.enabled).length;
    const isActive = p.id === activePid;
    return `
      <div class="pv-card" data-pv="${esc(p.id)}">
        <div class="pv-head" data-pv-toggle="${esc(p.id)}">
          <span class="pv-name">${esc(p.name)}</span>
          <span class="pv-tag">${esc(p.is_custom ? '自定义' : '预设')}</span>
          <span class="pv-dot ${dotCls}" title="${esc(dotTitle)}"></span>
          ${keyBroken ? '<span class="badge danger">密钥无法解密</span>' : ''}
          ${isActive ? '<span class="badge accent">当前使用</span>' : ''}
          <span style="flex:1"></span>
          <span class="muted" style="font-size:11px">${enabled}/${(p.models || []).length} 模型</span>
          <div class="pv-actions">
            <button class="btn sm" data-pv-edit="${esc(p.id)}">编辑</button>
            <button class="btn sm danger" data-pv-del="${esc(p.id)}">删除</button>
          </div>
        </div>
        <div class="pv-body">${providerEditor(p)}</div>
      </div>`;
  }).join('');

  area.innerHTML = `
    <div class="row provider-heading" style="margin-bottom:12px">
      <div>
        <div style="font-size:13px;font-weight:600">模型提供商</div>
        <div class="muted" style="font-size:11.5px;margin-top:2px">
          API Key 加密存储（${esc(S.secretsInfo.backend || '—')}），不写入配置文件。
        </div>
      </div>
      <span style="flex:1"></span>
      <button class="btn sm primary" id="btnAddProvider">＋ 添加提供商</button>
    </div>
    <div id="pvList">${cards || emptyState({ icon: 'settings', title: '尚未配置模型提供商',
      desc: '添加一个后，可从提供商拉取模型列表，并选择哪些暴露到对话。' })}</div>
    ${S.secretsInfo.backend === 'weak'
      ? `<div class="pv-note" style="border-color:var(--warn);color:var(--warn)">${esc(S.secretsInfo.note)}</div>`
      : `<div class="pv-note">${esc(S.secretsInfo.note || '')}</div>`}
  `;

  $$('#pvList [data-pv-toggle]').forEach(h => h.onclick = e => {
    if (e.target.closest('[data-pv-edit],[data-pv-del]')) return;
    h.closest('.pv-card').classList.toggle('expanded');
  });
  $$('#pvList [data-pv-edit]').forEach(b => b.onclick = e => {
    e.stopPropagation();
    b.closest('.pv-card').classList.add('expanded');
  });
  $$('#pvList [data-pv-del]').forEach(b => b.onclick = async e => {
    e.stopPropagation();
    if (!confirm('删除该提供商？已保存的 API Key 会一并清除。')) return;
    try {
      await api(`/api/providers/${encodeURIComponent(b.dataset.pvDel)}`, { method: 'DELETE' });
      toast('已删除');
      await loadProviders();
      await loadModels();
    } catch (err) { toast(err.message, true); }
  });
  const addBtn = $('#btnAddProvider');
  if (addBtn) addBtn.onclick = showAddProvider;
  bindProviderEditors();
}

function modelCapacityData(m) {
  const api = m.api_limits || {}, defaults = m.defaults || {};
  const source = key => api[key] ? 'API' : defaults[key] ? '用户确认' : m[key] ? '已有数据' : 'API 未提供';
  const value = key => api[key] ?? defaults[key] ?? m[key];
  return `<div class="pm-limits">
    <div><span>上下文窗口</span><strong data-model-window>${value('window_tokens') ? fmtNum(value('window_tokens')) + ' token' : '未知'}</strong><small>${source('window_tokens')}</small></div>
    <div><span>模型最大输出</span><strong data-model-max-output>${value('max_output_tokens') ? fmtNum(value('max_output_tokens')) + ' token' : '未知'}</strong><small>${source('max_output_tokens')}</small></div>
  </div><p class="pm-limit-note">每次输出按模型能力自动分配，推理计入输出额度。${api.checked_at ? 'API 数据更新于 ' + esc(api.checked_at) : ''}</p>`;
}

function providerFeedbackMarkup(id) {
  return `<p class="field-error" id="provider-${esc(id)}-error" data-pv-error role="alert"></p><p class="settings-save-status" data-pv-status role="status"></p>`;
}

function providerMessage(root, message = '', isError = false, field = null) {
  if (!root?.isConnected) return;
  const error = $('[data-pv-error]', root), status = $('[data-pv-status]', root);
  error.textContent = isError ? message : '';
  status.textContent = isError ? '' : message;
  $$('[aria-invalid]', root).forEach(input => {
    input.removeAttribute('aria-invalid');
    input.setAttribute('aria-describedby', (input.getAttribute('aria-describedby') || '').split(' ').filter(id => id && id !== error.id).join(' '));
  });
  if (isError && field) {
    field.setAttribute('aria-invalid', 'true');
    field.setAttribute('aria-describedby', [field.getAttribute('aria-describedby'), error.id].filter(Boolean).join(' '));
    field.focus();
  }
  if (message) (isError ? error : status).scrollIntoView({ block: 'nearest' });
}

function validProviderInputs(root) {
  const name = $('[data-pv-name], #addPvName', root);
  const url = $('[data-pv-url], #addPvUrl', root);
  if (!name.value.trim()) { providerMessage(root, '显示名称不能为空。', true, name); return false; }
  try {
    if (!['http:', 'https:'].includes(new URL(url.value).protocol)) throw new Error();
  } catch {
    providerMessage(root, 'API 地址需为完整的 http:// 或 https:// 地址。', true, url);
    return false;
  }
  return true;
}

async function providerAction(root, operation) {
  if (root.dataset.busy) return;
  root.dataset.busy = 'true';
  const buttons = $$('[data-pv-save], [data-pv-test], [data-pv-fetch], #addPvOk', root);
  const states = buttons.map(b => b.disabled);
  buttons.forEach(b => { b.disabled = true; });
  providerMessage(root);
  try { await operation(); }
  catch (error) { providerMessage(root, error.message, true); }
  finally { delete root.dataset.busy; buttons.forEach((b, i) => { b.disabled = states[i]; }); }
}

function providerEditor(p) {
  const keyBroken = p.api_key_mask === '无法解密';
  const modelRows = (p.models || []).map(m => `
    <div class="pm-row">
      <input class="input" data-pm-id aria-label="模型 ID" placeholder="模型 ID，如 gpt-4o" value="${esc(m.model_id)}">
      <input class="input" data-pm-name aria-label="模型显示名称" placeholder="显示名称" value="${esc(m.display_name)}">
      <button class="icon-btn ${m.enabled ? 'on' : ''}" data-pm-toggle
        title="${m.enabled ? '已暴露给对话' : '未暴露给对话'}">${m.enabled ? '◉' : '○'}</button>
      <button class="icon-btn" data-pm-del title="删除">🗑</button>
      ${modelCapacityData(m)}
    </div>`).join('');

  return `
    <div class="field" style="margin-top:10px">
      <label for="pv-${esc(p.id)}-key">API 密钥</label>
      <input class="input" type="password" data-pv-key id="pv-${esc(p.id)}-key" aria-describedby="pv-${esc(p.id)}-key-hint"
        placeholder="${keyBroken ? '密钥无法解密，请输入新的 API Key' : p.has_key ? `已配置（${esc(p.api_key_mask)}），输入新值可替换` : '输入 API Key'}">
      <div class="hint" id="pv-${esc(p.id)}-key-hint"${keyBroken ? ' style="color:var(--danger)"' : ''}>${keyBroken
        ? '当前保存的密钥无法在此环境解密，请输入新值并保存覆盖。'
        : '留空表示不修改。Key 加密后存入本地密钥库，不写入 config.yaml。'}</div>
    </div>
    <div class="field">
      <label for="pv-${esc(p.id)}-name">显示名称</label>
      <input class="input" data-pv-name id="pv-${esc(p.id)}-name" value="${esc(p.name)}" required>
    </div>
    <div class="field">
      <label for="pv-${esc(p.id)}-url">API 地址</label>
      <input class="input" data-pv-url id="pv-${esc(p.id)}-url" value="${esc(p.base_url)}" type="url" required>
    </div>
    <div class="field">
      <label for="pv-${esc(p.id)}-protocol">API 协议</label>
      <select class="select" data-pv-protocol id="pv-${esc(p.id)}-protocol">
        ${S.protocols.map(x => `<option value="${esc(x.key)}"${x.key === p.protocol ? ' selected' : ''}>${esc(x.label)}</option>`).join('')}
      </select>
    </div>

    <div class="pm-head">
      模型目录
      <span class="spacer"></span>
      <button data-pv-reset>恢复默认模型</button>
      <button data-pv-fetch>获取可用模型</button>
    </div>
    <div class="hint" style="margin:-4px 0 8px;font-size:11px">
      ◉ 表示该模型会出现在对话的模型选择器里，点击圆圈切换。
    </div>
    <div data-pv-models>${modelRows || `<div class="pm-empty">尚未配置模型。可从提供商拉取，或手动添加。${emptyCta('fetch-models', '获取可用模型', { primary: false })}</div>`}</div>
    <div class="row" style="margin-top:10px;gap:8px">
      <button class="btn sm" data-pv-addmodel>＋ 添加一行</button>
      <span style="flex:1"></span>
      <button class="btn sm" data-pv-test>测试连接</button>
      <button class="btn sm primary" data-pv-save>保存</button>
    </div>
    ${providerFeedbackMarkup(p.id)}
    ${p.status_note ? `<div class="pv-note">${esc(p.status_note)}</div>` : ''}
  `;
}

function bindProviderEditors() {
  $$('#pvList .pv-card').forEach(card => {
    const pid = card.dataset.pv;
    const q = sel => card.querySelector(sel);

    const bindRows = () => {
      card.querySelectorAll('[data-pm-toggle]').forEach(b => b.onclick = () => {
        b.classList.toggle('on');
        const on = b.classList.contains('on');
        b.textContent = on ? '◉' : '○';
        b.title = on ? '已暴露给对话' : '未暴露给对话';
      });
      card.querySelectorAll('[data-pm-del]').forEach(b => b.onclick = () => {
        b.closest('[data-pm-row]')?.remove();
        b.closest('.pm-row')?.remove();
      });
    };
    bindRows();

    q('[data-pv-addmodel]')?.addEventListener('click', () => {
      const box = q('[data-pv-models]');
      box.querySelector('.pm-empty')?.remove();
      const div = document.createElement('div');
      div.className = 'pm-row';
      div.innerHTML = `
        <input class="input" data-pm-id aria-label="模型 ID" placeholder="模型 ID">
        <input class="input" data-pm-name aria-label="模型显示名称" placeholder="显示名称">
        <button class="icon-btn on" data-pm-toggle title="已暴露给对话">◉</button>
        <button class="icon-btn" data-pm-del title="删除">🗑</button>
        ${modelCapacityData({})}`;
      box.appendChild(div);
      bindRows();
    });

    q('[data-pv-fetch]')?.addEventListener('click', async () => {
      const btn = q('[data-pv-fetch]');
      const old = btn.textContent;
      btn.disabled = true;
      btn.textContent = '拉取中…';
      try {
        const r = await api(`/api/providers/${encodeURIComponent(pid)}/fetch-models`, { method: 'POST' });
        await loadProviders();
        const refreshedCard = document.querySelector(`[data-pv="${CSS.escape(pid)}"]`);
        refreshedCard.classList.add('expanded');
        showCandidates(refreshedCard, pid, r.items || []);
      } catch (e) {
        providerMessage(card, e.message, true);
      } finally {
        btn.disabled = false;
        btn.textContent = old;
      }
    });

    q('[data-pv-join]')?.addEventListener('click', async () => {
      const picked = [...card.querySelectorAll('[data-cand]:checked')]
        .map(cb => ({ model_id: cb.value, display_name: cb.dataset.name || cb.value }));
      if (!picked.length) { toast('请先勾选要加入的模型', true); return; }
      await joinModels(card, pid, picked);
    });
    q('[data-pv-joinall]')?.addEventListener('click', async () => {
      const picked = [...card.querySelectorAll('[data-cand]')]
        .map(cb => ({ model_id: cb.value, display_name: cb.dataset.name || cb.value }));
      if (!picked.length) { toast('没有可加入的模型', true); return; }
      await joinModels(card, pid, picked);
    });

    q('[data-pv-reset]')?.addEventListener('click', () => {
      const box = q('[data-pv-models]');
      box.innerHTML = '<div class="pm-empty">已清空，可重新添加或拉取</div>';
    });

    q('[data-pv-test]')?.addEventListener('click', () => providerAction(card, async () => {
        const r = await api(`/api/providers/${encodeURIComponent(pid)}/test`, { method: 'POST' });
        providerMessage(card, r.ok ? `连接正常：${r.message}` : `连接失败：${r.message}`, !r.ok);
    }));

    q('[data-pv-save]')?.addEventListener('click', async () => {
      if (!validProviderInputs(card)) return;
      const models = [...card.querySelectorAll('.pm-row')].map(row => ({
        model_id: row.querySelector('[data-pm-id]').value.trim(),
        display_name: row.querySelector('[data-pm-name]').value.trim(),
        enabled: row.querySelector('[data-pm-toggle]').classList.contains('on'),
      })).filter(m => m.model_id);

      await providerAction(card, async () => {
        let settingsSaved = false;
        try {
          await api(`/api/providers/${encodeURIComponent(pid)}`, {
            method: 'PUT',
            body: {
              name: q('[data-pv-name]').value,
              base_url: q('[data-pv-url]').value,
              protocol: q('[data-pv-protocol]').value,
              api_key: q('[data-pv-key]').value || null,
            },
          });
          settingsSaved = true;
          await api(`/api/providers/${encodeURIComponent(pid)}/models`, {
            method: 'PUT', body: { models },
          });
          await loadProviders();
          const updated = document.querySelector(`[data-pv="${CSS.escape(pid)}"]`);
          updated?.classList.add('expanded');
          providerMessage(updated, '已保存');
          await loadModels();
          S.status = await api('/api/status');
        } catch (error) {
          throw new Error((settingsSaved ? '提供商设置已保存，后续步骤未完成：' : '') + error.message);
        }
      });
    });
  });
}

/* 拉取到的可用模型 → 勾选加入目录（增量，不冲掉已调好的条目） */
function showCandidates(card, pid, items) {
  const existing = new Set(
    (S.providers.find(p => p.id === pid)?.models || []).map(m => m.model_id)
  );
  if (!items.length) {
    providerMessage(card, '该提供商未返回任何模型，可手动添加', true);
    return;
  }
  const dupes = items.filter(i => existing.has(i.model_id)).length;
  const fresh = items.filter(i => !existing.has(i.model_id));

  let box = card.querySelector('[data-pv-candidates]');
  if (!box) {
    box = document.createElement('div');
    box.setAttribute('data-pv-candidates', '');
    card.querySelector('.pv-body').appendChild(box);
  }
  box.style.display = '';
  box.innerHTML = `
    <div class="pm-head">
      可用模型（${items.length} 个${dupes ? `，${dupes} 个已在目录` : ''}）
      <span class="spacer"></span>
      <button data-pv-join>加入所选</button>
      ${fresh.length ? '<button data-pv-joinall>全部加入</button>' : ''}
      <button data-pv-closecand>收起</button>
    </div>
    <div style="max-height:190px;overflow-y:auto;border:1px solid var(--border);border-radius:6px">
      ${items.map(m => {
        const inDir = existing.has(m.model_id);
        return `<label style="display:flex;gap:8px;align-items:center;padding:6px 10px;
                       border-bottom:1px solid var(--border);font-size:12px;cursor:pointer">
          <input type="checkbox" data-cand="${esc(m.model_id)}" data-name="${esc(m.display_name)}"
                 ${inDir ? 'disabled' : 'checked'}>
          <span style="flex:1;min-width:0">
            ${esc(m.display_name || m.model_id)}
            ${m.model_id !== (m.display_name || '') ? `<span class="mono muted">· ${esc(m.model_id)}</span>` : ''}
          </span>
          ${inDir ? '<span class="badge ok">已在目录</span>' : ''}
        </label>`;
      }).join('')}
    </div>`;

  box.querySelector('[data-pv-closecand]').onclick = () => { box.style.display = 'none'; };
  box.querySelector('[data-pv-join]').onclick = async () => {
    const picked = [...box.querySelectorAll('[data-cand]:checked')]
      .map(cb => ({ model_id: cb.value, display_name: cb.dataset.name || cb.value }));
    if (!picked.length) { toast('请先勾选要加入的模型', true); return; }
    await joinModels(card, pid, picked);
  };
  const allBtn = box.querySelector('[data-pv-joinall]');
  if (allBtn) allBtn.onclick = async () => {
    const picked = [...box.querySelectorAll('[data-cand]')]
      .map(cb => ({ model_id: cb.value, display_name: cb.dataset.name || cb.value }));
    if (!picked.length) { toast('没有可加入的模型', true); return; }
    await joinModels(card, pid, picked);
  };
}

async function joinModels(card, pid, picked) {
  try {
    const r = await api(`/api/providers/${encodeURIComponent(pid)}/models`, {
      method: 'PUT', body: { mode: 'merge', models: picked },
    });
    toast(`已加入 ${r.added.length} 个模型${r.skipped.length ? `（${r.skipped.length} 个已存在，跳过）` : ''}`);
    card.querySelector('[data-pv-candidates]')?.remove();
    await loadProviders();
    await loadModels();
  } catch (e) { toast(e.message, true); }
}

function showAddProvider() {
  const opts = S.presets.map(p => `<option value="${esc(p.key)}">${esc(p.name)}</option>`).join('');

  const html = `
    <div class="card" id="addPvCard" style="margin-bottom:12px;border-color:var(--accent)">
      <div class="card-body">
        <div class="field">
          <label for="addPvPreset">预设</label>
          <select class="select" id="addPvPreset">
            <option value="">自定义</option>${opts}
          </select>
          <div class="hint">选预设会自动填好地址与协议。</div>
        </div>
        <div class="field"><label for="addPvName">显示名称</label>
          <input class="input" id="addPvName" placeholder="如：公司内网网关" required></div>
        <div class="field"><label for="addPvUrl">API 地址</label>
          <input class="input" id="addPvUrl" placeholder="https://api.example.com/v1" type="url" required></div>
        <div class="field"><label for="addPvProtocol">API 协议</label>
          <select class="select" id="addPvProtocol">
            ${S.protocols.map(x => `<option value="${esc(x.key)}">${esc(x.label)}</option>`).join('')}
          </select></div>
        <div class="field"><label for="addPvKey">API 密钥</label>
          <input class="input" type="password" id="addPvKey" aria-describedby="addPvKeyHint" placeholder="留空表示暂不配置（本地服务可留空）">
          <div class="hint" id="addPvKeyHint">加密后存入本地密钥库，不写入配置文件。</div></div>
        <div class="row" style="gap:8px">
          <span style="flex:1"></span>
          <button class="btn sm" id="addPvCancel">取消</button>
          <button class="btn sm primary" id="addPvOk">添加</button>
        </div>
        ${providerFeedbackMarkup('add')}
      </div>
    </div>`;

  const list = $('#pvList');
  if (!list) return;
  list.insertAdjacentHTML('afterbegin', html);

  const presetSel = $('#addPvPreset');
  presetSel.onchange = () => {
    const p = S.presets.find(x => x.key === presetSel.value);
    if (!p) return;
    $('#addPvName').value = p.name;
    $('#addPvUrl').value = p.base_url;
    $('#addPvProtocol').value = p.protocol;
  };
  $('#addPvCancel').onclick = () => $('#addPvCard').remove();
  $('#addPvOk').onclick = async () => {
    const card = $('#addPvCard');
    if (!validProviderInputs(card)) return;
    await providerAction(card, async () => {
      const created = await api('/api/providers', {
        method: 'POST',
        body: {
          name: $('#addPvName').value,
          base_url: $('#addPvUrl').value,
          protocol: $('#addPvProtocol').value,
          api_key: $('#addPvKey').value,
          preset: presetSel.value || null,
        },
      });
      await loadProviders();
      const added = document.querySelector(`[data-pv="${CSS.escape(created.id)}"]`);
      added?.classList.add('expanded');
      providerMessage(added, '已添加');
      await loadModels();
    });
  };
}

/* ==========================================================================
   对话的模型选择器
   ========================================================================== */
let modelsRequest = 0;
function modelReadBlocksSend() { return !S.modelsLoaded && (S.modelsLoading || !!S.modelsReadError); }
async function loadModels() {
  if (S.modelSwitch) { renderModelSelector(); return; }
  const request = ++modelsRequest;
  const conv = S.activeConv, revision = S.viewRevision;
  const current = () => request === modelsRequest && !S.modelSwitch && S.activeConv === conv && S.viewRevision === revision;
  S.modelsLoading=true; S.modelsReadError=null; renderModelSelector();
  try {
    const d = await api('/api/models');
    if (!current()) return false;
    S.models = d.items || [];
    S.activeModel = d.active || S.activeModel;
    S.modelsLoaded=true;
  } catch (error) { if (current()) S.modelsReadError=error.message; return false; }
  finally {if (request===modelsRequest) {S.modelsLoading=false;if(current())renderModelSelector();}}
}

function renderModelSelector() {
  const sel = $('#chatModel');
  if (!sel) return;
  sel.disabled = !!S.modelSwitch || S.modelsLoading || modelReadBlocksSend();
  sel.setAttribute('aria-busy',String(!!S.modelSwitch || !!S.modelsLoading));
  if ($('#btnSend')) $('#btnSend').disabled = !!S.modelSwitch || S.sending || S.chatActiveRunning || modelReadBlocksSend();
  let readError=$('#modelReadError');
  if (!readError) {readError=document.createElement('div');readError.id='modelReadError';readError.className='read-error';readError.setAttribute('role','alert');$('#chatCompose').append(readError);}
  readError.hidden=!S.modelsReadError;
  if (S.modelsReadError) {
    readError.innerHTML=`<p class="task-error">模型目录读取失败：${esc(S.modelsReadError)}</p>${S.modelsLoaded?'<p class="source-intro">保留上次读取的模型与选择，目录尚未刷新。</p>':''}<button type="button" class="btn sm" id="btnRetryModels">重新读取模型</button>`;
    $('#btnRetryModels').onclick=async()=>{await loadModels();if(document.activeElement===document.body)($('#btnRetryModels')||$('#chatModel'))?.focus();};
  }
  let feedback = $('#modelSaveFeedback');
  if (!feedback) { feedback=document.createElement('p'); feedback.id='modelSaveFeedback'; $('#chatCompose').append(feedback); }
  feedback.hidden = !S.modelSwitch && !S.modelFeedback?.message;
  feedback.textContent = S.modelSwitch ? '正在切换模型…' : S.modelFeedback?.message || '';
  feedback.className = S.modelFeedback?.error && !S.modelSwitch ? 'task-error' : 'source-intro';
  feedback.setAttribute('role', S.modelFeedback?.error && !S.modelSwitch ? 'alert' : 'status');
  const selection = S.modelSwitch?.target || S.activeModel;
  if (!S.models.length && !selection.model) {
    sel.innerHTML = `<option value="">${S.modelsLoading ? '正在读取模型…' : S.modelsReadError ? '模型目录读取失败' : '未配置模型（使用默认）'}</option>`;
    return;
  }
  const choices = [...S.models];
  if (selection.provider_id && selection.model && !choices.some(m=>m.provider_id===selection.provider_id && m.model_id===selection.model)) choices.push({provider_id:selection.provider_id,model_id:selection.model});
  sel.innerHTML = choices.map(m => {
    const isActive = m.provider_id === selection.provider_id && m.model_id === selection.model;
    // 下拉只显示模型名：输入区一行里「提供商 · 模型」太长会被截断，
    // 而提供商在选择之后并不是关键信息。完整标签留在 title 上。
    const full = String(m.label || m.model_id || '');
    const short = full.includes(' · ') ? full.split(' · ').pop() : full;
    return `<option value="${esc(m.provider_id)}::${esc(m.model_id)}" title="${esc(full)}"${isActive ? ' selected' : ''}>${esc(short)}</option>`;
  }).join('');
  sel.onchange = async () => {
    const [pid, mid] = sel.value.split('::');
    if (!pid || !mid || S.modelSwitch) return;
    ++modelsRequest;
    S.modelsLoading=false;
    const previous = {...S.activeModel};
    S.modelSwitch = {target:{provider_id:pid,model:mid}};
    S.modelFeedback = null;
    renderModelSelector();
    let switched = false;
    try {
      const result = await api(`/api/providers/${encodeURIComponent(pid)}/active`, {
        method: 'POST', body: { model_id: mid },
      });
      if (!result.ok) throw new Error('模型未能切换');
      switched = true;
      S.activeModel = { provider_id: pid, model: mid };
      S.modelFeedback = {message:`已切换到 ${mid}`,error:false};
    } catch (error) {
      S.activeModel = previous;
      S.modelFeedback = {message:'切换未完成：'+error.message,error:true};
    }
    try {
      const actual = await api('/api/models');
      S.models = actual.items || [];
      S.activeModel = actual.active || previous;
      S.modelsLoaded=true;S.modelsReadError=null;
      if (!switched && S.activeModel.provider_id===pid && S.activeModel.model===mid) {
        switched=true; S.modelFeedback={message:`已核实当前模型为 ${mid}`,error:false};
      } else if (switched) S.modelFeedback.message=`已切换；当前模型为 ${S.activeModel.model || '默认模型'}`;
    } catch (_) { S.modelFeedback.message += switched ? '；模型目录暂未刷新。' : '；未能读取当前模型，显示上次确认值。'; }
    if (switched) {
      try { S.status = await api('/api/status'); }
      catch (_) { S.modelFeedback.message += '；运行状态暂未刷新。'; }
      if (S.activeConv) await loadInspectorContext();
    }
    S.modelSwitch = null;
    ++modelsRequest;
    renderModelSelector();
  };
}

/* ==========================================================================
   右侧检视面板
   ========================================================================== */
let inspectorContextRequest = 0;
async function loadInspectorContext() {
  const request = ++inspectorContextRequest;
  const convId = S.activeConv, view = S.activeView, revision = S.viewRevision;
  const current = () => request === inspectorContextRequest && S.activeConv === convId && S.activeView === view && S.viewRevision === revision;
  const box = $('#inspContext');
  if (!S.activeConv) {
    box.innerHTML = emptyState({ icon: 'chat', title: '未选中对话',
      desc: '选择一个会话后，这里显示上下文占用、压缩块与账本。' });
    return;
  }
  box.innerHTML = '<p role="status">正在读取会话上下文…</p>';
  try {
    const d = await api(`/api/context/${encodeURIComponent(convId)}`);
    if (!current()) return;
    const cp = d.context_pressure || {};
    const occ = d.two_kinds_of_occupancy || {};
    const bd = d.context_breakdown || {};
    const p = bd.percent || {};
    const barCls = cp.ratio >= 0.95 ? 'danger' : cp.ratio >= 0.75 ? 'warn' : '';

    box.innerHTML = `
      <div style="font-size:11px;font-weight:600;color:var(--muted);letter-spacing:.05em;text-transform:uppercase;margin-bottom:8px">
        两种占用
      </div>
      <div class="metric"><span class="k">会话记账</span><span class="v">${fmtNum(occ.total_tokens)}</span></div>
      <div class="metric"><span class="k">会话可见内容（估算）</span><span class="v">${fmtNum(occ.surface_tokens)}</span></div>
      <div style="font-size:11px;color:var(--muted);margin-top:6px;line-height:1.6">
        记账含已压缩原文；可见内容只算消息与摘要，系统指令与检索片段另占空间。
      </div>

      <div style="margin-top:16px;font-size:11px;font-weight:600;color:var(--muted);letter-spacing:.05em;text-transform:uppercase">
        窗口压力
      </div>
      <div class="row" style="margin-top:6px">
        <span class="mono" style="font-size:15px">${pct(cp.ratio)}</span>
        <span class="muted" style="font-size:11px">/ 窗口 ${fmtNum(cp.window)}</span>
      </div>
      <div class="bar ${barCls}"><i style="width:${Math.min(100, (cp.ratio || 0) * 100)}%"></i></div>
      <div style="font-size:11px;color:var(--muted);margin-top:4px">来源：${esc(cp.source || '估算值')}</div>

      <div style="margin-top:16px;font-size:11px;font-weight:600;color:var(--muted);letter-spacing:.05em;text-transform:uppercase;margin-bottom:6px">
        构成分解
      </div>
      ${[['system', '系统提示词'], ['dialogue', '对话'], ['summary', '摘要'], ['citations', '引用片段']]
        .map(([k, label]) => `
        <div class="metric"><span class="k">${label}</span>
          <span class="v">${fmtNum(bd[k] || 0)} <span class="muted">${(p[k] || 0).toFixed(1)}%</span></span></div>`).join('')}

      ${(d.blocks || []).length ? `
        <div style="margin-top:16px;font-size:11px;font-weight:600;color:var(--muted);letter-spacing:.05em;text-transform:uppercase;margin-bottom:6px">
          压缩块
        </div>
        ${d.blocks.map(b => `
          <div style="padding:7px 0;border-bottom:1px dashed var(--border);font-size:11.5px">
            <div class="row"><span class="mono">${esc(b.range)}</span>
              <span class="spacer"></span>
              <span class="muted">${b.shadowed_tokens}→${b.summary_tokens}</span></div>
            <div class="muted" style="margin-top:2px">${esc(b.topic || '')} · 句柄 ${b.handles}</div>
            <button class="btn sm" data-restore-block="${esc(b.id)}">查看历史与原文</button>
          </div>`).join('')}` : ''}

      ${(d.ledger || []).length ? `
        <div style="margin-top:16px;font-size:11px;font-weight:600;color:var(--muted);letter-spacing:.05em;text-transform:uppercase;margin-bottom:6px">
          压缩账本
        </div>
        ${d.ledger.slice(0, 5).map(e => `
          <div class="metric"><span class="k">${esc(e.trigger)}</span>
            <span class="v">省 ${fmtNum(e.saved_per_turn)}/轮</span></div>`).join('')}` : ''}

      ${d.last_request ? `<div class="insp-note">最近请求模型：${esc(d.last_request.model)}<br>完整输入估算：${fmtNum(d.last_request.estimated_input)} token${d.last_request.provider_usage ? '<details><summary>提供方原始用量</summary><pre>'+esc(JSON.stringify(d.last_request.provider_usage, null, 2))+'</pre></details>' : '<br>提供方未返回实际用量'}</div>` : ''}
      <button class="btn sm" id="btnTurnReads">查看每轮读取快照</button>
      ${d.note ? `<div class="insp-note">${esc(d.note)}</div>` : ''}
    `;
    $('#btnTurnReads').onclick = async () => {
      if (!current()) return;
      try {
        const views = await api('/api/turns/' + encodeURIComponent(convId));
        if (!current()) return;
        workflowDialog('每轮上下文快照', (views.items || []).map(v => `<details><summary>轮次 ${v.turn_seq} · ${esc(v.bar || '')}</summary><pre class="reading-text">${esc(JSON.stringify(v.read_refs, null, 2))}</pre></details>`).join('') || '<p>尚无读取记录。</p>', null);
      } catch (error) { if (current()) toast(error.message, true); }
    };
    $$('[data-restore-block]', box).forEach(b => b.onclick = async () => {
      if (!current()) return;
      try {
        const r = await api('/api/restore/' + encodeURIComponent(b.dataset.restoreBlock));
        if (!current()) return;
        workflowDialog('压缩前的历史与原文', `<p class="source-intro">只读恢复查看，不重新注入模型上下文。</p>${r.messages.map(m => `<details><summary>${esc(m.ref)} · ${esc(m.role)}</summary><div class="reading-text">${esc(m.content)}</div></details>`).join('')}
          ${r.citations.map(c => `<div class="source-excerpt"><strong>${esc(c.paper_title || c.paper_id)} · ${c.page == null ? '无页码' : 'p.'+esc(c.page)}</strong><p>${esc(c.text)}</p></div>`).join('')}`, null);
      } catch (error) { if (current()) toast(error.message, true); }
    });
  } catch (e) {
    if (!current()) return;
    box.innerHTML = `<div class="empty" style="padding:24px 8px"><div class="desc">${esc(e.message)}</div></div>`;
  }
}

async function loadInspectorSources() {
  if (S.semanticRef) return loadSemanticDetail(S.semanticRef);
  if (S.evidenceRef) return loadEvidenceDetail(S.evidenceRef);
  const seq = S.evidenceLoadSeq = (S.evidenceLoadSeq || 0) + 1;
  const box = $('#inspSources');
  const view = S.activeView;
  const paperId = S.activePaper;
  if (view === 'chat' || view === 'compare') {
    const sources = view === 'compare' ? (S.compareSources || []) : S.sources;
    box.innerHTML = sources.length
      ? `<p class="source-intro">本次任务检索到的原文片段。页码与内容均取自知识库；不表示每个片段都被结论引用。</p>${LitUI.renderSegments(sources)}`
      : emptyState({ icon: 'document', title: '本轮暂无原文来源',
        desc: '有检索依据的回答会在这里显示原文片段。历史对话和用户偏好不会成为引用来源。' });
    LitUI.bind(box);
    return;
  }
  if (view !== 'paper' || !paperId) {
    box.innerHTML = emptyState({ icon: 'prism', title: '让结论回到原文',
      desc: '打开一篇文献查看原文，或在对话中提问，查看回答对应的证据片段。' });
    return;
  }
  box.innerHTML = '<div class="skeleton"></div>';
  const current = () => S.activeView === view && S.activePaper === paperId && seq === S.evidenceLoadSeq;
  let d;
  try { d = await api(`/api/paper/${encodeURIComponent(paperId)}/text`); }
  catch (error) { if (current()) showReadError(box,error,loadInspectorSources); return; }
  if (!current()) return;
  box.innerHTML = '<p class="source-intro">当前文献的原文摘录，按页码排列。</p>' + (d.pages || []).map(pg => `
    <details class="source-page"><summary>${pg.page == null ? '无页码' : '第 ' + esc(pg.page) + ' 页'}</summary>
      ${pg.chunks.map(c => `<div class="source-excerpt">${c.section ? `<strong>${esc(c.section)}</strong>` : ''}<p>${esc(c.text)}</p></div>`).join('')}
    </details>`).join('');
}

async function loadInspectorGraph() {
  const box = $('#inspGraph');
  box.innerHTML = `<div class="empty" style="padding:24px 8px"><div class="skeleton" style="width:70%"></div></div>`;
  try {
    const d = await api('/api/graph');
    const nodes = d.nodes || [];
    const edges = d.edges || d.relations || [];
    if (!nodes.length) {
      box.innerHTML = `<div class="empty" style="padding:28px 8px">
        <div class="ico">◎</div><div class="title">暂无关联数据</div>
        <div class="desc">导入两篇以上论文后自动计算关联。</div></div>`;
      return;
    }
    box.innerHTML = `
      <div class="metric"><span class="k">节点</span><span class="v">${nodes.length}</span></div>
      <div class="metric"><span class="k">边</span><span class="v">${edges.length}</span></div>
      <div style="margin-top:12px;font-size:11px;font-weight:600;color:var(--muted);letter-spacing:.05em;text-transform:uppercase;margin-bottom:6px">
        主题簇
      </div>
      ${nodes.slice(0, 12).map(n => `
        <div style="padding:6px 0;border-bottom:1px dashed var(--border);font-size:11.5px">
          ${esc(short(n.title || n.id, 34))}
        </div>`).join('')}
      <div class="insp-note">图谱渲染将在接入本地图库后可用；当前以列表形式呈现。</div>
    `;
  } catch (e) {
    box.innerHTML = `<div class="empty" style="padding:24px 8px"><div class="desc">${esc(e.message)}</div></div>`;
  }
}

async function loadInspectorDeliv() {
  const box = $('#inspDeliv');
  try {
    const d = await api('/api/deliverables');
    const items = d.items || [];
    if (!items.length) {
      box.innerHTML = `<div class="empty" style="padding:28px 8px">
        <div class="ico">📝</div><div class="title">暂无交付物</div></div>`;
      return;
    }
    box.innerHTML = items.slice(0, 10).map(x => `
      <button class="side-item" style="padding:8px 4px" data-inspdeliv="${esc(x.id)}">
        <span class="ico">📄</span>
        <span class="label">${esc(short(x.title, 22))}</span>
        <span class="meta">${esc(x.status_label)}</span>
      </button>`).join('');
    $$('[data-inspdeliv]', box).forEach(b => b.onclick = () => showDeliverable(b.dataset.inspdeliv));
  } catch (e) {
    box.innerHTML = `<div class="empty" style="padding:24px 8px"><div class="desc">${esc(e.message)}</div></div>`;
  }
}

/* ==========================================================================
   启动
   ========================================================================== */
function bindGlobal() {
  $$('[data-icon]').forEach(el => { el.innerHTML = icon(el.dataset.icon); });
  // 溢出菜单点外部关闭（V2：详情页次要动作收纳）
  document.addEventListener('click', e => {
    $$('.overflow-menu[open]').forEach(d => { if (!d.contains(e.target)) d.removeAttribute('open'); });
  });
  $('#btnSidebar').onclick = toggleSidebar;
  $('#btnNewConv').onclick = newConversation;
  $('#btnSearch').onclick = () => { if (openView('library')) $('#libSearch').focus(); };
  $('#btnCloseInspector').onclick = () => toggleInspector(false);
  // 主题切换只在设置里：四套主题用循环按钮要连点才能到位，已移除标题栏按钮

  // 右侧面板开关
  $('#btnInspector').onclick = () => toggleInspector();

  // 侧边栏折叠
  $$('[data-toggle]').forEach(h => h.onclick = () => {
    h.classList.toggle('collapsed');
    const box = h.nextElementSibling;
    if (box) box.classList.toggle('hidden');
  });

  // 品牌 → 关于
  $('#brand').onclick = () => openSettings('about');

  // 视图入口
  $$('[data-view]').forEach(b => b.onclick = () => enterView(b.dataset.view));

  // 知识库搜索
  $('#libSearch').oninput = () => { if (S.activeView === 'library') loadLibrary(); };

  // Skill 搜索与刷新
  $('#skillSearch').oninput = () => { if (S.activeView === 'skills') loadSkills(); };
  $('#btnSkillRefresh').onclick = async event => {
    const button=event.currentTarget;if(button.disabled)return;button.disabled=true;
    try {if(await loadSkills()!==false)toast('已刷新');}
    finally {button.disabled=false;}
  };
  const skillNewBtn = $('#btnSkillNew');
  if (skillNewBtn) skillNewBtn.onclick = showNewSkill;

  // 核验
  $('#btnVerify').onclick = doVerify;
  $('#verifyInput').onkeydown = e => {
    if (e.key !== 'Enter') return;
    // IME 组词中的 Enter 用于确认候选词，不能触发提交；keyCode 229 兜底组词期乱序事件
    if (e.isComposing || e.keyCode === 229) return;
    doVerify();
  };
  $('#verifyInput').oninput = () => {
    invalidateVerification();
    $('#verifyInput').removeAttribute('aria-invalid');
    $('#verifyInputError').textContent = '';
  };

  // 「导出全部」的绑定在 workflows.js（downloadApi → /api/deliverables-archive）。
  // 这里曾有一个 toast 占位，靠脚本加载顺序被覆盖才没生效，属于会随顺序失效的陷阱，已删除。

  // 右侧面板 tab
  $$('[data-insp]').forEach(t => t.onclick = () => {
    S.inspectorTab = t.dataset.insp;
    $$('[data-insp]').forEach(x => x.classList.toggle('active', x === t));
    $$('[data-insp-pane]').forEach(p => p.classList.toggle('active', p.dataset.inspPane === t.dataset.insp));
    refreshInspector();
  });

  // 设置弹窗
  $('#btnCloseSettings').onclick = closeSettings;
  $('#settingsModal').onclick = e => { if (e.target.id === 'settingsModal') closeSettings(); };
  $('#settingsModal').addEventListener('close', () => $('#settingsModal').classList.remove('open'));
  window.matchMedia('(max-width: 760px)').addEventListener('change', e => {
    S.sidebar = e.matches ? false : localStorage.getItem('litprism-sidebar') !== '0';
    applySidebar();
  });
  $('#btnOpenConfig').onclick = async event => {
    const button=event.currentTarget, notice=$('#configLocation');
    if (button.disabled) return;
    button.disabled=true;button.setAttribute('aria-expanded','true');
    notice.hidden=false;notice.setAttribute('role','status');notice.textContent='正在读取配置位置…';
    try {
      const status=await api('/api/status');
      if (!$('#settingsModal').open) return;
      if (typeof status.config_path==='string' && status.config_path.trim()) notice.textContent='配置文件：'+status.config_path;
      else if (status.config_path===null) notice.textContent='当前使用内置默认配置，没有独立配置文件。';
      else throw new Error('服务未返回配置位置');
    } catch (error) {
      if ($('#settingsModal').open) {notice.setAttribute('role','alert');notice.textContent='无法读取配置位置：'+error.message;}
    } finally {button.disabled=false;}
  };

  // 快捷键
  document.addEventListener('keydown', e => {
    // 原生 dialog 处理顶层 Escape、焦点圈定和关闭后的焦点归还。
    // 背景快捷键不得在任何模态任务中切页或关闭证据栏。
    if (e.defaultPrevented || document.querySelector('dialog[open]')) return;
    if (e.key === 'Escape' && !e.isComposing) {
      const runs = $('#chatRunPanel[open]');
      if (runs?.contains(e.target)) {
        const summary = runs.querySelector('summary');
        summary.click();
        summary.focus();
        return;
      }
    }
    if (e.key === 'Tab' && inspectorOverlayActive()) {
      const controls = $$('button:not(:disabled), a[href], input:not(:disabled), select:not(:disabled), textarea:not(:disabled), summary, [tabindex="0"]', $('#inspector'))
        .filter(el => el.getClientRects().length && !el.closest('[inert]'));
      const index = controls.indexOf(document.activeElement);
      if (index < 0 || (!e.shiftKey && index === controls.length - 1) || (e.shiftKey && index === 0)) {
        e.preventDefault();
        (e.shiftKey ? controls.at(-1) : controls[0])?.focus();
      }
      return;
    }
    if ((e.ctrlKey || e.metaKey) && e.key === ',') {
      e.preventDefault();
      openSettings('general');
      return;
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'b') {
      e.preventDefault();
      if (e.altKey) toggleInspector(); else toggleSidebar();
      return;
    }
    if (e.key === 'Escape' && S.sidebar && window.matchMedia('(max-width: 760px)').matches) {
      S.sidebar = false;
      applySidebar();
      $('#btnSidebar').focus();
      return;
    }
    if (e.key === 'Escape' && S.inspector) {
      toggleInspector(false);
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      if (openView('library')) setTimeout(() => $('#libSearch')?.focus(), 60);
    }
  });
}

async function boot() {
  applyTheme();
  applyInspector();
  applySidebar();
  bindGlobal();

  try {
    S.status = await api('/api/status');
    $('#brandVersion').textContent = 'v' + displayedVersion();
  } catch (e) {
    toast('无法连接后端：' + e.message, true);
  }

  await loadSidebar();
  openView('library');
}

boot();
