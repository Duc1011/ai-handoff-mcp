import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { McpServer } from '@modelcontextprotocol/sdk/server/mcp.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { StreamableHTTPServerTransport } from '@modelcontextprotocol/sdk/server/streamableHttp.js';
import { createAuditLogger } from './audit.mjs';
import { assertUsableProject } from './config.mjs';
import { createDashboardAuth, handleDashboardRequest, isBearerValid } from './dashboard.mjs';
import { createHubStore } from './hub-store.mjs';
import { createRuntime } from './runtime.mjs';
import { registerFsTools } from './tools-fs.mjs';
import { registerHubTools } from './tools-hub.mjs';
import { registerShellTools } from './tools-shell.mjs';

const SERVER_NAME = 'ai-handoff-mcp';
const SERVER_VERSION = JSON.parse(fs.readFileSync(new URL('../package.json', import.meta.url), 'utf8')).version;

function sendJson(res, statusCode, payload, extraHeaders = {}) {
  if (res.headersSent) return;
  const body = JSON.stringify(payload);
  res.writeHead(statusCode, {
    'Content-Type': 'application/json; charset=utf-8',
    'Cache-Control': 'no-store',
    ...extraHeaders,
  });
  res.end(body);
}

function setCorsHeaders(res) {
  res.setHeader('Access-Control-Allow-Origin', '*');
  res.setHeader('Access-Control-Allow-Methods', 'GET, POST, DELETE, OPTIONS');
  res.setHeader(
    'Access-Control-Allow-Headers',
    'Content-Type, Authorization, Accept, Mcp-Session-Id, Last-Event-ID, MCP-Protocol-Version'
  );
  res.setHeader('Access-Control-Expose-Headers', 'Mcp-Session-Id');
}

/** Tools that change nothing. */
const READS = new Set([
  'get_handoff_context', 'get_project_brief', 'get_my_tasks', 'list_handoff_history', 'read_shared_note', 'list_shared_notes',
  'list_directory', 'directory_tree', 'read_file', 'read_multiple_files', 'read_image', 'file_info', 'exists',
  'find_files', 'grep', 'diff_files', 'get_platform_info',
]);
/** Tools that add something or move a task on, and never replace or remove what is there. */
const ADDS = new Set([
  'handoff_task', 'claim_task', 'complete_task', 'add_task_note', 'save_checkpoint', 'append_to_file', 'create_directory',
]);

/**
 * What a tool does to the computer. AI apps go by this to decide when to ask the user, and Antigravity
 * CLI in Auto mode runs a tool without asking only if it says that it just reads.
 */
function toolHints(name) {
  const reads = READS.has(name);
  return {
    readOnlyHint: reads,
    destructiveHint: !reads && !ADDS.has(name),
    openWorldHint: name === 'run_command',
  };
}

/**
 * One MCP server with all tools. Every call first picks up changes to .env, so a long-running
 * stdio server follows project switches and permission changes made in the desktop app.
 */
export function createMcpServer({ runtime, audit, hubStore }) {
  const server = new McpServer({ name: SERVER_NAME, version: SERVER_VERSION });
  const tools = {
    tool: (name, description, schema, handler) =>
      server.registerTool(name, { description, inputSchema: schema, annotations: toolHints(name) }, async (args, extra) => {
        const problem = runtime.refresh();
        if (problem) {
          return { isError: true, content: [{ type: 'text', text: `[INVALID_CONFIG] ${problem}` }] };
        }
        return handler(args, extra);
      }),
  };
  const { config, sandbox } = runtime.live;
  registerHubTools(tools, { hubStore, audit, config });
  registerFsTools(tools, { sandbox, audit, config });
  registerShellTools(tools, { sandbox, audit, config });
  return server;
}

