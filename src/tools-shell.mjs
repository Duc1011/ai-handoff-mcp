import { spawn } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import { z } from 'zod';

const IS_WIN = process.platform === 'win32';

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

function resolveShellSpec(requestedShell, command) {
  const req = requestedShell ? requestedShell.trim().toLowerCase() : '';
  if (IS_WIN) {
    if (!req || req === 'powershell' || req === 'powershell.exe') {
      return {
        label: 'powershell.exe',
        exe: 'powershell.exe',
        args: ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', command],
      };
    }
    if (req === 'pwsh' || req === 'pwsh.exe') {
      return {
        label: 'pwsh.exe',
        exe: 'pwsh.exe',
        args: ['-NoProfile', '-NonInteractive', '-Command', command],
      };
    }
    if (req === 'cmd' || req === 'cmd.exe') {
      return {
        label: 'cmd.exe',
        exe: 'cmd.exe',
        args: ['/d', '/s', '/c', command],
      };
    }
    if (req === 'bash' || req === 'bash.exe') {
      return {
        label: 'bash',
        exe: 'bash',
        args: ['-c', command],
      };
    }
    throw Object.assign(
      new Error(`Unsupported shell "${requestedShell}". Allowed on Windows: powershell, pwsh, cmd, bash.`),
      { code: 'INVALID_SHELL' }
    );
  }

  if (!req || req === 'sh' || req === '/bin/sh') {
    return { label: '/bin/sh', exe: '/bin/sh', args: ['-c', command] };
  }
  if (req === 'bash' || req === '/bin/bash') {
    return { label: '/bin/bash', exe: '/bin/bash', args: ['-c', command] };
  }
  if (req === 'zsh' || req === '/bin/zsh') {
    return { label: '/bin/zsh', exe: '/bin/zsh', args: ['-c', command] };
  }
  throw Object.assign(
    new Error(`Unsupported shell "${requestedShell}". Allowed on Unix: sh, bash, zsh.`),
    { code: 'INVALID_SHELL' }
  );
}

function killProcessTree(child) {
  if (!child || !child.pid) return;
  if (IS_WIN) {
    try {
      const killer = spawn('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
        windowsHide: true,
        stdio: 'ignore',
      });
      killer.unref?.();
    } catch {
      try { child.kill('SIGKILL'); } catch { /* ignore */ }
    }
  } else {
    try {
      process.kill(-child.pid, 'SIGKILL');
    } catch {
      try { child.kill('SIGKILL'); } catch { /* ignore */ }
    }
  }
}

