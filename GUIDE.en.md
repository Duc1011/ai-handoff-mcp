# AI Handoff MCP — User Guide

**English** | [Tiếng Việt](./HUONG-DAN.md)

> **Language:** The desktop app supports both **Vietnamese** and **English**. Switch anytime in **Settings → General → Language** (`MCP_LANG=vi|en`, default `vi`). Current Vietnamese UI labels are kept in parentheses below for convenience.

The server and handoff history stay on your machine (`127.0.0.1`). Each AI's desktop app and CLI are external services: handoff prompts and any content the AI reads are sent to that AI's provider.

The app is built around **4 pillars**:

1. **Local MCP** — Fixed endpoint `http://127.0.0.1:8123/mcp` authenticated with a Bearer Key (configure once and reuse).
2. **CLI** — Run `claude`, `codex`, and `agy` (Antigravity CLI) inside the app with live output and a **Stop** (`Dừng`) button.
3. **Checkpoint** — Have an AI save the current shift's state (`save_checkpoint`) so the next AI loads full context in one call (`get_handoff_context`).
4. **Audit Log** — Inspect every MCP tool call made by an AI (timestamp, status, `durationMs`, and paths).

---

## 1. Select a Project Folder (Required)

On the first launch of **`AI-Handoff-MCP.exe`**, the welcome screen appears:

- Click **Select project folder** (`Chọn thư mục dự án`).
- Local MCP file read/write tools can **only access the folder you select**.
- `.env`, the app's own data folder, and sensitive directories (`.ssh`, `.aws`, `.gnupg`, browser profile data, etc.) are **always blocked**.
- Once selected, the app automatically starts the Local MCP Server. The top bar displays **MCP ready** (`MCP sẵn sàng`) when AIs can connect. If the server fails to start, the project remains selected and you can click **Retry** (`Thử lại`) after resolving the issue.

**Switch projects:** click **Change project** (`Đổi dự án`) and choose from recent folders or browse for another one. AI access to the previous project is revoked immediately. The recent list is only for quick reopening and grants no access on its own.

**Grant extra folders** (for example, a shared library): **Settings → Security & Folders → + Grant extra folder** (`Cài đặt` → `Bảo mật & Thư mục` → `+ Cấp thêm thư mục`). The top bar shows how many extra folders are granted. Those extra grants are cleared automatically when you switch projects.

**Per-project history:** tasks, checkpoints, notes, and summaries are isolated per project. An AI only shares a note across all projects when you explicitly ask it to.

---

## 2. Connect Local MCP (One-Time Setup per App)

Open **Settings → Local MCP → Connect AI apps** (`Cài đặt` → `Local MCP` → `Kết nối ứng dụng AI`), click **Auto-connect** (`Tự kết nối`) for each app you use, then restart that app. No administrator privileges are required.

The app only inserts the `ai-handoff` entry, preserves everything else, and saves a backup right next to the config file (`….backup.<timestamp>`).

| Status | Meaning |
| --- | --- |
| Connected (`Đã kết nối`) | Configured properly with the current key, port, and app folder |
| Reconnect (`Kết nối lại`) | You changed the Bearer Key, port, or moved the app folder. Click to update |
| Manual paste (`Cần dán tay`) | The config file is invalid or has an unexpected layout, so the app will not modify it |
| Not found (`Không thấy trên máy`) | Install and open that app once, then reopen **Settings** (`Cài đặt`) |

For Claude Desktop, exit it completely (including from the system tray) before clicking **Auto-connect**.

### Manual Setup

The `Local MCP` tab also lets you copy:

- **Fixed URL:** `http://127.0.0.1:8123/mcp`
- **Bearer Key:** show/hide, copy, or click **Rotate Bearer Key** (`Đổi Bearer Key`) if you suspect it was exposed.

> **Authentication security:** The server only accepts the `Authorization: Bearer <MCP_API_KEY>` header and listens exclusively on localhost. Configuring any other host or disabling authentication is rejected.

Each app uses its own format, so copy the snippet matching that app. If the file already has content, keep it and only add the `ai-handoff` entry.

### Claude Desktop

In Claude Desktop, open **Settings → Developer → Edit Config**, paste into `claude_desktop_config.json`, then fully quit and reopen Claude Desktop. This file only accepts command-based (`stdio`) servers, not URLs.

