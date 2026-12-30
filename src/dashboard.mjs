import { createHash, randomBytes, timingSafeEqual } from 'node:crypto';
import { isLoopbackHost } from './config.mjs';

const LOOPBACK_ADDRESSES = new Set(['127.0.0.1', '::1', '::ffff:127.0.0.1']);
const FORWARDING_HEADERS = [
  'cf-connecting-ip',
  'x-forwarded-for',
  'x-forwarded-host',
  'x-forwarded-proto',
  'x-real-ip',
  'true-client-ip',
  'forwarded',
];
const SESSION_HEADER = 'x-dashboard-session';
const SESSION_TTL_MS = 8 * 60 * 60 * 1000;
const TICKET_TTL_MS = 60 * 1000;

/**
 * True for a request made on this computer, without a proxy, to a loopback address. The Host check
 * stops a web page that points its own domain name at 127.0.0.1 from reading the dashboard.
 *
 * @param {import('node:http').IncomingMessage} req
 */
export function isLocalOnlyRequest(req) {
  if (!LOOPBACK_ADDRESSES.has(req?.socket?.remoteAddress)) return false;
  if (FORWARDING_HEADERS.some((name) => req.headers?.[name] !== undefined)) return false;
  return isLoopbackHost(String(req.headers?.host ?? '').replace(/:\d+$/, ''));
}

const digest = (value) => createHash('sha256').update(String(value)).digest('hex');

/**
 * Dashboard sign-in, kept in memory. The desktop app asks for a one-time ticket with the Bearer key
 * and opens the browser with it; the page trades the ticket for a session. Without the desktop app,
 * the user pastes the Bearer key into the page once.
 */
export function createDashboardAuth({ now = Date.now } = {}) {
  const tickets = new Map();
  const sessions = new Map();
  const issue = (store, ttl) => {
    for (const [key, expires] of store) if (expires <= now()) store.delete(key);
    const value = randomBytes(32).toString('base64url');
    store.set(digest(value), now() + ttl);
    return value;
  };
  return {
    issueTicket: () => issue(tickets, TICKET_TTL_MS),
    redeemTicket(ticket) {
      const key = digest(ticket);
      const valid = (tickets.get(key) ?? 0) > now();
      tickets.delete(key);
      return valid;
    },
    openSession: () => issue(sessions, SESSION_TTL_MS),
    isSessionValid: (session) => Boolean(session) && (sessions.get(digest(session)) ?? 0) > now(),
    closeSession: (session) => sessions.delete(digest(session)),
  };
}

/** Compare secrets without revealing how much of a guess was right. */
export function isBearerValid(req, apiKey) {
  const match = String(req.headers?.authorization ?? '').match(/^Bearer\s+(.+)$/i);
  if (!match || !apiKey) return false;
  return timingSafeEqual(Buffer.from(digest(match[1].trim())), Buffer.from(digest(apiKey)));
}

