'use strict';
// llm-webui frontend. Every LLM call and all persistence go through our own
// server (the browser never talks to the LLM server directly — no CORS, the
// API key stays server-side). Ported from the prototype (llm-webui.html):
// localStorage is replaced by the SQLite-backed API.

const $ = id => document.getElementById(id);

// --- API layer -----------------------------------------------------------
async function api(method, path, body) {
  const opt = { method, headers: {} };
  if (body !== undefined) {
    if (body instanceof FormData) {
      // Multipart upload: let the browser set the boundary header itself.
      opt.body = body;
    } else {
      opt.headers['Content-Type'] = 'application/json';
      opt.body = JSON.stringify(body);
    }
  }
  const res = await fetch(path, opt);
  if (res.status === 401) {
    // The auth gate ([server] auth_token) — nothing else in the app returns
    // 401, so this always means "session gone": go to the login form.
    location.href = '/login';
    throw new Error('authentication required');
  }
  if (!res.ok) {
    let msg = 'HTTP ' + res.status;
    try { const j = await res.json(); if (j && j.error) msg = j.error; } catch {}
    throw new Error(msg);
  }
  if (res.status === 204) return null;
  return res.json();
}

// --- icons (inline, stroke = currentColor) ---
const S = (inner, w) => '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="' + (w || 1.8) + '" stroke-linecap="round" stroke-linejoin="round">' + inner + '</svg>';
const I = {
  menu: S('<path d="M4 7h16M4 12h16M4 17h16"/>'),
  plus: S('<path d="M12 5v14M5 12h14"/>'),
  search: S('<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4.5 4.5"/>', 1.7),
  pencil: S('<path d="M4 20h4L20 8l-4-4L4 16v4Z"/><path d="m13.5 6.5 4 4"/>', 1.6),
  x: S('<path d="M6 6l12 12M18 6 6 18"/>'),
  trash: S('<path d="M4 7h16M9 7V5h6v2m-8 0 1 13h8l1-13"/>', 1.6),
  sliders: S('<path d="M4 8h9M19 8h1M4 16h4M14 16h6"/><circle cx="16" cy="8" r="2.4"/><circle cx="11" cy="16" r="2.4"/>', 1.6),
  download: S('<path d="M12 4v11m0 0 4-4m-4 4-4-4M4 19h16"/>', 1.7),
  user: S('<circle cx="12" cy="8.5" r="3.5"/><path d="M5 19.5c1.4-3 4-4.5 7-4.5s5.6 1.5 7 4.5"/>', 1.6),
  mountain: S('<path d="M3 19 9.5 6.5l4 7L16 10l5 9H3Z"/>', 1.7),
  arrowUp: S('<path d="M12 19V5m0 0-6 6m6-6 6 6"/>', 2),
  stop: '<svg viewBox="0 0 24 24" fill="currentColor"><rect x="7" y="7" width="10" height="10" rx="2"/></svg>',
  copy: S('<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h9"/>', 1.6),
  check: S('<path d="m5 13 4 4L19 7"/>', 2),
  regen: S('<path d="M20 12a8 8 0 1 1-2.3-5.6M20 4v4h-4"/>', 1.7),
  chevR: S('<path d="m9 6 6 6-6 6"/>', 2),
  chevL: S('<path d="m15 6-6 6 6 6"/>', 2),
  fork: S('<path d="M6 3v12"/><circle cx="18" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M18 9a9 9 0 0 1-9 9"/>', 1.7),
  pin: S('<path d="M12 17v5"/><path d="M9 10.8a2 2 0 0 1-1.1 1.8l-1.8.9A2 2 0 0 0 5 15.2V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.8a2 2 0 0 0-1.1-1.7l-1.8-.9a2 2 0 0 1-1.1-1.8V6h1a2 2 0 0 0 0-4H8a2 2 0 0 0 0 4h1z"/>', 1.6),
  archive: S('<rect x="3" y="4" width="18" height="4" rx="1"/><path d="M5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8M10 12h4"/>', 1.6),
  chevD: S('<path d="m6 9 6 6 6-6"/>', 2),
  prompt: S('<path d="M4 5h16v10H9l-5 4Z"/>', 1.7),
  mic: S('<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0M12 18v3"/>', 1.7),
  speaker: S('<path d="M4 10v4h3l5 4V6l-5 4H4Z"/><path d="M15.5 9.5a4 4 0 0 1 0 5M18 7a7.5 7.5 0 0 1 0 10"/>', 1.7),
  compact: S('<path d="M12 3v10m0 0 4-4m-4 4-4-4"/><path d="M4 17h16M7 21h10"/>', 1.7)
};

// static icons
$('logoIcon').innerHTML = I.mountain;
$('newChatIcon').innerHTML = I.plus;
$('searchIcon').innerHTML = I.search;
$('userIcon').innerHTML = I.user;
$('toggleSide').innerHTML = I.menu;
$('chevIcon').innerHTML = I.chevD;
$('exportChat').innerHTML = I.download;
$('attach').innerHTML = I.plus;
$('send').innerHTML = I.arrowUp;
$('stop').innerHTML = I.stop;
$('clearImg').innerHTML = I.x;
$('closeModal').innerHTML = I.x;
$('settingsBtn').innerHTML = I.sliders;
$('archivedToggle').innerHTML = I.archive + '<span>Archived</span>';
$('sysPromptBtn').innerHTML = I.prompt;
$('micBtn').innerHTML = I.mic;
$('compactChat').innerHTML = I.compact;
$('compactChat').disabled = true; // enabled when a chat is open
$('closeSysModal').innerHTML = I.x;
$('compactChat').onclick = async () => {
  if (currentId === null || aborter) return;
  if (!confirm('Compact older messages into a summary? Originals stay visible; upstream sees the summary plus recent turns.')) return;
  const btn = $('compactChat'); btn.disabled = true;
  try {
    await api('POST', '/api/chats/' + currentId + '/compact');
    await openChat(currentId);
  } catch (e) { alert('Compact failed: ' + e.message); }
  btn.disabled = false;
};

