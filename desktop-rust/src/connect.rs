//! "Tự kết nối": adds this app's MCP server to the settings of the AI apps on this computer.
//!
//! Those files belong to other programs, and can hold comments, other servers and keys. So only the
//! "ai-handoff" entry is touched, the previous file is kept beside the new one, and a file with an
//! unexpected structure is left alone. All of them are in the user's own folders, which need no admin
//! rights.

use crate::env_config::home_dir;
use crate::process::output_within;
use crate::storage::{atomic_write, read_text};
use jsonc_parser::cst::{CstInputValue, CstRootNode};
use jsonc_parser::ParseOptions;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;
use toml_edit::{DocumentMut, Item, Table};

const NAME: &str = "ai-handoff";

/// Keys that say how to reach a server. An entry with one that the app does not expect beside ours can
/// make it refuse the entry, or even its whole settings file.
const HOW_TO_REACH: [&str; 13] = [
    "command", "args", "env", "cwd", "type", "url", "httpUrl", "serverUrl", "headers", "http_headers",
    "env_http_headers", "bearer_token_env_var", "envFile",
];

/// What an AI app has to know about this installation.
pub struct Server {
    pub url: String,
    pub key: String,
    pub script: String,
    pub env_file: String,
}

/// The user's folders that hold the settings of the AI apps.
pub struct Folders {
    pub home: PathBuf,
    pub roaming: PathBuf,
    pub local: PathBuf,
    /// Codex can keep its settings elsewhere.
    pub codex: Option<PathBuf>,
}

