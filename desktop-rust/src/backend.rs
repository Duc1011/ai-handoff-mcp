//! The core of the desktop app: settings, shared history, the MCP server process, and the local
//! API behind the window (`api.rs`, `handoff.rs`, `chats.rs`).

mod api;
mod chats;
mod handoff;

use crate::autostart;
use crate::context::{self, ProjectContextSnapshot};
use crate::env_config::{
    detect_sensitive_paths, ensure_env_initialized, generate_key, read_config, resolve_data_dir,
    upgrade_env_file, write_env_config, DetectedSensitive, EnvConfig, PublicConfig, UpgradeNotice,
};
use crate::hub::{read_recent_audit, Checkpoint, HubSnapshot, HubStore, DAMAGED_MESSAGE};
use crate::messages::localize;
use crate::notify::TaskNotifyWatcher;
use crate::pipeline::{CliPayload, PipelineManager};
use crate::process::{for_each_line, hide_window, kill_and_reap, kill_process_tree};
use crate::process_guard::{self, PortHolder};
use crate::project::same_project;
use crate::router::{self, AiChannelStatus};
use crate::storage::atomic_write;
use chrono::Local;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

pub use api::start_http_server;

const MAX_LOG_LINES: usize = 200;
const SERVER_START_TIMEOUT: Duration = Duration::from_secs(15);

/// HTTP status and message.
type ApiError = (u16, String);
type ApiResult = Result<Value, ApiError>;

fn internal(message: String) -> ApiError {
    (500, message)
}

