import fs from 'node:fs';
import path from 'node:path';
import { z } from 'zod';
import { compareActiveTasks, TASK_STATUSES } from './hub-store.mjs';
import { cleanProjectDir, isSameOrInside } from './project-scope.mjs';

const PRIORITY = z.enum(['low', 'normal', 'high', 'urgent']);
const TASK_ID = z
  .union([z.number().int().min(1), z.string().trim().min(1)])
  .describe('Task ID (e.g. 1, "1", or "task-1")');
const STATUS_FILTER = z.enum(['active', ...TASK_STATUSES, 'all']);
/** A new object each time: a schema used twice in one tool is written as "$ref", which not every AI app resolves. */
const textList = () => z.union([z.array(z.string()), z.string()]).optional();
const PROJECT_DIR = z
  .string()
  .optional()
  .describe('Full path of the project folder. Defaults to the project open in the desktop app.');

/** The folder itself: links and Windows short names ("NGUYEN~1") resolved, as the desktop app stores it. */
function realDir(dir, allowMissing = false) {
  let current = path.resolve(dir);
  const tail = [];
  for (;;) {
    try {
      const base = fs.realpathSync.native(current);
      if (!fs.statSync(base).isDirectory()) return null;
      return cleanProjectDir(path.join(base, ...tail.reverse()));
    } catch (err) {
      if (!allowMissing || err.code !== 'ENOENT') return null;
      // Only append genuinely absent components. Never treat a broken link as a new folder.
      try {
        if (fs.lstatSync(current, { throwIfNoEntry: false })) return null;
      } catch {
        return null;
      }
      const parent = path.dirname(current);
      if (parent === current) return null;
      tail.push(path.basename(current));
      current = parent;
    }
  }
}

/**
 * Decide which project a call is about. History follows folder access: a project whose folder this
 * server may not open is refused, so one project's notes never reach another project's AI.
 */
export function resolveProject(requested, { activeProject, allowedRoots }) {
  const wanted = cleanProjectDir(requested);
  if (!wanted) {
    if (activeProject && realDir(activeProject)) return activeProject;
    if (!activeProject && allowedRoots.length === 1) {
      const root = realDir(allowedRoots[0]);
      if (root) return root;
    }
    throw Object.assign(new Error('No project is open. Pass projectDir with the full path of the project folder.'), {
      code: 'PROJECT_REQUIRED',
    });
  }

  const real = realDir(wanted, true);
  // Compare physical folders only. Keep the configured spelling as the desktop history key.
  // Vietnamese folder names can arrive composed or decomposed; both mean the same folder.
  const reachable = (root) => {
    const rootReal = realDir(root);
    if (!real || !rootReal) return false;
    return isSameOrInside(real, rootReal) || isSameOrInside(real.normalize('NFC'), rootReal.normalize('NFC'));
  };

  if (activeProject && reachable(activeProject)) return activeProject;
  if (allowedRoots.some(reachable)) return real;
  throw Object.assign(
    new Error(
      `"${wanted}" is not open in AI Handoff MCP${activeProject ? ` (the open project is "${activeProject}")` : ''}. ` +
        'Ask the user to open that project first.',
    ),
    { code: 'PROJECT_NOT_OPEN' },
  );
}

/**
 * Register all 13 AI Handoff Hub MCP tools on an McpServer instance.
 *
 * @param {{ tool: Function }} server
 * @param {{ hubStore: ReturnType<import('./hub-store.mjs').createHubStore>, audit?: { logEvent: Function }, config: object }} deps
 */
