/**
 * Handoff history: tasks, checkpoints, notes and project briefs in data/hub.json.
 *
 * The desktop app and every MCP server process write to the same file, so nothing is kept in memory
 * between calls. Each change happens under a cross-process lock: read the latest file, apply the
 * change, replace the file. Reads always go to disk.
 *
 * Every record belongs to one project (`projectDir`), to all projects (`shared: true`, only when
 * someone chose that), or to neither: records from v1.0.0 that did not say which project they were
 * for stay unassigned, and hidden from every project, until the user assigns them in the app.
 */
import fs from 'node:fs';
import path from 'node:path';
import { randomBytes } from 'node:crypto';
import { cleanProjectDir, projectKey } from './project-scope.mjs';
import { atomicWriteFile, readTextFile, sleepSync, withFileLock } from './storage.mjs';

export const SCHEMA_VERSION = 2;
export const TASK_STATUSES = ['pending', 'in_progress', 'done', 'failed', 'cancelled'];
export const PRIORITY_RANK = { urgent: 4, high: 3, normal: 2, low: 1 };

const ACTIVE_STATUSES = new Set(['pending', 'in_progress']);
const MAX_CHECKPOINTS = 50;
const SNAPSHOT_CHECKPOINTS_LIMIT = 20;
const MAX_CLOSED_IN_MARKDOWN = 15;
const MAX_MIGRATION_BACKUPS = 5;

function hubError(code, message) {
  return Object.assign(new Error(message), { code });
}

// ---------------------------------------------------------------------------
// Normalizing input
// ---------------------------------------------------------------------------

function text(value) {
  return typeof value === 'string' ? value : value === null || value === undefined ? '' : String(value);
}

function trimmed(value) {
  return typeof value === 'string' ? value.trim() : '';
}

function normalizeAiName(name, fallback = '') {
  return trimmed(name).toLowerCase() || fallback;
}

function normalizePriority(priority) {
  const value = trimmed(priority).toLowerCase();
  return value in PRIORITY_RANK ? value : 'normal';
}

function normalizeStringList(items, splitPattern = /[\r\n]+/) {
  const raw = Array.isArray(items) ? items : typeof items === 'string' ? items.split(splitPattern) : [];
  return [...new Set(raw.filter((i) => typeof i === 'string').map((i) => i.trim()).filter(Boolean))];
}

function normalizeFilesChanged(files) {
  return normalizeStringList(files, /[\r\n,]+/);
}

