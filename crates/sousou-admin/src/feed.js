// 猫探热推流 Mini App.
//
// Everything rendered here is crawled, untrusted text: nodes are built with
// createElement/textContent only, and links pass through safeUrl(). The user's identity
// is never sent as a bare id; every request carries Telegram's signed initData, which
// the server verifies before personalising or recording anything.

const tg = window.Telegram && window.Telegram.WebApp;
const initData = (tg && tg.initData) || '';
let currentTab = 'foryou';

try {
  if (tg) {
    tg.ready();
    tg.expand();
  }
} catch (_) { /* outside Telegram */ }

function h(tag, props, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'text') el.textContent = v;
    else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v);
    else el.setAttribute(k, v === true ? '' : String(v));
  }
  for (const c of children.flat()) {
    if (c == null || c === false) continue;
    el.append(c instanceof Node ? c : String(c));
  }
  return el;
}

function safeUrl(raw) {
  try {
    const u = new URL(String(raw), location.origin);
    return u.protocol === 'https:' || u.protocol === 'http:' ? u.href : null;
  } catch {
    return null;
  }
}

function openLink(raw) {
  const url = safeUrl(raw);
  if (!url) return;
  if (tg && tg.openTelegramLink && url.startsWith('https://t.me/')) tg.openTelegramLink(url);
  else if (tg && tg.openLink) tg.openLink(url);
  else window.open(url, '_blank', 'noopener');
}

async function api(path, options = {}) {
  const res = await fetch(path, {
    ...options,
    headers: { 'Content-Type': 'application/json', 'X-Telegram-Init-Data': initData, ...(options.headers || {}) },
  });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return res.json();
}

function fmtDur(secs) {
  if (!secs) return '';
  const hh = Math.floor(secs / 3600);
  const mm = Math.floor((secs % 3600) / 60);
  const ss = secs % 60;
  const p = (n) => String(n).padStart(2, '0');
  return hh > 0 ? `${p(hh)}:${p(mm)}:${p(ss)}` : `${p(mm)}:${p(ss)}`;
}

function fmtSize(bytes) {
  if (!bytes) return '';
  if (bytes >= 1073741824) return `${(bytes / 1073741824).toFixed(2)} GB`;
  if (bytes >= 1048576) return `${(bytes / 1048576).toFixed(1)} MB`;
  return `${Math.round(bytes / 1024)} KB`;
}

function likeButton(d) {
  let liked = false;
  const base = Number(d.clicks) || 0;
  const btn = h('button', { type: 'button', class: 'act-btn', 'aria-pressed': 'false', text: `❤️ ${base}` });
  btn.addEventListener('click', async () => {
    if (liked) return;
    if (!initData) {
      if (tg && tg.showAlert) tg.showAlert('请在 Telegram 里打开后再点赞');
      return;
    }
    liked = true;
    btn.classList.add('liked');
    btn.setAttribute('aria-pressed', 'true');
    btn.textContent = `❤️ ${base + 1}`;
    try {
      await api('/api/feed/like', { method: 'POST', body: JSON.stringify({ doc_id: d.doc_id, doc_kind: d.doc_kind }) });
    } catch {
      liked = false;
      btn.classList.remove('liked');
      btn.setAttribute('aria-pressed', 'false');
      btn.textContent = `❤️ ${base}`;
    }
  });
  return btn;
}

function promotedPost(p) {
  const href = safeUrl(p.target_url);
  return h('article', { class: 'post' },
    h('div', { class: 'post-head' },
      h('div', { class: 'author' }, h('span', { text: `📢 ${p.advertiser}` })),
      h('span', { class: 'promoted', text: '推广 Promoted' })),
    h('div', { class: 'post-title', text: p.title }),
    href ? h('div', { class: 'actions' },
      h('a', { class: 'open-tg', href, target: '_blank', rel: 'noopener noreferrer', text: '👉 立即查看详情 ↗' })) : null);
}

function hitPost(hit) {
  const d = hit.document;
  const m = d.media_meta || {};
  const isVideo = d.doc_kind === 'video';
  const spec = [m.height >= 1080 ? '1080P+' : '', m.has_chinese_sub ? '🈵中字' : '', fmtSize(m.file_size_bytes)]
    .filter(Boolean).join(' · ');
  const open = h('button', { type: 'button', class: 'open-tg act-btn', text: '原帖 ↗', onclick: () => openLink(d.url) });

  return h('article', { class: 'post' },
    h('div', { class: 'post-head' },
      h('div', { class: 'author' },
        h('span', { text: d.peer_title }),
        h('span', { class: 'verified', title: 'TGCred 权威度', text: `✔ ${Number(hit.peer_tgcred || 0).toFixed(2)}` }),
        d.peer_username ? h('span', { class: 'handle', text: `@${d.peer_username}` }) : null),
      open),
    h('div', { class: 'post-title', text: d.title }),
    d.body ? h('div', { class: 'post-body', text: d.body }) : null,
    isVideo ? h('button', { type: 'button', class: 'media-card', onclick: () => openLink(d.url) },
      h('div', { class: 'play-btn', text: '▶' }),
      h('div', { class: 'media-hint', text: '点击跳转 Telegram 原频道播放' }),
      h('div', { class: 'media-badges' },
        h('span', { class: 'mbadge', text: `⏱ ${fmtDur(m.duration_secs) || '正片'}` }),
        h('span', { class: 'mbadge', text: spec || '视频' }))) : null,
    h('div', { class: 'actions' },
      likeButton(d),
      h('span', { class: 'act-btn', text: `🔁 ${Number(d.forwards) || 0}` }),
      h('span', { text: `👁 ${Number(d.views) || 0}` })));
}

function renderItems(hits, promoted) {
  const box = document.getElementById('timeline');
  const nodes = [];
  if (promoted) nodes.push(promotedPost(promoted));
  if (!hits.length) nodes.push(h('div', { class: 'empty', text: '暂无匹配内容，试试输入其他关键词' }));
  else nodes.push(...hits.map(hitPost));
  box.replaceChildren(...nodes);
}

function renderError() {
  document.getElementById('timeline').replaceChildren(h('div', { class: 'empty', text: '加载失败，下拉或稍后重试' }));
}

async function loadFeed() {
  try {
    const r = await api(`/api/feed?tab=${encodeURIComponent(currentTab)}`);
    renderItems(r.items || [], r.promoted);
  } catch {
    renderError();
  }
}

async function runSearch() {
  const q = document.getElementById('q-box').value.trim();
  if (!q) return loadFeed();
  try {
    const r = await api('/api/search/explain', { method: 'POST', body: JSON.stringify({ query: q, bot_profile: 'full_access' }) });
    renderItems(r.hits || [], r.top_ad);
  } catch {
    renderError();
  }
}

document.getElementById('q-box').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') runSearch();
});

for (const tab of document.querySelectorAll('.tab')) {
  tab.addEventListener('click', () => {
    currentTab = tab.dataset.tab;
    document.getElementById('q-box').value = '';
    for (const t of document.querySelectorAll('.tab')) {
      const active = t === tab;
      t.classList.toggle('active', active);
      t.setAttribute('aria-selected', String(active));
    }
    loadFeed();
  });
}

loadFeed();
