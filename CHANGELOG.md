# Changelog

All notable changes to **AI Handoff MCP** are documented in this file.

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
