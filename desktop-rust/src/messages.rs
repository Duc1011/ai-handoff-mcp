//! English wording of the messages that the app writes in Vietnamese.
//!
//! The code reports problems in one language, Vietnamese, wherever they happen. `localize` puts them into
//! English when they leave for the window, so that no message has to carry the language along. A message that is
//! not listed, such as an answer from Windows or from a CLI, passes unchanged.

/// (Vietnamese as written in the code, English). Each `{}` takes over the text found there, `{0}` the first one.
const ENGLISH: &[(&str, &str)] = &[
    // Project, settings and access
    ("Không tìm thấy thư mục dự án {}. Hãy chọn lại dự án.", "Project folder {0} not found. Choose the project again."),
    ("Hãy chọn thư mục dự án trước.", "Choose a project folder first."),
    ("Vui lòng chọn đường dẫn thư mục dự án.", "Choose a project folder path."),
    ("Thư mục dự án không tồn tại hoặc không hợp lệ.", "The project folder does not exist or is not valid."),
    (
        "Không thể chọn thư mục nhạy cảm nằm trong danh sách bảo mật (MCP_DENY_PATHS).",
        "This sensitive folder is on the blocked list (MCP_DENY_PATHS) and cannot be chosen.",
    ),
    ("Cổng (port) phải là số nguyên từ 1 đến 65535.", "The port must be a whole number from 1 to 65535."),
    ("commandTimeout phải >= 1000 ms.", "commandTimeout must be >= 1000 ms."),
    ("maxOutput phải >= 1024 bytes.", "maxOutput must be >= 1024 bytes."),
    (
        "Thư mục {} vừa được cấp quyền vừa bị chặn. Hãy bỏ một trong hai.",
        "Folder {0} is both allowed and blocked. Remove one of the two.",
    ),
    ("Thư mục cấp thêm không tồn tại: {}", "The extra folder does not exist: {0}"),
    ("Không thể đọc {}: {}", "Could not read {0}: {1}"),
    ("Không thể ghi {}: {}", "Could not write {0}: {1}"),
    ("Không thể sao lưu .env cũ: {}", "Could not back up the old .env: {0}"),
    ("Không thể gọi reg.exe: {}", "Could not run reg.exe: {0}"),
    ("Không thể bật khởi động cùng Windows: {}", "Could not turn on starting with Windows: {0}"),
    ("Không thể tắt khởi động cùng Windows: {}", "Could not turn off starting with Windows: {0}"),
    ("Không thể chạy PowerShell: {}", "Could not run PowerShell: {0}"),
    ("Không thể tạo lối tắt Desktop.", "Could not create the desktop shortcut."),
    ("Chức năng này không dùng được khi app chạy với --headless.", "This does not work while the app runs with --headless."),
    ("{} phải là một danh sách.", "{0} must be a list."),
    ("{} phải là số nguyên dương.", "{0} must be a positive whole number."),
    ("Thiếu trường enabled (true/false).", "Missing field enabled (true/false)."),
    ("Thiếu trường projectDir.", "Missing field projectDir."),
    // Local MCP server
    ("App đang thoát.", "The app is quitting."),
    ("Local MCP đã được dừng trong lúc khởi động.", "Local MCP was stopped while it was starting."),
    ("Không tìm thấy file server: {}", "Server file not found: {0}"),
    (
        "Không chạy được Node.js. Hãy kiểm tra Node.js đã được cài đặt. ({})",
        "Could not run Node.js. Check that Node.js is installed. ({0})",
    ),
    (
        "Cổng {} đang bận: {}. Hãy tắt chương trình đó hoặc đổi cổng trong Cài đặt, rồi bấm Thử lại.",
        "Port {0} is busy: {1}. Close that program or change the port in Settings, then click Retry.",
    ),
    ("server cũ (PID {}) chưa tắt được", "the old server (PID {0}) could not be stopped"),
    (
        "{} đang dùng cổng này, thuộc một cửa sổ AI Handoff MCP khác vẫn đang mở",
        "{0} is using this port and belongs to another AI Handoff MCP window that is still open",
    ),
    ("{} đang dùng cổng này", "{0} is using this port"),
    ("một chương trình (PID {})", "a program (PID {0})"),
    ("một chương trình khác", "another program"),
    ("Local MCP Server không khởi động được: {}", "Local MCP Server could not start: {0}"),
    ("xem Server Log để biết chi tiết", "see the Server Log for details"),
    (
        "Server không phản hồi tại http://127.0.0.1:{}/health sau {} giây.",
        "The server did not answer at http://127.0.0.1:{0}/health within {1} seconds.",
    ),
    ("Local MCP Server đã dừng đột ngột (mã {}).", "Local MCP Server stopped unexpectedly (code {0})."),
    ("Hãy bật Local MCP trước khi mở Dashboard.", "Start Local MCP before opening the Dashboard."),
    ("Không mở được Dashboard: {}", "Could not open the Dashboard: {0}"),
    ("server không trả về vé đăng nhập", "the server returned no sign-in ticket"),
    // Tasks and history
    (
        "Dự án đang mở đã đổi sang {}, nên app chưa đóng task. Hãy xem lại rồi thử lần nữa.",
        "The open project changed to {0}, so the task was not closed. Check it and try again.",
    ),
    (
        "Dự án đang mở đã đổi sang {}, nên app chưa làm gì. Hãy xem lại rồi thử lần nữa.",
        "The open project changed to {0}, so nothing was done. Check it and try again.",
    ),
    ("Không tìm thấy task #{}. Có thể lịch sử vừa được xóa.", "Task #{0} not found. The history may have just been cleared."),
    ("Không tìm thấy task #{}.", "Task #{0} not found."),
    ("Task #{} không thuộc dự án đang mở.", "Task #{0} does not belong to the open project."),
    (
        "Task #{} đang chạy CLI. Xác nhận dừng luôn CLI để đóng task.",
        "Task #{0} is running a CLI. Confirm stopping the CLI to close the task.",
    ),
    ("Hãy chọn ít nhất một bản ghi.", "Choose at least one record."),
    ("scope không hợp lệ: {}", "Invalid scope: {0}"),
    ("Hãy chọn dự án trước khi lưu tóm tắt dự án.", "Choose a project before saving the project brief."),
    ("Task cần có tiêu đề.", "The task needs a title."),
    ("Task cần có AI nhận (toAi).", "The task needs a receiving AI (toAi)."),
    ("Ghi chú cần có tên (key).", "The note needs a name (key)."),
    ("Hãy chọn dự án để gán.", "Choose the project to assign to."),
    (
        "Dự án này đã có tóm tắt riêng. Hãy bỏ chọn tóm tắt cũ rồi gán lại.",
        "This project already has its own brief. Deselect the old brief and assign again.",
    ),
    ("Hãy chọn dự án trước khi xóa lịch sử.", "Choose a project before clearing the history."),
    ("Đã xóa lịch sử, nhưng chưa xóa được: {}.", "The history was cleared, but these could not be deleted: {0}."),
    ("Không có bản sao lưu hub.json.bak để khôi phục.", "There is no hub.json.bak backup to restore."),
    ("Bản sao lưu hub.json.bak cũng bị hỏng.", "The hub.json.bak backup is damaged too."),
    ("Không thể đọc hub.json.bak: {}", "Could not read hub.json.bak: {0}"),
    ("Không thể giữ lại file hỏng: {}", "Could not keep the damaged file: {0}"),
    (
        "Không thể sao lưu dữ liệu cũ, nên chưa nâng cấp: {}",
        "Could not back up the old data, so it was not upgraded: {0}",
    ),
    ("Không thể tạo thư mục data: {}", "Could not create the data folder: {0}"),
    (
        "Dữ liệu đang được một tiến trình khác sử dụng. Chưa có gì thay đổi, hãy thử lại.",
        "Another process is using the data. Nothing has changed; try again.",
    ),
    ("Không thể khóa dữ liệu ({}): {}", "Could not lock the data ({0}): {1}"),
    // Connecting AI apps
    (
        "Claude Desktop đang chạy và có thể ghi đè cấu hình. Hãy thoát hẳn nó, kể cả ở khay hệ thống, rồi bấm lại.",
        "Claude Desktop is running and could overwrite the settings. Quit it fully, also in the system tray, then click again.",
    ),
    ("Không rõ ứng dụng cần kết nối.", "Unknown app to connect."),
    (
        "Không thấy {} trên máy. Hãy cài và mở ứng dụng đó một lần, rồi thử lại.",
        "{0} was not found on this computer. Install it, open it once, then try again.",
    ),
    ("Không đọc được {}: {}", "Could not read {0}: {1}"),
    (
        "{} có cấu trúc lạ nên app không tự sửa. File được giữ nguyên, hãy dán cấu hình bằng tay.",
        "{0} has an unusual structure, so the app did not edit it. The file is unchanged; paste the settings by hand.",
    ),
    (
        "Chưa sửa gì vì không sao lưu được {}: {}",
        "Nothing was changed because {0} could not be backed up: {1}",
    ),
    // Handing off, chats and apps
    ("targetAi phải là claude, chatgpt hoặc gemini.", "targetAi must be claude, chatgpt or gemini."),
    ("Chat được chọn không hợp lệ. Hãy tải lại danh sách chat.", "The chosen chat is not valid. Reload the chat list."),
    ("Chưa chuyển vì không lưu được task: {}", "Not handed off because the task could not be saved: {0}"),
    ("không dùng clipboard khi chạy với --headless", "the clipboard is not used with --headless"),
    ("không chạy được Codex ({})", "Codex could not run ({0})"),
    ("Không chạy được Codex: {}", "Codex could not run: {0}"),
    ("Codex không trả lời.", "Codex did not answer."),
    ("Codex không trả lời", "Codex did not answer"),
    (
        "Codex trên máy quá cũ nên chưa nhận tin kiểu này, cần từ bản 0.149",
        "this Codex is too old to receive messages this way; version 0.149 or later is needed",
    ),
    (
        "chat này đã được lưu trữ, hãy bỏ lưu trữ trong Codex trước",
        "this chat is archived; unarchive it in Codex first",
    ),
    ("không còn thấy chat này trong Codex", "this chat is no longer in Codex"),
    ("Codex báo: {}", "Codex says: {0}"),
    ("không rõ lý do", "unknown reason"),
    ("Codex đã đóng.", "Codex has closed."),
    ("Codex đã dừng: {}", "Codex has stopped: {0}"),
    (
        "Không thấy Antigravity trên máy. Hãy cài và mở nó một lần, rồi thử lại.",
        "Antigravity was not found on this computer. Install it, open it once, then try again.",
    ),
    ("Không xóa được {}: {}", "Could not delete {0}: {1}"),
    ("Không chạy được Node.js để đọc danh sách chat.", "Could not run Node.js to read the chat list."),
    ("Không đọc được danh sách chat: {}", "Could not read the chat list: {0}"),
    (
        "Antigravity chưa mở, hoặc cần mở lại một lần sau khi bật",
        "Antigravity is not open, or needs one restart after this was turned on",
    ),
    ("chưa bật gửi thẳng vào chat Antigravity", "sending straight into Antigravity chats is not turned on"),
    ("Không tìm thấy agentapi của Antigravity", "agentapi of Antigravity was not found"),
    ("Lời nhắn không hợp lệ", "the message is not valid"),
    ("Lời nhắn đã quá hạn nên không gửi nữa", "the message is too old, so it was not sent"),
    ("agentapi kết thúc với mã {}", "agentapi ended with code {0}"),
    ("Phản hồi agentapi mâu thuẫn", "agentapi gave contradictory answers"),
    ("agentapi chỉ báo: {}", "agentapi only said: {0}"),
    ("Antigravity không xác nhận", "Antigravity did not confirm"),
    ("Antigravity không nhận lời nhắn", "Antigravity did not take the message"),
    ("Antigravity không trả lời", "Antigravity did not answer"),
    ("Antigravity đóng giữa chừng", "Antigravity closed midway"),
    ("Chưa cài Claude App", "Claude App not installed"),
    ("Chưa cài ChatGPT App", "ChatGPT App not installed"),
    ("Chưa cài Antigravity hoặc Gemini App", "Antigravity or Gemini App not installed"),
    ("Chưa cài Claude CLI", "Claude CLI not installed"),
    ("Chưa cài Codex CLI", "Codex CLI not installed"),
    ("Chưa cài Antigravity CLI", "Antigravity CLI not installed"),
    ("Không thể khởi chạy PowerShell clipboard: {}", "Could not start the PowerShell clipboard: {0}"),
    ("Set-Clipboard quá thời gian chờ.", "Set-Clipboard timed out."),
    ("Lỗi chờ PowerShell clipboard: {}", "Waiting for the PowerShell clipboard failed: {0}"),
    ("Không thể ghi dữ liệu clipboard: {}", "Could not write to the clipboard: {0}"),
    ("Set-Clipboard thất bại: {}", "Set-Clipboard failed: {0}"),
    ("Đường dẫn ứng dụng trống.", "The app path is empty."),
    ("Không thể mở App ({}): {}", "Could not open the app ({0}): {1}"),
    ("Không thể khởi chạy {}: {}", "Could not start {0}: {1}"),
    ("Windows không mở được liên kết (mã {})", "Windows could not open the link (code {0})"),
    ("Windows không mở được liên kết", "Windows could not open the link"),
    ("chỉ mở được liên kết trên Windows", "links can be opened only on Windows"),
    // Pipeline and CLI runs
    ("Dữ liệu pipeline không hợp lệ: {}", "Invalid pipeline data: {0}"),
    ("CLI đang chạy. Hãy dừng trước khi xóa.", "A CLI is running. Stop it before clearing."),
    ("Đã dừng khẩn cấp theo yêu cầu người dùng.", "Stopped at the user's request."),
    ("Vui lòng nhập mục tiêu tổng thể (goal).", "Enter the overall goal."),
    ("Cần ít nhất 1 bước hợp lệ trong pipeline.", "The pipeline needs at least 1 valid step."),
    (
        "CLI không được hỗ trợ: '{}'. Chỉ hỗ trợ claude, codex, gemini.",
        "Unsupported CLI: '{0}'. Only claude, codex and gemini are supported.",
    ),
    (
        "Không tìm thấy {} ({}) trên máy. Cài xong, bấm Quét lại App & CLI trong Cài đặt.",
        "{0} ({1}) was not found on this computer. After installing it, click Rescan Apps & CLI in Settings.",
    ),
    (
        "Một pipeline khác đang chạy. Vui lòng đợi hoặc bấm Dừng khẩn cấp.",
        "Another pipeline is running. Wait for it or stop it first.",
    ),
    ("Không lưu được task nên chưa chạy CLI: {}", "The CLI was not started because the task could not be saved: {0}"),
    ("Không tìm thấy CLI '{}'", "CLI '{0}' not found"),
    ("Vui lòng chọn thư mục làm việc (workingDir).", "Choose a working folder (workingDir)."),
    ("Thư mục không tồn tại: {}", "The folder does not exist: {0}"),
    (
        "Thư mục làm việc nằm ngoài dự án và các thư mục đã cấp quyền: {}",
        "The working folder is outside the project and the allowed folders: {0}",
    ),
    (
        "Thư mục làm việc nằm trong đường dẫn bị khóa (MCP_DENY_PATHS): {}",
        "The working folder is inside a blocked path (MCP_DENY_PATHS): {0}",
    ),
];

