use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Brief {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub rules: String,
    #[serde(default)]
    pub updated_by: String,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskNote {
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub ts: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub from_ai: String,
    #[serde(default)]
    pub to_ai: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub priority: String,
    #[serde(default)]
    pub summary_done: String,
    #[serde(default)]
    pub files_changed: Vec<String>,
    #[serde(default)]
    pub next_steps: String,
    #[serde(default)]
    pub open_questions: String,
    #[serde(default)]
    pub result_summary: String,
    #[serde(default)]
    pub completed_by: String,
    #[serde(default)]
    pub notes: Vec<TaskNote>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub claimed_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedNote {
    pub key: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Checkpoint {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub ai: String,
    #[serde(default)]
    pub project_dir: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub modified_files: Vec<String>,
    #[serde(default)]
    pub open_issues: Vec<String>,
    #[serde(default)]
    pub next_focus: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubState {
    #[serde(default)]
    pub brief: Brief,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub notes: BTreeMap<String, SharedNote>,
    #[serde(default)]
    pub checkpoints: Vec<Checkpoint>,
    #[serde(default = "default_next_task_id")]
    pub next_task_id: u64,
}

fn default_next_task_id() -> u64 {
    1
}

impl Default for HubState {
    fn default() -> Self {
        Self {
            brief: Brief::default(),
            tasks: Vec::new(),
            notes: BTreeMap::new(),
            checkpoints: Vec::new(),
            next_task_id: 1,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStats {
    pub pending: usize,
    pub in_progress: usize,
    pub done: usize,
    pub sent: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubStats {
    pub total: usize,
    pub pending: usize,
    pub in_progress: usize,
    pub done: usize,
    pub by_ai: BTreeMap<String, AiStats>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubSnapshot {
    pub brief: Brief,
    pub tasks: Vec<Task>,
    pub notes: Vec<SharedNote>,
    pub latest_checkpoint: Option<Checkpoint>,
    pub checkpoints: Vec<Checkpoint>,
    pub stats: HubStats,
}

fn normalize_dir_key(dir: &str) -> String {
    let trimmed = dir.trim().replace('/', "\\");
    let stripped = trimmed.trim_end_matches('\\');
    if cfg!(windows) {
        stripped.to_lowercase()
    } else {
        stripped.to_string()
    }
}

fn find_latest_checkpoint(checkpoints: &[Checkpoint], project_dir: Option<&str>) -> Option<Checkpoint> {
    if checkpoints.is_empty() {
        return None;
    }
    if let Some(target_raw) = project_dir {
        let target = normalize_dir_key(target_raw);
        if !target.is_empty() {
            if let Some(found) = checkpoints
                .iter()
                .rev()
                .find(|cp| !cp.project_dir.is_empty() && normalize_dir_key(&cp.project_dir) == target)
            {
                return Some(found.clone());
            }
        }
    }
    checkpoints.last().cloned()
}

#[derive(Debug, Default)]
pub struct CreateTaskInput {
    pub title: String,
    pub from_ai: Option<String>,
    pub to_ai: Option<String>,
    pub summary_done: Option<String>,
    pub files_changed: Vec<String>,
    pub next_steps: Option<String>,
    pub open_questions: Option<String>,
    pub priority: Option<String>,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn normalize_ai_name(name: Option<&str>, fallback: &str) -> String {
    match name {
        Some(s) => {
            let trimmed = s.trim().to_lowercase();
            if trimmed.is_empty() {
                fallback.to_string()
            } else {
                trimmed
            }
        }
        None => fallback.to_string(),
    }
}

fn normalize_priority(priority: Option<&str>) -> String {
    match priority.map(|s| s.trim().to_lowercase()).as_deref() {
        Some("low") => "low".to_string(),
        Some("high") => "high".to_string(),
        Some("urgent") => "urgent".to_string(),
        _ => "normal".to_string(),
    }
}

fn priority_rank(priority: &str) -> u8 {
    match priority {
        "urgent" => 4,
        "high" => 3,
        "normal" => 2,
        "low" => 1,
        _ => 0,
    }
}

fn normalize_files(files: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in files {
        let cleaned = raw.trim().to_string();
        if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
            out.push(cleaned);
        }
    }
    out
}

fn compute_stats(tasks: &[Task]) -> HubStats {
    let mut stats = HubStats {
        total: tasks.len(),
        ..HubStats::default()
    };

    for task in tasks {
        match task.status.as_str() {
            "pending" => stats.pending += 1,
            "in_progress" => stats.in_progress += 1,
            "done" => stats.done += 1,
            _ => {}
        }

        let target_key = if task.to_ai.is_empty() {
            "unassigned".to_string()
        } else {
            task.to_ai.clone()
        };
        let entry = stats.by_ai.entry(target_key).or_default();
        match task.status.as_str() {
            "pending" => entry.pending += 1,
            "in_progress" => entry.in_progress += 1,
            "done" => entry.done += 1,
            _ => {}
        }
        entry.total += 1;

        if !task.from_ai.is_empty() {
            let sender = stats.by_ai.entry(task.from_ai.clone()).or_default();
            sender.sent += 1;
        }
    }

    stats
}

fn escape_md_inline(value: &str) -> String {
    value.replace("\r\n", " ").replace('\n', " ").trim().to_string()
}

fn format_task_markdown(task: &Task) -> String {
    let mut lines = Vec::new();
    let prio = if task.priority.is_empty() {
        "NORMAL".to_string()
    } else {
        task.priority.to_uppercase()
    };
    let from = if task.from_ai.is_empty() { "?" } else { &task.from_ai };
    let to = if task.to_ai.is_empty() { "?" } else { &task.to_ai };
    let updated = if !task.updated_at.is_empty() {
        &task.updated_at
    } else if !task.created_at.is_empty() {
        &task.created_at
    } else {
        "-"
    };

    lines.push(format!("#### #{} [{}] {}", task.id, prio, escape_md_inline(&task.title)));
    lines.push(format!(
        "- **Handoff / Luồng:** `{} -> {}` | **Status:** `{}` | **Updated:** {}",
        from, to, task.status, updated
    ));
    if !task.summary_done.is_empty() {
        lines.push(format!("- **Done / Đã làm:** {}", escape_md_inline(&task.summary_done)));
    }
    if !task.next_steps.is_empty() {
        lines.push(format!("- **Next steps / Bước tiếp:** {}", escape_md_inline(&task.next_steps)));
    }
    if !task.open_questions.is_empty() {
        lines.push(format!("- **Open questions / Câu hỏi mở:** {}", escape_md_inline(&task.open_questions)));
    }
    if !task.result_summary.is_empty() {
        let by = if !task.completed_by.is_empty() {
            format!(" _(by `{}`)_", task.completed_by)
        } else {
            String::new()
        };
        lines.push(format!("- **Result / Kết quả:** {}{}", escape_md_inline(&task.result_summary), by));
    }
    if !task.files_changed.is_empty() {
        let formatted: Vec<String> = task.files_changed.iter().map(|f| format!("`{}`", f)).collect();
        lines.push(format!("- **Files:** {}", formatted.join(", ")));
    }
    if !task.notes.is_empty() {
        lines.push("- **Notes / Ghi chú:**".to_string());
        for entry in &task.notes {
            let author = if entry.author.is_empty() { "unknown" } else { &entry.author };
            let ts = if entry.ts.is_empty() { "-" } else { &entry.ts };
            lines.push(format!("  - `{}` ({}): {}", author, ts, escape_md_inline(&entry.note)));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

pub fn generate_handoff_markdown(state: &HubState) -> String {
    let now = now_iso();
    let stats = compute_stats(&state.tasks);
    let mut lines = Vec::new();

    lines.push("# AI Handoff Hub — HANDOFF.md".to_string());
    lines.push(String::new());
    lines.push(format!("> Auto-generated snapshot / Bản chụp tự động — Updated: `{}`", now));
    lines.push(String::new());
    lines.push(format!(
        "**Summary / Tổng quan:** {} tasks ({} pending · {} in_progress · {} done) | {} shared notes | {} checkpoints",
        stats.total,
        stats.pending,
        stats.in_progress,
        stats.done,
        state.notes.len(),
        state.checkpoints.len()
    ));
    lines.push(String::new());

    // Latest Checkpoint (prominently at the top before Project Brief)
    lines.push("## Latest Checkpoint / Checkpoint mới nhất".to_string());
    lines.push(String::new());
    if let Some(cp) = state.checkpoints.last() {
        let ai_label = if cp.ai.is_empty() { "unknown" } else { &cp.ai };
        let ts_label = if cp.created_at.is_empty() { "-" } else { &cp.created_at };
        let proj = if cp.project_dir.is_empty() { "-" } else { &cp.project_dir };
        lines.push(format!(
            "- **ID:** `{}` | **AI:** `{}` | **Project:** `{}` | **Time:** {}",
            cp.id, ai_label, proj, ts_label
        ));
        if !cp.summary.trim().is_empty() {
            lines.push(format!("- **Summary / Tóm tắt:** {}", escape_md_inline(&cp.summary)));
        }
        if !cp.decisions.is_empty() {
            lines.push(format!("- **Decisions / Quyết định:** {}", cp.decisions.join("; ")));
        }
        if !cp.modified_files.is_empty() {
            let formatted: Vec<String> = cp.modified_files.iter().map(|f| format!("`{}`", f)).collect();
            lines.push(format!("- **Modified Files / File đã sửa:** {}", formatted.join(", ")));
        }
        if !cp.open_issues.is_empty() {
            lines.push(format!("- **Open Issues / Vấn đề mở:** {}", cp.open_issues.join("; ")));
        }
        if !cp.next_focus.trim().is_empty() {
            lines.push(format!("- **Next Focus / Bước tiếp:** {}", escape_md_inline(&cp.next_focus)));
        }
    } else {
        lines.push("_Chưa có checkpoint nào. Nhắn AI \"Lưu checkpoint lại\" (gọi `save_checkpoint`) trước khi chuyển AI._".to_string());
    }
    lines.push(String::new());

    // Project Brief
    lines.push("## Project Brief / Tóm tắt dự án".to_string());
    lines.push(String::new());
    if !state.brief.title.is_empty() || !state.brief.goal.is_empty() || !state.brief.rules.is_empty() {
        if !state.brief.title.is_empty() {
            lines.push(format!("- **Title / Tiêu đề:** {}", escape_md_inline(&state.brief.title)));
        }
        if !state.brief.goal.is_empty() {
            lines.push(format!("- **Goal / Mục tiêu:** {}", state.brief.goal.trim()));
        }
        if !state.brief.rules.is_empty() {
            lines.push(format!("- **Rules / Quy tắc:**\n\n{}\n", state.brief.rules.trim()));
        }
        let updated_by = if state.brief.updated_by.is_empty() { "-" } else { &state.brief.updated_by };
        let updated_at = state.brief.updated_at.as_deref().unwrap_or("-");
        lines.push(format!("- **Updated by / Cập nhật bởi:** `{}` ({})", updated_by, updated_at));
    } else {
        lines.push("_Chưa có project brief. Dùng tool `set_project_brief` để khởi tạo._".to_string());
    }
    lines.push(String::new());

    // Workload by AI
    if !stats.by_ai.is_empty() {
        lines.push("## Workload by AI / Phân bổ theo AI".to_string());
        lines.push(String::new());
        lines.push("| AI | Pending | In Progress | Done | Sent |".to_string());
        lines.push("| --- | ---: | ---: | ---: | ---: |".to_string());
        for (ai, counts) in &stats.by_ai {
            lines.push(format!(
                "| `{}` | {} | {} | {} | {} |",
                ai, counts.pending, counts.in_progress, counts.done, counts.sent
            ));
        }
        lines.push(String::new());
    }

    // Active Tasks
    let mut in_progress: Vec<&Task> = state
        .tasks
        .iter()
        .filter(|t| t.status == "in_progress")
        .collect();
    in_progress.sort_by(|a, b| {
        priority_rank(&b.priority)
            .cmp(&priority_rank(&a.priority))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut pending: Vec<&Task> = state
        .tasks
        .iter()
        .filter(|t| t.status == "pending")
        .collect();
    pending.sort_by(|a, b| {
        priority_rank(&b.priority)
            .cmp(&priority_rank(&a.priority))
            .then_with(|| a.id.cmp(&b.id))
    });

    lines.push("## Active Tasks / Công việc đang hoạt động".to_string());
    lines.push(String::new());

    lines.push(format!("### Đang làm / In Progress ({})", in_progress.len()));
    lines.push(String::new());
    if in_progress.is_empty() {
        lines.push("_Không có task đang làm._".to_string());
        lines.push(String::new());
    } else {
        for task in in_progress {
            lines.push(format_task_markdown(task));
        }
    }

    lines.push(format!("### Chờ xử lý / Pending ({})", pending.len()));
    lines.push(String::new());
    if pending.is_empty() {
        lines.push("_Không có task đang chờ._".to_string());
        lines.push(String::new());
    } else {
        for task in pending {
            lines.push(format_task_markdown(task));
        }
    }

    // Recent Completed Tasks
    let mut done: Vec<&Task> = state.tasks.iter().filter(|t| t.status == "done").collect();
    done.sort_by(|a, b| {
        let ta = a.completed_at.as_deref().unwrap_or(&a.updated_at);
        let tb = b.completed_at.as_deref().unwrap_or(&b.updated_at);
        tb.cmp(ta)
    });
    done.truncate(15);

    lines.push(format!("## Recent Completed Tasks / Hoàn thành gần đây ({})", done.len()));
    lines.push(String::new());
    if done.is_empty() {
        lines.push("_Chưa có task nào hoàn thành._".to_string());
        lines.push(String::new());
    } else {
        for task in done {
            lines.push(format_task_markdown(task));
        }
    }

    // Shared Notes
    let mut notes: Vec<&SharedNote> = state.notes.values().collect();
    notes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    lines.push(format!("## Shared Notes / Ghi chú dùng chung ({})", notes.len()));
    lines.push(String::new());
    if notes.is_empty() {
        lines.push("_Chưa có ghi chú dùng chung._".to_string());
        lines.push(String::new());
    } else {
        for note in notes {
            let author = if note.author.is_empty() { "unknown" } else { &note.author };
            let updated = if note.updated_at.is_empty() { "-" } else { &note.updated_at };
            lines.push(format!("### `{}`", note.key));
            lines.push(format!("_Author: `{}` · Updated: {}_", author, updated));
            lines.push(String::new());
            if note.content.trim().is_empty() {
                lines.push("_Trống_".to_string());
            } else {
                lines.push(note.content.trim().to_string());
            }
            lines.push(String::new());
        }
    }

    lines.join("\n")
}

fn atomic_write_file(file_path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = file_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Không thể tạo thư mục data: {}", e))?;
    }
    let stamp = Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let tmp_name = format!(
        "{}.{}.{}.tmp",
        file_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file"),
        std::process::id(),
        stamp
    );
    let tmp_path = file_path.with_file_name(tmp_name);
    fs::write(&tmp_path, content).map_err(|e| format!("Không thể ghi file tạm: {}", e))?;

    if let Err(rename_err) = fs::rename(&tmp_path, file_path) {
        // Windows sometimes returns error if destination exists; fall back cleanly.
        if file_path.exists() {
            let _ = fs::remove_file(file_path);
            if let Err(err2) = fs::rename(&tmp_path, file_path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("Không thể thay thế file {}: {}", file_path.display(), err2));
            }
        } else {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Không thể lưu file {}: {}", file_path.display(), rename_err));
        }
    }
    Ok(())
}

pub struct HubStore {
    hub_json_path: PathBuf,
    handoff_md_path: PathBuf,
}

impl HubStore {
    pub fn new(data_dir: &Path) -> Self {
        let _ = fs::create_dir_all(data_dir);
        Self {
            hub_json_path: data_dir.join("hub.json"),
            handoff_md_path: data_dir.join("HANDOFF.md"),
        }
    }

    fn load_state(&self) -> HubState {
        if !self.hub_json_path.exists() {
            return HubState::default();
        }
        let raw = match fs::read_to_string(&self.hub_json_path) {
            Ok(s) => s,
            Err(_) => return HubState::default(),
        };
        let mut state: HubState = serde_json::from_str(&raw).unwrap_or_default();
        let max_id = state.tasks.iter().map(|t| t.id).max().unwrap_or(0);
        if state.next_task_id <= max_id {
            state.next_task_id = max_id + 1;
        }
        state
    }

    fn persist(&self, state: &HubState) -> Result<(), String> {
        let json = serde_json::to_string_pretty(state)
            .map_err(|e| format!("Lỗi serialize hub.json: {}", e))?;
        atomic_write_file(&self.hub_json_path, &json)?;
        let md = generate_handoff_markdown(state);
        atomic_write_file(&self.handoff_md_path, &md)?;
        Ok(())
    }

    pub fn set_brief(
        &self,
        title: Option<String>,
        goal: Option<String>,
        rules: Option<String>,
        updated_by: Option<String>,
    ) -> Result<Brief, String> {
        let mut state = self.load_state();
        if let Some(t) = title {
            state.brief.title = t.trim().to_string();
        }
        if let Some(g) = goal {
            state.brief.goal = g.trim().to_string();
        }
        if let Some(r) = rules {
            state.brief.rules = r.trim().to_string();
        }
        if let Some(u) = updated_by {
            state.brief.updated_by = normalize_ai_name(Some(&u), "unknown");
        }
        state.brief.updated_at = Some(now_iso());
        self.persist(&state)?;
        Ok(state.brief)
    }

    pub fn create_task(&self, input: CreateTaskInput) -> Result<Task, String> {
        let clean_title = input.title.trim().to_string();
        if clean_title.is_empty() {
            return Err("Task title is required".to_string());
        }
        let clean_to = normalize_ai_name(input.to_ai.as_deref(), "");
        if clean_to.is_empty() {
            return Err("Target AI (toAi) is required".to_string());
        }
        let clean_from = normalize_ai_name(input.from_ai.as_deref(), "unknown");
        let now = now_iso();

        let mut state = self.load_state();
        let id = state.next_task_id;
        state.next_task_id += 1;

        let task = Task {
            id,
            title: clean_title,
            from_ai: clean_from,
            to_ai: clean_to,
            status: "pending".to_string(),
            priority: normalize_priority(input.priority.as_deref()),
            summary_done: input.summary_done.unwrap_or_default().trim().to_string(),
            files_changed: normalize_files(input.files_changed),
            next_steps: input.next_steps.unwrap_or_default().trim().to_string(),
            open_questions: input.open_questions.unwrap_or_default().trim().to_string(),
            result_summary: String::new(),
            completed_by: String::new(),
            notes: Vec::new(),
            created_at: now.clone(),
            updated_at: now,
            claimed_at: None,
            completed_at: None,
        };
        state.tasks.push(task.clone());
        self.persist(&state)?;
        Ok(task)
    }

    pub fn claim_task(&self, id: u64, ai: &str) -> Result<Task, String> {
        let mut state = self.load_state();
        let task = state
            .tasks
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| format!("Task not found: {}", id))?;
        if task.status == "done" {
            return Err(format!("Task #{} is already done", id));
        }
        let claimer = normalize_ai_name(Some(ai), &task.to_ai);
        let claimer = if claimer.is_empty() {
            "unknown".to_string()
        } else {
            claimer
        };
        let now = now_iso();
        let previous_to = task.to_ai.clone();

        task.status = "in_progress".to_string();
        task.claimed_at = Some(now.clone());
        task.updated_at = now.clone();
        task.to_ai = claimer.clone();
        let note_msg = if !previous_to.is_empty() && previous_to != claimer {
            format!("Claimed by {} (reassigned from {})", claimer, previous_to)
        } else {
            format!("Claimed by {}", claimer)
        };
        task.notes.push(TaskNote {
            author: claimer,
            note: note_msg,
            ts: now,
        });
        let updated = task.clone();
        self.persist(&state)?;
        Ok(updated)
    }

    pub fn complete_task(
        &self,
        id: u64,
        completed_by: &str,
        result_summary: &str,
        files_changed: Vec<String>,
    ) -> Result<Task, String> {
        let mut state = self.load_state();
        let task = state
            .tasks
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| format!("Task not found: {}", id))?;
        let now = now_iso();
        let finisher = normalize_ai_name(Some(completed_by), &task.to_ai);
        let finisher = if finisher.is_empty() {
            "unknown".to_string()
        } else {
            finisher
        };

        let mut merged = task.files_changed.clone();
        merged.extend(files_changed);
        task.files_changed = normalize_files(merged);
        task.status = "done".to_string();
        task.completed_by = finisher;
        task.result_summary = result_summary.trim().to_string();
        task.completed_at = Some(now.clone());
        task.updated_at = now;
        let updated = task.clone();
        self.persist(&state)?;
        Ok(updated)
    }

    pub fn add_task_note(&self, id: u64, author: &str, note: &str) -> Result<Task, String> {
        let clean_note = note.trim();
        if clean_note.is_empty() {
            return Err("Note text is required".to_string());
        }
        let mut state = self.load_state();
        let task = state
            .tasks
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| format!("Task not found: {}", id))?;
        let now = now_iso();
        task.notes.push(TaskNote {
            author: normalize_ai_name(Some(author), "unknown"),
            note: clean_note.to_string(),
            ts: now.clone(),
        });
        task.updated_at = now;
        let updated = task.clone();
        self.persist(&state)?;
        Ok(updated)
    }

    pub fn save_note(
        &self,
        key: &str,
        content: &str,
        author: Option<&str>,
    ) -> Result<SharedNote, String> {
        let clean_key = key.trim().to_string();
        if clean_key.is_empty() {
            return Err("Note key is required".to_string());
        }
        let mut state = self.load_state();
        let record = SharedNote {
            key: clean_key.clone(),
            content: content.to_string(),
            author: normalize_ai_name(author, "unknown"),
            updated_at: now_iso(),
        };
        state.notes.insert(clean_key, record.clone());
        self.persist(&state)?;
        Ok(record)
    }

    pub fn get_latest_checkpoint(&self, project_dir: Option<&str>) -> Option<Checkpoint> {
        let state = self.load_state();
        find_latest_checkpoint(&state.checkpoints, project_dir)
    }

    pub fn clear_all(&self) -> Result<(), String> {
        let empty = HubState {
            brief: Brief::default(),
            tasks: Vec::new(),
            notes: BTreeMap::new(),
            checkpoints: Vec::new(),
            next_task_id: 1,
        };
        self.persist(&empty)?;
        if let Some(data_dir) = self.hub_json_path.parent() {
            let audit_path = data_dir.join("audit.jsonl");
            if audit_path.exists() {
                fs::remove_file(&audit_path)
                    .map_err(|e| format!("Không thể xóa audit.jsonl: {}", e))?;
            }
        }
        Ok(())
    }

    pub fn get_snapshot(&self) -> HubSnapshot {
        let state = self.load_state();
        let mut tasks = state.tasks.clone();
        tasks.sort_by(|a, b| b.id.cmp(&a.id));

        let mut notes: Vec<SharedNote> = state.notes.values().cloned().collect();
        notes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

        let latest_checkpoint = find_latest_checkpoint(&state.checkpoints, None);
        let mut checkpoints: Vec<Checkpoint> = state.checkpoints.into_iter().rev().collect();
        checkpoints.truncate(20);

        let stats = compute_stats(&state.tasks);
        HubSnapshot {
            brief: state.brief,
            tasks,
            notes,
            latest_checkpoint,
            checkpoints,
            stats,
        }
    }
}

pub fn append_audit_event(data_dir: &Path, entry: &serde_json::Value) -> Result<(), String> {
    use std::io::Write;
    fs::create_dir_all(data_dir).map_err(|e| format!("Không thể tạo thư mục data: {}", e))?;
    let log_path = data_dir.join("audit.jsonl");
    let line = serde_json::to_string(entry)
        .map_err(|e| format!("Không thể serialize audit event: {}", e))?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("Không thể mở audit.jsonl: {}", e))?;
    writeln!(file, "{}", line).map_err(|e| format!("Không thể ghi audit.jsonl: {}", e))?;
    Ok(())
}

pub fn read_recent_audit(data_dir: &Path, limit: usize) -> Vec<serde_json::Value> {
    if limit == 0 {
        return Vec::new();
    }
    let log_path = data_dir.join("audit.jsonl");
    if !log_path.exists() {
        return Vec::new();
    }
    let raw = match fs::read_to_string(log_path) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let mut entries = Vec::new();
    for line in raw.lines().rev() {
        if entries.len() >= limit {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            entries.push(val);
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_brief_task_note_roundtrip_and_markdown() {
        let temp_dir = std::env::temp_dir().join(format!(
            "ai_handoff_hub_test_{}_{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let store = HubStore::new(&temp_dir);

        let brief = store
            .set_brief(
                Some("Demo App".to_string()),
                Some("Build native Rust app".to_string()),
                Some("No tokio".to_string()),
                Some("Claude".to_string()),
            )
            .expect("set_brief should succeed");
        assert_eq!(brief.title, "Demo App");
        assert_eq!(brief.updated_by, "claude");

        let task = store
            .create_task(CreateTaskInput {
                title: "Implement System Tray".to_string(),
                from_ai: Some("claude".to_string()),
                to_ai: Some("Gemini".to_string()),
                priority: Some("high".to_string()),
                summary_done: Some("UI extracted".to_string()),
                files_changed: vec!["src/main.rs".to_string(), "src/main.rs".to_string()],
                next_steps: Some("Add menu items".to_string()),
                open_questions: None,
            })
            .expect("create_task should succeed");
        assert_eq!(task.id, 1);
        assert_eq!(task.to_ai, "gemini");
        assert_eq!(task.files_changed, vec!["src/main.rs"]);

        let note = store
            .save_note("arch", "Pure sync threads", Some("ChatGPT"))
            .expect("save_note should succeed");
        assert_eq!(note.key, "arch");
        assert_eq!(note.author, "chatgpt");

        let snap = store.get_snapshot();
        assert_eq!(snap.stats.total, 1);
        assert_eq!(snap.stats.pending, 1);
        assert_eq!(snap.notes.len(), 1);

        let md = fs::read_to_string(temp_dir.join("HANDOFF.md")).expect("HANDOFF.md missing");
        assert!(md.contains("Demo App"));
        assert!(md.contains("Implement System Tray"));
        assert!(md.contains("claude -> gemini"));
        assert!(md.contains("Pure sync threads"));

        let hub_json = fs::read_to_string(temp_dir.join("hub.json")).expect("hub.json missing");
        assert!(hub_json.contains("\"nextTaskId\": 2"));
        assert!(hub_json.contains("\"fromAi\": \"claude\""));

        let claimed = store.claim_task(task.id, "gemini").expect("claim should succeed");
        assert_eq!(claimed.status, "in_progress");
        assert!(claimed.claimed_at.is_some());

        let noted = store
            .add_task_note(task.id, "gemini", "Starting work")
            .expect("note should succeed");
        assert!(noted.notes.iter().any(|n| n.note == "Starting work"));

        let done = store
            .complete_task(
                task.id,
                "gemini",
                "Tray icon implemented",
                vec!["src/main.rs".to_string(), "src/tray.rs".to_string()],
            )
            .expect("complete should succeed");
        assert_eq!(done.status, "done");
        assert_eq!(done.completed_by, "gemini");
        assert_eq!(done.result_summary, "Tray icon implemented");
        assert_eq!(done.files_changed, vec!["src/main.rs", "src/tray.rs"]);

        let audit_ev = serde_json::json!({
            "ts": now_iso(),
            "tool": "pipeline_step",
            "ok": true,
            "durationMs": 123,
            "args": { "ai": "gemini" }
        });
        append_audit_event(&temp_dir, &audit_ev).expect("append audit should succeed");
        let recent = read_recent_audit(&temp_dir, 10);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0]["tool"], "pipeline_step");

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn hub_loads_legacy_json_without_checkpoints_and_renders_checkpoint() {
        let temp_dir = std::env::temp_dir().join(format!(
            "ai_handoff_hub_cp_test_{}_{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&temp_dir).unwrap();

        // Legacy hub.json missing `checkpoints`
        let legacy = r#"{
            "brief": { "title": "Legacy" },
            "tasks": [],
            "notes": {},
            "nextTaskId": 1
        }"#;
        fs::write(temp_dir.join("hub.json"), legacy).unwrap();

        let store = HubStore::new(&temp_dir);
        let snap_legacy = store.get_snapshot();
        assert!(snap_legacy.latest_checkpoint.is_none());
        assert!(snap_legacy.checkpoints.is_empty());

        // hub.json with checkpoints matching @v3-mcp schema
        let with_cp = serde_json::json!({
            "brief": { "title": "V3" },
            "tasks": [],
            "notes": {},
            "checkpoints": [
                {
                    "id": "cp-1",
                    "ai": "claude",
                    "projectDir": "C:\\proj-a",
                    "summary": "First cp",
                    "decisions": ["Use Rust"],
                    "modifiedFiles": ["src/main.rs"],
                    "openIssues": ["Check UI"],
                    "nextFocus": "Wire switch route",
                    "createdAt": "2026-12-23T07:00:00.000Z"
                },
                {
                    "id": "cp-2",
                    "ai": "gemini",
                    "projectDir": "C:\\proj-b",
                    "summary": "Second cp",
                    "decisions": [],
                    "modifiedFiles": [],
                    "openIssues": [],
                    "nextFocus": "Verify",
                    "createdAt": "2026-12-23T07:05:00.000Z"
                }
            ],
            "nextTaskId": 1
        });
        fs::write(
            temp_dir.join("hub.json"),
            serde_json::to_string_pretty(&with_cp).unwrap(),
        )
        .unwrap();

        let snap = store.get_snapshot();
        assert_eq!(snap.checkpoints.len(), 2);
        assert_eq!(snap.checkpoints[0].id, "cp-2");
        assert_eq!(snap.latest_checkpoint.as_ref().unwrap().id, "cp-2");

        // Project-dir matching (case-insensitive on Windows, trailing slash trimmed)
        let match_a = store
            .get_latest_checkpoint(Some("c:/proj-a/"))
            .expect("should match proj-a");
        assert_eq!(match_a.id, "cp-1");
        assert_eq!(match_a.ai, "claude");

        // Non-matching dir falls back to newest overall
        let fallback = store
            .get_latest_checkpoint(Some("C:\\unknown"))
            .expect("should fallback");
        assert_eq!(fallback.id, "cp-2");

        // Trigger HANDOFF.md render via brief update
        store
            .set_brief(Some("V3".to_string()), None, None, Some("claude".to_string()))
            .unwrap();
        let md = fs::read_to_string(temp_dir.join("HANDOFF.md")).unwrap();
        let cp_pos = md.find("Latest Checkpoint").unwrap();
        let brief_pos = md.find("Project Brief").unwrap();
        assert!(cp_pos < brief_pos, "Latest Checkpoint must appear above Project Brief");
        assert!(md.contains("Second cp"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn hub_clear_all_resets_state_and_removes_audit() {
        let temp_dir = std::env::temp_dir().join(format!(
            "ai_handoff_hub_clear_test_{}_{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let store = HubStore::new(&temp_dir);
        store
            .set_brief(Some("Temp".to_string()), Some("Goal".to_string()), None, Some("claude".to_string()))
            .unwrap();
        store
            .create_task(CreateTaskInput {
                title: "Old Task".to_string(),
                from_ai: Some("claude".to_string()),
                to_ai: Some("gemini".to_string()),
                priority: None,
                summary_done: None,
                files_changed: Vec::new(),
                next_steps: None,
                open_questions: None,
            })
            .unwrap();
        store.save_note("k", "v", Some("claude")).unwrap();
        append_audit_event(&temp_dir, &serde_json::json!({ "ts": now_iso(), "tool": "read_file", "ok": true }))
            .unwrap();
        assert!(temp_dir.join("audit.jsonl").exists());

        store.clear_all().expect("clear_all should succeed");

        let snap = store.get_snapshot();
        assert_eq!(snap.stats.total, 0);
        assert!(snap.notes.is_empty());
        assert!(snap.checkpoints.is_empty());
        assert!(snap.latest_checkpoint.is_none());
        assert!(snap.brief.title.is_empty());
        assert!(!temp_dir.join("audit.jsonl").exists());
        let md = fs::read_to_string(temp_dir.join("HANDOFF.md")).unwrap();
        assert!(md.contains("0 tasks"));

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
