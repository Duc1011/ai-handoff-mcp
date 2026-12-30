# Hướng dẫn sử dụng AI Handoff MCP

[English](./GUIDE.en.md) | **Tiếng Việt**

Server và lịch sử bàn giao nằm trên máy bạn (`127.0.0.1`). App và CLI của từng AI là dịch vụ bên ngoài: lời nhắn bàn giao và nội dung AI đọc sẽ được gửi tới nhà cung cấp của AI đó.

Ứng dụng xoay quanh **4 trụ cột**:

1. **Local MCP** — Địa chỉ cố định `http://127.0.0.1:8123/mcp`, xác thực bằng Bearer Key (dán 1 lần dùng mãi).
2. **CLI** — Chạy `claude`, `codex`, `agy` (Antigravity CLI) ngay trong ứng dụng, xem output trực tiếp & nút **Dừng**.
3. **Checkpoint** — AI lưu trạng thái ca làm việc (`save_checkpoint`) để AI tiếp theo nắm bối cảnh bằng 1 lệnh (`get_handoff_context`).
4. **Audit Log** — Theo dõi mọi tool MCP mà AI đã gọi (thời gian, trạng thái, `durationMs`, đường dẫn).

---

## 1. Chọn thư mục dự án (bắt buộc)

Khi mở **`AI-Handoff-MCP.exe`** lần đầu, app hiển thị màn hình chào:

- Bấm **`📁 Chọn thư mục dự án`**.
- Các tool đọc / ghi file của Local MCP **chỉ truy cập được thư mục bạn chọn**.
- File `.env`, dữ liệu của app và các thư mục nhạy cảm (`.ssh`, `.aws`, `.gnupg`, dữ liệu trình duyệt...) **luôn bị khóa**.
- Sau khi chọn, app tự bật Local MCP Server. Thanh trên cùng hiện **MCP sẵn sàng** khi AI kết nối được. Nếu server không bật được, dự án vẫn được chọn và bạn bấm **`🔄 Thử lại`** sau khi xử lý lỗi.

**Đổi dự án:** bấm **`📁 Đổi dự án`** rồi chọn trong danh sách gần đây hoặc chọn thư mục khác. AI mất quyền ở dự án cũ ngay lập tức. Danh sách gần đây chỉ để mở lại nhanh, không cấp quyền gì.

**Cấp thêm thư mục** (ví dụ một thư viện dùng chung): **`⚙ Cài đặt` → `Bảo mật & Thư mục` → `+ Cấp thêm thư mục`**. Thanh trên cùng hiện số thư mục đang cấp thêm. Các quyền này tự bỏ khi bạn đổi dự án.

**Lịch sử theo dự án:** task, checkpoint, ghi chú và tóm tắt được tách riêng cho từng dự án. AI chỉ đưa một ghi chú ra dùng chung cho mọi dự án khi bạn yêu cầu.

---

## 2. Kết nối Local MCP (mỗi ứng dụng làm 1 lần)

Mở **`⚙ Cài đặt` → tab `Local MCP` → Kết nối ứng dụng AI**, bấm **`Tự kết nối`** ở ứng dụng bạn dùng, rồi khởi động lại ứng dụng đó. Không cần quyền admin.

App chỉ thêm mục `ai-handoff`, giữ nguyên phần còn lại và để bản cũ ngay cạnh file cấu hình (`….backup.<thời gian>`).

| Trạng thái | Ý nghĩa |
| --- | --- |
| Đã kết nối | Cấu hình đúng với khóa, cổng và thư mục app hiện tại |
| Kết nối lại | Bạn đã đổi Bearer Key, đổi cổng hoặc dời thư mục app. Bấm để cập nhật |
| Cần dán tay | File cấu hình đang lỗi hoặc có cấu trúc lạ, nên app không tự sửa |
| Không thấy trên máy | Hãy cài và mở ứng dụng đó một lần, rồi mở lại `⚙ Cài đặt` |

Riêng Claude Desktop cần thoát hẳn, kể cả ở khay hệ thống, trước khi bấm.

