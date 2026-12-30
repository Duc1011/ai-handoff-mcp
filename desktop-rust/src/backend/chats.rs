//! The chats in the window: which ones there are, and sending into Antigravity's on or off.

use super::api::{flag, text};
use super::{ApiResult, Backend};
use crate::chats::{link_scheme, Codex};
use crate::courier::{Courier, State};
use crate::env_config::home_dir;
use crate::messages::localize;
use crate::router;
use serde_json::{json, Value};
use std::path::Path;

impl Backend {
    pub(super) fn courier(&self) -> Courier {
        Courier::new(&home_dir(), &self.root_dir, &self.data_dir)
    }

    pub(super) fn codex(&self) -> Option<Codex> {
        self.scan_channels_once();
        let tools = self.pipeline.snapshot().tools;
        let cli = tools.iter().find(|tool| tool.id == "codex").and_then(|tool| tool.path.as_deref());
        Codex::find(cli.map(Path::new))
    }

    /// Whether a link opens a new chat in the desktop app of this AI.
    pub(super) fn opens_new_chat(&self, ai: &str) -> bool {
        !self.headless && link_scheme(ai).is_some_and(router::opens_links)
    }

    /// Where a handoff to this AI can go, besides pasting it. `list` also asks for the chats, which starts a
    /// program.
    pub(super) fn chats(&self, body: &Value) -> ApiResult {
        let (cfg, project) = self.open_project()?;
        let en = cfg.language == "en";
        let ai = text(body, "ai");
        let list = flag(body, "list").unwrap_or(true);
        let courier = (ai == "gemini").then(|| self.courier().state());
        let listed = match ai {
            _ if !list => Ok(Vec::new()),
            "chatgpt" => {
                let missing = if en { "Codex not found on this machine." } else { "Không thấy Codex trên máy." };
                self.codex().ok_or_else(|| missing.to_string()).and_then(|codex| codex.chats(&project))
            }
            "gemini" if courier == Some(State::Ready) => self.courier().chats(&project),
            _ => Ok(Vec::new()),
        };
        Ok(json!({
            "ok": true,
            "projectDir": project,
            "listed": list,
            "newChat": self.opens_new_chat(ai),
            "courier": courier,
            "problem": listed.as_ref().err().map(|problem| localize(&cfg.language, problem)),
            "chats": listed.as_deref().unwrap_or_default(),
        }))
    }

    /// Install or remove the plugin that delivers into Antigravity's chats.
    pub(super) fn set_courier(&self, body: &Value) -> ApiResult {
        let courier = self.courier();
        let on = flag(body, "on").unwrap_or(false);
        let done = if on { courier.turn_on() } else { courier.turn_off() };
        done.map_err(|reason| (409, reason))?;
        self.log(if on { "Đã bật gửi thẳng vào chat Antigravity." } else { "Đã tắt gửi thẳng vào chat Antigravity." });
        Ok(json!({ "ok": true, "courier": courier.state() }))
    }
}
