use crate::backend::{hide_window, kill_process_tree};
use crate::env_config::{clean_path_str, home_dir, normalize_key};
use crate::hub::{append_audit_event, CreateTaskInput, HubStore};
use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const MAX_PIPELINE_LOG_LINES: usize = 500;
const MAX_OUTPUT_CAPTURE_BYTES: usize = 65_536;
const MAX_SUMMARY_CHARS: usize = 1_500;
pub const DEFAULT_MAX_STEPS: usize = 5;
pub const MIN_MAX_STEPS: usize = 1;
pub const MAX_MAX_STEPS: usize = 10;
pub const DEFAULT_STEP_TIMEOUT_SEC: u64 = 300;
pub const MIN_STEP_TIMEOUT_SEC: u64 = 30;
pub const MAX_STEP_TIMEOUT_SEC: u64 = 1_800;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CliToolInfo {
    pub id: String,
    pub name: String,
    pub found: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineStepInput {
    pub ai: String,
    #[serde(default)]
    pub instruction: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartPipelineRequest {
    pub working_dir: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub steps: Vec<PipelineStepInput>,
    #[serde(default)]
    pub max_steps: Option<usize>,
    #[serde(default)]
    pub step_timeout_sec: Option<u64>,
    #[serde(default)]
    pub auto_approve: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineStepState {
    pub index: usize,
    pub ai: String,
    pub instruction: String,
    pub status: String,
    pub task_id: Option<u64>,
    pub summary: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineState {
    pub status: String,
    pub run_id: Option<String>,
    pub working_dir: String,
    pub goal: String,
    pub auto_approve: bool,
    pub max_steps: usize,
    pub step_timeout_sec: u64,
    pub current_step_index: Option<usize>,
    pub total_steps: usize,
    pub steps: Vec<PipelineStepState>,
    pub logs: Vec<String>,
    pub error: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

impl Default for PipelineState {
    fn default() -> Self {
        Self {
            status: "idle".to_string(),
            run_id: None,
            working_dir: String::new(),
            goal: String::new(),
            auto_approve: false,
            max_steps: DEFAULT_MAX_STEPS,
            step_timeout_sec: DEFAULT_STEP_TIMEOUT_SEC,
            current_step_index: None,
            total_steps: 0,
            steps: Vec::new(),
            logs: Vec::new(),
            error: None,
            started_at: None,
            finished_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliPayload {
    pub tools: Vec<CliToolInfo>,
    pub pipeline: PipelineState,
}

struct PipelineInner {
    tools: Vec<CliToolInfo>,
    state: PipelineState,
    log_ring: VecDeque<String>,
    cancel_requested: bool,
    active_pid: Option<u32>,
    active_run_id: Option<String>,
}

impl PipelineInner {
    fn new(tools: Vec<CliToolInfo>) -> Self {
        Self {
            tools,
            state: PipelineState::default(),
            log_ring: VecDeque::with_capacity(MAX_PIPELINE_LOG_LINES),
            cancel_requested: false,
            active_pid: None,
            active_run_id: None,
        }
    }

    fn push_log(&mut self, line: &str) {
        let cleaned = strip_ansi(line).trim_end().to_string();
        if cleaned.is_empty() {
            return;
        }
        let stamp = Local::now().format("%H:%M:%S");
        self.log_ring.push_back(format!("[{}] {}", stamp, cleaned));
        while self.log_ring.len() > MAX_PIPELINE_LOG_LINES {
            self.log_ring.pop_front();
        }
        self.state.logs = self.log_ring.iter().cloned().collect();
    }

    fn clear_logs(&mut self) {
        self.log_ring.clear();
        self.state.logs.clear();
    }
}

pub struct PipelineManager {
    data_dir: PathBuf,
    hub: Arc<Mutex<HubStore>>,
    inner: Arc<Mutex<PipelineInner>>,
}

impl PipelineManager {
    pub fn new(data_dir: PathBuf, hub: Arc<Mutex<HubStore>>) -> Self {
        let tools = detect_all_clis();
        Self {
            data_dir,
            hub,
            inner: Arc::new(Mutex::new(PipelineInner::new(tools))),
        }
    }

    pub fn snapshot(&self) -> CliPayload {
        let inner = self.inner.lock().unwrap();
        CliPayload {
            tools: inner.tools.clone(),
            pipeline: inner.state.clone(),
        }
    }

    pub fn refresh_tools(&self) -> Vec<CliToolInfo> {
        let tools = detect_all_clis();
        let mut inner = self.inner.lock().unwrap();
        inner.tools = tools.clone();
        tools
    }

    pub fn clear(&self) -> Result<PipelineState, (u16, String)> {
        let mut inner = self.inner.lock().unwrap();
        if inner.state.status == "running" {
            return Err((
                409,
                "Pipeline đang chạy. Vui lòng dừng trước khi xóa log.".to_string(),
            ));
        }
        inner.clear_logs();
        inner.state = PipelineState::default();
        inner.cancel_requested = false;
        inner.active_pid = None;
        inner.active_run_id = None;
        Ok(inner.state.clone())
    }

    pub fn stop(&self) -> PipelineState {
        let pid_to_kill = {
            let mut inner = self.inner.lock().unwrap();
            if inner.state.status != "running" {
                return inner.state.clone();
            }
            inner.cancel_requested = true;
            inner.state.status = "cancelled".to_string();
            inner.state.error = Some("Đã dừng khẩn cấp theo yêu cầu người dùng.".to_string());
            inner.state.finished_at = Some(now_iso());
            if let Some(idx) = inner.state.current_step_index {
                if let Some(step) = inner.state.steps.get_mut(idx) {
                    if step.status == "running" || step.status == "pending" {
                        step.status = "cancelled".to_string();
                        step.finished_at = Some(now_iso());
                    }
                }
            }
            inner.push_log("[STOP] Đang hủy pipeline và kết thúc tiến trình con...");
            inner.active_pid.take()
        };

        if let Some(pid) = pid_to_kill {
            kill_process_tree(pid);
        }

        let inner = self.inner.lock().unwrap();
        inner.state.clone()
    }

    pub fn start(
        &self,
        req: StartPipelineRequest,
        allowed_roots: &[String],
        denied_paths: &[String],
    ) -> Result<PipelineState, (u16, String)> {
        let working_dir = validate_working_dir(&req.working_dir, allowed_roots, denied_paths)
            .map_err(|msg| (400, msg))?;

        let goal = req.goal.trim().to_string();
        if goal.is_empty() {
            return Err((400, "Vui lòng nhập mục tiêu tổng thể (goal).".to_string()));
        }

        let max_steps = clamp_max_steps(req.max_steps);
        let step_timeout_sec = clamp_step_timeout_sec(req.step_timeout_sec);
        let auto_approve = req.auto_approve.unwrap_or(false);

        let normalized_steps: Vec<(String, String)> = req
            .steps
            .into_iter()
            .map(|s| (s.ai.trim().to_lowercase(), s.instruction.trim().to_string()))
            .filter(|(ai, _)| !ai.is_empty())
            .take(max_steps)
            .collect();

        if normalized_steps.is_empty() {
            return Err((400, "Cần ít nhất 1 bước hợp lệ trong pipeline.".to_string()));
        }

        for (ai, _) in &normalized_steps {
            if !matches!(ai.as_str(), "claude" | "codex" | "gemini") {
                return Err((
                    400,
                    format!("CLI không được hỗ trợ: '{}'. Chỉ hỗ trợ claude, codex, gemini.", ai),
                ));
            }
        }

        // Refresh tools once before launching so missing binaries fail fast with clear error.
        let tools = self.refresh_tools();
        for (ai, _) in &normalized_steps {
            let found = tools.iter().find(|t| &t.id == ai && t.found);
            if found.is_none() {
                return Err((
                    400,
                    format!(
                        "Không tìm thấy '{}' CLI trên máy. Vui lòng cài đặt rồi bấm Quét lại CLI.",
                        ai
                    ),
                ));
            }
        }

        let run_id = format!("run-{}", Utc::now().format("%Y%m%d-%H%M%S-%3f"));
        let now = now_iso();
        let total_steps = normalized_steps.len();
        let steps_state: Vec<PipelineStepState> = normalized_steps
            .iter()
            .enumerate()
            .map(|(idx, (ai, instruction))| PipelineStepState {
                index: idx + 1,
                ai: ai.clone(),
                instruction: instruction.clone(),
                status: "pending".to_string(),
                task_id: None,
                summary: String::new(),
                started_at: None,
                finished_at: None,
                exit_code: None,
            })
            .collect();

        let initial_state = {
            let mut inner = self.inner.lock().unwrap();
            if inner.state.status == "running" {
                return Err((
                    409,
                    "Một pipeline khác đang chạy. Vui lòng đợi hoặc bấm Dừng khẩn cấp."
                        .to_string(),
                ));
            }
            inner.cancel_requested = false;
            inner.active_pid = None;
            inner.active_run_id = Some(run_id.clone());
            inner.clear_logs();
            inner.state = PipelineState {
                status: "running".to_string(),
                run_id: Some(run_id.clone()),
                working_dir: working_dir.to_string_lossy().to_string(),
                goal: goal.clone(),
                auto_approve,
                max_steps,
                step_timeout_sec,
                current_step_index: Some(0),
                total_steps,
                steps: steps_state,
                logs: Vec::new(),
                error: None,
                started_at: Some(now),
                finished_at: None,
            };
            inner.push_log(&format!(
                "[START] {} | {} bước | timeout {}s/bước | autoApprove={} | cwd={}",
                run_id,
                total_steps,
                step_timeout_sec,
                auto_approve,
                working_dir.display()
            ));
            inner.state.clone()
        };

        let inner_arc = Arc::clone(&self.inner);
        let hub_arc = Arc::clone(&self.hub);
        let data_dir = self.data_dir.clone();

        thread::spawn(move || {
            run_pipeline_worker(
                inner_arc,
                hub_arc,
                data_dir,
                run_id,
                working_dir,
                goal,
                normalized_steps,
                tools,
                step_timeout_sec,
                auto_approve,
            );
        });

        Ok(initial_state)
    }
}

fn run_pipeline_worker(
    inner_arc: Arc<Mutex<PipelineInner>>,
    hub_arc: Arc<Mutex<HubStore>>,
    data_dir: PathBuf,
    run_id: String,
    working_dir: PathBuf,
    goal: String,
    steps: Vec<(String, String)>,
    tools: Vec<CliToolInfo>,
    step_timeout_sec: u64,
    auto_approve: bool,
) {
    let total = steps.len();
    let mut previous_ai: Option<String> = None;
    let mut previous_summary: Option<String> = None;

    for (idx, (ai, instruction)) in steps.into_iter().enumerate() {
        let step_num = idx + 1;
        let tag = format!("[STEP {}/{} · {}]", step_num, total, ai.to_uppercase());

        // Check cancellation before starting step
        {
            let mut inner = inner_arc.lock().unwrap();
            if inner.cancel_requested || inner.active_run_id.as_deref() != Some(&run_id) {
                if let Some(st) = inner.state.steps.get_mut(idx) {
                    st.status = "cancelled".to_string();
                    st.finished_at = Some(now_iso());
                }
                inner.state.status = "cancelled".to_string();
                inner.state.finished_at = Some(now_iso());
                inner.active_pid = None;
                inner.push_log(&format!("{} Đã hủy trước khi bắt đầu bước.", tag));
                return;
            }
            inner.state.current_step_index = Some(idx);
            if let Some(st) = inner.state.steps.get_mut(idx) {
                st.status = "running".to_string();
                st.started_at = Some(now_iso());
            }
            inner.push_log(&format!("{} Bắt đầu thực thi...", tag));
        }

        let Some(tool) = tools.iter().find(|t| &t.id == &ai && t.found).cloned() else {
            let msg = format!("Không tìm thấy CLI '{}'", ai);
            mark_step_failed(&inner_arc, &run_id, idx, None, &msg);
            return;
        };

        // Create & claim Hub task
        let task_title = format!(
            "[CLI {}/{}] {}",
            step_num,
            total,
            truncate_chars(&goal, 70)
        );
        let from_ai = previous_ai.clone().unwrap_or_else(|| "user".to_string());
        let task_id = {
            let hub = hub_arc.lock().unwrap();
            match hub.create_task(CreateTaskInput {
                title: task_title,
                from_ai: Some(from_ai.clone()),
                to_ai: Some(ai.clone()),
                summary_done: previous_summary.clone(),
                files_changed: Vec::new(),
                next_steps: if instruction.is_empty() {
                    Some(goal.clone())
                } else {
                    Some(instruction.clone())
                },
                open_questions: None,
                priority: Some("normal".to_string()),
            }) {
                Ok(t) => {
                    let _ = hub.claim_task(t.id, &ai);
                    Some(t.id)
                }
                Err(err) => {
                    let mut inner = inner_arc.lock().unwrap();
                    inner.push_log(&format!("{} Cảnh báo Hub: {}", tag, err));
                    None
                }
            }
        };

        if let Some(tid) = task_id {
            let mut inner = inner_arc.lock().unwrap();
            if let Some(st) = inner.state.steps.get_mut(idx) {
                st.task_id = Some(tid);
            }
            inner.push_log(&format!("{} Đã tạo & nhận Hub task #{}", tag, tid));
        }

        let prompt = build_step_prompt(
            &goal,
            step_num,
            total,
            &ai,
            &instruction,
            previous_ai.as_deref(),
            previous_summary.as_deref(),
            &working_dir.to_string_lossy(),
        );

        let codex_out_file = if ai == "codex" {
            Some(std::env::temp_dir().join(format!(
                "ai_handoff_codex_{}_{}.txt",
                run_id, step_num
            )))
        } else {
            None
        };

        let mut cmd = build_cli_command(
            &tool,
            &working_dir,
            auto_approve,
            codex_out_file.as_deref(),
        );
        cmd.current_dir(&working_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_window(&mut cmd);

        let step_started = Instant::now();
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                let msg = format!("Không thể khởi chạy {} CLI: {}", ai, err);
                if let Some(tid) = task_id {
                    let hub = hub_arc.lock().unwrap();
                    let _ = hub.add_task_note(tid, &ai, &msg);
                }
                let _ = append_audit_event(
                    &data_dir,
                    &serde_json::json!({
                        "ts": now_iso(),
                        "tool": "pipeline_step",
                        "ok": false,
                        "durationMs": step_started.elapsed().as_millis() as u64,
                        "error": msg,
                        "args": {
                            "runId": run_id,
                            "step": step_num,
                            "total": total,
                            "ai": ai,
                            "taskId": task_id,
                            "workingDir": working_dir.to_string_lossy(),
                        }
                    }),
                );
                mark_step_failed(&inner_arc, &run_id, idx, None, &msg);
                return;
            }
        };

        let pid = child.id();
        {
            let mut inner = inner_arc.lock().unwrap();
            if inner.cancel_requested || inner.active_run_id.as_deref() != Some(&run_id) {
                drop(inner);
                kill_process_tree(pid);
                if let Some(tid) = task_id {
                    let hub = hub_arc.lock().unwrap();
                    let _ = hub.add_task_note(tid, &ai, "Cancelled before sending prompt");
                }
                return;
            }
            inner.active_pid = Some(pid);
        }

        // Write prompt via stdin in a helper thread to avoid pipe deadlocks on large prompts.
        if let Some(mut stdin) = child.stdin.take() {
            let prompt_bytes = prompt.into_bytes();
            thread::spawn(move || {
                let _ = stdin.write_all(&prompt_bytes);
                let _ = stdin.flush();
                drop(stdin);
            });
        }

        let captured_stdout = Arc::new(Mutex::new(Vec::<u8>::new()));
        let captured_stderr = Arc::new(Mutex::new(Vec::<u8>::new()));

        let out_handle = child.stdout.take().map(|out| {
            let inner_c = Arc::clone(&inner_arc);
            let buf_c = Arc::clone(&captured_stdout);
            let tag_c = tag.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(out);
                let mut raw = Vec::new();
                while let Ok(n) = reader.read_until(b'\n', &mut raw) {
                    if n == 0 {
                        break;
                    }
                    let line = String::from_utf8_lossy(&raw).to_string();
                    raw.clear();
                    append_capped_bytes(&buf_c, line.as_bytes(), MAX_OUTPUT_CAPTURE_BYTES);
                    let mut inner = inner_c.lock().unwrap();
                    inner.push_log(&format!("{} {}", tag_c, line));
                }
            })
        });

        let err_handle = child.stderr.take().map(|err| {
            let inner_c = Arc::clone(&inner_arc);
            let buf_c = Arc::clone(&captured_stderr);
            let tag_c = tag.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(err);
                let mut raw = Vec::new();
                while let Ok(n) = reader.read_until(b'\n', &mut raw) {
                    if n == 0 {
                        break;
                    }
                    let line = String::from_utf8_lossy(&raw).to_string();
                    raw.clear();
                    append_capped_bytes(&buf_c, line.as_bytes(), MAX_OUTPUT_CAPTURE_BYTES);
                    let mut inner = inner_c.lock().unwrap();
                    inner.push_log(&format!("{} [stderr] {}", tag_c, line));
                }
            })
        });

        let deadline = step_started + Duration::from_secs(step_timeout_sec);
        let mut timed_out = false;
        let mut cancelled = false;
        let mut exit_code: Option<i32> = None;

        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_code = status.code();
                    break;
                }
                Ok(None) => {
                    let should_cancel = {
                        let inner = inner_arc.lock().unwrap();
                        inner.cancel_requested || inner.active_run_id.as_deref() != Some(&run_id)
                    };
                    if should_cancel {
                        cancelled = true;
                        kill_process_tree(pid);
                        let _ = child.wait();
                        break;
                    }
                    if Instant::now() >= deadline {
                        timed_out = true;
                        kill_process_tree(pid);
                        let _ = child.wait();
                        break;
                    }
                    thread::sleep(Duration::from_millis(150));
                }
                Err(err) => {
                    let mut inner = inner_arc.lock().unwrap();
                    inner.push_log(&format!("{} Lỗi theo dõi tiến trình: {}", tag, err));
                    break;
                }
            }
        }

        {
            let mut inner = inner_arc.lock().unwrap();
            if inner.active_pid == Some(pid) {
                inner.active_pid = None;
            }
        }

        if let Some(h) = out_handle {
            let _ = h.join();
        }
        if let Some(h) = err_handle {
            let _ = h.join();
        }

        let duration_ms = step_started.elapsed().as_millis() as u64;

        let stdout_text = {
            let guard = captured_stdout.lock().unwrap();
            strip_ansi(&String::from_utf8_lossy(&guard))
        };
        let stderr_text = {
            let guard = captured_stderr.lock().unwrap();
            strip_ansi(&String::from_utf8_lossy(&guard))
        };

        let codex_file_summary = codex_out_file.as_ref().and_then(|p| {
            let content = fs::read_to_string(p).ok();
            let _ = fs::remove_file(p);
            content.map(|s| strip_ansi(&s).trim().to_string()).filter(|s| !s.is_empty())
        });

        let raw_summary = if let Some(s) = codex_file_summary {
            s
        } else if !stdout_text.trim().is_empty() {
            stdout_text.trim().to_string()
        } else {
            stderr_text.trim().to_string()
        };
        let summary = trim_tail_chars(&raw_summary, MAX_SUMMARY_CHARS);

        if cancelled {
            if let Some(tid) = task_id {
                let hub = hub_arc.lock().unwrap();
                let _ = hub.add_task_note(tid, &ai, "Pipeline đã bị dừng khẩn cấp (cancelled).");
            }
            let _ = append_audit_event(
                &data_dir,
                &serde_json::json!({
                    "ts": now_iso(),
                    "tool": "pipeline_step",
                    "ok": false,
                    "durationMs": duration_ms,
                    "error": "cancelled",
                    "args": {
                        "runId": run_id,
                        "step": step_num,
                        "total": total,
                        "ai": ai,
                        "taskId": task_id,
                        "workingDir": working_dir.to_string_lossy(),
                    }
                }),
            );
            let mut inner = inner_arc.lock().unwrap();
            if inner.active_run_id.as_deref() == Some(&run_id) {
                if let Some(st) = inner.state.steps.get_mut(idx) {
                    st.status = "cancelled".to_string();
                    st.finished_at = Some(now_iso());
                    st.exit_code = exit_code;
                    st.summary = summary;
                }
                inner.state.status = "cancelled".to_string();
                inner.state.finished_at = Some(now_iso());
                inner.push_log(&format!("{} Đã dừng khẩn cấp.", tag));
            }
            return;
        }

        if timed_out {
            let msg = format!("Quá thời gian chờ ({}s) ở bước {}/{} ({}).", step_timeout_sec, step_num, total, ai);
            if let Some(tid) = task_id {
                let hub = hub_arc.lock().unwrap();
                let _ = hub.add_task_note(tid, &ai, &msg);
            }
            let _ = append_audit_event(
                &data_dir,
                &serde_json::json!({
                    "ts": now_iso(),
                    "tool": "pipeline_step",
                    "ok": false,
                    "durationMs": duration_ms,
                    "error": msg,
                    "args": {
                        "runId": run_id,
                        "step": step_num,
                        "total": total,
                        "ai": ai,
                        "taskId": task_id,
                        "workingDir": working_dir.to_string_lossy(),
                    }
                }),
            );
            mark_step_failed(&inner_arc, &run_id, idx, exit_code, &msg);
            return;
        }

        let succeeded = exit_code == Some(0);
        if succeeded {
            let final_summary = if summary.is_empty() {
                format!("{} đã hoàn thành bước {}/{} (exit 0).", ai, step_num, total)
            } else {
                summary.clone()
            };
            if let Some(tid) = task_id {
                let hub = hub_arc.lock().unwrap();
                let _ = hub.complete_task(tid, &ai, &final_summary, Vec::new());
            }
            let _ = append_audit_event(
                &data_dir,
                &serde_json::json!({
                    "ts": now_iso(),
                    "tool": "pipeline_step",
                    "ok": true,
                    "durationMs": duration_ms,
                    "args": {
                        "runId": run_id,
                        "step": step_num,
                        "total": total,
                        "ai": ai,
                        "taskId": task_id,
                        "exitCode": exit_code,
                        "workingDir": working_dir.to_string_lossy(),
                    }
                }),
            );
            {
                let mut inner = inner_arc.lock().unwrap();
                if let Some(st) = inner.state.steps.get_mut(idx) {
                    st.status = "done".to_string();
                    st.summary = final_summary.clone();
                    st.exit_code = exit_code;
                    st.finished_at = Some(now_iso());
                }
                inner.push_log(&format!(
                    "{} Hoàn thành (exit 0, {:.1}s).",
                    tag,
                    duration_ms as f64 / 1000.0
                ));
            }
            previous_ai = Some(ai);
            previous_summary = Some(final_summary);
        } else {
            let code_label = exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "?".to_string());
            let err_msg = if !summary.is_empty() {
                format!(
                    "Bước {}/{} ({}) thoát với mã {}: {}",
                    step_num,
                    total,
                    ai,
                    code_label,
                    truncate_chars(&summary, 280)
                )
            } else {
                format!("Bước {}/{} ({}) thoát với mã {}.", step_num, total, ai, code_label)
            };
            if let Some(tid) = task_id {
                let hub = hub_arc.lock().unwrap();
                let _ = hub.add_task_note(tid, &ai, &err_msg);
            }
            let _ = append_audit_event(
                &data_dir,
                &serde_json::json!({
                    "ts": now_iso(),
                    "tool": "pipeline_step",
                    "ok": false,
                    "durationMs": duration_ms,
                    "error": err_msg,
                    "args": {
                        "runId": run_id,
                        "step": step_num,
                        "total": total,
                        "ai": ai,
                        "taskId": task_id,
                        "exitCode": exit_code,
                        "workingDir": working_dir.to_string_lossy(),
                    }
                }),
            );
            mark_step_failed(&inner_arc, &run_id, idx, exit_code, &err_msg);
            return;
        }
    }

    let mut inner = inner_arc.lock().unwrap();
    if inner.active_run_id.as_deref() == Some(&run_id) && !inner.cancel_requested {
        inner.state.status = "done".to_string();
        inner.state.current_step_index = None;
        inner.state.finished_at = Some(now_iso());
        inner.push_log(&format!("[DONE] Pipeline {} hoàn thành tất cả {} bước.", run_id, total));
    }
}

