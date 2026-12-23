use crate::pipeline::{detect_all_clis, CliToolInfo};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const VALID_CHANNELS: [&str; 2] = ["app", "cli"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChannelDetail {
    pub available: bool,
    pub label: String,
    pub target: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AiChannelStatus {
    pub id: String,
    pub name: String,
    pub app: ChannelDetail,
    pub cli: ChannelDetail,
}

#[derive(Debug, Clone, Deserialize)]
struct StartAppEntry {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "AppID", default)]
    app_id: String,
}

static START_APPS_CACHE: OnceLock<Mutex<Option<Vec<StartAppEntry>>>> = OnceLock::new();

fn start_apps_cache() -> &'static Mutex<Option<Vec<StartAppEntry>>> {
    START_APPS_CACHE.get_or_init(|| Mutex::new(None))
}

fn hide_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn scan_start_apps() -> Vec<StartAppEntry> {
    if !cfg!(windows) {
        return Vec::new();
    }

    let ps_script = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); \
                     Get-StartApps | Select-Object Name, AppID | ConvertTo-Json -Compress";
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-Command",
        ps_script,
    ])
    .stdin(Stdio::null())
    .stderr(Stdio::null());
    hide_window(&mut cmd);

    let Ok(output) = cmd.output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let raw = String::from_utf8_lossy(&output.stdout);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if let Ok(list) = serde_json::from_str::<Vec<StartAppEntry>>(trimmed) {
        return list;
    }
    if let Ok(single) = serde_json::from_str::<StartAppEntry>(trimmed) {
        return vec![single];
    }
    Vec::new()
}

fn get_cached_start_apps(force_refresh: bool) -> Vec<StartAppEntry> {
    let mut guard = start_apps_cache().lock().unwrap();
    if force_refresh || guard.is_none() {
        *guard = Some(scan_start_apps());
    }
    guard.clone().unwrap_or_default()
}

fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

fn first_existing_exe(candidates: Vec<(PathBuf, &str)>) -> Option<(PathBuf, String)> {
    candidates
        .into_iter()
        .find(|(p, _)| p.is_file())
        .map(|(p, label)| (p, label.to_string()))
}

fn find_start_app<'a>(
    apps: &'a [StartAppEntry],
    predicate: impl Fn(&str, &str) -> bool,
) -> Option<&'a StartAppEntry> {
    apps.iter().find(|entry| {
        let name = entry.name.to_ascii_lowercase();
        let app_id = entry.app_id.to_ascii_lowercase();
        !entry.app_id.is_empty() && predicate(&name, &app_id)
    })
}

fn apps_folder_target(app_id: &str) -> String {
    format!("shell:AppsFolder\\{}", app_id)
}

fn detect_claude_app(start_apps: &[StartAppEntry]) -> ChannelDetail {
    if let Some(lad) = local_app_data() {
        let candidates = vec![
            (lad.join("AnthropicClaude").join("claude.exe"), "Claude Desktop"),
            (
                lad.join("Programs").join("claude-desktop").join("Claude.exe"),
                "Claude Desktop",
            ),
            (
                lad.join("Programs").join("Claude").join("Claude.exe"),
                "Claude Desktop",
            ),
        ];
        if let Some((path, label)) = first_existing_exe(candidates) {
            let p = path.to_string_lossy().to_string();
            return ChannelDetail {
                available: true,
                label,
                target: Some(p.clone()),
                detail: Some(p),
            };
        }
    }

    let matched = find_start_app(start_apps, |name, app_id| {
        name == "claude" || app_id.starts_with("claude_")
    })
    .or_else(|| {
        find_start_app(start_apps, |name, app_id| {
            name.contains("claude") || app_id.contains("claude")
        })
    });

    if let Some(entry) = matched {
        return ChannelDetail {
            available: true,
            label: if entry.name.is_empty() {
                "Claude App".to_string()
            } else {
                format!("{} App", entry.name)
            },
            target: Some(apps_folder_target(&entry.app_id)),
            detail: Some(entry.app_id.clone()),
        };
    }

    ChannelDetail {
        available: false,
        label: "Chưa cài Claude App".to_string(),
        target: None,
        detail: None,
    }
}

