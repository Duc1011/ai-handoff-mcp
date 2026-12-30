//! Google's Antigravity CLI (`agy`), which replaced Gemini CLI for personal accounts on 2026-06-18.
//!
//! It cannot be run like the other CLIs. It ignores a plain message on stdin when it also gets a prompt
//! as an argument, and a run that needed a permission ends with "SUCCESS", code 0 and no answer. So the
//! app talks to it in lines of JSON: https://antigravity.google/docs/cli/headless (version 1.1.15 or later).

use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

pub const PROGRAM: &str = "agy";

/// Longest text kept from output that is not one of its events.
const MAX_OTHER_CHARS: usize = 4_000;

pub fn args(working_dir: &Path, auto_approve: bool) -> Vec<String> {
    let mut args: Vec<String> =
        ["--input-format", "stream-json", "--output-format", "stream-json", "--add-dir"].map(String::from).to_vec();
    // A folder that was never opened in agy is not its workspace, even when agy starts in it.
    args.push(working_dir.to_string_lossy().to_string());
    // Without this flag the user's own agy settings decide; Google's default is its Auto mode.
    if auto_approve {
        args.push("--dangerously-skip-permissions".to_string());
    }
    args
}

/// What to write to its stdin: the message as one event on one line.
#[cfg_attr(not(test), allow(dead_code))]
pub fn message(text: &str, auto_approve: bool) -> String {
    message_for_lang(text, auto_approve, "vi")
}

/// What to write to its stdin in the requested language (`"vi"` or `"en"`).
pub fn message_for_lang(text: &str, auto_approve: bool, lang: &str) -> String {
    let mut content = text.to_string();
    if !auto_approve {
        if lang == "en" {
            content.push_str(
                "\n\nNote: this run has no interactive permission approver, and a denied action will discard the answer. \
                 Do not call actions requiring approval, such as risky commands, writing outside the project, or MCP write tools. \
                 List those actions in your summary for the user to perform.",
            );
        } else {
            content.push_str(
                "\n\nLưu ý: lượt chạy này không có người duyệt quyền, và một thao tác bị từ chối sẽ làm mất câu trả lời. \
                 Đừng gọi thao tác cần duyệt, như lệnh có rủi ro, ghi file ngoài dự án hoặc công cụ MCP ghi dữ liệu. \
                 Hãy ghi việc đó vào bản tóm tắt để người dùng tự làm.",
            );
        }
    }
    format!("{}\n", json!({ "event": "user", "message": { "content": content } }))
}

/// The Antigravity editor can bring its own `agy`, which opens the editor instead of answering.
pub fn is_editor_folder(folder: &Path) -> bool {
    folder.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        name.eq_ignore_ascii_case("antigravity") || name.eq_ignore_ascii_case("antigravity ide")
    })
}

/// Everything agy has printed so far, event by event.
#[derive(Default)]
pub struct Reply {
    conversation: String,
    /// Start of a line of the answer. The text arrives in pieces; the log shows whole lines.
    open_line: String,
    has_spoken: bool,
    tools_shown: HashSet<u64>,
    result: Option<Value>,
    result_at: Option<Instant>,
    /// Output that is not an event, such as a message from a version that does not know the flags.
    other: String,
}

impl Reply {
    /// Take one line of its stdout. Returns what to show in the live log.
    pub fn read(&mut self, line: &str) -> Vec<String> {
        let line = line.trim();
        let event = match serde_json::from_str::<Value>(line) {
            Ok(event) if event.is_object() => event,
            _ => {
                if self.other.chars().count() < MAX_OTHER_CHARS {
                    self.other.push_str(line);
                    self.other.push('\n');
                }
                return vec![line.to_string()];
            }
        };
        if let Some(id) = event["conversation_id"].as_str().filter(|id| !id.is_empty()) {
            self.conversation = id.to_string();
        }
        match event["event"].as_str() {
            Some("step_update") => self.read_step(&event["step_update"]),
            Some("result") => self.read_result(&event["result"]),
            _ => Vec::new(),
        }
    }

