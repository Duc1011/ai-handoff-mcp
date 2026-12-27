//! Handoff history: tasks, checkpoints, notes and project briefs in data/hub.json.
//!
//! The Node servers (src/hub-store.mjs) write to the same file, so nothing is kept in memory
//! between calls. Each change happens under a cross-process lock: read the latest file, apply the
//! change, replace the file.
//!
//! Every record belongs to one project (`project_dir`), to all projects (`shared`, only when
//! someone chose that), or to neither: records from v1.0.0 that did not say which project they were
//! for stay unassigned, and hidden from every project, until the user assigns them.

use crate::project::{clean_project_dir, project_key};
use crate::storage::{atomic_write, read_last_lines, read_text, FileLock, LOCK_TIMEOUT};
use chrono::Utc;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const SCHEMA_VERSION: u32 = 2;
const SNAPSHOT_CHECKPOINTS_LIMIT: usize = 20;
const MAX_CLOSED_IN_MARKDOWN: usize = 15;
const MAX_MIGRATION_BACKUPS: usize = 5;
const TASK_STATUSES: [&str; 5] = ["pending", "in_progress", "done", "failed", "cancelled"];
const AUDIT_ARCHIVES: [&str; 3] = ["audit.1.jsonl", "audit.2.jsonl", "audit.3.jsonl"];

pub const DAMAGED_MESSAGE: &str =
    "File lịch sử data\\hub.json bị mất hoặc hỏng nên app đã dừng đọc và ghi để không làm mất dữ liệu. \
     Bản tốt gần nhất vẫn còn ở hub.json.bak.";

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

/// Accept `null` and other scalars where text is expected, as the Node side does.
fn lenient_text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        Value::Null => String::new(),
        other => other.to_string(),
    })
}

