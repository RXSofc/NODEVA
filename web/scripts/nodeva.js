"use strict";
/* NODEVA web dashboard (Phase 5: overview/files/services/websites/media/cloud/diagnostics): vanilla JS, no framework, no CDN.
   Talks only to the versioned /api/v1/* contract. File ids are opaque:
   never parsed, never shown as paths. Breadcrumb is a client-side stack
   of {id, name}. All server-provided text is rendered via textContent. */
const $ = (id) => document.getElementById(id);
const PAGE_LIMIT = 100;
const TRANSFER_POLL_MS = 1500;
const TERMINAL_TRANSFER = ["completed", "complete", "done", "failed", "error", "cancelled", "canceled"];

/* Static inline SVG line icons (trusted literals, no server data). */
const ICONS = {
  folder: '<svg class="icon is-dir" viewBox="0 0 24 24" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>',
  file: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M6 2h8l4 4v16H6z"/><path d="M14 2v4h4"/></svg>',
  root: '<svg class="icon is-dir" viewBox="0 0 24 24" aria-hidden="true"><ellipse cx="12" cy="5" rx="8" ry="3"/><path d="M4 5v14c0 1.7 3.6 3 8 3s8-1.3 8-3V5"/><path d="M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3"/></svg>',
  globe: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.5 2.6 3.8 5.7 3.8 9S14.5 18.4 12 21c-2.5-2.6-3.8-5.7-3.8-9S9.5 5.6 12 3z"/></svg>',
  media: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="5" width="18" height="14"/><path d="M10 9l6 3-6 3z"/></svg>',
  audio: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M9 18V6l10-2v11"/><circle cx="6" cy="18" r="3"/><circle cx="16" cy="15" r="3"/></svg>',
  video: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="6" width="13" height="12"/><path d="M16 10l5-3v10l-5-3"/></svg>',
  image: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="16"/><circle cx="9" cy="10" r="2"/><path d="M3 17l5-5 4 4 3-3 6 6"/></svg>',
  api: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M8 6l-5 6 5 6M16 6l5 6-5 6M13 4l-2 16"/></svg>',
  dashboard: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="3" width="8" height="8"/><rect x="13" y="3" width="8" height="5"/><rect x="13" y="10" width="8" height="11"/><rect x="3" y="13" width="8" height="8"/></svg>',
  cloud: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h12M13 4l3 3-3 3M20 17H8M11 14l-3 3 3 3"/></svg>',
  server: '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="7"/><rect x="3" y="13" width="18" height="7"/><path d="M6 7.5h.01M6 16.5h.01"/></svg>',
};

const state = {
  csrfToken: null,       // memory only, refreshed via /api/v1/session
  username: null,
  status: null,          // last /api/v1/status payload
  roots: [],             // /api/v1/roots
  rootEntries: [],       // folder entries from listing without parent_id
  stack: [],             // breadcrumb [{id, name, capabilities, readOnly}]
  entries: [],
  total: 0,
  offset: 0,
  sort: "name",
  order: "asc",
  query: "",
  loading: false,
  uploadQueue: [],
  uploading: false,
  transferTimer: null,
  tab: "overview",
  services: [],
  sites: [],
  mediaItems: [],
  mediaTotal: null,
  mediaQuery: "",
  mediaType: "",
  mediaSort: "name",
  overviewTimer: null,
};

function currentParentId() {
  return state.stack.length ? state.stack[state.stack.length - 1].id : null;
}
function serverReadOnly() {
  return !!(state.status && state.status.read_only);
}
function canWriteHere() {
  if (serverReadOnly() || !state.stack.length) return false;
  const top = state.stack[state.stack.length - 1];
  if (top.readOnly) return false;
  if (top.capabilities && top.capabilities.write === false) return false;
  return true;
}
function capAllowed(entry, cap) {
  if (serverReadOnly() || !state.stack.length) return false;
  if (!entry.capabilities) return true;
  return entry.capabilities[cap] !== false;
}

/* ---------- formatting ---------- */
function fmtBytes(n) {
  if (n === null || n === undefined || isNaN(n)) return "—";
  if (n === 0) return "0 B";
  const u = ["B", "KB", "MB", "GB", "TB"]; let i = 0; let v = n;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return v.toFixed(i ? 1 : 0) + " " + u[i];
}
function fmtTime(unix) {
  return unix ? new Date(unix * 1000).toLocaleString() : "—";
}
function fmtUptime(secs) {
  if (secs === null || secs === undefined) return "";
  const d = Math.floor(secs / 86400), h = Math.floor((secs % 86400) / 3600), m = Math.floor((secs % 3600) / 60);
  if (d) return d + "d " + h + "h";
  if (h) return h + "h " + m + "m";
  return m + "m";
}
function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}
function iconSpan(kind) {
  const span = el("span");
  span.innerHTML = ICONS[kind] || ICONS.file; // static literal only
  return span;
}
function notice(message, isError) {
  const node = $("notice");
  node.textContent = message || "";
  node.classList.toggle("is-error", !!isError);
}

/* ---------- API ---------- */
function errorMessage(data, fallback) {
  if (data && data.error) {
    if (typeof data.error === "string") return data.error;
    if (data.error.message) return data.error.message;
    if (data.error.code) return data.error.code;
  }
  return fallback;
}
async function api(path, options) {
  const opts = options || {};
  const headers = Object.assign({}, opts.headers || {});
  const method = (opts.method || "GET").toUpperCase();
  if (method !== "GET" && state.csrfToken) headers["X-CSRF-Token"] = state.csrfToken;
  if (opts.body && typeof opts.body === "string" && !headers["Content-Type"]) {
    headers["Content-Type"] = "application/json";
  }
  const res = await fetch(path, { credentials: "same-origin", method, headers, body: opts.body });
  let data = null;
  const text = await res.text();
  if (text) { try { data = JSON.parse(text); } catch (e) { data = null; } }
  if (res.status === 401) {
    showLogin();
    throw new Error(errorMessage(data, "Session expired. Sign in again."));
  }
  if (!res.ok) throw new Error(errorMessage(data, "Request failed (" + res.status + ")"));
  return data || {};
}
function qs(params) {
  const parts = [];
  for (const key of Object.keys(params)) {
    const v = params[key];
    if (v !== null && v !== undefined && v !== "") {
      parts.push(encodeURIComponent(key) + "=" + encodeURIComponent(v));
    }
  }
  return parts.length ? "?" + parts.join("&") : "";
}

/* ---------- views / theme ---------- */
function showLogin() {
  state.csrfToken = null;
  stopTransferPolling();
  if (state.diag) stopDiagnosticsPolling();
  if (state.overviewTimer) { clearInterval(state.overviewTimer); state.overviewTimer = null; }
  $("login-view").hidden = false;
  $("app-view").hidden = true;
  $("logout-btn").hidden = true;
  $("session-user").textContent = "";
}
function showApp() {
  $("login-view").hidden = true;
  $("app-view").hidden = false;
  $("logout-btn").hidden = false;
  $("session-user").textContent = state.username || "";
}
function applyTheme(mode) {
  if (mode === "dark" || mode === "light") {
    document.documentElement.setAttribute("data-theme", mode);
  } else {
    document.documentElement.removeAttribute("data-theme");
    mode = "auto";
  }
  $("theme-btn").textContent = "Theme: " + mode;
  try { localStorage.setItem("nodeva-theme", mode); } catch (e) { /* private mode */ }
}
$("theme-btn").addEventListener("click", () => {
  const cur = document.documentElement.getAttribute("data-theme") || "auto";
  applyTheme(cur === "auto" ? "dark" : cur === "dark" ? "light" : "auto");
});
try { applyTheme(localStorage.getItem("nodeva-theme") || "auto"); } catch (e) { applyTheme("auto"); }

/* ---------- dialogs (prompt / confirm / target picker) ---------- */
function openDialog(dlg) {
  if (typeof dlg.showModal === "function") { if (!dlg.open) dlg.showModal(); }
  else dlg.setAttribute("open", "");
}
function closeDialog(dlg) {
  if (typeof dlg.close === "function" && dlg.open) dlg.close();
  else dlg.removeAttribute("open");
}
function promptDialog(title, label, initial, okText) {
  return new Promise((resolve) => {
    const dlg = $("prompt-dialog");
    $("prompt-title").textContent = title;
    $("prompt-label").textContent = label;
    $("prompt-text").textContent = "";
    $("prompt-ok").textContent = okText || "OK";
    const input = $("prompt-input");
    input.value = initial || "";
    let settled = false;
    const done = (value) => {
      if (settled) return; settled = true;
      cleanup(); closeDialog(dlg); resolve(value);
    };
    const onSubmit = (ev) => { ev.preventDefault(); done(input.value.trim() || null); };
    const onCancel = () => done(null);
    const onClose = () => done(null);
    function cleanup() {
      $("prompt-form").removeEventListener("submit", onSubmit);
      $("prompt-cancel").removeEventListener("click", onCancel);
      dlg.removeEventListener("close", onClose);
    }
    $("prompt-form").addEventListener("submit", onSubmit);
    $("prompt-cancel").addEventListener("click", onCancel);
    dlg.addEventListener("close", onClose);
    openDialog(dlg);
    input.focus(); input.select();
  });
}
function confirmDialog(title, text, okText) {
  return new Promise((resolve) => {
    const dlg = $("confirm-dialog");
    $("confirm-title").textContent = title;
    $("confirm-text").textContent = text;
    $("confirm-ok").textContent = okText || "Confirm";
    let settled = false;
    const done = (value) => {
      if (settled) return; settled = true;
      cleanup(); closeDialog(dlg); resolve(value);
    };
    const onOk = () => done(true);
    const onCancel = () => done(false);
    const onClose = () => done(false);
    function cleanup() {
      $("confirm-ok").removeEventListener("click", onOk);
      $("confirm-cancel").removeEventListener("click", onCancel);
      dlg.removeEventListener("close", onClose);
    }
    $("confirm-ok").addEventListener("click", onOk);
    $("confirm-cancel").addEventListener("click", onCancel);
    dlg.addEventListener("close", onClose);
    openDialog(dlg);
    $("confirm-cancel").focus();
  });
}

/* ---------- status / health / roots ---------- */
async function refreshHealth() {
  try {
    const h = await api("/api/v1/health");
    $("server-state").className = "state-dot on";
    $("server-state").setAttribute("aria-label", "server running");
    const up = fmtUptime(h.uptime_secs);
    $("server-meta").textContent = up ? "up " + up : "";
    if (h.version) $("version").textContent = "v" + h.version;
  } catch (e) {
    if (state.csrfToken) { /* 401 already routed to login */ }
    $("server-state").className = "state-dot off";
    $("server-state").setAttribute("aria-label", "server unreachable");
  }
}

/* ---------- live engine dot-matrix chart (vanilla canvas) ----------
   Real counters only: active_connections / active_transfers from
   /api/v1/status (diagnostics object) and /api/v1/diagnostics.
   One point per refresh while the tab is open; nulls break the
   line. No device CPU/RAM here — the engine does not measure it. */