fn detect_chatgpt_app(start_apps: &[StartAppEntry]) -> ChannelDetail {
    if let Some(lad) = local_app_data() {
        let candidates = vec![
            (
                lad.join("Programs").join("ChatGPT").join("ChatGPT.exe"),
                "ChatGPT Desktop",
            ),
            (
                lad.join("Programs")
                    .join("OpenAI")
                    .join("ChatGPT")
                    .join("ChatGPT.exe"),
                "ChatGPT Desktop",
            ),
        ];
        if let Some((path, label)) = first_existing_exe(candidates) {
            let p = path.to_string_lossy().to_string();
            return ChannelDetail {
                available: true,
                label,
                target: Some(p.clone()),
                detail: Some(p),
            };
        }
    }

    // Prefer exact ChatGPT app match (excluding helper entries like Skydive)
    if let Some(entry) = find_start_app(start_apps, |name, app_id| {
        name.contains("chatgpt") && !app_id.contains("skydive")
    })
    .or_else(|| {
        find_start_app(start_apps, |name, app_id| {
            name.contains("chatgpt") || app_id.contains("chatgpt")
        })
    }) {
        let is_codex_pkg = entry.app_id.to_ascii_lowercase().contains("codex");
        return ChannelDetail {
            available: true,
            label: if is_codex_pkg {
                "ChatGPT / Codex App".to_string()
            } else {
                "ChatGPT App".to_string()
            },
            target: Some(apps_folder_target(&entry.app_id)),
            detail: Some(entry.app_id.clone()),
        };
    }

    // Fallback to OpenAI.Codex / Codex StartApp entry
    if let Some(entry) = find_start_app(start_apps, |name, app_id| {
        (app_id.contains("openai.codex") && !app_id.contains("skydive"))
            || name.contains("codex")
    }) {
        return ChannelDetail {
            available: true,
            label: "ChatGPT / Codex App".to_string(),
            target: Some(apps_folder_target(&entry.app_id)),
            detail: Some(entry.app_id.clone()),
        };
    }

    ChannelDetail {
        available: false,
        label: "Chưa cài ChatGPT App".to_string(),
        target: None,
        detail: None,
    }
}

fn detect_gemini_app(start_apps: &[StartAppEntry]) -> ChannelDetail {
    let lad = local_app_data();

    // 1. Direct Gemini Desktop exe
    if let Some(ref base) = lad {
        let gemini_exe = base.join("Programs").join("Google").join("Gemini").join("Gemini.exe");
        if gemini_exe.is_file() {
            let p = gemini_exe.to_string_lossy().to_string();
            return ChannelDetail {
                available: true,
                label: "Gemini Desktop".to_string(),
                target: Some(p.clone()),
                detail: Some(p),
            };
        }
    }

    // 2. StartApps matching "gemini"
    if let Some(entry) = find_start_app(start_apps, |name, app_id| {
        name.contains("gemini") || app_id.contains("gemini")
    }) {
        return ChannelDetail {
            available: true,
            label: if entry.name.is_empty() {
                "Gemini App".to_string()
            } else {
                format!("{} App", entry.name)
            },
            target: Some(apps_folder_target(&entry.app_id)),
            detail: Some(entry.app_id.clone()),
        };
    }

    // 3. Fallback to Antigravity exe
    if let Some(ref base) = lad {
        let ag_exe = base.join("Programs").join("Antigravity").join("Antigravity.exe");
        if ag_exe.is_file() {
            let p = ag_exe.to_string_lossy().to_string();
            return ChannelDetail {
                available: true,
                label: "Antigravity (Gemini)".to_string(),
                target: Some(p.clone()),
                detail: Some(p),
            };
        }
    }

    // 4. Fallback to Antigravity StartApp
    if let Some(entry) = find_start_app(start_apps, |name, app_id| {
        name.contains("antigravity") || app_id.contains("antigravity")
    }) {
        return ChannelDetail {
            available: true,
            label: "Antigravity (Gemini)".to_string(),
            target: Some(apps_folder_target(&entry.app_id)),
            detail: Some(entry.app_id.clone()),
        };
    }

    // 5. Fallback to Cursor exe
    if let Some(ref base) = lad {
        let cursor_exe = base.join("Programs").join("Cursor").join("Cursor.exe");
        if cursor_exe.is_file() {
            let p = cursor_exe.to_string_lossy().to_string();
            return ChannelDetail {
                available: true,
                label: "Cursor (Gemini)".to_string(),
                target: Some(p.clone()),
                detail: Some(p),
            };
        }
    }

    ChannelDetail {
        available: false,
        label: "Chưa cài Gemini App".to_string(),
        target: None,
        detail: None,
    }
}