fn lenient_list<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(items) => clean_list(items.iter().filter_map(|v| v.as_str())),
        Value::String(s) => clean_list(s.split(['\n', '\r'])),
        _ => Vec::new(),
    })
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Fields this version does not know about, kept so that a newer version's data survives.
type Extra = Map<String, Value>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Brief {
    #[serde(deserialize_with = "lenient_text")]
    pub title: String,
    #[serde(deserialize_with = "lenient_text")]
    pub goal: String,
    #[serde(deserialize_with = "lenient_text")]
    pub rules: String,
    #[serde(deserialize_with = "lenient_text")]
    pub updated_by: String,
    pub updated_at: Option<String>,
    #[serde(deserialize_with = "lenient_text", skip_serializing_if = "String::is_empty")]
    pub project_dir: String,
    #[serde(skip_serializing_if = "is_false")]
    pub shared: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Brief {
    fn is_set(&self) -> bool {
        !(self.title.is_empty() && self.goal.is_empty() && self.rules.is_empty())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskNote {
    #[serde(deserialize_with = "lenient_text")]
    pub author: String,
    #[serde(deserialize_with = "lenient_text")]
    pub note: String,
    #[serde(deserialize_with = "lenient_text")]
    pub ts: String,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Task {
    pub id: u64,
    #[serde(deserialize_with = "lenient_text")]
    pub title: String,
    #[serde(deserialize_with = "lenient_text")]
    pub from_ai: String,
    #[serde(deserialize_with = "lenient_text")]
    pub to_ai: String,
    #[serde(deserialize_with = "lenient_text")]
    pub status: String,
    #[serde(deserialize_with = "lenient_text")]
    pub priority: String,
    #[serde(deserialize_with = "lenient_text")]
    pub summary_done: String,
    #[serde(deserialize_with = "lenient_list")]
    pub files_changed: Vec<String>,
    #[serde(deserialize_with = "lenient_text")]
    pub next_steps: String,
    #[serde(deserialize_with = "lenient_text")]
    pub open_questions: String,
    #[serde(deserialize_with = "lenient_text")]
    pub result_summary: String,
    #[serde(deserialize_with = "lenient_text")]
    pub completed_by: String,
    pub notes: Vec<TaskNote>,
    #[serde(deserialize_with = "lenient_text")]
    pub created_at: String,
    #[serde(deserialize_with = "lenient_text")]
    pub updated_at: String,
    pub claimed_at: Option<String>,
    pub completed_at: Option<String>,
    #[serde(deserialize_with = "lenient_text")]
    pub project_dir: String,
    #[serde(skip_serializing_if = "is_false")]
    pub shared: bool,
    /// Set while a CLI run started by this app owns the task.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SharedNote {
    #[serde(deserialize_with = "lenient_text")]
    pub key: String,
    #[serde(deserialize_with = "lenient_text")]
    pub content: String,
    #[serde(deserialize_with = "lenient_text")]
    pub author: String,
    #[serde(deserialize_with = "lenient_text")]
    pub updated_at: String,
    #[serde(deserialize_with = "lenient_text")]
    pub project_dir: String,
    #[serde(skip_serializing_if = "is_false")]
    pub shared: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Checkpoint {
    #[serde(deserialize_with = "lenient_text")]
    pub id: String,
    #[serde(deserialize_with = "lenient_text")]
    pub ai: String,
    #[serde(deserialize_with = "lenient_text")]
    pub project_dir: String,
    #[serde(deserialize_with = "lenient_text")]
    pub summary: String,
    #[serde(deserialize_with = "lenient_list")]
    pub decisions: Vec<String>,
    #[serde(deserialize_with = "lenient_list")]
    pub modified_files: Vec<String>,
    #[serde(deserialize_with = "lenient_list")]
    pub open_issues: Vec<String>,
    #[serde(deserialize_with = "lenient_text")]
    pub next_focus: String,
    #[serde(deserialize_with = "lenient_text")]
    pub created_at: String,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubState {
    /// Missing in files written by v1.0.0.
    #[serde(default = "first_schema_version")]
    pub schema_version: u32,
    /// Brief from v1.0.0, not assigned to a project.
    #[serde(default)]
    pub brief: Brief,
    #[serde(default)]
    pub briefs: BTreeMap<String, Brief>,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub notes: BTreeMap<String, SharedNote>,
    #[serde(default)]
    pub checkpoints: Vec<Checkpoint>,
    #[serde(default)]
    pub next_task_id: u64,
    #[serde(flatten)]
    pub extra: Extra,
}

fn first_schema_version() -> u32 {
    1
}

impl Default for HubState {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            brief: Brief::default(),
            briefs: BTreeMap::new(),
            tasks: Vec::new(),
            notes: BTreeMap::new(),
            checkpoints: Vec::new(),
            next_task_id: 1,
            extra: Extra::new(),
        }
    }
}

/// Parse strictly: a file that is not a valid history is reported, never treated as an empty one.
fn parse_state(raw: &str) -> Result<HubState, String> {
    let mut state: HubState = serde_json::from_str(raw).map_err(|_| DAMAGED_MESSAGE.to_string())?;
    if state.tasks.iter().any(|t| t.id == 0) {
        return Err(DAMAGED_MESSAGE.to_string());
    }
    for (map_key, note) in state.notes.iter_mut() {
        if note.key.is_empty() {
            note.key = map_key.clone();
        }
    }
    let highest = state.tasks.iter().map(|t| t.id).max().unwrap_or(0);
    state.next_task_id = state.next_task_id.max(highest + 1);
    Ok(state)
}

// ---------------------------------------------------------------------------
// Which project a record belongs to
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Project(String),
    Shared,
    Unassigned,
}

impl Scope {
    fn of(project_dir: &str, shared: bool) -> Self {
        if shared {
            return Scope::Shared;
        }
        match project_key(project_dir) {
            key if key.is_empty() => Scope::Unassigned,
            key => Scope::Project(key),
        }
    }

    pub fn project(dir: &str) -> Self {
        Self::of(dir, false)
    }

    /// A project sees its own records plus the ones deliberately shared with all projects.
    fn can_see(&self, other: &Scope) -> bool {
        self == other || *other == Scope::Shared
    }
}

impl Task {
    fn scope(&self) -> Scope {
        Scope::of(&self.project_dir, self.shared)
    }

    fn is_active(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "in_progress")
    }

    fn ended_at(&self) -> &str {
        self.completed_at.as_deref().unwrap_or(&self.updated_at)
    }
}

impl SharedNote {
    fn scope(&self) -> Scope {
        Scope::of(&self.project_dir, self.shared)
    }
}

impl Checkpoint {
    fn scope(&self) -> Scope {
        Scope::of(&self.project_dir, false)
    }
}

impl Brief {
    fn scope(&self) -> Scope {
        Scope::of(&self.project_dir, self.shared)
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
pub struct AiStats {
    pub pending: usize,
    pub in_progress: usize,
    pub done: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub sent: usize,
    pub total: usize,
}

impl AiStats {
    fn count(&mut self, status: &str) {
        match status {
            "pending" => self.pending += 1,
            "in_progress" => self.in_progress += 1,
            "done" => self.done += 1,
            "failed" => self.failed += 1,
            "cancelled" => self.cancelled += 1,
            _ => {}
        }
        self.total += 1;
    }

    fn get(&self, status: &str) -> usize {
        match status {
            "pending" => self.pending,
            "in_progress" => self.in_progress,
            "done" => self.done,
            "failed" => self.failed,
            _ => self.cancelled,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HubStats {
    #[serde(flatten)]
    pub all: AiStats,
    #[serde(rename = "byAi")]
    pub by_ai: BTreeMap<String, AiStats>,
}

fn compute_stats<'a>(tasks: impl IntoIterator<Item = &'a Task>) -> HubStats {
    let mut stats = HubStats::default();
    for task in tasks {
        stats.all.count(&task.status);
        let target = if task.to_ai.is_empty() { "unassigned" } else { &task.to_ai };
        stats.by_ai.entry(target.to_string()).or_default().count(&task.status);
        if !task.from_ai.is_empty() {
            stats.by_ai.entry(task.from_ai.clone()).or_default().sent += 1;
        }
    }
    stats
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    #[serde(skip)]
    key: String,
    pub project_dir: String,
    pub tasks: usize,
    pub checkpoints: usize,
    pub notes: usize,
    pub last_activity: String,
}

/// Projects that have any record, most recently active first.
fn list_projects(state: &HubState) -> Vec<ProjectSummary> {
    let mut found: HashMap<String, ProjectSummary> = HashMap::new();
    let mut add = |scope: Scope, dir: &str, when: &str, kind: usize| {
        let Scope::Project(key) = scope else { return };
        let entry = found.entry(key.clone()).or_insert_with(|| ProjectSummary {
            key,
            project_dir: dir.to_string(),
            tasks: 0,
            checkpoints: 0,
            notes: 0,
            last_activity: String::new(),
        });
        if when > entry.last_activity.as_str() {
            entry.last_activity = when.to_string();
        }
        match kind {
            0 => entry.checkpoints += 1,
            1 => entry.tasks += 1,
            2 => entry.notes += 1,
            _ => {}
        }
    };
    for c in &state.checkpoints {
        add(c.scope(), &c.project_dir, &c.created_at, 0);
    }
    for t in &state.tasks {
        add(t.scope(), &t.project_dir, &t.updated_at, 1);
    }
    for n in state.notes.values() {
        add(n.scope(), &n.project_dir, &n.updated_at, 2);
    }
    for b in state.briefs.values().filter(|b| b.is_set()) {
        add(b.scope(), &b.project_dir, b.updated_at.as_deref().unwrap_or(""), 3);
    }
    let mut projects: Vec<_> = found.into_values().collect();
    projects.sort_by(|a, b| b.last_activity.cmp(&a.last_activity).then_with(|| a.key.cmp(&b.key)));
    projects
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UnassignedCounts {
    pub tasks: usize,
    pub checkpoints: usize,
    pub notes: usize,
    pub brief: usize,
}

fn count_unassigned(state: &HubState) -> UnassignedCounts {
    UnassignedCounts {
        tasks: state.tasks.iter().filter(|t| t.scope() == Scope::Unassigned).count(),
        checkpoints: state.checkpoints.iter().filter(|c| c.scope() == Scope::Unassigned).count(),
        notes: state.notes.values().filter(|n| n.scope() == Scope::Unassigned).count(),
        brief: usize::from(state.brief.is_set()),
    }
}

/// One record waiting for the user to say which project it belongs to.
#[derive(Debug, Clone, Serialize)]
pub struct UnassignedRecord {
    pub kind: &'static str,
    pub id: String,
    pub title: String,
    pub detail: String,
    pub when: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubSnapshot {
    pub brief: Brief,
    pub tasks: Vec<Task>,
    pub notes: Vec<SharedNote>,
    pub latest_checkpoint: Option<Checkpoint>,
    pub checkpoints: Vec<Checkpoint>,
    pub stats: HubStats,
    pub projects: Vec<ProjectSummary>,
    pub unassigned: UnassignedCounts,
}

fn sorted_notes(state: &HubState, wanted: impl Fn(&Scope) -> bool) -> Vec<&SharedNote> {
    let mut notes: Vec<_> = state.notes.values().filter(|n| wanted(&n.scope())).collect();
    notes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.key.cmp(&b.key)));
    notes
}

fn brief_of<'a>(state: &'a HubState, scope: &Scope) -> Option<&'a Brief> {
    match scope {
        Scope::Unassigned => Some(&state.brief),
        _ => state.briefs.values().find(|b| b.scope() == *scope),
    }
    .filter(|b| b.is_set())
}

// ---------------------------------------------------------------------------
// HANDOFF.md (same output as renderHandoffMarkdown in src/hub-store.mjs)
// ---------------------------------------------------------------------------

fn inline(value: &str) -> String {
    value.replace("\r\n", " ").replace('\n', " ").trim().to_string()
}

fn or<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() {
        fallback
    } else {
        value
    }
}

fn code_list(items: &[String]) -> String {
    items.iter().map(|f| format!("`{}`", f)).collect::<Vec<_>>().join(", ")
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

fn render_task(task: &Task, out: &mut Vec<String>) {
    out.push(format!("#### #{} [{}] {}", task.id, or(&task.priority, "normal").to_uppercase(), inline(&task.title)));
    out.push(format!(
        "- **Handoff / Luồng:** `{} -> {}` | **Status:** `{}` | **Updated:** {}",
        or(&task.from_ai, "?"),
        or(&task.to_ai, "?"),
        task.status,
        or(&task.updated_at, or(&task.created_at, "-"))
    ));
    for (label, value) in [
        ("Done / Đã làm", &task.summary_done),
        ("Next steps / Bước tiếp", &task.next_steps),
        ("Open questions / Câu hỏi mở", &task.open_questions),
    ] {
        if !value.is_empty() {
            out.push(format!("- **{}:** {}", label, inline(value)));
        }
    }
    if !task.result_summary.is_empty() {
        let by = if task.completed_by.is_empty() { String::new() } else { format!(" _(by `{}`)_", task.completed_by) };
        out.push(format!("- **Result / Kết quả:** {}{}", inline(&task.result_summary), by));
    }
    if !task.files_changed.is_empty() {
        out.push(format!("- **Files:** {}", code_list(&task.files_changed)));
    }
    if !task.notes.is_empty() {
        out.push("- **Notes / Ghi chú:**".to_string());
        for n in &task.notes {
            out.push(format!("  - `{}` ({}): {}", or(&n.author, "unknown"), or(&n.ts, "-"), inline(&n.note)));
        }
    }
    out.push(String::new());
}

fn render_checkpoint(cp: Option<&Checkpoint>, out: &mut Vec<String>) {
    out.extend(["## Latest Checkpoint / Checkpoint mới nhất".to_string(), String::new()]);
    let Some(cp) = cp else {
        out.push("_Chưa có checkpoint. Nhắn AI \"Lưu checkpoint lại\" (tool `save_checkpoint`) trước khi chuyển AI._".to_string());
        out.push(String::new());
        return;
    };
    out.push(format!("- **AI:** `{}` | **Time:** {} | **ID:** `{}`", or(&cp.ai, "unknown"), or(&cp.created_at, "-"), cp.id));
    if !cp.summary.is_empty() {
        out.push(format!("- **Summary / Tóm tắt:** {}", inline(&cp.summary)));
    }
    let list = |label: &str, items: &[String], out: &mut Vec<String>| {
        if !items.is_empty() {
            out.push(format!("- **{}:**", label));
            out.extend(items.iter().map(|i| format!("  - {}", inline(i))));
        }
    };
    list("Decisions / Quyết định", &cp.decisions, out);
    if !cp.modified_files.is_empty() {
        out.push(format!("- **Modified files / File đã sửa:** {}", code_list(&cp.modified_files)));
    }
    list("Open issues / Vấn đề mở", &cp.open_issues, out);
    if !cp.next_focus.is_empty() {
        out.push(format!("- **Next focus / Trọng tâm tiếp theo:** {}", inline(&cp.next_focus)));
    }
    out.push(String::new());
}

fn render_scope(state: &HubState, scope: &Scope, heading: &str, with_checkpoint: bool, out: &mut Vec<String>) {
    out.extend([format!("# {}", heading), String::new()]);
    let checkpoint = state.checkpoints.iter().rev().find(|c| c.scope() == *scope);
    if with_checkpoint || checkpoint.is_some() {
        render_checkpoint(checkpoint, out);
    }

    if let Some(brief) = brief_of(state, scope) {
        out.extend(["## Project Brief / Tóm tắt dự án".to_string(), String::new()]);
        if !brief.title.is_empty() {
            out.push(format!("- **Title / Tiêu đề:** {}", inline(&brief.title)));
        }
        if !brief.goal.is_empty() {
            out.push(format!("- **Goal / Mục tiêu:** {}", brief.goal.trim()));
        }
        if !brief.rules.is_empty() {
            out.push(format!("- **Rules / Quy tắc:**\n\n{}\n", brief.rules.trim()));
        }
        let when = brief.updated_at.as_deref().unwrap_or("-");
        out.push(format!("- **Updated by / Cập nhật bởi:** `{}` ({})", or(&brief.updated_by, "-"), when));
        out.push(String::new());
    }

    let own: Vec<&Task> = state.tasks.iter().filter(|t| t.scope() == *scope).collect();
    let active = |status: &str| {
        let mut list: Vec<&Task> = own.iter().copied().filter(|t| t.status == status).collect();
        list.sort_by_key(|t| (Reverse(priority_rank(&t.priority)), t.id));
        list
    };
    let (in_progress, pending) = (active("in_progress"), active("pending"));
    if !in_progress.is_empty() || !pending.is_empty() {
        out.extend(["## Active Tasks / Công việc đang hoạt động".to_string(), String::new()]);
        out.extend([format!("### Đang làm / In Progress ({})", in_progress.len()), String::new()]);
        in_progress.iter().for_each(|t| render_task(t, out));
        out.extend([format!("### Chờ xử lý / Pending ({})", pending.len()), String::new()]);
        pending.iter().for_each(|t| render_task(t, out));
    }

    let mut closed: Vec<&Task> = own.iter().copied().filter(|t| !t.is_active()).collect();
    closed.sort_by(|a, b| b.ended_at().cmp(a.ended_at()).then_with(|| b.id.cmp(&a.id)));
    closed.truncate(MAX_CLOSED_IN_MARKDOWN);
    if !closed.is_empty() {
        out.extend([format!("## Recently Closed Tasks / Kết thúc gần đây ({})", closed.len()), String::new()]);
        closed.iter().for_each(|t| render_task(t, out));
    }

    let notes = sorted_notes(state, |s| s == scope);
    if !notes.is_empty() {
        out.extend([format!("## Notes / Ghi chú ({})", notes.len()), String::new()]);
        for note in notes {
            out.push(format!("### `{}`", note.key));
            out.push(format!("_Author: `{}` · Updated: {}_", or(&note.author, "unknown"), or(&note.updated_at, "-")));
            out.push(String::new());
            out.push(or(note.content.trim(), "_Trống_").to_string());
            out.push(String::new());
        }
    }
}

pub fn render_handoff_markdown(state: &HubState, now: &str) -> String {
    let stats = compute_stats(&state.tasks);
    let projects = list_projects(state);
    let by_status: Vec<String> = TASK_STATUSES.iter().map(|s| format!("{} {}", stats.all.get(s), s)).collect();
    let mut out = vec![
        "# AI Handoff Hub — HANDOFF.md".to_string(),
        String::new(),
        format!("> Auto-generated snapshot / Bản chụp tự động — Updated: `{}`", now),
        String::new(),
        format!(
            "**Summary / Tổng quan:** {} projects | {} tasks ({}) | {} notes | {} checkpoints",
            projects.len(),
            stats.all.total,
            by_status.join(" · "),
            state.notes.len(),
            state.checkpoints.len()
        ),
        String::new(),
    ];
    for project in &projects {
        let heading = format!("Project / Dự án: `{}`", project.project_dir);
        render_scope(state, &Scope::Project(project.key.clone()), &heading, true, &mut out);
    }
    for (scope, heading) in [
        (Scope::Shared, "Shared with all projects / Dùng chung mọi dự án"),
        (Scope::Unassigned, "Not assigned to a project / Chưa gán dự án"),
    ] {
        let has_records = state.tasks.iter().any(|t| t.scope() == scope)
            || state.checkpoints.iter().any(|c| c.scope() == scope)
            || state.notes.values().any(|n| n.scope() == scope)
            || brief_of(state, &scope).is_some();
        if has_records {
            render_scope(state, &scope, heading, false, &mut out);
        }
    }
    if !stats.by_ai.is_empty() {
        out.extend([
            "# Workload by AI / Phân bổ theo AI".to_string(),
            String::new(),
            "| AI | Pending | In Progress | Done | Failed | Cancelled | Sent |".to_string(),
            "| --- | ---: | ---: | ---: | ---: | ---: | ---: |".to_string(),
        ]);
        for (ai, c) in &stats.by_ai {
            out.push(format!(
                "| `{}` | {} | {} | {} | {} | {} | {} |",
                ai, c.pending, c.in_progress, c.done, c.failed, c.cancelled, c.sent
            ));
        }
        out.push(String::new());
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct CreateTaskInput {
    pub title: String,
    pub from_ai: String,
    pub to_ai: String,
    pub summary_done: String,
    pub files_changed: Vec<String>,
    pub next_steps: String,
    pub open_questions: String,
    pub priority: String,
    pub project_dir: String,
}

/// How a task ended without a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Failed,
    Cancelled,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn clean_list<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty() && seen.insert(s.to_string()))
        .map(str::to_string)
        .collect()
}

fn ai_name(name: &str, fallback: &str) -> String {
    or(&name.trim().to_lowercase(), fallback).to_string()
}

fn normalize_priority(priority: &str) -> String {
    match priority.trim().to_lowercase().as_str() {
        known @ ("low" | "high" | "urgent") => known.to_string(),
        _ => "normal".to_string(),
    }
}

pub struct HubStore {
    dir: PathBuf,
    hub_path: PathBuf,
    backup_path: PathBuf,
    markdown_path: PathBuf,
    lock_path: PathBuf,
    /// Threads of this app queue here instead of all polling the file lock.
    gate: Mutex<()>,
}

impl HubStore {
    pub fn new(data_dir: &Path) -> Self {
        let store = Self {
            dir: data_dir.to_path_buf(),
            hub_path: data_dir.join("hub.json"),
            backup_path: data_dir.join("hub.json.bak"),
            markdown_path: data_dir.join("HANDOFF.md"),
            lock_path: data_dir.join("hub.lock"),
            gate: Mutex::new(()),
        };
        // Upgrade right away. A damaged file is reported by every later call as well.
        if matches!(store.read(), Ok(state) if state.schema_version < SCHEMA_VERSION) {
            if let Err(err) = store.change(|_| Ok(())) {
                eprintln!("[hub] {}", err);
            }
        }
        store
    }

    fn read(&self) -> Result<HubState, String> {
        let load = || {
            read_text(&self.hub_path).map_err(|e| format!("Không thể đọc {}: {}", self.hub_path.display(), e))
        };
        let mut raw = load()?;
        // No history yet is fine. A history that vanished while its backup is still there is not:
        // starting over would replace the only good copy.
        for attempt in 0.. {
            if raw.is_some() || !self.backup_path.exists() {
                break;
            }
            if attempt == 5 {
                return Err(DAMAGED_MESSAGE.to_string());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            raw = load()?;
        }
        raw.map_or_else(|| Ok(HubState::default()), |text| parse_state(&text))
    }

    /// v1.0.0 → v1.0.1: keep an untouched copy of the old files before the first write.
    fn upgrade(&self, state: &mut HubState) -> Result<(), String> {
        if state.schema_version >= SCHEMA_VERSION {
            return Ok(());
        }
        let backups = self.dir.join("backups");
        let failed = |e: std::io::Error| format!("Không thể sao lưu dữ liệu cũ, nên chưa nâng cấp: {}", e);
        fs::create_dir_all(&backups).map_err(failed)?;
        let existing = fs::read_dir(&backups)
            .map_err(failed)?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("before-v1.0.1-"))
            .count();
        if existing < MAX_MIGRATION_BACKUPS {
            let target = backups.join(format!("before-v1.0.1-{}", now_iso().replace([':', '.'], "-")));
            fs::create_dir_all(&target).map_err(failed)?;
            for file in [&self.hub_path, &self.backup_path, &self.markdown_path] {
                if let (true, Some(name)) = (file.exists(), file.file_name()) {
                    fs::copy(file, target.join(name)).map_err(failed)?;
                }
            }
        }
        state.schema_version = SCHEMA_VERSION;
        Ok(())
    }

    fn save(&self, state: &HubState) -> Result<(), String> {
        let json = serde_json::to_string_pretty(state).map_err(|e| format!("Lỗi serialize hub.json: {}", e))?;
        atomic_write(&self.hub_path, &json)?;
        // The history itself is safe from here on. The copy and the readable summary are extras: a
        // failure there must not make the caller believe the change was lost and repeat it.
        for (path, content) in [
            (&self.backup_path, json),
            (&self.markdown_path, render_handoff_markdown(state, &now_iso())),
        ] {
            if let Err(err) = atomic_write(path, &content) {
                eprintln!("[hub] hub.json was saved, but: {}", err);
            }
        }
        Ok(())
    }

    fn locked<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let _gate = self.gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let _lock = FileLock::acquire(&self.lock_path, LOCK_TIMEOUT)?;
        work()
    }

    /// The only way to change the history: lock, read the latest version, change it, replace it.
    fn change<T>(&self, apply: impl FnOnce(&mut HubState) -> Result<T, String>) -> Result<T, String> {
        self.locked(|| {
            let mut state = self.read()?;
            self.upgrade(&mut state)?;
            let result = apply(&mut state)?;
            self.save(&state)?;
            Ok(result)
        })
    }

    fn change_task(&self, id: u64, apply: impl FnOnce(&mut Task) -> Result<(), String>) -> Result<Task, String> {
        self.change(|state| {
            let task = state
                .tasks
                .iter_mut()
                .find(|t| t.id == id)
                .ok_or_else(|| format!("Không tìm thấy task #{}. Có thể lịch sử vừa được xóa.", id))?;
            apply(task)?;
            Ok(task.clone())
        })
    }

    pub fn set_brief(&self, project_dir: &str, title: Option<&str>, goal: Option<&str>, rules: Option<&str>, updated_by: &str) -> Result<Brief, String> {
        self.change(|state| {
            let scope = Scope::project(project_dir);
            let Scope::Project(key) = &scope else {
                return Err("Hãy chọn dự án trước khi lưu tóm tắt dự án.".to_string());
            };
            let map_key = state.briefs.iter().find(|(_, b)| b.scope() == scope).map(|(k, _)| k.clone());
            let brief = state.briefs.entry(map_key.unwrap_or_else(|| key.clone())).or_default();
            brief.project_dir = clean_project_dir(project_dir);
            for (field, value) in [(&mut brief.title, title), (&mut brief.goal, goal), (&mut brief.rules, rules)] {
                if let Some(v) = value {
                    *field = v.trim().to_string();
                }
            }
            brief.updated_by = ai_name(updated_by, "user");
            brief.updated_at = Some(now_iso());
            Ok(brief.clone())
        })
    }

    pub fn create_task(&self, input: CreateTaskInput) -> Result<Task, String> {
        let title = input.title.trim().to_string();
        if title.is_empty() {
            return Err("Task cần có tiêu đề.".to_string());
        }
        let to_ai = ai_name(&input.to_ai, "");
        if to_ai.is_empty() {
            return Err("Task cần có AI nhận (toAi).".to_string());
        }
        self.change(|state| {
            let now = now_iso();
            let task = Task {
                id: state.next_task_id,
                title,
                from_ai: ai_name(&input.from_ai, "unknown"),
                to_ai,
                status: "pending".to_string(),
                priority: normalize_priority(&input.priority),
                summary_done: input.summary_done.trim().to_string(),
                files_changed: clean_list(input.files_changed.iter().map(String::as_str)),
                next_steps: input.next_steps.trim().to_string(),
                open_questions: input.open_questions.trim().to_string(),
                created_at: now.clone(),
                updated_at: now,
                project_dir: clean_project_dir(&input.project_dir),
                ..Task::default()
            };
            state.next_task_id += 1;
            state.tasks.push(task.clone());
            Ok(task)
        })
    }

    /// Mark a task as being worked on by a CLI run of this app.
    pub fn start_run(&self, id: u64, ai: &str, run_id: &str) -> Result<Task, String> {
        self.change_task(id, |task| {
            let now = now_iso();
            task.status = "in_progress".to_string();
            task.claimed_at = Some(now.clone());
            task.updated_at = now.clone();
            task.run_id = Some(run_id.to_string());
            task.notes.push(TaskNote {
                author: ai_name(ai, "unknown"),
                note: format!("Bắt đầu chạy qua CLI ({})", run_id),
                ts: now,
                ..TaskNote::default()
            });
            Ok(())
        })
    }

    pub fn hub_json_path(&self) -> &Path {
        &self.hub_path
    }

    /// Read all tasks across all projects without modifying the file.
    pub fn all_tasks(&self) -> Result<Vec<Task>, String> {
        Ok(self.read()?.tasks)
    }

    pub fn complete_task(&self, id: u64, completed_by: &str, result_summary: &str) -> Result<Task, String> {
        self.complete_task_with_files(id, completed_by, result_summary, &[])
    }

    pub fn complete_task_with_files(
        &self,
        id: u64,
        completed_by: &str,
        result_summary: &str,
        files_changed: &[String],
    ) -> Result<Task, String> {
        self.change_task(id, |task| {
            // The AI may already have completed the task itself over MCP; its own summary is better.
            if task.status == "done" {
                task.run_id = None;
                return Ok(());
            }
            let now = now_iso();
            let who = ai_name(completed_by, or(&task.to_ai, "unknown"));
            let trimmed_summary = result_summary.trim();
            // A task closed by the user stays cancelled, while still recording late results.
            if task.status == "cancelled" {
                if !trimmed_summary.is_empty() {
                    if task.result_summary.trim().is_empty() {
                        task.result_summary = trimmed_summary.to_string();
                    } else if task.result_summary.trim() != trimmed_summary {
                        task.result_summary = format!("{}\n\n{}", task.result_summary.trim(), trimmed_summary);
                    }
                }
                if !files_changed.is_empty() {
                    let combined = task
                        .files_changed
                        .iter()
                        .map(String::as_str)
                        .chain(files_changed.iter().map(String::as_str));
                    task.files_changed = clean_list(combined);
                }
                if !completed_by.trim().is_empty() {
                    task.completed_by = ai_name(completed_by, "ai");
                }
                if task.completed_at.is_none() {
                    task.completed_at = Some(now.clone());
                }
                task.updated_at = now.clone();
                task.run_id = None;
                task.notes.push(TaskNote {
                    author: ai_name(completed_by, or(&task.to_ai, "ai")),
                    note: "Kết quả gửi sau khi task đã đóng.".to_string(),
                    ts: now,
                    ..TaskNote::default()
                });
                return Ok(());
            }
            task.status = "done".to_string();
            task.completed_by = who;
            task.result_summary = trimmed_summary.to_string();
            if !files_changed.is_empty() {
                let combined = task
                    .files_changed
                    .iter()
                    .map(String::as_str)
                    .chain(files_changed.iter().map(String::as_str));
                task.files_changed = clean_list(combined);
            }
            task.completed_at = Some(now.clone());
            task.updated_at = now;
            task.run_id = None;
            Ok(())
        })
    }

    /// Close a task that produced no result, with the reason as a note. A finished task stays done.
    pub fn end_task(&self, id: u64, author: &str, ending: Ending, reason: &str) -> Result<Task, String> {
        self.change_task(id, |task| {
            close_without_result(task, author, ending, reason);
            Ok(())
        })
    }

    /// Runs that were still going when the app last stopped cannot finish any more.
    pub fn end_interrupted_runs(&self) -> Result<usize, String> {
        let interrupted = |t: &Task| t.status == "in_progress" && t.run_id.is_some();
        if !self.read()?.tasks.iter().any(interrupted) {
            return Ok(0);
        }
        self.change(|state| {
            let mut count = 0;
            for task in state.tasks.iter_mut().filter(|t| interrupted(t)) {
                close_without_result(task, "app", Ending::Failed, "Ứng dụng đã đóng khi CLI còn đang chạy.");
                count += 1;
            }
            Ok(count)
        })
    }

    pub fn save_note(&self, project_dir: &str, key: &str, content: &str, author: &str) -> Result<SharedNote, String> {
        let key = key.trim().to_string();
        if key.is_empty() {
            return Err("Ghi chú cần có tên (key).".to_string());
        }
        self.change(|state| {
            let scope = Scope::project(project_dir);
            let existing = state.notes.iter().find(|(_, n)| n.key == key && n.scope() == scope).map(|(k, _)| k.clone());
            let map_key = existing.unwrap_or_else(|| free_note_key(state, &scope, &key));
            let note = state.notes.entry(map_key).or_default();
            note.key = key;
            note.content = content.to_string();
            note.author = ai_name(author, "unknown");
            note.updated_at = now_iso();
            note.project_dir = clean_project_dir(project_dir);
            Ok(note.clone())
        })
    }

    /// Latest checkpoint of exactly this project.
    pub fn latest_checkpoint(&self, project_dir: &str) -> Result<Option<Checkpoint>, String> {
        let scope = Scope::project(project_dir);
        Ok(self.read()?.checkpoints.into_iter().rev().find(|c| c.scope() == scope))
    }

    /// What the app shows for a project: its own records and the shared ones.
    pub fn snapshot(&self, project_dir: &str) -> Result<HubSnapshot, String> {
        let state = self.read()?;
        let scope = Scope::project(project_dir);
        let mut tasks: Vec<Task> = state.tasks.iter().filter(|t| scope.can_see(&t.scope())).cloned().collect();
        tasks.sort_by_key(|t| Reverse(t.id));
        let checkpoints: Vec<Checkpoint> =
            state.checkpoints.iter().rev().filter(|c| c.scope() == scope).take(SNAPSHOT_CHECKPOINTS_LIMIT).cloned().collect();
        Ok(HubSnapshot {
            brief: brief_of(&state, &scope).or_else(|| brief_of(&state, &Scope::Shared)).cloned().unwrap_or_default(),
            notes: sorted_notes(&state, |s| scope.can_see(s)).into_iter().cloned().collect(),
            latest_checkpoint: checkpoints.first().cloned(),
            checkpoints,
            stats: compute_stats(&tasks),
            tasks,
            projects: list_projects(&state),
            unassigned: count_unassigned(&state),
        })
    }

    pub fn unassigned_records(&self) -> Result<Vec<UnassignedRecord>, String> {
        let state = self.read()?;
        let short = |text: &str| text.chars().take(160).collect::<String>();
        let mut records = Vec::new();
        if state.brief.is_set() {
            records.push(UnassignedRecord {
                kind: "brief",
                id: "brief".to_string(),
                title: or(&state.brief.title, "Tóm tắt dự án").to_string(),
                detail: short(&inline(&state.brief.goal)),
                when: state.brief.updated_at.clone().unwrap_or_default(),
            });
        }
        records.extend(state.tasks.iter().rev().filter(|t| t.scope() == Scope::Unassigned).map(|t| UnassignedRecord {
            kind: "task",
            id: t.id.to_string(),
            title: format!("#{} {}", t.id, inline(&t.title)),
            detail: short(&inline(&t.summary_done)),
            when: t.updated_at.clone(),
        }));
        records.extend(state.checkpoints.iter().rev().filter(|c| c.scope() == Scope::Unassigned).map(|c| UnassignedRecord {
            kind: "checkpoint",
            id: c.id.clone(),
            title: format!("Checkpoint của {}", or(&c.ai, "AI")),
            detail: short(&inline(&c.summary)),
            when: c.created_at.clone(),
        }));
        records.extend(state.notes.iter().filter(|(_, n)| n.scope() == Scope::Unassigned).map(|(map_key, n)| UnassignedRecord {
            kind: "note",
            id: map_key.clone(),
            title: format!("Ghi chú “{}”", n.key),
            detail: short(&inline(&n.content)),
            when: n.updated_at.clone(),
        }));
        Ok(records)
    }

    /// Give unassigned records a home: one project, or (with `project_dir: None`) all projects.
    /// Only the assignment changes; ids, text, status and times stay as they were.
    pub fn assign(&self, picks: &[(String, String)], project_dir: Option<&str>) -> Result<usize, String> {
        let target = project_dir.map(clean_project_dir);
        if target.as_deref() == Some("") {
            return Err("Hãy chọn dự án để gán.".to_string());
        }
        let wanted: HashSet<(&str, &str)> = picks.iter().map(|(k, id)| (k.as_str(), id.as_str())).collect();
        self.change(|state| {
            let shared = target.is_none();
            let dir = target.clone().unwrap_or_default();
            let mut count = 0;
            for task in state.tasks.iter_mut().filter(|t| t.scope() == Scope::Unassigned) {
                if wanted.contains(&("task", task.id.to_string().as_str())) {
                    task.project_dir = dir.clone();
                    task.shared = shared;
                    count += 1;
                }
            }
            // A checkpoint describes the state of one project, so it cannot be shared.
            for cp in state.checkpoints.iter_mut().filter(|c| !shared && c.scope() == Scope::Unassigned) {
                if wanted.contains(&("checkpoint", cp.id.as_str())) {
                    cp.project_dir = dir.clone();
                    count += 1;
                }
            }
            let notes: Vec<String> = state
                .notes
                .iter()
                .filter(|(k, n)| n.scope() == Scope::Unassigned && wanted.contains(&("note", k.as_str())))
                .map(|(k, _)| k.clone())
                .collect();
            for map_key in notes {
                let Some(mut note) = state.notes.remove(&map_key) else { continue };
                note.project_dir = dir.clone();
                note.shared = shared;
                // The project may already have a newer note with this name: keep both.
                while state.notes.values().any(|n| n.key == note.key && n.scope() == note.scope()) {
                    note.key.push_str(" (cũ)");
                }
                let new_key = free_note_key(state, &note.scope(), &note.key);
                state.notes.insert(new_key, note);
                count += 1;
            }
            if state.brief.is_set() && wanted.contains(&("brief", "brief")) {
                let brief = Brief { project_dir: dir, shared, ..state.brief.clone() };
                let scope = brief.scope();
                if brief_of(state, &scope).is_some() {
                    return Err("Dự án này đã có tóm tắt riêng. Hãy bỏ chọn tóm tắt cũ rồi gán lại.".to_string());
                }
                let key = match &scope {
                    Scope::Project(key) => key.clone(),
                    _ => "*".to_string(),
                };
                state.briefs.insert(key, brief);
                state.brief = Brief::default();
                count += 1;
            }
            Ok(count)
        })
    }

    /// Delete one project's history. Other projects and the audit log are left alone.
    pub fn clear_project(&self, project_dir: &str) -> Result<(), String> {
        let scope = Scope::project(project_dir);
        if scope == Scope::Unassigned {
            return Err("Hãy chọn dự án trước khi xóa lịch sử.".to_string());
        }
        self.change(|state| {
            state.tasks.retain(|t| t.scope() != scope);
            state.checkpoints.retain(|c| c.scope() != scope);
            state.notes.retain(|_, n| n.scope() != scope);
            state.briefs.retain(|_, b| b.scope() != scope);
            Ok(())
        })
    }

    /// Delete all history, its automatic backups and the audit log. Works on a damaged file too.
    pub fn clear_all(&self) -> Result<(), String> {
        self.locked(|| {
            // Task numbers are not reused: an AI that still remembers "task #4" must not hit a new one.
            let next_task_id = self.read().map(|s| s.next_task_id).unwrap_or(1);
            self.save(&HubState { next_task_id, ..HubState::default() })?;
            let mut failed = Vec::new();
            for name in [&["audit.jsonl"][..], &AUDIT_ARCHIVES[..]].concat() {
                let path = self.dir.join(name);
                if path.exists() && fs::remove_file(&path).is_err() {
                    failed.push(name.to_string());
                }
            }
            let backups = self.dir.join("backups");
            if backups.exists() && fs::remove_dir_all(&backups).is_err() {
                failed.push("backups".to_string());
            }
            if failed.is_empty() {
                Ok(())
            } else {
                Err(format!("Đã xóa lịch sử, nhưng chưa xóa được: {}.", failed.join(", ")))
            }
        })
    }

    /// Put the last good copy back. The damaged file is kept next to it for inspection.
    pub fn restore_last_good(&self) -> Result<(), String> {
        self.locked(|| {
            if self.read().is_ok() {
                return Ok(());
            }
            let raw = read_text(&self.backup_path)
                .map_err(|e| format!("Không thể đọc hub.json.bak: {}", e))?
                .ok_or_else(|| "Không có bản sao lưu hub.json.bak để khôi phục.".to_string())?;
            let state = parse_state(&raw).map_err(|_| "Bản sao lưu hub.json.bak cũng bị hỏng.".to_string())?;
            if self.hub_path.exists() {
                let kept = self.dir.join(format!("hub.damaged-{}.json", now_iso().replace([':', '.'], "-")));
                fs::copy(&self.hub_path, &kept).map_err(|e| format!("Không thể giữ lại file hỏng: {}", e))?;
            }
            self.save(&state)
        })
    }
}

fn close_without_result(task: &mut Task, author: &str, ending: Ending, reason: &str) {
    task.run_id = None;
    if task.status == "done" {
        return;
    }
    let now = now_iso();
    task.status = match ending {
        Ending::Failed => "failed",
        Ending::Cancelled => "cancelled",
    }
    .to_string();
    task.completed_at = Some(now.clone());
    task.updated_at = now.clone();
    task.notes.push(TaskNote {
        author: ai_name(author, "app"),
        note: reason.trim().to_string(),
        ts: now,
        ..TaskNote::default()
    });
}

/// Notes are stored in a map; the key only has to be unique, the record says what it belongs to.
fn free_note_key(state: &HubState, scope: &Scope, key: &str) -> String {
    let mut map_key = match scope {
        Scope::Project(project) => format!("{}|{}", project, key),
        Scope::Shared => format!("*|{}", key),
        Scope::Unassigned => key.to_string(),
    };
    while state.notes.contains_key(&map_key) {
        map_key.push('~');
    }
    map_key
}

// ---------------------------------------------------------------------------
// Audit log
// ---------------------------------------------------------------------------

pub fn append_audit_event(data_dir: &Path, entry: &Value) -> Result<(), String> {
    use std::io::Write;
    fs::create_dir_all(data_dir).map_err(|e| format!("Không thể tạo thư mục data: {}", e))?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("audit.jsonl"))
        .map_err(|e| format!("Không thể mở audit.jsonl: {}", e))?;
    // One write call per line, so lines from different processes never mix.
    file.write_all(format!("{}\n", entry).as_bytes())
        .map_err(|e| format!("Không thể ghi audit.jsonl: {}", e))
}

/// Up to `limit` most recent entries, newest first. Reads only the end of the log.
pub fn read_recent_audit(data_dir: &Path, limit: usize) -> Vec<Value> {
    let mut entries = Vec::new();
    for name in ["audit.jsonl", AUDIT_ARCHIVES[0]] {
        if entries.len() < limit {
            let lines = read_last_lines(&data_dir.join(name), limit - entries.len());
            entries.extend(lines.iter().filter_map(|line| serde_json::from_str(line).ok()));
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::TempDir;
    use std::sync::Arc;
    use std::thread;

    const V1_FILE: &str = include_str!("../../tests/fixtures/hub-v1.0.0.json");
    const A: &str = r"C:\Work\A";
    const B: &str = r"C:\Work\B";

    fn open(label: &str) -> (TempDir, HubStore) {
        let dir = TempDir::new(label);
        let store = HubStore::new(dir.path());
        (dir, store)
    }

    fn new_task(project: &str, title: &str) -> CreateTaskInput {
        CreateTaskInput {
            title: title.to_string(),
            to_ai: "Claude".to_string(),
            project_dir: project.to_string(),
            ..CreateTaskInput::default()
        }
    }

    /// Checkpoints are written by the MCP server; tests put one in the way it does.
    fn add_checkpoint(store: &HubStore, project: &str, summary: &str) {
        store
            .change(|state| {
                state.checkpoints.push(Checkpoint {
                    id: format!("cp-{}", state.checkpoints.len() + 1),
                    ai: "claude".to_string(),
                    project_dir: project.to_string(),
                    summary: summary.to_string(),
                    created_at: now_iso(),
                    ..Checkpoint::default()
                });
                Ok(())
            })
            .unwrap();
    }

    fn json_on_disk(dir: &TempDir) -> Value {
        serde_json::from_str(&fs::read_to_string(dir.join("hub.json")).unwrap()).unwrap()
    }

    #[test]
    fn several_writers_on_one_folder_lose_nothing() {
        let (dir, first) = open("writers");
        let first = Arc::new(first);
        let writers: Vec<_> = (0..4)
            .map(|w| {
                // Every other writer has a store of its own, like a separate process.
                let store = if w % 2 == 0 { Arc::clone(&first) } else { Arc::new(HubStore::new(dir.path())) };
                thread::spawn(move || {
                    for i in 0..15 {
                        store.create_task(new_task(A, &format!("{}-{}", w, i))).unwrap();
                    }
                })
            })
            .collect();
        writers.into_iter().for_each(|w| w.join().unwrap());
        let tasks = first.snapshot(A).unwrap().tasks;
        assert_eq!(tasks.len(), 60);
        assert_eq!(tasks.iter().map(|t| t.id).collect::<HashSet<_>>().len(), 60, "ids are unique");
        assert_eq!(tasks.iter().map(|t| &t.title).collect::<HashSet<_>>().len(), 60);
    }

    #[test]
    fn a_change_by_another_program_is_seen_at_once() {
        let (dir, store) = open("external_change");
        store.create_task(new_task(A, "first")).unwrap();
        let mut value = json_on_disk(&dir);
        value["tasks"][0]["title"] = "renamed elsewhere".into();
        fs::write(dir.join("hub.json"), value.to_string()).unwrap();
        assert_eq!(store.snapshot(A).unwrap().tasks[0].title, "renamed elsewhere");
    }

    #[test]
    fn a_damaged_file_stops_reads_and_writes_until_it_is_restored() {
        let (dir, store) = open("damaged");
        store.create_task(new_task(A, "keep me")).unwrap();
        for damage in ["{\"tasks\": [", "", "[]", "{\"tasks\": {}}", "{\"tasks\": [{\"id\": 0}]}"] {
            fs::write(dir.join("hub.json"), damage).unwrap();
            assert_eq!(store.snapshot(A).unwrap_err(), DAMAGED_MESSAGE);
            assert_eq!(store.create_task(new_task(A, "lost?")).unwrap_err(), DAMAGED_MESSAGE);
            assert_eq!(fs::read_to_string(dir.join("hub.json")).unwrap(), damage, "the file is left as it is");
        }
        store.restore_last_good().unwrap();
        assert_eq!(store.snapshot(A).unwrap().tasks[0].title, "keep me");
        let kept = fs::read_dir(dir.path()).unwrap().flatten();
        assert!(kept.into_iter().any(|e| e.file_name().to_string_lossy().starts_with("hub.damaged-")));
    }

    #[test]
    fn a_vanished_file_is_not_mistaken_for_a_new_history() {
        let (dir, store) = open("vanished");
        store.create_task(new_task(A, "keep me")).unwrap();
        fs::remove_file(dir.join("hub.json")).unwrap();
        assert_eq!(store.create_task(new_task(A, "x")).unwrap_err(), DAMAGED_MESSAGE);
        store.restore_last_good().unwrap();
        assert_eq!(store.snapshot(A).unwrap().tasks.len(), 1);

        fs::write(dir.join("hub.json"), "broken").unwrap();
        fs::write(dir.join("hub.json.bak"), "broken too").unwrap();
        assert!(store.restore_last_good().unwrap_err().contains("cũng bị hỏng"));
    }

    #[test]
    fn a_file_with_byte_order_mark_is_fine() {
        let (dir, store) = open("bom");
        fs::write(dir.join("hub.json"), format!("\u{feff}{}", V1_FILE)).unwrap();
        assert_eq!(store.unassigned_records().unwrap().len(), 5);
    }

    #[test]
    fn history_of_v1_0_0_is_kept_word_for_word_and_backed_up() {
        let dir = TempDir::new("migration");
        fs::write(dir.join("hub.json"), V1_FILE).unwrap();
        fs::write(dir.join("HANDOFF.md"), "old summary").unwrap();
        let store = HubStore::new(dir.path());

        let backup = fs::read_dir(dir.join("backups")).unwrap().flatten().next().unwrap().path();
        assert_eq!(fs::read_to_string(backup.join("hub.json")).unwrap(), V1_FILE);
        assert_eq!(fs::read_to_string(backup.join("HANDOFF.md")).unwrap(), "old summary");

        let (old, new): (Value, Value) = (serde_json::from_str(V1_FILE).unwrap(), json_on_disk(&dir));
        assert_eq!(new["schemaVersion"], 2);
        for key in ["brief", "nextTaskId"] {
            assert_eq!(old[key], new[key], "{}", key);
        }
        for list in ["tasks", "checkpoints"] {
            for (before, after) in old[list].as_array().unwrap().iter().zip(new[list].as_array().unwrap()) {
                for (field, value) in before.as_object().unwrap() {
                    assert_eq!(value, &after[field], "{} {}", list, field);
                }
            }
        }
        for (key, note) in old["notes"].as_object().unwrap() {
            for (field, value) in note.as_object().unwrap() {
                assert_eq!(value, &new["notes"][key][field]);
            }
        }

        // Records without a project belong to nobody until the user says so.
        let counts = store.snapshot(A).unwrap().unassigned;
        assert_eq!((counts.tasks, counts.checkpoints, counts.notes, counts.brief), (2, 1, 1, 1));
        assert!(store.snapshot(A).unwrap().tasks.is_empty());
        assert_eq!(store.latest_checkpoint(A).unwrap().unwrap().summary, "Checkpoint của A");
        assert_eq!(store.latest_checkpoint(B).unwrap().unwrap().summary, "Checkpoint của B");

        HubStore::new(dir.path());
        assert_eq!(fs::read_dir(dir.join("backups")).unwrap().count(), 1, "upgraded only once");
    }

    #[test]
    fn projects_do_not_see_each_other() {
        let (_dir, store) = open("isolation");
        store.create_task(new_task(A, "task of A")).unwrap();
        store.save_note(A, "api", "of A", "claude").unwrap();
        store.set_brief(A, Some("A"), None, None, "user").unwrap();
        add_checkpoint(&store, A, "checkpoint of A");

        let b = store.snapshot(B).unwrap();
        assert!(b.tasks.is_empty() && b.notes.is_empty() && b.checkpoints.is_empty());
        assert!(b.latest_checkpoint.is_none() && !b.brief.is_set());
        assert_eq!(b.stats.all.total, 0);
        assert!(store.latest_checkpoint(B).unwrap().is_none());
        assert!(store.latest_checkpoint("").unwrap().is_none());

        // The same folder in another spelling is the same project.
        let a = store.snapshot("c:/work/a/").unwrap();
        assert_eq!((a.tasks.len(), a.notes.len(), a.checkpoints.len()), (1, 1, 1));
        store.save_note(B, "api", "of B", "claude").unwrap();
        assert_eq!(store.snapshot(A).unwrap().notes[0].content, "of A", "same name, other project");
    }

    #[test]
    fn old_records_go_where_the_user_puts_them() {
        let dir = TempDir::new("assign");
        fs::write(dir.join("hub.json"), V1_FILE).unwrap();
        let store = HubStore::new(dir.path());
        let before = json_on_disk(&dir);
        let pick = |kind: &str, id: &str| (kind.to_string(), id.to_string());

        store.save_note(A, "kiến trúc", "mới hơn", "claude").unwrap();
        let cp = store.unassigned_records().unwrap().into_iter().find(|r| r.kind == "checkpoint").unwrap();
        let picks = [pick("task", "1"), pick("note", "kiến trúc"), pick("brief", "brief"), pick("checkpoint", &cp.id)];
        assert_eq!(store.assign(&picks, Some(A)).unwrap(), 4);
        let a = store.snapshot(A).unwrap();
        assert_eq!(a.tasks.iter().map(|t| t.id).collect::<Vec<_>>(), [1]);
        assert_eq!(a.brief.title, "Dự án mẫu");
        assert_eq!(a.checkpoints.len(), 2);
        let mut names: Vec<_> = a.notes.iter().map(|n| (n.key.as_str(), n.content.as_str())).collect();
        names.sort_unstable();
        assert_eq!(names, [("kiến trúc", "mới hơn"), ("kiến trúc (cũ)", "Desktop + Node")]);

        assert_eq!(store.assign(&[pick("task", "2")], None).unwrap(), 1);
        assert_eq!(store.snapshot(B).unwrap().tasks[0].id, 2, "shared with every project");
        assert!(store.unassigned_records().unwrap().is_empty());
        // Already assigned records are not moved again.
        assert_eq!(store.assign(&[pick("task", "1")], Some(B)).unwrap(), 0);

        let after = json_on_disk(&dir);
        for field in ["id", "title", "status", "createdAt", "updatedAt", "completedAt", "notes", "resultSummary"] {
            assert_eq!(before["tasks"][0][field], after["tasks"][0][field], "{}", field);
        }
    }

    #[test]
    fn clearing_one_project_keeps_the_others() {
        let (dir, store) = open("clear_project");
        for project in [A, B] {
            store.create_task(new_task(project, "t")).unwrap();
            store.save_note(project, "n", "c", "x").unwrap();
            store.set_brief(project, Some("t"), None, None, "user").unwrap();
            add_checkpoint(&store, project, "cp");
        }
        append_audit_event(dir.path(), &serde_json::json!({ "tool": "x" })).unwrap();
        store.clear_project(A).unwrap();
        let (a, b) = (store.snapshot(A).unwrap(), store.snapshot(B).unwrap());
        assert!(a.tasks.is_empty() && a.notes.is_empty() && a.latest_checkpoint.is_none() && !a.brief.is_set());
        assert!(b.tasks.len() == 1 && b.notes.len() == 1 && b.latest_checkpoint.is_some() && b.brief.is_set());
        assert_eq!(read_recent_audit(dir.path(), 5).len(), 1);
        assert!(store.clear_project("  ").is_err());
    }

    #[test]
    fn clearing_everything_leaves_no_copy_and_never_reuses_a_task_number() {
        let dir = TempDir::new("clear_all");
        fs::write(dir.join("hub.json"), V1_FILE).unwrap();
        let store = HubStore::new(dir.path());
        append_audit_event(dir.path(), &serde_json::json!({ "tool": "x" })).unwrap();
        fs::write(dir.join("audit.2.jsonl"), "{}\n").unwrap();
        store.clear_all().unwrap();

        for name in ["hub.json", "hub.json.bak", "HANDOFF.md"] {
            let text = fs::read_to_string(dir.join(name)).unwrap();
            assert!(!text.contains("Checkpoint của A") && !text.contains("Phân tích"), "{}", name);
        }
        for name in ["audit.jsonl", "audit.2.jsonl", "backups"] {
            assert!(!dir.join(name).exists(), "{}", name);
        }
        assert_eq!(store.create_task(new_task(A, "new")).unwrap().id, 3);

        fs::write(dir.join("hub.json"), "broken").unwrap();
        store.clear_all().expect("clearing also gets out of a damaged history");
        assert!(store.snapshot(A).unwrap().tasks.is_empty());
    }

    #[test]
    fn a_run_moves_its_task_through_every_state() {
        let (_dir, store) = open("run_states");
        let create = || store.create_task(new_task(A, "t")).unwrap().id;
        let get = |id: u64| store.snapshot(A).unwrap().tasks.into_iter().find(|t| t.id == id).unwrap();

        let id = create();
        let running = store.start_run(id, "claude", "run-1").unwrap();
        assert_eq!((running.status.as_str(), running.run_id.as_deref()), ("in_progress", Some("run-1")));
        let done = store.complete_task(id, "claude", " finished ").unwrap();
        assert_eq!((done.status.as_str(), done.result_summary.as_str(), done.run_id), ("done", "finished", None));

        // What the AI reported itself over MCP is not overwritten when its process ends, however it ends.
        store.complete_task(id, "claude", "raw output").unwrap();
        store.end_task(id, "claude", Ending::Failed, "exit 1").unwrap();
        assert_eq!((get(id).status.as_str(), get(id).result_summary.as_str()), ("done", "finished"));

        let id = create();
        store.start_run(id, "claude", "run-2").unwrap();
        let ended = store.end_task(id, "claude", Ending::Cancelled, "stopped").unwrap();
        assert_eq!((ended.status.as_str(), ended.notes.last().unwrap().note.as_str()), ("cancelled", "stopped"));
        assert!(ended.completed_at.is_some());

        let id = create();
        store.start_run(id, "claude", "run-3").unwrap();
        let waiting = create();
        assert_eq!(store.end_interrupted_runs().unwrap(), 1);
        assert_eq!(store.end_interrupted_runs().unwrap(), 0);
        assert_eq!((get(id).status.as_str(), get(waiting).status.as_str()), ("failed", "pending"));

        assert!(store.start_run(999, "claude", "run-4").unwrap_err().contains("#999"));
    }

    #[test]
    fn completing_a_cancelled_task_keeps_it_cancelled_and_records_late_result() {
        let (_dir, store) = open("complete_cancelled");
        let task = store
            .create_task(CreateTaskInput {
                title: "Long task".to_string(),
                from_ai: "claude".to_string(),
                to_ai: "codex".to_string(),
                files_changed: vec!["src/a.rs".to_string()],
                project_dir: A.to_string(),
                ..CreateTaskInput::default()
            })
            .unwrap();
        let closed = store.end_task(task.id, "user", Ending::Cancelled, "Đã đóng thủ công").unwrap();
        assert_eq!(closed.status, "cancelled");

        let late = store
            .complete_task_with_files(
                task.id,
                "codex",
                "  Đã hoàn thành phần còn lại  ",
                &["src/a.rs".to_string(), "src/b.rs".to_string()],
            )
            .unwrap();
        assert_eq!(late.status, "cancelled");
        assert_eq!(late.result_summary, "Đã hoàn thành phần còn lại");
        assert_eq!(late.completed_by, "codex");
        assert_eq!(late.files_changed, vec!["src/a.rs", "src/b.rs"]);
        assert_eq!(late.notes.last().unwrap().note, "Kết quả gửi sau khi task đã đóng.");

        // Empty result keeps previous summary and files intact.
        let late2 = store.complete_task(task.id, "", "   ").unwrap();
        assert_eq!(late2.status, "cancelled");
        assert_eq!(late2.result_summary, "Đã hoàn thành phần còn lại");
        assert_eq!(late2.completed_by, "codex");
        assert_eq!(late2.files_changed, vec!["src/a.rs", "src/b.rs"]);

        // Second distinct late result appends instead of overwriting.
        let late3 = store.complete_task(task.id, "codex", "Ghi chú bổ sung").unwrap();
        assert_eq!(late3.status, "cancelled");
        assert_eq!(late3.result_summary, "Đã hoàn thành phần còn lại\n\nGhi chú bổ sung");

        // Exact duplicate does not append again.
        let late4 = store.complete_task(task.id, "codex", "Đã hoàn thành phần còn lại\n\nGhi chú bổ sung").unwrap();
        assert_eq!(late4.result_summary, "Đã hoàn thành phần còn lại\n\nGhi chú bổ sung");

        let snap = store.snapshot(A).unwrap();
        assert_eq!(snap.stats.all.done, 0);
        assert_eq!(snap.stats.all.cancelled, 1);
    }

    #[test]
    fn v1_1_0_hub_json_loads_all_task_statuses_without_data_loss() {
        let (dir, store) = open("v110_compat");
        let v110 = serde_json::json!({
            "schemaVersion": 2,
            "brief": {},
            "briefs": {},
            "tasks": [
                { "id": 1, "title": "p", "fromAi": "claude", "toAi": "codex", "status": "pending", "projectDir": A, "createdAt": "2026-12-23T01:00:00.000Z", "updatedAt": "2026-12-23T01:00:00.000Z" },
                { "id": 2, "title": "i", "fromAi": "claude", "toAi": "codex", "status": "in_progress", "projectDir": A, "createdAt": "2026-12-23T01:00:00.000Z", "updatedAt": "2026-12-23T01:00:00.000Z" },
                { "id": 3, "title": "d", "fromAi": "claude", "toAi": "codex", "status": "done", "resultSummary": "ok", "projectDir": A, "createdAt": "2026-12-23T01:00:00.000Z", "updatedAt": "2026-12-23T01:00:00.000Z" },
                { "id": 4, "title": "f", "fromAi": "claude", "toAi": "codex", "status": "failed", "projectDir": A, "createdAt": "2026-12-23T01:00:00.000Z", "updatedAt": "2026-12-23T01:00:00.000Z" },
                { "id": 5, "title": "c", "fromAi": "claude", "toAi": "codex", "status": "cancelled", "projectDir": A, "createdAt": "2026-12-23T01:00:00.000Z", "updatedAt": "2026-12-23T01:00:00.000Z" }
            ],
            "notes": {},
            "checkpoints": [],
            "nextTaskId": 6
        });
        fs::write(dir.join("hub.json"), v110.to_string()).unwrap();

        let snap = store.snapshot(A).unwrap();
        assert_eq!(snap.tasks.len(), 5);
        assert_eq!(snap.stats.all.pending, 1);
        assert_eq!(snap.stats.all.in_progress, 1);
        assert_eq!(snap.stats.all.done, 1);
        assert_eq!(snap.stats.all.failed, 1);
        assert_eq!(snap.stats.all.cancelled, 1);
        assert_eq!(snap.stats.all.total, 5);
        assert_eq!(store.all_tasks().unwrap().len(), 5);
    }

    #[test]
    fn fields_of_a_newer_version_survive_a_write() {
        let (dir, store) = open("unknown_fields");
        let newer = r#"{"schemaVersion":3,"tasks":[{"id":4,"title":"t","status":"blocked","estimate":{"h":2}}],"labels":["x"]}"#;
        fs::write(dir.join("hub.json"), newer).unwrap();
        store.create_task(new_task(A, "n")).unwrap();
        let value = json_on_disk(&dir);
        assert_eq!((&value["schemaVersion"], &value["labels"][0]), (&3.into(), &"x".into()));
        assert_eq!((&value["tasks"][0]["estimate"]["h"], &value["tasks"][0]["status"]), (&2.into(), &"blocked".into()));
        assert_eq!(value["tasks"][1]["id"], 5);
    }

    #[test]
    fn handoff_markdown_matches_the_server_output() {
        let state = parse_state(include_str!("../../tests/fixtures/handoff-state.json")).unwrap();
        let expected = include_str!("../../tests/fixtures/handoff-expected.md").replace("\r\n", "\n");
        assert_eq!(render_handoff_markdown(&state, "2026-12-23T00:00:00.000Z"), expected);
    }

    #[test]
    fn recent_audit_entries_come_newest_first_across_a_rotation() {
        let dir = TempDir::new("audit_tail");
        fs::write(dir.join("audit.1.jsonl"), "{\"n\":1}\n{\"n\":2}\n").unwrap();
        for n in 3..6 {
            append_audit_event(dir.path(), &serde_json::json!({ "n": n })).unwrap();
        }
        let numbers = |limit| read_recent_audit(dir.path(), limit).iter().map(|e| e["n"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(numbers(2), [5, 4]);
        assert_eq!(numbers(10), [5, 4, 3, 2, 1]);
    }
}
