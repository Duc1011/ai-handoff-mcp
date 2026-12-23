import fs from 'node:fs';
import path from 'node:path';

const VALID_PRIORITIES = new Set(['low', 'normal', 'high', 'urgent']);
const PRIORITY_RANK = {
  urgent: 4,
  high: 3,
  normal: 2,
  low: 1,
};
const MAX_CHECKPOINTS = 50;
const SNAPSHOT_CHECKPOINTS_LIMIT = 20;

function defaultState() {
  return {
    brief: {
      title: '',
      goal: '',
      rules: '',
      updatedBy: '',
      updatedAt: null,
    },
    tasks: [],
    notes: {},
    checkpoints: [],
    nextTaskId: 1,
  };
}

function normalizeAiName(name, fallback = '') {
  if (typeof name !== 'string') return fallback;
  const trimmed = name.trim().toLowerCase();
  return trimmed || fallback;
}

function normalizePriority(priority, fallback = 'normal') {
  if (typeof priority !== 'string') return fallback;
  const normalized = priority.trim().toLowerCase();
  return VALID_PRIORITIES.has(normalized) ? normalized : fallback;
}

function normalizeStringList(items, splitPattern = /[\r\n]+/) {
  if (!items) return [];
  const raw = Array.isArray(items)
    ? items
    : typeof items === 'string'
      ? items.split(splitPattern)
      : [];
  const seen = new Set();
  const result = [];
  for (const item of raw) {
    if (typeof item !== 'string') continue;
    const cleaned = item.trim();
    if (!cleaned || seen.has(cleaned)) continue;
    seen.add(cleaned);
    result.push(cleaned);
  }
  return result;
}

function normalizeFilesChanged(files) {
  return normalizeStringList(files, /[\r\n,]+/);
}

function normalizeProjectDir(dir) {
  if (typeof dir !== 'string') return '';
  const trimmed = dir.trim();
  if (!trimmed) return '';
  const normalized = path.normalize(trimmed).replace(/[\\/]+$/, '');
  return process.platform === 'win32' ? normalized.toLowerCase() : normalized;
}

function normalizeCheckpoint(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const summary = typeof raw.summary === 'string' ? raw.summary.trim() : '';
  if (!summary && !raw.id) return null;
  return {
    id: typeof raw.id === 'string' && raw.id.trim()
      ? raw.id.trim()
      : `cp-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`,
    ai: normalizeAiName(raw.ai, 'unknown'),
    projectDir: typeof raw.projectDir === 'string' ? raw.projectDir.trim() : '',
    summary,
    decisions: normalizeStringList(raw.decisions, /[\r\n]+/),
    modifiedFiles: normalizeFilesChanged(raw.modifiedFiles),
    openIssues: normalizeStringList(raw.openIssues, /[\r\n]+/),
    nextFocus: typeof raw.nextFocus === 'string' ? raw.nextFocus.trim() : '',
    createdAt: typeof raw.createdAt === 'string' && raw.createdAt.trim()
      ? raw.createdAt.trim()
      : new Date().toISOString(),
  };
}

function mergeFilesChanged(existing, incoming) {
  return normalizeFilesChanged([
    ...(Array.isArray(existing) ? existing : []),
    ...normalizeFilesChanged(incoming),
  ]);
}