const engineHistory = { conn: [], transfers: [] };
function pushEngineSample(conn, transfers) {
  engineHistory.conn.push(typeof conn === "number" ? conn : null);
  engineHistory.transfers.push(typeof transfers === "number" ? transfers : null);
  if (engineHistory.conn.length > 60) engineHistory.conn.shift();
  if (engineHistory.transfers.length > 60) engineHistory.transfers.shift();
  drawEngineChart("overview-chart", "overview-chart");
  drawEngineChart("diag-chart", "diag-chart");
}
function drawEngineChart(canvasId, legendPrefix) {
  const canvas = $(canvasId);
  if (!canvas || canvas.offsetParent === null) return;
  const connEl = $(legendPrefix + "-conn");
  const trEl = $(legendPrefix + "-transfers");
  const lastConn = engineHistory.conn[engineHistory.conn.length - 1];
  const lastTr = engineHistory.transfers[engineHistory.transfers.length - 1];
  if (connEl) connEl.textContent = lastConn === null || lastConn === undefined ? "n/a" : String(lastConn);
  if (trEl) trEl.textContent = lastTr === null || lastTr === undefined ? "n/a" : String(lastTr);
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth, hgt = canvas.clientHeight;
  if (!w || !hgt) return;
  canvas.width = w * dpr; canvas.height = hgt * dpr;
  const ctx = canvas.getContext("2d");
  ctx.scale(dpr, dpr);
  const styles = getComputedStyle(document.documentElement);
  const colors = [styles.getPropertyValue("--green").trim(),
                  styles.getPropertyValue("--steel").trim()];
  const sand = styles.getPropertyValue("--sand").trim() || "#D4C4A8";
  const dim = styles.getPropertyValue("--dim").trim();
  const series = [engineHistory.conn, engineHistory.transfers];
  let maxV = 1;
  series.forEach((values) => values.forEach((v) => { if (v !== null && v > maxV) maxV = v; }));
  maxV = Math.ceil(maxV * 1.15);
  /* Dot-matrix waveform (rc.3): connections rise above the centre
     row, transfers hang below — same language as the Android app.
     Spherical dots: shadow + base + cream highlight. Bounded grid
     80x21 (rc.4 denser, smaller dots); history is interpolated
     across every column so the line is continuous; nulls gap. */
  const padT = 16, padB = 4;
  const cols = 80, rows = 21, half = 10;
  const cellW = w / cols, cellH = (hgt - padT - padB) / rows;
  const rBase = Math.min(cellW, cellH) * 0.30;
  const dot = (x, y, r, color, alpha) => {
    ctx.globalAlpha = alpha * 0.45; ctx.fillStyle = "#000000";
    ctx.beginPath(); ctx.arc(x + r * 0.38, y + r * 0.5, r * 0.92, 0, 6.2832); ctx.fill();
    ctx.globalAlpha = alpha; ctx.fillStyle = color;
    ctx.beginPath(); ctx.arc(x, y, r, 0, 6.2832); ctx.fill();
    ctx.globalAlpha = alpha * 0.75; ctx.fillStyle = "#F4F1DE";
    ctx.beginPath(); ctx.arc(x - r * 0.34, y - r * 0.36, r * 0.34, 0, 6.2832); ctx.fill();
    ctx.globalAlpha = 1;
  };
  ctx.fillStyle = dim; ctx.font = "11px ui-monospace, Consolas, monospace";
  ctx.fillText(String(maxV), 2, 11);
  for (let c = 0; c < cols; c++) {
    const x = cellW * (c + 0.5);
    for (let row = 0; row < rows; row++) {
      const y = padT + cellH * (row + 0.5);
      ctx.globalAlpha = row === half ? 0.34 : 0.16;
      ctx.fillStyle = colors[1];
      ctx.beginPath(); ctx.arc(x, y, rBase * 0.55, 0, 6.2832); ctx.fill();
    }
  }
  ctx.globalAlpha = 1;
  series.forEach((values, si) => {
    for (let c = 0; c < cols; c++) {
      if (!values.length) continue;
      const pos = cols <= 1 || values.length <= 1 ? 0
        : c / (cols - 1) * (values.length - 1);
      const i0 = Math.min(Math.floor(pos), values.length - 1);
      const i1 = Math.min(i0 + 1, values.length - 1);
      const a = values[i0], b = values[i1];
      if (a === null || a === undefined || b === null || b === undefined) continue;
      const v = a + (b - a) * (pos - i0);
      const frac = Math.min(v / maxV, 1);
      let filled = Math.floor(frac * half);
      if (frac > 0 && filled < 1) filled = 1;
      const x = cellW * (c + 0.5);
      for (let k = 0; k < filled; k++) {
        const row = si === 0 ? half - 1 - k : half + 1 + k;
        const y = padT + cellH * (row + 0.5);
        const top = k === filled - 1;
        dot(x, y, rBase * (top ? 1.18 : 1), top ? sand : colors[si], top ? 1 : 0.85);
      }
    }
  });
}
window.addEventListener("resize", () => {
  drawEngineChart("overview-chart", "overview-chart");
  drawEngineChart("diag-chart", "diag-chart");
});

async function refreshStatus() {
  const s = await api("/api/v1/status");
  state.status = s;
  const running = s.running !== false;
  const sessions = s.active_sessions !== undefined ? s.active_sessions
    : s.sessions !== undefined ? s.sessions : s.session_count;
  const parts = [running ? "RUNNING" : "STOPPED"];
  if (s.port) parts.push("PORT " + s.port);
  if (s.lan_enabled !== undefined) parts.push(s.lan_enabled ? "LAN" : "LOOPBACK ONLY");
  parts.push(s.read_only ? "READ-ONLY" : "READ-WRITE");
  if (sessions !== undefined) parts.push("SESSIONS " + sessions);
  if (state.username) parts.push("USER " + state.username);
  if (s.uptime_secs !== undefined) parts.push("UP " + fmtUptime(s.uptime_secs));
  if (s.version) { parts.push("v" + s.version); $("version").textContent = "v" + s.version; }
  if (s.diagnostics) {
    pushEngineSample(s.diagnostics.active_connections,
      s.diagnostics.active_transfers);
  }
  const strip = $("status-strip");
  strip.textContent = parts.join(" · ");
  strip.classList.toggle("read-only", !!s.read_only);
  updateMutationControls();
}
async function refreshRoots() {
  const data = await api("/api/v1/roots");
  state.roots = Array.isArray(data.roots) ? data.roots : [];
  const select = $("root-select");
  select.textContent = "";
  const all = el("option", null, "All roots"); all.value = "";
  select.appendChild(all);
  for (const root of state.roots) {
    const label = root.name + (root.kind ? " (" + root.kind + ")" : "") +
      (root.read_only ? " — read-only" : "") + (root.available === false ? " — unavailable" : "");
    const opt = el("option", null, label);
    opt.value = root.id;
    opt.disabled = root.available === false;
    select.appendChild(opt);
  }
  syncRootSelect();
}
function rootForEntry(entry) {
  return state.roots.find((r) => r.id === entry.root_id || r.id === entry.id) || null;
}
function syncRootSelect() {
  const select = $("root-select");
  if (!state.stack.length) { select.value = ""; return; }
  const top = state.stack[0];
  const match = state.roots.find((r) => r.id === top.id || r.id === top.rootId);
  select.value = match ? match.id : "";
}
function updateMutationControls() {
  const writable = canWriteHere();
  $("mkdir-btn").disabled = !writable;
  $("upload-input").disabled = !writable;
  $("upload-label").setAttribute("aria-disabled", writable ? "false" : "true");
  $("drop-hint").hidden = !writable;
  $("mkdir-btn").title = writable ? "" :
    serverReadOnly() ? "Server is read-only" :
    !state.stack.length ? "Open a root or folder first" : "This folder is read-only";
}

/* ---------- browsing ---------- */
function renderBreadcrumbs() {
  const nav = $("breadcrumbs");
  nav.textContent = "";
  const home = el("button", null, "Roots");
  home.type = "button";
  if (!state.stack.length) home.setAttribute("aria-current", "page");
  home.addEventListener("click", () => navigateTo(0));
  nav.appendChild(home);
  state.stack.forEach((crumb, i) => {
    nav.appendChild(el("span", "sep", "/"));
    const btn = el("button", null, crumb.name);
    btn.type = "button";
    btn.title = crumb.name;
    if (i === state.stack.length - 1) btn.setAttribute("aria-current", "page");
    btn.addEventListener("click", () => navigateTo(i + 1));
    nav.appendChild(btn);
  });
  syncRootSelect();
  updateMutationControls();
}
function navigateTo(depth) {
  state.stack = state.stack.slice(0, depth);
  state.offset = 0;
  refreshFiles(false);
}
function openEntry(entry) {
  const root = rootForEntry(entry);
  state.stack.push({
    id: entry.id,
    name: entry.name,
    rootId: entry.root_id || (root && root.id) || null,
    capabilities: entry.capabilities || null,
    readOnly: !!(root && root.read_only) ||
      (entry.capabilities && entry.capabilities.write === false),
  });
  state.offset = 0;
  refreshFiles(false);
}
function renderSortMarks() {
  document.querySelectorAll(".th-btn").forEach((btn) => {
    const active = btn.dataset.sort === state.sort;
    btn.querySelector(".sort-mark").textContent = active ? (state.order === "asc" ? "▲" : "▼") : "";
    const th = btn.closest("th");
    if (th) {
      if (active) th.setAttribute("aria-sort", state.order === "asc" ? "ascending" : "descending");
      else th.removeAttribute("aria-sort");
    }
  });
  $("sort-select").value = state.sort;
  $("order-btn").textContent = state.order === "asc" ? "Ascending" : "Descending";
}
async function refreshFiles(append) {
  if (state.loading) return;
  state.loading = true;
  renderBreadcrumbs();
  renderSortMarks();
  $("files-loading").hidden = false;
  $("files-error").textContent = "";
  const parentId = currentParentId();
  try {
    const data = await api("/api/v1/files" + qs({
      parent_id: parentId,
      sort: state.sort,
      order: state.order,
      offset: state.offset,
      limit: PAGE_LIMIT,
      q: state.query || null,
    }));
    const entries = Array.isArray(data.entries) ? data.entries : [];
    state.total = typeof data.total === "number" ? data.total : entries.length;
    state.entries = append ? state.entries.concat(entries) : entries;
    if (!parentId && !state.query) state.rootEntries = entries;
    renderFiles();
  } catch (e) {
    $("files-error").textContent = e.message;
    if (!append) { state.entries = []; state.total = 0; renderFiles(); }
  } finally {
    state.loading = false;
    $("files-loading").hidden = true;
  }
}
function typeLabel(entry) {
  if (!state.stack.length) {
    const root = rootForEntry(entry);
    return root && root.kind ? root.kind : "root";
  }
  if (entry.is_dir) return "folder";
  return entry.mime || "file";
}
function renderFiles() {
  const body = $("files-body");
  body.textContent = "";
  const atRoots = !state.stack.length;
  $("files-empty").hidden = state.entries.length > 0;
  $("files-empty").textContent = state.query
    ? "No entries match your search."
    : atRoots ? "No storage roots available." : "This folder is empty.";
  for (const entry of state.entries) body.appendChild(renderRow(entry, atRoots));
  $("page-info").textContent = state.total
    ? "Showing " + state.entries.length + " of " + state.total : "";
  $("load-more-btn").hidden = !(state.entries.length < state.total);
  updateMutationControls();
}
function renderRow(entry, atRoots) {
  const tr = document.createElement("tr");
  const nameTd = document.createElement("td");
  const nameCell = el("div", "name-cell");
  nameCell.appendChild(iconSpan(atRoots ? "root" : entry.is_dir ? "folder" : "file"));
  if (entry.is_dir) {
    const btn = el("button", "dir-name", entry.name + (atRoots ? "" : "/"));
    btn.type = "button";
    btn.setAttribute("aria-label", "Open folder " + entry.name);
    btn.addEventListener("click", () => openEntry(entry));
    nameCell.appendChild(btn);
    const root = atRoots ? rootForEntry(entry) : null;
    if (root && root.read_only) nameCell.appendChild(el("span", "root-tag", "read-only"));
    if (root && root.available === false) nameCell.appendChild(el("span", "root-tag", "unavailable"));
  } else {
    nameCell.appendChild(el("span", "file-name", entry.name));
  }
  nameTd.appendChild(nameCell);
  tr.appendChild(nameTd);
  tr.appendChild(el("td", "num", entry.is_dir ? "—" : fmtBytes(entry.size)));
  tr.appendChild(el("td", "col-type", typeLabel(entry)));
  tr.appendChild(el("td", "col-modified", fmtTime(entry.modified_unix)));

  const actions = el("td", "row-actions");
  if (!entry.is_dir) {
    const dl = el("a", null, "Download");
    dl.href = "/api/v1/download/" + encodeURIComponent(entry.id);
    dl.setAttribute("download", entry.name);
    dl.setAttribute("aria-label", "Download " + entry.name);
    dl.addEventListener("click", () => setTimeout(refreshTransfers, 600));
    actions.appendChild(dl);
  }
  const addAction = (label, cap, handler) => {
    if (!capAllowed(entry, cap)) return;
    const btn = el("button", null, label);
    btn.type = "button";
    btn.setAttribute("aria-label", label + " " + entry.name);
    btn.addEventListener("click", () => handler(entry));
    actions.appendChild(btn);
  };
  addAction("Rename", "rename", renameEntry);
  addAction("Move", "move", (e) => moveCopyEntry(e, "move"));
  addAction("Copy", "copy", (e) => moveCopyEntry(e, "copy"));
  addAction("Delete", "delete", deleteEntry);
  tr.appendChild(actions);
  return tr;
}

