/**
 * How a project folder is identified. Must give the same answer as desktop-rust/src/project.rs:
 * both are checked against tests/fixtures/project-keys.json.
 */
import path from 'node:path';

const IS_WIN = process.platform === 'win32';

function looksLikeWindowsPath(value) {
  return /^[a-zA-Z]:([\\/]|$)/.test(value) || value.startsWith('\\\\');
}

/** Tidy a folder path for storage and display: separators, `.`/`..`, trailing slash, `\\?\` prefix. */
export function cleanProjectDir(dir) {
  if (typeof dir !== 'string') return '';
  let value = dir.trim();
  if (value.length >= 2 && /^(["']).*\1$/s.test(value)) value = value.slice(1, -1).trim();
  if (!value) return '';
  if (value.startsWith('\\\\?\\UNC\\')) value = `\\\\${value.slice(8)}`;
  else if (value.startsWith('\\\\?\\')) value = value.slice(4);

  if (IS_WIN || looksLikeWindowsPath(value)) {
    const drive = /^[a-zA-Z]:$/.test(value) ? `${value}\\` : value;
    const normalized = path.win32.normalize(drive);
    return /^[a-zA-Z]:\\$/.test(normalized) ? normalized : normalized.replace(/\\+$/, '');
  }
  const normalized = path.posix.normalize(value);
  return normalized === '/' ? normalized : normalized.replace(/\/+$/, '');
}

/** Comparison key: two spellings of the same folder have the same key. Empty for "no project". */
export function projectKey(dir) {
  const clean = cleanProjectDir(dir);
  return clean && (IS_WIN || looksLikeWindowsPath(clean)) ? clean.toLowerCase() : clean;
}

export function sameProject(a, b) {
  const key = projectKey(a);
  return key !== '' && key === projectKey(b);
}

/** True when `child` is `parent` itself or a folder below it. */
export function isSameOrInside(child, parent) {
  const c = projectKey(child);
  const p = projectKey(parent);
  if (!c || !p) return false;
  if (c === p) return true;
  const sep = looksLikeWindowsPath(p) || IS_WIN ? '\\' : '/';
  return c.startsWith(p.endsWith(sep) ? p : p + sep);
}
