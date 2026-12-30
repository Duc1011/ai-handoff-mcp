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
  'hub.json', 'hub.json.bak', 'hub.lock', 'HANDOFF.md', 'backups', 'app-instance.json', 'server-process.json', 'upgrade-notice.json', 'courier',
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

/**
 * Where a path is stored, once its links are resolved. Windows opens one file under several names, such
 * as a short name ("ENV~1" for ".env") or a mapped drive, and fs.realpathSync keeps those as written.
 */
function locate(resolvedPath) {
  if (!IS_WIN) return resolvedPath;
  let existing = resolvedPath;
  while (true) {
    try {
      const stored = fs.realpathSync.native(path.toNamespacedPath(existing));
      return path.join(stored, path.relative(existing, resolvedPath));
    } catch (err) {
      const parent = path.dirname(existing);
      if ((err?.code === 'ENOENT' || err?.code === 'ENOTDIR') && parent !== existing) {
        existing = parent;
        continue;
      }
      // Some RAM disks cannot tell. Refuse there what may be a short name.
      if (/~\d/.test(resolvedPath)) throw err;
      return resolvedPath;
    }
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

/** A path whose links are resolved, and the name it is stored under where that differs. */
function namesOf(resolvedPath) {
  try {
    return dedupeResolved([resolvedPath, locate(resolvedPath)]);
  } catch {
    return [resolvedPath];
  }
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
  const roots = dedupeResolved(allowedRoots.flatMap(namesOf));

  if (config.dataDir) {
    rawDenied.push(...DATA_FILES.map((name) => path.join(config.dataDir, name)));
    // Block the whole folder too, unless the user keeps the project itself inside it.
    if (!containsRoot(safeResolveRealPath(config.dataDir))) rawDenied.push(config.dataDir);
  }

  const deniedPaths = dedupeResolved(
    rawDenied
      .filter((entry) => typeof entry === 'string' && entry.trim().length > 0)
      .flatMap((entry) => namesOf(safeResolveRealPath(expandHome(entry.trim()))))
  );

  /** Copies of .env made before each settings change hold the same key as .env itself. */
  const envBackupPrefixes = config.envFile
    ? namesOf(safeResolveRealPath(expandHome(config.envFile.trim()))).map((p) => `${normalizeForCompare(p)}.backup.`)
    : [];

  const defaultBaseDir = allowedRoots[0] ?? path.resolve(process.cwd());

  /** Full path as the caller wrote it, links not resolved. */
  function asWritten(inputPath) {
    if (typeof inputPath !== 'string' || inputPath.trim().length === 0) {
      throw makeCodeError('INVALID_PATH', 'Path must be a non-empty string.');
    }
    if (inputPath.includes('\0')) {
      throw makeCodeError('INVALID_PATH', 'Path must not contain null bytes.');
    }
    const expanded = expandHome(inputPath.trim());
    const lexical = path.isAbsolute(expanded)
      ? path.resolve(expanded)
      : path.resolve(defaultBaseDir, expanded);
    // ".env::$DATA" is ".env" itself: Windows reads "name:stream" as a stream of the file.
    if (IS_WIN && lexical.slice(path.parse(lexical).root.length).includes(':')) {
      throw makeCodeError('INVALID_PATH', `A Windows path has no ":" after the drive letter: ${inputPath}`);
    }
    return lexical;
  }

  function matchesDenied(candidatePath) {
    const key = normalizeForCompare(candidatePath);
    if (envBackupPrefixes.some((prefix) => key.startsWith(prefix))) return true;
    return deniedPaths.some((denied) => isSameOrInside(candidatePath, denied));
  }

  function matchesAllowed(candidatePath) {
    return roots.some((root) => isSameOrInside(candidatePath, root));
  }

  /** True when `folder` is this path or lies above it, under any of their names. */
  function contains(folder, resolvedPath) {
    const inner = namesOf(resolvedPath);
    return namesOf(folder).some((outer) => inner.some((name) => isSameOrInside(name, outer)));
  }

  /** True when a `.env.backup.*` file sits inside this folder, even if `.env` itself was removed. */
  function hasEnvBackupIn(folder) {
    if (envBackupPrefixes.length === 0) return false;
    const folderNames = namesOf(folder).map(normalizeForCompare);
    for (const prefix of envBackupPrefixes) {
      const backupDir = path.dirname(prefix);
      const basePrefix = path.basename(prefix);
      if (!folderNames.some((outer) => isSameOrInside(backupDir, outer))) continue;
      try {
        if (fs.readdirSync(backupDir).some((name) => (IS_WIN ? name.toLowerCase() : name).startsWith(basePrefix))) {
          return true;
        }
      } catch {
        // Directory does not exist or cannot be read.
      }
    }
    return false;
  }

  /** True when a blocked path sits below this folder: moving or deleting the folder would affect it. */
  function containsDenied(folder) {
    return deniedPaths.some((denied) => contains(folder, denied) && fs.existsSync(denied)) || hasEnvBackupIn(folder);
  }

  /** True for a project folder itself and for every folder above one. */
  function containsRoot(folder) {
    return allowedRoots.some((root) => contains(folder, root));
  }

  function assertAllowedPath(inputPath, opts = { mustExist: false }) {
    const lexical = asWritten(inputPath);
    const resolved = resolveRealPath(lexical);
    const located = locate(resolved);

    if ([...new Set([lexical, resolved, located])].some(matchesDenied)) {
      throw makeCodeError('PATH_DENIED', `Access denied for path: ${inputPath}`);
    }

    if (!matchesAllowed(resolved) && !matchesAllowed(located)) {
      throw makeCodeError('PATH_OUTSIDE_ROOTS', `Path is outside allowed roots: ${inputPath}`);
    }

    if (opts && opts.mustExist && !fs.existsSync(resolved)) {
      throw makeCodeError('ENOENT', `Path does not exist: ${resolved}`);
    }

    return resolved;
  }

  return {
    assertAllowedPath,
    asWritten,
    contains,
    containsDenied,
    containsRoot,
    allowedRoots: [...allowedRoots],
  };
}
