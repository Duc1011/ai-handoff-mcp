# Changelog

All notable changes to **AI Handoff MCP** are documented in this file.

## [1.2.1] - 2026-12-30

### Fixed
- Hub tools check the real location of a requested folder against resolved project roots, including when a child folder does not exist yet.
- Restoring unreadable history at startup no longer replays old task notifications. Invalid notification IDs are rejected without dismissing a newer notification.
- With English selected, refusals, server start problems, delivery reasons and app labels are shown in English too. Log lines and saved history keep the language they were written in.
- Images leave the request box once they were sent, so they no longer travel with the next task. They stay when sending failed or is uncertain.
- Contradictory Antigravity delivery replies are marked uncertain to avoid duplicate sends. The courier reports synchronous launch failures to the caller.

### Added
- **Paste image** supports Ctrl+V, thumbnails and removal before sending. Pasted images are saved on Send in the project's Git-ignored `.ai-handoff-images/` folder for the existing image handoff flow.
- **Bilingual support (`vi` / `en`)**: new **Language / Ngôn ngữ** selector in **Settings → General** (`MCP_LANG=vi|en`, default `vi`). Persisted in `.env` via `POST /api/language` (and `/api/config`), immediately translating:
  - the desktop UI (`desktop-rust/ui/index.html`) using an inline zero-CDN dictionary;
  - Windows toast notification titles (`"{ai} finished task #{id}"` / `"{ai} failed on task #{id}"`);
  - the system tray menu (`Open window`, `Start/Stop Local MCP`, `Quit`);
  - generated handoff prompts and `last_commit` labels (`Files in latest commit`).
- **English GitHub documentation**: `README.md` is now a concise, scannable English landing page with `README.vi.md` and `GUIDE.en.md` linked alongside `HUONG-DAN.md`, and both added to release packaging in `scripts/build-release.ps1`.

### Changed
- **Checkpoint summary readability**: renders summaries as clean bullet points (up to 3 full items by default, with measured overflow detection for long wrapped items), highlights filenames/versions/short commits as inline code chips, shortens 32–64 char hex hashes (full hash on hover), and turns both `+ N ý khác — bấm Xem thêm` and `+ N file khác — bấm Xem thêm` into clickable expand buttons. Updated the `save_checkpoint` tool hint to encourage short bullet lines.
- **Cross-project checkpoint protection (`taskId`)**: `save_checkpoint` now accepts an optional `taskId` parameter (validated for non-empty/non-whitespace IDs) and verifies the task belongs to `projectDir` before writing, preventing a checkpoint from landing in another project if the user switched projects mid-task. After upgrading, reconnect or refresh the MCP tool list in your AI app so it picks up the new `taskId` parameter.

## [1.2.0] - 2026-12-27

### Added
- **Windows toast notifications** when a task completes or fails (including when minimized to the tray). Each task notifies at most once; pre-existing terminal tasks on startup and user-closed (`cancelled`) tasks are suppressed. Toggleable via **Cài đặt → Chung → Thông báo Windows khi task xong hoặc lỗi** (`MCP_NOTIFICATIONS`, default enabled). Clicking a notification focuses the app and opens the task detail drawer (asking first before switching if the task belongs to another project).
- **Task Detail slide-over drawer (`Chi tiết task`)**: clicking any task in **Việc đã gửi** shows task `#id`, AI giao / AI làm, status, timestamps, request details, result summary, modified files, and notes. Includes **Chuyển tiếp cho AI khác** (prefills without auto-sending, confirming before overwriting an existing draft) and **Đóng task** (with confirmation, `404`/`409` missing-task and project-mismatch protection, and stopping an actively running CLI when confirmed with `stopCli: true`).
- **Late `complete_task` preservation**: completing a `cancelled` (user-closed) task keeps its status `cancelled` and excludes it from `done` stats, while preserving/appending `resultSummary`, merging `filesChanged`, and recording a note (*"Kết quả gửi sau khi task đã đóng."*).
- **`last_commit` fallback in `Tình hình dự án`**: when the Git working tree is clean, both the UI and handoff prompts explicitly label the files as **`File trong commit mới nhất`** (instead of `File vừa thay đổi`) and omit those already-committed files from the task's `filesChanged`.