const DASHBOARD_HTML = `<!DOCTYPE html>
<html lang="vi">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>AI Handoff Hub — Bảng điều khiển</title>
<style>
  :root {
    --bg: #0b0f17;
    --surface: #121826;
    --surface-2: #182132;
    --border: #263248;
    --text: #e6edf7;
    --muted: #8b9bb4;
    --accent: #60a5fa;
    --pending: #f59e0b;
    --progress: #38bdf8;
    --done: #34d399;
    --danger: #f87171;
    --claude: #e08b5e;
    --chatgpt: #34d399;
    --gemini: #818cf8;
    --other-ai: #c084fc;
  }
  * { box-sizing: border-box; }
  html, body {
    margin: 0;
    padding: 0;
    background: var(--bg);
    color: var(--text);
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
    font-size: 14px;
    line-height: 1.5;
  }
  .container {
    max-width: 1440px;
    margin: 0 auto;
    padding: 20px;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 16px 20px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 12px;
    margin-bottom: 16px;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .brand-mark {
    width: 36px;
    height: 36px;
    border-radius: 10px;
    background: linear-gradient(135deg, #3b82f6, #8b5cf6);
    display: flex;
    align-items: center;
    justify-content: center;
    font-weight: 700;
    font-size: 15px;
    color: #fff;
  }
  .brand h1 {
    margin: 0;
    font-size: 18px;
    font-weight: 700;
    letter-spacing: -0.01em;
  }
  .brand .subtitle {
    font-size: 12px;
    color: var(--muted);
  }
  .header-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 5px 10px;
    border-radius: 999px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    font-size: 12px;
    color: var(--text);
    white-space: nowrap;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--muted);
  }
  .dot.ok { background: var(--done); box-shadow: 0 0 8px rgba(52, 211, 153, 0.7); }
  .dot.warn { background: var(--pending); }
  .dot.err { background: var(--danger); }
  .controls {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  button {
    cursor: pointer;
    background: var(--surface-2);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 6px 12px;
    font-size: 12px;
    font-weight: 500;
    transition: background 0.15s, border-color 0.15s;
  }
  button:hover {
    background: #202c42;
    border-color: #3b4f70;
  }
  button.primary {
    background: rgba(59, 130, 246, 0.18);
    border-color: rgba(96, 165, 250, 0.5);
    color: #93c5fd;
  }
  label.toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: var(--muted);
    cursor: pointer;
    user-select: none;
    padding: 5px 10px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  .stats-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
    gap: 12px;
    margin-bottom: 16px;
  }
  .stat-card {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 12px 16px;
  }
  .stat-label {
    font-size: 12px;
    color: var(--muted);
  }
  .stat-value {
    font-size: 24px;
    font-weight: 700;
    margin-top: 2px;
  }
  .stat-value.pending { color: var(--pending); }
  .stat-value.progress { color: var(--progress); }
  .stat-value.done { color: var(--done); }
  .card {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 12px;
    padding: 16px 20px;
    margin-bottom: 16px;
  }
  .card-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 12px;
  }
  .card-title {
    margin: 0;
    font-size: 15px;
    font-weight: 600;
  }
  .brief-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(260px, 1fr));
    gap: 14px;
  }
  .brief-block h3 {
    margin: 0 0 4px 0;
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--muted);
  }
  .brief-block p, .brief-block pre {
    margin: 0;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: inherit;
    font-size: 13px;
  }
  .ai-chips {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 10px;
  }
  .ai-badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
    border: 1px solid transparent;
    text-transform: lowercase;
  }
  .ai-claude { background: rgba(224, 139, 94, 0.16); color: #f6b38b; border-color: rgba(224, 139, 94, 0.35); }
  .ai-chatgpt { background: rgba(52, 211, 153, 0.16); color: #6ee7b7; border-color: rgba(52, 211, 153, 0.35); }
  .ai-gemini { background: rgba(129, 140, 248, 0.18); color: #a5b4fc; border-color: rgba(129, 140, 248, 0.4); }
  .ai-other { background: rgba(192, 132, 252, 0.16); color: #d8b4fe; border-color: rgba(192, 132, 252, 0.35); }
  .kanban {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 14px;
    margin-bottom: 16px;
  }
  @media (max-width: 1024px) {
    .kanban { grid-template-columns: 1fr; }
  }
  .kanban-col {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 12px;
    padding: 14px;
    min-height: 220px;
  }
  .col-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-bottom: 10px;
    margin-bottom: 12px;
    border-bottom: 1px solid var(--border);
    font-weight: 600;
  }
  .col-header.pending { color: var(--pending); }
  .col-header.in_progress { color: var(--progress); }
  .col-header.done { color: var(--done); }
  .count-badge {
    font-size: 11px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text);
    border: 1px solid var(--border);
  }
  .task-card {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 12px;
    margin-bottom: 10px;
  }
  .task-card:last-child { margin-bottom: 0; }
  .task-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 6px;
  }
  .task-id {
    font-size: 11px;
    font-weight: 700;
    color: var(--muted);
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  }
  .prio {
    font-size: 10px;
    font-weight: 700;
    text-transform: uppercase;
    padding: 2px 7px;
    border-radius: 4px;
    letter-spacing: 0.04em;
  }
  .prio-urgent { background: rgba(248, 113, 113, 0.22); color: #fca5a5; }
  .prio-high { background: rgba(251, 146, 60, 0.22); color: #fdba74; }
  .prio-normal { background: rgba(96, 165, 250, 0.18); color: #93c5fd; }
  .prio-low { background: rgba(148, 163, 184, 0.2); color: #cbd5e1; }
  .task-title {
    font-size: 14px;
    font-weight: 600;
    margin: 0 0 8px 0;
    word-break: break-word;
  }
  .handoff-route {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin-bottom: 8px;
  }
  .arrow {
    color: var(--muted);
    font-size: 12px;
  }
  .files-list {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-bottom: 8px;
  }
  .file-tag {
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 11px;
    padding: 2px 6px;
    border-radius: 5px;
    background: #0d1320;
    border: 1px solid var(--border);
    color: #93c5fd;
    word-break: break-all;
  }
  details.task-details {
    border-top: 1px solid var(--border);
    margin-top: 8px;
    padding-top: 6px;
  }
  details.task-details summary {
    cursor: pointer;
    font-size: 12px;
    color: var(--accent);
    user-select: none;
  }
  .detail-body {
    margin-top: 8px;
    font-size: 12px;
    color: #d6e0ef;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .detail-row strong {
    color: var(--muted);
    font-weight: 600;
  }
  .note-item {
    background: #0f1624;
    border-left: 2px solid var(--accent);
    padding: 6px 8px;
    border-radius: 4px;
    margin-top: 4px;
    font-size: 12px;
  }
  .two-col {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 16px;
    margin-bottom: 16px;
  }
  @media (max-width: 1024px) {
    .two-col { grid-template-columns: 1fr; }
  }
  .timeline {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 380px;
    overflow-y: auto;
  }
  .timeline li {
    padding: 8px 0 8px 14px;
    border-left: 2px solid var(--border);
    margin-left: 6px;
    position: relative;
  }
  .timeline li::before {
    content: "";
    position: absolute;
    left: -5px;
    top: 13px;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent);
  }
  .timeline li.done::before { background: var(--done); }
  .timeline li.claimed::before { background: var(--progress); }
  .timeline li.created::before { background: var(--pending); }
  .tl-meta {
    font-size: 11px;
    color: var(--muted);
  }
  .tl-text {
    font-size: 13px;
    word-break: break-word;
  }
  .notes-grid {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-height: 380px;
    overflow-y: auto;
  }
  .shared-note {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 10px 12px;
  }
  .shared-note-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
    margin-bottom: 6px;
  }
  .shared-note-key {
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-weight: 700;
    color: #93c5fd;
    font-size: 12px;
  }
  .shared-note pre {
    margin: 0;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 12px;
    color: var(--text);
  }
  .table-wrap {
    overflow-x: auto;
    max-height: 360px;
    overflow-y: auto;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 12px;
  }
  th, td {
    text-align: left;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
    vertical-align: top;
  }
  th {
    position: sticky;
    top: 0;
    background: var(--surface);
    color: var(--muted);
    font-weight: 600;
    font-size: 11px;
    text-transform: uppercase;
  }
  .badge-ok {
    display: inline-block;
    padding: 2px 7px;
    border-radius: 4px;
    font-weight: 700;
    font-size: 11px;
    background: rgba(52, 211, 153, 0.16);
    color: #6ee7b7;
  }
  .badge-err {
    display: inline-block;
    padding: 2px 7px;
    border-radius: 4px;
    font-weight: 700;
    font-size: 11px;
    background: rgba(248, 113, 113, 0.2);
    color: #fca5a5;
  }
  .empty {
    color: var(--muted);
    font-style: italic;
    font-size: 12px;
    padding: 8px 0;
  }
  .mono {
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  }
  .muted { color: var(--muted); }
  [hidden] { display: none !important; }
  select, input[type="password"] {
    background: var(--surface-2);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 6px 10px;
    font-size: 12px;
    max-width: 360px;
  }
  .login { max-width: 520px; margin: 48px auto; }
  .login form { display: flex; gap: 8px; margin-top: 12px; }
  .login input { flex: 1; max-width: none; }
  .login-error { color: var(--danger); font-size: 12px; margin-top: 8px; min-height: 18px; }
  .state-tag { font-size: 10px; font-weight: 700; padding: 2px 7px; border-radius: 4px; }
  .state-failed { background: rgba(248, 113, 113, 0.22); color: #fca5a5; }
  .state-cancelled { background: rgba(148, 163, 184, 0.2); color: #cbd5e1; }
</style>
</head>
<body>
<div class="container">
  <header>
    <div class="brand">
      <div class="brand-mark">AH</div>
      <div>
        <h1>AI Handoff Hub</h1>
        <div class="subtitle">Bảng điều khiển cục bộ (Chỉ localhost)</div>
      </div>
    </div>
    <div class="header-meta">
      <span class="pill" id="server-status"><span class="dot ok"></span><span>Đang kết nối...</span></span>
      <span class="pill" id="port-badge">Cổng: —</span>
      <span class="pill" id="shell-badge">Shell: —</span>
      <span class="pill" id="roots-badge">Thư mục: —</span>
    </div>
    <div class="controls" id="controls" hidden>
      <select id="project-select" aria-label="Dự án đang xem"></select>
      <label class="toggle">
        <input type="checkbox" id="auto-refresh" checked />
        <span>Tự làm mới (3s)</span>
      </label>
      <button class="primary" id="refresh-btn" type="button">Làm mới</button>
      <button id="logout-btn" type="button">Khóa lại</button>
    </div>
  </header>

  <section class="card login" id="login" hidden>
    <h2 class="card-title">Mở khóa bảng điều khiển</h2>
    <p class="muted">Trang này hiển thị lịch sử bàn giao và Audit Log nên cần xác thực. Cách nhanh nhất: trong app, mở <strong>Cài đặt → Local MCP → Mở Dashboard</strong>. Hoặc dán Bearer Key vào đây.</p>
    <form id="login-form">
      <input type="password" id="login-key" autocomplete="off" placeholder="Bearer Key" aria-label="Bearer Key" />
      <button class="primary" type="submit">Mở khóa</button>
    </form>
    <div class="login-error" id="login-error" role="alert"></div>
  </section>

  <div id="content" hidden>

  <section class="stats-grid" id="stats-grid">
    <div class="stat-card"><div class="stat-label">Tổng công việc</div><div class="stat-value" id="stat-total">0</div></div>
    <div class="stat-card"><div class="stat-label">Chờ xử lý</div><div class="stat-value pending" id="stat-pending">0</div></div>
    <div class="stat-card"><div class="stat-label">Đang làm</div><div class="stat-value progress" id="stat-progress">0</div></div>
    <div class="stat-card"><div class="stat-label">Hoàn thành</div><div class="stat-value done" id="stat-done">0</div></div>
    <div class="stat-card"><div class="stat-label">Lỗi / Đã hủy</div><div class="stat-value" id="stat-stopped">0</div></div>
    <div class="stat-card"><div class="stat-label">Ghi chú dùng chung</div><div class="stat-value" id="stat-notes">0</div></div>
    <div class="stat-card"><div class="stat-label">Nhật ký gần đây</div><div class="stat-value" id="stat-audit">0</div></div>
  </section>

  <section class="card">
    <div class="card-header">
      <h2 class="card-title">Tóm tắt dự án (Project Brief)</h2>
      <span class="muted mono" id="brief-meta">—</span>
    </div>
    <div id="brief-content" class="empty">Chưa có thông tin dự án.</div>
    <div class="ai-chips" id="ai-summary"></div>
  </section>

  <section class="kanban">
    <div class="kanban-col">
      <div class="col-header pending">
        <span>Chờ xử lý (pending)</span>
        <span class="count-badge" id="count-pending">0</span>
      </div>
      <div id="col-pending"></div>
    </div>
    <div class="kanban-col">
      <div class="col-header in_progress">
        <span>Đang làm (in_progress)</span>
        <span class="count-badge" id="count-in_progress">0</span>
      </div>
      <div id="col-in_progress"></div>
    </div>
    <div class="kanban-col">
      <div class="col-header done">
        <span>Đã kết thúc</span>
        <span class="count-badge" id="count-done">0</span>
      </div>
      <div id="col-done"></div>
    </div>
  </section>

  <section class="two-col">
    <div class="card" style="margin-bottom:0">
      <div class="card-header">
        <h2 class="card-title">Dòng thời gian bàn giao (Timeline)</h2>
        <span class="muted" id="timeline-count">0 sự kiện</span>
      </div>
      <ul class="timeline" id="timeline-list"></ul>
    </div>
    <div class="card" style="margin-bottom:0">
      <div class="card-header">
        <h2 class="card-title">Ghi chú dùng chung (Shared Notes)</h2>
        <span class="muted" id="notes-count">0 ghi chú</span>
      </div>
      <div class="notes-grid" id="notes-list"></div>
    </div>
  </section>

  <section class="card" style="margin-top:16px">
    <div class="card-header">
      <h2 class="card-title">Nhật ký kiểm toán gần đây (Audit Log)</h2>
      <span class="muted" id="last-updated">—</span>
    </div>
    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th>Thời gian</th>
            <th>Công cụ (Tool)</th>
            <th>Trạng thái</th>
            <th>Thời lượng</th>
            <th>Lỗi / Ghi chú</th>
          </tr>
        </thead>
        <tbody id="audit-body"></tbody>
      </table>
    </div>
  </section>
  </div>
</div>

<script>
(function () {
  'use strict';

  const expandedTasks = new Set();
  let timerId = null;
  let view = 'active';

  // The session lives in this tab only (not in a cookie, which other local ports would also receive).
  const session = {
    get() { try { return sessionStorage.getItem('dashboard-session') || ''; } catch { return this.value || ''; } },
    set(v) {
      this.value = v;
      try { if (v) sessionStorage.setItem('dashboard-session', v); else sessionStorage.removeItem('dashboard-session'); } catch { /* private mode */ }
    },
  };

  const PRIO_LABELS = {
    urgent: 'Khẩn cấp',
    high: 'Cao',
    normal: 'Bình thường',
    low: 'Thấp',
  };

  const STATE_LABELS = { failed: 'Lỗi', cancelled: 'Đã hủy' };

  function projectLabel(record) {
    if (record.shared) return 'Dùng chung mọi dự án';
    return record.projectDir || 'Chưa gán dự án';
  }

  function escapeHtml(value) {
    if (value === null || value === undefined) return '';
    return String(value)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  function aiClass(name) {
    const n = String(name || '').trim().toLowerCase();
    if (n === 'claude') return 'ai-claude';
    if (n === 'chatgpt' || n === 'openai' || n === 'gpt') return 'ai-chatgpt';
    if (n === 'gemini') return 'ai-gemini';
    return 'ai-other';
  }

  function renderAiBadge(name) {
    const label = name ? String(name) : '—';
    return '<span class="ai-badge ' + aiClass(label) + '">' + escapeHtml(label) + '</span>';
  }

  function formatTime(iso) {
    if (!iso) return '—';
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return String(iso);
    return d.toLocaleString('vi-VN', { hour12: false });
  }

  function renderTaskCard(task) {
    const isOpen = expandedTasks.has(String(task.id)) ? ' open' : '';
    const prio = String(task.priority || 'normal').toLowerCase();
    const prioClass = ['urgent', 'high', 'normal', 'low'].includes(prio) ? prio : 'normal';
    const prioText = PRIO_LABELS[prioClass] || prioClass;

    const filesHtml = Array.isArray(task.filesChanged) && task.filesChanged.length > 0
      ? '<div class="files-list">' +
        task.filesChanged.map((f) => '<span class="file-tag">' + escapeHtml(f) + '</span>').join('') +
        '</div>'
      : '';

    const detailRows = [];
    if (task.summaryDone) {
      detailRows.push('<div class="detail-row"><strong>Đã làm:</strong> ' + escapeHtml(task.summaryDone) + '</div>');
    }
    if (task.nextSteps) {
      detailRows.push('<div class="detail-row"><strong>Bước tiếp:</strong> ' + escapeHtml(task.nextSteps) + '</div>');
    }
    if (task.openQuestions) {
      detailRows.push('<div class="detail-row"><strong>Câu hỏi mở:</strong> ' + escapeHtml(task.openQuestions) + '</div>');
    }
    if (task.resultSummary) {
      detailRows.push(
        '<div class="detail-row"><strong>Kết quả:</strong> ' + escapeHtml(task.resultSummary) +
        (task.completedBy ? ' (' + escapeHtml(task.completedBy) + ')' : '') + '</div>'
      );
    }
    detailRows.push(
      '<div class="detail-row muted">Tạo: ' + escapeHtml(formatTime(task.createdAt)) +
      (task.claimedAt ? ' · Nhận: ' + escapeHtml(formatTime(task.claimedAt)) : '') +
      (task.completedAt ? ' · Xong: ' + escapeHtml(formatTime(task.completedAt)) : '') +
      '</div>'
    );
    if (Array.isArray(task.notes) && task.notes.length > 0) {
      detailRows.push(
        '<div class="detail-row"><strong>Ghi chú (' + task.notes.length + '):</strong>' +
        task.notes.map((n) =>
          '<div class="note-item">' +
          '<span class="mono muted">[' + escapeHtml(n.author || 'unknown') + ' · ' + escapeHtml(formatTime(n.ts)) + ']</span> ' +
          escapeHtml(n.note) +
          '</div>'
        ).join('') +
        '</div>'
      );
    }

    return (
      '<article class="task-card">' +
        '<div class="task-top">' +
          '<span class="task-id">#' + escapeHtml(task.id) + '</span>' +
          (Object.hasOwn(STATE_LABELS, task.status) ? '<span class="state-tag state-' + task.status + '">' + STATE_LABELS[task.status] + '</span>' : '') +
          '<span class="prio prio-' + prioClass + '">' + escapeHtml(prioText) + '</span>' +
        '</div>' +
        (view === 'all' ? '<div class="muted" style="font-size:11px">' + escapeHtml(projectLabel(task)) + '</div>' : '') +
        '<h3 class="task-title">' + escapeHtml(task.title) + '</h3>' +
        '<div class="handoff-route">' +
          renderAiBadge(task.fromAi) +
          '<span class="arrow">→</span>' +
          renderAiBadge(task.toAi) +
        '</div>' +
        filesHtml +
        '<details class="task-details" data-task-id="' + escapeHtml(task.id) + '"' + isOpen + '>' +
          '<summary>Chi tiết & ghi chú' + (Array.isArray(task.notes) && task.notes.length ? ' (' + task.notes.length + ')' : '') + '</summary>' +
          '<div class="detail-body">' + detailRows.join('') + '</div>' +
        '</details>' +
      '</article>'
    );
  }

  function renderTimeline(tasks) {
    const events = [];
    for (const t of tasks) {
      if (t.createdAt) {
        events.push({
          ts: t.createdAt,
          kind: 'created',
          label: '#' + t.id + ' tạo bàn giao: ' + (t.fromAi || '?') + ' → ' + (t.toAi || '?') + ' — ' + t.title,
        });
      }
      if (t.claimedAt) {
        events.push({
          ts: t.claimedAt,
          kind: 'claimed',
          label: '#' + t.id + ' ' + (t.toAi || '?') + ' nhận xử lý — ' + t.title,
        });
      }
      if (Array.isArray(t.notes)) {
        for (const n of t.notes) {
          events.push({
            ts: n.ts || t.updatedAt,
            kind: 'note',
            label: '#' + t.id + ' [' + (n.author || 'unknown') + '] ghi chú: ' + n.note,
          });
        }
      }
      if (t.completedAt) {
        events.push({
          ts: t.completedAt,
          kind: 'done',
          label: '#' + t.id + ' hoàn thành bởi ' + (t.completedBy || t.toAi || '?') + ' — ' + t.title,
        });
      }
    }
    events.sort((a, b) => String(b.ts || '').localeCompare(String(a.ts || '')));
    const recent = events.slice(0, 60);
    document.getElementById('timeline-count').textContent = events.length + ' sự kiện';
    const ul = document.getElementById('timeline-list');
    if (recent.length === 0) {
      ul.innerHTML = '<li class="empty" style="border:none;padding-left:0">Chưa có hoạt động bàn giao nào.</li>';
      return;
    }
    ul.innerHTML = recent.map((ev) =>
      '<li class="' + escapeHtml(ev.kind) + '">' +
        '<div class="tl-meta">' + escapeHtml(formatTime(ev.ts)) + '</div>' +
        '<div class="tl-text">' + escapeHtml(ev.label) + '</div>' +
      '</li>'
    ).join('');
  }

  function renderNotes(notes) {
    document.getElementById('notes-count').textContent = notes.length + ' ghi chú';
    const container = document.getElementById('notes-list');
    if (notes.length === 0) {
      container.innerHTML = '<div class="empty">Chưa có ghi chú dùng chung nào.</div>';
      return;
    }
    container.innerHTML = notes.map((n) =>
      '<div class="shared-note">' +
        '<div class="shared-note-head">' +
          '<span class="shared-note-key">' + escapeHtml(n.key) + '</span>' +
          '<span class="muted" style="font-size:11px">' + escapeHtml(n.author || 'unknown') + ' · ' + escapeHtml(formatTime(n.updatedAt)) + '</span>' +
        '</div>' +
        '<pre>' + escapeHtml(n.content || '') + '</pre>' +
      '</div>'
    ).join('');
  }

  function renderAudit(audit) {
    const tbody = document.getElementById('audit-body');
    if (!Array.isArray(audit) || audit.length === 0) {
      tbody.innerHTML = '<tr><td colspan="5" class="empty">Chưa có bản ghi kiểm toán nào.</td></tr>';
      return;
    }
    tbody.innerHTML = audit.map((row) => {
      const ok = Boolean(row.ok);
      const badge = ok ? '<span class="badge-ok">OK</span>' : '<span class="badge-err">LỖI</span>';
      const dur = row.durationMs !== undefined && row.durationMs !== null ? escapeHtml(row.durationMs) + ' ms' : '—';
      return (
        '<tr>' +
          '<td class="mono muted">' + escapeHtml(formatTime(row.ts)) + '</td>' +
          '<td class="mono">' + escapeHtml(row.tool || '—') + '</td>' +
          '<td>' + badge + '</td>' +
          '<td class="mono">' + dur + '</td>' +
          '<td class="muted">' + escapeHtml(row.error || '') + '</td>' +
        '</tr>'
      );
    }).join('');
  }

  function renderProjectSelect(data) {
    const select = document.getElementById('project-select');
    const active = (data.meta && data.meta.activeProject) || '';
    const options = [['active', active ? 'Dự án đang mở: ' + active : 'Dự án đang mở'], ['all', 'Tất cả dự án']];
    for (const p of data.projects || []) if (p.projectDir !== active) options.push([p.projectDir, p.projectDir]);
    const html = options.map(([v, label]) =>
      '<option value="' + escapeHtml(v) + '"' + (v === view ? ' selected' : '') + '>' + escapeHtml(label) + '</option>'
    ).join('');
    if (select.dataset.html !== html) { select.innerHTML = html; select.dataset.html = html; }
  }

  function renderDashboard(data) {
    const meta = data.meta || {};
    const stats = data.stats || { total: 0, pending: 0, in_progress: 0, done: 0, byAi: {} };
    const tasks = Array.isArray(data.tasks) ? data.tasks : [];
    const notes = Array.isArray(data.notes) ? data.notes : [];
    const audit = Array.isArray(data.audit) ? data.audit : [];
    const brief = data.brief || {};

    document.getElementById('server-status').innerHTML = '<span class="dot ok"></span><span>Trực tuyến</span>';
    document.getElementById('port-badge').textContent = 'Cổng: ' + (meta.port ?? '—');
    document.getElementById('shell-badge').innerHTML = meta.shellEnabled
      ? '<span class="dot ok"></span><span>Shell: Bật</span>'
      : '<span class="dot warn"></span><span>Shell: Tắt</span>';
    const rootCount = Array.isArray(meta.allowedRoots) ? meta.allowedRoots.length : 0;
    document.getElementById('roots-badge').textContent = 'Thư mục được phép: ' + rootCount;

    document.getElementById('stat-total').textContent = stats.total || 0;
    document.getElementById('stat-pending').textContent = stats.pending || 0;
    document.getElementById('stat-progress').textContent = stats.in_progress || 0;
    document.getElementById('stat-done').textContent = stats.done || 0;
    document.getElementById('stat-stopped').textContent = (stats.failed || 0) + (stats.cancelled || 0);
    renderProjectSelect(data);
    document.getElementById('stat-notes').textContent = notes.length;
    document.getElementById('stat-audit').textContent = audit.length;

    const briefContent = document.getElementById('brief-content');
    const briefMeta = document.getElementById('brief-meta');
    if (brief.title || brief.goal || brief.rules) {
      briefContent.className = 'brief-grid';
      briefContent.innerHTML =
        '<div class="brief-block"><h3>Tiêu đề</h3><p>' + escapeHtml(brief.title || '—') + '</p></div>' +
        '<div class="brief-block"><h3>Mục tiêu</h3><pre>' + escapeHtml(brief.goal || '—') + '</pre></div>' +
        '<div class="brief-block"><h3>Quy tắc chung</h3><pre>' + escapeHtml(brief.rules || '—') + '</pre></div>';
      briefMeta.textContent = (brief.updatedBy ? brief.updatedBy + ' · ' : '') + formatTime(brief.updatedAt);
    } else {
      briefContent.className = 'empty';
      briefContent.textContent = 'Chưa có thông tin dự án. Dùng tool set_project_brief để khởi tạo.';
      briefMeta.textContent = '—';
    }

    const aiSummary = document.getElementById('ai-summary');
    const aiEntries = Object.entries(stats.byAi || {}).sort((a, b) => a[0].localeCompare(b[0]));
    aiSummary.innerHTML = aiEntries.map(([ai, c]) =>
      '<span class="pill">' +
        renderAiBadge(ai) +
        '<span class="muted">chờ ' + escapeHtml(c.pending || 0) +
        ' · làm ' + escapeHtml(c.in_progress || 0) +
        ' · xong ' + escapeHtml(c.done || 0) + '</span>' +
      '</span>'
    ).join('');

    const grouped = { pending: [], in_progress: [], done: [] };
    for (const t of tasks) {
      if (Object.hasOwn(grouped, t.status)) grouped[t.status].push(t);
      else if (Object.hasOwn(STATE_LABELS, t.status)) grouped.done.push(t);
    }
    const prioRank = { urgent: 4, high: 3, normal: 2, low: 1 };
    const sortActive = (a, b) => ((prioRank[b.priority] || 0) - (prioRank[a.priority] || 0)) || (a.id - b.id);
    grouped.pending.sort(sortActive);
    grouped.in_progress.sort(sortActive);
    grouped.done.sort((a, b) => String(b.completedAt || b.updatedAt || '').localeCompare(String(a.completedAt || a.updatedAt || '')));

    for (const col of ['pending', 'in_progress', 'done']) {
      document.getElementById('count-' + col).textContent = grouped[col].length;
      const el = document.getElementById('col-' + col);
      el.innerHTML = grouped[col].length === 0
        ? '<div class="empty">Không có công việc.</div>'
        : grouped[col].map(renderTaskCard).join('');
    }

    // Re-bind details toggle listeners to remember open state across refreshes
    document.querySelectorAll('details.task-details').forEach((det) => {
      det.addEventListener('toggle', () => {
        const id = det.getAttribute('data-task-id');
        if (!id) return;
        if (det.open) expandedTasks.add(id);
        else expandedTasks.delete(id);
      });
    });

    renderTimeline(tasks);
    renderNotes(notes);
    renderAudit(audit);
    document.getElementById('last-updated').textContent = 'Cập nhật lúc: ' + new Date().toLocaleTimeString('vi-VN', { hour12: false });
  }

  function setLocked(locked, message) {
    document.getElementById('login').hidden = !locked;
    document.getElementById('content').hidden = locked;
    document.getElementById('controls').hidden = locked;
    document.getElementById('login-error').textContent = message || '';
    if (locked) {
      document.getElementById('server-status').innerHTML = '<span class="dot warn"></span><span>Đang khóa</span>';
      document.getElementById('login-key').focus();
    }
    scheduleAutoRefresh();
  }

  async function signIn(options) {
    const res = await fetch('/api/dashboard/session', { method: 'POST', ...options });
    if (!res.ok) return false;
    session.set((await res.json()).session);
    return true;
  }

  async function refresh() {
    if (!session.get()) return;
    try {
      const res = await fetch('/api/dashboard?project=' + encodeURIComponent(view), {
        cache: 'no-store',
        headers: { 'X-Dashboard-Session': session.get() },
      });
      if (res.status === 401) {
        session.set('');
        setLocked(true, 'Phiên đã hết hạn. Hãy mở khóa lại.');
        return;
      }
      const data = await res.json();
      if (!res.ok) throw new Error(data.error || 'HTTP ' + res.status);
      renderDashboard(data);
    } catch (err) {
      document.getElementById('server-status').innerHTML =
        '<span class="dot err"></span><span>Lỗi: ' + escapeHtml(err && err.message ? err.message : err) + '</span>';
    }
  }

  function scheduleAutoRefresh() {
    clearInterval(timerId);
    timerId = null;
    const wanted = document.getElementById('auto-refresh').checked && !document.hidden && session.get();
    if (wanted) timerId = setInterval(refresh, 3000);
  }

  document.getElementById('refresh-btn').addEventListener('click', refresh);
  document.getElementById('auto-refresh').addEventListener('change', scheduleAutoRefresh);
  document.getElementById('project-select').addEventListener('change', (ev) => { view = ev.target.value; refresh(); });
  document.addEventListener('visibilitychange', () => { if (!document.hidden) refresh(); scheduleAutoRefresh(); });
  document.getElementById('logout-btn').addEventListener('click', async () => {
    const headers = { 'X-Dashboard-Session': session.get() };
    session.set('');
    setLocked(true);
    await fetch('/api/dashboard/session', { method: 'DELETE', headers }).catch(() => {});
  });
  document.getElementById('login-form').addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const input = document.getElementById('login-key');
    const ok = await signIn({ headers: { Authorization: 'Bearer ' + input.value.trim() } }).catch(() => false);
    input.value = '';
    setLocked(!ok, ok ? '' : 'Bearer Key không đúng.');
    if (ok) refresh();
  });

  (async function start() {
    const ticket = new URLSearchParams(location.hash.slice(1)).get('ticket');
    if (ticket) {
      history.replaceState(null, '', location.pathname);
      await signIn({ headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ ticket }) }).catch(() => false);
    }
    setLocked(!session.get());
    refresh();
  })();
})();
</script>
</body>
</html>`;

