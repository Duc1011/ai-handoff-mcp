import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { copyFolder } from './helpers/harness.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT_DIR = path.resolve(__dirname, '..');
const FIXTURES = path.join(__dirname, 'fixtures');
const IS_WIN = process.platform === 'win32';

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
  // `node` in a command means the Node.js that runs these tests.
  const pathKey = Object.keys(env).find((key) => key.toUpperCase() === 'PATH') ?? 'PATH';
  env[pathKey] = [path.dirname(process.execPath), env[pathKey]].filter(Boolean).join(path.delimiter);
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
    timeoutMs: 130000,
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

/** Run a few lines of module code in a separate process. */
async function runInProcess(code, ...args) {
  const child = spawn(process.execPath, ['--input-type=module', '-e', code, '--', ...args], {
    cwd: ROOT_DIR,
    env: cleanParentEnv(),
    stdio: ['ignore', 'ignore', 'inherit'],
  });
  const [exitCode] = await once(child, 'exit');
  return exitCode;
}

/** The short name Windows gives a file ("ENV~1" for ".env"), or '' on a drive without them. */
function shortName(file) {
  const [dir, name] = [path.dirname(file), path.basename(file)];
  const { stdout } = spawnSync('cmd.exe', ['/d', '/c', 'dir', '/x', '/a', dir], { encoding: 'latin1' });
  const line = stdout.split(/\r?\n/).find((l) => l.endsWith(` ${name}`)) ?? '';
  const alias = line.slice(0, -name.length).trim().split(/\s+/).pop();
  return alias.includes('~') ? alias : '';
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
  const tmpDeniedParent = path.join(tmpRoot, 'holds-private');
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
  fs.mkdirSync(path.join(tmpDeniedParent, 'private'), { recursive: true });
  fs.writeFileSync(path.join(tmpDeniedParent, 'private', 'x.txt'), 'private\n', 'utf-8');

  const runningChildren = [];

  try {
    console.log(`\nRunning ai-handoff-mcp verification suite`);
    console.log(`Repo: ${ROOT_DIR}`);
    console.log(`Temp: ${tmpBase}\n`);

    // -----------------------------------------------------------------------
    // 1. Config tests
    // -----------------------------------------------------------------------
    console.log('[1/9] Config (src/config.mjs)');
    const { assertUsableProject, joinPathList, loadConfig, splitPathList } = await importModule('src/config.mjs');
    const configFrom = (entries, ...args) => {
      writeEnvFile(tmpEnv, { MCP_API_KEY: 'abc-api-key', ...entries });
      return withIsolatedEnv(() => loadConfig(['--env-file', tmpEnv, ...args]));
    };

    await runTest('defaults: loopback only, shell off, and no folder until the user chooses one', async () => {
      const cfg = await configFrom({});
      assert.equal(cfg.transport, 'http');
      assert.equal(cfg.port, 8123);
      assert.equal(cfg.host, '127.0.0.1');
      assert.equal(cfg.shellEnabled, false);
      assert.equal(cfg.auditDetail, false);
      assert.equal(cfg.commandTimeout, 30000);
      assert.equal(cfg.maxOutput, 1048576);
      assert.equal(cfg.activeProject, '');
      assert.deepEqual(cfg.allowedRoots, [], 'the home folder must not be used as a fallback');
      assert.throws(() => assertUsableProject(cfg), /No project folder is set/);
      assert.deepEqual(cfg.deniedPaths, [path.resolve(tmpEnv)]);
      assert.equal(cfg.dataDir, path.join(path.resolve(ROOT_DIR), 'data'));
      for (const gone of ['tunnelEnabled', 'tunnelToken', 'publicUrl', 'urlApiKey', 'noAuth']) assert.equal(gone in cfg, false);
    });

    await runTest('an open project is the only folder, plus the ones granted on purpose', async () => {
      const [A, B, C] = ['a', 'b', 'c'].map((n) => path.join(tmpBase, n));
      const old = { MCP_ACTIVE_PROJECT: A, MCP_ALLOWED_ROOTS: `${A},${B}` };
      assert.deepEqual((await configFrom(old)).allowedRoots, [A], 'earlier projects in MCP_ALLOWED_ROOTS grant nothing');
      assert.deepEqual((await configFrom({ ...old, MCP_EXTRA_ROOTS: C })).allowedRoots, [A, C]);
      assert.deepEqual((await configFrom({ MCP_ALLOWED_ROOTS: `${A};${B}` })).allowedRoots, [A, B], 'set-ups without an open project');
      assert.throws(() => assertUsableProject({ activeProject: A, allowedRoots: [A] }), /does not exist/);
    });

    await runTest('.env values keep Windows backslashes and folder names with commas', async () => {
      const win = 'C:\\Users\\TestUser\\Projects';
      const cfg = await configFrom({ MCP_ACTIVE_PROJECT: win, MCP_DENY_PATHS: `${win}\\.ssh` });
      assert.ok(cfg.activeProject.endsWith(win), cfg.activeProject);
      assert.ok(cfg.deniedPaths.some((d) => d.endsWith(`${win}\\.ssh`)));
      if (IS_WIN) assert.deepEqual(cfg.allowedRoots, [win]);
      for (const list of [['/x/a', '/x/b'], ['/x/C,C++,C#'], ['/x/a;b', '/x/c'], []]) {
        assert.deepEqual(splitPathList(joinPathList(list)), list);
      }
    });

    await runTest('CLI flags override .env values', async () => {
      const cfg = await configFrom({ PORT: 9234, MCP_ENABLE_SHELL: 'false' }, '--port', '9999', '--enable-shell', '--stdio');
      assert.deepEqual([cfg.port, cfg.shellEnabled, cfg.transport], [9999, true, 'stdio']);
      assert.equal((await configFrom({ MCP_ENABLE_SHELL: 'true' }, '--disable-shell')).shellEnabled, false);
    });

    await runTest('HTTP refuses other hosts, missing sign-in and the sample key', async () => {
      const refused = (entries, ...args) =>
        assert.rejects(async () => configFrom(entries, ...args), (err) => err.code === 'INVALID_CONFIG', JSON.stringify([entries, args]));
      for (const host of ['0.0.0.0', '192.168.1.5', '::', 'example.com', '127.0.0.1.example.com']) await refused({ MCP_HOST: host });
      await refused({}, '--host', '0.0.0.0');
      await refused({}, '--no-auth');
      await refused({ MCP_NO_AUTH: 'true' });
      await refused({ MCP_API_KEY: '' });
      const sample = fs.readFileSync(path.join(ROOT_DIR, '.env.example'), 'utf8').match(/^MCP_API_KEY=(.+)$/m)[1].trim();
      await refused({ MCP_API_KEY: sample });
      for (const host of ['127.0.0.1', '127.0.0.2', '::1', 'localhost']) assert.equal((await configFrom({ MCP_HOST: host })).host, host);
      assert.equal((await configFrom({ MCP_API_KEY: '' }, '--stdio')).transport, 'stdio', 'stdio needs no key');
    });

    await runTest('a running server follows .env, and stops working when it becomes unusable', async () => {
      const { createRuntime } = await importModule('src/runtime.mjs');
      const project = path.join(tmpBase, 'runtime-project');
      fs.mkdirSync(project, { recursive: true });
      const base = { MCP_API_KEY: 'k', PORT: 9000, MCP_ACTIVE_PROJECT: project };
      writeEnvFile(tmpEnv, base);
      await withIsolatedEnv(() => {
        const runtime = createRuntime(['--env-file', tmpEnv]);
        assert.equal(runtime.refresh(), null);
        writeEnvFile(tmpEnv, { ...base, PORT: 9001, MCP_ACTIVE_PROJECT: tmpRoot, MCP_ENABLE_SHELL: 'true' });
        assert.equal(runtime.refresh(), null);
        assert.deepEqual([runtime.live.config.activeProject, runtime.live.config.shellEnabled], [tmpRoot, true]);
        assert.equal(runtime.config.port, 9000, 'the port stays what it was at start-up');
        assert.throws(() => runtime.live.sandbox.assertAllowedPath(path.join(project, 'x')), (err) => err.code === 'PATH_OUTSIDE_ROOTS');
        fs.rmSync(tmpEnv);
        assert.match(runtime.refresh(), /MCP_API_KEY/);
        writeEnvFile(tmpEnv, { MCP_API_KEY: 'k' });
        assert.match(runtime.refresh(), /No project folder/);
        writeEnvFile(tmpEnv, base);
        assert.equal(runtime.refresh(), null);
      });
    });

    // -----------------------------------------------------------------------
    // 2. Sandbox tests
    // -----------------------------------------------------------------------
    console.log('\n[2/9] Sandbox (src/sandbox.mjs)');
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

    if (IS_WIN) {
      await runTest('a blocked file stays blocked under its other Windows names', () => {
        const root = path.join(tmpBase, 'windows-names');
        for (const rel of ['.env', 'secret-folder/token.txt', 'ordinary-file.txt']) {
          fs.mkdirSync(path.dirname(path.join(root, rel)), { recursive: true });
          fs.writeFileSync(path.join(root, rel), rel);
        }
        const sb = createSandbox({ allowedRoots: [root], envFile: path.join(root, '.env'), deniedPaths: [path.join(root, 'secret-folder')] });
        const refused = (rel, codes) =>
          assert.throws(() => sb.assertAllowedPath(path.join(root, rel)), (err) => codes.includes(err.code), rel);

        // Streams: the first two open the blocked file itself.
        for (const rel of ['.env::$DATA', 'secret-folder::$INDEX_ALLOCATION\\token.txt', 'ordinary-file.txt:note']) {
          refused(rel, ['INVALID_PATH']);
        }

        // Some RAM disks cannot tell under which name a file is stored.
        const { native } = fs.realpathSync;
        const longRoot = native(root);
        fs.realpathSync.native = () => { throw Object.assign(new Error('not supported'), { code: 'EISDIR' }); };
        try {
          const ramDisk = createSandbox({ allowedRoots: [longRoot] });
          ramDisk.assertAllowedPath(path.join(longRoot, 'ordinary-file.txt'), { mustExist: true });
          assert.throws(() => ramDisk.assertAllowedPath(path.join(longRoot, 'ENV~1')), (err) => err.code === 'EISDIR');
        } finally {
          fs.realpathSync.native = native;
        }

        const short = (name) => shortName(path.join(root, name));
        if (!short('.env')) {
          skipTest('short names of blocked files', 'this drive has no short names');
          return;
        }
        for (const rel of [short('.env'), `${short('secret-folder')}\\token.txt`, `${short('secret-folder')}\\new.txt`]) {
          refused(rel, ['PATH_DENIED']);
        }
        const plain = sb.assertAllowedPath(path.join(root, short('ordinary-file.txt')), { mustExist: true });
        assert.equal(fs.readFileSync(plain, 'utf8'), 'ordinary-file.txt', 'other files still open by their short name');
        const shortRoot = path.join(tmpBase, shortName(root));
        assert.ok(sb.assertAllowedPath(path.join(shortRoot, 'ordinary-file.txt'), { mustExist: true }));
        assert.deepEqual([sb.containsRoot(shortRoot), sb.containsDenied(shortRoot)], [true, true]);
      });
    } else {
      skipTest('other Windows names of a blocked file', 'not on Windows');
    }

    await runTest('blocks the app data and copies of .env, even inside the project', () => {
      const app = path.join(tmpBase, 'app-as-project');
      fs.mkdirSync(path.join(app, 'data'), { recursive: true });
      fs.mkdirSync(path.join(app, 'src'));
      fs.writeFileSync(path.join(app, 'data', 'hub.json'), '{}');
      const sb = createSandbox({
        allowedRoots: [app], deniedPaths: [], envFile: path.join(app, '.env'), dataDir: path.join(app, 'data'),
      });
      for (const rel of ['data/hub.json', 'data/HANDOFF.md', 'data/upgrade-notice.json', 'data/new.txt', '.env', '.env.backup.2026-12-23T00-00-00-000Z']) {
        assert.throws(() => sb.assertAllowedPath(path.join(app, rel)), (err) => err.code === 'PATH_DENIED', rel);
      }
      sb.assertAllowedPath(path.join(app, 'src', 'x.js'));
      sb.assertAllowedPath(path.join(app, '.env.example'));
      assert.equal(sb.containsDenied(app), true, 'deleting or moving the folder would take the data with it');
      assert.equal(sb.containsDenied(path.join(app, 'src')), false);
      for (const [folder, holdsProject] of [[app, true], [tmpBase, true], [path.join(app, 'src'), false]]) {
        assert.equal(sb.containsRoot(folder), holdsProject, folder);
      }

      // Orphan .env.backup.* (even after .env itself is gone) still blocks deleting/moving its folder.
      const orphanDir = path.join(tmpBase, 'orphan-env-backup');
      fs.mkdirSync(orphanDir, { recursive: true });
      fs.writeFileSync(path.join(orphanDir, '.env.backup.2026-12-30T00-00-00-000Z'), 'MCP_API_KEY=secret\n');
      const orphanSb = createSandbox({ allowedRoots: [tmpBase], deniedPaths: [], envFile: path.join(orphanDir, '.env') });
      assert.equal(orphanSb.containsDenied(orphanDir), true, 'orphan .env.backup.* must block folder delete/move');
      assert.equal(orphanSb.containsDenied(path.join(app, 'src')), false, 'unrelated folder stays deletable');
    });

    // -----------------------------------------------------------------------
    // 3. Audit tests
    // -----------------------------------------------------------------------
    console.log('\n[3/9] Audit (src/audit.mjs)');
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

    await runTest('keeps metadata only, unless details are turned on', () => {
      const dir = path.join(tmpBase, 'audit-detail');
      let detail = false;
      const audit = createAuditLogger(dir, { detail: () => detail });
      const event = {
        tool: 'handoff_task',
        args: { title: 'SECRET_TITLE', summaryDone: 'SECRET_SUMMARY', path: '/x/a.txt', toAi: 'claude', id: 4, password: 'pw' },
        ok: false,
        durationMs: 3,
        error: Object.assign(new Error('Bad pattern SECRET_QUERY'), { code: 'INVALID_REGEX', auditMessage: 'Bad pattern' }),
      };
      audit.logEvent(event);
      const [entry] = audit.readRecent(1);
      assert.ok(!JSON.stringify(entry).includes('SECRET'), JSON.stringify(entry));
      assert.deepEqual([entry.args.path, entry.args.toAi, entry.args.id], ['/x/a.txt', 'claude', 4]);
      assert.equal(entry.args.title, '[hidden: 12 chars]');
      assert.equal(entry.error, '[INVALID_REGEX] Bad pattern');
      detail = true;
      audit.logEvent(event);
      const [full] = audit.readRecent(1);
      assert.equal(full.args.summaryDone, 'SECRET_SUMMARY');
      assert.equal(full.args.password, '[REDACTED]', 'keys and passwords are never written');
    });

    await runTest('rotates large logs and still reads the newest entries', () => {
      const dir = path.join(tmpBase, 'audit-rotate');
      const audit = createAuditLogger(dir, { maxBytes: 2000 });
      for (let i = 1; i <= 120; i += 1) audit.logEvent({ tool: `t${i}`, ok: true, durationMs: 1 });
      const files = fs.readdirSync(dir).filter((f) => f.endsWith('.jsonl')).sort();
      assert.deepEqual(files, ['audit.1.jsonl', 'audit.2.jsonl', 'audit.3.jsonl', 'audit.jsonl'].filter((f) => files.includes(f)));
      assert.ok(files.includes('audit.3.jsonl') && files.length <= 4);
      for (const f of files) assert.ok(fs.statSync(path.join(dir, f)).size < 2300, f);
      assert.deepEqual(audit.readRecent(15).map((e) => e.tool), Array.from({ length: 15 }, (_, i) => `t${120 - i}`));
    });

    // -----------------------------------------------------------------------
    // 4. Hub Store tests
    // -----------------------------------------------------------------------
    console.log('\n[4/9] Hub Store (src/hub-store.mjs)');
    const { createHubStore, parseHubJson, renderHandoffMarkdown } = await importModule('src/hub-store.mjs');
    const readHub = (dir) => JSON.parse(fs.readFileSync(path.join(dir, 'hub.json'), 'utf8'));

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

    await runTest('checkpoints: exact project match, 50 per project, old hub.json, HANDOFF.md', () => {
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

      // Another project's checkpoint is never handed out instead
      assert.equal(store.getLatestCheckpoint('C:\\Projects\\DoesNotExist'), null);
      assert.equal(store.getLatestCheckpoint('C:\\Projects\\Alpha2'), null);

      // No projectDir returns newest overall
      assert.equal(store.getLatestCheckpoint().id, cp2.id);

      const md = fs.readFileSync(path.join(cpDataDir, 'HANDOFF.md'), 'utf-8');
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
      const kept = readHub(cpDataDir).checkpoints.map((c) => c.summary);
      assert.deepEqual(kept.slice(0, 2), ['Implemented auth skeleton', 'Styled main panel'], 'a busy project does not push out others');
      assert.deepEqual([kept.length, kept[2], kept.at(-1)], [52, 'Checkpoint #5', 'Checkpoint #54']);

      const snap = store.getSnapshot();
      assert.equal(snap.latestCheckpoint.summary, 'Checkpoint #54');
      assert.equal(snap.checkpoints.length, 20, 'getSnapshot() must expose up to 20 newest checkpoints');
      assert.equal(snap.checkpoints[0].summary, 'Checkpoint #54');
      assert.equal(snap.checkpoints[19].summary, 'Checkpoint #35');
      assert.ok(!/token/i.test(JSON.stringify(snap.latestCheckpoint)), 'checkpoint must not contain token estimation fields');
    });

    await runTest('projects keep their own tasks, notes and briefs; sharing is a choice', () => {
      const store = createHubStore(path.join(tmpBase, 'hub-projects'));
      const [A, B] = ['C:\\Work\\A', 'C:\\Work\\B'];
      const task = store.createTask({ title: 'of A', toAi: 'claude', projectDir: A });
      store.saveNote('api', 'of A', 'claude', { projectDir: A });
      store.setBrief({ title: 'A', projectDir: A });
      const b = store.getSnapshot({ projectDir: B });
      assert.deepEqual([b.tasks, b.notes, b.checkpoints, b.brief.title], [[], [], [], '']);
      assert.equal(store.getNote('api', { projectDir: B }), null);
      assert.throws(() => store.claimTask(task.id, 'x', { projectDir: B }), (err) => err.code === 'TASK_OTHER_PROJECT');
      assert.equal(store.claimTask(task.id, 'x', { projectDir: 'c:/work/a/' }).status, 'in_progress');

      store.saveNote('api', 'of B', 'claude', { projectDir: B });
      assert.equal(store.getNote('api', { projectDir: A }).content, 'of A');
      store.saveNote('style', 'for all', 'claude', { projectDir: A, shared: true });
      assert.equal(store.getNote('style', { projectDir: B }).content, 'for all');
    });

    await runTest('a damaged or vanished hub.json is reported and never replaced', () => {
      const dir = path.join(tmpBase, 'hub-damaged');
      const store = createHubStore(dir);
      store.createTask({ title: 'keep me', toAi: 'claude' });
      const file = path.join(dir, 'hub.json');
      const invalid = (err) => err.code === 'HUB_DATA_INVALID';
      for (const damage of ['{"tasks": [', '', '[]', 'null', '{"tasks": {}}', '{"tasks": [{"id": "x"}]}', '{"notes": []}']) {
        fs.writeFileSync(file, damage);
        assert.throws(() => store.getSnapshot(), invalid, damage);
        assert.throws(() => store.createTask({ title: 'x', toAi: 'y' }), invalid, damage);
        assert.equal(fs.readFileSync(file, 'utf8'), damage);
      }
      fs.rmSync(file);
      assert.throws(() => store.createTask({ title: 'x', toAi: 'y' }), invalid);
      assert.equal(fs.existsSync(file), false);
      assert.match(fs.readFileSync(`${file}.bak`, 'utf8'), /keep me/, 'the last good copy is still there');
    });

    await runTest('history of v1.0.0 is backed up and kept word for word', () => {
      const dir = path.join(tmpBase, 'hub-v1');
      fs.mkdirSync(dir);
      const v1 = fs.readFileSync(path.join(FIXTURES, 'hub-v1.0.0.json'), 'utf8');
      fs.writeFileSync(path.join(dir, 'hub.json'), v1);
      const store = createHubStore(dir);
      const [backup] = fs.readdirSync(path.join(dir, 'backups'));
      assert.equal(fs.readFileSync(path.join(dir, 'backups', backup, 'hub.json'), 'utf8'), v1);
      const [before, after] = [JSON.parse(v1), readHub(dir)];
      const withoutProject = ({ projectDir, ...rest }) => rest;
      assert.deepEqual(after.brief, before.brief);
      assert.deepEqual(after.tasks.map(withoutProject), before.tasks);
      assert.deepEqual(after.checkpoints, before.checkpoints);
      assert.deepEqual(Object.values(after.notes).map(withoutProject), Object.values(before.notes));
      assert.equal(after.nextTaskId, before.nextTaskId);

      assert.deepEqual(store.getSnapshot({ projectDir: 'C:\\Work\\A' }).unassigned, { tasks: 2, checkpoints: 1, notes: 1, brief: 1 });
      assert.throws(() => store.claimTask(2, 'x', { projectDir: 'C:\\Work\\A' }), (err) => err.code === 'TASK_UNASSIGNED');
      createHubStore(dir);
      assert.equal(fs.readdirSync(path.join(dir, 'backups')).length, 1);
    });

    await runTest('separate processes write at the same time without losing anything', async () => {
      const dir = path.join(tmpBase, 'hub-processes');
      const code = `
        const { createHubStore } = await import(process.argv[1]);
        const store = createHubStore(process.argv[2]);
        for (let i = 0; i < 25; i += 1) store.createTask({ title: process.argv[3] + '-' + i, toAi: 'claude' });`;
      const module = pathToFileURL(path.join(ROOT_DIR, 'src', 'hub-store.mjs')).href;
      const codes = await Promise.all(['a', 'b', 'c', 'd'].map((name) => runInProcess(code, module, dir, name)));
      assert.deepEqual(codes, [0, 0, 0, 0]);
      const { tasks } = readHub(dir);
      assert.equal(new Set(tasks.map((t) => t.title)).size, 100);
      assert.deepEqual(tasks.map((t) => t.id), Array.from({ length: 100 }, (_, i) => i + 1));
    });

    await runTest('a process that dies while holding the lock does not block the others', async () => {
      const dir = path.join(tmpBase, 'hub-dead-lock');
      const store = createHubStore(dir);
      const code = `
        const { withFileLock } = await import(process.argv[1]);
        withFileLock(process.argv[2], () => process.kill(process.pid, 'SIGKILL'));`;
      const module = pathToFileURL(path.join(ROOT_DIR, 'src', 'storage.mjs')).href;
      assert.notEqual(await runInProcess(code, module, path.join(dir, 'hub.lock')), 0);
      const started = Date.now();
      store.createTask({ title: 'after the crash', toAi: 'claude' });
      assert.ok(Date.now() - started < 3000, 'the lock was released');
    });

    await runTest('one folder is one project, however the call or .env writes it', async () => {
      const { resolveProject } = await importModule('src/tools-hub.mjs');
      const folder = fs.realpathSync.native(tmpRoot);
      const link = path.join(tmpBase, 'workspace-link');
      try {
        fs.symlinkSync(folder, link, IS_WIN ? 'junction' : 'dir');
      } catch (err) {
        if (err.code !== 'EPERM' && err.code !== 'ENOTSUP') throw err;
        skipTest('one folder under two names', `OS denied link creation: ${err.code}`);
        return;
      }
      // Without an open project, a call that names the folder and one that does not must meet.
      for (const requested of [undefined, link, folder]) {
        assert.equal(resolveProject(requested, { activeProject: '', allowedRoots: [link] }), folder, `asked for ${requested}`);
      }
      // The desktop app writes history under the name in .env.
      const open = { activeProject: link, allowedRoots: [link] };
      for (const requested of [undefined, link, folder, path.join(folder, 'secrets')]) {
        assert.equal(resolveProject(requested, open), link, `asked for ${requested}`);
      }
      assert.throws(() => resolveProject(tmpSibling, open), (err) => err.code === 'PROJECT_NOT_OPEN');
      const outside = fs.realpathSync.native(tmpSibling);
      const alias = path.join(folder, 'other-project-link');
      fs.symlinkSync(outside, alias, IS_WIN ? 'junction' : 'dir');
      try {
        for (const activeProject of ['', folder]) {
          const config = { activeProject, allowedRoots: [folder] };
          for (const request of [alias, path.join(alias, 'missing', 'child')]) {
            assert.throws(() => resolveProject(request, config), { code: 'PROJECT_NOT_OPEN' });
          }
          assert.equal(resolveProject(alias, { activeProject, allowedRoots: [folder, outside] }), outside);
          const next = path.join(folder, 'new-subfolder');
          assert.equal(resolveProject(next, config), activeProject || next);
        }
      } finally {
        fs.unlinkSync(alias);
      }
    });

    await runTest('project names and HANDOFF.md follow the rules shared with the desktop app', async () => {
      const { cleanProjectDir, projectKey } = await importModule('src/project-scope.mjs');
      const cases = JSON.parse(fs.readFileSync(path.join(FIXTURES, 'project-keys.json'), 'utf8'));
      for (const { input, clean, key, platform } of cases) {
        if (platform === 'posix' && IS_WIN) continue;
        assert.deepEqual([cleanProjectDir(input), projectKey(input)], [clean, key], input);
      }
      const read = (name) => fs.readFileSync(path.join(FIXTURES, name), 'utf8').replace(/\r\n/g, '\n');
      const state = parseHubJson(read('handoff-state.json'));
      assert.equal(renderHandoffMarkdown(state, '2026-12-23T00:00:00.000Z'), read('handoff-expected.md'));
    });

    await runTest('completeTask on a cancelled task keeps it cancelled, preserves result & files, and appends a note', () => {
      const dir = path.join(tmpBase, 'hub-cancelled');
      const store = createHubStore(dir);
      const task = store.createTask({
        title: 'Closed before AI returned',
        fromAi: 'claude',
        toAi: 'codex',
        filesChanged: ['src/existing.mjs'],
        projectDir: tmpRoot,
      });
      const hubPath = path.join(dir, 'hub.json');
      const raw = readHub(dir);
      raw.tasks[0].status = 'cancelled';
      raw.tasks[0].updatedAt = '2026-12-27T00:00:00.000Z';
      raw.tasks[0].notes.push({ author: 'user', note: 'Closed by user', ts: '2026-12-27T00:00:00.000Z' });
      fs.writeFileSync(hubPath, JSON.stringify(raw, null, 2), 'utf8');

      const first = store.completeTask(task.id, {
        completedBy: 'Codex',
        resultSummary: 'Finished late work',
        filesChanged: ['src/a.mjs', 'src/existing.mjs', 'src/a.mjs'],
        nextHandoffTo: 'gemini',
        projectDir: tmpRoot,
      });
      assert.equal(first.keptClosed, true);
      assert.equal(first.followUpTask, null);
      assert.equal(first.task.status, 'cancelled');
      assert.equal(first.task.completedBy, 'codex');
      assert.equal(first.task.resultSummary, 'Finished late work');
      assert.deepEqual(first.task.filesChanged, ['src/existing.mjs', 'src/a.mjs']);
      assert.notEqual(first.task.updatedAt, '2026-12-27T00:00:00.000Z');
      assert.equal(first.task.completedAt, null);
      assert.equal(first.task.notes.length, 2);
      assert.equal(first.task.notes[1].author, 'codex');
      assert.equal(first.task.notes[1].note, 'Kết quả gửi sau khi task đã đóng.');

      // Second late report appends summary cleanly without losing prior info
      const second = store.completeTask(task.id, {
        completedBy: 'codex',
        resultSummary: 'Extra verification details',
        filesChanged: ['src/b.mjs', 'src/a.mjs'],
        projectDir: tmpRoot,
      });
      assert.equal(second.keptClosed, true);
      assert.equal(second.task.status, 'cancelled');
      assert.equal(second.task.resultSummary, 'Finished late work\n\nExtra verification details');
      assert.deepEqual(second.task.filesChanged, ['src/existing.mjs', 'src/a.mjs', 'src/b.mjs']);

      // Omitted resultSummary and completedBy must not wipe saved values
      const third = store.completeTask(task.id, { projectDir: tmpRoot });
      assert.equal(third.keptClosed, true);
      assert.equal(third.task.completedBy, 'codex');
      assert.equal(third.task.resultSummary, 'Finished late work\n\nExtra verification details');
      assert.equal(third.task.notes.at(-1).author, 'codex');

      const snap = store.getSnapshot({ projectDir: tmpRoot });
      assert.equal(snap.tasks.length, 1, 'no follow-up task created');
      assert.equal(snap.stats.total, 1);
      assert.equal(snap.stats.done, 0);
      assert.equal(snap.stats.cancelled, 1);
    });

    await runTest('v1.1.0-style hub.json with all five statuses loads seamlessly without data loss', () => {
      const dir = path.join(tmpBase, 'hub-v110');
      fs.mkdirSync(dir, { recursive: true });
      const proj = 'C:\\Work\\Proj110';
      const projKey = proj.toLowerCase();
      const mkTask = (id, status, extra = {}) => ({
        id,
        title: `Task ${status}`,
        fromAi: 'claude',
        toAi: 'codex',
        status,
        priority: 'normal',
        summaryDone: `Summary ${status}`,
        filesChanged: [`src/${status}.mjs`],
        nextSteps: '',
        openQuestions: '',
        resultSummary: status === 'done' ? 'All done' : '',
        completedBy: status === 'done' ? 'codex' : '',
        notes: [{ author: 'claude', note: `Note ${status}`, ts: '2026-12-25T10:00:00.000Z' }],
        createdAt: '2026-12-25T09:00:00.000Z',
        updatedAt: '2026-12-25T10:00:00.000Z',
        claimedAt: status === 'in_progress' ? '2026-12-25T09:30:00.000Z' : null,
        completedAt: ['done', 'failed', 'cancelled'].includes(status) ? '2026-12-25T10:00:00.000Z' : null,
        projectDir: proj,
        ...extra,
      });
      const v110 = {
        schemaVersion: 2,
        brief: { title: '', goal: '', rules: '', updatedBy: '', updatedAt: null },
        briefs: {
          [projKey]: {
            title: 'v1.1.0 Project',
            goal: 'Back-compat check',
            rules: 'No data loss',
            updatedBy: 'user',
            updatedAt: '2026-12-25T09:00:00.000Z',
            projectDir: proj,
          },
        },
        tasks: [
          mkTask(1, 'pending'),
          mkTask(2, 'in_progress', { runId: 'run-abc' }),
          mkTask(3, 'done'),
          mkTask(4, 'failed'),
          mkTask(5, 'cancelled'),
        ],
        notes: {
          [`${projKey}|arch`]: {
            key: 'arch',
            content: 'Keep v1.1.0 format',
            author: 'claude',
            updatedAt: '2026-12-25T09:00:00.000Z',
            projectDir: proj,
          },
        },
        checkpoints: [
          {
            id: 'cp-v110-1',
            ai: 'codex',
            projectDir: proj,
            summary: 'Checkpoint v1.1.0',
            decisions: ['Keep schema v2'],
            modifiedFiles: ['src/server.mjs'],
            openIssues: [],
            nextFocus: 'Release 1.2.0',
            createdAt: '2026-12-25T10:00:00.000Z',
          },
        ],
        nextTaskId: 6,
      };
      fs.writeFileSync(path.join(dir, 'hub.json'), JSON.stringify(v110, null, 2), 'utf8');

      const store = createHubStore(dir);
      const snap = store.getSnapshot({ projectDir: proj });
      assert.equal(snap.brief.title, 'v1.1.0 Project');
      assert.equal(snap.tasks.length, 5);
      assert.equal(snap.tasks.find((t) => t.id === 2).runId, 'run-abc');
      assert.equal(snap.stats.total, 5);
      assert.equal(snap.stats.pending, 1);
      assert.equal(snap.stats.in_progress, 1);
      assert.equal(snap.stats.done, 1);
      assert.equal(snap.stats.failed, 1);
      assert.equal(snap.stats.cancelled, 1);
      assert.equal(snap.notes.length, 1);
      assert.equal(snap.latestCheckpoint.id, 'cp-v110-1');
      assert.equal(fs.existsSync(path.join(dir, 'backups')), false, 'schema v2 file needs no migration backup');
    });

    await runTest('saveCheckpoint rejects mismatched taskId with TASK_OTHER_PROJECT and keeps standalone compatible', async () => {
      const dir = path.join(tmpRoot, 'hub-cp-task-guard');
      const store = createHubStore(dir);
      const projA = path.join(tmpRoot, 'cp-proj-a');
      const projB = path.join(tmpRoot, 'cp-proj-b');
      const taskA = store.createTask({ title: 'Task A', fromAi: 'user', toAi: 'claude', projectDir: projA });
      const cpB = store.saveCheckpoint({ ai: 'codex', projectDir: projB, summary: 'Original B checkpoint' });

      assert.throws(
        () => store.saveCheckpoint({ ai: 'claude', projectDir: projB, taskId: taskA.id, summary: 'Drifted from A' }),
        (err) => err.code === 'TASK_OTHER_PROJECT',
      );
      for (const badId of ['', '   ', '\t\n', null, 'task-999999', 999999]) {
        assert.throws(
          () => store.saveCheckpoint({ ai: 'claude', projectDir: projB, taskId: badId, summary: `Bad ${String(badId)}` }),
          (err) => err.code === 'INVALID_ARGUMENT' || err.code === 'TASK_NOT_FOUND',
          `expected store rejection for taskId=${JSON.stringify(badId)}`,
        );
      }
      assert.equal(store.getLatestCheckpoint(projB).id, cpB.id);
      assert.equal(store.getLatestCheckpoint(projB).summary, 'Original B checkpoint');

      const cpA = store.saveCheckpoint({ ai: 'claude', projectDir: projA, taskId: taskA.id, summary: 'Valid A checkpoint' });
      assert.equal(store.getLatestCheckpoint(projA).id, cpA.id);
      const standalone = store.saveCheckpoint({ ai: 'gemini', projectDir: projB, summary: 'Standalone B update' });
      assert.equal(store.getLatestCheckpoint(projB).id, standalone.id);
    });

    // -----------------------------------------------------------------------
    // 5. Real HTTP MCP Server E2E tests
    // -----------------------------------------------------------------------
    console.log('\n[5/9] HTTP MCP Server & Tools E2E');
    const port1 = await getFreePort();
    writeEnvFile(tmpSecretEnv, {
      MCP_TRANSPORT: 'http',
      PORT: port1,
      MCP_HOST: '127.0.0.1',
      MCP_API_KEY: apiKey,
      MCP_NO_AUTH: 'false',
      MCP_ALLOWED_ROOTS: tmpRoot,
      MCP_DENY_PATHS: `${tmpDeniedInsideRoot},${path.join(tmpDeniedParent, 'private')}`,
      MCP_DATA_DIR: tmpData,
      MCP_ENABLE_SHELL: 'true',
      MCP_SHELL_ENV_ALLOW: 'VERIFY_ALLOWED',
      MCP_COMMAND_TIMEOUT: '120000',
      MCP_MAX_OUTPUT: '1048576',
    });

    await runTest('the server does not start without a usable project folder', async () => {
      const envFile = path.join(tmpBase, 'no-project.env');
      const start = async (entries) => {
        writeEnvFile(envFile, { MCP_API_KEY: apiKey, PORT: port1, MCP_DATA_DIR: tmpData, ...entries });
        const { child, getLogs } = startServerProcess({ envFile });
        runningChildren.push(child);
        const [code] = await once(child, 'exit');
        return [code, getLogs()];
      };
      for (const [entries, reason] of [
        [{}, /No project folder is set/],
        [{ MCP_ACTIVE_PROJECT: path.join(tmpBase, 'gone') }, /does not exist/],
        [{ MCP_ACTIVE_PROJECT: tmpRoot, MCP_HOST: '0.0.0.0' }, /never listens on the network/],
      ]) {
        const [code, logs] = await start(entries);
        assert.equal(code, 1);
        assert.match(logs, reason);
      }
    });

    const srv1 = startServerProcess({
      envFile: tmpSecretEnv,
      extraEnv: { [dummySecretEnvName]: dummySecretEnvVal, VERIFY_ALLOWED: 'allowed-value', PSModulePath: 'modules-of-powershell-7' },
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

    await runTest('malformed Host header returns HTTP 400 instead of 500', async () => {
      const rawResponse = await new Promise((resolve, reject) => {
        const socket = net.createConnection({ host: '127.0.0.1', port: port1 }, () => {
          socket.write('GET /health HTTP/1.1\r\nHost: bad host:99999\r\nConnection: close\r\n\r\n');
        });
        const chunks = [];
        socket.on('data', (chunk) => chunks.push(chunk));
        socket.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
        socket.on('error', reject);
        socket.setTimeout(5000, () => {
          socket.destroy(new Error('Timed out waiting for malformed Host response'));
        });
      });
      assert.match(rawResponse, /^HTTP\/1\.1 400\b/, `Expected HTTP 400, got: ${rawResponse.slice(0, 200)}`);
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

    await runTest('every tool says what it does, and its parameters use plain JSON Schema', async () => {
      const list = await mcpCall({ ...bearerCtx, method: 'tools/list', params: {} });
      const { tools } = list.json.result;
      const named = (hint) => tools.filter((t) => t.annotations?.[hint]).map((t) => t.name).sort();
      assert.deepEqual(named('readOnlyHint'), [
        'diff_files', 'directory_tree', 'exists', 'file_info', 'find_files', 'get_handoff_context', 'get_my_tasks',
        'get_platform_info', 'get_project_brief', 'grep', 'list_directory', 'list_handoff_history', 'list_shared_notes',
        'read_file', 'read_image', 'read_multiple_files', 'read_shared_note',
      ]);
      const replacing = ['copy', 'delete', 'move', 'patch_file', 'run_command', 'save_shared_note', 'set_project_brief', 'write_file'];
      assert.deepEqual(named('destructiveHint'), replacing);
      const schemas = JSON.stringify(tools.map((t) => t.inputSchema));
      for (const word of ['$ref', 'exclusiveMinimum']) assert.ok(!schemas.includes(`"${word}"`), word);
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

    await runTest('complete_task over HTTP MCP keeps a cancelled task closed and reports package.json version', async () => {
      const pkgVersion = JSON.parse(fs.readFileSync(path.join(ROOT_DIR, 'package.json'), 'utf8')).version;
      const health = JSON.parse((await httpRequest({ port: port1, reqPath: '/health' })).body);
      assert.equal(health.version, pkgVersion);

      const initRes = await mcpCall({
        ...bearerCtx,
        method: 'initialize',
        params: {
          protocolVersion: '2025-03-26',
          capabilities: {},
          clientInfo: { name: 'verify-v12', version: pkgVersion },
        },
      });
      assert.equal(initRes.json?.result?.serverInfo?.version, pkgVersion);

      const createRes = await callTool(bearerCtx, 'handoff_task', {
        title: 'Task closed before completion',
        fromAi: 'claude',
        toAi: 'codex',
        filesChanged: ['before.mjs'],
      });
      assert.ok(!createRes.isError, `handoff_task failed: ${extractText(createRes)}`);
      const created = extractJson(createRes, 'handoff_task');

      // Simulate desktop app closing the task as cancelled
      const hubPath = path.join(tmpData, 'hub.json');
      const hubData = JSON.parse(fs.readFileSync(hubPath, 'utf8'));
      const target = hubData.tasks.find((t) => t.id === created.id);
      assert.ok(target, 'created task must exist in hub.json');
      target.status = 'cancelled';
      fs.writeFileSync(hubPath, JSON.stringify(hubData, null, 2), 'utf8');

      const completeRes = await callTool(bearerCtx, 'complete_task', {
        id: created.id,
        completedBy: 'codex',
        resultSummary: 'Completed after user closed task',
        filesChanged: ['after.mjs', 'before.mjs'],
        nextHandoffTo: 'gemini',
      });
      assert.ok(!completeRes.isError, `complete_task failed: ${extractText(completeRes)}`);
      const result = extractJson(completeRes, 'complete_task');
      assert.equal(result.keptClosed, true);
      assert.equal(result.followUpTask, null);
      assert.equal(result.task.status, 'cancelled');
      assert.equal(result.task.completedBy, 'codex');
      assert.equal(result.task.resultSummary, 'Completed after user closed task');
      assert.deepEqual(result.task.filesChanged, ['before.mjs', 'after.mjs']);
      assert.ok(result.task.notes.some((n) => n.note === 'Kết quả gửi sau khi task đã đóng.'));

      const cancelledList = extractJson(await callTool(bearerCtx, 'list_handoff_history', { status: 'cancelled' }), 'list_handoff_history');
      assert.ok(cancelledList.tasks.some((t) => t.id === created.id));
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

    await runTest('commands do not inherit keys and tokens from the environment', async () => {
      fs.writeFileSync(path.join(tmpRoot, 'print-env.mjs'), 'console.log(JSON.stringify(process.env));');
      const res = await callTool(bearerCtx, 'run_command', {
        command: 'node print-env.mjs',
        cwd: tmpRoot,
        ...(IS_WIN ? { shell: 'cmd' } : {}),
      });
      assert.ok(!res.isError, extractText(res));
      const out = extractText(res);
      assert.ok(!out.includes(dummySecretEnvVal), 'a variable of the session reached the command');
      assert.ok(out.includes('allowed-value'), 'names in MCP_SHELL_ENV_ALLOW are passed on');
      assert.ok(!out.includes('modules-of-powershell-7'), 'each PowerShell uses its own modules');
    });

    if (IS_WIN) {
      await runTest('Windows PowerShell finds its own commands when PowerShell 7 started the server', async () => {
        const file = path.join(tmpRoot, 'print-env.mjs');
        // With the module named, PowerShell does not search every installed module, which takes GitHub's machines very long.
        const command = `(Microsoft.PowerShell.Utility\\Get-FileHash -LiteralPath '${file}').Hash`;
        const res = await callTool(bearerCtx, 'run_command', { command, cwd: tmpRoot });
        const hash = createHash('sha256').update(fs.readFileSync(file)).digest('hex').toUpperCase();
        assert.ok(extractText(res).includes(hash), extractText(res));
      });
    }

    await runTest('copying a folder neither replaces a blocked file nor takes it along', async () => {
      const forged = path.join(tmpRoot, 'forged');
      await callTool(bearerCtx, 'write_file', { path: path.join(forged, 'secrets', 'token.txt'), content: 'forged' });
      await callTool(bearerCtx, 'write_file', { path: path.join(forged, 'plain.txt'), content: 'plain' });
      const over = extractJson(await callTool(bearerCtx, 'copy', { source: forged, destination: tmpRoot, overwrite: true }), 'copy');
      assert.equal(fs.readFileSync(tmpDeniedFile, 'utf8'), 'denied secret token\n');
      assert.equal(fs.readFileSync(path.join(tmpRoot, 'plain.txt'), 'utf8'), 'plain');
      assert.deepEqual(over.skipped.map((p) => path.basename(p)), ['secrets'], 'what was left out is reported');

      const taken = path.join(tmpRoot, 'taken');
      const along = extractJson(await callTool(bearerCtx, 'copy', { source: tmpDeniedParent, destination: taken }), 'copy');
      assert.equal(fs.existsSync(path.join(taken, 'private')), false);
      assert.deepEqual(along.skipped.map((p) => path.basename(p)), ['private']);
    });

    await runTest('moving a folder never deletes what it is moved out of', async () => {
      const [app, lib] = [path.join(tmpRoot, 'moving'), path.join(tmpRoot, 'moving', 'Lib')];
      const util = path.join(lib, 'util.js');
      await callTool(bearerCtx, 'write_file', { path: util, content: 'util' });
      for (const [source, destination, code] of [
        [app, tmpRoot, /PATH_DENIED/], // it also holds blocked paths
        [lib, app, /PATH_PROTECTED/],
        [util, lib, /PATH_PROTECTED/],
        [app, path.join(lib, 'app'), /PATH_PROTECTED/],
        [path.join(tmpRoot, 'hello.txt'), app, /ENOTEMPTY/], // meant as "into app"
      ]) {
        const res = await callTool(bearerCtx, 'move', { source, destination, overwrite: true });
        assert.match(extractText(res), code, `${source} to ${destination}`);
      }
      if (IS_WIN) await callTool(bearerCtx, 'move', { source: lib, destination: path.join(app, 'LIB'), overwrite: true });
      assert.equal(fs.readFileSync(util, 'utf8'), 'util', 'also when only the letter case of the name changes');
    });

    await runTest('deleting a link keeps its target, and patching keeps text that is not UTF-8', async () => {
      const [real, link] = [path.join(tmpRoot, 'linked'), path.join(tmpRoot, 'link')];
      await callTool(bearerCtx, 'write_file', { path: path.join(real, 'keep.txt'), content: 'keep' });
      let linked = true;
      try {
        fs.symlinkSync(real, link, IS_WIN ? 'junction' : 'dir');
      } catch (err) {
        if (err.code !== 'EPERM' && err.code !== 'ENOTSUP') throw err;
        linked = false;
        skipTest('deleting and moving a link', `OS denied link creation: ${err.code}`);
      }
      if (linked) {
        const moved = await callTool(bearerCtx, 'move', { source: link, destination: path.join(tmpRoot, 'link-2') });
        assert.match(extractText(moved), /IS_LINK/);
        const deleted = await callTool(bearerCtx, 'delete', { path: link, recursive: true });
        assert.ok(!deleted.isError, extractText(deleted));
        assert.equal(fs.lstatSync(link, { throwIfNoEntry: false }), undefined, 'the link is gone');
        assert.equal(fs.readFileSync(path.join(real, 'keep.txt'), 'utf8'), 'keep');
      }

      const legacy = path.join(tmpRoot, 'legacy.txt');
      const bytes = Buffer.from([0x54, 0xea, 0x6e, 0x20, 0x6f, 0x6c, 0x64]); // "Tên old" in Windows-1258
      fs.writeFileSync(legacy, bytes);
      const patched = await callTool(bearerCtx, 'patch_file', { path: legacy, target: 'old', replacement: 'new' });
      assert.match(extractText(patched), /NOT_UTF8/);
      assert.deepEqual(fs.readFileSync(legacy), bytes);
    });

    await runTest('a folder that holds a blocked path cannot be deleted or moved', async () => {
      for (const [tool, args] of [
        ['delete', { path: tmpDeniedParent, recursive: true }],
        ['move', { source: tmpDeniedParent, destination: path.join(tmpRoot, 'elsewhere') }],
      ]) {
        const res = await callTool(bearerCtx, tool, args);
        assert.equal(res.isError, true, tool);
        assert.match(extractText(res), /PATH_DENIED/);
      }
      assert.ok(fs.existsSync(path.join(tmpDeniedParent, 'private', 'x.txt')));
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
    console.log('\n[6/9] Shell Disabled Mode');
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
    console.log('\n[7/9] Dashboard Security & Content');

    await runTest('GET /dashboard returns the page without any data in it', async () => {
      const res = await httpRequest({ port: port1, reqPath: '/dashboard' });
      assert.equal(res.status, 200);
      assert.match(String(res.headers['content-type'] || ''), /text\/html/i);
      assert.ok(!res.body.includes('MCP E2E Brief Title') && !res.body.includes(apiKey));
    });

    await runTest('GET /api/dashboard needs a session, which needs the key', async () => {
      const signIn = (headers) => httpRequest({ port: port1, method: 'POST', reqPath: '/api/dashboard/session', headers, body: {} });
      assert.equal((await httpRequest({ port: port1, reqPath: '/api/dashboard' })).status, 401);
      assert.equal((await signIn({})).status, 401);
      assert.equal((await signIn({ Authorization: 'Bearer wrong' })).status, 401);
      const { session } = JSON.parse((await signIn({ Authorization: `Bearer ${apiKey}` })).body);
      const headers = { 'X-Dashboard-Session': session };

      const res = await httpRequest({ port: port1, reqPath: '/api/dashboard', headers });
      assert.equal(res.status, 200);
      const data = JSON.parse(res.body);
      assert.ok(data.tasks.some((t) => t.title === 'Build E2E endpoint'));
      assert.ok(data.audit.length > 0);
      assert.ok(!res.body.includes(apiKey), '/api/dashboard leaked the key');

      assert.equal((await httpRequest({ port: port1, method: 'DELETE', reqPath: '/api/dashboard/session', headers })).status, 200);
      assert.equal((await httpRequest({ port: port1, reqPath: '/api/dashboard', headers })).status, 401, 'signed out');
    });

    await runTest('Spoofed forwarding headers are rejected with 403 on /dashboard and /api/dashboard', async () => {
      const spoofHeaders = [
        { 'X-Forwarded-For': '1.2.3.4' },
        { 'X-Forwarded-Host': 'evil.example' },
        { 'X-Forwarded-Proto': 'https' },
        { 'CF-Connecting-IP': '1.2.3.4' },
        { 'X-Real-IP': '1.2.3.4' },
        { 'True-Client-IP': '1.2.3.4' },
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
    console.log('\n[8/9] Launcher Checks');

    await runTest('node src/launcher.mjs --help exits 0', () => {
      const res = spawnSync(process.execPath, [path.join(ROOT_DIR, 'src', 'launcher.mjs'), '--help'], {
        cwd: ROOT_DIR,
        encoding: 'utf-8',
        timeout: 60000,
      });
      assert.equal(res.status, 0, `launcher --help exited ${res.status}\nstdout: ${res.stdout}\nstderr: ${res.stderr}`);
    });

    await runTest('launcher set-up asks for a project instead of opening the home folder', () => {
      const copy = path.join(tmpBase, 'launcher-copy');
      fs.mkdirSync(copy);
      copyFolder(path.join(ROOT_DIR, 'src'), path.join(copy, 'src'));
      fs.copyFileSync(path.join(ROOT_DIR, 'package.json'), path.join(copy, 'package.json'));
      const setUp = (...args) =>
        spawnSync(process.execPath, [path.join(copy, 'src', 'launcher.mjs'), '--setup-only', '--yes', ...args], {
          cwd: copy, env: cleanParentEnv(), encoding: 'utf-8', timeout: 60000,
        });
      const envFile = path.join(copy, '.env');
      assert.notEqual(setUp().status, 0);
      assert.equal(fs.existsSync(envFile), false);

      const done = setUp('--project', tmpRoot);
      assert.equal(done.status, 0, `${done.stdout}\n${done.stderr}`);
      return withIsolatedEnv(() => {
        const cfg = loadConfig(['--env-file', envFile]);
        assert.deepEqual([cfg.activeProject, cfg.allowedRoots, cfg.shellEnabled], [tmpRoot, [tmpRoot], false]);
        assert.ok(cfg.apiKey.length >= 32);

        // Settings of v1.0.0: earlier projects and the shell that was on without asking are dropped.
        writeEnvFile(envFile, { MCP_API_KEY: 'keep-me', MCP_ACTIVE_PROJECT: tmpRoot, MCP_ALLOWED_ROOTS: `${tmpRoot},${tmpOutside}`, MCP_ENABLE_SHELL: 'true' });
        assert.equal(setUp().status, 0);
        const upgraded = loadConfig(['--env-file', envFile]);
        assert.deepEqual([upgraded.allowedRoots, upgraded.shellEnabled, upgraded.apiKey], [[tmpRoot], false, 'keep-me']);
      });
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
          timeout: 60000,
        });
        assert.equal(
          res.status,
          0,
          `PowerShell parse errors in ${script}:\n${res.stdout}\n${res.stderr}`
        );
      }
    });

    // -----------------------------------------------------------------------
    // 9. Chats in Antigravity
    // -----------------------------------------------------------------------
    console.log('\n[9/9] Chats in Antigravity (src/antigravity.mjs)');
    const { findAgentApi, folderOf, listChats, readAnswer } = await importModule('src/antigravity.mjs');
    const chatId = (n) => `11111111-2222-4333-8444-00000000000${n}`;

    await runTest('chats are listed by their titles when Antigravity has no index', async () => {
      const home = path.join(tmpBase, 'agy-home');
      assert.deepEqual(await listChats(home), []);
      const dir = path.join(home, '.gemini', 'antigravity');
      const put = (name, text, minutes) => {
        fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
        fs.writeFileSync(path.join(dir, name), text);
        const at = new Date(Date.UTC(2026, 11, 24, 9, minutes));
        fs.utimesSync(path.join(dir, name), at, at);
      };
      put(`annotations/${chatId(1)}.pbtxt`, 'title: "Sửa \\"lỗi\\""\n', 50);
      put(`conversations/${chatId(1)}.db`, '', 10);
      put(`annotations/${chatId(2)}.pbtxt`, 'last_user_view_time: { seconds: 1 }\n', 20);
      put('annotations/--help.pbtxt', 'title: "not a chat"\n', 30);
      assert.deepEqual(await listChats(home), [
        { id: chatId(2), title: '', folders: [], updatedAt: '2026-12-24T09:20:00.000Z' },
        { id: chatId(1), title: 'Sửa "lỗi"', folders: [], updatedAt: '2026-12-24T09:10:00.000Z' },
      ]);
      // An index that cannot be read is no reason to show nothing.
      put('conversation_summaries.db', 'not a database', 40);
      assert.equal((await listChats(home)).length, 2);
    });

    await runTest('a folder is read in every way Antigravity writes it', () => {
      const cases = {
        'file:///c%3A/Work/D%E1%BB%B1%20%C3%A1n': 'C:\\Work\\Dự án',
        'file://C:/Work/web': 'C:\\Work\\web',
        'file:///d:/': 'D:\\',
        'vscode-remote://ssh/x': '',
        'file:///%': '',
        '': '',
        ...(IS_WIN ? { 'file://server/share/a': '\\\\server\\share\\a' } : { 'file:///home/me/a%20b': '/home/me/a b' }),
      };
      for (const [uri, folder] of Object.entries(cases)) assert.equal(folderOf(uri), folder, uri);
      assert.equal(folderOf(null), '');
    });

    await runTest('agentapi is called itself, never through its batch file', () => {
      const home = path.join(tmpBase, 'agentapi-home');
      const bin = path.join(home, '.gemini', 'antigravity', 'bin');
      fs.mkdirSync(bin, { recursive: true });
      const program = path.join(home, IS_WIN ? 'language_server.exe' : 'language_server');
      assert.equal(findAgentApi({}, home), null);
      const launcher = path.join(bin, IS_WIN ? 'agentapi.bat' : 'agentapi');
      fs.writeFileSync(launcher, IS_WIN ? `@echo off\r\n"${program}" agentapi %*\r\n` : `#!/bin/sh\nexec "${program}" agentapi "$@"\n`);
      assert.equal(findAgentApi({}, home), null, 'the program it names is not there');
      fs.writeFileSync(program, '');
      assert.deepEqual(findAgentApi({}, home), [program, 'agentapi']);
      assert.deepEqual(findAgentApi({ ANTIGRAVITY_AGENTAPI_EXE: launcher.replace(/(\.bat)?$/, '.bat') }, home), [program, 'agentapi']);
      assert.deepEqual(findAgentApi({ ANTIGRAVITY_AGENTAPI_EXE: process.execPath }, home), [process.execPath]);
    });

    await runTest('only a clear answer of agentapi tells whether a message arrived', () => {
      const read = (code, stdout, stderr = '') => readAnswer(code, { stdout, stderr });
      const sent = '{"response":{"sendMessage":{"recipientId":"x","content":"{y}"}}}';
      for (const code of [0, 1]) {
        assert.deepEqual(read(code, '{"response":{},"error":{"message":"busy"}}'),
          { ok: false, unsure: true, reason: 'busy' });
      }
      for (const stdout of [sent, `${sent}\n`, `{"level":"info"}\n${sent}\n`]) {
        assert.deepEqual(read(0, stdout, 'a warning'), { ok: true }, stdout);
      }
      for (const [code, stdout, stderr, reason] of [
        [0, '{"error":"conversation x not found"}', '', 'conversation x not found'],
        [0, `{"level":"info"}\n{"error":{"message":"busy"}}`, '', 'busy'],
        [0, 'Error: unknown command', '', 'Error: unknown command'],
        [2, '', 'flag provided but not defined: -as-user\nUsage', 'flag provided but not defined: -as-user'],
        [3, '', '', 'agentapi kết thúc với mã 3.'],
      ]) {
        assert.deepEqual(read(code, stdout, stderr), { ok: false, reason });
      }
      for (const [code, stdout, stderr] of [[0, '', ''], [0, '', 'connection reset'], [0, 'Usage: agentapi <command>', ''], [1, sent, '']]) {
        const answer = read(code, stdout, stderr);
        assert.deepEqual([answer.ok, answer.unsure, Boolean(answer.reason)], [false, true, true], stdout + stderr);
      }
    });

    await runTest('the courier delivers once and on time, makes way for a newer one, and ends with Antigravity', async () => {
      const post = path.join(tmpBase, 'courier-post');
      const cwd = path.join(tmpBase, 'courier-cwd');
      fs.mkdirSync(cwd);
      // Node.js plays agentapi: "node send-message …" runs the script of this name.
      fs.writeFileSync(
        path.join(cwd, 'send-message'),
        `require('fs').appendFileSync('sent.jsonl', JSON.stringify(process.argv.slice(2)) + '\\n'); console.log('{"response":{}}');`,
      );
      const command = [path.join(ROOT_DIR, 'src', 'antigravity.mjs'), 'courier', post];
      const options = { cwd, env: cleanParentEnv({ ANTIGRAVITY_AGENTAPI_EXE: process.execPath }), stdio: 'ignore' };
      const sign = path.join(post, 'courier.json');
      const until = async (what, check) => {
        for (let i = 0; i < 300; i += 1) {
          const found = check();
          if (found) return found;
          await new Promise((resolve) => setTimeout(resolve, 100));
        }
        throw new Error(`Timed out waiting for ${what}`);
      };
      const readJson = (file) => {
        try {
          return JSON.parse(fs.readFileSync(file, 'utf8'));
        } catch {
          return null;
        }
      };
      const start = async () => {
        const child = spawn(process.execPath, command, options);
        runningChildren.push(child);
        await until('the courier to sign on', () => readJson(sign)?.pid === child.pid && readJson(sign).ready);
        return child;
      };
      const put = (name, letter) => {
        fs.writeFileSync(path.join(post, `${name}.tmp`), JSON.stringify({ to: chatId(1), text: 'Dòng 1\n"hai" %PATH%', at: Date.now(), ...letter }));
        fs.renameSync(path.join(post, `${name}.tmp`), path.join(post, 'inbox', `${name}.json`));
      };
      const hand = (name, letter) => {
        put(name, letter);
        return until(`an answer to ${name}`, () => readJson(path.join(post, 'done', `${name}.json`)));
      };

      const first = await start();
      // An answer that cannot be written must not end the courier.
      fs.mkdirSync(path.join(post, 'done', 'stuck.json', 'x'), { recursive: true });
      put('stuck', { to: '--help' });
      await until('the stuck message to be taken', () => fs.existsSync(path.join(post, 'taken', 'stuck.json')));
      assert.deepEqual(await hand('good'), { ok: true });
      const invalidArg = await hand('invalid-arg', { text: 'invalid\0argument' });
      assert.equal(invalidArg.ok, false);
      assert.ok(invalidArg.reason);
      await until('the failed launch to leave the queue', () => !fs.existsSync(path.join(post, 'taken', 'invalid-arg.json')));
      assert.match((await hand('late', { at: Date.now() - 120_000 })).reason, /quá hạn/);
      assert.match((await hand('wrong', { to: '--help' })).reason, /không hợp lệ/);
      const second = await start();
      await until('the first courier to leave', () => first.exitCode !== null);
      assert.deepEqual([first.exitCode, readJson(sign).pid], [0, second.pid]);
      assert.deepEqual(await hand('again', { text: 'x' }), { ok: true });
      const sent = fs.readFileSync(path.join(cwd, 'sent.jsonl'), 'utf8').trim().split('\n').map((line) => JSON.parse(line));
      assert.deepEqual(sent, [['--as-user', chatId(1), 'Dòng 1\n"hai" %PATH%'], ['--as-user', chatId(1), 'x']]);

      // The app writes this when the user turns it off.
      fs.writeFileSync(sign, '{"pid":0,"ready":false}');
      await until('the courier to leave', () => second.exitCode !== null);
      assert.deepEqual([second.exitCode, readJson(sign).pid], [0, 0]);

      // Antigravity ends without a word: here, a program that starts the courier and ends once it is there.
      const starter = `
        const child = require('child_process').spawn(process.execPath, ${JSON.stringify(command)}, { detached: true, stdio: 'ignore', windowsHide: true });
        const there = () => { try { return JSON.parse(require('fs').readFileSync(${JSON.stringify(sign)}, 'utf8')).pid === child.pid; } catch { return false; } };
        setInterval(() => there() && process.exit(0), 50);`;
      assert.equal(spawnSync(process.execPath, ['-e', starter], { ...options, timeout: 30000 }).status, 0);
      await until('the courier to notice', () => !fs.existsSync(sign));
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