fn mark_step_failed(
    inner_arc: &Arc<Mutex<PipelineInner>>,
    run_id: &str,
    idx: usize,
    exit_code: Option<i32>,
    msg: &str,
) {
    let mut inner = inner_arc.lock().unwrap();
    if inner.active_run_id.as_deref() != Some(run_id) {
        return;
    }
    if let Some(st) = inner.state.steps.get_mut(idx) {
        st.status = "failed".to_string();
        st.exit_code = exit_code;
        st.summary = msg.to_string();
        st.finished_at = Some(now_iso());
    }
    inner.state.status = "failed".to_string();
    inner.state.error = Some(msg.to_string());
    inner.state.finished_at = Some(now_iso());
    inner.active_pid = None;
    inner.push_log(&format!("[ERROR] {}", msg));
}

pub fn clamp_max_steps(val: Option<usize>) -> usize {
    val.unwrap_or(DEFAULT_MAX_STEPS)
        .clamp(MIN_MAX_STEPS, MAX_MAX_STEPS)
}

pub fn clamp_step_timeout_sec(val: Option<u64>) -> u64 {
    val.unwrap_or(DEFAULT_STEP_TIMEOUT_SEC)
        .clamp(MIN_STEP_TIMEOUT_SEC, MAX_STEP_TIMEOUT_SEC)
}