fn cli_detail_from_tools(tools: &[CliToolInfo], cli_id: &str, missing_label: &str) -> ChannelDetail {
    match tools.iter().find(|t| t.id == cli_id && t.found) {
        Some(tool) => {
            let detail = match (&tool.version, &tool.path) {
                (Some(ver), Some(path)) => Some(format!("{} · {}", ver, path)),
                (Some(ver), None) => Some(ver.clone()),
                (None, Some(path)) => Some(path.clone()),
                (None, None) => None,
            };
            ChannelDetail {
                available: true,
                label: tool.name.clone(),
                target: tool.path.clone(),
                detail,
            }
        }
        None => ChannelDetail {
            available: false,
            label: missing_label.to_string(),
            target: None,
            detail: None,
        },
    }
}

fn detect_channels_inner(force_refresh: bool) -> Vec<AiChannelStatus> {
    let start_apps = get_cached_start_apps(force_refresh);
    let cli_tools = detect_all_clis();

    vec![
        AiChannelStatus {
            id: "claude".to_string(),
            name: "Claude".to_string(),
            app: detect_claude_app(&start_apps),
            cli: cli_detail_from_tools(&cli_tools, "claude", "Chưa cài Claude CLI"),
        },
        AiChannelStatus {
            id: "chatgpt".to_string(),
            name: "ChatGPT".to_string(),
            app: detect_chatgpt_app(&start_apps),
            cli: cli_detail_from_tools(&cli_tools, "codex", "Chưa cài Codex CLI"),
        },
        AiChannelStatus {
            id: "gemini".to_string(),
            name: "Gemini".to_string(),
            app: detect_gemini_app(&start_apps),
            cli: cli_detail_from_tools(&cli_tools, "gemini", "Chưa cài Gemini CLI"),
        },
    ]
}

pub fn detect_channels() -> Vec<AiChannelStatus> {
    detect_channels_inner(false)
}

pub fn refresh_channels() -> Vec<AiChannelStatus> {
    detect_channels_inner(true)
}

fn parse_valid_channels_only(raw: Option<&str>) -> Vec<String> {
    let mut result: Vec<String> = Vec::with_capacity(VALID_CHANNELS.len());
    if let Some(input) = raw {
        for part in input.split(|c: char| matches!(c, ',' | ';' | '>' | '|' | ' ')) {
            let norm = part.trim().to_ascii_lowercase();
            if VALID_CHANNELS.contains(&norm.as_str()) && !result.iter().any(|x| x == &norm) {
                result.push(norm);
            }
        }
    }
    result
}

/// Normalize fallback order preference strictly to `["app", "cli"]` (deduplicated, drops invalid).
pub fn parse_fallback_order(raw: Option<&str>) -> Vec<String> {
    let mut result = parse_valid_channels_only(raw);
    for ch in VALID_CHANNELS {
        if !result.iter().any(|x| x == ch) {
            result.push(ch.to_string());
        }
    }
    result
}

