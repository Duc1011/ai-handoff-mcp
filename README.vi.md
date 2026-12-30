<div align="center">

# AI Handoff MCP

Chuyển tiếp công việc giữa **Claude**, **ChatGPT / Codex** và **Gemini / Antigravity** — không cần giải thích lại dự án từ đầu.

[English](./README.md) · **Tiếng Việt**

[![Windows 10/11 x64](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6?logo=windows&logoColor=white)](https://github.com/Duc1011/ai-handoff-mcp/releases)
[![Local MCP](https://img.shields.io/badge/MCP-127.0.0.1-2ea44f)](./HUONG-DAN.md)
[![Release](https://img.shields.io/github/v/release/Duc1011/ai-handoff-mcp?label=release)](https://github.com/Duc1011/ai-handoff-mcp/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](./LICENSE)

</div>

Ứng dụng Windows và Local MCP Server xoay quanh **4 trụ cột**: **`Local MCP · CLI · Checkpoint · Audit Log`**. Server chỉ chạy trên máy bạn tại `http://127.0.0.1:8123/mcp`, lịch sử lưu cạnh ứng dụng.

---

## Cách hoạt động

1. Nhắn AI #1 **lưu checkpoint** (`save_checkpoint`).
2. Trong **AI Handoff MCP**, chọn AI #2, ghi việc cần làm và bấm gửi (**Chat mới**, **Chat có sẵn** hoặc **CLI**).
3. AI #2 đọc mô tả dự án, checkpoint mới nhất, task đang mở và ghi chú chung bằng một lệnh (`get_handoff_context`). Lời nhắn bàn giao liệt kê tối đa 15 file vừa đổi; AI sẽ tự đọc Git diff riêng khi review.

```mermaid
flowchart LR
    A["AI #1<br/>(save_checkpoint)"] --> B["AI Handoff MCP<br/>(Local MCP + Git Context)"]
    B --> C["AI #2<br/>(Chat mới / Chat có sẵn / CLI)"]
```

## Ứng dụng AI hỗ trợ

| Ứng dụng | Kết nối MCP | Kênh chuyển việc |
| --- | --- | --- |
| **Claude Desktop / CLI** | `stdio` · Tự kết nối | Chat mới (điền sẵn), Chat có sẵn (dán từ clipboard), CLI (`claude`) |
| **ChatGPT / Codex** | HTTP + Bearer · Tự kết nối | Chat mới (điền sẵn), Chat có sẵn (gửi thẳng, Codex 0.149+), CLI (`codex`) |
| **Gemini / Antigravity** | HTTP + Bearer · Tự kết nối | Chat mới (clipboard), Chat có sẵn (gửi thẳng qua plugin), CLI (`agy` / `gemini`) |
| **Cursor / VS Code** | HTTP + Bearer · Tự kết nối | Dùng chung tool MCP (`get_handoff_context`, `save_checkpoint`) |

## Tính năng nổi bật

- **Chuyển việc một nút:** Mở chat mới, gửi thẳng vào chat cũ (Codex/Antigravity), hoặc chạy `claude` / `codex` / `agy` ngay trong app kèm nút Dừng.
- **Checkpoint & ngữ cảnh Git:** Tự lấy branch, diff hoặc commit mới nhất khi sạch (`last_commit`), kiểm tra ảnh đính kèm trước khi gửi.
- **Pipeline CLI nhiều bước:** Chạy chuỗi `claude`, `codex`, `agy` có giới hạn bước và timeout.
- **Thông báo Windows & chi tiết task:** Báo một lần khi xong/lỗi (kể cả ở khay hệ thống); xem kết quả, chuyển tiếp sang AI khác (không tự gửi), đóng task không mất kết quả gửi muộn.
- **Dán ảnh** bằng Ctrl+V hoặc nút **Dán ảnh**. Khi gửi, app lưu bản sao trong thư mục `.ai-handoff-images/` có quy tắc Git bỏ qua. Xem [hướng dẫn](./HUONG-DAN.md) về giới hạn và cách xóa ảnh.
- **Phạm vi dự án** dựa trên vị trí thực của thư mục, kể cả liên kết và junction. Hub tách lịch sử theo dự án hoặc thư mục được cấp quyền. Ghi chú chia sẻ cho mọi dự án vẫn hiển thị chung.
- **Audit Log & Dashboard Kanban:** Theo dõi mọi lần gọi tool MCP (mặc định ẩn nội dung) và xem bảng việc tại **Cài đặt → Local MCP → Mở Dashboard**.

## Bắt đầu nhanh

1. Tải `AI-Handoff-MCP-v<phiên bản>-win-x64.zip` và `SHA256SUMS.txt` ở mục [Releases](https://github.com/Duc1011/ai-handoff-mcp/releases).
2. Giải nén vào thư mục cố định (ví dụ `C:\ai-handoff-mcp`).
3. Chạy `AI-Handoff-MCP.exe` và chọn thư mục dự án. App tự tạo cấu hình và bật Local MCP.
4. Mở **Cài đặt → Local MCP**, bấm **Tự kết nối** cho từng ứng dụng AI rồi khởi động lại ứng dụng đó.

**Yêu cầu:** Windows 10/11 (x64) · WebView2 Runtime (có sẵn trên Windows 11) · Node.js `>= 20.12.0` trong `PATH`.

## Bảo mật & Quyền riêng tư

- **Chỉ nghe localhost:** `http://127.0.0.1:8123/mcp` xác thực `Authorization: Bearer <MCP_API_KEY>` (constant-time); từ chối host ngoài hoặc khóa mẫu.
- **Giới hạn file (17 tool):** Chỉ truy cập dự án đang mở (và thư mục cấp thêm). Chuẩn hóa symlink/junction/`ENV~1`, chặn `::$DATA`, `.env`, `data/` và `MCP_DENY_PATHS`.
- **Shell tắt mặc định:** `run_command` chạy với toàn quyền tài khoản Windows nên chỉ bật khi bạn xác nhận rõ ràng.
- **Gửi chat do bạn bấm:** Không có tool MCP nào cho AI tự gửi vào chat. Audit Log mặc định chỉ ghi siêu dữ liệu và tự xoay ở 2 MB.

> [!NOTE]
> Ứng dụng không tự gửi gì ra Internet. Tuy nhiên, app và CLI của từng AI bạn chọn (Claude, ChatGPT / Codex, Gemini, Antigravity, Cursor...) là dịch vụ bên ngoài — lời nhắn bàn giao, file AI đọc qua MCP và kết quả lệnh sẽ được gửi tới nhà cung cấp đó theo chính sách của họ.

<details>
<summary><b>Build từ mã nguồn</b></summary>

Cần **Node.js `>= 20.12.0`**, **Rust (`stable`)** và **Windows SDK** (`rc.exe`).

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
<summary><b>Dữ liệu trong <code>data/</code></b></summary>

| File | Nội dung |
| --- | --- |
| `hub.json` / `hub.json.bak` | Task, checkpoint, ghi chú, tóm tắt theo dự án và bản dự phòng |
| `HANDOFF.md` | Bản đọc nhanh, tự tạo lại sau mỗi lần lưu |
| `audit*.jsonl` | Audit Log (xoay ở 2 MB, giữ 3 file cũ) |
| `backups\` | Bản sao trước khi nâng cấp |
| `courier\` | Tin chờ Antigravity nhận (xóa ngay sau khi gửi) |

Desktop, HTTP và `stdio` dùng chung `hub.json` qua khóa liên tiến trình và ghi nguyên tử. Đổi thư mục lưu bằng `MCP_DATA_DIR` trong `.env`.

</details>

<details>
<summary><b>Cấu trúc thư mục</b></summary>

```text
ai-handoff-mcp/
├── desktop-rust/              # Ứng dụng Windows (Rust: tao + wry + tray-icon)
│   ├── src/                   # API giao diện, handoff, chat, courier, hub, CLI
│   └── ui/index.html          # Giao diện nhúng (không dùng CDN)
├── src/                       # Local MCP Server (Node.js ESM, 32 tool)
├── tests/                     # verify.mjs (server) + integration.mjs (desktop + MCP)
├── scripts/build-release.ps1  # Đóng gói và kiểm thử bản phát hành
├── GUIDE.en.md · HUONG-DAN.md # Hướng dẫn sử dụng (EN / VI)
└── THIRD-PARTY-NOTICES.md · CHANGELOG.md
```

</details>

### Nâng cấp từ v1.0.0

1. Thoát hẳn app cũ (khay hệ thống → **Thoát hẳn**) và khởi động lại các ứng dụng AI dùng `stdio`.
2. Giải nén bản mới đè lên thư mục cũ, giữ nguyên `.env` và `data/`.
3. Ở lần mở đầu, app tự sao lưu `.env`, `hub.json`, `HANDOFF.md`, bỏ quyền cũ/tắt Shell và hỏi bạn gán dự án cho dữ liệu v1.0.0.

---

## Tài liệu, Ghi công & Giấy phép

- **Hướng dẫn chi tiết:** [HUONG-DAN.md](./HUONG-DAN.md) · **Lịch sử thay đổi:** [CHANGELOG.md](./CHANGELOG.md)
- **Ghi công:** Phần gửi thẳng vào chat dựa trên [Ui_Nexus_Agent](https://github.com/khangvicky/Ui_Nexus_Agent) của **vuKhang (khangvicky)** (MIT). Chi tiết: [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md).
- **Giấy phép:** [MIT](./LICENSE)