fn strip_windows_verbatim_prefix(path_str: &str) -> String {
    if cfg!(windows) {
        if let Some(rest) = path_str.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{}", rest);
        }
        if let Some(rest) = path_str.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    path_str.to_string()
}

fn normalize_for_boundary(p: &str) -> String {
    let stripped = strip_windows_verbatim_prefix(p);
    let cleaned = clean_path_str(&stripped);
    normalize_key(&cleaned)
}

fn is_path_within(target_norm: &str, base_norm: &str) -> bool {
    if target_norm.is_empty() || base_norm.is_empty() {
        return false;
    }
    if target_norm == base_norm {
        return true;
    }
    let sep = if cfg!(windows) { '\\' } else { '/' };
    let base_trimmed = base_norm.trim_end_matches(sep);
    if base_trimmed.is_empty() {
        return target_norm.starts_with(sep);
    }
    if target_norm.starts_with(base_trimmed) {
        let rest = &target_norm[base_trimmed.len()..];
        return rest.starts_with(sep);
    }
    false
}

pub fn validate_working_dir_against_lists(
    target_str: &str,
    allowed_roots: &[String],
    denied_paths: &[String],
) -> Result<(), String> {
    let target_norm = normalize_for_boundary(target_str);
    if target_norm.is_empty() {
        return Err("Thư mục làm việc không được để trống.".to_string());
    }

    let allowed_ok = allowed_roots.iter().any(|root| {
        let root_norm = normalize_for_boundary(root);
        is_path_within(&target_norm, &root_norm)
    });
    if !allowed_ok {
        return Err(format!(
            "Thư mục làm việc nằm ngoài danh sách được phép (MCP_ALLOWED_ROOTS): {}",
            target_str
        ));
    }

    for deny in denied_paths {
        let deny_norm = normalize_for_boundary(deny);
        if is_path_within(&target_norm, &deny_norm) {
            return Err(format!(
                "Thư mục làm việc nằm trong danh sách bị chặn (MCP_DENY_PATHS): {}",
                deny
            ));
        }
    }

    Ok(())
}

