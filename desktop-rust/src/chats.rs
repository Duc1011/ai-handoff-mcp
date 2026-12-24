//! The user's chats in the AI apps, and the ways to put a message into them without pasting it.
//!
//! - A chat in ChatGPT / Codex: `codex queue`. Codex itself lists the chats (`codex app-server`).
//!   https://learn.chatgpt.com/docs/developer-commands
//! - A chat in Antigravity: see courier.rs.
//! - A new chat in Claude or ChatGPT / Codex: a link that opens it with the message typed in. The user reads
//!   it and presses Enter. https://support.claude.com/en/articles/14729294
//!   https://learn.chatgpt.com/docs/reference/commands
//!
//! Based on the delivery part of Ui_Nexus_Agent, https://github.com/khangvicky/Ui_Nexus_Agent, Copyright
//! (c) 2026 vuKhang (khangvicky), MIT License (THIRD-PARTY-NOTICES.md): `codex queue` as the way into a
//! chat, and the codex.exe of the running app when no CLI is installed. Written anew in Rust; chats are
//! told apart by project, and only the user sends.

use crate::env_config::home_dir;
use crate::process::{kill_and_reap, output_within, run_within, NoOutput};
use crate::project::{clean_project_dir, is_same_or_inside};
use chrono::{DateTime, SecondsFormat};
use serde::Serialize;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_TITLE_CHARS: usize = 120;
/// Windows does not hand longer links to an app: https://www.electronjs.org/docs/latest/api/shell
const MAX_LINK_CHARS: usize = 2000;
/// A message travels as a program argument, and Windows ends a command line at 32,767 characters.
pub const MAX_MESSAGE_CHARS: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    pub title: String,
    /// Empty when the app does not tell.
    pub folder: String,
    pub updated_at: String,
    /// It works in the open project.
    pub here: bool,
}

impl Chat {
    pub fn new(id: &str, title: &str, folders: &[String], updated_at: &str, project: &str) -> Self {
        let folders: Vec<String> = folders.iter().map(|dir| clean_project_dir(dir)).collect();
        let ours = folders.iter().find(|dir| is_same_or_inside(dir, project));
        Self {
            id: id.to_string(),
            title: title.trim().lines().next().unwrap_or_default().chars().take(MAX_TITLE_CHARS).collect(),
            here: ours.is_some(),
            folder: ours.or(folders.first()).cloned().unwrap_or_default(),
            updated_at: updated_at.to_string(),
        }
    }
}

/// Why a message is not known to have arrived.
#[derive(Debug, PartialEq)]
pub enum Unsent {
    /// It has certainly not.
    No(String),
    /// Nobody can tell, so sending it again could deliver it twice.
    Unsure(String),
}

