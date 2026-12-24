/**
 * Stand-in for the claude / codex / gemini CLIs, used only by the tests.
 *
 * It never contacts any AI service. It stores the prompt it received on stdin and then behaves
 * as told by the control file: "ok" prints a line and exits 0, "fail" exits 3, "hang" keeps running.
 */
import fs from 'node:fs';
import path from 'node:path';

const [, , name = 'cli', ...args] = process.argv;

if (args.includes('--version')) {
  console.log(`0.0.0-fake (${name})`);
  process.exit(0);
}

const outDir = process.env.FAKE_CLI_DIR;
if (!outDir) {
  console.error('FAKE_CLI_DIR is not set');
  process.exit(9);
}

const chunks = [];
for await (const chunk of process.stdin) chunks.push(chunk);
const prompt = Buffer.concat(chunks).toString('utf8');

const stamp = `${Date.now()}-${process.pid}`;
fs.writeFileSync(
  path.join(outDir, `call-${stamp}.json`),
  JSON.stringify({ name, args, cwd: process.cwd(), prompt, pid: process.pid }),
  'utf8',
);

let mode = 'ok';
try {
  mode = fs.readFileSync(path.join(outDir, 'mode.txt'), 'utf8').trim() || 'ok';
} catch {
  // No control file: default to "ok".
}

if (mode === 'hang') {
  console.log(`FAKE_CLI ${name} waiting`);
  setInterval(() => {}, 1000);
} else if (mode === 'fail') {
  console.log(`FAKE_CLI ${name} failing SENTINEL_CLI_OUTPUT`);
  process.exitCode = 3;
} else {
  console.log(`FAKE_CLI ${name} finished SENTINEL_CLI_OUTPUT`);
}
