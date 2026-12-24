/**
 * Shared plumbing for the end-to-end tests: temporary app folders, the desktop app in
 * --headless mode, MCP clients over HTTP and stdio, and stand-in CLIs on a private PATH.
 */
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const IS_WIN = process.platform === 'win32';
export const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const FAKE_CLI = path.join(REPO_ROOT, 'tests', 'helpers', 'fake-cli.mjs');
const FAKE_AGENTAPI = path.join(REPO_ROOT, 'tests', 'helpers', 'fake-agentapi.cjs');

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export async function waitFor(check, { timeoutMs = 45000, everyMs = 60, what = 'condition' } = {}) {
  const deadline = Date.now() + timeoutMs;
  let last;
  for (;;) {
    try {
      last = await check();
      if (last) return last;
    } catch (err) {
      last = err;
    }
    if (Date.now() > deadline) {
      const detail = last instanceof Error ? ` (last error: ${last.message})` : '';
      throw new Error(`Timed out after ${timeoutMs}ms waiting for ${what}${detail}`);
    }
    await sleep(everyMs);
  }
}

export function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close((err) => (err ? reject(err) : resolve(port)));
    });
  });
}

export function httpJson({ port, method = 'GET', reqPath = '/', headers = {}, body, timeoutMs = 60000 }) {
  return new Promise((resolve, reject) => {
    const payload = body === undefined ? null : typeof body === 'string' ? body : JSON.stringify(body);
    const reqHeaders = { ...headers };
    if (payload !== null) {
      reqHeaders['Content-Type'] ??= 'application/json';
      reqHeaders['Content-Length'] = Buffer.byteLength(payload);
    }
    const req = http.request(
      { host: '127.0.0.1', port, method, path: reqPath, headers: reqHeaders, timeout: timeoutMs, agent: false },
      (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          let json = null;
          try {
            json = JSON.parse(text);
          } catch {
            // Not JSON; callers that need JSON check for null.
          }
          resolve({ status: res.statusCode, headers: res.headers, text, json });
        });
      },
    );
    req.on('timeout', () => req.destroy(new Error(`${method} ${reqPath} timed out`)));
    req.on('error', reject);
    if (payload !== null) req.write(payload);
    req.end();
  });
}

/** fs.cpSync puts the files in a wrong folder on Windows when the path has non-ASCII letters. */
export function copyFolder(src, dest) {
  fs.mkdirSync(dest, { recursive: true });
  for (const entry of fs.readdirSync(src, { withFileTypes: true })) {
    const [from, to] = [path.join(src, entry.name), path.join(dest, entry.name)];
    if (entry.isDirectory()) copyFolder(from, to);
    else fs.copyFileSync(from, to);
  }
}

/** Remove a link to a folder, never what it points to, before anything deletes recursively here. */
function removeFolderLink(link) {
  if (fs.lstatSync(link, { throwIfNoEntry: false })?.isSymbolicLink()) fs.unlinkSync(link);
}

function linkOrCopy(src, dest) {
  try {
    fs.linkSync(src, dest);
  } catch {
    fs.copyFileSync(src, dest);
  }
}

function readLines(file) {
  if (!fs.existsSync(file)) return [];
  return fs.readFileSync(file, 'utf8').split('\n').filter(Boolean).map((line) => JSON.parse(line));
}

/** The table that the Antigravity app 2.23 keeps, in the part that matters here. */
function writeChatIndex(db, chats) {
  db.exec(`CREATE TABLE conversation_summaries (conversation_id text PRIMARY KEY, title text, preview text, step_count integer,
    last_modified_time datetime, workspace_uris text, status text, project_id text, parent_conversation_id text, nesting_depth integer,
    killed numeric)`);
  const add = db.prepare(`INSERT INTO conversation_summaries VALUES (?, ?, '', ?, ?, ?, 'CASCADE_RUN_STATUS_IDLE', ?, ?, ?, 0)`);
  for (const { id, title, at, folder, steps = 5, parent = '' } of chats) {
    // Antigravity writes a drive as "file:///c%3A/...".
    const uris = folder ? [`file://${pathToFileURL(folder).pathname.replace(/^\/([A-Z]):/, (_, d) => `/${d.toLowerCase()}%3A`)}`] : [];
    add.run(id, title, steps, `${at.replace('T', ' ').replace('Z', '')}.002530482+00:00`, JSON.stringify(uris), 'p', parent, parent ? 1 : 0);
  }
  db.close();
}