/// Parse a per-request channel order strictly without auto-appending unselected channels
/// (e.g. `Some("cli")` stays `["cli"]`). Falls back to `default_order` when empty/invalid.
pub fn parse_request_order(raw: Option<&str>, default_order: &[String]) -> Vec<String> {
    let explicit = parse_valid_channels_only(raw);
    if !explicit.is_empty() {
        return explicit;
    }
    parse_fallback_order(Some(&default_order.join(",")))
}

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let ps_cmd = "[Console]::InputEncoding = [Text.UTF8Encoding]::new($false); \
                  Set-Clipboard -Value ([Console]::In.ReadToEnd())";
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-Command",
        ps_cmd,
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    hide_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Không thể khởi chạy PowerShell clipboard: {}", e))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("Không thể ghi dữ liệu clipboard: {}", e))?;
        let _ = stdin.flush();
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Lỗi chờ PowerShell clipboard: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("Set-Clipboard thất bại: {}", stderr));
    }
    Ok(())
}

pub fn launch_app_target(target: &str) -> Result<(), String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Đường dẫn ứng dụng trống.".to_string());
    }

    if trimmed
        .to_ascii_lowercase()
        .starts_with("shell:appsfolder\\")
    {
        let mut cmd = Command::new("explorer.exe");
        cmd.arg(trimmed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd.spawn()
            .map_err(|e| format!("Không thể mở App ({}): {}", trimmed, e))?;
        return Ok(());
    }

    let mut cmd = Command::new(trimmed);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn()
        .map_err(|e| format!("Không thể khởi chạy {}: {}", trimmed, e))?;
    Ok(())
}