pub fn validate_working_dir(
    raw: &str,
    allowed_roots: &[String],
    denied_paths: &[String],
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Vui lòng chọn thư mục làm việc (workingDir).".to_string());
    }
    let candidate = PathBuf::from(trimmed);
    if !candidate.exists() {
        return Err(format!("Thư mục không tồn tại: {}", trimmed));
    }
    if !candidate.is_dir() {
        return Err(format!("Đường dẫn không phải thư mục: {}", trimmed));
    }

    let canonical_target = fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
    let target_str = strip_windows_verbatim_prefix(&canonical_target.to_string_lossy());

    let resolved_allowed: Vec<String> = allowed_roots
        .iter()
        .map(|r| {
            let p = PathBuf::from(r.trim());
            if p.exists() {
                fs::canonicalize(&p)
                    .map(|c| strip_windows_verbatim_prefix(&c.to_string_lossy()))
                    .unwrap_or_else(|_| r.clone())
            } else {
                r.clone()
            }
        })
        .collect();

    let resolved_denied: Vec<String> = denied_paths
        .iter()
        .map(|d| {
            let p = PathBuf::from(d.trim());
            if p.exists() {
                fs::canonicalize(&p)
                    .map(|c| strip_windows_verbatim_prefix(&c.to_string_lossy()))
                    .unwrap_or_else(|_| d.clone())
            } else {
                d.clone()
            }
        })
        .collect();

    validate_working_dir_against_lists(&target_str, &resolved_allowed, &resolved_denied)?;
    Ok(PathBuf::from(target_str))
}

