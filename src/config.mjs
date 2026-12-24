import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const DEFAULT_ROOT_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const IS_WIN = process.platform === 'win32';

function expandHome(input) {
  if (typeof input !== 'string') return input;
  const trimmed = input.trim();
  if (trimmed === '~') return os.homedir();
  if (trimmed.startsWith('~/') || trimmed.startsWith('~\\')) {
    return path.join(os.homedir(), trimmed.slice(2));
  }
  return trimmed;
}

/**
 * Folder lists are separated by `,` or `;`. Those characters are legal in folder names ("C,C++,C#"),
 * so a list that contains such a name is written with `|`, which Windows never allows in a name.
 */
export function splitPathList(raw) {
  if (!raw || typeof raw !== 'string') return [];
  return raw
    .split(raw.includes('|') ? '|' : /[,;]/)
    .map((entry) => entry.trim())
    .filter(Boolean);
}

export function joinPathList(paths) {
  if (!paths.some((p) => /[,;]/.test(p))) return paths.join(',');
  return paths.length === 1 ? `${paths[0]}|` : paths.join('|');
}

function parseBool(value, fallback) {
  if (value === undefined || value === null || value === '') return fallback;
  const norm = String(value).trim().toLowerCase();
  if (['1', 'true', 'yes', 'on'].includes(norm)) return true;
  if (['0', 'false', 'no', 'off'].includes(norm)) return false;
  return fallback;
}

function parsePositiveInt(value, fallback, { allowZero = false } = {}) {
  if (value === undefined || value === null || value === '') return fallback;
  const parsed = Number.parseInt(String(value).trim(), 10);
  if (!Number.isFinite(parsed)) return fallback;
  if (allowZero ? parsed < 0 : parsed <= 0) return fallback;
  return parsed;
}

function dedupePaths(paths) {
  const seen = new Set();
  const result = [];
  for (const p of paths) {
    const resolved = path.resolve(p);
    const key = IS_WIN ? resolved.toLowerCase() : resolved;
    if (!seen.has(key)) {
      seen.add(key);
      result.push(resolved);
    }
  }
  return result;
}

/**
 * Parses a .env file without unescaping backslashes inside quotes
 * so Windows paths like "C:\Users\name\project" remain intact.
 */
function parseEnvFile(filePath) {
  const result = {};
  if (!filePath || !fs.existsSync(filePath)) return result;

  const raw = fs.readFileSync(filePath, 'utf8');
  const lines = raw.split(/\r?\n/);

  for (const originalLine of lines) {
    const line = originalLine.trim();
    if (!line || line.startsWith('#')) continue;

    const withoutExport = line.startsWith('export ') ? line.slice(7).trim() : line;
    const eqIndex = withoutExport.indexOf('=');
    if (eqIndex <= 0) continue;

    const key = withoutExport.slice(0, eqIndex).trim();
    if (!key) continue;

    let value = withoutExport.slice(eqIndex + 1).trim();

    if (value.length >= 2 && ((value.startsWith('"') && value.endsWith('"')) || (value.startsWith("'") && value.endsWith("'")))) {
      // Strip surrounding quotes verbatim; never unescape backslashes.
      value = value.slice(1, -1);
    } else {
      // Strip inline comments preceded by whitespace for unquoted values.
      const commentIdx = value.search(/\s+#/);
      if (commentIdx !== -1) {
        value = value.slice(0, commentIdx).trim();
      }
    }

    result[key] = value;
  }

  return result;
}

function parseCliArgs(argv) {
  const cli = {};

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--') break;
    if (!arg.startsWith('--')) continue;

    let flag = arg;
    let inlineValue;
    const eqIdx = arg.indexOf('=');
    if (eqIdx !== -1) {
      flag = arg.slice(0, eqIdx);
      inlineValue = arg.slice(eqIdx + 1);
    }

    const consumeValue = () => {
      if (inlineValue !== undefined) return inlineValue;
      const next = argv[i + 1];
      if (next === undefined || next.startsWith('--')) {
        throw new Error(`Missing value for CLI flag ${flag}`);
      }
      i += 1;
      return next;
    };

    switch (flag) {
      case '--transport':
        cli.transport = consumeValue();
        break;
      case '--stdio':
        cli.transport = 'stdio';
        break;
      case '--http':
        cli.transport = 'http';
        break;
      case '--port':
        cli.port = consumeValue();
        break;
      case '--host':
        cli.host = consumeValue();
        break;
      case '--env-file':
        cli.envFile = consumeValue();
        break;
      case '--no-auth':
        cli.noAuth = true;
        break;
      case '--enable-shell':
        cli.shellEnabled = true;
        break;
      case '--disable-shell':
        cli.shellEnabled = false;
        break;
      default:
        // Ignore unknown flags so callers can pass through extra args if needed.
        break;
    }
  }

  return cli;
}