### Dán tay

Tab `Local MCP` cũng có sẵn để sao chép:

- **URL cố định:** `http://127.0.0.1:8123/mcp`
- **Bearer Key:** xem/ẩn, sao chép, hoặc nhấn **Đổi Bearer Key** nếu nghi ngờ lộ khóa.

> **Bảo mật xác thực:** Server chỉ chấp nhận header `Authorization: Bearer <MCP_API_KEY>` và chỉ nghe trên máy bạn. Cấu hình host khác hoặc tắt xác thực sẽ bị từ chối.

Mỗi ứng dụng dùng một định dạng riêng, nên hãy chép đúng đoạn của ứng dụng đó. Nếu file đã có nội dung, giữ lại phần đó và chỉ thêm mục `ai-handoff`.

### Claude Desktop

Trong Claude Desktop, mở **Settings → Developer → Edit Config**, dán vào `claude_desktop_config.json`, rồi thoát hẳn Claude Desktop và mở lại. File này chỉ nhận server chạy bằng lệnh (`stdio`), không nhận URL.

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

### ChatGPT desktop, Codex CLI (`.codex\config.toml` trong thư mục người dùng)

```toml
[mcp_servers.ai-handoff]
url = "http://127.0.0.1:8123/mcp"
http_headers = { Authorization = "Bearer <MCP_API_KEY>" }
```

### Antigravity (`.gemini\config\mcp_config.json` trong thư mục người dùng)

Antigravity, Antigravity IDE và Antigravity CLI dùng chung file này. Dán xong thì khởi động lại Antigravity.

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

### Gemini CLI (`.gemini\settings.json` trong thư mục người dùng)

Google đã ngừng Gemini CLI cho tài khoản cá nhân từ 18/6/2026. Nếu bạn dùng tài khoản cá nhân, hãy dùng Antigravity.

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

### Cursor (`.cursor\mcp.json` trong thư mục người dùng)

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

Đừng dán vào file `.vscode\mcp.json` của dự án: khóa của bạn sẽ nằm trong Git.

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

### Khi nào dùng `stdio`

Ứng dụng nào chạy được server bằng lệnh đều dùng được đoạn của Claude Desktop ở trên, kể cả khi app AI Handoff không mở. Server `stdio` dùng chung lịch sử với app và theo đúng dự án đang mở trong app, không cần khởi động lại khi bạn đổi dự án hoặc đổi quyền.

---

## 3. Quy trình làm việc hàng ngày (Checkpoint + Đổi AI tự do)

Trên cửa sổ rộng (`> 1024px`), **Tình hình dự án** nằm ở trên cùng, bên dưới chia 2 cột: **Chuyển việc cho AI khác** bên trái và **Việc đã gửi** bên phải. Khi thu hẹp cửa sổ (`<= 1024px`), giao diện tự dồn thành 1 cột và đưa **Chuyển việc cho AI khác** lên trên cùng.

### Phần 1 — Tình hình dự án
- Tự động nhận diện **Git branch** + danh sách **File vừa thay đổi** (`M`/`A`/`D`/`R`/`?` và xem **diff rút gọn**), hoặc danh sách file mới sửa gần đây đối với thư mục thường. Khi working tree sạch, app tự hiển thị các file từ **commit mới nhất** (`last_commit`).
- **Checkpoint mới nhất** mặc định rút gọn 3 dòng cho gọn mắt; bấm **`Xem thêm` / `Thu gọn`** để xem đầy đủ tóm tắt, danh sách **Quyết định**, **Vấn đề mở** và **Bước tiếp**.
- Bấm **`Quét lại`** bất cứ lúc nào sau khi sửa code.
- **Lưu Checkpoint trước khi đổi AI:** chỉ cần nhắn AI đang làm:
  > **“Lưu checkpoint lại”**
  AI sẽ gọi tool MCP `save_checkpoint` để lưu tóm tắt, các quyết định, vấn đề đang mở và bước tiếp theo (hiển thị ngay trong app và trong file `data/HANDOFF.md`). `save_checkpoint` cũng nhận tham số tùy chọn `taskId` để kiểm tra task thuộc đúng dự án đang mở; sau khi nâng cấp, hãy kết nối lại hoặc làm mới danh sách tool MCP trong ứng dụng AI để nhận tham số này.

