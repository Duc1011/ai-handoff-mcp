# Hướng dẫn sử dụng AI Handoff MCP (v4 — 100% Local)

**AI Handoff MCP** chạy hoàn toàn cục bộ trên máy bạn (`127.0.0.1`), không mở cổng ra Internet, xoay quanh **4 trụ cột gọn nhẹ và an toàn**:

1. **Local MCP** — Địa chỉ cố định `http://127.0.0.1:8123/mcp`, xác thực **Bearer Key duy nhất** (dán 1 lần dùng mãi).
2. **CLI** — Chạy trực tiếp `claude`, `codex`, `gemini` CLI ngay trong ứng dụng kèm live output & nút **Dừng**.
3. **Checkpoint** — AI lưu trạng thái ca làm việc (`save_checkpoint`) để AI tiếp theo nắm trọn bối cảnh chỉ bằng 1 lệnh (`get_handoff_context`).
4. **Audit Log** — Theo dõi trực tiếp mọi tool MCP mà AI đã gọi (thời gian, trạng thái OK/Lỗi, `durationMs`, tham số).

---

## 1. Bước 1 bắt buộc: Chọn thư mục dự án

Khi mở **`AI-Handoff-MCP.exe`** lần đầu (hoặc chưa có dự án hoạt động), app hiển thị màn hình chào:

- Bấm **`📁 Chọn thư mục dự án`**.
- Local MCP **chỉ mở quyền đọc/ghi trong đúng thư mục bạn chọn**.
- Các file/thư mục nhạy cảm (`.env`, `.ssh`, `.aws`, `.gnupg`, dữ liệu trình duyệt...) **luôn tự động bị khóa**.
- Sau khi chọn dự án hợp lệ, Local MCP Server tự động khởi chạy tại `http://127.0.0.1:8123/mcp`.
- Muốn chuyển sang dự án khác: bấm **`📁 Đổi dự án`** trên thanh trên cùng.

---

## 2. Kết nối Local MCP (dán 1 lần, không bao giờ đổi URL)

Mở **`⚙ Cài đặt` → tab `Local MCP`** để xem và sao chép:

- **URL cố định:** `http://127.0.0.1:8123/mcp`
- **Bearer Key:** xem/ẩn, sao chép, hoặc nhấn **Đổi Bearer Key** nếu nghi ngờ lộ khóa.

> **Bảo mật xác thực:** Server chỉ chấp nhận header `Authorization: Bearer <MCP_API_KEY>`.

### Claude Desktop (`claude_desktop_config.json`) / Cursor (`.cursor/mcp.json`) / Antigravity (`mcp_config.json`)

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

### VS Code (`.vscode/mcp.json`)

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

### Kết nối qua `stdio` (tùy chọn không cần bật HTTP server)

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

---

## 3. Quy trình làm việc hàng ngày (Checkpoint + Đổi AI tự do)

### Phần 1 — Ca làm việc hiện tại
- Tự động nhận diện **Git branch** + danh sách **File vừa thay đổi** (`M`/`A`/`D`/`R`/`?` và xem **diff rút gọn**), hoặc danh sách file mới sửa gần đây đối với thư mục thường.
- Bấm **`🔄 Quét lại`** bất cứ lúc nào sau khi sửa code.
- **Lưu Checkpoint trước khi đổi AI:** chỉ cần nhắn AI đang làm:
  > **“Lưu checkpoint lại”**
  AI sẽ gọi tool MCP `save_checkpoint` để lưu tóm tắt, các quyết định, vấn đề đang mở và bước tiếp theo (hiển thị ngay trong app và đầu file `data/HANDOFF.md`).

### Phần 2 — Chọn AI tiếp theo & Giao yêu cầu cụ thể
1. Chọn tự do 1 trong 3 thẻ AI: **`Claude`**, **`ChatGPT / Codex`**, hoặc **`Gemini`** (hiển thị trạng thái `App` và `CLI`).
2. Nhập yêu cầu cụ thể vào ô **“Bạn muốn AI này làm gì?”** hoặc bấm gợi ý nhanh:
   - **`🔍 Check lỗi & Review ca trước`**
   - **`▶ Làm tiếp phần còn lại`**
   - **`✨ Tối ưu lại`**
3. Tùy chọn: **`🖼 Đính kèm ảnh`**, chọn kênh:
   - **`App → CLI`**: ưu tiên mở app Desktop + chép sẵn lời nhắn gọi Checkpoint (`Ctrl+V + Enter`); nếu chưa cài hoặc lỗi sẽ tự nhảy sang CLI.
   - **`Chạy thẳng CLI`**: chạy ngầm trực tiếp CLI trong app kèm live output & nút **Dừng**.
4. Bấm **`Chuyển sang <AI đã chọn> →`**.

---

## 4. Theo dõi bằng Audit Log

Bấm **`📜 Audit Log`** ngay trên thanh trên cùng để mở ngăn kéo riêng:

- **Tab `Audit Log`:** lọc theo tên tool hoặc trạng thái (`OK` / `Lỗi`), xem thời gian, `durationMs`, lỗi chi tiết và mở rộng tham số đầu vào.
- **Tab `Server Log`:** xem log trực tiếp của Local MCP Server kèm tự cuộn & nút sao chép.

---

## 5. Cài đặt & Bảo mật (`⚙ Cài đặt`)

- **Khởi động cùng Windows (chạy ngầm):** đăng ký `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\AIHandoffMCP` với tham số `--minimized` để chạy gọn dưới khay hệ thống.
- **Tự bật Local MCP khi mở app:** tự khởi chạy server ngay khi đã có thư mục dự án hợp lệ.
- **Tab `Local MCP`:** bật/dừng/khởi động lại server, đổi Bearer Key, sao chép JSON dán 1 lần.
- **Tab `Bảo mật & Thư mục`:** thanh **Lưu cấu hình** dính cố định ở trên cùng, quản lý `MCP_DENY_PATHS` (`.env` luôn khóa cứng), bật/tắt `MCP_ENABLE_SHELL`, chỉnh `PORT`, `MCP_COMMAND_TIMEOUT`, `MCP_MAX_OUTPUT`.
- **Tab `Pipeline CLI`:** chạy tự động nhiều bước (`claude`, `codex`, `gemini`) với các mẫu có sẵn, giới hạn bước, timeout, chế độ tự duyệt lệnh và nút **Dừng**.

---

## 6. Chạy dòng lệnh (Node CLI / Launcher)

```powershell
# Khởi động Local MCP Server từ dòng lệnh
node C:\ai-handoff-mcp\src\launcher.mjs

# Mở lại wizard cấu hình
node C:\ai-handoff-mcp\src\launcher.mjs --setup

# Chỉ xem hướng dẫn tùy chọn
node C:\ai-handoff-mcp\src\launcher.mjs --help
```

### Đăng nhập lần đầu cho Gemini CLI
Nếu chưa đăng nhập Google cho Gemini CLI, chạy 1 lần duy nhất:

```powershell
gemini
```

Sau khi đăng nhập xong trong trình duyệt, quay lại app và bấm **`🔄 Quét lại App & CLI`** trong `⚙ Cài đặt`.

---

## 7. Local Dashboard (tùy chọn)

Khi Local MCP Server đang chạy, bạn có thể mở thêm bảng Kanban tại:

```
http://127.0.0.1:8123/dashboard
```

Dashboard và `/api/dashboard` chỉ chấp nhận kết nối trực tiếp từ loopback máy bạn (`127.0.0.1` / `::1`) và tự từ chối `403` nếu có header forwarding.