export async function startServer(argv = process.argv.slice(2)) {
  const runtime = createRuntime(argv);
  const { config } = runtime;
  assertUsableProject(config);
  const audit = createAuditLogger(config.dataDir, { detail: () => runtime.config.auditDetail });
  const hubStore = createHubStore(config.dataDir);
  const access = `project: ${config.activeProject || '(none)'} | folders: ${config.allowedRoots.length} | shell: ${config.shellEnabled ? 'on' : 'off'}`;

  if (config.transport === 'stdio') {
    const mcpServer = createMcpServer({ runtime, audit, hubStore });
    const transport = new StdioServerTransport();
    await mcpServer.connect(transport);
    console.error(`[${SERVER_NAME}] v${SERVER_VERSION} running on stdio | ${access}`);
    return { config, mcpServer, transport };
  }

  const dashboardAuth = createDashboardAuth();
  // Lets the desktop app tell its own server from anything else that answers on this port.
  const instanceId = process.env.AHM_INSTANCE_ID;

  const httpServer = http.createServer(async (req, res) => {
    try {
      const hostHeader = req.headers?.host || `${config.host}:${config.port}`;
      let reqUrl;
      try {
        reqUrl = new URL(req.url || '/', `http://${hostHeader}`);
      } catch {
        sendJson(res, 400, { error: 'Invalid Host header or request URL' });
        return;
      }
      const pathname = reqUrl.pathname;

      // Health check (public, no auth required)
      if (pathname === '/health' && (req.method === 'GET' || req.method === 'HEAD')) {
        if (req.method === 'HEAD') {
          res.writeHead(200, { 'Content-Type': 'application/json; charset=utf-8' });
          res.end();
          return;
        }
        sendJson(res, 200, {
          ok: true,
          name: SERVER_NAME,
          version: SERVER_VERSION,
          transport: 'http',
          ...(instanceId ? { instanceId, pid: process.pid } : {}),
        });
        return;
      }

      runtime.refresh();

      // Local-only dashboard with its own sign-in
      if (await handleDashboardRequest(req, res, { hubStore, audit, config: runtime.config, auth: dashboardAuth })) {
        return;
      }

      // MCP Streamable HTTP endpoints
      const isMcpPath = pathname === '/mcp' || pathname === '/mcp/' || pathname === '/';
      if (!isMcpPath) {
        sendJson(res, 404, { error: 'Not found' });
        return;
      }

      setCorsHeaders(res);

      if (req.method === 'OPTIONS') {
        res.writeHead(204);
        res.end();
        return;
      }

      if (!isBearerValid(req, runtime.config.apiKey)) {
        sendJson(
          res,
          401,
          {
            jsonrpc: '2.0',
            error: { code: -32001, message: 'Unauthorized: Invalid or missing Bearer API key.' },
            id: null,
          },
          { 'WWW-Authenticate': 'Bearer realm="ai-handoff-mcp"' }
        );
        return;
      }

      if (req.method !== 'POST') {
        sendJson(
          res,
          405,
          {
            jsonrpc: '2.0',
            error: { code: -32000, message: 'Method not allowed in stateless Streamable HTTP mode. Use POST.' },
            id: null,
          },
          { Allow: 'POST, OPTIONS' }
        );
        return;
      }

      const mcpServer = createMcpServer({ runtime, audit, hubStore });
      const transport = new StreamableHTTPServerTransport({
        sessionIdGenerator: undefined,
        enableJsonResponse: true,
      });

      let cleanedUp = false;
      const cleanup = () => {
        if (cleanedUp) return;
        cleanedUp = true;
        transport.close().catch(() => {});
        mcpServer.close().catch(() => {});
      };
      res.on('close', cleanup);

      await mcpServer.connect(transport);
      await transport.handleRequest(req, res);
    } catch (err) {
      console.error(`[${SERVER_NAME}] HTTP request error:`, err);
      if (!res.headersSent) {
        sendJson(res, 500, {
          jsonrpc: '2.0',
          error: { code: -32603, message: 'Internal server error' },
          id: null,
        });
      } else if (!res.writableEnded) {
        res.end();
      }
    }
  });

  await new Promise((resolve, reject) => {
    httpServer.once('error', reject);
    httpServer.listen(config.port, config.host, () => {
      httpServer.removeListener('error', reject);
      resolve();
    });
  });

  console.error(
    `[${SERVER_NAME}] v${SERVER_VERSION} listening on http://${config.host}:${config.port} (mcp: /mcp, /, dashboard: /dashboard, health: /health)`
  );
  console.error(`[${SERVER_NAME}] auth: bearer key | ${access}`);

  const shutdown = () => {
    httpServer.close(() => {
      process.exit(0);
    });
    setTimeout(() => process.exit(0), 2000).unref?.();
  };
  process.once('SIGINT', shutdown);
  process.once('SIGTERM', shutdown);

  return { config, httpServer };
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  startServer().catch((err) => {
    console.error(`[${SERVER_NAME}] Cannot start:`, err?.code === 'INVALID_CONFIG' ? err.message : err);
    process.exit(1);
  });
}