    fn read_step(&mut self, step: &Value) -> Vec<String> {
        let mut shown = Vec::new();
        if step["step_type"] == "agent_response" {
            self.open_line.push_str(step["text_delta"].as_str().unwrap_or_default());
            while let Some(end) = self.open_line.find('\n') {
                shown.push(self.open_line.drain(..=end).collect());
            }
            self.has_spoken |= !shown.is_empty() || !self.open_line.is_empty();
            if step["state"] != "ACTIVE" {
                shown.extend(self.finish_line());
            }
        } else if let Some(name) = step["tool_name"].as_str() {
            shown.extend(self.finish_line());
            if self.tools_shown.insert(step["step_index"].as_u64().unwrap_or(u64::MAX)) {
                shown.push(match main_parameter(&step["tool_info"]["parameters"]) {
                    Some(value) => format!("▸ {}: {}", name, value),
                    None => format!("▸ {}", name),
                });
            }
            if let Some(error) = step["tool_info"]["error"]["message"].as_str() {
                shown.push(format!("✗ {}: {}", name, error));
            }
        }
        shown
    }

    fn read_result(&mut self, result: &Value) -> Vec<String> {
        let mut shown: Vec<String> = self.finish_line().into_iter().collect();
        if !self.has_spoken {
            shown.extend(result["response"].as_str().unwrap_or_default().lines().map(str::to_string));
        }
        if let Some(id) = result["conversation_id"].as_str().filter(|id| !id.is_empty()) {
            self.conversation = id.to_string();
        }
        self.result = Some(result.clone());
        self.result_at = Some(Instant::now());
        shown
    }

    fn finish_line(&mut self) -> Option<String> {
        Some(std::mem::take(&mut self.open_line)).filter(|line| !line.is_empty())
    }

    /// How long ago it gave its answer. It can stay open after that, for example while a program that
    /// it started keeps running.
    pub fn time_since_answer(&self) -> Option<Duration> {
        self.result_at.map(|at| at.elapsed())
    }

    /// What it said, and the app's own words for the problem if the run was no success. `exited` is the
    /// usual sentence about the exit code.
    #[cfg(test)]
    pub fn outcome(&self, exit_code: Option<i32>, stderr: &str, exited: String) -> (String, Option<String>) {
        self.outcome_for_lang(exit_code, stderr, exited, "vi")
    }