/// Both apps name their chats with a UUID. Anything else could be read as an option or a file name.
pub fn is_chat_id(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(at, c)| if matches!(at, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

// -- Codex ------------------------------------------------------------------

/// The codex program, and what comes before our own arguments.
pub struct Codex {
    program: PathBuf,
    first: Vec<OsString>,
}

impl Codex {
    /// `cli` is the program that the app has found on this computer.
    pub fn find(cli: Option<&Path>) -> Option<Self> {
        cli.and_then(Self::behind).or_else(|| running_codex().map(|program| Self { program, first: Vec::new() }))
    }

    fn behind(cli: &Path) -> Option<Self> {
        let is_script = cli.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
        if !is_script {
            return Some(Self { program: cli.to_path_buf(), first: Vec::new() });
        }
        // npm's launcher is a batch file, which cannot take a message of several lines. Behind it is a
        // script for Node.js, which can.
        let script = ["node_modules", "@openai", "codex", "bin", "codex.js"].iter().fold(cli.parent()?.to_path_buf(), |dir, part| dir.join(part));
        script.is_file().then(|| Self { program: PathBuf::from("node"), first: vec![script.into_os_string()] })
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.program);
        // Not in the project: its own Codex settings have no say in this.
        cmd.args(&self.first).args(args).current_dir(home_dir());
        cmd
    }

    /// The saved chats that the user can write to, the latest first.
    pub fn chats(&self, project: &str) -> Result<Vec<Chat>, String> {
        let mut server = AppServer::start(self)?;
        // The latest ones of all, and older ones of this project that are not among them.
        let mut found = Vec::new();
        for filter in [json!({ "limit": 100 }), json!({ "limit": 50, "cwd": project })] {
            let mut params = filter;
            params["sortKey"] = json!("updated_at");
            // Codex's index answers at once. Without the flag it also looks through its chat files.
            params["useStateDbOnly"] = json!(true);
            let answer = server.ask("thread/list", &params).or_else(|_| {
                params["useStateDbOnly"] = json!(false);
                server.ask("thread/list", &params)
            })?;
            found.extend(answer["data"].as_array().cloned().unwrap_or_default());
        }
        let mut chats: Vec<(i64, Chat)> = Vec::new();
        for thread in &found {
            let field = |key: &str| thread[key].as_str().unwrap_or_default().trim();
            let is_new = !chats.iter().any(|(_, chat)| chat.id == field("id"));
            let is_users = thread["parentThreadId"].is_null() && thread["ephemeral"] != true;
            if is_new && is_users && is_chat_id(field("id")) {
                let title = if field("name").is_empty() { field("preview") } else { field("name") };
                let updated = thread["updatedAt"].as_i64().unwrap_or(0);
                let iso = DateTime::from_timestamp(updated, 0).unwrap_or_default().to_rfc3339_opts(SecondsFormat::Secs, true);
                chats.push((updated, Chat::new(field("id"), title, &[field("cwd").to_string()], &iso, project)));
            }
        }
        chats.sort_by_key(|(updated, _)| std::cmp::Reverse(*updated));
        Ok(chats.into_iter().map(|(_, chat)| chat).collect())
    }

    /// Add a message to a chat. Codex starts on it when the chat is open and has nothing else to do.
    pub fn send(&self, chat: &str, message: &str) -> Result<(), Unsent> {
        let mut cmd = self.command(&["queue", "--thread", chat, "--message", message]);
        let output = run_within(&mut cmd, Duration::from_secs(40)).map_err(|problem| match problem {
            NoOutput::NotStarted(e) => Unsent::No(format!("không chạy được Codex ({})", e)),
            NoOutput::TooSlow => Unsent::Unsure("Codex không trả lời".to_string()),
        })?;
        if output.status.success() {
            return Ok(());
        }
        Err(Unsent::No(explain(&String::from_utf8_lossy(&output.stderr))))
    }
}

/// The app's words for what `codex queue` prints when it refuses.
fn explain(stderr: &str) -> String {
    let lines = || stderr.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with("WARNING"));
    let said = lines().find(|line| line.to_lowercase().starts_with("error")).or_else(|| lines().next_back()).unwrap_or_default();
    let has = |clues: &[&str]| clues.iter().any(|clue| said.contains(clue));
    if has(&["unexpected argument", "unrecognized subcommand"]) {
        "Codex trên máy quá cũ nên chưa nhận tin kiểu này, cần từ bản 0.149".to_string()
    } else if has(&["is archived"]) {
        "chat này đã được lưu trữ, hãy bỏ lưu trữ trong Codex trước".to_string()
    } else if has(&["no rollout found", "thread not found", "No active session"]) {
        "không còn thấy chat này trong Codex".to_string()
    } else {
        format!("Codex báo: {}", if said.is_empty() { "không rõ lý do" } else { said }.chars().take(300).collect::<String>())
    }
}

/// The ChatGPT / Codex app brings its own codex.exe, in a folder that changes with every update.
fn running_codex() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let script = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); \
                  (Get-Process codex -ErrorAction SilentlyContinue | Where-Object Path | Select-Object -First 1).Path";
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    let output = output_within(&mut cmd, Duration::from_secs(15))?;
    Some(PathBuf::from(String::from_utf8_lossy(&output.stdout).trim())).filter(|path| path.is_file())
}

/// `codex app-server`: questions and answers in JSON, one per line. It ends when its stdin is closed.
struct AppServer {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    /// Its last words, for when it ends without an answer.
    complaint: Arc<Mutex<String>>,
    asked: u64,
    deadline: Instant,
}