pub enum AppEvent {
    ShowWindow,
    FocusWindow,
    ToggleServer,
    Quit,
    ServerStateChanged,
    LanguageChanged(String),
    OpenUrl(String),
    PickFolder { title: &'static str, reply_tx: Sender<Option<PathBuf>> },
    PickImages { title: &'static str, filter_name: &'static str, start_dir: Option<String>, reply_tx: Sender<Vec<PathBuf>> },
}

struct LogBuffer {
    lines: VecDeque<String>,
    max_lines: usize,
}

impl LogBuffer {
    fn push(&mut self, line: &str) {
        let cleaned = line.trim_end();
        if cleaned.is_empty() {
            return;
        }
        self.lines.push_back(format!("[{}] {}", Local::now().format("%H:%M:%S"), cleaned));
        while self.lines.len() > self.max_lines {
            self.lines.pop_front();
        }
    }
}

struct ServerProcess {
    gen: u64,
    port: u16,
    child: Child,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingOpenTask {
    pub event_id: u64,
    pub id: u64,
    pub project_dir: String,
}

struct InnerState {
    next_gen: u64,
    next_notify_event_id: u64,
    /// Start in progress. It ends early when this no longer holds its number.
    starting: Option<u64>,
    server: Option<ServerProcess>,
    /// First error line the server printed since it was started.
    start_problem: Option<String>,
    last_error: String,
    server_logs: LogBuffer,
    project_context: Option<ProjectContextSnapshot>,
    channels_scanned: bool,
    upgrade_notice: Option<UpgradeNotice>,
    pending_open_task: Option<PendingOpenTask>,
    window_open: bool,
    quitting: bool,
}

impl InnerState {
    /// Only looks. A server that ended by itself is taken note of and reported by `watch_server`.
    fn server_port(&mut self) -> Option<u16> {
        let server = self.server.as_mut()?;
        matches!(server.child.try_wait(), Ok(None)).then_some(server.port)
    }
}

pub struct Backend {
    root_dir: PathBuf,
    env_file: PathBuf,
    pub data_dir: PathBuf,
    server_file: PathBuf,
    app_token: String,
    pub focus_token: String,
    /// For automated tests: no window, dialogs, clipboard, AI apps or Windows start-up entry.
    headless: bool,
    hub: Arc<HubStore>,
    notify_watcher: TaskNotifyWatcher,
    pipeline: PipelineManager,
    /// Settings are changed by reading, editing and replacing .env: one change at a time.
    env_gate: Mutex<()>,
    inner: Mutex<InnerState>,
    notify: Box<dyn Fn(AppEvent) + Send + Sync>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunningState {
    /// The server answers. Separate from "a project folder is selected".
    server: bool,
    starting: bool,
    port: Option<u16>,
}

#[derive(Serialize)]
struct LogsPayload {
    server: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatePayload {
    active_project: Option<String>,
    project_required: bool,
    window_open: bool,
    /// The folder in the settings when it cannot be found any more.
    missing_project: Option<String>,
    running: RunningState,
    last_error: String,
    config: PublicConfig,
    channels: Vec<AiChannelStatus>,
    channels_scanned: bool,
    fallback_order: Vec<String>,
    autostart_enabled: bool,
    /// Command of another copy of this app that Windows starts at sign-in.
    autostart_elsewhere: Option<String>,
    autostart_server: bool,
    notifications_enabled: bool,
    language: String,
    pending_open_task: Option<PendingOpenTask>,
    project_context: Option<ProjectContextSnapshot>,
    latest_checkpoint: Option<Checkpoint>,
    hub: HubSnapshot,
    hub_error: Option<String>,
    hub_damaged: bool,
    upgrade_notice: Option<UpgradeNotice>,
    audit: Vec<Value>,
    cli: CliPayload,
    logs: LogsPayload,
    detected_sensitive: Vec<DetectedSensitive>,
    env_file: String,
    /// For AI apps that start the server themselves (`stdio`).
    server_file: String,
    data_dir: String,
}

pub fn find_project_root() -> PathBuf {
    let has_server = |dir: &Path| dir.join("src").join("server.mjs").exists();
    let exe = std::env::current_exe().unwrap_or_default();
    let beside_exe = exe.ancestors().skip(1).take(4).find(|dir| has_server(dir)).map(Path::to_path_buf);
    beside_exe.or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| PathBuf::from("."))
}

fn is_port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// Process id of the server we started, if that is what answers on this port.
fn answering_server(port: u16, instance_id: &str) -> Option<u32> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_millis(1500)).build();
    let body = agent.get(&format!("http://127.0.0.1:{}/health", port)).call().ok()?.into_string().ok()?;
    let health: Value = serde_json::from_str(&body).ok()?;
    if health["instanceId"] != instance_id {
        return None;
    }
    health["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok())
}

fn valid_active_project(cfg: &EnvConfig) -> Option<String> {
    cfg.active_project.clone().filter(|dir| !dir.trim().is_empty() && Path::new(dir).is_dir())
}

impl Backend {
    pub fn new(
        root_dir: PathBuf,
        headless: bool,
        notify: Box<dyn Fn(AppEvent) + Send + Sync>,
    ) -> Result<Arc<Self>, String> {
        let env_file = root_dir.join(".env");
        ensure_env_initialized(&env_file)?;
        let upgraded = upgrade_env_file(&env_file)?;
        let cfg = read_config(&env_file)?;
        if !cfg.has_private_key() {
            write_env_config(&env_file, &cfg, true)?;
        }
        let data_dir = resolve_data_dir(&root_dir, &cfg.data_dir_env);
        fs::create_dir_all(&data_dir)
            .map_err(|e| format!("Không thể tạo thư mục dữ liệu {}: {}", data_dir.display(), e))?;

        // The notice stays until the user has dismissed it, also after a restart.
        let notice_file = data_dir.join("upgrade-notice.json");
        if let Some(mut notice) = upgraded {
            notice.starts_with_windows = autostart::registered_command().is_some();
            let old_history = root_dir.join("data").join("hub.json");
            if !old_history.starts_with(&data_dir) && old_history.exists() {
                notice.separate_history = Some(old_history.to_string_lossy().to_string());
            }
            if notice.has_news() {
                atomic_write(&notice_file, &serde_json::to_string_pretty(&notice).unwrap_or_default())?;
            }
        }
        let upgrade_notice = fs::read_to_string(&notice_file).ok().and_then(|raw| serde_json::from_str(&raw).ok());

        let hub = Arc::new(HubStore::new(&data_dir));
        let notify_watcher = TaskNotifyWatcher::new(cfg.notifications_enabled, headless);
        notify_watcher.set_language(&cfg.language);
        let backend = Arc::new(Self {
            server_file: root_dir.join("src").join("server.mjs"),
            root_dir,
            env_file,
            app_token: generate_key(),
            focus_token: generate_key(),
            headless,
            pipeline: PipelineManager::new(data_dir.clone(), Arc::clone(&hub)),
            notify_watcher,
            hub,
            data_dir,
            env_gate: Mutex::new(()),
            inner: Mutex::new(InnerState {
                next_gen: 1,
                next_notify_event_id: 0,
                starting: None,
                server: None,
                start_problem: None,
                last_error: String::new(),
                server_logs: LogBuffer { lines: VecDeque::new(), max_lines: MAX_LOG_LINES },
                project_context: None,
                channels_scanned: false,
                upgrade_notice,
                pending_open_task: None,
                window_open: false,
                quitting: false,
            }),
            notify,
        });
        match backend.hub.end_interrupted_runs() {
            Ok(0) => {}
            Ok(count) => backend.log(&format!("Đã đóng {} task có CLI bị ngắt khi app tắt lần trước.", count)),
            Err(err) => backend.log(&format!("Lỗi: {}", err)),
        }
        // Seed after interrupted runs are closed so startup never notifies for pre-existing or recovered tasks.
        backend.notify_watcher.seed_from_hub(&backend.hub);
        Ok(backend)
    }

