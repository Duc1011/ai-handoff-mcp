//! Handing the project over to another AI: one task, one message, into the chat that the user picked or
//! over the first channel that opens.

use super::api::{flag, list, order, text};
use super::{internal, ApiError, ApiResult, Backend};
use crate::chats::{codex_chat_link, is_chat_id, link_scheme, new_chat_link, Unsent, MAX_MESSAGE_CHARS};
use crate::context::{self, ProjectContextSnapshot};
use crate::env_config::EnvConfig;
use crate::hub::{append_audit_event, CreateTaskInput, Ending};
use crate::messages::localize;
use crate::pipeline::{PipelineStepInput, StartPipelineRequest, MAX_STEP_TIMEOUT_SEC};
use crate::project::folder_name;
use crate::router;
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;

struct Handoff<'a> {
    cfg: &'a EnvConfig,
    project: &'a str,
    target_ai: &'a str,
    prompt: &'a str,
    /// The message, then shorter ones for a way that has no room for it. What those leave out is in the
    /// task, which the AI reads first.
    messages: &'a [String],
    cli_prompt: &'a str,
    cli_instruction: &'a str,
    auto_approve: bool,
    task_id: u64,
}

impl Backend {
    pub(super) fn hand_off(self: &Arc<Self>, body: &Value) -> ApiResult {
        let (cfg, project) = self.shown_project(body)?;
        let target_ai = text(body, "targetAi").to_lowercase();
        if !matches!(target_ai.as_str(), "claude" | "chatgpt" | "gemini") {
            return Err((400, "targetAi phải là claude, chatgpt hoặc gemini.".to_string()));
        }
        // Nothing: the user pastes. "new": a new chat with the message typed in. Else the id of a chat.
        let chat = text(body, "chat");
        let new_chat = chat == "new" && link_scheme(&target_ai).is_some();
        let picked_chat = is_chat_id(chat) && target_ai != "claude";
        if !(chat.is_empty() || new_chat || picked_chat) {
            return Err((400, "Chat được chọn không hợp lệ. Hãy tải lại danh sách chat.".to_string()));
        }
        let instruction = match text(body, "instruction") {
            "" => text(body, "note"),
            given => given,
        };
        let mode = match text(body, "mode").to_lowercase() {
            mode if mode.is_empty() || (mode == "custom" && instruction.is_empty()) => "review".to_string(),
            mode => mode,
        };
        let lang = cfg.language.as_str();
        let en = lang == "en";
        let mode_label = context::mode_label(&mode, lang);
        let order = router::parse_request_order(order(body).as_deref(), &cfg.fallback_order);

        // Files may have moved since they were picked: only name images the AI can really open.
        let picked = list(body, "imagePaths")?.unwrap_or_default();
        let (images, skipped): (Vec<Value>, Vec<Value>) =
            self.check_images(picked.into_iter())?.into_iter().partition(|i| i["problem"].is_null());
        let images: Vec<String> = images.iter().map(|i| text(i, "path").to_string()).collect();

        let snapshot = self.scan_context(&project);
        let checkpoint = self.hub.latest_checkpoint(&project).map_err(internal)?.unwrap_or_default();

        let note: String = instruction.chars().take(48).collect();
        let title = match note.is_empty() {
            true => format!("[{}] {}", mode_label, folder_name(&project)),
            false => format!("[{}] {} — {}", mode_label, folder_name(&project), note),
        };
        let is_uncommitted = !snapshot.is_git_repo || snapshot.change_source == "working_tree";
        let summary_done = [checkpoint.summary.as_str(), instruction]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .map_or_else(
                || {
                    if snapshot.change_source == "last_commit" {
                        match snapshot.last_commit_ref.as_deref() {
                            Some(r) if !r.trim().is_empty() => {
                                if en {
                                    format!("Auto-context (latest commit: {})", r.trim())
                                } else {
                                    format!("Auto-context (commit mới nhất: {})", r.trim())
                                }
                            }
                            _ => {
                                if en {
                                    "Auto-context (latest commit)".to_string()
                                } else {
                                    "Auto-context (commit mới nhất)".to_string()
                                }
                            }
                        }
                    } else if en {
                        format!("Auto-context ({} files)", snapshot.changed_files.len())
                    } else {
                        format!("Auto-context ({} file)", snapshot.changed_files.len())
                    }
                },
                str::to_string,
            );
        // Never attribute files from an already-committed HEAD snapshot as uncommitted task changes.
        let changed = snapshot
            .changed_files
            .iter()
            .filter(|_| is_uncommitted)
            .take(15)
            .map(|f| f.path.clone());
        let next_steps = if instruction.is_empty() { mode_label } else { instruction };
        let task = self
            .hub
            .create_task(CreateTaskInput {
                title,
                from_ai: if checkpoint.ai.is_empty() { "user".to_string() } else { checkpoint.ai.clone() },
                to_ai: target_ai.clone(),
                summary_done,
                files_changed: changed.chain(images.iter().cloned()).collect(),
                next_steps: next_steps.to_string(),
                project_dir: project.clone(),
                ..CreateTaskInput::default()
            })
            .map_err(|e| internal(format!("Chưa chuyển vì không lưu được task: {}", e)))?;

        let some = |s: &'_ str| (!s.trim().is_empty()).then(|| s.to_string());
        let message = |style: &str| {
            context::build_switch_prompt_for_lang(
                lang,
                &target_ai,
                &mode,
                style,
                &snapshot,
                some(&checkpoint.summary).as_deref(),
                some(&checkpoint.ai).as_deref(),
                &checkpoint.decisions,
                &checkpoint.open_issues,
                some(&checkpoint.next_focus).as_deref(),
                instruction,
                &images,
                Some(task.id),
            )
        };
        let prompt = message("mcp");
        let mut cli_prompt = prompt.clone();
        if target_ai == "gemini" {
            // Antigravity CLI loses its answer when a call needs a permission that nobody is there to give,
            // and MCP calls can need one. So this message brings along what the AI would ask Local MCP for.
            let brief = self.hub.snapshot(&project).map_err(internal)?.brief;
            cli_prompt = message("cli");
            let brief_labels = if en {
                [("Project goal", &brief.goal), ("Project rules", &brief.rules)]
            } else {
                [("Mục tiêu của dự án", &brief.goal), ("Quy tắc của dự án", &brief.rules)]
            };
            for (label, text) in brief_labels {
                if !text.trim().is_empty() {
                    cli_prompt.push_str(&format!("\n{}: {}", label, text.trim()));
                }
            }
        }
        let bare = ProjectContextSnapshot { project_dir: project.clone(), ..Default::default() };
        let short = |note: &str, images: &[String]| {
            context::build_switch_prompt_for_lang(lang, &target_ai, &mode, "mcp", &bare, None, None, &[], &[], None, note, images, Some(task.id))
        };
        let in_task = match (instruction.is_empty(), images.is_empty()) {
            (true, true) => String::new(),
            (_, true) => {
                if en {
                    format!("is in nextSteps of task #{}.", task.id)
                } else {
                    format!("nằm trong nextSteps của task #{}.", task.id)
                }
            }
            (_, false) => {
                if en {
                    format!("is in nextSteps of task #{}, attached images are in filesChanged.", task.id)
                } else {
                    format!("nằm trong nextSteps của task #{}, ảnh đính kèm ở filesChanged.", task.id)
                }
            }
        };
        let messages = [prompt.clone(), short(instruction, &images), short(&in_task, &[])];
        let handoff = Handoff {
            cfg: &cfg,
            project: &project,
            target_ai: &target_ai,
            prompt: &prompt,
            messages: &messages,
            cli_prompt: &cli_prompt,
            cli_instruction: next_steps,
            auto_approve: flag(body, "autoApprove").unwrap_or(false),
            task_id: task.id,
        };

        let mut attempts: Vec<Value> = Vec::new();
        let (mut used, mut unsure, mut refused, mut order) = (None, None, None, order);
        if picked_chat && order.iter().any(|channel| channel == "app") {
            let title = match text(body, "chatTitle") {
                "" => {
                    if en { "selected".to_string() } else { "đã chọn".to_string() }
                }
                title => format!("“{}”", title),
            };
            match self.send_to_chat(&handoff, chat, &title) {
                Ok(message) => {
                    attempts.push(json!({ "channel": "chat", "ok": true, "reason": if en { "sent" } else { "đã gửi" } }));
                    used = Some(("chat", message));
                }
                Err(Unsent::Unsure(reason)) => {
                    let reason = localize(lang, &reason);
                    attempts.push(json!({ "channel": "chat", "ok": false, "reason": reason }));
                    unsure = Some(if en {
                        format!("Delivery to chat {} is uncertain: {}. Check that chat before sending again.", title, reason)
                    } else {
                        format!("Chưa chắc lời nhắn đã tới chat {}: {}. Hãy xem chat đó trước khi gửi lại.", title, reason)
                    });
                }
                Err(Unsent::No(reason)) => {
                    let reason = localize(lang, &reason);
                    attempts.push(json!({ "channel": "chat", "ok": false, "reason": reason }));
                    refused = Some(if en {
                        format!("Could not send to chat {}: {}.", title, reason)
                    } else {
                        format!("Chưa gửi được vào chat {}: {}.", title, reason)
                    });
                }
            }
            // The user wants it in this chat: pasting it there is the way out, not a run in the background.
            order = if refused.is_none() { Vec::new() } else { vec!["app".to_string()] };
        }
        for channel in &order {
            let opened = match channel.as_str() {
                "app" => self.open_app(&handoff, new_chat),
                _ => self.run_cli(&handoff, attempts.is_empty()),
            };
            match opened {
                Ok(message) => {
                    attempts.push(json!({ "channel": channel, "ok": true, "reason": if en { "opened" } else { "đã mở" } }));
                    used = Some((channel.as_str(), message));
                    break;
                }
                Err(reason) => attempts.push(json!({ "channel": channel, "ok": false, "reason": localize(lang, &reason) })),
            }
        }
        let message = match (&used, &unsure) {
            (Some((_, message)), _) | (None, Some(message)) => message.clone(),
            (None, None) => self.report_no_channel(&handoff, &attempts)?,
        };
        let message = refused.map_or(message.clone(), |refused| format!("{} {}", refused, message));
        let used = used.map(|(channel, _)| channel);
        Ok(json!({
            "ok": used.is_some(),
            "unsure": unsure.is_some(),
            "usedChannel": used,
            "attempts": attempts,
            "taskId": task.id,
            "prompt": prompt,
            "message": message,
            "pipelineStarted": used == Some("cli"),
            "skippedImages": skipped,
        }))
    }

