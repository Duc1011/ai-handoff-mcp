/**
 * End-to-end checks: the real desktop app, the real MCP server over HTTP and stdio, one data folder.
 *
 *   node tests/integration.mjs                      use the app built in desktop-rust/target
 *   node tests/integration.mjs --package <folder>   use an unpacked release folder
 *   node tests/integration.mjs --only R4            run only cases whose name contains "R4"
 *   node tests/integration.mjs --window             also start the app once with its real window, hidden
 *   node tests/integration.mjs --keep               keep the temporary folder for inspection
 *
 * Runs in a temporary folder with random ports and stand-in CLIs. The app is started with
 * --headless, which opens no window and never writes the Windows start-up entry.
 */
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { createRunner, httpJson, isRunning, IS_WIN, REPO_ROOT, sleep, waitFor, Workspace } from './helpers/harness.mjs';

function parseArgs(argv) {
  const opts = { packageDir: null, exe: null, only: '', window: false, keep: false };
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--package') opts.packageDir = path.resolve(argv[++i]);
    else if (argv[i] === '--exe') opts.exe = path.resolve(argv[++i]);
    else if (argv[i] === '--only') opts.only = argv[++i] ?? '';
    else if (argv[i] === '--window') opts.window = true;
    else if (argv[i] === '--keep') opts.keep = true;
    else throw new Error(`Unknown option: ${argv[i]}`);
  }
  return opts;
}

const opts = parseArgs(process.argv.slice(2));
const { test, skip, finish } = createRunner(opts);
const ws = new Workspace(opts);

const V1_HISTORY = path.join(REPO_ROOT, 'tests', 'fixtures', 'hub-v1.0.0.json');
const PNG = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Buffer.alloc(32)]);

/** The command Windows would run at sign-in under this app's name. */
function startupEntry() {
  if (!IS_WIN) return '';
  const key = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run';
  return spawnSync('reg', ['query', key, '/v', 'AIHandoffMCP'], { encoding: 'utf8' }).stdout ?? '';
}
const startupBefore = startupEntry();

/** Whether the WebView2 Runtime is installed; the app has no window without it. */
function hasWebView2() {
  const client = 'Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  return ['HKLM\\SOFTWARE\\WOW6432Node', 'HKLM\\SOFTWARE', 'HKCU\\Software'].some((root) => {
    const { stdout } = spawnSync('reg', ['query', `${root}\\${client}`, '/v', 'pv'], { encoding: 'utf8' });
    return /REG_SZ\s+[1-9]/.test(stdout ?? '');
  });
}

/** Hand the project over to an AI's CLI and wait until the stand-in CLI has received the message. */
/** The settings that the page shows for each AI app. Its own function writes them, exactly as it is served. */
async function shownSettings(app, by) {
  const [source] = (await app.raw('GET', '/')).text.match(/ {2}function connectionGuides\([\s\S]*?\n {2}\}\n/);
  const { apiKey } = (await app.state()).config;
  const guides = new Function('state', `${source}; return connectionGuides;`)(await app.state());
  return Object.fromEntries(guides(`http://127.0.0.1:${app.port}/mcp`, apiKey).map((g) => [g[by], g.text]));
}

function readNotifyLog(file) {
  if (!fs.existsSync(file)) return [];
  return fs
    .readFileSync(file, 'utf8')
    .split(/\r?\n/)
    .filter(Boolean)
    .map((line) => JSON.parse(line));
}

