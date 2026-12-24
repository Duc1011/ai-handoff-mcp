/**
 * Stand-in for Antigravity's `language_server agentapi`, used only by the tests. It writes down each
 * message and answers in the form that the real one was seen to use. chats.json holds the known chats;
 * "flags: false" in it plays a version that does not know --as-user, "silent: true" one that says nothing.
 */
const fs = require('node:fs');
const path = require('node:path');

const args = process.argv.slice(2);
if (args[0] === 'agentapi') args.shift();
const dir = process.env.FAKE_AGENTAPI_DIR;
const { chats, flags, silent } = JSON.parse(fs.readFileSync(path.join(dir, 'chats.json'), 'utf8'));

const asUser = args[1] === '--as-user';
const [command, chat, text, ...rest] = args.filter((arg) => arg !== '--as-user');
if (command !== 'send-message' || !text || rest.length) {
  console.error(`usage: agentapi send-message <conversation_id> <prompt>, not ${JSON.stringify(args)}`);
  process.exitCode = 2;
} else if (asUser && flags === false) {
  console.error('flag provided but not defined: -as-user\nUsage of send-message:');
  process.exitCode = 2;
} else if (!chats.includes(chat)) {
  // An error, and yet the exit code is 0.
  console.log(JSON.stringify({ error: `conversation ${chat} not found` }));
} else {
  fs.appendFileSync(path.join(dir, 'sent.jsonl'), `${JSON.stringify({ chat, text, asUser })}\n`);
  if (!silent) console.log(JSON.stringify({ response: { sendMessage: { recipientId: chat, content: text } } }));
}
