import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT_DIR = path.resolve(__dirname, '..');

const EXPECTED_HUB_TOOLS = [
  'set_project_brief',
  'get_project_brief',
  'handoff_task',
  'get_my_tasks',
  'claim_task',
  'complete_task',
  'add_task_note',
  'list_handoff_history',
  'save_shared_note',
  'read_shared_note',
  'list_shared_notes',
  'save_checkpoint',
  'get_handoff_context',
];

const EXPECTED_FS_TOOLS = [
  'list_directory',
  'create_directory',
  'directory_tree',
  'read_file',
  'read_multiple_files',
  'read_image',
  'write_file',
  'append_to_file',
  'patch_file',
  'file_info',
  'exists',
  'copy',
  'move',
  'delete',
  'find_files',
  'grep',
  'diff_files',
];

const EXPECTED_SHELL_TOOLS = ['run_command', 'get_platform_info'];

// Valid 1x1 transparent PNG
const MINIMAL_PNG_BASE64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';

const results = { passed: 0, failed: 0, skipped: 0, failures: [] };

async function runTest(name, fn) {
  try {
    await fn();
    results.passed += 1;
    console.log(`  PASS  ${name}`);
  } catch (err) {
    results.failed += 1;
    results.failures.push({ name, err });
    console.error(`  FAIL  ${name}`);
    console.error(`        ${err?.stack || err?.message || String(err)}`);
  }
}

function skipTest(name, reason) {
  results.skipped += 1;
  console.log(`  SKIP  ${name} (${reason})`);
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      const port = typeof addr === 'object' && addr ? addr.port : 0;
      srv.close((err) => (err ? reject(err) : resolve(port)));
    });
  });
}

function cleanParentEnv(extra = {}) {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key === 'PORT' || key.startsWith('MCP_')) {
      delete env[key];
    }
  }
  return { ...env, ...extra };
}

function withIsolatedEnv(fn) {
  const saved = {};
  for (const key of Object.keys(process.env)) {
    if (key === 'PORT' || key.startsWith('MCP_')) {
      saved[key] = process.env[key];
      delete process.env[key];
    }
  }
  return Promise.resolve()
    .then(fn)
    .finally(() => {
      for (const key of Object.keys(process.env)) {
        if (key === 'PORT' || key.startsWith('MCP_')) {
          delete process.env[key];
        }
      }
      for (const [k, v] of Object.entries(saved)) {
        process.env[k] = v;
      }
    });
}

function writeEnvFile(filePath, entries) {
  const lines = Object.entries(entries).map(([k, v]) => `${k}="${String(v)}"`);
  fs.writeFileSync(filePath, `${lines.join('\n')}\n`, 'utf-8');
}

function httpRequest({ host = '127.0.0.1', port, method = 'GET', reqPath = '/', headers = {}, body = null, timeoutMs = 10000 }) {
  return new Promise((resolve, reject) => {
    const reqHeaders = { ...headers };
    let payload = null;
    if (body !== null && body !== undefined) {
      payload = typeof body === 'string' || Buffer.isBuffer(body) ? body : JSON.stringify(body);
      if (!reqHeaders['Content-Type']) reqHeaders['Content-Type'] = 'application/json';
      reqHeaders['Content-Length'] = Buffer.byteLength(payload);
    }

    const req = http.request({ host, port, method, path: reqPath, headers: reqHeaders, timeout: timeoutMs }, (res) => {
      const chunks = [];
      res.on('data', (chunk) => chunks.push(chunk));
      res.on('end', () => {
        const raw = Buffer.concat(chunks).toString('utf-8');
        resolve({ status: res.statusCode || 0, headers: res.headers, body: raw });
      });
    });

    req.on('timeout', () => {
      req.destroy(new Error(`HTTP request timed out after ${timeoutMs}ms: ${method} ${reqPath}`));
    });
    req.on('error', reject);
    if (payload !== null) req.write(payload);
    req.end();
  });
}

function parseMcpBody(raw, contentType = '') {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (contentType.includes('text/event-stream') || /^event:|^data:/m.test(trimmed)) {
    const messages = [];
    const blocks = trimmed.split(/\r?\n\r?\n/);
    for (const block of blocks) {
      const dataLines = block
        .split(/\r?\n/)
        .filter((line) => line.startsWith('data:'))
        .map((line) => line.slice(5).trimStart());
      if (dataLines.length > 0) {
        const joined = dataLines.join('\n').trim();
        if (joined && joined !== '[DONE]') {
          messages.push(JSON.parse(joined));
        }
      }
    }
    assert.ok(messages.length > 0, `Expected SSE data message, got:\n${raw.slice(0, 500)}`);
    return messages[messages.length - 1];
  }
  return JSON.parse(trimmed);
}

let rpcSeq = 1;
async function mcpCall({ port, reqPath = '/mcp', authHeader, sessionId, method, params }) {
  const id = rpcSeq++;
  const headers = {
    Accept: 'application/json, text/event-stream',
    'Content-Type': 'application/json',
  };
  if (authHeader) headers.Authorization = authHeader;
  if (sessionId) headers['mcp-session-id'] = sessionId;

  const res = await httpRequest({
    port,
    method: 'POST',
    reqPath,
    headers,
    body: { jsonrpc: '2.0', id, method, params },
    timeoutMs: 25000,
  });

  const parsed = res.status >= 200 && res.status < 300 ? parseMcpBody(res.body, String(res.headers['content-type'] || '')) : null;
  return {
    status: res.status,
    headers: res.headers,
    raw: res.body,
    json: parsed,
    sessionId: res.headers['mcp-session-id'] || sessionId || null,
  };
}

async function callTool(ctx, name, args = {}) {
  const res = await mcpCall({
    ...ctx,
    method: 'tools/call',
    params: { name, arguments: args },
  });
  assert.equal(res.status, 200, `tools/call ${name} returned HTTP ${res.status}: ${res.raw}`);
  assert.ok(res.json && !res.json.error, `tools/call ${name} JSON-RPC error: ${JSON.stringify(res.json?.error || res.raw)}`);
  return res.json.result;
}

function extractText(toolResult) {
  const blocks = toolResult?.content || [];
  return blocks
    .filter((b) => b && b.type === 'text')
    .map((b) => b.text)
    .join('\n');
}

function extractJson(toolResult, label = 'tool result') {
  const text = extractText(toolResult);
  try {
    return JSON.parse(text);
  } catch (err) {
    throw new Error(`Expected JSON text in ${label}, got: ${text.slice(0, 500)} (${err.message})`);
  }
}