### Changed
- **Flat dark UI redesign (`desktop-rust/ui/index.html`)**: zero glow shadows, unified 5-size typography / 3-radius / 4px-spacing design system, inline SVG icons (zero emojis), zero inline `on*` handlers, zero external CDN assets.
- **Layout**: on wide screens (`> 1024px`), **Tình hình dự án** sits at the top (checkpoint summary collapsed to 3 lines with **Xem thêm / Thu gọn**; decisions and open issues as bullet lists) with a 2-column grid below (**Chuyển việc cho AI khác** left, **Việc đã gửi** right with filter chips). On narrow windows (`<= 1024px`), it collapses to one column with **Chuyển việc cho AI khác** on top.
- **Honest task statuses**: `pending` now displays as **Chưa có phản hồi** (never guessing "Đang làm"). **Cài đặt** now includes a dedicated **Chung** tab for notifications, Windows autostart, and Local MCP autostart.
- **Visibility-aware polling**: refreshes every `2.5s` when visible and `30s` when hidden (immediately refreshing on focus). Task detail drawer skips unnecessary re-renders when task fields are unchanged so text selection is preserved.
- **Headless notifications suppressed**: when running with `--headless` and without `AI_HANDOFF_TEST_NOTIFY_LOG`, Windows toast delivery is skipped so automated checks never emit real notifications or write the `AppUserModelId` registry key.

## [1.1.0] - 2026-12-24

### Added
- **Handoffs go straight into a chat.** "Chat có sẵn" lists the chats of ChatGPT / Codex and Antigravity, those of the open project first. The message arrives in the chosen chat and the AI there starts on it, without pasting. Only the user can send, with a click in the app; no tool lets an AI do it.
  - ChatGPT / Codex: through `codex queue`, which needs Codex 0.149 or later. The app then opens that chat.
  - Antigravity: through a small plugin that the user turns on once in the app, and that the app removes again when it is turned off. The settings of Antigravity itself stay as they are.
