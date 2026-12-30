import fs from 'node:fs/promises';
import path from 'node:path';
import { z } from 'zod';

const IS_WIN = process.platform === 'win32';
const MAX_IMAGE_BYTES = 10 * 1024 * 1024;
const MAX_GREP_FILE_BYTES = 5 * 1024 * 1024;
const MAX_READ_BYTES = 50 * 1024 * 1024;
const DEFAULT_EXCLUDES = ['node_modules', '.git'];

function assertReadableSize(size, filePath) {
  if (size > MAX_READ_BYTES) {
    throw Object.assign(
      new Error(`File exceeds 50MB read limit (${(size / (1024 * 1024)).toFixed(2)} MB): ${filePath}`),
      { code: 'FILE_TOO_LARGE' }
    );
  }
}

function toTextResult(payload) {
  return {
    content: [
      {
        type: 'text',
        text: typeof payload === 'string' ? payload : JSON.stringify(payload, null, 2),
      },
    ],
  };
}

function toErrorResult(err) {
  const msg = err instanceof Error ? err.message : String(err);
  const code = err && typeof err === 'object' && err.code ? `[${err.code}] ` : '';
  return {
    isError: true,
    content: [{ type: 'text', text: `${code}${msg}` }],
  };
}

function globToRegExp(glob, caseSensitive = !IS_WIN) {
  let re = '';
  let i = 0;
  while (i < glob.length) {
    const ch = glob[i];
    if (ch === '*') {
      if (glob[i + 1] === '*') {
        if (glob[i + 2] === '/' || glob[i + 2] === '\\') {
          re += '(?:.*[/\\\\])?';
          i += 3;
        } else {
          re += '.*';
          i += 2;
        }
      } else {
        re += '[^/\\\\]*';
        i += 1;
      }
    } else if (ch === '?') {
      re += '[^/\\\\]';
      i += 1;
    } else if (ch === '/' || ch === '\\') {
      re += '[/\\\\]';
      i += 1;
    } else if ('.+^${}()|[]\\'.includes(ch)) {
      re += '\\' + ch;
      i += 1;
    } else {
      re += ch;
      i += 1;
    }
  }
  return new RegExp(`^${re}$`, caseSensitive ? '' : 'i');
}

function isBinaryBuffer(buf) {
  const sampleLen = Math.min(buf.length, 8192);
  for (let i = 0; i < sampleLen; i++) {
    if (buf[i] === 0) return true;
  }
  return false;
}

function detectImageMimeType(buf) {
  if (buf.length >= 8 &&
    buf[0] === 0x89 && buf[1] === 0x50 && buf[2] === 0x4e && buf[3] === 0x47 &&
    buf[4] === 0x0d && buf[5] === 0x0a && buf[6] === 0x1a && buf[7] === 0x0a) {
    return 'image/png';
  }
  if (buf.length >= 3 &&
    buf[0] === 0xff && buf[1] === 0xd8 && buf[2] === 0xff) {
    return 'image/jpeg';
  }
  if (buf.length >= 6 &&
    buf[0] === 0x47 && buf[1] === 0x49 && buf[2] === 0x46 && buf[3] === 0x38 &&
    (buf[4] === 0x37 || buf[4] === 0x39) && buf[5] === 0x61) {
    return 'image/gif';
  }
  if (buf.length >= 12 &&
    buf[0] === 0x52 && buf[1] === 0x49 && buf[2] === 0x46 && buf[3] === 0x46 &&
    buf[8] === 0x57 && buf[9] === 0x45 && buf[10] === 0x42 && buf[11] === 0x50) {
    return 'image/webp';
  }
  return null;
}

function formatPermissions(mode) {
  const octal = (mode & 0o777).toString(8).padStart(4, '0');
  const perms = [
    mode & 0o400 ? 'r' : '-', mode & 0o200 ? 'w' : '-', mode & 0o100 ? 'x' : '-',
    mode & 0o040 ? 'r' : '-', mode & 0o020 ? 'w' : '-', mode & 0o010 ? 'x' : '-',
    mode & 0o004 ? 'r' : '-', mode & 0o002 ? 'w' : '-', mode & 0o001 ? 'x' : '-',
  ].join('');
  return `${octal} (${perms})`;
}

function statType(st) {
  if (st.isDirectory()) return 'directory';
  if (st.isFile()) return 'file';
  if (st.isSymbolicLink()) return 'symlink';
  return 'other';
}

function truncateText(text, maxOutput) {
  if (!maxOutput || text.length <= maxOutput) {
    return { text, truncated: false };
  }
  return {
    text: `${text.slice(0, maxOutput)}\n\n... [truncated, ${text.length - maxOutput} more chars]`,
    truncated: true,
  };
}