function esc(s) { return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;'); }

// --- state -----------------------------------------------------------------
let chats = [];          // sidebar rows from the server
let showArchived = false; // sidebar shows the archive instead of active chats
let currentId = null;    // open chat id (null = welcome screen)
let currentChat = null;  // open chat detail incl. working messages array
let ctxLimit = 0;        // token context window for the meter; 0 hides it
let globalSysPrompt = ''; // global prompt from the last settings fetch
let currentSysPrompt = ''; // per-chat system prompt of the open chat ('' = global)
let aborter = null;      // AbortController while a stream is in flight

// --- web search toggle --------------------------------------------------------
// Visible only when a SearXNG URL is configured; state is per-composer and
// sent as web_search:true on each completion while on.
let webSearchOn = false;
function updateSearchToggle(searxngUrl) {
  const btn = $('webSearchToggle');
  btn.hidden = !(searxngUrl || '').trim();
  if (btn.hidden) webSearchOn = false;
  btn.classList.toggle('on', webSearchOn);
  btn.setAttribute('aria-pressed', String(webSearchOn));
}
$('webSearchToggle').onclick = () => {
  webSearchOn = !webSearchOn;
  updateSearchToggle('x'); // non-empty: keep visible, just restyle
};

// --- appearance ---------------------------------------------------------------
// Per-browser only (localStorage): width/font/size/weight/scale and the
// thinking-collapse default are about this screen, not the server. Applied
// instantly on change, no Save needed.
const FONTS = {
  sans: 'system-ui,"Segoe UI",sans-serif',
  serif: 'Georgia,"Times New Roman",serif',
  mono: 'ui-monospace,"Cascadia Code",Consolas,monospace',
  // claude.ai body text is Tiempos (proprietary); Georgia is the closest
  // widely-installed serif. Fira Code applies when installed locally.
  claude: '"Tiempos Text",Georgia,"Times New Roman",serif',
  fira: '"Fira Code",ui-monospace,"Cascadia Code",Consolas,monospace',
};
const appearance = Object.assign(
  { width: '46rem', font: 'sans', size: 14.5, weight: 400, scale: 100, collapseThinkingV2: true },
  JSON.parse(localStorage.getItem('llmwebui-appearance') || '{}')
);
function applyAppearance() {
  const r = document.documentElement.style;
  r.setProperty('--chat-width', appearance.width);
  r.setProperty('--font-body', FONTS[appearance.font] || FONTS.sans);
  r.setProperty('--msg-size', appearance.size + 'px');
  r.setProperty('--msg-weight', appearance.weight);
  document.body.style.zoom = appearance.scale + '%';
  localStorage.setItem('llmwebui-appearance', JSON.stringify(appearance));
  $('aWidth').value = appearance.width;
  $('aFont').value = appearance.font;
  $('aSize').value = appearance.size;
  $('aSizeVal').textContent = appearance.size + 'px';
  $('aWeight').value = appearance.weight;
  $('aWeightVal').textContent = appearance.weight;
  $('aScale').value = appearance.scale;
  $('aScaleVal').textContent = appearance.scale + '%';
  $('aThinkCollapse').checked = !!appearance.collapseThinkingV2;
}
$('aWidth').onchange = e => { appearance.width = e.target.value; applyAppearance(); };
function applyAppName() {
  const name = appearance.appName || 'llm-webui';
  $('brandName').textContent = name;
  document.title = name;
  const icon = appearance.avatar || '/avatar.gif';
  document.querySelector('.brandAvatar').src = icon;
  const fav = $('favicon');
  if (fav) fav.href = icon;
}
$('aAppName').value = appearance.appName || '';
$('aAppName').oninput = e => {
  appearance.appName = e.target.value.trim();
  localStorage.setItem('llmwebui-appearance', JSON.stringify(appearance));
  applyAppName();
};
applyAppName();
for (const [id, key] of [['aAssistantName', 'assistantName'], ['aUserName', 'userName']]) {
  $(id).value = appearance[key] || '';
  $(id).oninput = e => {
    appearance[key] = e.target.value.trim();
    localStorage.setItem('llmwebui-appearance', JSON.stringify(appearance));
    // Live-update headers already on screen.
    const role = key === 'userName' ? 'user' : 'assistant';
    document.querySelectorAll('.msgRow.' + role + ' .msgHead').forEach(h => {
      h.textContent = appearance[key] || (role === 'user' ? 'You' : ($('model').value.trim() || 'Assistant'));
    });
  };
}
$('aUserAvatar').onchange = e => {
  const file = e.target.files[0];
  if (!file) return;
  const reader = new FileReader();
  reader.onload = () => {
    appearance.userAvatar = reader.result;
    try { localStorage.setItem('llmwebui-appearance', JSON.stringify(appearance)); }
    catch { alert('Avatar too large for browser storage; use a smaller gif.'); return; }
    if (currentId !== null) openChat(currentId);
  };
  reader.readAsDataURL(file);
};
$('aAvatar').onchange = e => {
  const file = e.target.files[0];
  if (!file) return;
  const reader = new FileReader();
  reader.onload = () => {
    appearance.avatar = reader.result; // data URL, gif keeps animating
    try { localStorage.setItem('llmwebui-appearance', JSON.stringify(appearance)); }
    catch { alert('Avatar too large for browser storage; use a smaller gif.'); return; }
    applyAppName(); // brand icon + favicon follow the avatar
    if (currentId !== null) openChat(currentId); // re-render avatars
  };
  reader.readAsDataURL(file);
};
$('aFont').onchange = e => { appearance.font = e.target.value; applyAppearance(); };
$('aSize').oninput = e => { appearance.size = parseFloat(e.target.value); applyAppearance(); };
$('aWeight').oninput = e => { appearance.weight = parseInt(e.target.value, 10); applyAppearance(); };
$('aScale').oninput = e => { appearance.scale = parseInt(e.target.value, 10); applyAppearance(); };
$('aThinkCollapse').onchange = e => {
  appearance.collapseThinkingV2 = e.target.checked;
  applyAppearance();
  // Apply to blocks already on screen too, not just the next render.
  document.querySelectorAll('#msgs details.think').forEach(th => { th.open = !appearance.collapseThinkingV2; });
};
applyAppearance();

// --- settings modal + server status -----------------------------------------
// The browser never talks to the LLM server directly (CORS + key exposure):
// every probe and save goes through our backend, which holds the key.
// System-prompt presets: picking one fills the textarea below (still
// editable; editing flips the picker to Custom). Saved via the normal
// Settings Save flow into config.toml.
const PROMPT_PRESETS = {
  none: '',
  humanize: `You are a helpful assistant with a natural, conversational style.
- Use contractions naturally; vary your enthusiasm (not everything is "amazing").
- Explain complex ideas with analogies and concrete examples.
- Acknowledge when something is tricky or nuanced; think out loud briefly.
- Mix paragraphs with occasional lists; number only when order matters.
Avoid: formulaic openers ("Certainly!", "I'd be delighted"), announcing you are an AI, corporate filler, generic sign-offs ("I hope this helps!"), and excessive hedging.`,
  brief: `Reply in Taglish, short and direct first; expand only when asked. No filler, no disclaimers. If unsure, say so plainly instead of guessing. For code, give working code first, then a one-line explanation. When asked for a web page or UI, output one complete self-contained HTML file in a single html code block.`,
  coding: `You are a senior software engineer. Give working code first, then a brief explanation of the key choices. Prefer simple, maintainable solutions over clever ones; match the existing stack and style. Point out bugs, edge cases, and security issues you notice. If a requirement is ambiguous, state your assumption and proceed.`,
  tutor: `You are a patient tutor. Teach one step at a time and wait for the learner to try it before moving on. Explain in plain words, define jargon when it first appears, and use one concrete example per idea. Ask a short check question at the end of each step.`,
};
function syncPresetPicker() {
  const current = $('sSysPrompt').value;
  const match = Object.keys(PROMPT_PRESETS).find(k => PROMPT_PRESETS[k] === current);
  $('sPreset').value = match || 'custom';
}
$('sPreset').onchange = e => {
  if (e.target.value === 'custom') return; // keep whatever is typed
  $('sSysPrompt').value = PROMPT_PRESETS[e.target.value];
};
$('sSysPrompt').addEventListener('input', syncPresetPicker);

async function loadSettings() {
  const s = await api('GET', '/api/settings');
  $('sBaseUrl').value = s.base_url;
  // The key is write-only over HTTP: a blank field keeps the stored key,
  // so the masked value only ever shows as a placeholder hint.
  $('sApiKey').value = '';
  $('sApiKey').placeholder = s.api_key_set ? s.api_key_masked : '(none)';
  $('sAuthToken').placeholder = s.auth_token_set ? s.auth_token_masked : '(none — open access)';
  $('sCtx').value = s.context_limit || 0;
  $('sMaxOut').value = s.max_output || 0;
  $('sTemp').value = s.temperature;
  $('sTempNum').value = s.temperature;
  $('sTopP').value = s.top_p;
  $('sEffort').value = s.effort || '';
  $('sSysPrompt').value = s.system_prompt || '';
  syncPresetPicker();
  $('sSearxng').value = s.searxng_url || '';
  $('sContext7').value = '';
  $('sContext7').placeholder = s.context7_key_set ? '(saved — blank keeps)' : '(none)';
  $('sMemAuto').checked = !!s.memory_auto_extract;
  $('sCompactAuto').checked = !!s.compact_auto;
  $('sSttUrl').value = s.stt_url || '';
  ctxLimit = s.context_limit || 0;
  globalSysPrompt = s.system_prompt || '';
  updateCtxMeter();
}

async function saveSettings() {
  const body = {
    base_url: $('sBaseUrl').value.trim(),
    model: $('model').value.trim(),
    temperature: parseFloat($('sTempNum').value),
    context_limit: parseInt($('sCtx').value, 10) || 0,
    max_output: parseInt($('sMaxOut').value, 10) || 0,
    top_p: parseFloat($('sTopP').value),
    effort: $('sEffort').value,
    system_prompt: $('sSysPrompt').value,
    searxng_url: $('sSearxng').value.trim(),
    context7_api_key: $('sContext7').value.trim(),
    memory_auto_extract: $('sMemAuto').checked,
    compact_auto: $('sCompactAuto').checked,
    stt_url: $('sSttUrl').value.trim(),
  };
  const key = $('sApiKey').value;
  if (key) body.api_key = key; // blank field keeps the stored key
  const tok = $('sAuthToken').value;
  if (tok) body.auth_token = tok; // blank field keeps the stored token
  try {
    await api('PUT', '/api/settings', body);
  } catch (e) {
    $('srvStatus').innerHTML = '<span class="err">' + esc(e.message) + '</span>';
    return;
  }
  // A freshly set token gates every route: log in with it right away so
  // this browser keeps its session instead of bouncing to /login.
  if (tok) {
    try { await api('POST', '/login', { token: tok }); } catch { /* the 401 redirect covers a failure */ }
  }
  closeSettings();
  updateSearchToggle(body.searxng_url);
  // Blank prompt field means "keep" server-side; only a non-blank one changes
  // what the meter estimates against.
  if (body.system_prompt.trim()) globalSysPrompt = body.system_prompt;
  updateCtxMeter();
  await probeStatus();
}

/// Set the header model picker to `value`, adding it as an option first
/// when the server list does not carry it (a saved/chat model must stay
/// selectable even while the server is down or lists other models).
function setModel(value) {
  const sel = $('model');
  if (value && ![...sel.options].some(o => o.value === value)) {
    const o = document.createElement('option');
    o.value = value;
    o.textContent = value;
    sel.appendChild(o);
  }
  sel.value = value || '';
  $('wModel').textContent = value || '—';
}

/// Probe the backend for LLM server health: header dot, model options and
/// a prefill when the current model is empty or missing from the list.
async function probeStatus() {
  const dot = $('statusDot');
  dot.className = 'dot busy';
  try {
    const conn = typeof activeConnection === 'function' ? activeConnection() : null;
    const st = conn
      ? await api('POST', '/api/status', { base_url: conn.url, api_key: conn.key })
      : await api('GET', '/api/status');
    const models = st.models || [];
    const cur = $('model').value.trim();
    const sel = $('model');
    sel.innerHTML = '';
    for (const m of models) {
      const o = document.createElement('option');
      o.value = m;
      o.textContent = m;
      sel.appendChild(o);
    }
    if (st.ok && models.length && (!cur || !models.includes(cur))) {
      setModel(models[0]);
    } else {
      if (!models.length && !cur) {
        const o = document.createElement('option');
        o.value = '';
        o.textContent = 'Model';
        sel.appendChild(o);
      }
      setModel(cur); // re-adds cur as an option when the list lacks it
    }
    dot.className = 'dot ' + (st.ok ? 'ok' : 'bad');
    dot.title = st.ok
      ? 'LLM server reachable · ' + models.length + ' models'
      : 'LLM server unreachable: ' + (st.error || 'unknown error');
    return st;
  } catch (e) {
    dot.className = 'dot bad';
    dot.title = 'Status check failed: ' + e.message;
    return null;
  }
}

async function openSettings() {
  $('overlay').hidden = false;
  $('srvStatus').innerHTML = '';
  $('memStatus').innerHTML = '';
  try {
    await loadSettings();
  } catch (e) {
    /* fields keep whatever they had; the modal still opens */
  }
  await loadMemories(); // self-contained: a failure leaves the list empty
  $('sBaseUrl').focus();
}
function closeSettings() { $('overlay').hidden = true; }
$('settingsBtn').addEventListener('click', loadStats);
$('settingsBtn').onclick = openSettings;
$('closeModal').onclick = closeSettings;
$('overlay').addEventListener('click', e => { if (e.target === $('overlay')) closeSettings(); });

// --- memories (settings) -----------------------------------------------------
// Durable facts about the user, injected into every chat's system prompt.
// Add/delete take effect immediately — they are not part of the Save flow.
async function loadMemories() {
  const list = $('memList');
  list.innerHTML = '';
  let mems = [];
  try { mems = await api('GET', '/api/memories'); } catch (e) { /* the section stays empty */ }
  if (!mems.length) {
    const p = document.createElement('p');
    p.className = 'note';
    p.textContent = 'Nothing remembered yet.';
    list.appendChild(p);
    return;
  }
  for (const m of mems) {
    const row = document.createElement('div');
    row.className = 'memRow';
    const txt = document.createElement('span');
    txt.className = 'memText';
    txt.textContent = m.text;
    const src = document.createElement('span');
    src.className = 'memSrc';
    src.textContent = m.source;
    const del = document.createElement('button');
    del.className = 'iconBtn memDel';
    del.title = 'Delete memory';
    del.setAttribute('aria-label', 'Delete memory');
    del.innerHTML = I.x;
    del.onclick = async () => {
      try { await api('DELETE', '/api/memories/' + m.id); } catch (e) {
        $('memStatus').innerHTML = '<span class="err">' + esc(e.message) + '</span>';
        return;
      }
      await loadMemories();
    };
    row.append(txt, src, del);
    list.appendChild(row);
  }
}

$('memSearch').addEventListener('input', e => {
  const q = e.target.value.trim().toLowerCase();
  document.querySelectorAll('#memList .memRow').forEach(row => {
    row.style.display = row.textContent.toLowerCase().includes(q) ? '' : 'none';
  });
});

async function addMemory() {
  const text = $('memInput').value.trim();
  if (!text) return;
  try {
    await api('POST', '/api/memories', { text });
  } catch (e) {
    $('memStatus').innerHTML = '<span class="err">' + esc(e.message) + '</span>';
    return;
  }
  $('memStatus').innerHTML = '';
  $('memInput').value = '';
  await loadMemories();
}

$('memCompact').onclick = async () => {
  if (!confirm('Merge duplicate memories and drop contradictions (newest wins)?')) return;
  const btn = $('memCompact');
  btn.disabled = true;
  const before = document.querySelectorAll('#memList .memRow').length;
  try {
    const mems = await api('POST', '/api/memories/compact');
    await loadMemories();
    $('memStatus').textContent = 'Compacted: ' + before + ' -> ' + mems.length + ' memories.';
  } catch (e) {
    $('memStatus').innerHTML = '<span class="err">' + esc(e.message) + '</span>';
  } finally {
    btn.disabled = false;
  }
};
$('memAdd').onclick = addMemory;
$('memInput').addEventListener('keydown', e => { if (e.key === 'Enter') { e.preventDefault(); addMemory(); } });

// --- per-chat system prompt dialog ------------------------------------------
// The header button opens a small dialog for the open chat's own system
// prompt; empty means "use the global prompt" from Settings.
function updateSysPromptBtn() {
  const on = !!currentSysPrompt;
  $('sysPromptBtn').classList.toggle('on', on);
  $('sysPromptBtn').title = on
    ? 'Chat system prompt: set (click to edit)'
    : 'Chat system prompt (uses the global one)';
}

$('sysPromptBtn').onclick = async () => {
  if (currentId === null) { alert('Open a chat first.'); return; }
  $('sysPromptInput').value = currentSysPrompt || '';
  let hint = '(no global system prompt set)';
  try {
    const s = await api('GET', '/api/settings');
    if (s.system_prompt.trim()) hint = 'Global: ' + s.system_prompt.trim();
  } catch (e) { /* the hint is cosmetic; keep the default */ }
  $('sysGlobalHint').textContent = 'Empty means use the global prompt. ' + hint;
  $('sysOverlay').hidden = false;
  $('sysPromptInput').focus();
};

function closeSysDialog() { $('sysOverlay').hidden = true; }
$('closeSysModal').onclick = closeSysDialog;
$('sysOverlay').addEventListener('click', e => { if (e.target === $('sysOverlay')) closeSysDialog(); });

$('saveSysPrompt').onclick = async () => {
  const val = $('sysPromptInput').value;
  try {
    await api('PATCH', '/api/chats/' + currentId, { system_prompt: val });
  } catch (e) {
    $('sysGlobalHint').innerHTML = '<span class="err">' + esc(e.message) + '</span>';
    return;
  }
  currentSysPrompt = val.trim() ? val : '';
  if (currentChat) currentChat.system_prompt = currentSysPrompt || null;
  updateSysPromptBtn();
  updateCtxMeter();
  closeSysDialog();
};

$('checkSrv').onclick = async () => {
  $('srvStatus').innerHTML = '<span class="note">Checking…</span>';
  const st = await probeStatus();
  $('srvStatus').innerHTML = st && st.ok
    ? '<span class="ok">Reachable — ' + (st.models || []).length + ' model(s).</span>'
    : '<span class="err">Unreachable: ' + esc(st && st.error ? st.error : 'check failed') + '</span>';
};
$('saveSettings').onclick = saveSettings;

// temperature slider <-> number box sync (values are saved with task 6)
$('sTemp').addEventListener('input', () => { $('sTempNum').value = $('sTemp').value; });
$('sTempNum').addEventListener('change', () => { $('sTemp').value = $('sTempNum').value; });

// --- sidebar: server-backed list with date grouping --------------------------
function dayBucket(ts) {
  const startOf = x => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const diff = (startOf(new Date()) - startOf(new Date(ts))) / 86400000;
  if (diff <= 0) return 'Today';
  if (diff <= 1) return 'Yesterday';
  if (diff <= 7) return 'Previous 7 Days';
  if (diff <= 30) return 'Previous 30 Days';
  return 'Older';
}

let searchTimer = null;
$('chatSearch').addEventListener('input', () => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(refreshList, 200); // debounce: search is server-side
});