function parseTaskId(id) {
  if (typeof id === 'number' && Number.isInteger(id) && id > 0) {
    return id;
  }
  if (typeof id === 'string') {
    const match = id.trim().match(/^(?:task[-_\s]?|#)?(\d+)$/i);
    if (match) {
      const parsed = Number.parseInt(match[1], 10);
      if (Number.isInteger(parsed) && parsed > 0) return parsed;
    }
  }
  return null;
}

function clone(value) {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function atomicWriteFile(filePath, content) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  const tmpPath = `${filePath}.${process.pid}.${Date.now()}.${Math.random().toString(16).slice(2)}.tmp`;
  try {
    fs.writeFileSync(tmpPath, content, 'utf-8');
    fs.renameSync(tmpPath, filePath);
  } catch (err) {
    try {
      if (fs.existsSync(tmpPath)) {
        fs.unlinkSync(tmpPath);
      }
    } catch {
      // ignore cleanup error
    }
    throw err;
  }
}

function computeStats(tasks) {
  const stats = {
    total: tasks.length,
    pending: 0,
    in_progress: 0,
    done: 0,
    byAi: {},
  };

  function ensureAi(ai) {
    const key = ai || 'unassigned';
    if (!stats.byAi[key]) {
      stats.byAi[key] = { pending: 0, in_progress: 0, done: 0, sent: 0, total: 0 };
    }
    return stats.byAi[key];
  }

  for (const task of tasks) {
    if (task.status === 'pending') stats.pending += 1;
    else if (task.status === 'in_progress') stats.in_progress += 1;
    else if (task.status === 'done') stats.done += 1;

    const target = ensureAi(task.toAi);
    if (task.status === 'pending' || task.status === 'in_progress' || task.status === 'done') {
      target[task.status] += 1;
    }
    target.total += 1;

    if (task.fromAi) {
      const sender = ensureAi(task.fromAi);
      sender.sent += 1;
    }
  }

  return stats;
}

function escapeMdInline(value) {
  if (!value) return '';
  return String(value).replace(/\r?\n/g, ' ').trim();
}

function formatTaskMarkdown(task) {
  const lines = [];
  const prio = (task.priority || 'normal').toUpperCase();
  const route = `${task.fromAi || '?'} -> ${task.toAi || '?'}`;
  lines.push(`#### #${task.id} [${prio}] ${escapeMdInline(task.title)}`);
  lines.push(`- **Handoff / Luồng:** \`${route}\` | **Status:** \`${task.status}\` | **Updated:** ${task.updatedAt || task.createdAt || '-'}`);
  if (task.summaryDone) {
    lines.push(`- **Done / Đã làm:** ${escapeMdInline(task.summaryDone)}`);
  }
  if (task.nextSteps) {
    lines.push(`- **Next steps / Bước tiếp:** ${escapeMdInline(task.nextSteps)}`);
  }
  if (task.openQuestions) {
    lines.push(`- **Open questions / Câu hỏi mở:** ${escapeMdInline(task.openQuestions)}`);
  }
  if (task.resultSummary) {
    lines.push(`- **Result / Kết quả:** ${escapeMdInline(task.resultSummary)}${task.completedBy ? ` _(by \`${task.completedBy}\`)_` : ''}`);
  }
  if (Array.isArray(task.filesChanged) && task.filesChanged.length > 0) {
    lines.push(`- **Files:** ${task.filesChanged.map((f) => `\`${f}\``).join(', ')}`);
  }
  if (Array.isArray(task.notes) && task.notes.length > 0) {
    lines.push('- **Notes / Ghi chú:**');
    for (const entry of task.notes) {
      lines.push(`  - \`${entry.author || 'unknown'}\` (${entry.ts || '-'}): ${escapeMdInline(entry.note)}`);
    }
  }
  lines.push('');
  return lines.join('\n');
}

function generateHandoffMarkdown(state) {
  const now = new Date().toISOString();
  const stats = computeStats(state.tasks);
  const lines = [];

  lines.push('# AI Handoff Hub — HANDOFF.md');
  lines.push('');
  lines.push(`> Auto-generated snapshot / Bản chụp tự động — Updated: \`${now}\``);
  lines.push('');
  lines.push(`**Summary / Tổng quan:** ${stats.total} tasks (${stats.pending} pending · ${stats.in_progress} in_progress · ${stats.done} done) | ${Object.keys(state.notes).length} shared notes | ${state.checkpoints.length} checkpoints`);
  lines.push('');

  // Latest Checkpoint (prominently at the top for instant handoff context)
  const latestCheckpoint = state.checkpoints.length > 0
    ? state.checkpoints[state.checkpoints.length - 1]
    : null;
  lines.push('## Latest Checkpoint / Checkpoint mới nhất');
  lines.push('');
  if (latestCheckpoint) {
    const meta = [
      `**AI:** \`${latestCheckpoint.ai || 'unknown'}\``,
      `**Time:** \`${latestCheckpoint.createdAt || '-'}\``,
    ];
    if (latestCheckpoint.projectDir) {
      meta.push(`**Project:** \`${escapeMdInline(latestCheckpoint.projectDir)}\``);
    }
    lines.push(`- ${meta.join(' | ')}`);
    if (latestCheckpoint.summary) {
      lines.push(`- **Summary / Tóm tắt:** ${escapeMdInline(latestCheckpoint.summary)}`);
    }
    if (Array.isArray(latestCheckpoint.decisions) && latestCheckpoint.decisions.length > 0) {
      lines.push('- **Decisions / Quyết định:**');
      for (const decision of latestCheckpoint.decisions) {
        lines.push(`  - ${escapeMdInline(decision)}`);
      }
    }
    if (Array.isArray(latestCheckpoint.modifiedFiles) && latestCheckpoint.modifiedFiles.length > 0) {
      lines.push(`- **Modified files / File đã sửa:** ${latestCheckpoint.modifiedFiles.map((f) => `\`${f}\``).join(', ')}`);
    }
    if (Array.isArray(latestCheckpoint.openIssues) && latestCheckpoint.openIssues.length > 0) {
      lines.push('- **Open issues / Vấn đề mở:**');
      for (const issue of latestCheckpoint.openIssues) {
        lines.push(`  - ${escapeMdInline(issue)}`);
      }
    }
    if (latestCheckpoint.nextFocus) {
      lines.push(`- **Next focus / Trọng tâm tiếp theo:** ${escapeMdInline(latestCheckpoint.nextFocus)}`);
    }
  } else {
    lines.push('_Chưa có checkpoint. Dùng tool `save_checkpoint` trước khi chuyển sang AI khác._');
  }
  lines.push('');

  // Project Brief
  lines.push('## Project Brief / Tóm tắt dự án');
  lines.push('');
  if (state.brief.title || state.brief.goal || state.brief.rules) {
    if (state.brief.title) lines.push(`- **Title / Tiêu đề:** ${escapeMdInline(state.brief.title)}`);
    if (state.brief.goal) lines.push(`- **Goal / Mục tiêu:** ${state.brief.goal.trim()}`);
    if (state.brief.rules) lines.push(`- **Rules / Quy tắc:**\n\n${state.brief.rules.trim()}\n`);
    lines.push(`- **Updated by / Cập nhật bởi:** \`${state.brief.updatedBy || '-'}\` (${state.brief.updatedAt || '-'})`);
  } else {
    lines.push('_Chưa có project brief. Dùng tool `set_project_brief` để khởi tạo._');
  }
  lines.push('');

  // Workload by AI
  const aiEntries = Object.entries(stats.byAi).sort(([a], [b]) => a.localeCompare(b));
  if (aiEntries.length > 0) {
    lines.push('## Workload by AI / Phân bổ theo AI');
    lines.push('');
    lines.push('| AI | Pending | In Progress | Done | Sent |');
    lines.push('| --- | ---: | ---: | ---: | ---: |');
    for (const [ai, counts] of aiEntries) {
      lines.push(`| \`${ai}\` | ${counts.pending} | ${counts.in_progress} | ${counts.done} | ${counts.sent} |`);
    }
    lines.push('');
  }

  // Active tasks
  const sortActive = (a, b) => {
    const pDiff = (PRIORITY_RANK[b.priority] || 0) - (PRIORITY_RANK[a.priority] || 0);
    if (pDiff !== 0) return pDiff;
    return a.id - b.id;
  };
  const inProgress = state.tasks.filter((t) => t.status === 'in_progress').sort(sortActive);
  const pending = state.tasks.filter((t) => t.status === 'pending').sort(sortActive);

  lines.push('## Active Tasks / Công việc đang hoạt động');
  lines.push('');

  lines.push(`### Đang làm / In Progress (${inProgress.length})`);
  lines.push('');
  if (inProgress.length === 0) {
    lines.push('_Không có task đang làm._');
    lines.push('');
  } else {
    for (const task of inProgress) {
      lines.push(formatTaskMarkdown(task));
    }
  }

  lines.push(`### Chờ xử lý / Pending (${pending.length})`);
  lines.push('');
  if (pending.length === 0) {
    lines.push('_Không có task đang chờ._');
    lines.push('');
  } else {
    for (const task of pending) {
      lines.push(formatTaskMarkdown(task));
    }
  }

  // Recent completed tasks
  const doneTasks = state.tasks
    .filter((t) => t.status === 'done')
    .sort((a, b) => String(b.completedAt || b.updatedAt || '').localeCompare(String(a.completedAt || a.updatedAt || '')))
    .slice(0, 15);

  lines.push(`## Recent Completed Tasks / Hoàn thành gần đây (${doneTasks.length})`);
  lines.push('');
  if (doneTasks.length === 0) {
    lines.push('_Chưa có task nào hoàn thành._');
    lines.push('');
  } else {
    for (const task of doneTasks) {
      lines.push(formatTaskMarkdown(task));
    }
  }

  // Shared notes
  const notesList = Object.values(state.notes).sort((a, b) =>
    String(b.updatedAt || '').localeCompare(String(a.updatedAt || '')),
  );
  lines.push(`## Shared Notes / Ghi chú dùng chung (${notesList.length})`);
  lines.push('');
  if (notesList.length === 0) {
    lines.push('_Chưa có ghi chú dùng chung._');
    lines.push('');
  } else {
    for (const note of notesList) {
      lines.push(`### \`${note.key}\``);
      lines.push(`_Author: \`${note.author || 'unknown'}\` · Updated: ${note.updatedAt || '-'}_`);
      lines.push('');
      lines.push(note.content ? note.content.trim() : '_Trống_');
      lines.push('');
    }
  }

  return lines.join('\n');
}