```json
{
  "mcpServers": {
    "ai-handoff": {
      "command": "node",
      "args": [
        "C:\\ai-handoff-mcp\\src\\server.mjs",
        "--stdio",
        "--env-file",
        "C:\\ai-handoff-mcp\\.env"
      ]
    }
  }
}
```

### ChatGPT desktop, Codex CLI (`.codex\config.toml` in your user folder)

```toml
[mcp_servers.ai-handoff]
url = "http://127.0.0.1:8123/mcp"
http_headers = { Authorization = "Bearer <MCP_API_KEY>" }
```

### Antigravity (`.gemini\config\mcp_config.json` in your user folder)

Antigravity, Antigravity IDE, and Antigravity CLI share this file. Restart Antigravity after saving.

```json
{
  "mcpServers": {
    "ai-handoff": {
      "serverUrl": "http://127.0.0.1:8123/mcp",
      "headers": {
        "Authorization": "Bearer <MCP_API_KEY>"
      }
    }
  }
}
```

### Gemini CLI (`.gemini\settings.json` in your user folder)

Google discontinued Gemini CLI for personal accounts on June 18, 2026. If you use a personal account, use Antigravity instead.

```json
{
  "mcpServers": {
    "ai-handoff": {
      "httpUrl": "http://127.0.0.1:8123/mcp",
      "headers": {
        "Authorization": "Bearer <MCP_API_KEY>"
      }
    }
  }
}
```

### Cursor (`.cursor\mcp.json` in your user folder)

```json
{
  "mcpServers": {
    "ai-handoff": {
      "url": "http://127.0.0.1:8123/mcp",
      "headers": {
        "Authorization": "Bearer <MCP_API_KEY>"
      }
    }
  }
}
```

### VS Code (`Ctrl+Shift+P` → `MCP: Open User Configuration`)

Do not put this in a project's `.vscode\mcp.json`, or your key will end up in Git.

```json
{
  "servers": {
    "ai-handoff": {
      "type": "http",
      "url": "http://127.0.0.1:8123/mcp",
      "headers": {
        "Authorization": "Bearer <MCP_API_KEY>"
      }
    }
  }
}
```

### When to Use `stdio`

Any app that can launch an MCP server as a subprocess can use the Claude Desktop snippet above, even when the AI Handoff desktop app is closed. The `stdio` server shares the same history with the app and follows whichever project is open in the app—no restart needed when you switch projects or permissions.

---

## 3. Daily Workflow (Checkpoint + Switch AI Freely)

On wide windows (`> 1024px`), **Project status** (`Tình hình dự án`) sits at the top, followed by 2 columns: **Hand off to another AI** (`Chuyển việc cho AI khác`) on the left and **Sent tasks** (`Việc đã gửi`) on the right. On narrow windows (`<= 1024px`), the layout stacks into 1 column with **Hand off to another AI** on top.

### Section 1 — Project Status (`Tình hình dự án`)
- Automatically detects the **Git branch** and lists **Recently changed files** (`File vừa thay đổi`: `M`/`A`/`D`/`R`/`?` with a **compact diff**), or recently modified files for non-Git folders. When the working tree is clean, it automatically shows files from the **latest commit** (`last_commit`).
- **Latest checkpoint** (`Checkpoint mới nhất`) defaults to a compact 3-line view; click **Show more / Collapse** (`Xem thêm` / `Thu gọn`) to expand the full summary, **Decisions** (`Quyết định`), **Open issues** (`Vấn đề mở`), and **Next step** (`Bước tiếp`).
- Click **Rescan** (`Quét lại`) anytime after editing code.
- **Save a checkpoint before switching AIs:** just tell the current AI:
  > **“Save a checkpoint”** (or *“Lưu checkpoint lại”*)
  The AI calls the MCP tool `save_checkpoint` to record a summary, decisions, open issues, and next steps (visible immediately in the app and in `data/HANDOFF.md`). `save_checkpoint` also accepts an optional `taskId` parameter to verify the task belongs to the open project; after upgrading, reconnect or refresh the MCP tool list in your AI app so it picks up this parameter.

### Section 2 — Hand Off to Another AI (`Chuyển việc cho AI khác`)

