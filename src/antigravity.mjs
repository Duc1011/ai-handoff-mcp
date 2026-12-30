/**
 * Antigravity's chats: list them, and put a message from the desktop app into one of them.
 *
 *   node antigravity.mjs chats             prints the chats as JSON
 *   node antigravity.mjs courier <folder>  delivers the messages that the app puts into <folder>
 *
 * Antigravity only lets programs that it started itself write into a chat. So the courier is a "sidecar":
 * the app installs it as a small plugin when the user asks for it (desktop-rust/src/courier.rs), and
 * Antigravity runs it while it is open. https://antigravity.google/docs/sidecars
 *
 * Adapted from Ui_Nexus_Agent (scripts/nexus-core.mjs), commit d3a1178:
 *   https://github.com/khangvicky/Ui_Nexus_Agent
 *   Copyright (c) 2026 vuKhang (khangvicky). MIT License, full text in THIRD-PARTY-NOTICES.md.
 * Changes: it delivers only what the user sends from the app's window, one message at a time and never a
 * late one; chats come with their folder, so that the app can tell projects apart; AIs cannot use it to
 * write to each other.
 */
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { atomicWriteFile, readTextFile } from './storage.mjs';

const IS_WIN = process.platform === 'win32';
const CHAT_ID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const MAX_CHATS = 200;
/** The app waits for a few seconds only. A message that is older was given up and pasted by hand. */
const TOO_LATE_MS = 60_000;
const SEND_LIMIT_MS = 30_000;
/** The app takes the courier for gone when courier.json is older than 15 seconds. */
const SIGN_EVERY_MS = 4000;

const antigravityDir = (home) => path.join(home, '.gemini', 'antigravity');

function readText(file) {
  try {
    return readTextFile(file) ?? '';
  } catch {
    return '';
  }
}

function readJson(file) {
  try {
    return JSON.parse(readText(file));
  } catch {
    return null;
  }
}

function listFiles(dir, ending) {
  try {
    return fs.readdirSync(dir).filter((name) => name.endsWith(ending)).sort();
  } catch {
    return [];
  }
}

function changedAt(file) {
  return fs.statSync(file, { throwIfNoEntry: false })?.mtimeMs ?? 0;
}

// -- The chats ---------------------------------------------------------------

/** Every chat that the user can write to: [{ id, title, folders, updatedAt }], the latest first. */
export async function listChats(home = os.homedir()) {
  const chats = (await chatsFromIndex(home)) ?? chatsFromTitles(home);
  return chats
    .filter((chat) => CHAT_ID.test(chat.id))
    .sort((a, b) => b.updatedAt - a.updatedAt)
    .slice(0, MAX_CHATS)
    .map((chat) => ({ ...chat, updatedAt: new Date(chat.updatedAt).toISOString() }));
}

/** Antigravity's own index. Not available with an old Node.js, or after an update that changes the table. */
async function chatsFromIndex(home) {
  const file = path.join(antigravityDir(home), 'conversation_summaries.db');
  if (!fs.existsSync(file)) return null;
  let db;
  try {
    const { DatabaseSync } = await import('node:sqlite');
    // While Antigravity is closed, "immutable" keeps SQLite from putting helper files into its folder.
    const inUse = fs.existsSync(`${file}-wal`);
    db = new DatabaseSync(inUse ? file : `${pathToFileURL(file)}?immutable=1`, { readOnly: true, timeout: 1500 });
    // Not the chats of sub-agents, and not those without a first message: they do not wake up.
    const rows = db
      .prepare(
        `SELECT conversation_id AS id, title, preview, last_modified_time AS at, workspace_uris AS uris, project_id AS project
           FROM conversation_summaries
          WHERE COALESCE(killed, 0) = 0 AND COALESCE(nesting_depth, 0) = 0
            AND COALESCE(parent_conversation_id, '') = '' AND COALESCE(step_count, 1) > 0`,
      )
      .all();
    const archived = archivedChats(db);
    return rows
      .filter((row) => !archived.has(row.id))
      .map((row) => ({
        id: String(row.id),
        title: firstLine(row.title) || titleOf(home, row.id) || firstLine(row.preview),
        folders: foldersOf(home, row),
        updatedAt: timeOf(row.at),
      }));
  } catch {
    return null;
  } finally {
    db?.close();
  }
}

