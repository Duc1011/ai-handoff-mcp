//! Putting a message into a chat in Antigravity.
//!
//! Antigravity only lets programs that it started itself write into a chat. So this app installs a small
//! plugin, when the user asks for it: while Antigravity is open it runs our courier (src/antigravity.mjs),
//! which hands over what the app puts into data/courier. Nothing in Antigravity's own settings is changed,
//! and the user can also turn the plugin off there.
//! https://antigravity.google/docs/build-plugins https://antigravity.google/docs/sidecars
//!
//! A courier inside Antigravity is the idea of Ui_Nexus_Agent, https://github.com/khangvicky/Ui_Nexus_Agent,
//! Copyright (c) 2026 vuKhang (khangvicky), MIT License (THIRD-PARTY-NOTICES.md).

use crate::chats::{Chat, Unsent};
use crate::env_config::generate_key;
use crate::pipeline::find_on_path;
use crate::process::output_within;
use crate::storage::{atomic_write, read_text, retry_transient};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

const PLUGIN: &str = "ai-handoff-mcp";
/// Held while the plugin's files change, so that turning it on does not meet the clean-up of turning it off.
static CHANGING: Mutex<()> = Mutex::new(());
/// The courier renews its sign every 4 seconds.
const SIGN_IS_FRESH: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// Antigravity was never used on this computer.
    Absent,
    Off,
    /// The plugin belongs to another copy of this app, or to a folder it was moved from.
    Outdated,
    /// Installed, but Antigravity is closed or has not started the courier yet.
    Asleep,
    Ready,
}

pub struct Courier {
    /// Antigravity's folders below the user's home.
    settings: PathBuf,
    /// Where the app and the courier exchange files.
    post: PathBuf,
    script: PathBuf,
}

#[derive(Deserialize)]
struct Listing {
    chats: Vec<ListedChat>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedChat {
    id: String,
    title: String,
    folders: Vec<String>,
    updated_at: String,
}

fn changing() -> MutexGuard<'static, ()> {
    CHANGING.lock().unwrap_or_else(|e| e.into_inner())
}

impl Courier {
    pub fn new(home: &Path, app_dir: &Path, data_dir: &Path) -> Self {
        Self {
            settings: home.join(".gemini"),
            post: data_dir.join("courier"),
            script: app_dir.join("src").join("antigravity.mjs"),
        }
    }

    fn plugin(&self) -> PathBuf {
        self.settings.join("config").join("plugins").join(PLUGIN)
    }

    fn sidecar_file(&self) -> PathBuf {
        self.plugin().join("sidecars").join("courier").join("sidecar.json")
    }

    fn sidecar(&self) -> Value {
        // Antigravity may have been started with another PATH, so it gets the full name of Node.js.
        let node = find_on_path("node").unwrap_or_else(|| PathBuf::from("node"));
        json!({
            "display_name": "AI Handoff MCP",
            "description": "Đưa lời nhắn bạn gửi từ app AI Handoff MCP vào đúng chat.",
            "command": node.to_string_lossy(),
            "args": [self.script.to_string_lossy(), "courier", self.post.to_string_lossy()],
            "restart_policy": "on-failure",
        })
    }

    pub fn state(&self) -> State {
        if !self.settings.join("config").is_dir() && !self.settings.join("antigravity").is_dir() {
            return State::Absent;
        }
        let Some(installed) = read_text(&self.sidecar_file()).ok().flatten() else {
            return State::Off;
        };
        let installed: Value = serde_json::from_str(&installed).unwrap_or_default();
        if installed["args"] != self.sidecar()["args"] {
            return State::Outdated;
        }
        let sign = self.post.join("courier.json");
        let age = fs::metadata(&sign).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
        let signed: Value = read_text(&sign).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        if signed["ready"] == true && age.is_some_and(|age| age < SIGN_IS_FRESH) { State::Ready } else { State::Asleep }
    }

    pub fn turn_on(&self) -> Result<(), String> {
        if self.state() == State::Absent {
            return Err("Không thấy Antigravity trên máy. Hãy cài và mở nó một lần, rồi thử lại.".to_string());
        }
        let plugin = json!({
            "name": PLUGIN,
            "displayName": "AI Handoff MCP",
            "description": "Đưa lời nhắn bạn gửi từ app AI Handoff MCP vào đúng chat trong Antigravity. Bật và tắt trong Cài đặt của app.",
            "version": "1.0.0",
            "author": { "name": "AI Handoff MCP" },
            "homepage": "https://github.com/Duc1011/ai-handoff-mcp",
            "license": "MIT",
        });
        let text = |value: &Value| format!("{:#}\n", value);
        let _changing = changing();
        // The manifest comes last: without it, Antigravity does not see a half-written plugin.
        atomic_write(&self.sidecar_file(), &text(&self.sidecar()))?;
        atomic_write(&self.plugin().join("plugin.json"), &text(&plugin))
    }