const LOOPBACK_HOSTS = /^(localhost|127(\.\d{1,3}){3}|::1|\[::1\])$/i;
/** Placeholder from .env.example; a server using it would accept a key anyone can read on GitHub. */
const SAMPLE_API_KEY = 'CHANGE_ME_GENERATE_32_BYTE_KEY';

export function isLoopbackHost(host) {
  return LOOPBACK_HOSTS.test(String(host ?? '').trim());
}

function configError(message) {
  return Object.assign(new Error(message), { code: 'INVALID_CONFIG' });
}

export function loadConfig(argv = process.argv.slice(2)) {
  const rootDir = DEFAULT_ROOT_DIR;
  const cli = parseCliArgs(argv);

  const envFile = cli.envFile
    ? path.resolve(expandHome(cli.envFile))
    : path.join(rootDir, '.env');

  const dotEnv = parseEnvFile(envFile);
  const getEnv = (key) => process.env[key] ?? dotEnv[key];

  const transport = (cli.transport ?? getEnv('MCP_TRANSPORT') ?? 'http').trim().toLowerCase();
  if (transport !== 'http' && transport !== 'stdio') {
    throw configError(`Invalid transport "${transport}". Expected "http" or "stdio".`);
  }

  const rawPort = cli.port ?? getEnv('MCP_PORT') ?? getEnv('PORT');
  const parsedPort = parsePositiveInt(rawPort, 8123, { allowZero: true });
  const port = parsedPort <= 65535 ? parsedPort : 8123;

  const host = (cli.host ?? getEnv('MCP_HOST') ?? '').trim() || '127.0.0.1';
  const apiKey = String(getEnv('MCP_API_KEY') ?? '').trim();
  if (transport === 'http') {
    // This server is for programs on this computer only, and always behind a private key.
    if (!isLoopbackHost(host)) {
      throw configError(`MCP_HOST must be 127.0.0.1, ::1 or localhost, not "${host}". This server never listens on the network.`);
    }
    if (cli.noAuth || parseBool(getEnv('MCP_NO_AUTH'), false)) {
      throw configError('Running the HTTP server without a key is not supported. Remove --no-auth / MCP_NO_AUTH.');
    }
    if (!apiKey || apiKey === SAMPLE_API_KEY) {
      throw configError('MCP_API_KEY is missing or still the sample value. Run setup.ps1 or start the desktop app to create one.');
    }
  }

  // Folder access: the open project plus folders the user granted on purpose (MCP_EXTRA_ROOTS).
  // MCP_ALLOWED_ROOTS alone still works for set-ups without an open project. When a project is
  // open it is not a grant, because v1.0.0 kept every earlier project in that list.
  const paths = (key) => dedupePaths(splitPathList(getEnv(key)).map(expandHome));
  const activeProject = dedupePaths([expandHome(String(getEnv('MCP_ACTIVE_PROJECT') ?? ''))].filter(Boolean))[0] ?? '';
  const allowedRoots = dedupePaths([
    ...(activeProject ? [activeProject] : paths('MCP_ALLOWED_ROOTS')),
    ...paths('MCP_EXTRA_ROOTS'),
  ]);

  const rawDataDir = String(getEnv('MCP_DATA_DIR') ?? '').trim();
  const dataDir = rawDataDir ? path.resolve(rootDir, expandHome(rawDataDir)) : path.join(rootDir, 'data');

  return {
    transport,
    port,
    host,
    apiKey,
    activeProject,
    allowedRoots,
    deniedPaths: dedupePaths([...paths('MCP_DENY_PATHS'), envFile]),
    shellEnabled: cli.shellEnabled ?? parseBool(getEnv('MCP_ENABLE_SHELL'), false),
    shellEnvAllow: String(getEnv('MCP_SHELL_ENV_ALLOW') ?? '').split(/[,;\s]+/).filter(Boolean),
    commandTimeout: parsePositiveInt(getEnv('MCP_COMMAND_TIMEOUT'), 30000),
    maxOutput: parsePositiveInt(getEnv('MCP_MAX_OUTPUT'), 1048576),
    auditDetail: parseBool(getEnv('MCP_AUDIT_DETAIL'), false),
    dataDir,
    envFile,
    rootDir,
  };
}

/** The server does not start until there is a folder it may work in. */
export function assertUsableProject({ activeProject, allowedRoots }) {
  const isDirectory = (p) => fs.statSync(p, { throwIfNoEntry: false })?.isDirectory() ?? false;
  if (activeProject && !isDirectory(activeProject)) {
    throw configError(`The project folder does not exist: ${activeProject}. Choose a project in the desktop app or fix MCP_ACTIVE_PROJECT.`);
  }
  if (!allowedRoots.some(isDirectory)) {
    throw configError('No project folder is set. Choose one in the desktop app, run setup.ps1, or set MCP_ACTIVE_PROJECT in .env.');
  }
}