Daily use is just 3 steps: **pick an AI → describe the task → click send**.

1. **Pick an AI:** `Claude`, `ChatGPT / Codex`, or `Gemini / Antigravity`. The `App` and `CLI` badges show what is available on your machine.
2. **What should this AI do?** Type a specific instruction, or click a quick preset: **Review project** (`Review dự án`), **Continue remaining work** (`Làm tiếp phần còn lại`), or **Refine / optimize** (`Tối ưu lại`). Leaving it blank defaults to a project review.
3. **Where to send?** **New chat** (`Chat mới`) works for most cases. The other two options are there when you need them:

| Option | When to use | What happens after clicking |
| --- | --- | --- |
| **New chat** (`Chat mới`) | Switching to another AI to continue | The app opens a new chat pre-filled with the prompt—just press `Enter`. For Antigravity: open a new chat, press `Ctrl+V`, then `Enter` |
| **Existing chat** (`Chat có sẵn`) | Continuing inside an existing thread that still has context | Codex and Antigravity: the message is sent directly into the selected chat (Codex may wait until its current turn finishes or until you open that chat). Claude: open that chat, press `Ctrl+V`, then `Enter` |
| **Background CLI** (`Chạy ngầm (CLI)`) | Running without opening the AI's desktop app | Runs the CLI inside this app with live output and a **Stop** (`Dừng`) button (30-minute limit) |

The caption next to the button always tells you what the app will do and what (if anything) you still need to do.

#### Using “Existing Chat” (`Chat có sẵn`)

- Initially, the app selects the newest chat belonging to the open project. After that, it never silently changes your selection. Chats from other projects also appear in the list, and the app asks for confirmation before sending into one.
- **Antigravity** requires a one-time opt-in: select **Gemini / Antigravity**, pick **Existing chat** (`Chat có sẵn`), click **Enable auto-send without pasting…** (`Bật tự gửi, khỏi dán…`), and restart Antigravity. The app installs the **AI Handoff MCP** plugin into Antigravity; it only delivers messages that you explicitly click Send on. The plugin runs in the Antigravity desktop app (not in Antigravity IDE or `agy`). Turn it off in **Settings → Local MCP** (`Cài đặt` → `Local MCP`), or in Antigravity's Plugins view.
- **Codex** requires version 0.149 or newer. The message arrives within a few seconds if the chat is open and idle; if it is busy, it arrives after the current turn finishes. The app opens the chat for you.
- If delivery fails, the app explains why, opens the AI app, and copies the prompt to your clipboard so you can paste it. If delivery status is uncertain, the app tells you so you can check the chat before resending.

#### Good to Know

- The prompt is always copied to your clipboard when the app launches an AI app, so if the input box is empty just press `Ctrl+V`.
- If the AI's desktop app is not installed, **New chat** automatically falls back to CLI.
- The **Gemini / Antigravity** card opens Antigravity; if not installed, it tries Antigravity IDE, then the Gemini app. Its CLI is `agy`, falling back to `gemini` if `agy` is unavailable.
- **Attach image** (`Đính kèm ảnh`) picks files in the project or an extra granted folder. The app flags inaccessible files without granting any additional access.
- **Paste image** (`Dán ảnh`) attaches a copied image or screenshot. Press **Ctrl+V** in the instruction box or click **Paste image**. If clipboard access is unavailable, use Ctrl+V. PNG, JPEG, GIF and WebP are supported up to 10 MB each. Click **×** to remove a draft attachment.
- On Send, the app saves pasted images under `.ai-handoff-images/` in the project with its own `.gitignore` and passes their paths to the AI. Switching projects clears pasted attachments from the draft. Removing a chip leaves previously saved files on disk. You can delete them when no longer needed.

Every handoff creates **one task**. The list and filter chips (`Tất cả` / All, `Chưa có phản hồi` / No response yet, `Xong` / Done, `Lỗi` / Failed, `Đã đóng` / Closed) appear under **Sent tasks** (`Việc đã gửi`):