    pub fn current_language(&self) -> String {
        self.config().map(|c| c.language).unwrap_or_else(|_| "vi".to_string())
    }

    pub fn start_notify_watcher(self: &Arc<Self>, _manager_port: u16) {
        let on_activate = {
            let me = Arc::clone(self);
            Arc::new(move |task_id: u64, project_dir: String| {
                let mut st = me.lock();
                st.next_notify_event_id += 1;
                let event_id = st.next_notify_event_id;
                st.pending_open_task = Some(PendingOpenTask {
                    event_id,
                    id: task_id,
                    project_dir,
                });
                drop(st);
                (me.notify)(AppEvent::FocusWindow);
                me.emit_state_changed();
            })
        };
        let on_error = {
            let me = Arc::clone(self);
            Arc::new(move |message: String| {
                me.log(&format!("Thông báo Windows: {}", message));
            })
        };
        let _ = self.notify_watcher.start_watcher_thread(
            self.hub.hub_json_path().to_path_buf(),
            Arc::clone(&self.hub),
            on_activate,
            on_error,
        );
    }

    fn lock(&self) -> MutexGuard<'_, InnerState> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn log(&self, message: &str) {
        self.lock().server_logs.push(message);
    }

    pub fn window_opened(&self) {
        self.lock().window_open = true;
    }

    fn emit_state_changed(&self) {
        (self.notify)(AppEvent::ServerStateChanged);
    }

    // -- Settings -----------------------------------------------------------

    fn config(&self) -> Result<EnvConfig, ApiError> {
        read_config(&self.env_file).map_err(internal)
    }

    /// Change the settings. Returns the path of the backup when one was asked for.
    fn change_config(
        &self,
        backup: bool,
        apply: impl FnOnce(&mut EnvConfig) -> Result<(), ApiError>,
    ) -> Result<Option<String>, ApiError> {
        self.change_config_then(backup, apply, |_| {})
    }

    /// Change the settings and run `after` while still holding `env_gate`, keeping runtime state in
    /// the same order as `.env`.
    fn change_config_then(
        &self,
        backup: bool,
        apply: impl FnOnce(&mut EnvConfig) -> Result<(), ApiError>,
        after: impl FnOnce(&EnvConfig),
    ) -> Result<Option<String>, ApiError> {
        let _gate = self.env_gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut cfg = self.config()?;
        apply(&mut cfg)?;
        let backup_path = write_env_config(&self.env_file, &cfg, backup).map_err(internal)?;
        after(&cfg);
        Ok(backup_path)
    }