### Phần 2 — Chuyển việc cho AI khác

Dùng hằng ngày chỉ có 3 bước: **chọn AI → ghi việc cần làm → bấm nút**.

1. **Chọn AI:** `Claude`, `ChatGPT / Codex` hoặc `Gemini / Antigravity`. Nhãn `App` và `CLI` cho biết máy bạn đang có gì.
2. **Bạn muốn AI này làm gì?** Gõ việc cụ thể, hoặc bấm gợi ý **`🔍 Review dự án`**, **`▶ Làm tiếp phần còn lại`**, **`✨ Tối ưu lại`**. Để trống thì AI review dự án.
3. **Gửi vào đâu?** Cứ để **Chat mới** là được. Hai lựa chọn còn lại dành cho lúc cần:

| Lựa chọn | Khi nào dùng | Bấm nút xong thì sao |
| --- | --- | --- |
| **Chat mới** | Đổi sang AI khác để làm tiếp | App mở chat mới có sẵn lời nhắn, bạn bấm `Enter`. Riêng Antigravity: bạn mở chat mới, bấm `Ctrl+V` rồi `Enter` |
| **Chat có sẵn** | Muốn AI làm tiếp trong đoạn chat cũ, vì nó còn nhớ những gì đã nói | Codex và Antigravity: lời nhắn tự vào chat bạn chọn, AI làm ngay. Claude: bạn vào chat đó, bấm `Ctrl+V` rồi `Enter` |
| **Chạy ngầm (CLI)** | Không muốn mở app của AI | CLI chạy ngay trong app này, kết quả hiện bên dưới, có nút **Dừng**, tối đa 30 phút |

Dòng chữ cạnh nút luôn cho biết bấm xong thì app làm gì và bạn còn phải làm gì.

#### Nếu bạn dùng “Chat có sẵn”

- Lần đầu, app chọn sẵn chat mới nhất của dự án đang mở. Sau đó app không tự đổi lựa chọn của bạn. Danh sách có cả chat của dự án khác, và app hỏi lại trước khi gửi vào đó.
- **Antigravity** cần bật một lần: chọn thẻ **Gemini / Antigravity**, bấm **`Chat có sẵn`**, bấm **`Bật tự gửi, khỏi dán…`**, rồi mở lại Antigravity. App cài plugin **AI Handoff MCP** vào Antigravity; plugin này chỉ đưa lời nhắn mà bạn bấm gửi. Plugin chạy trong app Antigravity, không chạy trong Antigravity IDE hay `agy`. Tắt ở **`⚙ Cài đặt` → `Local MCP`**, hoặc trong mục Plugins của Antigravity.
- **Codex** cần bản 0.149 trở lên. Lời nhắn vào sau vài giây nếu chat đang mở và rảnh; nếu đang làm dở thì vào khi xong lượt đó. App tự mở chat giúp bạn.
- Nếu không gửi được, app báo lý do, rồi mở app của AI và chép sẵn lời nhắn để bạn dán. Nếu không rõ lời nhắn đã tới hay chưa, app nói vậy để bạn xem chat trước khi gửi lại.

#### Cần biết thêm

