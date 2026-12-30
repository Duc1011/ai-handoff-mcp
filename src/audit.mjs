/**
 * Audit log (data/audit.jsonl): which tool ran, when, for how long, and whether it worked.
 *
 * Arguments can hold source code, commands and summaries, so by default only metadata is written:
 * paths, ids, AI names, numbers and switches. Free text is replaced by its length. Full arguments
 * are recorded only when the user turns on MCP_AUDIT_DETAIL.
 */
import fs from 'node:fs';
import path from 'node:path';
import { readLastLines, withFileLock } from './storage.mjs';

const SENSITIVE_KEY_RE = /(api[_-]?key|token|secret|password|authorization|cookie|credential)/i;
const MAX_STRING_LEN = 500;
const MAX_ERROR_LEN = 300;
const MAX_ITEMS = 50;
const MAX_DEPTH = 6;
const DEFAULT_MAX_BYTES = 2 * 1024 * 1024;
const ARCHIVES = 3;

/** Text arguments that describe what was touched, not what it contained. */
const METADATA_KEYS = new Set([
  'path', 'paths', 'pathA', 'pathB', 'source', 'destination', 'cwd', 'projectDir', 'filesChanged', 'modifiedFiles',
  'glob', 'pattern', 'exclude', 'id', 'key', 'ai', 'fromAi', 'toAi', 'nextHandoffTo', 'author', 'completedBy',
  'updatedBy', 'status', 'priority', 'scope', 'encoding', 'shell',
]);

function truncate(value, max) {
  return value.length <= max ? value : `${value.slice(0, max)}... [${value.length} chars]`;
}

function sanitize(value, detail, key = '', depth = 0) {
  if (value === null || value === undefined || typeof value === 'number' || typeof value === 'boolean') return value;
  if (SENSITIVE_KEY_RE.test(key)) return '[REDACTED]';
  const visible = detail || METADATA_KEYS.has(key);
  if (typeof value === 'string') return visible ? truncate(value, MAX_STRING_LEN) : `[hidden: ${value.length} chars]`;
  if (depth >= MAX_DEPTH) return '[...]';
  if (Array.isArray(value)) {
    if (!visible) return `[hidden: ${value.length} items]`;
    const items = value.slice(0, MAX_ITEMS).map((item) => sanitize(item, detail, key, depth + 1));
    return value.length > MAX_ITEMS ? [...items, `... [${value.length - MAX_ITEMS} more]`] : items;
  }
  if (typeof value !== 'object') return String(value);
  return Object.fromEntries(
    Object.entries(value)
      .filter(([, v]) => v !== undefined)
      .slice(0, MAX_ITEMS)
      .map(([k, v]) => [k, sanitize(v, detail, k, depth + 1)]),
  );
}

/** Our own error texts are safe to keep; one that quotes free text carries a shorter `auditMessage`. */
function describeError(error, detail) {
  if (!error) return null;
  const message = (!detail && error.auditMessage) || error.message || String(error);
  return truncate(error.code && !message.includes(error.code) ? `[${error.code}] ${message}` : message, MAX_ERROR_LEN);
}

/**
 * @param {string} dataDir
 * @param {{ detail?: () => boolean, maxBytes?: number }} [options]
 */
export function createAuditLogger(dataDir, { detail = () => false, maxBytes = DEFAULT_MAX_BYTES } = {}) {
  const dir = path.resolve(dataDir);
  const logPath = path.join(dir, 'audit.jsonl');
  const archive = (n) => path.join(dir, `audit.${n}.jsonl`);
  fs.mkdirSync(dir, { recursive: true });

  function rotateIfLarge() {
    let size;
    try {
      size = fs.statSync(logPath).size;
    } catch (err) {
      if (err?.code === 'ENOENT') return;
      throw err;
    }
    if (size <= maxBytes) return;
    withFileLock(
      path.join(dir, 'audit.lock'),
      () => {
        let lockedSize;
        try {
          lockedSize = fs.statSync(logPath).size;
        } catch (err) {
          if (err?.code === 'ENOENT') return; // Another process rotated it first.
          throw err;
        }
        if (lockedSize <= maxBytes) return; // Another process rotated it first.
        for (let n = ARCHIVES; n >= 1; n -= 1) {
          const from = n === 1 ? logPath : archive(n - 1);
          if (fs.existsSync(from)) fs.renameSync(from, archive(n));
        }
      },
      { timeoutMs: 500 },
    );
  }

  function logEvent({ tool, args, ok, durationMs, error = null, client = null } = {}) {
    const full = Boolean(detail());
    const entry = {
      ts: new Date().toISOString(),
      tool: tool ? String(tool) : 'unknown',
      args: sanitize(args ?? null, full),
      ok: Boolean(ok),
      durationMs: durationMs >= 0 ? Math.round(durationMs) : 0,
      error: describeError(error, full),
      client: client ? String(client) : null,
    };
    try {
      fs.mkdirSync(dir, { recursive: true });
      fs.appendFileSync(logPath, `${JSON.stringify(entry)}\n`, 'utf8');
      rotateIfLarge();
    } catch (err) {
      console.error(`[audit] Failed to write audit log: ${err?.message ?? err}`);
    }
  }

  /** Up to `limit` most recent entries, newest first. Reads only the end of the log. */
  function readRecent(limit = 100) {
    const entries = [];
    for (const file of [logPath, archive(1)]) {
      if (entries.length >= limit) break;
      for (const line of readLastLines(file, limit - entries.length)) {
        try {
          entries.push(JSON.parse(line));
        } catch {
          // Skip a damaged line.
        }
      }
    }
    return entries;
  }

  return { logEvent, readRecent };
}