    /// Settings together with the open project, or a message asking for one.
    fn open_project(&self) -> Result<(EnvConfig, String), ApiError> {
        let cfg = self.config()?;
        match (valid_active_project(&cfg), &cfg.active_project) {
            (Some(dir), _) => Ok((cfg, dir)),
            (None, Some(dir)) => Err((400, format!("Không tìm thấy thư mục dự án {}. Hãy chọn lại dự án.", dir))),
            (None, None) => Err((400, "Hãy chọn thư mục dự án trước.".to_string())),
        }
    }

    pub fn should_start_server_at_launch(&self) -> bool {
        self.config().is_ok_and(|cfg| cfg.autostart_server && valid_active_project(&cfg).is_some())
    }

    // -- MCP server ---------------------------------------------------------

    fn running(&self) -> RunningState {
        let mut st = self.lock();
        let port = st.server_port();
        RunningState { server: port.is_some() && st.starting.is_none(), starting: st.starting.is_some(), port }
    }

    /// Start or stop the server from the tray menu. A problem is shown in the window.
    pub fn toggle_server(self: &Arc<Self>) {
        let me = Arc::clone(self);
        thread::spawn(move || {
            if me.is_server_active() {
                me.stop_server();
            } else if me.start_server().is_err() {
                (me.notify)(AppEvent::ShowWindow);
            }
        });
    }

    /// Running or about to run.
    pub fn is_server_active(&self) -> bool {
        let running = self.running();
        running.server || running.starting
    }

    pub fn start_server(self: &Arc<Self>) -> ApiResult {
        let (cfg, _) = self.open_project()?;
        let gen = {
            let mut st = self.lock();
            if st.quitting {
                return Err((409, "App đang thoát.".to_string()));
            }
            if st.starting.is_some() {
                return Ok(json!({ "ok": true, "starting": true }));
            }
            if let Some(port) = st.server_port() {
                return Ok(json!({ "ok": true, "alreadyRunning": true, "port": port }));
            }
            let gen = st.next_gen;
            st.next_gen += 1;
            st.starting = Some(gen);
            st.start_problem = None;
            st.last_error.clear();
            gen
        };
        self.emit_state_changed();

        let result = self.launch_server(cfg.port, gen);
        {
            let mut st = self.lock();
            if st.starting == Some(gen) {
                st.starting = None;
                if let Err(Some((_, message))) = &result {
                    st.last_error = message.clone();
                    st.server_logs.push(&format!("Lỗi: {}", message));
                }
            }
        }
        self.emit_state_changed();
        match result {
            Ok(()) => Ok(json!({ "ok": true, "port": cfg.port })),
            Err(Some(error)) => Err(error),
            Err(None) => Err((409, "Local MCP đã được dừng trong lúc khởi động.".to_string())),
        }
    }

