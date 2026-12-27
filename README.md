# AI Handoff MCP

**Ứng dụng Windows và Local MCP Server** giúp bàn giao công việc liền mạch giữa **Claude**, **ChatGPT / Codex** và **Gemini / Antigravity** xoay quanh **4 trụ cột**:

> **Local MCP · CLI · Checkpoint · Audit Log**

Server chỉ nghe trên máy bạn (`http://127.0.0.1:8123/mcp`). Lịch sử bàn giao và nhật ký lưu trong thư mục `data` cạnh ứng dụng.

> **Nội dung nào vẫn ra khỏi máy?** Ứng dụng này không tự gửi gì ra Internet. Nhưng app và CLI của từng AI (Claude, ChatGPT / Codex, Gemini, Antigravity, Cursor...) là dịch vụ bên ngoài. Lời nhắn bàn giao, file AI đọc qua MCP và kết quả lệnh sẽ được gửi tới nhà cung cấp của AI bạn chọn, theo chính sách của họ.

---

## Tính năng

- **Local MCP**: Địa chỉ cố định `http://127.0.0.1:8123/mcp`, xác thực bằng Bearer Key, dán cấu hình một lần. Hỗ trợ cả chế độ `stdio`.
- **Chuyển việc bằng một nút**: Chọn AI, ghi việc cần làm rồi bấm nút. App mở chat mới có sẵn lời nhắn (Claude, ChatGPT / Codex), hoặc gửi thẳng vào một chat có sẵn trong ChatGPT / Codex và Antigravity để AI ở đó làm ngay, không cần dán.
- **CLI**: Chạy `claude`, `codex` hoặc `agy` (Antigravity CLI) ngay trong ứng dụng, xem output trực tiếp và dừng bất cứ lúc nào. Mỗi lần bàn giao có một task, và trạng thái của task theo sát kết quả: xong, lỗi hoặc đã dừng.
- **Checkpoint**: AI lưu trạng thái ca làm việc (`save_checkpoint`) để AI kế tiếp nắm bối cảnh bằng một lệnh (`get_handoff_context`).
- **Audit Log**: Theo dõi mọi tool MCP mà AI đã gọi: thời gian, trạng thái, đường dẫn. Nội dung lệnh và đoạn mã chỉ được lưu khi bạn bật.
- **Mỗi dự án một phạm vi**: AI chỉ truy cập được dự án đang mở. Task, checkpoint, ghi chú và tóm tắt của dự án này không lẫn sang dự án khác.
- **Quét bối cảnh Git / file**: Nhận diện branch, file thay đổi và diff rút gọn; khi working tree sạch sẽ tự hiển thị thay đổi từ commit mới nhất (`last_commit`).
- **Thông báo Windows**: Báo một lần khi task xong hoặc lỗi (kể cả khi thu gọn xuống khay hệ thống). Bấm vào thông báo để mở đúng chi tiết task; nếu task thuộc dự án khác, app hỏi trước khi đổi dự án. Bật/tắt trong **Cài đặt → Chung**.
- **Chi tiết task, chuyển tiếp & đóng task**: Bấm vào task trong **Việc đã gửi** để xem kết quả, file đã sửa, ghi chú; **Chuyển tiếp cho AI khác** (điền sẵn, không tự gửi) hoặc **Đóng task**. Kết quả AI gửi muộn sau khi đã đóng vẫn được giữ lại mà không tự mở lại task.
- **Giao diện tối phẳng (v1.2.0)**: Màn hình rộng đặt **Tình hình dự án** ở trên (checkpoint rút gọn 3 dòng kèm nút **Xem thêm / Thu gọn**), bên dưới chia 2 cột (**Chuyển việc cho AI khác** bên trái, **Việc đã gửi** kèm bộ lọc bên phải). Cửa sổ hẹp tự dồn 1 cột và đưa khung chuyển việc lên trên cùng.
- **Đính kèm ảnh**: Báo ngay khi chọn nếu AI không đọc được ảnh, ví dụ ảnh nằm ngoài thư mục dự án.
- **Pipeline CLI nhiều bước**: Chạy chuỗi `claude`, `codex`, `agy` có giới hạn bước, timeout và nút dừng.
- **Dashboard Kanban**: Mở từ **Cài đặt → Local MCP → Mở Dashboard**.

---

## Cài đặt từ bản phát hành

