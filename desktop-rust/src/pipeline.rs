use crate::access::{self, Access};
use crate::agy;
use crate::env_config::home_dir;
use crate::hub::{append_audit_event, CreateTaskInput, Ending, HubStore};
use crate::process::{for_each_line, hide_window, kill_and_reap, output_within};
use crate::project::clean_project_dir;
use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const MAX_PIPELINE_LOG_LINES: usize = 500;
const MAX_OUTPUT_CAPTURE_BYTES: usize = 65_536;
const MAX_SUMMARY_CHARS: usize = 1_500;
/// agy says that it needs up to 30 seconds to end after its answer.
const MAX_WAIT_AFTER_ANSWER: Duration = Duration::from_secs(45);
pub const DEFAULT_MAX_STEPS: usize = 5;
pub const MIN_MAX_STEPS: usize = 1;
pub const MAX_MAX_STEPS: usize = 10;
pub const DEFAULT_STEP_TIMEOUT_SEC: u64 = 300;
pub const MIN_STEP_TIMEOUT_SEC: u64 = 30;
pub const MAX_STEP_TIMEOUT_SEC: u64 = 1_800;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CliToolInfo {
    /// The step it can run: "claude", "codex" or "gemini".
    pub id: String,
    /// The command it starts. For "gemini" that is "agy", or "gemini" where only the older CLI is installed.
    pub program: String,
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
    // The next two are set by the app, never read from a request body.
    /// Project whose history the run's tasks belong to.
    #[serde(skip)]
    pub project_dir: String,
    /// Existing handoff task that a one-step run works on.
    #[serde(skip)]
    pub task_id: Option<u64>,
    /// Active UI/config language (`"vi"` or `"en"`) captured when starting the run.
    #[serde(skip)]
    pub language: String,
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
    active_run_id: Option<String>,
    /// A worker thread is still finishing: its task in the hub may not be up to date yet.
    worker_running: bool,
}