export function registerShellTools(server, { sandbox, audit, config }) {
  const maxTimeout = Number(config?.commandTimeout) || 30000;
  const maxOutput = Number(config?.maxOutput) || 1048576;

  server.tool(
    'run_command',
    'Execute a shell command inside an allowed directory (subject to MCP_ENABLE_SHELL, timeout, and output limits).',
    {
      command: z.string().min(1).describe('Command string to execute'),
      cwd: z.string().optional().describe('Working directory (defaults to first allowed root)'),
      timeoutMs: z.number().int().min(100).optional().describe('Timeout in milliseconds (clamped to MCP_COMMAND_TIMEOUT)'),
      shell: z.string().optional().describe('Shell to use (Windows default: powershell; Unix default: /bin/sh)'),
    },
    async (args) => {
      const start = Date.now();
      const { command, cwd: requestedCwd, timeoutMs, shell } = args;
      const auditArgs = {
        command: command.length > 500 ? `${command.slice(0, 500)}...` : command,
        cwd: requestedCwd ?? null,
        timeoutMs: timeoutMs ?? null,
        shell: shell ?? null,
      };

      if (!config?.shellEnabled) {
        const msg = 'Shell execution is disabled (MCP_ENABLE_SHELL=false in .env).';
        audit?.logEvent?.({
          tool: 'run_command',
          args: auditArgs,
          ok: false,
          durationMs: Date.now() - start,
          error: msg,
        });
        return {
          isError: true,
          content: [{ type: 'text', text: msg }],
        };
      }

      let resolvedCwd;
      let shellSpec;
      try {
        const defaultRoot = sandbox.allowedRoots?.[0];
        if (!defaultRoot && !requestedCwd) {
          throw new Error('No allowed roots configured for cwd.');
        }
        resolvedCwd = sandbox.assertAllowedPath(requestedCwd || defaultRoot, { mustExist: true });
        const st = await fs.stat(resolvedCwd);
        if (!st.isDirectory()) {
          throw Object.assign(new Error(`cwd is not a directory: ${resolvedCwd}`), { code: 'ENOTDIR' });
        }
        shellSpec = resolveShellSpec(shell, command);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        const code = err?.code ? `[${err.code}] ` : '';
        audit?.logEvent?.({
          tool: 'run_command',
          args: auditArgs,
          ok: false,
          durationMs: Date.now() - start,
          error: `${code}${msg}`,
        });
        return {
          isError: true,
          content: [{ type: 'text', text: `${code}${msg}` }],
        };
      }

      const effectiveTimeout = Math.max(100, Math.min(timeoutMs ?? maxTimeout, maxTimeout));

      const result = await new Promise((resolve) => {
        const stdoutChunks = [];
        const stderrChunks = [];
        let stdoutBytes = 0;
        let stderrBytes = 0;
        let truncated = false;
        let timedOut = false;
        let settled = false;
        let spawnError = null;

        let child;
        try {
          child = spawn(shellSpec.exe, shellSpec.args, {
            cwd: resolvedCwd,
            windowsHide: true,
            detached: !IS_WIN,
            stdio: ['ignore', 'pipe', 'pipe'],
          });
        } catch (err) {
          resolve({
            exitCode: -1,
            signal: null,
            timedOut: false,
            truncated: false,
            stdout: '',
            stderr: '',
            error: err instanceof Error ? err.message : String(err),
          });
          return;
        }

        const timer = setTimeout(() => {
          timedOut = true;
          killProcessTree(child);
        }, effectiveTimeout);

        const pushChunk = (chunks, getBytes, setBytes, chunk) => {
          const current = getBytes();
          const remaining = Math.max(0, maxOutput - current);
          if (remaining > 0) {
            if (chunk.length > remaining) {
              chunks.push(chunk.subarray(0, remaining));
              setBytes(current + remaining);
              truncated = true;
            } else {
              chunks.push(chunk);
              setBytes(current + chunk.length);
            }
          } else {
            truncated = true;
          }
        };

        child.stdout?.on('data', (chunk) => {
          pushChunk(stdoutChunks, () => stdoutBytes, (n) => { stdoutBytes = n; }, chunk);
        });
        child.stderr?.on('data', (chunk) => {
          pushChunk(stderrChunks, () => stderrBytes, (n) => { stderrBytes = n; }, chunk);
        });

        const finish = (exitCode, signal) => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          resolve({
            exitCode: exitCode ?? (timedOut ? -1 : 0),
            signal: signal ?? null,
            timedOut,
            truncated,
            stdout: Buffer.concat(stdoutChunks).toString('utf-8'),
            stderr: Buffer.concat(stderrChunks).toString('utf-8'),
            error: spawnError,
          });
        };

        child.on('error', (err) => {
          spawnError = err instanceof Error ? err.message : String(err);
          finish(-1, null);
        });
        child.on('close', (code, signal) => {
          finish(code, signal);
        });
      });

      const durationMs = Date.now() - start;
      const ok = !result.timedOut && !result.error && result.exitCode === 0;
      const errorMsg = result.error
        ? result.error
        : result.timedOut
          ? `Command timed out after ${effectiveTimeout}ms`
          : result.exitCode !== 0
            ? `Exited with code ${result.exitCode}`
            : null;

      audit?.logEvent?.({
        tool: 'run_command',
        args: { ...auditArgs, cwd: resolvedCwd },
        ok,
        durationMs,
        error: errorMsg,
      });

      const payload = {
        exitCode: result.exitCode,
        signal: result.signal,
        timedOut: result.timedOut,
        truncated: result.truncated,
        cwd: resolvedCwd,
        shell: shellSpec.label,
        timeoutMs: effectiveTimeout,
        durationMs,
        stdout: result.stdout,
        stderr: result.stderr,
        ...(result.error ? { error: result.error } : {}),
      };

      return {
        isError: !ok,
        content: [{ type: 'text', text: JSON.stringify(payload, null, 2) }],
      };
    }
  );

  server.tool(
    'get_platform_info',
    'Return non-sensitive platform, runtime, and sandbox configuration details (never dumps environment variables).',
    {},
    async () => {
      const start = Date.now();
      const info = {
        platform: process.platform,
        arch: process.arch,
        osType: os.type(),
        osRelease: os.release(),
        hostname: os.hostname(),
        nodeVersion: process.version,
        defaultShell: IS_WIN ? 'powershell.exe' : '/bin/sh',
        homeDir: os.homedir(),
        allowedRoots: sandbox.allowedRoots,
        shellEnabled: Boolean(config?.shellEnabled),
        commandTimeout: maxTimeout,
        maxOutput,
      };
      audit?.logEvent?.({
        tool: 'get_platform_info',
        args: {},
        ok: true,
        durationMs: Date.now() - start,
        error: null,
      });
      return toTextResult(info);
    }
  );
}
