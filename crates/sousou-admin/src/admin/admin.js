// 猫探运营后台 — single-module operator console.
//
// Security: everything rendered here can contain crawled, attacker-controlled text
// (channel titles, message bodies, ad creatives, report reasons). The page is served
// with a CSP that enforces Trusted Types, so DOM is only ever built with
// createElement/textContent — never innerHTML — and links pass through safeUrl().

// ============================================================================
// DOM helpers
// ============================================================================

const $ = (sel, root = document) => root.querySelector(sel);

function append(el, children) {
  for (const c of children.flat(Infinity)) {
    if (c == null || c === false) continue;
    el.append(c instanceof Node ? c : String(c));
  }
}

/** Element builder. Props: class, text, style (object), dataset, on* listeners, attributes. */
function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'text') el.textContent = v;
    else if (k === 'style') Object.assign(el.style, v);
    else if (k === 'dataset') Object.assign(el.dataset, v);
    else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v);
    else el.setAttribute(k, v === true ? '' : String(v));
  }
  append(el, children);
  return el;
}

const SVG_NS = 'http://www.w3.org/2000/svg';
function s(tag, attrs = {}, ...children) {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) if (v != null) el.setAttribute(k, String(v));
  append(el, children);
  return el;
}

/** Only http(s) URLs become links; anything else (javascript:, data:, garbage) renders as text. */
function safeUrl(raw) {
  try {
    const url = new URL(String(raw), location.origin);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}

function extLink(url, text) {
  const href = safeUrl(url);
  return href
    ? h('a', { href, target: '_blank', rel: 'noopener noreferrer', class: 'wrap-anywhere', text: text ?? url })
    : h('span', { class: 'wrap-anywhere', text: text ?? String(url ?? '') });
}

/** `@name`, `name`, `t.me/name`, `t.me/name/42` -> https://t.me/... ; otherwise null. */
function telegramUrl(target) {
  const t = String(target || '').trim();
  const m = t.match(/^(?:https?:\/\/)?(?:www\.)?(?:t\.me|telegram\.me)\/(?:s\/)?([A-Za-z0-9_]{4,32})(\/\d+)?/) ||
    t.match(/^@?([A-Za-z0-9_]{4,32})$/);
  return m ? `https://t.me/${m[1]}${m[2] || ''}` : null;
}

// ============================================================================
// Formatting
// ============================================================================

const nf = new Intl.NumberFormat('zh-CN');
const compactNf = new Intl.NumberFormat('zh-CN', { notation: 'compact', maximumFractionDigits: 1 });
const dtf = new Intl.DateTimeFormat('zh-CN', { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hour12: false });
const dtfYear = new Intl.DateTimeFormat('zh-CN', { year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hour12: false });

const fmtNum = (n) => nf.format(Number(n) || 0);
const fmtCompact = (n) => (Math.abs(Number(n) || 0) < 10000 ? fmtNum(n) : compactNf.format(Number(n)));
const fmtPct = (part, whole) => (whole > 0 ? `${((part / whole) * 100).toFixed(1)}%` : '—');

function money(cents) {
  const v = (Number(cents) || 0) / 100;
  return `${v < 0 ? '-' : ''}$${Math.abs(v).toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

function signedMoney(cents) {
  return `${cents > 0 ? '+' : ''}${money(cents)}`;
}

function fmtTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '—';
  return (d.getFullYear() === new Date().getFullYear() ? dtf : dtfYear).format(d);
}

const time = (iso) => h('time', { datetime: iso || null, text: fmtTime(iso) });
const toCents = (usd) => Math.round(parseFloat(usd) * 100);

const LABELS = {
  placement: { top_keyword: '关键词置顶', button_sponsor: '底部赞助按钮', inline_top: '内联置顶' },
  audit: { pending: ['待审核', 'warn'], approved: ['已通过', 'good'], rejected: ['已驳回', 'bad'] },
  withdrawal: { pending: ['待打款', 'warn'], paid: ['已打款', 'good'], rejected: ['已驳回', 'bad'] },
  report: { open: ['待处理', 'warn'], resolved: ['已下架', 'good'], dismissed: ['已忽略', ''] },
  peer: { active: ['正常', 'good'], pending: ['待审核', 'warn'], blacklisted: ['已拉黑', 'bad'], dead: ['已下线', ''] },
  verdict: { accept: ['通过', 'good'], reject: ['拒绝', 'bad'], review: ['待人工', 'warn'] },
  reviewSource: { rules: '规则', ai: 'AI', admin: '人工' },
  reason: {
    gambling: '网赌推广', fraud: '诈骗 / 洗钱', csam: '涉未成年', off_language: '非中文', policy: '违规',
    needs_human: '需人工判断', admin: '人工拒绝', csam_suspect: '疑似涉未成年（优先处理）',
    too_small: '规模太小', spam_directory: '导航刷量号', duplicate: '重复（同一群的别名）',
    pure_ad: '纯广告号（只有联系方式）', keyword_stuffing: '关键词堆砌的广告号', ai_gambling: '网赌（双模型共识）', ai_fraud: '诈骗 / 灰产（双模型共识）', ai_illegal: '违法（双模型共识）',
  },
  account: { healthy: ['正常', 'good'], flood_wait: ['限流中', 'warn'], banned: ['已封禁', 'bad'], disabled: ['已停用', ''] },
  queue: { queued: ['排队中', 'warn'], processing: ['采集中', 'warn'], indexed: ['已收录', 'good'], rejected: ['不可收录', ''], failed: ['失败，稍后重试', 'bad'] },
  peerType: { channel: '频道', group: '群组', forum: '论坛群' },
  quality: { high: ['高质量', 'good'], normal: ['普通', ''], low: ['低质', 'warn'], invalid: ['无效', 'bad'] },
  docKind: { channel: '频道', group: '群组', video: '视频', file: '文件', audio: '音频', photo: '图片', post: '帖子', article: '文章' },
  txKind: {
    usdt_deposit: 'USDT 充值', admin_credit: '后台上分', admin_debit: '后台扣减', ad_spend: '广告消耗',
    group_uv_reward: '群 UV 分成', earning_to_ad_swap: '收益兑换推广金', withdraw_request: '提现冻结', withdraw_refund: '提现退回',
  },
  balance: { ad: '推广金', earning: '群收益' },
  action: {
    'ad.approve': '通过广告', 'ad.reject': '驳回广告', 'ad.pause': '暂停广告', 'ad.resume': '恢复广告',
    'wallet.adjust': '调整余额', 'withdrawal.paid': '提现已打款', 'withdrawal.reject': '驳回提现',
    'content.takedown': '下架内容', 'report.resolve': '处理举报', 'blacklist.remove': '删除黑名单规则',
    'weights.update': '更新排序权重',
    'peer.approve': '通过频道', 'peer.reject': '拒绝频道',
    'curation.rereview.start': '开始重新审核', 'curation.rereview.done': '重新审核完成',
    'vectors.rebuild.start': '开始重建语义向量', 'vectors.rebuild.done': '语义向量重建完成',
    'crawler.seed_import': '批量导入种子',
    'keywords.update': '修改违禁词', 'keywords.reset': '违禁词恢复默认',
  },
  rule: { peer_id: '频道 ID', username: '用户名', keyword: '关键词', regex: '正则' },
  mode: { FullAccess: '无限制', SafeIos: 'iOS 合规' },
};

// Same thresholds as sousou_algo::quality::QualityTier.
function qualityTier(q) {
  return q >= 0.65 ? 'high' : q >= 0.4 ? 'normal' : q >= 0.2 ? 'low' : 'invalid';
}

function badge(map, key) {
  const [text, tone] = map[key] || [key || '—', ''];
  return h('span', { class: `badge ${tone}`.trim(), text });
}

// ============================================================================
// Auth & API
// ============================================================================

const TOKEN_KEY = 'maotan_admin_token';
let memoryToken = '';

const auth = {
  get token() {
    let stored = '';
    try { stored = sessionStorage.getItem(TOKEN_KEY) || localStorage.getItem(TOKEN_KEY) || ''; } catch { /* storage blocked */ }
    return stored || memoryToken;
  },
  set(token, remember) {
    memoryToken = token;
    try {
      (remember ? localStorage : sessionStorage).setItem(TOKEN_KEY, token);
      (remember ? sessionStorage : localStorage).removeItem(TOKEN_KEY);
    } catch { /* keep the in-memory copy */ }
  },
  clear() {
    memoryToken = '';
    try { localStorage.removeItem(TOKEN_KEY); sessionStorage.removeItem(TOKEN_KEY); } catch { /* ignore */ }
  },
};

class ApiError extends Error {
  constructor(status, body) {
    super(typeof body === 'object' && body?.error ? body.error : `HTTP ${status}`);
    this.status = status;
    this.body = body;
  }
}

async function api(path, { method = 'GET', body } = {}) {
  let res;
  try {
    res = await fetch(path, {
      method,
      headers: { ...(body ? { 'Content-Type': 'application/json' } : {}), 'x-admin-token': auth.token },
      body: body ? JSON.stringify(body) : undefined,
    });
  } catch {
    throw new Error('网络错误，请检查连接后重试');
  }
  const text = await res.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch { data = text; }
  if (res.status === 401) {
    auth.clear();
    renderLogin('口令无效或已更换，请重新登录。');
    throw new ApiError(401, data);
  }
  if (!res.ok) throw new ApiError(res.status, data);
  return data;
}

const ERROR_TEXT = [
  [/^a rejection needs a note/, '驳回需要填写原因'],
  [/^memo is required/, '请填写备注'],
  [/^reason is required/, '请填写原因'],
  [/^payout_tx_hash is required/, '请填写打款交易哈希'],
  [/^amount_cents must be/, '金额需要大于 0，单笔不超过 $100,000'],
  [/^unrecognised takedown target/, '无法识别下架对象：请填写 @用户名、t.me 链接或频道 ID'],
  [/^no indexed peer @?(.+)/, (m) => `没有找到已收录的频道 @${m[1]}`],
  [/^pending withdrawal/, '这笔提现已经处理过或不存在'],
  [/^(?:ad campaign|report|blacklist rule) #/, '记录不存在，可能已被删除'],
  [/vector delete failed/, '已从数据库和全文索引删除，但向量库删除失败，请重试一次'],
  [/must be within|must be <=|must be positive/, (m) => `权重超出允许范围：${m.input}`],
  [/^a curation pass is already running/, '重新审核正在进行中，请稍后再试'],
  [/^term too long/, '单个词最多 40 个字'],
  [/^at most \d+ terms/, '每一类最多 2000 个词'],
  [/^a rejection needs a reason/, '拒绝需要填写原因'],
  [/^crawler error: not indexable: bot/, '这是机器人账号，不是频道或群组，已跳过'],
  [/^crawler error: not indexable: user/, '这是个人账号，不是频道或群组，已跳过'],
  [/^crawler error: not indexable: blacklisted/, '这个频道在黑名单里，不会被收录'],
  [/^crawler error: not indexable: needs_mtproto_account/, '私密邀请链接需要先配置协议号才能采集'],
  [/rate limited/, 'Telegram 暂时限流，稍后会自动重试'],
  [/no public Telegram page|preview not available/, '找不到这个公开账号，检查一下用户名'],
];

function errorMessage(err) {
  if (err instanceof ApiError) {
    const b = err.body;
    if (err.status === 409 && b && b.available_cents != null) {
      return `余额不足：可用 ${money(b.available_cents)}，本次需要 ${money(b.required_cents)}`;
    }
    const raw = b && typeof b === 'object' && b.error ? String(b.error) : '';
    for (const [re, out] of ERROR_TEXT) {
      const m = raw.match(re);
      if (m) return typeof out === 'function' ? out(m) : out;
    }
    return raw || `请求失败（HTTP ${err.status}）`;
  }
  return err?.message || String(err);
}

// ============================================================================
// Toasts (popover="manual" region; errors stay until dismissed)
// ============================================================================

function announce(message) {
  if (typeof document.ariaNotify === 'function') {
    document.ariaNotify(message);
    return;
  }
  const live = $('#live');
  live.textContent = '';
  requestAnimationFrame(() => { live.textContent = message; });
}

function toast(message, kind = 'ok') {
  const box = $('#toasts');
  const close = () => {
    const hadFocus = item.contains(document.activeElement);
    item.remove();
    if (!box.children.length) {
      if (box.matches(':popover-open')) box.hidePopover();
      if (hadFocus) $('#main')?.focus();
    } else if (hadFocus) {
      box.querySelector('button')?.focus();
    }
  };
  const item = h('div', { class: `toast ${kind}` },
    h('p', { text: message }),
    h('button', { type: 'button', 'aria-label': '关闭通知', onclick: close, text: '×' }));
  box.append(item);
  if (!box.matches(':popover-open')) box.showPopover();
  announce(kind === 'error' ? `失败：${message}` : message);
  if (kind !== 'error') {
    const arm = () => setTimeout(() => (item.contains(document.activeElement) ? arm() : close()), 5000);
    arm();
  }
}

/** Runs an action from a button: disables it meanwhile and reports failures. */
async function run(button, fn) {
  if (button) button.disabled = true;
  try {
    await fn();
  } catch (err) {
    if (err.status !== 401) toast(errorMessage(err), 'error');
  } finally {
    if (button?.isConnected) button.disabled = false;
  }
}

// ============================================================================
// Dialogs (native <dialog>, showModal)
// ============================================================================

let uid = 0;
const nextId = (prefix) => `${prefix}-${++uid}`;

function fieldEl(f, scope) {
  const id = `${scope}-${f.name}`;
  if (f.type === 'checkbox') {
    return h('label', { class: 'check', for: id },
      h('input', { type: 'checkbox', id, name: f.name, checked: Boolean(f.value) }), f.label);
  }
  let control;
  if (f.type === 'textarea') {
    control = h('textarea', { id, name: f.name, required: f.required, placeholder: f.placeholder, maxlength: f.maxlength || 500 });
    if (f.value) control.value = f.value;
  } else if (f.type === 'select') {
    control = h('select', { id, name: f.name },
      f.options.map(([v, label]) => h('option', { value: v, selected: v === f.value, text: label })));
  } else {
    control = h('input', {
      id, name: f.name, type: f.type || 'text', required: f.required, placeholder: f.placeholder,
      min: f.min, max: f.max, step: f.step, pattern: f.pattern, inputmode: f.inputmode,
      maxlength: f.maxlength, autocomplete: 'off', value: f.value,
    });
  }
  return h('label', { class: 'field', for: id },
    h('span', { text: f.label }), control, f.help ? h('small', { class: 'help', text: f.help }) : null);
}

/**
 * Opens a modal form. `onSubmit(values)` may throw: the error is shown inside the dialog,
 * which stays open. Resolves with onSubmit's result (or true), or null when dismissed.
 */
function formDialog({ title, description, summary, fields = [], submitLabel = '确定', tone = 'primary', onSubmit }) {
  return new Promise((resolve) => {
    const id = nextId('dlg');
    const error = h('p', { class: 'dlg-error', role: 'alert' });
    const danger = tone === 'danger';
    const submit = h('button', { type: 'submit', class: danger ? 'btn btn-danger' : 'btn btn-primary', text: submitLabel });
    const fieldEls = fields.map((f) => fieldEl(f, id));
    const dlg = h('dialog', { class: 'dlg', 'aria-labelledby': `${id}-title` });
    // type="button" so Enter in a field submits the form instead of hitting Cancel first.
    const cancel = h('button', { type: 'button', class: 'btn', text: '取消', autofocus: danger || !fields.length, onclick: () => dlg.close('cancel') });
    if (!danger && fields.length) fieldEls[0].querySelector('input, textarea, select')?.setAttribute('autofocus', '');

    let result = null;
    const form = h('form', {
      method: 'dialog',
      onsubmit: async (e) => {
        e.preventDefault();
        error.textContent = '';
        const values = {};
        for (const f of fields) {
          const el = form.elements.namedItem(f.name);
          values[f.name] = f.type === 'checkbox' ? el.checked : el.value.trim();
        }
        const label = submit.textContent;
        submit.disabled = true;
        submit.textContent = '处理中…';
        try {
          result = onSubmit ? await onSubmit(values) : values;
          dlg.close('ok');
        } catch (err) {
          if (err.status === 401) dlg.close('cancel');
          else error.textContent = errorMessage(err);
        } finally {
          submit.disabled = false;
          submit.textContent = label;
        }
      },
    },
    h('h1', { id: `${id}-title`, text: title }),
    description ? h('p', { class: 'desc', text: description }) : null,
    summary ? h('div', { class: 'summary' }, summary) : null,
    fieldEls,
    error,
    h('footer', {}, cancel, submit));

    dlg.append(form);
    dlg.addEventListener('close', () => {
      const ok = dlg.returnValue === 'ok';
      dlg.returnValue = '';
      dlg.remove();
      resolve(ok ? (result ?? true) : null);
    });
    document.body.append(dlg);
    dlg.showModal();
  });
}

function kv(pairs) {
  return h('dl', { class: 'kv' }, pairs.map(([k, v]) => [h('dt', { text: k }), h('dd', {}, v)]));
}

// ============================================================================
// Building blocks
// ============================================================================

function dataTable({ caption, columns, rows, empty = '暂无数据' }) {
  if (!rows.length) return h('div', { class: 'table-wrap' }, h('p', { class: 'empty', text: empty }));
  const capId = nextId('tbl');
  return h('div', { class: 'table-wrap', tabindex: '0', role: 'region', 'aria-labelledby': capId },
    h('table', {},
      h('caption', { id: capId, class: 'sr-only', text: caption }),
      h('thead', {}, h('tr', {}, columns.map((c) => h('th', { scope: 'col', class: c.num ? 'num' : null, text: c.label })))),
      h('tbody', {}, rows.map((row) => h('tr', {}, columns.map((c) =>
        h('td', { class: [c.num ? 'num' : '', c.class || ''].join(' ').trim() || null, 'data-label': c.label }, c.render(row))))))));
}

function panel(title, body, { hint, actions } = {}) {
  return h('section', { class: 'panel' },
    h('div', { class: 'panel-head' },
      h('div', {}, h('h2', { text: title }), hint ? h('p', { text: hint }) : null),
      actions ? h('div', { class: 'row' }, actions) : null),
    body);
}

function tile(label, value, hint) {
  return h('div', { class: 'tile' },
    h('span', { class: 'label', text: label }), h('span', { class: 'value', text: value }),
    hint ? h('span', { class: 'hint', text: hint }) : null);
}

// [heartbeat key, label, minutes after which a missing success is worth a look (null: on demand)]
const JOBS = [
  ['tgcred', 'TGCred 与质量分', 90],
  ['crawler', '采集', 60],
  ['refresh', '定时刷新', 30],
  ['ai_review', 'AI 审核', null],
  ['embedding', '语义向量', null],
  ['rereview', '全量复审', null],
  ['vector_rebuild', '重建语义向量', null],
];

function ago(iso) {
  if (!iso) return '尚未运行';
  const min = Math.round((Date.now() - new Date(iso).getTime()) / 60000);
  if (min < 1) return '刚刚';
  if (min < 60) return `${min} 分钟前`;
  if (min < 48 * 60) return `${Math.round(min / 60)} 小时前`;
  return `${Math.round(min / 1440)} 天前`;
}

// One background job: when it last succeeded, and its latest error if that is newer.
function jobTile(label, beat, staleMin) {
  const b = beat || {};
  const lastOk = b.last_ok ? new Date(b.last_ok).getTime() : 0;
  const lastErr = b.last_error_at ? new Date(b.last_error_at).getTime() : 0;
  const failing = lastErr > lastOk;
  const stale = staleMin != null && (!lastOk || Date.now() - lastOk > staleMin * 60000);
  const hint = failing ? `最近出错：${b.last_error || ''}` : (b.detail || '');
  return h('div', { class: `tile${failing || stale ? ' attention' : ''}` },
    h('span', { class: 'label', text: label }),
    h('span', { class: 'value', text: ago(b.last_ok) }),
    hint ? h('span', { class: 'hint wrap-anywhere', text: hint }) : null);
}

function todoTile(label, count, href, hint) {
  return h('a', { class: `tile${count > 0 ? ' attention' : ''}`, href },
    h('span', { class: 'label', text: label }), h('span', { class: 'value', text: fmtNum(count) }),
    h('span', { class: 'hint', text: hint || (count > 0 ? '去处理' : '没有待处理') }));
}

function hashFor(id, params = {}) {
  const qs = new URLSearchParams(Object.entries(params).filter(([, v]) => v != null && v !== '')).toString();
  return `#${id}${qs ? `?${qs}` : ''}`;
}

function filterTabs(sectionId, current, options, label, extra = {}) {
  return h('nav', { class: 'tabs', 'aria-label': label },
    options.map(([value, text]) => h('a', {
      href: hashFor(sectionId, { ...extra, status: value }),
      'aria-current': value === current ? 'true' : null,
      text,
    })));
}

function uidLink(id) {
  return id == null ? h('span', { class: 'muted', text: '匿名' }) : h('a', { href: hashFor('wallets', { uid: id }), class: 'mono', text: String(id) });
}

function button(text, onclick, cls = 'btn btn-sm') {
  const b = h('button', { type: 'button', class: cls, text });
  b.addEventListener('click', () => run(b, () => onclick(b)));
  return b;
}

async function afterMutation() {
  refreshCounts();
  await renderRoute();
}

// ============================================================================
// Chart: daily searches, stacked by found / zero-result
// ============================================================================

function lastNDays(n) {
  const out = [];
  const now = Date.now();
  for (let i = n - 1; i >= 0; i -= 1) out.push(new Date(now - i * 86400000).toISOString().slice(0, 10));
  return out;
}

function niceScale(maxValue) {
  if (maxValue <= 0) return { max: 4, step: 1 };
  const raw = maxValue / 4;
  const mag = 10 ** Math.floor(Math.log10(raw));
  const step = Math.max(1, [1, 2, 5, 10].map((m) => m * mag).find((v) => v >= raw));
  return { max: Math.ceil(maxValue / step) * step, step };
}

/** Column path: square at the baseline, `r`-rounded top corners (r = 0 for a plain block). */
function colPath(x, y, w, hgt, r) {
  const rr = Math.min(r, w / 2, hgt);
  if (rr <= 0) return `M${x},${y + hgt}V${y}H${x + w}V${y + hgt}Z`;
  return `M${x},${y + hgt}V${y + rr}Q${x},${y} ${x + rr},${y}H${x + w - rr}Q${x + w},${y} ${x + w},${y + rr}V${y + hgt}Z`;
}

function searchChart(daily, days) {
  const byDay = new Map(daily.map((d) => [d.day, d]));
  const data = lastNDays(days).map((day) => {
    const d = byDay.get(day) || {};
    const total = d.queries || 0;
    const zero = Math.min(total, d.zero_result || 0);
    return { day, total, zero, found: total - zero };
  });
  if (data.every((d) => d.total === 0)) return h('p', { class: 'empty', text: '这段时间还没有搜索记录。' });

  const W = 640;
  const H = 210;
  const M = { l: 44, r: 8, t: 12, b: 28 };
  const pw = W - M.l - M.r;
  const ph = H - M.t - M.b;
  const { max, step } = niceScale(Math.max(...data.map((d) => d.total)));
  const y = (v) => M.t + ph - (v / max) * ph;
  const slot = pw / data.length;
  const bw = Math.min(24, slot * 0.62);
  const GAP = 2;
  const capId = nextId('chart');

  const tip = h('div', { class: 'tooltip', hidden: true });
  const svg = s('svg', { viewBox: `0 0 ${W} ${H}`, 'aria-labelledby': capId });
  for (let v = 0; v <= max; v += step) {
    svg.append(
      s('line', { class: v === 0 ? 'baseline' : 'gridline', x1: M.l, x2: W - M.r, y1: y(v), y2: y(v) }),
      s('text', { class: 'tick', x: M.l - 8, y: y(v) + 4, 'text-anchor': 'end' }, fmtCompact(v)),
    );
  }
  const labelEvery = Math.ceil(data.length / 8);
  const base = y(0);
  data.forEach((d, i) => {
    const x = M.l + i * slot + (slot - bw) / 2;
    const hFound = (d.found / max) * ph;
    const hZero = (d.zero / max) * ph;
    if (d.found > 0) svg.append(s('path', { class: 's1', d: colPath(x, base - hFound, bw, hFound, d.zero > 0 ? 0 : 4) }));
    if (d.zero > 0) {
      // the 2px surface gap is carved out of the upper segment, so the stack height stays true
      const gap = d.found > 0 ? GAP : 0;
      const segH = Math.max(1, hZero - gap);
      svg.append(s('path', { class: 's2', d: colPath(x, base - hFound - gap - segH, bw, segH, 4) }));
    }
    if (i % labelEvery === 0 || i === data.length - 1) {
      svg.append(s('text', { class: 'tick', x: x + bw / 2, y: H - 8, 'text-anchor': 'middle' }, d.day.slice(5)));
    }
    const hit = s('rect', {
      class: 'hit', x: M.l + i * slot, y: M.t, width: slot, height: ph, tabindex: 0,
      'aria-label': `${d.day}：搜索 ${d.total} 次，零结果 ${d.zero} 次`,
    });
    const show = () => {
      tip.replaceChildren(h('b', { text: d.day }), h('br'), `搜索 ${fmtNum(d.total)} 次`, h('br'),
        `零结果 ${fmtNum(d.zero)} 次（${fmtPct(d.zero, d.total)}）`);
      tip.style.left = `${((x + bw / 2) / W) * 100}%`;
      tip.style.top = `${(y(d.total) / H) * 100}%`;
      tip.hidden = false;
    };
    const hide = () => { tip.hidden = true; };
    hit.addEventListener('pointerenter', show);
    hit.addEventListener('focus', show);
    hit.addEventListener('pointerleave', hide);
    hit.addEventListener('blur', hide);
    svg.append(hit);
  });

  return h('figure', {},
    h('figcaption', { id: capId, class: 'sr-only', text: `近 ${days} 天每日搜索次数，按有结果和零结果堆叠` }),
    h('div', { class: 'legend' },
      h('span', {}, h('i', { class: 'k1' }), '有结果'),
      h('span', {}, h('i', { class: 'k2' }), '零结果')),
    h('div', { class: 'chart' }, svg, tip),
    h('details', { class: 'data-table' },
      h('summary', { text: '查看数据表' }),
      dataTable({
        caption: '每日搜索数据',
        rows: [...data].reverse(),
        columns: [
          { label: '日期', render: (d) => d.day },
          { label: '搜索次数', num: true, render: (d) => fmtNum(d.total) },
          { label: '零结果', num: true, render: (d) => fmtNum(d.zero) },
          { label: '零结果率', num: true, render: (d) => fmtPct(d.zero, d.total) },
        ],
      })));
}

function queryList(items, emptyText) {
  if (!items.length) return h('p', { class: 'empty', text: emptyText });
  return h('ol', { class: 'ranked' }, items.map((q) =>
    h('li', {}, h('span', { class: 'q', text: q.query }), h('span', { class: 'num muted', text: `${fmtNum(q.count)} 次` }))));
}

// ============================================================================
// Sections
// ============================================================================

async function renderOverview() {
  const [ov, an] = await Promise.all([api('/api/admin/overview'), api('/api/admin/analytics?days=7&top=8')]);
  updateCounts(ov.finance);
  const f = ov.finance;
  const m = ov.metrics;

  const body = h('div', {},
    m.total_documents === 0
      ? h('div', { class: 'callout' },
        h('span', { text: '索引是空的：用户现在搜不到任何内容。先投喂一批公开频道。' }),
        h('a', { class: 'btn btn-primary', href: '#crawler', text: '去采集' }))
      : null,
    h('h2', { class: 'group-title', text: '待处理' }),
    h('div', { class: 'tiles' },
      todoTile('待审广告', f.pending_ad_reviews, hashFor('ads', { status: 'pending' })),
      todoTile('待处理提现', f.pending_withdrawals, hashFor('withdrawals', { status: 'pending' }),
        f.pending_withdrawals > 0 ? `合计 ${money(f.pending_withdrawal_cents)}` : null),
      todoTile('未处理举报', f.open_reports, hashFor('reports', { status: 'open' })),
      todoTile('待审频道', f.pending_peer_reviews || 0, hashFor('content', { status: 'pending' }))),
    h('h2', { class: 'group-title', text: '资金' }),
    h('div', { class: 'tiles' },
      tile('推广金余额', money(f.total_ad_balance_cents), '广告主尚未消耗的预付款'),
      tile('群主收益余额', money(f.total_earning_balance_cents), '可提现或兑换，属于应付款'),
      tile('累计充值', money(f.total_recharged_cents)),
      tile('今日广告消耗', money(f.ad_spend_today_cents), '按 UTC 自然日')),
    h('h2', { class: 'group-title', text: '内容与流量' }),
    h('div', { class: 'tiles' },
      tile('收录频道 / 群组', fmtCompact(m.total_peers)),
      tile('索引内容', fmtCompact(m.total_documents), `其中视频 ${fmtCompact(m.total_videos)}`),
      tile('近 24 小时搜索', fmtCompact(m.queries_today)),
      tile('待采集任务', fmtCompact(m.queued_crawl_tasks)),
      tile('可用协议号', fmtNum(m.healthy_crawler_accounts)),
      tile('投放中广告', fmtNum(m.active_ad_campaigns))),
    h('h2', { class: 'group-title', text: '后台任务' }),
    h('div', { class: 'tiles' }, JOBS.map(([key, label, staleMin]) => jobTile(label, (ov.jobs || {})[key], staleMin))),
    h('div', { class: 'cols section-gap' },
      panel('近 7 天搜索量', searchChart(an.daily, 7), { actions: [h('a', { class: 'btn btn-sm', href: '#analytics', text: '搜索分析' })] }),
      panel('零结果搜索词', queryList(an.zero_result_queries, '近 7 天没有零结果搜索。'),
        { hint: '有人搜、但索引里没有：优先采集相关频道' })),
    h('div', { class: 'section-gap' },
      panel('机器人', ov.bots.length
        ? h('ul', { class: 'ranked' }, ov.bots.map((b) => h('li', {},
          extLink(`https://t.me/${b.username}`, `@${b.username}`), h('span', { class: 'muted', text: LABELS.mode[b.mode] || b.mode }))))
        : h('p', { class: 'empty', text: '没有配置机器人 Token。' }))));

  return { body, actions: [refreshButton()] };
}

// ---------------------------------------------------------------------------- ads

async function renderAds(params) {
  const status = params.get('status') || 'pending';
  const ads = await api(`/api/admin/ads?status=${encodeURIComponent(status)}&limit=200`);

  const actionsFor = (ad) => {
    const out = [];
    if (ad.audit_status !== 'approved') {
      out.push(button(ad.audit_status === 'rejected' ? '重新通过' : '通过', async () => {
        await api(`/api/admin/ads/${ad.id}/review`, { method: 'POST', body: { approve: true, note: '' } });
        toast(`广告 #${ad.id} 已通过，开始投放`);
        await afterMutation();
      }, 'btn btn-sm btn-primary'));
    }
    if (ad.audit_status !== 'rejected') {
      out.push(button('驳回', async () => {
        const done = await formDialog({
          title: `驳回广告 #${ad.id}`,
          description: '驳回原因会记在广告上，方便广告主修改后重新提交。',
          summary: kv([['标题', ad.title], ['链接', extLink(ad.target_url)]]),
          fields: [{ name: 'note', label: '驳回原因', type: 'textarea', required: true, placeholder: '例如：落地页与标题不符' }],
          submitLabel: '驳回',
          tone: 'danger',
          onSubmit: (v) => api(`/api/admin/ads/${ad.id}/review`, { method: 'POST', body: { approve: false, note: v.note } }),
        });
        if (done) { toast(`广告 #${ad.id} 已驳回`); await afterMutation(); }
      }));
    }
    if (ad.audit_status === 'approved') {
      out.push(button(ad.is_active ? '暂停' : '恢复', async () => {
        await api(`/api/admin/ads/${ad.id}/active`, { method: 'POST', body: { active: !ad.is_active } });
        toast(`广告 #${ad.id} 已${ad.is_active ? '暂停' : '恢复投放'}`);
        await afterMutation();
      }));
    }
    return h('div', { class: 'actions' }, out);
  };

  const table = dataTable({
    caption: '广告计划',
    rows: ads,
    empty: status === 'pending' ? '没有待审核的广告。' : '没有符合条件的广告。',
    columns: [
      {
        label: '计划',
        render: (a) => [
          h('span', { class: 'mono muted', text: `#${a.id} ` }), extLink(a.target_url, a.title),
          h('span', { class: 'sub' },
            a.keywords.length ? a.keywords.map((k) => h('span', { class: 'chip', text: k })) : h('span', { class: 'chip', text: '全站' }),
            a.match_mode === 'exact' ? ' 精确匹配' : ' 模糊匹配',
            a.is_nsfw ? ' · 成人' : ''),
        ],
      },
      {
        label: '广告主',
        render: (a) => {
          if (!a.owner_tg_uid) return [h('span', { text: a.advertiser }), h('span', { class: 'sub', text: '官方 · 线下结算' })];
          // Self-serve ads are named "UID:<owner>" by the bot; don't print the id twice.
          if (a.advertiser === `UID:${a.owner_tg_uid}`) return ['用户 ', uidLink(a.owner_tg_uid)];
          return [h('span', { text: a.advertiser }), h('span', { class: 'sub' }, '用户 ', uidLink(a.owner_tg_uid))];
        },
      },
      { label: '位置', render: (a) => LABELS.placement[a.placement] || a.placement },
      { label: '出价 / 千次', num: true, render: (a) => money(a.bid_cpm_cents) },
      { label: '今日 / 日预算', num: true, render: (a) => `${money(a.spent_today_cents)} / ${money(a.daily_budget_cents)}` },
      { label: '累计消耗', num: true, render: (a) => money(a.total_spent_cents) },
      {
        label: '展示 / 点击', num: true,
        render: (a) => [`${fmtCompact(a.impressions)} / ${fmtCompact(a.clicks)}`, h('span', { class: 'sub', text: `CTR ${fmtPct(a.clicks, a.impressions)}` })],
      },
      {
        label: '状态',
        render: (a) => [badge(LABELS.audit, a.audit_status), ' ',
          a.audit_status === 'approved' && !a.is_active ? h('span', { class: 'badge', text: '已暂停' }) : null,
          a.review_note ? h('span', { class: 'sub wrap-anywhere', text: a.review_note }) : null],
      },
      { label: '操作', render: actionsFor },
    ],
  });

  return {
    actions: [h('button', { type: 'button', class: 'btn btn-primary', text: '新建官方广告', onclick: newHouseAd })],
    body: h('div', { class: 'stack' },
      filterTabs('ads', status, [['pending', '待审核'], ['approved', '已通过'], ['rejected', '已驳回'], ['all', '全部']], '按审核状态筛选'),
      table),
  };
}

async function newHouseAd() {
  const id = await formDialog({
    title: '新建官方广告',
    description: '官方 / 线下结算的赞助位：不从任何钱包扣费，创建后直接投放。',
    fields: [
      { name: 'title', label: '广告标题', required: true, maxlength: 80 },
      { name: 'target_url', label: '跳转链接', type: 'url', required: true, pattern: 'https://.*', placeholder: 'https://t.me/…' },
      { name: 'keywords', label: '触发关键词', placeholder: '用逗号分隔；留空表示全站投放' },
      { name: 'placement', label: '广告位', type: 'select', value: 'top_keyword', options: Object.entries(LABELS.placement) },
      { name: 'match_mode', label: '关键词匹配', type: 'select', value: 'broad', options: [['broad', '模糊匹配（包含即命中）'], ['exact', '精确匹配']] },
      { name: 'advertiser', label: '广告主名称', value: '官方直投', maxlength: 40 },
      { name: 'bid', label: '出价（美元 / 千次展示）', type: 'number', required: true, min: '0.01', step: '0.01', value: '3.00', help: '竞价排序用，官方广告不扣费' },
      { name: 'budget', label: '每日预算（美元）', type: 'number', required: true, min: '1', step: '0.01', value: '100.00' },
      { name: 'is_nsfw', label: '成人内容（iOS 合规机器人不展示）', type: 'checkbox' },
    ],
    submitLabel: '创建并投放',
    onSubmit: async (v) => {
      const r = await api('/api/ads', {
        method: 'POST',
        body: {
          id: 0, owner_tg_uid: 0, advertiser: v.advertiser || '官方直投', placement: v.placement,
          keywords: v.keywords.split(/[,，]/).map((k) => k.trim()).filter(Boolean), match_mode: v.match_mode,
          title: v.title, target_url: v.target_url, is_nsfw: v.is_nsfw,
          bid_cpm_cents: toCents(v.bid), daily_budget_cents: toCents(v.budget), spent_today_cents: 0,
          impressions: 0, clicks: 0, audit_status: 'approved', is_active: true,
        },
      });
      return r.campaign_id;
    },
  });
  if (id) {
    toast(`官方广告 #${id} 已创建并开始投放`);
    location.hash = hashFor('ads', { status: 'approved' });
  }
}

// ---------------------------------------------------------------------------- withdrawals

async function renderWithdrawals(params) {
  const status = params.get('status') || 'pending';
  const list = await api(`/api/admin/withdrawals?status=${encodeURIComponent(status)}&limit=200`);

  const copy = (text) => button('复制', async () => {
    await navigator.clipboard.writeText(text);
    toast('已复制收款地址');
  }, 'btn btn-sm btn-quiet');

  const summaryOf = (w) => kv([
    ['金额', h('b', { text: money(w.amount_cents) })],
    ['网络', w.chain === 'TRC20' ? 'USDT-TRC20' : 'TON'],
    ['收款地址', h('code', { class: 'wrap-anywhere', text: w.address })],
    ['用户', String(w.tg_user_id)],
  ]);

  const actionsFor = (w) => (w.status !== 'pending' ? h('span', { class: 'muted', text: '—' }) : h('div', { class: 'actions' },
    button('标记已打款', async () => {
      const done = await formDialog({
        title: `确认提现 #${w.id} 已打款`,
        description: '先在钱包里完成转账，再填写链上交易哈希。标记后无法撤回。',
        summary: summaryOf(w),
        fields: [{ name: 'hash', label: '打款交易哈希', required: true, maxlength: 200, placeholder: '链上 tx hash' }],
        submitLabel: '确认已打款',
        onSubmit: (v) => api(`/api/admin/withdrawals/${w.id}/paid`, { method: 'POST', body: { payout_tx_hash: v.hash } }),
      });
      if (done) { toast(`提现 #${w.id} 已标记为已打款`); await afterMutation(); }
    }, 'btn btn-sm btn-primary'),
    button('驳回', async () => {
      const done = await formDialog({
        title: `驳回提现 #${w.id}`,
        description: `冻结的 ${money(w.amount_cents)} 会退回该用户的群收益余额。`,
        summary: summaryOf(w),
        fields: [{ name: 'reason', label: '驳回原因', type: 'textarea', required: true, placeholder: '例如：地址网络与所选链不符' }],
        submitLabel: '驳回并退回',
        tone: 'danger',
        onSubmit: (v) => api(`/api/admin/withdrawals/${w.id}/reject`, { method: 'POST', body: { reason: v.reason } }),
      });
      if (done) { toast(`提现 #${w.id} 已驳回，${money(w.amount_cents)} 已退回`); await afterMutation(); }
    })));

  const total = list.filter((w) => w.status === 'pending').reduce((acc, w) => acc + w.amount_cents, 0);
  return {
    actions: [refreshButton()],
    body: h('div', { class: 'stack' },
      h('div', { class: 'row' },
        filterTabs('withdrawals', status, [['pending', '待打款'], ['paid', '已打款'], ['rejected', '已驳回'], ['all', '全部']], '按状态筛选'),
        status === 'pending' && list.length ? h('span', { class: 'muted', text: `共 ${list.length} 笔，合计 ${money(total)}` }) : null),
      dataTable({
        caption: '提现申请',
        rows: list,
        empty: status === 'pending' ? '没有待处理的提现。' : '没有符合条件的提现记录。',
        columns: [
          { label: '申请', render: (w) => [h('span', { class: 'mono', text: `#${w.id}` }), h('span', { class: 'sub' }, time(w.created_at))] },
          { label: '用户', render: (w) => uidLink(w.tg_user_id) },
          { label: '金额', num: true, render: (w) => h('b', { text: money(w.amount_cents) }) },
          {
            label: '收款',
            render: (w) => [h('span', { class: 'chip', text: w.chain }), h('code', { class: 'wrap-anywhere', text: ` ${w.address} ` }), copy(w.address)],
          },
          {
            label: '状态',
            render: (w) => [badge(LABELS.withdrawal, w.status),
              w.payout_tx_hash ? h('span', { class: 'sub mono wrap-anywhere', text: w.payout_tx_hash }) : null,
              w.reject_reason ? h('span', { class: 'sub wrap-anywhere', text: w.reject_reason }) : null,
              w.processed_at ? h('span', { class: 'sub' }, '处理于 ', time(w.processed_at)) : null],
          },
          { label: '操作', render: actionsFor },
        ],
      })),
  };
}

// ---------------------------------------------------------------------------- reports

async function renderReports(params) {
  const status = params.get('status') || 'open';
  const reports = await api(`/api/admin/reports?status=${encodeURIComponent(status)}&limit=200`);

  const targetCell = (r) => {
    const url = telegramUrl(r.target);
    return url ? extLink(url, r.target) : h('span', { class: 'wrap-anywhere', text: r.target });
  };

  const actionsFor = (r) => (r.status !== 'open' ? h('span', { class: 'muted', text: '—' }) : h('div', { class: 'actions' },
    button('下架', async () => {
      const res = await formDialog({
        title: `下架举报对象 #${r.id}`,
        description: '会从数据库、全文索引和向量库删除该频道的全部内容（或这一条消息），并标记为已拉黑。',
        summary: kv([['对象', targetCell(r)], ['举报原因', r.reason || '—']]),
        fields: [
          { name: 'note', label: '处理备注', placeholder: '可选' },
          { name: 'blacklist', label: '同时加入黑名单，以后不再收录', type: 'checkbox', value: true },
        ],
        submitLabel: '下架',
        tone: 'danger',
        onSubmit: (v) => api(`/api/admin/reports/${r.id}/resolve`, { method: 'POST', body: { action: 'takedown', note: v.note, blacklist: v.blacklist } }),
      });
      if (res) {
        toast(`已下架，删除 ${fmtNum(res.takedown?.removed_documents ?? 0)} 条索引`);
        await afterMutation();
      }
    }, 'btn btn-sm btn-danger'),
    button('忽略', async () => {
      const done = await formDialog({
        title: `忽略举报 #${r.id}`,
        summary: kv([['对象', targetCell(r)], ['举报原因', r.reason || '—']]),
        fields: [{ name: 'note', label: '备注', placeholder: '可选，例如：内容合规' }],
        submitLabel: '忽略',
        onSubmit: (v) => api(`/api/admin/reports/${r.id}/resolve`, { method: 'POST', body: { action: 'dismiss', note: v.note } }),
      });
      if (done) { toast(`举报 #${r.id} 已忽略`); await afterMutation(); }
    })));

  return {
    actions: [refreshButton()],
    body: h('div', { class: 'stack' },
      filterTabs('reports', status, [['open', '待处理'], ['resolved', '已下架'], ['dismissed', '已忽略'], ['all', '全部']], '按状态筛选'),
      dataTable({
        caption: '用户举报',
        rows: reports,
        empty: status === 'open' ? '没有待处理的举报。' : '没有符合条件的举报。',
        columns: [
          { label: '举报', render: (r) => [h('span', { class: 'mono', text: `#${r.id}` }), h('span', { class: 'sub' }, time(r.created_at))] },
          { label: '对象', render: targetCell },
          { label: '原因', render: (r) => h('span', { class: 'wrap-anywhere', text: r.reason || '—' }) },
          { label: '举报人', render: (r) => uidLink(r.reporter_uid) },
          {
            label: '状态',
            render: (r) => [badge(LABELS.report, r.status),
              r.resolution ? h('span', { class: 'sub clamp wrap-anywhere', text: r.resolution, title: r.resolution }) : null],
          },
          { label: '操作', render: actionsFor },
        ],
      })),
  };
}

// ---------------------------------------------------------------------------- wallets

function txColumns(withUser) {
  return [
    { label: '时间', render: (t) => time(t.created_at) },
    withUser ? { label: '用户', render: (t) => uidLink(t.tg_user_id) } : null,
    { label: '类型', render: (t) => LABELS.txKind[t.tx_kind] || t.tx_kind },
    { label: '账户', render: (t) => LABELS.balance[t.balance_kind] || t.balance_kind },
    { label: '金额', num: true, render: (t) => h('span', { class: t.amount_cents >= 0 ? 'pos' : 'neg', text: signedMoney(t.amount_cents) }) },
    { label: '备注', render: (t) => [h('span', { class: 'wrap-anywhere', text: t.memo || '—' }), h('span', { class: 'sub mono wrap-anywhere', text: t.tx_id })] },
  ].filter(Boolean);
}

function adjustWallet(uidValue, balance, wallet) {
  const requestId = crypto.randomUUID(); // one id per dialog: a double submit applies once
  const current = balance === 'ad' ? wallet.ad_balance_cents : wallet.earning_balance_cents;
  return formDialog({
    title: `调整${LABELS.balance[balance]}`,
    description: balance === 'ad'
      ? '增加推广金相当于线下收款后手动充值，会计入累计充值。'
      : '直接调整群主收益余额。正常情况下收益来自群 UV 分成，请写清原因。',
    summary: kv([['用户', String(uidValue)], [`当前${LABELS.balance[balance]}`, h('b', { text: money(current) })]]),
    fields: [
      { name: 'direction', label: '方向', type: 'select', value: 'credit', options: [['credit', '增加'], ['debit', '扣减']] },
      { name: 'amount', label: '金额（美元）', type: 'number', required: true, min: '0.01', step: '0.01', max: '100000' },
      { name: 'memo', label: '备注', required: true, maxlength: 200, placeholder: '例如：线下 USDT 转账 tx…' },
    ],
    submitLabel: '确认调整',
    onSubmit: (v) => api(`/api/admin/wallets/${uidValue}/adjust`, {
      method: 'POST',
      body: {
        balance,
        amount_cents: (v.direction === 'debit' ? -1 : 1) * toCents(v.amount),
        memo: v.memo,
        request_id: requestId,
      },
    }),
  });
}

async function renderWallets(params) {
  const uidParam = (params.get('uid') || '').trim();
  const lookup = h('input', { type: 'text', name: 'uid', inputmode: 'numeric', pattern: '-?\\d+', required: true, placeholder: 'Telegram 用户 ID', value: uidParam, class: 'grow', 'aria-label': '用户 ID' });
  const lookupForm = h('form', { class: 'row', onsubmit: (e) => { e.preventDefault(); location.hash = hashFor('wallets', { uid: lookup.value.trim() }); } },
    lookup, h('button', { type: 'submit', class: 'btn btn-primary', text: '查询' }));

  const [top, recent, detail] = await Promise.all([
    api('/api/admin/wallets?limit=100'),
    api('/api/admin/transactions?limit=50'),
    /^-?\d+$/.test(uidParam) ? api(`/api/admin/wallets/${uidParam}`) : Promise.resolve(null),
  ]);

  let detailPanel = null;
  if (detail) {
    const w = detail.wallet;
    const adjustButton = (balance) => button(`调整${LABELS.balance[balance]}`, async () => {
      const res = await adjustWallet(uidParam, balance, w);
      if (res) { toast(`已调整用户 ${uidParam} 的${LABELS.balance[balance]}`); await afterMutation(); }
    });
    detailPanel = panel(`用户 ${uidParam}`, h('div', { class: 'stack' },
      h('div', { class: 'balances' },
        tile('推广金', money(w.ad_balance_cents)),
        tile('群收益', money(w.earning_balance_cents)),
        tile('累计充值', money(w.total_recharged_cents)),
        tile('累计收益', money(w.total_earned_cents))),
      h('h3', { class: 'group-title', text: '流水' }),
      dataTable({ caption: '用户流水', rows: detail.transactions, columns: txColumns(false), empty: '还没有流水。' }),
      detail.withdrawals.length ? [
        h('h3', { class: 'group-title', text: '提现记录' }),
        dataTable({
          caption: '用户提现记录',
          rows: detail.withdrawals,
          columns: [
            { label: '申请', render: (x) => [h('span', { class: 'mono', text: `#${x.id}` }), h('span', { class: 'sub' }, time(x.created_at))] },
            { label: '金额', num: true, render: (x) => money(x.amount_cents) },
            { label: '收款', render: (x) => h('code', { class: 'wrap-anywhere', text: `${x.chain} ${x.address}` }) },
            { label: '状态', render: (x) => badge(LABELS.withdrawal, x.status) },
          ],
        }),
      ] : null),
    { actions: [adjustButton('ad'), adjustButton('earning')] });
  }

  return {
    body: h('div', {},
      panel('查询用户', lookupForm),
      detailPanel,
      h('div', { class: 'cols section-gap' },
        panel('余额排行', dataTable({
          caption: '余额排行',
          rows: top,
          empty: '还没有钱包。',
          columns: [
            { label: '用户', render: (w) => uidLink(w.tg_user_id) },
            { label: '推广金', num: true, render: (w) => money(w.ad_balance_cents) },
            { label: '群收益', num: true, render: (w) => money(w.earning_balance_cents) },
            { label: '累计充值', num: true, render: (w) => money(w.total_recharged_cents) },
          ],
        })),
        panel('最近流水', dataTable({ caption: '最近流水', rows: recent, columns: txColumns(true), empty: '还没有流水。' })))),
  };
}

// ---------------------------------------------------------------------------- content

async function takedownDialog({ target, reason = '', title = '下架内容', presetBlacklist = true }) {
  return formDialog({
    title,
    description: '从数据库、全文索引和向量库删除内容：频道会连同全部已索引消息一起删除并拉黑；t.me/频道/消息ID 只删这一条。没收录过的 @用户名 会被提前拉黑。',
    summary: kv([['对象', telegramUrl(target) ? extLink(telegramUrl(target), target) : h('span', { class: 'wrap-anywhere', text: target })]]),
    fields: [
      { name: 'reason', label: '原因', required: true, value: reason, maxlength: 200, placeholder: '例如：涉诈、侵权投诉' },
      { name: 'blacklist', label: '同时加入黑名单，以后不再收录', type: 'checkbox', value: presetBlacklist },
    ],
    submitLabel: '下架',
    tone: 'danger',
    onSubmit: (v) => api('/api/admin/takedown', { method: 'POST', body: { target, reason: v.reason, blacklist: v.blacklist } }),
  });
}

function takedownSummary(res) {
  if (res.scope === 'username_rule') return `@${res.username} 还没被收录，已提前拉黑`;
  if (res.scope === 'message') return `已删除消息 ${res.doc_id}`;
  return `已下架，删除 ${fmtNum(res.removed_documents)} 条索引`;
}

async function renderContent(params) {
  const q = params.get('q') || '';
  const status = params.get('status') || 'all';
  const offset = Math.max(0, parseInt(params.get('offset') || '0', 10) || 0);
  const LIMIT = 50;
  const [peers, rules] = await Promise.all([
    api(`/api/admin/peers?${new URLSearchParams({ q, status, limit: String(LIMIT), offset: String(offset) })}`),
    api('/api/blacklist'),
  ]);

  const target = h('input', { type: 'text', name: 'target', required: true, class: 'grow', placeholder: '@频道用户名、t.me 链接、t.me/频道/消息ID 或频道 ID', 'aria-label': '下架对象' });
  const takedownForm = h('form', {
    class: 'row',
    onsubmit: async (e) => {
      e.preventDefault();
      const res = await takedownDialog({ target: target.value.trim() });
      if (res) { toast(takedownSummary(res)); target.value = ''; await afterMutation(); }
    },
  }, target, h('button', { type: 'submit', class: 'btn btn-danger', text: '下架…' }));

  const qInput = h('input', { type: 'search', name: 'q', value: q, class: 'grow', placeholder: '频道名、用户名或 ID', 'aria-label': '搜索频道' });
  const statusSelect = h('select', { name: 'status', 'aria-label': '状态' },
    [['all', '全部状态'], ['pending', '待审核'], ['active', '正常'], ['blacklisted', '已拉黑'], ['dead', '已退役']]
      .map(([v, l]) => h('option', { value: v, selected: v === status, text: l })));
  const searchForm = h('form', {
    class: 'row',
    onsubmit: (e) => { e.preventDefault(); location.hash = hashFor('content', { q: qInput.value.trim(), status: statusSelect.value }); },
  }, qInput, statusSelect, h('button', { type: 'submit', class: 'btn', text: '搜索' }));

  const peerTable = dataTable({
    caption: '已收录频道',
    rows: peers,
    empty: q ? '没有匹配的频道。' : '还没有收录任何频道。',
    columns: [
      {
        label: '频道',
        render: (p) => [
          p.username ? extLink(`https://t.me/${p.username}`, p.title) : h('span', { class: 'wrap-anywhere', text: p.title }),
          h('span', { class: 'sub mono', text: p.username ? `@${p.username}` : `ID ${p.id}` }),
        ],
      },
      { label: '类型', render: (p) => LABELS.peerType[p.peer_type] || p.peer_type },
      { label: '成员', num: true, render: (p) => fmtCompact(p.member_count) },
      { label: 'TGCred', num: true, render: (p) => Number(p.tgcred_score || 0).toFixed(2) },
      {
        label: '质量',
        render: (p) => {
          const q = Number(p.quality_score ?? 0.5);
          return [badge(LABELS.quality, qualityTier(q)), h('span', { class: 'sub mono', text: q.toFixed(2) })];
        },
      },
      {
        label: '标记',
        render: (p) => [p.is_nsfw ? h('span', { class: 'chip', text: '成人' }) : null,
          p.impersonation_risk ? h('span', { class: 'badge bad', text: '疑似高仿刷量' }) : null,
          !p.is_nsfw && !p.impersonation_risk ? h('span', { class: 'muted', text: '—' }) : null],
      },
      { label: '状态', render: (p) => badge(LABELS.peer, p.status) },
      {
        label: '审核',
        render: (p) => (p.review
          ? [badge(LABELS.verdict, p.review.verdict),
            h('span', { class: 'sub', text: `${LABELS.reviewSource[p.review.source] || p.review.source}${p.review.reason_code ? ' · ' + (LABELS.reason[p.review.reason_code] || p.review.reason_code) : ''}` }),
            p.review.note ? h('span', { class: 'sub clamp wrap-anywhere', text: p.review.note, title: p.review.note }) : null]
          : h('span', { class: 'muted', text: '—' })),
      },
      { label: '已索引', num: true, render: (p) => fmtNum(p.doc_count) },
      { label: '更新', render: (p) => time(p.updated_at) },
      {
        label: '操作',
        render: (p) => {
          if (p.status === 'pending') {
            return h('div', { class: 'actions' },
              button('通过', async () => {
                await api(`/api/admin/peers/${p.id}/review`, { method: 'POST', body: { approve: true, note: '' } });
                toast(`「${p.title}」已通过，开始收录并扩散`);
                await afterMutation();
              }, 'btn btn-sm btn-primary'),
              button('拒绝', async () => {
                const done = await formDialog({
                  title: `拒绝「${p.title}」`,
                  description: '会删除这个频道的全部索引并拉黑，以后不再收录。',
                  fields: [{ name: 'note', label: '原因', required: true, maxlength: 200, placeholder: '例如：网赌引流、内容涉嫌违法' }],
                  submitLabel: '拒绝',
                  tone: 'danger',
                  onSubmit: (v) => api(`/api/admin/peers/${p.id}/review`, { method: 'POST', body: { approve: false, note: v.note } }),
                });
                if (done) { toast(`「${p.title}」已拒绝`); await afterMutation(); }
              }));
          }
          if (p.status !== 'active') return h('span', { class: 'muted', text: '—' });
          return button('下架', async () => {
            const res = await takedownDialog({ target: String(p.id), title: `下架「${p.title}」` });
            if (res) { toast(takedownSummary(res)); await afterMutation(); }
          }, 'btn btn-sm btn-danger');
        },
      },
    ],
  });

  const pager = h('div', { class: 'pager' },
    offset > 0 ? h('a', { class: 'btn btn-sm', href: hashFor('content', { q, status, offset: Math.max(0, offset - LIMIT) }), text: '上一页' }) : null,
    h('span', { class: 'muted small', text: peers.length ? `第 ${offset + 1}–${offset + peers.length} 条` : '' }),
    peers.length === LIMIT ? h('a', { class: 'btn btn-sm', href: hashFor('content', { q, status, offset: offset + LIMIT }), text: '下一页' }) : null);

  const ruleTable = dataTable({
    caption: '黑名单规则',
    rows: rules,
    empty: '黑名单是空的。',
    columns: [
      { label: '规则', render: ([id, type, pattern]) => [h('span', { class: 'mono muted', text: `#${id} ` }), h('span', { class: 'mono wrap-anywhere', text: pattern }), h('span', { class: 'sub', text: LABELS.rule[type] || type })] },
      { label: '原因', render: ([, , , reason]) => h('span', { class: 'wrap-anywhere', text: reason || '—' }) },
      {
        label: '操作',
        render: ([id, type, pattern]) => button('移除', async () => {
          const ok = await formDialog({
            title: `移除黑名单规则 #${id}`,
            description: '移除后对应频道恢复为正常状态，下次采集会重新收录。已删除的索引不会自动恢复。',
            summary: kv([['类型', LABELS.rule[type] || type], ['规则', h('code', { class: 'wrap-anywhere', text: pattern })]]),
            submitLabel: '移除',
            tone: 'danger',
            onSubmit: () => api(`/api/admin/blacklist/${id}`, { method: 'DELETE' }),
          });
          if (ok) { toast(`规则 #${id} 已移除`); await afterMutation(); }
        }),
      },
    ],
  });

  const rereview = button('重新审核全部频道', async () => {
    const ok = await formDialog({
      title: '重新审核全部频道',
      description: '按当前规则（语言、网赌、诈骗、涉未成年）和 AI 审核（如已配置）重新检查所有已收录频道：违规的下架拉黑，非中文的下线，拿不准的转为待审核。人工做过决定的频道不会被改动。',
      fields: [
        { name: 'fresh_ai', label: '让 AI 重新判断之前已通过的频道（审核标准改过后用，会产生 AI 调用费用）', type: 'checkbox' },
      ],
      submitLabel: '开始',
      onSubmit: (v) => api('/api/admin/curation/rereview', { method: 'POST', body: { fresh_ai: v.fresh_ai } }),
    });
    if (ok) toast('已开始重新审核，完成后可在操作日志查看结果');
  });

  return {
    actions: [rereview],
    body: h('div', {},
      status === 'pending' && peers.length ? h('div', { class: 'callout' },
        h('span', { text: '这些频道是自动发现的，规则或 AI 拿不准，需要你决定：通过后才会出现在搜索结果里，并继续顺着它的链接扩散。' })) : null,
      panel('下架内容', takedownForm, { hint: '处理侵权投诉、诈骗频道或其他违规内容' }),
      h('div', { class: 'section-gap' }, panel('已收录频道', h('div', { class: 'stack' }, searchForm, peerTable, pager))),
      h('div', { class: 'section-gap' }, panel('黑名单', ruleTable, { hint: `${rules.length} 条规则；命中的频道不会出现在搜索结果里` }))),
  };
}

// ---------------------------------------------------------------------------- crawler

async function renderCrawler() {
  const [queue, accounts] = await Promise.all([api('/api/crawler/queue'), api('/api/crawler/accounts')]);

  const target = h('input', { type: 'text', name: 'target', required: true, class: 'grow', placeholder: '@频道用户名、https://t.me/… 或 telegra.ph 文章链接', 'aria-label': '采集对象' });
  const status = h('p', { class: 'muted small', role: 'status' });
  const submitWith = (crawlNow) => async () => {
    if (!target.reportValidity()) return;
    status.textContent = crawlNow ? '正在采集，公开频道通常几秒内完成…' : '';
    try {
      const r = await api('/api/crawler/submit', { method: 'POST', body: { target: target.value.trim(), crawl_now: crawlNow } });
      const msg = crawlNow ? `采集完成，新收录 ${fmtNum(r.indexed)} 条` : r.enqueued ? '已加入采集队列' : '队列里已有这个目标';
      status.textContent = msg;
      toast(msg);
      target.value = '';
      refreshCounts();
    } catch (err) {
      status.textContent = '';
      throw err;
    }
  };
  const feedForm = h('form', { class: 'stack', onsubmit: (e) => e.preventDefault() },
    h('div', { class: 'row' }, target,
      button('立即采集', submitWith(true), 'btn btn-primary'),
      button('加入队列', submitWith(false), 'btn')),
    status);

  const importSeeds = button('批量导入种子', async () => {
    const r = await formDialog({
      title: '批量导入种子频道',
      description: '粘贴任意文本：TGStat 排行榜页面内容、t.me 链接、@用户名都可以，会自动提取其中的频道和群组用户名加入采集队列。种子和自动发现的频道一样要过体积门槛和审核。',
      fields: [
        { name: 'text', label: '粘贴内容', type: 'textarea', required: true, maxlength: 400000, placeholder: 'https://cn.tgstat.com/channel/@xxx\n@yyy\nhttps://t.me/zzz' },
        { name: 'source', label: '来源标记', value: 'tgstat', help: '显示在采集队列里，方便之后统计这批种子的质量' },
      ],
      submitLabel: '导入',
      onSubmit: (v) => api('/api/admin/seeds', { method: 'POST', body: { text: v.text, source: v.source } }),
    });
    if (r) toast(`找到 ${fmtNum(r.found)} 个用户名，新加入队列 ${fmtNum(r.queued)} 个（${fmtNum(r.already_known)} 个已在库或队列中）`);
  }, 'btn');

  return {
    actions: [importSeeds, button('重算 TGCred', async () => {
      const r = await api('/api/tgcred/recompute', { method: 'POST' });
      toast(`已重算 ${fmtNum(r.recomputed_peers)} 个频道的 TGCred`);
    }, 'btn')],
    body: h('div', {},
      panel('投喂频道', feedForm, { hint: '公开频道走 t.me/s/ 网页镜像，不需要协议号；采集到的外链会自动滚雪球加入队列' }),
      h('div', { class: 'cols section-gap' },
        panel('采集队列', dataTable({
          caption: '采集队列',
          rows: queue,
          empty: '队列是空的。',
          columns: [
            { label: '目标', render: ([id, task]) => [h('span', { class: 'mono muted', text: `#${id} ` }), h('span', { class: 'wrap-anywhere', text: task.target })] },
            { label: '来源', render: ([, task]) => [task.source, task.submitted_by ? h('span', { class: 'sub' }, '提交人 ', uidLink(task.submitted_by)) : null] },
            { label: '优先级', num: true, render: ([, task]) => fmtNum(task.priority) },
            { label: '状态', render: ([, , state]) => badge(LABELS.queue, state) },
          ],
        })),
        panel('协议号', dataTable({
          caption: '协议号',
          rows: accounts,
          empty: '还没有协议号。没有协议号也能通过 t.me/s/ 采集公开频道。',
          columns: [
            { label: '账号', render: (a) => [h('span', { class: 'mono', text: a.phone_masked }), h('span', { class: 'sub', text: a.proxy_url ? '已配置代理' : '直连' })] },
            { label: '状态', render: (a) => [badge(LABELS.account, a.status), a.flood_wait_until ? h('span', { class: 'sub' }, '限流至 ', time(a.flood_wait_until)) : null] },
            { label: '已加群', num: true, render: (a) => `${fmtNum(a.joined_groups_count)} / 450` },
            { label: '累计采集', num: true, render: (a) => fmtCompact(a.total_crawled) },
            { label: '健康度', num: true, render: (a) => Number(a.health_score || 0).toFixed(0) },
          ],
        })))),
  };
}

// ---------------------------------------------------------------------------- analytics

async function renderAnalytics(params) {
  const days = [1, 7, 30].includes(Number(params.get('days'))) ? Number(params.get('days')) : 7;
  const a = await api(`/api/admin/analytics?days=${days}&top=50`);

  const tabs = h('nav', { class: 'tabs', 'aria-label': '时间范围' },
    [[1, '近 1 天'], [7, '近 7 天'], [30, '近 30 天']].map(([d, label]) =>
      h('a', { href: hashFor('analytics', { days: d }), 'aria-current': d === days ? 'true' : null, text: label })));

  const qCols = (withAvg) => [
    { label: '搜索词', render: (q) => h('span', { class: 'wrap-anywhere', text: q.query }) },
    { label: '次数', num: true, render: (q) => fmtNum(q.count) },
    withAvg ? { label: '平均结果数', num: true, render: (q) => q.avg_results.toFixed(1) } : null,
  ].filter(Boolean);

  return {
    body: h('div', {},
      h('div', { class: 'row' }, tabs),
      h('div', { class: 'tiles section-gap' },
        tile('搜索次数', fmtCompact(a.total_queries)),
        tile('搜索用户', fmtCompact(a.unique_users)),
        tile('平均耗时', `${Math.round(a.avg_latency_ms)} ms`),
        tile('零结果率', `${(a.zero_result_rate * 100).toFixed(1)}%`, '越低越好')),
      days > 1 ? h('div', { class: 'section-gap' }, panel('每日搜索量', searchChart(a.daily, days))) : null,
      h('div', { class: 'cols section-gap' },
        panel('零结果搜索词', dataTable({ caption: '零结果搜索词', rows: a.zero_result_queries, columns: qCols(false), empty: '没有零结果搜索。' }),
          { hint: '有需求但索引里没有：去采集对应的频道' }),
        panel('热门搜索词', dataTable({ caption: '热门搜索词', rows: a.top_queries, columns: qCols(true), empty: '还没有搜索记录。' }))),
      a.by_bot.length > 1 ? h('div', { class: 'section-gap' }, panel('按机器人', dataTable({
        caption: '按机器人统计',
        rows: a.by_bot,
        columns: [
          { label: '机器人', render: ([bot]) => `@${bot}` },
          { label: '搜索次数', num: true, render: ([, c]) => fmtNum(c) },
          { label: '占比', num: true, render: ([, c]) => fmtPct(c, a.total_queries) },
        ],
      }))) : null),
  };
}

// ---------------------------------------------------------------------------- ranking

const WEIGHT_GROUPS = [
  ['相关性门槛', [
    ['min_relative_bm25', '字面匹配最低强度（相对第一名）', 0, 1, 0.01],
    ['min_vector_similarity', '语义召回最低相似度', 0, 1, 0.01],
  ]],
  ['相关性', [
    ['bm25_weight', 'BM25 字面匹配', 0, 1, 0.01],
    ['vector_weight', '语义向量', 0, 1, 0.01],
    ['media_code_exact_boost', '番号精确命中加权', 0, 1.5, 0.01],
  ]],
  ['质量与信誉', [
    ['tgcred_weight', 'TGCred 频道权威度', 0, 1, 0.01],
    ['video_quality_weight', '长片 / 高清质量', 0, 1, 0.01],
    ['engagement_weight', '互动量', 0, 1, 0.01],
    ['quality_weight', '频道质量（互动、传播、活跃、内容）', 0, 1, 0.01],
    ['adult_interest_weight', '个人成人兴趣（按用户自动学习）', 0, 1, 0.01],
    ['freshness_weight', '新鲜度', 0, 1, 0.01],
    ['bayesian_ctr_weight', '点击率（贝叶斯平滑）', 0, 1, 0.01],
    ['user_affinity_weight', '用户偏好', 0, 1, 0.01],
  ]],
  ['惩罚', [
    ['bait_clip_penalty', '引流短片惩罚', 0, 1.2, 0.01],
    ['impersonation_scam_penalty', '高仿刷量频道惩罚', 0, 1.2, 0.01],
  ]],
  ['结构参数', [
    ['freshness_half_life_hours', '新鲜度半衰期（小时）', 1, 720, 1],
    ['simhash_hamming_threshold', '近似去重阈值（SimHash 汉明距离）', 0, 16, 1],
    ['max_per_peer_per_page', '单页同一频道最多条数', 1, 10, 1],
  ]],
];

const BREAKDOWN = [
  ['media_code_exact_boost', '番号'], ['bm25_component', 'BM25'], ['vector_component', '向量'],
  ['tgcred_component', 'TGCred'], ['video_quality_component', '质量'], ['engagement_component', '互动'], ['quality_component', '质量'], ['interest_component', '兴趣'],
  ['freshness_component', '新鲜度'], ['bayesian_ctr_component', 'CTR'], ['user_affinity_component', '偏好'],
];

function renderExplainResult(resp) {
  const meta = h('p', { class: 'muted small' },
    `归一化：${resp.normalized_query || '—'} · 识别番号：${resp.extracted_codes.length ? resp.extracted_codes.join('、') : '无'} · 候选 ${fmtNum(resp.total_candidates)} 条 · 耗时 ${resp.latency_ms} ms`,
    resp.safe_ios_filtered_count ? ` · iOS 合规屏蔽 ${resp.safe_ios_filtered_count} 条` : '');
  const ad = resp.top_ad ? h('div', { class: 'hit-card' },
    h('div', { class: 'meta' }, h('span', { class: 'badge warn', text: `置顶广告 #${resp.top_ad.campaign_id}` }), resp.top_ad.advertiser),
    h('h3', {}, extLink(resp.top_ad.target_url, resp.top_ad.title))) : null;
  if (!resp.hits.length) return h('div', { class: 'stack' }, meta, ad, h('p', { class: 'empty', text: '没有结果。' }));

  return h('div', { class: 'stack' }, meta, ad, h('ol', { class: 'hits' }, resp.hits.map((hit, i) => {
    const d = hit.document;
    const b = hit.breakdown || {};
    const body = d.body.length > 220 ? `${d.body.slice(0, 220)}…` : d.body;
    return h('li', { class: 'hit-card' },
      h('header', {},
        h('h3', {}, `${i + 1}. `, extLink(d.url, d.title || '(无标题)')),
        h('span', { class: 'score', text: hit.score.toFixed(3) })),
      h('div', { class: 'meta' },
        h('span', { class: 'badge', text: LABELS.docKind[d.doc_kind] || d.doc_kind }),
        h('span', { class: 'wrap-anywhere', text: `${d.peer_title} · TGCred ${hit.peer_tgcred.toFixed(2)} · ${fmtCompact(hit.peer_member_count)} 成员` }),
        hit.impersonation_warning ? h('span', { class: 'badge bad', text: '疑似高仿刷量' }) : null,
        hit.is_short_preview_clip ? h('span', { class: 'badge warn', text: '引流短片' }) : null,
        hit.folded_similar_count ? h('span', { class: 'badge', text: `折叠同源 ${hit.folded_similar_count} 条` }) : null,
        d.is_nsfw ? h('span', { class: 'chip', text: '成人' }) : null),
      body ? h('p', { class: 'body', text: body }) : null,
      hit.breakdown ? h('div', { class: 'breakdown' },
        BREAKDOWN.filter(([k]) => b[k]).map(([k, label]) => h('span', { text: `${label} +${b[k].toFixed(3)}` })),
        b.bait_clip_penalty ? h('span', { class: 'neg', text: `引流惩罚 -${b.bait_clip_penalty.toFixed(3)}` }) : null,
        b.impersonation_penalty ? h('span', { class: 'neg', text: `高仿惩罚 -${b.impersonation_penalty.toFixed(3)}` }) : null) : null);
  })));
}

async function renderRanking(params) {
  let saved = await api('/api/weights');
  const current = { ...saved };
  const keys = WEIGHT_GROUPS.flatMap(([, items]) => items.map(([k]) => k));
  const controls = new Map();
  const dirty = h('span', { class: 'dirty', hidden: true, text: '有未保存的修改' });
  const markDirty = () => { dirty.hidden = keys.every((k) => Number(current[k]) === Number(saved[k])); };
  const setValue = (key, val) => {
    current[key] = val;
    const c = controls.get(key);
    c.range.value = val;
    c.num.value = val;
  };

  const fieldsets = WEIGHT_GROUPS.map(([title, items]) => h('fieldset', {}, h('legend', { text: title }), items.map(([key, label, min, max, step]) => {
    const id = `w-${key}`;
    const parse = (v) => (step >= 1 ? Math.round(Number(v)) : Number(v));
    const range = h('input', { type: 'range', min, max, step, value: current[key], 'aria-labelledby': `${id}-label` });
    const num = h('input', { type: 'number', id, min, max, step, value: current[key] });
    range.addEventListener('input', () => { current[key] = parse(range.value); num.value = current[key]; markDirty(); });
    num.addEventListener('input', () => {
      if (num.value === '' || !num.checkValidity()) return;
      current[key] = parse(num.value);
      range.value = current[key];
      markDirty();
    });
    controls.set(key, { range, num });
    return h('div', { class: 'weight' }, h('label', { for: id, id: `${id}-label`, text: label }), range, num);
  })));

  const out = h('div', { class: 'stack' }, h('p', { class: 'muted', text: '输入一个查询，查看每条结果的得分构成。' }));
  const q = h('input', { type: 'search', name: 'q', required: true, value: params.get('q') || '', class: 'grow', placeholder: '番号、关键词或频道名', 'aria-label': '查询词' });
  const vf = h('select', { name: 'video_filter', 'aria-label': '视频筛选' },
    [['all', '全部'], ['long', '长片 >15 分钟'], ['hd', '1080P / 4K'], ['sub', '中文字幕'], ['pack', '合集']].map(([v, l]) => h('option', { value: v, text: l })));
  const profile = h('select', { name: 'bot_profile', 'aria-label': '机器人模式' },
    [['full_access', '无限制机器人'], ['safe_ios', 'iOS 合规机器人']].map(([v, l]) => h('option', { value: v, text: l })));
  const runExplain = async () => {
    if (!q.value.trim()) return;
    out.replaceChildren(h('p', { class: 'loading', text: '检索中…' }));
    try {
      const resp = await api('/api/search/explain', { method: 'POST', body: { query: q.value.trim(), video_filter: vf.value, bot_profile: profile.value } });
      out.replaceChildren(renderExplainResult(resp));
    } catch (err) {
      out.replaceChildren(h('p', { class: 'neg', text: errorMessage(err) }));
    }
  };
  const explainForm = h('form', { class: 'row', onsubmit: (e) => { e.preventDefault(); runExplain(); } },
    q, vf, profile, h('button', { type: 'submit', class: 'btn btn-primary', text: '检索' }));

  const weightsForm = h('form', {
    class: 'weights',
    onsubmit: (e) => e.preventDefault(),
  }, fieldsets,
  h('div', { class: 'row' },
    button('保存并生效', async () => {
      const r = await api('/api/weights', { method: 'PUT', body: current });
      saved = { ...r.weights };
      markDirty();
      toast('排序权重已保存，立即生效');
      if (q.value.trim()) await runExplain();
    }, 'btn btn-primary'),
    button('撤销修改', async () => { for (const k of keys) setValue(k, saved[k]); markDirty(); }),
    dirty));

  if (q.value.trim()) runExplain();
  return {
    actions: [button('重算 TGCred 与质量分', async () => {
      const r = await api('/api/tgcred/recompute', { method: 'POST' });
      toast(`已重算 ${fmtNum(r.recomputed_peers)} 个频道的 TGCred 与质量分`);
      if (q.value.trim()) await runExplain();
    }), button('重建语义向量', async () => {
      const ok = await formDialog({
        title: '重建语义向量',
        description: '把所有频道卡片和需要向量的帖子重新向量化，写入当前的向量库。更换向量模型后需要做一次；期间搜索照常可用，只是语义匹配会逐步恢复。完成后可在操作日志查看结果。',
        submitLabel: '开始',
        onSubmit: () => api('/api/admin/vectors/rebuild', { method: 'POST' }),
      });
      if (ok) toast('已开始重建语义向量');
    })],
    body: h('div', { class: 'cols' },
      panel('排序权重', weightsForm, { hint: '保存后立即生效，并写入数据库' }),
      panel('结果透视', h('div', { class: 'stack' }, explainForm, out))),
  };
}

// ---------------------------------------------------------------------------- keywords

async function renderKeywords() {
  const data = await api('/api/admin/keywords');

  const save = async (cat, terms) => {
    await api(`/api/admin/keywords/${cat.id}`, { method: 'PUT', body: { terms } });
    await afterMutation();
  };

  const categoryPanel = (cat) => {
    const locked = new Set(cat.locked);
    const chips = h('ul', { class: 'term-list', 'aria-label': `${cat.label}词条` }, cat.terms.map((term) => {
      const isLocked = locked.has(term);
      return h('li', { class: `term${isLocked ? ' locked' : ''}` },
        h('span', { text: term }),
        isLocked
          ? h('span', { class: 'lock', title: '锁定词：只能在代码里修改', 'aria-label': '锁定', text: '锁定' })
          : [
            h('button', {
              type: 'button', class: 'term-btn', 'aria-label': `修改 ${term}`, text: '改',
              onclick: async () => {
                const done = await formDialog({
                  title: `修改「${term}」`,
                  description: cat.label,
                  fields: [{ name: 'term', label: '新的词', required: true, maxlength: 40, value: term }],
                  submitLabel: '保存',
                  onSubmit: (v) => save(cat, cat.terms.map((t) => (t === term ? v.term : t))),
                });
                if (done) toast(`已修改「${term}」`);
              },
            }),
            h('button', {
              type: 'button', class: 'term-btn', 'aria-label': `删除 ${term}`, text: '×',
              onclick: async () => {
                const done = await formDialog({
                  title: `删除「${term}」？`,
                  description: ['hard_block', 'minor_strong'].includes(cat.id)
                    ? `从「${cat.label}」里移除，立即生效：之后含有「${term}」的涉未成年内容将不再被这条规则拦截。`
                    : `从「${cat.label}」里移除。立即生效。`,
                  submitLabel: '删除',
                  tone: 'danger',
                  onSubmit: () => save(cat, cat.terms.filter((t) => t !== term)),
                });
                if (done) toast(`已删除「${term}」`);
              },
            }),
          ]);
    }));

    const input = h('input', { type: 'text', maxlength: 40, class: 'grow', placeholder: '新增词，多个用逗号或空格分开', 'aria-label': `新增${cat.label}` });
    const addForm = h('form', {
      class: 'row',
      onsubmit: async (e) => {
        e.preventDefault();
        const added = input.value.split(/[,，\s]+/).map((t) => t.trim()).filter(Boolean);
        if (!added.length) return;
        await run(e.submitter, async () => {
          await save(cat, [...cat.terms, ...added]);
          toast(`已添加 ${added.length} 个词到「${cat.label}」`);
        });
      },
    }, input, h('button', { type: 'submit', class: 'btn btn-primary', text: '添加' }));

    const reset = button('恢复默认', async () => {
      const done = await formDialog({
        title: `「${cat.label}」恢复默认？`,
        description: '会用内置的默认词表替换当前列表，你添加的词会被移除。',
        submitLabel: '恢复默认',
        tone: 'danger',
        onSubmit: () => api(`/api/admin/keywords/${cat.id}/reset`, { method: 'POST' }),
      });
      if (done) { toast(`「${cat.label}」已恢复默认`); await afterMutation(); }
    }, 'btn btn-sm btn-quiet');

    return panel(`${cat.label}（${cat.terms.length}）`, h('div', { class: 'stack' }, addForm, chips),
      { hint: cat.description, actions: [reset] });
  };

  // Rule tester
  const testInput = h('textarea', { rows: 3, placeholder: '贴一段频道名、简介或搜索词，看会命中哪些规则', 'aria-label': '测试文本' });
  const testOut = h('div', { class: 'stack' });
  const verdictText = { accept: '通过', reject: '拒绝', review: '转人工审核' };
  const testForm = h('form', {
    class: 'stack',
    onsubmit: async (e) => {
      e.preventDefault();
      const text = testInput.value.trim();
      if (!text) return;
      await run(e.submitter, async () => {
        const r = await api('/api/admin/keywords/test', { method: 'POST', body: { text } });
        const v = r.channel_verdict;
        testOut.replaceChildren(kv([
          ['作为内容 / 频道', r.content.blocked ? h('span', { class: 'badge bad', text: `拦截：${r.content.reason}` }) : h('span', { class: 'badge good', text: '不拦截' })],
          ['作为搜索词', r.query.blocked ? h('span', { class: 'badge bad', text: `拒绝：${r.query.reason}` }) : h('span', { class: 'badge good', text: '允许' })],
          ['年龄存疑', r.age_review ? `命中「${r.age_review[0]}」+「${r.age_review[1]}」→ 转人工` : '否'],
          ['网赌得分', `${r.gambling_score}（≥ 3 判定网赌）`],
          ['诈骗命中', `${r.fraud_hits}（≥ 2 判定诈骗）`],
          ['频道审核结论', `${verdictText[v.decision] || v.decision}${v.reason ? '：' + (LABELS.reason[v.reason] || v.reason) : ''}${v.note ? '（' + v.note + '）' : ''}`],
        ]));
      });
    },
  }, testInput, h('div', { class: 'row' }, h('button', { type: 'submit', class: 'btn', text: '测试' })), testOut);

  const rereview = button('按新词表重新审核全部频道', async () => {
    await api('/api/admin/curation/rereview', { method: 'POST' });
    toast('已开始重新审核，完成后可在操作日志查看结果');
  });

  return {
    actions: [rereview],
    body: h('div', { class: 'stack' },
      panel('测试', testForm, { hint: '修改词表前后都可以用它确认效果。测试不会修改任何数据。' }),
      data.categories.map(categoryPanel)),
  };
}

// ---------------------------------------------------------------------------- audit

async function renderAudit() {
  const entries = await api('/api/admin/audit?limit=200');
  return {
    actions: [refreshButton()],
    body: dataTable({
      caption: '操作日志',
      rows: entries,
      empty: '还没有操作记录。',
      columns: [
        { label: '时间', render: (e) => time(e.created_at) },
        { label: '操作', render: (e) => LABELS.action[e.action] || e.action },
        { label: '对象', render: (e) => h('span', { class: 'mono wrap-anywhere', text: e.target || '—' }) },
        {
          label: '详情',
          render: (e) => {
            const text = JSON.stringify(e.detail);
            if (!text || text === '{}') return h('span', { class: 'muted', text: '—' });
            return text.length <= 100
              ? h('code', { class: 'wrap-anywhere', text })
              : h('details', {}, h('summary', { class: 'small', text: `${text.slice(0, 80)}…` }),
                h('code', { class: 'wrap-anywhere', text: JSON.stringify(e.detail, null, 1) }));
          },
        },
      ],
    }),
  };
}

// ============================================================================
// Shell, router, counts
// ============================================================================

const SECTIONS = [
  { id: 'overview', label: '概览', title: '概览', desc: '待处理事项、资金和索引状态一览。', render: renderOverview },
  { id: 'ads', label: '广告审核', countKey: 'pending_ad_reviews', title: '广告审核', desc: '用户通过 /newad 提交的广告审核通过后才会投放，按千次展示出价从推广金实时扣费。', render: renderAds },
  { id: 'withdrawals', label: '提现', countKey: 'pending_withdrawals', title: '提现', desc: '群主收益提现。申请时已冻结对应金额；线下打款后标记已打款，驳回会自动退回。', render: renderWithdrawals },
  { id: 'reports', label: '举报', countKey: 'open_reports', title: '举报', desc: '用户通过 /report 提交的举报。下架会删除全部索引并拉黑频道。', render: renderReports },
  { id: 'wallets', label: '钱包与流水', title: '钱包与流水', desc: '查询用户余额和流水，手动上分或扣减。每次调整都会写入流水和操作日志。', render: renderWallets },
  { id: 'content', label: '频道与下架', countKey: 'pending_peer_reviews', title: '频道与下架', desc: '检索已收录的频道，审核自动发现的频道，下架违规内容，管理黑名单。', render: renderContent },
  { id: 'crawler', label: '采集', title: '采集', desc: '投喂公开频道，查看采集队列和协议号状态。', render: renderCrawler },
  { id: 'analytics', label: '搜索分析', title: '搜索分析', desc: '搜索量趋势、热门词和零结果词。', render: renderAnalytics },
  { id: 'keywords', label: '违禁词', title: '违禁词', desc: '搜索过滤、内容入库和频道审核共用的词表。修改后立即生效，所有改动记入操作日志。', render: renderKeywords },
  { id: 'ranking', label: '排序调试', title: '排序调试', desc: '调整排序权重，并用真实查询查看每条结果的得分构成。', render: renderRanking },
  { id: 'audit', label: '操作日志', title: '操作日志', desc: '资金和内容治理操作的记录。', render: renderAudit },
];

function refreshButton() {
  return button('刷新', async () => { refreshCounts(); await renderRoute(); });
}

function parseRoute() {
  const raw = location.hash.replace(/^#\/?/, '');
  const [id, qs] = raw.split('?');
  const section = SECTIONS.find((sec) => sec.id === id) || SECTIONS[0];
  return { section, params: new URLSearchParams(qs || '') };
}

function pageHead(section, actions = []) {
  return h('div', { class: 'page-head' },
    h('div', {}, h('h1', { tabindex: '-1', text: section.title }), h('p', { text: section.desc })),
    actions.length ? h('div', { class: 'row' }, actions) : null);
}

let renderSeq = 0;
async function renderRoute({ focus = false } = {}) {
  const main = $('#main');
  if (!main) return;
  const { section, params } = parseRoute();
  for (const a of document.querySelectorAll('.nav a')) {
    if (a.dataset.section === section.id) a.setAttribute('aria-current', 'page');
    else a.removeAttribute('aria-current');
  }
  document.title = `${section.label} · 猫探运营后台`;
  const seq = ++renderSeq;
  if (focus || !main.childElementCount) main.replaceChildren(pageHead(section), h('p', { class: 'loading', text: '加载中…' }));
  try {
    const { body, actions = [] } = await section.render(params);
    if (seq !== renderSeq) return;
    main.replaceChildren(pageHead(section, actions), body);
  } catch (err) {
    if (seq !== renderSeq || err.status === 401) return;
    main.replaceChildren(pageHead(section), h('div', { class: 'error-panel' },
      h('p', { text: `加载失败：${errorMessage(err)}` }),
      h('button', { type: 'button', class: 'btn', text: '重试', onclick: () => renderRoute() })));
  }
  if (focus) $('#main h1')?.focus();
}

function updateCounts(finance) {
  for (const el of document.querySelectorAll('.nav [data-count]')) {
    const n = Number(finance[el.dataset.count] || 0);
    el.hidden = n === 0;
    el.replaceChildren(h('span', { class: 'sr-only', text: '，待处理 ' }), fmtNum(n));
  }
}

async function refreshCounts() {
  try {
    const ov = await api('/api/admin/overview');
    updateCounts(ov.finance);
  } catch { /* the page itself reports errors */ }
}

function renderShell() {
  const nav = h('nav', { class: 'nav', 'aria-label': '后台导航' },
    SECTIONS.map((sec) => h('a', { href: `#${sec.id}`, dataset: { section: sec.id } },
      h('span', { text: sec.label }),
      sec.countKey ? h('span', { class: 'count', hidden: true, dataset: { count: sec.countKey } }) : null)));
  const sidebar = h('aside', { class: 'sidebar' },
    h('div', { class: 'brand' }, h('b', { text: '猫探' }), h('span', { text: '运营后台' })),
    nav,
    h('div', { class: 'sidebar-foot' },
      h('a', { class: 'btn btn-quiet', href: '/feed', target: '_blank', rel: 'noopener', text: '打开热推页' }),
      h('button', {
        type: 'button', class: 'btn-quiet', text: '退出登录',
        onclick: () => { auth.clear(); renderLogin(); },
      })));
  $('#app').replaceChildren(h('div', { class: 'shell' }, sidebar, h('main', { class: 'main', id: 'main', tabindex: '-1' })));
}

function renderLogin(message = '') {
  const input = h('input', { type: 'password', id: 'login-token', name: 'token', required: true, autocomplete: 'current-password' });
  const remember = h('input', { type: 'checkbox', id: 'login-remember', checked: true });
  const error = h('p', { class: 'error', role: 'alert', text: message });
  const submit = h('button', { type: 'submit', class: 'btn btn-primary', text: '进入后台' });
  const form = h('form', {
    onsubmit: async (e) => {
      e.preventDefault();
      error.textContent = '';
      submit.disabled = true;
      try {
        const token = input.value.trim();
        const res = await fetch('/api/admin/overview', { headers: { 'x-admin-token': token } });
        if (res.status === 401) { error.textContent = '口令不正确。'; return; }
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        auth.set(token, remember.checked);
        start();
      } catch (err) {
        error.textContent = `无法连接后台：${err.message}`;
      } finally {
        submit.disabled = false;
      }
    },
  },
  h('h1', { text: '猫探运营后台' }),
  h('label', { class: 'field', for: 'login-token' }, h('span', { text: '管理口令' }), input),
  h('label', { class: 'check', for: 'login-remember' }, remember, '在这台设备上记住'),
  error,
  submit);
  $('#app').replaceChildren(h('main', { class: 'login' }, form));
  input.focus();
}

let routerBound = false;
function start() {
  renderShell();
  if (!routerBound) {
    window.addEventListener('hashchange', () => renderRoute({ focus: true }));
    setInterval(() => { if (document.visibilityState === 'visible' && auth.token && $('#main')) refreshCounts(); }, 60_000);
    routerBound = true;
  }
  renderRoute();
  refreshCounts();
}

if (auth.token) start();
else renderLogin();