- Lời nhắn luôn nằm trong clipboard khi app mở app của AI, nên ô chat trống thì bấm `Ctrl+V`.
- Máy chưa có app của AI đó thì **Chat mới** tự chuyển sang chạy CLI.
- Thẻ **Gemini / Antigravity** mở Antigravity; nếu máy chưa cài thì mở Antigravity IDE, rồi tới app Gemini. CLI của thẻ này là `agy`, hoặc `gemini` nếu máy chưa có `agy`.
- **Đính kèm ảnh** cho phép chọn file từ dự án hoặc thư mục đã cấp quyền. App báo ngay ảnh nào AI không đọc được và không tự mở rộng quyền.
- **Dán ảnh** bằng cách sao chép ảnh hoặc chụp màn hình rồi nhấn **Ctrl+V** trong ô nhập việc. Bạn cũng có thể bấm **Dán ảnh**. Nếu Windows không cho đọc clipboard, dùng Ctrl+V. Hỗ trợ PNG, JPEG, GIF và WebP tối đa 10 MB mỗi ảnh. Bấm **×** để gỡ ảnh khỏi bản nháp.
- Khi bấm gửi, app lưu bản sao ảnh dán vào `.ai-handoff-images/` trong dự án và gửi đường dẫn để AI đọc. Thư mục có `.gitignore` riêng. Ảnh đã lưu vẫn còn trên máy sau khi gỡ khỏi danh sách. Bạn có thể xóa file khi không cần dùng lại. Đổi dự án sẽ gỡ ảnh dán khỏi bản nháp.

Mỗi lần chuyển tạo **một task**. Danh sách và bộ lọc (`Tất cả`, `Chưa có phản hồi`, `Xong`, `Lỗi`, `Đã đóng`) nằm ở cột **Việc đã gửi**:

| Trạng thái | Ý nghĩa |
| --- | --- |
| Chưa có phản hồi | Đã mở app của AI hoặc đã gửi vào chat, AI chưa gọi `complete_task` hoặc chưa bắt đầu |
| Đang làm | CLI đang chạy, hoặc AI đã nhận task |
| Xong | CLI kết thúc tốt, hoặc AI gọi `complete_task` |
| Lỗi | CLI lỗi, quá thời gian, hoặc không mở được App lẫn CLI |
| Đã đóng | Bạn đã bấm **Đóng task**, hoặc dừng CLI đang chạy. Không tính là hoàn thành; nếu AI gửi kết quả muộn sau đó, kết quả vẫn được giữ lại và ghi chú thêm |

Bấm vào bất kỳ task nào để mở ngăn kéo **Chi tiết task**:

- Xem AI giao / AI làm, trạng thái, thời gian, nội dung yêu cầu, tóm tắt kết quả, file đã sửa và ghi chú.
- **`Chuyển tiếp cho AI khác`**: điền sẵn `Tiếp từ task #<id>:` kèm tóm tắt vào ô nhập mà **không tự gửi**, để bạn chỉnh lại rồi gửi tiếp.
- **`Đóng task`**: hỏi xác nhận trước khi đóng. Khi task xong hoặc lỗi (không phải đã đóng), app có thể gửi thông báo Windows; bấm vào thông báo để mở thẳng chi tiết task (nếu thuộc dự án khác, app sẽ hỏi trước khi đổi dự án).

---

## 4. Theo dõi bằng Audit Log

Bấm **`📜 Audit Log`** ngay trên thanh trên cùng để mở ngăn kéo riêng:

- **Tab `Audit Log`:** lọc theo tên tool hoặc trạng thái (`OK` / `Lỗi`), xem thời gian, `durationMs`, lỗi và tham số. Mặc định, nội dung lệnh, đoạn mã và tóm tắt được thay bằng số ký tự. Muốn lưu đầy đủ, bật **Lưu nội dung chi tiết** trong `⚙ Cài đặt` → `Bảo mật & Thư mục`.
- **Tab `Server Log`:** xem log trực tiếp của Local MCP Server kèm tự cuộn & nút sao chép.
- **Xóa lịch sử:** chọn chỉ xóa dự án đang mở, hoặc xóa tất cả dự án kèm log và các bản sao lưu tự động.

---

## 5. Cài đặt & Bảo mật (`Cài đặt`)