const ROUTES = {
  '/dashboard': ['GET'],
  '/api/dashboard': ['GET'],
  '/api/dashboard/session': ['POST', 'DELETE'],
  '/api/dashboard/ticket': ['POST'],
};

async function readSmallJson(req) {
  const chunks = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size > 4096) return {};
    chunks.push(chunk);
  }
  try {
    return JSON.parse(Buffer.concat(chunks).toString('utf8')) ?? {};
  } catch {
    return {};
  }
}

/**
 * Handle the dashboard routes. The page itself carries no data; history and audit entries are sent
 * only to a signed-in session. Returns `true` if the request was handled.
 *
 * @param {import('node:http').IncomingMessage} req
 * @param {import('node:http').ServerResponse} res
 * @param {{ hubStore: object, audit: { readRecent: Function }, config: object, auth: ReturnType<typeof createDashboardAuth> }} deps
 */
export async function handleDashboardRequest(req, res, { hubStore, audit, config, auth }) {
  const url = new URL(req.url || '/', 'http://127.0.0.1');
  const methods = ROUTES[url.pathname];
  if (!methods) return false;

  const json = (status, payload, headers = {}) => {
    res.writeHead(status, {
      'Content-Type': 'application/json; charset=utf-8',
      'Cache-Control': 'no-store',
      'X-Content-Type-Options': 'nosniff',
      ...headers,
    });
    res.end(JSON.stringify(payload));
    return true;
  };

  if (!isLocalOnlyRequest(req)) {
    return json(403, { error: 'Forbidden: the dashboard is accessible only from this computer, without forwarding headers.' });
  }
  if (!methods.includes(req.method)) {
    return json(405, { error: `Method ${req.method} not allowed` }, { Allow: methods.join(', ') });
  }

  if (url.pathname === '/dashboard') {
    res.writeHead(200, {
      'Content-Type': 'text/html; charset=utf-8',
      'Cache-Control': 'no-store',
      'X-Content-Type-Options': 'nosniff',
      'Referrer-Policy': 'no-referrer',
      'Content-Security-Policy':
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    });
    res.end(DASHBOARD_HTML);
    return true;
  }

  const session = req.headers[SESSION_HEADER];

  if (url.pathname === '/api/dashboard/ticket') {
    if (!isBearerValid(req, config.apiKey)) return json(401, { error: 'Invalid or missing Bearer API key.' });
    return json(200, { ticket: auth.issueTicket() });
  }

  if (url.pathname === '/api/dashboard/session') {
    if (req.method === 'DELETE') {
      auth.closeSession(session);
      return json(200, { ok: true });
    }
    const allowed = isBearerValid(req, config.apiKey) || auth.redeemTicket((await readSmallJson(req)).ticket);
    return allowed ? json(200, { session: auth.openSession() }) : json(401, { error: 'Invalid key or expired ticket.' });
  }

  if (!auth.isSessionValid(session)) return json(401, { error: 'Sign in to see the dashboard.' });
  const wanted = url.searchParams.get('project') || 'active';
  const projectDir = wanted === 'all' ? undefined : wanted === 'active' ? config.activeProject : wanted;
  try {
    return json(200, {
      ...hubStore.getSnapshot({ projectDir }),
      audit: audit.readRecent(100),
      meta: {
        port: config.port,
        shellEnabled: config.shellEnabled,
        activeProject: config.activeProject,
        allowedRoots: config.allowedRoots,
      },
    });
  } catch (err) {
    return json(500, { error: err.message });
  }
}
