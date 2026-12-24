#!/usr/bin/env node
/**
 * AI Handoff MCP Launcher & Interactive Vietnamese Setup Wizard
 * Pure Node.js built-ins only (zero external dependencies).
 */

import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import net from 'node:net';
import http from 'node:http';
import crypto from 'node:crypto';
import readline from 'node:readline';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { joinPathList, splitPathList } from './config.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT_DIR = path.resolve(__dirname, '..');
const ENV_FILE = path.join(ROOT_DIR, '.env');
const SERVER_FILE = path.join(ROOT_DIR, 'src', 'server.mjs');

const DEFAULT_PORT = 8123;
const DEFAULT_COMMAND_TIMEOUT = 30000;
const DEFAULT_MAX_OUTPUT = 1048576;
const IS_WIN = process.platform === 'win32';
const IS_MAC = process.platform === 'darwin';

const USE_COLOR = Boolean(process.stdout.isTTY && !process.env.NO_COLOR);

const C = {
  reset: USE_COLOR ? '\x1b[0m' : '',
  bold: USE_COLOR ? '\x1b[1m' : '',
  dim: USE_COLOR ? '\x1b[2m' : '',
  cyan: USE_COLOR ? '\x1b[36m' : '',
  green: USE_COLOR ? '\x1b[32m' : '',
  yellow: USE_COLOR ? '\x1b[33m' : '',
  red: USE_COLOR ? '\x1b[31m' : '',
  magenta: USE_COLOR ? '\x1b[35m' : '',
  gray: USE_COLOR ? '\x1b[90m' : '',
  white: USE_COLOR ? '\x1b[97m' : '',
  inverse: USE_COLOR ? '\x1b[7m' : '',
};

// Track child process for clean tree shutdown
let serverChild = null;
let shuttingDown = false;
let rawModeActive = false;

// ---------------------------------------------------------------------------
// CLI argument parsing
// ---------------------------------------------------------------------------

function parseArgs(argv) {
  const opts = {
    setup: false,
    setupOnly: false,
    yes: false,
    help: false,
    port: null,
    project: null,
  };

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--setup') {
      opts.setup = true;
    } else if (arg === '--setup-only') {
      opts.setup = true;
      opts.setupOnly = true;
    } else if (arg === '--yes' || arg === '-y') {
      opts.yes = true;
    } else if (arg === '--help' || arg === '-h') {
      opts.help = true;
    } else if (arg === '--project' && i + 1 < argv.length) {
      opts.project = argv[++i];
    } else if (arg.startsWith('--project=')) {
      opts.project = arg.slice('--project='.length);
    } else if (arg === '--port' && i + 1 < argv.length) {
      const p = Number(argv[++i]);
      if (Number.isInteger(p) && p > 0 && p < 65536) {
        opts.port = p;
      }
    } else if (arg.startsWith('--port=')) {
      const p = Number(arg.slice('--port='.length));
      if (Number.isInteger(p) && p > 0 && p < 65536) {
        opts.port = p;
      }
    }
  }

  return opts;
}

function printHelp() {
  console.log(`
${C.bold}${C.cyan}AI Handoff MCP — Trình khởi chạy & cấu hình${C.reset}

Cách dùng:
  node src/launcher.mjs [tùy chọn]
  .\\start.ps1 [tùy chọn]
  .\\setup.ps1 [tùy chọn]

Tùy chọn:
  --setup         Mở lại trình cấu hình (wizard 2 bước) dù đã có file .env
  --setup-only    Chỉ chạy cấu hình, lưu .env rồi thoát (không bật server)
  --project <dir> Thư mục dự án mà AI được phép đọc / sửa
  --port <số>     Chỉ định cổng HTTP local (mặc định: 8123)
  --yes, -y       Không hỏi lại: dùng cấu hình đã có (hoặc --project)
  --help, -h      Hiển thị hướng dẫn này

Ví dụ:
  .\\start.ps1                                Khởi động Local MCP server (127.0.0.1)
  .\\setup.ps1                                Chạy lại wizard cấu hình
  node src/launcher.mjs --setup-only --yes --project C:\\work\\app
                                             Tạo .env không cần hỏi
`);
}

// ---------------------------------------------------------------------------
// Path & Env helpers
// ---------------------------------------------------------------------------

function normalizeKey(p) {
  const resolved = path.resolve(p);
  return IS_WIN ? resolved.toLowerCase() : resolved;
}

function stripQuotes(str) {
  const s = String(str ?? '').trim();
  if ((s.startsWith('"') && s.endsWith('"')) || (s.startsWith("'") && s.endsWith("'"))) {
    return s.slice(1, -1).trim();
  }
  return s;
}

function expandUserPath(raw) {
  let s = stripQuotes(raw);
  if (!s) return '';
  if (s === '~') {
    return os.homedir();
  }
  if (s.startsWith('~/') || s.startsWith('~\\')) {
    return path.join(os.homedir(), s.slice(2));
  }
  // Support basic %VAR% expansion on Windows
  if (IS_WIN && s.includes('%')) {
    s = s.replace(/%([^%]+)%/g, (_, name) => process.env[name] ?? `%${name}%`);
  }
  return path.resolve(s);
}

function uniquePaths(list) {
  const seen = new Set();
  const result = [];
  for (const raw of list) {
    if (!raw) continue;
    const resolved = path.resolve(raw);
    const key = normalizeKey(resolved);
    if (!seen.has(key)) {
      seen.add(key);
      result.push(resolved);
    }
  }
  return result;
}

/** Folder list from .env, with quotes around single entries removed. */
function readPathList(value) {
  return splitPathList(value).map(stripQuotes).filter(Boolean);
}

/**
 * Parse .env safely while keeping Windows backslashes intact inside quotes.
 */