/* ---------- mutations ---------- */
async function afterMutation(message) {
  notice(message);
  state.offset = 0;
  await refreshFiles(false);
  refreshStatus().catch(() => {});
  refreshLogs().catch(() => {});
}
async function renameEntry(entry) {
  const name = await promptDialog("Rename", "New name", entry.name, "Rename");
  if (!name || name === entry.name) return;
  try {
    await api("/api/v1/files/" + encodeURIComponent(entry.id), {
      method: "PATCH",
      body: JSON.stringify({ action: "rename", name }),
    });
    await afterMutation("Renamed to " + name + ".");
  } catch (e) { notice(e.message, true); }
}
async function deleteEntry(entry) {
  const ok = await confirmDialog("Delete",
    "Delete \"" + entry.name + "\"" + (entry.is_dir ? " and everything inside it" : "") +
    "? This cannot be undone.", "Delete");
  if (!ok) return;
  try {
    await api("/api/v1/files/" + encodeURIComponent(entry.id), { method: "DELETE" });
    await afterMutation("Deleted " + entry.name + ".");
  } catch (e) { notice(e.message, true); }
}
$("mkdir-btn").addEventListener("click", async () => {
  const parentId = currentParentId();
  if (!parentId || !canWriteHere()) return;
  const name = await promptDialog("New folder", "Folder name", "", "Create");
  if (!name) return;
  try {
    await api("/api/v1/directories", {
      method: "POST",
      body: JSON.stringify({ parent_id: parentId, name }),
    });
    await afterMutation("Created folder " + name + ".");
  } catch (e) { notice(e.message, true); }
});

/* Move/copy destination picker: roots + folders in the current directory
   (+ the current folder itself, which is a valid copy target). */
function destinationOptions(excludeId) {
  const options = [];
  for (const root of state.roots) {
    const entry = state.rootEntries.find((e) => e.root_id === root.id || e.id === root.id);
    options.push({
      id: entry ? entry.id : root.id,
      name: root.name,
      kind: "root" + (root.kind ? " · " + root.kind : ""),
      disabled: root.available === false || !!root.read_only || serverReadOnly(),
      note: root.available === false ? "unavailable" : root.read_only ? "read-only" : "",
    });
  }
  if (state.stack.length) {
    const top = state.stack[state.stack.length - 1];
    options.push({
      id: top.id, name: top.name, kind: "current folder",
      disabled: !canWriteHere(), note: canWriteHere() ? "" : "read-only",
    });
  }
  for (const entry of state.entries) {
    if (!entry.is_dir || entry.id === excludeId) continue;
    if (options.some((o) => o.id === entry.id)) continue;
    const writable = !serverReadOnly() &&
      !(entry.capabilities && entry.capabilities.write === false);
    options.push({
      id: entry.id, name: entry.name, kind: "folder here",
      disabled: !writable, note: writable ? "" : "read-only",
    });
  }
  return options;
}
function pickDestination(entry, action) {
  return new Promise((resolve) => {
    const dlg = $("target-dialog");
    $("target-title").textContent = action === "move" ? "Move to…" : "Copy to…";
    $("target-text").textContent = (action === "move" ? "Move" : "Copy") +
      " \"" + entry.name + "\" to:";
    const list = $("target-list");
    list.textContent = "";
    const options = destinationOptions(entry.is_dir ? entry.id : null);
    $("target-empty").hidden = options.length > 0;
    let settled = false;
    const done = (value) => {
      if (settled) return; settled = true;
      cleanup(); closeDialog(dlg); resolve(value);
    };
    const onCancel = () => done(null);
    const onClose = () => done(null);
    function cleanup() {
      $("target-cancel").removeEventListener("click", onCancel);
      dlg.removeEventListener("close", onClose);
    }
    for (const opt of options) {
      const li = document.createElement("li");
      const btn = el("button", "btn target-btn");
      btn.type = "button";
      btn.disabled = opt.disabled;
      btn.appendChild(iconSpan(opt.kind.indexOf("root") === 0 ? "root" : "folder"));
      btn.appendChild(el("span", null, opt.name + (opt.note ? " (" + opt.note + ")" : "")));
      btn.appendChild(el("span", "target-kind", opt.kind));
      btn.setAttribute("aria-label", "Destination " + opt.name);
      btn.addEventListener("click", () => done(opt));
      li.appendChild(btn);
      list.appendChild(li);
    }
    $("target-cancel").addEventListener("click", onCancel);
    dlg.addEventListener("close", onClose);
    openDialog(dlg);
    const first = list.querySelector("button:not(:disabled)");
    if (first) first.focus();
  });
}
async function moveCopyEntry(entry, action) {
  const target = await pickDestination(entry, action);
  if (!target) return;
  try {
    await api("/api/v1/files/" + encodeURIComponent(entry.id), {
      method: "PATCH",
      body: JSON.stringify({ action, target_parent_id: target.id }),
    });
    await afterMutation((action === "move" ? "Moved " : "Copied ") +
      entry.name + " to " + target.name + ".");
    refreshTransfers().catch(() => {});
  } catch (e) { notice(e.message, true); }
}

/* ---------- uploads (XHR queue, per-file progress) ---------- */
function enqueueUploads(fileList) {
  const parentId = currentParentId();
  if (!parentId || !canWriteHere()) {
    notice(serverReadOnly() ? "Server is read-only; uploads are disabled."
      : "Open a writable folder before uploading.", true);
    return;
  }
  let queued = 0;
  for (const file of fileList) {
    state.uploadQueue.push({ file, parentId, status: "queued", xhr: null, row: null });
    queued++;
  }
  if (queued) {
    $("uploads-section").hidden = false;
    renderUploadQueue();
    processUploadQueue();
  }
}
function renderUploadQueue() {
  const list = $("upload-list");
  list.textContent = "";
  for (const item of state.uploadQueue) {
    const li = document.createElement("li");
    const head = el("div", "transfer-head");
    head.appendChild(el("span", "transfer-name", item.file.name));
    const meta = el("span", "transfer-meta mono",
      fmtBytes(item.file.size) + " · " + item.status +
      (item.percent !== undefined && item.status === "uploading" ? " " + item.percent + "%" : ""));
    head.appendChild(meta);
    if (item.status === "queued" || item.status === "uploading") {
      const cancel = el("button", "btn btn-ghost", "Cancel");
      cancel.type = "button";
      cancel.setAttribute("aria-label", "Cancel upload of " + item.file.name);
      cancel.addEventListener("click", () => {
        if (item.xhr) item.xhr.abort();
        else { item.status = "cancelled"; renderUploadQueue(); }
      });
      head.appendChild(cancel);
    }
    li.appendChild(head);
    const bar = el("div", "progress");
    const fill = el("div", "progress-bar" +
      (item.status === "failed" || item.status === "cancelled" ? " failed" :
       item.status === "done" ? " done" : ""));
    fill.style.width = (item.status === "done" ? 100 : item.percent || 0) + "%";
    bar.appendChild(fill);
    li.appendChild(bar);
    if (item.error) li.appendChild(el("div", "error", item.error));
    item.row = { meta, fill };
    list.appendChild(li);
  }
}
function processUploadQueue() {
  if (state.uploading) return;
  const item = state.uploadQueue.find((i) => i.status === "queued");
  if (!item) {
    refreshFiles(false);
    refreshStatus().catch(() => {});
    refreshTransfers().catch(() => {});
    refreshLogs().catch(() => {});
    return;
  }
  state.uploading = true;
  item.status = "uploading";
  item.percent = 0;
  renderUploadQueue();
  const xhr = new XMLHttpRequest();
  item.xhr = xhr;
  xhr.open("POST", "/api/v1/upload" + qs({ parent_id: item.parentId, name: item.file.name }));
  xhr.withCredentials = true;
  if (state.csrfToken) xhr.setRequestHeader("X-CSRF-Token", state.csrfToken);
  xhr.upload.addEventListener("progress", (ev) => {
    if (!ev.lengthComputable) return;
    item.percent = Math.round((ev.loaded / ev.total) * 100);
    if (item.row) {
      item.row.fill.style.width = item.percent + "%";
      item.row.meta.textContent = fmtBytes(item.file.size) + " · uploading " + item.percent + "%";
    }
  });
  const finish = (status, error) => {
    item.status = status;
    item.error = error || null;
    item.xhr = null;
    state.uploading = false;
    renderUploadQueue();
    if (status === "done") notice("Uploaded " + item.file.name + ".");
    processUploadQueue();
  };
  xhr.addEventListener("load", () => {
    let data = null;
    try { data = JSON.parse(xhr.responseText); } catch (e) { data = null; }
    if (xhr.status === 401) { showLogin(); finish("failed", "Session expired."); return; }
    if (xhr.status >= 200 && xhr.status < 300) finish("done");
    else finish("failed", errorMessage(data, "Upload failed (" + xhr.status + ")"));
  });
  xhr.addEventListener("error", () => finish("failed", "Network error during upload."));
  xhr.addEventListener("abort", () => finish("cancelled"));
  xhr.send(item.file);
}
$("upload-input").addEventListener("change", (ev) => {
  enqueueUploads(ev.target.files);
  ev.target.value = "";
});

