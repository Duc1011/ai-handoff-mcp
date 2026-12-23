import { z } from 'zod';

const PRIORITY_ENUM = z.enum(['low', 'normal', 'high', 'urgent']);
const TASK_ID_SCHEMA = z.union([z.number().int().positive(), z.string().min(1)]);

const PRIORITY_RANK = {
  urgent: 4,
  high: 3,
  normal: 2,
  low: 1,
};

function jsonText(payload) {
  return {
    content: [{ type: 'text', text: JSON.stringify(payload, null, 2) }],
  };
}

/**
 * Register all 13 AI Handoff Hub MCP tools on an McpServer instance.
 *
 * @param {import('@modelcontextprotocol/sdk/server/mcp.js').McpServer} server
 * @param {{ hubStore: ReturnType<import('./hub-store.mjs').createHubStore>, audit?: { logEvent: Function } }} deps
 */
export function registerHubTools(server, { hubStore, audit }) {
  function runWithAudit(toolName, args, fn) {
    const start = Date.now();
    try {
      const result = fn();
      audit?.logEvent?.({
        tool: toolName,
        args,
        ok: true,
        durationMs: Date.now() - start,
        error: null,
      });
      return jsonText(result);
    } catch (err) {
      const message = err?.message || String(err);
      audit?.logEvent?.({
        tool: toolName,
        args,
        ok: false,
        durationMs: Date.now() - start,
        error: message,
      });
      return {
        isError: true,
        content: [
          {
            type: 'text',
            text: JSON.stringify(
              { error: message, code: err?.code || 'HUB_ERROR' },
              null,
              2,
            ),
          },
        ],
      };
    }
  }

  server.tool(
    'set_project_brief',
    'Set or update the shared project brief (title, goal, rules) visible to all collaborating AIs (e.g. claude, chatgpt, gemini, or any custom AI).',
    {
      title: z.string().optional().describe('Short project title'),
      goal: z.string().optional().describe('Main project goal and current milestone'),
      rules: z.string().optional().describe('Shared conventions, constraints, and handoff rules'),
      updatedBy: z.string().optional().describe('AI name updating the brief (e.g. claude, chatgpt, gemini)'),
    },
    async (args) => runWithAudit('set_project_brief', args, () => hubStore.setBrief(args)),
  );

  server.tool(
    'get_project_brief',
    'Read the shared project brief so you have up-to-date project goals and rules before starting work.',
    {},
    async (args) => runWithAudit('get_project_brief', args, () => hubStore.getBrief()),
  );

  server.tool(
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
      priority: PRIORITY_ENUM.optional().describe('Task priority: low, normal, high, urgent (default: normal)'),
    },
    async (args) => runWithAudit('handoff_task', args, () => hubStore.createTask(args)),
  );

  server.tool(
    'get_my_tasks',
    'List tasks assigned to an AI. By default returns active tasks (pending and in_progress), sorted by priority.',
    {
      toAi: z.string().min(1).describe('AI name to fetch tasks for (e.g. claude, chatgpt, gemini)'),
      status: z
        .enum(['active', 'pending', 'in_progress', 'done', 'all'])
        .optional()
        .describe('Filter by status. Defaults to "active" (pending + in_progress).'),
    },
    async (args) =>
      runWithAudit('get_my_tasks', args, () => {
        const statusFilter = args.status || 'active';
        const tasks = hubStore.listTasks({ toAi: args.toAi, status: statusFilter });
        if (statusFilter === 'active' || statusFilter === 'pending' || statusFilter === 'in_progress') {
          tasks.sort((a, b) => {
            const pDiff = (PRIORITY_RANK[b.priority] || 0) - (PRIORITY_RANK[a.priority] || 0);
            if (pDiff !== 0) return pDiff;
            return a.id - b.id;
          });
        }
        return {
          toAi: args.toAi.trim().toLowerCase(),
          status: statusFilter,
          count: tasks.length,
          tasks,
        };
      }),
  );

  server.tool(
    'claim_task',
    'Mark a task as in_progress and assign it to the claiming AI.',
    {
      id: TASK_ID_SCHEMA.describe('Task ID (e.g. 1, "1", or "task-1")'),
      ai: z.string().min(1).describe('AI name claiming the task (e.g. claude, chatgpt, gemini)'),
    },
    async (args) => runWithAudit('claim_task', args, () => hubStore.claimTask(args.id, args.ai)),
  );

  server.tool(
    'complete_task',
    'Mark a task as done with result summary and changed files. Optionally pass nextHandoffTo to automatically chain a follow-up pending task to another AI.',
    {
      id: TASK_ID_SCHEMA.describe('Task ID (e.g. 1, "1", or "task-1")'),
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
            priority: PRIORITY_ENUM.optional(),
            summaryDone: z.string().optional(),
            filesChanged: z.array(z.string()).optional(),
          }),
        ])
        .optional()
        .describe('Optional AI name or handoff config object to auto-create the next pending task'),
    },
    async (args) =>
      runWithAudit('complete_task', args, () =>
        hubStore.completeTask(args.id, {
          completedBy: args.completedBy,
          resultSummary: args.resultSummary,
          filesChanged: args.filesChanged,
          nextHandoffTo: args.nextHandoffTo,
        }),
      ),
  );

  server.tool(
    'add_task_note',
    'Append a progress note, finding, or question to an existing task.',
    {
      id: TASK_ID_SCHEMA.describe('Task ID (e.g. 1, "1", or "task-1")'),
      author: z.string().min(1).describe('AI name adding the note'),
      note: z.string().min(1).describe('Note content'),
    },
    async (args) =>
      runWithAudit('add_task_note', args, () =>
        hubStore.addTaskNote(args.id, { author: args.author, note: args.note }),
      ),
  );

  server.tool(
    'list_handoff_history',
    'List handoff tasks and history with optional filters by AI, status, and limit.',
    {
      toAi: z.string().optional().describe('Filter by target AI name'),
      fromAi: z.string().optional().describe('Filter by sending AI name'),
      status: z
        .enum(['active', 'pending', 'in_progress', 'done', 'all'])
        .optional()
        .describe('Filter by task status'),
      limit: z.number().int().positive().max(500).optional().describe('Maximum number of tasks to return'),
    },
    async (args) =>
      runWithAudit('list_handoff_history', args, () => {
        const all = hubStore.listTasks({
          toAi: args.toAi,
          fromAi: args.fromAi,
          status: args.status,
        });
        const tasks = args.limit ? all.slice(0, args.limit) : all;
        return {
          total: all.length,
          count: tasks.length,
          tasks,
        };
      }),
  );

  server.tool(
    'save_shared_note',
    'Save or overwrite a shared note by key (e.g. architecture, api-contract, decisions) for all AIs to reference.',
    {
      key: z.string().min(1).describe('Unique note key'),
      content: z.string().describe('Note content (markdown or plain text)'),
      author: z.string().optional().describe('AI name saving the note'),
    },
    async (args) =>
      runWithAudit('save_shared_note', args, () =>
        hubStore.saveNote(args.key, args.content, args.author),
      ),
  );

  server.tool(
    'read_shared_note',
    'Read a shared note by its key.',
    {
      key: z.string().min(1).describe('Note key to read'),
    },
    async (args) =>
      runWithAudit('read_shared_note', args, () => {
        const note = hubStore.getNote(args.key);
        return note ? { found: true, note } : { found: false, key: args.key, note: null };
      }),
  );

  server.tool(
    'list_shared_notes',
    'List all shared notes stored in the handoff hub.',
    {},
    async (args) =>
      runWithAudit('list_shared_notes', args, () => {
        const notes = hubStore.listNotes();
        return { count: notes.length, notes };
      }),
  );

  server.tool(
    'save_checkpoint',
    'Save a compact handoff checkpoint from the current AI. Call this tool whenever the user says "Lưu checkpoint lại" (save checkpoint) or right before switching to another AI so the next AI immediately knows what was done, key decisions, modified files, open issues, and next focus.',
    {
      ai: z.string().min(1).describe('Current AI name saving the checkpoint (e.g. claude, chatgpt, gemini)'),
      projectDir: z.string().optional().describe('Active project directory path'),
      summary: z.string().min(1).describe('Concise summary of current state and progress'),
      decisions: z.union([z.array(z.string()), z.string()]).optional().describe('Key technical decisions made'),
      modifiedFiles: z.union([z.array(z.string()), z.string()]).optional().describe('Files created or modified'),
      openIssues: z.union([z.array(z.string()), z.string()]).optional().describe('Known bugs, blockers, or unresolved issues'),
      nextFocus: z.string().optional().describe('What the next AI should focus on immediately'),
    },
    async (args) => runWithAudit('save_checkpoint', args, () => hubStore.saveCheckpoint(args)),
  );

  server.tool(
    'get_handoff_context',
    'Fetch ONE compact structured context payload ({ brief, latestCheckpoint, activeTasks, sharedNotes }) so the receiving AI understands the full project handoff state in a single call with no verbose history.',
    {
      projectDir: z.string().optional().describe('Optional project directory to prefer matching checkpoint'),
    },
    async (args) =>
      runWithAudit('get_handoff_context', args, () => {
        const brief = hubStore.getBrief();
        const latestCheckpoint = hubStore.getLatestCheckpoint(args.projectDir);
        const activeTasks = hubStore
          .listTasks({ status: 'active' })
          .sort((a, b) => {
            const pDiff = (PRIORITY_RANK[b.priority] || 0) - (PRIORITY_RANK[a.priority] || 0);
            if (pDiff !== 0) return pDiff;
            return a.id - b.id;
          })
          .map((t) => ({
            id: t.id,
            title: t.title,
            fromAi: t.fromAi,
            toAi: t.toAi,
            status: t.status,
            priority: t.priority,
            summaryDone: t.summaryDone,
            filesChanged: t.filesChanged,
            nextSteps: t.nextSteps,
            openQuestions: t.openQuestions,
            updatedAt: t.updatedAt,
          }));
        const sharedNotes = hubStore.listNotes().map((n) => ({
          key: n.key,
          content: n.content,
          author: n.author,
          updatedAt: n.updatedAt,
        }));
        return {
          brief,
          latestCheckpoint,
          activeTasks,
          sharedNotes,
        };
      }),
  );
}
