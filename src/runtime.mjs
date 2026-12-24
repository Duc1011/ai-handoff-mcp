/**
 * Settings that follow the .env file while the server runs.
 *
 * A stdio server started by an AI app can live for days. When the user opens another project or
 * turns the shell off, the next tool call must already obey, without waiting for a restart.
 * Port, host and data folder stay as they were at start-up.
 */
import fs from 'node:fs';
import { loadConfig } from './config.mjs';
import { createSandbox } from './sandbox.mjs';

function fileSignature(filePath) {
  const st = fs.statSync(filePath, { throwIfNoEntry: false, bigint: true });
  return st ? `${st.mtimeNs}:${st.size}:${st.ino}` : 'missing';
}

export function createRuntime(argv) {
  const initial = loadConfig(argv);
  let config = initial;
  let sandbox = createSandbox(config);
  let signature = fileSignature(config.envFile);
  let problem = null;

  /** Re-read .env if it changed. Returns a message when the new settings cannot be used. */
  function refresh() {
    const next = fileSignature(initial.envFile);
    if (next !== signature) {
      signature = next;
      try {
        config = { ...loadConfig(argv), port: initial.port, host: initial.host, dataDir: initial.dataDir };
        sandbox = createSandbox(config);
        problem = config.allowedRoots.length > 0 ? null : 'No project folder is set in .env.';
      } catch (err) {
        problem = err.message;
      }
      if (problem) console.error(`[config] .env changed but cannot be used: ${problem}`);
    }
    return problem;
  }

  return {
    refresh,
    get config() {
      return config;
    },
    /** Views that always read the current settings, for tools registered once per process. */
    live: {
      config: new Proxy({}, { get: (_target, key) => config[key] }),
      sandbox: new Proxy({}, { get: (_target, key) => sandbox[key] }),
    },
  };
}