function hydrateState(raw) {
  const base = defaultState();
  if (!raw || typeof raw !== 'object') return base;

  const brief = raw.brief && typeof raw.brief === 'object'
    ? {
        title: typeof raw.brief.title === 'string' ? raw.brief.title : '',
        goal: typeof raw.brief.goal === 'string' ? raw.brief.goal : '',
        rules: typeof raw.brief.rules === 'string' ? raw.brief.rules : '',
        updatedBy: typeof raw.brief.updatedBy === 'string' ? raw.brief.updatedBy : '',
        updatedAt: raw.brief.updatedAt || null,
      }
    : base.brief;

  const tasks = Array.isArray(raw.tasks) ? raw.tasks : [];
  const notes = raw.notes && typeof raw.notes === 'object' && !Array.isArray(raw.notes)
    ? raw.notes
    : {};
  const checkpoints = Array.isArray(raw.checkpoints)
    ? raw.checkpoints.map(normalizeCheckpoint).filter(Boolean).slice(-MAX_CHECKPOINTS)
    : [];

  let maxId = 0;
  for (const t of tasks) {
    if (t && typeof t.id === 'number' && Number.isInteger(t.id) && t.id > maxId) {
      maxId = t.id;
    }
  }
  const nextTaskId = typeof raw.nextTaskId === 'number' && raw.nextTaskId > maxId
    ? Math.floor(raw.nextTaskId)
    : maxId + 1;

  return { brief, tasks, notes, checkpoints, nextTaskId };
}

