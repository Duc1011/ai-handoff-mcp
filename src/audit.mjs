import fs from 'node:fs';
import path from 'node:path';

const SENSITIVE_KEY_RE = /(api[_-]?key|token|secret|password|authorization|cookie|credential)/i;
const MAX_STRING_LEN = 500;
const MAX_ERROR_LEN = 1000;
const MAX_ARRAY_ITEMS = 50;
const MAX_OBJECT_KEYS = 50;
const MAX_DEPTH = 6;

function truncateString(str, maxLen = MAX_STRING_LEN) {
  if (str.length <= maxLen) return str;
  return `${str.slice(0, maxLen)}... [truncated ${str.length} chars]`;
}

function sanitizeValue(value, depth = 0, seen = new WeakSet()) {
  if (value === null || value === undefined) return value;

  const type = typeof value;
  if (type === 'string') return truncateString(value, MAX_STRING_LEN);
  if (type === 'number' || type === 'boolean') return value;
  if (type === 'bigint') return value.toString();
  if (type === 'function') return '[Function]';
  if (type === 'symbol') return value.toString();

  if (depth >= MAX_DEPTH) return '[MaxDepth]';

  if (value instanceof Error) {
    return truncateString(value.message || String(value), MAX_ERROR_LEN);
  }

  if (Buffer.isBuffer(value)) {
    return `[Buffer ${value.length} bytes]`;
  }

  if (seen.has(value)) return '[Circular]';
  seen.add(value);

  try {
    if (Array.isArray(value)) {
      const sliced = value.slice(0, MAX_ARRAY_ITEMS).map((item) => sanitizeValue(item, depth + 1, seen));
      if (value.length > MAX_ARRAY_ITEMS) {
        sliced.push(`... [${value.length - MAX_ARRAY_ITEMS} more items]`);
      }
      return sliced;
    }

    const keys = Object.keys(value);
    const out = {};
    const limit = Math.min(keys.length, MAX_OBJECT_KEYS);
    for (let i = 0; i < limit; i += 1) {
      const key = keys[i];
      if (SENSITIVE_KEY_RE.test(key)) {
        out[key] = '[REDACTED]';
      } else {
        out[key] = sanitizeValue(value[key], depth + 1, seen);
      }
    }
    if (keys.length > MAX_OBJECT_KEYS) {
      out.__truncatedKeys = keys.length - MAX_OBJECT_KEYS;
    }
    return out;
  } finally {
    seen.delete(value);
  }
}

function formatError(error) {
  if (error === undefined || error === null || error === '') return null;
  if (error instanceof Error) return truncateString(error.message || String(error), MAX_ERROR_LEN);
  return truncateString(String(error), MAX_ERROR_LEN);
}

export function createAuditLogger(dataDir) {
  const resolvedDir = path.resolve(dataDir);
  const logPath = path.join(resolvedDir, 'audit.jsonl');

  fs.mkdirSync(resolvedDir, { recursive: true });

  function logEvent({ tool, args, ok, durationMs, error = null, client = null } = {}) {
    const entry = {
      ts: new Date().toISOString(),
      tool: tool != null ? String(tool) : 'unknown',
      args: args !== undefined ? sanitizeValue(args) : null,
      ok: Boolean(ok),
      durationMs: Number.isFinite(durationMs) && durationMs >= 0 ? Math.round(durationMs) : 0,
      error: formatError(error),
      client: client != null && client !== '' ? String(client) : null,
    };

    try {
      fs.mkdirSync(resolvedDir, { recursive: true });
      fs.appendFileSync(logPath, `${JSON.stringify(entry)}\n`, 'utf8');
    } catch (err) {
      console.error(`[audit] Failed to write audit log: ${err?.message ?? err}`);
    }
  }

  /**
   * Returns up to `limit` most recent audit entries, ordered newest first.
   * Returns [] if the audit log file does not exist yet.
   */
  function readRecent(limit = 100) {
    const count = Number.isFinite(limit) ? Math.floor(limit) : 100;
    if (count <= 0 || !fs.existsSync(logPath)) return [];

    const raw = fs.readFileSync(logPath, 'utf8');
    const lines = raw.split(/\r?\n/);
    const entries = [];

    for (let i = lines.length - 1; i >= 0 && entries.length < count; i -= 1) {
      const line = lines[i].trim();
      if (!line) continue;
      try {
        entries.push(JSON.parse(line));
      } catch {
        // Skip malformed lines gracefully.
      }
    }

    return entries;
  }

  return {
    logEvent,
    readRecent,
  };
}