    pub fn turn_off(&self) -> Result<(), String> {
        let _changing = changing();
        for file in [self.plugin().join("plugin.json"), self.sidecar_file()] {
            match retry_transient(|| fs::remove_file(&file)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("Không xóa được {}: {}", file.display(), e));
                }
                _ => {}
            }
        }
        // A running courier ends when the sign is no longer its own. Until then its folder is in use.
        atomic_write(&self.post.join("courier.json"), &json!({ "pid": 0, "ready": false }).to_string())?;
        let folders = [self.plugin().join("sidecars").join("courier"), self.plugin().join("sidecars"), self.plugin()];
        let turned_on = self.sidecar_file();
        thread::spawn(move || {
            for _ in 0..20 {
                {
                    let _changing = changing();
                    // Only empty folders go; anything else in there is not ours.
                    if turned_on.exists() || folders.iter().all(|folder| fs::remove_dir(folder).is_ok() || !folder.exists()) {
                        return;
                    }
                }
                thread::sleep(Duration::from_millis(500));
            }
        });
        Ok(())
    }

    /// The chats that the user can write to, the latest first.
    pub fn chats(&self, project: &str) -> Result<Vec<Chat>, String> {
        let mut cmd = Command::new("node");
        cmd.arg(&self.script).arg("chats");
        let output = output_within(&mut cmd, Duration::from_secs(15)).ok_or("Không chạy được Node.js để đọc danh sách chat.")?;
        let listing: Listing = serde_json::from_slice(&output.stdout)
            .map_err(|_| format!("Không đọc được danh sách chat: {}", String::from_utf8_lossy(&output.stderr).trim()))?;
        Ok(listing.chats.iter().map(|c| Chat::new(&c.id, &c.title, &c.folders, &c.updated_at, project)).collect())
    }

    /// Hand a message to the courier and wait for its answer. If nobody takes it, it is withdrawn, so that
    /// it cannot arrive later when the user has already pasted it.
    pub fn send(&self, chat: &str, message: &str) -> Result<(), Unsent> {
        match self.state() {
            State::Ready => {}
            State::Asleep => return Err(Unsent::No("Antigravity chưa mở, hoặc cần mở lại một lần sau khi bật".to_string())),
            _ => return Err(Unsent::No("chưa bật gửi thẳng vào chat Antigravity".to_string())),
        }
        let name = format!("{}.json", generate_key());
        let (waiting, answered) = (self.post.join("inbox").join(&name), self.post.join("done").join(&name));
        let letter = json!({ "to": chat, "text": message, "at": Utc::now().timestamp_millis() });
        atomic_write(&waiting, &letter.to_string()).map_err(Unsent::No)?;

        let (started, mut looked) = (Instant::now(), Instant::now());
        let mut taken = false;
        loop {
            if let Some(answer) = read_text(&answered).ok().flatten() {
                let _ = fs::remove_file(&answered);
                let answer: Value = serde_json::from_str(&answer).unwrap_or_default();
                let reason = || answer["reason"].as_str().unwrap_or("không rõ lý do").trim_end_matches('.').to_string();
                return match (answer["ok"] == true, answer["unsure"] == true) {
                    (true, _) => Ok(()),
                    (false, true) => Err(Unsent::Unsure(reason())),
                    (false, false) => Err(Unsent::No(reason())),
                };
            }
            if !taken && !waiting.exists() {
                taken = true;
            } else if !taken && started.elapsed() > Duration::from_secs(8) && fs::remove_file(&waiting).is_ok() {
                return Err(Unsent::No("Antigravity không nhận lời nhắn".to_string()));
            } else if started.elapsed() > Duration::from_secs(75) {
                return Err(Unsent::Unsure("Antigravity không trả lời".to_string()));
            } else if taken && looked.elapsed() > Duration::from_secs(1) {
                looked = Instant::now();
                if self.state() != State::Ready && !answered.exists() {
                    return Err(Unsent::Unsure("Antigravity đóng giữa chừng".to_string()));
                }
            }
            thread::sleep(Duration::from_millis(40));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::TempDir;

    const CHAT: &str = "11111111-2222-4333-8444-000000000001";

    fn courier(dir: &TempDir) -> Courier {
        Courier::new(&dir.join("home"), &dir.join("app"), &dir.join("app/data"))
    }

    #[test]
    fn the_plugin_is_only_made_on_request_and_removed_again() {
        let dir = TempDir::new("courier");
        let courier = courier(&dir);
        assert_eq!(courier.state(), State::Absent);
        assert!(courier.turn_on().unwrap_err().contains("Không thấy Antigravity"));
        assert!(!dir.join("home").exists());

        let settings = dir.join("home/.gemini/config");
        fs::create_dir_all(&settings).unwrap();
        fs::write(settings.join("config.json"), "{\"mine\": 1}").unwrap();
        assert_eq!(courier.state(), State::Off);
        courier.turn_on().unwrap();
        assert_eq!(courier.state(), State::Asleep);
        let plugin: Value = serde_json::from_str(&fs::read_to_string(settings.join("plugins/ai-handoff-mcp/plugin.json")).unwrap()).unwrap();
        assert_eq!(plugin["name"], "ai-handoff-mcp");
        let sidecar: Value = serde_json::from_str(&fs::read_to_string(courier.sidecar_file()).unwrap()).unwrap();
        assert_eq!(sidecar["args"], json!([courier.script.to_string_lossy(), "courier", courier.post.to_string_lossy()]));
        assert!(sidecar["agent_permissions"].is_null(), "it asks for no permissions");

        let moved = Courier::new(&dir.join("home"), &dir.join("elsewhere"), &dir.join("elsewhere/data"));
        assert_eq!(moved.state(), State::Outdated);
        moved.turn_on().unwrap();
        assert_eq!((moved.state(), courier.state()), (State::Asleep, State::Outdated));

        moved.turn_off().unwrap();
        assert_eq!(moved.state(), State::Off);
        for _ in 0..100 {
            if !settings.join("plugins/ai-handoff-mcp").exists() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(!settings.join("plugins/ai-handoff-mcp").exists());
        assert_eq!(fs::read_to_string(settings.join("config.json")).unwrap(), "{\"mine\": 1}");
        moved.turn_off().expect("nothing left to do");
    }

    #[test]
    fn it_can_be_turned_off_and_on_again_at_once() {
        let dir = TempDir::new("courier_toggle");
        let courier = courier(&dir);
        fs::create_dir_all(dir.join("home/.gemini/config")).unwrap();
        for _ in 0..80 {
            courier.turn_on().unwrap();
            assert_eq!(courier.state(), State::Asleep);
            courier.turn_off().unwrap();
        }
        courier.turn_on().unwrap();
        thread::sleep(Duration::from_millis(1200)); // Every clean-up has had its turn.
        assert_eq!(courier.state(), State::Asleep);
        assert!(courier.plugin().join("plugin.json").is_file());
    }

    /// Take the next message as the courier does: its file name and what is in it.
    fn take_letter(post: &Path) -> (String, Value) {
        loop {
            let letters = fs::read_dir(post.join("inbox")).unwrap().flatten().map(|e| e.path());
            for letter in letters.filter(|p| p.extension().is_some_and(|e| e == "json")) {
                let text = fs::read_to_string(&letter).unwrap();
                fs::remove_file(&letter).unwrap();
                return (letter.file_name().unwrap().to_string_lossy().into_owned(), serde_json::from_str(&text).unwrap());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_message_is_answered_or_taken_back() {
        let dir = TempDir::new("courier_send");
        let courier = courier(&dir);
        fs::create_dir_all(dir.join("home/.gemini/antigravity")).unwrap();
        let no = |reason: &str| Err(Unsent::No(reason.to_string()));
        assert_eq!(courier.send(CHAT, "x"), no("chưa bật gửi thẳng vào chat Antigravity"));
        courier.turn_on().unwrap();
        assert!(matches!(courier.send(CHAT, "x"), Err(Unsent::No(reason)) if reason.contains("chưa mở")));

        fs::create_dir_all(courier.post.join("inbox")).unwrap();
        fs::write(courier.post.join("courier.json"), "{\"pid\": 1, \"ready\": true}").unwrap();
        assert_eq!(courier.state(), State::Ready);
        for (answer, expected) in [
            (r#"{"ok": true}"#, Ok(())),
            (r#"{"ok": false, "reason": "không có chat này."}"#, no("không có chat này")),
            (r#"{"ok": false, "unsure": true, "reason": "im lặng"}"#, Err(Unsent::Unsure("im lặng".to_string()))),
        ] {
            let post = courier.post.clone();
            let play = thread::spawn(move || {
                let letter = take_letter(&post);
                atomic_write(&post.join("done").join(&letter.0), answer).unwrap();
                letter.1
            });
            assert_eq!(courier.send(CHAT, "Dòng 1\n\"Dòng\" 2"), expected);
            let letter = play.join().unwrap();
            assert_eq!((&letter["to"], &letter["text"]), (&json!(CHAT), &json!("Dòng 1\n\"Dòng\" 2")));
        }

        assert_eq!(courier.send(CHAT, "x"), no("Antigravity không nhận lời nhắn"));
        assert_eq!(fs::read_dir(courier.post.join("inbox")).unwrap().count(), 0, "it cannot arrive later");

        // Antigravity is closed after it took the message: nobody can tell, and nobody has to wait long.
        let post = courier.post.clone();
        let play = thread::spawn(move || {
            take_letter(&post);
            fs::remove_file(post.join("courier.json")).unwrap();
        });
        let started = Instant::now();
        assert_eq!(courier.send(CHAT, "x"), Err(Unsent::Unsure("Antigravity đóng giữa chừng".to_string())));
        assert!(started.elapsed() < Duration::from_secs(10));
        play.join().unwrap();
    }
}