    fn open_app(&self, handoff: &Handoff, new_chat: bool) -> Result<String, String> {
        let en = handoff.cfg.language == "en";
        self.scan_channels_once();
        let tools = self.pipeline.snapshot().tools;
        let channel = router::channels(&tools).into_iter().find(|c| c.id == handoff.target_ai);
        let Some((app, target)) = channel.and_then(|c| c.app.target.clone().map(|target| (c.app, target))) else {
            return Err(if en { "not installed".to_string() } else { "không có trên máy".to_string() });
        };
        self.copy(handoff.prompt).map_err(|e| {
            if en { format!("clipboard error: {}", localize("en", &e)) } else { format!("lỗi clipboard: {}", e) }
        })?;
        if new_chat && self.opens_new_chat(handoff.target_ai) {
            let link = new_chat_link(handoff.target_ai, handoff.project, handoff.messages);
            if link.is_some_and(|link| router::open_link(&link).is_ok()) {
                return Ok(if en {
                    format!(
                        "Opened a new chat in {} with the prompt pre-filled: review and press Enter. If the input box is empty, press Ctrl+V.",
                        app.label
                    )
                } else {
                    format!(
                        "Đã mở chat mới trong {} với lời nhắn điền sẵn: xem lại rồi bấm Enter. Nếu ô chat còn trống, bấm Ctrl+V.",
                        app.label
                    )
                });
            }
        }
        router::launch_app_target(&target)?;
        Ok(if en {
            format!("Opened {} & copied the handoff prompt — press Ctrl+V + Enter", app.label)
        } else {
            format!("Đã mở {} & chép sẵn lời nhắn bàn giao — bấm Ctrl+V + Enter", app.label)
        })
    }