- **Tab `Chung`:**
  - **Ngôn ngữ (`MCP_LANG`, `vi` / `en`, mặc định `vi`):** chọn `Tiếng Việt` hoặc `English` cho toàn bộ giao diện, thông báo Windows, khay hệ thống và lời nhắn bàn giao.
  - **Thông báo Windows khi task xong hoặc lỗi** (`MCP_NOTIFICATIONS`, mặc định bật): hiện cả khi thu gọn xuống khay hệ thống; mỗi task chỉ báo một lần và không báo lại task cũ khi mở lại app.
  - **Khởi động cùng Windows (chạy ngầm):** tắt cho tới khi bạn bật. Khi bật, app đăng ký `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\AIHandoffMCP` với tham số `--minimized`. Nếu bạn dời thư mục app, hãy bật lại ở chỗ mới.
  - **Tự bật Local MCP khi mở app:** tự khởi chạy server ngay khi đã có thư mục dự án hợp lệ.
  - Nút nhanh **Quét lại App & CLI** và **Tạo lối tắt Desktop**.
- **Tab `Local MCP`:** bật/dừng/khởi động lại server, mở Dashboard, đổi Bearer Key, sao chép cấu hình cho từng ứng dụng AI.
- **Tab `Bảo mật & Thư mục`:**
  - Thư mục cấp thêm quyền, quyền Shell và mức chi tiết của Audit Log có hiệu lực ngay.
  - Đường dẫn bị khóa, `PORT`, `MCP_COMMAND_TIMEOUT` và `MCP_MAX_OUTPUT` có hiệu lực sau khi bấm **Lưu cấu hình**. Riêng cổng mới cần khởi động lại Local MCP.
- **Tab `Pipeline CLI`:** chạy tự động nhiều bước (`claude`, `codex`, `agy`) với các mẫu có sẵn, giới hạn bước, timeout và nút **Dừng**. Bật **Tự duyệt lệnh CLI** thì CLI chạy lệnh và sửa file mà không hỏi, nên chỉ bật khi bạn tin nội dung đang xử lý.

> **Trước khi bật Shell (`MCP_ENABLE_SHELL`):** lệnh do AI chạy có toàn bộ quyền của tài khoản Windows của bạn. Giới hạn thư mục dự án và danh sách đường dẫn bị khóa chỉ áp dụng cho các tool đọc / ghi file, không áp dụng cho lệnh Shell. Chỉ bật khi bạn tin tưởng nội dung AI đang xử lý, và tắt lại khi không cần. Nếu một lệnh cần thêm biến môi trường, ghi tên biến vào `MCP_SHELL_ENV_ALLOW` trong `.env`.

---

## 6. Chạy dòng lệnh (Node CLI / Launcher)

```powershell
# Khởi động Local MCP Server từ dòng lệnh
node C:\ai-handoff-mcp\src\launcher.mjs

# Mở lại wizard cấu hình
node C:\ai-handoff-mcp\src\launcher.mjs --setup

# Thiết lập không cần hỏi, cho một dự án cụ thể
node C:\ai-handoff-mcp\src\launcher.mjs --setup-only --yes --project "D:\du-an-cua-toi"

# Chỉ xem hướng dẫn tùy chọn
node C:\ai-handoff-mcp\src\launcher.mjs --help
```

### Cài và đăng nhập Antigravity CLI (`agy`)
Chỉ cần nếu bạn muốn dùng kênh CLI của thẻ **Gemini / Antigravity**. Mở PowerShell và chạy lệnh cài của Google:

```powershell
irm https://antigravity.google/cli/install.ps1 | iex
```

Mở một cửa sổ PowerShell mới, đăng nhập Google 1 lần duy nhất:

```powershell
agy login
```

Quay lại app và bấm **`🔄 Quét lại App & CLI`** trong `⚙ Cài đặt`.

Khi chạy từ app này, `agy` theo quyền bạn đặt trong chính `agy`. Với tài khoản cá nhân trên Windows 11 24H2 trở lên, mặc định của Google là chế độ Auto: tự sửa file trong dự án và chạy lệnh an toàn, chặn thao tác rủi ro. Nếu `agy` dừng vì cần bạn duyệt, app ghi rõ thao tác nào và lệnh để mở lại đúng phiên đó.

---