/* Drag & drop (desktop). Files only; dropped folders are reported, not sent. */
(function setupDrop() {
  const zone = $("drop-zone");
  let depth = 0;
  const show = (on) => {
    $("drop-overlay").hidden = !on;
    zone.classList.toggle("dragging", on);
  };
  zone.addEventListener("dragenter", (ev) => {
    ev.preventDefault();
    if (canWriteHere()) { depth++; show(true); }
  });
  zone.addEventListener("dragover", (ev) => { ev.preventDefault(); });
  zone.addEventListener("dragleave", () => { depth = Math.max(0, depth - 1); if (!depth) show(false); });
  zone.addEventListener("drop", (ev) => {
    ev.preventDefault();
    depth = 0; show(false);
    if (!ev.dataTransfer) return;
    const files = [];
    let skippedFolders = 0;
    if (ev.dataTransfer.items) {
      for (const item of ev.dataTransfer.items) {
        if (item.kind !== "file") continue;
        const entry = item.webkitGetAsEntry ? item.webkitGetAsEntry() : null;
        if (entry && entry.isDirectory) { skippedFolders++; continue; }
        const file = item.getAsFile();
        if (file) files.push(file);
      }
    } else {
      for (const file of ev.dataTransfer.files) files.push(file);
    }
    if (skippedFolders) {
      notice("Skipped " + skippedFolders + " folder(s): folder upload is not supported yet.", true);
    }
    if (files.length) enqueueUploads(files);
  });
  document.addEventListener("dragover", (ev) => ev.preventDefault());
  document.addEventListener("drop", (ev) => ev.preventDefault());
})();

/* ---------- transfers (poll only while something is active) ---------- */
function transferActive(t) {
  return TERMINAL_TRANSFER.indexOf(String(t.status || "").toLowerCase()) === -1;
}
async function refreshTransfers() {
  const data = await api("/api/v1/transfers");
  const transfers = Array.isArray(data.transfers) ? data.transfers : [];
  const list = $("transfer-list");
  list.textContent = "";
  $("transfers-empty").hidden = transfers.length > 0;
  for (const t of transfers) {
    const li = document.createElement("li");
    const head = el("div", "transfer-head");
    head.appendChild(el("span", "transfer-name", t.name || t.kind || "transfer"));
    const pct = t.total_bytes ? Math.min(100, Math.round((t.bytes_done / t.total_bytes) * 100)) : null;
    head.appendChild(el("span", "transfer-meta mono",
      [t.kind, t.status, fmtBytes(t.bytes_done) + " / " + fmtBytes(t.total_bytes),
       pct !== null ? pct + "%" : "", fmtTime(t.started_unix)].filter(Boolean).join(" · ")));
    if (transferActive(t)) {
      const cancel = el("button", "btn btn-ghost", "Cancel");
      cancel.type = "button";
      cancel.setAttribute("aria-label", "Cancel transfer " + (t.name || ""));
      cancel.addEventListener("click", async () => {
        cancel.disabled = true;
        try {
          await api("/api/v1/transfers/" + encodeURIComponent(t.id) + "/cancel", { method: "POST" });
          notice("Transfer cancelled.");
        } catch (e) { notice(e.message, true); }
        refreshTransfers().catch(() => {});
      });
      head.appendChild(cancel);
    }
    li.appendChild(head);
    const bar = el("div", "progress");
    const fill = el("div", "progress-bar" +
      (String(t.status).toLowerCase() === "failed" ? " failed" :
       !transferActive(t) ? " done" : ""));
    fill.style.width = (pct !== null ? pct : transferActive(t) ? 0 : 100) + "%";
    bar.appendChild(fill);
    li.appendChild(bar);
    list.appendChild(li);
  }
  if (transfers.some(transferActive)) startTransferPolling();
  else stopTransferPolling();
}
function startTransferPolling() {
  if (state.transferTimer) return;
  if (document.visibilityState === "hidden") return; // resume on visible
  state.transferTimer = setInterval(() => {
    if (document.visibilityState === "hidden") { stopTransferPolling(); return; }
    refreshTransfers().catch(() => stopTransferPolling());
  }, TRANSFER_POLL_MS);
}
function stopTransferPolling() {
  if (state.transferTimer) { clearInterval(state.transferTimer); state.transferTimer = null; }
}

/* ---------- activity log ---------- */
async function refreshLogs() {
  const data = await api("/api/v1/logs");
  const logs = Array.isArray(data.logs) ? data.logs : [];
  const body = $("logs-body");
  body.textContent = "";
  for (const log of logs.slice(-30).reverse()) {
    const tr = document.createElement("tr");
    tr.appendChild(el("td", null, fmtTime(log.ts_unix)));
    const level = String(log.level || "");
    tr.appendChild(el("td", level === "warn" ? "warn" : level === "error" ? "error-l" : "", level));
    tr.appendChild(el("td", null, log.service || ""));
    tr.appendChild(el("td", "log-msg", log.message || ""));
    body.appendChild(tr);
  }
  if (!logs.length) {
    const tr = document.createElement("tr");
    const td = el("td", null, "No activity yet.");
    td.colSpan = 4;
    tr.appendChild(td);
    body.appendChild(tr);
  }
}

/* ---------- Phase 3: tabs, services, websites, media ---------- */
const OVERVIEW_POLL_MS = 12000; // low-frequency, overview/services only
const SERVICE_ICONS = {
  file_server: "folder", websites: "globe", media: "media",
  api: "api", cloud: "cloud", dashboard: "dashboard",
};
function serviceActive(svc) {
  const st = String(svc.status || "").toLowerCase();
  if (["running", "active", "ok", "healthy"].indexOf(st) !== -1) return true;
  if (["stopped", "disabled", "error", "failed"].indexOf(st) !== -1) return false;
  return !!svc.enabled;
}
function stateBadge(text, cls) {
  return el("span", "service-state" + (cls ? " " + cls : ""), text);
}
function configSummary(config) {
  if (!config || typeof config !== "object") return "";
  return Object.keys(config).map((k) => k + "=" + config[k]).join(", ");
}

async function refreshServices() {
  const data = await api("/api/v1/services");
  state.services = Array.isArray(data.services) ? data.services : [];
  renderServices();
  renderOverview();
  return state.services;
}
function renderServiceItem(svc, withActions) {
  const li = document.createElement("li");
  const head = el("div", "service-head");
  const icon = iconSpan(SERVICE_ICONS[svc.id] || "server");
  if (serviceActive(svc)) icon.firstChild.classList.add("on");
  head.appendChild(icon);
  head.appendChild(el("span", "service-name", svc.name || svc.id));
  const st = String(svc.status || (svc.enabled ? "enabled" : "disabled"));
  head.appendChild(stateBadge(st.toUpperCase(),
    serviceActive(svc) ? "on" :
    ["error", "failed"].indexOf(st.toLowerCase()) !== -1 ? "bad" : ""));
  if (svc.health && String(svc.health).toLowerCase() !== st.toLowerCase()) {
    head.appendChild(stateBadge(String(svc.health).toUpperCase(),
      ["ok", "healthy"].indexOf(String(svc.health).toLowerCase()) !== -1 ? "on" : "warn"));
  }
  li.appendChild(head);
  if (svc.description) li.appendChild(el("p", "service-desc", svc.description));
  const meta = [];
  if (typeof svc.active_connections === "number") {
    meta.push(svc.active_connections + " active connections");
  }
  const cfg = configSummary(svc.config);
  if (cfg) meta.push(cfg);
  if (meta.length) li.appendChild(el("div", "service-meta mono", meta.join(" · ")));
  if (svc.error) li.appendChild(el("div", "error", "Error: " + svc.error));
  if (withActions) {
    const actions = el("div", "service-actions");
    const active = serviceActive(svc);
    const btn = el("button", "btn" + (active ? "" : " btn-primary btn-inline"),
      active ? "Stop" : "Start");
    btn.type = "button";
    btn.setAttribute("aria-label", (active ? "Stop " : "Start ") + (svc.name || svc.id));
    btn.addEventListener("click", async () => {
      btn.disabled = true;
      try {
        await api("/api/v1/services/" + encodeURIComponent(svc.id) +
          "/" + (active ? "stop" : "start"), { method: "POST" });
        notice((svc.name || svc.id) + (active ? " stopped." : " started."));
      } catch (e) { notice(e.message, true); }
      refreshServices().catch((e) => notice(e.message, true));
      refreshStatus().catch(() => {});
      refreshLogs().catch(() => {});
    });
    actions.appendChild(btn);
    const tab = { websites: "websites", media: "media", file_server: "files", cloud: "cloud" }[svc.id];
    if (tab) {
      const open = el("button", "btn btn-ghost", "Open");
      open.type = "button";
      open.addEventListener("click", () => selectTab(tab, true));
      actions.appendChild(open);
    }
    li.appendChild(actions);
  }
  return li;
}
function renderServices() {
  const list = $("service-list");
  list.textContent = "";
  for (const svc of state.services) list.appendChild(renderServiceItem(svc, true));
  $("services-empty").hidden = state.services.length > 0;
}
$("services-refresh-btn").addEventListener("click", () => {
  $("services-error").textContent = "";
  refreshServices().catch((e) => { $("services-error").textContent = e.message; });
});

/* Overview: services summary + connection + config summary.
   Transfers/activity sections live here too (Phase 2, moved). */