/** Find the desktop executable: inside an unpacked release folder, or the newest local build. */
export function findDesktopExe(packageDir) {
  if (packageDir) {
    const exe = path.join(packageDir, IS_WIN ? 'AI-Handoff-MCP.exe' : 'AI-Handoff-MCP');
    if (!fs.existsSync(exe)) throw new Error(`No desktop app in ${packageDir}`);
    return exe;
  }
  const name = IS_WIN ? 'ai-handoff-mcp-app.exe' : 'ai-handoff-mcp-app';
  const found = ['release', 'debug']
    .map((profile) => path.join(REPO_ROOT, 'desktop-rust', 'target', profile, name))
    .filter((p) => fs.existsSync(p))
    .sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs);
  if (found.length === 0) {
    throw new Error('Desktop app not built. Run: cargo build --locked --manifest-path desktop-rust/Cargo.toml');
  }
  return found[0];
}

export class Workspace {
  constructor({ packageDir = null, exe = null } = {}) {
    // A space and a non-ASCII letter in every path, as in many real user folders.
    this.base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'AHM thử ')));
    this.sourceDir = packageDir ? path.resolve(packageDir) : REPO_ROOT;
    this.exe = path.resolve(exe ?? findDesktopExe(packageDir));
    this.apps = [];
    this.clients = [];
    this.children = [];

    // One copy of node_modules above every test app; Node finds it by walking up.
    const modules = path.join(this.sourceDir, 'node_modules');
    this.modules = path.join(this.base, 'node_modules');
    try {
      fs.symlinkSync(modules, this.modules, 'junction');
      fs.accessSync(path.join(this.modules, 'zod', 'package.json'));
    } catch {
      removeFolderLink(this.modules);
      copyFolder(modules, this.modules);
    }

    // Stand-in CLIs go where npm installs global commands, inside a private home folder.
    this.home = path.join(this.base, 'home');
    this.cliBin = IS_WIN
      ? path.join(this.home, 'AppData', 'Roaming', 'npm')
      : path.join(this.home, '.local', 'bin');
    this.cliDir = path.join(this.base, 'fake-cli-out');
    fs.mkdirSync(this.cliBin, { recursive: true });
    fs.mkdirSync(path.join(this.home, 'AppData', 'Local'), { recursive: true });
    fs.mkdirSync(this.cliDir);
    for (const name of ['claude', 'codex', 'agy', 'gemini']) this.installFakeCli(name);

    // Node on its own: its usual folder can hold real CLIs as well. A copy, because Windows does not
    // delete a hard link to a program that is running, and this very program is.
    this.nodeBin = path.join(this.base, 'node-bin');
    fs.mkdirSync(this.nodeBin);
    if (IS_WIN) fs.copyFileSync(process.execPath, path.join(this.nodeBin, 'node.exe'));
    else fs.symlinkSync(process.execPath, path.join(this.nodeBin, 'node'));
  }

  installFakeCli(name) {
    if (IS_WIN) {
      fs.writeFileSync(
        path.join(this.cliBin, `${name}.cmd`),
        `@echo off\r\nchcp 65001 >nul\r\n"${process.execPath}" "${FAKE_CLI}" ${name} %*\r\n`,
      );
      if (name === 'codex') {
        // What npm puts beside its launcher, and what the app calls to pass on a message of several lines.
        const module = path.join(this.cliBin, 'node_modules', '@openai', 'codex');
        fs.mkdirSync(path.join(module, 'bin'), { recursive: true });
        fs.writeFileSync(path.join(module, 'package.json'), '{ "type": "module" }');
        fs.writeFileSync(
          path.join(module, 'bin', 'codex.js'),
          `process.argv.splice(2, 0, 'codex');\nawait import(${JSON.stringify(pathToFileURL(FAKE_CLI).href)});\n`,
        );
      }
    } else {
      const file = path.join(this.cliBin, name);
      fs.writeFileSync(file, `#!/bin/sh\nexec "${process.execPath}" "${FAKE_CLI}" ${name} "$@"\n`);
      fs.chmodSync(file, 0o755);
    }
  }

  removeFakeCli(name) {
    fs.rmSync(path.join(this.cliBin, IS_WIN ? `${name}.cmd` : name), { force: true });
  }

  setCliMode(mode) {
    fs.writeFileSync(path.join(this.cliDir, 'mode.txt'), mode);
  }

  /** The chats that the stand-in Codex knows. */
  setCodexChats(chats) {
    fs.writeFileSync(path.join(this.cliDir, 'chats.json'), JSON.stringify(chats));
  }

  /**
   * Antigravity in the private home folder, as much of it as the app sees: its index of chats, and the
   * helper programs of its plugins, which run while it is open.
   */
  async antigravity(chats) {
    const settings = path.join(this.home, '.gemini');
    const own = path.join(settings, 'antigravity');
    for (const dir of [path.join(settings, 'config'), path.join(own, 'annotations'), path.join(own, 'conversations')]) {
      fs.mkdirSync(dir, { recursive: true });
    }
    for (const { id, title } of chats) {
      fs.writeFileSync(path.join(own, 'annotations', `${id}.pbtxt`), `title: ${JSON.stringify(title)}\n`);
      fs.writeFileSync(path.join(own, 'conversations', `${id}.db`), '');
    }
    const sqlite = await import('node:sqlite').catch(() => null);
    if (sqlite) writeChatIndex(new sqlite.DatabaseSync(path.join(own, 'conversation_summaries.db')), chats);

    const dir = path.join(this.base, 'fake-antigravity');
    fs.mkdirSync(dir);
    const agentApi = path.join(dir, IS_WIN ? 'language_server.exe' : 'language_server');
    if (IS_WIN) {
      // Node.js under this name: called with "agentapi", it runs the script of that name in its folder.
      linkOrCopy(path.join(this.nodeBin, 'node.exe'), agentApi);
      fs.copyFileSync(FAKE_AGENTAPI, path.join(dir, 'agentapi'));
    } else {
      fs.writeFileSync(agentApi, `#!/bin/sh\nexec "${process.execPath}" "${FAKE_AGENTAPI}" "$@"\n`, { mode: 0o755 });
    }
    const know = (more = {}) => fs.writeFileSync(path.join(dir, 'chats.json'), JSON.stringify({ chats: chats.map((c) => c.id), ...more }));
    know();
    return {
      know,
      plugins: path.join(settings, 'config', 'plugins'),
      hasIndex: Boolean(sqlite),
      sent: () => readLines(path.join(dir, 'sent.jsonl')),
      /** Start the sidecar of a plugin as its own sidecar.json says. */
      open: (plugin, sidecar) => {
        const file = path.join(settings, 'config', 'plugins', plugin, 'sidecars', sidecar, 'sidecar.json');
        const { command, args } = JSON.parse(fs.readFileSync(file, 'utf8'));
        const child = spawn(command, args, {
          cwd: dir,
          env: this.childEnv({ ANTIGRAVITY_AGENTAPI_EXE: agentApi, FAKE_AGENTAPI_DIR: dir }),
          stdio: ['ignore', 'pipe', 'pipe'],
          windowsHide: true,
        });
        child.log = '';
        for (const pipe of [child.stdout, child.stderr]) pipe.setEncoding('utf8').on('data', (text) => { child.log += text; });
        this.children.push(child);
        return child;
      },
    };
  }

  cliCalls() {
    return fs
      .readdirSync(this.cliDir)
      .filter((f) => f.startsWith('call-'))
      .sort()
      .map((f) => JSON.parse(fs.readFileSync(path.join(this.cliDir, f), 'utf8')));
  }

  clearCliCalls() {
    for (const f of fs.readdirSync(this.cliDir)) {
      if (f.startsWith('call-')) fs.rmSync(path.join(this.cliDir, f));
    }
    this.setCliMode('ok');
  }

  /**
   * Environment for child processes. The CLIs installed on this computer must stay out of reach, as
   * they would work with the person's own account: PATH holds the stand-ins, Node and the system only,
   * and the home folder is a private one.
   */
  childEnv(extra = {}) {
    const env = {};
    for (const [k, v] of Object.entries(process.env)) {
      if (k === 'PORT' || k.startsWith('MCP_') || /^(PATH|CODEX_HOME)$/i.test(k) || /_(API_KEY|TOKEN)$/i.test(k)) continue;
      env[k] = v;
    }
    const windows = process.env.SystemRoot ?? 'C:\\Windows';
    const system = IS_WIN
      ? [path.join(windows, 'System32'), windows, path.join(windows, 'System32', 'WindowsPowerShell', 'v1.0')]
      : ['/usr/bin', '/bin'];
    env.PATH = [this.cliBin, this.nodeBin, ...system].join(path.delimiter);
    env.FAKE_CLI_DIR = this.cliDir;
    if (IS_WIN) {
      env.USERPROFILE = this.home;
      env.APPDATA = path.join(this.home, 'AppData', 'Roaming');
      env.LOCALAPPDATA = path.join(this.home, 'AppData', 'Local');
    } else {
      env.HOME = this.home;
    }
    return { ...env, ...extra };
  }

  project(name) {
    const dir = path.join(this.base, 'projects', name);
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, `only-in-${name}.txt`), `content of ${name}\n`);
    return dir;
  }

  async app(name = `app${this.apps.length + 1}`, env = {}) {
    const dir = path.join(this.base, name);
    fs.mkdirSync(dir, { recursive: true });
    copyFolder(path.join(this.sourceDir, 'src'), path.join(dir, 'src'));
    fs.copyFileSync(path.join(this.sourceDir, 'package.json'), path.join(dir, 'package.json'));
    linkOrCopy(this.exe, path.join(dir, IS_WIN ? 'AI-Handoff-MCP.exe' : 'AI-Handoff-MCP'));
    // The gnu-ABI build used for cross checks needs the loader DLL beside the exe.
    const loader = path.join(path.dirname(this.exe), 'WebView2Loader.dll');
    if (IS_WIN && fs.existsSync(loader)) linkOrCopy(loader, path.join(dir, 'WebView2Loader.dll'));

    const port = await getFreePort();
    const apiKey = randomBytes(24).toString('base64url');
    const app = new DesktopApp(this, dir, port, apiKey);
    app.writeEnv({ PORT: port, MCP_API_KEY: apiKey, MCP_HOST: '127.0.0.1', ...env });
    this.apps.push(app);
    return app;
  }

  async dispose({ keep = false } = {}) {
    for (const c of this.clients) await c.close().catch(() => {});
    for (const a of this.apps) await a.quit().catch(() => {});
    for (const child of this.children) killTree(child);
    if (keep) {
      console.log(`Kept test folder: ${this.base}`);
      return;
    }
    // The browser processes of the real window can hold their files a little longer than the app.
    for (let i = 0; i < 40; i += 1) {
      try {
        removeFolderLink(this.modules);
        fs.rmSync(this.base, { recursive: true, force: true });
        return;
      } catch {
        await sleep(250);
      }
    }
    console.log(`Could not remove the test folder: ${this.base}`);
  }
}