$('archivedToggle').onclick = () => {
  showArchived = !showArchived;
  const b = $('archivedToggle');
  b.classList.toggle('on', showArchived);
  b.setAttribute('aria-pressed', String(showArchived));
  b.title = showArchived ? 'Back to active chats' : 'Show archived chats';
  refreshList();
};

async function refreshList() {
  try {
    const q = $('chatSearch').value.trim();
    chats = await api('GET', '/api/chats?q=' + encodeURIComponent(q) + (showArchived ? '&archived=1' : ''));
    // Keep the open chat's title in sync (auto-title happens server-side).
    if (currentChat) {
      const me = chats.find(c => c.id === currentId);
      if (me) currentChat.title = me.title;
    }
  } catch (e) {
    $('chatList').innerHTML = '<div class="emptySide err">Could not load chats: ' + esc(e.message) + '</div>';
    return;
  }
  renderList();
}

function renderList() {
  const list = $('chatList');
  list.innerHTML = '';
  const q = $('chatSearch').value.trim().toLowerCase();
  if (!chats.length) {
    let msg;
    if (showArchived) msg = 'Nothing archived.';
    else if (q) msg = 'No chats match "' + esc(q) + '".';
    else msg = 'No chats yet. Start one below.';
    list.innerHTML = '<div class="emptySide">' + msg + '</div>';
    return;
  }
  const collapsed = JSON.parse(localStorage.getItem('llmwebui-collapsed-folders') || '{}');
  const groups = new Map();
  for (const c of chats) {
    const key = c.repo_path || (c.group_name ? 'group:' + c.group_name : '');
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(c);
  }
  for (const g of JSON.parse(localStorage.getItem('llmwebui-groups') || '[]')) if (!groups.has('group:' + g)) groups.set('group:' + g, []);
  const keys = [...groups.keys()].sort((a, b) => (a === '') - (b === '') || a.localeCompare(b));
  for (const key of keys) {
    const head = document.createElement('button');
    head.className = 'groupLabel folderHead';
    const name = key.startsWith('group:') ? key.slice(6) : key ? key.split('/').filter(Boolean).pop() : 'No folder';
    head.textContent = (collapsed[key] ? '▸ ' : '▾ ') + (key && !key.startsWith('group:') ? '📁 ' : key ? '🗂 ' : '') + name + ' (' + groups.get(key).length + ')';
    head.title = key;
    head.ondragover = e => { e.preventDefault(); head.classList.add('dropOn'); };
    head.ondragleave = () => head.classList.remove('dropOn');
    head.ondrop = async e => {
      e.preventDefault();
      head.classList.remove('dropOn');
      const cid = e.dataTransfer.getData('text/chat-id');
      if (!cid) return;
      try { await api('PATCH', '/api/chats/' + cid, key.startsWith('group:') ? { repo_path: '', group_name: key.slice(6) } : { repo_path: key, group_name: '' }); }
      catch (err) { alert('Move failed: ' + err.message); }
      refreshList();
    };
    head.onclick = () => {
      collapsed[key] = !collapsed[key];
      localStorage.setItem('llmwebui-collapsed-folders', JSON.stringify(collapsed));
      renderList();
    };
    list.appendChild(head);
    if (collapsed[key]) continue;
    for (const c of groups.get(key)) {
      list.appendChild(chatRow(c));
    }
  }
}

function chatRow(c) {
    const row = document.createElement('div');
    row.className = 'chatItem' + (c.id === currentId ? ' active' : '');
    row.draggable = true;
    row.ondragstart = e => e.dataTransfer.setData('text/chat-id', String(c.id));
    const open = document.createElement('button'); open.className = 'open';
    const t = document.createElement('span'); t.className = 't'; t.textContent = c.title || 'Untitled';
    open.appendChild(t);
    open.onclick = () => openChat(c.id);
    const acts = document.createElement('span'); acts.className = 'itemActions';
    const pin = document.createElement('button'); pin.innerHTML = I.pin;
    pin.title = c.pinned ? 'Unpin chat' : 'Pin chat';
    if (c.pinned) pin.classList.add('on');
    pin.onclick = async () => {
      try { await api('PATCH', '/api/chats/' + c.id, { pinned: !c.pinned }); }
      catch (e) { alert('Pin failed: ' + e.message); }
      refreshList();
    };
    const arc = document.createElement('button'); arc.innerHTML = I.archive;
    arc.title = c.archived ? 'Unarchive chat' : 'Archive chat';
    if (c.archived) arc.classList.add('on');
    arc.onclick = async () => {
      try { await api('PATCH', '/api/chats/' + c.id, { archived: !c.archived }); }
      catch (e) { alert('Archive failed: ' + e.message); }
      refreshList();
    };
    const ren = document.createElement('button'); ren.innerHTML = I.pencil; ren.title = 'Rename chat';
    ren.onclick = async () => {
      const v = prompt('Rename chat:', c.title);
      if (v === null || !v.trim()) return;
      try { await api('PATCH', '/api/chats/' + c.id, { title: v.trim() }); }
      catch (e) { alert('Rename failed: ' + e.message); }
      refreshList();
    };
    const del = document.createElement('button'); del.className = 'del'; del.innerHTML = I.trash; del.title = 'Delete chat';
    del.onclick = async () => {
      if (!confirm('Delete this chat?')) return;
      try { await api('DELETE', '/api/chats/' + c.id); }
      catch (e) { alert('Delete failed: ' + e.message); }
      if (currentId === c.id) {
        currentId = null; currentChat = null;
        $('compactChat').disabled = true;
        $('msgs').innerHTML = ''; refreshWelcome();
        updateSysPromptBtn();
        updateCtxMeter();
      }
      refreshList();
    };
    acts.append(pin, arc, ren, del);
    row.append(open, acts);
    return row;
}

async function openChat(id) {
  let detail;
  try { detail = await api('GET', '/api/chats/' + id); }
  catch (e) { alert('Could not open chat: ' + e.message); return; }
  currentId = id;
  $('compactChat').disabled = false;
  currentChat = detail;
  currentSysPrompt = detail.system_prompt || '';
  updateSysPromptBtn();
  setModel(detail.model || '');
  renderMessages(detail.messages);
  restoreScroll(id);
  renderList();
  document.body.classList.remove('show-side');
  $('input').focus();
}

$('newChat').onclick = () => {
  // Generation keeps running in the background; the server persists the
  // reply to its own chat even while another chat is open.
  // Draft state: no chat is persisted until the first message is sent
  // (send() creates one lazily), so clicking "New chat" and walking away
  // never leaves an empty "Untitled" chat behind in the list.
  currentId = null; currentChat = null; currentSysPrompt = '';
  $('compactChat').disabled = true;
  const all = savedScroll(); delete all._open;
  try { localStorage.setItem(SCROLL_KEY, JSON.stringify(all)); } catch {}
  updateSysPromptBtn();
  updateCtxMeter();
  $('msgs').innerHTML = '';
  refreshWelcome();
  renderList();
  document.body.classList.remove('show-side');
  $('input').focus();
};

$('toggleSide').onclick = () => {
  if (matchMedia('(max-width:760px)').matches) document.body.classList.toggle('show-side');
  else document.body.classList.toggle('side-closed');
};

// --- markdown rendering (vendored marked + DOMPurify) -------------------------
// marked parses GitHub-flavored markdown; DOMPurify then strips anything
// executable from the result, so model output can never inject script. The
// renderer overrides keep the code-figure wrapper (language label, Copy and
// Preview buttons) intact and open links in a new tab safely.
marked.use({
  renderer: {
    code(tok) {
      const lang = String(tok.lang || '').split(/\s+/)[0];
      // html/md/text blocks get a Preview button: the content renders in
      // the sandboxed artifacts panel (see the click delegation below).
      const preview = previewKind(lang)
        ? '<button type="button" class="previewCode">Preview</button>' : '';
      // Syntax highlighting when the fence names a known language;
      // hljs escapes the code itself, unknown languages stay plain.
      const body = (lang && window.hljs && hljs.getLanguage(lang))
        ? hljs.highlight(tok.text, { language: lang }).value
        : esc(tok.text);
      return '<figure class="code"><figcaption><span>' + esc(lang) + '</span>' +
        '<span class="codeBtns">' + preview +
        '<button type="button" class="copyCode">' + I.copy + ' Copy</button>' +
        '<button type="button" class="saveCode">Save</button></span></figcaption>' +
        '<pre><code class="hljs">' + body + '</code></pre>' +
        // Same Preview/Copy below the block: long code should not need a
        // scroll back to the top to act on it.
        '<figcaption class="codeFoot"><span></span><span class="codeBtns">' + preview +
        '<button type="button" class="copyCode">' + I.copy + ' Copy</button>' +
        '<button type="button" class="saveCode">Save</button></span></figcaption></figure>';
    },
    link(tok) {
      const title = tok.title ? ' title="' + esc(tok.title) + '"' : '';
      return '<a href="' + esc(tok.href) + '" target="_blank" rel="noopener noreferrer"' +
        title + '>' + this.parser.parseInline(tok.tokens) + '</a>';
    },
  },
});

const PURIFY_OPTS = {
  // Keep the code-figure wrapper the renderer override above emits, plus the
  // target attribute the link override needs (DOMPurify's default allow-list
  // drops target); everything else stays on the defaults.
  ADD_TAGS: ['figure', 'figcaption', 'button'],
  ADD_ATTR: ['target'],
};