function kvRow(dl, key, value) {
  const row = el("div", "kv-row");
  row.appendChild(el("dt", null, key));
  row.appendChild(el("dd", "mono", value));
  dl.appendChild(row);
}
function renderOverview() {
  const list = $("overview-services");
  list.textContent = "";
  for (const svc of state.services) list.appendChild(renderServiceItem(svc, false));
  $("overview-services-empty").hidden = state.services.length > 0;

  const s = state.status || {};
  const conn = $("overview-connection");
  conn.textContent = "";
  kvRow(conn, "Address", window.location.origin);
  kvRow(conn, "Bind", s.lan_enabled === undefined ? "—" :
    s.lan_enabled ? "LAN (0.0.0.0)" : "Loopback only (127.0.0.1)");
  kvRow(conn, "Port", s.port !== undefined ? String(s.port) : (window.location.port || "—"));
  const sessions = s.active_sessions !== undefined ? s.active_sessions : s.sessions;
  kvRow(conn, "Active sessions", sessions !== undefined ? String(sessions) : "—");
  kvRow(conn, "Signed in as", state.username || "—");
  kvRow(conn, "Uptime", s.uptime_secs !== undefined ? fmtUptime(s.uptime_secs) : "—");

  const cfg = $("overview-config");
  cfg.textContent = "";
  kvRow(cfg, "Mode", s.read_only ? "Read-only" : "Read-write");
  kvRow(cfg, "Storage roots", String(state.roots.length));
  kvRow(cfg, "Websites", state.sites.length + " defined, " +
    state.sites.filter((x) => x.enabled).length + " enabled, " +
    state.sites.filter((x) => x.public).length + " public");
  kvRow(cfg, "Media items (last browse)", state.mediaTotal === null ? "not browsed yet" :
    String(state.mediaTotal));
  const mediaSvc = state.services.find((x) => x.id === "media");
  kvRow(cfg, "Media thumbnails",
    mediaSvc ? (configSummary(mediaSvc.config) || "see Media service") : "—");
  if (s.version) kvRow(cfg, "Engine version", "v" + s.version);
}

/* Websites CRUD. The web form cannot open Android's SAF picker, so it
   only sends kind:"path" definitions for paths the user types; SAF
   sites are created in the Android app and shown here honestly. */
const SLUG_RE = /^[a-z0-9][a-z0-9-]{0,62}$/;
const RESERVED_SLUGS = ["api", "sites", "assets", "admin", "health"];
function validSlug(slug) {
  return SLUG_RE.test(slug) && RESERVED_SLUGS.indexOf(slug) === -1 &&
    slug.slice(-1) !== "-";
}
async function refreshSites() {
  const data = await api("/api/v1/sites");
  state.sites = Array.isArray(data.sites) ? data.sites :
    Array.isArray(data.websites) ? data.websites : [];
  renderSites();
  renderOverview();
}
function renderSites() {
  const list = $("site-list");
  list.textContent = "";
  for (const site of state.sites) {
    const li = document.createElement("li");
    const head = el("div", "service-head");
    const icon = iconSpan("globe");
    if (site.enabled) icon.firstChild.classList.add("on");
    head.appendChild(icon);
    head.appendChild(el("span", "service-name", site.name || site.slug));
    head.appendChild(stateBadge(site.enabled ? "ENABLED" : "DISABLED",
      site.enabled ? "on" : "bad"));
    if (site.public) head.appendChild(stateBadge("PUBLIC", "warn"));
    head.appendChild(stateBadge(site.kind === "saf" ? "PICKED FOLDER (SAF)" : "PATH", ""));
    li.appendChild(head);
    const url = window.location.origin + "/sites/" + site.slug + "/";
    const meta = el("div", "service-meta mono");
    const link = el("a", null, url);
    link.href = "/sites/" + encodeURIComponent(site.slug) + "/";
    link.target = "_blank";
    link.rel = "noopener";
    meta.appendChild(link);
    if (site.kind === "saf") {
      meta.appendChild(el("div", null,
        "Folder picked in the Android app; change the folder there."));
    } else if (site.path) {
      meta.appendChild(el("div", null, site.path));
    }
    li.appendChild(meta);
    const actions = el("div", "service-actions");
    const toggle = (label, patch) => {
      const btn = el("button", "btn", label);
      btn.type = "button";
      btn.setAttribute("aria-label", label + " " + (site.name || site.slug));
      btn.addEventListener("click", async () => {
        btn.disabled = true;
        try {
          await api("/api/v1/sites/" + encodeURIComponent(site.id),
            { method: "PATCH", body: JSON.stringify(patch) });
          notice("Saved " + (site.name || site.slug) + ".");
          await refreshSites();
        } catch (e) { notice(e.message, true); btn.disabled = false; }
      });
      actions.appendChild(btn);
    };
    toggle(site.enabled ? "Disable" : "Enable", { enabled: !site.enabled });
    toggle(site.public ? "Make private" : "Make public", { public: !site.public });
    const edit = el("button", "btn", "Edit");
    edit.type = "button";
    edit.addEventListener("click", () => fillSiteForm(site));
    actions.appendChild(edit);
    const del = el("button", "btn btn-danger", "Delete");
    del.type = "button";
    del.setAttribute("aria-label", "Delete " + (site.name || site.slug));
    del.addEventListener("click", async () => {
      const ok = await confirmDialog("Delete website",
        "Delete \"" + (site.name || site.slug) + "\"? The folder and its " +
        "contents are not deleted, only the site definition.", "Delete");
      if (!ok) return;
      try {
        await api("/api/v1/sites/" + encodeURIComponent(site.id), { method: "DELETE" });
        notice("Deleted " + (site.name || site.slug) + ".");
        resetSiteForm();
        await refreshSites();
      } catch (e) { notice(e.message, true); }
    });
    actions.appendChild(del);
    li.appendChild(actions);
    list.appendChild(li);
  }
  $("sites-empty").hidden = state.sites.length > 0;
}
function fillSiteForm(site) {
  $("site-id").value = site.id || "";
  $("site-name").value = site.name || "";
  $("site-slug").value = site.slug || "";
  $("site-path").value = site.kind === "path" ? (site.path || "") : "";
  $("site-path").disabled = site.kind === "saf";
  $("site-enabled").checked = !!site.enabled;
  $("site-public").checked = !!site.public;
  $("site-form-title").textContent = "Edit website";
  $("site-submit").textContent = "Save website";
  $("site-cancel-edit").hidden = false;
  $("site-name").focus();
}
function resetSiteForm() {
  $("site-form").reset();
  $("site-id").value = "";
  $("site-path").disabled = false;
  $("site-enabled").checked = true;
  $("site-form-title").textContent = "Add website (existing path)";
  $("site-submit").textContent = "Add website";
  $("site-cancel-edit").hidden = true;
}
$("site-cancel-edit").addEventListener("click", resetSiteForm);
$("site-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const id = $("site-id").value;
  const name = $("site-name").value.trim();
  const slug = $("site-slug").value.trim().toLowerCase();
  const path = $("site-path").value.trim();
  if (!name) { notice("Site name is required.", true); return; }
  if (!validSlug(slug)) {
    notice("Invalid slug: lowercase a-z, 0-9 and hyphens, not a reserved " +
      "name (api, sites, assets, admin, health).", true);
    return;
  }
  if (state.sites.some((x) => x.slug === slug && x.id !== id)) {
    notice("Slug \"" + slug + "\" is already used by another site.", true);
    return;
  }
  const payload = {
    slug, name,
    enabled: $("site-enabled").checked,
    public: $("site-public").checked,
  };
  // Only send a path definition when the user actually typed one;
  // SAF sites keep their Android-picked folder untouched.
  if (path) { payload.kind = "path"; payload.path = path; }
  else if (!id) {
    notice("Enter the folder path on the phone, or add a picked-folder " +
      "(SAF) site from the NODEVA Android app.", true);
    return;
  }
  $("site-submit").disabled = true;
  try {
    if (id) {
      await api("/api/v1/sites/" + encodeURIComponent(id),
        { method: "PATCH", body: JSON.stringify(payload) });
      notice("Saved website " + name + " at /sites/" + slug + "/");
    } else {
      await api("/api/v1/sites",
        { method: "POST", body: JSON.stringify(payload) });
      notice("Added website " + name + " at /sites/" + slug + "/");
    }
    resetSiteForm();
    await refreshSites();
  } catch (e) {
    $("sites-error").textContent = e.message;
    notice(e.message, true);
  } finally {
    $("site-submit").disabled = false;
  }
});

/* Media browse/search/filter/sort + native-controls player.
   Thumbnails may 404/501 when disabled: swap in a vector placeholder. */
let mediaSearchTimer = null;
async function refreshMedia() {
  const data = await api("/api/v1/media" + qs({
    q: state.mediaQuery || null,
    type: state.mediaType || null,
    sort: state.mediaSort,
  }));
  state.mediaItems = Array.isArray(data.items) ? data.items : [];
  state.mediaTotal = typeof data.total === "number" ? data.total : state.mediaItems.length;
  renderMedia();
  renderOverview();
}
function mediaKind(item) {
  const kind = String(item.kind || "").toLowerCase();
  if (["audio", "video", "image"].indexOf(kind) !== -1) return kind;
  const mime = String(item.mime || "");
  if (mime.indexOf("audio/") === 0) return "audio";
  if (mime.indexOf("video/") === 0) return "video";
  if (mime.indexOf("image/") === 0) return "image";
  return "file";
}
function renderMedia() {
  const list = $("media-list");
  list.textContent = "";
  for (const item of state.mediaItems) {
    const kind = mediaKind(item);
    const li = document.createElement("li");
    const thumb = el("div", "media-thumb");
    const img = document.createElement("img");
    img.alt = "";
    img.loading = "lazy";
    img.src = "/api/v1/media/" + encodeURIComponent(item.id) + "/thumbnail";
    img.addEventListener("error", () => {
      thumb.textContent = "";
      thumb.appendChild(iconSpan(kind === "file" ? "file" : kind));
    });
    thumb.appendChild(img);
    li.appendChild(thumb);
    li.appendChild(el("div", "media-name", item.name || item.id));
    li.appendChild(el("div", "media-meta mono",
      [kind, fmtBytes(item.size), item.mime || "",
       fmtTime(item.modified_unix), item.relative || ""]
        .filter(Boolean).join(" · ")));
    const actions = el("div", "service-actions");
    if (kind === "audio" || kind === "video" || kind === "image") {
      const play = el("button", "btn", kind === "image" ? "View" : "Play");
      play.type = "button";
      play.setAttribute("aria-label",
        (kind === "image" ? "View " : "Play ") + (item.name || ""));
      play.addEventListener("click", () => playMedia(item));
      actions.appendChild(play);
    }
    const dl = el("a", "btn btn-ghost", "Download");
    dl.href = "/api/v1/media/" + encodeURIComponent(item.id) + "/stream";
    dl.setAttribute("download", item.name || "");
    dl.setAttribute("aria-label", "Download " + (item.name || ""));
    actions.appendChild(dl);
    li.appendChild(actions);
    list.appendChild(li);
  }
  $("media-empty").hidden = state.mediaItems.length > 0;
  $("media-count").textContent = state.mediaTotal === null ? "" :
    "Showing " + state.mediaItems.length + " of " + state.mediaTotal;
}
function playMedia(item) {
  const kind = mediaKind(item);
  const streamUrl = "/api/v1/media/" + encodeURIComponent(item.id) + "/stream";
  const stage = $("media-stage");
  stage.textContent = "";
  $("media-codec-error").textContent = "";
  $("media-now").textContent = item.name || item.id;
  const dl = $("media-download");
  dl.href = streamUrl;
  dl.setAttribute("download", item.name || "");
  $("media-player").hidden = false;
  const codecHint = "This browser could not play this file — its codec " +
    "is probably not supported here (NODEVA streams the original, no " +
    "transcoding). Download it and play it in a local player instead.";
  if (kind === "image") {
    const img = document.createElement("img");
    img.alt = item.name || "media image";
    img.src = streamUrl;
    img.addEventListener("error", () => {
      $("media-codec-error").textContent = codecHint;
    });
    stage.appendChild(img);
  } else {
    const player = document.createElement(kind === "audio" ? "audio" : "video");
    player.controls = true;
    player.preload = "metadata";
    if (kind === "video") player.playsInline = true;
    player.setAttribute("aria-label", item.name || "media player");
    if (item.mime && player.canPlayType && player.canPlayType(item.mime) === "") {
      $("media-codec-error").textContent = codecHint;
    }
    player.addEventListener("error", () => {
      $("media-codec-error").textContent = codecHint;
    }, true);
    player.src = streamUrl;
    stage.appendChild(player);
    const promise = player.play && player.play();
    if (promise && promise.catch) promise.catch(() => { /* user presses play */ });
  }
  $("media-player").scrollIntoView({ block: "nearest" });
}
$("media-close").addEventListener("click", () => {
  const stage = $("media-stage");
  const player = stage.querySelector("audio,video");
  if (player) { player.pause(); player.removeAttribute("src"); player.load(); }
  stage.textContent = "";
  $("media-player").hidden = true;
});
$("media-search").addEventListener("input", (ev) => {
  clearTimeout(mediaSearchTimer);
  mediaSearchTimer = setTimeout(() => {
    state.mediaQuery = ev.target.value.trim();
    refreshMedia().catch((e) => { $("media-error").textContent = e.message; });
  }, 300);
});
$("media-type").addEventListener("change", (ev) => {
  state.mediaType = ev.target.value;
  refreshMedia().catch((e) => { $("media-error").textContent = e.message; });
});
$("media-sort").addEventListener("change", (ev) => {
  state.mediaSort = ev.target.value;
  refreshMedia().catch((e) => { $("media-error").textContent = e.message; });
});