    /// `Err(None)`: stopped by the user before it was ready.
    fn launch_server(self: &Arc<Self>, port: u16, gen: u64) -> Result<(), Option<ApiError>> {
        if !self.server_file.exists() {
            return Err(Some(internal(format!("Không tìm thấy file server: {}", self.server_file.display()))));
        }
        self.free_port(port).map_err(Some)?;
        self.log(&format!("Đang khởi động Local MCP Server tại http://127.0.0.1:{} ...", port));

        let instance_id = generate_key();
        let mut cmd = Command::new("node");
        cmd.arg(&self.server_file)
            .args(["--transport", "http", "--env-file"])
            .arg(&self.env_file)
            .current_dir(&self.root_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Settings come from .env only, not from variables that happen to be set in Windows.
        for (key, _) in std::env::vars_os() {
            if key == "PORT" || key.to_string_lossy().starts_with("MCP_") {
                cmd.env_remove(&key);
            }
        }
        cmd.env("MCP_DATA_DIR", &self.data_dir).env("AHM_INSTANCE_ID", &instance_id);
        hide_window(&mut cmd);

        let mut pipes: Vec<Box<dyn Read + Send>> = Vec::new();
        {
            // Under the lock: stopping or quitting right now cannot miss the new process.
            let mut st = self.lock();
            if st.starting != Some(gen) {
                return Err(None);
            }
            let mut child = cmd.spawn().map_err(|e| {
                Some(internal(format!("Không chạy được Node.js. Hãy kiểm tra Node.js đã được cài đặt. ({})", e)))
            })?;
            pipes.extend(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
            pipes.extend(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
            st.server = Some(ServerProcess { gen, port, child });
        }
        for pipe in pipes {
            let me = Arc::clone(self);
            thread::spawn(move || {
                for_each_line(pipe, |line| {
                    let mut st = me.lock();
                    st.server_logs.push(line);
                    if st.start_problem.is_none() && (line.contains("Cannot start:") || line.contains("Error")) {
                        let text = line.rsplit_once("Cannot start:").map_or(line, |(_, reason)| reason);
                        st.start_problem = Some(text.trim().to_string());
                    }
                });
            });
        }

        let pid = self.wait_until_ready(gen, port, &instance_id)?;
        process_guard::remember_server(&self.data_dir, &instance_id, pid, port, &self.server_file);
        self.log(&format!("Local MCP Server đã sẵn sàng tại http://127.0.0.1:{}/mcp", port));
        self.watch_server(gen);
        Ok(())
    }

    /// Make sure the port is free. A server this installation left behind is stopped; anything else
    /// is reported and left alone.
    fn free_port(&self, port: u16) -> Result<(), ApiError> {
        if is_port_free(port) {
            return Ok(());
        }
        let busy = |who: String| {
            (409, format!("Cổng {} đang bận: {}. Hãy tắt chương trình đó hoặc đổi cổng trong Cài đặt, rồi bấm Thử lại.", port, who))
        };
        match process_guard::who_holds_port(&self.data_dir, port, &self.server_file, answering_server) {
            PortHolder::Other(who) => return Err(busy(who)),
            PortHolder::Leftover(pid) => {
                kill_process_tree(pid);
                let deadline = Instant::now() + Duration::from_secs(4);
                while !is_port_free(port) {
                    if Instant::now() >= deadline {
                        return Err(busy(format!("server cũ (PID {}) chưa tắt được", pid)));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                self.log(&format!("Đã tắt server cũ của chính bản cài này (PID {}) trên cổng {}.", pid, port));
            }
        }
        Ok(())
    }

    fn wait_until_ready(&self, gen: u64, port: u16, instance_id: &str) -> Result<u32, Option<ApiError>> {
        let deadline = Instant::now() + SERVER_START_TIMEOUT;
        loop {
            {
                let mut st = self.lock();
                let Some(server) = st.server.as_mut().filter(|s| s.gen == gen) else {
                    return Err(None);
                };
                if let Ok(Some(_)) = server.child.try_wait() {
                    st.server = None;
                    drop(st);
                    // Give the log threads a moment to deliver the reason.
                    thread::sleep(Duration::from_millis(150));
                    let reason = self.lock().start_problem.clone();
                    let reason = reason.unwrap_or_else(|| "xem Server Log để biết chi tiết".to_string());
                    return Err(Some(internal(format!("Local MCP Server không khởi động được: {}", reason))));
                }
            }
            if let Some(pid) = answering_server(port, instance_id) {
                return Ok(pid);
            }
            if Instant::now() >= deadline {
                let server = self.lock().server.take_if(|s| s.gen == gen);
                if let Some(mut server) = server {
                    kill_and_reap(&mut server.child);
                }
                return Err(Some(internal(format!(
                    "Server không phản hồi tại http://127.0.0.1:{}/health sau {} giây.",
                    port,
                    SERVER_START_TIMEOUT.as_secs()
                ))));
            }
            thread::sleep(Duration::from_millis(150));
        }
    }

    /// Report a server that ends by itself.
    fn watch_server(self: &Arc<Self>, gen: u64) {
        let me = Arc::clone(self);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(500));
            let mut st = me.lock();
            let Some(server) = st.server.as_mut().filter(|s| s.gen == gen) else {
                return;
            };
            if let Ok(Some(status)) = server.child.try_wait() {
                let code = status.code().map_or("?".to_string(), |c| c.to_string());
                let message = format!("Local MCP Server đã dừng đột ngột (mã {}).", code);
                st.server = None;
                st.server_logs.push(&message);
                st.last_error = message;
                drop(st);
                process_guard::forget_server(&me.data_dir);
                me.emit_state_changed();
                return;
            }
        });
    }

    pub fn stop_server(&self) {
        let server = {
            let mut st = self.lock();
            st.starting = None;
            if st.server_port().is_some() {
                st.server_logs.push("Đang dừng Local MCP Server...");
            }
            st.server.take()
        };
        if let Some(mut server) = server {
            kill_and_reap(&mut server.child);
            process_guard::forget_server(&self.data_dir);
        }
        self.emit_state_changed();
    }

    /// Stop everything this app started and record it, before the process ends.
    pub fn shutdown(&self) {
        if std::mem::replace(&mut self.lock().quitting, true) {
            return;
        }
        self.notify_watcher.stop();
        self.pipeline.stop_and_wait(Duration::from_secs(8));
        self.stop_server();
    }

    // -- This computer ------------------------------------------------------

    /// Look for the AI apps and CLIs. Starts several programs, so it runs once in the background at
    /// launch and when asked, never for a state request.
    pub fn scan_channels(&self) -> Vec<AiChannelStatus> {
        if !self.headless {
            router::scan_start_apps();
        }
        let tools = self.pipeline.refresh_tools();
        self.lock().channels_scanned = true;
        router::channels(&tools)
    }

    fn scan_channels_once(&self) {
        if !self.lock().channels_scanned {
            self.scan_channels();
        }
    }

    fn exe_path(&self) -> PathBuf {
        let packaged = self.root_dir.join("AI-Handoff-MCP.exe");
        if packaged.exists() {
            packaged
        } else {
            std::env::current_exe().unwrap_or(packaged)
        }
    }

    /// Whether Windows starts this copy at sign-in, and the command of another copy if it does that.
    fn autostart_state(&self) -> (bool, Option<String>) {
        match autostart::registered_command() {
            None => (false, None),
            Some(command) => {
                let ours = autostart::format_autostart_command(&self.exe_path());
                let is_ours = command.eq_ignore_ascii_case(&ours);
                (is_ours, (!is_ours).then_some(command))
            }
        }
    }

    fn create_desktop_shortcut(&self) -> Result<String, String> {
        let target_exe = self.exe_path();

        let script = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
            $ws = New-Object -ComObject WScript.Shell; \
            $desktop = [Environment]::GetFolderPath('Desktop'); \
            $lnkPath = Join-Path $desktop 'AI Handoff MCP.lnk'; \
            $sc = $ws.CreateShortcut($lnkPath); \
            $sc.TargetPath = $env:AHM_EXE_PATH; \
            $sc.WorkingDirectory = $env:AHM_ROOT_DIR; \
            $sc.IconLocation = \"$env:AHM_EXE_PATH,0\"; \
            $sc.Description = 'AI Handoff MCP — Native Rust Desktop App'; \
            $sc.Save(); \
            Write-Output $lnkPath";

        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .env("AHM_EXE_PATH", &target_exe)
        .env("AHM_ROOT_DIR", &self.root_dir)
        .stdin(Stdio::null());
        hide_window(&mut cmd);

        let output = cmd
            .output()
            .map_err(|e| format!("Không thể chạy PowerShell: {}", e))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if err.is_empty() {
                "Không thể tạo lối tắt Desktop.".to_string()
            } else {
                err
            });
        }
        let path_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if path_str.is_empty() {
            Ok(crate::env_config::home_dir()
                .join("Desktop")
                .join("AI Handoff MCP.lnk")
                .to_string_lossy()
                .to_string())
        } else {
            Ok(path_str)
        }
    }