function archivedChats(db) {
  try {
    const rows = db.prepare(`SELECT DISTINCT conversation_id AS id FROM conversations_fts WHERE archived IN (1, '1', 'true')`).all();
    return new Set(rows.map((row) => row.id));
  } catch {
    return new Set();
  }
}

/** Without the index: one small file per chat that holds its title. It does not tell the folder. */
function chatsFromTitles(home) {
  const dir = antigravityDir(home);
  return listFiles(path.join(dir, 'annotations'), '.pbtxt').map((name) => {
    const id = name.slice(0, -'.pbtxt'.length);
    const store = ['.db', '.db-wal', '.pb'].map((ending) => changedAt(path.join(dir, 'conversations', id + ending)));
    return {
      id,
      title: titleOf(home, id),
      folders: [],
      updatedAt: Math.max(...store) || changedAt(path.join(dir, 'annotations', name)),
    };
  });
}

function titleOf(home, id) {
  const quoted = readText(path.join(antigravityDir(home), 'annotations', `${id}.pbtxt`)).match(/\btitle\s*:\s*("(?:\\.|[^"\\])*")/);
  try {
    return quoted ? firstLine(JSON.parse(quoted[1])) : '';
  } catch {
    return '';
  }
}

function firstLine(text) {
  return String(text ?? '').trim().split(/\r?\n/)[0].trim();
}

function foldersOf(home, row) {
  let uris = [];
  try {
    uris = JSON.parse(row.uris || '[]') ?? [];
  } catch {
    // Not a list: look at the project instead.
  }
  if (!uris.length && /^[\w-]+$/.test(row.project ?? '')) {
    const project = readJson(path.join(home, '.gemini', 'config', 'projects', `${row.project}.json`));
    const resources = project?.projectResources?.resources;
    uris = Array.isArray(resources) ? resources.map((r) => r?.folderUri ?? r?.gitFolder?.folderUri) : [];
  }
  return uris.map(folderOf).filter(Boolean);
}