/* ---------- Phase 4: Personal Cloud ----------
   Pairs sync shared roots on the phone; this browser only manages
   them. Manual sync always dry-runs first; deletions need an explicit
   checkbox in the plan preview. Sensitive mutations send a fresh
   replay nonce + timestamp (docs/SYNC-PROTOCOL.md). Polling runs only
   while the Cloud tab is active, the page visible, and a run active. */
state.cloud = { status: null, pairs: [], conflicts: [], history: [], timer: null };

function nonceHeaders() {
  const bytes = new Uint8Array(16);
  (window.crypto || {}).getRandomValues
    ? window.crypto.getRandomValues(bytes)
    : bytes.forEach((_, i) => { bytes[i] = Math.floor(Math.random() * 256); });
  const nonce = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return {
    "X-Nodeva-Nonce": nonce,
    "X-Nodeva-Timestamp": String(Math.floor(Date.now() / 1000)),
  };
}
function rootNameById(id) {
  const root = state.roots.find((r) => r.id === id);
  return root ? root.name : id;
}
function pairNameById(id) {
  const pair = state.cloud.pairs.find((x) => x.id === id);
  return pair ? pair.name : String(id).slice(0, 8);
}

async function refreshCloud() {
  const [status, pairs, conflicts, history] = await Promise.all([
    api("/api/v1/cloud/status"),
    api("/api/v1/sync/pairs"),
    api("/api/v1/sync/conflicts"),
    api("/api/v1/sync/history"),
  ]);
  state.cloud.status = status;
  state.cloud.pairs = Array.isArray(pairs.pairs) ? pairs.pairs : [];
  state.cloud.conflicts = Array.isArray(conflicts.conflicts) ? conflicts.conflicts : [];
  state.cloud.history = Array.isArray(history.history) ? history.history : [];
  renderCloud();
  restartCloudPolling();
}
function restartCloudPolling() {
  if (state.cloud.timer) { clearInterval(state.cloud.timer); state.cloud.timer = null; }
  const runs = (state.cloud.status && state.cloud.status.active_runs) || [];
  if (state.tab !== "cloud" || !runs.length) return;
  if (document.visibilityState === "hidden") return;
  state.cloud.timer = setInterval(() => {
    if (document.visibilityState === "hidden") return;
    refreshCloud().catch(() => {});
  }, 2000);
}
function renderCloud() {
  const st = state.cloud.status || {};
  const dl = $("cloud-overview");
  dl.textContent = "";
  const lastSync = state.cloud.pairs.reduce(
    (m, x) => Math.max(m, x.last_sync_at || 0), 0);
  kvRow(dl, "Cloud service", st.running ? "Running" : "Stopped");
  kvRow(dl, "Sync state", st.paused ? "Paused (all)" : "Active");
  kvRow(dl, "Pairs", String(state.cloud.pairs.length));
  kvRow(dl, "Pending conflicts", String(state.cloud.conflicts.length));
  kvRow(dl, "Last sync", lastSync ? fmtTime(lastSync) : "never");
  kvRow(dl, "Network (from phone)", st.network_state || "unknown");
  if (st.load_error) kvRow(dl, "State error", String(st.load_error));
  $("cloud-pause-btn").textContent = st.paused ? "Resume all sync" : "Pause all sync";

  // Active runs + progress + cancel.
  const runsBox = $("cloud-runs");
  runsBox.textContent = "";
  for (const run of st.active_runs || []) {
    const wrap = el("div", "cloud-run");
    const pct = run.files_total > 0
      ? Math.min(100, Math.round((run.files_done * 100) / run.files_total)) : null;
    wrap.appendChild(el("p", "mono",
      pairNameById(run.pair_id) + " · " + run.phase + " · " +
      run.files_done + "/" + run.files_total + " files · " +
      fmtBytes(run.bytes_done) +
      (run.bytes_total > 0 ? " / " + fmtBytes(run.bytes_total) : "") +
      (run.current_file ? " · " + run.current_file : "")));
    const bar = el("div", "progress");
    bar.setAttribute("role", "progressbar");
    bar.setAttribute("aria-label", "Sync progress for " + pairNameById(run.pair_id));
    if (pct !== null) bar.setAttribute("aria-valuenow", String(pct));
    const fill = el("div", "progress-bar");
    fill.style.width = (pct === null ? 0 : pct) + "%";
    bar.appendChild(fill);
    wrap.appendChild(bar);
    const cancel = el("button", "btn", "Cancel sync");
    cancel.type = "button";
    cancel.addEventListener("click", async () => {
      cancel.disabled = true;
      try {
        await api("/api/v1/sync/pairs/" + encodeURIComponent(run.pair_id) + "/cancel",
          { method: "POST" });
        notice("Cancel requested.");
      } catch (e) { notice(e.message, true); }
      refreshCloud().catch(() => {});
    });
    wrap.appendChild(cancel);
    runsBox.appendChild(wrap);
  }

  // Pair form root options (existing shared roots only).
  for (const selectId of ["pair-source", "pair-dest"]) {
    const select = $(selectId);
    const keep = select.value;
    select.textContent = "";
    for (const root of state.roots) {
      const opt = document.createElement("option");
      opt.value = root.id;
      opt.textContent = root.name + (root.read_only ? " (read-only)" : "") +
        (root.available === false ? " (unavailable)" : "");
      select.appendChild(opt);
    }
    if (keep) select.value = keep;
  }
  if ($("pair-source").value === $("pair-dest").value && state.roots.length > 1) {
    $("pair-dest").selectedIndex = 1;
  }

  const list = $("pair-list");
  list.textContent = "";
  const activeIds = new Set((st.active_runs || []).map((r) => r.pair_id));
  for (const pair of state.cloud.pairs) {
    const li = document.createElement("li");
    const head = el("div", "service-head");
    const icon = iconSpan("cloud");
    if (pair.enabled) icon.firstChild.classList.add("on");
    head.appendChild(icon);
    head.appendChild(el("span", "service-name", pair.name));
    head.appendChild(stateBadge(
      activeIds.has(pair.id) ? "SYNCING" : String(pair.last_status || "never_run").toUpperCase(),
      activeIds.has(pair.id) ? "warn" : ""));
    li.appendChild(head);
    const a = rootNameById(pair.source_root_id);
    const b = rootNameById(pair.dest_root_id);
    const dir = pair.direction === "from_nodeva" ? b + " → " + a
      : pair.direction === "two_way" ? a + " ⇄ " + b + " (two-way)" : a + " → " + b;
    li.appendChild(el("p", "service-desc", dir));
    li.appendChild(el("div", "service-meta mono",
      "conflicts: " + pair.conflict_policy + " · deletions: " + pair.deletion_policy +
      " · network: " + pair.network_requirement + " · schedule: " + pair.schedule +
      (pair.last_sync_at ? " · last sync " + fmtTime(pair.last_sync_at) : "") +
      (pair.enabled ? "" : " · disabled")));
    const actions = el("div", "service-actions");
    const syncBtn = el("button", "btn btn-primary btn-inline",
      activeIds.has(pair.id) ? "Syncing…" : "Sync now");
    syncBtn.type = "button";
    syncBtn.disabled = activeIds.has(pair.id) || !pair.enabled;
    syncBtn.addEventListener("click", () => dryRunThenSync(pair));
    actions.appendChild(syncBtn);
    const edit = el("button", "btn", "Edit");
    edit.type = "button";
    edit.addEventListener("click", () => fillPairForm(pair));
    actions.appendChild(edit);
    const toggle = el("button", "btn", pair.enabled ? "Disable" : "Enable");
    toggle.type = "button";
    toggle.addEventListener("click", async () => {
      toggle.disabled = true;
      try {
        await api("/api/v1/sync/pairs/" + encodeURIComponent(pair.id), {
          method: "PATCH", body: JSON.stringify({ enabled: !pair.enabled }),
        });
        notice("Pair " + (pair.enabled ? "disabled." : "enabled."));
      } catch (e) { notice(e.message, true); }
      refreshCloud().catch(() => {});
    });
    actions.appendChild(toggle);
    const remove = el("button", "btn btn-ghost", "Remove pair");
    remove.type = "button";
    remove.addEventListener("click", async () => {
      const ok = await confirmDialog("Remove pair '" + pair.name + "'?",
        "Only the pair definition and its sync baseline are removed. " +
        "Files in both folders are NOT deleted. History is kept.", "Remove pair");
      if (!ok) return;
      try {
        await api("/api/v1/sync/pairs/" + encodeURIComponent(pair.id),
          { method: "DELETE", headers: nonceHeaders() });
        notice("Pair removed; files untouched.");
      } catch (e) { notice(e.message, true); }
      refreshCloud().catch(() => {});
    });
    actions.appendChild(remove);
    li.appendChild(actions);
    list.appendChild(li);
  }
  $("pairs-empty").hidden = state.cloud.pairs.length > 0;

  // Conflicts, side by side.
  const clist = $("conflict-list");
  clist.textContent = "";
  for (const conflict of state.cloud.conflicts) {
    const pair = state.cloud.pairs.find((x) => x.id === conflict.pair_id);
    const aName = pair ? rootNameById(pair.source_root_id) : "Side A (local)";
    const bName = pair ? rootNameById(pair.dest_root_id) : "Side B (remote)";
    const li = document.createElement("li");
    li.appendChild(el("div", "service-name", conflict.path));
    li.appendChild(el("div", "service-meta mono",
      pairNameById(conflict.pair_id) + " · " + conflict.reason +
      " · detected " + fmtTime(conflict.detected_at)));
    const sides = el("div", "conflict-sides");
    for (const [label, size, mtime] of [
      [aName, conflict.a_size, conflict.a_mtime],
      [bName, conflict.b_size, conflict.b_mtime],
    ]) {
      const col = el("div", "conflict-side");
      col.appendChild(el("div", "conflict-side-label", label));
      col.appendChild(el("div", "mono",
        size === null || size === undefined
          ? "deleted / absent"
          : fmtBytes(size) + " · " + fmtTime(mtime)));
      sides.appendChild(col);
    }
    li.appendChild(sides);
    const actions = el("div", "service-actions");
    for (const [label, resolution] of [
      ["Keep " + aName, "keep_local"],
      ["Keep " + bName, "keep_remote"],
      ["Keep both", "keep_both"],
    ]) {
      const btn = el("button", "btn", label);
      btn.type = "button";
      btn.setAttribute("aria-label", label + " for " + conflict.path);
      btn.addEventListener("click", async () => {
        btn.disabled = true;
        try {
          await api("/api/v1/sync/conflicts/" + encodeURIComponent(conflict.id) + "/resolve", {
            method: "POST", headers: nonceHeaders(),
            body: JSON.stringify({ resolution }),
          });
          notice("Conflict resolved: " + label + ".");
        } catch (e) { notice(e.message, true); }
        refreshCloud().catch(() => {});
      });
      actions.appendChild(btn);
    }
    li.appendChild(actions);
    clist.appendChild(li);
  }
  $("conflicts-empty").hidden = state.cloud.conflicts.length > 0;

  // Activity / history, newest first.
  const hlist = $("history-list");
  hlist.textContent = "";
  for (const h of [...state.cloud.history].reverse().slice(0, 15)) {
    const li = document.createElement("li");
    li.appendChild(el("div", "mono",
      fmtTime(h.finished_at) + " · " + pairNameById(h.pair_id) + " · " + h.status));
    li.appendChild(el("div", "service-meta mono",
      "+" + h.added + " added · " + h.updated + " updated · " + h.deleted +
      " deleted · " + h.moved + " moved · " + h.skipped + " skipped · " +
      h.conflicts + " conflicts · " + h.errors + " errors · " + fmtBytes(h.bytes)));
    hlist.appendChild(li);
  }
  $("history-empty").hidden = state.cloud.history.length > 0;
}

