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

function splitPathList(raw) {
  if (!raw || typeof raw !== 'string') return [];
  return raw
    .split(/[,;]/)
    .map((entry) => entry.trim())
    .filter(Boolean);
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

export function loadConfig(argv = process.argv.slice(2)) {
  const rootDir = DEFAULT_ROOT_DIR;
  const cli = parseCliArgs(argv);

  const envFile = cli.envFile
    ? path.resolve(expandHome(cli.envFile))
    : path.join(rootDir, '.env');

  const dotEnv = parseEnvFile(envFile);
  const getEnv = (key) => {
    if (process.env[key] !== undefined) return process.env[key];
    if (dotEnv[key] !== undefined) return dotEnv[key];
    return undefined;
  };

  const rawTransport = (cli.transport ?? getEnv('MCP_TRANSPORT') ?? 'http').trim().toLowerCase();
  if (rawTransport !== 'http' && rawTransport !== 'stdio') {
    throw new Error(`Invalid transport "${rawTransport}". Expected "http" or "stdio".`);
  }
  const transport = rawTransport;

  const rawPort = cli.port ?? getEnv('MCP_PORT') ?? getEnv('PORT');
  const parsedPort = parsePositiveInt(rawPort, 8123, { allowZero: true });
  const port = parsedPort <= 65535 ? parsedPort : 8123;

  const host = (cli.host ?? getEnv('MCP_HOST') ?? '127.0.0.1').trim() || '127.0.0.1';

  const noAuth = cli.noAuth === true ? true : parseBool(getEnv('MCP_NO_AUTH'), false);
  const apiKey = noAuth ? '' : String(getEnv('MCP_API_KEY') ?? '').trim();

  const rawAllowedRoots = splitPathList(getEnv('MCP_ALLOWED_ROOTS'));
  const allowedRoots = rawAllowedRoots.length > 0
    ? dedupePaths(rawAllowedRoots.map((entry) => path.resolve(expandHome(entry))))
    : [path.resolve(os.homedir())];

  const rawDeniedPaths = splitPathList(getEnv('MCP_DENY_PATHS'));
  const deniedPaths = dedupePaths([
    ...rawDeniedPaths.map((entry) => path.resolve(expandHome(entry))),
    envFile,
  ]);

  const shellEnabled = cli.shellEnabled !== undefined
    ? cli.shellEnabled
    : parseBool(getEnv('MCP_ENABLE_SHELL'), true);

  const commandTimeout = parsePositiveInt(getEnv('MCP_COMMAND_TIMEOUT'), 30000);
  const maxOutput = parsePositiveInt(getEnv('MCP_MAX_OUTPUT'), 1048576);

  const rawDataDir = getEnv('MCP_DATA_DIR');
  const dataDir = rawDataDir && rawDataDir.trim()
    ? path.resolve(rootDir, expandHome(rawDataDir))
    : path.join(rootDir, 'data');

  const activeProject = String(getEnv('MCP_ACTIVE_PROJECT') ?? '').trim();

  return {
    transport,
    port,
    host,
    apiKey,
    noAuth,
    allowedRoots,
    deniedPaths,
    shellEnabled,
    commandTimeout,
    maxOutput,
    dataDir,
    envFile,
    rootDir,
    activeProject,
  };
}