    pub fn outcome_for_lang(
        &self,
        exit_code: Option<i32>,
        stderr: &str,
        exited: String,
        lang: &str,
    ) -> (String, Option<String>) {
        let en = lang == "en";
        let result = self.result.as_ref().unwrap_or(&Value::Null);
        let field = |key: &str| result[key].as_str().unwrap_or_default().trim();
        let answer = field("response");
        let refused = refused_actions_for_lang(&result["denied_actions"], lang);

        // An answer counts even if agy stumbles while it shuts down.
        if matches!(field("status"), "SUCCESS" | "OK") && (exit_code == Some(0) || !answer.is_empty()) {
            return match (answer.is_empty(), refused.is_empty()) {
                (_, true) => (answer.to_string(), None),
                (false, false) => (
                    if en {
                        format!("{}\n\n(Blocked pending your approval: {}.)", answer, refused)
                    } else {
                        format!("{}\n\n(Bị chặn vì cần bạn duyệt: {}.)", answer, refused)
                    },
                    None,
                ),
                (true, false) => (
                    if en {
                        format!(
                            "To approve and continue, open PowerShell in the project folder and run: agy --conversation {}",
                            self.conversation
                        )
                    } else {
                        format!(
                            "Để tự duyệt và làm tiếp, mở PowerShell ở thư mục dự án rồi chạy: agy --conversation {}",
                            self.conversation
                        )
                    },
                    Some(if en {
                        format!("Antigravity CLI stopped because your approval is required: {}.", refused)
                    } else {
                        format!("Antigravity CLI dừng lại vì cần bạn duyệt: {}.", refused)
                    }),
                ),
            };
        }

        let said = [field("error"), stderr.trim(), self.other.trim()].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
        let clues = said.to_lowercase();
        if self.result.is_none() && clues.contains("not defined") {
            let advice = if en {
                "Open PowerShell, run `agy update`, then try again."
            } else {
                "Mở PowerShell, chạy `agy update`, rồi thử lại."
            };
            let problem = if en {
                "Antigravity CLI on this machine is too old."
            } else {
                "Antigravity CLI trên máy quá cũ."
            };
            return (advice.to_string(), Some(problem.to_string()));
        }
        if ["authentication", "sign in", "signed out", "not logged in"].iter().any(|clue| clues.contains(clue)) {
            let advice = if en {
                "Open PowerShell, run `agy login` to sign in to Google, then try again."
            } else {
                "Mở PowerShell, chạy `agy login` để đăng nhập Google, rồi thử lại."
            };
            let problem = if en {
                "Antigravity CLI is not signed in."
            } else {
                "Antigravity CLI chưa đăng nhập."
            };
            return (advice.to_string(), Some(problem.to_string()));
        }
        let problem = match exit_code {
            Some(0) if self.result.is_none() => {
                if en {
                    "Antigravity CLI exited without a reply."
                } else {
                    "Antigravity CLI kết thúc mà không trả lời."
                }
                .to_string()
            }
            Some(0) => {
                if en {
                    "Antigravity CLI did not finish."
                } else {
                    "Antigravity CLI không làm xong."
                }
                .to_string()
            }
            _ => exited,
        };
        (said.to_string(), Some(problem))
    }
}

/// The parameter that says most about a step: the command, the file or what it looks for.
fn main_parameter(parameters: &Value) -> Option<String> {
    const KEYS: [&str; 8] =
        ["commandline", "absolutepath", "targetfile", "path", "directorypath", "query", "url", "toolname"];
    let given = parameters.as_object()?;
    KEYS.iter().find_map(|key| {
        let (_, value) = given.iter().find(|(name, _)| name.eq_ignore_ascii_case(key))?;
        let line = value.as_str()?.lines().next()?.trim();
        Some(line.chars().take(200).collect()).filter(|line: &String| !line.is_empty())
    })
}

