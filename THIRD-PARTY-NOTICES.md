# Ghi công và giấy phép của bên thứ ba

AI Handoff MCP dùng giấy phép MIT ([LICENSE](./LICENSE)). Phần dưới đây dựa trên công trình của người khác và giữ nguyên bản quyền của họ.

## Ui_Nexus_Agent

- **Tác giả:** vuKhang ([khangvicky](https://github.com/khangvicky))
- **Nguồn:** https://github.com/khangvicky/Ui_Nexus_Agent, commit [`d3a1178`](https://github.com/khangvicky/Ui_Nexus_Agent/tree/d3a1178c5c5cc012be232653572d1d9b6c4ceff8)
- **Dùng cho:** gửi lời nhắn thẳng vào đoạn chat của Codex và Antigravity

| File trong dự án này | Quan hệ với bản gốc |
| --- | --- |
| `src/antigravity.mjs` | Sửa lại từ `scripts/nexus-core.mjs`: đọc tên chat Antigravity, tiến trình đưa tin chạy bên trong Antigravity, gọi `agentapi send-message` |
| `desktop-rust/src/chats.rs` | Viết mới bằng Rust theo cách làm của bản gốc: `codex queue`, và `codex.exe` của app đang chạy khi máy không có CLI |
| `desktop-rust/src/courier.rs` | Viết mới bằng Rust theo ý tưởng đưa tin từ bên trong Antigravity |

**Khác bản gốc:** chỉ người dùng gửi được, bằng nút bấm trong app; AI không tự nhắn cho nhau. Chat được xếp theo dự án. Lời nhắn không ai nhận thì được rút lại. Phần Antigravity được cài thành plugin riêng, không sửa cấu hình của Antigravity.

**Đối chiếu thêm, không chép mã:** cách gọi `agentapi` trên Windows trong [agy-chat-control](https://github.com/SimonShengS/agy-chat-control) của SimonShengS, và ghi chép về file dữ liệu của Antigravity trong [DoubleAgent](https://github.com/seanthegeek/doubleagent) của seanthegeek.

Giấy phép của Ui_Nexus_Agent, nguyên văn:

```text
MIT License

Copyright (c) 2026 vuKhang (khangvicky)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
