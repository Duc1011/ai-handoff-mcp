use crate::process::hide_window;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::SystemTime;

const MAX_GIT_CHANGED_FILES: usize = 40;
const MAX_NON_GIT_FILES: usize = 15;
const MAX_SCAN_DEPTH: usize = 4;
const MAX_DIFF_STAT_CHARS: usize = 1500;
const MAX_DIFF_EXCERPT_CHARS: usize = 6000;

const GIT_SKIP_DIRS: &[&str] = &["node_modules", "target", "bin", crate::access::PASTED_IMAGE_DIR];
const NON_GIT_SKIP_DIRS: &[&str] = &[
    crate::access::PASTED_IMAGE_DIR,
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "bin",
    ".next",
    "__pycache__",
    ".venv",
    ".cache",
    "app-profile",
];

const DIFF_EXCLUDES: &[&str] = &[
    ":(exclude).ai-handoff-images",
    ":(exclude)package-lock.json",
    ":(exclude)Cargo.lock",
    ":(exclude)*.png",
    ":(exclude)*.jpg",
    ":(exclude)*.gif",
    ":(exclude)*.webp",
    ":(exclude)*.ico",
    ":(exclude)*.exe",
    ":(exclude)*.zip",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFileEntry {
    pub path: String,
    pub status: String,
    pub modified_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectContextSnapshot {
    pub project_dir: String,
    pub is_git_repo: bool,
    pub branch: Option<String>,
    #[serde(default)]
    pub change_source: String,
    #[serde(default)]
    pub last_commit_ref: Option<String>,
    pub changed_files: Vec<ChangedFileEntry>,
    pub diff_stat: String,
    pub diff_excerpt: String,
    pub scanned_at: String,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn system_time_to_iso(time: SystemTime) -> String {
    let dt: DateTime<Utc> = DateTime::from(time);
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn file_modified_iso(path: &Path) -> String {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map(system_time_to_iso)
        .unwrap_or_default()
}

fn normalize_rel_path(raw: &str) -> String {
    raw.replace('\\', "/")
}

fn should_skip_dir_name(name: &str, skip_list: &[&str]) -> bool {
    skip_list.iter().any(|s| name.eq_ignore_ascii_case(s))
}

fn should_skip_relative_path(rel_path: &str, skip_list: &[&str]) -> bool {
    let normalized = normalize_rel_path(rel_path);
    normalized
        .split('/')
        .filter(|seg| !seg.is_empty())
        .any(|seg| should_skip_dir_name(seg, skip_list))
}

fn truncate_utf8_chars(input: &str, max_chars: usize, suffix: &str) -> String {
    let total_chars = input.chars().count();
    if total_chars <= max_chars {
        return input.to_string();
    }

    let suffix_chars = suffix.chars().count();
    if max_chars <= suffix_chars {
        return suffix.chars().take(max_chars).collect();
    }

    let keep_chars = max_chars - suffix_chars;
    let mut byte_end = input.len();
    for (idx, (byte_idx, _)) in input.char_indices().enumerate() {
        if idx == keep_chars {
            byte_end = byte_idx;
            break;
        }
    }

    let mut cut = &input[..byte_end];
    if let Some(nl_pos) = cut.rfind('\n') {
        let chars_after_nl = cut[nl_pos..].chars().count();
        if chars_after_nl <= 200 && nl_pos > 0 {
            cut = &cut[..nl_pos];
        }
    }

    format!("{}{}", cut.trim_end(), suffix)
}

fn run_git(working_dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(working_dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut cmd);

    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn is_git_work_tree(working_dir: &Path) -> bool {
    run_git(working_dir, &["rev-parse", "--is-inside-work-tree"])
        .map(|out| out.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn unquote_git_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('t') => out.push('\t'),
                    Some('n') => out.push('\n'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        trimmed.to_string()
    }
}

fn map_porcelain_status(x: char, y: char) -> &'static str {
    if x == '?' || y == '?' {
        "?"
    } else if x == 'R' || y == 'R' {
        "R"
    } else if x == 'D' || y == 'D' {
        "D"
    } else if x == 'A' || y == 'A' {
        "A"
    } else {
        "M"
    }
}

fn parse_porcelain_line(line: &str) -> Option<(String, &'static str)> {
    let mut chars = line.chars();
    let x = chars.next()?;
    let y = chars.next()?;
    let sep = chars.next()?;
    if sep != ' ' {
        return None;
    }

    let raw_rest = chars.as_str();
    let raw_path = if (x == 'R' || y == 'R' || x == 'C' || y == 'C') && raw_rest.contains(" -> ") {
        raw_rest.rsplit(" -> ").next().unwrap_or(raw_rest)
    } else {
        raw_rest
    };

    let unquoted = unquote_git_path(raw_path);
    if unquoted.is_empty() {
        return None;
    }

    Some((normalize_rel_path(&unquoted), map_porcelain_status(x, y)))
}

fn combine_sections(unstaged: &str, staged: &str, staged_header: &str) -> String {
    let u = unstaged.trim_end();
    let s = staged.trim_end();
    match (u.is_empty(), s.is_empty()) {
        (true, true) => String::new(),
        (false, true) => u.to_string(),
        (true, false) => s.to_string(),
        (false, false) => format!("{}\n\n{}\n{}", u, staged_header, s),
    }
}

fn scan_git_context(working_dir: &Path, project_dir: String, scanned_at: String) -> ProjectContextSnapshot {
    let branch_raw = run_git(working_dir, &["branch", "--show-current"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let branch = if branch_raw.is_empty() {
        Some("HEAD".to_string())
    } else {
        Some(branch_raw)
    };

    let mut changed_files = Vec::new();
    if let Some(status_out) = run_git(working_dir, &["-c", "core.quotepath=false", "status", "--porcelain=v1"]) {
        for line in status_out.lines() {
            if changed_files.len() >= MAX_GIT_CHANGED_FILES {
                break;
            }
            if line.trim().is_empty() {
                continue;
            }
            let Some((rel_path, status)) = parse_porcelain_line(line) else {
                continue;
            };
            if should_skip_relative_path(&rel_path, GIT_SKIP_DIRS) {
                continue;
            }
            let full_path = working_dir.join(&rel_path);
            let modified_at = file_modified_iso(&full_path);
            changed_files.push(ChangedFileEntry {
                path: rel_path,
                status: status.to_string(),
                modified_at,
            });
        }
    }

    let unstaged_stat = run_git(working_dir, &["diff", "--stat"]).unwrap_or_default();
    let staged_stat = run_git(working_dir, &["diff", "--cached", "--stat"]).unwrap_or_default();
    let combined_stat = combine_sections(&unstaged_stat, &staged_stat, "# Staged");
    let mut diff_stat = truncate_utf8_chars(&combined_stat, MAX_DIFF_STAT_CHARS, "\n... (stat rút gọn)");

    let mut unstaged_args = vec!["diff", "--unified=2", "--", "."];
    unstaged_args.extend_from_slice(DIFF_EXCLUDES);
    let unstaged_diff = run_git(working_dir, &unstaged_args).unwrap_or_default();

    let mut staged_args = vec!["diff", "--cached", "--unified=2", "--", "."];
    staged_args.extend_from_slice(DIFF_EXCLUDES);
    let staged_diff = run_git(working_dir, &staged_args).unwrap_or_default();

    let combined_diff = combine_sections(&unstaged_diff, &staged_diff, "# Staged diff");
    let mut diff_excerpt = truncate_utf8_chars(&combined_diff, MAX_DIFF_EXCERPT_CHARS, "\n... (diff rút gọn)");

    let mut change_source = "working_tree".to_string();
    let mut last_commit_ref: Option<String> = None;

    if changed_files.is_empty() {
        if let Some(meta_out) = run_git(working_dir, &["log", "-1", "--format=%h%x09%s", "HEAD"]) {
            let trimmed = meta_out.trim();
            if !trimmed.is_empty() {
                let mut parts = trimmed.splitn(2, '\t');
                let short_hash = parts.next().unwrap_or("").trim();
                let subject = parts.next().unwrap_or("").trim();
                if !short_hash.is_empty() {
                    last_commit_ref = Some(if subject.is_empty() {
                        short_hash.to_string()
                    } else {
                        format!("{} · {}", short_hash, subject)
                    });
                }
            }
        }

        if let Some(tree_out) = run_git(
            working_dir,
            &[
                "-c",
                "core.quotepath=false",
                "diff-tree",
                "--no-commit-id",
                "--name-status",
                "-r",
                "--root",
                "HEAD",
            ],
        ) {
            for line in tree_out.lines() {
                if changed_files.len() >= MAX_GIT_CHANGED_FILES {
                    break;
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let cols: Vec<&str> = trimmed.split('\t').collect();
                if cols.len() < 2 {
                    continue;
                }
                let raw_status = cols[0].trim();
                let status_char = raw_status.chars().next().unwrap_or('M');
                let mapped_status = match status_char {
                    'A' => "A",
                    'D' => "D",
                    'R' => "R",
                    _ => "M",
                };
                let raw_path = if status_char == 'R' && cols.len() >= 3 {
                    cols[2]
                } else {
                    cols[1]
                };
                let rel_path = normalize_rel_path(&unquote_git_path(raw_path));
                if rel_path.is_empty() || should_skip_relative_path(&rel_path, GIT_SKIP_DIRS) {
                    continue;
                }
                let full_path = working_dir.join(&rel_path);
                let modified_at = file_modified_iso(&full_path);
                changed_files.push(ChangedFileEntry {
                    path: rel_path,
                    status: mapped_status.to_string(),
                    modified_at,
                });
            }
        }

        if !changed_files.is_empty() || last_commit_ref.is_some() {
            change_source = "last_commit".to_string();
            if diff_stat.is_empty() {
                let commit_stat = run_git(working_dir, &["show", "--stat", "--format=", "HEAD"])
                    .unwrap_or_default();
                diff_stat = truncate_utf8_chars(&commit_stat, MAX_DIFF_STAT_CHARS, "\n... (stat rút gọn)");
            }
            if diff_excerpt.is_empty() {
                let mut show_args = vec!["show", "--unified=2", "--format=", "HEAD", "--", "."];
                show_args.extend_from_slice(DIFF_EXCLUDES);
                let commit_diff = run_git(working_dir, &show_args).unwrap_or_default();
                diff_excerpt = truncate_utf8_chars(&commit_diff, MAX_DIFF_EXCERPT_CHARS, "\n... (diff rút gọn)");
            }
        } else {
            change_source = "empty".to_string();
        }
    }

    ProjectContextSnapshot {
        project_dir,
        is_git_repo: true,
        branch,
        change_source,
        last_commit_ref,
        changed_files,
        diff_stat,
        diff_excerpt,
        scanned_at,
    }
}

fn collect_recent_files(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<(SystemTime, String)>,
) {
    if depth >= MAX_SCAN_DEPTH {
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }

        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();

        if file_type.is_dir() {
            if should_skip_dir_name(&name_str, NON_GIT_SKIP_DIRS) {
                continue;
            }
            collect_recent_files(root, &path, depth + 1, out);
        } else if file_type.is_file() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let Ok(mtime) = meta.modified() else {
                continue;
            };
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_string();
            out.push((mtime, normalize_rel_path(&rel)));
        }
    }
}

fn scan_non_git_context(
    working_dir: &Path,
    project_dir: String,
    scanned_at: String,
) -> ProjectContextSnapshot {
    let mut files = Vec::new();
    collect_recent_files(working_dir, working_dir, 0, &mut files);
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    files.truncate(MAX_NON_GIT_FILES);

    let changed_files: Vec<ChangedFileEntry> = files
        .into_iter()
        .map(|(mtime, rel_path)| ChangedFileEntry {
            path: rel_path,
            status: "recent".to_string(),
            modified_at: system_time_to_iso(mtime),
        })
        .collect();

    let change_source = if changed_files.is_empty() {
        "empty".to_string()
    } else {
        "recent_files".to_string()
    };

    ProjectContextSnapshot {
        project_dir,
        is_git_repo: false,
        branch: None,
        change_source,
        last_commit_ref: None,
        changed_files,
        diff_stat: String::new(),
        diff_excerpt: String::new(),
        scanned_at,
    }
}

pub fn scan_project_context(working_dir: &Path) -> ProjectContextSnapshot {
    let project_dir = working_dir.to_string_lossy().to_string();
    let scanned_at = now_iso();

    if project_dir.trim().is_empty() || !working_dir.exists() || !working_dir.is_dir() {
        return ProjectContextSnapshot {
            project_dir,
            is_git_repo: false,
            branch: None,
            change_source: "empty".to_string(),
            last_commit_ref: None,
            changed_files: Vec::new(),
            diff_stat: String::new(),
            diff_excerpt: String::new(),
            scanned_at,
        };
    }

    if is_git_work_tree(working_dir) {
        scan_git_context(working_dir, project_dir, scanned_at)
    } else {
        scan_non_git_context(working_dir, project_dir, scanned_at)
    }
}

#[allow(dead_code)]
pub fn mode_label_vi(mode: &str) -> &'static str {
    mode_label(mode, "vi")
}

pub fn mode_label(mode: &str, lang: &str) -> &'static str {
    if lang == "en" {
        match mode.trim().to_ascii_lowercase().as_str() {
            "review" => "Project review",
            "continue" => "Continue work",
            "improve" => "Optimize & improve",
            "custom" => "Custom request",
            _ => "Project review",
        }
    } else {
        match mode.trim().to_ascii_lowercase().as_str() {
            "review" => "Review dự án",
            "continue" => "Làm tiếp công việc",
            "improve" => "Tối ưu & cải thiện",
            "custom" => "Yêu cầu riêng",
            _ => "Review dự án",
        }
    }
}

/// The last word of a message. After the user's own request it must not ask for something else.
fn mode_instruction(mode: &str, request: &str, lang: &str) -> &'static str {
    if lang == "en" {
        if !request.is_empty() {
            return "Please follow the specific request above.";
        }
        return match mode.trim().to_ascii_lowercase().as_str() {
            "review" => "Please review the project in detail and suggest improvements for the changes.",
            "continue" => "Please continue the remaining work based on the current context.",
            "improve" => "Please propose and apply important improvements and optimizations.",
            _ => "Please review the project in detail and suggest improvements for the changes.",
        };
    }
    if !request.is_empty() {
        return "Hãy làm đúng yêu cầu cụ thể ở trên.";
    }
    match mode.trim().to_ascii_lowercase().as_str() {
        "review" => "Hãy review chi tiết dự án và góp ý các thay đổi.",
        "continue" => "Hãy tiếp tục làm phần việc còn dở dựa trên ngữ cảnh hiện tại.",
        "improve" => "Hãy đề xuất và thực hiện các cải thiện, tối ưu quan trọng.",
        _ => "Hãy review chi tiết dự án và góp ý các thay đổi.",
    }
}

fn ai_display_name(target_ai: &str) -> String {
    match target_ai.trim().to_ascii_lowercase().as_str() {
        "claude" => "Claude".to_string(),
        "chatgpt" | "openai" | "codex" => "ChatGPT".to_string(),
        "gemini" => "Gemini".to_string(),
        "" => "AI".to_string(),
        other => other.to_string(),
    }
}

fn commit_short_hash(snapshot: &ProjectContextSnapshot) -> Option<&str> {
    snapshot
        .last_commit_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.split('·').next().unwrap_or(s).trim())
        .filter(|s| !s.is_empty())
}

fn snapshot_files_label(snapshot: &ProjectContextSnapshot, markdown: bool, lang: &str) -> String {
    if lang == "en" {
        if snapshot.is_git_repo && snapshot.change_source == "last_commit" {
            let base = match commit_short_hash(snapshot) {
                Some(hash) => format!("Files in latest commit ({})", hash),
                None => "Files in latest commit".to_string(),
            };
            return if markdown { format!("## {}", base) } else { format!("{}:", base) };
        } else if snapshot.is_git_repo {
            return if markdown { "## Changed files".to_string() } else { "Recently changed files:".to_string() };
        } else {
            return if markdown { "## Recently modified files".to_string() } else { "Recently modified files:".to_string() };
        }
    }
    if snapshot.is_git_repo && snapshot.change_source == "last_commit" {
        let base = match commit_short_hash(snapshot) {
            Some(hash) => format!("File trong commit mới nhất ({})", hash),
            None => "File trong commit mới nhất".to_string(),
        };
        if markdown {
            format!("## {}", base)
        } else {
            format!("{}:", base)
        }
    } else if snapshot.is_git_repo {
        if markdown {
            "## File thay đổi".to_string()
        } else {
            "File vừa thay đổi:".to_string()
        }
    } else if markdown {
        "## File mới sửa gần đây".to_string()
    } else {
        "File mới sửa gần đây:".to_string()
    }
}

fn snapshot_diff_heading(snapshot: &ProjectContextSnapshot, stat: bool, lang: &str) -> String {
    if lang == "en" {
        if snapshot.is_git_repo && snapshot.change_source == "last_commit" {
            let base = if stat {
                "Latest commit diff summary"
            } else {
                "Latest commit diff excerpt"
            };
            return match commit_short_hash(snapshot) {
                Some(hash) => format!("## {} ({})", base, hash),
                None => format!("## {}", base),
            };
        }
        return if stat { "## Diff summary".to_string() } else { "## Diff excerpt".to_string() };
    }
    if snapshot.is_git_repo && snapshot.change_source == "last_commit" {
        let base = if stat {
            "Tóm tắt diff commit mới nhất"
        } else {
            "Diff rút gọn commit mới nhất"
        };
        match commit_short_hash(snapshot) {
            Some(hash) => format!("## {} ({})", base, hash),
            None => format!("## {}", base),
        }
    } else if stat {
        "## Tóm tắt diff".to_string()
    } else {
        "## Diff rút gọn".to_string()
    }
}

fn push_summary_field(lines: &mut Vec<String>, label: &str, summary: &str) {
    if summary.contains('\n') {
        lines.push(format!("- {}:", label));
        for line in summary.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                lines.push(format!("  {}", trimmed));
            }
        }
    } else {
        lines.push(format!("- {}: {}", label, summary));
    }
}