/** "file:///c%3A/Work/web" is C:\Work\web. Antigravity also writes "file://C:/Work/web". */
export function folderOf(uri) {
  const text = String(uri ?? '');
  if (!/^file:\/\//i.test(text)) return '';
  let rest;
  try {
    rest = decodeURIComponent(text.slice('file://'.length));
  } catch {
    return '';
  }
  const drive = rest.match(/^\/*([a-z]):(.*)$/i);
  if (drive) return `${drive[1].toUpperCase()}:${drive[2].replaceAll('/', '\\') || '\\'}`;
  if (IS_WIN) return rest.startsWith('/') ? '' : `\\\\${rest.replaceAll('/', '\\')}`;
  return rest.startsWith('/') ? rest : '';
}

/** "2026-10-03 16:43:44.002530482+00:00", with more digits than a Date reads everywhere. */
function timeOf(text) {
  const [, day, time, fraction = '', zone = 'Z'] =
    String(text ?? '').match(/^(\d{4}-\d\d-\d\d)[ T](\d\d:\d\d:\d\d)(\.\d+)?\s*(Z|[+-]\d\d:\d\d)?/) ?? [];
  return (day && Date.parse(`${day}T${time}${fraction.slice(0, 4)}${zone}`)) || 0;
}

// -- The courier -------------------------------------------------------------

/**
 * Deliver what the app puts into `dir`, for as long as Antigravity runs.
 *
 * One file per message: the app writes inbox/<id>.json, the courier moves it to taken/ and answers with
 * done/<id>.json. Whoever moves the file first has it, so a message that the app takes back is never
 * delivered later. courier.json shows that the courier is there. It ends when that file names another one:
 * a newer courier, or none after the user turned this off.
 */
export async function runCourier(dir) {
  const [inbox, taken, done] = ['inbox', 'taken', 'done'].map((name) => path.join(dir, name));
  for (const folder of [inbox, taken, done]) fs.mkdirSync(folder, { recursive: true });
  // Left by a courier that was ended in the middle of its work. Nobody waits for these any more.
  for (const folder of [taken, done]) {
    for (const file of listFiles(folder, '').map((name) => path.join(folder, name))) {
      if (Date.now() - changedAt(file) > TOO_LATE_MS) fs.rmSync(file, { force: true });
    }
  }

  const sign = path.join(dir, 'courier.json');
  const agentApi = findAgentApi();
  const signOn = () => atomicWriteFile(sign, JSON.stringify({ pid: process.pid, ready: Boolean(agentApi) }), { durable: false });
  signOn();
  console.log(`courier started (${process.pid}), agentapi: ${agentApi ?? 'not found'}`);

  let working = false;
  const work = async () => {
    if (working) return;
    working = true;
    try {
      for (const name of listFiles(inbox, '.json')) await handle(name);
    } catch (err) {
      console.error(`courier: ${err.message}`); // A locked file, for example. The next look tries again.
    } finally {
      working = false;
    }
  };
  const handle = async (name) => {
    try {
      fs.renameSync(path.join(inbox, name), path.join(taken, name));
    } catch {
      return; // Taken back by the app, or still being written: the next look will tell.
    }
    const answer = await deliver(agentApi, readJson(path.join(taken, name)));
    console.log(`message ${name}: ${answer.ok ? 'delivered' : answer.reason}`);
    atomicWriteFile(path.join(done, name), JSON.stringify(answer), { durable: false });
    fs.rmSync(path.join(taken, name), { force: true });
  };

  const parent = process.ppid;
  let watcher;
  await new Promise((resolve) => {
    try {
      watcher = fs.watch(inbox, () => work());
      watcher.on('error', () => {});
    } catch {
      // Looking once a second has to do.
    }
    const look = setInterval(work, 1000);
    const stay = setInterval(() => {
      const mine = (readJson(sign)?.pid ?? process.pid) === process.pid;
      if (mine && isRunning(parent)) {
        try {
          return signOn();
        } catch (err) {
          return console.error(`courier: ${err.message}`);
        }
      }
      clearInterval(look);
      clearInterval(stay);
      if (mine) fs.rmSync(sign, { force: true });
      resolve();
    }, SIGN_EVERY_MS);
    work();
  });
  watcher?.close();
  console.log(`courier ended (${process.pid})`);
}

function isRunning(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err.code === 'EPERM';
  }
}

/** Program and first arguments of `agentapi`, or null. */
export function findAgentApi(env = process.env, home = os.homedir()) {
  // The launcher on the path is a .bat file, and cmd.exe would garble a message with line breaks and
  // quotes. The program behind it is named in the environment and in the launcher's own text.
  const launcher = readText(path.join(antigravityDir(home), 'bin', IS_WIN ? 'agentapi.bat' : 'agentapi'));
  const named = launcher.match(/"([^"\r\n]+)"\s+agentapi\b/i) ?? launcher.match(/(\S*language_server\S*)\s+agentapi\b/i);
  const installed = env.LOCALAPPDATA && path.join(env.LOCALAPPDATA, 'Programs', 'antigravity', 'resources', 'bin', 'language_server.exe');
  const program = [env.ANTIGRAVITY_AGENTAPI_EXE, named?.[1], installed].find(
    (file) => file && !/\.(bat|cmd)$/i.test(file) && fs.statSync(file, { throwIfNoEntry: false })?.isFile(),
  );
  if (!program) return null;
  return /language_server/i.test(path.basename(program)) ? [program, 'agentapi'] : [program];
}

async function deliver(agentApi, message) {
  const failed = (reason) => ({ ok: false, reason });
  if (!agentApi) return failed('Không tìm thấy agentapi của Antigravity.');
  if (!message || !CHAT_ID.test(message.to) || typeof message.text !== 'string' || !message.text.trim()) {
    return failed('Lời nhắn không hợp lệ.');
  }
  if (!(Math.abs(Date.now() - message.at) < TOO_LATE_MS)) return failed('Lời nhắn đã quá hạn nên không gửi nữa.');

  // It is the user's own message, sent with a click in the app. Older versions do not know the flag.
  const send = (...flags) => runAgentApi([...agentApi, 'send-message', ...flags, message.to, message.text]);
  let answer = await send('--as-user');
  if (!answer.ok && !answer.unsure && /as-user|unknown flag|not defined/i.test(answer.reason)) answer = await send();
  return answer;
}

function runAgentApi([program, ...args]) {
  return new Promise((resolve) => {
    const said = { stdout: '', stderr: '' };
    let timer;
    const end = (answer) => {
      clearTimeout(timer);
      resolve(answer);
    };
    let child;
    try {
      child = spawn(program, args, { windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    } catch (err) {
      return end({ ok: false, reason: err.message });
    }
    timer = setTimeout(() => {
      child.kill();
      end({ ok: false, unsure: true, reason: 'Antigravity không trả lời.' });
    }, SEND_LIMIT_MS);
    for (const pipe of ['stdout', 'stderr']) {
      child[pipe].setEncoding('utf8').on('data', (text) => {
        if (said[pipe].length < 200_000) said[pipe] += text;
      });
    }
    child.on('error', (err) => end({ ok: false, reason: err.message }));
    child.on('close', (code) => end(readAnswer(code, said)));
  });
}

/**
 * It prints {"response": …} or {"error": …}, and an error can come with code 0. Anything else with code 0,
 * for example the help of a version that does not know the command, does not tell whether the message arrived.
 */
export function readAnswer(code, { stdout, stderr }) {
  const { response, error } = answerIn(stdout) ?? {};
  if (response && !error) return code === 0 ? { ok: true } : { ok: false, unsure: true, reason: `agentapi kết thúc với mã ${code}.` };
  const plain = stderr.trim() || stdout.trim();
  const said = typeof error === 'string' ? error : error ? error.message ?? JSON.stringify(error) : plain;
  const reason = firstLine(said).slice(0, 300);
  // Conflicting evidence: a retry or a fallback channel could deliver the message twice.
  if (response && error) return { ok: false, unsure: true, reason: reason || 'Phản hồi agentapi mâu thuẫn.' };
  if (error || code !== 0 || /^error\b/i.test(plain)) return { ok: false, reason: reason || `agentapi kết thúc với mã ${code}.` };
  return { ok: false, unsure: true, reason: reason ? `agentapi chỉ báo: ${reason}` : 'Antigravity không xác nhận.' };
}

/** The JSON in the output, which can have other lines around it. */
function answerIn(stdout) {
  const whole = stdout.slice(stdout.indexOf('{'), stdout.lastIndexOf('}') + 1);
  for (const text of [whole, ...stdout.split('\n').reverse()]) {
    try {
      const answer = JSON.parse(text);
      if (answer?.response || answer?.error) return answer;
    } catch {
      // Not this one.
    }
  }
  return null;
}

// The tests import this file for its functions.
if (path.basename(process.argv[1] ?? '') === 'antigravity.mjs') {
  const [, , command, folder] = process.argv;
  if (command === 'chats') process.stdout.write(JSON.stringify({ chats: await listChats() }));
  else if (command === 'courier' && folder) await runCourier(folder);
  else process.exitCode = 2;
}
