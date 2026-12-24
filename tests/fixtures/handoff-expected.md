# AI Handoff Hub — HANDOFF.md

> Auto-generated snapshot / Bản chụp tự động — Updated: `2026-12-23T00:00:00.000Z`

**Summary / Tổng quan:** 2 projects | 8 tasks (4 pending · 1 in_progress · 1 done · 1 failed · 1 cancelled) | 4 notes | 3 checkpoints

# Project / Dự án: `D:\Khác`

## Latest Checkpoint / Checkpoint mới nhất

_Chưa có checkpoint. Nhắn AI "Lưu checkpoint lại" (tool `save_checkpoint`) trước khi chuyển AI._

## Recently Closed Tasks / Kết thúc gần đây (2)

#### #6 [NORMAL] CLI lỗi
- **Handoff / Luồng:** `user -> claude` | **Status:** `failed` | **Updated:** 2026-12-21T02:00:00.000Z
- **Notes / Ghi chú:**
  - `claude` (2026-12-21T02:00:00.000Z): Thoát với mã 1

#### #7 [NORMAL] Đã dừng
- **Handoff / Luồng:** `user -> codex` | **Status:** `cancelled` | **Updated:** 2026-12-21T01:30:00.000Z

# Project / Dự án: `C:\Work\App một`

## Latest Checkpoint / Checkpoint mới nhất

- **AI:** `claude` | **Time:** 2026-12-20T08:00:00.000Z | **ID:** `cp-2`
- **Summary / Tóm tắt:** Đã sửa đăng nhập
- **Decisions / Quyết định:**
  - Dùng session
  - Bỏ cookie
- **Modified files / File đã sửa:** `src/a.js`
- **Open issues / Vấn đề mở:**
  - Chưa có OTP
- **Next focus / Trọng tâm tiếp theo:** Làm OTP

## Project Brief / Tóm tắt dự án

- **Title / Tiêu đề:** App một
- **Goal / Mục tiêu:** Hoàn thiện đăng nhập
và lưu file
- **Rules / Quy tắc:**

- Không đổi API
- Viết test trước

- **Updated by / Cập nhật bởi:** `claude` (2026-12-20T03:00:00.000Z)

## Active Tasks / Công việc đang hoạt động

### Đang làm / In Progress (1)

#### #2 [HIGH] Sửa form đăng nhập
- **Handoff / Luồng:** `user -> claude` | **Status:** `in_progress` | **Updated:** 2026-12-20T04:00:00.000Z
- **Done / Đã làm:** Đã có khung
- **Next steps / Bước tiếp:** Viết phần kiểm tra
- **Open questions / Câu hỏi mở:** Có cần OTP?
- **Files:** `src/a.js`, `src/b.js`
- **Notes / Ghi chú:**
  - `claude` (2026-12-20T04:00:00.000Z): Bắt đầu làm
  - `unknown` (-): không rõ ai viết

### Chờ xử lý / Pending (2)

#### #3 [URGENT] Việc gấp
- **Handoff / Luồng:** `claude -> gemini` | **Status:** `pending` | **Updated:** 2026-12-20T05:00:00.000Z

#### #4 [NORMAL] Việc thường
- **Handoff / Luồng:** `? -> gemini` | **Status:** `pending` | **Updated:** 2026-12-20T05:01:00.000Z

## Recently Closed Tasks / Kết thúc gần đây (1)

#### #5 [LOW] Đã xong
- **Handoff / Luồng:** `claude -> chatgpt` | **Status:** `done` | **Updated:** 2026-12-19T02:00:00.000Z
- **Result / Kết quả:** Chạy đủ test _(by `chatgpt`)_

## Notes / Ghi chú (2)

### `trống`
_Author: `unknown` · Updated: 2026-12-20T07:00:00.000Z_

_Trống_

### `api`
_Author: `claude` · Updated: 2026-12-20T06:00:00.000Z_

GET /a
POST /b

# Shared with all projects / Dùng chung mọi dự án

## Active Tasks / Công việc đang hoạt động

### Đang làm / In Progress (0)

### Chờ xử lý / Pending (1)

#### #8 [NORMAL] Dùng chung
- **Handoff / Luồng:** `user -> claude` | **Status:** `pending` | **Updated:** 2026-12-22T01:00:00.000Z

## Notes / Ghi chú (1)

### `quy ước`
_Author: `user` · Updated: 2026-12-18T00:00:00.000Z_

Viết tiếng Việt

# Not assigned to a project / Chưa gán dự án

## Latest Checkpoint / Checkpoint mới nhất

- **AI:** `unknown` | **Time:** 2026-12-03T00:00:00.000Z | **ID:** `cp-3`
- **Summary / Tóm tắt:** Không rõ dự án

## Project Brief / Tóm tắt dự án

- **Title / Tiêu đề:** Bản tóm tắt cũ
- **Updated by / Cập nhật bởi:** `chatgpt` (2026-12-01T08:00:00.000Z)

## Active Tasks / Công việc đang hoạt động

### Đang làm / In Progress (0)

### Chờ xử lý / Pending (1)

#### #1 [NORMAL] Task cũ chưa rõ dự án
- **Handoff / Luồng:** `chatgpt -> claude` | **Status:** `pending` | **Updated:** 2026-12-01T08:00:00.000Z

## Notes / Ghi chú (1)

### `ghi chú cũ`
_Author: `gemini` · Updated: 2026-12-02T00:00:00.000Z_

từ v1.0.0

# Workload by AI / Phân bổ theo AI

| AI | Pending | In Progress | Done | Failed | Cancelled | Sent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `chatgpt` | 0 | 0 | 1 | 0 | 0 | 1 |
| `claude` | 2 | 1 | 0 | 1 | 0 | 2 |
| `codex` | 0 | 0 | 0 | 0 | 1 | 0 |
| `gemini` | 2 | 0 | 0 | 0 | 0 | 0 |
| `user` | 0 | 0 | 0 | 0 | 0 | 4 |