    // -- State for the window -----------------------------------------------

    fn context_of(&self, project: &str) -> ProjectContextSnapshot {
        let cached = self.lock().project_context.clone();
        cached.filter(|c| same_project(&c.project_dir, project)).unwrap_or_else(|| self.scan_context(project))
    }

    fn scan_context(&self, project: &str) -> ProjectContextSnapshot {
        let snapshot = context::scan_project_context(Path::new(project));
        self.lock().project_context = Some(snapshot.clone());
        snapshot
    }

    fn state(&self) -> Result<StatePayload, ApiError> {
        let cfg = self.config()?;
        let active_project = valid_active_project(&cfg);
        let project_context = active_project.as_deref().map(|dir| self.context_of(dir));
        let (hub, hub_error) = match self.hub.snapshot(active_project.as_deref().unwrap_or("")) {
            Ok(snapshot) => (snapshot, None),
            Err(err) => (HubSnapshot::default(), Some(err)),
        };
        let mut cli = self.pipeline.snapshot();
        let (autostart_enabled, autostart_elsewhere) = self.autostart_state();
        let audit = read_recent_audit(&self.data_dir, 100);
        let detected_sensitive = detect_sensitive_paths(&self.env_file);
        let running = self.running();
        let language = cfg.language.clone();
        let say = |message: String| localize(&language, &message);
        cli.pipeline.error = cli.pipeline.error.take().map(say);
        let mut channels = router::channels(&cli.tools);
        for channel in &mut channels {
            for way in [&mut channel.app, &mut channel.cli] {
                way.label = say(std::mem::take(&mut way.label));
            }
        }
        let st = self.lock();

        Ok(StatePayload {
            project_required: active_project.is_none(),
            window_open: st.window_open,
            missing_project: cfg.active_project.clone().filter(|_| active_project.is_none()),
            active_project,
            running,
            last_error: say(st.last_error.clone()),
            config: cfg.to_public(),
            channels,
            channels_scanned: st.channels_scanned,
            fallback_order: cfg.fallback_order,
            autostart_enabled,
            autostart_elsewhere,
            autostart_server: cfg.autostart_server,
            notifications_enabled: cfg.notifications_enabled,
            language: cfg.language,
            pending_open_task: st.pending_open_task.clone(),
            project_context,
            latest_checkpoint: hub.latest_checkpoint.clone(),
            hub,
            hub_damaged: hub_error.as_deref() == Some(DAMAGED_MESSAGE),
            hub_error: hub_error.map(say),
            upgrade_notice: st.upgrade_notice.clone(),
            audit,
            cli,
            logs: LogsPayload { server: st.server_logs.lines.iter().cloned().collect() },
            detected_sensitive,
            env_file: self.env_file.to_string_lossy().to_string(),
            server_file: self.server_file.to_string_lossy().to_string(),
            data_dir: self.data_dir.to_string_lossy().to_string(),
        })
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.notify_watcher.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_active_project_requires_existing_dir() {
        let mut cfg = EnvConfig::default();
        assert!(valid_active_project(&cfg).is_none());

        cfg.active_project = Some(r"C:\definitely_nonexistent_dir_v4_xyz".to_string());
        assert!(valid_active_project(&cfg).is_none());

        let tmp = std::env::temp_dir().to_string_lossy().to_string();
        cfg.active_project = Some(tmp.clone());
        assert_eq!(valid_active_project(&cfg), Some(tmp));
    }

    #[test]
    fn log_lines_are_stamped_and_limited() {
        let mut log = LogBuffer { lines: VecDeque::new(), max_lines: 3 };
        for i in 0..5 {
            log.push(&format!("line {}\r\n", i));
        }
        log.push("  \n");
        assert_eq!(log.lines.len(), 3);
        assert!(log.lines[2].ends_with("] line 4"));
    }
}