impl Folders {
    pub fn of_user() -> Self {
        let home = home_dir();
        let folder = |name: &str, fallback: &str| {
            env::var_os(name).map(PathBuf::from).unwrap_or_else(|| home.join("AppData").join(fallback))
        };
        Self {
            roaming: folder("APPDATA", "Roaming"),
            local: folder("LOCALAPPDATA", "Local"),
            codex: env::var_os("CODEX_HOME").map(PathBuf::from).filter(|dir| dir.is_absolute()),
            home,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// The app was not found on this computer.
    Absent,
    Missing,
    /// There is an entry, but for another key, port or folder.
    Outdated,
    Connected,
    /// The settings have a structure that this app does not change by itself.
    Unreadable,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: &'static str,
    pub state: State,
    pub file: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Written {
    pub name: &'static str,
    pub files: Vec<String>,
    pub backups: Vec<String>,
}

#[derive(Clone, Copy)]
enum Format {
    /// The object with this name holds the servers.
    Json(&'static str),
    Toml,
}

struct App {
    id: &'static str,
    name: &'static str,
    /// Where it reads its settings. Claude Desktop can have two such files.
    files: Vec<PathBuf>,
    /// One of these exists once the app is installed or has been started.
    traces: Vec<PathBuf>,
    format: Format,
    entry: Vec<(&'static str, Value)>,
}

fn apps(folders: &Folders, server: &Server) -> Vec<App> {
    let headers = || json!({ "Authorization": format!("Bearer {}", server.key) });
    let by_url = |key: &'static str| vec![(key, json!(server.url)), ("headers", headers())];
    let gemini = folders.home.join(".gemini");
    let codex = folders.codex.clone().unwrap_or_else(|| folders.home.join(".codex"));
    let vscode = folders.roaming.join("Code").join("User");
    let claude = claude_folders(folders);
    vec![
        App {
            id: "claude",
            name: "Claude Desktop",
            files: claude_files(&claude),
            traces: claude,
            format: Format::Json("mcpServers"),
            entry: vec![
                ("command", json!("node")),
                ("args", json!([server.script, "--stdio", "--env-file", server.env_file])),
            ],
        },
        App {
            id: "codex",
            name: "ChatGPT / Codex",
            files: vec![codex.join("config.toml")],
            traces: vec![codex],
            format: Format::Toml,
            entry: vec![("url", json!(server.url)), ("http_headers", headers())],
        },
        App {
            id: "antigravity",
            name: "Antigravity",
            files: vec![gemini.join("config").join("mcp_config.json")],
            traces: vec![
                gemini.join("config"),
                gemini.join("antigravity"),
                gemini.join("antigravity-cli"),
                folders.local.join("Programs").join("Antigravity"),
                folders.local.join("Programs").join("Antigravity IDE"),
                folders.local.join("agy"),
            ],
            format: Format::Json("mcpServers"),
            entry: by_url("serverUrl"),
        },
        App {
            id: "gemini-cli",
            name: "Gemini CLI",
            files: vec![gemini.join("settings.json")],
            traces: vec![gemini.join("settings.json")],
            format: Format::Json("mcpServers"),
            entry: by_url("httpUrl"),
        },
        App {
            id: "cursor",
            name: "Cursor",
            files: vec![folders.home.join(".cursor").join("mcp.json")],
            traces: vec![folders.home.join(".cursor")],
            format: Format::Json("mcpServers"),
            entry: by_url("url"),
        },
        App {
            id: "vscode",
            name: "VS Code",
            // Not the project's own .vscode folder: the key would end up in its Git history.
            files: vec![vscode.join("mcp.json")],
            traces: vec![vscode],
            format: Format::Json("servers"),
            entry: [vec![("type", json!("http"))], by_url("url")].concat(),
        },
    ]
}

/// Claude Desktop from an installer package has a settings folder of its own, which comes first.
fn claude_folders(folders: &Folders) -> Vec<PathBuf> {
    let packages = fs::read_dir(folders.local.join("Packages")).into_iter().flatten().flatten();
    let mut found: Vec<PathBuf> = packages
        .filter(|entry| entry.file_name().to_string_lossy().to_lowercase().starts_with("claude_"))
        .map(|entry| entry.path().join("LocalCache").join("Roaming").join("Claude"))
        .collect();
    found.push(folders.roaming.join("Claude"));
    found.retain(|dir| dir.is_dir());
    found
}

/// The files that exist. A new one is only made when there is none: it could hide the user's settings.
fn claude_files(folders: &[PathBuf]) -> Vec<PathBuf> {
    let files: Vec<PathBuf> = folders.iter().map(|dir| dir.join("claude_desktop_config.json")).collect();
    let existing: Vec<PathBuf> = files.iter().filter(|file| file.exists()).cloned().collect();
    if existing.is_empty() { files.into_iter().take(1).collect() } else { existing }
}

impl App {
    fn is_installed(&self) -> bool {
        self.traces.iter().any(|path| path.exists())
    }

    fn state(&self) -> State {
        if !self.is_installed() {
            return State::Absent;
        }
        let states: Vec<State> = self
            .files
            .iter()
            .map(|file| match read_text(file).ok().and_then(|text| parse(&text.unwrap_or_default(), self.format)) {
                Some(settings) => self.state_of(self.entry_in(&settings)),
                None => State::Unreadable,
            })
            .collect();
        // Connected only if every file is; otherwise the first one that is not says why.
        states.into_iter().find(|state| *state != State::Connected).unwrap_or(State::Connected)
    }

    fn servers_key(&self) -> &'static str {
        match self.format {
            Format::Json(key) => key,
            Format::Toml => "mcp_servers",
        }
    }

    fn entry_in<'a>(&self, settings: &'a Value) -> Option<&'a Value> {
        settings.get(self.servers_key())?.get(NAME)
    }

    fn state_of(&self, entry: Option<&Value>) -> State {
        let Some(entry) = entry else {
            return State::Missing;
        };
        let ours = self.entry.iter().all(|(key, value)| entry.get(*key).is_some_and(|found| same(key, found, value)));
        let clean = entry.as_object().is_some_and(|entry| !entry.iter().any(|(key, value)| self.is_in_the_way(key, value)));
        if ours && clean { State::Connected } else { State::Outdated }
    }

    /// A setting of the entry that would keep it from working. Everything else in it is the user's choice.
    fn is_in_the_way(&self, key: &str, value: &Value) -> bool {
        match key {
            "disabled" => value == &Value::Bool(true),
            "enabled" => value == &Value::Bool(false),
            // A server that the app starts itself may have an environment and a folder.
            "env" | "cwd" | "envFile" if self.entry.iter().any(|(key, _)| *key == "command") => false,
            _ => HOW_TO_REACH.contains(&key) && !self.entry.iter().any(|(ours, _)| *ours == key),
        }
    }

    /// The settings with our entry in them, or nothing if they cannot be changed safely.
    fn with_entry(&self, text: &str) -> Option<String> {
        if self.state_of(self.entry_in(&parse(text, self.format)?)) == State::Connected {
            return Some(text.to_string());
        }
        let text = if text.trim().is_empty() { "" } else { text };
        let changed = match self.format {
            Format::Json(key) => self.edit_json(text, key)?,
            Format::Toml => self.edit_toml(text)?,
        };
        let changed = like(text, changed);
        // Look at the result as the AI app will: our entry is right, and nothing else is different.
        let (mut before, mut after) = (parse(text, self.format)?, parse(&changed, self.format)?);
        let right = self.state_of(self.entry_in(&after)) == State::Connected;
        for settings in [&mut before, &mut after] {
            let servers = settings.as_object_mut()?.entry(self.servers_key()).or_insert_with(|| json!({}));
            servers.as_object_mut()?.remove(NAME);
        }
        (right && before == after).then_some(changed)
    }

    fn edit_json(&self, text: &str, servers_key: &str) -> Option<String> {
        let document = CstRootNode::parse(text, &ParseOptions::default()).ok()?;
        let settings = document.object_value_or_create()?;
        let servers = settings.object_value_or_create(servers_key)?;
        match servers.get(NAME) {
            Some(existing) => match existing.object_value() {
                Some(entry) => {
                    for property in entry.properties() {
                        let value = property.value().and_then(|v| v.to_serde_value()).unwrap_or(Value::Null);
                        if self.is_in_the_way(&property.decoded_name()?, &value) {
                            property.remove();
                        }
                    }
                    for (key, value) in &self.entry {
                        match entry.get(key) {
                            Some(property) => property.set_value(to_cst(value)),
                            None => drop(entry.append(key, to_cst(value))),
                        }
                    }
                }
                None => existing.set_value(self.entry_as_cst()),
            },
            None => drop(servers.append(NAME, self.entry_as_cst())),
        }
        Some(document.to_string())
    }

    fn entry_as_cst(&self) -> CstInputValue {
        CstInputValue::Object(self.entry.iter().map(|(key, value)| (key.to_string(), to_cst(value))).collect())
    }

    fn edit_toml(&self, text: &str) -> Option<String> {
        let mut document: DocumentMut = text.parse().ok()?;
        let servers = document.entry(self.servers_key()).or_insert_with(|| {
            // Written as [mcp_servers.ai-handoff], without a line for the outer table.
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        });
        let servers = servers.as_table_like_mut()?;
        let is_new = servers.get(NAME).and_then(Item::as_table_like).is_none();
        if is_new {
            servers.insert(NAME, Item::Table(Table::new()));
        }
        let entry = servers.get_mut(NAME)?.as_table_like_mut()?;
        let in_the_way: Vec<String> = entry
            .iter()
            .filter(|(key, value)| self.is_in_the_way(key, &from_toml(value)))
            .map(|(key, _)| key.to_string())
            .collect();
        for key in in_the_way {
            entry.remove(&key);
        }
        for (key, value) in &self.entry {
            entry.insert(key, Item::Value(to_toml(value)?));
        }
        let changed = document.to_string();
        let closing = document.trailing().as_str().unwrap_or_default();
        Some(if is_new { after_closing_comments(&changed, closing).unwrap_or(changed) } else { changed })
    }
}

/// A new table at the end of the file goes behind the comments that closed it. Ui_Nexus_Agent ends its own
/// part with such a line, and later removes everything above that line which it takes for its own.
fn after_closing_comments(text: &str, closing: &str) -> Option<String> {
    if closing.trim().is_empty() {
        return None;
    }
    let tables = text.strip_suffix(closing)?;
    let ours = tables.rfind("\n[")? + 1;
    let (before, ours) = tables.split_at(ours);
    ours.contains(NAME).then(|| format!("{}\n{}\n\n{}", before.trim_end(), closing.trim_end(), ours))
}

/// How every AI app on this computer stands to this app's server.
pub fn connections(folders: &Folders, server: &Server) -> Vec<Connection> {
    apps(folders, server)
        .iter()
        .map(|app| Connection {
            id: app.id,
            state: app.state(),
            file: app.files.first().map(|file| file.display().to_string()).unwrap_or_default(),
        })
        .collect()
}

/// Write our entry into the settings of one AI app. Changes nothing if it is already there.
pub fn connect(id: &str, folders: &Folders, server: &Server) -> Result<Written, String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());