export function isRunning(pid) {
  try {
    process.kill(pid, 0);
  } catch {
    return false;
  }
  // In a container an ended process can stay listed until somebody collects it.
  return IS_WIN || !/^\d+ \(.*\) Z/s.test(fs.readFileSync(`/proc/${pid}/stat`, 'utf8'));
}

export function killTree(child) {
  if (!child?.pid || child.exitCode !== null || child.signalCode !== null) return;
  if (IS_WIN) spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
  else child.kill('SIGKILL');
}

export class DesktopApp {
  constructor(ws, dir, port, apiKey) {
    this.ws = ws;
    this.dir = dir;
    this.port = port;
    this.apiKey = apiKey;
    this.envFile = path.join(dir, '.env');
    this.dataDir = path.join(dir, 'data');
    this.child = null;
  }

  writeEnv(entries) {
    const lines = Object.entries(entries).map(([k, v]) => `${k}="${v}"`);
    fs.writeFileSync(this.envFile, `${lines.join('\n')}\n`, 'utf8');
  }

  readEnv() {
    const out = {};
    for (const line of fs.readFileSync(this.envFile, 'utf8').split(/\r?\n/)) {
      const m = line.match(/^([A-Z_0-9]+)=(.*)$/);
      if (m) out[m[1]] = m[2].replace(/^"(.*)"$/, '$1').replace(/^'(.*)'$/, '$1');
    }
    return out;
  }