impl AppServer {
    fn start(codex: &Codex) -> Result<Self, String> {
        let mut cmd = codex.command(&["app-server"]);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child =
            crate::process::hide_window(&mut cmd).spawn().map_err(|e| format!("Không chạy được Codex: {}", e))?;
        let (send, lines) = channel();
        if let Some(stdout) = child.stdout.take() {
            thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if send.send(line).is_err() {
                        return;
                    }
                }
            });
        }
        let complaint = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = child.stderr.take() {
            let complaint = complaint.clone();
            thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok).filter(|line| !line.trim().is_empty()) {
                    *complaint.lock().unwrap_or_else(|e| e.into_inner()) = line.trim().chars().take(300).collect();
                }
            });
        }
        let stdin = child.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut server = Self { child, stdin, lines, complaint, asked: 0, deadline };
        let about = json!({ "name": "ai-handoff-mcp", "title": "AI Handoff MCP", "version": env!("CARGO_PKG_VERSION") });
        server.ask("initialize", &json!({ "clientInfo": about }))?;
        server.write(&json!({ "method": "initialized" }))?;
        Ok(server)
    }

    fn write(&mut self, message: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("Codex đã đóng.")?;
        stdin.write_all(format!("{}\n", message).as_bytes()).map_err(|e| format!("Codex đã dừng: {}", e))
    }

    fn ask(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        self.asked += 1;
        self.write(&json!({ "id": self.asked, "method": method, "params": params }))?;
        loop {
            let left = self.deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).map_err(|_| self.silence())?;
            // Events come in between; only the answer has our number and no method.
            match serde_json::from_str::<Value>(&line) {
                Ok(message) if message["id"] == self.asked && message["method"].is_null() => {
                    return match message["error"]["message"].as_str() {
                        Some(problem) => Err(format!("Codex báo: {}", problem)),
                        None => Ok(message["result"].clone()),
                    };
                }
                _ => {}
            }
        }
    }
}

impl AppServer {
    fn silence(&self) -> String {
        thread::sleep(Duration::from_millis(100)); // Its last line may still be on the way.
        match self.complaint.lock().unwrap_or_else(|e| e.into_inner()).as_str() {
            "" => "Codex không trả lời.".to_string(),
            said => format!("Codex báo: {}", said),
        }
    }
}