function parseTaskId(id) {
  if (Number.isInteger(id) && id > 0) return id;
  const match = typeof id === 'string' ? id.trim().match(/^(?:task[-_\s]?|#)?(\d+)$/i) : null;
  const parsed = match ? Number.parseInt(match[1], 10) : 0;
  return parsed > 0 ? parsed : null;
}

const isObject = (value) => typeof value === 'object' && value !== null && !Array.isArray(value);
const clone = (value) => structuredClone(value);
const nowIso = () => new Date().toISOString();

// ---------------------------------------------------------------------------
// Which project a record belongs to
// ---------------------------------------------------------------------------

/** `shared`, `unassigned`, or the project key. */
function scopeOf(record) {
  if (record.shared) return 'shared';
  return projectKey(record.projectDir) || 'unassigned';
}

/** Visible from a project: its own records plus the ones deliberately shared with all projects. */
function visibleFrom(record, key) {
  const scope = scopeOf(record);
  return scope === key || scope === 'shared';
}

function scopeFields({ projectDir, shared }) {
  return shared ? { projectDir: '', shared: true } : { projectDir: cleanProjectDir(projectDir) };
}

// ---------------------------------------------------------------------------
// Reading hub.json
// ---------------------------------------------------------------------------

function emptyBrief() {
  return { title: '', goal: '', rules: '', updatedBy: '', updatedAt: null };
}

function emptyState() {
  return {
    schemaVersion: SCHEMA_VERSION,
    brief: emptyBrief(),
    briefs: {},
    tasks: [],
    notes: {},
    checkpoints: [],
    nextTaskId: 1,
  };
}

const DAMAGED_MESSAGE =
  'The handoff history file (hub.json) is missing or damaged, so nothing was read or written. ' +
  'The last good copy is kept as hub.json.bak. Ask the user to open AI Handoff MCP and restore it.';

/** Parse strictly: a file that is not a valid history is reported, never treated as an empty one. */
export function parseHubJson(raw) {
  let value;
  try {
    value = JSON.parse(raw);
  } catch {
    throw hubError('HUB_DATA_INVALID', DAMAGED_MESSAGE);
  }
  const valid =
    isObject(value) &&
    ['brief', 'briefs', 'notes'].every((k) => value[k] === undefined || isObject(value[k])) &&
    ['tasks', 'checkpoints'].every((k) => value[k] === undefined || Array.isArray(value[k])) &&
    (value.tasks ?? []).every((t) => isObject(t) && Number.isInteger(t.id) && t.id > 0) &&
    (value.checkpoints ?? []).every(isObject) &&
    [...Object.values(value.notes ?? {}), ...Object.values(value.briefs ?? {})].every(isObject);
  if (!valid) throw hubError('HUB_DATA_INVALID', DAMAGED_MESSAGE);
  return hydrate(value);
}

function hydrateBrief(raw) {
  return {
    ...raw,
    title: text(raw?.title),
    goal: text(raw?.goal),
    rules: text(raw?.rules),
    updatedBy: text(raw?.updatedBy),
    updatedAt: raw?.updatedAt || null,
  };
}

function hydrateTask(raw) {
  return {
    ...raw,
    title: text(raw.title),
    fromAi: text(raw.fromAi),
    toAi: text(raw.toAi),
    status: text(raw.status),
    priority: text(raw.priority),
    summaryDone: text(raw.summaryDone),
    filesChanged: normalizeFilesChanged(raw.filesChanged),
    nextSteps: text(raw.nextSteps),
    openQuestions: text(raw.openQuestions),
    resultSummary: text(raw.resultSummary),
    completedBy: text(raw.completedBy),
    notes: Array.isArray(raw.notes) ? raw.notes.filter(isObject) : [],
    createdAt: text(raw.createdAt),
    updatedAt: text(raw.updatedAt),
    claimedAt: raw.claimedAt || null,
    completedAt: raw.completedAt || null,
    projectDir: text(raw.projectDir),
  };
}

function hydrateNote(raw, mapKey) {
  return {
    ...raw,
    key: text(raw.key) || mapKey,
    content: text(raw.content),
    author: text(raw.author),
    updatedAt: text(raw.updatedAt),
    projectDir: text(raw.projectDir),
  };
}

function hydrateCheckpoint(raw) {
  return {
    ...raw,
    id: text(raw.id),
    ai: text(raw.ai),
    projectDir: text(raw.projectDir),
    summary: text(raw.summary),
    decisions: normalizeStringList(raw.decisions),
    modifiedFiles: normalizeFilesChanged(raw.modifiedFiles),
    openIssues: normalizeStringList(raw.openIssues),
    nextFocus: text(raw.nextFocus),
    createdAt: text(raw.createdAt),
  };
}

const mapValues = (object, fn) => Object.fromEntries(Object.entries(object).map(([k, v]) => [k, fn(v, k)]));

/** Fill in missing fields and keep unknown ones, so a newer version's data survives a write here. */
function hydrate(raw) {
  const tasks = (raw.tasks ?? []).map(hydrateTask);
  const highestId = tasks.reduce((max, t) => Math.max(max, t.id), 0);
  return {
    ...raw,
    schemaVersion: Number.isInteger(raw.schemaVersion) ? raw.schemaVersion : 1,
    brief: hydrateBrief(raw.brief ?? {}),
    briefs: mapValues(raw.briefs ?? {}, hydrateBrief),
    tasks,
    notes: mapValues(raw.notes ?? {}, hydrateNote),
    checkpoints: (raw.checkpoints ?? []).map(hydrateCheckpoint),
    nextTaskId: Math.max(Number.isInteger(raw.nextTaskId) ? raw.nextTaskId : 1, highestId + 1),
  };
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

const hasBrief = (brief) => Boolean(brief && (brief.title || brief.goal || brief.rules));
const byText = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
const newestNoteFirst = (a, b) => byText(b.updatedAt, a.updatedAt) || byText(a.key, b.key);

export function compareActiveTasks(a, b) {
  return (PRIORITY_RANK[b.priority] ?? 0) - (PRIORITY_RANK[a.priority] ?? 0) || a.id - b.id;
}

function computeStats(tasks) {
  const zero = () => Object.fromEntries(TASK_STATUSES.map((s) => [s, 0]));
  const stats = { total: tasks.length, ...zero(), byAi: {} };
  const row = (ai) => (stats.byAi[ai || 'unassigned'] ??= { ...zero(), sent: 0, total: 0 });
  for (const task of tasks) {
    const target = row(task.toAi);
    target.total += 1;
    if (TASK_STATUSES.includes(task.status)) {
      stats[task.status] += 1;
      target[task.status] += 1;
    }
    if (task.fromAi) row(task.fromAi).sent += 1;
  }
  return stats;
}

/** Everything that belongs to one scope (a project key, `shared` or `unassigned`). */
function collectScope(state, scope) {
  const tasks = state.tasks.filter((t) => scopeOf(t) === scope);
  const checkpoints = state.checkpoints.filter((c) => scopeOf(c) === scope);
  const notes = Object.values(state.notes).filter((n) => scopeOf(n) === scope).sort(newestNoteFirst);
  const brief =
    scope === 'unassigned' ? state.brief : Object.values(state.briefs).find((b) => scopeOf(b) === scope) ?? emptyBrief();
  return { scope, tasks, checkpoints, notes, brief };
}

/** Projects that have any record, most recently active first. */
function listProjects(state) {
  const projects = new Map();
  const add = (record, when) => {
    const key = scopeOf(record);
    if (key === 'shared' || key === 'unassigned') return;
    const entry = projects.get(key) ?? { key, projectDir: record.projectDir, tasks: 0, checkpoints: 0, notes: 0, lastActivity: '' };
    if ((when ?? '') > entry.lastActivity) entry.lastActivity = when;
    projects.set(key, entry);
    return entry;
  };
  for (const c of state.checkpoints) { const e = add(c, c.createdAt); if (e) e.checkpoints += 1; }
  for (const t of state.tasks) { const e = add(t, t.updatedAt); if (e) e.tasks += 1; }
  for (const n of Object.values(state.notes)) { const e = add(n, n.updatedAt); if (e) e.notes += 1; }
  for (const b of Object.values(state.briefs)) if (hasBrief(b)) add(b, b.updatedAt);
  return [...projects.values()].sort((a, b) => byText(b.lastActivity, a.lastActivity) || byText(a.key, b.key));
}

function countUnassigned(state) {
  const group = collectScope(state, 'unassigned');
  return {
    tasks: group.tasks.length,
    checkpoints: group.checkpoints.length,
    notes: group.notes.length,
    brief: hasBrief(group.brief) ? 1 : 0,
  };
}

// ---------------------------------------------------------------------------
// HANDOFF.md (same output as render_handoff_markdown in desktop-rust/src/hub.rs)
// ---------------------------------------------------------------------------

const inline = (value) => value.replace(/\r?\n/g, ' ').trim();
const codeList = (items) => items.map((f) => `\`${f}\``).join(', ');

function renderTask(task) {
  const lines = [
    `#### #${task.id} [${(task.priority || 'normal').toUpperCase()}] ${inline(task.title)}`,
    `- **Handoff / Luồng:** \`${task.fromAi || '?'} -> ${task.toAi || '?'}\` | **Status:** \`${task.status}\` | **Updated:** ${task.updatedAt || task.createdAt || '-'}`,
  ];
  if (task.summaryDone) lines.push(`- **Done / Đã làm:** ${inline(task.summaryDone)}`);
  if (task.nextSteps) lines.push(`- **Next steps / Bước tiếp:** ${inline(task.nextSteps)}`);
  if (task.openQuestions) lines.push(`- **Open questions / Câu hỏi mở:** ${inline(task.openQuestions)}`);
  if (task.resultSummary) {
    lines.push(`- **Result / Kết quả:** ${inline(task.resultSummary)}${task.completedBy ? ` _(by \`${task.completedBy}\`)_` : ''}`);
  }
  if (task.filesChanged.length > 0) lines.push(`- **Files:** ${codeList(task.filesChanged)}`);
  if (task.notes.length > 0) {
    lines.push('- **Notes / Ghi chú:**');
    for (const n of task.notes) lines.push(`  - \`${text(n.author) || 'unknown'}\` (${text(n.ts) || '-'}): ${inline(text(n.note))}`);
  }
  lines.push('');
  return lines;
}

function renderCheckpoint(cp) {
  const lines = ['## Latest Checkpoint / Checkpoint mới nhất', ''];
  if (!cp) {
    lines.push('_Chưa có checkpoint. Nhắn AI "Lưu checkpoint lại" (tool `save_checkpoint`) trước khi chuyển AI._', '');
    return lines;
  }
  lines.push(`- **AI:** \`${cp.ai || 'unknown'}\` | **Time:** ${cp.createdAt || '-'} | **ID:** \`${cp.id}\``);
  if (cp.summary) lines.push(`- **Summary / Tóm tắt:** ${inline(cp.summary)}`);
  const list = (label, items) => {
    if (items.length > 0) lines.push(`- **${label}:**`, ...items.map((i) => `  - ${inline(i)}`));
  };
  list('Decisions / Quyết định', cp.decisions);
  if (cp.modifiedFiles.length > 0) lines.push(`- **Modified files / File đã sửa:** ${codeList(cp.modifiedFiles)}`);
  list('Open issues / Vấn đề mở', cp.openIssues);
  if (cp.nextFocus) lines.push(`- **Next focus / Trọng tâm tiếp theo:** ${inline(cp.nextFocus)}`);
  lines.push('');
  return lines;
}

function renderScope(group, heading, { withCheckpoint }) {
  const lines = [`# ${heading}`, ''];
  if (withCheckpoint || group.checkpoints.length > 0) lines.push(...renderCheckpoint(group.checkpoints.at(-1)));

  if (hasBrief(group.brief)) {
    const { title, goal, rules, updatedBy, updatedAt } = group.brief;
    lines.push('## Project Brief / Tóm tắt dự án', '');
    if (title) lines.push(`- **Title / Tiêu đề:** ${inline(title)}`);
    if (goal) lines.push(`- **Goal / Mục tiêu:** ${goal.trim()}`);
    if (rules) lines.push(`- **Rules / Quy tắc:**\n\n${rules.trim()}\n`);
    lines.push(`- **Updated by / Cập nhật bởi:** \`${updatedBy || '-'}\` (${updatedAt || '-'})`, '');
  }

  const active = (status) => group.tasks.filter((t) => t.status === status).sort(compareActiveTasks);
  const [inProgress, pending] = [active('in_progress'), active('pending')];
  if (inProgress.length + pending.length > 0) {
    lines.push('## Active Tasks / Công việc đang hoạt động', '');
    lines.push(`### Đang làm / In Progress (${inProgress.length})`, '', ...inProgress.flatMap(renderTask));
    lines.push(`### Chờ xử lý / Pending (${pending.length})`, '', ...pending.flatMap(renderTask));
  }

  const endedAt = (t) => t.completedAt || t.updatedAt;
  const closed = group.tasks
    .filter((t) => !ACTIVE_STATUSES.has(t.status))
    .sort((a, b) => byText(endedAt(b), endedAt(a)) || b.id - a.id)
    .slice(0, MAX_CLOSED_IN_MARKDOWN);
  if (closed.length > 0) {
    lines.push(`## Recently Closed Tasks / Kết thúc gần đây (${closed.length})`, '', ...closed.flatMap(renderTask));
  }

  if (group.notes.length > 0) {
    lines.push(`## Notes / Ghi chú (${group.notes.length})`, '');
    for (const note of group.notes) {
      lines.push(`### \`${note.key}\``, `_Author: \`${note.author || 'unknown'}\` · Updated: ${note.updatedAt || '-'}_`, '');
      lines.push(note.content.trim() || '_Trống_', '');
    }
  }
  return lines;
}

export function renderHandoffMarkdown(state, now = nowIso()) {
  const stats = computeStats(state.tasks);
  const projects = listProjects(state);
  const lines = [
    '# AI Handoff Hub — HANDOFF.md',
    '',
    `> Auto-generated snapshot / Bản chụp tự động — Updated: \`${now}\``,
    '',
    `**Summary / Tổng quan:** ${projects.length} projects | ${stats.total} tasks (${TASK_STATUSES.map((s) => `${stats[s]} ${s}`).join(' · ')}) | ${Object.keys(state.notes).length} notes | ${state.checkpoints.length} checkpoints`,
    '',
  ];
  for (const project of projects) {
    lines.push(...renderScope(collectScope(state, project.key), `Project / Dự án: \`${project.projectDir}\``, { withCheckpoint: true }));
  }
  for (const [scope, heading] of [
    ['shared', 'Shared with all projects / Dùng chung mọi dự án'],
    ['unassigned', 'Not assigned to a project / Chưa gán dự án'],
  ]) {
    const group = collectScope(state, scope);
    if (group.tasks.length + group.checkpoints.length + group.notes.length > 0 || hasBrief(group.brief)) {
      lines.push(...renderScope(group, heading, { withCheckpoint: false }));
    }
  }
  const byAi = Object.keys(stats.byAi).sort();
  if (byAi.length > 0) {
    lines.push('# Workload by AI / Phân bổ theo AI', '', '| AI | Pending | In Progress | Done | Failed | Cancelled | Sent |', '| --- | ---: | ---: | ---: | ---: | ---: | ---: |');
    for (const ai of byAi) {
      const c = stats.byAi[ai];
      lines.push(`| \`${ai}\` | ${c.pending} | ${c.in_progress} | ${c.done} | ${c.failed} | ${c.cancelled} | ${c.sent} |`);
    }
    lines.push('');
  }
  return lines.join('\n');
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

/**
 * @param {string} dataDir folder that holds hub.json, shared with the desktop app
 */
export function createHubStore(dataDir) {
  if (!dataDir || typeof dataDir !== 'string') throw new Error('dataDir must be a non-empty string');
  const dir = path.resolve(dataDir);
  fs.mkdirSync(dir, { recursive: true });
  const hubPath = path.join(dir, 'hub.json');
  const backupPath = path.join(dir, 'hub.json.bak');
  const markdownPath = path.join(dir, 'HANDOFF.md');
  const lockPath = path.join(dir, 'hub.lock');

  function read() {
    let raw = readTextFile(hubPath);
    // No history yet is fine. A history that vanished while its backup is still there is not:
    // starting over would replace the only good copy.
    for (let i = 0; raw === null && fs.existsSync(backupPath); i += 1) {
      if (i === 5) throw hubError('HUB_DATA_INVALID', DAMAGED_MESSAGE);
      sleepSync(20);
      raw = readTextFile(hubPath);
    }
    return raw === null ? emptyState() : parseHubJson(raw);
  }

  /** v1.0.0 → v1.0.1: keep an untouched copy of the old files before the first write. */
  function upgrade(state) {
    if (state.schemaVersion >= SCHEMA_VERSION) return;
    const backups = path.join(dir, 'backups');
    fs.mkdirSync(backups, { recursive: true });
    if (fs.readdirSync(backups).filter((f) => f.startsWith('before-v1.0.1-')).length < MAX_MIGRATION_BACKUPS) {
      const target = path.join(backups, `before-v1.0.1-${nowIso().replace(/[:.]/g, '-')}`);
      fs.mkdirSync(target, { recursive: true });
      for (const file of [hubPath, backupPath, markdownPath]) {
        if (fs.existsSync(file)) fs.copyFileSync(file, path.join(target, path.basename(file)));
      }
    }
    state.schemaVersion = SCHEMA_VERSION;
  }

  function save(state) {
    const json = JSON.stringify(state, null, 2);
    atomicWriteFile(hubPath, json);
    // The history itself is safe from here on. The copy and the readable summary are extras:
    // a failure there must not make the caller believe the change was lost and repeat it.
    for (const [file, content] of [[backupPath, () => json], [markdownPath, () => renderHandoffMarkdown(state)]]) {
      try {
        atomicWriteFile(file, content(), { durable: false });
      } catch (err) {
        console.error(`[hub] hub.json was saved, but ${path.basename(file)} could not be updated: ${err.message}`);
      }
    }
  }

  /** The only way to change the history: lock, read the latest version, change it, replace it. */
  function change(fn) {
    return withFileLock(lockPath, () => {
      const state = read();
      upgrade(state);
      const result = fn(state);
      save(state);
      return clone(result);
    });
  }

  try {
    const raw = readTextFile(hubPath);
    if (raw !== null && parseHubJson(raw).schemaVersion < SCHEMA_VERSION) change(() => null);
  } catch (err) {
    // Every hub call reports this again; the file tools keep working.
    console.error(`[hub] ${err.message}`);
  }

  function requireTask(state, id, projectDir) {
    const parsed = parseTaskId(id);
    const task = parsed === null ? undefined : state.tasks.find((t) => t.id === parsed);
    if (!task) throw hubError('TASK_NOT_FOUND', `Task not found: ${text(id).slice(0, 40)}`);
    const key = projectKey(projectDir);
    if (key && !visibleFrom(task, key)) {
      throw scopeOf(task) === 'unassigned'
        ? hubError('TASK_UNASSIGNED', `Task #${task.id} comes from an older version and is not assigned to a project yet. Ask the user to assign it in AI Handoff MCP.`)
        : hubError('TASK_OTHER_PROJECT', `Task #${task.id} belongs to another project.`);
    }
    return task;
  }

  function addTask(state, input) {
    const title = trimmed(input.title);
    if (!title) throw hubError('INVALID_ARGUMENT', 'Task title is required');
    const toAi = normalizeAiName(input.toAi);
    if (!toAi) throw hubError('INVALID_ARGUMENT', 'Target AI (toAi) is required');
    const now = nowIso();
    const task = {
      id: state.nextTaskId,
      title,
      fromAi: normalizeAiName(input.fromAi, 'unknown'),
      toAi,
      status: 'pending',
      priority: normalizePriority(input.priority),
      summaryDone: trimmed(input.summaryDone),
      filesChanged: normalizeFilesChanged(input.filesChanged),
      nextSteps: trimmed(input.nextSteps),
      openQuestions: trimmed(input.openQuestions),
      resultSummary: '',
      completedBy: '',
      notes: [],
      createdAt: now,
      updatedAt: now,
      claimedAt: null,
      completedAt: null,
      ...scopeFields(input),
    };
    state.nextTaskId += 1;
    state.tasks.push(task);
    return task;
  }

  return {
    /** The project's brief, or the one shared with all projects when it has none of its own. */
    getBrief(projectDir) {
      const state = read();
      const key = projectKey(projectDir);
      if (!key) return clone(state.brief);
      const own = collectScope(state, key).brief;
      return clone(hasBrief(own) ? own : collectScope(state, 'shared').brief);
    },

    setBrief({ title, goal, rules, updatedBy, projectDir, shared } = {}) {
      return change((state) => {
        const scope = scopeFields({ projectDir, shared });
        const mapKey = scope.shared ? '*' : projectKey(scope.projectDir);
        const brief = mapKey ? (state.briefs[mapKey] ??= { ...emptyBrief(), ...scope }) : state.brief;
        if (title !== undefined) brief.title = text(title).trim();
        if (goal !== undefined) brief.goal = text(goal).trim();
        if (rules !== undefined) brief.rules = text(rules).trim();
        if (updatedBy !== undefined) brief.updatedBy = normalizeAiName(updatedBy, 'unknown');
        brief.updatedAt = nowIso();
        return brief;
      });
    },

    createTask(input = {}) {
      return change((state) => addTask(state, input));
    },

    /** Newest first. With `projectDir`: that project's tasks and shared ones; without it, every task. */
    listTasks({ toAi, fromAi, status, projectDir } = {}) {
      const key = projectKey(projectDir);
      const to = normalizeAiName(toAi);
      const from = normalizeAiName(fromAi);
      const wanted = Array.isArray(status) ? status : trimmed(status).toLowerCase().split(',').filter(Boolean);
      const statuses = new Set(wanted.flatMap((s) => (s === 'active' ? [...ACTIVE_STATUSES] : [s.trim()])));
      const anyStatus = statuses.size === 0 || statuses.has('all');
      return read()
        .tasks.filter(
          (t) =>
            (!key || visibleFrom(t, key)) &&
            (!to || normalizeAiName(t.toAi) === to) &&
            (!from || normalizeAiName(t.fromAi) === from) &&
            (anyStatus || statuses.has(t.status)),
        )
        .sort((a, b) => b.id - a.id);
    },

    getTask(id) {
      const parsed = parseTaskId(id);
      return read().tasks.find((t) => t.id === parsed) ?? null;
    },

    claimTask(id, ai, { projectDir } = {}) {
      return change((state) => {
        const task = requireTask(state, id, projectDir);
        if (task.status === 'done') throw hubError('TASK_ALREADY_DONE', `Task #${task.id} is already done`);
        const claimer = normalizeAiName(ai, task.toAi || 'unknown');
        const now = nowIso();
        const note = task.toAi && task.toAi !== claimer ? `Claimed by ${claimer} (reassigned from ${task.toAi})` : `Claimed by ${claimer}`;
        Object.assign(task, { status: 'in_progress', toAi: claimer, claimedAt: now, updatedAt: now, completedAt: null });
        task.notes.push({ author: claimer, note, ts: now });
        return task;
      });
    },

    completeTask(id, { completedBy, resultSummary, filesChanged, nextHandoffTo, projectDir } = {}) {
      return change((state) => {
        const task = requireTask(state, id, projectDir);
        const now = nowIso();
        const hasCompletedBy = Boolean(trimmed(completedBy));
        const finisher = normalizeAiName(completedBy, normalizeAiName(task.toAi, 'ai'));
        if (task.status === 'cancelled') {
          const incomingSummary = trimmed(resultSummary);
          const existingSummary = trimmed(task.resultSummary);
          const mergedSummary = !incomingSummary
            ? task.resultSummary
            : !existingSummary || existingSummary === incomingSummary
              ? incomingSummary
              : `${existingSummary}\n\n${incomingSummary}`;
          Object.assign(task, {
            completedBy: hasCompletedBy ? finisher : task.completedBy,
            resultSummary: mergedSummary,
            filesChanged: normalizeFilesChanged([...task.filesChanged, ...normalizeFilesChanged(filesChanged)]),
            updatedAt: now,
          });
          task.notes.push({ author: finisher, note: 'Kết quả gửi sau khi task đã đóng.', ts: now });
          return { task, followUpTask: null, keptClosed: true };
        }

        const doneBy = normalizeAiName(completedBy, task.toAi || 'unknown');
        Object.assign(task, {
          status: 'done',
          completedBy: doneBy,
          resultSummary: trimmed(resultSummary),
          filesChanged: normalizeFilesChanged([...task.filesChanged, ...normalizeFilesChanged(filesChanged)]),
          completedAt: now,
          updatedAt: now,
        });

        const next = typeof nextHandoffTo === 'string' ? { toAi: nextHandoffTo } : nextHandoffTo;
        const followUpTask = trimmed(next?.toAi)
          ? addTask(state, {
              title: next.title || `Follow-up: ${task.title}`,
              fromAi: doneBy,
              toAi: next.toAi,
              summaryDone: next.summaryDone ?? (task.resultSummary || task.summaryDone),
              filesChanged: [...task.filesChanged, ...normalizeFilesChanged(next.filesChanged)],
              nextSteps: next.nextSteps,
              openQuestions: next.openQuestions,
              priority: next.priority || task.priority,
              projectDir: task.projectDir,
              shared: task.shared,
            })
          : null;
        return { task, followUpTask };
      });
    },

    addTaskNote(id, { author, note, projectDir } = {}) {
      const content = trimmed(note);
      if (!content) throw hubError('INVALID_ARGUMENT', 'Note text is required');
      return change((state) => {
        const task = requireTask(state, id, projectDir);
        const now = nowIso();
        task.notes.push({ author: normalizeAiName(author, 'unknown'), note: content, ts: now });
        task.updatedAt = now;
        return task;
      });
    },

    saveNote(key, content, author, { projectDir, shared } = {}) {
      const cleanKey = trimmed(key);
      if (!cleanKey) throw hubError('INVALID_ARGUMENT', 'Note key is required');
      return change((state) => {
        const scope = scopeFields({ projectDir, shared });
        const record = { key: cleanKey, content: text(content), author: normalizeAiName(author, 'unknown'), updatedAt: nowIso(), ...scope };
        const existing = Object.entries(state.notes).find(([, n]) => n.key === cleanKey && scopeOf(n) === scopeOf(record));
        let mapKey = existing?.[0];
        if (mapKey === undefined) {
          const prefix = scope.shared ? '*|' : scope.projectDir ? `${projectKey(scope.projectDir)}|` : '';
          mapKey = `${prefix}${cleanKey}`;
          while (mapKey in state.notes) mapKey += '~';
        }
        state.notes[mapKey] = { ...existing?.[1], ...record };
        return record;
      });
    },

    getNote(key, { projectDir } = {}) {
      const cleanKey = trimmed(key);
      const scope = projectKey(projectDir);
      const matches = Object.values(read().notes).filter((n) => n.key === cleanKey && (!scope || visibleFrom(n, scope)));
      return matches.find((n) => !n.shared) ?? matches[0] ?? null;
    },

    listNotes({ projectDir } = {}) {
      const key = projectKey(projectDir);
      return Object.values(read().notes).filter((n) => !key || visibleFrom(n, key)).sort(newestNoteFirst);
    },

    saveCheckpoint({ ai, projectDir, taskId, summary, decisions, modifiedFiles, openIssues, nextFocus } = {}) {
      const cleanSummary = trimmed(summary);
      if (!cleanSummary) throw hubError('INVALID_ARGUMENT', 'Checkpoint summary is required');
      return change((state) => {
        if (taskId !== undefined) {
          requireTask(state, taskId, projectDir);
        }
        const checkpoint = {
          id: `cp-${Date.now()}-${randomBytes(3).toString('hex')}`,
          ai: normalizeAiName(ai, 'unknown'),
          projectDir: cleanProjectDir(projectDir),
          summary: cleanSummary,
          decisions: normalizeStringList(decisions),
          modifiedFiles: normalizeFilesChanged(modifiedFiles),
          openIssues: normalizeStringList(openIssues),
          nextFocus: trimmed(nextFocus),
          createdAt: nowIso(),
        };
        // The limit applies to each project, so a busy project never pushes out another one's history.
        const scope = scopeOf(checkpoint);
        const own = state.checkpoints.filter((c) => scopeOf(c) === scope);
        const drop = new Set(own.slice(0, Math.max(0, own.length + 1 - MAX_CHECKPOINTS)));
        state.checkpoints = [...state.checkpoints.filter((c) => !drop.has(c)), checkpoint];
        return checkpoint;
      });
    },

    /** Latest checkpoint of exactly this project, or `null`. Without a project: the latest overall. */
    getLatestCheckpoint(projectDir) {
      const { checkpoints } = read();
      const key = projectKey(projectDir);
      return (key ? checkpoints.filter((c) => scopeOf(c) === key) : checkpoints).at(-1) ?? null;
    },

    /** Everything a person may want to look at. `projectDir` limits it to that project and shared records. */
    getSnapshot({ projectDir } = {}) {
      const state = read();
      const key = projectKey(projectDir);
      const inView = (r) => !key || visibleFrom(r, key);
      const tasks = state.tasks.filter(inView).sort((a, b) => b.id - a.id);
      const checkpoints = state.checkpoints.filter(inView);
      const own = collectScope(state, key || 'unassigned').brief;
      return {
        brief: key && !hasBrief(own) ? collectScope(state, 'shared').brief : own,
        tasks,
        notes: Object.values(state.notes).filter(inView).sort(newestNoteFirst),
        latestCheckpoint: checkpoints.at(-1) ?? null,
        checkpoints: checkpoints.slice(-SNAPSHOT_CHECKPOINTS_LIMIT).reverse(),
        stats: computeStats(tasks),
        projects: listProjects(state).map(({ key: _key, ...rest }) => rest),
        unassigned: countUnassigned(state),
      };
    },
  };
}