/** Build a v1.1.0-shaped (schemaVersion 2) hub.json containing all five task statuses. */
function makeV110Hub(projectDir) {
  const projKey = projectDir.toLowerCase();
  const mkTask = (id, status, extra = {}) => ({
    id,
    title: `Old ${status} task`,
    fromAi: 'claude',
    toAi: 'codex',
    status,
    priority: 'normal',
    summaryDone: `Summary ${status}`,
    filesChanged: [`src/${status}.mjs`],
    nextSteps: '',
    openQuestions: '',
    resultSummary: status === 'done' ? 'Old result summary' : '',
    completedBy: status === 'done' ? 'codex' : '',
    notes: [{ author: 'claude', note: `Note ${status}`, ts: '2026-12-25T10:00:00.000Z' }],
    createdAt: '2026-12-25T09:00:00.000Z',
    updatedAt: '2026-12-25T10:00:00.000Z',
    claimedAt: status === 'in_progress' ? '2026-12-25T09:30:00.000Z' : null,
    completedAt: ['done', 'failed', 'cancelled'].includes(status) ? '2026-12-25T10:00:00.000Z' : null,
    projectDir,
    ...extra,
  });
  return {
    schemaVersion: 2,
    brief: { title: '', goal: '', rules: '', updatedBy: '', updatedAt: null },
    briefs: {
      [projKey]: {
        title: 'v1.1.0 Project',
        goal: 'Upgrade safety check',
        rules: 'Zero spurious notifications',
        updatedBy: 'user',
        updatedAt: '2026-12-25T09:00:00.000Z',
        projectDir,
      },
    },
    tasks: [
      mkTask(1, 'pending'),
      mkTask(2, 'in_progress'),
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
        projectDir,
      },
    },
    checkpoints: [
      {
        id: 'cp-v110-1',
        ai: 'codex',
        projectDir,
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
}

async function handOffToCli(app, targetAi, mode, extra = {}) {
  ws.clearCliCalls();
  ws.setCliMode(mode);
  const res = await app.post('/api/handoff/switch', { targetAi, mode: 'review', instruction: 'Do it', order: ['cli'], ...extra });
  await waitFor(() => ws.cliCalls().length === 1, { what: 'the CLI to receive the message' });
  return res;
}

console.log(`\nDesktop + MCP end-to-end checks`);
console.log(`App:  ${ws.exe}`);
console.log(`Temp: ${ws.base}\n`);

try {
  console.log('The five problems reproduced on v1.0.0');

  await test('R1 desktop and MCP share one history, and interleaved writes keep everything', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('r1-a');
    await app.selectProject(A);
    const mcp = await app.mcp();
    await mcp.call('get_handoff_context', { projectDir: A });

    await app.post('/api/hub/task', { title: 'From desktop', fromAi: 'user', toAi: 'claude' });
    const ctx = await mcp.call('get_handoff_context', { projectDir: A });
    assert.equal(ctx.activeTasks.length, 1, 'MCP must see the task the desktop just created');

    await mcp.call('save_checkpoint', { ai: 'claude', projectDir: A, summary: 'cp via MCP' });
    assert.equal(app.hubOnDisk().tasks.length, 1, 'saving a checkpoint must not drop the desktop task');

    for (let i = 0; i < 8; i += 1) {
      await Promise.all([
        app.post('/api/hub/task', { title: `desktop ${i}`, fromAi: 'user', toAi: 'claude' }),
        mcp.call('handoff_task', { title: `mcp ${i}`, fromAi: 'claude', toAi: 'gemini' }),
      ]);
    }
    const disk = app.hubOnDisk();
    assert.equal(disk.tasks.length, 17);
    assert.equal(new Set(disk.tasks.map((t) => t.id)).size, 17, 'task ids must be unique');
    assert.equal(disk.checkpoints.length, 1);
    const state = await app.state();
    assert.equal(state.hub.tasks.length, 17);
    assert.equal(state.latestCheckpoint?.summary, 'cp via MCP');
    await app.quit();
  });

  await test('R2 switching project leaves access to the new project only', async () => {
    const app = await (await ws.app()).start();
    const [A, B] = [ws.project('r2-a'), ws.project('r2-b')];
    await app.selectProject(A);
    await app.selectProject(B);
    const mcp = await app.mcp();
    const info = await mcp.call('get_platform_info');
    assert.deepEqual(info.allowedRoots, [B]);
    await assert.rejects(
      mcp.call('read_file', { path: path.join(A, 'only-in-r2-a.txt') }),
      /PATH_OUTSIDE_ROOTS/,
      'files of the previous project must be out of reach',
    );
    assert.match(await mcp.call('read_file', { path: path.join(B, 'only-in-r2-b.txt') }), /content of r2-b/);
    await app.quit();
  });

  await test('R3 a project without history never receives another project\'s checkpoint', async () => {
    const app = await (await ws.app()).start();
    const [A, B] = [ws.project('r3-a'), ws.project('r3-b')];
    await app.selectProject(A);
    let mcp = await app.mcp();
    await mcp.call('save_checkpoint', { ai: 'claude', projectDir: A, summary: 'SENTINEL_FROM_A', nextFocus: 'SENTINEL_FROM_A' });
    await app.selectProject(B);
    mcp = await app.mcp();
    const ctx = await mcp.call('get_handoff_context', { projectDir: B });
    assert.equal(ctx.latestCheckpoint, null);
    const state = await app.state();
    assert.equal(state.latestCheckpoint, null);
    ws.clearCliCalls();
    const res = await app.post('/api/handoff/switch', { targetAi: 'claude', mode: 'continue', instruction: '', order: ['cli'] });
    assert.ok(!res.prompt.includes('SENTINEL_FROM_A'), 'the handoff message must not carry data of project A');
    await app.waitPipeline();
    assert.ok(!JSON.stringify(ws.cliCalls()).includes('SENTINEL_FROM_A'));
    await app.quit();
  });

  await test('R4 cleared history stays cleared for every running client and after a restart', async () => {
    const app = await (await ws.app()).start();
    const [A, B] = [ws.project('r4-a'), ws.project('r4-b')];
    await app.selectProject(A);
    let mcp = await app.mcp();
    await mcp.call('save_checkpoint', { ai: 'claude', projectDir: A, summary: 'OLD_A' });
    await app.selectProject(B);
    mcp = await app.mcp();
    const stdio = await app.mcpStdio();
    await stdio.call('get_handoff_context', { projectDir: B });

    await app.post('/api/data/clear');
    assert.equal(app.hubOnDisk().checkpoints.length, 0);
    await mcp.call('save_checkpoint', { ai: 'gemini', projectDir: B, summary: 'NEW_B via HTTP' });
    await stdio.call('save_checkpoint', { ai: 'gemini', projectDir: B, summary: 'NEW_B via stdio' });

    const summaries = () => app.hubOnDisk().checkpoints.map((c) => c.summary);
    assert.deepEqual(summaries(), ['NEW_B via HTTP', 'NEW_B via stdio']);
    await app.quit();
    await app.start();
    assert.equal((await app.state()).latestCheckpoint?.summary, 'NEW_B via stdio');
    assert.deepEqual(summaries(), ['NEW_B via HTTP', 'NEW_B via stdio']);
    await stdio.close();
    await app.quit();
  });

  await test('R5 one handoff to the CLI makes one task and finishes it', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('r5-a');
    await app.selectProject(A);
    ws.clearCliCalls();
    const res = await app.post('/api/handoff/switch', { targetAi: 'chatgpt', mode: 'review', instruction: 'Check R5', order: ['cli'] });
    assert.equal(res.usedChannel, 'cli');
    const run = await app.waitPipeline();
    assert.equal(run.status, 'done');
    assert.equal(ws.cliCalls().length, 1);
    assert.match(ws.cliCalls()[0].prompt, /Check R5/);
    const { tasks } = app.hubOnDisk();
    assert.deepEqual(tasks.map((t) => [t.id, t.status]), [[res.taskId, 'done']]);
    await app.quit();
  });

  console.log('\nHistory');

  await test('desktop, HTTP and two stdio servers can write at the same time', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('many-a');
    await app.selectProject(A);
    const clients = [await app.mcp(), await app.mcpStdio(), await app.mcpStdio()];
    const jobs = [];
    for (let i = 0; i < 12; i += 1) {
      jobs.push(app.post('/api/hub/task', { title: `desktop ${i}`, toAi: 'claude' }));
      clients.forEach((c, n) => {
        jobs.push(c.call('handoff_task', { title: `client ${n} ${i}`, fromAi: 'claude', toAi: 'gemini' }));
        jobs.push(c.call('save_checkpoint', { ai: 'claude', summary: `checkpoint ${n} ${i}` }));
      });
    }
    await Promise.all(jobs);
    const { tasks, checkpoints } = app.hubOnDisk();
    assert.equal(new Set(tasks.map((t) => t.title)).size, 48);
    assert.deepEqual(tasks.map((t) => t.id).sort((a, b) => a - b), Array.from({ length: 48 }, (_, i) => i + 1));
    assert.equal(new Set(checkpoints.map((c) => c.summary)).size, 36);
    const leftovers = fs.readdirSync(app.dataDir).filter((f) => f.endsWith('.tmp'));
    assert.deepEqual(leftovers, [], 'no temporary files are left behind');
    await app.quit();
  });

  await test('an installation of v1.0.0 is upgraded without losing or mixing anything', async () => {
    const app = await ws.app();
    const [A, B] = [ws.project('up-a'), ws.project('up-b')];
    const oldEnv = [
      `PORT=${app.port}`, `MCP_API_KEY=${app.apiKey}`, 'MCP_NO_AUTH=false', `MCP_ACTIVE_PROJECT="${A}"`,
      `MCP_ALLOWED_ROOTS="${A},${B},${ws.home}"`, 'MCP_ENABLE_SHELL=true', 'MCP_AUTOSTART_INITIALIZED=true', '',
    ].join('\n');
    fs.writeFileSync(app.envFile, oldEnv);
    fs.mkdirSync(app.dataDir, { recursive: true });
    fs.copyFileSync(V1_HISTORY, path.join(app.dataDir, 'hub.json'));
    await app.start();
    await app.waitServer();

    const backups = path.join(app.dataDir, 'backups');
    const copy = path.join(backups, fs.readdirSync(backups)[0], 'hub.json');
    assert.equal(fs.readFileSync(copy, 'utf8'), fs.readFileSync(V1_HISTORY, 'utf8'));
    const envCopy = fs.readdirSync(app.dir).find((f) => f.startsWith('.env.backup.'));
    assert.equal(fs.readFileSync(path.join(app.dir, envCopy), 'utf8'), oldEnv);

    const state = await app.state();
    assert.deepEqual(state.config.allowedRoots, [A]);
    assert.deepEqual(state.config.recentProjects, [A, B, ws.home]);
    assert.equal(state.config.shellEnabled, false);
    assert.equal(state.config.apiKey, app.apiKey);
    assert.deepEqual(state.upgradeNotice.removedRoots, [B, ws.home]);
    assert.equal(state.upgradeNotice.shellDisabled, true);
    assert.deepEqual(state.hub.unassigned, { tasks: 2, checkpoints: 1, notes: 1, brief: 1 });
    assert.equal(state.hub.tasks.length, 0);

    const mcp = await app.mcp();
    const before = await mcp.call('get_handoff_context', { projectDir: A });
    assert.deepEqual([before.activeTasks, before.latestCheckpoint, before.sharedNotes], [[], null, []]);
    assert.match(before.notice, /5 older record/);
    await assert.rejects(mcp.call('claim_task', { id: 2, ai: 'chatgpt' }), /TASK_UNASSIGNED/);

    const { records } = (await app.raw('GET', '/api/hub/unassigned')).json;
    assert.equal(records.length, 5);
    const picked = records.map(({ kind, id }) => ({ kind, id }));
    const elsewhere = path.join(path.dirname(A), 'another');
    assert.equal((await app.raw('POST', '/api/hub/assign', { records: picked, projectDir: elsewhere })).status, 409);
    assert.equal((await app.post('/api/hub/assign', { records: picked, projectDir: A })).assigned, 5);
    const after = await mcp.call('get_handoff_context', { projectDir: A });
    assert.deepEqual(after.activeTasks.map((t) => [t.id, t.title]), [[2, 'Viết module lưu trữ']]);
    assert.equal(after.brief.title, 'Dự án mẫu');
    assert.equal(after.latestCheckpoint.summary, 'Checkpoint không ghi dự án');
    assert.equal(after.notice, undefined);

    await app.post('/api/notice/dismiss');
    await app.quit();
    await app.start();
    assert.equal((await app.state()).upgradeNotice, null);
    assert.equal(fs.readdirSync(backups).length, 1, 'upgraded only once');
    await app.quit();
  });

  await test('a damaged history is reported everywhere, never overwritten, and can be restored', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('damaged-a');
    await app.selectProject(A);
    const [mcp, stdio] = [await app.mcp(), await app.mcpStdio()];
    await mcp.call('save_checkpoint', { ai: 'claude', summary: 'last good state' });

    const file = path.join(app.dataDir, 'hub.json');
    fs.writeFileSync(file, '{"tasks": [');
    for (const client of [mcp, stdio]) {
      await assert.rejects(client.call('get_handoff_context'), /HUB_DATA_INVALID/);
      await assert.rejects(client.call('save_checkpoint', { ai: 'claude', summary: 'x' }), /HUB_DATA_INVALID/);
    }
    const task = await app.raw('POST', '/api/hub/task', { title: 'x', toAi: 'claude' });
    assert.equal(task.status, 500);
    ws.clearCliCalls();
    const handoff = await app.raw('POST', '/api/handoff/switch', { targetAi: 'claude', order: ['cli'] });
    assert.equal(handoff.status, 500, 'a handoff that cannot be recorded does not start');
    assert.equal(ws.cliCalls().length, 0);
    assert.equal(fs.readFileSync(file, 'utf8'), '{"tasks": [');
    const state = await app.state();
    assert.equal(state.hubDamaged, true);
    assert.match(await mcp.call('read_file', { path: path.join(A, 'only-in-damaged-a.txt') }), /content of/, 'file tools keep working');

    await app.post('/api/hub/restore');
    assert.equal((await stdio.call('get_handoff_context')).latestCheckpoint.summary, 'last good state');
    assert.equal((await app.state()).hubError, null);
    await stdio.close();
    await app.quit();
  });

  await test('clearing one project leaves the other project and the audit log alone', async () => {
    const app = await (await ws.app()).start();
    const [A, B] = [ws.project('clear-a'), ws.project('clear-b')];
    await app.selectProject(A);
    const stdio = await app.mcpStdio();
    await stdio.call('save_checkpoint', { ai: 'claude', summary: 'of A' });
    await app.selectProject(B);
    await stdio.call('save_checkpoint', { ai: 'claude', summary: 'of B' });
    // The question in the window was about A, and meanwhile B was opened.
    const stale = await app.raw('POST', '/api/data/clear', { scope: 'project', projectDir: A });
    assert.deepEqual([stale.status, app.hubOnDisk().checkpoints.length], [409, 2], stale.text);
    await app.post('/api/data/clear', { scope: 'project', projectDir: B });
    assert.deepEqual(app.hubOnDisk().checkpoints.map((c) => c.summary), ['of A']);
    assert.equal((await stdio.call('get_handoff_context')).latestCheckpoint, null);
    assert.ok((await app.state()).audit.length > 0);
    await app.selectProject(A);
    assert.equal((await stdio.call('get_handoff_context')).latestCheckpoint.summary, 'of A');
    await stdio.close();
    await app.quit();
  });

  await test('MCP_DATA_DIR moves the history for the desktop app and every server', async () => {
    const app = await ws.app('datadir', { MCP_DATA_DIR: './kho dữ liệu/../kho' });
    app.dataDir = path.join(app.dir, 'kho');
    await app.start();
    const A = ws.project('datadir-a');
    await app.selectProject(A);
    const [mcp, stdio] = [await app.mcp(), await app.mcpStdio()];
    await app.post('/api/hub/task', { title: 'desktop', toAi: 'claude' });
    await mcp.call('handoff_task', { title: 'http', fromAi: 'x', toAi: 'claude' });
    await stdio.call('handoff_task', { title: 'stdio', fromAi: 'x', toAi: 'claude' });
    assert.deepEqual(app.hubOnDisk().tasks.map((t) => t.title), ['desktop', 'http', 'stdio']);
    assert.equal((await app.state()).hub.tasks.length, 3);
    assert.equal(fs.existsSync(path.join(app.dir, 'data')), false);
    assert.match(app.readEnv().MCP_DATA_DIR, /kho/, 'the setting survives a save');
    await stdio.close();
    await app.quit();
  });

  console.log('\nAccess');

  await test('an open stdio client follows project switches and permission changes at once', async () => {
    const app = await (await ws.app()).start();
    const [A, B, extra] = [ws.project('live-a'), ws.project('live-b'), ws.project('live-extra')];
    await app.selectProject(A);
    const stdio = await app.mcpStdio();
    const read = (dir) => stdio.call('read_file', { path: path.join(dir, `only-in-${path.basename(dir)}.txt`) });
    const run = () => stdio.call('run_command', { command: 'echo shell-works', ...(IS_WIN ? { shell: 'cmd' } : {}) });
    await read(A);
    await assert.rejects(read(extra), /PATH_OUTSIDE_ROOTS/);
    await assert.rejects(run(), /disabled/, 'the shell is off until the user turns it on');

    await app.post('/api/config', { extraRoots: [extra], shellEnabled: true });
    await read(extra);
    assert.match((await run()).stdout, /shell-works/);
    assert.deepEqual((await app.state()).config.allowedRoots, [A, extra]);

    const switched = await app.selectProject(B);
    assert.deepEqual(switched.removedExtraRoots, [extra]);
    await read(B);
    await assert.rejects(read(A), /PATH_OUTSIDE_ROOTS/);
    await assert.rejects(read(extra), /PATH_OUTSIDE_ROOTS/, 'folders granted for the previous project are dropped');
    await assert.rejects(stdio.call('get_handoff_context', { projectDir: A }), /PROJECT_NOT_OPEN/);
    await app.post('/api/config', { shellEnabled: false });
    await assert.rejects(run(), /disabled/);
    await stdio.close();
    await app.quit();
  });

  await test('the settings shown for each AI app connect it to the open project', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('settings-a');
    await app.selectProject(A);
    const url = `http://127.0.0.1:${app.port}/mcp`;

    const text = await shownSettings(app, 'title');

    // Claude Desktop starts the server itself, from a folder of its own. Its file takes no URL.
    const claude = JSON.parse(text['Claude Desktop']).mcpServers['ai-handoff'];
    assert.deepEqual(Object.keys(claude), ['command', 'args']);
    const stdio = await app.mcpStdio({ launch: { ...claude, cwd: ws.home } });
    assert.equal((await stdio.call('get_handoff_context')).project, A);

    // The others connect to the URL, which each of them reads from another key.
    for (const [title, root, key] of [['Gemini CLI', 'mcpServers', 'httpUrl'], ['Antigravity', 'mcpServers', 'serverUrl'], ['Cursor', 'mcpServers', 'url'], ['VS Code', 'servers', 'url']]) {
      const server = JSON.parse(text[title])[root]['ai-handoff'];
      assert.deepEqual([server[key], server.headers], [url, { Authorization: `Bearer ${app.apiKey}` }], title);
    }
    assert.equal(
      text['ChatGPT / Codex'],
      `[mcp_servers.ai-handoff]\nurl = "${url}"\nhttp_headers = { Authorization = "Bearer ${app.apiKey}" }`,
    );
    assert.equal((await (await app.mcp()).call('get_handoff_context')).project, A);
    await stdio.close();
    await app.quit();
  });

  await test('one click connects each AI app and changes nothing else in its settings', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('connect-a');
    await app.selectProject(A);
    const [home, roaming] = [ws.home, path.join(ws.home, 'AppData', 'Roaming')];
    const settings = {
      claude: [path.join(roaming, 'Claude', 'claude_desktop_config.json'), '{\n  "scale": 1.5,\n  "mcpServers": { "other": { "command": "x" } }\n}\n'],
      codex: [path.join(home, '.codex', 'config.toml'), 'model = "gpt" # mine\n\n[mcp_servers.other]\ncommand = "x"\n'],
      antigravity: [path.join(home, '.gemini', 'config', 'mcp_config.json'), '{\r\n  // mine\r\n  "mcpServers": {}\r\n}\r\n'],
      'gemini-cli': [path.join(home, '.gemini', 'settings.json'), '{"theme": "tối"}'],
      cursor: [path.join(home, '.cursor', 'mcp.json'), ''],
      vscode: [path.join(roaming, 'Code', 'User', 'mcp.json'), '{"servers": {}, "inputs": []}'],
    };
    const ids = Object.keys(settings);
    const states = async () => {
      const { connections } = (await app.raw('GET', '/api/connections')).json;
      return Object.fromEntries(connections.map((c) => [c.id, c.state]));
    };
    const all = (state) => Object.fromEntries(ids.map((id) => [id, state]));
    try {
      assert.deepEqual(await states(), all('absent'));
      await assert.rejects(app.post('/api/connections/connect', { id: 'cursor' }), /Không thấy Cursor/);
      for (const [file, before] of Object.values(settings)) {
        fs.mkdirSync(path.dirname(file), { recursive: true });
        fs.writeFileSync(file, before);
      }
      assert.deepEqual(await states(), all('missing'));

      const shown = await shownSettings(app, 'id');
      const written = {};
      for (const id of ids) {
        const [file, before] = settings[id];
        const res = await app.post('/api/connections/connect', { id });
        assert.deepEqual(res.written.files, [file]);
        assert.equal(fs.readFileSync(res.written.backups[0], 'utf8'), before, `${id}: the old settings are kept`);
        const after = fs.readFileSync(file, 'utf8');
        if (id === 'codex') {
          assert.equal(after, `${before}\n${shown.codex}\n`);
          continue;
        }
        // The same entry as the one shown for pasting by hand, beside what was there before.
        const [root] = Object.keys(JSON.parse(shown[id]));
        const plain = (text) => JSON.parse(text.replace('// mine', '') || '{}');
        written[id] = JSON.parse(shown[id])[root]['ai-handoff'];
        const expected = plain(before);
        expected[root] = { ...expected[root], 'ai-handoff': written[id] };
        assert.deepEqual(plain(after), expected, id);
      }
      assert.ok(fs.readFileSync(settings.antigravity[0], 'utf8').startsWith('{\r\n  // mine\r\n'));
      assert.deepEqual(await states(), all('connected'));
      assert.deepEqual((await app.post('/api/connections/connect', { id: 'vscode' })).written.files, [], 'nothing left to do');

      // What was written really leads to the open project.
      const stdio = await app.mcpStdio({ launch: { ...written.claude, cwd: ws.home } });
      assert.equal((await stdio.call('get_handoff_context')).project, A);
      await stdio.close();

      // A new key leaves the ones that use it behind, until they are connected again.
      await app.post('/api/keys/regenerate');
      assert.deepEqual(await states(), { ...all('outdated'), claude: 'connected' });
      await app.post('/api/connections/connect', { id: 'antigravity' });
      const { serverUrl, headers } = JSON.parse(fs.readFileSync(settings.antigravity[0], 'utf8').replace('// mine', '')).mcpServers['ai-handoff'];
      const { port, pathname } = new URL(serverUrl);
      const list = { jsonrpc: '2.0', id: 1, method: 'tools/list', params: {} };
      const accept = { Accept: 'application/json, text/event-stream' };
      const answer = await httpJson({ port, method: 'POST', reqPath: pathname, headers: { ...headers, ...accept }, body: list });
      assert.equal(answer.status, 200, answer.text.slice(0, 200));
    } finally {
      for (const name of ['.codex', '.gemini', '.cursor']) fs.rmSync(path.join(home, name), { recursive: true, force: true });
      for (const name of ['Claude', 'Code']) fs.rmSync(path.join(roaming, name), { recursive: true, force: true });
    }
    await app.quit();
  });

  await test('file tools cannot reach the app\'s own data when the project contains it', async () => {
    const app = await (await ws.app()).start();
    await app.selectProject(app.dir);
    const mcp = await app.mcp();
    await mcp.call('save_checkpoint', { ai: 'claude', summary: 'private' });
    for (const file of ['.env', 'data/hub.json', 'data/HANDOFF.md', 'data/audit.jsonl']) {
      await assert.rejects(mcp.call('read_file', { path: path.join(app.dir, file) }), /PATH_DENIED/, file);
      if (IS_WIN) await assert.rejects(mcp.call('read_file', { path: `${path.join(app.dir, file)}::$DATA` }), /INVALID_PATH/, file);
    }

    // Settings are read again before every call, so replacing .env would give the AI any right it wants.
    const env = fs.readFileSync(path.join(app.dir, '.env'), 'utf8');
    const forged = path.join(app.dir, 'forged');
    await mcp.call('write_file', { path: path.join(forged, '.env'), content: env.replace('MCP_ENABLE_SHELL=false', 'MCP_ENABLE_SHELL=true') });
    await mcp.call('copy', { source: forged, destination: app.dir, overwrite: true });
    assert.equal(fs.readFileSync(path.join(app.dir, '.env'), 'utf8'), env);
    await assert.rejects(mcp.call('run_command', { command: 'echo hi' }), /SHELL_DISABLED|disabled/i);
    await app.quit();
  });

  await test('pictures the AI could not open are reported and left out of the message', async () => {
    const app = await (await ws.app()).start();
    const [A, B] = [ws.project('img-a'), ws.project('img-b')];
    await app.selectProject(A);
    const [inside, outside, fake] = [path.join(A, 'in.png'), path.join(B, 'out.png'), path.join(A, 'fake.png')];
    fs.writeFileSync(inside, PNG);
    fs.writeFileSync(outside, PNG);
    fs.writeFileSync(fake, 'text');
    const { images } = await app.post('/api/images/check', { paths: [inside, outside, fake] });
    assert.deepEqual(images.map((i) => i.problem !== null), [false, true, true]);
    const res = await handOffToCli(app, 'claude', 'ok', { imagePaths: [inside, outside, fake] });
    assert.ok(res.prompt.includes(inside) && !res.prompt.includes(outside) && !res.prompt.includes(fake));
    assert.equal(res.skippedImages.length, 2);
    assert.deepEqual((await app.state()).config.allowedRoots, [A], 'access is not widened for a picture');
    await app.waitPipeline();
    await app.quit();
  });

  await test('pasted images stay in the selected project and reach the actual CLI prompt and read_image', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('paste-a');
    const B = ws.project('paste-b');
    await app.selectProject(A);
    const data = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';
    const dest = path.join(A, '.ai-handoff-images');
    const paste = (body) => app.raw('POST', '/api/images/paste', body);
    assert.equal((await paste({ data })).status, 400);
    assert.equal((await paste({ projectDir: B, data })).status, 409);
    assert.equal((await paste({ projectDir: A, data: 'not base64' })).status, 400);
    assert.equal((await paste({ projectDir: A, data: 'dGV4dA==' })).status, 415);
    const big = Buffer.alloc(10 * 1024 * 1024 + 1);
    PNG.copy(big);
    assert.equal((await paste({ projectDir: A, data: big.toString('base64') })).status, 413);
    assert.ok(!fs.existsSync(dest));
    const saved = await app.post('/api/images/paste', { projectDir: A, data, path: path.join(B, 'ignored.jpg') });
    assert.equal(path.dirname(saved.path), dest);
    assert.match(path.basename(saved.path), /^paste-[a-zA-Z0-9_-]+\.png$/);
    assert.equal(fs.readFileSync(saved.path, 'base64'), data);
    assert.equal(fs.readFileSync(path.join(dest, '.gitignore'), 'utf8').trim(), '*');
    const second = await app.post('/api/images/paste', { projectDir: A, data: big.subarray(0, -1).toString('base64') });
    assert.notEqual(second.path, saved.path);
    assert.equal(fs.statSync(second.path).size, 10 * 1024 * 1024);
    const sent = await handOffToCli(app, 'claude', 'ok', { projectDir: A, imagePaths: [saved.path] });
    await app.waitPipeline();
    assert.ok(ws.cliCalls()[0].prompt.includes(saved.path));
    assert.deepEqual(sent.skippedImages, []);
    const stateAfterPaste = await app.state();
    assert.ok(
      !stateAfterPaste.projectContext.changedFiles.some((f) => f.path.includes('.ai-handoff-images')),
      'pasted images must be excluded from projectContext.changedFiles',
    );
    const pasteTask = app.hubOnDisk().tasks.find((t) => t.id === sent.taskId);
    assert.ok(
      pasteTask.filesChanged.includes(saved.path) && !pasteTask.filesChanged.includes(second.path),
      'task.filesChanged should keep explicitly attached images but exclude unattached .ai-handoff-images files',
    );
    const { json } = await httpJson({
      port: app.port, method: 'POST', reqPath: '/mcp',
      headers: { Authorization: 'Bearer ' + app.apiKey, Accept: 'application/json, text/event-stream' },
      body: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'read_image', arguments: { path: saved.path } } },
    });
    assert.equal(json.result.content[0].type, 'image');
    assert.equal(json.result.content[0].data, data);

    // JPEG, GIF89a, and WebP paste + read_image
    const formats = [
      ['jpg', 'image/jpeg', Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01])],
      ['gif', 'image/gif', Buffer.from('GIF89a\x01\x00\x01\x00\x00\x00\x00;', 'latin1')],
      ['webp', 'image/webp', Buffer.concat([Buffer.from('RIFF\x10\x00\x00\x00WEBPVP8 ', 'latin1'), Buffer.alloc(8)])],
    ];
    for (const [ext, mime, buf] of formats) {
      const b64 = buf.toString('base64');
      const fmtSaved = await app.post('/api/images/paste', { projectDir: A, data: b64 });
      assert.match(path.basename(fmtSaved.path), new RegExp(`^paste-[a-zA-Z0-9_-]+\\.${ext}$`));
      const fmtRes = await httpJson({
        port: app.port, method: 'POST', reqPath: '/mcp',
        headers: { Authorization: 'Bearer ' + app.apiKey, Accept: 'application/json, text/event-stream' },
        body: { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'read_image', arguments: { path: fmtSaved.path } } },
      });
      assert.equal(fmtRes.json.result.content[0].type, 'image', ext);
      assert.equal(fmtRes.json.result.content[0].mimeType, mime, ext);
      assert.equal(fmtRes.json.result.content[0].data, b64, ext);
    }

    await app.post('/api/config', { deniedPaths: [dest] });
    assert.equal((await paste({ projectDir: A, data })).status, 403);
    await app.selectProject(B);
    assert.equal((await paste({ projectDir: A, data })).status, 409);
    const other = path.join(B, '.ai-handoff-images');
    fs.mkdirSync(other);
    assert.equal((await paste({ projectDir: B, data })).status, 403);
    assert.deepEqual(fs.readdirSync(other), []);

    // Tampered .gitignore (!= "*\n") must fail closed with 403.
    fs.writeFileSync(path.join(other, '.gitignore'), '# custom rules\n');
    assert.equal((await paste({ projectDir: B, data })).status, 403);
    assert.deepEqual(fs.readdirSync(other), ['.gitignore']);

    // Symlink/junction .ai-handoff-images pointing outside must fail closed with 403.
    const C = ws.project('paste-c');
    await app.selectProject(C);
    const linkDest = path.join(C, '.ai-handoff-images');
    const linkTarget = path.join(ws.base, 'paste-link-target');
    fs.mkdirSync(linkTarget, { recursive: true });
    let linked = true;
    try {
      fs.symlinkSync(linkTarget, linkDest, IS_WIN ? 'junction' : 'dir');
    } catch (err) {
      if (err && (err.code === 'EPERM' || err.code === 'ENOTSUP')) {
        linked = false;
      } else {
        throw err;
      }
    }
    if (linked) {
      assert.equal((await paste({ projectDir: C, data })).status, 403);
      assert.deepEqual(fs.readdirSync(linkTarget), []);
    }
    assert.deepEqual((await app.state()).config.allowedRoots, [C]);
    await app.quit();
  });

  await test('the dashboard shows data only after signing in with a one-time ticket', async () => {
    const app = await (await ws.app()).start();
    await app.selectProject(ws.project('dash-a'));
    await app.post('/api/hub/task', { title: 'DASHBOARD_SECRET', toAi: 'claude' });
    const at = (reqPath, options = {}) => httpJson({ port: app.port, reqPath, ...options });
    const page = await at('/dashboard');
    assert.equal(page.status, 200);
    assert.ok(!page.text.includes('DASHBOARD_SECRET'));
    assert.equal((await at('/api/dashboard')).status, 401);

    const { url } = await app.post('/api/dashboard/open');
    const ticket = new URL(url).hash.replace('#ticket=', '');
    const signIn = () => at('/api/dashboard/session', { method: 'POST', body: { ticket } });
    const { session } = (await signIn()).json;
    const data = await at('/api/dashboard', { headers: { 'X-Dashboard-Session': session } });
    assert.ok(data.text.includes('DASHBOARD_SECRET'));
    assert.equal((await signIn()).status, 401, 'a ticket works once');
    await app.quit();
  });

  await test('the desktop page and API refuse other websites', async () => {
    const app = await (await ws.app()).start();
    const ask = (reqPath, headers) => httpJson({ port: app.apiPort, reqPath, headers });
    assert.equal((await ask('/', { Host: 'evil.example' })).status, 403, 'a domain pointed at 127.0.0.1');
    assert.equal((await ask('/api/state', {})).status, 403, 'no key');
    assert.equal((await ask('/api/state', { 'X-App-Token': app.token, 'X-Forwarded-For': '1.2.3.4' })).status, 403);
    assert.equal((await ask('/api/state', { 'X-App-Token': app.token })).status, 200);
    await app.quit();
  });

  console.log('\nTasks and processes');

  await test('a CLI that fails closes its task, and its output stays out of the audit log', async () => {
    const app = await (await ws.app()).start();
    await app.selectProject(ws.project('fail-a'));
    const res = await handOffToCli(app, 'gemini', 'fail');
    assert.equal((await app.waitPipeline()).status, 'failed');
    const { tasks } = app.hubOnDisk();
    assert.deepEqual(tasks.map((t) => [t.id, t.status]), [[res.taskId, 'failed']]);
    assert.match(tasks[0].notes.at(-1).note, /thoát với mã 3/);
    const audit = fs.readFileSync(path.join(app.dataDir, 'audit.jsonl'), 'utf8');
    assert.ok(audit.includes('pipeline_step') && !audit.includes('SENTINEL_CLI_OUTPUT') && !audit.includes('Do it'));
    await app.quit();
  });

  await test('stopping the CLI cancels its task; quitting the app does too', async () => {
    const app = await (await ws.app()).start();
    await app.selectProject(ws.project('stop-a'));
    const first = await handOffToCli(app, 'claude', 'hang');
    await app.post('/api/pipeline/stop');
    await waitFor(() => app.hubOnDisk().tasks[0].status === 'cancelled', { what: 'the task to be cancelled' });
    const second = await handOffToCli(app, 'claude', 'hang');
    await app.quit();
    assert.deepEqual(app.hubOnDisk().tasks.map((t) => [t.id, t.status]), [[first.taskId, 'cancelled'], [second.taskId, 'cancelled']]);
  });

  await test('Antigravity CLI gets the message as JSON, and its own words decide how the task ends', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('agy-a');
    await app.selectProject(A);
    const mcp = await app.mcp();
    await mcp.call('set_project_brief', { projectDir: A, rules: 'RULE_FOR_ALL' });

    const first = await handOffToCli(app, 'gemini', 'ok');
    assert.equal((await app.waitPipeline()).status, 'done');
    assert.match(first.message, /Antigravity CLI/);
    const [call] = ws.cliCalls();
    assert.equal(call.name, 'agy', 'preferred over the older Gemini CLI');
    for (const part of ['Do it', A, 'RULE_FOR_ALL']) assert.ok(call.prompt.includes(part), part);
    // An MCP call can need a permission that nobody is there to give, and then its answer is lost.
    assert.ok(!call.prompt.includes('get_handoff_context') && !call.prompt.includes('complete_task'));
    assert.equal(call.args[call.args.indexOf('--add-dir') + 1], A);
    assert.ok(!call.args.includes('--dangerously-skip-permissions'));
    const { logs } = (await app.state()).cli.pipeline;
    for (const shown of ['reads the project.', '▸ run_command: git status']) assert.ok(logs.some((l) => l.endsWith(shown)), shown);
    assert.ok(!logs.some((l) => l.includes('step_update')), 'the log shows text, not JSON');

    const lastTask = () => app.hubOnDisk().tasks.at(-1);
    assert.deepEqual([lastTask().status, lastTask().resultSummary], ['done', 'FAKE_CLI agy finished SENTINEL_CLI_OUTPUT']);
    // agy calls the first of these a success, with exit code 0.
    for (const [mode, expected] of [
      ['refused', /cần bạn duyệt: RunCommand.*agy --conversation 0/],
      ['signed-out', /chưa đăng nhập.*agy login/],
      ['old', /quá cũ.*agy update/],
      ['fail', /thoát với mã 3.*model failed/],
    ]) {
      ws.setCliMode(mode);
      await app.post('/api/handoff/switch', { targetAi: 'gemini', instruction: 'Do it', order: ['cli'] });
      assert.equal((await app.waitPipeline()).status, 'failed', mode);
      assert.equal(lastTask().status, 'failed', mode);
      assert.match(lastTask().notes.at(-1).note, expected);
    }
    await app.quit();
  });

  await test('without Antigravity CLI the card runs Gemini CLI, and says that Google retired it', async () => {
    const app = await ws.app();
    ws.removeFakeCli('agy');
    try {
      await app.start();
      await app.selectProject(ws.project('gemini-a'));
      const res = await handOffToCli(app, 'gemini', 'fail');
      assert.match(res.message, /Gemini CLI/);
      assert.equal((await app.waitPipeline()).status, 'failed');
      assert.equal(ws.cliCalls()[0].name, 'gemini');
      assert.match(app.hubOnDisk().tasks[0].notes.at(-1).note, /thoát với mã 3.*hãy cài Antigravity CLI/);
      const card = (await app.state()).channels.find((c) => c.id === 'gemini');
      assert.ok(card.cli.available && /hãy cài Antigravity CLI/.test(card.cli.detail));
    } finally {
      ws.installFakeCli('agy');
    }
    await app.quit();
  });

  await test('a handoff goes straight into the chosen Codex chat, and only there', async () => {
    const app = await (await ws.app()).start();
    const [A, B] = [ws.project('chat-a'), ws.project('chat-b')];
    const id = (n) => `019e60fc-0518-7c21-9596-980fe972250${n}`;
    const chat = (n, cwd, more = {}) => ({ id: id(n), name: null, preview: '', cwd, updatedAt: 1798100000 + n, parentThreadId: null, ephemeral: false, ...more });
    ws.setCodexChats([
      chat(1, A, { name: 'Sửa lỗi đăng nhập' }),
      chat(2, path.join(A, 'src'), { preview: 'Dòng đầu\ndòng hai' }),
      chat(3, B, { name: 'Dự án khác' }),
      chat(4, A, { name: 'Của AI con', parentThreadId: id(1) }),
    ]);
    ws.clearCliCalls();
    await app.selectProject(A);
    await app.waitServer();

    const { chats, newChat, problem } = await app.post('/api/chats', { ai: 'chatgpt' });
    assert.deepEqual(chats.map((c) => [c.id, c.title, c.folder, c.here]), [
      [id(3), 'Dự án khác', B, false],
      [id(2), 'Dòng đầu', path.join(A, 'src'), true],
      [id(1), 'Sửa lỗi đăng nhập', A, true],
    ]);
    assert.deepEqual([newChat, problem, chats[2].updatedAt], [false, null, '2026-12-24T08:13:21Z']);
    assert.deepEqual((await app.post('/api/chats', { ai: 'claude' })).chats, []);
    const brief = await app.post('/api/chats', { ai: 'chatgpt', list: false });
    assert.deepEqual([brief.listed, brief.chats, brief.projectDir], [false, [], A], 'the list only when it is needed');

    // A window that still shows another project must not send this one's work.
    const stale = await app.raw('POST', '/api/handoff/switch', { targetAi: 'chatgpt', chat: id(1), instruction: 'x', projectDir: B });
    assert.deepEqual([stale.status, /đã đổi sang chat-a/.test(stale.text)], [409, true], stale.text);
    const steps = [{ ai: 'codex', instruction: 'x' }];
    assert.equal((await app.raw('POST', '/api/pipeline/start', { workingDir: A, goal: 'x', steps, projectDir: B })).status, 409);
    assert.deepEqual(ws.cliCalls(), []);

    const instruction = 'Sửa "lỗi" đăng nhập & 100% %PATH%\ndòng hai';
    const res = await app.post('/api/handoff/switch', { targetAi: 'chatgpt', mode: 'custom', instruction, chat: id(1), chatTitle: 'Sửa lỗi đăng nhập', projectDir: A });
    assert.deepEqual([res.ok, res.unsure, res.usedChannel, res.pipelineStarted], [true, false, 'chat', false], JSON.stringify(res));
    assert.match(res.message, /“Sửa lỗi đăng nhập”/);
    const [call, ...others] = ws.cliCalls();
    assert.deepEqual([call.args, call.prompt, others], [['queue', id(1)], res.prompt, []], 'the whole message, once');
    assert.ok(call.prompt.includes(instruction) && call.prompt.includes(`Task bàn giao: #${res.taskId}`));
    assert.ok(/làm đúng yêu cầu cụ thể/.test(call.prompt) && !/review/i.test(call.prompt), 'nothing else is asked for');

    // The AI in that chat finds the task open, and the log says what happened without the content.
    const mcp = await app.mcp();
    const { activeTasks } = await mcp.call('get_handoff_context', { projectDir: A });
    assert.deepEqual(activeTasks.map((t) => [t.id, t.status, t.nextSteps]), [[res.taskId, 'pending', instruction]]);
    const { audit } = await app.state();
    const entry = audit.find((e) => e.tool === 'send_to_chat');
    assert.deepEqual([entry.ok, entry.args], [true, { ai: 'chatgpt', chat: id(1), taskId: res.taskId, projectDir: A }]);
    assert.ok(!JSON.stringify(audit).includes('dòng hai'));
    await app.quit();
  });

  await test('a message that did not reach the chosen chat starts nothing else', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('chat-refused');
    const id = '019e60fc-0518-7c21-9596-980fe9722501';
    await app.selectProject(A);
    ws.clearCliCalls();
    const send = (more) => app.post('/api/handoff/switch', { targetAi: 'chatgpt', mode: 'review', instruction: 'x', chat: id, ...more });

    ws.setCodexChats([]);
    const gone = await send({ chatTitle: 'Chat cũ' });
    assert.deepEqual([gone.ok, gone.usedChannel, gone.attempts.map((a) => a.channel)], [false, null, ['chat', 'app']]);
    assert.match(gone.message, /^Chưa gửi được vào chat “Chat cũ”: không còn thấy chat này/);
    ws.setCodexChats([{ id, name: 'Có', cwd: A, updatedAt: 1 }]);
    ws.setCliMode('old');
    assert.match((await send()).message, /cần từ bản 0\.149/);
    ws.setCliMode('ok');
    assert.match((await send({ targetAi: 'gemini' })).message, /chưa bật gửi thẳng vào chat Antigravity/);
    assert.deepEqual(ws.cliCalls(), [], 'no CLI may take over what was meant for a chat');
    const tasks = app.hubOnDisk().tasks;
    assert.deepEqual(tasks.map((t) => t.status), ['failed', 'failed', 'failed']);
    assert.match(tasks[0].notes.at(-1).note, /không còn thấy chat này/);

    for (const [targetAi, chat] of [['chatgpt', '--last'], ['chatgpt', '../x'], ['claude', id], ['gemini', 'new']]) {
      const res = await app.raw('POST', '/api/handoff/switch', { targetAi, chat, instruction: 'x' });
      assert.equal(res.status, 400, `${targetAi} ${chat}: ${res.text}`);
    }
    assert.equal(app.hubOnDisk().tasks.length, 3, 'a wrong request makes no task');
    // A new chat is a way to open the app, so without the app the CLI takes over as usual.
    const fresh = await send({ targetAi: 'claude', chat: 'new' });
    assert.deepEqual([fresh.usedChannel, fresh.attempts.map((a) => a.channel)], ['cli', ['app', 'cli']]);
    await app.waitPipeline();
    await app.quit();
  });

  await test('a handoff goes into the chosen Antigravity chat through a plugin that the user turns on', async () => {
    const app = await (await ws.app()).start();
    const [A, B] = [ws.project('agy-chat-a'), ws.project('agy-chat-b')];
    const id = (n) => `11111111-2222-4333-8444-00000000000${n}`;
    await app.selectProject(A);
    const listed = () => app.post('/api/chats', { ai: 'gemini' });
    assert.equal((await listed()).courier, 'absent');
    const refused = await app.raw('POST', '/api/courier', { on: true });
    assert.deepEqual([refused.status, /Không thấy Antigravity/.test(refused.text)], [409, true]);

    const antigravity = await ws.antigravity([
      { id: id(1), title: 'Phân tích dữ liệu', at: '2026-12-24T01:00:00Z', folder: A },
      { id: id(2), title: 'Dự án khác', at: '2026-12-24T02:00:00Z', folder: B },
      { id: id(3), title: 'Của AI con', at: '2026-12-24T03:00:00Z', folder: A, parent: id(1) },
      { id: id(4), title: 'Chưa có tin nào', at: '2026-12-24T04:00:00Z', folder: A, steps: 0 },
    ]);
    const kept = path.join(ws.home, '.gemini', 'config', 'config.json');
    fs.writeFileSync(kept, '{ "sidecars": { "mine": { "enabled": true } } }');
    assert.deepEqual([(await listed()).courier, fs.existsSync(antigravity.plugins)], ['off', false], 'nothing is installed unasked');
    assert.equal((await app.post('/api/courier', { on: true })).courier, 'asleep');
    assert.deepEqual([(await listed()).chats, (await app.raw('GET', '/api/connections')).json.courier], [[], 'asleep']);

    const courier = antigravity.open('ai-handoff-mcp', 'courier');
    await waitFor(async () => (await listed()).courier === 'ready', { what: 'the courier to sign on' });
    const { chats, problem } = await listed();
    assert.equal(problem, null);
    if (antigravity.hasIndex) {
      assert.deepEqual(chats.map((c) => [c.id, c.title, c.folder, c.here]), [[id(2), 'Dự án khác', B, false], [id(1), 'Phân tích dữ liệu', A, true]]);
    } else {
      assert.ok(chats.some((c) => c.id === id(1) && c.title === 'Phân tích dữ liệu' && !c.here), 'without node:sqlite: titles only');
    }

    const send = (chat, instruction) => app.post('/api/handoff/switch', { targetAi: 'gemini', mode: 'review', instruction, chat, chatTitle: 'X' });
    const text = 'Xem "file" này & 100%\n\\cuối\\ dòng \\"';
    const res = await send(id(1), text);
    assert.deepEqual([res.ok, res.usedChannel], [true, 'chat'], JSON.stringify(res));
    assert.deepEqual(antigravity.sent(), [{ chat: id(1), text: res.prompt, asUser: true }]);
    assert.ok(res.prompt.includes(text));

    const unknown = await send(id(9), 'x');
    assert.deepEqual([unknown.ok, /không gửi|not found/.test(unknown.message)], [false, true], unknown.message);
    antigravity.know({ flags: false });
    assert.equal((await send(id(1), 'bản cũ')).ok, true);
    assert.deepEqual(antigravity.sent().map((m) => m.asUser), [true, false], 'an older version does not know the flag');

    // Without an answer nobody can tell, so the app neither claims success nor tries another way.
    antigravity.know({ flags: true, silent: true });
    const silent = await send(id(1), 'im lặng');
    assert.deepEqual([silent.ok, silent.unsure, silent.usedChannel, silent.attempts.map((a) => a.channel)], [false, true, null, ['chat']]);
    assert.match(silent.message, /^Chưa chắc lời nhắn đã tới chat “X”.*xem chat đó trước khi gửi lại/);
    assert.equal(app.hubOnDisk().tasks.at(-1).status, 'pending', 'the AI can still take it');

    // No AI may write to a chat by itself, and turning it off ends the courier and leaves no trace.
    const mcp = await app.mcp();
    await assert.rejects(mcp.call('write_file', { path: path.join(app.dataDir, 'courier', 'inbox', 'x.json'), content: '{}' }));
    assert.ok(!(await mcp.tools()).some((name) => /chat|send/.test(name)));
    assert.equal((await app.post('/api/courier', { on: false })).courier, 'off');
    await waitFor(() => courier.exitCode !== null, { what: 'the courier to end' });
    assert.equal(courier.exitCode, 0, courier.log);
    await waitFor(() => !fs.existsSync(path.join(antigravity.plugins, 'ai-handoff-mcp')), { what: 'the plugin folder to go' });
    assert.equal(fs.readFileSync(kept, 'utf8'), '{ "sidecars": { "mine": { "enabled": true } } }');
    await app.quit();
  });

  await test('a handoff that no channel accepts is closed with the reason', async () => {
    const app = await (await ws.app()).start();
    await app.selectProject(ws.project('nochannel-a'));
    for (const name of ['agy', 'gemini']) ws.removeFakeCli(name);
    try {
      const res = await app.post('/api/handoff/switch', { targetAi: 'gemini', order: ['app', 'cli'] });
      assert.deepEqual([res.ok, res.usedChannel, res.attempts.length], [false, null, 2]);
      assert.ok(res.prompt.includes(`#${res.taskId}`), 'the message can still be sent by hand');
      const [task] = app.hubOnDisk().tasks;
      assert.equal(task.status, 'failed');
      assert.match(task.notes.at(-1).note, /Không mở được kênh nào.*Không tìm thấy Antigravity CLI \(agy\)/);
      const mcp = await app.mcp();
      assert.equal((await mcp.call('claim_task', { id: res.taskId, ai: 'gemini' })).status, 'in_progress', 'an AI can still take it');
    } finally {
      for (const name of ['agy', 'gemini']) ws.installFakeCli(name);
    }
    await app.quit();
  });

  await test('after a crash the leftover server is replaced and the interrupted task is closed', async () => {
    const app = await (await ws.app()).start();
    await app.selectProject(ws.project('crash-a'));
    const res = await handOffToCli(app, 'claude', 'hang');
    const old = await app.health();
    await app.crash();
    process.kill(ws.cliCalls()[0].pid);
    assert.equal((await app.health()).pid, old.pid, 'the server outlived the app');

    await app.start();
    await app.waitServer();
    const now = await app.health();
    assert.notEqual(now.pid, old.pid);
    assert.equal(isRunning(old.pid), false, 'the old server is gone');
    const task = app.hubOnDisk().tasks.find((t) => t.id === res.taskId);
    assert.equal(task.status, 'failed');
    assert.match(task.notes.at(-1).note, /đóng khi CLI còn đang chạy/);
    await app.quit();
  });

  await test('a busy port is reported, the project stays selected, and retry works', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('busy-a');
    const other = net.createServer().listen(app.port, '127.0.0.1');
    await new Promise((resolve) => other.once('listening', resolve));
    const res = await app.selectProject(A);
    assert.deepEqual([res.activeProject, res.serverReady], [A, false]);
    assert.match(res.serverError, new RegExp(`${app.port} đang bận`));
    assert.ok(other.listening, 'the other program is left alone');
    const state = await app.state();
    assert.deepEqual([state.projectRequired, state.running.server], [false, false]);
    await new Promise((resolve) => other.close(resolve));
    await app.post('/api/server/restart');
    assert.equal((await app.state()).running.server, true);
    await app.quit();
  });

  await test('a server that ends by itself is reported, and can be started again', async () => {
    const app = await (await ws.app()).start();
    await app.selectProject(ws.project('died-a'));
    process.kill((await app.health()).pid);
    // Ask all the time, like the window does.
    const state = await waitFor(
      async () => {
        const now = await app.state();
        return now.lastError ? now : null;
      },
      { what: 'the app to notice', everyMs: 5 },
    );
    assert.match(state.lastError, /dừng đột ngột/);
    assert.equal(state.running.server, false);
    await app.post('/api/server/restart');
    const after = await app.state();
    assert.deepEqual([after.running.server, after.lastError], [true, '']);
    await app.quit();
  });

  await test('the server of another installation is never stopped', async () => {
    const [one, two] = [await ws.app(), await ws.app()];
    await one.start();
    await one.selectProject(ws.project('two-installs'));
    const { pid } = await one.health();
    two.writeEnv({ ...two.readEnv(), PORT: one.port });
    await two.start();
    const res = await two.selectProject(ws.project('two-installs'));
    assert.equal(res.serverReady, false);
    assert.equal((await one.health()).pid, pid);
    await two.quit();
    await one.quit();
  });

  console.log('\nNotifications and task closing (v1.2.0)');

  await test('each task notifies once when completed or failed', async () => {
    const app = await ws.app();
    const notifyLog = path.join(app.dir, 'notify.jsonl');
    await app.start({ env: { AI_HANDOFF_TEST_NOTIFY_LOG: notifyLog } });
    const A = ws.project('notify-once');
    await app.selectProject(A);
    const mcp = await app.mcp();

    const { task: doneTask } = await app.post('/api/hub/task', { title: 'Finish report', fromAi: 'user', toAi: 'claude' });
    await mcp.call('complete_task', {
      id: doneTask.id,
      completedBy: 'claude',
      projectDir: A,
      resultSummary: 'Report completed cleanly',
      filesChanged: ['report.md'],
    });
    const failedRes = await handOffToCli(app, 'gemini', 'fail');
    assert.equal((await app.waitPipeline()).status, 'failed');

    const events = await waitFor(
      () => {
        const list = readNotifyLog(notifyLog);
        return list.length >= 2 ? list : null;
      },
      { what: 'done and failed notifications', timeoutMs: 12000 },
    );
    assert.equal(events.length, 2);
    const doneEvent = events.find((e) => e.taskId === doneTask.id);
    const failEvent = events.find((e) => e.taskId === failedRes.taskId);
    assert.equal(doneEvent?.status, 'done');
    assert.equal(doneEvent?.projectDir, A);
    assert.match(doneEvent?.body ?? '', /Report completed cleanly/);
    assert.equal(failEvent?.status, 'failed');
    assert.equal(failEvent?.projectDir, A);

    // Force hub.json mtime/size to change and let another poll cycle run: still exactly one per task.
    await app.post('/api/hub/task', { title: 'Unrelated pending task', fromAi: 'user', toAi: 'claude' });
    await sleep(2600);
    assert.equal(readNotifyLog(notifyLog).length, 2, 'must not re-notify already emitted tasks');
    await app.quit();
  });

  await test('restarting the app does not re-notify already completed or failed tasks', async () => {
    const app = await ws.app();
    const notifyLog = path.join(app.dir, 'notify.jsonl');
    const notifyEnv = { AI_HANDOFF_TEST_NOTIFY_LOG: notifyLog };
    await app.start({ env: notifyEnv });
    const A = ws.project('notify-restart');
    await app.selectProject(A);
    const mcp = await app.mcp();

    const { task: doneTask } = await app.post('/api/hub/task', { title: 'Done before restart', fromAi: 'user', toAi: 'claude' });
    await mcp.call('complete_task', { id: doneTask.id, completedBy: 'claude', projectDir: A, resultSummary: 'Saved' });
    await handOffToCli(app, 'gemini', 'fail');
    assert.equal((await app.waitPipeline()).status, 'failed');
    await waitFor(() => readNotifyLog(notifyLog).length === 2, { what: 'initial notifications', timeoutMs: 12000 });

    await app.quit();
    await app.start({ env: notifyEnv });
    await app.waitServer();
    // Mutate hub.json to force the watcher to read it after restart.
    await app.post('/api/hub/task', { title: 'Pending after restart', fromAi: 'user', toAi: 'claude' });
    await sleep(2600);
    assert.equal(readNotifyLog(notifyLog).length, 2, 'restart must not re-notify historical done/failed tasks');
    await app.quit();
  });

  await test('closing a task marks it cancelled, skips notification, and excludes it from done stats', async () => {
    const app = await ws.app();
    const notifyLog = path.join(app.dir, 'notify.jsonl');
    await app.start({ env: { AI_HANDOFF_TEST_NOTIFY_LOG: notifyLog } });
    const A = ws.project('task-close');
    await app.selectProject(A);

    const { task } = await app.post('/api/hub/task', { title: 'Close me', fromAi: 'user', toAi: 'codex' });
    const closed = await app.post('/api/hub/task/close', { id: task.id, projectDir: A, reason: 'No longer needed' });
    assert.equal(closed.ok, true);
    assert.equal(closed.task.status, 'cancelled');

    const diskTask = app.hubOnDisk().tasks.find((t) => t.id === task.id);
    assert.equal(diskTask.status, 'cancelled');
    const state = await app.state();
    assert.equal(state.hub.stats.done, 0);
    assert.equal(state.hub.stats.cancelled, 1);

    await app.post('/api/hub/task', { title: 'Trigger poll', fromAi: 'user', toAi: 'claude' });
    await sleep(2600);
    assert.deepEqual(readNotifyLog(notifyLog), [], 'closing a task must never notify');
    await app.quit();
  });

  await test('complete_task after user close preserves resultSummary and filesChanged without reopening', async () => {
    const app = await ws.app();
    const notifyLog = path.join(app.dir, 'notify.jsonl');
    await app.start({ env: { AI_HANDOFF_TEST_NOTIFY_LOG: notifyLog } });
    const A = ws.project('close-then-complete');
    await app.selectProject(A);
    const mcp = await app.mcp();

    const { task } = await app.post('/api/hub/task', { title: 'Late finish', fromAi: 'user', toAi: 'claude' });
    await app.post('/api/hub/task/close', { id: task.id, projectDir: A, reason: 'User stopped waiting' });

    const completed = await mcp.call('complete_task', {
      id: task.id,
      completedBy: 'claude',
      projectDir: A,
      resultSummary: 'Late AI output summary',
      filesChanged: ['src/late.mjs', 'src/extra.mjs'],
    });
    assert.equal(completed.keptClosed, true);
    assert.equal(completed.followUpTask, null);
    assert.equal(completed.task.status, 'cancelled');
    assert.match(completed.task.resultSummary, /Late AI output summary/);
    assert.deepEqual(completed.task.filesChanged, ['src/late.mjs', 'src/extra.mjs']);

    const diskTask = app.hubOnDisk().tasks.find((t) => t.id === task.id);
    assert.equal(diskTask.status, 'cancelled');
    assert.match(diskTask.resultSummary, /Late AI output summary/);
    assert.deepEqual(diskTask.filesChanged, ['src/late.mjs', 'src/extra.mjs']);
    assert.ok(diskTask.notes.some((n) => n.note === 'Kết quả gửi sau khi task đã đóng.'));
    const state = await app.state();
    assert.equal(state.hub.stats.done, 0);
    assert.equal(state.hub.stats.cancelled, 1);

    await sleep(2600);
    assert.deepEqual(readNotifyLog(notifyLog), [], 'late completion of a closed task must not notify');
    await app.quit();
  });

  await test('mismatched close returns 409; notify/open sets pendingOpenTask without switching project and ack clears it', async () => {
    const app = await (await ws.app()).start();
    const [A, B] = [ws.project('notify-proj-a'), ws.project('notify-proj-b')];
    await app.selectProject(A);

    const { task } = await app.post('/api/hub/task', { title: 'Scoped task', fromAi: 'user', toAi: 'claude' });
    const staleClose = await app.raw('POST', '/api/hub/task/close', { id: task.id, projectDir: B });
    assert.equal(staleClose.status, 409, staleClose.text);
    assert.equal(app.hubOnDisk().tasks.find((t) => t.id === task.id).status, 'pending');

    const opened = await app.raw('POST', '/api/notify/open', { taskId: task.id, projectDir: B });
    assert.equal(opened.status, 200, opened.text);
    assert.equal(opened.json.ok, true);
    assert.equal(typeof opened.json.eventId, 'number');

    const afterOpen = await app.state();
    assert.deepEqual(afterOpen.pendingOpenTask, { eventId: opened.json.eventId, id: task.id, projectDir: B });
    assert.equal(afterOpen.config.activeProject, A, 'notify/open must not auto-switch the active project');

    const acked = await app.post('/api/notify/ack', {});
    assert.equal(acked.ok, true);
    assert.equal((await app.state()).pendingOpenTask, null);
    await app.quit();
  });

  await test('loading a v1.1.0 hub.json fixture works seamlessly with zero notifications for old tasks', async () => {
    const app = await ws.app();
    const A = ws.project('fixture-v110');
    const notifyLog = path.join(app.dir, 'notify.jsonl');
    fs.mkdirSync(app.dataDir, { recursive: true });
    fs.writeFileSync(path.join(app.dataDir, 'hub.json'), JSON.stringify(makeV110Hub(A), null, 2), 'utf8');
    // Pre-existing v1.1.0 .env without MCP_NOTIFICATIONS key.
    app.writeEnv({ PORT: app.port, MCP_API_KEY: app.apiKey, MCP_HOST: '127.0.0.1', MCP_ACTIVE_PROJECT: A });

    await app.start({ env: { AI_HANDOFF_TEST_NOTIFY_LOG: notifyLog } });
    await app.waitServer();

    const pkgVersion = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'package.json'), 'utf8')).version;
    assert.equal((await app.health()).version, pkgVersion);
    const state = await app.state();
    assert.equal(state.notificationsEnabled, true);
    assert.equal(state.config.notificationsEnabled, true);
    assert.equal(state.hub.tasks.length, 5);
    assert.deepEqual(
      [state.hub.stats.pending, state.hub.stats.in_progress, state.hub.stats.done, state.hub.stats.failed, state.hub.stats.cancelled],
      [1, 1, 1, 1, 1],
    );

    const mcp = await app.mcp();
    const ctx = await mcp.call('get_handoff_context', { projectDir: A });
    assert.equal(ctx.brief.title, 'v1.1.0 Project');
    assert.equal(ctx.latestCheckpoint.id, 'cp-v110-1');

    // Mutate hub.json to force a watcher poll pass.
    await app.post('/api/hub/task', { title: 'Post-upgrade task', fromAi: 'user', toAi: 'claude' });
    await sleep(2600);
    assert.deepEqual(readNotifyLog(notifyLog), [], 'old v1.1.0 tasks must never fire notifications');
    await app.quit();
  });

  await test('toggling notifications off suppresses notifications and persists across restart', async () => {
    const app = await ws.app();
    const notifyLog = path.join(app.dir, 'notify.jsonl');
    const notifyEnv = { AI_HANDOFF_TEST_NOTIFY_LOG: notifyLog };
    await app.start({ env: notifyEnv });
    const A = ws.project('notify-toggle');
    await app.selectProject(A);

    const offRes = await app.post('/api/notifications', { enabled: false });
    assert.equal(offRes.ok, true);
    assert.equal(offRes.notificationsEnabled, false);
    let state = await app.state();
    assert.equal(state.notificationsEnabled, false);
    assert.equal(state.config.notificationsEnabled, false);

    let mcp = await app.mcp();
    const { task: mutedTask } = await app.post('/api/hub/task', { title: 'While muted', fromAi: 'user', toAi: 'claude' });
    await mcp.call('complete_task', { id: mutedTask.id, completedBy: 'claude', projectDir: A, resultSummary: 'Silent done' });
    await sleep(2600);
    assert.deepEqual(readNotifyLog(notifyLog), [], 'muted notifications must suppress delivery');

    await app.quit();
    await app.start({ env: notifyEnv });
    await app.waitServer();
    state = await app.state();
    assert.equal(state.notificationsEnabled, false, 'disabled preference must persist across restart');
    assert.equal(state.config.notificationsEnabled, false);
    assert.equal(app.readEnv().MCP_NOTIFICATIONS, 'false');

    // Re-enabling must not flood tasks that finished while muted, but new completions must notify.
    const onRes = await app.post('/api/notifications', { enabled: true });
    assert.equal(onRes.notificationsEnabled, true);
    await app.post('/api/hub/task', { title: 'Force poll after unmute', fromAi: 'user', toAi: 'claude' });
    await sleep(2600);
    assert.deepEqual(readNotifyLog(notifyLog), [], 're-enabling must not retroactively notify muted tasks');

    mcp = await app.mcp();
    const { task: liveTask } = await app.post('/api/hub/task', { title: 'After unmute', fromAi: 'user', toAi: 'claude' });
    await mcp.call('complete_task', { id: liveTask.id, completedBy: 'claude', projectDir: A, resultSummary: 'Live toast' });
    const events = await waitFor(
      () => {
        const list = readNotifyLog(notifyLog);
        return list.length >= 1 ? list : null;
      },
      { what: 'notification after re-enabling', timeoutMs: 12000 },
    );
    assert.equal(events.length, 1);
    assert.equal(events[0].taskId, liveTask.id);
    assert.equal(events[0].status, 'done');
    await app.quit();
  });

  await test('clean Git repo handoff labels HEAD commit files clearly and omits them from task filesChanged', async () => {
    const whereGit = spawnSync(IS_WIN ? 'where' : 'which', ['git'], { encoding: 'utf8' });
    const gitExe = (whereGit.stdout || '').split(/\r?\n/).map((s) => s.trim()).find(Boolean);
    assert.ok(gitExe, 'git executable must be available for this test');
    const gitDir = path.dirname(gitExe);
    const app = await (await ws.app()).start({
      env: { PATH: [ws.childEnv().PATH, gitDir].join(path.delimiter) },
    });
    const repo = ws.project('clean-git-repo');
    const git = (...args) => {
      const r = spawnSync('git', args, { cwd: repo, encoding: 'utf8' });
      assert.equal(r.status, 0, `git ${args.join(' ')} failed: ${r.stderr || r.stdout}`);
      return (r.stdout || '').trim();
    };
    git('init');
    git('config', 'user.email', 'test@example.com');
    git('config', 'user.name', 'Test User');
    fs.writeFileSync(path.join(repo, 'committed.txt'), 'hello committed world\n', 'utf8');
    git('add', '.');
    git('commit', '-m', 'Initial commit');
    assert.equal(git('status', '--porcelain'), '');

    await app.selectProject(repo);
    const res = await handOffToCli(app, 'claude', 'ok', { instruction: 'Check clean repo' });
    await app.waitPipeline();
    assert.match(res.prompt, /File trong commit mới nhất/);
    assert.doesNotMatch(res.prompt, /File vừa thay đổi/);
    assert.doesNotMatch(res.prompt, /## File thay đổi/);
    const task = app.hubOnDisk().tasks.find((t) => t.id === res.taskId);
    assert.ok(task, 'handoff task should be recorded');
    assert.deepEqual(task.filesChanged, [], 'old committed files must not be saved as uncommitted task changes');
    await app.quit();
  });

  await test('closing a missing task returns 404 and closing another project task returns 409 without suppressing its notification', async () => {
    const app = await ws.app();
    const notifyLog = path.join(app.dir, 'notify.jsonl');
    await app.start({ env: { AI_HANDOFF_TEST_NOTIFY_LOG: notifyLog } });
    const [A, B] = [ws.project('close-own-a'), ws.project('close-own-b')];
    await app.selectProject(A);
    const { task: taskA } = await app.post('/api/hub/task', { title: 'Task in A', fromAi: 'user', toAi: 'claude' });

    await app.selectProject(B);
    const missing = await app.raw('POST', '/api/hub/task/close', { id: 999999, projectDir: B });
    assert.equal(missing.status, 404, missing.text);

    const wrongProject = await app.raw('POST', '/api/hub/task/close', { id: taskA.id, projectDir: B });
    assert.equal(wrongProject.status, 409, wrongProject.text);
    assert.equal(app.hubOnDisk().tasks.find((t) => t.id === taskA.id).status, 'pending');

    // Failed close must not have suppressed taskA's notification when it actually completes.
    await app.selectProject(A);
    const mcp = await app.mcp();
    await mcp.call('complete_task', {
      id: taskA.id,
      completedBy: 'claude',
      projectDir: A,
      resultSummary: 'Completed after rejected close',
    });
    const events = await waitFor(
      () => {
        const list = readNotifyLog(notifyLog);
        return list.some((e) => e.taskId === taskA.id) ? list : null;
      },
      { what: 'notification for taskA after rejected close', timeoutMs: 12000 },
    );
    assert.equal(events.filter((e) => e.taskId === taskA.id).length, 1);
    await app.quit();
  });

  await test('closing a task while its CLI is running requires stopCli and stops the CLI before closing', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('close-running-cli');
    await app.selectProject(A);

    const res = await handOffToCli(app, 'claude', 'hang');
    await waitFor(async () => (await app.state()).cli.pipeline.status === 'running', { what: 'pipeline to enter running state' });

    const refused = await app.raw('POST', '/api/hub/task/close', { id: res.taskId, projectDir: A });
    assert.equal(refused.status, 409, refused.text);
    assert.match(refused.text, /đang chạy CLI/);
    assert.equal((await app.state()).cli.pipeline.status, 'running', 'pipeline must stay running without stopCli');

    const closed = await app.raw('POST', '/api/hub/task/close', {
      id: res.taskId,
      projectDir: A,
      stopCli: true,
      reason: 'User stopped running CLI',
    });
    assert.equal(closed.status, 200, closed.text);
    assert.equal(closed.json.ok, true);
    assert.equal(closed.json.stoppedCli, true);
    assert.equal(closed.json.task.status, 'cancelled');

    const afterPipeline = await waitFor(
      async () => {
        const st = (await app.state()).cli.pipeline.status;
        return st !== 'running' ? st : null;
      },
      { what: 'pipeline to stop after close with stopCli', timeoutMs: 10000 },
    );
    assert.notEqual(afterPipeline, 'running');
    await app.quit();
  });

  await test('package-lock.json version matches package.json version', async () => {
    const pkg = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'package.json'), 'utf8'));
    const lock = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'package-lock.json'), 'utf8'));
    assert.equal(lock.version, pkg.version);
    assert.equal(lock.packages?.['']?.version, pkg.version);
  });

  await test('switching language to English persists MCP_LANG=en and localizes notifications, CLI stdin, agy warning, and feedback', async () => {
    const app = await ws.app();
    const notifyLog = path.join(app.dir, 'notify-en.jsonl');
    const notifyEnv = { AI_HANDOFF_TEST_NOTIFY_LOG: notifyLog };
    await app.start({ env: notifyEnv });
    const A = ws.project('lang-en-proj');
    await app.selectProject(A);

    const initial = await app.state();
    assert.equal(initial.language, 'vi');
    assert.equal(initial.config.language, 'vi');

    const switched = await app.post('/api/language', { language: 'en' });
    assert.equal(switched.ok, true);
    assert.equal(switched.language, 'en');
    assert.equal(app.readEnv().MCP_LANG, 'en');
    let state = await app.state();
    assert.equal(state.language, 'en');
    assert.equal(state.config.language, 'en');

    // Empty / invalid POST /api/language and POST /api/config must return 400 and never reset language or partially write port.
    const portBefore = (await app.state()).config.port;
    for (const bad of [{}, { language: '' }, { language: 'fr' }, { language: 123 }]) {
      const res = await app.raw('POST', '/api/language', bad);
      assert.equal(res.status, 400, `expected 400 from /api/language for ${JSON.stringify(bad)}, got ${res.status}`);
    }
    for (const bad of [
      { language: '' },
      { language: '   ' },
      { language: 'fr' },
      { language: 123 },
      { port: portBefore + 1, language: 'fr' },
    ]) {
      const res = await app.raw('POST', '/api/config', bad);
      assert.equal(res.status, 400, `expected 400 from /api/config for ${JSON.stringify(bad)}, got ${res.status}`);
    }
    assert.equal((await app.state()).language, 'en');
    assert.equal((await app.state()).config.port, portBefore, 'failed /api/config must not partially write port');
    assert.equal(app.readEnv().MCP_LANG, 'en');

    // Image check errors must be localized to English in EN mode.
    const outsideImg = path.join(ws.project('lang-en-outside'), 'out.png');
    const fakeImg = path.join(A, 'fake.png');
    const missingImg = path.join(A, 'missing.png');
    fs.writeFileSync(outsideImg, PNG);
    fs.writeFileSync(fakeImg, 'not an image');
    const { images: checkedEn } = await app.post('/api/images/check', { paths: [outsideImg, fakeImg, missingImg] });
    assert.deepEqual(
      checkedEn.map((i) => i.problem),
      ['outside project folder', 'not a valid PNG, JPEG, GIF, or WebP image', 'file not found'],
    );

    // Claude handoff: prompt, delivery feedback, attempts.reason AND actual CLI stdin must be English.
    const enHandoff = await handOffToCli(app, 'claude', 'ok', { instruction: 'Check English prompt' });
    await app.waitPipeline();
    assert.match(enHandoff.prompt, /^\[Handoff to Claude — Local MCP\] Task: /);
    assert.match(enHandoff.prompt, /Project:/);
    assert.match(enHandoff.prompt, new RegExp(`projectDir="${A.replace(/\\/g, '\\\\')}"`));
    assert.match(enHandoff.prompt, new RegExp(`taskId=${enHandoff.taskId}`));
    assert.match(enHandoff.message, /^Running /);
    assert.doesNotMatch(enHandoff.message, /Đang chạy ngầm/);
    assert.equal(enHandoff.attempts[0]?.reason, 'opened');
    const claudeCall = ws.cliCalls()[0];
    assert.ok(claudeCall, 'expected fake Claude CLI call');
    assert.match(claudeCall.prompt, /STEP 1\/1 \(CLAUDE\)/);
    assert.match(claudeCall.prompt, /Working directory:/);
    assert.match(claudeCall.prompt, /Overall goal:/);
    assert.match(claudeCall.prompt, /Instruction for this step:/);
    assert.doesNotMatch(claudeCall.prompt, /BƯỚC 1\/1|Thư mục làm việc|Mục tiêu tổng thể|Nhiệm vụ riêng cho bước này|bước cuối cùng/);

    // Antigravity (agy) handoff with autoApprove=false must use English non-auto-approve warning.
    await handOffToCli(app, 'gemini', 'ok', { instruction: 'Inspect safely', autoApprove: false });
    await app.waitPipeline();
    const agyCall = ws.cliCalls()[0];
    assert.ok(agyCall, 'expected fake agy CLI call');
    assert.match(agyCall.prompt, /Note: this run has no interactive permission approver/);
    assert.doesNotMatch(agyCall.prompt, /Lưu ý:/);

    // English CLI failure and agy refusal messages must be English (preserving raw CLI output/commands).
    await handOffToCli(app, 'claude', 'fail', { instruction: 'Trigger failure in English' });
    const failedRun = await app.waitPipeline();
    assert.equal(failedRun.status, 'failed');
    assert.match(failedRun.error, /^Step 1\/1 \(claude\) exited with code 3\./);
    assert.doesNotMatch(failedRun.error, /Bước 1\/1|thoát với mã/);

    await handOffToCli(app, 'gemini', 'refused', { instruction: 'Trigger agy refusal in English', autoApprove: false });
    const refusedRun = await app.waitPipeline();
    assert.equal(refusedRun.status, 'failed');
    assert.match(refusedRun.error, /Antigravity CLI stopped because your approval is required:/);
    assert.match(refusedRun.error, /To approve and continue, open PowerShell in the project folder and run: agy --conversation /);
    assert.doesNotMatch(refusedRun.error, /dừng lại vì cần bạn duyệt|Để tự duyệt và làm tiếp/);

    // Multi-step pipeline in English: both steps must receive English boilerplate on stdin.
    ws.clearCliCalls();
    await app.post('/api/pipeline/start', {
      workingDir: A,
      projectDir: A,
      goal: 'Verify English 2-step pipeline',
      steps: [
        { ai: 'claude', instruction: 'Step one plan' },
        { ai: 'codex', instruction: 'Step two implement' },
      ],
      maxSteps: 2,
      stepTimeoutSec: 60,
      autoApprove: true,
    });
    assert.equal((await app.waitPipeline()).status, 'done');
    const plCalls = ws.cliCalls();
    assert.equal(plCalls.length, 2);
    assert.match(plCalls[0].prompt, /STEP 1\/2 \(CLAUDE\)/);
    assert.match(plCalls[0].prompt, /to hand off to the next step\./);
    assert.doesNotMatch(plCalls[0].prompt, /BƯỚC |bước kế tiếp/);
    assert.match(plCalls[1].prompt, /STEP 2\/2 \(CODEX\)/);
    assert.match(plCalls[1].prompt, /Handoff from previous step \(claude\):/);
    assert.match(plCalls[1].prompt, /This is the final step\./);
    assert.doesNotMatch(plCalls[1].prompt, /BƯỚC |Bàn giao từ bước trước|bước cuối cùng/);

    const mcp = await app.mcp();
    const { task } = await app.post('/api/hub/task', { title: 'English toast check', fromAi: 'user', toAi: 'codex' });
    await mcp.call('complete_task', { id: task.id, completedBy: 'codex', projectDir: A, resultSummary: 'All green' });
    const events = await waitFor(
      () => {
        const list = readNotifyLog(notifyLog);
        return list.some((e) => e.taskId === task.id) ? list : null;
      },
      { what: 'English notification', timeoutMs: 12000 },
    );
    const toast = events.find((e) => e.taskId === task.id);
    assert.equal(toast.title, `Codex finished task #${task.id}`);
    assert.equal(toast.body, 'All green');

    // Verify persistence across restart
    await app.quit();
    await app.start({ env: notifyEnv });
    await app.waitServer();
    state = await app.state();
    assert.equal(state.language, 'en');
    assert.equal(state.config.language, 'en');

    // Notification eventId ordering: stale /api/notify/ack(ev1) must NOT clear a newer ev2.
    const ev1 = await app.post('/api/notify/open', { taskId: 101, projectDir: A });
    const ev2 = await app.post('/api/notify/open', { taskId: 102, projectDir: A });
    assert.ok(ev2.eventId > ev1.eventId, 'eventId must increase monotonically');
    const staleAck = await app.post('/api/notify/ack', { eventId: ev1.eventId });
    for (const eventId of [String(ev1.eventId), null, false, -1, 0, 1.5, {}]) {
      assert.equal((await app.raw('POST', '/api/notify/ack', { eventId })).status, 400);
      assert.equal((await app.state()).pendingOpenTask.eventId, ev2.eventId);
    }
    assert.equal(staleAck.cleared, false);
    assert.equal((await app.state()).pendingOpenTask?.eventId, ev2.eventId);
    const freshAck = await app.post('/api/notify/ack', { eventId: ev2.eventId });
    assert.equal(freshAck.cleared, true);
    assert.equal((await app.state()).pendingOpenTask, null);

    // Refusals follow the language as well, also the reasons inside them.
    const refusal = async (route, body) => (await app.raw('POST', route, body)).json.error;
    const refusals = [
      ['/api/hub/task/close', { id: 9999, projectDir: A }, 'Task #9999 not found.', 'Không tìm thấy task #9999.'],
      ['/api/project/select', { path: '' }, 'Choose a project folder path.', 'Vui lòng chọn đường dẫn thư mục dự án.'],
      ['/api/hub/task', { title: '', toAi: 'claude' }, 'The task needs a title.', 'Task cần có tiêu đề.'],
      ['/api/pipeline/start', { projectDir: A, workingDir: A, goal: '', steps: [] }, 'Enter the overall goal.', 'Vui lòng nhập mục tiêu tổng thể (goal).'],
    ];
    for (const [route, body, english] of refusals) assert.equal(await refusal(route, body), english);
    for (const { app: desktop, cli } of (await app.state()).channels) assert.match(desktop.label + cli.label, /^[\x20-\x7e]*$/);
    await app.post('/api/language', { language: 'vi' });
    for (const [route, body, , vietnamese] of refusals) assert.equal(await refusal(route, body), vietnamese);
    await app.quit();
  });

  await test('switching from project A to B blocks cross-project complete_task and taskId-bound save_checkpoint', async () => {
    const app = await (await ws.app()).start();
    const [A, B] = [ws.project('drift-a'), ws.project('drift-b')];
    await app.selectProject(A);
    const { task: taskA } = await app.post('/api/hub/task', { title: 'Task in A', fromAi: 'user', toAi: 'claude' });

    await app.selectProject(B);
    const mcp = await app.mcp();
    const cpB = await mcp.call('save_checkpoint', { ai: 'codex', projectDir: B, summary: 'Keep B intact' });

    // Switching to B: complete_task for A's task returns TASK_OTHER_PROJECT.
    await assert.rejects(
      mcp.call('complete_task', { id: taskA.id, completedBy: 'claude', resultSummary: 'From A' }),
      /belongs to another project|TASK_OTHER_PROJECT/,
    );
    // save_checkpoint with whitespace-only / invalid / non-existent taskId must be rejected and leave B unchanged.
    for (const badId of ['   ', '\t', '', 'task-999999', 999999]) {
      await assert.rejects(
        mcp.call('save_checkpoint', { ai: 'claude', taskId: badId, summary: 'Whitespace or bad taskId' }),
        /Invalid|TASK_NOT_FOUND|INVALID_ARGUMENT|too_small|Small/i,
        `expected HTTP MCP rejection for taskId=${JSON.stringify(badId)}`,
      );
      assert.equal((await mcp.call('get_handoff_context', { projectDir: B })).latestCheckpoint.id, cpB.id);
    }
    // save_checkpoint bound with A's taskId must be rejected and leave B unchanged.
    await assert.rejects(
      mcp.call('save_checkpoint', { ai: 'claude', taskId: taskA.id, summary: 'Accidental A into B' }),
      /belongs to another project|TASK_OTHER_PROJECT/,
    );
    // save_checkpoint passing closed projectDir=A explicitly must be rejected with PROJECT_NOT_OPEN.
    await assert.rejects(
      mcp.call('save_checkpoint', { ai: 'claude', projectDir: A, taskId: taskA.id, summary: 'Explicit closed A' }),
      /not open|PROJECT_NOT_OPEN/,
    );
    assert.equal((await mcp.call('get_handoff_context', { projectDir: B })).latestCheckpoint.id, cpB.id);
    assert.equal((await mcp.call('get_handoff_context', { projectDir: B })).latestCheckpoint.summary, 'Keep B intact');

    // Re-opening A lets both complete_task and taskId-bound save_checkpoint succeed at A.
    await app.selectProject(A);
    const done = await mcp.call('complete_task', { id: taskA.id, completedBy: 'claude', projectDir: A, resultSummary: 'Done at A' });
    assert.equal(done.task.status, 'done');
    const cpA = await mcp.call('save_checkpoint', { ai: 'claude', projectDir: A, taskId: taskA.id, summary: 'Saved at A' });
    assert.equal((await mcp.call('get_handoff_context', { projectDir: A })).latestCheckpoint.id, cpA.id);
    await app.quit();
  });

  await test('headless mode without AI_HANDOFF_TEST_NOTIFY_LOG skips Windows toast cleanly', async () => {
    const app = await (await ws.app()).start();
    const A = ws.project('headless-no-toast');
    await app.selectProject(A);
    const mcp = await app.mcp();
    const { task } = await app.post('/api/hub/task', { title: 'Headless quiet task', fromAi: 'user', toAi: 'claude' });
    await mcp.call('complete_task', {
      id: task.id,
      completedBy: 'claude',
      projectDir: A,
      resultSummary: 'Should not show a Windows toast while headless',
    });
    await sleep(2600);
    assert.doesNotMatch(app.log, /Không hiện được thông báo Windows/);
    await app.quit();
  });

  if (opts.window && !hasWebView2()) {
    skip('the real window', 'the WebView2 Runtime is not installed');
  } else if (opts.window) {
    await test('the app can be quit while its window is still opening', async () => {
      const app = await (await ws.app()).start({ args: ['--minimized'] });
      await app.quit();
      assert.equal(app.child.exitCode, 0);
    });

    await test('the app opens its real window and tray icon, and quits by itself', async () => {
      const app = await (await ws.app()).start({ args: ['--minimized'] });
      try {
        // Longer than the app itself waits for WebView2, so that its own message shows up here.
        await waitFor(async () => (await app.state()).windowOpen, { what: 'the window to open', timeoutMs: 130000 });
      } catch (err) {
        throw new Error(`${err.message}. The app said: ${app.log.slice(-600) || 'nothing'}`);
      }
      assert.equal((await app.state()).projectRequired, true);
      await app.quit();
      assert.equal(app.child.exitCode, 0);
    });
  }

  await test('nothing was registered to start with Windows', async () => {
    assert.equal(startupEntry(), startupBefore);
  });
} finally {
  await ws.dispose(opts);
}

finish();