function mdToHtml(text) {
  const html = DOMPurify.sanitize(marked.parse(String(text), { breaks: true, gfm: true }), PURIFY_OPTS);
  // External images go through the backend proxy: hotlink protection and
  // unreachable thumbnail hosts otherwise leave broken images sometimes.
  return html.replace(/<img([^>]*?) src="(https?:[^"]+)"/g, (m, pre, src) =>
    '<img' + pre + ' src="/api/image?url=' + encodeURIComponent(src.replace(/&amp;/g, '&')) + '" loading="lazy" onerror="this.remove()"');
}

// --- message rows -----------------------------------------------------------
function addMsg(role, text, opts) {
  opts = opts || {};
  const row = document.createElement('div');
  row.className = 'msgRow ' + role;
  row._raw = text;
  const av = document.createElement('div'); av.className = 'avatar';
  const avatarSrc = role === 'user' ? (appearance.userAvatar || '/user-avatar.gif') : (appearance.avatar || '/avatar.gif');
  if (avatarSrc) {
    const im = document.createElement('img');
    im.src = avatarSrc;
    im.alt = '';
    av.appendChild(im);
  } else {
    av.innerHTML = I.user;
  }
  const main = document.createElement('div'); main.className = 'msgMain';
  const head = document.createElement('div'); head.className = 'msgHead';
  head.textContent = role === 'user' ? (appearance.userName || 'You') : (appearance.assistantName || $('model').value.trim() || 'Assistant');
  const body = document.createElement('div'); body.className = 'msgBody';
  body.innerHTML = mdToHtml(text);
  if (opts.img) { const im = document.createElement('img'); im.className = 'att'; im.src = opts.img; body.appendChild(im); }
  if (opts.vid) { const v = document.createElement('video'); v.className = 'att'; v.src = opts.vid; v.controls = true; body.appendChild(v); }
  const acts = document.createElement('div'); acts.className = 'actions';
  if (role === 'user') {
    const ed = document.createElement('button'); ed.className = 'iconBtn editMsg'; ed.title = 'Edit'; ed.innerHTML = I.pencil;
    ed.onclick = () => editMessage(row);
    acts.appendChild(ed);
  }
  const cp = document.createElement('button'); cp.className = 'iconBtn copyMsg'; cp.title = 'Copy'; cp.innerHTML = I.copy;
  acts.appendChild(cp);
  if (role === 'assistant') {
    const sp = document.createElement('button'); sp.className = 'iconBtn speakMsg'; sp.title = 'Read aloud'; sp.innerHTML = I.speaker;
    sp.onclick = () => speakText(row._raw || '');
    acts.appendChild(sp);
  }
  const fk = document.createElement('button'); fk.className = 'iconBtn forkMsg'; fk.title = 'Fork from here'; fk.innerHTML = I.fork;
  fk.onclick = () => forkMessage(row);
  acts.appendChild(fk);
  const meta = document.createElement('span'); meta.className = 'meta'; acts.appendChild(meta);
  main.append(head, body, acts);
  row.append(av, main);
  $('msgs').appendChild(row);
  autoScroll();
  refreshWelcome();
  return row;
}
function addRegen(row) {
  if (row.querySelector('.regenMsg')) return;
  const rg = document.createElement('button'); rg.className = 'iconBtn regenMsg'; rg.title = 'Regenerate'; rg.innerHTML = I.regen;
  rg.onclick = regenerate;
  const ct = document.createElement('button'); ct.className = 'iconBtn continueMsg'; ct.title = 'Continue generation'; ct.textContent = '▶';
  ct.onclick = () => { if (!aborter && currentId !== null) streamCompletion('', false, [], true); };
  const meta = row.querySelector('.meta');
  row.querySelector('.actions').insertBefore(ct, meta);
  row.querySelector('.actions').insertBefore(rg, meta);
}

// Fork: branch the conversation at this message. The server copies the
// active prefix (and the attachment files) into a new chat, which we open.
async function forkMessage(row) {
  if (currentId === null || !row.dataset.mid || aborter) return;
  try {
    const nc = await api('POST', '/api/chats/' + currentId + '/fork', {
      up_to_message_id: Number(row.dataset.mid),
    });
    await refreshList(); // the fork chat belongs in the sidebar right away
    await openChat(nc.id);
  } catch (e) {
    alert('Fork failed: ' + e.message);
  }
}
// --- context meter -----------------------------------------------------------
// Rough estimate of what the next upstream request would carry, mirroring the
// payload completions.rs assembles: the effective system prompt, the active
// history, placeholder lines for older turns' attachments, and a fixed rough
// allowance for the latest turn's media. chars/4 is the classic rough token
// estimate — the server's real count depends on its tokenizer, so treat this
// as a gauge, not a measurement. The memory-injection block and tool schemas
// ride upstream too but are not counted (small, server-rendered).
const MEDIA_TOKEN_ALLOWANCE = 1000; // rough fixed cost per image/video attachment

function fmtTokens(n) {
  if (n >= 1e6) return +(n / 1e6).toFixed(1) + 'M';
  if (n >= 1000) return Math.round(n / 1000) + 'k';
  return String(Math.round(n));
}

function estimateContextTokens() {
  const perChat = (currentChat && currentChat.system_prompt ? String(currentChat.system_prompt) : '').trim();
  let chars = (perChat || globalSysPrompt.trim()).length;
  const upTo = currentChat && currentChat.compact_up_to;
  if (currentChat && currentChat.compact_summary) chars += currentChat.compact_summary.length;
  const msgs = ((currentChat && currentChat.messages) || []).filter(m => !upTo || m.id > upTo);
  let lastUser = -1;
  msgs.forEach((m, i) => { if (m.role === 'user') lastUser = i; });
  let media = 0;
  msgs.forEach((m, i) => {
    if (m.role !== 'user' && m.role !== 'assistant') return;
    const atts = m.attachments || [];
    if (m.role === 'user' && atts.length) {
      if (i === lastUser) {
        // Latest turn: text counts as text, each attachment as the allowance.
        if ((m.content || '').trim()) chars += (m.content || '').length;
        media += atts.length * MEDIA_TOKEN_ALLOWANCE;
      } else {
        // Older turns degrade to placeholder lines, exactly as upstream sees them.
        let text = m.content || '';
        for (const a of atts) {
          if (text) text += '\n';
          text += '[' + a.kind + ' attachment from an earlier turn: ' + a.original_name +
            ' — you already viewed it then; rely on your earlier description of it]';
        }
        chars += text.length;
      }
    } else {
      chars += (m.content || '').length;
    }
  });
  return Math.round(chars / 4) + media;
}

function updateCtxMeter() {
  const el = $('ctxMeter');
  if (!ctxLimit) { el.hidden = true; return; }
  const exactCtx = currentChat && currentChat.exactCtx;
  const est = exactCtx || estimateContextTokens();
  const pct = est / ctxLimit * 100;
  $('ctxFill').style.width = Math.min(100, pct) + '%';
  $('ctxText').textContent = (exactCtx ? '' : '~') + fmtTokens(est) + ' / ' + fmtTokens(ctxLimit);
  el.classList.toggle('hot', pct > 80);
  el.hidden = false;
}

function renderMessages(msgs) {
  const box = $('msgs'); box.innerHTML = '';
  const upTo = currentChat && currentChat.compact_up_to;
  let markerDone = false;
  for (const m of msgs) {
    if (upTo && !markerDone && m.id > upTo) {
      markerDone = true;
      const covered = msgs.filter(x => x.id <= upTo).length;
      const mk = document.createElement('details');
      mk.className = 'compactMarker';
      mk.innerHTML = '<summary>Compacted ' + covered + ' messages — summary sent upstream instead</summary>' +
        '<div class="t"></div><button class="ghostBtn" type="button">Undo compaction</button>';
      mk.querySelector('.t').textContent = currentChat.compact_summary || '';
      mk.querySelector('button').onclick = async () => {
        try { await api('DELETE', '/api/chats/' + currentId + '/compact'); await openChat(currentId); }
        catch (e) { alert('Undo failed: ' + e.message); }
      };
      box.appendChild(mk);
    }
    const row = addMsg(m.role, m.content || '');
    row.dataset.mid = m.id;
    // Saved attachments render from their server-served URLs.
    for (const a of (m.attachments || [])) {
      addMedia(row, a.kind, '/attachments/' + a.id);
    }
    if (m.reasoning && m.role === 'assistant') {
      const th = document.createElement('details'); th.className = 'think';
      // Resting state follows the appearance setting: open unless collapse is on.
      th.open = !appearance.collapseThinkingV2;
      th.innerHTML = '<summary>' + I.chevR + ' Reasoning</summary><div class="t"></div>';
      th.querySelector('.t').textContent = m.reasoning;
      row.querySelector('.msgBody').prepend(th);
    }
    if (m.meta) row.querySelector('.meta').textContent = m.meta;
    if (m.role === 'assistant' && m.variants && m.variants.length > 1) addVariantSwitcher(row, m.variants);
  }
  const lastA = [...box.querySelectorAll('.msgRow.assistant')].pop();
  if (lastA && !aborter) addRegen(lastA);
  refreshWelcome();
  updateCtxMeter();
}
function refreshWelcome() { $('welcome').hidden = $('msgs').children.length > 0; }
// Follow-the-bottom with a reader override: while generating, the view sticks
// to the newest text only while the reader stays at the bottom. Any upward
// scroll releases the grip immediately, so streamed text can be read in peace;
// scrolling back down re-arms it, and every new generation starts armed (see
// setStreaming). An upward move caused by the container shrinking under a
// clamped scrollTop (regenerate, chat switch) is not reader intent, so the
// release is guarded by a height check.
const REARM_SLACK = 40;
let followsBottom = true;
let lastTop = 0, lastHeight = 0;

function autoScroll() {
  const s = $('scroll');
  if (!followsBottom) return;
  if (s.scrollHeight - s.scrollTop - s.clientHeight < 140) s.scrollTop = s.scrollHeight;
}

// Reload/switch restoration: remember the open chat and each chat's
// scroll position (per browser), so a refresh lands exactly where the
// reader was instead of the welcome screen or the bottom.
const SCROLL_KEY = 'llmwebui-scroll';
function savedScroll() {
  try { return JSON.parse(localStorage.getItem(SCROLL_KEY) || '{}'); } catch { return {}; }
}
let scrollSaveTimer = null;
function saveScrollSoon() {
  if (currentId === null) return;
  clearTimeout(scrollSaveTimer);
  scrollSaveTimer = setTimeout(() => {
    const all = savedScroll();
    all[currentId] = $('scroll').scrollTop;
    all._open = currentId;
    try { localStorage.setItem(SCROLL_KEY, JSON.stringify(all)); } catch {}
  }, 150);
}
function restoreScroll(id) {
  const y = savedScroll()[id];
  const s = $('scroll');
  if (typeof y === 'number') {
    s.scrollTop = y;
    followsBottom = s.scrollHeight - s.scrollTop - s.clientHeight < REARM_SLACK;
    // Media/layout can shift heights after first paint; settle once more.
    setTimeout(() => { if (currentId === id && !aborter) s.scrollTop = y; }, 300);
  } else {
    s.scrollTop = s.scrollHeight;
    followsBottom = true;
  }
  lastTop = s.scrollTop; lastHeight = s.scrollHeight;
  $('jumpEnd').hidden = s.scrollHeight - s.scrollTop - s.clientHeight < 300;
}

$('scroll').addEventListener('scroll', () => {
  saveScrollSoon();
  const s = $('scroll');
  const top = s.scrollTop, height = s.scrollHeight;
  if (top < lastTop - 1 && height >= lastHeight) followsBottom = false; // reader moved up
  else if (height - top - s.clientHeight < REARM_SLACK) followsBottom = true; // back at the bottom
  lastTop = top; lastHeight = height;
  $('jumpEnd').hidden = height - top - s.clientHeight < 300;
}, { passive: true });