  /** `args: ['--minimized']` starts the real app with its window hidden instead. */
  async start({ env = {}, args = ['--headless'] } = {}) {
    const exe = path.join(this.dir, IS_WIN ? 'AI-Handoff-MCP.exe' : 'AI-Handoff-MCP');
    const lock = path.join(this.dataDir, 'app-instance.json');
    fs.rmSync(lock, { force: true });
    this.log = '';
    this.child = spawn(exe, args, {
      cwd: this.dir,
      env: this.ws.childEnv(env),
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
    this.ws.children.push(this.child);
    const collect = (d) => {
      this.log += d.toString('utf8');
    };
    this.child.stdout.on('data', collect);
    this.child.stderr.on('data', collect);

    const info = await waitFor(
      () => (this.child.exitCode !== null ? { ended: true } : JSON.parse(fs.readFileSync(lock, 'utf8'))),
      { what: 'the desktop app to start', timeoutMs: 30000 },
    );
    assert.ok(!info.ended, `desktop app exited with ${this.child.exitCode}: ${this.log.slice(-600)}`);
    this.apiPort = info.port;
    const page = await httpJson({ port: this.apiPort, reqPath: '/' });
    this.token = page.text.match(/window\.__APP_TOKEN__ = "([^"]+)"/)?.[1];
    assert.ok(this.token, 'the desktop page must carry its per-launch key');
    return this;
  }

  async raw(method, apiPath, body, headers = {}) {
    if (apiPath === '/api/handoff/switch' || apiPath === '/api/pipeline/start') await this.assertOnlyStandInClis();
    return httpJson({
      port: this.apiPort,
      method,
      reqPath: apiPath,
      headers: { 'X-App-Token': this.token, ...headers },
      body,
    });
  }

  async post(apiPath, body = {}) {
    const res = await this.raw('POST', apiPath, body);
    if (res.status !== 200) {
      throw Object.assign(new Error(`POST ${apiPath} → ${res.status}: ${res.text.slice(0, 400)}`), { res });
    }
    return res.json;
  }

  async state() {
    const res = await this.raw('GET', '/api/state');
    assert.equal(res.status, 200, res.text.slice(0, 400));
    return res.json;
  }

  /** Second lock on the door, before anything that starts a CLI: stop if the app has found a real one. */
  async assertOnlyStandInClis() {
    const { cli } = await waitFor(
      async () => {
        const state = await this.state();
        return state.channelsScanned ? state : null;
      },
      { what: 'the app to look for CLIs' },
    );
    const real = cli.tools.filter((t) => t.path && !t.path.toLowerCase().startsWith(this.ws.base.toLowerCase()));
    assert.deepEqual(real.map((t) => t.path), [], 'the app has found real CLIs, so nothing was started');
  }

  /** Wait until the MCP server started by the app answers. */
  waitServer(timeoutMs = 25000) {
    return waitFor(
      async () => {
        const { running, lastError } = await this.state();
        if (lastError) throw new Error(lastError);
        return running.server;
      },
      { what: 'the MCP server to be ready', timeoutMs },
    );
  }

  async health() {
    return (await httpJson({ port: this.port, reqPath: '/health', timeoutMs: 3000 })).json;
  }

  selectProject(dir) {
    return this.post('/api/project/select', { path: dir });
  }

  hubOnDisk() {
    return JSON.parse(fs.readFileSync(path.join(this.dataDir, 'hub.json'), 'utf8'));
  }

  async waitPipeline(timeoutMs = 45000) {
    return waitFor(
      async () => {
        const p = (await this.state()).cli.pipeline;
        return p.status !== 'running' ? p : null;
      },
      { what: 'the CLI run to finish', timeoutMs, everyMs: 120 },
    );
  }

  /** MCP over HTTP, spoken as plain JSON-RPC so the tests see exactly what is on the wire. */
  async mcp({ apiKey = this.apiKey } = {}) {
    let id = 0;
    const rpc = async (method, params) => {
      const res = await httpJson({
        port: this.port,
        method: 'POST',
        reqPath: '/mcp',
        headers: { Authorization: `Bearer ${apiKey}`, Accept: 'application/json, text/event-stream' },
        body: { jsonrpc: '2.0', id: ++id, method, params },
      });
      if (res.status !== 200 || res.json?.error) {
        throw new Error(`MCP ${method} → ${res.status}: ${res.text.slice(0, 300)}`);
      }
      return res.json.result;
    };
    await rpc('initialize', {
      protocolVersion: '2025-03-26',
      capabilities: {},
      clientInfo: { name: 'e2e-http', version: '1.0.0' },
    });
    return this.#wrap({
      listTools: () => rpc('tools/list', {}),
      callTool: (params) => rpc('tools/call', params),
      close: async () => {},
    });
  }

  /** `launch` ({ command, args, cwd }) replaces the usual way to start the server. */
  async mcpStdio({ env = {}, args = [], launch } = {}) {
    const { Client } = await import('@modelcontextprotocol/sdk/client/index.js');
    const { StdioClientTransport } = await import('@modelcontextprotocol/sdk/client/stdio.js');
    const client = new Client({ name: 'e2e-stdio', version: '1.0.0' });
    await client.connect(
      new StdioClientTransport({
        command: process.execPath,
        args: [path.join(this.dir, 'src', 'server.mjs'), '--stdio', '--env-file', this.envFile, ...args],
        ...launch,
        env: this.ws.childEnv(env),
        stderr: 'ignore',
      }),
    );
    return this.#wrap(client);
  }

  #wrap(client) {
    this.ws.clients.push(client);
    return {
      client,
      close: () => client.close(),
      tools: async () => (await client.listTools()).tools.map((t) => t.name),
      /** Call a tool and parse its JSON text. Throws when the tool reports an error. */
      call: async (name, args = {}) => {
        const res = await client.callTool({ name, arguments: args });
        const text = (res.content ?? []).filter((c) => c.type === 'text').map((c) => c.text).join('\n');
        if (res.isError) throw Object.assign(new Error(`${name}: ${text}`), { toolText: text });
        try {
          return JSON.parse(text);
        } catch {
          return text;
        }
      },
    };
  }

  async quit() {
    if (!this.child || this.child.exitCode !== null) return;
    const exited = new Promise((resolve) => this.child.once('exit', resolve));
    await this.post('/api/quit').catch(() => {});
    const ended = await Promise.race([exited.then(() => true), sleep(30000).then(() => false)]);
    if (ended) return;
    killTree(this.child);
    throw new Error(`the desktop app did not end after "Quit". It said: ${this.log.slice(-600) || 'nothing'}`);
  }

  /** End the process without giving it a chance to clean up. */
  async crash() {
    const exited = new Promise((resolve) => this.child.once('exit', resolve));
    if (IS_WIN) spawnSync('taskkill', ['/PID', String(this.child.pid), '/F'], { stdio: 'ignore' });
    else this.child.kill('SIGKILL');
    await exited;
  }
}

export function createRunner({ only = '' } = {}) {
  const results = { passed: 0, failed: [], skipped: 0 };
  async function test(name, fn) {
    if (only && !name.toLowerCase().includes(only.toLowerCase())) return;
    const started = Date.now();
    try {
      await fn();
      results.passed += 1;
      console.log(`  PASS  ${name} (${Date.now() - started} ms)`);
    } catch (err) {
      results.failed.push(name);
      console.error(`  FAIL  ${name}`);
      const lines = String(err?.stack || err).split('\n').slice(0, 12);
      console.error(lines.map((l) => `        ${l}`).join('\n'));
    }
  }
  function skip(name, reason) {
    if (only && !name.toLowerCase().includes(only.toLowerCase())) return;
    results.skipped += 1;
    console.log(`  SKIP  ${name} (${reason})`);
  }
  function finish() {
    console.log(`\nSummary: ${results.passed} passed, ${results.failed.length} failed, ${results.skipped} skipped`);
    if (results.failed.length > 0) process.exitCode = 1;
  }
  return { test, skip, finish, results };
}
