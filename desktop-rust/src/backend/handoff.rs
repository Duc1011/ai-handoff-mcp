//! Handing the project over to another AI: one task, one message, first channel that opens.

use super::api::{flag, list, order, text};
use super::{internal, ApiError, ApiResult, Backend};
use crate::context;
use crate::env_config::EnvConfig;
use crate::hub::{CreateTaskInput, Ending};
use crate::pipeline::{PipelineStepInput, StartPipelineRequest, MAX_STEP_TIMEOUT_SEC};
use crate::project::folder_name;
use crate::router;
use serde_json::{json, Value};
use std::sync::Arc;

struct Handoff<'a> {
    cfg: &'a EnvConfig,
    project: &'a str,
    target_ai: &'a str,
    prompt: &'a str,
    cli_prompt: &'a str,
    cli_instruction: &'a str,
    auto_approve: bool,
    task_id: u64,
}

impl Backend {
    pub(super) fn hand_off(self: &Arc<Self>, body: &Value) -> ApiResult {
        let (cfg, project) = self.open_project()?;
        let target_ai = text(body, "targetAi").to_lowercase();
        if !matches!(target_ai.as_str(), "claude" | "chatgpt" | "gemini") {
            return Err((400, "targetAi phải là claude, chatgpt hoặc gemini.".to_string()));
        }
        let mode = match text(body, "mode").to_lowercase() {
            mode if mode.is_empty() => "review".to_string(),
            mode => mode,
        };
        let mode_label = context::mode_label_vi(&mode);
        let instruction = match text(body, "instruction") {
            "" => text(body, "note"),
            given => given,
        };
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
        let summary_done = [checkpoint.summary.as_str(), instruction]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .map_or_else(|| format!("Auto-context ({} file)", snapshot.changed_files.len()), str::to_string);
        let changed = snapshot.changed_files.iter().take(15).map(|f| f.path.clone());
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
            context::build_switch_prompt(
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
            for (label, text) in [("Mục tiêu của dự án", &brief.goal), ("Quy tắc của dự án", &brief.rules)] {
                if !text.trim().is_empty() {
                    cli_prompt.push_str(&format!("\n{}: {}", label, text.trim()));
                }
            }
        }
        let handoff = Handoff {
            cfg: &cfg,
            project: &project,
            target_ai: &target_ai,
            prompt: &prompt,
            cli_prompt: &cli_prompt,
            cli_instruction: next_steps,
            auto_approve: flag(body, "autoApprove").unwrap_or(false),
            task_id: task.id,
        };

        let mut attempts: Vec<Value> = Vec::new();
        let mut used = None;
        for channel in &order {
            let opened = match channel.as_str() {
                "app" => self.open_app(&handoff),
                _ => self.run_cli(&handoff, attempts.is_empty()),
            };
            match opened {
                Ok(message) => {
                    attempts.push(json!({ "channel": channel, "ok": true, "reason": "đã mở" }));
                    used = Some((channel.as_str(), message));
                    break;
                }
                Err(reason) => attempts.push(json!({ "channel": channel, "ok": false, "reason": reason })),
            }
        }
        let message = match &used {
            Some((_, message)) => message.clone(),
            None => self.report_no_channel(&handoff, &attempts)?,
        };
        let used = used.map(|(channel, _)| channel);
        Ok(json!({
            "ok": used.is_some(),
            "usedChannel": used,
            "attempts": attempts,
            "taskId": task.id,
            "prompt": prompt,
            "message": message,
            "pipelineStarted": used == Some("cli"),
            "skippedImages": skipped,
        }))
    }

    fn open_app(&self, handoff: &Handoff) -> Result<String, String> {
        if !self.lock().channels_scanned {
            self.scan_channels();
        }
        let tools = self.pipeline.snapshot().tools;
        let channel = router::channels(&tools).into_iter().find(|c| c.id == handoff.target_ai);
        let Some((app, target)) = channel.and_then(|c| c.app.target.clone().map(|target| (c.app, target))) else {
            return Err("không có trên máy".to_string());
        };
        self.copy(handoff.prompt).map_err(|e| format!("lỗi clipboard: {}", e))?;
        router::launch_app_target(&target)?;
        Ok(format!("Đã mở {} & chép sẵn lời nhắn bàn giao — bấm Ctrl+V + Enter", app.label))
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
        };
        self.pipeline
            .start(request, &handoff.cfg.allowed_roots(), &handoff.cfg.denied_paths)
            .map_err(|(_, reason)| reason)?;
        let tools = self.pipeline.snapshot().tools;
        let label = tools.iter().find(|t| t.id == cli).map_or(cli, |t| t.name.as_str());
        Ok(match first_choice {
            true => format!("Đang chạy ngầm {}...", label),
            false => format!("Không mở được App — đã chuyển sang chạy ngầm {}.", label),
        })
    }

    /// Nobody received the handoff: close its task with the reasons and leave the message to paste.
    fn report_no_channel(&self, handoff: &Handoff, attempts: &[Value]) -> Result<String, ApiError> {
        let reasons: Vec<String> =
            attempts.iter().map(|a| format!("{}: {}", text(a, "channel"), text(a, "reason"))).collect();
        let note = format!("Không mở được kênh nào. {}", reasons.join("; "));
        self.hub.end_task(handoff.task_id, "app", Ending::Failed, &note).map_err(internal)?;
        Ok(match self.copy(handoff.prompt) {
            Ok(()) => "Không mở được App hoặc CLI — đã chép sẵn lời nhắn vào clipboard để bạn dán thủ công.".to_string(),
            Err(_) => "Không mở được App hoặc CLI. Bấm “Chép lại lời nhắn” để dán thủ công.".to_string(),
        })
    }

    fn copy(&self, message: &str) -> Result<(), String> {
        if self.headless {
            return Err("không dùng clipboard khi chạy với --headless".to_string());
        }
        router::copy_to_clipboard(message)
    }
}