impl PipelineInner {
    fn new(tools: Vec<CliToolInfo>) -> Self {
        Self {
            tools,
            state: PipelineState::default(),
            log_ring: VecDeque::with_capacity(MAX_PIPELINE_LOG_LINES),
            cancel_requested: false,
            active_run_id: None,
            worker_running: false,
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
    hub: Arc<HubStore>,
    inner: Arc<Mutex<PipelineInner>>,
    worker_done: Arc<Condvar>,
}

impl PipelineManager {
    pub fn new(data_dir: PathBuf, hub: Arc<HubStore>) -> Self {
        Self {
            data_dir,
            hub,
            inner: Arc::new(Mutex::new(PipelineInner::new(Vec::new()))),
            worker_done: Arc::new(Condvar::new()),
        }
    }

    pub fn snapshot(&self) -> CliPayload {
        let inner = self.inner.lock().unwrap();
        CliPayload {
            tools: inner.tools.clone(),
            pipeline: inner.state.clone(),
        }
    }

    /// Look for the CLIs again. Starts several programs, so it is never done for a state request.
    pub fn refresh_tools(&self) -> Vec<CliToolInfo> {
        let tools = detect_all_clis();
        let mut inner = self.inner.lock().unwrap();
        inner.tools = tools.clone();
        tools
    }

    /// Stop the running step and wait until its task has been closed in the hub.
    pub fn stop_and_wait(&self, timeout: Duration) {
        self.stop();
        let inner = self.inner.lock().unwrap();
        let _ = self.worker_done.wait_timeout_while(inner, timeout, |i| i.worker_running);
    }

    pub fn clear(&self) -> Result<PipelineState, (u16, String)> {
        let inner = self.inner.lock().unwrap();
        if inner.state.status == "running" {
            return Err((
                409,
                "CLI đang chạy. Hãy dừng trước khi xóa.".to_string(),
            ));
        }
        // A run that was just stopped may still be closing its task.
        let (mut inner, _) =
            self.worker_done.wait_timeout_while(inner, Duration::from_secs(8), |i| i.worker_running).unwrap();
        inner.clear_logs();
        inner.state = PipelineState::default();
        inner.cancel_requested = false;
        inner.active_run_id = None;
        Ok(inner.state.clone())
    }

    /// Ask the running step to stop. Its own thread ends the CLI and closes the task.
    pub fn stop(&self) -> PipelineState {
        let mut inner = self.inner.lock().unwrap();
        if inner.state.status == "running" {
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
        }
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
        let steps: Vec<(String, String)> = req
            .steps
            .into_iter()
            .map(|s| (s.ai.trim().to_lowercase(), s.instruction.trim().to_string()))
            .filter(|(ai, _)| !ai.is_empty())
            .take(max_steps)
            .collect();

        if steps.is_empty() {
            return Err((400, "Cần ít nhất 1 bước hợp lệ trong pipeline.".to_string()));
        }
        for (ai, _) in &steps {
            if !matches!(ai.as_str(), "claude" | "codex" | "gemini") {
                return Err((
                    400,
                    format!("CLI không được hỗ trợ: '{}'. Chỉ hỗ trợ claude, codex, gemini.", ai),
                ));
            }
        }

        // Refresh tools once before launching so missing binaries fail fast with clear error.
        let tools = self.refresh_tools();
        for (ai, _) in &steps {
            if let Some(missing) = tools.iter().find(|t| &t.id == ai && !t.found) {
                return Err((
                    400,
                    format!(
                        "Không tìm thấy {} ({}) trên máy. Cài xong, bấm Quét lại App & CLI trong Cài đặt.",
                        missing.name, missing.program
                    ),
                ));
            }
        }

        self.launch(
            Plan {
                working_dir,
                goal,
                steps,
                max_steps,
                step_timeout: Duration::from_secs(clamp_step_timeout_sec(req.step_timeout_sec)),
                auto_approve: req.auto_approve.unwrap_or(false),
                project_dir: req.project_dir,
                task_id: req.task_id,
                language: crate::env_config::normalize_language(Some(&req.language)),
            },
            tools,
        )
    }

    fn launch(&self, plan: Plan, tools: Vec<CliToolInfo>) -> Result<PipelineState, (u16, String)> {
        let run_id = format!("run-{}", Utc::now().format("%Y%m%d-%H%M%S-%3f"));
        let steps_state: Vec<PipelineStepState> = plan
            .steps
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
            if inner.state.status == "running" || inner.worker_running {
                return Err((
                    409,
                    "Một pipeline khác đang chạy. Vui lòng đợi hoặc bấm Dừng khẩn cấp."
                        .to_string(),
                ));
            }
            inner.worker_running = true;
            inner.cancel_requested = false;
            inner.active_run_id = Some(run_id.clone());
            inner.clear_logs();
            inner.state = PipelineState {
                status: "running".to_string(),
                run_id: Some(run_id.clone()),
                working_dir: plan.working_dir.to_string_lossy().to_string(),
                goal: plan.goal.clone(),
                auto_approve: plan.auto_approve,
                max_steps: plan.max_steps,
                step_timeout_sec: plan.step_timeout.as_secs(),
                current_step_index: Some(0),
                total_steps: steps_state.len(),
                steps: steps_state,
                logs: Vec::new(),
                error: None,
                started_at: Some(now_iso()),
                finished_at: None,
            };
            inner.push_log(&format!(
                "[START] {} | {} bước | timeout {}s/bước | autoApprove={} | cwd={}",
                run_id,
                plan.steps.len(),
                plan.step_timeout.as_secs(),
                plan.auto_approve,
                plan.working_dir.display()
            ));
            inner.state.clone()
        };

        let run = Run {
            inner: Arc::clone(&self.inner),
            hub: Arc::clone(&self.hub),
            data_dir: self.data_dir.clone(),
            id: run_id,
            working_dir: plan.working_dir,
            goal: plan.goal,
            total: plan.steps.len(),
            step_timeout: plan.step_timeout,
            auto_approve: plan.auto_approve,
            project_dir: plan.project_dir,
            language: plan.language,
        };
        let finished = WorkerGuard(Arc::clone(&self.inner), Arc::clone(&self.worker_done));
        thread::spawn(move || {
            let _finished = finished;
            run.execute(plan.steps, tools, plan.task_id);
        });

        Ok(initial_state)
    }
}

struct Plan {
    working_dir: PathBuf,
    goal: String,
    steps: Vec<(String, String)>,
    max_steps: usize,
    step_timeout: Duration,
    auto_approve: bool,
    project_dir: String,
    task_id: Option<u64>,
    language: String,
}

/// Announces the end of a run however the worker thread ends.
struct WorkerGuard(Arc<Mutex<PipelineInner>>, Arc<Condvar>);

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).worker_running = false;
        self.1.notify_all();
    }
}

/// What a step has to report when it ends.
enum StepEnd {
    Done { summary: String },
    Failed { message: String, for_log: String },
    Cancelled,
}

struct Run {
    inner: Arc<Mutex<PipelineInner>>,
    hub: Arc<HubStore>,
    data_dir: PathBuf,
    id: String,
    working_dir: PathBuf,
    goal: String,
    total: usize,
    step_timeout: Duration,
    auto_approve: bool,
    project_dir: String,
    language: String,
}

impl Run {
    fn log(&self, line: &str) {
        self.inner.lock().unwrap().push_log(line);
    }

    fn is_cancelled(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.cancel_requested || inner.active_run_id.as_deref() != Some(&self.id)
    }