    let app = apps(folders, server).into_iter().find(|app| app.id == id).ok_or("Không rõ ứng dụng cần kết nối.")?;
    if !app.is_installed() {
        return Err(format!("Không thấy {} trên máy. Hãy cài và mở ứng dụng đó một lần, rồi thử lại.", app.name));
    }
    // Work out every file first, so that a damaged one does not leave the job half done.
    let mut changes = Vec::new();
    for file in &app.files {
        let old = read_text(file).map_err(|e| format!("Không đọc được {}: {}", file.display(), e))?;
        let new = app.with_entry(old.as_deref().unwrap_or_default()).ok_or_else(|| {
            format!("{} có cấu trúc lạ nên app không tự sửa. File được giữ nguyên, hãy dán cấu hình bằng tay.", file.display())
        })?;
        if old.as_deref() != Some(&new) {
            changes.push((file, old.is_some(), new));
        }
    }
    let mut written = Written { name: app.name, files: Vec::new(), backups: Vec::new() };
    let stamp = chrono::Utc::now().format("%Y-%m-%dT%H-%M-%S-%3fZ");
    for (file, exists, new) in changes {
        // A link leads to the file that the user really keeps: replace that one, not the link.
        let target = if exists { fs::canonicalize(file).unwrap_or_else(|_| file.clone()) } else { file.clone() };
        if exists {
            let backup = PathBuf::from(format!("{}.backup.{}", file.display(), stamp));
            fs::copy(&target, &backup).map_err(|e| format!("Chưa sửa gì vì không sao lưu được {}: {}", file.display(), e))?;
            written.backups.push(backup.display().to_string());
        }
        atomic_write(&target, &new)?;
        written.files.push(file.display().to_string());
    }
    Ok(written)
}

