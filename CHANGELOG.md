# Changelog

All notable changes to **AI Handoff MCP** are documented in this file.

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