| Status | Meaning |
| --- | --- |
| No response yet (`Chưa có phản hồi`) | Opened the AI app or delivered to chat; the AI has not called `complete_task` or started yet |
| In progress (`Đang làm`) | CLI is currently running, or the AI has claimed the task |
| Done (`Xong`) | CLI finished cleanly, or the AI called `complete_task` |
| Failed (`Lỗi`) | CLI failed, timed out, or neither the App nor CLI could be launched |
| Closed (`Đã đóng`) | You clicked **Close task** (`Đóng task`) or stopped a running CLI. Does not count as completed; if the AI sends a late result afterward, it is still saved with a note |

Click any task to open the **Task details** (`Chi tiết task`) drawer:

- View sender AI / target AI, status, timestamps, original request, result summary, modified files, and notes.
- **Forward to another AI** (`Chuyển tiếp cho AI khác`) puts `Continue from task #<id>:` and the summary into the composer. You can edit the message before sending it.
- **Close task** (`Đóng task`): asks for confirmation before closing. When a task finishes or fails (not closed manually), the app can send a Windows notification; clicking it opens that task's details directly (asking before switching if it belongs to another project).

---

## 4. Monitoring with Audit Log

Click **Audit Log** in the top bar to open the log drawer:

- **`Audit Log` tab:** filter by tool name or status (`OK` / `Error`), and inspect timestamps, `durationMs`, errors, and parameters. By default, command text, code snippets, and summaries are replaced by their character count. To store full contents, enable **Save detailed content** (`Lưu nội dung chi tiết`) in **Settings → Security & Folders** (`Cài đặt` → `Bảo mật & Thư mục`).
- **`Server Log` tab:** live output from the Local MCP Server with auto-scroll and copy button.
- **Clear history** (`Xóa lịch sử`): choose to clear only the current project, or all projects along with logs and automatic backups.

---

## 5. Settings & Security (`Cài đặt`)

- **`General` (`Chung`) tab:**
  - **Language (`MCP_LANG`, `vi` / `en`, default `vi`):** applies to the desktop UI, Windows notifications, system tray menu, and generated handoff prompts.
  - **Windows notifications when a task completes or fails** (`MCP_NOTIFICATIONS`, enabled by default): works even when minimized to the system tray; each task notifies once and old tasks are never re-notified on restart.
  - **Start with Windows (minimized):** off until you enable it. Registers `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\AIHandoffMCP` with `--minimized`. If you move the app folder, toggle it back on from the new location.
  - **Auto-start Local MCP on launch:** starts the server automatically once a valid project folder is set.
  - Quick buttons for **Rescan App & CLI** (`Quét lại App & CLI`) and **Create Desktop shortcut** (`Tạo lối tắt Desktop`).
- **`Local MCP` tab:** start/stop/restart the server, open the Dashboard, rotate the Bearer Key, and copy configs for each AI app.
- **`Security & Folders` (`Bảo mật & Thư mục`) tab:**
  - Extra granted folders, Shell permission, and Audit Log verbosity take effect immediately.
  - Denied paths, `PORT`, `MCP_COMMAND_TIMEOUT`, and `MCP_MAX_OUTPUT` take effect after clicking **Save config** (`Lưu cấu hình`). A new port requires restarting Local MCP.
- **`CLI Pipeline` tab:** run multi-step workflows across `claude`, `codex`, and `agy` using presets, step limits, timeouts, and a **Stop** (`Dừng`) button. Enabling **Auto-approve CLI commands** (`Tự duyệt lệnh CLI`) lets the CLI run commands and edit files without asking—only enable it when you trust what it is processing.

> **Before enabling Shell (`MCP_ENABLE_SHELL`):** commands run by an AI have your Windows account's full permissions. Project folder boundaries and denied paths apply only to file read/write tools, not to Shell commands. Enable it only when you trust the content being processed, and turn it back off afterward. If a command requires extra environment variables, add their names to `MCP_SHELL_ENV_ALLOW` in `.env`.

---

## 6. Command-Line Usage (Node CLI / Launcher)

```powershell
# Start the Local MCP Server from the terminal
node C:\ai-handoff-mcp\src\launcher.mjs

# Re-run the setup wizard
node C:\ai-handoff-mcp\src\launcher.mjs --setup

# Non-interactive setup for a specific project
node C:\ai-handoff-mcp\src\launcher.mjs --setup-only --yes --project "D:\my-project"

# Show CLI options
node C:\ai-handoff-mcp\src\launcher.mjs --help
```