function computeUnifiedDiff(labelA, textA, labelB, textB, contextLines = 3) {
  const linesA = textA.replace(/\r\n/g, '\n').split('\n');
  const linesB = textB.replace(/\r\n/g, '\n').split('\n');

  if (textA.replace(/\r\n/g, '\n') === textB.replace(/\r\n/g, '\n')) {
    return { identical: true, diff: '', additions: 0, deletions: 0 };
  }

  // Trim shared prefix and suffix to keep LCS fast
  let prefix = 0;
  const minLen = Math.min(linesA.length, linesB.length);
  while (prefix < minLen && linesA[prefix] === linesB[prefix]) prefix++;

  let suffix = 0;
  while (
    suffix < minLen - prefix &&
    linesA[linesA.length - 1 - suffix] === linesB[linesB.length - 1 - suffix]
  ) {
    suffix++;
  }

  const midA = linesA.slice(prefix, linesA.length - suffix);
  const midB = linesB.slice(prefix, linesB.length - suffix);
  const m = midA.length;
  const n = midB.length;

  // Build ops: { type: ' ' | '-' | '+', line, oldNo, newNo }
  const ops = [];
  for (let i = 0; i < prefix; i++) {
    ops.push({ type: ' ', line: linesA[i], oldNo: i + 1, newNo: i + 1 });
  }

  if (m * n <= 4_000_000) {
    const dp = new Int32Array((m + 1) * (n + 1));
    const stride = n + 1;
    for (let i = m - 1; i >= 0; i--) {
      for (let j = n - 1; j >= 0; j--) {
        if (midA[i] === midB[j]) {
          dp[i * stride + j] = dp[(i + 1) * stride + (j + 1)] + 1;
        } else {
          const down = dp[(i + 1) * stride + j];
          const right = dp[i * stride + (j + 1)];
          dp[i * stride + j] = down >= right ? down : right;
        }
      }
    }
    let i = 0;
    let j = 0;
    while (i < m && j < n) {
      if (midA[i] === midB[j]) {
        ops.push({ type: ' ', line: midA[i], oldNo: prefix + i + 1, newNo: prefix + j + 1 });
        i++;
        j++;
      } else if (dp[(i + 1) * stride + j] >= dp[i * stride + (j + 1)]) {
        ops.push({ type: '-', line: midA[i], oldNo: prefix + i + 1, newNo: prefix + j + 1 });
        i++;
      } else {
        ops.push({ type: '+', line: midB[j], oldNo: prefix + i + 1, newNo: prefix + j + 1 });
        j++;
      }
    }
    while (i < m) {
      ops.push({ type: '-', line: midA[i], oldNo: prefix + i + 1, newNo: prefix + j + 1 });
      i++;
    }
    while (j < n) {
      ops.push({ type: '+', line: midB[j], oldNo: prefix + i + 1, newNo: prefix + j + 1 });
      j++;
    }
  } else {
    // Fallback for huge changed blocks to avoid excessive memory allocation
    for (let i = 0; i < m; i++) {
      ops.push({ type: '-', line: midA[i], oldNo: prefix + i + 1, newNo: prefix + 1 });
    }
    for (let j = 0; j < n; j++) {
      ops.push({ type: '+', line: midB[j], oldNo: prefix + m + 1, newNo: prefix + j + 1 });
    }
  }

  for (let k = 0; k < suffix; k++) {
    const oldIdx = linesA.length - suffix + k;
    const newIdx = linesB.length - suffix + k;
    ops.push({ type: ' ', line: linesA[oldIdx], oldNo: oldIdx + 1, newNo: newIdx + 1 });
  }

  let additions = 0;
  let deletions = 0;
  const changeIndices = [];
  for (let idx = 0; idx < ops.length; idx++) {
    if (ops[idx].type === '+') {
      additions++;
      changeIndices.push(idx);
    } else if (ops[idx].type === '-') {
      deletions++;
      changeIndices.push(idx);
    }
  }

  // Group change indices into unified diff hunks
  const hunks = [];
  for (const idx of changeIndices) {
    const start = Math.max(0, idx - contextLines);
    const end = Math.min(ops.length - 1, idx + contextLines);
    const last = hunks[hunks.length - 1];
    if (last && start <= last.end + 1) {
      last.end = Math.max(last.end, end);
    } else {
      hunks.push({ start, end });
    }
  }

  const out = [`--- ${labelA}`, `+++ ${labelB}`];
  for (const hunk of hunks) {
    const slice = ops.slice(hunk.start, hunk.end + 1);
    const oldStart = slice.find((o) => o.type !== '+')?.oldNo ?? (slice[0]?.oldNo || 1);
    const newStart = slice.find((o) => o.type !== '-')?.newNo ?? (slice[0]?.newNo || 1);
    const oldCount = slice.filter((o) => o.type !== '+').length;
    const newCount = slice.filter((o) => o.type !== '-').length;
    out.push(`@@ -${oldStart},${oldCount} +${newStart},${newCount} @@`);
    for (const op of slice) {
      out.push(`${op.type}${op.line}`);
    }
  }

  return { identical: false, diff: out.join('\n'), additions, deletions };
}