#[allow(clippy::too_many_arguments)]
pub fn build_step_prompt(
    goal: &str,
    step_index: usize,
    total_steps: usize,
    ai: &str,
    instruction: &str,
    previous_ai: Option<&str>,
    previous_summary: Option<&str>,
    working_dir: &str,
) -> String {
    let mut parts = Vec::new();
    parts.push(format!(
        "=== AI HANDOFF PIPELINE — BƯỚC {}/{} ({}) ===",
        step_index,
        total_steps,
        ai.to_uppercase()
    ));
    parts.push(format!("Thư mục làm việc: {}", working_dir));
    parts.push(String::new());
    parts.push("Mục tiêu tổng thể:".to_string());
    parts.push(goal.trim().to_string());

    if step_index > 1 {
        if let Some(prev_sum) = previous_summary.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(String::new());
            parts.push(format!(
                "Bàn giao từ bước trước ({}):",
                previous_ai.unwrap_or("ai")
            ));
            parts.push(prev_sum.to_string());
        }
    }

    if !instruction.trim().is_empty() {
        parts.push(String::new());
        parts.push("Nhiệm vụ riêng cho bước này:".to_string());
        parts.push(instruction.trim().to_string());
    }

    parts.push(String::new());
    if step_index < total_steps {
        parts.push(
            "Khi hoàn thành, hãy kết thúc bằng một đoạn tóm tắt ngắn gọn (những gì đã làm, file đã sửa, lưu ý/rủi ro) để bàn giao cho bước kế tiếp."
                .to_string(),
        );
    } else {
        parts.push(
            "Đây là bước cuối cùng. Hãy kiểm tra lại kết quả và kết thúc bằng bản tóm tắt tổng thể."
                .to_string(),
        );
    }

    parts.join("\n")
}