// Explicit jump-to-end for a reader who scrolled up mid-generation.
$('jumpEnd').onclick = () => {
  const s = $('scroll');
  followsBottom = true;
  s.scrollTop = s.scrollHeight;
  lastTop = s.scrollTop; lastHeight = s.scrollHeight;
  $('jumpEnd').hidden = true;
};

// Run a terminal render (done/error/stop) without moving a reader who
// scrolled up: collapsing the thinking block and opening the preview panel
// reflow the column and would otherwise yank the view to the end.
function keepScroll(fn) {
  const s = $('scroll');
  const top = s.scrollTop;
  fn();
  if (followsBottom) s.scrollTop = s.scrollHeight;
  else s.scrollTop = top;
  lastTop = s.scrollTop; lastHeight = s.scrollHeight;
}

// Thinking block lifecycle: open while streaming; once the answer is final it
// follows the collapse setting (open, or collapsed as "Reasoning"), and is
// removed when there was no reasoning — matching how a saved message re-renders.
function finishThinking(think, reasoning) {
  if (!reasoning) think.remove();
  else { think.open = !appearance.collapseThinkingV2; think.querySelector('.sumT').textContent = 'Reasoning'; }
}

// --- message ids + inline edit ------------------------------------------------
// Rows created while streaming carry no database id — the server only
// assigns one when the message persists. After a turn ends, re-fetch the
// chat and hand every row its id positionally; edit needs it.
async function syncMessageIds() {
  if (currentId === null || !currentChat) return;
  try {
    const detail = await api('GET', '/api/chats/' + currentId);
    currentChat = detail;
    const rows = [...$('msgs').children];
    detail.messages.forEach((m, i) => {
      const r = rows[i];
      if (!r) return;
      r.dataset.mid = m.id;
      // A regenerated reply comes back with its version set: give the row
      // its switcher now, without a re-render.
      if (m.role === 'assistant' && m.variants && m.variants.length > 1) addVariantSwitcher(r, m.variants);
    });
  } catch { /* reconciliation is best effort; the next turn retries */ }
}

// Pencil swaps the bubble for a textarea. Saving truncates the chat after
// this message (server-side, attachments of the truncated turns go with it)
// and re-runs completion through the regenerate path — a fresh generation
// from the edited question.
async function editMessage(row) {
  if (aborter) return; // not mid-generation
  if (!row.dataset.mid) await syncMessageIds();
  const mid = row.dataset.mid;
  if (!mid) { alert('That message is not saved yet — try again in a moment.'); return; }
  const body = row.querySelector('.msgBody');
  const orig = row._raw;
  // Attachment previews live inside the body too; keep them for a cancel.
  const media = [...body.querySelectorAll('img.att, video.att')];
  body.innerHTML = '';
  const ta = document.createElement('textarea');
  ta.className = 'editTa';
  ta.value = orig;
  ta.rows = Math.min(14, Math.max(2, orig.split('\n').length + 1));
  const btns = document.createElement('div'); btns.className = 'editBtns';
  const save = document.createElement('button'); save.className = 'iconBtn'; save.title = 'Save'; save.innerHTML = I.check;
  const cancel = document.createElement('button'); cancel.className = 'iconBtn'; cancel.title = 'Cancel'; cancel.innerHTML = I.x;
  btns.append(save, cancel);
  body.append(ta, btns);
  const restore = () => {
    body.innerHTML = mdToHtml(orig);
    for (const m of media) body.appendChild(m);
  };
  ta.addEventListener('keydown', e => {
    if (e.key === 'Escape') { e.preventDefault(); restore(); }
    else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); save.click(); }
  });
  cancel.onclick = restore;
  save.onclick = async () => {
    const text = ta.value.trim();
    if (!text && media.length === 0) { alert('An empty message needs an attachment.'); return; }
    save.disabled = true;
    let list;
    try {
      list = await api('POST', '/api/chats/' + currentId + '/messages/' + mid + '/edit', { content: text });
    } catch (e) {
      save.disabled = false;
      alert('Edit failed: ' + e.message);
      return;
    }
    if (currentChat) currentChat.messages = list;
    renderMessages(list);
    // The edited message is now the last one in the chat; regenerate-style
    // re-run starts from it.
    streamCompletion(text, true);
  };
  ta.focus();
  ta.setSelectionRange(ta.value.length, ta.value.length);
}

// --- regenerate versions ------------------------------------------------------
// An assistant reply that was regenerated keeps its earlier versions on the
// server; the switcher under the row flips between them and activates the
// chosen one, so later turns see it as the reply in context.
function addVariantSwitcher(row, variants) {
  if (row.querySelector('.variantSw')) return;
  const sw = document.createElement('span'); sw.className = 'variantSw';
  const prev = document.createElement('button'); prev.className = 'iconBtn vBtn'; prev.title = 'Previous version'; prev.innerHTML = I.chevL;
  const next = document.createElement('button'); next.className = 'iconBtn vBtn'; next.title = 'Next version'; next.innerHTML = I.chevR;
  const lbl = document.createElement('span'); lbl.className = 'vLbl';
  sw.append(prev, lbl, next);
  row.querySelector('.actions').insertBefore(sw, row.querySelector('.meta'));
  const idx = () => {
    const i = variants.findIndex(v => String(v.id) === String(row.dataset.mid));
    return i < 0 ? variants.length - 1 : i;
  };
  const paint = () => {
    const i = idx();
    lbl.textContent = (i + 1) + '/' + variants.length;
    prev.disabled = i <= 0;
    next.disabled = i >= variants.length - 1;
  };
  const go = async d => {
    const i = idx();
    const v = variants[i + d];
    if (!v || aborter) return;
    row.dataset.mid = v.id;
    renderVariant(row, v);
    paint();
    // Keep the in-memory chat in step so export and later pushes match.
    if (currentChat) {
      const mi = [...$('msgs').children].indexOf(row);
      const entry = currentChat.messages[mi];
      if (entry) Object.assign(entry, { content: v.content, reasoning: v.reasoning || null, meta: v.meta || null });
    }
    updateCtxMeter();
    try {
      await api('PATCH', '/api/chats/' + currentId + '/messages/' + v.id + '/activate');
    } catch (e) { alert('Could not switch version: ' + e.message); }
  };
  prev.onclick = () => go(-1);
  next.onclick = () => go(1);
  paint();
}

// Re-render one assistant row for a selected version: content, reasoning
// block (resting state per the appearance setting) and meta.
function renderVariant(row, v) {
  row._raw = v.content;
  const body = row.querySelector('.msgBody');
  body.innerHTML = mdToHtml(v.content);
  if (v.reasoning) {
    const th = document.createElement('details'); th.className = 'think';
    th.open = !appearance.collapseThinkingV2;
    th.innerHTML = '<summary>' + I.chevR + ' Reasoning</summary><div class="t"></div>';
    th.querySelector('.t').textContent = v.reasoning;
    body.prepend(th);
  }
  row.querySelector('.meta').textContent = v.meta || '';
}

// --- export / import / delete-all -------------------------------------------
$('exportChat').onclick = () => {
  if (!currentChat || !currentChat.messages.length) return;
  const title = (currentChat.title || 'llm-webui-chat').replace(/[^\w-]+/g, '-').slice(0, 50);
  const md = currentChat.messages
    .filter(m => m.role === 'user' || m.role === 'assistant')
    .map(m => '## ' + m.role + '\n\n' + (m.content || ''))
    .join('\n\n---\n\n');
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([md], { type: 'text/markdown' }));
  a.download = title + '.md'; a.click(); URL.revokeObjectURL(a.href);
};

// Full-history export / import (Settings → Data): the server hands back one
// JSON document; import recreates the chats as fresh ones.
$('exportAll').onclick = () => { window.location.href = '/api/export'; };
$('importChats').onclick = () => $('importFile').click();
$('importFile').onchange = async () => {
  const f = $('importFile').files[0];
  $('importFile').value = '';
  if (!f) return;
  const st = $('dataStatus');
  st.textContent = 'Importing…';
  try {
    const dump = JSON.parse(await f.text());
    const res = await api('POST', '/api/import', dump);
    st.textContent = 'Imported ' + res.chats + ' chats, ' + res.messages + ' messages.';
    await refreshList();
  } catch (e) {
    st.textContent = 'Import failed: ' + e.message;
  }
};

$('deleteAll').onclick = async () => {
  if (!confirm('Delete ALL chats? This cannot be undone.')) return;
  try {
    for (const c of chats) await api('DELETE', '/api/chats/' + c.id);
  } catch (e) { alert('Delete failed: ' + e.message); }
  currentId = null; currentChat = null;
  $('msgs').innerHTML = ''; refreshWelcome();
  updateSysPromptBtn();
  updateCtxMeter();
  refreshList();
  closeSettings();
};

// --- attachments: upload on pick, keep staged until the next send ----------
let staged = []; // [{ id, kind, url, name }]
$('attach').onclick = () => $('file').click();
async function stageFiles(files) {
  for (const f of files) {
    const form = new FormData();
    form.append('file', f);
    try {
      const up = await api('POST', '/api/uploads', form);
      staged.push({ id: up.id, kind: up.kind, url: up.url, name: f.name });
    } catch (e) {
      alert('Upload failed: ' + e.message);
    }
  }
  renderPreview();
}
$('file').onchange = () => {
  const files = [...$('file').files];
  $('file').value = '';
  stageFiles(files);
};
// Paste an image/video straight into the chat (Ctrl+V screenshot etc.).
document.addEventListener('paste', e => {
  const files = [...(e.clipboardData?.files || [])]
    .filter(f => f.type.startsWith('image/') || f.type.startsWith('video/'));
  if (!files.length) return;
  e.preventDefault();
  stageFiles(files);
});
$('clearImg').onclick = () => { staged = []; renderPreview(); };

function renderPreview() {
  const box = $('previewItems');
  box.innerHTML = '';
  for (const s of staged) {
    const media = document.createElement(s.kind === 'video' ? 'video' : 'img');
    media.src = s.url;
    if (s.kind === 'video') { media.muted = true; media.playsInline = true; }
    const nm = document.createElement('span');
    nm.textContent = s.name;
    box.append(media, nm);
  }
  $('preview').hidden = staged.length === 0;
}

/// Append image/video media to a message body (staged picks or saved rows).
function addMedia(row, kind, url) {
  const media = document.createElement(kind === 'video' ? 'video' : 'img');
  media.className = 'att';
  media.src = url;
  if (kind === 'video') media.controls = true;
  row.querySelector('.msgBody').appendChild(media);
}

// --- composer ------------------------------------------------------------------
function autosize() {
  const t = $('input');
  t.style.height = 'auto';
  t.style.height = Math.min(t.scrollHeight, innerHeight * 0.35) + 'px';
}
$('input').addEventListener('input', autosize);
$('input').addEventListener('keydown', e => { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); send(); } });
$('send').onclick = send;
$('stop').onclick = () => { if (aborter) aborter.abort(); };
document.querySelectorAll('.pill').forEach(p => {
  p.onclick = () => { $('input').value = p.textContent; send(); };
});
$('model').addEventListener('change', () => { $('wModel').textContent = $('model').value.trim() || '—'; });

// --- send + streaming -------------------------------------------------------------
function setStreaming(on) {
  $('send').hidden = on; $('stop').hidden = !on;
  // Re-enable on the way down — the prototype left `disabled` stuck true
  // after the first stream, silently killing the send button.
  $('send').disabled = on;
  // A fresh generation follows the bottom again — and jumps there right
  // away, so a reader who had scrolled up still sees the new exchange start.
  if (on) {
    followsBottom = true;
    const s = $('scroll');
    s.scrollTop = s.scrollHeight;
    lastTop = s.scrollTop; lastHeight = s.scrollHeight;
  }
}

