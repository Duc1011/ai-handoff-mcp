<div align="center">

# AI Handoff MCP

Hand off coding tasks between **Claude**, **ChatGPT / Codex**, and **Gemini / Antigravity** — without re-explaining your project.

**English** · [Tiếng Việt](./README.vi.md)

[![Windows 10/11 x64](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6?logo=windows&logoColor=white)](https://github.com/Duc1011/ai-handoff-mcp/releases)
[![Local MCP](https://img.shields.io/badge/MCP-127.0.0.1-2ea44f)](./GUIDE.en.md)
[![Release](https://img.shields.io/github/v/release/Duc1011/ai-handoff-mcp?label=release)](https://github.com/Duc1011/ai-handoff-mcp/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](./LICENSE)

</div>

A Windows desktop app and Local MCP Server built around **4 pillars**: **`Local MCP · CLI · Checkpoint · Audit Log`**. Runs locally at `http://127.0.0.1:8123/mcp` with shared history stored next to the app.

> **Language:** Supports **Vietnamese** and **English** — switch anytime in **Settings → General → Language** (`MCP_LANG`).

---

## How It Works

1. Tell AI #1 to **save a checkpoint** (`save_checkpoint`).
2. Pick AI #2 in **AI Handoff MCP**, enter what to do, and hit send (**New chat**, **Existing chat**, or **CLI**).
3. AI #2 reads the project brief, latest checkpoint, active tasks, and shared notes in one call (`get_handoff_context`). The handoff prompt lists up to 15 changed files; the AI reads Git diffs separately when reviewing.

```mermaid
flowchart LR
    A["AI #1<br/>(save_checkpoint)"] --> B["AI Handoff MCP<br/>(Local MCP + Git Context)"]
    B --> C["AI #2<br/>(New Chat / Existing Chat / CLI)"]
```

## Supported AI Clients

| Client | MCP Connection | Handoff Channels |
| --- | --- | --- |
| **Claude Desktop / CLI** | `stdio` · Auto-connect | New chat (pre-filled), Existing chat (clipboard), CLI (`claude`) |
| **ChatGPT / Codex** | HTTP + Bearer · Auto-connect | New chat (pre-filled), Existing chat (direct send, Codex 0.149+), CLI (`codex`) |
| **Gemini / Antigravity** | HTTP + Bearer · Auto-connect | New chat (clipboard), Existing chat (direct send via plugin), CLI (`agy` / `gemini`) |
| **Cursor / VS Code** | HTTP + Bearer · Auto-connect | Shared MCP tools (`get_handoff_context`, `save_checkpoint`) |

## Key Features

- **One-click handoff:** Open a new chat, send straight into an existing Codex/Antigravity chat, or run `claude` / `codex` / `agy` inline with live output and Stop.
- **Shared checkpoint & Git context:** Captures branch, diff, or latest commit when clean (`last_commit`), with image attachment validation.
- **Multi-step CLI Pipeline:** Chain `claude`, `codex`, and `agy` runs with step limits and timeouts.
- **Windows notifications & task drawer:** One-time toast on finish/error (even from tray); inspect results, forward to another AI (never auto-sends), or close tasks without losing late results.
- **Paste images** with Ctrl+V or **Paste image**. On Send, the app saves a copy in the project's Git-ignored `.ai-handoff-images/` folder. See the [guide](./GUIDE.en.md) for limits and cleanup.
- **Project access** follows the actual location of a folder, including links and junctions. Hub history is scoped to the selected project or an explicitly allowed folder. Notes shared across projects remain visible.
- **Audit Log & Kanban Dashboard:** Track every MCP call (redacted by default) and browse tasks in the local Dashboard (`Settings → Local MCP → Open Dashboard`).

## Quick Start

1. Download `AI-Handoff-MCP-v<version>-win-x64.zip` and `SHA256SUMS.txt` from [Releases](https://github.com/Duc1011/ai-handoff-mcp/releases).
2. Extract to a permanent folder (e.g., `C:\ai-handoff-mcp`).
3. Run `AI-Handoff-MCP.exe` and choose a project folder. The app auto-generates config and starts Local MCP.
4. Go to **Settings → Local MCP**, click **Auto-connect** for your AI apps, and restart them.

**Requirements:** Windows 10/11 (x64) · WebView2 Runtime (built into Windows 11) · Node.js `>= 20.12.0` on `PATH`.

## Security & Privacy

- **Localhost-only auth:** Binds only to `127.0.0.1:8123/mcp` with constant-time `Authorization: Bearer <MCP_API_KEY>` checks; refuses non-local hosts or placeholder keys.
- **Sandboxed file tools (17 tools):** Restricted to the open project (plus folders you grant). Canonicalizes symlinks/junctions/`ENV~1`, rejects `::$DATA`, and always blocks `.env`, `data/`, and `MCP_DENY_PATHS`.
- **Shell off by default:** `run_command` runs with your full Windows account permissions, so it stays disabled until you explicitly confirm enabling it.
- **Human-triggered chat send:** No MCP tool can message a chat; direct send only fires on button click. Logs redact command/code content by default and rotate at 2 MB.

> [!NOTE]
> This app does not send anything to the Internet on its own. However, the AI apps and CLIs you choose (Claude, ChatGPT / Codex, Gemini, Antigravity, Cursor, etc.) are external services—handoff prompts, files read via MCP, and command outputs go to their providers under their policies.

<details>
<summary><b>Build from source</b></summary>

Requires **Node.js `>= 20.12.0`**, **Rust (`stable`)**, and **Windows SDK** (`rc.exe`).

```powershell
npm ci
npm run setup:rust

npm test
npm run test:rust

npm run build:rust
npm run test:integration

npm run release
```

</details>

<details>
<summary><b>Data folder (<code>data/</code>)</b></summary>

| File | Contents |
| --- | --- |
| `hub.json` / `hub.json.bak` | Per-project tasks, checkpoints, notes, summaries & backup |
| `HANDOFF.md` | Readable snapshot regenerated on every save |
| `audit*.jsonl` | Audit Log (2 MB rotation, keeps 3 archives) |
| `backups\` | Pre-upgrade backups |
| `courier\` | Pending Antigravity messages (deleted right after send) |

All processes (desktop, HTTP, `stdio`) share `hub.json` via cross-process locking and atomic writes. Change location with `MCP_DATA_DIR` in `.env`.

</details>

<details>
<summary><b>Project structure</b></summary>

```text
ai-handoff-mcp/
├── desktop-rust/              # Windows app (Rust: tao + wry + tray-icon)
│   ├── src/                   # UI API, handoff, chats, courier, hub, CLI runner
│   └── ui/index.html          # Embedded UI (no CDN)
├── src/                       # Local MCP Server (Node.js ESM, 32 tools)
├── tests/                     # verify.mjs (server) + integration.mjs (desktop + MCP)
├── scripts/build-release.ps1  # Clean stage packager & verifier
├── GUIDE.en.md · HUONG-DAN.md # User guides (EN / VI)
└── THIRD-PARTY-NOTICES.md · CHANGELOG.md
```

</details>

### Upgrading from v1.0.0

1. Fully quit the old app (tray icon → **Quit**) and restart any `stdio`-connected AI apps.
2. Extract the new release over your existing folder, keeping `.env` and `data/`.
3. On first launch, the app backs up `.env`, `hub.json`, and `HANDOFF.md`, clears prior project grants/Shell, and asks which project legacy records belong to.

---

## Docs, Credits & License

- **Full setup & workflow guide:** [GUIDE.en.md](./GUIDE.en.md) · **Changelog:** [CHANGELOG.md](./CHANGELOG.md)
- **Credits:** Direct chat send is based on [Ui_Nexus_Agent](https://github.com/khangvicky/Ui_Nexus_Agent) by **vuKhang (khangvicky)** (MIT). See [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md).
- **License:** [MIT](./LICENSE)