/**
 * Create a persistent AI Handoff Hub store backed by hub.json and HANDOFF.md.
 * Default suggested AI names are `claude`, `chatgpt`, `gemini`, while accepting any AI name string.
 *
 * @param {string} dataDir
 */
export function createHubStore(dataDir) {
  if (!dataDir || typeof dataDir !== 'string') {
    throw new Error('dataDir must be a non-empty string');
  }

  const resolvedDataDir = path.resolve(dataDir);
  fs.mkdirSync(resolvedDataDir, { recursive: true });

  const hubJsonPath = path.join(resolvedDataDir, 'hub.json');
  const handoffMdPath = path.join(resolvedDataDir, 'HANDOFF.md');

  let state;
  if (fs.existsSync(hubJsonPath)) {
    const raw = fs.readFileSync(hubJsonPath, 'utf-8');
    state = hydrateState(JSON.parse(raw));
  } else {
    state = defaultState();
  }

  function persist() {
    atomicWriteFile(hubJsonPath, JSON.stringify(state, null, 2));
    atomicWriteFile(handoffMdPath, generateHandoffMarkdown(state));
  }

  function findTaskRef(id) {
    const parsedId = parseTaskId(id);
    if (parsedId === null) return null;
    return state.tasks.find((t) => t.id === parsedId) || null;
  }

  function requireTaskRef(id) {
    const task = findTaskRef(id);
    if (!task) {
      const err = new Error(`Task not found: ${id}`);
      err.code = 'TASK_NOT_FOUND';
      throw err;
    }
    return task;
  }

  function buildTaskRecord({
    title,
    fromAi,
    toAi,
    summaryDone = '',
    filesChanged = [],
    nextSteps = '',
    openQuestions = '',
    priority = 'normal',
  }) {
    const cleanTitle = typeof title === 'string' ? title.trim() : '';
    if (!cleanTitle) {
      const err = new Error('Task title is required');
      err.code = 'INVALID_ARGUMENT';
      throw err;
    }
    const cleanTo = normalizeAiName(toAi);
    if (!cleanTo) {
      const err = new Error('Target AI (toAi) is required');
      err.code = 'INVALID_ARGUMENT';
      throw err;
    }
    const cleanFrom = normalizeAiName(fromAi, 'unknown');
    const now = new Date().toISOString();

    const task = {
      id: state.nextTaskId++,
      title: cleanTitle,
      fromAi: cleanFrom,
      toAi: cleanTo,
      status: 'pending',
      priority: normalizePriority(priority, 'normal'),
      summaryDone: typeof summaryDone === 'string' ? summaryDone.trim() : '',
      filesChanged: normalizeFilesChanged(filesChanged),
      nextSteps: typeof nextSteps === 'string' ? nextSteps.trim() : '',
      openQuestions: typeof openQuestions === 'string' ? openQuestions.trim() : '',
      resultSummary: '',
      completedBy: '',
      notes: [],
      createdAt: now,
      updatedAt: now,
      claimedAt: null,
      completedAt: null,
    };
    state.tasks.push(task);
    return task;
  }

  return {
    getBrief() {
      return clone(state.brief);
    },

    setBrief({ title, goal, rules, updatedBy } = {}) {
      const now = new Date().toISOString();
      if (title !== undefined) state.brief.title = String(title).trim();
      if (goal !== undefined) state.brief.goal = String(goal).trim();
      if (rules !== undefined) state.brief.rules = String(rules).trim();
      if (updatedBy !== undefined) state.brief.updatedBy = normalizeAiName(updatedBy, 'unknown');
      state.brief.updatedAt = now;
      persist();
      return clone(state.brief);
    },

    createTask(input = {}) {
      const task = buildTaskRecord(input);
      persist();
      return clone(task);
    },

    listTasks({ toAi, fromAi, status } = {}) {
      const filterTo = toAi ? normalizeAiName(toAi) : '';
      const filterFrom = fromAi ? normalizeAiName(fromAi) : '';

      let allowedStatuses = null;
      if (Array.isArray(status)) {
        allowedStatuses = new Set(status.map((s) => String(s).trim().toLowerCase()).filter(Boolean));
      } else if (typeof status === 'string' && status.trim()) {
        const s = status.trim().toLowerCase();
        if (s === 'active') {
          allowedStatuses = new Set(['pending', 'in_progress']);
        } else if (s !== 'all') {
          allowedStatuses = new Set(s.split(',').map((part) => part.trim()).filter(Boolean));
        }
      }

      const filtered = state.tasks.filter((task) => {
        if (filterTo && normalizeAiName(task.toAi) !== filterTo) return false;
        if (filterFrom && normalizeAiName(task.fromAi) !== filterFrom) return false;
        if (allowedStatuses && !allowedStatuses.has(task.status)) return false;
        return true;
      });

      filtered.sort((a, b) => b.id - a.id);
      return clone(filtered);
    },

    getTask(id) {
      const task = findTaskRef(id);
      return task ? clone(task) : null;
    },

    claimTask(id, ai) {
      const task = requireTaskRef(id);
      if (task.status === 'done') {
        const err = new Error(`Task #${task.id} is already done`);
        err.code = 'TASK_ALREADY_DONE';
        throw err;
      }
      const claimer = normalizeAiName(ai, task.toAi || 'unknown');
      const now = new Date().toISOString();
      const previousTo = task.toAi;

      task.status = 'in_progress';
      task.claimedAt = now;
      task.updatedAt = now;
      if (claimer) {
        task.toAi = claimer;
      }
      const noteMsg = previousTo && previousTo !== claimer
        ? `Claimed by ${claimer} (reassigned from ${previousTo})`
        : `Claimed by ${claimer}`;
      task.notes.push({ author: claimer, note: noteMsg, ts: now });

      persist();
      return clone(task);
    },

    completeTask(id, { completedBy, resultSummary = '', filesChanged = [], nextHandoffTo } = {}) {
      const task = requireTaskRef(id);
      const now = new Date().toISOString();
      const finisher = normalizeAiName(completedBy, task.toAi || 'unknown');

      task.status = 'done';
      task.completedBy = finisher;
      task.resultSummary = typeof resultSummary === 'string' ? resultSummary.trim() : '';
      task.filesChanged = mergeFilesChanged(task.filesChanged, filesChanged);
      task.completedAt = now;
      task.updatedAt = now;

      let followUpTask = null;
      if (nextHandoffTo) {
        if (typeof nextHandoffTo === 'string' && nextHandoffTo.trim()) {
          followUpTask = buildTaskRecord({
            title: `Follow-up: ${task.title}`,
            fromAi: finisher,
            toAi: nextHandoffTo,
            summaryDone: task.resultSummary || task.summaryDone,
            filesChanged: task.filesChanged,
            nextSteps: '',
            openQuestions: '',
            priority: task.priority,
          });
        } else if (typeof nextHandoffTo === 'object' && nextHandoffTo.toAi) {
          followUpTask = buildTaskRecord({
            title: nextHandoffTo.title || `Follow-up: ${task.title}`,
            fromAi: finisher,
            toAi: nextHandoffTo.toAi,
            summaryDone: nextHandoffTo.summaryDone !== undefined
              ? nextHandoffTo.summaryDone
              : (task.resultSummary || task.summaryDone),
            filesChanged: mergeFilesChanged(task.filesChanged, nextHandoffTo.filesChanged),
            nextSteps: nextHandoffTo.nextSteps || '',
            openQuestions: nextHandoffTo.openQuestions || '',
            priority: nextHandoffTo.priority || task.priority,
          });
        }
      }

      persist();
      return {
        task: clone(task),
        followUpTask: followUpTask ? clone(followUpTask) : null,
      };
    },

    addTaskNote(id, { author, note } = {}) {
      const task = requireTaskRef(id);
      const cleanNote = typeof note === 'string' ? note.trim() : '';
      if (!cleanNote) {
        const err = new Error('Note text is required');
        err.code = 'INVALID_ARGUMENT';
        throw err;
      }
      const now = new Date().toISOString();
      task.notes.push({
        author: normalizeAiName(author, 'unknown'),
        note: cleanNote,
        ts: now,
      });
      task.updatedAt = now;
      persist();
      return clone(task);
    },

    saveNote(key, content, author) {
      const cleanKey = typeof key === 'string' ? key.trim() : '';
      if (!cleanKey) {
        const err = new Error('Note key is required');
        err.code = 'INVALID_ARGUMENT';
        throw err;
      }
      const now = new Date().toISOString();
      const record = {
        key: cleanKey,
        content: content !== undefined && content !== null ? String(content) : '',
        author: normalizeAiName(author, 'unknown'),
        updatedAt: now,
      };
      state.notes[cleanKey] = record;
      persist();
      return clone(record);
    },

    getNote(key) {
      if (typeof key !== 'string') return null;
      const record = state.notes[key.trim()];
      return record ? clone(record) : null;
    },

    listNotes() {
      return clone(
        Object.values(state.notes).sort((a, b) =>
          String(b.updatedAt || '').localeCompare(String(a.updatedAt || '')),
        ),
      );
    },

    saveCheckpoint({ ai, projectDir = '', summary, decisions = [], modifiedFiles = [], openIssues = [], nextFocus = '' } = {}) {
      const cleanSummary = typeof summary === 'string' ? summary.trim() : '';
      if (!cleanSummary) {
        const err = new Error('Checkpoint summary is required');
        err.code = 'INVALID_ARGUMENT';
        throw err;
      }
      const now = new Date().toISOString();
      const checkpoint = {
        id: `cp-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`,
        ai: normalizeAiName(ai, 'unknown'),
        projectDir: typeof projectDir === 'string' ? projectDir.trim() : '',
        summary: cleanSummary,
        decisions: normalizeStringList(decisions, /[\r\n]+/),
        modifiedFiles: normalizeFilesChanged(modifiedFiles),
        openIssues: normalizeStringList(openIssues, /[\r\n]+/),
        nextFocus: typeof nextFocus === 'string' ? nextFocus.trim() : '',
        createdAt: now,
      };
      state.checkpoints.push(checkpoint);
      if (state.checkpoints.length > MAX_CHECKPOINTS) {
        state.checkpoints = state.checkpoints.slice(-MAX_CHECKPOINTS);
      }
      persist();
      return clone(checkpoint);
    },

    getLatestCheckpoint(projectDir) {
      if (state.checkpoints.length === 0) return null;
      const target = normalizeProjectDir(projectDir);
      if (target) {
        for (let i = state.checkpoints.length - 1; i >= 0; i -= 1) {
          const cp = state.checkpoints[i];
          if (normalizeProjectDir(cp.projectDir) === target) {
            return clone(cp);
          }
        }
      }
      return clone(state.checkpoints[state.checkpoints.length - 1]);
    },

    getSnapshot() {
      const tasks = clone(state.tasks).sort((a, b) => b.id - a.id);
      const notes = clone(
        Object.values(state.notes).sort((a, b) =>
          String(b.updatedAt || '').localeCompare(String(a.updatedAt || '')),
        ),
      );
      const latestCheckpoint = state.checkpoints.length > 0
        ? clone(state.checkpoints[state.checkpoints.length - 1])
        : null;
      const checkpoints = clone(state.checkpoints.slice(-SNAPSHOT_CHECKPOINTS_LIMIT).reverse());
      return {
        brief: clone(state.brief),
        tasks,
        notes,
        latestCheckpoint,
        checkpoints,
        stats: computeStats(state.tasks),
      };
    },
  };
}