/// Claude Desktop keeps its settings in memory while it runs and can write them back over ours. Claude
/// Code has a program of the same name, which does not matter here.
pub fn claude_desktop_is_running() -> bool {
    let list = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); \
                (Get-Process claude -ErrorAction SilentlyContinue).Path";
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", list]);
    cfg!(windows)
        && output_within(&mut cmd, Duration::from_secs(15)).is_some_and(|output| {
            let paths = String::from_utf8_lossy(&output.stdout).to_lowercase();
            paths.contains("\\windowsapps\\claude_") || paths.contains("\\anthropicclaude\\")
        })
}

/// Windows does not tell upper from lower case in paths, and Node may be named with its full path.
fn same(key: &str, found: &Value, wanted: &Value) -> bool {
    match key {
        "command" => found.as_str().is_some_and(|command| {
            let program = command.rsplit(['/', '\\']).next().unwrap_or_default().to_lowercase();
            program == "node" || program == "node.exe"
        }),
        "args" => found.to_string().to_lowercase() == wanted.to_string().to_lowercase(),
        _ => found == wanted,
    }
}

/// Settings as plain data. An empty file has none.
fn parse(text: &str, format: Format) -> Option<Value> {
    if text.trim().is_empty() {
        return Some(json!({}));
    }
    let settings = match format {
        Format::Json(_) => CstRootNode::parse(text, &ParseOptions::default()).ok()?.to_serde_value()?,
        Format::Toml => from_toml(text.parse::<DocumentMut>().ok()?.as_item()),
    };
    settings.is_object().then_some(settings)
}