/// "RunCommand, WriteToFile"
fn refused_actions_for_lang(actions: &Value, lang: &str) -> String {
    let fallback = if lang == "en" { "an action" } else { "một thao tác" };
    let mut names: Vec<&str> = Vec::new();
    for action in actions.as_array().into_iter().flatten() {
        let name = action["display_name"].as_str().or_else(|| action["action"].as_str()).unwrap_or(fallback);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXITED: &str = "Bước 1/1 (agy) thoát với mã 1.";

    /// Feed the lines to a new reply. Returns it with everything it showed.
    fn hear(lines: &[&str]) -> (Reply, Vec<String>) {
        let mut reply = Reply::default();
        let shown = lines.iter().flat_map(|line| reply.read(line)).map(|line| line.trim_end().to_string()).collect();
        (reply, shown)
    }

    fn result(extra: &str) -> String {
        format!(r#"{{"event":"result","result":{{"conversation_id":"c-1",{}}}}}"#, extra)
    }

    #[test]
    fn the_message_is_one_line_of_json_and_no_argument() {
        let text = "Dòng 1\n\"Dòng\" 2 — /usage";
        let line = message(text, true);
        assert_eq!(line.matches('\n').count(), 1);
        let sent: Value = serde_json::from_str(&line).unwrap();
        assert_eq!((&sent["event"], &sent["message"]["content"]), (&json!("user"), &json!(text)));
        let asking: Value = serde_json::from_str(&message(text, false)).unwrap();
        assert!(asking["message"]["content"].as_str().unwrap().contains("không có người duyệt quyền"));

        let folder = Path::new("C:\\Dự án\\web");
        let expected = ["--input-format", "stream-json", "--output-format", "stream-json", "--add-dir", "C:\\Dự án\\web"];
        assert_eq!(args(folder, false), expected);
        assert_eq!(args(folder, true).last().unwrap(), "--dangerously-skip-permissions");
        assert!(!args(folder, true).iter().any(|a| a == "-p"), "with -p it would ignore stdin");
    }

    #[test]
    fn a_run_shows_its_steps_and_returns_the_answer() {
        let (reply, shown) = hear(&[
            r#"{"event":"init","conversation_id":"c-1","init":{"cwd":"/p","tools":["view_file"],"permission_mode":"request-review"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Tôi xem "}}"#,
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"file.\nRồi sửa"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"npm test\nexit"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"view_file","tool_info":{"parameters":{"path":"README.md"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"npm test\nexit"},"output":"ok"}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":3,"state":"ERROR","step_type":"tool","tool_name":"view_file","tool_info":{"parameters":{"path":"README.md"},"error":{"type":"TOOL_ERROR","message":"no such file"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":4,"state":"ACTIVE","step_type":"agent_response","text_delta":"Xong."}}"#,
            r#"{"event":"step_update","step_update":{"step_index":4,"state":"DONE","step_type":"agent_response","usage":{"output_tokens":3}}}"#,
            &result(r#""status":"SUCCESS","response":"Xong.","num_turns":1"#),
        ]);
        let expected = ["Tôi xem file.", "Rồi sửa", "▸ run_command: npm test", "▸ view_file: README.md", "✗ view_file: no such file", "Xong."];
        assert_eq!(shown, expected);
        assert_eq!(reply.outcome(Some(0), "", EXITED.to_string()), ("Xong.".to_string(), None));
        assert_eq!(reply.outcome(Some(3), "", EXITED.to_string()).1, None, "the answer is there");
        assert!(reply.time_since_answer().is_some());
    }

    #[test]
    fn an_answer_that_was_not_streamed_is_shown_at_the_end() {
        let (_, shown) = hear(&[&result(r#""status":"SUCCESS","response":"Một\nHai""#)]);
        assert_eq!(shown, ["Một", "Hai"]);
    }

    /// agy reports SUCCESS and exit code 0 here, although the answer is gone.
    #[test]
    fn a_run_that_needed_a_permission_is_no_success() {
        let refused = r#""denied_actions":[{"action":"command","display_name":"RunCommand"},{"action":"command","display_name":"RunCommand"},{"action":"mcp"}]"#;
        let (reply, _) = hear(&[&result(&format!(r#""status":"SUCCESS","response":"",{}"#, refused))]);
        let (advice, problem) = reply.outcome(Some(0), "jetski: no output produced", EXITED.to_string());
        assert_eq!(problem.unwrap(), "Antigravity CLI dừng lại vì cần bạn duyệt: RunCommand, mcp.");
        assert!(advice.ends_with("agy --conversation c-1"), "{advice}");

        let (reply, _) = hear(&[&result(&format!(r#""status":"SUCCESS","response":"Đã sửa.",{}"#, refused))]);
        let (answer, problem) = reply.outcome(Some(0), "", EXITED.to_string());
        assert_eq!(problem, None);
        assert!(answer.starts_with("Đã sửa.") && answer.contains("RunCommand, mcp"));
    }

    #[test]
    fn failures_say_what_to_do() {
        let outcome = |lines: &[&str], code: i32, stderr: &str| {
            let (said, problem) = hear(lines).0.outcome(Some(code), stderr, EXITED.to_string());
            (problem.expect("a problem"), said)
        };
        let signed_out = result(r#""status":"ERROR","response":"","error":"authentication failed or timed out""#);
        let (problem, advice) = outcome(&[&signed_out], 1, "");
        assert!(problem.contains("chưa đăng nhập") && advice.contains("agy login"));

        let (problem, advice) = outcome(&[], 2, "flag provided but not defined: -input-format");
        assert!(problem.contains("quá cũ") && advice.contains("agy update"));

        // A failed turn can end with code 0 as well.
        let quota = result(r#""status":"ERROR","response":"","error":"quota exceeded""#);
        assert_eq!(outcome(&[&quota], 0, "").1, "quota exceeded");
        let noise = "MCP server x: authentication required";
        assert_eq!(outcome(&[&quota], 3, noise), (EXITED.to_string(), "quota exceeded".to_string()));
        assert!(outcome(&[], 1, "error: authentication required").0.contains("chưa đăng nhập"));
        assert_eq!(outcome(&["not json"], 1, ""), (EXITED.to_string(), "not json".to_string()));
        assert!(outcome(&[], 0, "").0.contains("không trả lời"));
    }

    #[test]
    fn the_editors_own_launcher_is_not_the_cli() {
        for folder in ["/u/Programs/Antigravity/bin", "/u/Programs/Antigravity IDE/bin", "/u/.antigravity/antigravity/bin"] {
            assert!(is_editor_folder(Path::new(folder)), "{folder}");
        }
        for folder in ["/u/AppData/Local/agy/bin", "/u/WinGet/Packages/Google.AntigravityCLI_x", "/usr/bin"] {
            assert!(!is_editor_folder(Path::new(folder)), "{folder}");
        }
    }

    #[test]
    fn message_for_lang_localizes_non_auto_approve_warning() {
        let en: Value = serde_json::from_str(&message_for_lang("Hello", false, "en")).unwrap();
        let en_text = en["message"]["content"].as_str().unwrap();
        assert!(en_text.starts_with("Hello"));
        assert!(en_text.contains("Note: this run has no interactive permission approver"));
        assert!(!en_text.contains("Lưu ý:"));

        let en_auto: Value = serde_json::from_str(&message_for_lang("Hello", true, "en")).unwrap();
        assert_eq!(en_auto["message"]["content"].as_str().unwrap(), "Hello");
    }

    #[test]
    fn outcome_for_lang_en_localizes_refusal_and_failure_messages() {
        let refused = r#""denied_actions":[{"action":"command","display_name":"RunCommand"},{"action":"mcp"}]"#;
        let (reply, _) = hear(&[&result(&format!(r#""status":"SUCCESS","response":"",{}"#, refused))]);
        let (advice, problem) = reply.outcome_for_lang(Some(0), "", "Step 1/1 (agy) exited with code 1.".to_string(), "en");
        assert_eq!(problem.unwrap(), "Antigravity CLI stopped because your approval is required: RunCommand, mcp.");
        assert!(advice.contains("To approve and continue") && advice.ends_with("agy --conversation c-1"), "{advice}");
        assert!(!advice.contains("Để tự duyệt"));

        let (reply, _) = hear(&[&result(&format!(r#""status":"SUCCESS","response":"Done.",{}"#, refused))]);
        let (answer, problem) = reply.outcome_for_lang(Some(0), "", "Step 1/1 (agy) exited with code 1.".to_string(), "en");
        assert_eq!(problem, None);
        assert!(answer.contains("(Blocked pending your approval: RunCommand, mcp.)"), "{answer}");

        let (advice, problem) = hear(&[]).0.outcome_for_lang(Some(2), "flag provided but not defined: -input-format", "exited".to_string(), "en");
        assert_eq!(problem.unwrap(), "Antigravity CLI on this machine is too old.");
        assert!(advice.contains("agy update") && !advice.contains("Mở PowerShell"));

        let (advice, problem) = hear(&[]).0.outcome_for_lang(Some(1), "error: authentication required", "exited".to_string(), "en");
        assert_eq!(problem.unwrap(), "Antigravity CLI is not signed in.");
        assert!(advice.contains("agy login") && !advice.contains("đăng nhập"));

        let (_, problem) = hear(&[]).0.outcome_for_lang(Some(0), "", "exited".to_string(), "en");
        assert_eq!(problem.unwrap(), "Antigravity CLI exited without a reply.");
    }
}
