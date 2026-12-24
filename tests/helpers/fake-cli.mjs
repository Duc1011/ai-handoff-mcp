/**
 * Stand-in for the claude / codex / agy / gemini CLIs, used only by the tests.
 *
 * It never contacts any AI service. It stores the prompt it received and then behaves as told by the
 * control file: "ok" prints a line and exits 0, "fail" exits 3, "hang" keeps running. As "agy" it is as
 * strict as Google's documentation and change log describe the real one, and it also knows "refused"
 * (needed a permission), "signed-out" and "old" (a version before --input-format).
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

let mode = 'ok';
try {
  mode = fs.readFileSync(path.join(outDir, 'mode.txt'), 'utf8').trim() || 'ok';
} catch {
  // No control file: default to "ok".
}

const chunks = [];
for await (const chunk of process.stdin) chunks.push(chunk);
let prompt = Buffer.concat(chunks).toString('utf8');
if (name === 'agy') prompt = agyPrompt(prompt);

const stamp = `${Date.now()}-${process.pid}`;
fs.writeFileSync(
  path.join(outDir, `call-${stamp}.json`),
  JSON.stringify({ name, args, cwd: process.cwd(), prompt, pid: process.pid }),
  'utf8',
);

if (name === 'agy') {
  await answerAsAgy();
} else if (mode === 'hang') {
  console.log(`FAKE_CLI ${name} waiting`);
  setInterval(() => {}, 1000);
} else if (mode === 'fail') {
  console.log(`FAKE_CLI ${name} failing SENTINEL_CLI_OUTPUT`);
  process.exitCode = 3;
} else {
  console.log(`FAKE_CLI ${name} finished SENTINEL_CLI_OUTPUT`);
}

/** The prompt that the real agy would see. Ends the program where the real one refuses the command line. */
function agyPrompt(stdin) {
  const withValue = ['--input-format', '--output-format', '--add-dir', '--mode', '--conversation', '-p', '--print', '--prompt'];
  const flags = new Map();
  for (let i = 0; i < args.length; i += 1) {
    const known = withValue.includes(args[i]) || args[i] === '--dangerously-skip-permissions';
    if (!known || (mode === 'old' && args[i] === '--input-format')) {
      console.error(`flag provided but not defined: ${args[i].replace('--', '-')}`);
      process.exit(2);
    }
    flags.set(args[i], withValue.includes(args[i]) ? args[(i += 1)] : true);
  }
  if (flags.get('--input-format') !== 'stream-json') {
    // Since 1.1.1 a prompt given as an argument means that stdin is not read.
    return flags.get('-p') ?? flags.get('--print') ?? flags.get('--prompt') ?? stdin;
  }
  const events = stdin.split('\n').filter(Boolean).map((line) => JSON.parse(line));
  if (events.length !== 1 || events[0].event !== 'user') process.exit(1);
  return events[0].message.content;
}

async function answerAsAgy() {
  const id = '00000000-0000-4000-8000-000000000001';
  const say = (event, payload) => console.log(JSON.stringify({ event, [event]: payload, ...(event === 'init' ? { conversation_id: id } : {}) }));
  const step = (index, state, type, more = {}) => say('step_update', { conversation_id: id, step_index: index, state, step_type: type, ...more });
  const end = (status, more, code) => {
    say('result', { conversation_id: id, status, response: '', num_turns: 1, ...more });
    process.exitCode = code;
  };
  if (mode === 'signed-out') return end('ERROR', { conversation_id: '', error: 'authentication failed or timed out' }, 1);

  say('init', { cwd: process.cwd(), tools: ['run_command'], permission_mode: 'request-review' });
  step(0, 'DONE', 'user_input');
  step(1, 'ACTIVE', 'agent_response', { text_delta: 'FAKE_CLI agy ' });
  if (mode === 'hang') return setInterval(() => {}, 1000);
  step(1, 'DONE', 'agent_response', { text_delta: 'reads the project.\n' });
  const command = { name: 'run_command', parameters: { CommandLine: 'git status' } };
  step(2, 'ACTIVE', 'tool', { tool_name: 'run_command', tool_info: command });
  step(2, 'DONE', 'tool', { tool_name: 'run_command', tool_info: command });
  if (mode === 'refused') {
    console.error('jetski: no output produced');
    return end('SUCCESS', { denied_actions: [{ action: 'command', display_name: 'RunCommand' }] }, 0);
  }
  if (mode === 'fail') return end('ERROR', { error: 'model failed SENTINEL_CLI_OUTPUT', finished_reason: 'error' }, 3);
  const response = 'FAKE_CLI agy finished SENTINEL_CLI_OUTPUT';
  step(3, 'ACTIVE', 'agent_response', { text_delta: response });
  step(3, 'DONE', 'agent_response', { usage: { output_tokens: 5 } });
  if (mode === 'lingers') setInterval(() => {}, 1000);
  return end('SUCCESS', { response }, 0);
}