/// Line ends as in the file before, and one at its end.
fn like(before: &str, mut after: String) -> String {
    if !after.ends_with('\n') {
        after.push('\n');
    }
    let windows = before.contains("\r\n") && !before.replace("\r\n", "").contains('\n');
    if windows { after.replace("\r\n", "\n").replace('\n', "\r\n") } else { after }
}

fn to_cst(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(value) => CstInputValue::Bool(*value),
        Value::Number(value) => CstInputValue::Number(value.to_string()),
        Value::String(value) => CstInputValue::String(value.clone()),
        Value::Array(items) => CstInputValue::Array(items.iter().map(to_cst).collect()),
        Value::Object(items) => {
            CstInputValue::Object(items.iter().map(|(key, value)| (key.clone(), to_cst(value))).collect())
        }
    }
}

fn to_toml(value: &Value) -> Option<toml_edit::Value> {
    Some(match value {
        Value::String(value) => value.as_str().into(),
        Value::Object(items) => {
            let mut table = toml_edit::InlineTable::new();
            for (key, value) in items {
                table.insert(key, to_toml(value)?);
            }
            table.into()
        }
        _ => return None,
    })
}

fn from_toml(item: &Item) -> Value {
    if let Some(table) = item.as_table_like() {
        return Value::Object(table.iter().map(|(key, value)| (key.to_string(), from_toml(value))).collect::<Map<_, _>>());
    }
    if let Some(tables) = item.as_array_of_tables() {
        return tables.iter().map(|table| from_toml(&Item::Table(table.clone()))).collect();
    }
    match item.as_value() {
        Some(toml_edit::Value::String(value)) => json!(value.value()),
        Some(toml_edit::Value::Boolean(value)) => json!(value.value()),
        Some(toml_edit::Value::Array(values)) => values.iter().map(|v| from_toml(&Item::Value(v.clone()))).collect(),
        // Numbers and dates only have to be recognised as unchanged.
        Some(other) => json!(other.to_string().trim()),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::TempDir;

    const KEY: &str = "KEY-1";
    const ENTRY: &str = r#""serverUrl": "http://127.0.0.1:8123/mcp",
      "headers": {
        "Authorization": "Bearer KEY-1"
      }"#;

    fn server(key: &str) -> Server {
        Server {
            url: "http://127.0.0.1:8123/mcp".to_string(),
            key: key.to_string(),
            script: r"C:\ai-handoff-mcp\src\server.mjs".to_string(),
            env_file: r"C:\ai-handoff-mcp\.env".to_string(),
        }
    }

    fn folders(dir: &TempDir) -> Folders {
        Folders { home: dir.join("home"), roaming: dir.join("roaming"), local: dir.join("local"), codex: None }
    }

    /// The settings of an app after connecting it, or nothing if it refuses to change them.
    fn connected(id: &str, text: &str) -> Option<String> {
        let nowhere = folders(&TempDir(PathBuf::from("/nowhere")));
        apps(&nowhere, &server(KEY)).into_iter().find(|app| app.id == id).unwrap().with_entry(text)
    }

    #[test]
    fn a_new_file_holds_only_our_entry() {
        let expected = format!("{{\n  \"mcpServers\": {{\n    \"ai-handoff\": {{\n      {}\n    }}\n  }}\n}}\n", ENTRY);
        for empty in ["", "  \n", "{}"] {
            assert_eq!(connected("antigravity", empty).unwrap(), expected, "{empty:?}");
        }
        let toml = "[mcp_servers.ai-handoff]\nurl = \"http://127.0.0.1:8123/mcp\"\nhttp_headers = { Authorization = \"Bearer KEY-1\" }\n";
        assert_eq!(connected("codex", "").unwrap(), toml);
    }

    #[test]
    fn everything_else_in_a_json_file_stays_as_it_was() {
        let before = "{\r\n\t// my servers\r\n\t\"mcpServers\": {\r\n\t\t\"other\": { \"command\": \"x\", \"args\": [\"a\",   \"b\"] }, // keep\r\n\t},\r\n\t\"theme\": \"tối\"\r\n}\r\n";
        let after = connected("antigravity", before).unwrap();
        for part in ["// my servers", "\"other\": { \"command\": \"x\", \"args\": [\"a\",   \"b\"] }", "// keep", "\"theme\": \"tối\""] {
            assert!(after.contains(part), "{part} in {after}");
        }
        assert!(after.contains("\r\n\t\t\"ai-handoff\": {\r\n") && !after.replace("\r\n", "").contains('\n'), "{after:?}");
        assert_eq!(connected("antigravity", &after).unwrap(), after, "a second time changes nothing");
    }

    #[test]
    fn an_old_entry_is_corrected_and_keeps_the_users_choices() {
        let before = r#"{"mcpServers":{"ai-handoff":{"command":"node","args":["x"],"env":{"A":"1"},"httpUrl":"http://old","headers":{"Authorization":"Bearer OLD"},"disabled":true,"disabledTools":["delete"]}}}"#;
        let after: Value = serde_json::from_str(&connected("antigravity", before).unwrap()).unwrap();
        let entry = json!({
            "serverUrl": "http://127.0.0.1:8123/mcp",
            "headers": { "Authorization": "Bearer KEY-1" },
            "disabledTools": ["delete"],
        });
        assert_eq!(after["mcpServers"]["ai-handoff"], entry);

        // Claude Desktop starts the server itself, so an environment for it is no mistake.
        let claude = r#"{"mcpServers":{"ai-handoff":{"command":"C:\\node\\node.exe","args":["c:\\AI-handoff-mcp\\src\\server.mjs","--stdio","--env-file","C:\\ai-handoff-mcp\\.env"],"env":{"A":"1"}}}}"#;
        assert_eq!(connected("claude", claude).unwrap().trim(), claude, "already right, however it is written");
    }

    #[test]
    fn toml_settings_keep_their_comments_and_tables() {
        let before = "# mine\nmodel = \"gpt\" # best\n\n[mcp_servers.other]\ncommand = \"x\"\n\n[mcp_servers.ai-handoff]\ncommand = \"node\"\nargs = [\"old\"]\nstartup_timeout_sec = 20\n\n[mcp_servers.ai-handoff.env]\nA = \"1\"\n\n[[projects]]\npath = 'C:\\a'\nsince = 2026-01-02\n";
        let after = connected("codex", before).unwrap();
        for part in ["# mine\nmodel = \"gpt\" # best\n", "[mcp_servers.other]\ncommand = \"x\"\n", "startup_timeout_sec = 20\n", "[[projects]]\npath = 'C:\\a'\nsince = 2026-01-02\n"] {
            assert!(after.contains(part), "{part} in {after}");
        }
        for gone in ["args", "env", "command = \"node\""] {
            assert!(!after.contains(gone), "{gone} in {after}");
        }
        assert_eq!(connected("codex", &after).unwrap(), after, "a second time changes nothing");

        let inline = connected("codex", "mcp_servers = { other = { command = \"x\" } }\n").unwrap();
        assert!(inline.contains("other = { command = \"x\" }") && inline.contains("ai-handoff = {"), "{inline}");
        // The end mark of another program's part of the file stays the end of that part.
        let nexus = "model = \"x\"\n\n# BEGIN UI_NEXUS_AGENT\n[mcp_servers.ui_nexus_agent]\ncommand = 'node'\n# END UI_NEXUS_AGENT\n";
        let both = connected("codex", nexus).unwrap();
        assert!(both.starts_with(nexus) && both[nexus.len()..].starts_with("\n[mcp_servers.ai-handoff]\n"), "{both}");
        let followed = connected("codex", "[mcp_servers.other]\ncommand = \"x\"\n\n[tui]\nnotifications = true\n# the end\n").unwrap();
        assert!(followed.ends_with("[tui]\nnotifications = true\n# the end\n"), "{followed}");

        let quoted = connected("codex", "[mcp_servers.\"ai-handoff\"]\nurl = \"http://old\"\nenabled = false\n").unwrap();
        assert_eq!(quoted.matches("ai-handoff").count(), 1, "{quoted}");
        assert!(!quoted.contains("enabled"));
    }

    #[test]
    fn settings_that_are_not_understood_are_left_alone() {
        for text in ["{ \"mcpServers\": [", "[1, 2]", "{\"mcpServers\": []}", "{\"mcpServers\": {}, \"mcpServers\": {}}", "\"text\""] {
            assert_eq!(connected("antigravity", text), None, "{text}");
        }
        for text in ["mcp_servers = 3\n", "a = \n", "[x]\n[x]\n"] {
            assert_eq!(connected("codex", text), None, "{text}");
        }
    }

    #[test]
    fn connecting_writes_the_file_and_keeps_the_old_one() {
        let dir = TempDir::new("connect");
        let folders = folders(&dir);
        let state = |id: &str, key: &str| {
            connections(&folders, &server(key)).into_iter().find(|c| c.id == id).unwrap().state
        };
        assert_eq!(state("cursor", KEY), State::Absent);
        assert!(connect("cursor", &folders, &server(KEY)).unwrap_err().contains("Không thấy Cursor"));
        assert!(!folders.home.exists(), "nothing is made for an app that is not here");

        fs::create_dir_all(folders.home.join(".cursor")).unwrap();
        assert_eq!(state("cursor", KEY), State::Missing);
        let first = connect("cursor", &folders, &server(KEY)).unwrap();
        assert_eq!((first.files.len(), first.backups.len()), (1, 0));
        assert_eq!(state("cursor", KEY), State::Connected);
        assert!(connect("cursor", &folders, &server(KEY)).unwrap().files.is_empty(), "nothing to do");

        let old = fs::read_to_string(&first.files[0]).unwrap();
        assert_eq!(state("cursor", "KEY-2"), State::Outdated);
        let second = connect("cursor", &folders, &server("KEY-2")).unwrap();
        assert_eq!(fs::read_to_string(&second.backups[0]).unwrap(), old);
        assert_eq!(state("cursor", "KEY-2"), State::Connected);

        fs::write(&first.files[0], "{ broken").unwrap();
        assert_eq!(state("cursor", KEY), State::Unreadable);
        assert!(connect("cursor", &folders, &server(KEY)).unwrap_err().contains("giữ nguyên"));
        assert_eq!(fs::read_to_string(&first.files[0]).unwrap(), "{ broken");
        assert!(connect("nonsense", &folders, &server(KEY)).is_err());
    }

    #[test]
    fn claude_desktop_from_a_package_has_its_own_folder() {
        let dir = TempDir::new("connect_claude");
        let folders = folders(&dir);
        let packaged = folders.local.join("Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude");
        let classic = folders.roaming.join("Claude");
        for folder in [&packaged, &classic] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(classic.join("claude_desktop_config.json"), "{\"a\": 1}").unwrap();
        // Making the packaged file would hide the one that Claude reads now.
        assert_eq!(connect("claude", &folders, &server(KEY)).unwrap().files.len(), 1);
        assert!(!packaged.join("claude_desktop_config.json").exists());
        let state = || connections(&folders, &server(KEY)).into_iter().find(|c| c.id == "claude").unwrap().state;
        assert_eq!(state(), State::Connected);

        fs::write(packaged.join("claude_desktop_config.json"), "{}").unwrap();
        assert_eq!(state(), State::Missing, "one of the two is not connected");
        assert_eq!(connect("claude", &folders, &server(KEY)).unwrap().files.len(), 1);
        assert_eq!(state(), State::Connected);
    }
}