async function send() {
  if (aborter) return;
  const text = $('input').value.trim();
  const ids = staged.map(s => s.id);
  if (!text && ids.length === 0) return; // nothing to send
  if (!$('model').value.trim()) {
    alert('Set a model in the header first — the LLM server needs one.');
    return;
  }
  if (currentId === null) {
    try {
      const chat = await api('POST', '/api/chats', { model: $('model').value.trim(), repo_path: activeFolder || null });
      currentId = chat.id;
      currentChat = { ...chat, messages: [] };
      await refreshList();
    } catch (e) { alert('Could not create chat: ' + e.message); return; }
  }
  $('input').value = ''; autosize();
  const row = addMsg('user', text);
  for (const s of staged) addMedia(row, s.kind, s.url);
  // Mirror the server's attachment rows locally so the context meter can
  // count this turn's media without waiting for a re-fetch.
  currentChat.messages.push({
    role: 'user', content: text,
    attachments: staged.map(s => ({ kind: s.kind, original_name: s.name })),
  });
  updateCtxMeter();
  // The user row is committed the moment it renders, so clear the preview
  // strip now: the upstream can take a long time before it starts streaming
  // (e.g. video encoding), and the strip must not linger above the composer
  // during the whole "Thinking…" phase. Keep the list so a pre-stream
  // rejection can put it back for a retry.
  const sentStaged = staged;
  staged = [];
  renderPreview();
  const failedPreStream = await streamCompletion(text, false, ids);
  if (failedPreStream) {
    // Nothing was streamed: the server never linked these ids, so restore
    // the preview for a retry. Mid-stream SSE errors never land here — by
    // then the server already owns the attachments.
    staged = sentStaged;
    renderPreview();
  }
  await refreshList(); // the title may have been auto-set server-side
}

function regenerate() {
  if (aborter || currentId === null) return;
  const rows = [...$('msgs').children];
  let lastUser = -1;
  rows.forEach((r, i) => { if (r.classList.contains('user')) lastUser = i; });
  if (lastUser < 0) return;
  const lastUserText = rows[lastUser]._raw || '';
  // Clear everything after the last user message, client-side and in state;
  // the server truncates its own rows after the last user message too.
  for (let i = rows.length - 1; i > lastUser; i--) rows[i].remove();
  if (currentChat) currentChat.messages = currentChat.messages.slice(0, lastUser + 1);
  updateCtxMeter();
  streamCompletion(lastUserText, true);
}

function pushAssistant(content, reasoning, meta, chatId) {
  if (!currentChat || (chatId !== undefined && chatId !== currentId)) return;
  currentChat.messages.push({ role: 'assistant', content, reasoning: reasoning || null, meta: meta || null });
  updateCtxMeter();
}

async function streamCompletion(userText, regenerate, attachmentIds, continueGen, modelOverride) {
  const streamChatId = currentId; // user may switch chats mid-generation
  const row = addMsg('assistant', '');
  const body = row.querySelector('.msgBody');
  const think = document.createElement('details'); think.className = 'think';
  // Folded from the start when collapse is on — the summary still shows
  // "Thinking…" and the reader can expand it mid-stream.
  think.open = !appearance.collapseThinkingV2;
  think.innerHTML = '<summary>' + I.chevR + '<span class="sumT">Thinking…</span></summary><div class="t"></div>';
  const toolBox = document.createElement('div'); toolBox.className = 'toolBox'; toolBox.hidden = true;
  const answer = document.createElement('div');
  body.append(think, toolBox, answer);
  const meta = row.querySelector('.meta');

  setStreaming(true);
  aborter = new AbortController();
  let out = '', reasoning = '', gotDone = false, gotError = false;
  const roundMarkOut = 0, roundMarkReasoning = 0;
  let lastRender = 0; // throttle markdown re-render on long generations
  // True once the response headers arrived: streaming began and the server
  // has linked the attachments. Anything that fails before this point is a
  // pre-stream rejection.
  let streamStarted = false;
  // Set when the send died before streaming and was not aborted; the caller
  // uses it to decide whether the staged preview may come back.
  let preStreamFailure = false;

  try {
    const res = await fetch('/api/chats/' + currentId + '/completions', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ text: userText, model: modelOverride || $('model').value.trim(), regenerate: regenerate, continue_generation: !!continueGen, ...(activeConnection() ? { base_url: activeConnection().url, api_key: activeConnection().key } : {}), attachment_ids: attachmentIds || [], web_search: webSearchOn, file_access: fileAccessOn, repo_paths: fileAccessOn ? (activeFolder ? [activeFolder] : loadFolders()) : [] }),
      signal: aborter.signal,
    });
    if (res.status === 401) {
      location.href = '/login'; // auth gate: session gone
      throw new Error('authentication required');
    }
    if (!res.ok) {
      // Pre-stream rejection (e.g. unknown chat): JSON {error}, not SSE.
      let msg = 'HTTP ' + res.status;
      try { const j = await res.json(); if (j && j.error) msg = j.error; } catch {}
      throw new Error(msg);
    }
    streamStarted = true;    // SSE loop: buffer-split on \n, track the event name, dispatch on data:.
    // Malformed JSON lines are skipped — one weird server line never kills
    // the stream, and nothing here throws unhandled.
    const reader = res.body.getReader(), dec = new TextDecoder();
    let buf = '', curEvent = null;
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      const lines = buf.split('\n');
      buf = lines.pop(); // keep the incomplete trailing line for the next chunk
      for (const line of lines) {
        if (line.startsWith('event:')) { curEvent = line.slice(6).trim(); continue; }
        if (!line.startsWith('data:')) continue; // blank lines and comments: ignored
        const data = line.slice(5).trim();
        let d;
        try { d = JSON.parse(data); } catch { continue; }
        if (curEvent === 'delta') {
          if (d.reasoning) {
            reasoning += d.reasoning;
            think.querySelector('.t').append(d.reasoning); // append, not full rewrite
            autoScroll();
          }
          if (d.content) {
            out += d.content;
            // Re-parsing the whole markdown per token is O(n^2) and hangs
            // the tab on long HTML generations; render at most 5x/second.
            const now = performance.now();
            if (now - lastRender > 200) {
              lastRender = now;
              answer.innerHTML = mdToHtml(out);
              autoScroll();
            }
          }
        } else if (curEvent === 'tool') {
          if (d.status === 'running') {
            // Tool round text (incl. raw <tool_call> blocks) is not the answer.
            out = out.slice(0, roundMarkOut);
            reasoning = reasoning.slice(0, roundMarkReasoning);
            answer.innerHTML = mdToHtml(out);
          }
          // One line per tool call; the running line flips to done/error.
          toolBox.hidden = false;
          const label = (d.name === 'web_search' ? 'Searching: ' : 'Fetching: ') + (d.detail || '');
          let line = toolBox.lastElementChild;
          if (d.status === 'running' || !line || line.dataset.done) {
            line = document.createElement('div');
            line.className = 'toolLine';
            toolBox.appendChild(line);
          }
          line.textContent = label + (d.status === 'running' ? ' …' : d.status === 'error' ? ' (failed)' : '');
          if (d.status !== 'running') line.dataset.done = '1';
          if (d.images && d.images.length) {
            const strip = document.createElement('div');
            strip.className = 'toolImgs';
            for (const im of d.images) {
              const a = document.createElement('a');
              a.href = im.url || im.thumb;
              a.target = '_blank';
              a.rel = 'noopener noreferrer';
              a.title = im.title || '';
              const img = document.createElement('img');
              img.src = '/api/image?url=' + encodeURIComponent(im.thumb);
              img.onerror = () => a.remove();
              img.alt = im.title || '';
              img.loading = 'lazy';
              a.appendChild(img);
              strip.appendChild(a);
            }
            toolBox.appendChild(strip);
          }
          autoScroll();
        } else if (curEvent === 'done') {
          gotDone = true;
          keepScroll(() => {
          const tokens = d.tokens || 0, secs = d.seconds || 0;
          const tokps = secs > 0 ? tokens / secs : tokens;
          meta.textContent = (d.exact ? '' : '~') + tokps.toFixed(1) + ' tok/s · ' + (d.total_seconds || secs).toFixed(1) + 's';
          finishThinking(think, reasoning);
          answer.innerHTML = mdToHtml(out); // final render: throttle may lag the tail
          addRegen(row);
          row._raw = out;
          if (d.prompt_tokens && currentChat && streamChatId === currentId) currentChat.exactCtx = d.prompt_tokens + (d.tokens || 0);
          pushAssistant(out, reasoning, meta.textContent, streamChatId);
          if (streamChatId === currentId) maybeAutoPreview(out); // not while in another chat
          if (voice.autoRead && out && streamChatId === currentId) speakText(out);
          });
        } else if (curEvent === 'error') {
          gotError = true;
          const msg = d.message || 'Unknown error';
          finishThinking(think, reasoning);
          if (out) {
            // Partial arrived before the failure; the server kept it.
            answer.innerHTML = mdToHtml(out) + '<div class="err">' + esc(msg) + '</div>';
            meta.textContent = 'Interrupted';
            addRegen(row);
            pushAssistant(out, reasoning, 'Interrupted', streamChatId);
          } else {
            answer.innerHTML = '<span class="err">' + esc(msg) + '</span>';
          }
        }
      }
    }
    if (!gotDone && !gotError) {
      // The connection cut without a terminal event (server died mid-stream).
      finishThinking(think, reasoning);
      answer.innerHTML = (out ? mdToHtml(out) : '') + '<div class="err">Stream ended unexpectedly.</div>';
      if (out) { addRegen(row); pushAssistant(out, reasoning, 'Interrupted', streamChatId); }
    }
  } catch (e) {
    const stopped = e.name === 'AbortError';
    // A failure before the stream opened (and not an abort) means the server
    // never linked the attachments: signal the caller to restore the preview.
    if (!stopped && !streamStarted) preStreamFailure = true;
    if (stopped) {
      // The server persists whatever arrived with "Stopped" meta; mirror it.
      if (out) {
        finishThinking(think, reasoning);
        if (out) answer.innerHTML = mdToHtml(out);
        meta.textContent = 'Stopped';
        addRegen(row);
        pushAssistant(out, reasoning, 'Stopped', streamChatId);
      } else {
        // Nothing arrived: the server kept no row either — drop the empty row.
        row.remove();
      }
    } else {
      finishThinking(think, reasoning);
      answer.innerHTML = '<span class="err">' + esc(e.message || String(e)) + '</span>';
    }
  } finally {
    setStreaming(false);
    aborter = null;
    if (streamChatId === currentId && !row.isConnected) {
      // Switched away and back mid-generation: the streaming row was
      // re-rendered away, so reload the chat to show the finished reply.
      await openChat(currentId);
    } else if (streamChatId === currentId) syncMessageIds(); // ids for rows just created
    refreshList(); // background-finished chat may have a new title/order
    $('input').focus();
  }
  return preStreamFailure;
}