async function dryRunThenSync(pair) {
  notice("Scanning both folders (dry-run)…");
  let plan;
  try {
    const data = await api("/api/v1/sync/pairs/" + encodeURIComponent(pair.id) + "/start", {
      method: "POST", headers: nonceHeaders(),
      body: JSON.stringify({ dry_run: true }),
    });
    plan = data.plan || {};
  } catch (e) { notice(e.message, true); return; }
  const count = (key) => (Array.isArray(plan[key]) ? plan[key].length : 0);
  const deletes = count("delete");
  const box = $("cloud-plan");
  box.textContent = "";
  const panel = el("div", "panel cloud-plan-panel");
  panel.appendChild(el("h2", null, "Sync '" + pair.name + "'? Dry-run preview"));
  panel.appendChild(el("p", "mono",
    "Add " + count("add") + " · Update " + count("update") + " · Delete " + deletes +
    " · Conflict " + count("conflict") + " · Move " + count("moves") +
    " · Skip " + count("skip") +
    (plan.truncated ? " · scan hit its cap — sync will refuse rather than guess" : "")));
  const samples = [];
  for (const key of ["delete", "conflict"]) {
    for (const item of (plan[key] || []).slice(0, 5)) samples.push(key + ": " + item.path);
    if (count(key) > 5) samples.push("… and " + (count(key) - 5) + " more " + key);
  }
  if (samples.length) panel.appendChild(el("p", "mono dim", samples.join("\n")));
  let confirmBox = null;
  if (deletes > 0) {
    const label = el("label", "check-label");
    confirmBox = document.createElement("input");
    confirmBox.type = "checkbox";
    confirmBox.id = "cloud-confirm-deletions";
    label.appendChild(confirmBox);
    label.appendChild(document.createTextNode(
      " I understand " + deletes + " file(s) will be deleted"));
    panel.appendChild(label);
  }
  const actions = el("div", "form-actions");
  const go = el("button", "btn btn-primary btn-inline", "Sync now");
  go.type = "button";
  go.disabled = deletes > 0;
  if (confirmBox) {
    confirmBox.addEventListener("change", () => { go.disabled = !confirmBox.checked; });
  }
  go.addEventListener("click", async () => {
    go.disabled = true;
    try {
      await api("/api/v1/sync/pairs/" + encodeURIComponent(pair.id) + "/start", {
        method: "POST", headers: nonceHeaders(),
        body: JSON.stringify({
          dry_run: false,
          confirm_deletions: deletes > 0 && !!(confirmBox && confirmBox.checked),
          wait: false,
        }),
      });
      notice("Sync started.");
      box.textContent = "";
    } catch (e) { notice(e.message, true); go.disabled = false; }
    refreshCloud().catch(() => {});
  });
  actions.appendChild(go);
  const cancel = el("button", "btn", "Cancel");
  cancel.type = "button";
  cancel.addEventListener("click", () => { box.textContent = ""; });
  actions.appendChild(cancel);
  panel.appendChild(actions);
  box.appendChild(panel);
  go.focus();
}

function fillPairForm(pair) {
  $("pair-id").value = pair.id;
  $("pair-name").value = pair.name;
  $("pair-source").value = pair.source_root_id;
  $("pair-dest").value = pair.dest_root_id;
  $("pair-direction").value = pair.direction;
  $("pair-conflict").value = pair.conflict_policy;
  $("pair-deletion").value = pair.deletion_policy;
  $("pair-network").value = pair.network_requirement;
  $("pair-schedule").value = pair.schedule;
  $("pair-enabled").checked = !!pair.enabled;
  $("pair-form-title").textContent = "Edit sync pair";
  $("pair-submit").textContent = "Save pair";
  $("pair-cancel-edit").hidden = false;
  updateDeletionWarning();
  $("pair-name").focus();
}
function resetPairForm() {
  $("pair-form").reset();
  $("pair-id").value = "";
  $("pair-form-title").textContent = "New sync pair";
  $("pair-submit").textContent = "Create pair";
  $("pair-cancel-edit").hidden = true;
  updateDeletionWarning();
  renderCloud();
}
function updateDeletionWarning() {
  $("pair-deletion-warning").hidden = $("pair-deletion").value !== "propagate";
}
$("pair-deletion").addEventListener("change", updateDeletionWarning);
$("pair-cancel-edit").addEventListener("click", resetPairForm);
$("pair-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const payload = {
    name: $("pair-name").value.trim(),
    source_root_id: $("pair-source").value,
    dest_root_id: $("pair-dest").value,
    direction: $("pair-direction").value,
    conflict_policy: $("pair-conflict").value,
    deletion_policy: $("pair-deletion").value,
    network_requirement: $("pair-network").value,
    schedule: $("pair-schedule").value,
    enabled: $("pair-enabled").checked,
  };
  if (!payload.name) { notice("Pair name is required.", true); return; }
  if (payload.source_root_id === payload.dest_root_id) {
    notice("Source and destination must be different folders.", true);
    return;
  }
  const id = $("pair-id").value;
  try {
    if (id) {
      await api("/api/v1/sync/pairs/" + encodeURIComponent(id),
        { method: "PATCH", body: JSON.stringify(payload) });
      notice("Pair saved.");
    } else {
      await api("/api/v1/sync/pairs",
        { method: "POST", body: JSON.stringify(payload) });
      notice("Pair created.");
    }
    resetPairForm();
  } catch (e) { notice(e.message, true); }
  refreshCloud().catch((e) => { $("cloud-error").textContent = e.message; });
});
$("cloud-pause-btn").addEventListener("click", async () => {
  const paused = !!(state.cloud.status && state.cloud.status.paused);
  try {
    await api("/api/v1/cloud/" + (paused ? "resume" : "pause"), { method: "POST" });
    notice(paused ? "Sync resumed." : "Sync paused; active runs cancelled.");
  } catch (e) { notice(e.message, true); }
  refreshCloud().catch(() => {});
});
$("cloud-refresh-btn").addEventListener("click", () => {
  $("cloud-error").textContent = "";
  refreshCloud().catch((e) => { $("cloud-error").textContent = e.message; });
});


/* ---------- Phase 5: diagnostics (measured, low-frequency) ----------
   Fetches GET /api/v1/diagnostics only while the Diagnostics tab is
   active AND the page is visible. Cadence: 5 s, or 15 s in Lite
   Mode; if the payload carries diagnostics_interval_secs that wins.
   Null fields render as "n/a (not measurable)" — never estimated. */
state.diag = { timer: null, intervalMs: 5000, lite: false };
const THERMAL_LABELS = ["none", "light", "moderate", "severe", "critical",
  "emergency", "shutdown"];
