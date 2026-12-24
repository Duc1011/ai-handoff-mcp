/**
 * File primitives shared by everything that writes to the data folder.
 *
 * The desktop app (Rust, desktop-rust/src/storage.rs), the HTTP server and every stdio server
 * use the same lock files and the same replace-by-rename rule, so any of them can write at any time.
 */
import fs from 'node:fs';
import path from 'node:path';
import { randomBytes } from 'node:crypto';

const IS_WIN = process.platform === 'win32';

/**
 * libuv flag (UV_FS_O_EXLOCK): on Windows the file is opened with share mode 0, so no other
 * process can open it until this handle closes. Windows closes it for us if the process dies,
 * which is why the lock can never be left behind.
 */
const O_EXCLUSIVE_WIN = 0x10000000;

const TRANSIENT = new Set(['EBUSY', 'EPERM', 'EACCES']);
const sleepCell = new Int32Array(new SharedArrayBuffer(4));

export function sleepSync(ms) {
  Atomics.wait(sleepCell, 0, 0, ms);
}

function codedError(code, message) {
  return Object.assign(new Error(message), { code });
}

/** Try once. Returns `{ release }`, or `{ blockedBy }` when someone else holds the lock. */
function openLockWindows(lockPath) {
  try {
    const { O_RDWR, O_CREAT } = fs.constants;
    const fd = fs.openSync(lockPath, O_RDWR | O_CREAT | O_EXCLUSIVE_WIN, 0o600);
    return { release: () => fs.closeSync(fd) };
  } catch (err) {
    if (TRANSIENT.has(err.code)) return { blockedBy: err.code };
    throw err;
  }
}

function processIsAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err.code === 'EPERM';
  }
}

/** Remove a lock whose owner no longer exists. Only one process at a time may do this. */
function removeAbandonedLock(lockPath) {
  const guard = `${lockPath}.steal`;
  try {
    fs.closeSync(fs.openSync(guard, 'wx', 0o600));
  } catch {
    try {
      if (Date.now() - fs.statSync(guard).mtimeMs > 10_000) fs.unlinkSync(guard);
    } catch {
      // Another process finished the clean-up first.
    }
    return;
  }
  try {
    const owner = Number.parseInt(fs.readFileSync(lockPath, 'utf8'), 10);
    const age = Date.now() - fs.statSync(lockPath).mtimeMs;
    if (Number.isInteger(owner) ? !processIsAlive(owner) : age > 5000) fs.unlinkSync(lockPath);
  } catch {
    // The owner released it in the meantime.
  } finally {
    fs.rmSync(guard, { force: true });
  }
}

function openLockPosix(lockPath) {
  try {
    const fd = fs.openSync(lockPath, 'wx', 0o600);
    fs.writeSync(fd, `${process.pid}\n`);
    fs.closeSync(fd);
    return { release: () => fs.unlinkSync(lockPath) };
  } catch (err) {
    if (err.code !== 'EEXIST') throw err;
    removeAbandonedLock(lockPath);
    return { blockedBy: err.code };
  }
}

/**
 * Run `fn` while holding an exclusive lock that every process sharing the data folder respects.
 * Synchronous on purpose: the protected work is a few milliseconds of file access.
 */
export function withFileLock(lockPath, fn, { timeoutMs = 8000 } = {}) {
  fs.mkdirSync(path.dirname(lockPath), { recursive: true });
  const deadline = Date.now() + timeoutMs;
  let pause = 3;
  let lock;
  for (;;) {
    lock = IS_WIN ? openLockWindows(lockPath) : openLockPosix(lockPath);
    if (lock.release) break;
    if (Date.now() >= deadline) {
      throw codedError(
        'STORE_BUSY',
        `Could not lock ${path.basename(lockPath)} within ${timeoutMs} ms (${lock.blockedBy}). Nothing was changed; try again.`,
      );
    }
    sleepSync(pause + Math.random() * pause);
    pause = Math.min(pause * 1.6, 40);
  }
  try {
    return fn();
  } finally {
    lock.release();
  }
}

/** Retry an operation that antivirus scanners or a concurrent replace can briefly block on Windows. */
function retryTransient(fn, timeoutMs = 2000) {
  const deadline = Date.now() + timeoutMs;
  let pause = 5;
  for (;;) {
    try {
      return fn();
    } catch (err) {
      if (!TRANSIENT.has(err.code) || Date.now() >= deadline) throw err;
    }
    sleepSync(pause);
    pause = Math.min(pause * 2, 80);
  }
}

/** Text content of a file, or `null` when it does not exist. Any other failure is reported. */
export function readTextFile(filePath) {
  try {
    return retryTransient(() => fs.readFileSync(filePath, 'utf8')).replace(/^\uFEFF/, '');
  } catch (err) {
    if (err.code === 'ENOENT') return null;
    throw err;
  }
}

/**
 * Replace a file in one step. The new content is on disk before the old file is replaced, and the
 * old file is never deleted first, so a failure at any point leaves the previous version in place.
 */
export function atomicWriteFile(filePath, content, { mode = 0o600, durable = true } = {}) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  const tmpPath = `${filePath}.${process.pid}.${randomBytes(6).toString('hex')}.tmp`;
  try {
    const fd = fs.openSync(tmpPath, 'wx', mode);
    try {
      fs.writeFileSync(fd, content, 'utf8');
      if (durable) fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    retryTransient(() => fs.renameSync(tmpPath, filePath));
  } catch (err) {
    fs.rmSync(tmpPath, { force: true });
    throw err;
  }
}

/**
 * Last `limit` non-empty lines of a file, newest first, reading backwards from the end.
 * `maxBytes` bounds the work on files with very long lines.
 */
export function readLastLines(filePath, limit, { maxBytes = 4 * 1024 * 1024 } = {}) {
  let fd;
  try {
    fd = fs.openSync(filePath, 'r');
  } catch (err) {
    if (err.code === 'ENOENT') return [];
    throw err;
  }
  try {
    const CHUNK = 64 * 1024;
    let position = fs.fstatSync(fd).size;
    let tail = Buffer.alloc(0);
    let newlines = 0;
    while (position > 0 && newlines <= limit && tail.length < maxBytes) {
      const size = Math.min(CHUNK, position);
      position -= size;
      const chunk = Buffer.alloc(size);
      const read = fs.readSync(fd, chunk, 0, size, position);
      for (let i = 0; i < read; i += 1) if (chunk[i] === 0x0a) newlines += 1;
      tail = Buffer.concat([chunk.subarray(0, read), tail]);
    }
    const lines = tail.toString('utf8').split(/\r?\n/);
    // Unless the start of the file was reached, the first piece is a partial line.
    if (position > 0) lines.shift();
    return lines.filter((line) => line.trim()).slice(-limit).reverse();
  } finally {
    fs.closeSync(fd);
  }
}
