import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const IS_WIN = process.platform === 'win32';
const MAX_SYMLINK_HOPS = 40;

function expandHome(input) {
  if (input === '~') return os.homedir();
  if (input.startsWith('~/') || input.startsWith('~\\')) {
    return path.join(os.homedir(), input.slice(2));
  }
  return input;
}

function normalizeForCompare(p) {
  let normalized = path.resolve(p);
  const root = path.parse(normalized).root;
  while (
    normalized.length > root.length &&
    (normalized.endsWith(path.sep) || normalized.endsWith('/'))
  ) {
    normalized = normalized.slice(0, -1);
  }
  return IS_WIN ? normalized.toLowerCase() : normalized;
}

function isSameOrInside(candidate, base) {
  const c = normalizeForCompare(candidate);
  const b = normalizeForCompare(base);
  if (c === b) return true;
  const prefix = b.endsWith(path.sep) ? b : b + path.sep;
  return c.startsWith(prefix);
}

function makeCodeError(code, message) {
  const err = new Error(message);
  err.code = code;
  return err;
}

/** The app's own files in the data folder. They are changed only through the hub, never as plain files. */
const DATA_FILES = [
  'hub.json', 'hub.json.bak', 'hub.lock', 'HANDOFF.md', 'backups', 'app-instance.json', 'server-process.json',
  'audit.jsonl', 'audit.1.jsonl', 'audit.2.jsonl', 'audit.3.jsonl', 'audit.lock',
];

/**
 * Resolves a path via fs.realpathSync when it exists. For paths that do not
 * exist yet, walks up to the nearest existing ancestor, resolves its realpath,
 * and re-joins the remaining relative segments. Also follows dangling symlinks
 * so writes through a dangling link cannot escape the sandbox.
 */
function resolveRealPath(targetPath, depth = 0) {
  if (depth > MAX_SYMLINK_HOPS) {
    throw makeCodeError('ELOOP', `Too many levels of symbolic links while resolving "${targetPath}"`);
  }

  let current = path.resolve(targetPath);
  const remainder = [];

  while (true) {
    try {
      const real = fs.realpathSync(current);
      return remainder.length > 0 ? path.join(real, ...remainder.reverse()) : real;
    } catch (err) {
      if (err && (err.code === 'ENOENT' || err.code === 'ENOTDIR')) {
        // Detect dangling symlinks before falling back to the parent directory.
        try {
          const stat = fs.lstatSync(current);
          if (stat.isSymbolicLink()) {
            const linkTarget = fs.readlinkSync(current);
            const resolvedTarget = path.resolve(path.dirname(current), linkTarget);
            const finalTarget = resolveRealPath(resolvedTarget, depth + 1);
            return remainder.length > 0
              ? path.join(finalTarget, ...remainder.reverse())
              : finalTarget;
          }
        } catch {
          // Not a symlink; continue walking up to the nearest existing ancestor.
        }

        const parent = path.dirname(current);
        if (parent === current) {
          const fallback = path.resolve(targetPath);
          return fallback;
        }
        remainder.push(path.basename(current));
        current = parent;
        continue;
      }

      // Unexpected fs error (e.g., EACCES); rethrow for explicit checks or handle safely.
      throw err;
    }
  }
}

function safeResolveRealPath(targetPath) {
  try {
    return resolveRealPath(targetPath);
  } catch (err) {
    if (err && err.code === 'ELOOP') throw err;
    return path.resolve(targetPath);
  }
}

function dedupeResolved(paths) {
  const seen = new Set();
  const out = [];
  for (const p of paths) {
    const key = normalizeForCompare(p);
    if (!seen.has(key)) {
      seen.add(key);
      out.push(p);
    }
  }
  return out;
}