function parseEnvFile(filePath) {
  const result = {};
  if (!fs.existsSync(filePath)) return result;

  const content = fs.readFileSync(filePath, 'utf8');
  const lines = content.split(/\r?\n/);

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;

    const eqIdx = line.indexOf('=');
    if (eqIdx === -1) continue;

    const key = line.slice(0, eqIdx).trim();
    if (!key) continue;

    let val = line.slice(eqIdx + 1).trim();
    if (val.startsWith('"') && val.endsWith('"') && val.length >= 2) {
      // Do NOT unescape Windows backslashes — only unescape \" inside double quotes
      val = val.slice(1, -1).replace(/\\"/g, '"');
    } else if (val.startsWith("'") && val.endsWith("'") && val.length >= 2) {
      val = val.slice(1, -1);
    } else {
      const hashIdx = val.indexOf(' #');
      if (hashIdx !== -1) {
        val = val.slice(0, hashIdx).trim();
      }
    }

    result[key] = val;
  }

  return result;
}

/**
 * Format an .env value safely for Windows backslashes (compatible with src/config.mjs).
 */
function formatEnvValue(raw) {
  const str = String(raw ?? '');
  if (!str) return '';
  const needsQuotes = /[\s;#"'\\=]/.test(str);
  if (!needsQuotes) return str;
  // Use double quotes when safe; if string ends with a trailing backslash (e.g. C:\),
  // use single quotes so the closing quote isn't ambiguously preceded by a backslash.
  if (str.endsWith('\\') && !str.includes("'")) {
    return `'${str}'`;
  }
  const escaped = str.replace(/"/g, '\\"');
  return `"${escaped}"`;
}

function parseBool(value, fallback) {
  if (value === undefined || value === null || value === '') return fallback;
  const s = String(value).trim().toLowerCase();
  if (s === 'true' || s === '1' || s === 'yes' || s === 'on') return true;
  if (s === 'false' || s === '0' || s === 'no' || s === 'off') return false;
  return fallback;
}

function generateKey() {
  return crypto.randomBytes(32).toString('base64url');
}

function dirExists(p) {
  try {
    return fs.statSync(p).isDirectory();
  } catch {
    return false;
  }
}

function pathExists(p) {
  try {
    fs.lstatSync(p);
    return true;
  } catch {
    return false;
  }
}

function shortenPath(p) {
  const home = os.homedir();
  const resolved = path.resolve(p);
  if (IS_WIN) {
    if (resolved.toLowerCase() === home.toLowerCase()) return '~';
    if (resolved.toLowerCase().startsWith(home.toLowerCase() + '\\')) {
      return '~' + resolved.slice(home.length);
    }
  } else {
    if (resolved === home) return '~';
    if (resolved.startsWith(home + '/')) {
      return '~' + resolved.slice(home.length);
    }
  }
  return resolved;
}

// ---------------------------------------------------------------------------
// Auto-detection for Allowed Roots & Sensitive Deny Paths
// ---------------------------------------------------------------------------

/** Folders to suggest in step 1. Nothing is granted unless the user picks it or picked it before. */
function detectCandidateRoots(existingRoots = []) {
  const home = os.homedir();
  const names = ['Projects', 'Code', 'Workspace', 'Workspaces', 'dev', 'repos', 'Source', 'Documents', 'Desktop'];
  const oneDrive = uniquePaths([process.env.OneDrive, process.env.OneDriveConsumer, process.env.OneDriveCommercial]);
  const suggestions = [
    ...names.map((name) => path.join(home, name)),
    ...oneDrive.flatMap((od) => [path.join(od, 'Projects'), path.join(od, 'Documents')]),
  ].filter(dirExists);
  const chosen = new Set(existingRoots.map(normalizeKey));
  return uniquePaths([...existingRoots, ...suggestions]).map((p) => ({
    path: p,
    selected: chosen.has(normalizeKey(p)),
    exists: dirExists(p),
  }));
}

function detectSensitiveDenyPaths(existingDeny = []) {
  const home = os.homedir();
  const lockedPath = path.resolve(ENV_FILE);
  const potential = [
    // Always include server's own .env first (locked)
    { path: lockedPath, locked: true, label: 'File .env của server (bắt buộc khóa)' },
  ];

  const homeSensitive = [
    '.ssh',
    '.gnupg',
    '.aws',
    '.azure',
    '.kube',
    '.docker',
    path.join('.config', 'gcloud'),
    path.join('.config', 'gh'),
    '.npmrc',
    '.pypirc',
    '.netrc',
    '.git-credentials',
    '.mozilla',
  ];
  for (const rel of homeSensitive) {
    const full = path.join(home, rel);
    if (pathExists(full)) {
      potential.push({ path: full, locked: false, label: rel });
    }
  }

  if (IS_WIN) {
    const localAppData = process.env.LOCALAPPDATA || path.join(home, 'AppData', 'Local');
    const appData = process.env.APPDATA || path.join(home, 'AppData', 'Roaming');
    const winPaths = [
      [path.join(localAppData, 'Google', 'Chrome', 'User Data'), 'Chrome User Data'],
      [path.join(localAppData, 'Chromium', 'User Data'), 'Chromium User Data'],
      [path.join(localAppData, 'Microsoft', 'Edge', 'User Data'), 'Edge User Data'],
      [path.join(localAppData, 'BraveSoftware', 'Brave-Browser', 'User Data'), 'Brave User Data'],
      [path.join(appData, 'Mozilla', 'Firefox'), 'Firefox Profile'],
      [path.join(appData, 'Microsoft', 'Credentials'), 'Windows Credentials (Roaming)'],
      [path.join(appData, 'Microsoft', 'Protect'), 'Windows Protect (Roaming)'],
      [path.join(localAppData, 'Microsoft', 'Credentials'), 'Windows Credentials (Local)'],
      [path.join(localAppData, 'Microsoft', 'Protect'), 'Windows Protect (Local)'],
    ];
    for (const [full, label] of winPaths) {
      if (pathExists(full)) {
        potential.push({ path: full, locked: false, label });
      }
    }
  } else if (IS_MAC) {
    const macPaths = [
      [path.join(home, 'Library', 'Keychains'), 'macOS Keychains'],
      [path.join(home, 'Library', 'Cookies'), 'macOS Cookies'],
      [path.join(home, 'Library', 'Application Support', 'Google', 'Chrome'), 'Chrome Profile'],
      [path.join(home, 'Library', 'Application Support', 'Chromium'), 'Chromium Profile'],
      [path.join(home, 'Library', 'Application Support', 'Microsoft Edge'), 'Edge Profile'],
      [path.join(home, 'Library', 'Application Support', 'BraveSoftware', 'Brave-Browser'), 'Brave Profile'],
    ];
    for (const [full, label] of macPaths) {
      if (pathExists(full)) {
        potential.push({ path: full, locked: false, label });
      }
    }
  } else {
    const linuxPaths = [
      [path.join(home, '.config', 'google-chrome'), 'Chrome Profile'],
      [path.join(home, '.config', 'chromium'), 'Chromium Profile'],
      [path.join(home, '.config', 'microsoft-edge'), 'Edge Profile'],
      [path.join(home, '.config', 'BraveSoftware', 'Brave-Browser'), 'Brave Profile'],
    ];
    for (const [full, label] of linuxPaths) {
      if (pathExists(full)) {
        potential.push({ path: full, locked: false, label });
      }
    }
  }

  const map = new Map();
  const hasExisting = existingDeny.length > 0;
  const existingKeys = new Set(existingDeny.map(normalizeKey));

  for (const item of potential) {
    const resolved = path.resolve(item.path);
    const k = normalizeKey(resolved);
    if (!map.has(k)) {
      map.set(k, {
        path: resolved,
        locked: item.locked,
        label: item.label,
        selected: item.locked ? true : (hasExisting ? existingKeys.has(k) : true),
      });
    }
  }

  // Keep any custom deny paths previously configured
  for (const p of existingDeny) {
    const resolved = path.resolve(p);
    const k = normalizeKey(resolved);
    if (!map.has(k)) {
      map.set(k, {
        path: resolved,
        locked: normalizeKey(resolved) === normalizeKey(lockedPath),
        label: 'Tùy chỉnh',
        selected: true,
      });
    }
  }

  return Array.from(map.values());
}

// ---------------------------------------------------------------------------
// Port helpers
// ---------------------------------------------------------------------------

function isPortFree(port, host = '127.0.0.1') {
  return new Promise((resolve) => {
    const tester = net.createServer();
    tester.unref();
    tester.once('error', () => resolve(false));
    tester.once('listening', () => {
      tester.close(() => resolve(true));
    });
    tester.listen(port, host);
  });
}

async function findFreePort(startPort = DEFAULT_PORT, host = '127.0.0.1', maxTries = 50) {
  for (let i = 0; i < maxTries; i++) {
    const candidate = startPort + i;
    if (candidate > 65535) break;
    if (await isPortFree(candidate, host)) {
      return candidate;
    }
  }
  return startPort;
}

// ---------------------------------------------------------------------------
// Saving .env with backup
// ---------------------------------------------------------------------------

function backupEnvIfExists() {
  if (!fs.existsSync(ENV_FILE)) return null;
  const stamp = new Date().toISOString().replace(/[:.]/g, '-');
  const backupPath = `${ENV_FILE}.backup.${stamp}`;
  fs.copyFileSync(ENV_FILE, backupPath);
  return backupPath;
}

const MANAGED_KEYS = [
  'MCP_TRANSPORT', 'PORT', 'MCP_PORT', 'MCP_HOST', 'MCP_API_KEY', 'MCP_NO_AUTH', 'MCP_ACTIVE_PROJECT', 'MCP_EXTRA_ROOTS',
  'MCP_ALLOWED_ROOTS', 'MCP_DENY_PATHS', 'MCP_ENABLE_SHELL', 'MCP_COMMAND_TIMEOUT', 'MCP_MAX_OUTPUT', 'MCP_CONFIG_VERSION',
];

function saveEnvConfig(cfg, existingEnv = {}) {
  const backupPath = backupEnvIfExists();
  const denyList = uniquePaths([ENV_FILE, ...(cfg.denyPaths || [])]);
  const [project, ...extras] = uniquePaths([cfg.activeProject, ...cfg.allowedRoots]);
  // Settings written by the desktop app or by hand are carried over as they are.
  const others = Object.entries(existingEnv).filter(([key]) => !MANAGED_KEYS.includes(key));

  const lines = [
    '# AI Handoff MCP — File cấu hình (được tạo bởi src/launcher.mjs)',
    '# Cảnh báo: KHÔNG chia sẻ file này hoặc đưa lên Git công khai.',
    '',
    'MCP_TRANSPORT=http',
    `PORT=${cfg.port}`,
    'MCP_HOST=127.0.0.1',
    '',
    '# Khóa xác thực Bearer (giữ bí mật)',
    `MCP_API_KEY=${formatEnvValue(cfg.apiKey)}`,
    '',
    '# Dự án đang mở và các thư mục cấp thêm quyền. AI chỉ đọc / sửa file trong các thư mục này.',
    `MCP_ACTIVE_PROJECT=${formatEnvValue(project)}`,
    `MCP_EXTRA_ROOTS=${formatEnvValue(joinPathList(extras))}`,
    '# Bản ghi lại quyền đang áp dụng cho phiên bản cũ. Muốn cấp thêm, sửa MCP_EXTRA_ROOTS.',
    `MCP_ALLOWED_ROOTS=${formatEnvValue(joinPathList([project, ...extras]))}`,
    `MCP_DENY_PATHS=${formatEnvValue(joinPathList(denyList))}`,
    '',
    '# Lệnh shell chạy với toàn bộ quyền của tài khoản Windows, không bị giới hạn trong thư mục dự án',
    `MCP_ENABLE_SHELL=${cfg.shellEnabled ? 'true' : 'false'}`,
    `MCP_COMMAND_TIMEOUT=${cfg.commandTimeout || DEFAULT_COMMAND_TIMEOUT}`,
    `MCP_MAX_OUTPUT=${cfg.maxOutput || DEFAULT_MAX_OUTPUT}`,
    '',
    'MCP_CONFIG_VERSION=2',
    ...(others.length > 0 ? ['', '# Thiết lập khác', ...others.map(([k, v]) => `${k}=${formatEnvValue(v)}`)] : []),
    '',
  ];

  fs.writeFileSync(ENV_FILE, lines.join('\n'), { encoding: 'utf8', mode: 0o600 });
  return { backupPath, envFile: ENV_FILE };
}

// ---------------------------------------------------------------------------
// Terminal / Interactive TUI helpers
// ---------------------------------------------------------------------------

function clearScreen() {
  if (process.stdout.isTTY) {
    process.stdout.write('\x1b[2J\x1b[H');
  }
}

function hideCursor() {
  if (process.stdout.isTTY) {
    process.stdout.write('\x1b[?25l');
  }
}

function showCursor() {
  if (process.stdout.isTTY) {
    process.stdout.write('\x1b[?25h');
  }
}

function stripAnsi(str) {
  return String(str).replace(/\x1b\[[0-9;]*m/g, '');
}

function visualWidth(str) {
  // Approximate console width cleanly for standard Vietnamese + ASCII + box text
  return stripAnsi(str).length;
}

function padRight(str, width) {
  const diff = width - visualWidth(str);
  return diff > 0 ? str + ' '.repeat(diff) : str;
}

function drawBox(lines, title = '', color = C.cyan) {
  const termWidth = process.stdout.columns || 80;
  const maxInner = Math.max(48, Math.min(termWidth - 4, 88));
  let inner = maxInner;
  for (const line of lines) {
    const w = visualWidth(line);
    if (w > inner && w <= termWidth - 4) {
      inner = w;
    }
  }
  const titleText = title ? ` ${title} ` : '';
  const topFill = Math.max(0, inner + 2 - titleText.length);
  const leftDash = title ? 2 : 0;
  const rightDash = Math.max(0, topFill - leftDash);

  console.log(
    `${color}┌${'─'.repeat(leftDash)}${C.bold}${titleText}${C.reset}${color}${'─'.repeat(rightDash)}┐${C.reset}`
  );
  for (const line of lines) {
    console.log(`${color}│${C.reset} ${padRight(line, inner)} ${color}│${C.reset}`);
  }
  console.log(`${color}└${'─'.repeat(inner + 2)}┘${C.reset}`);
}

function waitForKey() {
  return new Promise((resolve) => {
    const stdin = process.stdin;
    readline.emitKeypressEvents(stdin);
    const wasRaw = stdin.isRaw;
    if (stdin.isTTY && !wasRaw) {
      stdin.setRawMode(true);
      rawModeActive = true;
    }
    stdin.resume();

    const onKeypress = (str, key = {}) => {
      stdin.removeListener('keypress', onKeypress);
      if (stdin.isTTY && !wasRaw) {
        stdin.setRawMode(false);
        rawModeActive = false;
      }
      resolve({ str: str || '', key });
    };

    stdin.once('keypress', onKeypress);
  });
}

function askLine(question) {
  showCursor();
  return new Promise((resolve) => {
    const rl = readline.createInterface({
      input: process.stdin,
      output: process.stdout,
    });
    rl.question(question, (answer) => {
      rl.close();
      hideCursor();
      resolve(answer);
    });
  });
}

function restoreTerminal() {
  if (rawModeActive && process.stdin.isTTY) {
    try {
      process.stdin.setRawMode(false);
    } catch {}
    rawModeActive = false;
  }
  showCursor();
}

// ---------------------------------------------------------------------------
// Interactive 2-step Setup Wizard
// ---------------------------------------------------------------------------

async function runDenyPathsEditor(denyItems) {
  let cursor = 0;
  let notice = '';

  while (true) {
    clearScreen();
    const lines = [
      `${C.bold}Các đường dẫn nhạy cảm bị chặn khỏi AI (MCP_DENY_PATHS)${C.reset}`,
      `${C.gray}File .env của server luôn bị khóa bảo vệ và không thể bỏ chọn.${C.reset}`,
      '',
    ];

    const maxVisible = Math.max(8, Math.min(denyItems.length, (process.stdout.rows || 28) - 12));
    let startIdx = 0;
    if (cursor >= maxVisible) {
      startIdx = cursor - maxVisible + 1;
    }
    const visible = denyItems.slice(startIdx, startIdx + maxVisible);

    for (let i = 0; i < visible.length; i++) {
      const idx = startIdx + i;
      const item = visible[i];
      const active = idx === cursor;
      const pointer = active ? `${C.cyan}❯${C.reset}` : ' ';
      const box = item.locked
        ? `${C.yellow}[🔒]${C.reset}`
        : item.selected
          ? `${C.green}[x]${C.reset}`
          : `${C.gray}[ ]${C.reset}`;
      const label = shortenPath(item.path);
      const tag = item.label ? ` ${C.dim}(${item.label})${C.reset}` : '';
      const text = active ? `${C.bold}${C.white}${label}${C.reset}` : label;
      lines.push(`${pointer} ${box} ${text}${tag}`);
    }

    if (denyItems.length > maxVisible) {
      lines.push(`${C.gray}... (${cursor + 1}/${denyItems.length} mục)${C.reset}`);
    }

    lines.push('');
    if (notice) {
      lines.push(`${C.yellow}${notice}${C.reset}`);
      lines.push('');
    }
    lines.push(`${C.gray}↑/↓: Di chuyển  •  Space: Bật/tắt  •  A: Thêm đường dẫn  •  Enter/Esc: Quay lại${C.reset}`);

    drawBox(lines, 'Bảo mật • Danh sách chặn', C.yellow);
    notice = '';

    const { str, key } = await waitForKey();
    if (key.ctrl && key.name === 'c') {
      return { cancelled: true };
    }
    if (key.name === 'up' || str === 'k') {
      cursor = (cursor - 1 + denyItems.length) % denyItems.length;
    } else if (key.name === 'down' || str === 'j') {
      cursor = (cursor + 1) % denyItems.length;
    } else if (key.name === 'space' || str === ' ') {
      const item = denyItems[cursor];
      if (item.locked) {
        notice = 'File .env của server luôn phải được khóa để bảo vệ API key.';
      } else {
        item.selected = !item.selected;
      }
    } else if (str.toLowerCase() === 'a') {
      console.log('');
      const input = await askLine(`${C.cyan}Nhập đường dẫn cần chặn (hỗ trợ ~, Enter trống để hủy): ${C.reset}`);
      const resolved = expandUserPath(input);
      if (resolved) {
        const exists = denyItems.find((x) => normalizeKey(x.path) === normalizeKey(resolved));
        if (exists) {
          exists.selected = true;
          notice = `Đã bật lại mục có sẵn: ${shortenPath(resolved)}`;
        } else {
          denyItems.push({
            path: resolved,
            locked: false,
            label: pathExists(resolved) ? 'Tùy chỉnh' : 'Chưa tồn tại',
            selected: true,
          });
          cursor = denyItems.length - 1;
          notice = `Đã thêm vào danh sách chặn: ${shortenPath(resolved)}`;
        }
      }
    } else if (key.name === 'return' || key.name === 'escape' || str.toLowerCase() === 'b' || str.toLowerCase() === 'q') {
      return { cancelled: false };
    }
  }
}

async function runSetupWizard(existingEnv, cliOpts) {
  const requested = cliOpts.project ? expandUserPath(cliOpts.project) : '';
  if (requested && !dirExists(requested)) {
    throw new Error(`Thư mục dự án không tồn tại: ${requested}`);
  }
  let project = requested || existingEnv.MCP_ACTIVE_PROJECT || '';
  // Same rule as the server: with an open project, only MCP_EXTRA_ROOTS adds folders to it.
  const existingRoots = uniquePaths([
    project,
    ...readPathList(existingEnv.MCP_EXTRA_ROOTS),
    ...(existingEnv.MCP_ACTIVE_PROJECT ? [] : readPathList(existingEnv.MCP_ALLOWED_ROOTS)),
  ]);
  const existingDeny = readPathList(existingEnv.MCP_DENY_PATHS);

  const rootItems = detectCandidateRoots(existingRoots);
  const denyItems = detectSensitiveDenyPaths(existingDeny);
  const isProject = (p) => Boolean(project) && normalizeKey(p) === normalizeKey(project);

  // v1.0.0 wrote "true" without asking, so in its .env the value is not a decision by the user.
  let shellEnabled = Number(existingEnv.MCP_CONFIG_VERSION) >= 2 && parseBool(existingEnv.MCP_ENABLE_SHELL, false);

  const envPort = Number(existingEnv.PORT || existingEnv.MCP_PORT);
  const preferredPort = cliOpts.port || (Number.isInteger(envPort) && envPort > 0 ? envPort : DEFAULT_PORT);
  let port = await findFreePort(preferredPort, '127.0.0.1');

  const apiKey = existingEnv.MCP_API_KEY || generateKey();
  const commandTimeout = Number(existingEnv.MCP_COMMAND_TIMEOUT) || DEFAULT_COMMAND_TIMEOUT;
  const maxOutput = Number(existingEnv.MCP_MAX_OUTPUT) || DEFAULT_MAX_OUTPUT;

  const buildResult = (allowedRoots) => ({
    cancelled: false,
    config: {
      port,
      shellEnabled,
      apiKey,
      activeProject: project || allowedRoots[0],
      allowedRoots,
      denyPaths: uniquePaths([ENV_FILE, ...denyItems.filter((x) => x.selected).map((x) => x.path)]),
      commandTimeout,
      maxOutput,
    },
  });

  const nonInteractive = cliOpts.yes || !process.stdin.isTTY || !process.stdout.isTTY;

  if (nonInteractive) {
    const selectedRoots = rootItems.filter((x) => x.selected).map((x) => x.path);
    if (selectedRoots.length === 0) {
      throw new Error('Chưa có thư mục dự án. Hãy thêm --project <đường dẫn thư mục>.');
    }
    return buildResult(selectedRoots);
  }

  hideCursor();
  try {
    // ----------------------- STEP 1: SELECT ALLOWED FOLDERS -----------------------
    let cursor1 = 0;
    let notice1 = '';
    while (true) {
      clearScreen();
      const lines = [
        `${C.bold}Chọn thư mục dự án (★) và các thư mục cấp thêm${C.reset}`,
        `${C.gray}AI chỉ đọc / sửa file trong những thư mục được đánh dấu [x].${C.reset}`,
        '',
      ];

      for (let i = 0; i < rootItems.length; i++) {
        const item = rootItems[i];
        const active = i === cursor1;
        const pointer = active ? `${C.cyan}❯${C.reset}` : ' ';
        const box = item.selected ? `${C.green}[x]${C.reset}` : `${C.gray}[ ]${C.reset}`;
        const label = shortenPath(item.path);
        const text = active ? `${C.bold}${C.white}${label}${C.reset}` : label;
        const warn = item.exists ? '' : ` ${C.yellow}(chưa tồn tại)${C.reset}`;
        const star = item.selected && isProject(item.path) ? ` ${C.yellow}★ dự án${C.reset}` : '';
        lines.push(`${pointer} ${box} ${text}${star}${warn}`);
      }

      lines.push('');
      if (notice1) {
        lines.push(`${C.yellow}${notice1}${C.reset}`);
        lines.push('');
      }
      lines.push(
        `${C.gray}↑/↓: Di chuyển  •  Space: Chọn/Bỏ  •  M: Đặt làm dự án  •  A: Thêm  •  Enter: Tiếp  •  Q: Thoát${C.reset}`
      );

      drawBox(lines, 'Bước 1/2 • Thư mục được phép', C.cyan);
      notice1 = '';

      const { str, key } = await waitForKey();
      if ((key.ctrl && key.name === 'c') || str.toLowerCase() === 'q') {
        return { cancelled: true };
      }
      if (key.name === 'up' || str === 'k') {
        cursor1 = (cursor1 - 1 + rootItems.length) % rootItems.length;
      } else if (key.name === 'down' || str === 'j') {
        cursor1 = (cursor1 + 1) % rootItems.length;
      } else if (rootItems.length > 0 && (key.name === 'space' || str === ' ')) {
        rootItems[cursor1].selected = !rootItems[cursor1].selected;
      } else if (rootItems.length > 0 && str.toLowerCase() === 'm') {
        rootItems[cursor1].selected = true;
        project = rootItems[cursor1].path;
      } else if (str.toLowerCase() === 'a') {
        console.log('');
        const rawInput = await askLine(`${C.cyan}Nhập đường dẫn thư mục (hỗ trợ ~, có thể dán kèm ngoặc kép): ${C.reset}`);
        const resolved = expandUserPath(rawInput);
        if (!resolved) {
          notice1 = 'Đã hủy thêm thư mục.';
          continue;
        }
        const exists = dirExists(resolved);
        if (!exists) {
          const confirm = await askLine(
            `${C.yellow}Thư mục chưa tồn tại. Vẫn thêm "${shortenPath(resolved)}"? [y/N]: ${C.reset}`
          );
          if (!confirm.trim().toLowerCase().startsWith('y')) {
            notice1 = 'Đã bỏ qua thư mục chưa tồn tại.';
            continue;
          }
        }
        const dup = rootItems.find((x) => normalizeKey(x.path) === normalizeKey(resolved));
        if (dup) {
          dup.selected = true;
          notice1 = `Thư mục đã có sẵn và được chọn: ${shortenPath(resolved)}`;
        } else {
          rootItems.push({ path: resolved, selected: true, exists });
          cursor1 = rootItems.length - 1;
          notice1 = `Đã thêm thư mục: ${shortenPath(resolved)}`;
        }
      } else if (key.name === 'return') {
        const selected = rootItems.filter((x) => x.selected);
        if (selected.length === 0) {
          notice1 = 'Vui lòng chọn ít nhất 1 thư mục trước khi tiếp tục.';
          continue;
        }
        if (!selected.some((x) => isProject(x.path))) project = selected[0].path;
        break;
      }
    }

    // ----------------------- STEP 2: REVIEW & TOGGLE SETTINGS ---------------------
    const selectedRoots = rootItems.filter((x) => x.selected).map((x) => x.path);
    let cursor2 = 0;
    let notice2 = '';

    const buildMenu = () => [
      {
        id: 'save',
        key: 'Enter',
        label: cliOpts.setupOnly ? 'Lưu cấu hình & thoát' : 'Lưu cấu hình & khởi chạy ngay',
      },
      {
        id: 'shell',
        key: 'S',
        label: `Lệnh Shell với toàn quyền tài khoản: ${shellEnabled ? `${C.yellow}BẬT${C.reset}` : `${C.green}TẮT${C.reset}`}`,
      },
      {
        id: 'deny',
        key: 'D',
        label: `Đường dẫn nhạy cảm bị chặn: ${C.bold}${denyItems.filter((x) => x.selected).length}${C.reset} mục`,
      },
      {
        id: 'port',
        key: 'P',
        label: `Cổng HTTP local (PORT): ${C.bold}${port}${C.reset}`,
      },
      {
        id: 'back',
        key: 'B',
        label: 'Quay lại bước 1 (chọn thư mục)',
      },
    ];

    while (true) {
      clearScreen();
      const menu = buildMenu();

      const summaryLines = [
        `${C.bold}Kiểm tra lại cấu hình trước khi lưu vào .env${C.reset}`,
        '',
        `${C.cyan}Thư mục AI được phép (${selectedRoots.length}):${C.reset}`,
        ...selectedRoots.slice(0, 5).map((r) => `  • ${shortenPath(r)}${isProject(r) ? ' ★ dự án' : ''}`),
        ...(selectedRoots.length > 5 ? [`  • ${C.gray}... và ${selectedRoots.length - 5} thư mục khác${C.reset}`] : []),
        '',
        `${C.cyan}Địa chỉ:${C.reset} 127.0.0.1:${port} (chỉ máy này kết nối được)`,
        `${C.cyan}Bearer Key:${C.reset} ${existingEnv.MCP_API_KEY ? 'Giữ nguyên key cũ' : 'Tự tạo mới (32 bytes random)'}`,
        '',
        `${C.bold}Tùy chỉnh:${C.reset}`,
      ];

      for (let i = 0; i < menu.length; i++) {
        const item = menu[i];
        const active = i === cursor2;
        const pointer = active ? `${C.cyan}❯${C.reset}` : ' ';
        const keyBadge = `${C.gray}[${item.key}]${C.reset}`;
        const label = active ? `${C.bold}${C.white}${item.label}${C.reset}` : item.label;
        summaryLines.push(`${pointer} ${keyBadge} ${label}`);
      }

      summaryLines.push('');
      if (notice2) {
        summaryLines.push(`${C.yellow}${notice2}${C.reset}`);
        summaryLines.push('');
      }
      summaryLines.push(`${C.gray}↑/↓: Di chuyển  •  Space/Enter: Chọn  •  S/D/P: Phím tắt  •  Q: Hủy${C.reset}`);

      drawBox(summaryLines, 'Bước 2/2 • Xem lại & xác nhận', C.green);
      notice2 = '';

      const { str, key } = await waitForKey();
      const lower = str.toLowerCase();

      if ((key.ctrl && key.name === 'c') || lower === 'q') {
        return { cancelled: true };
      }
      if (key.name === 'up' || lower === 'k') {
        cursor2 = (cursor2 - 1 + menu.length) % menu.length;
        continue;
      }
      if (key.name === 'down' || lower === 'j') {
        cursor2 = (cursor2 + 1) % menu.length;
        continue;
      }

      let actionId = null;
      if (lower === 's') actionId = 'shell';
      else if (lower === 'd') actionId = 'deny';
      else if (lower === 'p') actionId = 'port';
      else if (lower === 'b') actionId = 'back';
      else if (key.name === 'return' || key.name === 'space' || str === ' ') {
        actionId = menu[cursor2].id;
      }

      if (actionId === 'shell') {
        shellEnabled = !shellEnabled;
      } else if (actionId === 'deny') {
        const res = await runDenyPathsEditor(denyItems);
        if (res.cancelled) return { cancelled: true };
      } else if (actionId === 'port') {
        console.log('');
        const portInput = (await askLine(`${C.cyan}Nhập cổng HTTP local (1024-65535, Enter giữ ${port}): ${C.reset}`)).trim();
        if (portInput) {
          const p = Number(portInput);
          if (!Number.isInteger(p) || p < 1 || p > 65535) {
            notice2 = 'Cổng không hợp lệ.';
          } else {
            const free = await isPortFree(p, '127.0.0.1');
            port = p;
            notice2 = free ? `Đã đặt cổng ${p}.` : `Cảnh báo: cổng ${p} đang được sử dụng.`;
          }
        }
      } else if (actionId === 'back') {
        const others = selectedRoots.filter((r) => !isProject(r));
        return runSetupWizard(
          {
            ...existingEnv,
            PORT: String(port),
            MCP_ACTIVE_PROJECT: project,
            MCP_EXTRA_ROOTS: joinPathList(others),
            MCP_DENY_PATHS: joinPathList(uniquePaths([ENV_FILE, ...denyItems.filter((x) => x.selected).map((x) => x.path)])),
            MCP_ENABLE_SHELL: String(shellEnabled),
            MCP_CONFIG_VERSION: '2',
            MCP_API_KEY: apiKey,
          },
          { ...cliOpts, project: null }
        );
      } else if (actionId === 'save') {
        return buildResult(selectedRoots);
      }
    }
  } finally {
    restoreTerminal();
  }
}

// ---------------------------------------------------------------------------
// Server health wait & process management
// ---------------------------------------------------------------------------

function checkHealth(port, host = '127.0.0.1') {
  return new Promise((resolve) => {
    const req = http.get(
      {
        hostname: host,
        port,
        path: '/health',
        timeout: 1500,
      },
      (res) => {
        res.resume();
        resolve(res.statusCode >= 200 && res.statusCode < 300);
      }
    );
    req.on('error', () => resolve(false));
    req.on('timeout', () => {
      req.destroy();
      resolve(false);
    });
  });
}

async function waitForServerHealth(port, host = '127.0.0.1', timeoutMs = 15000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (!serverChild || serverChild.exitCode !== null) {
      return false;
    }
    if (await checkHealth(port, host)) {
      return true;
    }
    await new Promise((r) => setTimeout(r, 250));
  }
  return false;
}

function buildCleanChildEnv() {
  const env = { ...process.env };
  // Strip stray PORT / MCP_* so .env always takes precedence
  for (const key of Object.keys(env)) {
    if (key === 'PORT' || key.startsWith('MCP_')) {
      delete env[key];
    }
  }
  return env;
}

function killProcessTree(child) {
  if (!child || !child.pid) return;
  if (child.exitCode !== null) return;
  try {
    if (IS_WIN) {
      spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
    } else {
      try {
        process.kill(child.pid, 'SIGTERM');
      } catch {}
    }
  } catch {}
}

function shutdownAll(exitCode = 0) {
  if (shuttingDown) return;
  shuttingDown = true;
  restoreTerminal();
  if (serverChild) {
    killProcessTree(serverChild);
    serverChild = null;
  }
  if (exitCode !== null) {
    process.exit(exitCode);
  }
}

process.on('SIGINT', () => {
  console.log(`\n${C.yellow}[*] Đang dừng server...${C.reset}`);
  shutdownAll(0);
});
process.on('SIGTERM', () => shutdownAll(0));
process.on('SIGHUP', () => shutdownAll(0));
process.on('exit', () => {
  if (serverChild) killProcessTree(serverChild);
  restoreTerminal();
});

// ---------------------------------------------------------------------------
// Ready Box display
// ---------------------------------------------------------------------------

function printReadyBox({ port, apiKey, shellEnabled, allowedRoots, denyPaths }) {
  const localMcpUrl = `http://127.0.0.1:${port}/mcp`;
  const dashboardUrl = `http://127.0.0.1:${port}/dashboard`;

  const lines = [
    `${C.bold}${C.green}● LOCAL MCP URL (ChatGPT / Codex, Gemini CLI, Antigravity, Cursor, VS Code)${C.reset}`,
    `  URL:    ${C.bold}${C.cyan}${localMcpUrl}${C.reset}`,
    `  Header: ${C.white}Authorization: Bearer ${apiKey}${C.reset}`,
    '',
    `${C.bold}● LOCAL DASHBOARD (chỉ máy này mở được, cần Bearer key để mở khóa)${C.reset}`,
    `  ${C.green}${dashboardUrl}${C.reset}`,
    '',
    `${C.bold}● TRẠNG THÁI & BẢO MẬT${C.reset}`,
    `  Shell: ${shellEnabled ? `${C.yellow}BẬT${C.reset}` : `${C.green}TẮT${C.reset}`}  •  Thư mục cho phép: ${C.bold}${allowedRoots.length}${C.reset}  •  Đường dẫn chặn: ${C.bold}${denyPaths.length}${C.reset}`,
    `  ${C.yellow}⚠${C.reset} Không chia sẻ Bearer key cho người khác.`,
    ...(shellEnabled
      ? [`  ${C.yellow}⚠${C.reset} Lệnh shell chạy với toàn quyền tài khoản của bạn. Tắt: ${C.bold}MCP_ENABLE_SHELL=false${C.reset}.`]
      : []),
    `  • File bàn giao tự động: ${C.cyan}${path.join('data', 'HANDOFF.md')}${C.reset}`,
    `  • Xem hướng dẫn đầy đủ: ${C.cyan}HUONG-DAN.md${C.reset}`,
    `  • Nhấn ${C.bold}Ctrl+C${C.reset} để dừng server.`,
  ];

  console.log('');
  drawBox(lines, 'AI Handoff MCP • Sẵn sàng', C.green);
  console.log('');
}

// ---------------------------------------------------------------------------
// Main flow
// ---------------------------------------------------------------------------

async function main() {
  const cliOpts = parseArgs(process.argv.slice(2));
  if (cliOpts.help) {
    printHelp();
    process.exit(0);
  }

  const hasEnv = fs.existsSync(ENV_FILE);
  let envMap = parseEnvFile(ENV_FILE);

  if (!hasEnv || cliOpts.setup) {
    const wizardResult = await runSetupWizard(envMap, cliOpts);
    if (wizardResult.cancelled) {
      console.log(`${C.yellow}Đã hủy cấu hình.${C.reset}`);
      process.exit(0);
    }

    const { backupPath } = saveEnvConfig(wizardResult.config, envMap);
    console.log(`${C.green}[✓] Đã lưu cấu hình vào: ${ENV_FILE}${C.reset}`);
    if (backupPath) {
      console.log(`${C.gray}    (Đã sao lưu .env cũ tại: ${path.basename(backupPath)})${C.reset}`);
    }

    if (cliOpts.setupOnly) {
      console.log(`${C.cyan}Chạy .\\start.ps1 bất cứ lúc nào để khởi động server.${C.reset}`);
      process.exit(0);
    }

    envMap = parseEnvFile(ENV_FILE);
  }

  const port = cliOpts.port || Number(envMap.PORT || envMap.MCP_PORT) || DEFAULT_PORT;
  const host = envMap.MCP_HOST || '127.0.0.1';
  const shellEnabled = parseBool(envMap.MCP_ENABLE_SHELL, false);
  const apiKey = envMap.MCP_API_KEY || '';
  const allowedRoots = uniquePaths([
    ...(envMap.MCP_ACTIVE_PROJECT ? [envMap.MCP_ACTIVE_PROJECT] : readPathList(envMap.MCP_ALLOWED_ROOTS)),
    ...readPathList(envMap.MCP_EXTRA_ROOTS),
  ]);
  const denyPaths = uniquePaths([ENV_FILE, ...readPathList(envMap.MCP_DENY_PATHS)]);

  // Verify port availability before spawning server
  const portFree = await isPortFree(port, host);
  if (!portFree) {
    console.error(`${C.red}[x] Cổng ${host}:${port} đang được sử dụng bởi tiến trình khác.${C.reset}`);
    console.error(`    Hãy tắt tiến trình cũ hoặc chạy ${C.bold}.\\setup.ps1${C.reset} để chọn cổng khác (hoặc truyền --port <số>).`);
    process.exit(1);
  }

  if (!fs.existsSync(SERVER_FILE)) {
    console.error(`${C.red}[x] Không tìm thấy server: ${SERVER_FILE}${C.reset}`);
    process.exit(1);
  }

  console.log(`${C.cyan}[*] Đang khởi động AI Handoff MCP server tại http://${host}:${port} ...${C.reset}`);

  const serverArgs = [SERVER_FILE, '--transport', 'http', '--env-file', ENV_FILE];
  if (cliOpts.port) {
    serverArgs.push('--port', String(cliOpts.port));
  }

  let serverStderr = '';
  serverChild = spawn(process.execPath, serverArgs, {
    env: buildCleanChildEnv(),
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  });

  serverChild.stderr.on('data', (chunk) => {
    const text = chunk.toString('utf8');
    serverStderr = (serverStderr + text).slice(-4000);
  });

  serverChild.stdout.on('data', () => {
    // Kept quiet so the Ready Box stays clean
  });

  serverChild.on('exit', (code) => {
    if (!shuttingDown) {
      console.error(`${C.red}[x] Server đã dừng đột ngột (mã ${code}).${C.reset}`);
      if (serverStderr.trim()) {
        console.error(serverStderr.trim());
      }
      shutdownAll(code || 1);
    }
  });

  const healthy = await waitForServerHealth(port, host, 15000);
  if (!healthy) {
    console.error(`${C.red}[x] Server không phản hồi tại http://${host}:${port}/health sau 15 giây.${C.reset}`);
    if (serverStderr.trim()) {
      console.error(serverStderr.trim());
    }
    shutdownAll(1);
  }

  console.log(`${C.green}[✓] Server MCP đã sẵn sàng (http://${host}:${port}).${C.reset}`);

  printReadyBox({
    port,
    apiKey,
    shellEnabled,
    allowedRoots,
    denyPaths,
  });
}

main().catch((err) => {
  restoreTerminal();
  console.error(`${C.red}[x] Lỗi launcher: ${err?.message || err}${C.reset}`);
  shutdownAll(1);
});