## 7. Local Dashboard (tùy chọn)

Khi Local MCP Server đang chạy, bấm **`⚙ Cài đặt` → `Local MCP` → `Mở Dashboard`** để xem bảng Kanban của từng dự án. App đăng nhập giúp bạn bằng vé dùng một lần.

Bạn cũng có thể mở `http://127.0.0.1:8123/dashboard` rồi nhập Bearer Key. Phiên đăng nhập chỉ tồn tại trong tab đó. Dashboard từ chối mọi kết nối không đến trực tiếp từ máy bạn.

---

## 8. Xử lý sự cố

| Tình huống | Cách xử lý |
| --- | --- |
| **“Cổng 8123 đang bận”** | Thông báo ghi tên và PID của chương trình đang dùng cổng. App chỉ tự tắt server cũ của chính bản cài này. Với chương trình khác (kể cả server của v1.0.0 còn sót), bạn tự tắt trong Task Manager hoặc đổi cổng, rồi bấm **Thử lại**. |
| **“Không đọc được lịch sử bàn giao”** | File `data\hub.json` bị mất hoặc hỏng. App đã dừng ghi để không làm mất dữ liệu. Bấm **Khôi phục bản tốt gần nhất**. File hỏng được giữ lại với tên `hub.damaged-….json`. |
| **“WebView2 không mở được giao diện”** | Mở lại app. Nếu vẫn vậy, cài lại [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) rồi mở lại app. |
| **AI báo `PROJECT_NOT_OPEN`** | AI đang hỏi về một dự án khác. Mở dự án đó trong app trước. |
| **AI báo `TASK_UNASSIGNED`** | Task có từ v1.0.0 và chưa rõ thuộc dự án nào. Bấm **Xem và gán** trong app. |
| **AI báo “Shell commands are disabled”** | Quyền Shell đang tắt. Xem lưu ý ở mục 5 trước khi bật. |
| **Claude Desktop không thấy công cụ của `ai-handoff`** | Mẫu cấu hình bằng URL của v1.0.0 bị Claude Desktop bỏ qua. Dán lại đoạn ở mục 2, thoát hẳn Claude Desktop rồi mở lại. |
| **App cứ hiện “Chờ Antigravity”** | Mở lại Antigravity một lần sau khi bật. Trong Antigravity, mở mục Plugins và kiểm tra **AI Handoff MCP** đang bật. |
| **Codex không nhận lời nhắn đã gửi** | Mở đúng chat đó trong Codex và đợi khoảng 10 giây. Lời nhắn nằm trong hàng đợi của chat cho tới khi chat được mở. |
| **Không thấy chat cần chọn** | Bấm `🔄` cạnh danh sách chat. Chat đã lưu trữ và chat chưa có tin nào không hiện. |
| **App hoặc CLI vừa cài chưa hiện** | Bấm **`🔄 Quét lại App & CLI`** trong `⚙ Cài đặt`. |

### Gỡ app

1. Trong **`⚙ Cài đặt`**, tắt **Khởi động cùng Windows**. Ở tab **`Local MCP`**, tắt **Gửi thẳng vào chat Antigravity** để app gỡ plugin của nó.
2. Thoát hẳn app (biểu tượng ở khay hệ thống → **Thoát hẳn**), rồi xóa thư mục app. Thư mục `data` trong đó chứa toàn bộ lịch sử bàn giao.
3. Trong cấu hình của từng ứng dụng AI đã kết nối (mục 2), xóa mục `ai-handoff`.
4. (Tùy chọn) Xóa khóa registry dùng cho thông báo Windows bằng PowerShell: `reg delete "HKCU\Software\Classes\AppUserModelId\Duc1011.AIHandoffMCP" /f`.

Nâng cấp từ v1.0.0: xem [README.vi.md](./README.vi.md#nâng-cấp-từ-v100). Phần gửi thẳng vào chat dựa trên [Ui_Nexus_Agent](https://github.com/khangvicky/Ui_Nexus_Agent) của vuKhang (khangvicky), xem [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md).