    fn execute(&self, steps: Vec<(String, String)>, tools: Vec<CliToolInfo>, given_task: Option<u64>) {
        let mut previous: Option<(String, String)> = None;

        for (idx, (ai, instruction)) in steps.into_iter().enumerate() {
            let tag = format!("[STEP {}/{} · {}]", idx + 1, self.total, ai.to_uppercase());
            let started = Instant::now();
            // One handoff is one task: a one-step run works on the task that started it.
            let given_task = given_task.filter(|_| self.total == 1);

            if self.is_cancelled() {
                self.finish_step(idx, &tag, &ai, given_task, None, started, StepEnd::Cancelled);
                return;
            }
            let task = match given_task {
                Some(id) => self.hub.start_run(id, &ai, &self.id),
                None => self.create_step_task(idx, &ai, &instruction, previous.as_ref()),
            };
            let task_id = match task {
                Ok(task) => task.id,
                Err(err) => {
                    let message = format!("Không lưu được task nên chưa chạy CLI: {}", err);
                    self.finish_step(idx, &tag, &ai, given_task, None, started, StepEnd::Failed { for_log: message.clone(), message });
                    return;
                }
            };

            {
                let mut inner = self.inner.lock().unwrap();
                inner.state.current_step_index = Some(idx);
                if let Some(st) = inner.state.steps.get_mut(idx) {
                    st.status = "running".to_string();
                    st.started_at = Some(now_iso());
                    st.task_id = Some(task_id);
                }
                inner.push_log(&format!("{} Bắt đầu, task #{}", tag, task_id));
            }

            let (exit_code, end) = match tools.iter().find(|t| t.id == ai && t.found) {
                Some(tool) => self.run_cli(idx, &tag, tool, &instruction, previous.as_ref()),
                None => {
                    let message = format!("Không tìm thấy CLI '{}'", ai);
                    (None, StepEnd::Failed { for_log: message.clone(), message })
                }
            };
            let summary = match &end {
                StepEnd::Done { summary } => Some(summary.clone()),
                _ => None,
            };
            self.finish_step(idx, &tag, &ai, Some(task_id), exit_code, started, end);
            match summary {
                Some(summary) => previous = Some((ai, summary)),
                None => return,
            }
        }

        let mut inner = self.inner.lock().unwrap();
        if inner.active_run_id.as_deref() == Some(&self.id) && !inner.cancel_requested {
            inner.state.status = "done".to_string();
            inner.state.current_step_index = None;
            inner.state.finished_at = Some(now_iso());
            inner.push_log(&format!("[DONE] Pipeline {} hoàn thành tất cả {} bước.", self.id, self.total));
        }
    }

    fn create_step_task(
        &self,
        idx: usize,
        ai: &str,
        instruction: &str,
        previous: Option<&(String, String)>,
    ) -> Result<crate::hub::Task, String> {
        let task = self.hub.create_task(CreateTaskInput {
            title: format!("[CLI {}/{}] {}", idx + 1, self.total, truncate_chars(&self.goal, 70)),
            from_ai: previous.map_or("user", |(prev_ai, _)| prev_ai).to_string(),
            to_ai: ai.to_string(),
            summary_done: previous.map(|(_, summary)| summary.clone()).unwrap_or_default(),
            next_steps: if instruction.is_empty() { &self.goal } else { instruction }.to_string(),
            project_dir: self.project_dir.clone(),
            ..CreateTaskInput::default()
        })?;
        self.hub.start_run(task.id, ai, &self.id)
    }

    /// Run one CLI to its end. Returns its exit code and the outcome.
    fn run_cli(
        &self,
        idx: usize,
        tag: &str,
        tool: &CliToolInfo,
        instruction: &str,
        previous: Option<&(String, String)>,
    ) -> (Option<i32>, StepEnd) {
        let ai = tool.id.as_str();
        let step_num = idx + 1;
        let en = self.language == "en";
        let failed = |message: String| StepEnd::Failed { for_log: message.clone(), message };

        let prompt = build_step_prompt_for_lang(
            &self.language,
            &self.goal,
            step_num,
            self.total,
            ai,
            instruction,
            previous.map(|(prev_ai, _)| prev_ai.as_str()),
            previous.map(|(_, summary)| summary.as_str()),
            &self.working_dir.to_string_lossy(),
        );
        let reply = (tool.program == agy::PROGRAM).then(|| Arc::new(Mutex::new(agy::Reply::default())));
        let input = match reply {
            Some(_) => agy::message_for_lang(&prompt, self.auto_approve, &self.language),
            None => prompt,
        };
        let codex_out_file = (ai == "codex")
            .then(|| std::env::temp_dir().join(format!("ai_handoff_codex_{}_{}.txt", self.id, step_num)));

        let mut cmd = build_cli_command(tool, &self.working_dir, self.auto_approve, codex_out_file.as_deref());
        cmd.current_dir(&self.working_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_window(&mut cmd);

        if self.is_cancelled() {
            return (None, StepEnd::Cancelled);
        }
        let started = Instant::now();
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                let msg = if en {
                    format!("Could not start {}: {}", tool.name, err)
                } else {
                    format!("Không thể khởi chạy {}: {}", tool.name, err)
                };
                return (None, failed(msg));
            }
        };