1. Tải `AI-Handoff-MCP-v<phiên bản>-win-x64.zip` từ mục [Releases](https://github.com/Duc1011/ai-handoff-mcp/releases), kèm `SHA256SUMS.txt` để đối chiếu.
2. Giải nén vào một thư mục cố định, ví dụ `C:\ai-handoff-mcp`.
3. Chạy `AI-Handoff-MCP.exe` và chọn thư mục dự án. App tự tạo cấu hình và bật Local MCP Server.
4. Mở **Cài đặt → Local MCP** và bấm **Tự kết nối** ở ứng dụng bạn dùng: Claude Desktop, ChatGPT / Codex, Antigravity, Gemini CLI, Cursor hoặc VS Code. Khởi động lại ứng dụng đó là xong.

**Yêu cầu**: Windows 10/11 (x64), WebView2 Runtime (có sẵn trên Windows 11), Node.js `>= 20.12.0` trong `PATH`.

App không tự đăng ký khởi động cùng Windows. Bạn bật trong **Cài đặt** nếu muốn.

### Nâng cấp từ v1.0.0

1. Thoát hẳn app cũ (biểu tượng ở khay hệ thống → **Thoát hẳn**).
2. Khởi động lại các ứng dụng AI đang kết nối qua `stdio`. Server cũ mà chúng đang giữ có thể ghi đè lịch sử.
3. Chép bản mới đè lên thư mục cũ. Giữ nguyên file `.env` và thư mục `data`.

Ở lần mở đầu tiên, app:

- sao lưu `.env` thành `.env.backup.*`, và `hub.json` cùng `HANDOFF.md` vào `data\backups\before-v1.0.1-*`;
- bỏ quyền truy cập các dự án mở trước đây và tắt Shell. Bạn cấp lại trong **Cài đặt → Bảo mật & Thư mục** nếu cần;
- hỏi các task, ghi chú cũ thuộc dự án nào, vì v1.0.0 không lưu thông tin này. ID, nội dung, trạng thái và thời gian giữ nguyên. AI chưa thấy các bản ghi này cho tới khi bạn gán.

Muốn quay lại v1.0.0, hãy chép các bản sao lưu trên về chỗ cũ trước khi mở app cũ.

---

## Mô hình bảo mật

**Các tool đọc / ghi file** (17 tool) bị giới hạn trong dự án đang mở và các thư mục bạn cấp thêm:

- Đường dẫn được chuẩn hóa về vị trí thật trước khi kiểm tra, kể cả symlink, junction và tên ngắn của Windows (`ENV~1`). Dạng `tên-file::$DATA` bị từ chối.
- File `.env`, thư mục `data` của app và các đường dẫn trong `MCP_DENY_PATHS` luôn bị chặn, kể cả khi nằm trong dự án. `copy` bỏ qua các mục bị chặn, `move` và `delete` từ chối thư mục chứa chúng.
- Đổi dự án là mất quyền ở dự án cũ, có hiệu lực ngay với cả client đang kết nối.

**Tool chạy lệnh** (`run_command`) thì **không** bị giới hạn như vậy:

- Lệnh chạy với toàn bộ quyền của tài khoản Windows: đọc, sửa, xóa file ở bất kỳ đâu và truy cập mạng. Thư mục dự án chỉ là nơi lệnh bắt đầu.
- Tool này tắt mặc định. App hỏi xác nhận khi bạn bật và hiện nhãn “Shell đang bật” trên thanh trên cùng.
- Lệnh chỉ nhận các biến môi trường thông dụng như `PATH` và `TEMP`, nên không thấy API key đang đặt trong phiên Windows. Thêm tên biến vào `MCP_SHELL_ENV_ALLOW` nếu cần.

**Gửi thẳng vào chat** chỉ chạy khi bạn bấm nút trong app:

- Không có tool MCP nào cho AI gửi vào chat, và AI không đọc hay ghi được hộp thư của phần này qua các tool file.
- Danh sách chat xếp theo thư mục. App hỏi lại nếu bạn chọn chat của thư mục khác.
- Lời nhắn vào chat như chính bạn gõ, nên AI làm theo với quyền mà chat đó đang có.
- Với Antigravity, app cài một plugin nhỏ khi bạn bật tính năng này, và gỡ plugin khi bạn tắt. Cấu hình có sẵn của Antigravity giữ nguyên.
- Tên chat chỉ hiện trong app, không gửi đi đâu.

**Kết nối**:

- Server từ chối khởi động nếu host không phải `127.0.0.1` / `::1` / `localhost`, nếu tắt xác thực, hoặc nếu còn dùng khóa mẫu.
- MCP chỉ chấp nhận header `Authorization: Bearer <MCP_API_KEY>`, so sánh constant-time.
- Dashboard cần đăng nhập. App mở sẵn bằng vé dùng một lần, không đưa Bearer Key vào địa chỉ trang.

**Audit Log** mặc định chỉ lưu tên tool, thời gian, trạng thái, đường dẫn và ID. Log tự xoay ở mức 2 MB và giữ 3 file cũ.

---

## Dữ liệu trong thư mục `data`

| File | Nội dung |
| --- | --- |
| `hub.json` | Task, checkpoint, ghi chú và tóm tắt của mọi dự án |
| `hub.json.bak` | Bản tốt gần nhất, dùng khi `hub.json` bị hỏng |
| `HANDOFF.md` | Bản đọc nhanh, tự tạo lại sau mỗi lần lưu |
| `audit*.jsonl` | Audit Log |
| `backups\` | Bản sao trước khi nâng cấp |
| `courier\` | Lời nhắn đang chờ Antigravity nhận, xóa ngay sau khi gửi |

Desktop, server HTTP và mọi server `stdio` cùng đọc và ghi một file `hub.json`. Mỗi lần ghi có khóa liên tiến trình, đọc lại bản mới nhất rồi thay file trong một bước. Nếu file bị hỏng, app dừng ghi, báo lỗi và cho phép khôi phục.

Đổi nơi lưu bằng `MCP_DATA_DIR` trong `.env`.

---

## Build từ mã nguồn

Cần **Node.js `>= 20.12.0`**, **Rust (`stable`)** và **Windows SDK** (có `rc.exe` để nhúng biểu tượng).

```powershell
# 1. Tải phụ thuộc (máy mới cần cả hai lệnh)
npm ci
npm run setup:rust

# 2. Kiểm thử server và ứng dụng desktop
npm test
npm run test:rust

# 3. Kiểm thử desktop + MCP thật, trong thư mục tạm và với CLI giả lập
npm run build:rust
npm run test:integration

# 4. Đóng gói release\v<phiên bản>\*.zip từ thư mục sạch, rồi chạy lại bước 3 trên chính gói đó
npm run release
```

GitHub Actions chạy đủ các bước này trên Windows và lưu gói đã kiểm thử ở mục Artifacts.

---

## Cấu trúc thư mục

```text
ai-handoff-mcp/
├── desktop-rust/                # Ứng dụng Windows (Rust: tao + wry + tray-icon)
│   ├── src/main.rs              # Cửa sổ, khay hệ thống, chế độ --headless cho kiểm thử
│   ├── src/backend.rs           # Trạng thái app, vòng đời MCP server
│   ├── src/backend/             # API nội bộ của giao diện, luồng bàn giao
│   ├── src/chats.rs, courier.rs # Gửi thẳng vào chat của Codex và Antigravity
│   ├── src/hub.rs, storage.rs   # Lịch sử dùng chung với server
│   ├── src/pipeline.rs          # Chạy CLI
│   └── ui/index.html            # Giao diện (không dùng CDN)
├── src/                         # Local MCP Server (Node.js ESM, 32 tool)
│   ├── server.mjs               # HTTP / stdio
│   ├── config.mjs, runtime.mjs  # Đọc .env và theo dõi thay đổi khi đang chạy
│   ├── hub-store.mjs, storage.mjs, project-scope.mjs
│   ├── antigravity.mjs          # Đọc danh sách chat và đưa tin, chạy bên trong Antigravity
│   ├── sandbox.mjs, audit.mjs, dashboard.mjs, launcher.mjs
│   └── tools-fs.mjs, tools-hub.mjs, tools-shell.mjs
├── tests/verify.mjs             # Kiểm thử server
├── tests/integration.mjs        # Kiểm thử desktop + MCP
├── scripts/build-release.ps1    # Đóng gói và kiểm thử gói
├── HUONG-DAN.md                 # Hướng dẫn sử dụng từng bước
├── THIRD-PARTY-NOTICES.md       # Ghi công và giấy phép của bên thứ ba
└── CHANGELOG.md
```

---

## Ghi công

Phần gửi thẳng vào chat dựa trên [Ui_Nexus_Agent](https://github.com/khangvicky/Ui_Nexus_Agent) của **vuKhang (khangvicky)**, giấy phép MIT. Chi tiết những gì được dùng và đã sửa: [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md).

---

Hướng dẫn cấu hình từng ứng dụng, quy trình hằng ngày và Pipeline: **[HUONG-DAN.md](./HUONG-DAN.md)**. Giấy phép: [MIT](./LICENSE).