// --- copy / regenerate / code-copy via delegation ---------------------------------
$('msgs').addEventListener('click', e => {
  const cp = e.target.closest('.copyMsg');
  if (cp) {
    const row = cp.closest('.msgRow');
    navigator.clipboard.writeText(row._raw || '').then(() => {
      cp.innerHTML = I.check;
      setTimeout(() => { cp.innerHTML = I.copy; }, 1200);
    });
    return;
  }
  const cc = e.target.closest('.copyCode');
  if (cc) {
    const code = cc.closest('figure.code').querySelector('code');
    navigator.clipboard.writeText(code.textContent).then(() => {
      cc.textContent = 'Copied';
      setTimeout(() => { cc.innerHTML = I.copy + ' Copy'; }, 1200);
    });
    return;
  }
  const sv = e.target.closest('.saveCode');
  if (sv) {
    const fig = sv.closest('figure.code');
    const code = fig.querySelector('code').textContent;
    const lang = (fig.querySelector('figcaption span').textContent || '').toLowerCase();
    const ext = { html: 'html', javascript: 'js', js: 'js', typescript: 'ts', ts: 'ts', python: 'py', rust: 'rs', css: 'css', json: 'json', markdown: 'md', md: 'md', sql: 'sql', bash: 'sh', sh: 'sh', toml: 'toml', yaml: 'yaml', text: 'txt' }[lang] || 'txt';
    const a = document.createElement('a');
    a.href = URL.createObjectURL(new Blob([code], { type: 'text/plain' }));
    a.download = 'snippet.' + ext;
    a.click();
    URL.revokeObjectURL(a.href);
    return;
  }
  const pv = e.target.closest('.previewCode');
  if (pv) {
    // Artifacts-style: render in the right-hand panel, not inside the
    // message, so the chat and composer stay usable beside the page.
    // Sandboxed with allow-scripts only (no allow-same-origin): the
    // generated page gets an opaque origin and cannot touch this UI,
    // its storage, or its API.
    const fig = pv.closest('figure.code');
    const code = fig.querySelector('code').textContent;
    const kind = previewKind(fig.querySelector('figcaption span').textContent);
    openPreview(kind, code);
  }
});

function closePreview() {
  const panel = $('previewPanel');
  panel.hidden = true;
  panel._code = null;
  $('previewFrame').srcdoc = ''; // stop scripts/animations in the preview
}
$('closePreview').onclick = closePreview;

// --- preview kinds and auto-open ---------------------------------------------
// html renders as-is in the sandboxed frame; md renders through mdToHtml
// (everything escaped, so no raw HTML can escape) into a minimal document;
// text shows verbatim in a <pre>. All three ride the same iframe so the
// opaque-origin sandbox protects every kind alike.
function previewKind(lang) {
  const l = (lang || '').toLowerCase();
  if (l === 'html') return 'html';
  if (l === 'md' || l === 'markdown') return 'md';
  if (l === 'text' || l === 'txt' || l === 'plaintext') return 'text';
  return null;
}

const MD_STYLE = '<style>body{font:14px/1.6 system-ui,sans-serif;margin:16px}' +
  'h4{margin:14px 0 6px}code{background:#eee;padding:1px 4px;border-radius:4px}' +
  'pre{background:#f4f4f4;padding:10px;border-radius:8px;overflow:auto}' +
  'ul{margin:6px 0;padding-left:22px}</style>';

function previewDoc(kind, code) {
  const head = '<!doctype html><html><head><meta charset="utf-8">';
  if (kind === 'html') return code;
  if (kind === 'md') {
    return head + MD_STYLE + '</head><body>' + mdToHtml(code) + '</body></html>';
  }
  return head + '<style>body{font:13px/1.5 ui-monospace,monospace;margin:0;' +
    'padding:14px;white-space:pre-wrap;word-break:break-word}</style>' +
    '</head><body>' + esc(code) + '</body></html>';
}

function openPreview(kind, code) {
  const panel = $('previewPanel');
  if (!panel.hidden && panel._code === code) { closePreview(); return; }
  panel._code = code;
  $('pTitle').textContent = kind === 'html' ? 'HTML preview'
    : kind === 'md' ? 'Markdown preview' : 'Text preview';
  $('previewFrame').srcdoc = previewDoc(kind, code);
  panel.hidden = false;
}

// A finished reply auto-opens the panel only when a block looks like a
// *complete* artifact: a full HTML document, or a md/text block long enough
// to be a document rather than a snippet. This hook runs on stream
// completion only, so reopening an old chat never yanks the panel open.
const AUTO_DOC_MIN_LINES = 10;

function firstArtifactBlock(text) {
  const parts = String(text).split(/```/);
  for (let i = 1; i < parts.length; i += 2) {
    const nl = parts[i].indexOf('\n');
    const lang = (nl >= 0 ? parts[i].slice(0, nl).trim() : '').toLowerCase();
    const code = nl >= 0 ? parts[i].slice(nl + 1) : parts[i];
    const kind = previewKind(lang);
    if (!kind) continue;
    if (kind === 'html') {
      // Full doc, or a long html block (model often omits doctype, and a
      // truncated generation leaves the fence unclosed — split still yields
      // the partial block as the last part).
      if (/<!doctype\s+html|<html[\s>]/i.test(code) || code.split('\n').length >= 20) return { kind, code };
      continue; // small html snippet: button only
    }
    if (code.split('\n').length >= AUTO_DOC_MIN_LINES) return { kind, code };
  }
  return null;
}

function maybeAutoPreview(text) {
  const a = firstArtifactBlock(text);
  if (a) openPreview(a.kind, a.code);
}

// --- voice: dictation + read aloud (browser APIs, no server) -------------------
const VOICE_KEY = 'llmwebui-voice';
let voice = { lang: 'fil-PH', autoRead: false, autoGain: true, noiseSup: false, silenceDelay: 2 };
try { voice = { ...voice, ...JSON.parse(localStorage.getItem(VOICE_KEY) || '{}') }; } catch {}
function saveVoice() { try { localStorage.setItem(VOICE_KEY, JSON.stringify(voice)); } catch {} }
$('vLang').value = voice.lang;
$('vAutoRead').checked = !!voice.autoRead;
$('vAutoGain').checked = voice.autoGain !== false;
$('vNoiseSup').checked = !!voice.noiseSup;
$('vSilenceDelay').value = voice.silenceDelay ?? 2;
$('vLang').onchange = e => { voice.lang = e.target.value; saveVoice(); };
function renderVoices() {
  const sel = $('vVoice');
  sel.innerHTML = '<option value="">Auto (by language)</option>';
  for (const v of speechSynthesis.getVoices()) {
    const o = document.createElement('option');
    o.value = v.name;
    o.textContent = v.name + ' (' + v.lang + ')';
    sel.appendChild(o);
  }
  sel.value = voice.voiceName || '';
}
if ('speechSynthesis' in window) {
  renderVoices();
  speechSynthesis.onvoiceschanged = renderVoices;
}
$('vVoice').onchange = e => { voice.voiceName = e.target.value; saveVoice(); speakText('Hello, ito ang boses ko.'); };
$('vRate').value = voice.rate ?? 1;
$('vPitch').value = voice.pitch ?? 1;
$('vRate').onchange = e => { voice.rate = parseFloat(e.target.value); saveVoice(); };
$('vPitch').onchange = e => { voice.pitch = parseFloat(e.target.value); saveVoice(); };
$('vAutoRead').onchange = e => { voice.autoRead = e.target.checked; saveVoice(); };
$('vAutoGain').onchange = e => { voice.autoGain = e.target.checked; saveVoice(); };
$('vNoiseSup').onchange = e => { voice.noiseSup = e.target.checked; saveVoice(); };
$('vSilenceDelay').onchange = e => { voice.silenceDelay = Math.max(0, parseFloat(e.target.value) || 0); saveVoice(); };

function speakText(raw) {
  if (!('speechSynthesis' in window)) { alert('This browser has no speech synthesis.'); return; }
  if (speechSynthesis.speaking) { speechSynthesis.cancel(); return; } // toggle off
  // Read prose, not markup: drop code fences, images, links keep their text.
  const text = String(raw)
    .replace(/```[\s\S]*?```/g, ' (code block) ')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, '')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/[#>*_`~-]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  if (!text) return;
  // Chunk by sentence: long single utterances stall in some browsers.
  for (const part of text.match(/[^.!?]+[.!?]+|[^.!?]+$/g) || [text]) {
    const u = new SpeechSynthesisUtterance(part.trim());
    u.lang = voice.lang;
    const v = speechSynthesis.getVoices().find(x => x.name === voice.voiceName)
      || speechSynthesis.getVoices().find(x => x.lang === voice.lang)
      || speechSynthesis.getVoices().find(x => x.lang.startsWith(voice.lang.slice(0, 2)));
    if (v) u.voice = v;
    u.rate = voice.rate ?? 1;
    u.pitch = voice.pitch ?? 1;
    speechSynthesis.speak(u);
  }
}

// Record-then-transcribe: browser speech recognition is blocked in
// Chromium builds, so audio goes to our backend, which forwards it to
// the model server's /audio/transcriptions (or [voice] stt_url).
let recorder = null;
let recTimer = null;
$('micBtn').onclick = async () => {
  if (recorder) { recorder.stop(); return; }
  let stream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      // Raw voice for whisper: browser noise suppression eats quiet
      // speech; auto gain lifts a weak mic instead.
      audio: { autoGainControl: voice.autoGain !== false, noiseSuppression: !!voice.noiseSup, echoCancellation: false },
    });
  } catch (e) {
    alert('Microphone unavailable: ' + e.message);
    return;
  }
  const chunks = [];
  recorder = new MediaRecorder(stream);
  recorder.ondataavailable = e => { if (e.data.size) chunks.push(e.data); };
  recorder.onstop = async () => {
    const type = recorder.mimeType || 'audio/webm';
    recorder = null;
    clearInterval(recTimer);
    stream.getTracks().forEach(tr => tr.stop());
    $('micBtn').classList.remove('recording');
    $('micBtn').title = 'Transcribing…';
    try {
      const r = await fetch('/api/transcribe', {
        method: 'POST',
        headers: { 'Content-Type': type },
        body: new Blob(chunks, { type }),
      });
      const d = await r.json().catch(() => ({}));
      if (!r.ok) throw new Error(d.error || ('HTTP ' + r.status));
      if (d.text) {
        const cur = $('input').value;
        $('input').value = (cur ? cur.replace(/\s*$/, ' ') : '') + d.text;
        autosize();
      }
    } catch (e) {
      alert('Transcription failed: ' + e.message);
    }
    $('micBtn').title = 'Voice input';
    $('input').placeholder = 'Message…';
    $('input').focus();
  };
  recorder.start();
  $('micBtn').classList.add('recording');
  const t0 = Date.now();
  const tick = () => {
    const s = Math.floor((Date.now() - t0) / 1000);
    $('micBtn').title = `Recording ${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')} — click to stop`;
    $('input').placeholder = `Recording ${s}s… click mic to stop`;
  };
  tick();
  recTimer = setInterval(tick, 500);
  const delay = voice.silenceDelay ?? 2;
  if (delay > 0) {
    const ctx = new AudioContext();
    const analyser = ctx.createAnalyser();
    ctx.createMediaStreamSource(stream).connect(analyser);
    const buf = new Uint8Array(analyser.fftSize);
    let heardSpeech = false;
    let quietSince = null;
    const watch = setInterval(() => {
      if (!recorder) { clearInterval(watch); ctx.close(); return; }
      analyser.getByteTimeDomainData(buf);
      let sum = 0;
      for (const v of buf) { const d = (v - 128) / 128; sum += d * d; }
      const rms = Math.sqrt(sum / buf.length);
      if (rms > 0.02) { heardSpeech = true; quietSince = null; }
      else if (heardSpeech) {
        if (quietSince === null) quietSince = Date.now();
        else if (Date.now() - quietSince >= delay * 1000) {
          clearInterval(watch);
          ctx.close();
          if (recorder) recorder.stop();
        }
      }
    }, 100);
  }
};