async function waitForHealth(port, child, getLogs, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  let lastErr = null;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(`Server exited early with code ${child.exitCode}.\nLogs:\n${getLogs()}`);
    }
    try {
      const res = await httpRequest({ port, reqPath: '/health', timeoutMs: 2000 });
      if (res.status === 200) return res;
      lastErr = new Error(`Health returned ${res.status}: ${res.body}`);
    } catch (err) {
      lastErr = err;
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Server did not become healthy on port ${port} within ${timeoutMs}ms. Last error: ${lastErr?.message}\nLogs:\n${getLogs()}`);
}

function killTree(child) {
  if (!child || child.exitCode !== null || child.killed) return Promise.resolve();
  return new Promise((resolve) => {
    const onExit = () => resolve();
    child.once('exit', onExit);
    try {
      if (process.platform === 'win32' && child.pid) {
        spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
      } else {
        child.kill('SIGTERM');
      }
    } catch {
      try {
        child.kill();
      } catch {
        // ignore
      }
    }
    setTimeout(() => {
      try {
        child.kill('SIGKILL');
      } catch {
        // ignore
      }
      resolve();
    }, 3000).unref();
  });
}

function startServerProcess({ envFile, extraArgs = [], extraEnv = {} }) {
  const serverPath = path.join(ROOT_DIR, 'src', 'server.mjs');
  const args = [serverPath, '--transport', 'http', '--env-file', envFile, ...extraArgs];
  const child = spawn(process.execPath, args, {
    cwd: ROOT_DIR,
    env: cleanParentEnv(extraEnv),
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', (d) => {
    stdout += d.toString('utf-8');
  });
  child.stderr.on('data', (d) => {
    stderr += d.toString('utf-8');
  });
  const getLogs = () => `--- STDOUT ---\n${stdout}\n--- STDERR ---\n${stderr}`;
  return { child, getLogs };
}

function importModule(relPath) {
  return import(pathToFileURL(path.join(ROOT_DIR, relPath)).href);
}

async function main() {
  const tmpBase = fs.mkdtempSync(path.join(os.tmpdir(), 'ai-handoff-mcp-verify-'));
  const tmpRoot = path.join(tmpBase, 'workspace');
  const tmpSibling = path.join(tmpBase, 'workspace-sibling');
  const tmpOutside = path.join(tmpBase, 'outside');
  const tmpData = path.join(tmpBase, 'data');
  const tmpAuditData = path.join(tmpBase, 'audit-data');
  const tmpHubData = path.join(tmpBase, 'hub-data');
  const tmpEnv = path.join(tmpBase, '.env');
  const tmpEnvInsideRoot = path.join(tmpRoot, '.env');
  const tmpDeniedInsideRoot = path.join(tmpRoot, 'secrets');
  const tmpDeniedFile = path.join(tmpDeniedInsideRoot, 'token.txt');
  const tmpSecretEnv = path.join(tmpBase, 'server.env');
  const tmpSecretEnvDisabled = path.join(tmpBase, 'server-disabled.env');

  const apiKey = 'verify-bearer-key-1234567890abcdef';
  const dummySecretEnvName = 'VERIFY_SUPER_SECRET_SENTINEL';
  const dummySecretEnvVal = 'SENTINEL_NEVER_LEAK_987654';

  fs.mkdirSync(tmpRoot, { recursive: true });
  fs.mkdirSync(tmpSibling, { recursive: true });
  fs.mkdirSync(tmpOutside, { recursive: true });
  fs.mkdirSync(tmpData, { recursive: true });
  fs.mkdirSync(tmpDeniedInsideRoot, { recursive: true });

  fs.writeFileSync(path.join(tmpRoot, 'hello.txt'), 'hello inside root\n', 'utf-8');
  fs.writeFileSync(path.join(tmpSibling, 'secret.txt'), 'prefix collision secret\n', 'utf-8');
  fs.writeFileSync(path.join(tmpOutside, 'outside.txt'), 'outside secret\n', 'utf-8');
  fs.writeFileSync(tmpEnvInsideRoot, 'TOP_SECRET=1\n', 'utf-8');
  fs.writeFileSync(tmpDeniedFile, 'denied secret token\n', 'utf-8');

  const runningChildren = [];

  try {
    console.log(`\nRunning ai-handoff-mcp verification suite`);
    console.log(`Repo: ${ROOT_DIR}`);
    console.log(`Temp: ${tmpBase}\n`);

    // -----------------------------------------------------------------------
    // 1. Config tests
    // -----------------------------------------------------------------------
    console.log('[1/8] Config (src/config.mjs)');
    const { loadConfig } = await importModule('src/config.mjs');

    await runTest('loadConfig returns expected local-only defaults without tunnel/url-key fields', async () => {
      await withIsolatedEnv(() => {
        const missingEnv = path.join(tmpBase, 'does-not-exist.env');
        const cfg = loadConfig(['--env-file', missingEnv]);
        assert.equal(cfg.transport, 'http');
        assert.equal(cfg.port, 8123);
        assert.equal(cfg.host, '127.0.0.1');
        assert.equal(cfg.shellEnabled, true);
        assert.equal(cfg.commandTimeout, 30000);
        assert.equal(cfg.maxOutput, 1048576);
        assert.equal(cfg.activeProject, '');
        assert.equal('tunnelEnabled' in cfg, false);
        assert.equal('tunnelToken' in cfg, false);
        assert.equal('publicUrl' in cfg, false);
        assert.equal('urlApiKey' in cfg, false);
        assert.ok(Array.isArray(cfg.allowedRoots) && cfg.allowedRoots.length >= 1);
        assert.ok(Array.isArray(cfg.deniedPaths) && cfg.deniedPaths.length >= 1);
        assert.equal(path.resolve(cfg.rootDir), path.resolve(ROOT_DIR));
        assert.equal(path.resolve(cfg.envFile), path.resolve(missingEnv));
      });
    });

    await runTest('loadConfig loads --env-file and preserves Windows backslashes', async () => {
      await withIsolatedEnv(() => {
        const winRoot1 = 'C:\\Users\\TestUser\\Projects';
        const winRoot2 = 'D:\\Dev\\MyApp';
        const winDeny = 'C:\\Users\\TestUser\\.ssh';
        writeEnvFile(tmpEnv, {
          MCP_PORT: '9234',
          MCP_HOST: '127.0.0.1',
          MCP_API_KEY: 'abc-api-key',
          MCP_ALLOWED_ROOTS: `${winRoot1};${winRoot2}`,
          MCP_DENY_PATHS: winDeny,
          MCP_ENABLE_SHELL: 'false',
          MCP_ACTIVE_PROJECT: winRoot1,
        });

        const cfg = loadConfig(['--env-file', tmpEnv]);
        assert.equal(cfg.port, 9234);
        assert.equal(cfg.apiKey, 'abc-api-key');
        assert.equal(cfg.shellEnabled, false);
        assert.equal(cfg.activeProject, winRoot1);
        assert.ok(cfg.allowedRoots.some((r) => r.includes('TestUser') && r.includes('Projects')), `Got allowedRoots: ${JSON.stringify(cfg.allowedRoots)}`);
        assert.ok(cfg.allowedRoots.some((r) => r.includes('Dev') && r.includes('MyApp')), `Got allowedRoots: ${JSON.stringify(cfg.allowedRoots)}`);
        assert.ok(cfg.deniedPaths.some((d) => d.includes('TestUser') && d.includes('.ssh')), `Got deniedPaths: ${JSON.stringify(cfg.deniedPaths)}`);
        // Ensure backslashes were not turned into escaped characters
        assert.ok(
          cfg.allowedRoots.every((r) => !/[\t\r\n\b\f]/.test(r)),
          `Unexpected control character in allowedRoots: ${JSON.stringify(cfg.allowedRoots)}`
        );
      });
    });

    await runTest('CLI flags override .env values', async () => {
      await withIsolatedEnv(() => {
        const cfgOverride = loadConfig([
          '--env-file', tmpEnv,
          '--port', '9999',
          '--enable-shell',
          '--stdio',
        ]);
        assert.equal(cfgOverride.port, 9999);
        assert.equal(cfgOverride.shellEnabled, true);
        assert.equal(cfgOverride.transport, 'stdio');

        const cfgOverrideDisable = loadConfig([
          '--env-file', path.join(tmpBase, 'does-not-exist.env'),
          '--disable-shell',
          '--no-auth',
        ]);
        assert.equal(cfgOverrideDisable.shellEnabled, false);
        assert.equal(cfgOverrideDisable.noAuth, true);
        assert.equal(cfgOverrideDisable.apiKey, '');
      });
    });

    // -----------------------------------------------------------------------
    // 2. Sandbox tests
    // -----------------------------------------------------------------------
    console.log('\n[2/8] Sandbox (src/sandbox.mjs)');
    const { createSandbox } = await importModule('src/sandbox.mjs');
    const sandbox = createSandbox({
      allowedRoots: [tmpRoot],
      deniedPaths: [tmpDeniedInsideRoot],
      envFile: tmpEnvInsideRoot,
    });

    await runTest('allows existing and non-existing paths inside allowedRoots', () => {
      const existing = sandbox.assertAllowedPath(path.join(tmpRoot, 'hello.txt'), { mustExist: true });
      assert.ok(existing.toLowerCase().endsWith('hello.txt'));

      const futureFile = sandbox.assertAllowedPath(path.join(tmpRoot, 'new-dir', 'sub', 'newfile.txt'));
      assert.ok(futureFile.toLowerCase().endsWith('newfile.txt'));
    });

    await runTest('rejects paths outside allowedRoots with PATH_OUTSIDE_ROOTS', () => {
      assert.throws(
        () => sandbox.assertAllowedPath(path.join(tmpOutside, 'outside.txt')),
        (err) => err && err.code === 'PATH_OUTSIDE_ROOTS'
      );
    });

    await runTest('rejects prefix-collision sibling directory bypass', () => {
      assert.throws(
        () => sandbox.assertAllowedPath(path.join(tmpSibling, 'secret.txt')),
        (err) => err && err.code === 'PATH_OUTSIDE_ROOTS'
      );
    });

    await runTest('always rejects config.envFile and deniedPaths with PATH_DENIED', () => {
      assert.throws(
        () => sandbox.assertAllowedPath(tmpEnvInsideRoot),
        (err) => err && err.code === 'PATH_DENIED'
      );
      assert.throws(
        () => sandbox.assertAllowedPath(tmpDeniedFile),
        (err) => err && err.code === 'PATH_DENIED'
      );
      // Also verify envFile is denied even when omitted from deniedPaths
      const sbNoDeny = createSandbox({
        allowedRoots: [tmpRoot],
        deniedPaths: [],
        envFile: tmpEnvInsideRoot,
      });
      assert.throws(
        () => sbNoDeny.assertAllowedPath(tmpEnvInsideRoot),
        (err) => err && err.code === 'PATH_DENIED'
      );
    });

    await runTest('checks sandbox before mustExist ENOENT', () => {
      assert.throws(
        () => sandbox.assertAllowedPath(path.join(tmpRoot, 'missing-inside.txt'), { mustExist: true }),
        (err) => err && err.code === 'ENOENT'
      );
      assert.throws(
        () => sandbox.assertAllowedPath(path.join(tmpOutside, 'missing-outside.txt'), { mustExist: true }),
        (err) => err && err.code === 'PATH_OUTSIDE_ROOTS'
      );
    });

    await runTest('rejects directory symlink/junction escape outside root', () => {
      const linkPath = path.join(tmpRoot, 'escape-link');
      const linkType = process.platform === 'win32' ? 'junction' : 'dir';
      try {
        fs.symlinkSync(tmpOutside, linkPath, linkType);
      } catch (err) {
        if (err && (err.code === 'EPERM' || err.code === 'ENOTSUP')) {
          skipTest('directory symlink/junction escape', `OS denied symlink creation: ${err.code}`);
          return;
        }
        throw err;
      }
      assert.throws(
        () => sandbox.assertAllowedPath(path.join(linkPath, 'outside.txt')),
        (err) => err && (err.code === 'PATH_OUTSIDE_ROOTS' || err.code === 'PATH_DENIED')
      );
      assert.throws(
        () => sandbox.assertAllowedPath(path.join(linkPath, 'new-escape.txt')),
        (err) => err && (err.code === 'PATH_OUTSIDE_ROOTS' || err.code === 'PATH_DENIED')
      );
    });

    await runTest('rejects file symlink pointing to denied env file (if OS allows)', () => {
      const linkFile = path.join(tmpRoot, 'env-link.txt');
      try {
        fs.symlinkSync(tmpEnvInsideRoot, linkFile, 'file');
      } catch (err) {
        if (err && (err.code === 'EPERM' || err.code === 'ENOTSUP')) {
          skipTest('file symlink to denied .env', `OS denied file symlink without privilege: ${err.code}`);
          return;
        }
        throw err;
      }
      assert.throws(
        () => sandbox.assertAllowedPath(linkFile),
        (err) => err && err.code === 'PATH_DENIED'
      );
    });

    // -----------------------------------------------------------------------
    // 3. Audit tests
    // -----------------------------------------------------------------------
    console.log('\n[3/8] Audit (src/audit.mjs)');
    const { createAuditLogger } = await importModule('src/audit.mjs');

    await runTest('logs events to audit.jsonl and readRecent returns them', () => {
      const audit = createAuditLogger(tmpAuditData);
      assert.deepEqual(audit.readRecent(), []);

      audit.logEvent({ tool: 'tool_a', args: { x: 1 }, ok: true, durationMs: 12, error: null, client: 'test' });
      audit.logEvent({ tool: 'tool_b', args: { y: 2 }, ok: false, durationMs: 25, error: 'boom', client: 'test' });
      audit.logEvent({ tool: 'tool_c', args: { z: 3 }, ok: true, durationMs: 5, error: null, client: 'test' });

      const auditFile = path.join(tmpAuditData, 'audit.jsonl');
      assert.ok(fs.existsSync(auditFile), 'audit.jsonl should exist');
      const lines = fs.readFileSync(auditFile, 'utf-8').trim().split(/\r?\n/);
      assert.equal(lines.length, 3);
      for (const line of lines) {
        const parsed = JSON.parse(line);
        assert.ok(parsed.ts);
        assert.ok(parsed.tool);
        assert.equal(typeof parsed.ok, 'boolean');
      }

      const recent = audit.readRecent(2);
      assert.equal(recent.length, 2);
      const names = recent.map((e) => e.tool);
      assert.ok(names.includes('tool_b') && names.includes('tool_c'), `Expected latest 2 events, got: ${JSON.stringify(names)}`);
    });

    // -----------------------------------------------------------------------
    // 4. Hub Store tests
    // -----------------------------------------------------------------------
    console.log('\n[4/8] Hub Store (src/hub-store.mjs)');
    const { createHubStore } = await importModule('src/hub-store.mjs');

    await runTest('full 3-AI handoff chain, notes, hub.json, and HANDOFF.md', () => {
      const store = createHubStore(tmpHubData);
      store.setBrief({
        title: 'Demo 3-AI Project',
        goal: 'Verify seamless handoff between Claude, ChatGPT, and Gemini',
        rules: 'Keep changes minimal and tested',
        updatedBy: 'claude',
      });
      const brief = store.getBrief();
      assert.equal(brief.title, 'Demo 3-AI Project');

      const t1 = store.createTask({
        title: 'Implement auth middleware',
        fromAi: 'claude',
        toAi: 'chatgpt',
        summaryDone: 'Designed architecture',
        filesChanged: ['src/arch.md'],
        nextSteps: 'Code middleware and add unit test',
        openQuestions: 'Check token TTL',
        priority: 'high',
      });
      assert.ok(t1 && t1.id !== undefined);
      assert.equal(t1.status, 'pending');
      assert.equal(t1.toAi, 'chatgpt');

      // getTask with numeric/string forms
      assert.equal(store.getTask(t1.id).title, 'Implement auth middleware');
      assert.equal(store.getTask(String(t1.id)).title, 'Implement auth middleware');
      assert.equal(store.getTask(`task-${t1.id}`).title, 'Implement auth middleware');

      const claimed = store.claimTask(t1.id, 'chatgpt');
      assert.equal(claimed.status, 'in_progress');

      const withNote = store.addTaskNote(t1.id, { author: 'chatgpt', note: 'Middleware 80% done' });
      assert.ok(Array.isArray(withNote.notes) && withNote.notes.length >= 1);

      const completed = store.completeTask(t1.id, {
        completedBy: 'chatgpt',
        resultSummary: 'Implemented timing-safe Bearer auth',
        filesChanged: ['src/auth.mjs'],
        nextHandoffTo: 'gemini',
      });
      const doneTask = completed.task || completed;
      const followUp = completed.followUpTask;
      assert.equal(doneTask.status, 'done');
      assert.ok(followUp, 'Expected auto-generated followUpTask for gemini');
      assert.equal(followUp.toAi, 'gemini');
      assert.equal(followUp.status, 'pending');
      assert.ok(followUp.filesChanged.includes('src/auth.mjs'));

      store.saveNote('api-contract', 'All endpoints return JSON', 'claude');
      const note = store.getNote('api-contract');
      assert.equal(note.content, 'All endpoints return JSON');
      assert.ok(store.listNotes().some((n) => n.key === 'api-contract'));

      const hubJsonPath = path.join(tmpHubData, 'hub.json');
      const handoffMdPath = path.join(tmpHubData, 'HANDOFF.md');
      assert.ok(fs.existsSync(hubJsonPath), 'hub.json must exist');
      assert.ok(fs.existsSync(handoffMdPath), 'HANDOFF.md must exist');

      const hubJson = JSON.parse(fs.readFileSync(hubJsonPath, 'utf-8'));
      assert.equal(hubJson.brief.title, 'Demo 3-AI Project');
      assert.ok(hubJson.tasks.length >= 2);

      const md = fs.readFileSync(handoffMdPath, 'utf-8');
      assert.ok(md.includes('Demo 3-AI Project'));
      assert.ok(md.includes('Implement auth middleware'));
      assert.ok(md.includes('gemini'));
      assert.ok(md.includes('api-contract'));

      const snap = store.getSnapshot();
      assert.ok(snap.stats && snap.stats.total >= 2);
      assert.ok(snap.stats.done >= 1);
      assert.ok(snap.stats.pending >= 1);
      assert.equal(snap.latestCheckpoint, null);
      assert.deepEqual(snap.checkpoints, []);
    });

    await runTest('saveCheckpoint, getLatestCheckpoint, trimming (>50), legacy hub.json compat, and HANDOFF.md top section', () => {
      const cpDataDir = path.join(tmpBase, 'hub-checkpoints');
      fs.mkdirSync(cpDataDir, { recursive: true });
      // Seed legacy hub.json without checkpoints field
      fs.writeFileSync(
        path.join(cpDataDir, 'hub.json'),
        JSON.stringify({
          brief: { title: 'Legacy Brief', goal: 'Back-compat', rules: '', updatedBy: 'claude', updatedAt: null },
          tasks: [],
          notes: {},
          nextTaskId: 1,
        }),
        'utf-8'
      );

      const store = createHubStore(cpDataDir);
      assert.equal(store.getLatestCheckpoint(), null);
      assert.deepEqual(store.getSnapshot().checkpoints, []);

      const cp1 = store.saveCheckpoint({
        ai: 'Claude',
        projectDir: 'C:\\Projects\\Alpha',
        summary: 'Implemented auth skeleton',
        decisions: 'Use timing-safe compare\nKeep state in hub.json',
        modifiedFiles: 'src/auth.mjs, src/hub-store.mjs',
        openIssues: ['Need edge-case test'],
        nextFocus: 'Finish integration tests',
      });
      assert.ok(cp1.id && typeof cp1.id === 'string');
      assert.equal(cp1.ai, 'claude');
      assert.equal(cp1.projectDir, 'C:\\Projects\\Alpha');
      assert.deepEqual(cp1.decisions, ['Use timing-safe compare', 'Keep state in hub.json']);
      assert.deepEqual(cp1.modifiedFiles, ['src/auth.mjs', 'src/hub-store.mjs']);
      assert.deepEqual(cp1.openIssues, ['Need edge-case test']);
      assert.equal(cp1.nextFocus, 'Finish integration tests');
      assert.ok(cp1.createdAt);

      const cp2 = store.saveCheckpoint({
        ai: 'chatgpt',
        projectDir: 'C:\\Projects\\Beta',
        summary: 'Styled main panel',
        decisions: ['No external CDNs'],
        modifiedFiles: ['ui/index.html'],
        openIssues: [],
        nextFocus: 'Wire refresh button',
      });

      // Exact case-insensitive projectDir match on Windows (normalized slashes)
      const alphaMatch = store.getLatestCheckpoint('c:/projects/alpha/');
      assert.equal(alphaMatch.id, cp1.id);
      assert.equal(alphaMatch.summary, 'Implemented auth skeleton');

      // Non-matching projectDir falls back to newest overall
      const fallbackMatch = store.getLatestCheckpoint('C:\\Projects\\DoesNotExist');
      assert.equal(fallbackMatch.id, cp2.id);

      // No projectDir returns newest overall
      assert.equal(store.getLatestCheckpoint().id, cp2.id);

      // HANDOFF.md puts Latest Checkpoint prominently before Project Brief
      const md = fs.readFileSync(path.join(cpDataDir, 'HANDOFF.md'), 'utf-8');
      const cpIdx = md.indexOf('## Latest Checkpoint');
      const briefIdx = md.indexOf('## Project Brief');
      assert.ok(cpIdx !== -1 && briefIdx !== -1 && cpIdx < briefIdx, 'Latest Checkpoint must appear before Project Brief in HANDOFF.md');
      assert.ok(md.includes('Styled main panel'));
      assert.ok(md.includes('No external CDNs'));
      assert.ok(md.includes('Wire refresh button'));

      // Verify snapshot has latestCheckpoint & newest-first checkpoints (max 20) and no token fields
      for (let i = 0; i < 55; i += 1) {
        store.saveCheckpoint({
          ai: 'gemini',
          projectDir: 'C:\\Projects\\Trim',
          summary: `Checkpoint #${i}`,
        });
      }
      const persisted = JSON.parse(fs.readFileSync(path.join(cpDataDir, 'hub.json'), 'utf-8'));
      assert.equal(persisted.checkpoints.length, 50, 'hub.json must retain latest 50 checkpoints');
      assert.equal(persisted.checkpoints[0].summary, 'Checkpoint #5');
      assert.equal(persisted.checkpoints[49].summary, 'Checkpoint #54');

      const snap = store.getSnapshot();
      assert.equal(snap.latestCheckpoint.summary, 'Checkpoint #54');
      assert.equal(snap.checkpoints.length, 20, 'getSnapshot() must expose up to 20 newest checkpoints');
      assert.equal(snap.checkpoints[0].summary, 'Checkpoint #54');
      assert.equal(snap.checkpoints[19].summary, 'Checkpoint #35');
      assert.ok(!/token/i.test(JSON.stringify(snap.latestCheckpoint)), 'checkpoint must not contain token estimation fields');
    });

    // -----------------------------------------------------------------------
    // 5. Real HTTP MCP Server E2E tests
    // -----------------------------------------------------------------------
    console.log('\n[5/8] HTTP MCP Server & Tools E2E');
    const port1 = await getFreePort();
    writeEnvFile(tmpSecretEnv, {
      MCP_TRANSPORT: 'http',
      PORT: port1,
      MCP_HOST: '127.0.0.1',
      MCP_API_KEY: apiKey,
      MCP_NO_AUTH: 'false',
      MCP_ALLOWED_ROOTS: tmpRoot,
      MCP_DENY_PATHS: tmpDeniedInsideRoot,
      MCP_DATA_DIR: tmpData,
      MCP_ENABLE_SHELL: 'true',
      MCP_COMMAND_TIMEOUT: '15000',
      MCP_MAX_OUTPUT: '1048576',
    });

    const srv1 = startServerProcess({
      envFile: tmpSecretEnv,
      extraEnv: { [dummySecretEnvName]: dummySecretEnvVal },
    });
    runningChildren.push(srv1.child);
    await waitForHealth(port1, srv1.child, srv1.getLogs);

    const bearerCtx = { port: port1, reqPath: '/mcp', authHeader: `Bearer ${apiKey}` };

    await runTest('GET /health returns 200 without auth', async () => {
      const res = await httpRequest({ port: port1, reqPath: '/health' });
      assert.equal(res.status, 200);
      const body = JSON.parse(res.body);
      assert.equal(body.ok, true);
    });

    await runTest('POST /mcp rejects missing, invalid Bearer, and any ?key= query param with 401', async () => {
      const initBody = { jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} };
      const headers = { Accept: 'application/json, text/event-stream' };

      const noAuth = await httpRequest({ port: port1, method: 'POST', reqPath: '/mcp', headers, body: initBody });
      assert.equal(noAuth.status, 401, `Expected 401 without auth, got ${noAuth.status}`);

      const badBearer = await httpRequest({
        port: port1,
        method: 'POST',
        reqPath: '/mcp',
        headers: { ...headers, Authorization: 'Bearer wrong-token' },
        body: initBody,
      });
      assert.equal(badBearer.status, 401, `Expected 401 with bad bearer, got ${badBearer.status}`);

      const queryKeyMatchingApiKey = await httpRequest({
        port: port1,
        method: 'POST',
        reqPath: `/mcp?key=${encodeURIComponent(apiKey)}`,
        headers,
        body: initBody,
      });
      assert.equal(queryKeyMatchingApiKey.status, 401, `Expected 401 with ?key=<apiKey>, got ${queryKeyMatchingApiKey.status}`);

      const badKey = await httpRequest({
        port: port1,
        method: 'POST',
        reqPath: '/mcp?key=any-url-key',
        headers,
        body: initBody,
      });
      assert.equal(badKey.status, 401, `Expected 401 with ?key=any-url-key, got ${badKey.status}`);

      const rootQueryKey = await httpRequest({
        port: port1,
        method: 'POST',
        reqPath: `/?key=${encodeURIComponent(apiKey)}`,
        headers,
        body: initBody,
      });
      assert.equal(rootQueryKey.status, 401, `Expected 401 on /?key=<apiKey>, got ${rootQueryKey.status}`);
    });

    await runTest('POST /mcp authenticates via Bearer only, registers exact 32 tools, omits get_env_var', async () => {
      const initRes = await mcpCall({
        ...bearerCtx,
        method: 'initialize',
        params: {
          protocolVersion: '2025-03-26',
          capabilities: {},
          clientInfo: { name: 'verify-suite', version: '1.0.0' },
        },
      });
      assert.equal(initRes.status, 200, `initialize failed: ${initRes.raw}`);
      assert.ok(initRes.json?.result?.serverInfo?.name, `Missing serverInfo in ${initRes.raw}`);

      const listBearer = await mcpCall({ ...bearerCtx, method: 'tools/list', params: {} });
      assert.equal(listBearer.status, 200, `tools/list Bearer failed: ${listBearer.raw}`);
      const toolNames = (listBearer.json?.result?.tools || []).map((t) => t.name);

      assert.ok(!toolNames.includes('get_env_var'), 'get_env_var MUST NOT be registered');
      assert.equal(EXPECTED_HUB_TOOLS.length, 13, 'Expected 13 hub tools');
      assert.equal(EXPECTED_FS_TOOLS.length, 17, 'Expected 17 fs tools');
      assert.equal(EXPECTED_SHELL_TOOLS.length, 2, 'Expected 2 shell tools');
      assert.equal(toolNames.length, 32, `Expected 32 total tools, got ${toolNames.length}: ${toolNames.join(', ')}`);
      for (const name of [...EXPECTED_HUB_TOOLS, ...EXPECTED_FS_TOOLS, ...EXPECTED_SHELL_TOOLS]) {
        assert.ok(toolNames.includes(name), `Missing expected tool: ${name}`);
      }
    });

    await runTest('Hub tools E2E over HTTP MCP (claude -> chatgpt -> gemini)', async () => {
      const briefRes = await callTool(bearerCtx, 'set_project_brief', {
        title: 'MCP E2E Brief Title',
        goal: 'Test full HTTP MCP hub lifecycle',
        rules: 'Zero leaks',
        updatedBy: 'claude',
      });
      assert.ok(!briefRes.isError, `set_project_brief failed: ${extractText(briefRes)}`);

      const createRes = await callTool(bearerCtx, 'handoff_task', {
        title: 'Build E2E endpoint',
        fromAi: 'claude',
        toAi: 'chatgpt',
        summaryDone: 'Spec finalized',
        filesChanged: ['spec.md'],
        nextSteps: 'Implement endpoint',
        priority: 'high',
      });
      assert.ok(!createRes.isError, `handoff_task failed: ${extractText(createRes)}`);
      const created = extractJson(createRes, 'handoff_task');
      const taskId = created.id ?? created.task?.id;
      assert.ok(taskId !== undefined && taskId !== null, `Missing task id in ${JSON.stringify(created)}`);

      const myTasksRes = await callTool(bearerCtx, 'get_my_tasks', { toAi: 'chatgpt' });
      assert.ok(!myTasksRes.isError);
      const myTasksText = extractText(myTasksRes);
      assert.ok(myTasksText.includes('Build E2E endpoint'));

      const claimRes = await callTool(bearerCtx, 'claim_task', { id: taskId, ai: 'chatgpt' });
      assert.ok(!claimRes.isError, `claim_task failed: ${extractText(claimRes)}`);

      const completeRes = await callTool(bearerCtx, 'complete_task', {
        id: taskId,
        completedBy: 'chatgpt',
        resultSummary: 'Endpoint built and passing',
        filesChanged: ['endpoint.mjs'],
        nextHandoffTo: 'gemini',
      });
      assert.ok(!completeRes.isError, `complete_task failed: ${extractText(completeRes)}`);

      const historyRes = await callTool(bearerCtx, 'list_handoff_history', {});
      assert.ok(!historyRes.isError);
      const historyText = extractText(historyRes);
      assert.ok(historyText.includes('gemini'), `Expected gemini follow-up in history: ${historyText}`);

      const saveNoteRes = await callTool(bearerCtx, 'save_shared_note', {
        key: 'e2e-note',
        content: 'Shared note value from E2E',
        author: 'chatgpt',
      });
      assert.ok(!saveNoteRes.isError);

      const readNoteRes = await callTool(bearerCtx, 'read_shared_note', { key: 'e2e-note' });
      assert.ok(!readNoteRes.isError);
      assert.ok(extractText(readNoteRes).includes('Shared note value from E2E'));

      const saveCpRes = await callTool(bearerCtx, 'save_checkpoint', {
        ai: 'chatgpt',
        projectDir: tmpRoot,
        summary: 'E2E checkpoint ready for handoff',
        decisions: ['Use compact MCP payload'],
        modifiedFiles: ['src/hub-store.mjs', 'src/tools-hub.mjs'],
        openIssues: ['Double check Windows path casing'],
        nextFocus: 'Verify UI renders checkpoint',
      });
      assert.ok(!saveCpRes.isError, `save_checkpoint failed: ${extractText(saveCpRes)}`);
      const savedCp = extractJson(saveCpRes, 'save_checkpoint');
      assert.equal(savedCp.ai, 'chatgpt');
      assert.equal(savedCp.summary, 'E2E checkpoint ready for handoff');

      const ctxRes = await callTool(bearerCtx, 'get_handoff_context', { projectDir: tmpRoot });
      assert.ok(!ctxRes.isError, `get_handoff_context failed: ${extractText(ctxRes)}`);
      const ctx = extractJson(ctxRes, 'get_handoff_context');
      assert.equal(ctx.brief?.title, 'MCP E2E Brief Title');
      assert.equal(ctx.latestCheckpoint?.id, savedCp.id);
      assert.equal(ctx.latestCheckpoint?.summary, 'E2E checkpoint ready for handoff');
      assert.ok(Array.isArray(ctx.activeTasks) && ctx.activeTasks.some((t) => t.toAi === 'gemini'));
      assert.ok(Array.isArray(ctx.sharedNotes) && ctx.sharedNotes.some((n) => n.key === 'e2e-note'));
      assert.ok(!/token/i.test(JSON.stringify(ctx)), 'get_handoff_context must not include token estimation fields');
    });

    await runTest('FS tools E2E over HTTP MCP (including read_image)', async () => {
      const f1 = path.join(tmpRoot, 'sub', 'sample.txt');
      const f2 = path.join(tmpRoot, 'sub', 'sample-copy.txt');
      const f3 = path.join(tmpRoot, 'sub', 'sample-moved.txt');
      const imgPath = path.join(tmpRoot, 'pixel.png');
      const expectedPng = Buffer.from(MINIMAL_PNG_BASE64, 'base64');
      fs.writeFileSync(imgPath, expectedPng);

      let res = await callTool(bearerCtx, 'write_file', { path: f1, content: 'line1\nneedle target\nline3\n' });
      assert.ok(!res.isError, `write_file failed: ${extractText(res)}`);

      res = await callTool(bearerCtx, 'read_file', { path: f1 });
      assert.ok(!res.isError);
      assert.ok(extractText(res).includes('needle target'));

      res = await callTool(bearerCtx, 'patch_file', { path: f1, target: 'needle target', replacement: 'patched target' });
      assert.ok(!res.isError, `patch_file failed: ${extractText(res)}`);

      res = await callTool(bearerCtx, 'append_to_file', { path: f1, content: 'line4\n' });
      assert.ok(!res.isError, `append_to_file failed: ${extractText(res)}`);

      res = await callTool(bearerCtx, 'read_file', { path: f1 });
      assert.ok(extractText(res).includes('patched target') && extractText(res).includes('line4'));

      res = await callTool(bearerCtx, 'list_directory', { path: path.join(tmpRoot, 'sub') });
      assert.ok(!res.isError && extractText(res).includes('sample.txt'));

      res = await callTool(bearerCtx, 'directory_tree', { path: tmpRoot, maxDepth: 3 });
      assert.ok(!res.isError && extractText(res).includes('sample.txt'));

      res = await callTool(bearerCtx, 'find_files', { path: tmpRoot, pattern: '*.txt' });
      assert.ok(!res.isError && extractText(res).includes('sample.txt'));

      res = await callTool(bearerCtx, 'grep', { path: tmpRoot, query: 'patched target' });
      assert.ok(!res.isError && extractText(res).includes('patched target'));

      res = await callTool(bearerCtx, 'copy', { source: f1, destination: f2, overwrite: true });
      assert.ok(!res.isError, `copy failed: ${extractText(res)}`);

      res = await callTool(bearerCtx, 'append_to_file', { path: f2, content: 'extra diff line\n' });
      assert.ok(!res.isError);

      res = await callTool(bearerCtx, 'diff_files', { pathA: f1, pathB: f2 });
      assert.ok(!res.isError && extractText(res).includes('extra diff line'));

      res = await callTool(bearerCtx, 'move', { source: f2, destination: f3, overwrite: true });
      assert.ok(!res.isError, `move failed: ${extractText(res)}`);

      res = await callTool(bearerCtx, 'file_info', { path: f3 });
      assert.ok(!res.isError && extractText(res).length > 0);

      res = await callTool(bearerCtx, 'exists', { path: f3 });
      assert.ok(!res.isError && /true/i.test(extractText(res)));

      res = await callTool(bearerCtx, 'delete', { path: f3 });
      assert.ok(!res.isError, `delete failed: ${extractText(res)}`);

      res = await callTool(bearerCtx, 'exists', { path: f3 });
      assert.ok(!res.isError && /false/i.test(extractText(res)));

      res = await callTool(bearerCtx, 'read_image', { path: imgPath });
      assert.ok(!res.isError, `read_image failed: ${extractText(res)}`);
      const imgBlock = (res.content || []).find((b) => b.type === 'image');
      assert.ok(imgBlock, `Expected image content block, got: ${JSON.stringify(res.content)}`);
      assert.equal(imgBlock.mimeType, 'image/png');
      assert.deepEqual(Buffer.from(imgBlock.data, 'base64'), expectedPng);
    });

    await runTest('Sandbox enforcement over MCP blocks .env, denied paths, and outside root', async () => {
      const readEnvRes = await callTool(bearerCtx, 'read_file', { path: tmpSecretEnv });
      assert.equal(readEnvRes.isError, true, 'Reading server .env should fail');

      const readInsideEnvRes = await callTool(bearerCtx, 'read_file', { path: tmpDeniedFile });
      assert.equal(readInsideEnvRes.isError, true, 'Reading denied file inside root should fail');

      const readOutsideRes = await callTool(bearerCtx, 'read_file', { path: path.join(tmpOutside, 'outside.txt') });
      assert.equal(readOutsideRes.isError, true, 'Reading outside root should fail');

      const writeOutsideRes = await callTool(bearerCtx, 'write_file', {
        path: path.join(tmpOutside, 'pwn.txt'),
        content: 'nope',
      });
      assert.equal(writeOutsideRes.isError, true, 'Writing outside root should fail');
    });

    await runTest('Shell enabled: run_command works in root, blocks outside cwd, get_platform_info leaks no secrets', async () => {
      const okRes = await callTool(bearerCtx, 'run_command', {
        command: `node -e "console.log('MCP_SHELL_OK')"`,
        cwd: tmpRoot,
      });
      assert.ok(!okRes.isError, `run_command failed: ${extractText(okRes)}`);
      assert.ok(extractText(okRes).includes('MCP_SHELL_OK'), `Unexpected output: ${extractText(okRes)}`);

      const badCwdRes = await callTool(bearerCtx, 'run_command', {
        command: 'echo should_fail',
        cwd: tmpOutside,
      });
      assert.equal(badCwdRes.isError, true, 'run_command with cwd outside root should fail');

      const infoRes = await callTool(bearerCtx, 'get_platform_info', {});
      assert.ok(!infoRes.isError, `get_platform_info failed: ${extractText(infoRes)}`);
      const infoText = extractText(infoRes);
      assert.ok(!infoText.includes(apiKey), 'get_platform_info leaked apiKey');
      assert.ok(!infoText.includes(dummySecretEnvVal), 'get_platform_info leaked process.env secret');
    });

    // -----------------------------------------------------------------------
    // 6. Shell disabled test
    // -----------------------------------------------------------------------
    console.log('\n[6/8] Shell Disabled Mode');
    const port2 = await getFreePort();
    writeEnvFile(tmpSecretEnvDisabled, {
      MCP_TRANSPORT: 'http',
      PORT: port2,
      MCP_HOST: '127.0.0.1',
      MCP_API_KEY: apiKey,
      MCP_NO_AUTH: 'false',
      MCP_ALLOWED_ROOTS: tmpRoot,
      MCP_DENY_PATHS: tmpDeniedInsideRoot,
      MCP_DATA_DIR: tmpData,
      MCP_ENABLE_SHELL: 'false',
    });

    const srv2 = startServerProcess({ envFile: tmpSecretEnvDisabled });
    runningChildren.push(srv2.child);
    await waitForHealth(port2, srv2.child, srv2.getLogs);

    await runTest('run_command returns isError mentioning disabled when MCP_ENABLE_SHELL=false', async () => {
      const res = await callTool(
        { port: port2, reqPath: '/mcp', authHeader: `Bearer ${apiKey}` },
        'run_command',
        { command: `node -e "console.log('SHOULD_NOT_RUN')"`, cwd: tmpRoot }
      );
      assert.equal(res.isError, true, 'Expected run_command to return isError: true');
      const txt = extractText(res);
      assert.match(txt, /disabled/i, `Expected disabled message, got: ${txt}`);
      assert.ok(!txt.includes('SHOULD_NOT_RUN'));
    });

    await killTree(srv2.child);

    // -----------------------------------------------------------------------
    // 7. Dashboard security & content
    // -----------------------------------------------------------------------
    console.log('\n[7/8] Dashboard Security & Content');

    await runTest('GET /dashboard returns 200 HTML with brief & task titles', async () => {
      const res = await httpRequest({ port: port1, reqPath: '/dashboard' });
      assert.equal(res.status, 200);
      assert.match(String(res.headers['content-type'] || ''), /text\/html/i);
      assert.ok(res.body.includes('<!DOCTYPE html') || res.body.includes('<html'));
      // Dashboard renders via /api/dashboard client-side JS or SSR
      assert.ok(
        res.body.includes('MCP E2E Brief Title') || res.body.includes('/api/dashboard'),
        'Expected dashboard HTML to include brief title or fetch /api/dashboard'
      );
    });

    await runTest('GET /api/dashboard returns tasks & audit without leaking secrets', async () => {
      const res = await httpRequest({ port: port1, reqPath: '/api/dashboard' });
      assert.equal(res.status, 200);
      assert.match(String(res.headers['content-type'] || ''), /application\/json/i);
      const data = JSON.parse(res.body);
      assert.equal(data.brief?.title, 'MCP E2E Brief Title');
      assert.ok(Array.isArray(data.tasks) && data.tasks.some((t) => t.title === 'Build E2E endpoint'));
      assert.ok(Array.isArray(data.audit) && data.audit.length > 0);
      assert.ok(!res.body.includes(apiKey), '/api/dashboard leaked apiKey value');
      assert.equal('apiKey' in data, false);
      if (data.meta) {
        assert.equal('apiKey' in data.meta, false);
      }
    });

    await runTest('Spoofed forwarding headers are rejected with 403 on /dashboard and /api/dashboard', async () => {
      const spoofHeaders = [
        { 'X-Forwarded-For': '1.2.3.4' },
        { 'CF-Connecting-IP': '1.2.3.4' },
        { 'X-Real-IP': '1.2.3.4' },
        { Forwarded: 'for=1.2.3.4' },
      ];
      for (const reqPath of ['/dashboard', '/api/dashboard']) {
        for (const hdr of spoofHeaders) {
          const res = await httpRequest({ port: port1, reqPath, headers: hdr });
          assert.equal(
            res.status,
            403,
            `Expected 403 for ${reqPath} with ${JSON.stringify(hdr)}, got ${res.status}`
          );
        }
      }
    });

    // -----------------------------------------------------------------------
    // 8. Launcher checks
    // -----------------------------------------------------------------------
    console.log('\n[8/8] Launcher Checks');

    await runTest('node src/launcher.mjs --help exits 0', () => {
      const res = spawnSync(process.execPath, [path.join(ROOT_DIR, 'src', 'launcher.mjs'), '--help'], {
        cwd: ROOT_DIR,
        encoding: 'utf-8',
        timeout: 10000,
      });
      assert.equal(res.status, 0, `launcher --help exited ${res.status}\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
    });

    await runTest('src/launcher.mjs has zero tunnel/url-key leftovers', () => {
      const launcherSrc = fs.readFileSync(path.join(ROOT_DIR, 'src', 'launcher.mjs'), 'utf-8');
      for (const forbidden of ['cloudflared', 'trycloudflare', 'MCP_TUNNEL', 'MCP_URL_API_KEY', '--local-only']) {
        assert.ok(!launcherSrc.includes(forbidden), `src/launcher.mjs must not contain "${forbidden}"`);
      }
    });

    await runTest('PowerShell AST parser reports 0 errors on start.ps1 and setup.ps1', () => {
      if (process.platform !== 'win32') {
        skipTest('PowerShell AST check', 'not on Windows');
        return;
      }
      for (const script of ['start.ps1', 'setup.ps1']) {
        const scriptPath = path.join(ROOT_DIR, script);
        assert.ok(fs.existsSync(scriptPath), `${script} does not exist`);
        const escaped = scriptPath.replace(/'/g, "''");
        const psCmd =
          `$errors = $null; $tokens = $null; ` +
          `[void][System.Management.Automation.Language.Parser]::ParseFile('${escaped}', [ref]$tokens, [ref]$errors); ` +
          `if ($errors -and $errors.Count -gt 0) { $errors | ForEach-Object { Write-Error $_.ToString() }; exit 1 } else { Write-Output 'OK' }`;
        const res = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', psCmd], {
          encoding: 'utf-8',
          timeout: 15000,
        });
        assert.equal(
          res.status,
          0,
          `PowerShell parse errors in ${script}:\n${res.stdout}\n${res.stderr}`
        );
      }
    });
  } finally {
    for (const child of runningChildren) {
      await killTree(child);
    }
    try {
      fs.rmSync(tmpBase, { recursive: true, force: true });
    } catch {
      // ignore Windows cleanup race if any
    }
  }

  console.log(`\nSummary: ${results.passed} passed, ${results.failed} failed, ${results.skipped} skipped`);
  if (results.failed > 0) {
    process.exitCode = 1;
  }
}

main().catch((err) => {
  console.error('FATAL:', err?.stack || err);
  process.exit(1);
});