- "Chat mới", the default, opens a new chat in Claude or ChatGPT / Codex with the message typed in, so that Enter is enough. The message is on the clipboard as well.
- The app asks before it sends to a chat that works in another folder. A message that nobody takes is withdrawn instead of arriving late, and the reason is shown.
- `THIRD-PARTY-NOTICES.md`. Sending into chats is based on [Ui_Nexus_Agent](https://github.com/khangvicky/Ui_Nexus_Agent) by vuKhang (khangvicky), MIT License.

### Changed
- A handoff takes three steps on the main screen: which AI, what to do, and where to send it (a new chat, an existing one, or in the background). A line beside the button says what will happen and what is left for the user to do. This replaces the switch between "App → CLI" and "Chạy thẳng CLI".
- `zod` 4 instead of 3, which has a known hole that can use up the memory with one huge request ([GHSA-mrhx-c7xc-m3w5](https://github.com/advisories/GHSA-mrhx-c7xc-m3w5)). Here only an app that already has the Bearer Key could have sent one. The tools and their parameters stay the same.

### Fixed
- What the user types is what the AI is asked to do. The message used to end with a general sentence as well, such as "review the project in detail", even when the request was something else.
- Clearing the history of one project, assigning old records to it and starting a pipeline are refused when another project was opened after the window asked. Before, they would have happened to that other project.
- **Tự kết nối** for ChatGPT / Codex keeps out of the part of `config.toml` that another program has marked as its own, such as Ui_Nexus_Agent. That program would have removed the `ai-handoff` entry together with its own part.

## [1.0.3] - 2026-12-24

### Changed
- The Gemini card opens **Antigravity**, or Antigravity IDE when only that is installed. The Gemini app, which came first before, is now used only without them. The card is called "Gemini / Antigravity".
- Its CLI channel, and the matching pipeline step, run **Antigravity CLI** (`agy`, 1.1.15 or later), which replaced Gemini CLI for personal accounts on 2026-06-18. `gemini` still runs where `agy` is not installed. `agy` follows the permissions set in `agy` itself and may edit the project, while `gemini` could only read it.
- A handoff to a CLI may take 30 minutes instead of 5.
- The connection sample for Antigravity names the file that the app, the IDE and the CLI share: `.gemini\config\mcp_config.json`. The ones for Cursor and VS Code name the user's own file instead of one in the project, where the key could end up in Git.

### Added
- **Tự kết nối**: one click adds the server to the settings of Claude Desktop, ChatGPT / Codex, Antigravity, Gemini CLI, Cursor or VS Code, without admin rights. Only the `ai-handoff` entry changes, comments and other servers stay, and the old file is kept beside the new one. The app also shows which of them are connected, and which need it again after a new key or port.
- Every MCP tool says whether it only reads, adds or can replace and delete. AI apps use this to decide when to ask.

### Fixed
- A run of `agy` that stopped for lack of a permission is reported as failed, with the refused action and the command that reopens the session. `agy` itself calls it a success without an answer.
- A CLI that does not answer while the app looks for it no longer keeps all three cards waiting.
- The parameters of `save_checkpoint` and four other tools no longer use `$ref` and `exclusiveMinimum`, which not every AI app understands.

## [1.0.2] - 2026-12-24

### Fixed
- **The app no longer stays behind unseen when WebView2 fails or takes too long to start.** It showed no error, ignored "Quit" and kept every later launch from opening, until it was ended in Task Manager. It now can be quit at any time, reports the problem after two minutes, and can be opened again. v1.0.0 and v1.0.1 are affected.
- Commands that an AI runs in Windows PowerShell find `Get-FileHash` and similar commands also when PowerShell 7 started the server.

## [1.0.1] - 2026-12-24

Fixes the five problems found in the review of v1.0.0 and narrows what an AI can reach by default.

### Security
- **Blocked files could be read under another name on Windows**, such as `.env::$DATA` or the short name `ENV~1`. This covered `.env` and every path in `MCP_DENY_PATHS` that lies inside an allowed folder. v1.0.0 is affected.
- **Blocked files could be overwritten** by copying a folder over the one that holds them. Blocked entries are now left out of a copy, and `copy` reports them. v1.0.0 is affected.

### Fixed
- **File tools no longer delete more than they were asked to.** `move` with `overwrite` deleted the destination folder first, even when that was the project itself or held the item being moved. It now replaces files and empty folders only. `delete` on a link removes the link, not the folder behind it. v1.0.0 is affected.
- `patch_file` refuses files that are not UTF-8 instead of damaging their accented letters.
- **Shared history**: the desktop app, the HTTP server and every `stdio` server now read and write one `hub.json`. Each change runs under a cross-process lock on the latest version, so nothing is overwritten and cleared history does not come back.
- **Folder access**: opening another project removes access to the previous one, also for clients that are already connected. Earlier projects are kept in a recent list that grants nothing.
- **Project history**: tasks, briefs and notes now belong to a project, like checkpoints. A project without a checkpoint gets `null` instead of another project's checkpoint.
- **One handoff, one task**: a CLI run works on the task of its handoff and closes it as done, failed or cancelled, including on timeout, stop, app exit and when no channel opens.
- A damaged or missing `hub.json` is reported and left alone instead of being replaced by an empty history. The last good copy can be restored from the app.
- `MCP_DATA_DIR` is respected by the desktop app as well.
- Folder names that contain a comma or semicolon no longer split in `.env`.
- CLIs installed below a folder with accented letters, such as a Vietnamese user name, are found.
- A folder written differently in a call and in `.env`, by its short name or through a link, is one project.
- The app opens without its tray icon when Windows refuses one, for example while Explorer restarts.
- The settings shown for Claude Desktop and Antigravity were ignored by those apps. Claude Desktop now gets the `stdio` form, as its file takes no URL, and Antigravity gets `serverUrl`. Settings for ChatGPT / Codex and Gemini CLI were added.

### Changed
- **Shell off by default.** Turning it on asks for confirmation and explains that commands run with all rights of the Windows account. Commands receive a short list of environment variables (`MCP_SHELL_ENV_ALLOW` adds more).
- The server refuses to start with a host other than loopback, without authentication, with the sample key, or without a project folder. It no longer falls back to the home folder.
- **Audit log** keeps tool, time, status, paths and ids only. Full arguments are optional (`MCP_AUDIT_DETAIL`). The log rotates at 2 MB.
- **Dashboard** needs a sign-in. The desktop app opens it with a one-time ticket.
- A leftover server is stopped only when its process id, creation time and installation match and its app is gone. Any other program on the port is named and left running.
- Starting with Windows is registered only when the user turns it on.
- "Project selected" and "MCP ready" are shown separately, with a retry button.
- Pictures are checked when picked. Those the AI could not open are pointed out and left out of the message.
- The app starts no helper programs while polling, reads logs from the end, and polls every 30 seconds while hidden.

### Added
- Extra folders can be granted and removed in the app. They are listed there and dropped when the project changes.
- Dialogs to assign records from v1.0.0 to a project and to clear one project or everything.
- `tests/integration.mjs`: end-to-end cases with the real desktop app (`--headless`), HTTP and `stdio` clients and stand-in CLIs. The CLIs installed on the computer are kept out of reach.
- `npm run release` builds from a clean folder with `npm ci` and `cargo build --locked`, checks the ZIP and runs the end-to-end cases on it. CI does the same on Windows.

### Upgrade notes
- `.env`, `hub.json` and `HANDOFF.md` are backed up before the first change. Ids, text, status and times stay as they were.
- Tasks, notes and briefs from v1.0.0 stay unassigned, and hidden from AIs, until you assign them to a project.
- Restart AI apps that use the `stdio` server, so that no v1.0.0 server keeps running.

## [1.0.0] - 2026-12-23

Initial public release of the **v4 100% Local-Only 4-Pillar** architecture (**Local MCP · CLI · Checkpoint · Audit Log**).

### Added
- **Local MCP Server (`src/server.mjs`)**: Fixed loopback endpoint (`http://127.0.0.1:8123/mcp`) plus optional `stdio` transport with **32 sandboxed MCP tools** (`tools-fs.mjs`, `tools-hub.mjs`, `tools-shell.mjs`).
- **Bearer-Only Authentication**: Constant-time SHA-256 `crypto.timingSafeEqual` verification against `Authorization: Bearer <MCP_API_KEY>`.
- **Mandatory Step 1 Project Selection**: Desktop app gates access until a valid project directory is chosen, locking the MCP sandbox to that folder and auto-starting the server.
- **Native Windows Desktop App (`desktop-rust/`)**: Built with Rust (`tao`, `wry`, `tray-icon`, `rfd`) with embedded multi-size PE32+ icon (`16×16`–`256×256`), System Tray integration, and optional Windows Startup (`--minimized`).
- **Git & File Context Scanner**: Automatic detection of Git branch, changed file statuses, and compact diffs (or recent file changes for non-Git folders).
- **Free-Choice AI Handoff**: Independent cards for **Claude**, **ChatGPT / Codex**, and **Gemini** with `App → CLI` fallback or direct `CLI` execution, quick prompt presets, live CLI tail with Stop button, and image attachments paired with `read_image`.
- **Dedicated Audit Log & Server Log Drawer**: Searchable/filterable tool invocation history with duration, status, error details, and expandable arguments, plus 1-click clear history/log and automatic orphan-port reclaim.
- **Pipeline CLI Runner**: Multi-step automated CLI pipelines with preset templates, step limits, timeouts, and stop control.
- **Loopback-Only Local Dashboard**: Optional Kanban view at `http://127.0.0.1:8123/dashboard` rejecting forwarded requests with `403`.
- **Release & CI Automation**: `scripts/build-release.ps1` producing `AI-Handoff-MCP-v1.0.0-win-x64.zip` with `SHA256SUMS.txt`, plus GitHub Actions CI (`windows-latest`).

### Security
- Sandbox enforcement via `realpath` resolution (including dangling symlinks) across filesystem, search, image, and shell tools.
- Automatic denial of the active `.env` file and sensitive system/credential paths; no `get_env_var` tool exposed.
- Zero external CDN dependencies and zero inline `on*` event handlers in `desktop-rust/ui/index.html`.
- `X-App-Token` constant-time authentication on desktop manager API endpoints.
- Removed all legacy remote/tunnel artifacts, backup `.env` files, and deprecated manager scripts.