    /// Put the message into a chat of the user, and show that chat.
    fn send_to_chat(&self, handoff: &Handoff, chat: &str, title: &str) -> Result<String, Unsent> {
        let en = handoff.cfg.language == "en";
        let fits = |message: &&String| message.encode_utf16().count() <= MAX_MESSAGE_CHARS;
        let message = handoff.messages.iter().find(fits).ok_or_else(|| {
            Unsent::No(if en { "message is too long".to_string() } else { "lời nhắn quá dài".to_string() })
        })?;
        let started = Instant::now();
        let sent = match handoff.target_ai {
            "chatgpt" => match self.codex() {
                Some(codex) => codex.send(chat, message),
                None => Err(Unsent::No(if en {
                    "Codex not found on this machine".to_string()
                } else {
                    "không thấy Codex trên máy".to_string()
                })),
            },
            _ => self.courier().send(chat, message),
        };
        let problem = match &sent {
            Ok(()) => None,
            Err(Unsent::No(reason) | Unsent::Unsure(reason)) => Some(reason),
        };
        self.log(&match problem {
            None => format!("Đã gửi task #{} vào chat {} ({}).", handoff.task_id, title, handoff.target_ai),
            Some(reason) => format!("Lỗi: task #{} vào chat {} ({}): {}.", handoff.task_id, title, handoff.target_ai, reason),
        });
        let audit = append_audit_event(
            &self.data_dir,
            &json!({
                "ts": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                "tool": "send_to_chat",
                "ok": sent.is_ok(),
                "durationMs": started.elapsed().as_millis() as u64,
                "error": problem,
                "args": { "ai": handoff.target_ai, "chat": chat, "taskId": handoff.task_id, "projectDir": handoff.project },
            }),
        );
        if let Err(problem) = audit {
            self.log(&format!("Lỗi: {}", problem));
        }
        sent?;

        Ok(if handoff.target_ai == "chatgpt" {
            // Codex takes a message up only in an open chat.
            match self.opens_new_chat("chatgpt") && router::open_link(&codex_chat_link(chat)).is_ok() {
                true if en => format!("Sent to chat {} and opened it. Codex starts in a few seconds, or after its current turn finishes.", title),
                true => format!("Đã gửi vào chat {} và mở chat đó. Codex tự bắt đầu sau vài giây, hoặc khi làm xong lượt đang chạy.", title),
                false if en => format!("Sent to chat {}. Codex starts when you open that chat.", title),
                false => format!("Đã gửi vào chat {}. Codex bắt đầu khi bạn mở chat đó.", title),
            }
        } else {
            if !self.headless {
                self.show_antigravity();
            }
            if en {
                format!("Sent to chat {} in Antigravity.", title)
            } else {
                format!("Đã gửi vào chat {} trong Antigravity.", title)
            }
        })
    }

