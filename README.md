# AI Handoff MCP

**Ứng dụng Windows Desktop & Local MCP Server 100% cục bộ** giúp bàn giao mạch làm việc liền mạch giữa **Claude**, **ChatGPT / Codex**, và **Gemini** xoay quanh **4 trụ cột**:

> **Local MCP · CLI · Checkpoint · Audit Log**

Toàn bộ dữ liệu, mã nguồn và nhật ký đều ở lại trên máy bạn (`http://127.0.0.1:8123/mcp`). Không mở cổng ra Internet, không phụ thuộc cloud trung gian, không cần nhúng thêm API key dịch vụ AI bên ngoài.

---

## Tính năng nổi bật

- **4 trụ cột gọn nhẹ & 100% Local**
  - **Local MCP**: Địa chỉ cố định `http://127.0.0.1:8123/mcp`, xác thực **Bearer Key duy nhất** (`Authorization: Bearer <MCP_API_KEY>`), dán 1 lần dùng mãi (hỗ trợ cả chế độ `stdio`).
  - **CLI**: Chạy trực tiếp `claude`, `codex`, `gemini` CLI ngay trong ứng dụng kèm live output và nút **Dừng**.
  - **Checkpoint**: Lưu trạng thái ca làm việc (`save_checkpoint`) để AI kế tiếp nắm trọn bối cảnh chỉ bằng 1 lệnh (`get_handoff_context`).
  - **Audit Log**: Theo dõi trực tiếp mọi tool MCP AI đã gọi (thời gian, trạng thái OK/Lỗi, `durationMs`, tham số) cùng **Server Log** trực tiếp.