export function registerHubTools(server, { hubStore, audit, config }) {
  /** Every hub tool is about one project; `handler` receives the arguments and that project's path. */
  function hubTool(name, description, schema, handler) {
    server.tool(name, description, { ...schema, projectDir: PROJECT_DIR }, async (args) => {
      const start = Date.now();
      const log = (ok, error) =>
        audit?.logEvent?.({ tool: name, args, ok, durationMs: Date.now() - start, error });
      try {
        const result = handler(args, resolveProject(args.projectDir, config));
        log(true, null);
        return { content: [{ type: 'text', text: JSON.stringify(result, null, 2) }] };
      } catch (err) {
        log(false, err);
        const payload = { error: err?.message || String(err), code: err?.code || 'HUB_ERROR' };
        return { isError: true, content: [{ type: 'text', text: JSON.stringify(payload, null, 2) }] };
      }
    });
  }

  hubTool(
    'set_project_brief',
    'Set or update the project brief (title, goal, rules) visible to every AI working on this project (e.g. claude, chatgpt, gemini, or any custom AI).',
    {
      title: z.string().optional().describe('Short project title'),
      goal: z.string().optional().describe('Main project goal and current milestone'),
      rules: z.string().optional().describe('Shared conventions, constraints, and handoff rules'),
      updatedBy: z.string().optional().describe('AI name updating the brief (e.g. claude, chatgpt, gemini)'),
    },
    (args, projectDir) => hubStore.setBrief({ ...args, projectDir }),
  );

  hubTool(
    'get_project_brief',
    'Read the project brief so you have up-to-date project goals and rules before starting work.',
    {},
    (_args, projectDir) => hubStore.getBrief(projectDir),
  );

  hubTool(
    'handoff_task',
    'Create a new handoff task from one AI to another. Suggested AI names: claude, chatgpt, gemini (any AI name string is accepted).',
    {
      title: z.string().min(1).describe('Clear task title'),
      fromAi: z.string().min(1).describe('Sending AI name (e.g. claude, chatgpt, gemini)'),
      toAi: z.string().min(1).describe('Target AI name (e.g. claude, chatgpt, gemini)'),
      summaryDone: z.string().optional().describe('Summary of what has already been completed'),
      filesChanged: z.array(z.string()).optional().describe('List of files created or modified'),
      nextSteps: z.string().optional().describe('Clear instructions for what the next AI should do'),
      openQuestions: z.string().optional().describe('Unresolved questions, risks, or decisions needed'),
      priority: PRIORITY.optional().describe('Task priority: low, normal, high, urgent (default: normal)'),
    },
    (args, projectDir) => hubStore.createTask({ ...args, projectDir }),
  );

  hubTool(
    'get_my_tasks',
    "List this project's tasks assigned to an AI. By default returns active tasks (pending and in_progress), sorted by priority.",
    {
      toAi: z.string().min(1).describe('AI name to fetch tasks for (e.g. claude, chatgpt, gemini)'),
      status: STATUS_FILTER.optional().describe('Filter by status. Defaults to "active" (pending + in_progress).'),
    },
    (args, projectDir) => {
      const status = args.status || 'active';
      const tasks = hubStore.listTasks({ toAi: args.toAi, status, projectDir });
      if (['active', 'pending', 'in_progress'].includes(status)) tasks.sort(compareActiveTasks);
      return { toAi: args.toAi.trim().toLowerCase(), status, count: tasks.length, tasks };
    },
  );

  hubTool(
    'claim_task',
    'Mark a task as in_progress and assign it to the claiming AI. Also reopens a failed or cancelled task.',
    { id: TASK_ID, ai: z.string().min(1).describe('AI name claiming the task (e.g. claude, chatgpt, gemini)') },
    (args, projectDir) => hubStore.claimTask(args.id, args.ai, { projectDir }),
  );

  hubTool(
    'complete_task',
    'Mark a task as done with result summary and changed files. Optionally pass nextHandoffTo to automatically chain a follow-up pending task to another AI. If the user already closed (cancelled) the task, it stays cancelled while still saving the result, filesChanged, and a note (returns keptClosed: true and followUpTask: null).',
    {
      id: TASK_ID,
      completedBy: z.string().min(1).describe('AI name completing the task'),
      resultSummary: z.string().optional().describe('Summary of completed work and verification'),
      filesChanged: z.array(z.string()).optional().describe('Additional files changed to merge into the task'),
      nextHandoffTo: z
        .union([
          z.string().min(1),
          z.object({
            toAi: z.string().min(1),
            title: z.string().optional(),
            nextSteps: z.string().optional(),
            openQuestions: z.string().optional(),
            priority: PRIORITY.optional(),
            summaryDone: z.string().optional(),
            filesChanged: z.array(z.string()).optional(),
          }),
        ])
        .optional()
        .describe('Optional AI name or handoff config object to auto-create the next pending task'),
    },
    ({ id, ...args }, projectDir) => hubStore.completeTask(id, { ...args, projectDir }),
  );

  hubTool(
    'add_task_note',
    'Append a progress note, finding, or question to an existing task.',
    {
      id: TASK_ID,
      author: z.string().min(1).describe('AI name adding the note'),
      note: z.string().min(1).describe('Note content'),
    },
    (args, projectDir) => hubStore.addTaskNote(args.id, { author: args.author, note: args.note, projectDir }),
  );

  hubTool(
    'list_handoff_history',
    "List this project's handoff tasks and history with optional filters by AI, status, and limit.",
    {
      toAi: z.string().optional().describe('Filter by target AI name'),
      fromAi: z.string().optional().describe('Filter by sending AI name'),
      status: STATUS_FILTER.optional().describe('Filter by task status'),
      limit: z.number().int().min(1).max(500).optional().describe('Maximum number of tasks to return'),
    },
    ({ toAi, fromAi, status, limit }, projectDir) => {
      const all = hubStore.listTasks({ toAi, fromAi, status, projectDir });
      const tasks = limit ? all.slice(0, limit) : all;
      return { total: all.length, count: tasks.length, tasks };
    },
  );

  hubTool(
    'save_shared_note',
    'Save or overwrite a note by key (e.g. architecture, api-contract, decisions) for every AI working on this project.',
    {
      key: z.string().min(1).describe('Unique note key'),
      content: z.string().describe('Note content (markdown or plain text)'),
      author: z.string().optional().describe('AI name saving the note'),
      scope: z
        .enum(['project', 'all_projects'])
        .optional()
        .describe('Who can read it. Default "project". Use "all_projects" only when the user asked to share it across projects.'),
    },
    (args, projectDir) =>
      hubStore.saveNote(args.key, args.content, args.author, { projectDir, shared: args.scope === 'all_projects' }),
  );

  hubTool(
    'read_shared_note',
    'Read a note of this project (or one shared with all projects) by its key.',
    { key: z.string().min(1).describe('Note key to read') },
    (args, projectDir) => {
      const note = hubStore.getNote(args.key, { projectDir });
      return note ? { found: true, note } : { found: false, key: args.key, note: null };
    },
  );

  hubTool(
    'list_shared_notes',
    'List the notes of this project and the ones shared with all projects.',
    {},
    (_args, projectDir) => {
      const notes = hubStore.listNotes({ projectDir });
      return { count: notes.length, notes };
    },
  );

  hubTool(
    'save_checkpoint',
    'Save a compact handoff checkpoint from the current AI. Always pass the original projectDir explicitly; if you get PROJECT_NOT_OPEN or TASK_OTHER_PROJECT, stop without retrying into another project. Call this tool whenever the user says "Lưu checkpoint lại" (save checkpoint) or right before switching to another AI.',
    {
      ai: z.string().min(1).describe('Current AI name saving the checkpoint (e.g. claude, chatgpt, gemini)'),
      taskId: TASK_ID.optional().describe('Optional handoff task ID; verifies the task belongs to projectDir before saving the checkpoint.'),
      summary: z.string().min(1).describe('Concise summary of current state and progress. Prefer 2-4 short bullet lines starting with "- " instead of one long paragraph.'),
      decisions: textList().describe('Key technical decisions made'),
      modifiedFiles: textList().describe('Files created or modified'),
      openIssues: textList().describe('Known bugs, blockers, or unresolved issues'),
      nextFocus: z.string().optional().describe('What the next AI should focus on immediately'),
    },
    (args, projectDir) => hubStore.saveCheckpoint({ ...args, projectDir }),
  );

  hubTool(
    'get_handoff_context',
    'Fetch ONE compact structured context payload ({ project, brief, latestCheckpoint, activeTasks, sharedNotes }) so the receiving AI understands the handoff state of this project in a single call with no verbose history. latestCheckpoint is null when this project has none.',
    {},
    (_args, projectDir) => {
      const view = hubStore.getSnapshot({ projectDir });
      const activeTasks = view.tasks
        .filter((t) => t.status === 'pending' || t.status === 'in_progress')
        .sort(compareActiveTasks)
        .map(({ id, title, fromAi, toAi, status, priority, summaryDone, filesChanged, nextSteps, openQuestions, updatedAt }) => ({
          id, title, fromAi, toAi, status, priority, summaryDone, filesChanged, nextSteps, openQuestions, updatedAt,
        }));
      const sharedNotes = view.notes.map(({ key, content, author, updatedAt, shared }) => ({
        key, content, author, updatedAt, ...(shared ? { allProjects: true } : {}),
      }));
      const unassigned = Object.values(view.unassigned).reduce((a, b) => a + b, 0);
      return {
        project: projectDir,
        brief: view.brief,
        latestCheckpoint: view.latestCheckpoint,
        activeTasks,
        sharedNotes,
        ...(unassigned > 0
          ? { notice: `${unassigned} older record(s) are not assigned to any project and are left out. The user can assign them in AI Handoff MCP.` }
          : {}),
      };
    },
  );
}