export function registerFsTools(server, { sandbox, audit, config }) {
  const getMaxOutput = () => Number(config?.maxOutput) || 1048576;

  function safeResolveChild(childPath) {
    try {
      return sandbox.assertAllowedPath(childPath, { mustExist: true });
    } catch {
      return null;
    }
  }

  async function isLink(inputPath) {
    return (await fs.lstat(sandbox.asWritten(inputPath))).isSymbolicLink();
  }

  /** Copies a file or folder without reading or replacing anything blocked. Returns what was left out. */
  async function copyAllowed(src, dst, overwrite) {
    const skipped = [];
    const mayWrite = (target) => {
      try {
        return Boolean(sandbox.assertAllowedPath(target));
      } catch {
        return false;
      }
    };
    await fs.cp(src, dst, {
      recursive: true,
      force: overwrite,
      errorOnExist: !overwrite,
      dereference: false,
      filter: (from, to) => {
        const allowed = safeResolveChild(from) !== null && mayWrite(to);
        if (!allowed) skipped.push(from);
        return allowed;
      },
    });
    return skipped;
  }

  function registerTool(name, description, schema, handler) {
    server.tool(name, description, schema, async (args) => {
      const start = Date.now();
      try {
        const result = await handler(args ?? {});
        audit?.logEvent?.({ tool: name, args, ok: true, durationMs: Date.now() - start });
        return result;
      } catch (err) {
        audit?.logEvent?.({ tool: name, args, ok: false, durationMs: Date.now() - start, error: err });
        return toErrorResult(err);
      }
    });
  }

  // 1. list_directory
  registerTool(
    'list_directory',
    'List files and subdirectories in an allowed directory.',
    {
      path: z.string().describe('Directory path to list'),
      showHidden: z.boolean().optional().default(false).describe('Include hidden dotfiles/folders'),
    },
    async ({ path: inputPath, showHidden }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: true });
      const st = await fs.stat(resolved);
      if (!st.isDirectory()) {
        throw Object.assign(new Error(`Not a directory: ${resolved}`), { code: 'ENOTDIR' });
      }
      const dirents = await fs.readdir(resolved, { withFileTypes: true });
      const entries = [];
      for (const dirent of dirents) {
        if (!showHidden && dirent.name.startsWith('.')) continue;
        const fullPath = path.join(resolved, dirent.name);
        const safeChild = safeResolveChild(fullPath);
        if (!safeChild) continue;
        try {
          const entryStat = await fs.stat(safeChild);
          entries.push({
            name: dirent.name,
            type: dirent.isSymbolicLink() ? 'symlink' : statType(entryStat),
            targetType: dirent.isSymbolicLink() ? statType(entryStat) : undefined,
            size: entryStat.isFile() ? entryStat.size : 0,
            modifiedAt: entryStat.mtime.toISOString(),
          });
        } catch {
          // Skip entries that became unreadable/removed mid-listing
        }
      }
      entries.sort((a, b) => {
        const aDir = a.type === 'directory' || a.targetType === 'directory';
        const bDir = b.type === 'directory' || b.targetType === 'directory';
        if (aDir !== bDir) return aDir ? -1 : 1;
        return a.name.localeCompare(b.name);
      });
      return toTextResult({ path: resolved, count: entries.length, entries });
    }
  );

  // 2. create_directory
  registerTool(
    'create_directory',
    'Create a directory (and any missing parent directories) inside an allowed root.',
    {
      path: z.string().describe('Directory path to create'),
    },
    async ({ path: inputPath }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: false });
      await fs.mkdir(resolved, { recursive: true });
      return toTextResult({ path: resolved, created: true });
    }
  );

  // 3. directory_tree
  registerTool(
    'directory_tree',
    'Return a recursive directory tree respecting sandbox limits and exclusions.',
    {
      path: z.string().describe('Root directory path'),
      maxDepth: z.number().int().min(1).max(20).optional().default(3).describe('Maximum recursion depth'),
      maxEntries: z.number().int().min(1).max(5000).optional().default(500).describe('Maximum number of entries to return'),
      exclude: z.array(z.string()).optional().describe('Directory or file names to exclude (defaults to ["node_modules", ".git"])'),
    },
    async ({ path: inputPath, maxDepth, maxEntries, exclude }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: true });
      const st = await fs.stat(resolved);
      if (!st.isDirectory()) {
        throw Object.assign(new Error(`Not a directory: ${resolved}`), { code: 'ENOTDIR' });
      }
      const excludeSet = new Set(exclude ?? DEFAULT_EXCLUDES);
      let totalEntries = 0;
      let truncated = false;

      async function walk(dirPath, depth) {
        if (depth > maxDepth || truncated) return [];
        let dirents;
        try {
          dirents = await fs.readdir(dirPath, { withFileTypes: true });
        } catch {
          return [];
        }
        dirents.sort((a, b) => a.name.localeCompare(b.name));
        const nodes = [];
        for (const dirent of dirents) {
          if (totalEntries >= maxEntries) {
            truncated = true;
            break;
          }
          if (excludeSet.has(dirent.name)) continue;
          const fullPath = path.join(dirPath, dirent.name);
          const safeChild = safeResolveChild(fullPath);
          if (!safeChild) continue;
          let childStat;
          try {
            childStat = await fs.stat(safeChild);
          } catch {
            continue;
          }
          totalEntries++;
          const isDir = childStat.isDirectory();
          const node = {
            name: dirent.name,
            type: dirent.isSymbolicLink() ? 'symlink' : (isDir ? 'directory' : 'file'),
          };
          if (isDir) {
            if (dirent.isSymbolicLink()) {
              node.targetType = 'directory';
              node.children = [];
            } else if (depth < maxDepth) {
              node.children = await walk(safeChild, depth + 1);
            }
          } else {
            node.size = childStat.size;
          }
          nodes.push(node);
        }
        return nodes;
      }

      const tree = await walk(resolved, 1);
      return toTextResult({ root: resolved, maxDepth, totalEntries, truncated, tree });
    }
  );

  // 4. read_file
  registerTool(
    'read_file',
    'Read text (or base64) content from an allowed file, with optional 1-indexed line range.',
    {
      path: z.string().describe('File path to read'),
      encoding: z.enum(['utf-8', 'utf8', 'ascii', 'latin1', 'base64']).optional().default('utf-8').describe('File encoding'),
      startLine: z.number().int().min(1).optional().describe('1-indexed start line (inclusive)'),
      endLine: z.number().int().min(1).optional().describe('1-indexed end line (inclusive)'),
    },
    async ({ path: inputPath, encoding, startLine, endLine }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: true });
      const st = await fs.stat(resolved);
      if (!st.isFile()) {
        throw Object.assign(new Error(`Not a regular file: ${resolved}`), { code: 'EISDIR' });
      }
      assertReadableSize(st.size, resolved);
      const enc = encoding === 'utf8' ? 'utf-8' : encoding;
      let content = await fs.readFile(resolved, enc);

      if (enc !== 'base64' && (startLine !== undefined || endLine !== undefined)) {
        const lines = content.split(/\r?\n/);
        const s = Math.max(1, startLine ?? 1);
        const e = Math.min(lines.length, endLine ?? lines.length);
        if (s > e) {
          content = '';
        } else {
          content = lines.slice(s - 1, e).join('\n');
        }
      }

      const { text } = truncateText(content, getMaxOutput());
      return toTextResult(text);
    }
  );

  // 5. read_multiple_files
  registerTool(
    'read_multiple_files',
    'Read multiple allowed files in a single call. Errors on individual paths are reported per file without blocking valid ones.',
    {
      paths: z.array(z.string()).min(1).max(50).describe('List of file paths to read'),
    },
    async ({ paths }) => {
      const results = [];
      let totalChars = 0;
      for (const p of paths) {
        try {
          const resolved = sandbox.assertAllowedPath(p, { mustExist: true });
          const st = await fs.stat(resolved);
          if (!st.isFile()) {
            throw Object.assign(new Error(`Not a regular file: ${resolved}`), { code: 'EISDIR' });
          }
          assertReadableSize(st.size, resolved);
          const raw = await fs.readFile(resolved, 'utf-8');
          const remaining = Math.max(0, getMaxOutput() - totalChars);
          if (remaining === 0) {
            results.push({ path: resolved, ok: false, error: 'Skipped: combined maxOutput limit reached' });
            continue;
          }
          const { text, truncated } = truncateText(raw, remaining);
          totalChars += text.length;
          results.push({ path: resolved, ok: true, truncated, content: text });
        } catch (err) {
          results.push({
            path: p,
            ok: false,
            code: err?.code ?? undefined,
            error: err instanceof Error ? err.message : String(err),
          });
        }
      }
      return toTextResult({ files: results });
    }
  );

  // 6. read_image (UNLOCKED!)
  registerTool(
    'read_image',
    'Read an image file (PNG, JPEG, GIF, WebP, up to 10MB) from an allowed path and return it as MCP image content.',
    {
      path: z.string().describe('Path to image file'),
    },
    async ({ path: inputPath }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: true });
      const st = await fs.stat(resolved);
      if (!st.isFile()) {
        throw Object.assign(new Error(`Not a regular file: ${resolved}`), { code: 'EISDIR' });
      }
      if (st.size > MAX_IMAGE_BYTES) {
        throw Object.assign(
          new Error(`Image exceeds 10MB limit (${(st.size / (1024 * 1024)).toFixed(2)} MB): ${resolved}`),
          { code: 'IMAGE_TOO_LARGE' }
        );
      }
      const buf = await fs.readFile(resolved);
      const mimeType = detectImageMimeType(buf);
      if (!mimeType) {
        throw Object.assign(
          new Error('Unsupported or invalid image format. Supported formats (validated by magic bytes): PNG, JPEG, GIF, WebP.'),
          { code: 'UNSUPPORTED_IMAGE' }
        );
      }
      return {
        content: [
          {
            type: 'image',
            data: buf.toString('base64'),
            mimeType,
          },
        ],
      };
    }
  );

  // 7. write_file
  registerTool(
    'write_file',
    'Write UTF-8 text content to an allowed file (overwriting if it already exists).',
    {
      path: z.string().describe('Target file path'),
      content: z.string().describe('File content to write'),
      createDirs: z.boolean().optional().default(true).describe('Create parent directories if missing'),
    },
    async ({ path: inputPath, content, createDirs }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: false });
      if (createDirs) {
        await fs.mkdir(path.dirname(resolved), { recursive: true });
      }
      await fs.writeFile(resolved, content, 'utf-8');
      return toTextResult({
        path: resolved,
        bytesWritten: Buffer.byteLength(content, 'utf-8'),
      });
    }
  );

  // 8. append_to_file
  registerTool(
    'append_to_file',
    'Append UTF-8 text content to an allowed file (creating it if needed).',
    {
      path: z.string().describe('Target file path'),
      content: z.string().describe('Text content to append'),
      createDirs: z.boolean().optional().default(true).describe('Create parent directories if missing'),
    },
    async ({ path: inputPath, content, createDirs }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: false });
      if (createDirs) {
        await fs.mkdir(path.dirname(resolved), { recursive: true });
      }
      await fs.appendFile(resolved, content, 'utf-8');
      return toTextResult({
        path: resolved,
        bytesAppended: Buffer.byteLength(content, 'utf-8'),
      });
    }
  );

  // 9. patch_file
  registerTool(
    'patch_file',
    'Replace exact target text in an allowed file. Fails cleanly if target is missing or ambiguous (when replaceAll=false).',
    {
      path: z.string().describe('Target file path'),
      target: z.string().min(1).describe('Exact text to search for'),
      replacement: z.string().describe('Replacement text'),
      replaceAll: z.boolean().optional().default(false).describe('Replace all occurrences instead of requiring a single match'),
    },
    async ({ path: inputPath, target, replacement, replaceAll }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: true });
      const st = await fs.stat(resolved);
      if (!st.isFile()) {
        throw Object.assign(new Error(`Not a regular file: ${resolved}`), { code: 'EISDIR' });
      }
      assertReadableSize(st.size, resolved);
      const raw = await fs.readFile(resolved);
      const original = raw.toString('utf-8');
      if (!Buffer.from(original, 'utf-8').equals(raw)) {
        throw Object.assign(new Error(`${resolved} is not UTF-8 text. Patching it would damage its other characters.`), { code: 'NOT_UTF8' });
      }
      const parts = original.split(target);
      const count = parts.length - 1;
      if (count === 0) {
        throw Object.assign(new Error(`Target text not found in ${resolved}`), { code: 'TARGET_NOT_FOUND' });
      }
      if (count > 1 && !replaceAll) {
        throw Object.assign(
          new Error(`Target text is ambiguous (${count} occurrences) in ${resolved}. Provide more context or set replaceAll=true.`),
          { code: 'TARGET_AMBIGUOUS' }
        );
      }
      const updated = parts.join(replacement);
      await fs.writeFile(resolved, updated, 'utf-8');
      return toTextResult({ path: resolved, replacements: count });
    }
  );

  // 10. file_info
  registerTool(
    'file_info',
    'Get metadata (size, timestamps, type, permissions) for an allowed file or directory.',
    {
      path: z.string().describe('Target path'),
    },
    async ({ path: inputPath }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: true });
      const st = await fs.stat(resolved);
      return toTextResult({
        path: resolved,
        name: path.basename(resolved),
        type: statType(st),
        isSymlink: await isLink(inputPath),
        size: st.size,
        mode: st.mode,
        permissions: formatPermissions(st.mode),
        createdAt: st.birthtime.toISOString(),
        modifiedAt: st.mtime.toISOString(),
        accessedAt: st.atime.toISOString(),
      });
    }
  );

  // 11. exists
  registerTool(
    'exists',
    'Check whether an allowed path exists on disk.',
    {
      path: z.string().describe('Path to check'),
    },
    async ({ path: inputPath }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: false });
      try {
        const st = await fs.stat(resolved);
        return toTextResult({ path: resolved, exists: true, type: statType(st) });
      } catch (err) {
        if (err && (err.code === 'ENOENT' || err.code === 'ENOTDIR')) {
          return toTextResult({ path: resolved, exists: false });
        }
        throw err;
      }
    }
  );

  // 12. copy
  registerTool(
    'copy',
    'Copy a file or directory between two allowed paths.',
    {
      source: z.string().describe('Source path'),
      destination: z.string().describe('Destination path'),
      overwrite: z.boolean().optional().default(false).describe('Overwrite destination if it already exists'),
    },
    async ({ source, destination, overwrite }) => {
      const src = sandbox.assertAllowedPath(source, { mustExist: true });
      const dst = sandbox.assertAllowedPath(destination, { mustExist: false });

      if (!overwrite) {
        try {
          await fs.access(dst);
          throw Object.assign(new Error(`Destination already exists: ${dst}`), { code: 'EEXIST' });
        } catch (err) {
          if (err && err.code === 'EEXIST') throw err;
        }
      }

      await fs.mkdir(path.dirname(dst), { recursive: true });
      const skipped = await copyAllowed(src, dst, overwrite);
      return toTextResult({ source: src, destination: dst, overwrite, copied: true, ...(skipped.length > 0 && { skipped }) });
    }
  );

  // 13. move
  registerTool(
    'move',
    'Move or rename a file or directory between two allowed paths.',
    {
      source: z.string().describe('Source path'),
      destination: z.string().describe('Destination path'),
      overwrite: z.boolean().optional().default(false).describe('Overwrite destination if it already exists'),
    },
    async ({ source, destination, overwrite }) => {
      const src = sandbox.assertAllowedPath(source, { mustExist: true });
      const dst = sandbox.assertAllowedPath(destination, { mustExist: false });

      if (sandbox.containsRoot(src)) {
        throw Object.assign(new Error(`Refusing to move allowed root or its ancestor: ${src}`), { code: 'PATH_PROTECTED' });
      }
      if (sandbox.containsDenied(src) || sandbox.containsDenied(dst)) {
        throw Object.assign(new Error(`Refusing to move a folder that contains a blocked path: ${src}`), { code: 'PATH_DENIED' });
      }
      if (await isLink(source)) {
        throw Object.assign(new Error(`${source} is a link to ${src}. Move that path instead if you mean the real item.`), { code: 'IS_LINK' });
      }
      // The same item twice: on Windows, a rename that changes only upper and lower case.
      const sameItem = sandbox.contains(src, dst) && sandbox.contains(dst, src);
      if (!sameItem && (sandbox.contains(src, dst) || sandbox.contains(dst, src) || sandbox.containsRoot(dst))) {
        throw Object.assign(
          new Error(`Refusing to move ${src} to ${dst}: one of them lies inside the other, or the destination holds a project folder.`),
          { code: 'PATH_PROTECTED' }
        );
      }

      const existing = sameItem ? null : await fs.stat(dst).catch(() => null);
      if (existing && !overwrite) {
        throw Object.assign(new Error(`Destination already exists: ${dst}`), { code: 'EEXIST' });
      }
      if (existing?.isDirectory()) {
        // Only an empty folder is replaced: nothing is deleted that the caller did not name.
        if ((await fs.readdir(dst)).length > 0) {
          const inside = path.join(dst, path.basename(src));
          throw Object.assign(
            new Error(`${dst} is a folder with content. To move into it, use the destination ${inside}. To replace it, delete it first.`),
            { code: 'ENOTEMPTY' }
          );
        }
        await fs.rmdir(dst);
      } else if (existing && (await fs.stat(src)).isDirectory()) {
        await fs.rm(dst);
      }

      await fs.mkdir(path.dirname(dst), { recursive: true });
      try {
        await fs.rename(src, dst);
      } catch (err) {
        if (err?.code !== 'EXDEV') throw err;
        const skipped = await copyAllowed(src, dst, overwrite);
        if (skipped.length > 0) {
          throw Object.assign(new Error(`Copied to ${dst}, but the original was kept because these could not be moved: ${skipped.join(', ')}`), { code: 'MOVE_INCOMPLETE' });
        }
        await fs.rm(src, { recursive: true, force: false });
      }
      return toTextResult({ source: src, destination: dst, overwrite, moved: true });
    }
  );

  // 14. delete
  registerTool(
    'delete',
    'Delete an allowed file or directory. Refuses to delete any configured allowed root itself.',
    {
      path: z.string().describe('Path to delete'),
      recursive: z.boolean().optional().default(false).describe('Recursively delete directory contents'),
    },
    async ({ path: inputPath, recursive }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: true });
      if (await isLink(inputPath)) {
        // Only the link goes, not the file or folder it points to.
        const link = sandbox.asWritten(inputPath);
        sandbox.assertAllowedPath(path.dirname(link));
        await fs.unlink(link);
        return toTextResult({ path: link, wasLinkTo: resolved, deleted: true });
      }
      if (sandbox.containsRoot(resolved)) {
        throw Object.assign(
          new Error(`Refusing to delete allowed root or its ancestor: ${resolved}`),
          { code: 'ROOT_DELETE_FORBIDDEN' }
        );
      }
      if (sandbox.containsDenied(resolved)) {
        throw Object.assign(new Error(`Refusing to delete a folder that contains a blocked path: ${resolved}`), { code: 'PATH_DENIED' });
      }
      await fs.rm(resolved, { recursive, force: false });
      return toTextResult({ path: resolved, recursive, deleted: true });
    }
  );

  // 15. find_files
  registerTool(
    'find_files',
    'Search for files/directories by glob or substring pattern inside an allowed directory.',
    {
      path: z.string().describe('Root directory to search'),
      pattern: z.string().optional().describe('Optional glob (e.g. "*.ts", "**/*.json") or substring match'),
      maxResults: z.number().int().min(1).max(2000).optional().default(200).describe('Maximum matches to return'),
      maxDepth: z.number().int().min(1).max(30).optional().default(10).describe('Maximum directory depth'),
      exclude: z.array(z.string()).optional().describe('Directory names to skip (defaults to ["node_modules", ".git"])'),
    },
    async ({ path: inputPath, pattern, maxResults, maxDepth, exclude }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: true });
      const st = await fs.stat(resolved);
      if (!st.isDirectory()) {
        throw Object.assign(new Error(`Not a directory: ${resolved}`), { code: 'ENOTDIR' });
      }
      const excludeSet = new Set(exclude ?? DEFAULT_EXCLUDES);
      const isGlob = pattern ? /[*?]/.test(pattern) : false;
      const matchRelative = pattern ? /[\\/]/.test(pattern) : false;
      const regex = isGlob ? globToRegExp(pattern, false) : null;
      const needle = pattern && !isGlob ? pattern.toLowerCase() : null;

      const matches = [];
      let truncated = false;

      async function walk(dirPath, depth) {
        if (depth > maxDepth || truncated) return;
        let dirents;
        try {
          dirents = await fs.readdir(dirPath, { withFileTypes: true });
        } catch {
          return;
        }
        for (const dirent of dirents) {
          if (matches.length >= maxResults) {
            truncated = true;
            return;
          }
          if (excludeSet.has(dirent.name)) continue;
          const fullPath = path.join(dirPath, dirent.name);
          const safeChild = safeResolveChild(fullPath);
          if (!safeChild) continue;
          const relPath = path.relative(resolved, safeChild);
          const target = matchRelative ? relPath : dirent.name;
          let matched = true;
          if (regex) {
            matched = regex.test(target) || (!matchRelative && regex.test(relPath));
          } else if (needle) {
            matched = target.toLowerCase().includes(needle);
          }

          let childStat;
          try {
            childStat = await fs.stat(safeChild);
          } catch {
            continue;
          }

          if (matched) {
            matches.push({
              path: safeChild,
              relativePath: relPath,
              type: statType(childStat),
              size: childStat.isFile() ? childStat.size : 0,
            });
          }

          if (childStat.isDirectory() && !dirent.isSymbolicLink() && depth < maxDepth) {
            await walk(safeChild, depth + 1);
          }
        }
      }

      await walk(resolved, 1);
      return toTextResult({ root: resolved, pattern: pattern ?? null, count: matches.length, truncated, matches });
    }
  );

  // 16. grep
  registerTool(
    'grep',
    'Search text or regex across an allowed file or directory, skipping binary and oversized files and respecting sandbox rules.',
    {
      path: z.string().describe('File or directory path to search'),
      query: z.string().min(1).describe('Text string or regex pattern to search for'),
      isRegex: z.boolean().optional().default(false).describe('Treat query as a JavaScript regular expression'),
      caseSensitive: z.boolean().optional().default(false).describe('Case-sensitive search'),
      maxResults: z.number().int().min(1).max(1000).optional().default(100).describe('Maximum matching lines to return'),
      glob: z.string().optional().describe('Optional file glob filter (e.g. "*.mjs", "src/**/*.ts")'),
    },
    async ({ path: inputPath, query, isRegex, caseSensitive, maxResults, glob }) => {
      const resolved = sandbox.assertAllowedPath(inputPath, { mustExist: true });
      const st = await fs.stat(resolved);

      let matcher;
      if (isRegex) {
        try {
          matcher = new RegExp(query, caseSensitive ? '' : 'i');
        } catch (err) {
          throw Object.assign(new Error(`Invalid regex pattern: ${err.message}`), {
            code: 'INVALID_REGEX',
            auditMessage: 'Invalid regex pattern',
          });
        }
      }
      const needle = !isRegex ? (caseSensitive ? query : query.toLowerCase()) : null;
      const globRe = glob ? globToRegExp(glob, false) : null;
      const globMatchesRel = glob ? /[\\/]/.test(glob) : false;

      const matches = [];
      let filesSearched = 0;
      let truncated = false;

      async function searchFile(filePath, rootDir) {
        if (truncated) return;
        let fst;
        try {
          fst = await fs.stat(filePath);
        } catch {
          return;
        }
        if (!fst.isFile() || fst.size > MAX_GREP_FILE_BYTES) return;

        if (globRe && rootDir) {
          const rel = path.relative(rootDir, filePath);
          const name = path.basename(filePath);
          const matchedGlob = globMatchesRel ? globRe.test(rel) : (globRe.test(name) || globRe.test(rel));
          if (!matchedGlob) return;
        }

        let buf;
        try {
          buf = await fs.readFile(filePath);
        } catch {
          return;
        }
        if (isBinaryBuffer(buf)) return;

        filesSearched++;
        const lines = buf.toString('utf-8').split(/\r?\n/);
        for (let idx = 0; idx < lines.length; idx++) {
          const line = lines[idx];
          let col = -1;
          if (matcher) {
            const m = matcher.exec(line);
            if (m) col = m.index + 1;
          } else {
            const hay = caseSensitive ? line : line.toLowerCase();
            const pos = hay.indexOf(needle);
            if (pos !== -1) col = pos + 1;
          }
          if (col !== -1) {
            matches.push({
              file: filePath,
              line: idx + 1,
              column: col,
              text: line.length > 400 ? `${line.slice(0, 400)}...` : line,
            });
            if (matches.length >= maxResults) {
              truncated = true;
              return;
            }
          }
        }
      }

      if (st.isFile()) {
        await searchFile(resolved, null);
      } else if (st.isDirectory()) {
        const excludeSet = new Set(DEFAULT_EXCLUDES);
        async function walk(dirPath, depth) {
          if (depth > 20 || truncated) return;
          let dirents;
          try {
            dirents = await fs.readdir(dirPath, { withFileTypes: true });
          } catch {
            return;
          }
          for (const dirent of dirents) {
            if (truncated) return;
            if (excludeSet.has(dirent.name)) continue;
            const fullPath = path.join(dirPath, dirent.name);
            const safeChild = safeResolveChild(fullPath);
            if (!safeChild) continue;
            let childStat;
            try {
              childStat = await fs.stat(safeChild);
            } catch {
              continue;
            }
            if (childStat.isDirectory() && !dirent.isSymbolicLink()) {
              await walk(safeChild, depth + 1);
            } else if (childStat.isFile()) {
              await searchFile(safeChild, resolved);
            }
          }
        }
        await walk(resolved, 1);
      } else {
        throw Object.assign(new Error(`Path is neither a file nor a directory: ${resolved}`), { code: 'EINVAL' });
      }

      return toTextResult({
        path: resolved,
        query,
        isRegex,
        caseSensitive,
        filesSearched,
        totalMatches: matches.length,
        truncated,
        matches,
      });
    }
  );

  // 17. diff_files
  registerTool(
    'diff_files',
    'Generate a unified-style line diff between two allowed text files.',
    {
      pathA: z.string().describe('First (original) file path'),
      pathB: z.string().describe('Second (modified) file path'),
    },
    async ({ pathA, pathB }) => {
      const resolvedA = sandbox.assertAllowedPath(pathA, { mustExist: true });
      const resolvedB = sandbox.assertAllowedPath(pathB, { mustExist: true });
      const [stA, stB] = await Promise.all([fs.stat(resolvedA), fs.stat(resolvedB)]);
      if (!stA.isFile()) {
        throw Object.assign(new Error(`Not a regular file: ${resolvedA}`), { code: 'EISDIR' });
      }
      if (!stB.isFile()) {
        throw Object.assign(new Error(`Not a regular file: ${resolvedB}`), { code: 'EISDIR' });
      }
      assertReadableSize(stA.size, resolvedA);
      assertReadableSize(stB.size, resolvedB);
      const [bufA, bufB] = await Promise.all([fs.readFile(resolvedA), fs.readFile(resolvedB)]);
      if (isBinaryBuffer(bufA) || isBinaryBuffer(bufB)) {
        throw Object.assign(new Error('Cannot diff binary files.'), { code: 'BINARY_FILE' });
      }
      const result = computeUnifiedDiff(resolvedA, bufA.toString('utf-8'), resolvedB, bufB.toString('utf-8'));
      const { text, truncated } = truncateText(result.diff, getMaxOutput());
      return toTextResult({
        pathA: resolvedA,
        pathB: resolvedB,
        identical: result.identical,
        additions: result.additions,
        deletions: result.deletions,
        truncated,
        diff: text,
      });
    }
  );
}