- **Bước 1 bắt buộc — Chọn thư mục dự án**: App khóa an toàn cho đến khi bạn chọn thư mục dự án hợp lệ, chỉ mở sandbox đúng phạm vi đó và tự động khởi chạy Local MCP Server.
- **Tự động quét bối cảnh Git / File**: Nhận diện Git branch, danh sách file thay đổi (`M`/`A`/`D`/`R`/`?`) kèm diff rút gọn (hoặc file mới sửa gần đây với thư mục thường), có nút quét lại 1 chạm.
- **Chọn AI tự do (`Claude` / `ChatGPT / Codex` / `Gemini`)**: 3 thẻ AI độc lập hiển thị trạng thái `App` và `CLI`, gợi ý prompt nhanh, hỗ trợ **chuyển tiếp `App → CLI`** hoặc **chạy thẳng `CLI`**.
- **Đính kèm ảnh & `read_image`**: Đính kèm ảnh chụp màn hình/thiết kế khi giao việc và cung cấp tool `read_image` để AI đọc trực tiếp ảnh trong sandbox.
- **Tiện ích vận hành Windows gọn gàng**:
  - Tự động thu hồi cổng mồ côi (orphan port) khi khởi động lại server.
  - Xóa lịch sử / Audit Log nhanh chỉ với 1 click.
  - **Biểu tượng Taskbar nhúng trực tiếp** trong PE `.rsrc` (6 kích thước PNG từ `16×16` đến `256×256`).
  - **System Tray & Khởi động cùng Windows** (`--minimized` qua `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
- **Pipeline CLI đa bước**: Chạy chuỗi bước tự động giữa `claude`, `codex`, `gemini` kèm giới hạn bước, timeout, chế độ tự duyệt lệnh và nút **Dừng**.
- **Local Dashboard Kanban (tùy chọn)**: Mở `http://127.0.0.1:8123/dashboard` khi server đang chạy.

---

## Cài đặt nhanh từ Release `.zip`

1. Tải bản phát hành **`AI-Handoff-MCP-v1.0.0-win-x64.zip`** từ mục Releases (kèm `SHA256SUMS.txt` để đối chiếu toàn vẹn).
2. Giải nén vào thư mục cố định, ví dụ `C:\ai-handoff-mcp`.
3. Chạy `AI-Handoff-MCP.exe`.
4. Ở màn hình chào, bấm **Chọn thư mục dự án** → app tự tạo cấu hình cục bộ và khởi chạy Local MCP Server tại `http://127.0.0.1:8123/mcp`.
5. Mở **Cài đặt → Local MCP** để sao chép đoạn JSON cấu hình dán vào Claude Desktop, Cursor, VS Code, hoặc Antigravity.

> **Yêu cầu hệ thống**: Windows 10/11 (x64), WebView2 Runtime (có sẵn trên Windows 11), Node.js `>= 20.12.0` trong `PATH`.

---

## Build từ mã nguồn

Yêu cầu: **Node.js `>= 20.12.0`**, **Rust toolchain (`stable`)**, và **Windows SDK** (có `rc.exe` để nhúng biểu tượng).

```powershell
# 1. Cài đặt phụ thuộc Node.js
npm ci

# 2. Chạy bộ kiểm thử Node.js (32 MCP tools, sandbox, Bearer-only auth)
npm test

# 3. Chạy bộ kiểm thử Rust Desktop App
npm run test:rust

# 4. Build bản Release của ứng dụng Desktop (.exe)
npm run build:rust

# 5. Đóng gói Release .zip + SHA256SUMS.txt vào thư mục release/
npm run release
```

---

## Mô hình bảo mật

- **100% Loopback / Local-only**: Local MCP bind mặc định ở `127.0.0.1:8123`. Không mở cổng ra mạng ngoài.
- **Xác thực Bearer-only an toàn**: Chỉ chấp nhận header `Authorization: Bearer <MCP_API_KEY>`, so sánh constant-time bằng **SHA-256 + `crypto.timingSafeEqual`**. Từ chối mọi xác thực qua query string.
- **Sandbox nghiêm ngặt với `realpath`**: Mọi thao tác đọc/ghi/tìm kiếm/chạy lệnh đều chuẩn hóa đường dẫn thật (kể cả symlink/dangling symlink) để chặn vượt khỏi `MCP_ALLOWED_ROOTS` / dự án đang hoạt động.
- **Tự động khóa đường dẫn nhạy cảm**: File `.env` đang dùng và các thư mục nhạy cảm (`.ssh`, `.aws`, `.gnupg`, dữ liệu trình duyệt...) luôn bị chặn cứng bởi `MCP_DENY_PATHS` và bộ lọc mặc định.
- **Không lộ biến môi trường**: Không có tool `get_env_var` trong danh sách **32 MCP tools** được cung cấp.
- **Loopback-only cho `/dashboard` & Manager API**: Chỉ chấp nhận kết nối trực tiếp từ `127.0.0.1` / `::1`, tự động từ chối `403` khi phát hiện header proxy/forwarding; API nội bộ của desktop app yêu cầu token `X-App-Token` so sánh constant-time.

---

## Cấu trúc thư mục

```text
ai-handoff-mcp/
├── desktop-rust/              # Ứng dụng Windows Desktop (Rust: tao + wry + tray-icon)
│   ├── assets/app.ico         # Biểu tượng đa kích thước nhúng vào .exe
│   ├── src/                   # Logic backend, router App/CLI, pipeline, context, autostart
│   ├── ui/index.html          # Giao diện cục bộ (0 CDN ngoài, 0 inline handler)
│   ├── build.rs               # Nhúng icon & resource PE32+ (rc.exe)
│   └── Cargo.toml
├── src/                       # Local MCP Server (Node.js ESM)
│   ├── server.mjs             # HTTP / stdio MCP server & Bearer-only auth (32 tools)
│   ├── launcher.mjs           # CLI launcher & setup wizard
│   ├── config.mjs             # Đọc cấu hình .env & CLI flags
│   ├── sandbox.mjs            # Sandbox đường dẫn với realpath & deny list
│   ├── audit.mjs              # Ghi nhận Audit Log
│   ├── hub-store.mjs          # Kho lưu Checkpoint, ghi chú, task & HANDOFF.md
│   ├── dashboard.mjs          # Loopback-only Kanban dashboard
│   ├── tools-fs.mjs           # File, tìm kiếm & read_image tools
│   ├── tools-hub.mjs          # Checkpoint & handoff context tools
│   └── tools-shell.mjs        # Sandboxed shell tools
├── tests/verify.mjs           # Bộ kiểm thử tích hợp Node.js (27 test cases)
├── scripts/build-release.ps1  # Script đóng gói Release .zip + SHA256SUMS.txt
├── .github/workflows/ci.yml   # GitHub Actions CI (windows-latest)
├── start.ps1 / setup.ps1      # Script khởi chạy & thiết lập PowerShell
├── .env.example               # Mẫu cấu hình v4 local-only
├── HUONG-DAN.md               # Hướng dẫn sử dụng chi tiết từng bước (tiếng Việt)
├── CHANGELOG.md               # Nhật ký phát hành
└── LICENSE                    # Giấy phép MIT
```

---

## Tài liệu chi tiết

Xem hướng dẫn cấu hình Claude Desktop, Cursor, VS Code, Antigravity, quy trình Checkpoint hằng ngày, đăng nhập Gemini CLI và sử dụng Pipeline tại **[HUONG-DAN.md](./HUONG-DAN.md)**.

## Giấy phép

Phát hành theo giấy phép [MIT](./LICENSE).