        // Write the message from its own thread so a full pipe cannot block the step.
        if let Some(mut stdin) = child.stdin.take() {
            thread::spawn(move || {
                let _ = stdin.write_all(input.as_bytes());
                let _ = stdin.flush();
            });
        }
        let stdout = Arc::new(Mutex::new(Vec::<u8>::new()));
        let stderr = Arc::new(Mutex::new(Vec::<u8>::new()));
        let readers = [
            child.stdout.take().map(|pipe| self.follow(pipe, tag.to_string(), &stdout, reply.clone())),
            child.stderr.take().map(|pipe| self.follow(pipe, format!("{} [stderr]", tag), &stderr, None)),
        ];

        let mut cut_short = None;
        let exit_code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {}
                Err(err) => {
                    kill_and_reap(&mut child);
                    let msg = if en {
                        format!("Error monitoring {} process: {}", ai, err)
                    } else {
                        format!("Lỗi theo dõi tiến trình {}: {}", ai, err)
                    };
                    return (None, failed(msg));
                }
            }
            if self.is_cancelled() {
                cut_short = Some(StepEnd::Cancelled);
            } else if started.elapsed() >= self.step_timeout {
                let msg = if en {
                    format!(
                        "Timed out ({}s) at step {}/{} ({}).",
                        self.step_timeout.as_secs(),
                        step_num,
                        self.total,
                        ai
                    )
                } else {
                    format!(
                        "Quá thời gian chờ ({}s) ở bước {}/{} ({}).",
                        self.step_timeout.as_secs(),
                        step_num,
                        self.total,
                        ai
                    )
                };
                cut_short = Some(failed(msg));
            }
            if cut_short.is_some() {
                kill_and_reap(&mut child);
                break None;
            }
            let answered = reply.as_ref().and_then(|r| r.lock().unwrap().time_since_answer());
            if answered.is_some_and(|ago| ago >= MAX_WAIT_AFTER_ANSWER) {
                kill_and_reap(&mut child);
                break Some(0);
            }
            thread::sleep(Duration::from_millis(150));
        };
        // A program the CLI left in the background can keep the pipes open: do not wait for it.
        let deadline = Instant::now() + Duration::from_secs(3);
        while readers.iter().flatten().any(|r| !r.is_finished()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }

        let codex_summary = codex_out_file.as_ref().and_then(|p| {
            let content = fs::read_to_string(p).ok();
            let _ = fs::remove_file(p);
            content.map(|s| strip_ansi(&s).trim().to_string()).filter(|s| !s.is_empty())
        });
        if let Some(end) = cut_short {
            return (exit_code, end);
        }
        // The CLI may have been ended by the same request before the loop noticed it.
        if exit_code != Some(0) && self.is_cancelled() {
            return (exit_code, StepEnd::Cancelled);
        }

        let text = |buf: &Arc<Mutex<Vec<u8>>>| strip_ansi(&String::from_utf8_lossy(&buf.lock().unwrap())).trim().to_string();
        let code = exit_code.map_or("?".to_string(), |c| c.to_string());
        let exited = if en {
            format!("Step {}/{} ({}) exited with code {}.", step_num, self.total, tool.program, code)
        } else {
            format!("Bước {}/{} ({}) thoát với mã {}.", step_num, self.total, tool.program, code)
        };
        // What the CLI said, and the app's own words for the problem if there was one.
        let (output, problem) = match &reply {
            Some(reply) => reply.lock().unwrap().outcome_for_lang(exit_code, &text(&stderr), exited, &self.language),
            None => {
                let output = codex_summary
                    .or_else(|| Some(text(&stdout)).filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| text(&stderr));
                (output, (exit_code != Some(0)).then_some(exited))
            }
        };
        let summary = trim_tail_chars(&output, MAX_SUMMARY_CHARS);
        let Some(for_log) = problem else {
            let summary = match summary.is_empty() {
                true => {
                    if en {
                        format!("{} completed step {}/{} (exit 0).", tool.program, step_num, self.total)
                    } else {
                        format!("{} đã hoàn thành bước {}/{} (exit 0).", tool.program, step_num, self.total)
                    }
                }
                false => summary,
            };
            return (exit_code, StepEnd::Done { summary });
        };
        let said = truncate_chars(&summary, 280);
        let mut message = for_log.clone();
        let gemini_note = if tool.program == "gemini" { gemini_cli_note(&self.language) } else { "" };
        for part in [said.as_str(), gemini_note] {
            if !part.is_empty() {
                message.push(' ');
                message.push_str(part);
            }
        }
        (exit_code, StepEnd::Failed { message, for_log })
    }

    /// Copy a pipe line by line to the live log and to a capped buffer. What agy prints goes to `reply`,
    /// which turns its events into text.
    fn follow(
        &self,
        pipe: impl std::io::Read + Send + 'static,
        tag: String,
        buffer: &Arc<Mutex<Vec<u8>>>,
        reply: Option<Arc<Mutex<agy::Reply>>>,
    ) -> JoinHandle<()> {
        let (inner, buffer) = (Arc::clone(&self.inner), Arc::clone(buffer));
        thread::spawn(move || {
            for_each_line(pipe, |line| {
                let shown = match &reply {
                    Some(reply) => reply.lock().unwrap().read(line),
                    None => {
                        append_capped_bytes(&buffer, line.as_bytes(), MAX_OUTPUT_CAPTURE_BYTES);
                        vec![line.to_string()]
                    }
                };
                let mut inner = inner.lock().unwrap();
                for line in shown.iter().filter(|line| !line.trim().is_empty()) {
                    inner.push_log(&format!("{} {}", tag, line));
                }
            })
        })
    }

    /// Record the outcome in all three places: the hub task, the audit log and the live state.
    #[allow(clippy::too_many_arguments)]
    fn finish_step(
        &self,
        idx: usize,
        tag: &str,
        ai: &str,
        task_id: Option<u64>,
        exit_code: Option<i32>,
        started: Instant,
        end: StepEnd,
    ) {
        let en = self.language == "en";
        if let Some(id) = task_id {
            let saved = match &end {
                StepEnd::Done { summary } => self.hub.complete_task(id, ai, summary),
                StepEnd::Failed { message, .. } => self.hub.end_task(id, ai, Ending::Failed, message),
                StepEnd::Cancelled => self.hub.end_task(
                    id,
                    ai,
                    Ending::Cancelled,
                    if en { "User stopped CLI." } else { "Người dùng đã dừng CLI." },
                ),
            };
            if let Err(err) = saved {
                self.log(&format!("[ERROR] Chưa cập nhật được task #{}: {}", id, err));
            }
        }

        // The audit log says what happened, not what the CLI printed.
        let error = match &end {
            StepEnd::Done { .. } => None,
            StepEnd::Failed { for_log, .. } => Some(for_log.as_str()),
            StepEnd::Cancelled => Some("cancelled"),
        };
        let audit = append_audit_event(
            &self.data_dir,
            &serde_json::json!({
                "ts": now_iso(),
                "tool": "pipeline_step",
                "ok": error.is_none(),
                "durationMs": started.elapsed().as_millis() as u64,
                "error": error,
                "args": {
                    "runId": self.id,
                    "step": idx + 1,
                    "total": self.total,
                    "ai": ai,
                    "taskId": task_id,
                    "exitCode": exit_code,
                    "projectDir": self.working_dir.to_string_lossy(),
                }
            }),
        );
        if let Err(err) = audit {
            self.log(&format!("[ERROR] {}", err));
        }

        match end {
            StepEnd::Failed { message, .. } => mark_step_failed(&self.inner, &self.id, idx, exit_code, &message),
            StepEnd::Done { summary } => {
                let mut inner = self.inner.lock().unwrap();
                if let Some(st) = inner.state.steps.get_mut(idx) {
                    st.status = "done".to_string();
                    st.summary = summary;
                    st.exit_code = exit_code;
                    st.finished_at = Some(now_iso());
                }
                inner.push_log(&format!("{} Hoàn thành ({:.1}s).", tag, started.elapsed().as_secs_f64()));
            }
            StepEnd::Cancelled => {
                let mut inner = self.inner.lock().unwrap();
                if inner.active_run_id.as_deref() == Some(&self.id) {
                    if let Some(st) = inner.state.steps.get_mut(idx) {
                        st.status = "cancelled".to_string();
                        st.finished_at = Some(now_iso());
                    }
                    inner.state.status = "cancelled".to_string();
                    inner.state.finished_at = Some(now_iso());
                    inner.push_log(&format!("{} Đã dừng khẩn cấp.", tag));
                }
            }
        }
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

pub fn validate_working_dir(
    raw: &str,
    allowed_roots: &[String],
    denied_paths: &[String],
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Vui lòng chọn thư mục làm việc (workingDir).".to_string());
    }
    let candidate = Path::new(trimmed);
    if !candidate.is_dir() {
        return Err(format!("Thư mục không tồn tại: {}", trimmed));
    }
    match access::check(trimmed, allowed_roots, denied_paths) {
        Access::Allowed => {}
        Access::Outside => {
            return Err(format!("Thư mục làm việc nằm ngoài dự án và các thư mục đã cấp quyền: {}", trimmed))
        }
        Access::Blocked(deny) => {
            return Err(format!("Thư mục làm việc nằm trong đường dẫn bị khóa (MCP_DENY_PATHS): {}", deny))
        }
    }
    let real = fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf());
    Ok(PathBuf::from(clean_project_dir(&real.to_string_lossy())))
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(test), allow(dead_code))]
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
    build_step_prompt_for_lang(
        "vi",
        goal,
        step_index,
        total_steps,
        ai,
        instruction,
        previous_ai,
        previous_summary,
        working_dir,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_step_prompt_for_lang(
    lang: &str,
    goal: &str,
    step_index: usize,
    total_steps: usize,
    ai: &str,
    instruction: &str,
    previous_ai: Option<&str>,
    previous_summary: Option<&str>,
    working_dir: &str,
) -> String {
    let en = lang == "en";
    let mut parts = Vec::new();
    parts.push(if en {
        format!(
            "=== AI HANDOFF PIPELINE — STEP {}/{} ({}) ===",
            step_index,
            total_steps,
            ai.to_uppercase()
        )
    } else {
        format!(
            "=== AI HANDOFF PIPELINE — BƯỚC {}/{} ({}) ===",
            step_index,
            total_steps,
            ai.to_uppercase()
        )
    });
    parts.push(format!(
        "{}: {}",
        if en { "Working directory" } else { "Thư mục làm việc" },
        working_dir
    ));
    parts.push(String::new());
    parts.push(if en { "Overall goal:".to_string() } else { "Mục tiêu tổng thể:".to_string() });
    parts.push(goal.trim().to_string());

    if step_index > 1 {
        if let Some(prev_sum) = previous_summary.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(String::new());
            parts.push(if en {
                format!(
                    "Handoff from previous step ({}):",
                    previous_ai.unwrap_or("ai")
                )
            } else {
                format!(
                    "Bàn giao từ bước trước ({}):",
                    previous_ai.unwrap_or("ai")
                )
            });
            parts.push(prev_sum.to_string());
        }
    }

    if !instruction.trim().is_empty() {
        parts.push(String::new());
        parts.push(if en {
            "Instruction for this step:".to_string()
        } else {
            "Nhiệm vụ riêng cho bước này:".to_string()
        });
        parts.push(instruction.trim().to_string());
    }

    parts.push(String::new());
    if step_index < total_steps {
        parts.push(
            if en {
                "When finished, end with a concise summary (what was done, modified files, notes/risks) to hand off to the next step."
            } else {
                "Khi hoàn thành, hãy kết thúc bằng một đoạn tóm tắt ngắn gọn (những gì đã làm, file đã sửa, lưu ý/rủi ro) để bàn giao cho bước kế tiếp."
            }
            .to_string(),
        );
    } else {
        parts.push(
            if en {
                "This is the final step. Verify the results and end with an overall summary."
            } else {
                "Đây là bước cuối cùng. Hãy kiểm tra lại kết quả và kết thúc bằng bản tóm tắt tổng thể."
            }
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
    match tool.program.as_str() {
        agy::PROGRAM => args = agy::args(working_dir, auto_approve),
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

#[cfg(windows)]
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

/// Every step with the programs that can run it, the preferred one first.
const KNOWN_CLIS: [(&str, &[(&str, &str)]); 3] = [
    ("claude", &[("claude", "Claude CLI")]),
    ("codex", &[("codex", "Codex CLI")]),
    ("gemini", &[(agy::PROGRAM, "Antigravity CLI"), ("gemini", "Gemini CLI")]),
];

pub const GEMINI_CLI_NOTE: &str =
    "Google đã ngừng Gemini CLI cho tài khoản cá nhân từ 18/6/2026, nên hãy cài Antigravity CLI (agy).";
pub const GEMINI_CLI_NOTE_EN: &str =
    "Google discontinued Gemini CLI for personal accounts on 2026-06-18; please install Antigravity CLI (agy).";

fn gemini_cli_note(lang: &str) -> &'static str {
    if lang == "en" { GEMINI_CLI_NOTE_EN } else { GEMINI_CLI_NOTE }
}

fn detect_all_clis() -> Vec<CliToolInfo> {
    let lookups = KNOWN_CLIS.map(|(id, programs)| thread::spawn(move || detect_cli(id, programs)));
    lookups.into_iter().filter_map(|lookup| lookup.join().ok()).collect()
}

/// First program with this name in the given folders.
fn find_in_folders(program: &str, folders: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    // npm also installs a shell script without extension, which Windows cannot start.
    let extensions: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    folders
        .filter(|folder| folder.is_absolute() && !(program == agy::PROGRAM && agy::is_editor_folder(folder)))
        .flat_map(|folder| extensions.iter().map(move |ext| folder.join(format!("{}{}", program, ext))))
        .find(|file| file.is_file())
}

/// First program with this name on PATH. Not with `where`: it prints in the console's code page, which
/// has no letters such as "ử", so a program below a folder with such a name was missed.
pub fn find_on_path(program: &str) -> Option<PathBuf> {
    find_in_folders(program, std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))
}

fn find_cli_binary(program: &str) -> Option<PathBuf> {
    // 1. PATH
    if let Some(found) = find_on_path(program) {
        return Some(found);
    }

    // 2. Fallback to well-known Windows install locations
    let home = home_dir();
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"));
    let app_data = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Roaming"));

    let extras: Vec<PathBuf> = match program {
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
        agy::PROGRAM => vec![
            local_app_data.join("agy").join("bin").join("agy.exe"),
            local_app_data.join("Microsoft").join("WinGet").join("Links").join("agy.exe"),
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
    let output = output_within(&mut cmd, Duration::from_secs(10))?;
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

fn detect_cli(id: &str, programs: &[(&str, &str)]) -> CliToolInfo {
    let installed = programs.iter().find_map(|known| find_cli_binary(known.0).map(|path| (known, path)));
    let (program, name) = installed.as_ref().map_or(programs[0], |(known, _)| **known);
    CliToolInfo {
        id: id.to_string(),
        program: program.to_string(),
        name: name.to_string(),
        found: installed.is_some(),
        version: installed.as_ref().and_then(|(_, path)| query_cli_version(path)),
        path: installed.map(|(_, path)| clean_project_dir(&path.to_string_lossy())),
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
    use crate::storage::testing::TempDir;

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

    /// A manager whose "claude" CLI is a small script, plus one handoff task to run.
    struct Bench {
        dir: TempDir,
        hub: Arc<HubStore>,
        manager: PipelineManager,
        task_id: u64,
    }

    impl Bench {
        fn new(label: &str) -> Self {
            let dir = TempDir::new(label);
            let hub = Arc::new(HubStore::new(&dir.join("data")));
            let task_id = hub
                .create_task(CreateTaskInput {
                    title: "Handoff".to_string(),
                    to_ai: "claude".to_string(),
                    project_dir: dir.path().to_string_lossy().to_string(),
                    ..CreateTaskInput::default()
                })
                .unwrap()
                .id;
            let manager = PipelineManager {
                data_dir: dir.join("data"),
                hub: Arc::clone(&hub),
                inner: Arc::new(Mutex::new(PipelineInner::new(Vec::new()))),
                worker_done: Arc::new(Condvar::new()),
            };
            Self { dir, hub, manager, task_id }
        }

        fn launch(&self, script: (&str, &str), timeout: Duration, steps: usize) {
            let file = self.dir.join(if cfg!(windows) { "claude.cmd" } else { "claude.sh" });
            let content = if cfg!(windows) { format!("@echo off\r\n{}\r\n", script.1) } else { format!("#!/bin/sh\n{}\n", script.0) };
            fs::write(&file, content).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let tool = CliToolInfo {
                id: "claude".to_string(),
                program: "claude".to_string(),
                name: "Claude CLI".to_string(),
                found: true,
                path: Some(file.to_string_lossy().to_string()),
                version: None,
            };
            let plan = Plan {
                working_dir: self.dir.path().to_path_buf(),
                goal: "Goal".to_string(),
                steps: vec![("claude".to_string(), "Step".to_string()); steps],
                max_steps: steps,
                step_timeout: timeout,
                auto_approve: false,
                project_dir: self.dir.path().to_string_lossy().to_string(),
                task_id: Some(self.task_id),
                language: "vi".to_string(),
            };
            self.manager.launch(plan, vec![tool]).expect("launch");
        }

        fn wait(&self) -> PipelineState {
            let deadline = Instant::now() + Duration::from_secs(20);
            while self.manager.inner.lock().unwrap().worker_running {
                assert!(Instant::now() < deadline, "the run did not end");
                thread::sleep(Duration::from_millis(20));
            }
            self.manager.snapshot().pipeline
        }

        fn tasks(&self) -> Vec<crate::hub::Task> {
            let mut tasks = self.hub.snapshot(&self.dir.path().to_string_lossy()).unwrap().tasks;
            tasks.reverse();
            tasks
        }
    }

    const OK: (&str, &str) = ("cat > /dev/null; echo 'work finished'", "echo work finished");
    const FAIL: (&str, &str) = ("cat > /dev/null; echo 'secret output'; exit 3", "echo secret output\r\nexit /b 3");
    const HANG: (&str, &str) = ("sleep 30", "ping -n 30 127.0.0.1 > nul");
    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn one_handoff_uses_one_task_and_completes_it() {
        let bench = Bench::new("run_ok");
        bench.launch(OK, LONG, 1);
        assert_eq!(bench.wait().status, "done");
        let tasks = bench.tasks();
        assert_eq!(tasks.len(), 1);
        assert_eq!((tasks[0].id, tasks[0].status.as_str()), (bench.task_id, "done"));
        assert!(tasks[0].result_summary.contains("work finished"));
        assert_eq!(tasks[0].run_id, None);
    }

    #[test]
    fn a_failing_cli_closes_the_task_and_keeps_its_output_out_of_the_audit_log() {
        let bench = Bench::new("run_fail");
        bench.launch(FAIL, LONG, 1);
        let state = bench.wait();
        assert_eq!((state.status.as_str(), state.steps[0].exit_code), ("failed", Some(3)));
        let task = &bench.tasks()[0];
        assert_eq!(task.status, "failed");
        assert!(task.notes.last().unwrap().note.contains("secret output"));
        let audit = fs::read_to_string(bench.dir.join("data/audit.jsonl")).unwrap();
        assert!(audit.contains("thoát với mã 3") && !audit.contains("secret output"));
    }

    #[test]
    fn a_timeout_closes_the_task() {
        let bench = Bench::new("run_timeout");
        bench.launch(HANG, Duration::from_millis(400), 1);
        assert_eq!(bench.wait().status, "failed");
        let task = &bench.tasks()[0];
        assert_eq!(task.status, "failed");
        assert!(task.notes.last().unwrap().note.contains("Quá thời gian chờ"));
    }

    #[test]
    fn stopping_a_run_cancels_its_task_before_the_app_exits() {
        let bench = Bench::new("run_stop");
        bench.launch(HANG, LONG, 1);
        thread::sleep(Duration::from_millis(400));
        bench.manager.stop_and_wait(Duration::from_secs(10));
        assert_eq!(bench.manager.snapshot().pipeline.status, "cancelled");
        assert_eq!(bench.tasks()[0].status, "cancelled");
    }

    #[test]
    fn a_pipeline_of_several_steps_has_one_task_per_step() {
        let bench = Bench::new("run_steps");
        bench.launch(OK, LONG, 2);
        assert_eq!(bench.wait().status, "done");
        let seen: Vec<_> = bench.tasks().into_iter().map(|t| (t.title, t.status)).collect();
        assert_eq!(seen[0], ("Handoff".to_string(), "pending".to_string()), "not part of this pipeline");
        assert_eq!(seen[1], ("[CLI 1/2] Goal".to_string(), "done".to_string()));
        assert_eq!(seen[2], ("[CLI 2/2] Goal".to_string(), "done".to_string()));
    }

    #[test]
    fn a_task_that_cannot_be_saved_stops_the_run_before_the_cli_starts() {
        let bench = Bench::new("run_unsaved");
        bench.hub.clear_all().unwrap();
        bench.launch(OK, LONG, 1);
        let state = bench.wait();
        assert_eq!(state.status, "failed");
        assert!(state.error.unwrap().contains("Không lưu được task"));
        assert!(!state.logs.iter().any(|l| l.contains("work finished")));
    }

    #[test]
    fn clis_are_found_in_folders_with_any_letters() {
        let dir = TempDir::new("find_cli");
        let (plain, accented) = (dir.join("plain"), dir.join("Đồ án thử"));
        for (folder, file) in [(&plain, "claude"), (&accented, "claude"), (&accented, "claude.cmd")] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join(file), "").unwrap();
        }
        let find = |id: &str| find_in_folders(id, [PathBuf::from("."), plain.clone(), accented.clone()].into_iter());
        let expected = if cfg!(windows) { accented.join("claude.cmd") } else { plain.join("claude") };
        assert_eq!(find("claude"), Some(expected));
        assert_eq!(find("gemini"), None);

        // The Antigravity editor has a launcher with the name of the CLI.
        let file = if cfg!(windows) { "agy.exe" } else { "agy" };
        let (editor, cli) = (dir.join("Programs/Antigravity/bin"), dir.join("agy/bin"));
        for folder in [&editor, &cli] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join(file), "").unwrap();
        }
        assert_eq!(find_in_folders("agy", [editor, cli.clone()].into_iter()), Some(cli.join(file)));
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

        let en_first = build_step_prompt_for_lang(
            "en",
            "Build auth module",
            1,
            2,
            "claude",
            "Draft architecture",
            None,
            None,
            r"C:\work\app",
        );
        assert!(en_first.contains("STEP 1/2 (CLAUDE)"));
        assert!(en_first.contains("Working directory:"));
        assert!(en_first.contains("Overall goal:"));
        assert!(en_first.contains("Instruction for this step:"));
        assert!(en_first.contains("to hand off to the next step."));
        assert!(!en_first.contains("BƯỚC"));
        assert!(!en_first.contains("Thư mục làm việc"));

        let en_second = build_step_prompt_for_lang(
            "en",
            "Build auth module",
            2,
            2,
            "codex",
            "Implement middleware",
            Some("claude"),
            Some("Design ready"),
            r"C:\work\app",
        );
        assert!(en_second.contains("STEP 2/2 (CODEX)"));
        assert!(en_second.contains("Handoff from previous step (claude):"));
        assert!(en_second.contains("This is the final step."));
    }

    #[test]
    fn cli_and_pipeline_state_serialization_uses_camel_case() {
        let info = CliToolInfo {
            id: "claude".to_string(),
            program: "claude".to_string(),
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