#[allow(dead_code)]
pub fn build_handoff_packet(
    from_ai: &str,
    to_ai: &str,
    working_dir: &str,
    mode: &str,
    summary: &str,
    image_paths: &[String],
    task_id: Option<&str>,
) -> String {
    let from_label = from_ai.trim();
    let to_label = to_ai.trim();
    let dir_label = working_dir.trim();
    let mode_label = mode.trim();
    let summary_label = summary.trim();

    let mut lines = Vec::new();
    lines.push(format!(
        "=== BÀN GIAO AI HANDOFF ({} → {}) ===",
        if from_label.is_empty() { "user" } else { from_label },
        if to_label.is_empty() { "ai" } else { to_label }
    ));

    if let Some(tid) = task_id.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("Task ID trên Hub: #{}", tid));
    }
    if !dir_label.is_empty() {
        lines.push(format!("Thư mục dự án: {}", dir_label));
    }
    if !mode_label.is_empty() {
        lines.push(format!("Chế độ chuyển tiếp: {}", mode_label));
    }

    lines.push(String::new());
    lines.push("Nội dung / Tóm tắt bàn giao:".to_string());
    if summary_label.is_empty() {
        lines.push("(Chưa có mô tả chi tiết — hãy gọi Local MCP `get_handoff_context` để kiểm tra checkpoint mới nhất.)".to_string());
    } else {
        lines.push(summary_label.to_string());
    }

    let valid_images: Vec<&str> = image_paths
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();

    lines.push(String::new());
    if !valid_images.is_empty() {
        lines.push("Ảnh đính kèm:".to_string());
        for p in &valid_images {
            lines.push(format!("- {}", p));
        }
        lines.push(
            "→ Hãy dùng công cụ Local MCP `read_image` với các đường dẫn trên để kiểm tra trực tiếp trước khi xử lý."
                .to_string(),
        );
    } else {
        lines.push(
            "Ghi chú ảnh: Nếu cần kiểm tra file ảnh trong dự án, hãy gọi Local MCP `read_image`."
                .to_string(),
        );
    }

    lines.push(String::new());
    lines.push("Yêu cầu tiếp theo:".to_string());
    lines.push("1. Gọi Local MCP `get_handoff_context` để lấy đầy đủ ngữ cảnh và checkpoint chung.".to_string());
    if let Some(tid) = task_id.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!(
            "2. Khi xong, lưu checkpoint (`save_checkpoint`) hoặc cập nhật task #{} (`complete_task` / `add_task_note`) qua Local MCP.",
            tid
        ));
    } else {
        lines.push(
            "2. Khi xong, lưu kết quả lại qua Local MCP (`save_checkpoint` / `save_brief` / `complete_task`)."
                .to_string(),
        );
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_fallback_order_strictly_app_and_cli() {
        assert_eq!(parse_fallback_order(None), vec!["app", "cli"]);
        assert_eq!(parse_fallback_order(Some("")), vec!["app", "cli"]);
        assert_eq!(
            parse_fallback_order(Some("invalid, CLI, APP, cli, foo")),
            vec!["cli", "app"]
        );
        assert_eq!(parse_fallback_order(Some("cli")), vec!["cli", "app"]);
        assert_eq!(
            parse_fallback_order(Some("bogus;unknown")),
            vec!["app", "cli"]
        );
    }

    #[test]
    fn parse_request_order_preserves_explicit_single_channel() {
        let default_order = vec!["app".to_string(), "cli".to_string()];
        assert_eq!(parse_request_order(Some("cli"), &default_order), vec!["cli"]);
        assert_eq!(parse_request_order(Some("app"), &default_order), vec!["app"]);
        assert_eq!(
            parse_request_order(Some("cli,app"), &default_order),
            vec!["cli", "app"]
        );
        assert_eq!(
            parse_request_order(Some("invalid"), &default_order),
            vec!["app", "cli"]
        );
        assert_eq!(parse_request_order(None, &default_order), vec!["app", "cli"]);
    }

    #[test]
    fn build_handoff_packet_with_and_without_images_and_task_id() {
        let with_all = build_handoff_packet(
            "claude",
            "chatgpt",
            r"C:\work\demo",
            "app",
            "Đã sửa lỗi layout header, nhờ review responsive.",
            &[r"C:\work\demo\shot1.png".to_string()],
            Some("42"),
        );
        assert!(with_all.contains("claude → chatgpt"));
        assert!(with_all.contains("Task ID trên Hub: #42"));
        assert!(with_all.contains(r"Thư mục dự án: C:\work\demo"));
        assert!(with_all.contains("Chế độ chuyển tiếp: app"));
        assert!(with_all.contains(r"- C:\work\demo\shot1.png"));
        assert!(with_all.contains("read_image"));
        assert!(with_all.contains("get_handoff_context"));
        assert!(with_all.contains("task #42"));

        let minimal = build_handoff_packet("gemini", "claude", "", "cli", "Tóm tắt ngắn", &[], None);
        assert!(minimal.contains("gemini → claude"));
        assert!(!minimal.contains("Task ID trên Hub:"));
        assert!(minimal.contains("read_image"));
        assert!(minimal.contains("save_checkpoint"));
    }

    #[test]
    fn ai_channel_status_serializes_app_and_cli_only() {
        let status = AiChannelStatus {
            id: "claude".to_string(),
            name: "Claude".to_string(),
            app: ChannelDetail {
                available: true,
                label: "Claude App".to_string(),
                target: Some(r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude".to_string()),
                detail: Some("Claude_pzs8sxrjxfjjc!Claude".to_string()),
            },
            cli: ChannelDetail {
                available: true,
                label: "Claude CLI".to_string(),
                target: Some(r"C:\Users\ADMIN\.local\bin\claude.exe".to_string()),
                detail: Some("2.1.330".to_string()),
            },
        };
        let v = serde_json::to_value(&status).unwrap();
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), 4);
        assert_eq!(v["id"], "claude");
        assert_eq!(v["app"]["available"], true);
        assert_eq!(v["app"]["label"], "Claude App");
        assert_eq!(v["cli"]["detail"], "2.1.330");
    }
}
