use crate::pipeline::{CliToolInfo, GEMINI_CLI_NOTE};
use crate::process::{hide_window, output_within};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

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

/// Installed Store apps, or `None` until they have been looked up.
static START_APPS: Mutex<Option<Vec<StartAppEntry>>> = Mutex::new(None);

fn query_start_apps() -> Vec<StartAppEntry> {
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
    ]);
    let Some(output) = output_within(&mut cmd, Duration::from_secs(30)) else {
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

/// Ask Windows which Store apps are installed. Takes a second or two, so it runs in the background.
pub fn scan_start_apps() {
    let apps = query_start_apps();
    *START_APPS.lock().unwrap() = Some(apps);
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

/// Antigravity comes before the Gemini app: it works on the project's files, the Gemini app only chats.
/// `programs` is where Windows installs apps for one user, %LOCALAPPDATA%\Programs.
fn detect_gemini_app(programs: Option<&Path>, start_apps: &[StartAppEntry]) -> ChannelDetail {
    let found = |label: &str, target: String, detail: String| ChannelDetail {
        available: true,
        label: label.to_string(),
        target: Some(target),
        detail: Some(detail),
    };
    let exe = |label: &str, relative: &str| {
        let path = relative.split('/').fold(programs?.to_path_buf(), |dir, part| dir.join(part));
        path.is_file().then(|| {
            let path = path.to_string_lossy().to_string();
            found(label, path.clone(), path)
        })
    };
    let start = |label: Option<&str>, wanted: &dyn Fn(&str, &str) -> bool| {
        let app = find_start_app(start_apps, wanted)?;
        Some(found(label.unwrap_or(&app.name), apps_folder_target(&app.app_id), app.app_id.clone()))
    };

    exe("Antigravity", "Antigravity/Antigravity.exe")
        .or_else(|| start(Some("Antigravity"), &|name, _| name == "antigravity"))
        .or_else(|| exe("Antigravity IDE", "Antigravity IDE/Antigravity IDE.exe"))
        .or_else(|| start(Some("Antigravity IDE"), &|name, id| name.contains("antigravity") || id.contains("antigravity")))
        .or_else(|| exe("Gemini Desktop", "Google/Gemini/Gemini.exe"))
        .or_else(|| start(None, &|name, id| name.contains("gemini") || id.contains("gemini")))
        .or_else(|| exe("Cursor (Gemini)", "Cursor/Cursor.exe"))
        .unwrap_or_else(|| ChannelDetail {
            available: false,
            label: "Chưa cài Antigravity hoặc Gemini App".to_string(),
            target: None,
            detail: None,
        })
}

fn cli_detail_from_tools(tools: &[CliToolInfo], cli_id: &str, missing_label: &str) -> ChannelDetail {
    match tools.iter().find(|t| t.id == cli_id && t.found) {
        Some(tool) => {
            let note = (tool.program == "gemini").then(|| GEMINI_CLI_NOTE.to_string());
            let detail: Vec<String> = [tool.version.clone(), tool.path.clone(), note].into_iter().flatten().collect();
            ChannelDetail {
                available: true,
                label: tool.name.clone(),
                target: tool.path.clone(),
                detail: (!detail.is_empty()).then(|| detail.join(" · ")),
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

/// Ways to reach each AI, from the last scan. Cheap: starts no program.
pub fn channels(cli_tools: &[CliToolInfo]) -> Vec<AiChannelStatus> {
    let start_apps = START_APPS.lock().unwrap().clone().unwrap_or_default();
    let programs = local_app_data().map(|dir| dir.join("Programs"));
    let channel = |id: &str, name: &str, app: ChannelDetail, cli: &str, missing: &str| AiChannelStatus {
        id: id.to_string(),
        name: name.to_string(),
        app,
        cli: cli_detail_from_tools(cli_tools, cli, missing),
    };
    vec![
        channel("claude", "Claude", detect_claude_app(&start_apps), "claude", "Chưa cài Claude CLI"),
        channel("chatgpt", "ChatGPT", detect_chatgpt_app(&start_apps), "codex", "Chưa cài Codex CLI"),
        channel("gemini", "Gemini", detect_gemini_app(programs.as_deref(), &start_apps), "gemini", "Chưa cài Antigravity CLI"),
    ]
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
    use crate::process::kill_and_reap;
    use std::io::Read;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Instant;

    const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(8);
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

    let (write_tx, write_rx) = channel();
    if let Some(mut stdin) = child.stdin.take() {
        let payload = text.as_bytes().to_vec();
        thread::spawn(move || {
            let res = stdin.write_all(&payload).and_then(|()| stdin.flush());
            let _ = write_tx.send(res);
        });
    } else {
        let _ = write_tx.send(Ok(()));
    }

    let (err_tx, err_rx) = channel();
    if let Some(mut stderr) = child.stderr.take() {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            let _ = err_tx.send(buf);
        });
    }

    let deadline = Instant::now() + CLIPBOARD_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
            Ok(None) => {
                kill_and_reap(&mut child);
                return Err("Set-Clipboard quá thời gian chờ.".to_string());
            }
            Err(e) => {
                kill_and_reap(&mut child);
                return Err(format!("Lỗi chờ PowerShell clipboard: {}", e));
            }
        }
    };

    if let Ok(Err(e)) = write_rx.recv_timeout(Duration::from_millis(200)) {
        return Err(format!("Không thể ghi dữ liệu clipboard: {}", e));
    }
    if !status.success() {
        let err_bytes = err_rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
        let stderr = String::from_utf8_lossy(&err_bytes).trim().to_string();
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

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Whether an app on this computer opens links that start with `scheme:`. Without this question Windows
/// would offer the user to look for one in the Store.
#[cfg(windows)]
pub fn opens_links(scheme: &str) -> bool {
    use windows_sys::Win32::UI::Shell::{AssocQueryStringW, ASSOCF_IS_PROTOCOL, ASSOCSTR_FRIENDLYAPPNAME};
    let mut name = [0u16; 512];
    let mut length = name.len() as u32;
    let scheme = wide(scheme);
    // SAFETY: the texts end with 0, and `length` is the size of `name`.
    let found = unsafe {
        AssocQueryStringW(ASSOCF_IS_PROTOCOL, ASSOCSTR_FRIENDLYAPPNAME, scheme.as_ptr(), std::ptr::null(), name.as_mut_ptr(), &mut length)
    };
    found == 0 && length > 1
}

/// Open a link in the app that is registered for it.
#[cfg(windows)]
pub fn open_link(link: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let (open, link) = (wide("open"), wide(link));
    // Windows can start an app through COM here, which wants a thread that is set up for it.
    let code = std::thread::spawn(move || {
        // SAFETY: the texts end with 0 and outlive the call; COM is closed only if it was opened.
        unsafe {
            let com = CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
            let code = ShellExecuteW(std::ptr::null_mut(), open.as_ptr(), link.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
            if com >= 0 {
                CoUninitialize();
            }
            code as isize
        }
    });
    match code.join() {
        Ok(code) if code > 32 => Ok(()),
        Ok(code) => Err(format!("Windows không mở được liên kết (mã {})", code)),
        Err(_) => Err("Windows không mở được liên kết".to_string()),
    }
}

#[cfg(not(windows))]
pub fn opens_links(_scheme: &str) -> bool {
    false
}

#[cfg(not(windows))]
pub fn open_link(_link: &str) -> Result<(), String> {
    Err("chỉ mở được liên kết trên Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::TempDir;
    use std::fs;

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
    fn the_gemini_card_opens_antigravity_first() {
        let programs = TempDir::new("programs");
        let install = |relative: &str| {
            let path = programs.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        };
        let entry = |name: &str, id: &str| StartAppEntry { name: name.to_string(), app_id: id.to_string() };
        let opens = |apps: &[StartAppEntry]| {
            let app = detect_gemini_app(Some(programs.path()), apps);
            (app.label, app.target.unwrap_or_default())
        };
        let gemini = entry("Gemini", "Google.Gemini");
        let ide = entry("Antigravity IDE", "Google.AntigravityIDE");
        let antigravity = entry("Antigravity", "Google.Antigravity");

        assert!(!detect_gemini_app(None, &[]).available);
        assert_eq!(opens(&[gemini.clone()]).0, "Gemini");
        assert_eq!(opens(&[gemini.clone(), ide.clone()]).0, "Antigravity IDE");
        let from_start_menu = opens(&[gemini.clone(), ide.clone(), antigravity]);
        assert_eq!(from_start_menu, ("Antigravity".to_string(), r"shell:AppsFolder\Google.Antigravity".to_string()));

        install("Google/Gemini/Gemini.exe");
        install("Antigravity IDE/Antigravity IDE.exe");
        assert_eq!(opens(&[gemini.clone()]).0, "Antigravity IDE");
        install("Antigravity/Antigravity.exe");
        let (label, target) = opens(&[gemini, ide]);
        assert_eq!(label, "Antigravity");
        assert!(target.ends_with("Antigravity.exe") && Path::new(&target).is_file());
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