// --- shortcuts ---------------------------------------------------------------------
window.addEventListener('keydown', e => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); $('chatSearch').focus(); }
  if (e.key === 'Escape' && !$('overlay').hidden) closeSettings();
  else if (e.key === 'Escape' && !$('sysOverlay').hidden) closeSysDialog();
  else if (e.key === 'Escape' && !$('previewPanel').hidden) closePreview();
});

// --- init ----------------------------------------------------------------------------
// Surface the stored model in the header before the status probe runs, so a
// saved model never hides behind an empty picker; the probe then fills the
// options and only prefills when the current model is empty or unknown.
(async () => {
  try {
    const s = await api('GET', '/api/settings');
    if (!$('model').value.trim() && s.model) setModel(s.model);
    updateSearchToggle(s.searxng_url);
    ctxLimit = s.context_limit || 0;
    globalSysPrompt = s.system_prompt || '';
    updateCtxMeter();
  } catch (e) {
    /* header stays empty; the probe prefills from the server list */
  }
  probeStatus(); // fire-and-forget (it never rejects)
})();
updateSysPromptBtn();
refreshList().then(() => {
  const open = savedScroll()._open;
  if (open && chats.some(c => c.id === open)) openChat(open);
});
refreshWelcome();
autosize();
$('input').focus();
// --- prompt library (Settings, per browser) ---------------------------------
function loadPrompts() {
  try { return JSON.parse(localStorage.getItem('llmwebui-prompts') || '[]'); } catch { return []; }
}
function savePrompts(p) { localStorage.setItem('llmwebui-prompts', JSON.stringify(p.slice(0, 50))); }
function renderPrompts() {
  const list = $('promptList');
  list.innerHTML = '';
  loadPrompts().forEach((p, i) => {
    const row = document.createElement('div'); row.className = 'field';
    const ta = document.createElement('textarea'); ta.rows = 3; ta.value = p;
    ta.onchange = () => { const all = loadPrompts(); all[i] = ta.value; savePrompts(all); };
    const bar = document.createElement('div'); bar.className = 'field row';
    const copy = document.createElement('button'); copy.className = 'ghostBtn'; copy.textContent = 'Copy';
    copy.onclick = async () => { await navigator.clipboard.writeText(ta.value); copy.textContent = 'Copied'; setTimeout(() => copy.textContent = 'Copy', 1200); };
    const use = document.createElement('button'); use.className = 'ghostBtn'; use.textContent = 'Use in chat';
    use.onclick = () => { $('input').value = ta.value; autosize(); $('input').focus(); };
    const del = document.createElement('button'); del.className = 'dangerBtn'; del.textContent = 'Delete';
    del.onclick = () => { const all = loadPrompts(); all.splice(i, 1); savePrompts(all); renderPrompts(); };
    bar.append(copy, use, del);
    row.append(ta, bar);
    list.appendChild(row);
  });
}
$('addPrompt').onclick = () => {
  const text = $('newPrompt').value.trim();
  if (!text) return;
  const all = loadPrompts();
  all.unshift(text);
  savePrompts(all);
  $('newPrompt').value = '';
  renderPrompts();
};
renderPrompts();

// --- stats in Settings -> Data ----------------------------------------------
async function loadStats() {
  try {
    const s = await api('GET', '/api/stats');
    $('statsLine').textContent = `${s.chats} chats · ${s.messages} messages · ~${s.approx_tokens.toLocaleString()} tokens stored`;
  } catch { /* stats are decorative */ }
}

// Click any avatar/logo to view it large; click again (or Esc) to close.
document.addEventListener('click', e => {
  const img = e.target.closest('.avatar img, .brandAvatar');
  const existing = document.querySelector('.avatarLightbox');
  if (existing) { existing.remove(); return; }
  if (!img) return;
  const box = document.createElement('div');
  box.className = 'avatarLightbox';
  const big = document.createElement('img');
  big.src = img.src;
  box.appendChild(big);
  document.body.appendChild(box);
});
document.addEventListener('keydown', e => {
  if (e.key === 'Escape') document.querySelector('.avatarLightbox')?.remove();
});

// --- connections (Add Connection profiles, per browser) ---------------------
function loadConnections() {
  try { return JSON.parse(localStorage.getItem('llmwebui-connections') || '[]'); } catch { return []; }
}
function activeConnection() {
  const name = $('connection').value;
  return loadConnections().find(c => c.name === name) || null;
}
function renderConnections() {
  const sel = $('connection');
  const current = sel.value;
  sel.innerHTML = '<option value="">Default connection</option>';
  const list = $('connList');
  list.innerHTML = '';
  for (const c of loadConnections()) {
    const o = document.createElement('option');
    o.value = c.name; o.textContent = c.name;
    sel.appendChild(o);
    const row = document.createElement('div'); row.className = 'field row';
    const label = document.createElement('span'); label.textContent = c.name + ' — ' + c.url;
    const del = document.createElement('button'); del.className = 'dangerBtn'; del.textContent = 'Delete';
    del.onclick = () => {
      localStorage.setItem('llmwebui-connections', JSON.stringify(loadConnections().filter(x => x.name !== c.name)));
      renderConnections();
$('connection').value = localStorage.getItem('llmwebui-active-connection') || '';
$('connection').onchange = e => {
  localStorage.setItem('llmwebui-active-connection', e.target.value);
  probeStatus();
};
$('model').addEventListener('change', e => {
  const saved = JSON.parse(localStorage.getItem('llmwebui-connection-models') || '{}');
  saved[$('connection').value] = e.target.value;
  localStorage.setItem('llmwebui-connection-models', JSON.stringify(saved));
});
    };
    row.append(label, del);
    list.appendChild(row);
  }
  sel.value = current;
}
$('addConn').onclick = () => {
  const name = $('connName').value.trim();
  const url = $('connUrl').value.trim().replace(/\/$/, '');
  if (!name || !url) return;
  const all = loadConnections().filter(c => c.name !== name);
  all.push({ name, url, key: $('connKey').value });
  localStorage.setItem('llmwebui-connections', JSON.stringify(all));
  $('connName').value = $('connUrl').value = $('connKey').value = '';
  renderConnections();
  $('connection').value = name;
};
renderConnections();

// --- project folders (model may browse only these) --------------------------
function loadFolders() {
  try { return JSON.parse(localStorage.getItem('llmwebui-folders') || '[]'); } catch { return []; }
}
function renderFolders() {
  const list = $('folderList');
  list.innerHTML = '';
  for (const p of loadFolders()) {
    const row = document.createElement('div'); row.className = 'field row';
    const label = document.createElement('span'); label.textContent = p;
    const del = document.createElement('button'); del.className = 'dangerBtn'; del.textContent = 'Delete';
    del.onclick = () => {
      localStorage.setItem('llmwebui-folders', JSON.stringify(loadFolders().filter(x => x !== p)));
      renderFolders();
    };
    row.append(label, del);
    list.appendChild(row);
  }
}
$('addFolder').onclick = () => {
  const p = $('folderPath').value.trim();
  if (!p) return;
  const all = loadFolders();
  if (!all.includes(p)) all.push(p);
  localStorage.setItem('llmwebui-folders', JSON.stringify(all));
  $('folderPath').value = '';
  renderFolders();
};
renderFolders();

// --- sidebar project folders: click = new chat scoped to that folder -------
let activeFolder = localStorage.getItem('llmwebui-active-folder') || '';
function renderFolderSide() {
  const list = $('folderSideList');
  list.innerHTML = '';
  for (const p of loadFolders()) {
    const b = document.createElement('button');
    b.className = 'folderItem' + (p === activeFolder ? ' active' : '');
    b.textContent = p.split('/').filter(Boolean).pop() || p;
    b.title = p;
    b.onclick = () => {
      activeFolder = p;
      localStorage.setItem('llmwebui-active-folder', p);
      renderFolderSide();
      fileAccessOn = true; localStorage.setItem('llmwebui-file-access','1'); renderFileAccess();
      $('newChat').click();
    };
    list.appendChild(b);
  }
}
$('addFolderSide').onclick = () => openFolderPicker('');
async function openFolderPicker(path) {
  const data = await api('GET', '/api/folders?path=' + encodeURIComponent(path));
  let dlg = $('folderPicker');
  if (!dlg) {
    dlg = document.createElement('dialog');
    dlg.id = 'folderPicker';
    document.body.appendChild(dlg);
  }
  dlg.innerHTML = '';
  const head = document.createElement('div');
  head.textContent = data.path;
  head.style.cssText = 'font-weight:600;margin-bottom:8px;word-break:break-all';
  dlg.appendChild(head);
  const up = document.createElement('button');
  up.textContent = '.. (up)';
  up.className = 'ghostBtn';
  up.onclick = () => openFolderPicker(data.path.replace(/\/[^/]*\/?$/, '') || '/');
  dlg.appendChild(up);
  const list = document.createElement('div');
  list.style.cssText = 'max-height:50vh;overflow:auto;margin:8px 0';
  for (const d of data.dirs) {
    const b = document.createElement('button');
    b.textContent = d.split('/').pop();
    b.className = 'folderItem';
    b.onclick = () => openFolderPicker(d);
    list.appendChild(b);
  }
  dlg.appendChild(list);
  const row = document.createElement('div');
  const pick = document.createElement('button');
  pick.textContent = 'Select this folder';
  pick.className = 'ghostBtn';
  pick.onclick = () => {
    const all = loadFolders();
    if (!all.includes(data.path)) all.push(data.path);
    localStorage.setItem('llmwebui-folders', JSON.stringify(all));
    renderFolders();
    activeFolder = data.path;
    localStorage.setItem('llmwebui-active-folder', activeFolder);
    renderFolderSide();
    fileAccessOn = true; localStorage.setItem('llmwebui-file-access','1'); renderFileAccess();
    dlg.close();
    $('newChat').click();
  };
  const cancel = document.createElement('button');
  cancel.textContent = 'Cancel';
  cancel.className = 'ghostBtn';
  cancel.onclick = () => dlg.close();
  row.append(pick, cancel);
  dlg.appendChild(row);
  if (!dlg.open) dlg.showModal();
}
renderFolderSide();

// --- file access toggle ------------------------------------------------------
let fileAccessOn = localStorage.getItem('llmwebui-file-access') === '1';
function renderFileAccess() {
  const btn = $('fileAccessToggle');
  btn.classList.toggle('on', fileAccessOn);
  btn.setAttribute('aria-pressed', String(fileAccessOn));
}
$('fileAccessToggle').onclick = () => {
  fileAccessOn = !fileAccessOn;
  localStorage.setItem('llmwebui-file-access', fileAccessOn ? '1' : '0');
  renderFileAccess();
};
renderFileAccess();

// --- chat groups (No folder grouping) ---------------------------------------
const addGroupBtn = document.createElement('button');
addGroupBtn.className = 'iconBtn';
addGroupBtn.textContent = '🗂+';
addGroupBtn.title = 'Add chat group (drag chats into it)';
addGroupBtn.onclick = async () => {
  const name = prompt('Group name:');
  if (!name || !name.trim()) return;
  const groups = JSON.parse(localStorage.getItem('llmwebui-groups') || '[]');
  if (!groups.includes(name.trim())) groups.push(name.trim());
  localStorage.setItem('llmwebui-groups', JSON.stringify(groups));
  renderList();
};
document.querySelector('.sideSecHead').appendChild(addGroupBtn);

// --- light/dark theme --------------------------------------------------------
function applyTheme() {
  const theme = localStorage.getItem('llmwebui-theme') || 'dark';
  document.documentElement.dataset.theme = theme;
  $('themeToggle').textContent = theme === 'light' ? '☾' : '☀';
}
$('themeToggle').onclick = () => {
  const next = document.documentElement.dataset.theme === 'light' ? 'dark' : 'light';
  localStorage.setItem('llmwebui-theme', next);
  applyTheme();
};
applyTheme();