pub fn build_cli_command(
    tool: &CliToolInfo,
    working_dir: &Path,
    auto_approve: bool,
    codex_output_file: Option<&Path>,
) -> Command {
    let bin = tool.path.as_deref().unwrap_or(tool.id.as_str());
    let is_cmd_script = cfg!(windows) && {
        let lower = bin.to_ascii_lowercase();
        lower.ends_with(".cmd") || lower.ends_with(".bat")
    };

    let mut args: Vec<String> = Vec::new();
    match tool.id.as_str() {
        "claude" => {
            // Claude Code v2.1.330: -p/--print reads prompt from stdin when omitted as positional arg.
            args.push("-p".to_string());
            if auto_approve {
                args.push("--permission-mode".to_string());
                args.push("acceptEdits".to_string());
            } else {
                args.push("--permission-prompts".to_string());
                args.push("none".to_string());
            }
        }
        "codex" => {
            // Codex CLI v0.171.0: `codex exec` reads prompt from stdin when `-` is passed.
            args.push("exec".to_string());
            args.push("--skip-git-repo-check".to_string());
            args.push("-C".to_string());
            args.push(working_dir.to_string_lossy().to_string());
            if auto_approve {
                args.push("--approve-for-me".to_string());
            } else {
                args.push("-s".to_string());
                args.push("workspace-write".to_string());
            }
            if let Some(out_file) = codex_output_file {
                args.push("-o".to_string());
                args.push(out_file.to_string_lossy().to_string());
            }
            args.push("-".to_string());
        }
        "gemini" => {
            // Gemini CLI v0.74.1: -p/--prompt runs headless and appends to stdin input.
            args.push("--skip-trust".to_string());
            if auto_approve {
                args.push("-y".to_string());
            } else {
                args.push("--approval-mode".to_string());
                args.push("plan".to_string());
            }
            args.push("-p".to_string());
            args.push("Follow the instructions provided on stdin.".to_string());
        }
        _ => {}
    }

    if is_cmd_script {
        build_windows_cmd_script_command(bin, &args)
    } else {
        let mut cmd = Command::new(bin);
        for a in args {
            cmd.arg(a);
        }
        cmd
    }
}