/// The message for the window, in its language.
pub fn localize(language: &str, message: &str) -> String {
    if language != "en" {
        return message.to_string();
    }
    if message == crate::hub::DAMAGED_MESSAGE {
        return "The history file data\\hub.json is missing or damaged, so the app stopped reading and writing to avoid \
                losing data. The last good copy is still in hub.json.bak."
            .to_string();
    }
    for (vietnamese, english) in ENGLISH {
        if let Some(values) = values_in(message, vietnamese) {
            let mut text = String::new();
            let mut rest = *english;
            // One pass, so that braces in a value (a folder may be called "{1}") stay as they are.
            while let Some(at) = rest.find('{') {
                text.push_str(&rest[..at]);
                let index = usize::from(rest.as_bytes()[at + 1] - b'0');
                text.push_str(&localize(language, values[index])); // A reason inside a message is one of ours, too.
                rest = &rest[at + 3..];
            }
            text.push_str(rest);
            return text;
        }
    }
    message.to_string()
}

/// What stands in the places of `{}`, when the whole message was made from this pattern.
fn values_in<'a>(message: &'a str, pattern: &str) -> Option<Vec<&'a str>> {
    let mut parts = pattern.split("{}");
    let mut rest = message.strip_prefix(parts.next()?)?;
    let mut values = Vec::new();
    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        let end = if parts.peek().is_none() { rest.len().checked_sub(part.len()).filter(|_| rest.ends_with(part)) } else { rest.find(part) }?;
        // A value is never empty: that would be another message.
        if end == 0 {
            return None;
        }
        values.push(&rest[..end]);
        rest = &rest[end + part.len()..];
    }
    rest.is_empty().then_some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vietnamese_stays_and_unknown_messages_pass() {
        assert_eq!(localize("vi", "Không tìm thấy task #7."), "Không tìm thấy task #7.");
        assert_eq!(localize("en", "Access is denied. (os error 5)"), "Access is denied. (os error 5)");
        assert_eq!(localize("en", ""), "");
    }

    #[test]
    fn values_are_kept_and_reasons_inside_are_translated() {
        assert_eq!(localize("en", "Không tìm thấy task #7."), "Task #7 not found.");
        assert_eq!(
            localize("en", "Cổng 8123 đang bận: node.exe (PID 42) đang dùng cổng này. Hãy tắt chương trình đó hoặc đổi cổng trong Cài đặt, rồi bấm Thử lại."),
            "Port 8123 is busy: node.exe (PID 42) is using this port. Close that program or change the port in Settings, then click Retry."
        );
        assert_eq!(localize("en", r"Thư mục không tồn tại: C:\Dự án {1}"), r"The folder does not exist: C:\Dự án {1}");
        assert_eq!(localize("en", r"Không thể đọc C:\a\hub.json: Access is denied."), r"Could not read C:\a\hub.json: Access is denied.");
        assert!(localize("en", crate::hub::DAMAGED_MESSAGE).starts_with("The history file"));
    }

    /// A reworded message in the code would silently lose its English.
    #[test]
    fn every_listed_message_is_still_in_the_code() {
        let code = [
            include_str!("autostart.rs"),
            include_str!("backend.rs"),
            include_str!("backend/api.rs"),
            include_str!("backend/chats.rs"),
            include_str!("backend/handoff.rs"),
            include_str!("chats.rs"),
            include_str!("connect.rs"),
            include_str!("courier.rs"),
            include_str!("env_config.rs"),
            include_str!("hub.rs"),
            include_str!("pipeline.rs"),
            include_str!("process_guard.rs"),
            include_str!("router.rs"),
            include_str!("storage.rs"),
            include_str!("../../src/antigravity.mjs"),
        ]
        .concat()
        .replace("${code}", "{}")
        .replace("${reason}", "{}");
        // Put together from two places in the code.
        let joined = ["{} đang dùng cổng này, thuộc một cửa sổ", "{} đang dùng cổng này", "một chương trình (PID {})"];
        for (vietnamese, english) in ENGLISH {
            let known = joined.iter().any(|start| vietnamese.starts_with(start));
            assert!(known || code.contains(vietnamese), "no longer in the code: {vietnamese}");
            let count = vietnamese.matches("{}").count();
            assert!((0..count).all(|i| english.contains(&format!("{{{i}}}"))), "a value is lost: {english}");
            assert_eq!(english.matches('{').count(), count, "{english}");
            assert!(english.is_ascii(), "{english}");
        }
    }
}