function diagVal(v) {
  if (v === null || v === undefined) return "n/a (not measurable)";
  if (Array.isArray(v)) return String(v.length);
  if (typeof v === "object") {
    const n = v.pending !== undefined ? v.pending
      : v.depth !== undefined ? v.depth
      : v.queue !== undefined ? v.queue
      : v.count !== undefined ? v.count : null;
    return n === null || n === undefined ? "n/a (not measurable)" : String(n);
  }
  return String(v);
}
function diagBytes(v) {
  return (v === null || v === undefined || isNaN(v))
    ? "n/a (not measurable)" : fmtBytes(v);
}
function renderDiagnostics(d) {
  pushEngineSample(d.active_connections, d.active_transfers);
  const cache = d.cache || {};
  const eff = d.effective || {};
  state.diag.lite = !!d.lite_mode;
  $("diag-lite-badge").hidden = !state.diag.lite;

  const engine = $("diag-engine"); engine.textContent = "";
  kvRow(engine, "Engine state", diagVal(d.engine_state));
  kvRow(engine, "Uptime", d.uptime_secs === null || d.uptime_secs === undefined
    ? "n/a (not measurable)" : fmtUptime(d.uptime_secs));
  kvRow(engine, "Lite Mode", state.diag.lite
    ? "ON — reduced concurrency, small cache, deferred sync" : "off");
  kvRow(engine, "Worker threads (effective)", diagVal(eff.worker_threads));
  kvRow(engine, "Transfer buffer (effective)", diagBytes(eff.transfer_buffer_bytes));
  kvRow(engine, "Max concurrent transfers (effective)",
    diagVal(eff.max_concurrent_transfers));

  const load = $("diag-load"); load.textContent = "";
  kvRow(load, "Active connections", diagVal(d.active_connections));
  kvRow(load, "Active transfers", diagVal(d.active_transfers));
  kvRow(load, "Active services", diagVal(d.active_services));
  kvRow(load, "Sync queue", diagVal(d.sync_queue));

  const proc = $("diag-process"); proc.textContent = "";
  kvRow(proc, "RSS (measured)", diagBytes(d.rss_bytes));
  kvRow(proc, "Threads (measured)", diagVal(d.thread_count));
  kvRow(proc, "Open file descriptors (measured)", diagVal(d.open_fds));

  const cacheDl = $("diag-cache"); cacheDl.textContent = "";
  kvRow(cacheDl, "Thumbnail items", diagVal(cache.thumbnail_items));
  kvRow(cacheDl, "Thumbnail cache size", diagBytes(cache.thumbnail_bytes));
  kvRow(cacheDl, "Thumbnail cache limit", diagBytes(cache.thumbnail_max_bytes));

  const thermal = $("diag-thermal"); thermal.textContent = "";
  const level = (d.thermal_level === null || d.thermal_level === undefined)
    ? null : Number(d.thermal_level);
  kvRow(thermal, "Thermal level", level === null || isNaN(level)
    ? "n/a (not measurable)"
    : (THERMAL_LABELS[level] || "level " + level) + " (level " + level + ")");
  const warn = $("diag-thermal-warning");
  if (level !== null && !isNaN(level) && level >= 3) {
    warn.hidden = false;
    warn.textContent = "Warning: device is hot (thermal " +
      (THERMAL_LABELS[level] || level) + "). Concurrent work is reduced, " +
      "sync is deferred, thumbnails pause. The server is not shut down " +
      "automatically.";
  } else {
    warn.hidden = true;
    warn.textContent = "";
  }

  const payloadInterval = d.diagnostics_interval_secs !== undefined
    ? d.diagnostics_interval_secs
    : (eff.diagnostics_interval_secs !== undefined
        ? eff.diagnostics_interval_secs : null);
  state.diag.intervalMs = payloadInterval
    ? Math.max(1000, Number(payloadInterval) * 1000)
    : (state.diag.lite ? 15000 : 5000);
  $("diag-meta").textContent = "Measured by the engine · refreshes every " +
    Math.round(state.diag.intervalMs / 1000) + " s while this tab is open" +
    (state.diag.lite ? " (Lite Mode)" : "") +
    " · updated " + new Date().toLocaleTimeString();
}
async function refreshDiagnostics() {
  const d = await api("/api/v1/diagnostics");
  renderDiagnostics(d || {});
}
function stopDiagnosticsPolling() {
  if (state.diag.timer) { clearTimeout(state.diag.timer); state.diag.timer = null; }
}
function scheduleDiagnostics() {
  stopDiagnosticsPolling();
  if (!state.csrfToken || state.tab !== "diagnostics") return;
  if (document.visibilityState === "hidden") return;
  state.diag.timer = setTimeout(() => {
    state.diag.timer = null;
    if (state.tab !== "diagnostics" ||
        document.visibilityState === "hidden") return;
    refreshDiagnostics()
      .catch((e) => { $("diag-error").textContent = e.message; })
      .then(scheduleDiagnostics);
  }, state.diag.intervalMs);
}
$("diag-refresh-btn").addEventListener("click", () => {
  $("diag-error").textContent = "";
  refreshDiagnostics()
    .catch((e) => { $("diag-error").textContent = e.message; })
    .then(scheduleDiagnostics);
});

/* Tabs: click + arrow-key navigation, roving tabindex. */
const TABS = ["overview", "files", "services", "websites", "media", "cloud", "diagnostics"];
function selectTab(tab, focus) {
  state.tab = tab;
  for (const name of TABS) {
    const btn = $("tabbtn-" + name);
    const panel = $("tab-" + name);
    const selected = name === tab;
    btn.setAttribute("aria-selected", selected ? "true" : "false");
    btn.tabIndex = selected ? 0 : -1;
    panel.hidden = !selected;
    if (selected && focus) btn.focus();
  }
  // Lazy-load each tab's data the first time it is opened, then keep
  // it fresh on revisit without polling in the background.
  if (!state.csrfToken) return;
  if (tab === "overview" || tab === "services") {
    refreshServices().catch(() => {});
    if (tab === "overview") {
      refreshTransfers().catch(() => {});
      refreshLogs().catch(() => {});
    }
  } else if (tab === "websites") {
    refreshSites().catch((e) => { $("sites-error").textContent = e.message; });
  } else if (tab === "media") {
    refreshMedia().catch((e) => { $("media-error").textContent = e.message; });
  } else if (tab === "cloud") {
    refreshCloud().catch((e) => { $("cloud-error").textContent = e.message; });
  } else if (tab === "diagnostics") {
    $("diag-error").textContent = "";
    refreshDiagnostics()
      .catch((e) => { $("diag-error").textContent = e.message; })
      .then(scheduleDiagnostics);
  }
  if (tab !== "diagnostics") stopDiagnosticsPolling();
  if (tab !== "cloud") restartCloudPolling();
  restartOverviewPolling();
}
for (const name of TABS) {
  $("tabbtn-" + name).addEventListener("click", () => selectTab(name, false));
}
document.querySelector(".tabs").addEventListener("keydown", (ev) => {
  if (["ArrowLeft", "ArrowRight", "Home", "End"].indexOf(ev.key) === -1) return;
  ev.preventDefault();
  const idx = TABS.indexOf(state.tab);
  let next = idx;
  if (ev.key === "ArrowRight") next = (idx + 1) % TABS.length;
  else if (ev.key === "ArrowLeft") next = (idx - 1 + TABS.length) % TABS.length;
  else if (ev.key === "Home") next = 0;
  else if (ev.key === "End") next = TABS.length - 1;
  selectTab(TABS[next], true);
});

/* Low-frequency refresh: only while Overview/Services is the active
   tab and the page is visible. Everything else is on-demand. */
function restartOverviewPolling() {
  if (state.overviewTimer) { clearInterval(state.overviewTimer); state.overviewTimer = null; }
  if (!state.csrfToken) return;
  if (state.tab !== "overview" && state.tab !== "services") return;
  if (document.visibilityState === "hidden") return;
  state.overviewTimer = setInterval(() => {
    if (document.visibilityState === "hidden") return;
    refreshStatus().catch(() => {});
    refreshServices().catch(() => {});
    if (state.tab === "overview") refreshLogs().catch(() => {});
  }, OVERVIEW_POLL_MS);
}
document.addEventListener("visibilitychange", () => {
  restartOverviewPolling();
  restartCloudPolling();
  if (document.visibilityState === "hidden") {
    stopDiagnosticsPolling();
    stopTransferPolling();
  } else {
    if (state.tab === "diagnostics" && state.csrfToken) {
      refreshDiagnostics().catch(() => {}).then(scheduleDiagnostics);
    }
    if (state.tab === "overview" && state.csrfToken) {
      refreshTransfers().catch(() => {}); // restarts polling if active
    }
  }
});

/* ---------- toolbar wiring ---------- */
let searchTimer = null;
$("search-input").addEventListener("input", (ev) => {
  $("search-clear").hidden = !ev.target.value;
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => {
    state.query = ev.target.value.trim();
    state.offset = 0;
    refreshFiles(false);
  }, 300);
});
$("search-clear").addEventListener("click", () => {
  $("search-input").value = "";
  $("search-clear").hidden = true;
  state.query = "";
  state.offset = 0;
  refreshFiles(false);
  $("search-input").focus();
});
$("sort-select").addEventListener("change", (ev) => {
  state.sort = ev.target.value;
  state.offset = 0;
  refreshFiles(false);
});
$("order-btn").addEventListener("click", () => {
  state.order = state.order === "asc" ? "desc" : "asc";
  state.offset = 0;
  refreshFiles(false);
});
document.querySelectorAll(".th-btn").forEach((btn) => {
  btn.addEventListener("click", () => {
    if (state.sort === btn.dataset.sort) {
      state.order = state.order === "asc" ? "desc" : "asc";
    } else {
      state.sort = btn.dataset.sort;
      state.order = "asc";
    }
    state.offset = 0;
    refreshFiles(false);
  });
});
$("load-more-btn").addEventListener("click", () => {
  state.offset = state.entries.length;
  refreshFiles(true);
});
$("root-select").addEventListener("change", (ev) => {
  const rootId = ev.target.value;
  if (!rootId) { navigateTo(0); return; }
  const entry = state.rootEntries.find((e) => e.root_id === rootId || e.id === rootId);
  const root = state.roots.find((r) => r.id === rootId);
  if (entry) { state.stack = []; openEntry(entry); }
  else if (root) {
    state.stack = [{
      id: root.id, name: root.name, rootId: root.id,
      capabilities: null, readOnly: !!root.read_only,
    }];
    state.offset = 0;
    refreshFiles(false);
  }
});
$("refresh-btn").addEventListener("click", () => refreshAll());

/* ---------- auth ---------- */
async function refreshAll() {
  await refreshHealth();
  try { await refreshStatus(); } catch (e) { notice(e.message, true); return; }
  try { await refreshRoots(); } catch (e) { notice(e.message, true); }
  await refreshFiles(false);
  refreshTransfers().catch(() => {});
  refreshLogs().catch(() => {});
  refreshServices().catch(() => {});
  refreshSites().catch(() => {});
  renderOverview();
  restartOverviewPolling();
}
$("login-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  $("login-error").textContent = "";
  $("login-submit").disabled = true;
  try {
    const res = await fetch("/api/v1/auth/login", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        username: $("login-user").value,
        password: $("login-pass").value,
      }),
    });
    let data = null;
    try { data = await res.json(); } catch (e) { data = null; }
    if (!res.ok) throw new Error(errorMessage(data, "Login failed (" + res.status + ")"));
    state.csrfToken = data.csrf_token || null;
    state.username = data.username || $("login-user").value;
    $("login-pass").value = "";
    showApp();
    await refreshAll();
  } catch (e) {
    $("login-error").textContent = e.message;
  } finally {
    $("login-submit").disabled = false;
  }
});
$("logout-btn").addEventListener("click", async () => {
  try { await api("/api/v1/auth/logout", { method: "POST" }); } catch (e) { /* already out */ }
  state.stack = []; state.entries = []; state.uploadQueue = [];
  state.services = []; state.sites = []; state.mediaItems = []; state.mediaTotal = null;
  state.cloud = { status: null, pairs: [], conflicts: [], history: [], timer: null };
  stopDiagnosticsPolling();
  showLogin();
});

/* Boot: restore session (and CSRF token) if the cookie is still valid. */
(async function boot() {
  await refreshHealth();
  try {
    const session = await api("/api/v1/session");
    state.csrfToken = session.csrf_token || null;
    state.username = session.username || null;
    showApp();
    await refreshAll();
  } catch (e) {
    showLogin();
  }
})();