fn quote_cmd_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_string();
    }
    let needs_quote = arg
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '&' | '|' | '<' | '>' | '^' | '(' | ')'));
    if !needs_quote {
        return arg.to_string();
    }
    format!("\"{}\"", arg.replace('"', "\"\""))
}

fn build_windows_cmd_script_command(script_path: &str, args: &[String]) -> Command {
    let mut cmd = Command::new("cmd.exe");
    cmd.args(["/d", "/s", "/c"]);
    #[cfg(windows)]
    {
        let mut line = String::with_capacity(script_path.len() + 64);
        line.push('"');
        line.push_str(&quote_cmd_arg(script_path));
        for a in args {
            line.push(' ');
            line.push_str(&quote_cmd_arg(a));
        }
        line.push('"');
        cmd.raw_arg(line);
    }
    #[cfg(not(windows))]
    {
        cmd.arg(script_path);
        for a in args {
            cmd.arg(a);
        }
    }
    cmd
}

pub fn detect_all_clis() -> Vec<CliToolInfo> {
    vec![
        detect_cli("claude", "Claude CLI"),
        detect_cli("codex", "Codex CLI"),
        detect_cli("gemini", "Gemini CLI"),
    ]
}

fn find_cli_binary(id: &str) -> Option<PathBuf> {
    // 1. Check `where <id>` first
    let mut where_cmd = Command::new("where");
    where_cmd.arg(id).stdin(Stdio::null()).stderr(Stdio::null());
    hide_window(&mut where_cmd);
    if let Ok(output) = where_cmd.output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut candidates: Vec<PathBuf> = stdout
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.exists())
                .collect();
            // On Windows, prefer .exe/.cmd over extensionless sh wrapper script from npm.
            if cfg!(windows) && candidates.len() > 1 {
                if let Some(pos) = candidates.iter().position(|p| {
                    let s = p.to_string_lossy().to_ascii_lowercase();
                    s.ends_with(".exe") || s.ends_with(".cmd")
                }) {
                    return Some(candidates.remove(pos));
                }
            }
            if let Some(first) = candidates.into_iter().next() {
                return Some(first);
            }
        }
    }

    // 2. Fallback to well-known Windows install locations
    let home = home_dir();
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"));
    let app_data = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Roaming"));

    let extras: Vec<PathBuf> = match id {
        "claude" => vec![
            home.join(".local").join("bin").join("claude.exe"),
            app_data.join("npm").join("claude.cmd"),
        ],
        "codex" => vec![
            local_app_data
                .join("Programs")
                .join("OpenAI")
                .join("Codex")
                .join("bin")
                .join("codex.exe"),
            app_data.join("npm").join("codex.cmd"),
        ],
        "gemini" => vec![
            app_data.join("npm").join("gemini.cmd"),
            local_app_data
                .join("Programs")
                .join("gemini")
                .join("gemini.exe"),
        ],
        _ => Vec::new(),
    };

    extras.into_iter().find(|p| p.exists())
}

fn query_cli_version(path: &Path) -> Option<String> {
    let path_str = path.to_string_lossy();
    let lower = path_str.to_ascii_lowercase();
    let is_cmd = cfg!(windows) && (lower.ends_with(".cmd") || lower.ends_with(".bat"));
    let mut cmd = if is_cmd {
        build_windows_cmd_script_command(&path_str, &["--version".to_string()])
    } else {
        let mut c = Command::new(path);
        c.arg("--version");
        c
    };
    cmd.stdin(Stdio::null());
    hide_window(&mut cmd);

    let output = cmd.output().ok()?;
    let combined = if !output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stdout).to_string()
    } else {
        String::from_utf8_lossy(&output.stderr).to_string()
    };
    let line = strip_ansi(&combined)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(String::from)?;
    Some(truncate_chars(&line, 80))
}