    /// It is running, so starting it again brings its window to the front.
    fn show_antigravity(&self) {
        let channel = router::channels(&[]).into_iter().find(|c| c.id == "gemini");
        if let Some(target) = channel.filter(|c| c.app.label == "Antigravity").and_then(|c| c.app.target) {
            let _ = router::launch_app_target(&target);
        }
    }

    /// Run the AI's CLI on the handoff's own task, so that its result lands there.
    fn run_cli(&self, handoff: &Handoff, first_choice: bool) -> Result<String, String> {
        let cli = match handoff.target_ai {
            "chatgpt" => "codex",
            other => other,
        };
        let request = StartPipelineRequest {
            working_dir: handoff.project.to_string(),
            goal: handoff.cli_prompt.to_string(),
            steps: vec![PipelineStepInput { ai: cli.to_string(), instruction: handoff.cli_instruction.to_string() }],
            max_steps: Some(1),
            step_timeout_sec: Some(MAX_STEP_TIMEOUT_SEC),
            auto_approve: Some(handoff.auto_approve),
            project_dir: handoff.project.to_string(),
            task_id: Some(handoff.task_id),
            language: handoff.cfg.language.clone(),
        };
        self.pipeline
            .start(request, &handoff.cfg.allowed_roots(), &handoff.cfg.denied_paths)
            .map_err(|(_, reason)| reason)?;
        let tools = self.pipeline.snapshot().tools;
        let label = tools.iter().find(|t| t.id == cli).map_or(cli, |t| t.name.as_str());
        let en = handoff.cfg.language == "en";
        Ok(match (first_choice, en) {
            (true, true) => format!("Running {} in background...", label),
            (true, false) => format!("Đang chạy ngầm {}...", label),
            (false, true) => format!("Could not open App — switched to running {} in background.", label),
            (false, false) => format!("Không mở được App — đã chuyển sang chạy ngầm {}.", label),
        })
    }

    /// Nobody received the handoff: close its task with the reasons and leave the message to paste.
    fn report_no_channel(&self, handoff: &Handoff, attempts: &[Value]) -> Result<String, ApiError> {
        let en = handoff.cfg.language == "en";
        let reasons: Vec<String> =
            attempts.iter().map(|a| format!("{}: {}", text(a, "channel"), text(a, "reason"))).collect();
        let note = if en {
            format!("Could not open any channel. {}", reasons.join("; "))
        } else {
            format!("Không mở được kênh nào. {}", reasons.join("; "))
        };
        self.hub.end_task(handoff.task_id, "app", Ending::Failed, &note).map_err(internal)?;
        let tried_cli = attempts.iter().any(|attempt| attempt["channel"] == "cli");
        let tried = match (tried_cli, en) {
            (true, true) => "App or CLI",
            (true, false) => "App hoặc CLI",
            (false, _) => "App",
        };
        Ok(match (self.copy(handoff.prompt), en) {
            (Ok(()), true) => format!("Could not open {} — prompt copied to clipboard for manual paste.", tried),
            (Ok(()), false) => format!("Không mở được {} — đã chép sẵn lời nhắn vào clipboard để bạn dán thủ công.", tried),
            (Err(_), true) => format!("Could not open {}. Click “Copy prompt again” to paste manually.", tried),
            (Err(_), false) => format!("Không mở được {}. Bấm “Chép lại lời nhắn” để dán thủ công.", tried),
        })
    }

    fn copy(&self, message: &str) -> Result<(), String> {
        if self.headless {
            return Err("không dùng clipboard khi chạy với --headless".to_string());
        }
        router::copy_to_clipboard(message)
    }
}