fn clean_opt(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn clean_list(items: &[String]) -> Vec<&str> {
    items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn build_switch_prompt(
    target_ai: &str,
    mode: &str,
    pack_style: &str,
    snapshot: &ProjectContextSnapshot,
    checkpoint_summary: Option<&str>,
    checkpoint_ai: Option<&str>,
    checkpoint_decisions: &[String],
    checkpoint_open_issues: &[String],
    checkpoint_next_focus: Option<&str>,
    user_note: &str,
    image_paths: &[String],
    task_id: Option<u64>,
) -> String {
    build_switch_prompt_for_lang(
        "vi",
        target_ai,
        mode,
        pack_style,
        snapshot,
        checkpoint_summary,
        checkpoint_ai,
        checkpoint_decisions,
        checkpoint_open_issues,
        checkpoint_next_focus,
        user_note,
        image_paths,
        task_id,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_switch_prompt_for_lang(
    lang: &str,
    target_ai: &str,
    mode: &str,
    pack_style: &str,
    snapshot: &ProjectContextSnapshot,
    checkpoint_summary: Option<&str>,
    checkpoint_ai: Option<&str>,
    checkpoint_decisions: &[String],
    checkpoint_open_issues: &[String],
    checkpoint_next_focus: Option<&str>,
    user_note: &str,
    image_paths: &[String],
    task_id: Option<u64>,
) -> String {
    let en = lang == "en";
    let ai_name = ai_display_name(target_ai);
    let mode_label = mode_label(mode, lang);
    let project_dir = snapshot.project_dir.trim();
    let note = user_note.trim();
    let mode_instruction = mode_instruction(mode, note, lang);
    let images = clean_list(image_paths);

    // "cli" is the same message for a program that must not be asked to call Local MCP.
    let by_mcp = pack_style.trim().eq_ignore_ascii_case("mcp");
    if by_mcp || pack_style.trim().eq_ignore_ascii_case("cli") {
        let task_id = task_id.filter(|_| by_mcp);
        let mut lines = Vec::new();
        lines.push(if en {
            format!(
                "[Handoff to {}{}] Task: {}",
                ai_name,
                if by_mcp { " — Local MCP" } else { "" },
                mode_label
            )
        } else {
            format!(
                "[Chuyển giao cho {}{}] Nhiệm vụ: {}",
                ai_name,
                if by_mcp { " — Local MCP" } else { "" },
                mode_label
            )
        });
        if !project_dir.is_empty() {
            let branch_suffix = match (snapshot.is_git_repo, snapshot.branch.as_deref()) {
                (true, Some(b)) if !b.trim().is_empty() => format!(" (branch: {})", b.trim()),
                _ => String::new(),
            };
            lines.push(format!("{}: {}{}", if en { "Project" } else { "Dự án" }, project_dir, branch_suffix));
        }
        if let Some(id) = task_id {
            lines.push(format!("{}: #{}", if en { "Handoff task" } else { "Task bàn giao" }, id));
        }

        let cp_ai = clean_opt(checkpoint_ai);
        let cp_summary = clean_opt(checkpoint_summary);
        let cp_decisions = clean_list(checkpoint_decisions);
        let cp_issues = clean_list(checkpoint_open_issues);
        let cp_next = clean_opt(checkpoint_next_focus);
        if cp_ai.is_some()
            || cp_summary.is_some()
            || !cp_decisions.is_empty()
            || !cp_issues.is_empty()
            || cp_next.is_some()
        {
            lines.push(if en { "Latest checkpoint:".to_string() } else { "Checkpoint mới nhất:".to_string() });
            if let Some(ai) = cp_ai {
                lines.push(format!("- {}: {}", if en { "Previous AI" } else { "AI trước" }, ai));
            }
            if let Some(summary) = cp_summary {
                push_summary_field(&mut lines, if en { "Summary" } else { "Tóm tắt" }, summary);
            }
            if !cp_decisions.is_empty() {
                lines.push(format!("- {}: {}", if en { "Decisions" } else { "Quyết định" }, cp_decisions.join("; ")));
            }
            if !cp_issues.is_empty() {
                lines.push(format!("- {}: {}", if en { "Open issues" } else { "Vấn đề mở" }, cp_issues.join("; ")));
            }
            if let Some(next) = cp_next {
                lines.push(format!("- {}: {}", if en { "Next" } else { "Tiếp theo" }, next));
            }
        }

        if !snapshot.changed_files.is_empty() {
            lines.push(snapshot_files_label(snapshot, false, lang));
            for entry in snapshot.changed_files.iter().take(15) {
                lines.push(format!("- [{}] {}", entry.status, entry.path));
            }
            if snapshot.changed_files.len() > 15 {
                let extra = snapshot.changed_files.len() - 15;
                lines.push(if en {
                    format!("- ... (+{} more files)", extra)
                } else {
                    format!("- ... (+{} file khác)", extra)
                });
            }
        }

        if !images.is_empty() {
            lines.push(if en {
                format!(
                    "Attached images ({}):",
                    if by_mcp { "call Local MCP `read_image` to view" } else { "open file to view" }
                )
            } else {
                format!(
                    "Ảnh đính kèm ({}):",
                    if by_mcp { "gọi Local MCP `read_image` để xem" } else { "mở file để xem" }
                )
            });
            for img in &images {
                lines.push(format!("- {}", img));
            }
        }

        if !note.is_empty() {
            lines.push(format!("{}: {}", if en { "Specific request" } else { "Yêu cầu cụ thể" }, note));
        }

        if by_mcp && !project_dir.is_empty() {
            lines.push(if en {
                format!(
                    "→ Call Local MCP tool `get_handoff_context` with projectDir=\"{}\" to load the full shared context.",
                    project_dir
                )
            } else {
                format!(
                    "→ Hãy gọi Local MCP tool `get_handoff_context` với projectDir=\"{}\" để lấy đầy đủ ngữ cảnh chung.",
                    project_dir
                )
            });
        } else if by_mcp {
            lines.push(if en {
                "→ Call Local MCP tool `get_handoff_context` to load the full shared context.".to_string()
            } else {
                "→ Hãy gọi Local MCP tool `get_handoff_context` để lấy đầy đủ ngữ cảnh chung."
                    .to_string()
            });
        }
        lines.push(mode_instruction.to_string());
        if let Some(id) = task_id {
            lines.push(if en {
                if !project_dir.is_empty() {
                    format!(
                        "When done, pass that same projectDir to `complete_task` with id={} and `save_checkpoint` with taskId={}; stop on mismatch.",
                        id, id
                    )
                } else {
                    format!(
                        "When done, call `complete_task` with id={} and `save_checkpoint` with taskId={}; stop on mismatch.",
                        id, id
                    )
                }
            } else if !project_dir.is_empty() {
                format!(
                    "Khi xong, truyền cùng projectDir trên cho `complete_task` với id={} và `save_checkpoint` với taskId={}; dừng nếu lệch dự án.",
                    id, id
                )
            } else {
                format!(
                    "Khi xong, gọi `complete_task` với id={} và `save_checkpoint` với taskId={}; dừng nếu lệch dự án.",
                    id, id
                )
            });
        }
        return lines.join("\n");
    }

    let mut sections = Vec::new();

    let mut header = vec![
        if en {
            format!("# Handoff to {}", ai_name)
        } else {
            format!("# Chuyển giao công việc cho {}", ai_name)
        },
        format!("- {}: {}", if en { "Task" } else { "Nhiệm vụ" }, mode_label),
    ];
    if !project_dir.is_empty() {
        let repo_info = if snapshot.is_git_repo {
            match snapshot.branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                Some(b) => format!(" (git: {})", b),
                None => " (git)".to_string(),
            }
        } else if en {
            " (plain folder)".to_string()
        } else {
            " (thư mục thường)".to_string()
        };
        header.push(format!("- {}: {}{}", if en { "Project" } else { "Dự án" }, project_dir, repo_info));
    }
    sections.push(header.join("\n"));

    let cp_ai = clean_opt(checkpoint_ai);
    let cp_summary = clean_opt(checkpoint_summary);
    let cp_decisions = clean_list(checkpoint_decisions);
    let cp_issues = clean_list(checkpoint_open_issues);
    let cp_next = clean_opt(checkpoint_next_focus);

    if cp_ai.is_some()
        || cp_summary.is_some()
        || !cp_decisions.is_empty()
        || !cp_issues.is_empty()
        || cp_next.is_some()
    {
        let mut cp_lines = vec![if en { "## Latest checkpoint".to_string() } else { "## Checkpoint mới nhất".to_string() }];
        if let Some(ai) = cp_ai {
            cp_lines.push(format!("- {}: {}", if en { "Previous AI" } else { "AI trước" }, ai));
        }
        if let Some(summary) = cp_summary {
            push_summary_field(&mut cp_lines, if en { "Summary" } else { "Tóm tắt" }, summary);
        }
        if !cp_decisions.is_empty() {
            cp_lines.push(format!("- {}: {}", if en { "Decisions" } else { "Quyết định" }, cp_decisions.join("; ")));
        }
        if !cp_issues.is_empty() {
            cp_lines.push(format!("- {}: {}", if en { "Open issues" } else { "Vấn đề đang mở" }, cp_issues.join("; ")));
        }
        if let Some(next) = cp_next {
            cp_lines.push(format!("- {}: {}", if en { "Next step" } else { "Bước tiếp theo" }, next));
        }
        sections.push(cp_lines.join("\n"));
    }

    if !snapshot.changed_files.is_empty() {
        let mut file_lines = vec![snapshot_files_label(snapshot, true, lang)];
        for entry in &snapshot.changed_files {
            file_lines.push(format!("- [{}] {}", entry.status, entry.path));
        }
        sections.push(file_lines.join("\n"));
    }

    if !snapshot.diff_stat.trim().is_empty() {
        sections.push(format!(
            "{}\n```\n{}\n```",
            snapshot_diff_heading(snapshot, true, lang),
            snapshot.diff_stat.trim_end()
        ));
    }

    if !snapshot.diff_excerpt.trim().is_empty() {
        sections.push(format!(
            "{}\n```diff\n{}\n```",
            snapshot_diff_heading(snapshot, false, lang),
            snapshot.diff_excerpt.trim_end()
        ));
    }

    if !images.is_empty() {
        let mut img_lines = vec![if en {
            "## Attached images (call MCP `read_image` or inspect manually attached images)".to_string()
        } else {
            "## Ảnh đính kèm (gọi MCP `read_image` hoặc xem ảnh dán thủ công)".to_string()
        }];
        for img in &images {
            img_lines.push(format!("- {}", img));
        }
        sections.push(img_lines.join("\n"));
    }

    if !note.is_empty() {
        sections.push(format!("## {}\n{}", if en { "Specific request" } else { "Yêu cầu cụ thể" }, note));
    }

    sections.push(mode_instruction.to_string());
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::thread;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "ai_handoff_ctx_test_{}_{}_{}",
                std::process::id(),
                name,
                stamp
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, content).expect("write test file");
    }

    #[test]
    fn non_git_scan_skips_ignored_dirs_sorts_newest_first_and_caps_at_15() {
        let dir = TempDirGuard::new("non_git");

        // Ignored directories should never appear
        for skipped in [
            ".ai-handoff-images/paste-abc.png",
            ".git/config",
            "node_modules/pkg/index.js",
            "target/debug/app.exe",
            "dist/bundle.js",
            "build/out.js",
            "bin/helper.exe",
            ".next/cache.js",
            "__pycache__/mod.pyc",
            ".venv/py.exe",
            ".cache/data.bin",
            "app-profile/prefs.json",
        ] {
            write_file(&dir.path.join(skipped), "ignored");
        }

        // Depth > 4 file should not appear (root/a/b/c/d/too_deep.txt is depth 5)
        write_file(&dir.path.join("a/b/c/d/too_deep.txt"), "deep");

        // Create 17 filler files so total valid files = 20 (> 15 cap)
        for i in 0..17 {
            write_file(&dir.path.join(format!("src/file_{:02}.rs", i)), "fn f() {}");
        }

        // Deterministic ordering for 3 key files
        thread::sleep(Duration::from_millis(25));
        write_file(&dir.path.join("oldest.rs"), "// oldest");
        thread::sleep(Duration::from_millis(25));
        write_file(&dir.path.join("nested/middle.rs"), "// middle");
        thread::sleep(Duration::from_millis(25));
        write_file(&dir.path.join("newest.rs"), "// newest");

        let snapshot = scan_project_context(&dir.path);

        assert!(!snapshot.is_git_repo);
        assert!(snapshot.branch.is_none());
        assert!(snapshot.diff_stat.is_empty());
        assert!(snapshot.diff_excerpt.is_empty());
        assert!(!snapshot.scanned_at.is_empty());
        assert_eq!(snapshot.changed_files.len(), 15);

        for entry in &snapshot.changed_files {
            assert_eq!(entry.status, "recent");
            assert!(!entry.modified_at.is_empty());
            assert!(!entry.path.contains("too_deep.txt"));
            for skip in NON_GIT_SKIP_DIRS {
                assert!(
                    !should_skip_relative_path(&entry.path, &[*skip]),
                    "expected {} to be skipped (matched {})",
                    entry.path,
                    skip
                );
            }
        }

        let pos = |p: &str| snapshot.changed_files.iter().position(|e| e.path == p);
        let p_new = pos("newest.rs").expect("newest.rs present");
        let p_mid = pos("nested/middle.rs").expect("nested/middle.rs present");
        let p_old = pos("oldest.rs").expect("oldest.rs present");
        assert!(p_new < p_mid && p_mid < p_old);

        let serialized = serde_json::to_string(&snapshot).expect("serialize snapshot");
        assert!(!serialized.to_lowercase().contains("token"));
    }

    #[test]
    fn missing_working_dir_handled_gracefully() {
        let missing = std::env::temp_dir().join("ai_handoff_ctx_definitely_missing_xyz");
        let snapshot = scan_project_context(&missing);
        assert!(!snapshot.is_git_repo);
        assert!(snapshot.branch.is_none());
        assert!(snapshot.changed_files.is_empty());
        assert!(snapshot.diff_stat.is_empty());
        assert!(snapshot.diff_excerpt.is_empty());
        assert!(!snapshot.scanned_at.is_empty());
    }

    #[test]
    fn truncate_utf8_respects_multibyte_boundaries() {
        let text = "Dòng 1: Tiếng Việt có dấu\nDòng 2: kiểm tra cắt chuỗi UTF-8 an toàn\nDòng 3: hết.";
        let suffix = "\n... (diff rút gọn)";
        let truncated = truncate_utf8_chars(text, 40, suffix);
        assert!(truncated.ends_with(suffix));
        assert!(truncated.chars().count() <= 40);

        let exact = truncate_utf8_chars("abc", 10, suffix);
        assert_eq!(exact, "abc");
    }

    #[test]
    fn build_switch_prompt_mcp_is_compact_and_omits_diff() {
        let snapshot = ProjectContextSnapshot {
            project_dir: "C:\\demo\\app".to_string(),
            is_git_repo: true,
            branch: Some("main".to_string()),
            change_source: "working_tree".to_string(),
            last_commit_ref: None,
            changed_files: vec![ChangedFileEntry {
                path: "src/main.rs".to_string(),
                status: "M".to_string(),
                modified_at: "2026-12-23T07:00:00Z".to_string(),
            }],
            diff_stat: "DIFF_STAT_SENTINEL | 42 +++---".to_string(),
            diff_excerpt: "DIFF_EXCERPT_SENTINEL\n+fn updated() {}".repeat(100),
            scanned_at: "2026-12-23T07:01:00Z".to_string(),
        };

        let images = vec!["C:\\demo\\shot.png".to_string()];
        let prompt = build_switch_prompt(
            "claude",
            "continue",
            "mcp",
            &snapshot,
            Some("Đang làm chức năng đăng nhập"),
            Some("chatgpt"),
            &["Dùng session cục bộ".to_string()],
            &["Chưa xử lý timeout".to_string()],
            Some("Hoàn thiện UI form"),
            "Ưu tiên sửa bug lưu file",
            &images,
            Some(7),
        );

        assert!(prompt.contains("get_handoff_context"));
        assert!(prompt.contains("Task bàn giao: #7") && prompt.contains("`complete_task` với id=7"));
        assert!(prompt.contains("C:\\demo\\app"));
        assert!(prompt.contains("Làm tiếp công việc"));
        assert!(prompt.contains("Đang làm chức năng đăng nhập"));
        assert!(prompt.contains("Dùng session cục bộ"));
        assert!(prompt.contains("Chưa xử lý timeout"));
        assert!(prompt.contains("Hoàn thiện UI form"));
        assert!(prompt.contains("- [M] src/main.rs"));
        assert!(prompt.contains("read_image"));
        assert!(prompt.contains("C:\\demo\\shot.png"));
        assert!(prompt.contains("Ưu tiên sửa bug lưu file"));
        assert!(prompt.contains("làm đúng yêu cầu cụ thể") && !prompt.contains("Hãy tiếp tục làm phần việc còn dở"));
        assert!(!prompt.contains("DIFF_STAT_SENTINEL"));
        assert!(!prompt.contains("DIFF_EXCERPT_SENTINEL"));
        assert!(prompt.chars().count() < 1000);
        assert!(!prompt.to_lowercase().contains("token"));

        let (summary, note) = (Some("Đang làm chức năng đăng nhập"), "Ưu tiên sửa bug lưu file");
        let cli = build_switch_prompt("gemini", "continue", "cli", &snapshot, summary, None, &[], &[], None, note, &images, Some(7));
        for part in ["Đang làm chức năng đăng nhập", "- [M] src/main.rs", "C:\\demo\\shot.png", "Ưu tiên sửa bug lưu file", "Hãy làm đúng yêu cầu cụ thể"] {
            assert!(cli.contains(part), "{part}");
        }
        for tool in ["MCP", "get_handoff_context", "read_image", "complete_task", "#7", "SENTINEL"] {
            assert!(!cli.contains(tool), "{tool}");
        }

        let serialized = serde_json::to_string(&snapshot).expect("serialize snapshot");
        assert!(!serialized.to_lowercase().contains("token"));
    }

    #[test]
    fn build_switch_prompt_full_includes_all_sections_and_no_token_text() {
        let snapshot = ProjectContextSnapshot {
            project_dir: "C:\\demo\\repo".to_string(),
            is_git_repo: true,
            branch: Some("feat/ctx".to_string()),
            change_source: "working_tree".to_string(),
            last_commit_ref: None,
            changed_files: vec![
                ChangedFileEntry {
                    path: "src/lib.rs".to_string(),
                    status: "M".to_string(),
                    modified_at: "2026-12-23T07:00:00Z".to_string(),
                },
                ChangedFileEntry {
                    path: "src/new_mod.rs".to_string(),
                    status: "A".to_string(),
                    modified_at: "2026-12-23T07:00:10Z".to_string(),
                },
            ],
            diff_stat: "src/lib.rs | 4 ++--".to_string(),
            diff_excerpt: "@@ -1,2 +1,2 @@\n-let a = 1;\n+let a = 2;".to_string(),
            scanned_at: "2026-12-23T07:01:00Z".to_string(),
        };

        let prompt = build_switch_prompt(
            "gemini",
            "review",
            "full",
            &snapshot,
            Some("Đã tách module context"),
            Some("claude"),
            &["Giữ nguyên API cũ".to_string()],
            &["Kiểm tra trường hợp Windows path".to_string()],
            Some("Chạy lại unit test"),
            "Xem kỹ phần Unicode",
            &["C:\\demo\\ui.png".to_string()],
            None,
        );

        assert!(prompt.contains("Gemini"));
        assert!(prompt.contains("Review dự án"));
        assert!(prompt.contains("C:\\demo\\repo"));
        assert!(prompt.contains("feat/ctx"));
        assert!(prompt.contains("claude"));
        assert!(prompt.contains("Đã tách module context"));
        assert!(prompt.contains("Giữ nguyên API cũ"));
        assert!(prompt.contains("Kiểm tra trường hợp Windows path"));
        assert!(prompt.contains("Chạy lại unit test"));
        assert!(prompt.contains("- [M] src/lib.rs"));
        assert!(prompt.contains("- [A] src/new_mod.rs"));
        assert!(prompt.contains("src/lib.rs | 4 ++--"));
        assert!(prompt.contains("+let a = 2;"));
        assert!(prompt.contains("read_image"));
        assert!(prompt.contains("C:\\demo\\ui.png"));
        assert!(prompt.contains("Xem kỹ phần Unicode"));
        assert!(!prompt.to_lowercase().contains("token"));

        let serialized = serde_json::to_string(&snapshot).expect("serialize snapshot");
        assert!(!serialized.to_lowercase().contains("token"));

        let improve = build_switch_prompt(
            "chatgpt",
            "improve",
            "mcp",
            &snapshot,
            None,
            None,
            &[],
            &[],
            None,
            "",
            &[],
            None,
        );
        assert!(improve.contains("Tối ưu & cải thiện"));
        assert!(!improve.contains("Task bàn giao") && !improve.contains("complete_task"));

        let default_mode = build_switch_prompt(
            "claude",
            "unknown",
            "mcp",
            &snapshot,
            None,
            None,
            &[],
            &[],
            None,
            "",
            &[],
            None,
        );
        assert!(default_mode.contains("Review dự án"));
    }

    #[test]
    fn porcelain_parsing_status_mapping_and_skip_filter() {
        assert_eq!(parse_porcelain_line("?? src/new.rs"), Some(("src/new.rs".to_string(), "?")));
        assert_eq!(parse_porcelain_line(" M src/main.rs"), Some(("src/main.rs".to_string(), "M")));
        assert_eq!(parse_porcelain_line("A  src/add.rs"), Some(("src/add.rs".to_string(), "A")));
        assert_eq!(parse_porcelain_line(" D src/del.rs"), Some(("src/del.rs".to_string(), "D")));
        assert_eq!(
            parse_porcelain_line("R  src/old.rs -> src/new.rs"),
            Some(("src/new.rs".to_string(), "R"))
        );
        assert_eq!(
            parse_porcelain_line(" M \"src/has space/file.rs\""),
            Some(("src/has space/file.rs".to_string(), "M"))
        );

        assert!(should_skip_relative_path(".ai-handoff-images/paste-1.png", GIT_SKIP_DIRS));
        assert!(should_skip_relative_path("node_modules/pkg/a.js", GIT_SKIP_DIRS));
        assert!(should_skip_relative_path("desktop-rust/target/debug/x.exe", GIT_SKIP_DIRS));
        assert!(should_skip_relative_path("bin/tool.exe", GIT_SKIP_DIRS));
        assert!(!should_skip_relative_path("desktop-rust/src/context.rs", GIT_SKIP_DIRS));
        assert!(DIFF_EXCLUDES.contains(&":(exclude).ai-handoff-images"));
        assert!(DIFF_EXCLUDES.contains(&":(exclude)*.gif"));
        assert!(DIFF_EXCLUDES.contains(&":(exclude)*.webp"));
    }

    #[test]
    fn non_git_scan_skips_pasted_image_dir() {
        let dir = TempDirGuard::new("non_git_pasted");
        write_file(&dir.path.join(".ai-handoff-images/.gitignore"), "*\n");
        write_file(&dir.path.join(".ai-handoff-images/paste-1234.png"), "png");
        write_file(&dir.path.join("src/app.rs"), "fn main() {}");

        let snapshot = scan_project_context(&dir.path);
        assert!(!snapshot.is_git_repo);
        assert_eq!(snapshot.changed_files.len(), 1);
        assert_eq!(snapshot.changed_files[0].path, "src/app.rs");
    }

    #[test]
    fn clean_git_repo_falls_back_to_last_commit() {
        let temp_dir = std::env::temp_dir().join(format!(
            "ai_handoff_ctx_head_test_{}_{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&temp_dir).unwrap();

        let git = |args: &[&str]| {
            let mut cmd = Command::new("git");
            cmd.arg("-C").arg(&temp_dir).args(args).stdin(Stdio::null());
            hide_window(&mut cmd);
            let out = cmd.output().expect("git command should run");
            assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
        };

        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test User"]);
        git(&["config", "user.email", "test@example.com"]);
        fs::write(temp_dir.join("hello.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
        git(&["add", "hello.rs"]);
        git(&["commit", "-m", "Add hello.rs"]);

        let snap = scan_project_context(&temp_dir);
        assert!(snap.is_git_repo);
        assert_eq!(snap.change_source, "last_commit");
        assert!(snap.last_commit_ref.as_deref().unwrap_or("").contains("Add hello.rs"));
        assert!(snap.changed_files.iter().any(|f| f.path == "hello.rs" && f.status == "A"));
        assert!(snap.diff_excerpt.contains("println!(\"hi\")"));
        let json = serde_json::to_string(&snap).unwrap();
        assert!(!json.to_lowercase().contains("token"));

        let mcp_prompt = build_switch_prompt(
            "claude",
            "review",
            "mcp",
            &snap,
            None,
            None,
            &[],
            &[],
            None,
            "",
            &[],
            Some(9),
        );
        assert!(mcp_prompt.contains("File trong commit mới nhất ("));
        assert!(!mcp_prompt.contains("File vừa thay đổi"));

        let full_prompt = build_switch_prompt(
            "claude",
            "review",
            "full",
            &snap,
            None,
            None,
            &[],
            &[],
            None,
            "",
            &[],
            None,
        );
        assert!(full_prompt.contains("## File trong commit mới nhất ("));
        assert!(full_prompt.contains("## Tóm tắt diff commit mới nhất ("));
        assert!(full_prompt.contains("## Diff rút gọn commit mới nhất ("));
        assert!(!full_prompt.contains("## File thay đổi"));

        let en_mcp = build_switch_prompt_for_lang(
            "en",
            "claude",
            "review",
            "mcp",
            &snap,
            None,
            None,
            &[],
            &[],
            None,
            "",
            &[],
            Some(9),
        );
        assert!(en_mcp.contains("[Handoff to Claude — Local MCP] Task: Project review"));
        assert!(en_mcp.contains("Files in latest commit ("));
        assert!(en_mcp.contains("`get_handoff_context`"));
        assert!(en_mcp.contains("projectDir=\""));
        assert!(en_mcp.contains("taskId=9"));
        assert!(en_mcp.contains("stop on mismatch"));

        let vi_bullet = build_switch_prompt(
            "claude",
            "review",
            "mcp",
            &snap,
            Some("- Done A\n- Done B"),
            Some("claude"),
            &[],
            &[],
            None,
            "",
            &[],
            Some(9),
        );
        assert!(vi_bullet.contains("- Tóm tắt:\n  - Done A\n  - Done B"));
        assert!(vi_bullet.contains("taskId=9"));
        assert!(vi_bullet.contains("dừng nếu lệch dự án"));

        let en_full = build_switch_prompt_for_lang(
            "en",
            "codex",
            "continue",
            "full",
            &snap,
            Some("- Done step 1\n- Verified"),
            Some("claude"),
            &["Use Rust".to_string()],
            &["Need tests".to_string()],
            Some("Finish step 2"),
            "",
            &[],
            None,
        );
        assert!(en_full.contains("# Handoff to ChatGPT"));
        assert!(en_full.contains("## Latest checkpoint"));
        assert!(en_full.contains("- Summary:\n  - Done step 1\n  - Verified"));
        assert!(en_full.contains("## Files in latest commit ("));
        assert!(en_full.contains("## Latest commit diff summary ("));
        assert!(en_full.contains("## Latest commit diff excerpt ("));

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