export function createSandbox(config = {}) {
  const rawAllowed = Array.isArray(config.allowedRoots) ? config.allowedRoots : [];
  const rawDenied = Array.isArray(config.deniedPaths) ? [...config.deniedPaths] : [];

  if (config.envFile) {
    rawDenied.push(config.envFile);
  }

  const allowedRoots = dedupeResolved(
    rawAllowed
      .filter((entry) => typeof entry === 'string' && entry.trim().length > 0)
      .map((entry) => safeResolveRealPath(expandHome(entry.trim())))
  );

  if (config.dataDir) {
    rawDenied.push(...DATA_FILES.map((name) => path.join(config.dataDir, name)));
    // Block the whole folder too, unless the user keeps the project itself inside it.
    const dataDir = safeResolveRealPath(config.dataDir);
    if (!allowedRoots.some((root) => isSameOrInside(root, dataDir))) rawDenied.push(dataDir);
  }

  /** Copies of .env made before each settings change hold the same key as .env itself. */
  const envBackupPrefix = config.envFile
    ? `${normalizeForCompare(safeResolveRealPath(expandHome(config.envFile.trim())))}.backup.`
    : null;

  const deniedPaths = dedupeResolved(
    rawDenied
      .filter((entry) => typeof entry === 'string' && entry.trim().length > 0)
      .map((entry) => safeResolveRealPath(expandHome(entry.trim())))
  );

  const defaultBaseDir = allowedRoots[0] ?? path.resolve(process.cwd());

  function toLexicalPath(inputPath) {
    if (typeof inputPath !== 'string' || inputPath.trim().length === 0) {
      throw makeCodeError('INVALID_PATH', 'Path must be a non-empty string.');
    }
    if (inputPath.includes('\0')) {
      throw makeCodeError('INVALID_PATH', 'Path must not contain null bytes.');
    }
    const expanded = expandHome(inputPath.trim());
    return path.isAbsolute(expanded)
      ? path.resolve(expanded)
      : path.resolve(defaultBaseDir, expanded);
  }

  function matchesDenied(candidatePath) {
    if (envBackupPrefix && normalizeForCompare(candidatePath).startsWith(envBackupPrefix)) return true;
    return deniedPaths.some((denied) => isSameOrInside(candidatePath, denied));
  }

  /** True when a blocked path sits below this folder: moving or deleting the folder would affect it. */
  function containsDenied(resolvedPath) {
    return deniedPaths.some((denied) => isSameOrInside(denied, resolvedPath) && fs.existsSync(denied));
  }

  function matchesAllowed(candidatePath) {
    return allowedRoots.some((root) => isSameOrInside(candidatePath, root));
  }

  function isPathDenied(targetPath) {
    if (typeof targetPath !== 'string' || targetPath.trim().length === 0 || targetPath.includes('\0')) {
      return true;
    }
    const lexical = toLexicalPath(targetPath);
    if (matchesDenied(lexical)) return true;
    const resolved = safeResolveRealPath(lexical);
    return matchesDenied(resolved);
  }

  function isPathAllowed(targetPath) {
    if (typeof targetPath !== 'string' || targetPath.trim().length === 0 || targetPath.includes('\0')) {
      return false;
    }
    const lexical = toLexicalPath(targetPath);
    if (matchesDenied(lexical)) return false;
    const resolved = safeResolveRealPath(lexical);
    if (matchesDenied(resolved)) return false;
    return matchesAllowed(resolved);
  }

  function assertAllowedPath(inputPath, opts = { mustExist: false }) {
    const lexical = toLexicalPath(inputPath);
    const resolved = resolveRealPath(lexical);

    if (matchesDenied(lexical) || matchesDenied(resolved)) {
      throw makeCodeError('PATH_DENIED', `Access denied for path: ${inputPath}`);
    }

    if (!matchesAllowed(resolved)) {
      throw makeCodeError('PATH_OUTSIDE_ROOTS', `Path is outside allowed roots: ${inputPath}`);
    }

    if (opts && opts.mustExist && !fs.existsSync(resolved)) {
      throw makeCodeError('ENOENT', `Path does not exist: ${resolved}`);
    }

    return resolved;
  }

  return {
    assertAllowedPath,
    isPathDenied,
    isPathAllowed,
    containsDenied,
    allowedRoots: [...allowedRoots],
    deniedPaths: [...deniedPaths],
  };
}