impl Drop for AppServer {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let patience = Instant::now() + Duration::from_secs(2);
        while matches!(self.child.try_wait(), Ok(None)) {
            if Instant::now() >= patience {
                return kill_and_reap(&mut self.child);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

// -- Links ------------------------------------------------------------------

/// Which links the desktop app of this AI opens.
pub fn link_scheme(target_ai: &str) -> Option<&'static str> {
    match target_ai {
        "claude" => Some("claude"),
        "chatgpt" => Some("codex"),
        _ => None,
    }
}

/// A link that opens a new chat with a message typed in: the first of `messages` that is short enough.
pub fn new_chat_link(target_ai: &str, project: &str, messages: &[String]) -> Option<String> {
    let start = match target_ai {
        "claude" => "claude://claude.ai/new?q=".to_string(),
        "chatgpt" => format!("codex://threads/new?path={}&prompt=", percent_encoded(project)),
        _ => return None,
    };
    messages.iter().map(|text| format!("{}{}", start, percent_encoded(text))).find(|link| link.len() <= MAX_LINK_CHARS)
}

pub fn codex_chat_link(chat: &str) -> String {
    format!("codex://threads/{}", chat)
}

fn percent_encoded(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{:02X}", b),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{build_switch_prompt, ProjectContextSnapshot};
    use crate::storage::testing::TempDir;
    use std::fs;

    const ID: &str = "019e60fc-0518-7c21-9596-980fe97225ba";

    #[test]
    fn only_a_uuid_is_a_chat() {
        assert!(is_chat_id(ID) && is_chat_id(&ID.to_uppercase()));
        for bad in ["", "new", "--last", "../../x", &ID[1..], &format!("{ID}0"), &ID.replace('-', "0"), &ID.replace('0', "z")] {
            assert!(!is_chat_id(bad), "{bad}");
        }
    }

    #[test]
    fn a_chat_belongs_to_the_project_it_works_in() {
        let project = r"C:\Work\web";
        let chat = |folders: &[&str]| {
            let folders: Vec<String> = folders.iter().map(|dir| dir.to_string()).collect();
            Chat::new(ID, "  Sửa lỗi\nđăng nhập", &folders, "2026-12-24T09:00:00Z", project)
        };
        for ours in [r"c:\work\WEB", r"C:\Work\web\src", r"\\?\C:\Work\web\"] {
            assert!(chat(&[ours]).here, "{ours}");
        }
        for other in [r"C:\Work", r"C:\Work\web2", r"D:\Work\web", ""] {
            assert!(!chat(&[other]).here, "{other}");
        }
        let several = chat(&[r"D:\libs", r"C:\Work\web\api"]);
        assert_eq!((several.here, several.folder.as_str()), (true, r"C:\Work\web\api"));
        assert_eq!((chat(&[]).folder.as_str(), chat(&[]).title.as_str()), ("", "Sửa lỗi"));
    }

    #[test]
    fn links_carry_the_message_in_full_or_a_shorter_one() {
        let link = new_chat_link("claude", "", &["Xin chào & \"100%\"\nhết".to_string()]).unwrap();
        assert_eq!(link, "claude://claude.ai/new?q=Xin%20ch%C3%A0o%20%26%20%22100%25%22%0Ah%E1%BA%BFt");
        let link = new_chat_link("chatgpt", r"C:\Dự án", &["a".to_string()]).unwrap();
        assert_eq!(link, "codex://threads/new?path=C%3A%5CD%E1%BB%B1%20%C3%A1n&prompt=a");

        let (long, short) = ("ế".repeat(400), "ngắn".to_string());
        assert!(new_chat_link("claude", "", &[long.clone(), short.clone()]).unwrap().ends_with("?q=ng%E1%BA%AFn"));
        assert_eq!(new_chat_link("claude", "", &[long]), None);
        assert_eq!(new_chat_link("gemini", "", &[short]), None);
        assert_eq!(codex_chat_link(ID), format!("codex://threads/{ID}"));
    }

    /// The shortest message has to fit, or no new chat could be opened. Each "ễ" takes nine letters.
    #[test]
    fn the_shortest_message_fits_into_a_link_with_a_long_folder_name() {
        let project = r"C:\Users\Nguyễn Văn A\Documents\Đồ án tốt nghiệp\Hệ thống quản lý";
        let bare = ProjectContextSnapshot { project_dir: project.to_string(), ..Default::default() };
        let note = "nằm trong nextSteps của task #12345, ảnh đính kèm ở filesChanged.";
        for (ai, mode) in [("claude", "review"), ("chatgpt", "continue"), ("chatgpt", "improve")] {
            let text = build_switch_prompt(ai, mode, "mcp", &bare, None, None, &[], &[], None, note, &[], Some(12345));
            assert!(new_chat_link(ai, project, &[text]).is_some(), "{ai} {mode}");
        }
    }

    /// Texts of codex-cli 0.180.0.
    #[test]
    fn a_refusal_says_what_to_do() {
        let warned = "WARNING: proceeding, even though we could not create PATH aliases\n";
        for (stderr, expected) in [
            ("error: unexpected argument '--thread' found\n\nUsage: codex [OPTIONS] [PROMPT]", "0.149"),
            ("Error: failed to queue session message: thread/queue/add failed: session x is archived. Run `codex unarchive x`", "lưu trữ"),
            ("Error: failed to queue session message: thread/queue/add failed: failed to read thread: invalid thread-store request: no rollout found for thread id x (code -32603)", "không còn thấy"),
            ("Error: something else", "Codex báo: Error: something else"),
            ("", "không rõ lý do"),
        ] {
            let told = explain(&format!("{warned}{stderr}"));
            assert!(told.contains(expected), "{told}");
        }
    }

    #[test]
    fn a_batch_launcher_is_replaced_by_the_script_behind_it() {
        let dir = TempDir::new("codex_npm");
        let launcher = dir.join("codex.cmd");
        assert!(Codex::behind(&launcher).is_none(), "a batch file garbles a message");
        let script = dir.join("node_modules/@openai/codex/bin/codex.js");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, "").unwrap();
        let codex = Codex::behind(&launcher).unwrap();
        let first: Vec<PathBuf> = codex.first.into_iter().map(PathBuf::from).collect();
        assert_eq!((codex.program, first), (PathBuf::from("node"), vec![script]));

        let plain = Codex::behind(Path::new("/x/codex.exe")).unwrap();
        assert_eq!((plain.program, plain.first), (PathBuf::from("/x/codex.exe"), Vec::new()));
    }

    #[test]
    fn a_program_that_cannot_start_has_sent_nothing() {
        let gone = Codex { program: PathBuf::from("/no/such/codex"), first: Vec::new() };
        assert!(matches!(gone.send(ID, "x"), Err(Unsent::No(_))));
        assert!(gone.chats("/p").is_err());
    }
}