### Install and Sign In to Antigravity CLI (`agy`)
Only needed if you want to use the CLI channel on the **Gemini / Antigravity** card. Open PowerShell and run Google's installer:

```powershell
irm https://antigravity.google/cli/install.ps1 | iex
```

Open a new PowerShell window and sign in with Google once:

```powershell
agy login
```

Return to the app and click **Rescan App & CLI** (`Quét lại App & CLI`) in **Settings** (`Cài đặt`).

When launched from this app, `agy` follows the permissions you configured inside `agy`. For personal accounts on Windows 11 24H2 or newer, Google defaults to Auto mode: editing files in the project and running safe commands automatically while blocking risky actions. If `agy` pauses for approval, the app displays the requested action and the command to resume that exact session.

---

## 7. Local Dashboard (Optional)

While the Local MCP Server is running, click **Settings → Local MCP → Open Dashboard** (`Cài đặt` → `Local MCP` → `Mở Dashboard`) to view each project's Kanban board. The app signs you in with a one-time ticket.

You can also open `http://127.0.0.1:8123/dashboard` and enter your Bearer Key. The session lasts only for that tab. The Dashboard rejects any connection not originating directly from your machine.

---

## 8. Troubleshooting

| Issue | Solution |
| --- | --- |
| **“Port 8123 is busy”** (`Cổng 8123 đang bận`) | The message lists the program name and PID holding the port. The app only auto-stops an old server belonging to this exact install. For any other process (including leftover v1.0.0 servers), stop it in Task Manager or change the port, then click **Retry** (`Thử lại`). |
| **“Cannot read handoff history”** (`Không đọc được lịch sử bàn giao`) | `data\hub.json` is missing or damaged. The app stopped writing to prevent data loss. Click **Restore latest known-good backup** (`Khôi phục bản tốt gần nhất`). The damaged file is preserved as `hub.damaged-….json`. |
| **“WebView2 could not open the interface”** (`WebView2 không mở được giao diện`) | Restart the app. If it persists, reinstall [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) and relaunch. |
| **AI reports `PROJECT_NOT_OPEN`** | The AI requested a different project. Open that project in the app first. |
| **AI reports `TASK_UNASSIGNED`** | The task came from v1.0.0 and has no assigned project. Click **Review and assign** (`Xem và gán`) in the app. |
| **AI reports “Shell commands are disabled”** | Shell access is off. Read the warning in Section 5 before enabling it. |
| **Claude Desktop does not list `ai-handoff` tools** | URL-based configs from v1.0.0 are ignored by Claude Desktop. Paste the `stdio` snippet from Section 2, fully quit Claude Desktop, and reopen it. |
| **App stays on “Waiting for Antigravity”** (`Chờ Antigravity`) | Restart Antigravity once after enabling the feature. In Antigravity's Plugins view, verify **AI Handoff MCP** is enabled. |
| **Codex does not pick up a sent message** | Open that exact chat in Codex and wait about 10 seconds. The message sits in the chat's queue until the chat is opened. |
| **Expected chat is missing from the list** | Click the refresh icon next to the chat list. Archived chats and empty chats are hidden. |
| **Newly installed app or CLI does not appear** | Click **Rescan App & CLI** (`Quét lại App & CLI`) in **Settings** (`Cài đặt`). |

### Uninstall

1. In **Settings** (`Cài đặt`), turn off **Start with Windows** (`Khởi động cùng Windows`). In the **`Local MCP`** tab, turn off **Direct send to Antigravity chat** (`Gửi thẳng vào chat Antigravity`) so the app removes its plugin.
2. Fully exit the app (system tray icon → **Exit completely** / **Thoát hẳn**), then delete the app folder. The `data` folder inside it holds your entire handoff history.
3. In each connected AI app's config file (Section 2), delete the `ai-handoff` entry.
4. (Optional) Remove the Windows notification registry key in PowerShell: `reg delete "HKCU\Software\Classes\AppUserModelId\Duc1011.AIHandoffMCP" /f`.

Upgrading from v1.0.0: see [README.md](./README.md#upgrading-from-v100). Direct chat send is based on [Ui_Nexus_Agent](https://github.com/khangvicky/Ui_Nexus_Agent) by vuKhang (khangvicky)—see [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md).