fn detect_cli(id: &str, name: &str) -> CliToolInfo {
    match find_cli_binary(id) {
        Some(path) => {
            let version = query_cli_version(&path);
            CliToolInfo {
                id: id.to_string(),
                name: name.to_string(),
                found: true,
                path: Some(clean_path_str(&path.to_string_lossy())),
                version,
            }
        }
        None => CliToolInfo {
            id: id.to_string(),
            name: name.to_string(),
            found: false,
            path: None,
            version: None,
        },
    }
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                let _ = chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
                continue;
            }
            continue;
        }
        if ch == '\r' {
            continue;
        }
        out.push(ch);
    }
    out
}

fn append_capped_bytes(buf: &Arc<Mutex<Vec<u8>>>, data: &[u8], cap: usize) {
    let mut guard = buf.lock().unwrap();
    guard.extend_from_slice(data);
    if guard.len() > cap {
        let excess = guard.len() - cap;
        guard.drain(0..excess);
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn trim_tail_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    let skip = count - max_chars.saturating_sub(2);
    let tail: String = trimmed.chars().skip(skip).collect();
    format!("…\n{}", tail.trim_start())
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_limits_behave_correctly() {
        assert_eq!(clamp_max_steps(None), 5);
        assert_eq!(clamp_max_steps(Some(0)), 1);
        assert_eq!(clamp_max_steps(Some(3)), 3);
        assert_eq!(clamp_max_steps(Some(99)), 10);

        assert_eq!(clamp_step_timeout_sec(None), 300);
        assert_eq!(clamp_step_timeout_sec(Some(5)), 30);
        assert_eq!(clamp_step_timeout_sec(Some(600)), 600);
        assert_eq!(clamp_step_timeout_sec(Some(99_999)), 1800);
    }

    #[test]
    fn working_dir_sandbox_validation_enforces_boundaries_and_denies() {
        let allowed = vec![r"C:\Users\ADMIN\Source".to_string()];
        let denied = vec![
            r"C:\Users\ADMIN\Source\secrets".to_string(),
            r"C:\Users\ADMIN\.ssh".to_string(),
        ];

        assert!(validate_working_dir_against_lists(
            r"C:\Users\ADMIN\Source",
            &allowed,
            &denied
        )
        .is_ok());

        // Nested allowed path (different casing on Windows)
        if cfg!(windows) {
            assert!(validate_working_dir_against_lists(
                r"c:\users\admin\source\my-app",
                &allowed,
                &denied
            )
            .is_ok());
        } else {
            assert!(validate_working_dir_against_lists(
                r"C:\Users\ADMIN\Source\my-app",
                &allowed,
                &denied
            )
            .is_ok());
        }

        // Outside root rejected
        assert!(validate_working_dir_against_lists(
            r"D:\Other\Project",
            &allowed,
            &denied
        )
        .is_err());

        // Prefix collision rejected: Source2 is NOT inside Source
        assert!(validate_working_dir_against_lists(
            r"C:\Users\ADMIN\Source2",
            &allowed,
            &denied
        )
        .is_err());

        // Denied path rejected
        assert!(validate_working_dir_against_lists(
            r"C:\Users\ADMIN\Source\secrets",
            &allowed,
            &denied
        )
        .is_err());

        // Nested inside denied path rejected
        assert!(validate_working_dir_against_lists(
            r"C:\Users\ADMIN\Source\secrets\prod",
            &allowed,
            &denied
        )
        .is_err());
    }

    #[test]
    fn step_prompt_builder_handles_first_and_followup_steps() {
        let first = build_step_prompt(
            "Build auth module",
            1,
            3,
            "claude",
            "Draft architecture",
            None,
            None,
            r"C:\work\app",
        );
        assert!(first.contains("BƯỚC 1/3 (CLAUDE)"));
        assert!(first.contains("Build auth module"));
        assert!(first.contains("Draft architecture"));
        assert!(!first.contains("Bàn giao từ bước trước"));
        assert!(first.contains("bước kế tiếp"));

        let second = build_step_prompt(
            "Build auth module",
            2,
            2,
            "codex",
            "Implement JWT middleware",
            Some("claude"),
            Some("Created design doc in docs/auth.md"),
            r"C:\work\app",
        );
        assert!(second.contains("BƯỚC 2/2 (CODEX)"));
        assert!(second.contains("Bàn giao từ bước trước (claude):"));
        assert!(second.contains("Created design doc in docs/auth.md"));
        assert!(second.contains("Implement JWT middleware"));
        assert!(second.contains("bước cuối cùng"));
    }

    #[test]
    fn cli_and_pipeline_state_serialization_uses_camel_case() {
        let info = CliToolInfo {
            id: "claude".to_string(),
            name: "Claude CLI".to_string(),
            found: true,
            path: Some(r"C:\Users\ADMIN\.local\bin\claude.exe".to_string()),
            version: Some("2.1.330".to_string()),
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["id"], "claude");
        assert_eq!(v["found"], true);
        assert_eq!(v["version"], "2.1.330");

        let p = PipelineState::default();
        let pv = serde_json::to_value(&p).unwrap();
        assert_eq!(pv["status"], "idle");
        assert_eq!(pv["maxSteps"], 5);
        assert_eq!(pv["stepTimeoutSec"], 300);
        assert_eq!(pv["autoApprove"], false);
        assert!(pv["steps"].is_array());
        assert!(pv["logs"].is_array());
    }
}
